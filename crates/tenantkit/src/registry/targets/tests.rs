#![allow(clippy::unwrap_used, clippy::expect_used)]
use std::path::Path;
#[cfg(feature = "sqlite")]
use std::path::PathBuf;
use std::time::Duration;

use super::*;

const TEMPLATE: &str = "postgres://admin:Sup3rS3cret@db.internal:5433/central?sslmode=require";

pub(super) fn tenant(id: &str) -> Tenant {
    Tenant::for_tests(id)
}

pub(super) fn url_source(url: &str) -> Source {
    Source::Url(url.to_owned())
}

pub(super) fn pg_targets(url: &str) -> TemplateTargets {
    TemplateTargets::from_source(
        Driver::Postgres,
        &url_source(url),
        &TenancyConfig::default(),
        Path::new("/unused"),
        Path::new("/"),
    )
    .unwrap()
}

fn url_of(target: &TenantTarget) -> String {
    match &target.config.source {
        Source::Url(url) => url.clone(),
        other => panic!("expected a URL source, got {other:?}"),
    }
}

#[test]
fn pg_url_replaces_only_the_database() {
    let url = pg_tenant_url(TEMPLATE, "tenant_acme").unwrap();
    assert_eq!(
        url,
        "postgres://admin:Sup3rS3cret@db.internal:5433/tenant_acme?sslmode=require"
    );
}

#[test]
fn pg_url_without_a_database_in_the_template() {
    let url = pg_tenant_url("postgres://u:p@h:5432", "tenant_acme").unwrap();
    assert_eq!(url, "postgres://u:p@h:5432/tenant_acme");
    let url = pg_tenant_url("postgres://u:p@h/?application_name=x", "tenant_acme").unwrap();
    assert_eq!(url, "postgres://u:p@h/tenant_acme?application_name=x");
}

#[test]
fn pg_url_keeps_a_percent_encoded_password() {
    let template = "postgres://us%40er:p%2Fa%3Ass%40@h/central";
    let url = pg_tenant_url(template, "tenant_acme").unwrap();
    assert_eq!(url, "postgres://us%40er:p%2Fa%3Ass%40@h/tenant_acme");
}

#[test]
fn pg_url_accepts_the_postgresql_scheme_and_ipv6_hosts() {
    let url = pg_tenant_url("postgresql://u:p@h/central", "tenant_acme").unwrap();
    assert_eq!(url, "postgresql://u:p@h/tenant_acme");
    let url = pg_tenant_url("postgres://u:p@[::1]:6543/central", "tenant_acme").unwrap();
    assert_eq!(url, "postgres://u:p@[::1]:6543/tenant_acme");
    let target = pg_targets("postgres://u:p@[::1]:6543/central")
        .target(&tenant("acme"))
        .unwrap();
    assert_eq!(target.fingerprint.descriptor(), "pg:tenant_acme@[::1]:6543");
}

#[test]
fn pg_url_rejects_other_schemes_and_garbage_without_echoing_the_input() {
    let inputs = [
        "mysql://admin:Sup3rS3cret@h/db",
        "http://admin:Sup3rS3cret@h/db",
        "sqlite://admin:Sup3rS3cret@h/db",
        "admin:Sup3rS3cret@h/db",
        "postgres//admin:Sup3rS3cret@h",
        "Sup3rS3cret",
        "postgres://admin:Sup3rS3cret@[::1/db",
        "",
    ];
    for input in inputs {
        let error = pg_tenant_url(input, "tenant_acme").unwrap_err();
        assert!(
            matches!(error, TenancyError::Config(_)),
            "{input}: {error:?}"
        );
        let text = format!("{error} {error:?}");
        assert!(!text.contains("Sup3rS3cret"), "{input}: {text}");
        assert!(!text.contains("admin"), "{input}: {text}");
    }
}

