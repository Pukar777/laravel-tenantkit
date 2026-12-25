//! Provisioning: creating and destroying a tenant's database (PostgreSQL) or file (SQLite), and
//! the [`Provisioning`] service that drives a tenant from `pending` to `ready`.
//!
//! # State machine
//!
//! `pending -> provisioning -> ready | failed`. A run claims the tenant and then goes through the
//! [`ProvisioningStep`]s: the database (with the marker that says whose it is), the database
//! user (nothing yet), the tenant migrations, the [`TenantSeeder`] and `ready`. The row records
//! the step, the scrubbed reason of a failure and how often the tenant was claimed.
//!
//! [`Provisioning::resume`] (or `tenants:provision`) continues a `pending` or `failed` tenant.
//! One a crash left in `provisioning` is continued only by [`Provisioning::take_over`] (or
//! `tenants:provision --force`), because a dead run cannot be told from a live one. Only the
//! latest claim can write to the row, so two runs never both own a tenant.
//!
//! # Orphan databases
//!
//! A database that already exists is used only when the marker in it (the table `tenantkit_meta`)
//! holds this tenant's id and token. An unmarked database is adopted only when it is empty and
//! the row recorded that this record was creating it. Anything else is refused with
//! [`TenancyError::OrphanUnmarked`] or [`TenancyError::OrphanForeign`], and nothing is ever
//! dropped that does not carry the marker.

mod marker;
#[cfg(feature = "postgres")]
mod postgres;
mod run;
mod seed;
#[cfg(feature = "sqlite")]
mod sqlite;
mod state;

use std::sync::Arc;

use laravel::db::Driver;

#[cfg(feature = "postgres")]
pub use postgres::PostgresProvisioner;
#[cfg(feature = "sqlite")]
pub use sqlite::SqliteProvisioner;

pub use seed::TenantSeeder;
pub use state::{ProvisioningState, ProvisioningStep};

use self::seed::Seeding;

use crate::domain::DomainName;
use crate::error::TenancyError;
use crate::events::{DomainAdded, TenantCreated, TenantDeleted, emit};
use crate::id::TenantId;
use crate::lifecycle::{after_write, closes_pool};
use crate::migrate::TenantMigrator;
use crate::registry::ConnectionRegistry;
use crate::repository::TenantRepository;
use crate::status::TenantStatus;
use crate::tenancy::Tenancy;
use crate::tenant::{NewTenant, Tenant};
use crate::util::{BoxFuture, scrub};

/// The length of a provisioning token.
const TOKEN_LENGTH: usize = 40;

/// Creates and destroys the storage of tenants on one kind of database server.
pub trait Provisioner: Send + Sync + 'static {
    /// The SQL dialect this provisioner serves.
    fn driver(&self) -> Driver;

    /// Creates the tenant's database or file. Idempotent: an existing one is left untouched and
    /// is not an error.
    fn create<'a>(&'a self, tenant: &'a Tenant) -> BoxFuture<'a, Result<(), TenancyError>>;

    /// Whether the tenant's database or file exists.
    fn exists<'a>(&'a self, tenant: &'a Tenant) -> BoxFuture<'a, Result<bool, TenancyError>>;

    /// Drops the tenant's database or file. Idempotent. Refused unless `confirm` was made for
    /// this very tenant.
    ///
    /// An implementation does not check that the tenant's storage is not the central database:
    /// call [`Provisioning::destroy`], which does, instead of this method.
    fn destroy<'a>(
        &'a self,
        tenant: &'a Tenant,
        confirm: &'a DropConfirmation,
    ) -> BoxFuture<'a, Result<(), TenancyError>>;
}

/// A token that proves the caller meant to destroy one specific tenant's storage.
///
/// It is made for one id and [`matches`](Self::matches) only that id, so a token made for one
/// tenant can never drop another's database. A destroy with a token for another tenant fails
/// before anything is dropped. The token is one of two guards: [`Provisioning::destroy`] also
/// refuses to run unless `TENANCY_ALLOW_DESTRUCTIVE=true`. Neither guard authenticates a person.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DropConfirmation(TenantId);

impl DropConfirmation {
    /// A confirmation for `id` only.
    #[must_use]
    pub fn for_tenant(id: &TenantId) -> Self {
        Self(id.clone())
    }

    /// Whether this confirmation was made for `id`.
    #[must_use]
    pub fn matches(&self, id: &TenantId) -> bool {
        self.0 == *id
    }
}

