//! Helpers for the registry, provisioning and migrator tests: a counting connection sink, a
//! tenancy runtime with the database bootstrapper over a per-test tenant directory, seeding of
//! SQLite tenant files, and a log capture for `tracing` output.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use laravel::config::database::{ConnectionConfig, SqliteOptions};
use laravel::db::{self, DatabaseManager, Migrations};
use tempfile::TempDir;
use tenantkit::{
    Bootstrapper, ConnectionRegistry, ConnectionSink, ContextCarrier, DatabaseBootstrapper,
    Provisioning, SqlTenantRepository, SqliteFileLock, SqliteProvisioner, TargetResolver,
    TemplateTargets, Tenancy, TenancyConfig, TenancyError, TenantMigrator,
};

use super::db::CENTRAL;
use super::tenant;

laravel::db::migrations!(pub fn tenant_migrations = "tests/fixtures/tenant_migrations");
laravel::db::migrations!(pub fn failing_migrations = "tests/fixtures/failing_migrations");

/// Forwards to the real [`DatabaseManager`] and records every call.
pub struct CountingSink {
    inner: Arc<DatabaseManager>,
    adds: Mutex<Vec<String>>,
    removes: Mutex<Vec<(String, bool)>>,
}

impl CountingSink {
    pub fn new(inner: Arc<DatabaseManager>) -> Arc<Self> {
        Arc::new(Self {
            inner,
            adds: Mutex::default(),
            removes: Mutex::default(),
        })
    }

    pub fn adds_of(&self, name: &str) -> usize {
        self.adds
            .lock()
            .unwrap()
            .iter()
            .filter(|n| *n == name)
            .count()
    }

    pub fn total_adds(&self) -> usize {
        self.adds.lock().unwrap().len()
    }

    /// `(name, close_now)` of every `remove`.
    pub fn removes(&self) -> Vec<(String, bool)> {
        self.removes.lock().unwrap().clone()
    }
}

impl ConnectionSink for CountingSink {
    fn add(&self, name: &str, config: ConnectionConfig) {
        self.adds.lock().unwrap().push(name.to_owned());
        ConnectionSink::add(&*self.inner, name, config);
    }

    fn remove(&self, name: &str, close_now: bool) {
        self.removes
            .lock()
            .unwrap()
            .push((name.to_owned(), close_now));
        ConnectionSink::remove(&*self.inner, name, close_now);
    }
}

/// A tenancy runtime over a per-test directory of SQLite tenant files.
///
/// Build it inside an application scope: it resolves the framework's database manager.
pub struct Harness {
    pub dir: TempDir,
    pub sink: Arc<CountingSink>,
    pub registry: Arc<ConnectionRegistry>,
    pub tenancy: Arc<Tenancy>,
}

impl Harness {
    /// Targets derived from the central SQLite connection as the template.
    pub fn new(capacity: usize) -> Self {
        Self::build(capacity, None, Vec::new())
    }

    /// Like [`new`](Self::new) with a custom target resolver.
    pub fn with_resolver(capacity: usize, resolver: Arc<dyn TargetResolver>) -> Self {
        Self::build(capacity, Some(resolver), Vec::new())
    }

    /// Like [`new`](Self::new) with extra bootstrappers after the database bootstrapper and
    /// the carrier (so they are innermost).
    pub fn with_inner(capacity: usize, inner: Vec<Arc<dyn Bootstrapper>>) -> Self {
        Self::build(capacity, None, inner)
    }

