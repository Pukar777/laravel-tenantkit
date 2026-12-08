//! A tenancy-free application on a file-backed SQLite central database, with the central
//! migrations registered, for the repository tests.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

use laravel::Application;
use laravel::container::Registrar;
use laravel::foundation::ServiceProvider;
use laravel::testing::prelude::*;
use tempfile::TempDir;
use tenantkit::{SqlTenantRepository, central_migrations};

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
    let directory = DIRECTORY
        .get_or_init(|| tempfile::tempdir().expect("a temporary directory"))
        .path();
    let file = directory.join(format!(
        "central-{}.sqlite",
        COUNTER.fetch_add(1, Ordering::SeqCst)
    ));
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
        .create()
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
    use laravel::db::sqlx::sqlite::SqliteConnectOptions;

    let connection = laravel::db::connection(CENTRAL).unwrap();
    match &connection.configuration().source {
        Source::Sqlite(options) => options.get_filename().to_path_buf(),
        Source::Url(url) => url
            .parse::<SqliteConnectOptions>()
            .unwrap()
            .get_filename()
            .to_path_buf(),
        _ => panic!("the central connection is not SQLite"),
    }
}
