//! Integration tests of provisioning on SQLite: a real `SqlTenantRepository` on a central file,
//! a `SqliteProvisioner`, a `SqliteFileLock` and a `TenantMigrator` over the fixture set.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;
#[path = "provisioning/concurrency.rs"]
mod concurrency;
#[path = "provisioning/events.rs"]
mod events;
#[path = "provisioning/failing.rs"]
mod failing;
#[path = "provisioning/orphan.rs"]
mod orphan;
#[cfg(feature = "postgres")]
#[path = "provisioning/postgres.rs"]
mod postgres;
#[path = "provisioning/resume.rs"]
mod resume;

use std::sync::Arc;

use laravel::Application;
use laravel::db;
use laravel::db::Driver;
use tenantkit::{
    ConnectionRegistry, CreateTenant, DomainName, DropConfirmation, Provisioner, Provisioning,
    SqliteProvisioner, TenancyError, Tenant, TenantId, TenantRepository, TenantStatus,
};

type BoxFuture<'a, T> = std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send + 'a>>;

use common::db::{central_file, create, migrated};
use common::harness::{Harness, failing_migrations, tenant_migrations};
use common::tenant;

fn id(value: &str) -> TenantId {
    TenantId::parse(value).unwrap()
}

fn domain(value: &str) -> DomainName {
    DomainName::parse(value).unwrap()
}

fn request(tenant_id: &str, domains: &[&str]) -> CreateTenant {
    CreateTenant {
        id: id(tenant_id),
        domains: domains.iter().map(|value| domain(value)).collect(),
        data: serde_json::json!({}),
    }
}

async fn status_of(harness: &Harness, tenant_id: &str) -> Option<TenantStatus> {
    harness
        .repo()
        .find(&id(tenant_id))
        .await
        .unwrap()
        .map(|found| found.status)
}

async fn central_count(sql: &'static str) -> i64 {
    let central = db::connection("sqlite").unwrap();
    central.query(sql).scalar::<i64>().await.unwrap().unwrap()
}

async fn tenant_has_table(harness: &Harness, tenant_id: &str, table: &'static str) -> bool {
    harness
        .tenancy
        .run(tenant(tenant_id), async move {
            db::connection(&format!("tenant:{tenant_id}"))
                .unwrap()
                .query("SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?")
                .bind(table)
                .scalar::<i64>()
                .await
        })
        .await
        .unwrap()
        .unwrap()
        == Some(1)
}

#[laravel::test(app = create)]
async fn create_provisions_migrates_and_marks_ready(app: Application) {
    migrated(&app).await;
    let harness = Harness::new(4);
    let provisioning = harness.provisioning(tenant_migrations(), false);

    let created = provisioning.create(request("acme", &[])).await.unwrap();

    assert_eq!(created.status, TenantStatus::Ready);
    assert_eq!(status_of(&harness, "acme").await, Some(TenantStatus::Ready));
    assert!(harness.path("acme").is_file());
    assert!(tenant_has_table(&harness, "acme", "projects").await);
    assert!(tenant_has_table(&harness, "acme", "migrations").await);
}

#[laravel::test(app = create)]
async fn create_resumes_a_failed_tenant(app: Application) {
    migrated(&app).await;
    let harness = Harness::new(4);
    let failing = harness.provisioning(failing_migrations(), false);
    let good = harness.provisioning(tenant_migrations(), false);

    let first = failing.create(request("acme", &["acme.test"])).await;
    assert!(
        matches!(first, Err(TenancyError::Migration(_))),
        "{first:?}"
    );
    assert_eq!(
        status_of(&harness, "acme").await,
        Some(TenantStatus::Failed)
    );

    let resumed = good.create(request("acme", &["acme.test"])).await.unwrap();

    assert_eq!(resumed.status, TenantStatus::Ready);
    assert_eq!(status_of(&harness, "acme").await, Some(TenantStatus::Ready));
    assert!(tenant_has_table(&harness, "acme", "projects").await);
    assert_eq!(central_count("SELECT COUNT(*) FROM tenants").await, 1);
    assert_eq!(central_count("SELECT COUNT(*) FROM domains").await, 1);
}

