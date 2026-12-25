//! Error types of tenantkit.
//!
//! # Rules every variant follows
//!
//! * Only 4xx messages reach an HTTP client (the framework shows the message of a client error
//!   and hides the message of a server error). Every 4xx text is therefore generic: it never
//!   contains a tenant id, a host, a resolver name, a path or a SQL fragment.
//! * 5xx texts go to logs and to the CLI only.
//! * **No variant may carry or print a connection URL, a password, a host header or a SQL
//!   fragment.** Callers that wrap a driver error must scrub it first.

use crate::status::TenantStatus;
use crate::util::scrub;

/// Errors raised by tenantkit.
///
/// Variants without an explicit status map to HTTP 500.
#[derive(Debug, thiserror::Error, laravel::errors::Status)]
#[non_exhaustive]
pub enum TenancyError {
    /// Code asked for the current tenant but none is in scope. A programming error (500).
    #[error(
        "no tenant is in scope; tenant code must run in a tenant request or inside `tenantkit::tenancy::run`, and a central host cannot serve a tenant-only handler (see limits-and-operations.md, \"Identification\")"
    )]
    NoTenant,

    /// The `PathResolver` was asked about a request with no matched route (500): a programming
    /// error. `identify_tenant` was installed as global middleware, or the resolver was called by
    /// hand.
    #[error(
        "the path resolver found no matched route; with a path resolver, identify_tenant must be route middleware, not global middleware"
    )]
    PathWithoutRoute,

    /// The tenant lookup cache could not be invalidated (503): cached lookups may be stale for
    /// at most `TENANCY_LOOKUP_CACHE_TTL`. Only
    /// [`invalidate_lookups`](crate::TenantRepository::invalidate_lookups) returns it; a write
    /// never fails because of the cache.
    #[error("the tenant lookup cache could not be invalidated")]
    #[status(503)]
    LookupCacheUnavailable,

    /// A string is not a valid [`TenantId`](crate::TenantId) (422). `reason` is a fixed text; the
    /// rejected input is never included.
    #[error("invalid tenant id: {reason}")]
    #[status(422)]
    InvalidTenantId {
        /// Fixed, input-independent explanation of the rule that failed.
        reason: &'static str,
    },

    /// A string is not a valid [`DomainName`](crate::DomainName) (422). The rejected input is
    /// never included.
    #[error("invalid domain name: {reason}")]
    #[status(422)]
    InvalidDomain {
        /// Fixed, input-independent explanation of the rule that failed.
        reason: &'static str,
    },

    /// A string is not a known tenant status or strategy (422).
    #[error("invalid tenant status")]
    #[status(422)]
    InvalidStatus,

    /// No such tenant (404). The text is generic on purpose so it does not reveal whether an id
    /// or a host exists.
    #[error("not found")]
    #[status(404)]
    TenantNotFound,

    /// The tenant exists but is not serving requests, for example while provisioning (503). A
    /// suspended tenant is [`TenantSuspended`](Self::TenantSuspended) unless
    /// `TENANCY_SUSPENDED_STATUS=503`. `status` is for logs; the text is generic.
    #[error("service unavailable")]
    #[status(503)]
    TenantUnavailable {
        /// The tenant's current status.
        status: TenantStatus,
    },

    /// The tenant is suspended (403). The text does not say so.
    /// `TENANCY_SUSPENDED_STATUS=503` answers [`TenantUnavailable`](Self::TenantUnavailable)
    /// instead.
    #[error("access refused")]
    #[status(403)]
    TenantSuspended,

    /// More than one identification source matched and they disagree (400). `sources` names the
    /// resolvers for logs; the text is generic.
    #[error("ambiguous tenant identification")]
    #[status(400)]
    AmbiguousTenant {
        /// Names of the resolvers that matched.
        sources: Vec<&'static str>,
    },

    /// A tenant claimed by an untrusted source (a header or a path) and the
    /// [`Authorizer`](crate::Authorizer) found nobody logged in (401). The text is generic.
    #[error("unauthenticated")]
    #[status(401)]
    Unauthenticated,

    /// The [`Authorizer`](crate::Authorizer) denied the request for this tenant (403). The text
    /// is generic.
    #[error("forbidden")]
    #[status(403)]
    Forbidden,

    /// A tenant with this id already exists (409).
    #[error("tenant already exists")]
    #[status(409)]
    AlreadyExists,

    /// The domain is already assigned to a tenant (409).
    #[error("domain is already in use")]
    #[status(409)]
    DomainTaken,

    /// A concurrent change won the race (409), for example a status transition whose
    /// precondition no longer holds.
    #[error("conflicting concurrent change")]
    #[status(409)]
    Conflict,

    /// A status transition that the lifecycle table forbids. A logic error (500).
    #[error("invalid status transition")]
    InvalidTransition {
        /// Status the tenant was in.
        from: TenantStatus,
        /// Status that was requested.
        to: TenantStatus,
    },

    /// A database operation failed (500). The text must not contain a connection URL or SQL.
    #[error("database error: {0}")]
    Database(String),

    /// Creating or destroying a tenant's storage failed (500).
    #[error("provisioning failed: {0}")]
    Provisioning(String),

    /// The tenant's database already exists and holds no tenantkit marker, so it is not proven
    /// to be this tenant's (500). Nothing is reused or dropped.
    #[error(
        "the tenant database already exists and holds no tenantkit marker; it was not reused or dropped (see limits-and-operations.md, \"Provisioning\")"
    )]
    OrphanUnmarked,

    /// The marker in the tenant's database names another tenant record (500). Nothing is reused
    /// or dropped.
    #[error(
        "the marker in the tenant database belongs to another tenant record; it was not reused or dropped (see limits-and-operations.md, \"Provisioning\")"
    )]
    OrphanForeign,

    /// Running tenant migrations failed (500).
    #[error("tenant migration failed: {0}")]
    Migration(String),

    /// The tenant connection registry failed (500).
    #[error("connection registry error: {0}")]
    Registry(String),

    /// The requested operation is not supported by the active strategy or driver (500).
    #[error("unsupported: {0}")]
    Unsupported(String),

    /// The configuration is invalid (500).
    #[error("configuration error: {0}")]
    Config(String),

    /// A boot check failed (500).
    #[error(transparent)]
    Boot(#[from] BootCheckError),
}

