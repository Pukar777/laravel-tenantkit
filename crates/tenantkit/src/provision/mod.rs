//! Provisioning: creating and destroying a tenant's database (PostgreSQL) or file (SQLite), and
//! the [`Provisioning`] service that drives a tenant from `pending` to `ready`.
//!
//! # State machine
//!
//! `pending -> provisioning -> ready | failed`. Every step is idempotent, so a `failed` (or
//! `pending`) tenant is resumed by running [`Provisioning::create`] again. A tenant left in
//! `provisioning` by a crash answers [`TenancyError::Conflict`] until it is recovered by hand
//! (0.1 has no retry command). The reason for a failure is logged, not stored.

#[cfg(feature = "postgres")]
mod postgres;
#[cfg(feature = "sqlite")]
mod sqlite;

use std::sync::Arc;

use laravel::db::Driver;

#[cfg(feature = "postgres")]
pub use postgres::PostgresProvisioner;
#[cfg(feature = "sqlite")]
pub use sqlite::SqliteProvisioner;

use crate::domain::DomainName;
use crate::error::TenancyError;
use crate::id::TenantId;
use crate::migrate::TenantMigrator;
use crate::registry::ConnectionRegistry;
use crate::repository::TenantRepository;
use crate::status::TenantStatus;
use crate::tenant::{NewTenant, Tenant};
use crate::util::BoxFuture;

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
        }
    }

    /// Creates the tenant, or resumes a `pending` or `failed` one, and drives it to `ready`:
    /// central row (`pending`), `provisioning`, storage, tenant migrations, `ready`.
    ///
    /// When storage or migrations fail, the failure is logged, the tenant is marked `failed`
    /// (never left `ready`) and the original error is returned. Running `create` again resumes
    /// it.
    ///
    /// # Errors
    ///
    /// [`TenancyError::AlreadyExists`] for a `ready`, `suspended` or `deleted` tenant,
    /// [`TenancyError::Conflict`] for a tenant being provisioned right now,
    /// [`TenancyError::DomainTaken`] before anything is created, [`TenancyError::Registry`] when
    /// the tenant's target would reach the central database (the tenant is marked `failed` and
    /// no storage is created), and the provisioning or migration error otherwise.
    pub async fn create(&self, request: CreateTenant) -> Result<Tenant, TenancyError> {
        let tenant = self.load_or_create(&request).await?;
        let id = tenant.id.clone();
        if !self
            .repo
            .transition(&id, tenant.status, TenantStatus::Provisioning)
            .await?
        {
            return Err(TenancyError::Conflict);
        }
        let mut tenant = Tenant {
            status: TenantStatus::Provisioning,
            ..tenant
        };
        match self.provision(&tenant).await {
            Ok(()) => {
                tenant.status = TenantStatus::Ready;
                Ok(tenant)
            }
            Err(error) => {
                self.mark_failed(&id, &error).await;
                Err(error)
            }
        }
    }

    /// Step 1: the existing tenant to resume, or a new `pending` one.
    async fn load_or_create(&self, request: &CreateTenant) -> Result<Tenant, TenancyError> {
        let Some(existing) = self.repo.find(&request.id).await? else {
            let new = NewTenant {
                data: request.data.clone(),
                ..NewTenant::new(request.id.clone())
            };
            return self.repo.create(&new, &request.domains).await;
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
            }
        }
        Ok(())
    }

    /// Steps 3 and 4: storage, migrations, then `provisioning -> ready`.
    async fn provision(&self, tenant: &Tenant) -> Result<(), TenancyError> {
        // A tenant whose target is refused (it would reach the central database) gets no storage.
        self.registry.check_target(tenant)?;
        self.provisioner.create(tenant).await?;
        self.migrator.migrate(&Arc::new(tenant.clone())).await?;
        let marked = self
            .repo
            .transition(&tenant.id, TenantStatus::Provisioning, TenantStatus::Ready)
            .await?;
        if marked {
            Ok(())
        } else {
            Err(TenancyError::Conflict)
        }
    }

    /// Step 5: logs the failure and marks the tenant `failed`. A failing transition is logged,
    /// never hidden by replacing the original error.
    async fn mark_failed(&self, id: &TenantId, error: &TenancyError) {
        tracing::error!(tenant = %id, error = %error, "tenant provisioning failed");
        let outcome = self
            .repo
            .transition(id, TenantStatus::Provisioning, TenantStatus::Failed)
            .await;
        match outcome {
            Ok(true) => {}
            Ok(false) => tracing::error!(
                tenant = %id,
                "tenant status changed while provisioning; it was not marked failed"
            ),
            Err(transition_error) => tracing::error!(
                tenant = %id,
                error = %transition_error,
                "could not mark the tenant failed"
            ),
        }
    }

    /// Marks the tenant [`TenantStatus::Deleted`], forgets its pool, then destroys its storage.
    /// From the status change on, identification answers 404 for the tenant's hosts. A deleted
    /// id is never provisioned again. Retrying after a failed storage drop is safe: an already
    /// deleted row stays deleted and a missing database or file is not an error.
    ///
    /// # Errors
    ///
    /// [`TenancyError::Provisioning`] when destructive operations are disabled or `confirm` was
    /// made for another tenant, [`TenancyError::Registry`] when the tenant's target is refused
    /// (it would reach the central database), [`TenancyError::Conflict`] when the tenant is
    /// being provisioned or its row changed concurrently, and the provisioner's error
    /// otherwise. Nothing is dropped when any check fails.
    pub async fn destroy(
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
        self.registry.check_target(tenant)?;
        // The row goes to `deleted` before the storage: from here on identification answers
        // 404, never a 500 on storage that is gone.
        self.mark_deleted(&tenant.id).await?;
        // The pool goes first: nothing may keep serving a database that is about to disappear.
        self.registry.forget(&tenant.id);
        let destroyed = self.provisioner.destroy(tenant, confirm).await;
        // A request that raced the destroy can have registered a pool in between. Forget it
        // too, so no pool outlives the storage it points at (it would be reused for a
        // re-provisioned tenant, whose target fingerprint is the same).
        self.registry.forget(&tenant.id);
        destroyed
    }

    /// Moves the tenant's row to [`TenantStatus::Deleted`]. A row that is already deleted (a
    /// retried destroy) or missing (storage without a row) is left as it is. A tenant being
    /// provisioned right now is [`TenancyError::Conflict`], as is a row that changed under us.
    async fn mark_deleted(&self, id: &TenantId) -> Result<(), TenancyError> {
        let Some(current) = self.repo.find(id).await? else {
            return Ok(());
        };
        match current.status {
            TenantStatus::Deleted => Ok(()),
            status if status.can_transition_to(TenantStatus::Deleted) => {
                if self
                    .repo
                    .transition(id, status, TenantStatus::Deleted)
                    .await?
                {
                    Ok(())
                } else {
                    Err(TenancyError::Conflict)
                }
            }
            _ => Err(TenancyError::Conflict),
        }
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