/// What a claim changes in a row: the status, and `attempts`, which every claim raises.
fn claim_mark(state: Option<&ProvisioningState>) -> Option<(TenantStatus, i64)> {
    state.map(|state| (state.status, state.attempts))
}

/// Whether the status a row changed to during a refused proof rules out keeping a pool.
fn no_pool_may_stay(status: Option<TenantStatus>) -> bool {
    match status {
        // No run owns such a tenant, and the change closed its pool: the proof opened it again.
        Some(TenantStatus::Suspended | TenantStatus::Deleted) => true,
        // A run owns the tenant or has owned it since, or the row is gone: not this call's pool.
        Some(
            TenantStatus::Pending
            | TenantStatus::Provisioning
            | TenantStatus::Ready
            | TenantStatus::Failed,
        )
        | None => false,
    }
}

/// Fails unless `confirm` was made for `id`.
pub(crate) fn require_confirmation(
    confirm: &DropConfirmation,
    id: &TenantId,
) -> Result<(), TenancyError> {
    if confirm.matches(id) {
        Ok(())
    } else {
        Err(TenancyError::Provisioning(
            "confirmation does not match; pass DropConfirmation::for_tenant for the tenant being destroyed".to_owned(),
        ))
    }
}

/// The input of [`Provisioning::create`].
#[derive(Debug, Clone)]
pub struct CreateTenant {
    /// The tenant's identifier.
    pub id: TenantId,
    /// Domains to attach to the tenant.
    pub domains: Vec<DomainName>,
    /// Free-form JSON object stored with a new tenant. Ignored when an existing `pending` or
    /// `failed` tenant is resumed.
    pub data: serde_json::Value,
}

/// Creates and destroys tenants: the central row, the storage and the migrations.
pub struct Provisioning {
    repo: Arc<dyn TenantRepository>,
    provisioner: Arc<dyn Provisioner>,
    migrator: Arc<TenantMigrator>,
    registry: Arc<ConnectionRegistry>,
    allow_destructive: bool,
    seeding: Option<Seeding>,
}

/// What [`Provisioning::mark_deleted`] found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MarkDeleted {
    /// This call moved the row to `deleted`.
    Moved,
    /// The row was `deleted` before.
    AlreadyDeleted,
    /// There is no row.
    NoRow,
}

/// Closes the tenant's pool when dropped: on return, on a panic and when the future is cancelled.
struct ForgetPool<'a> {
    registry: &'a ConnectionRegistry,
    id: &'a TenantId,
}

impl Drop for ForgetPool<'_> {
    fn drop(&mut self) {
        self.registry.forget(self.id);
    }
}

impl std::fmt::Debug for Provisioning {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Provisioning")
            .field("allow_destructive", &self.allow_destructive)
            .finish_non_exhaustive()
    }
}

impl Provisioning {
    /// A service over the central `repo`, the storage `provisioner`, the tenant `migrator` and
    /// the connection `registry`. Destructive operations need `allow_destructive`.
    #[must_use]
    pub fn new(
        repo: Arc<dyn TenantRepository>,
        provisioner: Arc<dyn Provisioner>,
        migrator: Arc<TenantMigrator>,
        registry: Arc<ConnectionRegistry>,
        allow_destructive: bool,
    ) -> Self {
        Self {
            repo,
            provisioner,
            migrator,
            registry,
            allow_destructive,
            seeding: None,
        }
    }

    /// Runs `seeder` on every tenant after its migrations, inside the scope `tenancy` enters for
    /// that tenant. An application that uses the provider registers its seeder with
    /// [`TenancyServiceProvider::seeder`](crate::TenancyServiceProvider::seeder) instead.
    #[must_use]
    pub fn with_seeder(mut self, seeder: Arc<dyn TenantSeeder>, tenancy: Arc<Tenancy>) -> Self {
        self.seeding = Some(Seeding { seeder, tenancy });
        self
    }