#[test]
fn pg_url_removes_a_dbname_query_parameter() {
    // The framework reads `dbname` and lets it override the path: keeping it would send every tenant
    // to one database.
    let url = pg_tenant_url(
        "postgres://u:p@h/central?dbname=central&sslmode=require",
        "tenant_acme",
    )
    .unwrap();
    assert!(!url.contains("dbname"), "{url}");
    assert!(url.contains("/tenant_acme"), "{url}");
    assert!(url.contains("sslmode=require"), "{url}");
    let url = pg_tenant_url("postgres://u:p@h/central?dbname=central", "tenant_acme").unwrap();
    assert_eq!(url, "postgres://u:p@h/tenant_acme");
}

#[test]
fn pg_descriptor_excludes_the_password() {
    let target = pg_targets(TEMPLATE).target(&tenant("acme")).unwrap();
    let descriptor = target.fingerprint.descriptor();
    assert_eq!(descriptor, "pg:tenant_acme@db.internal:5433");
    assert!(!descriptor.contains("Sup3rS3cret"));
    assert!(!descriptor.contains("admin"));
    let text = format!("{:?}", target.fingerprint);
    assert!(!text.contains("Sup3rS3cret"), "{text}");
}

#[test]
fn pg_descriptor_and_credentials_follow_query_overrides() {
    // The framework lets `host`, `port`, `user` and `password` parameters override the URL parts.
    let base = pg_targets("postgres://u:p@h:1/c")
        .target(&tenant("acme"))
        .unwrap();
    let overridden = pg_targets("postgres://u:p@h:1/c?host=other&port=2&user=v&password=q")
        .target(&tenant("acme"))
        .unwrap();
    assert_eq!(
        overridden.fingerprint.descriptor(),
        "pg:tenant_acme@other:2"
    );
    assert_ne!(base.fingerprint, overridden.fingerprint);
}

#[test]
fn different_tenants_get_different_urls_and_fingerprints() {
    let targets = pg_targets(TEMPLATE);
    let acme = targets.target(&tenant("acme")).unwrap();
    let beta = targets.target(&tenant("beta")).unwrap();
    assert_ne!(url_of(&acme), url_of(&beta));
    assert_ne!(acme.fingerprint, beta.fingerprint);
    assert_eq!(
        acme.fingerprint,
        targets.target(&tenant("acme")).unwrap().fingerprint
    );
    assert!(url_of(&acme).contains("/tenant_acme?"));
    assert!(url_of(&beta).contains("/tenant_beta?"));
}

#[test]
fn a_changed_password_changes_the_fingerprint() {
    let old = pg_targets("postgres://u:old@h/c")
        .target(&tenant("acme"))
        .unwrap();
    let new = pg_targets("postgres://u:new@h/c")
        .target(&tenant("acme"))
        .unwrap();
    assert_ne!(old.fingerprint, new.fingerprint);
}

#[test]
fn capacity_budget_is_wired_from_config() {
    let target = pg_targets(TEMPLATE).target(&tenant("acme")).unwrap();
    assert_eq!(target.config.max_connections, 2);
    assert_eq!(
        target.config.idle_timeout,
        Some(ExactDuration::from(Duration::from_secs(60)))
    );

    let config = TenancyConfig {
        pool_max_connections: 5,
        pool_idle_timeout: ExactDuration::from(Duration::from_secs(7)),
        ..TenancyConfig::default()
    };
    let targets = TemplateTargets::from_source(
        Driver::Postgres,
        &url_source(TEMPLATE),
        &config,
        Path::new("/unused"),
        Path::new("/"),
    )
    .unwrap();
    let target = targets.target(&tenant("acme")).unwrap();
    assert_eq!(target.config.max_connections, 5);
    assert_eq!(
        target.config.idle_timeout,
        Some(ExactDuration::from(Duration::from_secs(7)))
    );
}

