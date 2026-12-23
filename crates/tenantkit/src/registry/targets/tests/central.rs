#![allow(clippy::unwrap_used, clippy::expect_used)]
//! A central connection separate from the template must never be reachable as a tenant.
use std::path::Path;

use super::super::*;
#[cfg(feature = "sqlite")]
use super::{file_source, refused};
use super::{pg_targets, tenant, url_source};

/// Targets for `template`, with a separate central connection `central` of the same driver.
fn pg_targets_with_central(
    template: &str,
    central: &Source,
) -> Result<TemplateTargets, TenancyError> {
    TemplateTargets::from_sources(
        Driver::Postgres,
        &url_source(template),
        Some(CentralSource {
            driver: Driver::Postgres,
            source: central,
        }),
        &TenancyConfig::default(),
        Path::new("/unused"),
        Path::new("/"),
    )
}

#[test]
fn a_tenant_database_named_like_the_separate_central_database_is_refused() {
    let template = "postgres://admin:Sup3rS3cret@db.internal/tpl_db";
    // Every way the framework can name the central database, on any host.
    let centrals = [
        "postgres://admin:Sup3rS3cret@other.host:6543/tenant_acme",
        "postgres://admin:Sup3rS3cret@other.host/central?dbname=tenant_acme",
        "postgres://admin:Sup3rS3cret@other.host/%74enant_acme",
        // No database: the server falls back to the user name.
        "postgres://tenant_acme:Sup3rS3cret@other.host",
        "postgres://admin:Sup3rS3cret@other.host?user=tenant_acme",
    ];
    for central in centrals {
        let targets = pg_targets_with_central(template, &url_source(central)).unwrap();

        let error = targets.target(&tenant("acme")).err().expect("refused");

        assert!(
            matches!(error, TenancyError::Registry(_)),
            "{central}: {error:?}"
        );
        let text = format!("{error} {error:?}");
        assert!(
            !text.contains("tenant_acme") && !text.contains("Sup3rS3cret"),
            "{text}"
        );
        // Another tenant, and the template's own database name, behave as before.
        assert!(targets.target(&tenant("beta")).is_ok(), "{central}");
    }
    // Without a separate central connection the same tenant is fine.
    assert!(pg_targets(template).target(&tenant("acme")).is_ok());
    // The template's own database is still refused.
    let targets =
        pg_targets_with_central(template, &url_source("postgres://a:b@h/central")).unwrap();
    assert!(
        pg_targets("postgres://a:b@h/tenant_beta")
            .target(&tenant("beta"))
            .is_err()
    );
    assert!(targets.target(&tenant("beta")).is_ok());
}

#[cfg(feature = "postgres")]
#[test]
fn a_typed_separate_central_connection_is_compared_by_its_effective_database() {
    use laravel::config::database::PostgresOptions;

    let template = "postgres://admin:Sup3rS3cret@db.internal/tpl_db";
    let with_database = Source::Postgres(PostgresOptions::new().database("tenant_acme"));
    let by_user_only = Source::Postgres(PostgresOptions::new().username("tenant_acme"));
    for central in [with_database, by_user_only] {
        let targets = pg_targets_with_central(template, &central).unwrap();
        assert!(matches!(
            targets.target(&tenant("acme")).err(),
            Some(TenancyError::Registry(_))
        ));
        assert!(targets.target(&tenant("beta")).is_ok());
    }
}

// Branch A of the M2-01 brief: `PostgresOptions.database` and `.username` are public fields, so a
// typed central connection is compared by its effective database, never refused unseen.
#[cfg(feature = "postgres")]
#[test]
fn a_typed_separate_central_postgres_connection_is_refused_or_compared() {
    use laravel::config::database::PostgresOptions;

    let template = "postgres://admin:Sup3rS3cret@db.internal/tpl_db";
    let typed = |options: PostgresOptions| Source::Postgres(options.password("Sup3rS3cret"));
    let refused = [
        typed(
            PostgresOptions::new()
                .database("tenant_acme")
                .username("app"),
        ),
        typed(PostgresOptions::new().username("tenant_acme")),
        // An empty database name makes the server use the user name.
        typed(PostgresOptions::new().database("").username("tenant_acme")),
    ];
    for central in refused {
        let targets = pg_targets_with_central(template, &central).unwrap();

        let error = targets.target(&tenant("acme")).err().expect("refused");

        assert!(matches!(error, TenancyError::Registry(_)), "{error:?}");
        let text = format!("{error} {error:?}");
        assert!(
            !text.contains("tenant_acme") && !text.contains("Sup3rS3cret"),
            "{text}"
        );
        assert!(targets.target(&tenant("beta")).is_ok());
    }
    // A database name wins over the user name.
    let central = typed(
        PostgresOptions::new()
            .database("central")
            .username("tenant_acme"),
    );
    let targets = pg_targets_with_central(template, &central).unwrap();
    assert!(targets.target(&tenant("acme")).is_ok());
}