    /// Creates the tenant, or resumes a `pending` or `failed` one, and drives it to `ready`:
    /// central row (`pending`), `provisioning`, storage, tenant migrations, seeder, `ready`.
    ///
    /// When a step fails, the failure is logged, the tenant is marked `failed` (never left
    /// `ready`) with the scrubbed reason, and the original error is returned. Running `create`
    /// or [`resume`](Self::resume) again continues it.
    ///
    /// Events: [`TenantCreated`] for a new row, one
    /// [`DomainAdded`] per domain attached, then
    /// [`TenantProvisioned`](crate::events::TenantProvisioned) or
    /// [`TenantProvisioningFailed`](crate::events::TenantProvisioningFailed).
    ///
    /// # Errors
    ///
    /// [`TenancyError::AlreadyExists`] for a `ready`, `suspended` or `deleted` tenant,
    /// [`TenancyError::Conflict`] for a tenant being provisioned right now or taken over by
    /// another run, [`TenancyError::DomainTaken`] before anything is created,
    /// [`TenancyError::Registry`] when the tenant's target would reach the central database (the
    /// tenant is marked `failed` and no storage is created),
    /// [`TenancyError::OrphanUnmarked`] or [`TenancyError::OrphanForeign`] when a database of
    /// that name exists and is not this tenant's, and the provisioning, migration or seeder
    /// error otherwise.
    pub async fn create(&self, request: CreateTenant) -> Result<Tenant, TenancyError> {
        let tenant = self.load_or_create(&request).await?;
        let state = self.state_of(&tenant.id).await?;
        match state.status {
            TenantStatus::Pending | TenantStatus::Failed => {
                self.claim_and_run(tenant, &state).await
            }
            TenantStatus::Provisioning => Err(TenancyError::Conflict),
            _ => Err(TenancyError::AlreadyExists),
        }
    }

    /// Continues a `pending` or `failed` tenant from the step it stopped at. A `ready` tenant is
    /// returned as it is, with nothing run.
    ///
    /// A tenant in `provisioning` is refused: its run may still be alive. Only
    /// [`take_over`](Self::take_over) continues it.
    ///
    /// # Errors
    ///
    /// [`TenancyError::TenantNotFound`] for an unknown tenant,
    /// [`TenancyError::TenantUnavailable`] for a `suspended` or `deleted` one,
    /// [`TenancyError::Conflict`] for a `provisioning` one or when another run claimed the tenant
    /// first, and otherwise the errors of [`create`](Self::create).
    pub async fn resume(&self, id: &TenantId) -> Result<Tenant, TenancyError> {
        self.resume_from(id, &[TenantStatus::Pending, TenantStatus::Failed], None)
            .await
    }

    /// [`resume`](Self::resume) that also **takes over** a tenant in `provisioning`.
    ///
    /// **Call it only when you know the previous run is dead**, for example because its process
    /// is gone. A run that is still alive is superseded: it can write nothing more to the row and
    /// ends in [`TenancyError::Conflict`], but the migration or seeder it is running goes on
    /// until then, beside the new one. Never call it to get past a `Conflict` from a request or
    /// a retry loop.
    ///
    /// `seen_attempts` is [`ProvisioningState::attempts`] as you read it when you decided that
    /// run is dead. A run claimed since then is not superseded.
    ///
    /// # Errors
    ///
    /// Those of [`resume`](Self::resume), except that `provisioning` is not refused.
    /// [`TenancyError::Conflict`], with nothing claimed, when the tenant has been claimed since
    /// `seen_attempts` was read, also if it is `ready` by now.
    pub async fn take_over(
        &self,
        id: &TenantId,
        seen_attempts: i64,
    ) -> Result<Tenant, TenancyError> {
        use TenantStatus::{Failed, Pending, Provisioning};

        let claimable = [Pending, Failed, Provisioning];
        self.resume_from(id, &claimable, Some(seen_attempts)).await
    }

    /// [`resume`](Self::resume) of a tenant that is still `failed`.
    pub(crate) async fn resume_failed(&self, id: &TenantId) -> Result<Tenant, TenancyError> {
        self.resume_from(id, &[TenantStatus::Failed], None).await
    }

    async fn resume_from(
        &self,
        id: &TenantId,
        claimable: &[TenantStatus],
        seen_attempts: Option<i64>,
    ) -> Result<Tenant, TenancyError> {
        let tenant = self
            .repo
            .find(id)
            .await?
            .ok_or(TenancyError::TenantNotFound)?;
        let state = self.state_of(id).await?;
        if seen_attempts.is_some_and(|seen| seen != state.attempts) {
            return Err(TenancyError::Conflict);
        }
        match state.status {
            TenantStatus::Ready => Ok(Tenant {
                status: TenantStatus::Ready,
                ..tenant
            }),
            status @ (TenantStatus::Suspended | TenantStatus::Deleted) => {
                Err(TenancyError::TenantUnavailable { status })
            }
            status if claimable.contains(&status) => self.claim_and_run(tenant, &state).await,
            _ => Err(TenancyError::Conflict),
        }
    }