#[test]
fn a_postgres_template_that_is_not_a_postgres_url_fails_at_construction() {
    let error = TemplateTargets::from_source(
        Driver::Postgres,
        &url_source("mysql://admin:Sup3rS3cret@h/db"),
        &TenancyConfig::default(),
        Path::new("/unused"),
        Path::new("/"),
    )
    .unwrap_err();
    assert!(matches!(error, TenancyError::Config(_)));
    assert!(!format!("{error}").contains("Sup3rS3cret"));
}

#[cfg(feature = "postgres")]
#[test]
fn typed_postgres_source_is_rejected() {
    use laravel::config::database::PostgresOptions;

    let source = Source::Postgres(PostgresOptions::new().host("h").database("d"));
    let error = TemplateTargets::from_source(
        Driver::Postgres,
        &source,
        &TenancyConfig::default(),
        Path::new("/unused"),
        Path::new("/"),
    )
    .unwrap_err();
    assert!(
        matches!(&error, TenancyError::Config(text) if text.contains("URL")),
        "{error:?}"
    );
}

#[test]
fn mysql_template_is_unsupported() {
    for driver in [Driver::MySql, Driver::MariaDb] {
        let error = TemplateTargets::from_source(
            driver,
            &url_source("mysql://u:p@h/db"),
            &TenancyConfig::default(),
            Path::new("/unused"),
            Path::new("/"),
        )
        .unwrap_err();
        assert!(matches!(error, TenancyError::Unsupported(_)), "{error:?}");
    }
}

/// Opens `config` through the framework's own manager, as the application would, and runs
/// `SELECT 1`. Relative SQLite files resolve against `base`.
#[cfg(feature = "sqlite")]
async fn framework_select_one(base: &Path, config: ConnectionConfig) -> laravel::Result<()> {
    use laravel::config::database::Database;
    use laravel::db::DatabaseManager;

    let manager = DatabaseManager::new(&Database::default(), base);
    let connection = manager.connect(config)?;
    let found = connection.query("SELECT 1").select_one().await;
    connection.close().await;
    found.map(drop)
}

#[cfg(feature = "sqlite")]
#[tokio::test]
async fn sqlite_target_does_not_create_missing_files() {
    let dir = tempfile::tempdir().unwrap();
    let targets = TemplateTargets::from_source(
        Driver::Sqlite,
        &url_source("sqlite::memory:"),
        &TenancyConfig::default(),
        dir.path(),
        Path::new("/"),
    )
    .unwrap();

    let target = targets.target(&tenant("acme")).unwrap();

    let Source::Sqlite(_) = &target.config.source else {
        panic!("expected typed SQLite options");
    };
    assert!(
        framework_select_one(Path::new("/"), target.config.clone())
            .await
            .is_err(),
        "a missing file must not open"
    );
    assert!(!dir.path().join("acme.sqlite").exists());
    assert!(std::fs::read_dir(dir.path()).unwrap().next().is_none());
    let expected = dir.path().canonicalize().unwrap().join("acme.sqlite");
    assert_eq!(
        target.fingerprint.descriptor(),
        format!("sqlite:{}", expected.display())
    );
    assert_eq!(target.config.max_connections, 2);
}