#[test]
fn a_url_separate_central_postgres_connection_is_still_compared() {
    let template = "postgres://admin:Sup3rS3cret@db.internal/tpl_db";
    let central = url_source("postgresql://app:Sup3rS3cret@central.internal/tenant_acme");
    let targets = pg_targets_with_central(template, &central).unwrap();

    let error = targets.target(&tenant("acme")).err().expect("refused");

    assert!(matches!(error, TenancyError::Registry(_)), "{error:?}");
    let text = format!("{error} {error:?}");
    assert!(
        !text.contains("tenant_acme") && !text.contains("Sup3rS3cret"),
        "{text}"
    );
    assert!(targets.target(&tenant("beta")).is_ok());
}

/// A connection the framework itself builds from `config`, as the provider passes it.
#[cfg(feature = "postgres")]
fn handle(config: ConnectionConfig) -> Connection {
    use laravel::config::database::Database;
    use laravel::db::DatabaseManager;

    DatabaseManager::new(&Database::default(), "/")
        .connect(config)
        .unwrap()
}

#[cfg(feature = "postgres")]
#[test]
fn a_template_or_central_with_a_write_url_endpoint_is_refused() {
    use laravel::config::database::Endpoint;

    let plain = || ConnectionConfig::new("postgres://app:Sup3rS3cret@db.internal/central");
    let elsewhere = "postgres://app:Sup3rS3cret@other.internal/tenant_acme";
    let with_write = |endpoint: Endpoint| {
        let mut config = plain();
        config.write = Some(endpoint);
        config
    };
    let with_read = |endpoint: Endpoint| {
        let mut config = plain();
        config.read = Some(endpoint);
        config
    };
    let build = |template: ConnectionConfig, central: Option<ConnectionConfig>| {
        let central = central.map(handle);
        TemplateTargets::with_central(
            &handle(template),
            central.as_ref(),
            &TenancyConfig::default(),
            Path::new("/unused"),
            Path::new("/"),
        )
    };
    let refused = [
        (with_write(Endpoint::new(elsewhere)), None),
        (with_read(Endpoint::new(elsewhere)), None),
        (plain(), Some(with_write(Endpoint::new(elsewhere)))),
        (plain(), Some(with_read(Endpoint::new(elsewhere)))),
    ];
    for (template, central) in refused {
        let error = build(template, central).expect_err("a URL endpoint is refused");
        assert!(matches!(error, TenancyError::Config(_)), "{error:?}");
        let text = format!("{error} {error:?}");
        for secret in ["Sup3rS3cret", "other.internal", "tenant_acme", "://"] {
            assert!(!text.contains(secret), "{secret}: {text}");
        }
    }
    let new_alone = TemplateTargets::new(
        &handle(with_write(Endpoint::new(elsewhere))),
        &TenancyConfig::default(),
        Path::new("/unused"),
        Path::new("/"),
    );
    assert!(matches!(new_alone, Err(TenancyError::Config(_))));
    // A host address keeps the source's database, so it stays allowed.
    let addresses = || Endpoint::hosts(["replica-1", "replica-2:6432"]);
    assert!(build(with_write(addresses()), Some(with_read(addresses()))).is_ok());
}

#[cfg(feature = "sqlite")]
#[test]
fn a_central_connection_of_another_driver_is_ignored() {
    let central = file_source(Path::new("/data/tenant_acme"));
    let targets = TemplateTargets::from_sources(
        Driver::Postgres,
        &url_source("postgres://a:b@h/tpl_db"),
        Some(CentralSource {
            driver: Driver::Sqlite,
            source: &central,
        }),
        &TenancyConfig::default(),
        Path::new("/unused"),
        Path::new("/"),
    )
    .unwrap();

    assert!(targets.target(&tenant("acme")).is_ok());
}