#[laravel::test(app = create)]
async fn failed_provisioning_never_leaves_status_ready_and_returns_the_error(app: Application) {
    migrated(&app).await;
    let harness = Harness::new(4);
    let failing = harness.provisioning(failing_migrations(), false);

    let outcome = failing.create(request("acme", &[])).await;

    let Err(TenancyError::Migration(text)) = outcome else {
        panic!("expected a migration error, got {outcome:?}");
    };
    assert!(!text.contains("secret-value"), "{text}");
    assert!(!text.contains("INSERT"), "{text}");
    let status = status_of(&harness, "acme").await;
    assert_eq!(status, Some(TenantStatus::Failed));
    assert_ne!(status, Some(TenantStatus::Ready));
}

#[laravel::test(app = create)]
async fn create_refuses_a_ready_tenant_with_already_exists_and_a_provisioning_tenant_with_conflict(
    app: Application,
) {
    migrated(&app).await;
    let harness = Harness::new(4);
    let provisioning = harness.provisioning(tenant_migrations(), false);
    provisioning.create(request("acme", &[])).await.unwrap();

    let again = provisioning.create(request("acme", &[])).await;
    assert!(
        matches!(again, Err(TenancyError::AlreadyExists)),
        "{again:?}"
    );

    // A tenant another process is provisioning right now.
    let repo = harness.repo();
    let new = tenantkit::NewTenant::new(id("beta"));
    repo.create(&new, &[]).await.unwrap();
    assert!(
        repo.transition(
            &id("beta"),
            TenantStatus::Pending,
            TenantStatus::Provisioning
        )
        .await
        .unwrap()
    );
    let busy = provisioning.create(request("beta", &[])).await;
    assert!(matches!(busy, Err(TenancyError::Conflict)), "{busy:?}");
    assert_eq!(
        status_of(&harness, "beta").await,
        Some(TenantStatus::Provisioning)
    );
    assert!(!harness.path("beta").exists());
}

#[laravel::test(app = create)]
async fn create_attaches_domains_and_rejects_a_taken_domain_before_creating_any_file(
    app: Application,
) {
    migrated(&app).await;
    let harness = Harness::new(4);
    let provisioning = harness.provisioning(tenant_migrations(), false);
    provisioning
        .create(request("acme", &["acme.test", "www.acme.test"]))
        .await
        .unwrap();
    assert_eq!(
        harness.repo().domains_of(&id("acme")).await.unwrap(),
        [domain("acme.test"), domain("www.acme.test")]
    );

    let taken = provisioning.create(request("beta", &["acme.test"])).await;

    assert!(matches!(taken, Err(TenancyError::DomainTaken)), "{taken:?}");
    assert_eq!(status_of(&harness, "beta").await, None, "no tenant row");
    assert!(!harness.path("beta").exists(), "no sqlite file");
}

#[laravel::test(app = create)]
async fn destroy_requires_allow_destructive(app: Application) {
    migrated(&app).await;
    let harness = Harness::new(4);
    let provisioning = harness.provisioning(tenant_migrations(), false);
    let created = provisioning.create(request("acme", &[])).await.unwrap();

    let outcome = provisioning
        .destroy(&created, &DropConfirmation::for_tenant(&id("acme")))
        .await;

    let Err(TenancyError::Provisioning(text)) = outcome else {
        panic!("expected a provisioning error, got {outcome:?}");
    };
    assert!(text.contains("disabled"), "{text}");
    assert!(harness.path("acme").is_file());
    assert!(
        harness.registry.contains(&id("acme")),
        "the pool must be untouched"
    );
}

#[laravel::test(app = create)]
async fn destroy_requires_a_matching_confirmation(app: Application) {
    migrated(&app).await;
    let harness = Harness::new(4);
    let provisioning = harness.provisioning(tenant_migrations(), true);
    let created = provisioning.create(request("acme", &[])).await.unwrap();

    let outcome = provisioning
        .destroy(&created, &DropConfirmation::for_tenant(&id("beta")))
        .await;

    let Err(TenancyError::Provisioning(text)) = outcome else {
        panic!("expected a provisioning error, got {outcome:?}");
    };
    assert!(text.contains("confirmation"), "{text}");
    assert!(harness.path("acme").is_file());
    assert!(harness.registry.contains(&id("acme")));
}