#[cfg(feature = "sqlite")]
#[test]
fn sqlite_targets_differ_per_tenant_and_follow_the_directory() {
    let dir = tempfile::tempdir().unwrap();
    let build = |dir: &Path| {
        TemplateTargets::from_source(
            Driver::Sqlite,
            &url_source("sqlite::memory:"),
            &TenancyConfig::default(),
            dir,
            Path::new("/"),
        )
        .unwrap()
    };
    let targets = build(dir.path());
    let acme = targets.target(&tenant("acme")).unwrap();
    let beta = targets.target(&tenant("beta")).unwrap();
    assert_ne!(acme.fingerprint, beta.fingerprint);
    let other_dir = tempfile::tempdir().unwrap();
    let moved = build(other_dir.path()).target(&tenant("acme")).unwrap();
    assert_ne!(acme.fingerprint, moved.fingerprint);
}
#[test]
fn a_tenant_never_resolves_to_the_central_pg_database() {
    // Central is named like a tenant database: through the path, the `dbname` parameter
    // (which wins over the path), an escaped path, or the default (the user name).
    let templates = [
        "postgres://u:Sup3rS3cret@h/tenant_acme",
        "postgres://u:Sup3rS3cret@h/central?dbname=tenant_acme",
        "postgres://u:Sup3rS3cret@h/tenant%5Facme",
        "postgres://tenant_acme:Sup3rS3cret@h",
        "postgres://u:Sup3rS3cret@h/?user=tenant_acme",
    ];
    for template in templates {
        let targets = pg_targets(template);

        let error = targets
            .target(&tenant("acme"))
            .err()
            .expect("the target must be refused");

        assert!(
            matches!(error, TenancyError::Registry(_)),
            "{template}: {error:?}"
        );
        let text = format!("{error} {error:?}");
        assert!(!text.contains("tenant_acme"), "{text}");
        assert!(!text.contains("Sup3rS3cret"), "{text}");
        // Every other tenant still resolves, to its own database.
        let other = targets.target(&tenant("beta")).unwrap();
        assert!(url_of(&other).contains("/tenant_beta"), "{template}");
    }
    // A central database with an ordinary name collides with no tenant.
    let targets = pg_targets("postgres://u:p@h/central");
    assert!(targets.target(&tenant("central")).is_ok());
}

#[test]
fn a_cannot_be_a_base_template_is_rejected() {
    // `set_path` does nothing on such a URL: every tenant would keep the template database.
    for template in ["postgres:u:Sup3rS3cret@h/db", "postgres:Sup3rS3cret"] {
        let error = pg_tenant_url(template, "tenant_acme").unwrap_err();
        assert!(
            matches!(error, TenancyError::Config(_)),
            "{template}: {error:?}"
        );
        assert!(!format!("{error}").contains("Sup3rS3cret"));
        let error = TemplateTargets::from_source(
            Driver::Postgres,
            &url_source(template),
            &TenancyConfig::default(),
            Path::new("/unused"),
            Path::new("/"),
        )
        .unwrap_err();
        assert!(
            matches!(error, TenancyError::Config(_)),
            "{template}: {error:?}"
        );
    }
}

#[test]
fn credentials_are_keyed_as_separate_fields() {
    assert_ne!(credentials_key("a", "b:c"), credentials_key("a:b", "c"));
    assert_ne!(credentials_key("ab", "c"), credentials_key("a", "bc"));
    assert_eq!(credentials_key("a", "b"), credentials_key("a", "b"));
    let left = pg_targets("postgres://a:b%3Ac@h/c")
        .target(&tenant("acme"))
        .unwrap();
    let right = pg_targets("postgres://a%3Ab:c@h/c")
        .target(&tenant("acme"))
        .unwrap();
    assert_ne!(left.fingerprint, right.fingerprint);
}

#[cfg(feature = "sqlite")]
fn sqlite_targets_in(
    base: &Path,
    source: &Source,
    dir: &Path,
) -> Result<TemplateTargets, TenancyError> {
    TemplateTargets::from_source(Driver::Sqlite, source, &TenancyConfig::default(), dir, base)
}

#[cfg(feature = "sqlite")]
pub(super) fn file_source(central: &Path) -> Source {
    use laravel::config::database::SqliteOptions;

    Source::Sqlite(SqliteOptions::new().filename(central))
}

#[cfg(feature = "sqlite")]
fn sqlite_targets(central: &Path, dir: &Path) -> Result<TemplateTargets, TenancyError> {
    sqlite_targets_in(Path::new("/"), &file_source(central), dir)
}

#[cfg(feature = "sqlite")]
pub(super) fn refused(targets: &TemplateTargets, id: &str) -> TenancyError {
    targets
        .target(&tenant(id))
        .err()
        .expect("the target must be refused")
}

