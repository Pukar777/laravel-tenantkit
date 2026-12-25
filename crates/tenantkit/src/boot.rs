//! The boot checks: pure functions that refuse an unsafe tenancy configuration (INV-3).

mod hosts;
mod lookup;
mod untrusted;

use std::collections::HashSet;

use laravel::config::Config;
use laravel::config::cache::{DatabaseStore, StoreConfig};
use laravel::config::queue::ConnectionConfig as QueueConnection;
use laravel::config::session::Driver as SessionDriver;
use laravel::db::{Driver, Migrations};
use laravel_database::db::migrations::MigrationsInternals as _;

use crate::config::TenancyConfig;
use crate::error::BootCheckError;
use crate::gate::SuspendedStatus;

pub(crate) use hosts::shared_hosts;
pub(crate) use untrusted::is_dev_environment;

/// What the boot checks read. Everything is borrowed, so the checks run without an application.
#[derive(Debug)]
pub struct BootInputs<'a> {
    /// The application's final configuration.
    pub config: &'a Config,
    /// The tenancy section.
    pub tenancy: &'a TenancyConfig,
    /// The migrations registered on the application.
    pub app_migrations: &'a Migrations,
    /// The tenant migration set given to the provider.
    pub tenant_migrations: &'a Migrations,
    /// The SQL dialect of the template connection.
    pub template_driver: Driver,
    /// Whether the template connection is configured with a URL (not typed options).
    pub template_is_url: bool,
    /// Names of the resolvers in the chain that a client can forge (header, path).
    pub untrusted_resolvers: &'a [&'a str],
    /// Whether an [`Authorizer`](crate::Authorizer) is registered.
    pub authorizer: bool,
    /// Whether tenants found by trusted resolvers are to be authorized too.
    pub authorize_trusted: bool,
    /// Whether the bound `dyn TenantRepository` invalidates the lookup cache when it writes
    /// ([`TenantRepository::fences_lookups`](crate::TenantRepository::fences_lookups)). Read only
    /// while `TENANCY_LOOKUP_CACHE_TTL` is above 0.
    pub repository_fences_lookups: bool,
}

/// A configuration that boots but deserves attention. The provider logs each warning at `warn`
/// level and carries on; it never stops boot.
///
/// New warnings can be added in a minor release, so match with a wildcard arm.
#[derive(Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum BootWarning {
    /// No central domain is configured. With the identification middleware installed this is an
    /// error ([`BootCheckError::CentralDomainsMissing`]) instead, so the warning appears only
    /// with `TENANCY_INSTALL_MIDDLEWARE=false`.
    NoCentralDomains,
    /// Untrusted resolvers run **without an authorizer**, because
    /// `TENANCY_ALLOW_UNAUTHORIZED_UNTRUSTED_RESOLVERS_IN_DEV` is set in a local or testing
    /// environment: any client can pick any tenant.
    UnauthorizedUntrustedResolvers {
        /// Names of the untrusted resolvers.
        resolvers: Vec<String>,
    },
    /// The pool capacity is below the expected number of simultaneously active tenants
    /// (`TENANCY_EXPECTED_ACTIVE_TENANTS`). Tenants beyond the capacity are served, but their
    /// pools are closed and reopened as requests alternate, which costs a reconnect on the
    /// next cold query.
    CapacityBelowExpected {
        /// The computed or configured capacity.
        capacity: usize,
        /// The expected number of simultaneously active tenants.
        expected: usize,
    },
    /// The lookup cache is on a `memory` store, which each process has of its own: a write in
    /// one process does not invalidate the others. Accepted only in `local` and `testing`.
    LookupCacheProcessLocal,
}

