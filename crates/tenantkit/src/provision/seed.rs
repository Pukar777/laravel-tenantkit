//! The seed hook of a provisioning run.

use std::sync::Arc;

use crate::error::TenancyError;
use crate::tenancy::Tenancy;
use crate::tenant::Tenant;
use crate::util::BoxFuture;

/// Puts a new tenant's first rows into its database. Register one with
/// [`TenancyServiceProvider::seeder`](crate::TenancyServiceProvider::seeder), or with
/// [`Provisioning::with_seeder`](crate::Provisioning::with_seeder) when you build the service
/// yourself.
///
/// It runs after the tenant migrations and before the tenant is `ready`, inside the tenant's
/// scope, so the default connection is the tenant's database.
///
/// **It must be idempotent.** A run that fails or crashes during or after seeding is resumed by
/// seeding again, and a run that was taken over can still be seeding beside the new one. Use
/// upserts or unique keys. An error fails the tenant.
pub trait TenantSeeder: Send + Sync + 'static {
    /// Seeds `tenant`.
    fn seed<'a>(&'a self, tenant: &'a Tenant) -> BoxFuture<'a, laravel::Result<()>>;
}

/// A seeder and the runtime that enters the tenant's scope for it.
pub(super) struct Seeding {
    pub(super) seeder: Arc<dyn TenantSeeder>,
    pub(super) tenancy: Arc<Tenancy>,
}

impl Seeding {
    pub(super) async fn run(&self, tenant: Arc<Tenant>) -> Result<(), TenancyError> {
        let seeder = &self.seeder;
        let scoped = Arc::clone(&tenant);
        self.tenancy
            .run(tenant, async move { seeder.seed(&scoped).await })
            .await?
            .map_err(|error| TenancyError::provisioning_from(&error))
    }
}