#[cfg(all(feature = "sqlite", unix))]
#[test]
fn a_tenant_never_resolves_to_the_central_sqlite_file() {
    let root = tempfile::tempdir().unwrap();
    let central = root.path().join("central").join("app.sqlite");
    let tenants = root.path().join("tenants");
    std::fs::create_dir_all(central.parent().unwrap()).unwrap();
    std::fs::write(&central, b"CENTRAL-DATA").unwrap();
    let targets = sqlite_targets(&central, &tenants).unwrap();
    // Before anything links to the central file, the tenant resolves to its own file.
    assert!(targets.target(&tenant("app")).is_ok());

    // A symlink, then a hard link, from the tenant file to the central file.
    std::os::unix::fs::symlink(&central, tenants.join("app.sqlite")).unwrap();
    for _ in 0..2 {
        let error = refused(&targets, "app");
        assert!(matches!(error, TenancyError::Registry(_)), "{error:?}");
        let text = format!("{error} {error:?}");
        assert!(!text.contains("app.sqlite"), "{text}");
        assert!(!text.contains(root.path().to_str().unwrap()), "{text}");
        std::fs::remove_file(tenants.join("app.sqlite")).unwrap();
        std::fs::hard_link(&central, tenants.join("app.sqlite")).unwrap();
    }
    std::fs::remove_file(tenants.join("app.sqlite")).unwrap();
    std::fs::write(tenants.join("app.sqlite"), b"tenant data").unwrap();

    // A plain, separate file is fine; so is every other tenant.
    assert!(targets.target(&tenant("app")).is_ok());
    assert!(targets.target(&tenant("beta")).is_ok());
    assert_eq!(std::fs::read(&central).unwrap(), b"CENTRAL-DATA");
}

#[cfg(feature = "sqlite")]
#[test]
fn a_sqlite_dir_containing_the_central_file_is_rejected() {
    let root = tempfile::tempdir().unwrap();
    let central = root.path().join("app.sqlite");
    std::fs::write(&central, b"CENTRAL-DATA").unwrap();
    // The same directory, written two ways.
    let dotted = root.path().join("sub").join("..");
    std::fs::create_dir(root.path().join("sub")).unwrap();
    for dir in [root.path().to_path_buf(), dotted] {
        let error = sqlite_targets(&central, &dir).unwrap_err();
        assert!(matches!(error, TenancyError::Registry(_)), "{error:?}");
        assert!(!format!("{error}").contains("app.sqlite"));
    }
    // Through a URL template as well.
    let url = format!("sqlite://{}?mode=rwc", central.display());
    let error = sqlite_targets_in(Path::new("/"), &url_source(&url), root.path()).unwrap_err();
    assert!(matches!(error, TenancyError::Registry(_)), "{error:?}");
    // A sibling directory, and an in-memory template, are fine.
    let sibling = root.path().join("tenants");
    assert!(sqlite_targets(&central, &sibling).is_ok());
    assert!(sqlite_targets(Path::new(":memory:"), root.path()).is_ok());
}

#[cfg(feature = "sqlite")]
#[test]
fn a_relative_template_is_resolved_against_the_base_path_not_the_cwd() {
    // The framework joins a relative database file to the application base path. The tests run
    // with the crate directory as the working directory, which is not the base path here.
    let base = tempfile::tempdir().unwrap();
    std::fs::create_dir(base.path().join("db")).unwrap();
    std::fs::write(base.path().join("db").join("app.sqlite"), b"CENTRAL-DATA").unwrap();
    let cwd = std::env::current_dir().unwrap();
    assert_ne!(cwd, base.path());
    let sources = [
        url_source("sqlite:db/app.sqlite?mode=rwc"),
        url_source("sqlite://db/app.sqlite"),
        file_source(Path::new("db/app.sqlite")),
    ];
    for source in &sources {
        // The tenant directory, absolute or relative to the same base, is the central one.
        for dir in [base.path().join("db"), PathBuf::from("db")] {
            let error = sqlite_targets_in(base.path(), source, &dir).unwrap_err();
            assert!(
                matches!(error, TenancyError::Registry(_)),
                "{source:?} {dir:?}: {error:?}"
            );
        }
        // A relative tenant directory is created under the base path, not the cwd.
        let targets = sqlite_targets_in(base.path(), source, Path::new("tenants")).unwrap();
        let expected = base.path().canonicalize().unwrap().join("tenants");
        assert_eq!(targets.sqlite_directory(), Some(expected.as_path()));
        assert!(expected.is_dir());
        assert!(!cwd.join("tenants").exists(), "created under the cwd");
        assert!(targets.target(&tenant("app")).is_ok());
    }
}