#[laravel::test(app = create)]
async fn destroy_evicts_the_pool_then_removes_the_file(app: Application) {
    migrated(&app).await;
    let harness = Harness::new(4);
    let provisioning = harness.provisioning(tenant_migrations(), true);
    let created = provisioning.create(request("acme", &[])).await.unwrap();
    assert!(harness.registry.contains(&id("acme")));
    assert!(harness.path("acme").is_file());

    provisioning
        .destroy(&created, &DropConfirmation::for_tenant(&id("acme")))
        .await
        .unwrap();

    assert!(!harness.registry.contains(&id("acme")));
    assert!(
        harness
            .sink
            .removes()
            .contains(&("tenant:acme".to_owned(), true))
    );
    assert!(!harness.path("acme").exists());
    for suffix in ["-wal", "-shm", "-journal"] {
        let sibling = format!("{}{suffix}", harness.path("acme").display());
        assert!(!std::path::Path::new(&sibling).exists(), "{sibling}");
    }
}

#[laravel::test(app = create)]
async fn destroy_marks_the_tenant_deleted_before_its_storage_goes(app: Application) {
    migrated(&app).await;
    let harness = Harness::new(4);
    let provisioning = harness.provisioning(tenant_migrations(), true);
    let created = provisioning.create(request("acme", &[])).await.unwrap();
    assert_eq!(status_of(&harness, "acme").await, Some(TenantStatus::Ready));

    provisioning
        .destroy(&created, &DropConfirmation::for_tenant(&id("acme")))
        .await
        .unwrap();

    // Identification answers 404 for a deleted tenant, never a 500 on missing storage.
    assert_eq!(
        status_of(&harness, "acme").await,
        Some(TenantStatus::Deleted)
    );
    assert!(!harness.path("acme").exists());
    // A deleted id is never provisioned again.
    let again = provisioning.create(request("acme", &[])).await;
    assert!(again.is_err(), "{again:?}");
}

#[laravel::test(app = create)]
async fn destroy_refuses_a_tenant_that_is_being_provisioned(app: Application) {
    migrated(&app).await;
    let harness = Harness::new(4);
    let provisioning = harness.provisioning(tenant_migrations(), true);
    let created = provisioning.create(request("acme", &[])).await.unwrap();
    // Force the row into `provisioning` the way a crashed create leaves it.
    let central = db::connection("sqlite").unwrap();
    central
        .query("UPDATE tenants SET status = 'provisioning' WHERE id = 'acme'")
        .statement()
        .await
        .unwrap();

    let outcome = provisioning
        .destroy(&created, &DropConfirmation::for_tenant(&id("acme")))
        .await;

    assert!(
        matches!(outcome, Err(TenancyError::Conflict)),
        "{outcome:?}"
    );
    assert!(harness.path("acme").is_file(), "storage must be untouched");
    assert_eq!(
        status_of(&harness, "acme").await,
        Some(TenantStatus::Provisioning)
    );
}

#[laravel::test(app = create)]
async fn destroy_is_idempotent_when_the_file_is_missing(app: Application) {
    migrated(&app).await;
    let harness = Harness::new(4);
    let provisioning = harness.provisioning(tenant_migrations(), true);
    let created = provisioning.create(request("acme", &[])).await.unwrap();
    let confirm = DropConfirmation::for_tenant(&id("acme"));

    provisioning.destroy(&created, &confirm).await.unwrap();
    provisioning.destroy(&created, &confirm).await.unwrap();

    assert!(!harness.path("acme").exists());
}

#[laravel::test(app = create)]
async fn sqlite_create_is_idempotent_and_never_truncates(_app: Application) {
    let harness = Harness::new(4);
    let provisioner = harness.provisioner();
    let acme = tenant("acme");
    harness.seed("acme").await;
    let before = std::fs::read(harness.path("acme")).unwrap();
    assert!(!before.is_empty());

    provisioner.create(&acme).await.unwrap();
    provisioner.create(&acme).await.unwrap();

    assert_eq!(std::fs::read(harness.path("acme")).unwrap(), before);
    assert!(provisioner.exists(&acme).await.unwrap());
    assert_eq!(harness.read("acme").await.unwrap(), "acme-marker");
    // A missing file is created empty.
    let beta = tenant("beta");
    assert!(!provisioner.exists(&beta).await.unwrap());
    provisioner.create(&beta).await.unwrap();
    assert_eq!(std::fs::metadata(harness.path("beta")).unwrap().len(), 0);
}

