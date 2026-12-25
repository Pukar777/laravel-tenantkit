//! [`Lifecycle`]: suspend, activate and delete a tenant.

use std::sync::Arc;

use laravel::db;

use crate::error::TenancyError;
use crate::events::{TenantActivated, TenantDeleted, TenantSuspended, emit};
use crate::id::TenantId;
use crate::provision::{DropConfirmation, MarkDeleted, Provisioning, require_confirmation};
use crate::registry::ConnectionRegistry;
use crate::status::TenantStatus;
use crate::tenant::Tenant;

/// What follows **every** attempted write of a tenant's status, a failed one included: the
/// write can have been committed even when its answer was lost.
///
/// The lookup cache is not dropped here but by the repository that writes, so that every writer
/// drops it (`repository/fence.rs`). Anything else that caches a tenant record must drop it
/// here, not on the events.
pub(crate) fn after_write(registry: &ConnectionRegistry, id: &TenantId, forget: bool) {
    if forget {
        registry.forget(id);
    }
}

/// Whether a status write closes the pool: one that was applied and asks for it (`forget`), or
/// one whose answer was lost and may have been applied. A write that lost its race changed
/// nothing, so the pool belongs to whoever won, perhaps a live provisioning run.
pub(crate) fn closes_pool(written: &Result<bool, TenancyError>, forget: bool) -> bool {
    match written {
        Ok(applied) => forget && *applied,
        Err(_) => true,
    }
}

/// Proof that the caller means to delete exactly this tenant, and whether its database goes
/// with it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeleteConfirmation {
    confirm: DropConfirmation,
    drop_database: bool,
}

impl DeleteConfirmation {
    /// Confirms the deletion of the tenant `id`. Its database is **kept**.
    #[must_use]
    pub fn for_tenant(id: &TenantId) -> Self {
        Self {
            confirm: DropConfirmation::for_tenant(id),
            drop_database: false,
        }
    }

    /// Drops the tenant's database too. This needs `TENANCY_ALLOW_DESTRUCTIVE=true`, and it
    /// cannot be undone.
    #[must_use]
    pub fn drop_database(mut self) -> Self {
        self.drop_database = true;
        self
    }
}

/// Suspends, activates and deletes tenants.
///
/// With the lookup cache on, a change drops the cached lookups. A cache outage does not stop or
/// fail the change; it is only logged, and lookups may be stale for at most
/// `TENANCY_LOOKUP_CACHE_TTL`. To learn of that, call
/// [`TenantRepository::invalidate_lookups`](crate::TenantRepository::invalidate_lookups) after
/// the change and handle its error.
///
/// | from | [`suspend`](Self::suspend) | [`activate`](Self::activate) | [`delete`](Self::delete) |
/// |---|---|---|---|
/// | `pending` | `InvalidTransition` | `InvalidTransition` | `InvalidTransition` |
/// | `provisioning` | `Conflict` | `Conflict` | `Conflict` |
/// | `failed` | `InvalidTransition` | `InvalidTransition` | `deleted` |
/// | `ready` | `suspended` | `InvalidTransition` | `deleted` |
/// | `suspended` | `InvalidTransition` | `ready` | `deleted` |
/// | `deleted` | `InvalidTransition` | `InvalidTransition` | retries the drop, else `InvalidTransition` |
///
/// Each write is a compare-and-swap on the status that was read, so of two callers racing on one
/// tenant one gets [`TenancyError::Conflict`]. An unknown id is [`TenancyError::TenantNotFound`].
///
/// A suspended or deleted tenant is refused by identification,
/// [`run_active`](crate::tenancy::run_active) and `tenants:migrate`. Central code can still read
/// it, by saying so:
///
/// ```
/// use tenantkit::{TenancyError, TenantId, TenantRepository, tenancy};
///
/// async fn admin_view(repo: &dyn TenantRepository, id: &TenantId) -> Result<(), TenancyError> {
///     // Returns a suspended tenant too: this is the central record, not the tenant's scope.
///     let found = tenancy::central(async { repo.find(id).await }).await??;
///     assert!(found.is_some());
///     Ok(())
/// }
/// ```
///
/// # What suspending does to running work
///
/// [`suspend`](Self::suspend) and [`delete`](Self::delete) close the tenant's pool in this
/// process. Running work loses the database at its next query that looks the connection up by
/// name, so it can end half done; work that already holds a connection finishes; and a request
/// past the gate can register the pool again. Other processes keep their pools until they are
/// idle.
///
/// If the status write fails, for example because the connection was lost during the commit, the
/// error is returned, no event is dispatched and nothing is dropped. The write may have been
/// committed: read the tenant before you retry.
pub struct Lifecycle {
    provisioning: Arc<Provisioning>,
    central_connection: String,
}

impl std::fmt::Debug for Lifecycle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Lifecycle")
            .field("central_connection", &self.central_connection)
            .finish_non_exhaustive()
    }
}

impl Lifecycle {
    /// A service over the repository, the registry and the drop of `provisioning`.
    /// `central_connection` is the connection the central registry is on.
    #[must_use]
    pub fn new(provisioning: Arc<Provisioning>, central_connection: impl Into<String>) -> Self {
        Self {
            provisioning,
            central_connection: central_connection.into(),
        }
    }