#[cfg(feature = "sqlite")]
#[test]
fn dot_dot_through_a_missing_directory_cannot_reach_the_central_file() {
    let root = tempfile::tempdir().unwrap();
    let db = root.path().join("db");
    std::fs::create_dir(&db).unwrap();
    std::fs::write(db.join("app.sqlite"), b"CENTRAL-DATA").unwrap();
    // SQLite collapses `x/..` without looking at `x`, so these all name the central directory.
    let through_missing = root.path().join("x").join("..").join("db");
    let deeper = db.join("missing").join("..");
    for dir in [through_missing.clone(), deeper] {
        let error = sqlite_targets(&db.join("app.sqlite"), &dir).unwrap_err();
        assert!(
            matches!(error, TenancyError::Registry(_)),
            "{dir:?}: {error:?}"
        );
    }
    // The same through the template's own path.
    let central = through_missing.join("app.sqlite");
    let error = sqlite_targets(&central, &db).unwrap_err();
    assert!(matches!(error, TenancyError::Registry(_)), "{error:?}");
    // The directories the lexical form names were not created as a side effect of the refusal
    // (`x` is only a name that cancels out).
    assert!(!root.path().join("x").exists());
}

#[cfg(all(feature = "sqlite", unix))]
#[test]
fn a_symlinked_tenant_directory_is_canonicalized_and_compared_resolved() {
    let root = tempfile::tempdir().unwrap();
    let db = root.path().join("db");
    std::fs::create_dir(&db).unwrap();
    std::fs::write(db.join("app.sqlite"), b"CENTRAL-DATA").unwrap();
    let link = root.path().join("link");
    std::os::unix::fs::symlink(&db, &link).unwrap();

    // The link leads to the central directory.
    let error = sqlite_targets(&db.join("app.sqlite"), &link).unwrap_err();
    assert!(matches!(error, TenancyError::Registry(_)), "{error:?}");

    // A link to another directory: only the canonical directory is ever used.
    let real = root.path().join("real");
    let other = root.path().join("other");
    std::fs::create_dir(&real).unwrap();
    std::os::unix::fs::symlink(&real, &other).unwrap();
    let targets = sqlite_targets(&db.join("app.sqlite"), &other).unwrap();
    assert_eq!(
        targets.sqlite_directory(),
        Some(real.canonicalize().unwrap().as_path())
    );
    let target = targets.target(&tenant("acme")).unwrap();
    assert!(!target.fingerprint.descriptor().contains("other"));
}

#[cfg(all(feature = "sqlite", unix))]
#[test]
fn a_template_created_after_construction_is_still_refused() {
    let root = tempfile::tempdir().unwrap();
    let central = root.path().join("central").join("app.sqlite");
    let tenants = root.path().join("tenants");
    // Neither the template file nor its directory exists yet.
    let targets = sqlite_targets(&central, &tenants).unwrap();
    assert!(!central.exists());
    assert!(
        !central.parent().unwrap().exists(),
        "construction creates nothing for the template"
    );
    // The tenant's file is a link to where the central database will be: SQLite would follow
    // it, so it is refused even before the central file exists.
    std::os::unix::fs::symlink(&central, tenants.join("app.sqlite")).unwrap();
    assert!(matches!(
        refused(&targets, "app"),
        TenancyError::Registry(_)
    ));

    std::fs::create_dir_all(central.parent().unwrap()).unwrap();
    std::fs::write(&central, b"CENTRAL-DATA").unwrap();

    let error = refused(&targets, "app");
    assert!(matches!(error, TenancyError::Registry(_)), "{error:?}");
    // A hard link made after the file appeared is refused as well.
    std::fs::remove_file(tenants.join("app.sqlite")).unwrap();
    std::fs::hard_link(&central, tenants.join("app.sqlite")).unwrap();
    assert!(matches!(
        refused(&targets, "app"),
        TenancyError::Registry(_)
    ));
    assert!(targets.target(&tenant("beta")).is_ok());
}

