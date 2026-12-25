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
        (TenancyError::DomainsFrozen, 409),
        (TenancyError::DomainNotOwned, 404),
        (TenancyError::HostUnchecked, 500),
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
        TenancyError::DomainsFrozen.to_string(),
        TenancyError::DomainNotOwned.to_string(),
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

const ALL: [&str; 18] = [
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
    "SharedHostInvalid",
    "SharedHostIsCentral",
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
        BootCheckError::TenantMigrationsRegisteredOnApp { .. } => "TenantMigrationsRegisteredOnApp",
        BootCheckError::TemplateConnectionUnusable { .. } => "TemplateConnectionUnusable",
        BootCheckError::CentralDomainsMissing => "CentralDomainsMissing",
        BootCheckError::SuspendedStatusInvalid => "SuspendedStatusInvalid",
        BootCheckError::AuthorizerMissing { .. } => "AuthorizerMissing",
        BootCheckError::MiddlewareServiceUnavailable { .. } => "MiddlewareServiceUnavailable",
        BootCheckError::LookupCacheStoreRefused { .. } => "LookupCacheStoreRefused",
        BootCheckError::LookupCacheKeyMissing => "LookupCacheKeyMissing",
        BootCheckError::LookupCacheRepositoryUnfenced => "LookupCacheRepositoryUnfenced",
        BootCheckError::LookupCacheTtlInvalid => "LookupCacheTtlInvalid",
        BootCheckError::SharedHostInvalid { .. } => "SharedHostInvalid",
        BootCheckError::SharedHostIsCentral { .. } => "SharedHostIsCentral",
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
        (
            BootCheckError::SharedHostInvalid { position: 1 },
            &["TENANCY_SHARED_HOSTS", "entry 1", "port"],
        ),
        (
            BootCheckError::SharedHostIsCentral { position: 2 },
            &["TENANCY_SHARED_HOSTS", "entry 2", "TENANCY_CENTRAL_DOMAINS"],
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
            include_str!("../../agents/skills/tenantkit/SKILL.md"),
        ),
        (
            "configuration.md",
            include_str!("../../docs/configuration.md"),
        ),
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
