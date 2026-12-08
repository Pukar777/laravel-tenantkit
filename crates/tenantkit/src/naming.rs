//! Names derived from a [`TenantId`].
//!
//! A valid id contains only `[a-z0-9_]` and starts with a letter, so every name below is a valid
//! unquoted PostgreSQL identifier (at most 47 characters, the limit is 63) and a file name with
//! no separator, dot or NUL. Callers still quote identifiers and check paths.

use crate::id::TenantId;
use crate::util::fnv1a64;

/// Prefix of every runtime tenant connection name.
pub const CONNECTION_PREFIX: &str = "tenant:";

/// Runtime connection name for a tenant: `tenant:<id>`.
#[must_use]
pub fn connection_name(id: &TenantId) -> String {
    format!("{CONNECTION_PREFIX}{id}")
}

/// PostgreSQL database name for a tenant: `tenant_<id>`.
#[must_use]
pub fn database_name(id: &TenantId) -> String {
    format!("tenant_{id}")
}

/// SQLite file name for a tenant: `<id>.sqlite`.
#[must_use]
pub fn sqlite_file_name(id: &TenantId) -> String {
    format!("{id}.sqlite")
}

/// Advisory-lock key for a tenant's migrations:
/// `fnv1a64("tenantkit:migrate:<id>")` reinterpreted as `i64`.
#[must_use]
pub fn advisory_lock_key(id: &TenantId) -> i64 {
    let hash = fnv1a64(format!("tenantkit:migrate:{id}").as_bytes());
    i64::from_ne_bytes(hash.to_ne_bytes())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]
    use super::*;

    fn id(value: &str) -> TenantId {
        TenantId::parse(value).unwrap()
    }

    #[test]
    fn connection_database_and_file_names() {
        let acme = id("acme");
        assert_eq!(connection_name(&acme), "tenant:acme");
        assert_eq!(database_name(&acme), "tenant_acme");
        assert_eq!(sqlite_file_name(&acme), "acme.sqlite");
        assert!(connection_name(&acme).starts_with(CONNECTION_PREFIX));
    }

    #[test]
    fn database_name_is_at_most_47_chars_for_a_40_char_id() {
        let longest = id(&format!("a{}", "b".repeat(39)));
        assert_eq!(longest.as_str().len(), 40);
        assert_eq!(database_name(&longest).len(), 47);
    }

    #[test]
    fn advisory_key_is_stable_and_differs_between_tenants() {
        let acme = id("acme");
        assert_eq!(advisory_lock_key(&acme), advisory_lock_key(&id("acme")));
        assert_ne!(advisory_lock_key(&acme), advisory_lock_key(&id("beta")));
        let expected = crate::util::fnv1a64(b"tenantkit:migrate:acme") as i64;
        assert_eq!(advisory_lock_key(&acme), expected);
    }
}