#[cfg(feature = "sqlite")]
#[test]
fn framework_sqlite_url_options_are_accepted() {
    // The framework reads these options itself, so a template may carry them.
    let root = tempfile::tempdir().unwrap();
    let central = root.path().join("app.sqlite");
    std::fs::write(&central, b"CENTRAL-DATA").unwrap();
    let tenants = root.path().join("tenants");
    for query in [
        "journal_mode=wal",
        "synchronous=normal",
        "busy_timeout=5000",
        "mode=rwc&journal_mode=wal&synchronous=full&busy_timeout=250",
    ] {
        let source = url_source(&format!("sqlite://{}?{query}", central.display()));

        let targets = sqlite_targets_in(Path::new("/"), &source, &tenants).unwrap();

        assert!(targets.target(&tenant("acme")).is_ok(), "{query}");
        // And the central file is still recognised through such a URL.
        let error = sqlite_targets_in(Path::new("/"), &source, root.path()).unwrap_err();
        assert!(
            matches!(error, TenancyError::Registry(_)),
            "{query}: {error:?}"
        );
    }
}

#[test]
fn an_empty_dbname_parameter_is_treated_as_absent() {
    let targets = pg_targets("postgres://u:p@h/tenant_acme?dbname=");
    let error = targets
        .target(&tenant("acme"))
        .err()
        .expect("the path is the central database");
    assert!(matches!(error, TenancyError::Registry(_)), "{error:?}");
    // The empty parameter is removed from the tenant's URL like any other `dbname`.
    let url = pg_tenant_url("postgres://u:p@h/central?dbname=", "tenant_acme").unwrap();
    assert_eq!(url, "postgres://u:p@h/tenant_acme");
}

#[test]
fn an_empty_dbname_parameter_names_the_user_database() {
    // The framework hands the server an empty database name, and the server then uses the user.
    let templates = [
        "postgres://tenant_acme:p@h/central?dbname=",
        "postgres://tenant_acme:p@h/central?dbname=central&dbname=",
        "postgres://u:p@h/central?dbname=&user=tenant_acme",
    ];
    for template in templates {
        let targets = pg_targets(template);

        let error = targets
            .target(&tenant("acme"))
            .err()
            .expect("the user names the database");

        assert!(
            matches!(error, TenancyError::Registry(_)),
            "{template}: {error:?}"
        );
        assert!(targets.target(&tenant("beta")).is_ok(), "{template}");
    }
    // With no user in the URL the framework connects as `postgres`, whatever `PGUSER` says.
    assert_eq!(pg_template_database("postgres://h").unwrap(), "postgres");
    assert_eq!(
        pg_template_database("postgres://h/central?dbname=").unwrap(),
        "postgres"
    );
}

/// The file SQLite opened for `url`, asked of the framework itself.
#[cfg(feature = "sqlite")]
async fn framework_file(base: &Path, url: &str) -> PathBuf {
    use laravel::config::database::Database;
    use laravel::db::DatabaseManager;

    let manager = DatabaseManager::new(&Database::default(), base);
    let connection = manager.connect(ConnectionConfig::new(url)).unwrap();
    let file = connection
        .query("SELECT file FROM pragma_database_list WHERE name = 'main'")
        .scalar::<String>()
        .await
        .unwrap()
        .expect("a main database");
    connection.close().await;
    PathBuf::from(file)
}