#[cfg(unix)]
#[laravel::test(app = create)]
async fn sqlite_files_are_owner_only(app: Application) {
    use std::os::unix::fs::PermissionsExt;

    migrated(&app).await;
    let harness = Harness::new(4);
    let provisioning = harness.provisioning(tenant_migrations(), false);
    provisioning.create(request("acme", &[])).await.unwrap();

    let mode =
        |path: &std::path::Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;

    assert_eq!(mode(&harness.path("acme")), 0o600);
    let lock = harness.dir.path().join("acme.sqlite.lock");
    assert_eq!(mode(&lock), 0o600);
}

#[laravel::test(app = create)]
async fn sqlite_path_never_escapes_the_directory(_app: Application) {
    let dir = tempfile::tempdir().unwrap();
    let provisioner = SqliteProvisioner::new(dir.path().to_path_buf());
    let long = format!("a{}", "b".repeat(39));
    let edge_ids = [
        "abc",
        "a_b",
        "abc_",
        "a__",
        "a00",
        "z99",
        "tenant_one",
        long.as_str(),
    ];

    for value in edge_ids {
        provisioner.create(&tenant(value)).await.unwrap();

        let expected = dir.path().join(format!("{value}.sqlite"));
        assert!(expected.is_file(), "{value}");
        assert_eq!(expected.parent(), Some(dir.path()));
    }

    // Every entry sits directly in the directory: nothing was created below or above it.
    let entries: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(entries.len(), edge_ids.len());
    assert!(entries.iter().all(|entry| entry.path().is_file()));
}

#[cfg(feature = "postgres")]
#[laravel::test(app = create)]
async fn provisioning_error_never_contains_the_template_password(app: Application) {
    use laravel::config::database::ConnectionConfig;
    use std::time::Duration;
    use tenantkit::PostgresProvisioner;

    const PASSWORD: &str = "Sup3rS3cretPw";
    migrated(&app).await;
    let logs = common::harness::LogCapture::start();
    let harness = Harness::new(4);
    // An admin connection to a server that is not there; its URL carries a known password.
    let admin = db::manager()
        .connect(ConnectionConfig::new(format!(
            "postgres://tenant_admin:{PASSWORD}@127.0.0.1:1/central?password={PASSWORD}"
        )))
        .unwrap();
    let provisioning = Provisioning::new(
        harness.repo(),
        Arc::new(PostgresProvisioner::new(admin).unwrap()),
        harness.migrator(tenant_migrations(), Duration::from_secs(1)),
        harness.registry.clone(),
        false,
    );

    let outcome = provisioning.create(request("acme", &[])).await;

    let error = outcome.unwrap_err();
    let text = format!("{error} {error:?}");
    assert!(matches!(error, TenancyError::Provisioning(_)), "{text}");
    assert!(!text.contains(PASSWORD), "{text}");
    assert!(!text.contains("tenant_admin"), "{text}");
    assert!(!text.contains("postgres://"), "{text}");
    let captured = logs.text();
    assert!(captured.contains("provisioning failed"), "{captured}");
    assert!(!captured.contains(PASSWORD), "{captured}");
    assert!(!captured.contains("postgres://"), "{captured}");
    assert_eq!(
        status_of(&harness, "acme").await,
        Some(TenantStatus::Failed)
    );
}

#[laravel::test(app = create)]
async fn a_failed_migration_log_line_holds_no_sql_or_values(app: Application) {
    migrated(&app).await;
    let logs = common::harness::LogCapture::start();
    let harness = Harness::new(4);
    let failing = harness.provisioning(failing_migrations(), false);

    let _ = failing.create(request("acme", &[])).await.unwrap_err();

    let captured = logs.text();
    assert!(captured.contains("provisioning failed"), "{captured}");
    assert!(!captured.contains("secret-value"), "{captured}");
    assert!(!captured.contains("INSERT INTO"), "{captured}");
}

/// A provisioner whose `destroy` simulates a request that registers the tenant's pool while the
/// storage is being dropped.
struct RacingProvisioner {
    registry: Arc<ConnectionRegistry>,
}

impl Provisioner for RacingProvisioner {
    fn driver(&self) -> Driver {
        Driver::Sqlite
    }

    fn create<'a>(&'a self, _tenant: &'a Tenant) -> BoxFuture<'a, Result<(), TenancyError>> {
        Box::pin(async { Ok(()) })
    }

