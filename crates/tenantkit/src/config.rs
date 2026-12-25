//! The `tenancy` configuration section.

use laravel::time::ExactDuration;

/// Tenancy settings, read from `TENANCY_*` environment variables.
///
/// The provider discovers this section by itself; read it with `Section<TenancyConfig>` or
/// `config.get::<TenancyConfig>()`. A variable with a value that does not parse (for example
/// `TENANCY_INSTANCES=two`) is recorded by the framework's `Env`, which stops the application at
/// startup instead of keeping the default. The variables are listed with their defaults in
/// `docs/configuration.md`.
///
/// The `Section` derive generates `Default` and `from_env`, so no `Default` is derived here.
#[derive(Debug, Clone, laravel::config::Section)]
pub struct TenancyConfig {
    /// Name of the central connection. Env `TENANCY_CENTRAL_CONNECTION`. Unset means the
    /// database default connection.
    #[env("TENANCY_CENTRAL_CONNECTION")]
    pub central_connection: Option<String>,

    /// Connection used as the template for tenant connections and for provisioning. Env
    /// `TENANCY_TEMPLATE_CONNECTION`. Unset means the central connection.
    #[env("TENANCY_TEMPLATE_CONNECTION")]
    pub template_connection: Option<String>,

    /// Hosts served as the central application. Env `TENANCY_CENTRAL_DOMAINS`, comma-separated.
    /// Default: none.
    #[env("TENANCY_CENTRAL_DOMAINS", separator = ",")]
    pub central_domains: Vec<String>,

    /// Hosts such as `api.example.com` that serve tenants named by a header or a path, never by
    /// the host itself. Env `TENANCY_SHARED_HOSTS`, comma-separated bare host names. Default:
    /// none. A shared host may be under a central domain, but may not be one.
    #[env("TENANCY_SHARED_HOSTS", separator = ",")]
    pub shared_hosts: Vec<String>,

    /// Maximum connections in each tenant's pool. Env `TENANCY_POOL_MAX_CONNECTIONS`. Default 2.
    #[env("TENANCY_POOL_MAX_CONNECTIONS", default = 2)]
    pub pool_max_connections: u32,

    /// How long an idle tenant connection is kept. Env `TENANCY_POOL_IDLE_TIMEOUT`, in seconds.
    /// Default 60.
    #[env("TENANCY_POOL_IDLE_TIMEOUT", seconds, default = 60)]
    pub pool_idle_timeout: ExactDuration,

    /// Cap on simultaneously open tenant pools. Env `TENANCY_MAX_ACTIVE_POOLS`. Unset means the
    /// cap is computed from the connection budget (see [`TenancyConfig::budget`]). A value of 0
    /// is treated as 1.
    ///
    /// The cap is soft: a pool with a request in flight is never closed to make room, so under
    /// load more pools than this can be open until the requests finish.
    #[env("TENANCY_MAX_ACTIVE_POOLS")]
    pub max_active_pools: Option<usize>,

    /// The database server's `max_connections`. Env `TENANCY_SERVER_MAX_CONNECTIONS`. Default 100.
    #[env("TENANCY_SERVER_MAX_CONNECTIONS", default = 100)]
    pub server_max_connections: u32,

    /// Connections kept for superusers, migrations and monitoring. Env
    /// `TENANCY_RESERVED_CONNECTIONS`. Default 3.
    #[env("TENANCY_RESERVED_CONNECTIONS", default = 3)]
    pub reserved_connections: u32,

    /// Number of application instances sharing the server. Env `TENANCY_INSTANCES`. Default 1.
    #[env("TENANCY_INSTANCES", default = 1)]
    pub instances: u32,

    /// Expected number of simultaneously active tenants, used only to warn when it exceeds the
    /// computed capacity. Env `TENANCY_EXPECTED_ACTIVE_TENANTS`. Default: unset.
    #[env("TENANCY_EXPECTED_ACTIVE_TENANTS")]
    pub expected_active_tenants: Option<usize>,