    async fn state_of(&self, id: &TenantId) -> Result<ProvisioningState, TenancyError> {
        self.repo
            .provisioning_state(id)
            .await?
            .ok_or(TenancyError::TenantNotFound)
    }

    /// Claims the tenant in the state `seen` and runs the steps. Exactly one of two callers that
    /// saw the same state gets the claim.
    async fn claim_and_run(
        &self,
        tenant: Tenant,
        seen: &ProvisioningState,
    ) -> Result<Tenant, TenancyError> {
        let new_token = laravel::str::random(TOKEN_LENGTH);
        let claim = self
            .repo
            .claim_provisioning(&tenant.id, seen, &new_token)
            .await?
            .ok_or(TenancyError::Conflict)?;
        self.run_claimed(tenant, claim).await
    }

    /// The existing tenant to resume, or a new `pending` one.
    async fn load_or_create(&self, request: &CreateTenant) -> Result<Tenant, TenancyError> {
        let Some(existing) = self.repo.find(&request.id).await? else {
            return self.register(request).await;
        };
        match existing.status {
            TenantStatus::Pending | TenantStatus::Failed => {
                self.attach_missing_domains(&existing.id, &request.domains)
                    .await?;
                Ok(existing)
            }
            TenantStatus::Provisioning => Err(TenancyError::Conflict),
            TenantStatus::Ready | TenantStatus::Suspended | TenantStatus::Deleted => {
                Err(TenancyError::AlreadyExists)
            }
        }
    }

    /// Inserts the new tenant with its domains.
    async fn register(&self, request: &CreateTenant) -> Result<Tenant, TenancyError> {
        let new = NewTenant {
            data: request.data.clone(),
            ..NewTenant::new(request.id.clone())
        };
        let tenant = self.repo.create(&new, &request.domains).await?;
        emit(TenantCreated {
            id: tenant.id.clone(),
        })
        .await;
        for domain in &request.domains {
            emit(DomainAdded {
                id: tenant.id.clone(),
                domain: domain.clone(),
            })
            .await;
        }
        Ok(tenant)
    }

    async fn attach_missing_domains(
        &self,
        id: &TenantId,
        wanted: &[DomainName],
    ) -> Result<(), TenancyError> {
        let mut known = self.repo.domains_of(id).await?;
        for domain in wanted {
            if !known.contains(domain) {
                self.repo.add_domain(id, domain).await?;
                known.push(domain.clone());
                emit(DomainAdded {
                    id: id.clone(),
                    domain: domain.clone(),
                })
                .await;
            }
        }
        Ok(())
    }