#[cfg(feature = "sqlite")]
#[tokio::test]
async fn a_sqlite_url_source_resolves_like_the_framework() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path().canonicalize().unwrap();
    let base = root.join("app");
    let tenants = root.join("tenants");
    std::fs::create_dir_all(base.join("db")).unwrap();
    let absolute = root.join("absolute.sqlite");
    let files = [
        base.join("db/relative.sqlite"),
        base.join("db/spaced name.sqlite"),
        base.join("up.sqlite"),
        absolute.clone(),
    ];
    for file in &files {
        std::fs::write(file, b"").unwrap();
    }
    let urls = [
        "sqlite:db/relative.sqlite".to_owned(),
        "sqlite://db/relative.sqlite?mode=rwc".to_owned(),
        "sqlite:db/relative.sqlite?mode=ro".to_owned(),
        "sqlite:db/spaced%20name.sqlite?mode=rw".to_owned(),
        "sqlite:db/../up.sqlite".to_owned(),
        format!("sqlite://{}?mode=rwc", absolute.display()),
        format!("sqlite:{}?mode=ro", absolute.display()),
        format!("sqlite:{}/db/../../absolute.sqlite", base.display()),
    ];
    for url in &urls {
        let layout = sqlite_paths::prepare(&[&url_source(url)], &base, &tenants).unwrap();
        let opened = framework_file(&base, url).await;
        let [mirrored] = layout.central.as_slice() else {
            panic!("{url}: {:?}", layout.central);
        };
        assert_eq!(
            sqlite_paths::sqlite_resolve(mirrored),
            sqlite_paths::sqlite_resolve(&opened),
            "{url}"
        );
    }
    // The URLs that name no file.
    for url in [
        "sqlite::memory:",
        "sqlite:",
        "sqlite:db/x.sqlite?mode=memory",
    ] {
        let layout = sqlite_paths::prepare(&[&url_source(url)], &base, &tenants).unwrap();
        assert!(layout.central.is_empty(), "{url}: {:?}", layout.central);
        assert_eq!(framework_file(&base, url).await, PathBuf::new(), "{url}");
    }
    assert!(!base.join("db/x.sqlite").exists());
}

#[cfg(all(feature = "sqlite", unix))]
#[test]
fn a_template_reached_through_a_symlinked_directory_is_refused() {
    let root = tempfile::tempdir().unwrap();
    let db = root.path().join("db");
    std::fs::create_dir(&db).unwrap();
    let link = root.path().join("link");
    std::os::unix::fs::symlink(&db, &link).unwrap();
    // The central file does not exist yet; only its directory is a link to the tenant directory.
    let error = sqlite_targets(&link.join("app.sqlite"), &db).unwrap_err();
    assert!(matches!(error, TenancyError::Registry(_)), "{error:?}");
}

#[cfg(all(feature = "sqlite", unix))]
#[test]
fn a_template_directory_that_becomes_a_link_to_the_tenant_directory_is_refused() {
    let root = tempfile::tempdir().unwrap();
    let (elsewhere, tenants) = (root.path().join("elsewhere"), root.path().join("tenants"));
    std::fs::create_dir(&elsewhere).unwrap();
    let link = root.path().join("link");
    std::os::unix::fs::symlink(&elsewhere, &link).unwrap();
    let targets = sqlite_targets(&link.join("app.sqlite"), &tenants).unwrap();
    assert!(targets.target(&tenant("app")).is_ok());

    // The link is repointed at the tenant directory. No file exists on either side yet, but the
    // central connection would create `app.sqlite` there.
    std::fs::remove_file(&link).unwrap();
    std::os::unix::fs::symlink(&tenants, &link).unwrap();

    let error = refused(&targets, "app");
    assert!(matches!(error, TenancyError::Registry(_)), "{error:?}");
    assert!(targets.target(&tenant("beta")).is_ok());
}

/// Tests for a central connection that is separate from the template.
mod central;