/// Runs every check, in order, and returns the warnings when none fails.
///
/// The checks, in the order they run:
///
/// 1. the central connection exists ([`BootCheckError::CentralConnectionMissing`]);
/// 2. the default connection is the central one ([`BootCheckError::DefaultConnectionNotCentral`]);
/// 3. a `database` queue, cache store or session driver **in use** is pinned explicitly to the
///    central connection (queue, then cache, then session). For the cache, every store a
///    failover store falls back to is checked, at any depth, and a database store's lock
///    connection must be unset or the central one
///    ([`BootCheckError::CacheLockConnectionNotCentral`]). A `sync`, `memory`, `redis` or
///    `cookie` driver needs no pin;
/// 4. the tenant migrations are not registered on the application
///    ([`BootCheckError::TenantMigrationsRegisteredOnApp`]);
/// 5. the template connection is usable: a URL for PostgreSQL, and not MySQL or MariaDB
///    ([`BootCheckError::TemplateConnectionUnusable`]);
/// 6. a central domain exists while the provider installs the identification middleware
///    ([`BootCheckError::CentralDomainsMissing`]);
/// 7. every shared host is a host name ([`BootCheckError::SharedHostInvalid`]) and none is a
///    central domain ([`BootCheckError::SharedHostIsCentral`]);
/// 8. an authorizer exists when identification needs one: for an untrusted resolver, unless the
///    development flag is set in a local or testing environment, and always for authorized
///    trusted resolutions ([`BootCheckError::AuthorizerMissing`]);
/// 9. the suspended status is 403 or 503 ([`BootCheckError::SuspendedStatusInvalid`]);
/// 10. only with `TENANCY_LOOKUP_CACHE_TTL` above 0: the two lifetimes are in range
///     ([`BootCheckError::LookupCacheTtlInvalid`]), the store is `redis`, or `memory` in a local
///     or testing environment ([`BootCheckError::LookupCacheStoreRefused`]), the application has
///     a key ([`BootCheckError::LookupCacheKeyMissing`]) and the repository fences the cache
///     ([`BootCheckError::LookupCacheRepositoryUnfenced`]).
///
/// No error text holds a connection URL, a password or the value of an environment variable.
///
/// # Errors
///
/// The first failing check.
pub fn run_boot_checks(inputs: &BootInputs<'_>) -> Result<Vec<BootWarning>, BootCheckError> {
    let central = central_name(inputs);
    check_connections(inputs, central)?;
    check_pins(inputs.config, central)?;
    check_tenant_migrations(inputs)?;
    check_template(inputs)?;
    if inputs.tenancy.install_middleware && inputs.tenancy.central_domains.is_empty() {
        return Err(BootCheckError::CentralDomainsMissing);
    }
    hosts::check(inputs.tenancy)?;
    let unauthorized = untrusted::check(inputs)?;
    SuspendedStatus::try_from(inputs.tenancy.suspended_status)?;
    let process_local = lookup::check(inputs)?;
    let mut warnings = warnings(inputs.tenancy);
    warnings.extend(unauthorized);
    warnings.extend(process_local);
    Ok(warnings)
}

fn central_name<'a>(inputs: &'a BootInputs<'_>) -> &'a str {
    inputs
        .tenancy
        .central_connection_name(&inputs.config.database.default)
}

fn check_connections(inputs: &BootInputs<'_>, central: &str) -> Result<(), BootCheckError> {
    let database = &inputs.config.database;
    if !database.connections.contains_key(central) {
        return Err(BootCheckError::CentralConnectionMissing {
            name: central.to_owned(),
        });
    }
    if database.default != central {
        return Err(BootCheckError::DefaultConnectionNotCentral {
            default: database.default.clone(),
            central: central.to_owned(),
        });
    }
    Ok(())
}

/// R10: a connection is pinned when it names the central connection exactly. `None` means "the
/// default connection at call time", which is the tenant's inside a tenant scope.
fn is_pinned(found: Option<&str>, central: &str) -> bool {
    found == Some(central)
}

fn check_pins(config: &Config, central: &str) -> Result<(), BootCheckError> {
    check_queue(config, central)?;
    check_cache(config, central)?;
    check_session(config, central)
}

fn check_queue(config: &Config, central: &str) -> Result<(), BootCheckError> {
    let queue = &config.queue.default;
    if let Some(QueueConnection::Database(database)) = config.queue.connections.get(queue)
        && !is_pinned(database.connection.as_deref(), central)
    {
        return Err(BootCheckError::QueueConnectionNotCentral {
            queue: queue.clone(),
            found: database.connection.clone(),
            central: central.to_owned(),
        });
    }
    Ok(())
}

