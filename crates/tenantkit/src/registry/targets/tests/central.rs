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
    // Every way sqlx can name the central database, on any host.
    let centrals = [
        "postgres://admin:Sup3rS3cret@other.host:6543/tenant_acme",
        "postgres://admin:Sup3rS3cret@other.host/central?dbname=tenant_acme",
        "postgres://admin:Sup3rS3cret@other.host/%74enant_acme",
        // No database: sqlx falls back to the user name.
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
    use laravel::db::sqlx::postgres::PgConnectOptions;

    let template = "postgres://admin:Sup3rS3cret@db.internal/tpl_db";
    let with_database = Source::Postgres(PgConnectOptions::new().database("tenant_acme"));
    let by_user_only = Source::Postgres(PgConnectOptions::new().username("tenant_acme"));
    for central in [with_database, by_user_only] {
        let targets = pg_targets_with_central(template, &central).unwrap();
        assert!(matches!(
            targets.target(&tenant("acme")).err(),
            Some(TenancyError::Registry(_))
        ));
        assert!(targets.target(&tenant("beta")).is_ok());
    }
}

#[cfg(feature = "sqlite")]
#[test]
fn a_central_connection_of_another_driver_is_ignored() {
    let central = file_source(Path::new("/data/tenant_acme"));
    let targets = pg_targets_with_central("postgres://a:b@h/tpl_db", &central).unwrap();

    assert!(targets.target(&tenant("acme")).is_ok());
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
