//! The [`DatabaseBootstrapper`]: routes every query inside a tenant's scope to that tenant's
//! own database connection.

use std::sync::Arc;

use crate::bootstrap::{Bootstrapper, ScopedFuture};
use crate::registry::ConnectionRegistry;
use crate::tenant::Tenant;

/// Wraps the tenant's future in `laravel::db::using_connection("tenant:<id>", ..)` while holding
/// an in-flight [`Lease`](crate::registry::Lease) on that connection.
///
/// The registry registers (or revalidates) the tenant's pool and takes the lease in one critical
/// section, so the pool cannot be evicted between registration and use. The connection override
/// is a task-local and the lease lives in the future's state, so both are released on normal
/// completion, early return, panic and cancellation (ADR-0003).
///
/// The override always names the tenant's own connection, wherever the run is started from: a
/// tenant run nested inside [`central`](crate::tenancy::central) queries the tenant's database,
/// not the central one.
///
/// Place it before the [`ContextCarrier`](crate::ContextCarrier): it must fail before anything
/// else is scoped when the tenant has no usable target.
#[derive(Debug)]
pub struct DatabaseBootstrapper {
    registry: Arc<ConnectionRegistry>,
}

impl DatabaseBootstrapper {
    /// A bootstrapper that leases connections from `registry`.
    #[must_use]
    pub fn new(registry: Arc<ConnectionRegistry>) -> Self {
        Self { registry }
    }
}

impl Bootstrapper for DatabaseBootstrapper {
    fn name(&self) -> &'static str {
        "database"
    }

    fn wrap<'a>(&'a self, tenant: &'a Arc<Tenant>, inner: ScopedFuture<'a>) -> ScopedFuture<'a> {
        Box::pin(async move {
            let lease = self.registry.ensure(tenant)?;
            let name = lease.connection_name().to_owned();
            let output = laravel::db::using_connection(name, inner).await;
            drop(lease);
            output
        })
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]
    use laravel::config::database::ConnectionConfig;

    use super::*;
    use crate::error::TenancyError;
    use crate::registry::{ConnectionSink, Fingerprint, TargetResolver, TenantTarget};

    struct NullSink;

    impl ConnectionSink for NullSink {
        fn add(&self, _name: &str, _config: ConnectionConfig) {}
        fn remove(&self, _name: &str, _close_now: bool) {}
    }

    struct NullTargets;

    impl TargetResolver for NullTargets {
        fn target(&self, _tenant: &Tenant) -> Result<TenantTarget, TenancyError> {
            Ok(TenantTarget {
                config: ConnectionConfig::new("sqlite::memory:"),
                fingerprint: Fingerprint::new("null", None),
            })
        }
    }

    #[test]
    fn bootstrapper_name_is_database() {
        let registry = ConnectionRegistry::new(Arc::new(NullSink), Arc::new(NullTargets), 1);
        let bootstrapper = DatabaseBootstrapper::new(Arc::new(registry));
        assert_eq!(bootstrapper.name(), "database");
    }
}