    /// Directory for SQLite tenant files, relative to the storage path. Env
    /// `TENANCY_SQLITE_DIRECTORY`. Default `tenants`.
    #[env("TENANCY_SQLITE_DIRECTORY", default = "tenants")]
    pub sqlite_directory: String,

    /// Allows destructive operations such as dropping a tenant's database. Env
    /// `TENANCY_ALLOW_DESTRUCTIVE`. Default `false`.
    #[env("TENANCY_ALLOW_DESTRUCTIVE", default = false)]
    pub allow_destructive: bool,

    /// The HTTP status a suspended tenant is answered with: 403 or 503. Env
    /// `TENANCY_SUSPENDED_STATUS`. Default 403. Any other value stops boot
    /// ([`BootCheckError::SuspendedStatusInvalid`](crate::BootCheckError::SuspendedStatusInvalid)).
    #[env("TENANCY_SUSPENDED_STATUS", default = 403)]
    pub suspended_status: u16,

    /// Whether the provider installs the identification middleware itself. Env
    /// `TENANCY_INSTALL_MIDDLEWARE`. Default `true`.
    #[env("TENANCY_INSTALL_MIDDLEWARE", default = true)]
    pub install_middleware: bool,

    /// **For local development and tests only.** Lets header and path resolvers run without an
    /// [`Authorizer`](crate::Authorizer), so any client can pick any tenant. It works only when
    /// `APP_ENV` is `local` or `testing`; anywhere else boot still fails. With an authorizer it
    /// does nothing. Env `TENANCY_ALLOW_UNAUTHORIZED_UNTRUSTED_RESOLVERS_IN_DEV`. Default
    /// `false`.
    #[env(
        "TENANCY_ALLOW_UNAUTHORIZED_UNTRUSTED_RESOLVERS_IN_DEV",
        default = false
    )]
    pub allow_unauthorized_untrusted_resolvers_in_dev: bool,

    /// How long identification may answer from the lookup cache, in seconds. Env
    /// `TENANCY_LOOKUP_CACHE_TTL`. Default 0: the cache is **off**. At most 3600.
    ///
    /// It is also the longest a stale answer can live when an invalidation is lost; see
    /// `docs/limits-and-operations.md`.
    #[env("TENANCY_LOOKUP_CACHE_TTL", seconds, default = 0)]
    pub lookup_cache_ttl: ExactDuration,

    /// How long "there is no such tenant" is cached, in seconds. Env
    /// `TENANCY_LOOKUP_CACHE_NEGATIVE_TTL`. Default 5; 0 caches no misses; at most 60. Never
    /// longer than [`lookup_cache_ttl`](Self::lookup_cache_ttl).
    #[env("TENANCY_LOOKUP_CACHE_NEGATIVE_TTL", seconds, default = 5)]
    pub lookup_cache_negative_ttl: ExactDuration,

    /// The cache store of the lookup cache. Env `TENANCY_LOOKUP_CACHE_STORE`. Unset means the
    /// application's default store. It must be a `redis` store (`memory` is accepted only in
    /// `local` and `testing`).
    #[env("TENANCY_LOOKUP_CACHE_STORE")]
    pub lookup_cache_store: Option<String>,
}

impl TenancyConfig {
    /// The central connection name: the configured one, else `database_default`.
    #[must_use]
    pub fn central_connection_name<'a>(&'a self, database_default: &'a str) -> &'a str {
        self.central_connection
            .as_deref()
            .unwrap_or(database_default)
    }

    /// The template connection name: the configured one, else the central connection.
    #[must_use]
    pub fn template_connection_name<'a>(&'a self, database_default: &'a str) -> &'a str {
        self.template_connection
            .as_deref()
            .unwrap_or_else(|| self.central_connection_name(database_default))
    }