// The arm for an unknown kind is reached by an application that has the framework's PostgreSQL
// driver without tenantkit's `postgres` feature: its typed options cannot be read. A test with
// every feature on reaches the same arm with another kind of source under a PostgreSQL driver.
#[cfg(feature = "sqlite")]
#[test]
fn an_unknown_central_source_kind_is_refused_not_assumed_different() {
    let central = file_source(Path::new("/data/tenant_acme"));

    let error = pg_targets_with_central("postgres://a:Sup3rS3cret@h/tpl_db", &central)
        .expect_err("a source that cannot be read is refused");

    assert!(matches!(error, TenancyError::Config(_)), "{error:?}");
    let text = format!("{error} {error:?}");
    for secret in ["Sup3rS3cret", "tenant_acme", "://"] {
        assert!(!text.contains(secret), "{secret}: {text}");
    }
    assert!(text.contains("`postgres` feature"), "{text}");
}

/// SQLite targets for a template file, with a separate central connection file.
#[cfg(feature = "sqlite")]
fn sqlite_targets_with_central(
    template: &Source,
    central: &Source,
    dir: &Path,
) -> Result<TemplateTargets, TenancyError> {
    TemplateTargets::from_sources(
        Driver::Sqlite,
        template,
        Some(CentralSource {
            driver: Driver::Sqlite,
            source: central,
        }),
        &TenancyConfig::default(),
        dir,
        Path::new("/"),
    )
}

#[cfg(feature = "sqlite")]
#[test]
fn a_tenant_dir_containing_a_separate_central_file_is_rejected() {
    let root = tempfile::tempdir().unwrap();
    let template = file_source(&root.path().join("elsewhere").join("template.sqlite"));
    let central = root.path().join("tenants").join("central.sqlite");
    std::fs::create_dir_all(central.parent().unwrap()).unwrap();
    std::fs::write(&central, b"CENTRAL-DATA").unwrap();
    std::fs::create_dir(root.path().join("sub")).unwrap();
    let tenants = root.path().join("tenants");
    let dotted = root.path().join("sub").join("..").join("tenants");

    // The same directory, written two ways, and the central file written as a URL.
    let url = url_source(&format!("sqlite://{}?mode=rwc", central.display()));
    for central in [file_source(&central), url] {
        for dir in [&tenants, &dotted] {
            let error = sqlite_targets_with_central(&template, &central, dir).unwrap_err();
            assert!(
                matches!(error, TenancyError::Registry(_)),
                "{dir:?}: {error:?}"
            );
            let text = format!("{error} {error:?}");
            assert!(!text.contains("central.sqlite"), "{text}");
            assert!(!text.contains(root.path().to_str().unwrap()), "{text}");
        }
    }
    // Another directory, and the same connection twice, are fine.
    let own = root.path().join("own");
    assert!(sqlite_targets_with_central(&template, &file_source(&central), &own).is_ok());
    assert!(
        sqlite_targets_with_central(&file_source(&central), &file_source(&central), &own).is_ok()
    );
}

#[cfg(all(feature = "sqlite", unix))]
#[test]
fn a_tenant_never_resolves_to_a_separate_central_sqlite_file() {
    let root = tempfile::tempdir().unwrap();
    let central = root.path().join("central").join("app.sqlite");
    let tenants = root.path().join("tenants");
    std::fs::create_dir_all(central.parent().unwrap()).unwrap();
    std::fs::write(&central, b"CENTRAL-DATA").unwrap();
    let template = file_source(&root.path().join("template").join("tpl.sqlite"));
    let targets = sqlite_targets_with_central(&template, &file_source(&central), &tenants).unwrap();
    assert!(targets.target(&tenant("app")).is_ok());

    // A symlink, then a hard link, from the tenant file to the central file (not the template).
    std::os::unix::fs::symlink(&central, tenants.join("app.sqlite")).unwrap();
    for _ in 0..2 {
        let error = refused(&targets, "app");
        assert!(matches!(error, TenancyError::Registry(_)), "{error:?}");
        let text = format!("{error} {error:?}");
        assert!(!text.contains("app.sqlite"), "{text}");
        std::fs::remove_file(tenants.join("app.sqlite")).unwrap();
        std::fs::hard_link(&central, tenants.join("app.sqlite")).unwrap();
    }
    std::fs::remove_file(tenants.join("app.sqlite")).unwrap();
    std::fs::write(tenants.join("app.sqlite"), b"tenant data").unwrap();

    assert!(targets.target(&tenant("app")).is_ok());
    assert_eq!(std::fs::read(&central).unwrap(), b"CENTRAL-DATA");
}
