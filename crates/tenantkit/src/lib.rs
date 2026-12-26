//! # tenantkit
//!
//! Multi-tenancy for [Laravel Rust](https://github.com/laravel/rust-framework) applications
//! (`laravel-rust` 0.5.x): one database per tenant, tenants identified by host (or, behind an
//! [`Authorizer`], by header or path), tenant code run in an explicit scope.
//!
//! **Status: an early, pre-1.0 release.** It isolates tenant *databases* on PostgreSQL 13 or newer
//! and on SQLite. It does not isolate the cache, queues, storage, mail or sessions, and it has no
//! shared-database or schema-per-tenant strategy yet. Read `docs/limits-and-operations.md`
//! (shipped in this crate) before you rely on it.
//!
//! ## The isolation model
//!
//! Each tenant owns a database (PostgreSQL) or a file (SQLite), so a query can only see one
//! tenant's rows. The tenant is explicit: it is a task-local scope set by [`tenancy::run`] (the
//! identification middleware does this for every request it is attached to), never a global, and
//! code outside a scope has no tenant. It fails closed: an unknown host or a `deleted` tenant is
//! a 404, a `suspended` tenant is a 403 (503 with `TENANCY_SUSPENDED_STATUS=503`), a `pending`,
//! `provisioning` or `failed` tenant is a 503, an ambiguous host is a 400,
//! [`tenancy::current`] outside a scope is an error and never a default tenant, and an unsafe
//! configuration stops the application at boot. A job, a scheduled task or a command enters a
//! tenant with `tenancy::run_active`, which checks the status.
//!
//! ## Features
//!
//! No feature is on by default. Without a database driver feature the crate still compiles, but
//! it exposes only the pure types (ids, statuses, errors, configuration, the tenant scope and the
//! resolver traits); the provider, the registry, provisioning and the commands need a driver.
//!
//! | Feature | Effect |
//! |---|---|
//! | `postgres` | PostgreSQL provisioning (`CREATE DATABASE`, `DROP DATABASE`), the advisory migration lock and a `postgres://` template. Enables `laravel-rust/database-postgres`. |
//! | `sqlite` | SQLite provisioning (one file per tenant) and the file migration lock. Enables `laravel-rust/database-sqlite`. |
//! | `mysql` | Reserved. It only enables `laravel-rust/database-mysql` so the crate compiles. A MySQL or MariaDB template is refused at boot with [`BootCheckError::TemplateConnectionUnusable`]. |
//! | `redis` | Enables `laravel-rust/redis`, which the optional tenant lookup cache needs outside `local` and `testing` (`TENANCY_LOOKUP_CACHE_TTL`). |
//! | `s3` | Reserved. It only enables `laravel-rust/s3`. Nothing in tenantkit uses S3 yet. |
//!
//! ## Quick start
//!
//! The example compiles but is not run (it needs a database). The guides in the crate's `docs/`
//! directory walk through the same steps with a working application.
//!
//! ```toml
//! [dependencies]
//! laravel-rust = { version = "0.5", features = ["database-sqlite"] }
//! laravel-tenantkit = { version = "0.2", features = ["sqlite"] }
//! ```
//!
//! ```env
//! DB_CONNECTION=sqlite
//! DATABASE_URL=sqlite://storage/central.sqlite?mode=rwc
//! DB_QUEUE_CONNECTION=sqlite
//! TENANCY_CENTRAL_DOMAINS=app.test
//! ```
//!
//! ```no_run
//! # #[cfg(any(feature = "postgres", feature = "sqlite"))]
//! # mod quickstart {
//! use std::sync::Arc;
//!
//! use laravel::Application;
//! use laravel::console::{Console, command};
//! use laravel::container::Inject;
//! use laravel::db;
//! use tenantkit::{
//!     CreateTenant, DomainName, Provisioning, TenancyServiceProvider, TenantId, TenantRepository,
//!     tenancy,
//! };
//!
//! // Your tenant migrations live in `database/tenant_migrations/`. They are compiled into the
//! // binary and handed to the provider. They are never passed to `with_migrations`.
//! //
//! //     laravel::db::migrations!(fn tenant_migrations = "database/tenant_migrations");
//! # fn tenant_migrations() -> laravel::db::Migrations { laravel::db::Migrations::default() }
//!
//! /// Registers tenantkit: services, central migrations, commands and the identification
//! /// middleware.
//! pub fn configure() -> laravel::foundation::ApplicationBuilder {
//!     Application::configure().with_providers(|providers| {
//!         providers.add(TenancyServiceProvider::new(tenant_migrations()));
//!     })
//! }
//!
//! /// Creates a tenant: central row, database, tenant migrations, then `ready`.
//! pub async fn onboard(provisioning: Inject<Provisioning>) -> laravel::Result<()> {
//!     provisioning
//!         .create(CreateTenant {
//!             id: TenantId::parse("acme")?,
//!             domains: vec![DomainName::parse("acme.app.test")?],
//!             data: serde_json::json!({}),
//!         })
//!         .await?;
//!     Ok(())
//! }
//!
//! /// Runs code for one tenant outside a request. Inside `tenancy::run`, the default connection
//! /// is that tenant's database, and no connection is named anywhere.
//! #[command("projects:count")]
//! pub async fn count_projects(
//!     id: TenantId,
//!     console: &mut Console,
//!     tenants: Inject<dyn TenantRepository>,
//! ) -> laravel::Result<()> {
//!     let Some(tenant) = tenants.find(&id).await? else {
//!         console.error(format!("tenant `{id}` was not found"));
//!         return Ok(());
//!     };
//!     let count = tenancy::run(Arc::new(tenant), async {
//!         db::query!("SELECT COUNT(*) FROM projects").scalar::<i64>().await
//!     })
//!     .await??;
//!     console.line(format!("{id}: {} projects", count.unwrap_or(0)));
//!     Ok(())
//! }
//! # }
//! # fn main() {}
//! ```
//!
//! In a request handler you do not call [`tenancy::run`]: the identification middleware already
//! did. The handler reads [`tenancy::current`] when it needs the tenant and queries the default
//! connection.
//!
//! ## Where to go next
//!
//! * `docs/quickstart.md`: install, configure, create a tenant, serve it.
//! * `docs/configuration.md`: every `TENANCY_*` variable, the connection budget and every boot
//!   error.
//! * `docs/upgrade.md`: from 0.1 to 0.2.
//! * `docs/limits-and-operations.md`: what tenantkit does not do and how to run it safely.
//!
//! The concepts behind the crate are in `PROJECT.md` and the decisions in `docs/adr/` of the
//! repository.
#![forbid(unsafe_code)]