    fn exists<'a>(&'a self, _tenant: &'a Tenant) -> BoxFuture<'a, Result<bool, TenancyError>> {
        Box::pin(async { Ok(true) })
    }

    fn destroy<'a>(
        &'a self,
        tenant: &'a Tenant,
        _confirm: &'a DropConfirmation,
    ) -> BoxFuture<'a, Result<(), TenancyError>> {
        Box::pin(async move {
            drop(self.registry.ensure(tenant)?);
            Ok(())
        })
    }
}

#[laravel::test(app = create)]
async fn destroy_also_forgets_a_pool_registered_while_the_storage_was_dropped(app: Application) {
    migrated(&app).await;
    let harness = Harness::new(4);
    let provisioning = Provisioning::new(
        harness.repo(),
        Arc::new(RacingProvisioner {
            registry: harness.registry.clone(),
        }),
        harness.migrator(tenant_migrations(), std::time::Duration::from_secs(1)),
        harness.registry.clone(),
        true,
    );
    let acme = tenant("acme");
    // `destroy` drops only storage proven to be the tenant's: a real row and a marked file.
    harness
        .provisioning(tenant_migrations(), false)
        .create(request("acme", &[]))
        .await
        .unwrap();

    provisioning
        .destroy(&acme, &DropConfirmation::for_tenant(&id("acme")))
        .await
        .unwrap();

    assert!(
        !harness.registry.contains(&id("acme")),
        "a racing pool outlived the destroy"
    );
    assert!(db::connection("tenant:acme").is_err());
}

#[laravel::test(app = create)]
async fn the_services_futures_are_send(app: Application) {
    fn assert_send<T: Send>(_: &T) {}
    migrated(&app).await;
    let harness = Harness::new(4);
    let provisioning = harness.provisioning(tenant_migrations(), true);
    let migrator = harness.migrator(tenant_migrations(), std::time::Duration::from_secs(1));
    let acme = tenant("acme");
    let confirm = DropConfirmation::for_tenant(&id("acme"));

    assert_send(&provisioning.create(request("acme", &[])));
    assert_send(&provisioning.destroy(&acme, &confirm));
    assert_send(&migrator.migrate(&acme));
}

#[cfg(feature = "postgres")]
#[laravel::test(app = create)]
async fn pg_admin_constructors_refuse_a_registered_connection(_app: Application) {
    use std::time::Duration;

    use laravel::config::database::ConnectionConfig;
    use tenantkit::{PgAdvisoryLock, PostgresProvisioner};

    // Creating the handles opens no connection, so no server is needed.
    let config = || ConnectionConfig::new("postgres://admin:Sup3rS3cret@127.0.0.1:1/postgres");
    let on_demand = db::manager().connect(config()).unwrap();
    assert_eq!(on_demand.name(), "on-demand");
    assert!(PostgresProvisioner::new(on_demand.clone()).is_ok());
    assert!(PgAdvisoryLock::new(on_demand, Duration::ZERO).is_ok());

    // An on-demand handle that is not PostgreSQL is refused.
    let sqlite = db::manager()
        .connect(ConnectionConfig::new("sqlite::memory:"))
        .unwrap();
    assert!(matches!(
        PostgresProvisioner::new(sqlite.clone()),
        Err(TenancyError::Config(_))
    ));
    assert!(matches!(
        PgAdvisoryLock::new(sqlite, Duration::ZERO),
        Err(TenancyError::Config(_))
    ));

    // A registered connection (the central one, or any other name) is refused.
    db::manager().add_connection("admin_registered", config());
    for name in ["sqlite", "admin_registered"] {
        let registered = db::connection(name).unwrap();
        let error = PostgresProvisioner::new(registered.clone()).unwrap_err();
        assert!(
            matches!(error, TenancyError::Config(_)),
            "{name}: {error:?}"
        );
        let error = PgAdvisoryLock::new(registered, Duration::ZERO).unwrap_err();
        assert!(
            matches!(error, TenancyError::Config(_)),
            "{name}: {error:?}"
        );
        assert!(!format!("{error}").contains("Sup3rS3cret"));
    }
}