    /// The drop half of [`Lifecycle::delete`](crate::Lifecycle::delete), which is what an
    /// application calls; this one also accepts a `pending` tenant.
    ///
    /// Marks the tenant [`TenantStatus::Deleted`], forgets its pool, then destroys its storage.
    /// From the status change on, identification answers 404 for the tenant's hosts. A deleted
    /// id is never provisioned again. Retrying after a failed storage drop is safe: an already
    /// deleted row stays deleted and a missing database or file is not an error. A
    /// [`TenantDeleted`] listener runs before the drop: one that panics, or a call cancelled
    /// while it runs, leaves the database for a retry, with no pool open.
    ///
    /// **A database that exists is dropped only when its marker proves it is this tenant's and
    /// the row is `deleted`.** The marker is read before anything changes, and again, with the
    /// status, right before the drop.
    ///
    /// An id without a row has nothing to delete: nothing is marked, dispatched or dropped,
    /// also not for a tenant created under that id while the call runs. Without storage that is
    /// `Ok`.
    ///
    /// # Errors
    ///
    /// [`TenancyError::Provisioning`] when destructive operations are disabled or `confirm` was
    /// made for another tenant, [`TenancyError::Registry`] when the tenant's target is refused
    /// (it would reach the central database), [`TenancyError::Conflict`] when the tenant is
    /// being provisioned (or a run claimed it while a proof that then **failed** was reading),
    /// its row changed concurrently or is gone although its storage was proven, or the row is not
    /// `deleted` right before the drop,
    /// [`TenancyError::OrphanUnmarked`] or [`TenancyError::OrphanForeign`] when the database is
    /// not proven to be this tenant's, and the marker's or the provisioner's error otherwise.
    /// Nothing is dropped when any check fails.
    ///
    /// A run that claims the tenant while the first proof **passes** is left to the row read just
    /// after: a run still in flight then is a `Conflict`, but a run that also finished in that
    /// time leaves a `ready` tenant, which this confirmed drop removes.
    pub async fn destroy(
        &self,
        tenant: &Tenant,
        confirm: &DropConfirmation,
    ) -> Result<(), TenancyError> {
        self.check_destroy(tenant, confirm)?;
        // A run in flight is a conflict before its storage is looked at.
        let entry = self.refuse_provisioning(&tenant.id).await?;
        // A retried drop: no run can own a `deleted` row, so whatever pool the proof below
        // opens is closed however this call ends.
        let _retried = (entry == Some(TenantStatus::Deleted)).then(|| ForgetPool {
            registry: &self.registry,
            id: &tenant.id,
        });
        // A refusal leaves the row as it is.
        let proven = self.owned_storage(tenant, None).await?;
        // The row goes to `deleted` before the storage: from here on identification answers
        // 404, never a 500 on storage that is gone. The open pool stays for the second proof.
        let marked = match entry {
            Some(_) => self.mark_deleted(&tenant.id, false).await?,
            // A row created under this id since is not this call's to delete.
            None => MarkDeleted::NoRow,
        };
        if marked == MarkDeleted::NoRow {
            // Only a row proves storage: with storage proven, the row came or went meanwhile.
            return match proven {
                true => Err(TenancyError::Conflict),
                false => Ok(()),
            };
        }
        // Armed only now, with no `.await` since the return: a refused drop must not close the
        // pool of a provisioning run that owns the tenant. From here, however this ends (a
        // panicking listener or a cancelled future included), no pool is left behind. That also
        // covers one a racing request registered during the drop: it would be reused for a
        // re-provisioned tenant, whose target fingerprint is the same.
        let _pool = ForgetPool {
            registry: &self.registry,
            id: &tenant.id,
        };
        if marked == MarkDeleted::Moved {
            let id = tenant.id.clone();
            emit(TenantDeleted { id }).await;
        }
        self.drop_owned(tenant, confirm).await
    }

    /// The refusals of [`destroy`](Self::destroy) that look at neither the row nor the storage.
    fn check_destroy(
        &self,
        tenant: &Tenant,
        confirm: &DropConfirmation,
    ) -> Result<(), TenancyError> {
        if !self.allow_destructive {
            return Err(TenancyError::Provisioning(
                "destructive operations are disabled; an operator enables them for a one-off task (see limits-and-operations.md, \"Provisioning\")".to_owned(),
            ));
        }
        require_confirmation(confirm, &tenant.id)?;
        // Never drop what the tenant's target does not own (for example the central database).
        self.registry.check_target(tenant)
    }

    /// The status in the tenant's row, `None` without one. A tenant being provisioned is
    /// [`TenancyError::Conflict`].
    async fn refuse_provisioning(
        &self,
        id: &TenantId,
    ) -> Result<Option<TenantStatus>, TenancyError> {
        match self.repo.find(id).await?.map(|found| found.status) {
            Some(TenantStatus::Provisioning) => Err(TenancyError::Conflict),
            status => Ok(status),
        }
    }

    /// Whether the tenant has storage, after proving that the storage is this tenant record's.
    /// With `only`, the row the token is read from must also be in that status. A tenant a
    /// provisioning run owns is [`TenancyError::Conflict`], and so is a proof that **fails**
    /// while a run has claimed the tenant meanwhile; the pool of a run is left alone. A proof
    /// that passes does not read the row again: the caller decides what it then says.
    async fn owned_storage(
        &self,
        tenant: &Tenant,
        only: Option<TenantStatus>,
    ) -> Result<bool, TenancyError> {
        if !self.provisioner.exists(tenant).await? {
            return Ok(false);
        }
        let state = self.repo.provisioning_state(&tenant.id).await?;
        let status = state.as_ref().map(|state| state.status);
        // The pool of a tenant in `provisioning` belongs to the run: not even a proof uses it.
        if status == Some(TenantStatus::Provisioning)
            || only.is_some_and(|wanted| status != Some(wanted))
        {
            return Err(TenancyError::Conflict);
        }
        let before = claim_mark(state.as_ref());
        let token = state.and_then(|state| state.token);
        match marker::prove(&self.registry, tenant, token.as_deref(), false).await {
            Ok(()) => Ok(true),
            Err(refusal) => Err(self.close_refused(&tenant.id, before, refusal).await),
        }
    }