/// Compiles the items only when a database driver feature is enabled. The framework's `database`
/// feature does not compile without a driver, so everything that touches `laravel::db` is gated.
#[allow(unused_macros)]
macro_rules! cfg_db {
    ($($item:item)*) => { $( #[cfg(any(feature = "postgres", feature = "mysql", feature = "sqlite"))] $item )* };
}

mod admitted;
mod authorize;
pub mod bootstrap;
pub mod carrier;
mod config;
mod domain;
mod error;
mod gate;
mod id;
mod identify;
mod middleware;
pub mod naming;
pub mod resolve;
mod status;
pub mod tenancy;
mod tenant;
pub mod util;

cfg_db! {
    mod active;
    pub mod boot;
    pub mod commands;
    pub mod database;
    mod domain_gate;
    mod domains;
    pub mod events;
    mod lifecycle;
    pub mod migrate;
    mod migrations;
    pub mod provision;
    pub mod provider;
    pub mod registry;
    pub mod repository;
}

pub use authorize::{Authorization, Authorizer};
pub use bootstrap::{Bootstrapper, ScopedFuture};
pub use carrier::ContextCarrier;
pub use config::{ConnectionBudget, TenancyConfig};
pub use domain::DomainName;
pub use error::{BootCheckError, TenancyError};
pub use gate::SuspendedStatus;
pub use id::TenantId;
pub use identify::{Identification, Identified};
pub use middleware::{central_only, identify_tenant, tenant_only};
pub use resolve::{
    ChainMode, HostPolicy, Resolution, Resolver, ResolverChain, ResolverChainBuilder,
    normalize_host,
};
pub use status::{Strategy, TenantStatus};
pub use tenancy::Tenancy;
pub use tenant::{NewTenant, Tenant, TenantRef};

cfg_db! {
    pub use boot::{BootInputs, BootWarning, run_boot_checks};
    pub use database::DatabaseBootstrapper;
    pub use domains::Domains;
    pub use lifecycle::{DeleteConfirmation, Lifecycle};
    pub use provider::TenancyServiceProvider;
    pub use migrate::{MigrationLock, SqliteFileLock, TenantMigrator};
    pub use migrations::central_migrations;
    pub use provision::{
        CreateTenant, DropConfirmation, Provisioner, Provisioning, ProvisioningState,
        ProvisioningStep, TenantSeeder,
    };
    pub use registry::{
        ConnectionRegistry, ConnectionSink, Fingerprint, Lease, TargetResolver, TemplateTargets,
        TenantTarget,
    };
    pub use repository::{SqlTenantRepository, TenantRepository};
    pub use resolve::{DomainResolver, HeaderResolver, PathResolver, SubdomainResolver};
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
