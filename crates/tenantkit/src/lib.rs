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
//! [`ContextCarrier`]).**
//!
//! The concepts this crate implements are described in `PROJECT.md` at
//! the repository root (overview, isolation strategies, tenant
//! identification) and the design decisions in `docs/adr/`.
#![forbid(unsafe_code)]

// Keeps cargo's unused-dependency lint quiet until real code uses these crates. Used from
// M1-02/M1-04 on; remove each line in the step that starts using the crate.
use laravel_database as _;
use url as _;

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
    mod migrations;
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
    pub use migrations::central_migrations;
    pub use repository::{SqlTenantRepository, TenantRepository};
}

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