/// Checks the default cache store and every store a failover store falls back to, however deep
/// the chain: the framework follows a failover chain with no limit (`laravel-rust-cache`
/// `cache.rs`, `Cache::create_store`), so a limit here would let a deep chain hide an unpinned
/// store. Each store is checked once, so a cycle ends. The walk is a loop over a work list, not
/// a recursion, so a long chain cannot overflow the stack.
fn check_cache(config: &Config, central: &str) -> Result<(), BootCheckError> {
    let mut visited = HashSet::new();
    let mut pending = vec![config.cache.default.as_str()];
    while let Some(name) = pending.pop() {
        if !visited.insert(name) {
            continue;
        }
        match config.cache.stores.get(name) {
            Some(StoreConfig::Database(store)) => check_database_store(name, store, central)?,
            // Reversed, so the members are checked in their configured order.
            Some(StoreConfig::Failover(failover)) => {
                pending.extend(failover.stores.iter().rev().map(String::as_str));
            }
            _ => {}
        }
    }
    Ok(())
}

/// A database cache store keeps its values and its locks on the central connection. An unset
/// lock connection follows the store's own, which is pinned.
fn check_database_store(
    name: &str,
    store: &DatabaseStore,
    central: &str,
) -> Result<(), BootCheckError> {
    if !is_pinned(store.connection.as_deref(), central) {
        return Err(BootCheckError::CacheConnectionNotCentral {
            store: name.to_owned(),
            found: store.connection.clone(),
            central: central.to_owned(),
        });
    }
    match store.lock_connection.as_deref() {
        Some(lock) if lock != central => Err(BootCheckError::CacheLockConnectionNotCentral {
            store: name.to_owned(),
            found: lock.to_owned(),
            central: central.to_owned(),
        }),
        _ => Ok(()),
    }
}

fn check_session(config: &Config, central: &str) -> Result<(), BootCheckError> {
    let session = &config.session;
    if session.driver == SessionDriver::Database
        && !is_pinned(session.connection.as_deref(), central)
    {
        return Err(BootCheckError::SessionConnectionNotCentral {
            found: session.connection.clone(),
            central: central.to_owned(),
        });
    }
    Ok(())
}

/// A tenant migration registered on the application would also run on the central database.
fn check_tenant_migrations(inputs: &BootInputs<'_>) -> Result<(), BootCheckError> {
    let on_app = inputs.app_migrations.by_name();
    // `by_name` is a `BTreeMap`, so the names come out sorted.
    let names: Vec<String> = inputs
        .tenant_migrations
        .by_name()
        .into_keys()
        .filter(|name| on_app.contains_key(name))
        .map(str::to_owned)
        .collect();
    if names.is_empty() {
        Ok(())
    } else {
        Err(BootCheckError::TenantMigrationsRegisteredOnApp { names })
    }
}

fn check_template(inputs: &BootInputs<'_>) -> Result<(), BootCheckError> {
    let reason = match inputs.template_driver {
        Driver::Postgres if !inputs.template_is_url => {
            "a PostgreSQL template must be configured with a URL, see the quickstart"
        }
        Driver::MySql | Driver::MariaDb => {
            "MySQL and MariaDB are not supported in tenantkit 0.1; use PostgreSQL or SQLite"
        }
        Driver::Postgres | Driver::Sqlite => return Ok(()),
    };
    let database = &inputs.config.database.default;
    Err(BootCheckError::TemplateConnectionUnusable {
        name: inputs.tenancy.template_connection_name(database).to_owned(),
        reason: reason.to_owned(),
    })
}

fn warnings(tenancy: &TenancyConfig) -> Vec<BootWarning> {
    let mut warnings = Vec::new();
    if tenancy.central_domains.is_empty() {
        warnings.push(BootWarning::NoCentralDomains);
    }
    let capacity = tenancy.capacity();
    if let Some(expected) = tenancy.expected_active_tenants
        && capacity < expected
    {
        warnings.push(BootWarning::CapacityBelowExpected { capacity, expected });
    }
    warnings
}

#[cfg(test)]
mod tests;