impl From<laravel::Error> for TenancyError {
    /// Maps a framework error (typically from a query) to [`TenancyError::Database`], keeping the
    /// full cause chain in the text after connection credentials and SQL were scrubbed out of it.
    ///
    /// `laravel::Error` does not implement `std::error::Error`, so `#[from]` is not possible.
    fn from(error: laravel::Error) -> Self {
        Self::Database(scrub(&format!("{error:#}")))
    }
}

impl TenancyError {
    /// A [`TenancyError::Provisioning`] from a driver, framework or I/O error. The text is
    /// scrubbed, so it never holds a connection URL, a password or SQL.
    #[cfg(any(feature = "postgres", feature = "mysql", feature = "sqlite"))]
    pub(crate) fn provisioning_from(error: &dyn std::fmt::Display) -> Self {
        Self::Provisioning(scrub(&format!("{error:#}")))
    }

    /// A [`TenancyError::Migration`] from a driver or framework error, scrubbed like
    /// [`provisioning_from`](Self::provisioning_from).
    #[cfg(any(feature = "postgres", feature = "mysql", feature = "sqlite"))]
    pub(crate) fn migration_from(error: &dyn std::fmt::Display) -> Self {
        Self::Migration(scrub(&format!("{error:#}")))
    }
}

/// A configuration problem found at boot. Always a 500-class, operator-facing error: the texts
/// name the environment variable to set and never include a connection URL or credentials.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum BootCheckError {
    /// The central connection is not defined.
    #[error(
        "the central connection `{name}` is not defined in the database configuration; define it, or set DB_CONNECTION (or TENANCY_CENTRAL_CONNECTION) to a connection that is defined"
    )]
    CentralConnectionMissing {
        /// Name of the connection that was looked up.
        name: String,
    },

    /// The default connection is not the central one, so a stray query would hit the wrong
    /// database.
    #[error(
        "the default database connection is `{default}` but the central connection is `{central}`; set DB_CONNECTION={central}"
    )]
    DefaultConnectionNotCentral {
        /// The default connection name.
        default: String,
        /// The central connection name.
        central: String,
    },

    /// The database queue driver is not pinned to the central connection.
    #[error(
        "the database queue connection `{queue}` must set DB_QUEUE_CONNECTION={central} explicitly (found {found:?})"
    )]
    QueueConnectionNotCentral {
        /// Name of the queue connection.
        queue: String,
        /// The configured database connection, if any.
        found: Option<String>,
        /// The central connection name.
        central: String,
    },

    /// The database cache store is not pinned to the central connection.
    #[error(
        "the database cache store `{store}` must set DB_CACHE_CONNECTION={central} explicitly (found {found:?})"
    )]
    CacheConnectionNotCentral {
        /// Name of the cache store.
        store: String,
        /// The configured database connection, if any.
        found: Option<String>,
        /// The central connection name.
        central: String,
    },

    /// The database cache store keeps its locks on a connection other than the central one.
    #[error(
        "the database cache store `{store}` keeps its locks on `{found}`; set DB_CACHE_LOCK_CONNECTION={central} or leave it unset"
    )]
    CacheLockConnectionNotCentral {
        /// Name of the cache store.
        store: String,
        /// The configured lock connection.
        found: String,
        /// The central connection name.
        central: String,
    },

    /// The database session driver is not pinned to the central connection.
    #[error(
        "the database session driver must set SESSION_CONNECTION={central} explicitly (found {found:?})"
    )]
    SessionConnectionNotCentral {
        /// The configured database connection, if any.
        found: Option<String>,
        /// The central connection name.
        central: String,
    },

    /// Tenant migrations were registered on the application instead of on the tenancy provider.
    #[error(
        "tenant migrations are registered on the application ({names:?}); keep them out of the central migrations (`with_migrations` and the central `migrations!` directory) and pass them only to TenancyServiceProvider::new"
    )]
    TenantMigrationsRegisteredOnApp {
        /// Names of the offending migrations.
        names: Vec<String>,
    },

    /// The template connection cannot be used to provision tenants.
    #[error(
        "the template connection `{name}` is not usable for tenant provisioning: {reason}; see configuration.md, \"Boot errors\", for the fix of each reason"
    )]
    TemplateConnectionUnusable {
        /// Name of the template connection.
        name: String,
        /// Why it is unusable. Must not contain a URL or credentials.
        reason: String,
    },

    /// The provider installs the identification middleware but no central domain is configured,
    /// so no host could be served as the central application.
    #[error(
        "no central domain is configured; set TENANCY_CENTRAL_DOMAINS to the comma-separated hosts that serve the central application (TENANCY_INSTALL_MIDDLEWARE=false is only for an application that identifies tenants itself)"
    )]
    CentralDomainsMissing,

    /// Identification needs an [`Authorizer`](crate::Authorizer) and none is registered: an
    /// untrusted resolver (header or path) is configured, or trusted resolutions are to be
    /// authorized. `resolvers` names the untrusted resolvers and can be empty in the second case.
    #[error(
        "no authorizer is configured, but identification needs one (untrusted resolvers: {resolvers:?}; it is also needed by authorize_trusted_resolutions); register one with TenancyServiceProvider::authorizer (only in the local and testing environments, TENANCY_ALLOW_UNAUTHORIZED_UNTRUSTED_RESOLVERS_IN_DEV=true lets untrusted resolvers run without one)"
    )]
    AuthorizerMissing {
        /// Names of the untrusted resolvers.
        resolvers: Vec<String>,
    },

    /// `TENANCY_SUSPENDED_STATUS` is neither 403 nor 503.
    #[error(
        "TENANCY_SUSPENDED_STATUS must be 403 or 503; set it to one of the two, or leave it unset for 403"
    )]
    SuspendedStatusInvalid,

    /// The identification middleware is installed but a service it needs cannot be built.
    #[error(
        "the identification middleware needs the `{service}` service, which could not be built; the cause is in the error log line just before this one, and the usual causes are an invalid TENANCY_CENTRAL_DOMAINS entry and, with header identification, an invalid header resolver name (see configuration.md, \"Boot errors\")"
    )]
    MiddlewareServiceUnavailable {
        /// Name of the service that could not be built.
        service: &'static str,
    },

    /// `TENANCY_LOOKUP_CACHE_TTL` is above 0 and the cache store may not hold tenant lookups.
    #[error(
        "the cache store `{store}` cannot hold tenant lookups: set TENANCY_LOOKUP_CACHE_STORE to a `redis` store (`memory` is accepted only when APP_ENV is local or testing), or set TENANCY_LOOKUP_CACHE_TTL=0"
    )]
    LookupCacheStoreRefused {
        /// Name of the refused store.
        store: String,
    },

    /// The lookup cache is on and the application has no key to encrypt its entries with.
    #[error(
        "the tenant lookup cache encrypts its entries and needs APP_KEY; set it, or set TENANCY_LOOKUP_CACHE_TTL=0"
    )]
    LookupCacheKeyMissing,

    /// The lookup cache is on and the application's `dyn TenantRepository` does not fence it.
    #[error(
        "the tenant lookup cache needs the provider's repository, which invalidates it on every write; remove the application's own `dyn TenantRepository` binding, or set TENANCY_LOOKUP_CACHE_TTL=0"
    )]
    LookupCacheRepositoryUnfenced,

    /// A lifetime of the lookup cache is out of range.
    #[error(
        "TENANCY_LOOKUP_CACHE_TTL must be at most 3600 seconds and TENANCY_LOOKUP_CACHE_NEGATIVE_TTL at most 60 seconds"
    )]
    LookupCacheTtlInvalid,
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]
    use super::{BootCheckError, TenancyError};
    use crate::status::TenantStatus;

    fn status_of(error: TenancyError) -> u16 {
        laravel::Error::from(error).status().as_u16()
    }

    fn boot() -> BootCheckError {
        BootCheckError::CentralConnectionMissing {
            name: "x".to_owned(),
        }
    }

    #[test]
    fn statuses_match_the_documented_mapping() {
        let cases: Vec<(TenancyError, u16)> = vec![
            (TenancyError::NoTenant, 500),
            (TenancyError::InvalidTenantId { reason: "r" }, 422),
            (TenancyError::InvalidDomain { reason: "r" }, 422),
            (TenancyError::InvalidStatus, 422),
            (TenancyError::TenantNotFound, 404),
            (
                TenancyError::TenantUnavailable {
                    status: TenantStatus::Suspended,
                },
                503,
            ),
            (
                TenancyError::AmbiguousTenant {
                    sources: vec!["subdomain", "domain"],
                },
                400,
            ),
            (TenancyError::Unauthenticated, 401),
            (TenancyError::Forbidden, 403),
            (TenancyError::TenantSuspended, 403),
            (TenancyError::AlreadyExists, 409),
            (TenancyError::DomainTaken, 409),
            (TenancyError::Conflict, 409),
            (
                TenancyError::InvalidTransition {
                    from: TenantStatus::Ready,
                    to: TenantStatus::Pending,
                },
                500,
            ),
            (TenancyError::Database(String::new()), 500),
            (TenancyError::Provisioning(String::new()), 500),
            (TenancyError::OrphanUnmarked, 500),
            (TenancyError::OrphanForeign, 500),
            (TenancyError::Migration(String::new()), 500),
            (TenancyError::Registry(String::new()), 500),
            (TenancyError::Unsupported(String::new()), 500),
            (TenancyError::Config(String::new()), 500),
            (TenancyError::PathWithoutRoute, 500),
            (TenancyError::LookupCacheUnavailable, 503),
            (TenancyError::Boot(boot()), 500),
        ];
        for (error, expected) in cases {
            let label = format!("{error:?}");
            assert_eq!(status_of(error), expected, "{label}");
        }
    }

    #[test]
    fn client_visible_texts_are_generic() {
        let texts = [
            TenancyError::InvalidStatus.to_string(),
            TenancyError::TenantNotFound.to_string(),
            TenancyError::TenantUnavailable {
                status: TenantStatus::Suspended,
            }
            .to_string(),
            TenancyError::AmbiguousTenant {
                sources: vec!["subdomain", "domain"],
            }
            .to_string(),
            TenancyError::Unauthenticated.to_string(),
            TenancyError::Forbidden.to_string(),
            TenancyError::TenantSuspended.to_string(),
            TenancyError::AlreadyExists.to_string(),
            TenancyError::DomainTaken.to_string(),
            TenancyError::Conflict.to_string(),
        ];
        for text in texts {
            for forbidden in [
                "subdomain",
                "domain name",
                "suspended",
                "select",
                "tenant_",
                "SELECT",
            ] {
                assert!(!text.contains(forbidden), "`{text}` contains `{forbidden}`");
            }
        }
        // The `domain` source name must not leak either, in the one text where it could.
        let ambiguous = TenancyError::AmbiguousTenant {
            sources: vec!["subdomain", "domain"],
        }
        .to_string();
        assert!(!ambiguous.contains("subdomain"));
        assert_eq!(ambiguous, "ambiguous tenant identification");
    }

    #[test]
    fn from_laravel_error_becomes_database() {
        let error = TenancyError::from(laravel::Error::msg("boom"));
        assert!(matches!(error, TenancyError::Database(ref text) if text.contains("boom")));
    }

    #[cfg(any(feature = "postgres", feature = "sqlite"))]
    #[test]
    fn driver_errors_are_scrubbed_of_urls_passwords_and_sql() {
        let raw = "connect to postgres://admin:Sup3rS3cret@db:5432/app?password=Sup3rS3cret failed \
                   (Connection: tenant:acme, Driver: PostgreSQL, SQL: SELECT secret FROM t)";
        let cases = [
            TenancyError::from(laravel::Error::msg(raw)),
            TenancyError::provisioning_from(&laravel::Error::msg(raw)),
            TenancyError::migration_from(&laravel::Error::msg(raw)),
            TenancyError::migration_from(&std::io::Error::other(raw)),
        ];
        for error in cases {
            let text = format!("{error} {error:?}");
            for forbidden in ["Sup3rS3cret", "admin", "SELECT", "Connection:", "SQL:"] {
                assert!(!text.contains(forbidden), "`{forbidden}` in `{text}`");
            }
            assert!(
                text.contains("connect to postgres://***@db:5432/app"),
                "{text}"
            );
        }
        assert!(matches!(
            TenancyError::provisioning_from(&"x"),
            TenancyError::Provisioning(_)
        ));
        assert!(matches!(
            TenancyError::migration_from(&"x"),
            TenancyError::Migration(_)
        ));
    }

    const ALL: [&str; 16] = [
        "AuthorizerMissing",
        "CacheConnectionNotCentral",
        "CacheLockConnectionNotCentral",
        "CentralConnectionMissing",
        "CentralDomainsMissing",
        "DefaultConnectionNotCentral",
        "LookupCacheKeyMissing",
        "LookupCacheRepositoryUnfenced",
        "LookupCacheStoreRefused",
        "LookupCacheTtlInvalid",
        "MiddlewareServiceUnavailable",
        "QueueConnectionNotCentral",
        "SessionConnectionNotCentral",
        "SuspendedStatusInvalid",
        "TemplateConnectionUnusable",
        "TenantMigrationsRegisteredOnApp",
    ];

    /// Exhaustive on purpose: no wildcard arm, so a new variant fails to compile until it is
    /// added here, to `ALL` and to `samples`.
    fn name(error: &BootCheckError) -> &'static str {
        match error {
            BootCheckError::CentralConnectionMissing { .. } => "CentralConnectionMissing",
            BootCheckError::DefaultConnectionNotCentral { .. } => "DefaultConnectionNotCentral",
            BootCheckError::QueueConnectionNotCentral { .. } => "QueueConnectionNotCentral",
            BootCheckError::CacheConnectionNotCentral { .. } => "CacheConnectionNotCentral",
            BootCheckError::CacheLockConnectionNotCentral { .. } => "CacheLockConnectionNotCentral",
            BootCheckError::SessionConnectionNotCentral { .. } => "SessionConnectionNotCentral",
            BootCheckError::TenantMigrationsRegisteredOnApp { .. } => {
                "TenantMigrationsRegisteredOnApp"
            }
            BootCheckError::TemplateConnectionUnusable { .. } => "TemplateConnectionUnusable",
            BootCheckError::CentralDomainsMissing => "CentralDomainsMissing",
            BootCheckError::SuspendedStatusInvalid => "SuspendedStatusInvalid",
            BootCheckError::AuthorizerMissing { .. } => "AuthorizerMissing",
            BootCheckError::MiddlewareServiceUnavailable { .. } => "MiddlewareServiceUnavailable",
            BootCheckError::LookupCacheStoreRefused { .. } => "LookupCacheStoreRefused",
            BootCheckError::LookupCacheKeyMissing => "LookupCacheKeyMissing",
            BootCheckError::LookupCacheRepositoryUnfenced => "LookupCacheRepositoryUnfenced",
            BootCheckError::LookupCacheTtlInvalid => "LookupCacheTtlInvalid",
        }
    }

    fn samples() -> Vec<(BootCheckError, &'static [&'static str])> {
        let central = "app".to_owned();
        vec![
            (
                BootCheckError::CentralConnectionMissing { name: "x".into() },
                &["TENANCY_CENTRAL_CONNECTION", "DB_CONNECTION"],
            ),
            (
                BootCheckError::DefaultConnectionNotCentral {
                    default: "d".into(),
                    central: central.clone(),
                },
                &["DB_CONNECTION=app"],
            ),
            (
                BootCheckError::QueueConnectionNotCentral {
                    queue: "q".into(),
                    found: None,
                    central: central.clone(),
                },
                &["DB_QUEUE_CONNECTION=app"],
            ),
            (
                BootCheckError::CacheConnectionNotCentral {
                    store: "s".into(),
                    found: None,
                    central: central.clone(),
                },
                &["DB_CACHE_CONNECTION=app"],
            ),
            (
                BootCheckError::CacheLockConnectionNotCentral {
                    store: "s".into(),
                    found: "t".into(),
                    central: central.clone(),
                },
                &["DB_CACHE_LOCK_CONNECTION=app"],
            ),
            (
                BootCheckError::SessionConnectionNotCentral {
                    found: None,
                    central,
                },
                &["SESSION_CONNECTION=app"],
            ),
            (
                BootCheckError::TenantMigrationsRegisteredOnApp {
                    names: vec!["m".into()],
                },
                &["with_migrations", "TenancyServiceProvider::new"],
            ),
            (
                BootCheckError::TemplateConnectionUnusable {
                    name: "t".into(),
                    reason: "r".into(),
                },
                &["configuration.md"],
            ),
            (
                BootCheckError::CentralDomainsMissing,
                &["TENANCY_CENTRAL_DOMAINS"],
            ),
            (
                BootCheckError::SuspendedStatusInvalid,
                &["TENANCY_SUSPENDED_STATUS", "403", "503"],
            ),
            (
                BootCheckError::MiddlewareServiceUnavailable { service: "svc" },
                &[
                    "TENANCY_CENTRAL_DOMAINS",
                    "header resolver name",
                    "configuration.md",
                ],
            ),
            (
                BootCheckError::AuthorizerMissing {
                    resolvers: vec!["header".into()],
                },
                &[
                    "header",
                    "TenancyServiceProvider::authorizer",
                    "TENANCY_ALLOW_UNAUTHORIZED_UNTRUSTED_RESOLVERS_IN_DEV",
                ],
            ),
            (
                BootCheckError::LookupCacheStoreRefused { store: "s".into() },
                &[
                    "TENANCY_LOOKUP_CACHE_STORE",
                    "redis",
                    "TENANCY_LOOKUP_CACHE_TTL=0",
                ],
            ),
            (
                BootCheckError::LookupCacheKeyMissing,
                &["APP_KEY", "TENANCY_LOOKUP_CACHE_TTL=0"],
            ),
            (
                BootCheckError::LookupCacheRepositoryUnfenced,
                &["dyn TenantRepository", "TENANCY_LOOKUP_CACHE_TTL=0"],
            ),
            (
                BootCheckError::LookupCacheTtlInvalid,
                &[
                    "TENANCY_LOOKUP_CACHE_TTL",
                    "TENANCY_LOOKUP_CACHE_NEGATIVE_TTL",
                    "3600",
                    "60",
                ],
            ),
        ]
    }

    #[test]
    fn boot_check_errors_name_the_setting_or_call_that_fixes_them() {
        let samples = samples();
        let mut named: Vec<&str> = samples.iter().map(|(e, _)| name(e)).collect();
        named.sort_unstable();
        let mut all = ALL.to_vec();
        all.sort_unstable();
        assert_eq!(named, all, "every variant needs exactly one sample");

        for (error, tokens) in samples {
            let text = error.to_string();
            for token in tokens {
                assert!(
                    text.contains(token),
                    "{} lacks `{token}`: {text}",
                    name(&error)
                );
            }
            for banned in ["://", "password", "secret", "\\"] {
                assert!(
                    !text.contains(banned),
                    "{} has `{banned}`: {text}",
                    name(&error)
                );
            }
        }
    }

    /// The agent skill and the configuration guide are the places an agent or operator looks a
    /// boot error up; both must list every variant, so a new one cannot ship undocumented.
    #[test]
    fn skill_and_guide_name_every_boot_check_variant() {
        let documents = [
            (
                "SKILL.md",
                include_str!("../agents/skills/tenantkit/SKILL.md"),
            ),
            ("configuration.md", include_str!("../docs/configuration.md")),
        ];
        for (file, text) in documents {
            for variant in ALL {
                assert!(
                    text.contains(&format!("`{variant}`")),
                    "{file} does not name `{variant}`"
                );
            }
        }
    }

    #[test]
    fn no_tenant_text_names_the_scope_call() {
        assert!(TenancyError::NoTenant.to_string().contains("tenancy::run"));
    }
}
