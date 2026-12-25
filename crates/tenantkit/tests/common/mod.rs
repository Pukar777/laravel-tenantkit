//! Shared helpers for the integration tests.
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used)]

pub mod app;
pub mod cache;
pub mod db;
pub mod harness;
pub mod untrusted;

use std::sync::Arc;

use laravel::Application;
use laravel::container::Registrar;
use laravel::foundation::{ApplicationBuilder, ServiceProvider};
use laravel::time::Timestamp;
use tenantkit::carrier::CARRIER_KEY;
use tenantkit::{ContextCarrier, Strategy, Tenancy, Tenant, TenantId, TenantRef, TenantStatus};

/// Registers the tenancy runtime with only the context carrier, on the `sqlite` connection.
pub struct TestProvider;

impl ServiceProvider for TestProvider {
    fn register(&self, app: &mut Registrar) {
        app.singleton(|_| async { Ok(Tenancy::new("sqlite", vec![Arc::new(ContextCarrier)])) });
    }
}

fn base() -> ApplicationBuilder {
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_env("DB_CONNECTION", "sqlite")
        .with_env("DATABASE_URL", "sqlite::memory:")
}

/// An application with the tenancy runtime registered.
pub fn create() -> Application {
    base()
        .with_providers(|providers| {
            providers.add(TestProvider);
        })
        .create()
}

/// An application without the tenancy runtime.
pub fn create_without_runtime() -> Application {
    base().create()
}

/// A ready database-per-tenant tenant.
pub fn tenant(id: &str) -> Arc<Tenant> {
    Arc::new(Tenant {
        id: TenantId::parse(id).unwrap(),
        status: TenantStatus::Ready,
        strategy: Strategy::Database,
        data: serde_json::json!({}),
        created_at: Timestamp::UNIX_EPOCH,
    })
}

/// The reference the carrier writes for [`tenant`].
pub fn tenant_ref(id: &str) -> TenantRef {
    TenantRef::from(tenant(id).as_ref())
}

/// What the carrier currently mirrors in the context. Only for tests: the value is never
/// authoritative.
pub fn carried() -> Option<TenantRef> {
    laravel::context::get_hidden::<TenantRef>(CARRIER_KEY)
}
