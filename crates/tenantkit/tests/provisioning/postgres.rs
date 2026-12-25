//! The orphan marker against a real PostgreSQL server (13 or newer). Ignored by default: set
//! `TENANTKIT_TEST_PG_URL` to the URL of a maintenance database whose user may create and drop
//! databases, then run `cargo nextest run -p laravel-tenantkit --all-features --run-ignored all`.
//! The databases it creates are named for this run only; a passing run drops them.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use laravel::Application;
use laravel::config::database::ConnectionConfig;
use laravel::db::{self, Connection};
use tenantkit::{
    DropConfirmation, NewTenant, PostgresProvisioner, Provisioning, ProvisioningStep,
    TemplateTargets, TenancyConfig, TenancyError, TenantRepository, TenantStatus,
};

use super::common::db::{create, migrated};
use super::common::harness::{Harness, tenant_migrations};
use super::resume::state_of;
use super::{id, request, status_of};

/// The server under test and the names this run uses on it.
struct Server {
    url: String,
    run: String,
}

impl Server {
    fn from_env() -> Self {
        let url = std::env::var("TENANTKIT_TEST_PG_URL").expect("set TENANTKIT_TEST_PG_URL");
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .subsec_nanos();
        let run = format!("pg{}_{nanos}", std::process::id());
        Self { url, run }
    }

    fn tenant(&self, name: &str) -> String {
        format!("{name}_{}", self.run)
    }

    fn connect(&self, database: Option<&str>) -> Connection {
        let mut url = url::Url::parse(&self.url).unwrap();
        if let Some(database) = database {
            url.set_path(database);
        }
        db::manager()
            .connect(ConnectionConfig::new(url.as_str()))
            .unwrap()
    }

    /// Runs one statement on `database`, or on the maintenance database.
    async fn run(&self, database: Option<&str>, sql: &str) {
        let connection = self.connect(database);
        connection
            .query(db::AssertSqlSafe(sql.to_owned()))
            .statement()
            .await
            .unwrap();
        connection.close().await;
    }

    /// The first column of the rows of `sql` on `database`.
    async fn rows(&self, database: Option<&str>, sql: &str) -> Vec<String> {
        let connection = self.connect(database);
        let rows = connection
            .query(db::AssertSqlSafe(sql.to_owned()))
            .select_as::<(String,)>()
            .await
            .unwrap();
        connection.close().await;
        rows.into_iter().map(|row| row.0).collect()
    }

    async fn exists(&self, tenant: &str) -> bool {
        let sql =
            format!("SELECT datname::text FROM pg_database WHERE datname = 'tenant_{tenant}'");
        !self.rows(None, &sql).await.is_empty()
    }

    /// A harness whose tenants live on this server, and a provisioning service for it.
    fn provisioning(&self) -> (Harness, Provisioning) {
        let targets = TemplateTargets::new(
            &self.connect(None),
            &TenancyConfig::default(),
            Path::new("unused"),
            Path::new(env!("CARGO_MANIFEST_DIR")),
        )
        .unwrap();
        let harness = Harness::with_resolver(4, Arc::new(targets));
        let provisioning = Provisioning::new(
            harness.repo(),
            Arc::new(PostgresProvisioner::new(self.connect(None)).unwrap()),
            harness.migrator(tenant_migrations(), Duration::from_secs(5)),
            harness.registry.clone(),
            true,
        );
        (harness, provisioning)
    }

    async fn drop_tenants(&self, tenants: &[String]) {
        for tenant in tenants {
            let sql = format!("DROP DATABASE IF EXISTS \"tenant_{tenant}\" WITH (FORCE)");
            self.run(None, &sql).await;
        }
    }
}

const MARKER_SQL: &str = "SELECT tenant_id::text FROM tenantkit_meta WHERE id = 1";

/// The row a run leaves when it dies after `CREATE DATABASE` and before the marker.
async fn crashed_after_create(server: &Server, harness: &Harness, tenant_id: &str) {
    let repo = harness.repo();
    let tenant = id(tenant_id);
    repo.create(&NewTenant::new(tenant.clone()), &[])
        .await
        .unwrap();
    let seen = repo.provisioning_state(&tenant).await.unwrap().unwrap();
    let claim = repo
        .claim_provisioning(&tenant, &seen, "token-of-the-dead-run")
        .await
        .unwrap()
        .unwrap();
    assert!(
        repo.record_step(&tenant, &claim, ProvisioningStep::CreatingDatabase)
            .await
            .unwrap()
    );
    let sql = format!("CREATE DATABASE \"tenant_{tenant_id}\"");
    server.run(None, &sql).await;
}

