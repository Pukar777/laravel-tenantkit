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
    #[error("no tenant is in scope")]
    NoTenant,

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

    /// The tenant exists but is not serving requests, for example while provisioning or when
    /// suspended (503). `status` is for logs; the text is generic.
    #[error("service unavailable")]
    #[status(503)]
    TenantUnavailable {
        /// The tenant's current status.
        status: TenantStatus,
    },

    /// More than one identification source matched and they disagree (400). `sources` names the
    /// resolvers for logs; the text is generic.
    #[error("ambiguous tenant identification")]
    #[status(400)]
    AmbiguousTenant {
        /// Names of the resolvers that matched.
        sources: Vec<&'static str>,
    },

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
    #[cfg(any(feature = "postgres", feature = "sqlite"))]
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
        "the central connection `{name}` is not defined; set TENANCY_CENTRAL_CONNECTION or define the default connection"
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
        "tenant migrations are registered on the application ({names:?}); pass them to TenancyServiceProvider::new instead of with_migrations"
    )]
    TenantMigrationsRegisteredOnApp {
        /// Names of the offending migrations.
        names: Vec<String>,
    },

    /// The template connection cannot be used to provision tenants.
    #[error("the template connection `{name}` is not usable for tenant provisioning: {reason}")]
    TemplateConnectionUnusable {
        /// Name of the template connection.
        name: String,
        /// Why it is unusable. Must not contain a URL or credentials.
        reason: String,
    },

    /// The provider installs the identification middleware but no central domain is configured,
    /// so no host could be served as the central application.
    #[error(
        "no central domain is configured; set TENANCY_CENTRAL_DOMAINS to the hosts of the central application, or TENANCY_INSTALL_MIDDLEWARE=false to identify tenants yourself"
    )]
    CentralDomainsMissing,

    /// The identification middleware is installed but a service it needs cannot be built.
    #[error(
        "the identification middleware needs the `{service}` service, which could not be built; check the tenancy configuration"
    )]
    MiddlewareServiceUnavailable {
        /// Name of the service that could not be built.
        service: &'static str,
    },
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
            (TenancyError::Migration(String::new()), 500),
            (TenancyError::Registry(String::new()), 500),
            (TenancyError::Unsupported(String::new()), 500),
            (TenancyError::Config(String::new()), 500),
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

    #[test]
    fn boot_check_errors_name_the_environment_variable_to_set() {
        let central = "app".to_owned();
        let cases = [
            (
                BootCheckError::QueueConnectionNotCentral {
                    queue: "q".into(),
                    found: None,
                    central: central.clone(),
                },
                "DB_QUEUE_CONNECTION",
            ),
            (
                BootCheckError::CacheConnectionNotCentral {
                    store: "s".into(),
                    found: None,
                    central: central.clone(),
                },
                "DB_CACHE_CONNECTION",
            ),
            (
                BootCheckError::CacheLockConnectionNotCentral {
                    store: "s".into(),
                    found: "t".into(),
                    central: central.clone(),
                },
                "DB_CACHE_LOCK_CONNECTION",
            ),
            (
                BootCheckError::SessionConnectionNotCentral {
                    found: None,
                    central: central.clone(),
                },
                "SESSION_CONNECTION",
            ),
            (
                BootCheckError::DefaultConnectionNotCentral {
                    default: "d".into(),
                    central,
                },
                "DB_CONNECTION",
            ),
        ];
        for (error, variable) in cases {
            assert!(error.to_string().contains(variable), "{error}");
        }
    }
}