    fn build(
        capacity: usize,
        resolver: Option<Arc<dyn TargetResolver>>,
        inner: Vec<Arc<dyn Bootstrapper>>,
    ) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let manager: Arc<DatabaseManager> = db::manager().into();
        let sink = CountingSink::new(manager);
        let resolver = resolver.unwrap_or_else(|| {
            let template = db::connection(CENTRAL).unwrap();
            let targets = TemplateTargets::new(
                &template,
                &TenancyConfig::default(),
                dir.path(),
                std::path::Path::new(env!("CARGO_MANIFEST_DIR")),
            )
            .unwrap();
            Arc::new(targets)
        });
        let registry = Arc::new(ConnectionRegistry::new(sink.clone(), resolver, capacity));
        let mut chain: Vec<Arc<dyn Bootstrapper>> = vec![
            Arc::new(DatabaseBootstrapper::new(registry.clone())),
            Arc::new(ContextCarrier),
        ];
        chain.extend(inner);
        Self {
            dir,
            sink,
            registry,
            tenancy: Arc::new(Tenancy::new(CENTRAL, chain)),
        }
    }

    /// The SQLite file of a tenant.
    pub fn path(&self, id: &str) -> PathBuf {
        self.dir.path().join(format!("{id}.sqlite"))
    }

    /// Creates the tenant's file with `info(marker)` holding the row `<id>-marker`.
    pub async fn seed(&self, id: &str) {
        seed_file(&self.path(id), &format!("{id}-marker")).await;
    }

    /// The marker the tenant's own database returns inside `tenancy.run`.
    pub async fn read(&self, id: &str) -> Result<String, TenancyError> {
        self.tenancy
            .run(tenant(id), read_marker())
            .await?
            .map_err(TenancyError::from)
    }

    pub fn repo(&self) -> Arc<SqlTenantRepository> {
        Arc::new(SqlTenantRepository::new(CENTRAL))
    }

    pub fn lock(&self, timeout: Duration) -> Arc<SqliteFileLock> {
        Arc::new(SqliteFileLock::new(self.dir.path().to_path_buf(), timeout))
    }

    pub fn migrator(&self, migrations: Migrations, timeout: Duration) -> Arc<TenantMigrator> {
        Arc::new(TenantMigrator::new(
            migrations,
            self.lock(timeout),
            self.tenancy.clone(),
        ))
    }

    pub fn provisioner(&self) -> Arc<SqliteProvisioner> {
        Arc::new(SqliteProvisioner::new(self.dir.path().to_path_buf()))
    }

    /// A provisioning service over the central repository, this directory and `migrations`.
    pub fn provisioning(&self, migrations: Migrations, allow_destructive: bool) -> Provisioning {
        Provisioning::new(
            self.repo(),
            self.provisioner(),
            self.migrator(migrations, Duration::from_secs(5)),
            self.registry.clone(),
            allow_destructive,
        )
    }
}

/// Creates the SQLite file at `path` with `info(marker)` holding one row `marker`.
pub async fn seed_file(path: &Path, marker: &str) {
    let options = SqliteOptions::new().filename(path).create_if_missing(true);
    let connection = db::manager()
        .connect(ConnectionConfig::sqlite(options))
        .unwrap();
    connection
        .query("CREATE TABLE info (marker TEXT NOT NULL)")
        .statement()
        .await
        .unwrap();
    connection
        .query("INSERT INTO info (marker) VALUES (?)")
        .bind(marker)
        .statement()
        .await
        .unwrap();
    connection.close().await;
}

/// The marker row of the default connection.
pub async fn read_marker() -> laravel::Result<String> {
    let marker = db::query!("SELECT marker FROM info")
        .scalar::<String>()
        .await?;
    Ok(marker.unwrap_or_default())
}

/// Collects the text of every `tracing` event on the current thread while the guard lives.
pub struct LogCapture {
    lines: Arc<Mutex<Vec<String>>>,
    _guard: tracing::subscriber::DefaultGuard,
}

impl LogCapture {
    pub fn start() -> Self {
        keep_a_second_dispatcher();
        let lines = Arc::new(Mutex::new(Vec::new()));
        let guard = tracing::subscriber::set_default(Collector {
            lines: lines.clone(),
        });
        Self {
            lines,
            _guard: guard,
        }
    }

    pub fn text(&self) -> String {
        self.lines.lock().unwrap().join("\n")
    }
}

/// While only one dispatcher exists, `tracing-core` asks the current thread's dispatcher
/// whether a new callsite is wanted (`callsite.rs`, `Rebuilder::JustOne`). A callsite first hit
/// by another test's thread would then stay off for good, and a capture would miss it. With a
/// second dispatcher kept alive, every registered one is asked.
fn keep_a_second_dispatcher() {
    static KEPT: OnceLock<tracing::Dispatch> = OnceLock::new();
    KEPT.get_or_init(|| {
        tracing::Dispatch::new(Collector {
            lines: Arc::default(),
        })
    });
}

struct Collector {
    lines: Arc<Mutex<Vec<String>>>,
}

struct Fields(String);

impl tracing::field::Visit for Fields {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        self.0.push_str(&format!(" {}={value:?}", field.name()));
    }
}

impl tracing::Subscriber for Collector {
    fn enabled(&self, _metadata: &tracing::Metadata<'_>) -> bool {
        true
    }

    fn new_span(&self, _attributes: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }

    fn record(&self, _span: &tracing::span::Id, _values: &tracing::span::Record<'_>) {}

    fn record_follows_from(&self, _span: &tracing::span::Id, _follows: &tracing::span::Id) {}

    fn event(&self, event: &tracing::Event<'_>) {
        let mut fields = Fields(String::new());
        event.record(&mut fields);
        let line = format!(
            "{} {}{}",
            event.metadata().level(),
            event.metadata().target(),
            fields.0
        );
        self.lines.lock().unwrap().push(line);
    }

    fn enter(&self, _span: &tracing::span::Id) {}

    fn exit(&self, _span: &tracing::span::Id) {}
}