/// A new database is marked, destroyed only with its marker, and a dead run's one is adopted.
async fn marks_and_adopts(server: &Server, harness: &Harness, provisioning: &Provisioning) {
    let marked = server.tenant("marked");
    let created = provisioning.create(request(&marked, &[])).await.unwrap();
    let database = format!("tenant_{marked}");
    assert_eq!(created.status, TenantStatus::Ready);
    assert_eq!(
        server.rows(Some(&database), MARKER_SQL).await,
        [&marked[..]]
    );

    let adopted = server.tenant("adopted");
    crashed_after_create(server, harness, &adopted).await;
    let resumed = provisioning
        .take_over(&id(&adopted), state_of(harness, &adopted).await.attempts)
        .await
        .unwrap();
    assert_eq!(resumed.status, TenantStatus::Ready);
    let database_of_adopted = format!("tenant_{adopted}");
    assert_eq!(
        server.rows(Some(&database_of_adopted), MARKER_SQL).await,
        [&adopted[..]]
    );

    server
        .run(Some(&database), "UPDATE tenantkit_meta SET token = 'other'")
        .await;
    let confirm = DropConfirmation::for_tenant(&id(&marked));
    let refused = provisioning.destroy(&created, &confirm).await;
    assert!(
        matches!(refused, Err(TenancyError::OrphanForeign)),
        "{refused:?}"
    );
    assert!(
        server.exists(&marked).await,
        "a foreign database was dropped"
    );
    let confirm = DropConfirmation::for_tenant(&id(&adopted));
    provisioning.destroy(&resumed, &confirm).await.unwrap();
    assert!(!server.exists(&adopted).await);
}

/// A database that was already there, or that holds anything at all, is refused and left alone.
async fn refuses_orphans(server: &Server, harness: &Harness, provisioning: &Provisioning) {
    let unmarked = server.tenant("unmarked");
    server
        .run(None, &format!("CREATE DATABASE \"tenant_{unmarked}\""))
        .await;
    let outcome = provisioning.create(request(&unmarked, &[])).await;
    assert!(
        matches!(outcome, Err(TenancyError::OrphanUnmarked)),
        "an empty database nobody recorded creating: {outcome:?}"
    );

    // Something other than a table in `public` still counts as "not empty".
    let used = server.tenant("used");
    crashed_after_create(server, harness, &used).await;
    let database = format!("tenant_{used}");
    server.run(Some(&database), "CREATE SCHEMA other").await;
    server
        .run(Some(&database), "CREATE SEQUENCE other.leftover")
        .await;
    let outcome = provisioning
        .take_over(&id(&used), state_of(harness, &used).await.attempts)
        .await;
    assert!(
        matches!(outcome, Err(TenancyError::OrphanUnmarked)),
        "{outcome:?}"
    );
    let marker_tables = "SELECT relname::text FROM pg_class WHERE relname = 'tenantkit_meta'";
    for tenant in [&unmarked, &used] {
        let database = format!("tenant_{tenant}");
        assert!(server.rows(Some(&database), marker_tables).await.is_empty());
        assert_eq!(status_of(harness, tenant).await, Some(TenantStatus::Failed));
    }
}

/// Large objects outlive the tables that pointed at them: a database holding only one is not
/// empty, although it has no relation.
async fn refuses_large_objects(server: &Server, harness: &Harness, provisioning: &Provisioning) {
    let blob = server.tenant("blob");
    crashed_after_create(server, harness, &blob).await;
    let database = format!("tenant_{blob}");
    server
        .run(Some(&database), "SELECT lo_from_bytea(0, 'x')")
        .await;

    let outcome = provisioning
        .take_over(&id(&blob), state_of(harness, &blob).await.attempts)
        .await;

    assert!(
        matches!(outcome, Err(TenancyError::OrphanUnmarked)),
        "{outcome:?}"
    );
    let kept = "SELECT COUNT(*)::text FROM pg_largeobject_metadata";
    assert_eq!(server.rows(Some(&database), kept).await, ["1"]);
    let relations = "SELECT relname::text FROM pg_class WHERE relname = 'tenantkit_meta'";
    assert!(server.rows(Some(&database), relations).await.is_empty());
}

#[laravel::test(app = create)]
#[ignore = "needs a PostgreSQL server: TENANTKIT_TEST_PG_URL"]
async fn a_postgres_database_is_marked_refused_and_adopted(app: Application) {
    migrated(&app).await;
    let server = Server::from_env();
    let (harness, provisioning) = server.provisioning();
    let tenants = ["marked", "adopted", "unmarked", "used", "blob"].map(|name| server.tenant(name));

    marks_and_adopts(&server, &harness, &provisioning).await;
    refuses_orphans(&server, &harness, &provisioning).await;
    refuses_large_objects(&server, &harness, &provisioning).await;

    server.drop_tenants(&tenants).await;
}