#[cfg(unix)]
#[laravel::test(app = create)]
async fn provisioning_a_tenant_that_collides_with_the_central_file_fails_and_leaves_it_alone(
    app: Application,
) {
    migrated(&app).await;
    let harness = Harness::new(4);
    let provisioning = harness.provisioning(tenant_migrations(), true);
    // The tenant `app`'s file is a link to the central database file.
    let link = harness.path("app");
    std::os::unix::fs::symlink(central_file(), &link).unwrap();
    let tables = || central_count("SELECT COUNT(*) FROM sqlite_master");
    let applied = || central_count("SELECT COUNT(*) FROM migrations");
    let (tables_before, applied_before) = (tables().await, applied().await);

    let outcome = provisioning.create(request("app", &[])).await;

    let Err(TenancyError::Registry(text)) = outcome else {
        panic!("expected a registry error, got {outcome:?}");
    };
    assert!(!text.contains("sqlite"), "{text}");
    assert_eq!(status_of(&harness, "app").await, Some(TenantStatus::Failed));
    assert_eq!(tables().await, tables_before, "central schema changed");
    assert_eq!(
        applied().await,
        applied_before,
        "central migrations changed"
    );
    assert_eq!(
        central_count("SELECT COUNT(*) FROM sqlite_master WHERE name = 'projects'").await,
        0
    );
    assert!(!harness.registry.contains(&id("app")));
    // Destroying that tenant is refused too: it would remove what is not the tenant's.
    let found = harness.repo().find(&id("app")).await.unwrap().unwrap();
    let destroyed = provisioning
        .destroy(&found, &DropConfirmation::for_tenant(&id("app")))
        .await;
    assert!(
        matches!(destroyed, Err(TenancyError::Registry(_))),
        "{destroyed:?}"
    );
    assert!(link.exists(), "the link must still be there");
    assert!(central_file().is_file());
}

#[laravel::test(app = create)]
async fn a_tenant_directory_holding_the_central_file_is_rejected_at_construction(
    _app: Application,
) {
    use std::path::Path;

    use tenantkit::{TemplateTargets, TenancyConfig};

    let central = db::connection("sqlite").unwrap();
    let central_dir = central_file().parent().unwrap().to_path_buf();
    let base = Path::new(env!("CARGO_MANIFEST_DIR"));

    let error =
        TemplateTargets::new(&central, &TenancyConfig::default(), &central_dir, base).unwrap_err();

    assert!(matches!(error, TenancyError::Registry(_)), "{error:?}");
    let own_dir = tempfile::tempdir().unwrap();
    assert!(
        TemplateTargets::new(&central, &TenancyConfig::default(), own_dir.path(), base).is_ok()
    );
}

/// The reviewer's reproduction: a relative central file (with framework-only URL options) is
/// opened by the framework under the application base path, not the working directory.
#[tokio::test(flavor = "multi_thread")]
async fn a_relative_central_file_is_found_where_the_framework_opens_it() {
    use tenantkit::{TemplateTargets, TenancyConfig};

    let base = tempfile::tempdir().unwrap();
    std::fs::create_dir(base.path().join("db")).unwrap();
    let app = Application::configure()
        .for_testing(base.path())
        .with_env("DB_CONNECTION", "sqlite")
        .with_env(
            "DATABASE_URL",
            "sqlite:db/app.sqlite?mode=rwc&journal_mode=wal&synchronous=normal&busy_timeout=2000",
        )
        .create();
    app.scope(async || {
        let central = db::connection("sqlite").unwrap();
        central
            .query("CREATE TABLE central_marker (id INTEGER)")
            .statement()
            .await
            .unwrap();
        // The framework put the file under the base path.
        assert!(base.path().join("db").join("app.sqlite").is_file());
        assert!(
            !std::env::current_dir()
                .unwrap()
                .join("db")
                .join("app.sqlite")
                .exists()
        );
        let config = TenancyConfig::default();

        // Its directory is refused as a tenant directory, written absolutely or relatively.
        for dir in [base.path().join("db"), "db".into(), "x/../db".into()] {
            let error = TemplateTargets::new(&central, &config, &dir, base.path()).unwrap_err();
            assert!(
                matches!(error, TenancyError::Registry(_)),
                "{dir:?}: {error:?}"
            );
        }
        // Another directory is fine, and the framework-only options did not break parsing.
        let targets = TemplateTargets::new(&central, &config, "tenants".as_ref(), base.path());
        assert!(targets.is_ok());
        assert!(base.path().join("tenants").is_dir());
    })
    .await;
}
