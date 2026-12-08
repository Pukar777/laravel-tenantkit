//! Integration tests of the tenant migrator on SQLite: the `SqliteFileLock`, the fixture tenant
//! set (two migrations) and the always-failing set.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use laravel::Application;
use laravel::db;
use tenantkit::{
    Bootstrapper, MigrationLock, Provisioner, ScopedFuture, SqliteFileLock, TenancyError, Tenant,
    tenancy,
};

use common::db::{create, migrated};
use common::harness::{Harness, failing_migrations, tenant_migrations};
use common::tenant;

const TIMEOUT: Duration = Duration::from_secs(10);

/// A tenant whose (empty) SQLite file exists, as provisioning leaves it before migrating.
async fn provisioned(harness: &Harness, id: &str) -> Arc<Tenant> {
    let acme = tenant(id);
    harness.provisioner().create(&acme).await.unwrap();
    acme
}

async fn tenant_scalar(harness: &Harness, id: &str, sql: &'static str) -> i64 {
    harness
        .tenancy
        .run(tenant(id), async move {
            db::connection(&format!("tenant:{id}"))
                .unwrap()
                .query(sql)
                .scalar::<i64>()
                .await
        })
        .await
        .unwrap()
        .unwrap()
        .unwrap()
}

#[laravel::test(app = create)]
async fn migrates_a_fresh_tenant_and_reports_the_count(_app: Application) {
    let harness = Harness::new(4);
    let migrator = harness.migrator(tenant_migrations(), TIMEOUT);
    let acme = provisioned(&harness, "acme").await;

    assert_eq!(migrator.migrate(&acme).await.unwrap(), 2);
    assert_eq!(migrator.migrate(&acme).await.unwrap(), 0);

    let status = tenant_scalar(
        &harness,
        "acme",
        "SELECT COUNT(*) FROM pragma_table_info('projects') WHERE name = 'status'",
    )
    .await;
    assert_eq!(status, 1, "the second migration added its column");
}

#[laravel::test(app = create)]
async fn tenant_migrations_never_touch_the_central_database(app: Application) {
    migrated(&app).await;
    let harness = Harness::new(4);
    let migrator = harness.migrator(tenant_migrations(), TIMEOUT);
    let acme = provisioned(&harness, "acme").await;

    migrator.migrate(&acme).await.unwrap();

    let central = db::connection("sqlite").unwrap();
    let projects = central
        .query("SELECT COUNT(*) FROM sqlite_master WHERE name = 'projects'")
        .scalar::<i64>()
        .await
        .unwrap();
    assert_eq!(projects, Some(0), "central must have no `projects` table");
    let recorded = central
        .query("SELECT migration FROM migrations ORDER BY migration")
        .select()
        .await
        .unwrap();
    let names: Vec<String> = recorded
        .iter()
        .map(|row| row.try_get::<String>("migration").unwrap())
        .collect();
    assert_eq!(names.len(), 2, "{names:?}");
    assert!(
        names.iter().all(|name| name.contains("_tenantkit_")),
        "{names:?}"
    );
}

#[laravel::test(app = create)]
async fn two_tenants_get_their_own_tables_and_data_stays_separate(_app: Application) {
    let harness = Harness::new(4);
    let migrator = harness.migrator(tenant_migrations(), TIMEOUT);
    let (acme, beta) = (
        provisioned(&harness, "acme").await,
        provisioned(&harness, "beta").await,
    );
    assert_eq!(migrator.migrate(&acme).await.unwrap(), 2);
    assert_eq!(migrator.migrate(&beta).await.unwrap(), 2);

    for (tenant_id, rows) in [("acme", 3), ("beta", 1)] {
        harness
            .tenancy
            .run(tenant(tenant_id), async move {
                for n in 0..rows {
                    let name = format!("{tenant_id}-project-{n}");
                    db::query!("INSERT INTO projects (name) VALUES ({name})")
                        .insert()
                        .await
                        .unwrap();
                }
            })
            .await
            .unwrap();
    }

    assert_eq!(
        tenant_scalar(&harness, "acme", "SELECT COUNT(*) FROM projects").await,
        3
    );
    assert_eq!(
        tenant_scalar(&harness, "beta", "SELECT COUNT(*) FROM projects").await,
        1
    );
}