    /// Closes the pool of a refused proof and returns the refusal. A row that is not as it was
    /// `before` the proof makes this a [`TenancyError::Conflict`], and its new status says
    /// whether the pool closes too ([`no_pool_may_stay`]). A row that cannot be read closes it.
    async fn close_refused(
        &self,
        id: &TenantId,
        before: Option<(TenantStatus, i64)>,
        refusal: TenancyError,
    ) -> TenancyError {
        match self.repo.provisioning_state(id).await {
            Ok(now) if claim_mark(now.as_ref()) != before => {
                if no_pool_may_stay(now.map(|now| now.status)) {
                    self.registry.forget(id);
                }
                return TenancyError::Conflict;
            }
            Ok(_) => {}
            Err(error) => tracing::warn!(
                tenant = %id,
                error = %scrub(&error.to_string()),
                "could not read the tenant again after a refused proof"
            ),
        }
        self.registry.forget(id);
        refusal
    }

    /// Drops the storage if there is one and it is still proven to be this tenant's.
    async fn drop_owned(
        &self,
        tenant: &Tenant,
        confirm: &DropConfirmation,
    ) -> Result<(), TenancyError> {
        // Proven again: this is the read the drop acts on. It uses the pool the first read used.
        // Only a `deleted` row allows a drop, and that status is final, so it still holds when
        // the storage goes.
        let deleted = Some(TenantStatus::Deleted);
        let present = self.owned_storage(tenant, deleted).await?;
        // The pool goes before the drop: nothing may keep serving a database that disappears.
        self.registry.forget(&tenant.id);
        if !present {
            return Ok(());
        }
        self.provisioner.destroy(tenant, confirm).await
    }

    /// Moves the tenant's row to [`TenantStatus::Deleted`] and says what it found; only for
    /// [`MarkDeleted::Moved`] does the caller dispatch [`TenantDeleted`]. With `forget` the pool
    /// of a moved row is closed here, **before** the event, so a listener cannot keep it open;
    /// without it the caller must close it however it ends (a drop first proves the storage once
    /// more on the open one). A write that failed closes the pool either way, one that lost a
    /// race never does: the pool may be the winner's. A row that is already deleted (a retried
    /// destroy) or missing is left as it is. A tenant being provisioned right now is
    /// [`TenancyError::Conflict`], as is a row that changed under us.
    pub(crate) async fn mark_deleted(
        &self,
        id: &TenantId,
        forget: bool,
    ) -> Result<MarkDeleted, TenancyError> {
        let Some(current) = self.repo.find(id).await? else {
            return Ok(MarkDeleted::NoRow);
        };
        match current.status {
            TenantStatus::Deleted => Ok(MarkDeleted::AlreadyDeleted),
            status if status.can_transition_to(TenantStatus::Deleted) => {
                let written = self
                    .repo
                    .transition(id, status, TenantStatus::Deleted)
                    .await;
                after_write(&self.registry, id, closes_pool(&written, forget));
                if !written? {
                    return Err(TenancyError::Conflict);
                }
                Ok(MarkDeleted::Moved)
            }
            _ => Err(TenancyError::Conflict),
        }
    }

    /// The central registry the tenants are written through.
    pub(crate) fn repo(&self) -> &dyn TenantRepository {
        &*self.repo
    }

    /// The tenant connection pools.
    pub(crate) fn registry(&self) -> &ConnectionRegistry {
        &self.registry
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]
    use super::{DropConfirmation, require_confirmation};
    use crate::id::TenantId;

    fn id(value: &str) -> TenantId {
        TenantId::parse(value).unwrap()
    }

    #[test]
    fn drop_confirmation_matches_only_its_tenant() {
        let confirmation = DropConfirmation::for_tenant(&id("acme"));
        assert!(confirmation.matches(&id("acme")));
        assert!(!confirmation.matches(&id("beta")));
        assert!(!confirmation.matches(&id("acm")));
        assert!(require_confirmation(&confirmation, &id("acme")).is_ok());
        assert!(require_confirmation(&confirmation, &id("beta")).is_err());
    }
}
