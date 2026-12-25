//! [`Tenant`], [`NewTenant`] and [`TenantRef`].

use laravel::time::Timestamp;
use serde::{Deserialize, Serialize};

use crate::id::TenantId;
use crate::status::{Strategy, TenantStatus};

/// A registered tenant, as stored in the central registry.
#[derive(Clone, Debug)]
pub struct Tenant {
    /// The tenant's identifier.
    pub id: TenantId,
    /// Lifecycle status.
    pub status: TenantStatus,
    /// Isolation strategy.
    pub strategy: Strategy,
    /// Free-form JSON object attached to the tenant (`{}` by default).
    pub data: serde_json::Value,
    /// When the tenant was registered.
    pub created_at: Timestamp,
}

#[cfg(test)]
impl Tenant {
    /// A `ready` database-per-tenant tenant with the given id, for unit tests.
    ///
    /// # Panics
    ///
    /// Panics when `id` is not a valid [`TenantId`].
    #[allow(clippy::expect_used)]
    pub(crate) fn for_tests(id: &str) -> Self {
        Self {
            id: TenantId::parse(id).expect("test tenant ids are valid"),
            status: TenantStatus::Ready,
            strategy: Strategy::Database,
            data: serde_json::json!({}),
            created_at: Timestamp::UNIX_EPOCH,
        }
    }
}

/// The input to create a tenant.
#[derive(Clone, Debug)]
pub struct NewTenant {
    /// The tenant's identifier.
    pub id: TenantId,
    /// Isolation strategy.
    pub strategy: Strategy,
    /// Free-form JSON object attached to the tenant.
    pub data: serde_json::Value,
}

impl NewTenant {
    /// A database-per-tenant tenant with empty (`{}`) data.
    #[must_use]
    pub fn new(id: TenantId) -> Self {
        Self {
            id,
            strategy: Strategy::Database,
            data: serde_json::Value::Object(serde_json::Map::new()),
        }
    }
}

/// The part of a tenant that travels with a job or a context: just its id and strategy.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TenantRef {
    /// The tenant's identifier.
    pub id: TenantId,
    /// Isolation strategy.
    pub strategy: Strategy,
}

impl From<&Tenant> for TenantRef {
    fn from(tenant: &Tenant) -> Self {
        Self {
            id: tenant.id.clone(),
            strategy: tenant.strategy,
        }
    }
}

impl AsRef<TenantId> for TenantId {
    fn as_ref(&self) -> &TenantId {
        self
    }
}

impl AsRef<TenantId> for Tenant {
    fn as_ref(&self) -> &TenantId {
        &self.id
    }
}

impl AsRef<TenantId> for TenantRef {
    fn as_ref(&self) -> &TenantId {
        &self.id
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]
    use super::{NewTenant, Tenant, TenantRef};
    use crate::id::TenantId;
    use crate::status::{Strategy, TenantStatus};
    use laravel::time::Timestamp;

    fn id(value: &str) -> TenantId {
        TenantId::parse(value).unwrap()
    }

    #[test]
    fn tenant_ref_json_shape() {
        let reference = TenantRef {
            id: id("acme"),
            strategy: Strategy::Database,
        };
        let value = serde_json::to_value(&reference).unwrap();
        assert_eq!(
            value,
            serde_json::json!({"id": "acme", "strategy": "database"})
        );
        assert_eq!(
            serde_json::from_value::<TenantRef>(value).unwrap(),
            reference
        );
        assert!(
            serde_json::from_str::<TenantRef>(r#"{"id":"Acme","strategy":"database"}"#).is_err()
        );
    }

    #[test]
    fn tenant_ref_from_tenant_copies_id_and_strategy() {
        let tenant = Tenant {
            id: id("acme"),
            status: TenantStatus::Ready,
            strategy: Strategy::Database,
            data: serde_json::json!({"plan": "pro"}),
            created_at: Timestamp::UNIX_EPOCH,
        };
        let reference = TenantRef::from(&tenant);
        assert_eq!(reference.id, tenant.id);
        assert_eq!(reference.strategy, tenant.strategy);
    }

    #[test]
    fn new_tenant_defaults_to_database_strategy_and_empty_object_data() {
        let new = NewTenant::new(id("acme"));
        assert_eq!(new.id.as_str(), "acme");
        assert_eq!(new.strategy, Strategy::Database);
        assert_eq!(new.data, serde_json::json!({}));
        assert!(new.data.is_object());
    }
}