    /// The connection budget described by this configuration.
    #[must_use]
    pub fn budget(&self) -> ConnectionBudget {
        ConnectionBudget {
            server_max_connections: self.server_max_connections,
            reserved: self.reserved_connections,
            instances: self.instances,
            per_tenant: self.pool_max_connections,
        }
    }

    /// Maximum number of simultaneously open tenant pools: `max_active_pools` (at least 1) when
    /// set, else [`ConnectionBudget::capacity`].
    #[must_use]
    pub fn capacity(&self) -> usize {
        match self.max_active_pools {
            Some(cap) => cap.max(1),
            None => self.budget().capacity(),
        }
    }
}

/// How many tenant pools fit on the database server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConnectionBudget {
    /// The server's `max_connections`.
    pub server_max_connections: u32,
    /// Connections kept back for other uses.
    pub reserved: u32,
    /// Application instances sharing the server.
    pub instances: u32,
    /// Maximum connections per tenant pool.
    pub per_tenant: u32,
}

impl ConnectionBudget {
    /// `floor(0.8 * (server_max - reserved) / (instances * per_tenant))`, computed with integers
    /// as `(8 * (server_max - reserved)) / (10 * instances * per_tenant)`.
    ///
    /// Subtraction saturates, `instances` and `per_tenant` count as at least 1, and the result is
    /// never below 1.
    #[must_use]
    pub const fn capacity(&self) -> usize {
        // Widen to u128 so `10 * instances * per_tenant` and `8 * available` cannot overflow.
        let available = self.server_max_connections.saturating_sub(self.reserved) as u128;
        let instances = if self.instances == 0 {
            1
        } else {
            self.instances
        } as u128;
        let per_tenant = if self.per_tenant == 0 {
            1
        } else {
            self.per_tenant
        } as u128;
        let capacity = (8 * available) / (10 * instances * per_tenant);
        if capacity == 0 {
            1
        } else if capacity > usize::MAX as u128 {
            usize::MAX
        } else {
            capacity as usize
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]
    use std::time::Duration;

    use laravel::config::Env;

    use super::{ConnectionBudget, TenancyConfig};

    fn budget(server_max: u32, reserved: u32, instances: u32, per_tenant: u32) -> ConnectionBudget {
        ConnectionBudget {
            server_max_connections: server_max,
            reserved,
            instances,
            per_tenant,
        }
    }

    #[test]
    fn defaults_are_the_documented_ones() {
        let config = TenancyConfig::default();
        assert_eq!(config.central_connection, None);
        assert_eq!(config.template_connection, None);
        assert!(config.central_domains.is_empty());
        assert!(config.shared_hosts.is_empty());
        assert_eq!(config.pool_max_connections, 2);
        assert_eq!(config.pool_idle_timeout, Duration::from_secs(60));
        assert_eq!(config.max_active_pools, None);
        assert_eq!(config.server_max_connections, 100);
        assert_eq!(config.reserved_connections, 3);
        assert_eq!(config.instances, 1);
        assert_eq!(config.expected_active_tenants, None);
        assert_eq!(config.sqlite_directory, "tenants");
        assert!(!config.allow_destructive);
        assert_eq!(config.suspended_status, 403);
        assert!(config.install_middleware);
        assert!(!config.allow_unauthorized_untrusted_resolvers_in_dev);
        assert!(
            config.lookup_cache_ttl.is_zero(),
            "the cache is off by default"
        );
        assert_eq!(config.lookup_cache_negative_ttl, Duration::from_secs(5));
        assert_eq!(config.lookup_cache_store, None);
    }

    #[test]
    fn default_capacity_is_38() {
        assert_eq!(TenancyConfig::default().capacity(), 38);
        assert_eq!(TenancyConfig::default().budget(), budget(100, 3, 1, 2));
    }

    #[test]
    fn budget_examples() {
        assert_eq!(budget(100, 3, 1, 2).capacity(), 38);
        assert_eq!(budget(100, 3, 2, 2).capacity(), 19);
        assert_eq!(budget(500, 3, 1, 2).capacity(), 198);
        assert_eq!(budget(10, 3, 1, 5).capacity(), 1);
        assert_eq!(budget(3, 3, 1, 2).capacity(), 1);
        assert_eq!(budget(2, 3, 1, 2).capacity(), 1);
        assert!(budget(100, 3, 1, 0).capacity() >= 1);
        assert!(budget(100, 3, 0, 2).capacity() >= 1);
        assert!(budget(100, 3, 0, 0).capacity() >= 1);
        assert_eq!(
            budget(100, 3, 1, 0).capacity(),
            budget(100, 3, 1, 1).capacity()
        );
        assert_eq!(
            budget(100, 3, 0, 2).capacity(),
            budget(100, 3, 1, 2).capacity()
        );
        // Large values must not overflow.
        assert!(budget(u32::MAX, 0, 1, 1).capacity() >= 1);
        assert!(budget(u32::MAX, 0, u32::MAX, u32::MAX).capacity() >= 1);
    }

    #[test]
    fn explicit_max_active_pools_overrides_the_budget() {
        let config = TenancyConfig {
            max_active_pools: Some(7),
            ..TenancyConfig::default()
        };
        assert_eq!(config.capacity(), 7);
    }

    #[test]
    fn zero_max_active_pools_is_clamped_to_one() {
        let config = TenancyConfig {
            max_active_pools: Some(0),
            ..TenancyConfig::default()
        };
        assert_eq!(config.capacity(), 1);
    }

    #[test]
    fn connection_names_fall_back_to_the_database_default() {
        let config = TenancyConfig::default();
        assert_eq!(config.central_connection_name("sqlite"), "sqlite");
        assert_eq!(config.template_connection_name("sqlite"), "sqlite");

        let config = TenancyConfig {
            central_connection: Some("central".to_owned()),
            ..TenancyConfig::default()
        };
        assert_eq!(config.central_connection_name("sqlite"), "central");
        assert_eq!(config.template_connection_name("sqlite"), "central");

        let config = TenancyConfig {
            central_connection: Some("central".to_owned()),
            template_connection: Some("tpl".to_owned()),
            ..TenancyConfig::default()
        };
        assert_eq!(config.template_connection_name("sqlite"), "tpl");
    }

    #[test]
    fn reads_env_with_prefix_and_separator() {
        let env: Env = [
            ("TENANCY_CENTRAL_DOMAINS", "a.test,b.test"),
            ("TENANCY_SHARED_HOSTS", "api.a.test, api.b.test,"),
            ("TENANCY_POOL_MAX_CONNECTIONS", "4"),
            ("TENANCY_POOL_IDLE_TIMEOUT", "30"),
            ("TENANCY_MAX_ACTIVE_POOLS", "7"),
            ("TENANCY_ALLOW_DESTRUCTIVE", "true"),
            ("TENANCY_LOOKUP_CACHE_TTL", "30"),
            ("TENANCY_LOOKUP_CACHE_NEGATIVE_TTL", "0"),
            ("TENANCY_LOOKUP_CACHE_STORE", "redis"),
        ]
        .into_iter()
        .collect();
        let config = TenancyConfig::from_env(&env);
        assert_eq!(
            config.central_domains,
            vec!["a.test".to_owned(), "b.test".to_owned()]
        );
        assert_eq!(config.shared_hosts, ["api.a.test", "api.b.test"]);
        assert_eq!(config.pool_max_connections, 4);
        assert_eq!(config.pool_idle_timeout, Duration::from_secs(30));
        assert_eq!(config.max_active_pools, Some(7));
        assert!(config.allow_destructive);
        assert_eq!(config.lookup_cache_ttl, Duration::from_secs(30));
        assert!(config.lookup_cache_negative_ttl.is_zero());
        assert_eq!(config.lookup_cache_store.as_deref(), Some("redis"));
        // Untouched fields keep their defaults.
        assert_eq!(config.server_max_connections, 100);
        assert!(config.install_middleware);
    }
}