    /// Suspends a `ready` tenant, closes its pool and dispatches [`TenantSuspended`].
    ///
    /// # Errors
    ///
    /// [`TenancyError::TenantNotFound`], [`TenancyError::InvalidTransition`] or
    /// [`TenancyError::Conflict`] as in the table above, and the errors of the write.
    pub async fn suspend(&self, id: &TenantId) -> Result<(), TenancyError> {
        self.transition(id, TenantStatus::Ready, TenantStatus::Suspended, true)
            .await?;
        emit(TenantSuspended { id: id.clone() }).await;
        Ok(())
    }

    /// Makes a `suspended` tenant `ready` again and dispatches [`TenantActivated`].
    ///
    /// Tenant migrations released while it was suspended were **not** applied: run
    /// `tenants:migrate --tenant <id>` next.
    ///
    /// # Errors
    ///
    /// Those of [`suspend`](Self::suspend).
    pub async fn activate(&self, id: &TenantId) -> Result<(), TenancyError> {
        self.transition(id, TenantStatus::Suspended, TenantStatus::Ready, false)
            .await?;
        emit(TenantActivated { id: id.clone() }).await;
        Ok(())
    }

    /// Deletes a tenant: its row becomes `deleted`, its pool is closed and
    /// [`TenantDeleted`](crate::events::TenantDeleted) is dispatched.
    ///
    /// The row stays, as a tombstone: the id is never used again, and its domains stay assigned
    /// to it. Without [`drop_database`](DeleteConfirmation::drop_database) the database is kept.
    /// With it, the database is dropped as [`Provisioning::destroy`] does it, only when its
    /// marker proves it is this tenant's; calling it again retries a drop that failed.
    ///
    /// # Errors
    ///
    /// * [`TenancyError::Provisioning`] when `confirm` was made for another tenant, or a drop is
    ///   asked for while destructive operations are disabled.
    /// * [`TenancyError::Unsupported`] when a drop is asked for inside a transaction on the
    ///   central connection: a rollback would bring the row back without its database.
    /// * [`TenancyError::TenantNotFound`], [`TenancyError::InvalidTransition`] or
    ///   [`TenancyError::Conflict`] as in the table above.
    /// * The errors of [`Provisioning::destroy`]. One raised before the status changed leaves the
    ///   tenant as it was; one raised after leaves it `deleted` with its database.
    pub async fn delete(
        &self,
        id: &TenantId,
        confirm: DeleteConfirmation,
    ) -> Result<(), TenancyError> {
        require_confirmation(&confirm.confirm, id)?;
        if confirm.drop_database {
            self.refuse_in_transaction()?;
        }
        let tenant = self.find(id).await?;
        refuse_delete_from(tenant.status, confirm.drop_database)?;
        if confirm.drop_database {
            return self.provisioning.destroy(&tenant, &confirm.confirm).await;
        }
        match self.provisioning.mark_deleted(id, true).await? {
            MarkDeleted::Moved => {
                emit(TenantDeleted { id: id.clone() }).await;
                Ok(())
            }
            // Another caller deleted it after the read.
            MarkDeleted::AlreadyDeleted | MarkDeleted::NoRow => Err(TenancyError::Conflict),
        }
    }

    /// Whether a provisioning run owns the tenant now: why a call on it was a `Conflict`.
    pub(crate) async fn run_owns(&self, id: &TenantId) -> bool {
        matches!(self.find(id).await, Ok(tenant) if tenant.status == TenantStatus::Provisioning)
    }

    async fn find(&self, id: &TenantId) -> Result<Tenant, TenancyError> {
        let found = self.provisioning.repo().find(id).await?;
        found.ok_or(TenancyError::TenantNotFound)
    }

    /// Moves the tenant from `from` to `to`, and to nothing else.
    async fn transition(
        &self,
        id: &TenantId,
        from: TenantStatus,
        to: TenantStatus,
        forget: bool,
    ) -> Result<(), TenancyError> {
        match self.find(id).await?.status {
            status if status == from => {}
            TenantStatus::Provisioning => return Err(TenancyError::Conflict),
            status => return Err(TenancyError::InvalidTransition { from: status, to }),
        }
        let written = self.provisioning.repo().transition(id, from, to).await;
        after_write(
            self.provisioning.registry(),
            id,
            closes_pool(&written, forget),
        );
        match written? {
            true => Ok(()),
            false => Err(TenancyError::Conflict),
        }
    }

    fn refuse_in_transaction(&self) -> Result<(), TenancyError> {
        let central = db::connection(&self.central_connection)?;
        match central.in_transaction() {
            true => Err(TenancyError::Unsupported(
                "a tenant's database cannot be dropped inside a transaction on the central connection; delete it after the commit".to_owned(),
            )),
            false => Ok(()),
        }
    }
}

/// Which statuses `delete` starts from. A `deleted` tenant is accepted only to retry the drop.
fn refuse_delete_from(status: TenantStatus, drop_database: bool) -> Result<(), TenancyError> {
    let invalid = Err(TenancyError::InvalidTransition {
        from: status,
        to: TenantStatus::Deleted,
    });
    match status {
        TenantStatus::Provisioning => Err(TenancyError::Conflict),
        TenantStatus::Pending => invalid,
        TenantStatus::Deleted if !drop_database => invalid,
        TenantStatus::Deleted
        | TenantStatus::Failed
        | TenantStatus::Ready
        | TenantStatus::Suspended => Ok(()),
    }
}