/// Records what the scope looks like when the migrator enters and leaves it.
struct Recording {
    log: Arc<Mutex<Vec<String>>>,
}

impl Bootstrapper for Recording {
    fn name(&self) -> &'static str {
        "recording"
    }

    fn wrap<'a>(&'a self, tenant: &'a Arc<Tenant>, inner: ScopedFuture<'a>) -> ScopedFuture<'a> {
        Box::pin(async move {
            let entered = tenancy::current().map(|current| current.id.to_string());
            self.log.lock().unwrap().push(format!(
                "enter {} current={entered:?} default={}",
                tenant.id,
                db::manager().default_connection_name()
            ));
            let result = inner.await;
            self.log.lock().unwrap().push(format!("exit {}", tenant.id));
            result
        })
    }
}

#[laravel::test(app = create)]
async fn the_migrator_enters_the_tenant_scope_through_tenancy_run(_app: Application) {
    let log = Arc::new(Mutex::new(Vec::new()));
    let harness = Harness::with_inner(4, vec![Arc::new(Recording { log: log.clone() })]);
    let migrator = harness.migrator(tenant_migrations(), TIMEOUT);
    let acme = provisioned(&harness, "acme").await;

    migrator.migrate(&acme).await.unwrap();

    let log = log.lock().unwrap().clone();
    assert_eq!(
        log,
        [
            "enter acme current=Ok(\"acme\") default=tenant:acme".to_owned(),
            "exit acme".to_owned()
        ]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_migrates_of_one_tenant_serialise_under_the_file_lock() {
    let app = create();
    app.scope(async || {
        let harness = Harness::new(4);
        let migrator = harness.migrator(tenant_migrations(), TIMEOUT);
        let acme = provisioned(&harness, "acme").await;

        let handles: Vec<_> = (0..4)
            .map(|_| {
                let (migrator, acme) = (migrator.clone(), acme.clone());
                laravel::task::spawn(async move { migrator.migrate(&acme).await })
            })
            .collect();
        let mut counts = Vec::new();
        for handle in handles {
            counts.push(handle.await.unwrap().unwrap());
        }

        counts.sort_unstable();
        assert_eq!(counts, [0, 0, 0, 2], "no duplicate run");
        assert_eq!(
            tenant_scalar(&harness, "acme", "SELECT COUNT(*) FROM migrations").await,
            2
        );
    })
    .await;
}

#[laravel::test(app = create)]
async fn a_held_lock_times_out_with_conflict_and_releases_afterwards(_app: Application) {
    let harness = Harness::new(4);
    let migrator = harness.migrator(tenant_migrations(), Duration::from_millis(200));
    let acme = provisioned(&harness, "acme").await;
    let lock_path = harness.dir.path().join("acme.sqlite.lock");
    let held = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&lock_path)
        .unwrap();
    held.try_lock().unwrap();

    let started = Instant::now();
    let outcome = migrator.migrate(&acme).await;

    assert!(
        matches!(outcome, Err(TenancyError::Conflict)),
        "{outcome:?}"
    );
    assert!(started.elapsed() >= Duration::from_millis(200));
    assert!(started.elapsed() < Duration::from_secs(5));
    drop(held);
    assert_eq!(migrator.migrate(&acme).await.unwrap(), 2);
}

#[laravel::test(app = create)]
async fn a_failing_migration_returns_migration_error_and_releases_the_lock(_app: Application) {
    let harness = Harness::new(4);
    let migrator = harness.migrator(failing_migrations(), TIMEOUT);
    let acme = provisioned(&harness, "acme").await;

    let outcome = migrator.migrate(&acme).await;

    let Err(TenancyError::Migration(text)) = outcome else {
        panic!("expected a migration error, got {outcome:?}");
    };
    for forbidden in [
        "://",
        "sqlite",
        "INSERT",
        "secret-value",
        "SQL:",
        "Connection:",
    ] {
        assert!(!text.contains(forbidden), "`{forbidden}` in `{text}`");
    }
    assert!(text.contains("table_that_does_not_exist"), "{text}");
    // The lock was released: a zero timeout still acquires it on the first try.
    let lock = SqliteFileLock::new(harness.dir.path().to_path_buf(), Duration::ZERO);
    let work = Box::pin(async { Ok::<usize, TenancyError>(7) });
    assert_eq!(lock.guard(&acme, work).await.unwrap(), 7);
}

#[laravel::test(app = create)]
async fn migrating_an_unprovisioned_tenant_fails_closed(_app: Application) {
    let harness = Harness::new(4);
    let migrator = harness.migrator(tenant_migrations(), TIMEOUT);

    let outcome = migrator.migrate(&tenant("ghost")).await;

    assert!(
        matches!(outcome, Err(TenancyError::Migration(_))),
        "{outcome:?}"
    );
    assert!(!harness.path("ghost").exists(), "no tenant database file");
}

#[laravel::test(app = create)]
async fn a_lock_released_by_a_cancelled_migration_can_be_taken_again(_app: Application) {
    let harness = Harness::new(4);
    let lock = harness.lock(Duration::ZERO);
    let acme = provisioned(&harness, "acme").await;

    let cancelled = tokio::time::timeout(
        Duration::from_millis(20),
        lock.guard(&acme, Box::pin(std::future::pending())),
    )
    .await;
    assert!(cancelled.is_err());

    let work = Box::pin(async { Ok::<usize, TenancyError>(1) });
    assert_eq!(lock.guard(&acme, work).await.unwrap(), 1);
}

async fn count_notes(connection: db::AnyConnection) -> laravel::Result<Option<i64>> {
    connection
        .query("SELECT COUNT(*) FROM notes")
        .scalar::<i64>()
        .await
}

/// Runs inside an open transaction on the central connection and asserts who joins it.
async fn probe_ambient_transaction(
    harness: &Harness,
    on_demand: &db::AnyConnection,
) -> laravel::Result<()> {
    // Same name: joins the transaction and sees the uncommitted row.
    assert_eq!(count_notes(db::connection("sqlite")?).await?, Some(1));
    // Another name for the same file, and an on-demand handle: not joined.
    assert_eq!(count_notes(db::connection("alias")?).await?, Some(0));
    assert_eq!(count_notes(on_demand.clone()).await?, Some(0));
    // The tenant connection is another name too: its write is not part of the transaction.
    harness
        .tenancy
        .run(tenant("acme"), async {
            db::query!("INSERT INTO info (marker) VALUES ('written inside')")
                .insert()
                .await
        })
        .await
        .map_err(|error| laravel::Error::msg(error.to_string()))??;
    Ok(())
}

/// Q5 (plan): a query joins an ambient transaction only through the same connection name. The
/// PostgreSQL lock runs the migration inside a transaction on the admin connection; the
/// migration runs on `tenant:<id>`, so it is not pulled into that transaction (and a rollback
/// of the lock's transaction does not undo it).
#[laravel::test(app = create)]
async fn an_ambient_transaction_is_joined_only_by_queries_on_the_same_connection_name(
    _app: Application,
) {
    let harness = Harness::new(4);
    harness.seed("acme").await;
    let central = db::connection("sqlite").unwrap();
    central
        .query("CREATE TABLE notes (body TEXT)")
        .statement()
        .await
        .unwrap();
    // The same file under a second name, and as an unnamed on-demand handle.
    let config = db::manager().configuration("sqlite").unwrap();
    db::manager().add_connection("alias", config.clone());
    let on_demand = db::manager().connect(config).unwrap();

    let rolled_back = central
        .transaction(async |tx| {
            tx.query("INSERT INTO notes (body) VALUES ('uncommitted')")
                .statement()
                .await?;
            probe_ambient_transaction(&harness, &on_demand).await?;
            Err::<(), _>(laravel::Error::msg("roll back the ambient transaction"))
        })
        .await;

    assert!(rolled_back.is_err());
    let central_notes = count_notes(db::connection("sqlite").unwrap())
        .await
        .unwrap();
    assert_eq!(central_notes, Some(0));
    assert_eq!(
        tenant_scalar(&harness, "acme", "SELECT COUNT(*) FROM info").await,
        2,
        "the tenant write survived the rollback: it was not in the ambient transaction"
    );
}
