//! A tenancy-free application on a file-backed SQLite central database, with the central
//! migrations registered, for the repository tests.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

use laravel::Application;
use laravel::container::Registrar;
use laravel::foundation::{ApplicationBuilder, ServiceProvider};
use laravel::testing::prelude::*;
use tempfile::TempDir;
use tenantkit::{
    DomainName, NewTenant, SqlTenantRepository, Tenant, TenantId, TenantRepository, TenantStatus,
    central_migrations,
};

/// A path that no other call returns, inside one temporary directory that lives as long as the
/// test process: `<prefix>-<n>.<extension>` (`<prefix>-<n>` for an empty extension). Nothing is
/// created.
pub fn scratch_path(prefix: &str, extension: &str) -> std::path::PathBuf {
    let directory = DIRECTORY
        .get_or_init(|| tempfile::tempdir().expect("a temporary directory"))
        .path();
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    if extension.is_empty() {
        directory.join(format!("{prefix}-{n}"))
    } else {
        directory.join(format!("{prefix}-{n}.{extension}"))
    }
}

/// Name of the central connection used by the tests (defined by `DB_CONNECTION`).
pub const CENTRAL: &str = "sqlite";

static DIRECTORY: OnceLock<TempDir> = OnceLock::new();
static COUNTER: AtomicUsize = AtomicUsize::new(0);

/// Registers the central migrations and the repository, as the real provider will.
pub struct TestProvider;

impl ServiceProvider for TestProvider {
    fn register(&self, app: &mut Registrar) {
        app.migrations().add(central_migrations());
        app.singleton(|_| async { Ok(SqlTenantRepository::new(CENTRAL)) });
    }
}

/// An application whose central database is a fresh SQLite file, so tests never share state.
///
/// Never call `refresh_database()` on it: that pins connections in transactions that are never
/// committed.
pub fn create() -> Application {
    builder().create()
}

/// The builder behind [`create`], for tests that add their own providers, routes or middleware.
pub fn builder() -> ApplicationBuilder {
    let file = scratch_path("central", "sqlite");
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_env("DB_CONNECTION", CENTRAL)
        .with_env(
            "DATABASE_URL",
            format!("sqlite://{}?mode=rwc", file.display()),
        )
        .with_providers(|providers| {
            providers.add(TestProvider);
        })
}

/// Runs the registered migrations on the central database.
pub async fn migrated(app: &Application) {
    app.command("migrate --force --no-interaction")
        .await
        .assert_successful();
}

/// The file of the central database, read from its connection configuration.
pub fn central_file() -> std::path::PathBuf {
    use laravel::config::database::Source;

    let connection = laravel::db::connection(CENTRAL).unwrap();
    match &connection.configuration().source {
        Source::Sqlite(options) => options.filename.clone(),
        // The tests configure `sqlite://<absolute path>?mode=rwc` (see `builder`).
        Source::Url(url) => {
            let path = url.strip_prefix("sqlite://").unwrap();
            path.split_once('?').map_or(path, |(path, _)| path).into()
        }
        _ => panic!("the central connection is not SQLite"),
    }
}

/// Registers a tenant (and its domains) in the central registry and moves it to `status` along
/// the lifecycle: `pending`, `provisioning`, `failed`, `ready`, `suspended` or `deleted`.
///
/// Call it after [`migrated`], inside the application scope.
pub async fn seed_tenant(id: &str, status: TenantStatus, domains: &[&str]) -> Tenant {
    let repo = SqlTenantRepository::new(CENTRAL);
    let id = TenantId::parse(id).unwrap();
    let domains: Vec<DomainName> = domains
        .iter()
        .map(|d| DomainName::parse(d).unwrap())
        .collect();
    let created = repo
        .create(&NewTenant::new(id.clone()), &domains)
        .await
        .unwrap();

    use TenantStatus::{Deleted, Failed, Pending, Provisioning, Ready, Suspended};
    let path: &[TenantStatus] = match status {
        Pending => &[],
        Provisioning => &[Provisioning],
        Failed => &[Provisioning, Failed],
        Ready => &[Provisioning, Ready],
        Suspended => &[Provisioning, Ready, Suspended],
        Deleted => &[Deleted],
        // `TenantStatus` is `#[non_exhaustive]`: a new status needs its path added here.
        other => panic!("seed_tenant has no lifecycle path to `{other}`"),
    };
    let mut from = Pending;
    for next in path {
        assert!(
            repo.transition(&id, from, *next).await.unwrap(),
            "{from} -> {next}"
        );
        from = *next;
    }
    Tenant { status, ..created }
}
