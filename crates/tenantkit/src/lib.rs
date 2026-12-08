//! # tenantkit
//!
//! Multi-tenancy toolkit for [Laravel Rust](https://github.com/laravel/rust-framework)
//! applications: tenant identification, explicit tenant context, and
//! isolation strategies (database per tenant, shared database, schema per
//! tenant).
//!
//! **Status: pre-alpha. The public API is growing step by step; so far it
//! holds the database-free core types: [`TenantId`], [`DomainName`],
//! [`TenantStatus`], [`Strategy`], [`Tenant`], [`NewTenant`], [`TenantRef`],
//! the error types ([`TenancyError`], [`BootCheckError`]), the
//! [`TenancyConfig`] section with its [`ConnectionBudget`], the [`naming`]
//! helpers, and the tenant context ([`tenancy`]: `run`, `central`, `current`,
//! `spawn`, the [`Tenancy`] runtime, the [`Bootstrapper`] trait and the
//! [`ContextCarrier`]), and, with a database driver feature, the central tables and
//! [`TenantRepository`], the bounded [`ConnectionRegistry`] with the [`DatabaseBootstrapper`],
//! [`Provisioning`] with its [`Provisioner`]s, and the [`TenantMigrator`] with its
//! [`MigrationLock`]s.**
//!
//! The concepts this crate implements are described in `PROJECT.md` at
//! the repository root (overview, isolation strategies, tenant
//! identification) and the design decisions in `docs/adr/`.
#![forbid(unsafe_code)]

/// Compiles the items only when a database driver feature is enabled. The framework's `database`
/// feature does not compile without a driver, so everything that touches `laravel::db` is gated.
#[allow(unused_macros)]
macro_rules! cfg_db {
    ($($item:item)*) => { $( #[cfg(any(feature = "postgres", feature = "mysql", feature = "sqlite"))] $item )* };
}

pub mod bootstrap;
pub mod carrier;
mod config;
mod domain;
mod error;
mod id;
pub mod naming;
mod status;
pub mod tenancy;
mod tenant;
pub mod util;

cfg_db! {
    pub mod database;
    pub mod migrate;
    mod migrations;
    pub mod provision;
    pub mod registry;
    pub mod repository;
}

pub use bootstrap::{Bootstrapper, ScopedFuture};
pub use carrier::ContextCarrier;
pub use config::{ConnectionBudget, TenancyConfig};
pub use domain::DomainName;
pub use error::{BootCheckError, TenancyError};
pub use id::TenantId;
pub use status::{Strategy, TenantStatus};
pub use tenancy::Tenancy;
pub use tenant::{NewTenant, Tenant, TenantRef};

cfg_db! {
    pub use database::DatabaseBootstrapper;
    pub use migrate::{MigrationLock, SqliteFileLock, TenantMigrator};
    pub use migrations::central_migrations;
    pub use provision::{CreateTenant, DropConfirmation, Provisioner, Provisioning};
    pub use registry::{
        ConnectionRegistry, ConnectionSink, Fingerprint, Lease, TargetResolver, TemplateTargets,
        TenantTarget,
    };
    pub use repository::{SqlTenantRepository, TenantRepository};
}

#[cfg(feature = "postgres")]
pub use migrate::PgAdvisoryLock;
#[cfg(feature = "postgres")]
pub use provision::PostgresProvisioner;
#[cfg(feature = "sqlite")]
pub use provision::SqliteProvisioner;

/// Version of this crate, as set in `Cargo.toml`.
#[cfg(test)]
const VERSION: &str = env!("CARGO_PKG_VERSION");

#[cfg(test)]
mod tests {
    use super::VERSION;

    #[test]
    fn crate_version_is_not_empty() {
        assert!(!VERSION.is_empty());
    }
}
