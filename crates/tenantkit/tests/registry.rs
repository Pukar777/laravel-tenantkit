//! Integration tests of the connection registry and the database bootstrapper on SQLite: one
//! file per tenant, each holding `info(marker)` with the row `<tenant>-marker`.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;
#[path = "registry/rotation.rs"]
mod rotation;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;

use laravel::Application;
use laravel::config::database::{ConnectionConfig, SqliteOptions};
use laravel::db::{self, Connection};
use tenantkit::{
    Bootstrapper, CreateTenant, DropConfirmation, Fingerprint, ScopedFuture, TargetResolver,
    TenancyError, Tenant, TenantId, TenantTarget,
};
use tokio::sync::Notify;

use common::db::{create, migrated};
use common::harness::{Harness, read_marker, seed_file, tenant_migrations};
use common::tenant;
use rotation::{
    READERS, ROTATIONS, Rotation, VersionedTargets, read_while_rotating, served_version,
};

fn id(value: &str) -> TenantId {
    TenantId::parse(value).unwrap()
}

fn marker(value: &str) -> String {
    format!("{value}-marker")
}

fn names(count: usize) -> Vec<String> {
    (0..count).map(|n| format!("tenant_{n:02}")).collect()
}

async fn seed_all(harness: &Harness, ids: &[String]) {
    for value in ids {
        harness.seed(value).await;
    }
}

/// Reads a tenant after the test's work, so the registry runs its eviction once more.
async fn settle(harness: &Harness, id: &str) {
    harness.read(id).await.unwrap();
}

#[laravel::test(app = create)]
async fn ensure_registers_a_lazy_connection_named_after_the_tenant(_app: Application) {
    let harness = Harness::new(4);

    let lease = harness.registry.ensure(&tenant("acme")).unwrap();

    assert_eq!(lease.connection_name(), "tenant:acme");
    assert!(
        db::manager()
            .connection_names()
            .contains(&"tenant:acme".to_owned())
    );
    // Lazy: no database file exists yet and nothing failed.
    assert!(!harness.path("acme").exists());
    assert_eq!(harness.sink.adds_of("tenant:acme"), 1);
}

#[laravel::test(app = create)]
async fn queries_inside_run_hit_the_tenants_own_database(_app: Application) {
    let harness = Harness::new(4);
    let ids = names(3);
    seed_all(&harness, &ids).await;

    for value in &ids {
        let read = harness
            .tenancy
            .run(tenant(value), async {
                db::query!("SELECT marker FROM info")
                    .scalar::<String>()
                    .await
            })
            .await
            .unwrap()
            .unwrap();
        assert_eq!(read, Some(marker(value)));
    }
}

#[laravel::test(app = create)]
async fn rapid_switching_with_a_small_cap_never_crosses_data(_app: Application) {
    let harness = Harness::new(2);
    let ids = names(6);
    seed_all(&harness, &ids).await;

    // A fixed-seed LCG, so the order is the same on every run.
    let mut state: u64 = 0x2545_f491_4f6c_dd1d;
    for step in 0..300 {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        let wanted = &ids[usize::try_from(state >> 33).unwrap() % ids.len()];

        let read = harness.read(wanted).await.unwrap();

        assert_eq!(read, marker(wanted), "step {step}");
        assert!(harness.registry.len() <= 2, "step {step}");
    }
    assert!(
        !harness.sink.removes().is_empty(),
        "a cap of 2 over 6 tenants must have evicted"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn concurrent_runs_across_more_tenants_than_the_cap_never_cross_data() {
    const TENANTS: usize = 12;
    const TASKS: usize = 240;

    let app = create();
    app.scope(async || {
        let harness = Harness::new(3);
        let ids = names(TENANTS);
        seed_all(&harness, &ids).await;

        let handles: Vec<_> = (0..TASKS)
            .map(|n| {
                let tenancy = harness.tenancy.clone();
                let wanted = ids[n % TENANTS].clone();
                laravel::task::spawn(async move {
                    tenancy
                        .run(tenant(&wanted), async {
                            let first = read_marker().await?;
                            tokio::time::sleep(Duration::from_millis(5)).await;
                            let second = read_marker().await?;
                            Ok::<_, laravel::Error>((first, second))
                        })
                        .await
                        .map(|read| (wanted, read))
                })
            })
            .collect();

        let mut errors = 0;
        for handle in handles {
            match handle.await.unwrap() {
                Ok((wanted, Ok((first, second)))) => {
                    assert_eq!(first, marker(&wanted));
                    assert_eq!(second, marker(&wanted));
                }
                _ => errors += 1,
            }
        }
        assert_eq!(errors, 0);

        // Eviction runs on the next `ensure`; one more use brings the registry back to the cap.
        settle(&harness, &ids[0]).await;
        assert!(harness.registry.len() <= 3, "{}", harness.registry.len());
    })
    .await;
}

#[laravel::test(app = create)]
async fn a_leased_tenant_is_never_evicted_while_work_is_in_flight(_app: Application) {
    let harness = Harness::new(2);
    let ids = names(21);
    seed_all(&harness, &ids).await;
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let held = {
        let (tenancy, started, release) =
            (harness.tenancy.clone(), started.clone(), release.clone());
        let held_id = ids[0].clone();
        laravel::task::spawn(async move {
            tenancy
                .run(tenant(&held_id), async {
                    started.notify_one();
                    release.notified().await;
                    read_marker().await
                })
                .await
        })
    };
    started.notified().await;

    for other in &ids[1..] {
        harness.read(other).await.unwrap();
        assert!(
            harness.registry.contains(&id(&ids[0])),
            "evicted after {other}"
        );
    }

    release.notify_one();
    let read = held.await.unwrap().unwrap().unwrap();
    assert_eq!(read, marker(&ids[0]));
}

#[laravel::test(app = create)]
async fn an_evicted_tenant_is_re_registered_on_next_use_and_reads_its_own_database(
    _app: Application,
) {
    let harness = Harness::new(1);
    seed_all(&harness, &names(2)).await;
    let (first, second) = (names(2)[0].clone(), names(2)[1].clone());

    assert_eq!(harness.read(&first).await.unwrap(), marker(&first));
    assert_eq!(harness.read(&second).await.unwrap(), marker(&second));
    assert!(!harness.registry.contains(&id(&first)));
    assert!(
        !db::manager()
            .connection_names()
            .contains(&format!("tenant:{first}"))
    );

    assert_eq!(harness.read(&first).await.unwrap(), marker(&first));
    assert_eq!(harness.sink.adds_of(&format!("tenant:{first}")), 2);
}

fn create_request() -> CreateTenant {
    CreateTenant {
        id: id("acme"),
        domains: vec![],
        data: serde_json::json!({}),
    }
}

async fn count_projects(harness: &Harness) -> Option<i64> {
    harness
        .tenancy
        .run(tenant("acme"), async {
            db::query!("SELECT COUNT(*) FROM projects")
                .scalar::<i64>()
                .await
        })
        .await
        .unwrap()
        .unwrap()
}

async fn insert_project(harness: &Harness) {
    harness
        .tenancy
        .run(tenant("acme"), async {
            db::query!("INSERT INTO projects (name) VALUES ('old data')")
                .insert()
                .await
        })
        .await
        .unwrap()
        .unwrap();
}

#[laravel::test(app = create)]
async fn drop_and_reprovision_serves_the_new_database_not_the_old_pool(app: Application) {
    migrated(&app).await;
    let harness = Harness::new(4);
    let provisioning = harness.provisioning(tenant_migrations(), true);

    let created = provisioning.create(create_request()).await.unwrap();
    insert_project(&harness).await;
    assert_eq!(count_projects(&harness).await, Some(1));
    assert_eq!(harness.sink.adds_of("tenant:acme"), 1);

    provisioning
        .destroy(&created, &DropConfirmation::for_tenant(&id("acme")))
        .await
        .unwrap();
    assert!(!harness.path("acme").exists());
    // Nothing can reach the destroyed database through the old name any more.
    assert!(db::connection("tenant:acme").is_err());
    // A destroyed tenant is `deleted`, and a deleted id is never provisioned again: reusing the
    // id needs the operator to remove the row first.
    db::connection("sqlite")
        .unwrap()
        .query("DELETE FROM tenants WHERE id = 'acme'")
        .statement()
        .await
        .unwrap();
    provisioning.create(create_request()).await.unwrap();

    assert_eq!(
        count_projects(&harness).await,
        Some(0),
        "the old pool served the new database"
    );
    assert_eq!(
        harness.sink.adds_of("tenant:acme"),
        2,
        "the registry entry was rebuilt"
    );
}

/// Resolves one tenant to the first or the second file, with a fingerprint per file.
struct SwitchingTargets {
    files: [PathBuf; 2],
    active: AtomicUsize,
}

impl TargetResolver for SwitchingTargets {
    fn target(&self, _tenant: &Tenant) -> Result<TenantTarget, TenancyError> {
        let path = &self.files[self.active.load(Ordering::SeqCst)];
        let options = SqliteOptions::new().filename(path).create_if_missing(false);
        Ok(TenantTarget {
            config: ConnectionConfig::sqlite(options),
            fingerprint: Fingerprint::new(format!("sqlite:{}", path.display()), None),
        })
    }
}

#[laravel::test(app = create)]
async fn a_changed_target_replaces_the_pool(_app: Application) {
    let dir = tempfile::tempdir().unwrap();
    let files = [dir.path().join("one.sqlite"), dir.path().join("two.sqlite")];
    seed_file(&files[0], "from-file-one").await;
    seed_file(&files[1], "from-file-two").await;
    let targets = Arc::new(SwitchingTargets {
        files,
        active: AtomicUsize::new(0),
    });
    let harness = Harness::with_resolver(4, targets.clone());

    assert_eq!(harness.read("acme").await.unwrap(), "from-file-one");
    targets.active.store(1, Ordering::SeqCst);
    assert_eq!(harness.read("acme").await.unwrap(), "from-file-two");

    assert_eq!(harness.sink.adds_of("tenant:acme"), 2);
    assert_eq!(harness.registry.len(), 1);
    targets.active.store(0, Ordering::SeqCst);
    assert_eq!(harness.read("acme").await.unwrap(), "from-file-one");
}

#[laravel::test(app = create)]
async fn an_equal_fingerprint_keeps_the_pool(_app: Application) {
    let harness = Harness::new(4);
    harness.seed("acme").await;

    let first = harness.registry.ensure(&tenant("acme")).unwrap();
    let second = harness.registry.ensure(&tenant("acme")).unwrap();

    assert_eq!(harness.sink.adds_of("tenant:acme"), 1);
    drop((first, second));
    assert_eq!(harness.read("acme").await.unwrap(), marker("acme"));
    assert_eq!(harness.sink.adds_of("tenant:acme"), 1);
}

#[laravel::test(app = create)]
async fn a_never_provisioned_sqlite_tenant_fails_closed_and_creates_no_file(_app: Application) {
    let harness = Harness::new(4);

    let outcome = harness.read("ghost").await;

    assert!(outcome.is_err(), "{outcome:?}");
    assert!(!harness.path("ghost").exists());
    assert!(
        std::fs::read_dir(harness.dir.path())
            .unwrap()
            .next()
            .is_none()
    );
}

/// Fails when entered, before the tenant's future is polled.
struct FailingLayer;

impl Bootstrapper for FailingLayer {
    fn name(&self) -> &'static str {
        "failing"
    }

    fn wrap<'a>(&'a self, _tenant: &'a Arc<Tenant>, _inner: ScopedFuture<'a>) -> ScopedFuture<'a> {
        Box::pin(async { Err(TenancyError::Registry("layer refused".to_owned())) })
    }
}

/// Early error: the database layer holds a lease while an inner layer refuses. A later miss
/// can evict the entry only if the lease was released.
async fn assert_early_error_releases_the_lease() {
    let failing = Harness::with_inner(1, vec![Arc::new(FailingLayer)]);
    for value in ["early_a", "early_b"] {
        let outcome = failing.tenancy.run(tenant(value), async {}).await;
        assert!(
            matches!(outcome, Err(TenancyError::Registry(_))),
            "{outcome:?}"
        );
    }
    assert!(
        !failing.registry.contains(&id("early_a")),
        "early error leaked a lease"
    );
    assert!(failing.registry.contains(&id("early_b")));
}

#[laravel::test(app = create)]
async fn lease_is_released_after_panic_cancel_and_early_error(_app: Application) {
    assert_early_error_releases_the_lease().await;

    let plain = Harness::new(1);
    let ids = ["panics", "cancelled", "evictor_one", "evictor_two"];
    seed_all(&plain, &ids.map(str::to_owned)).await;

    // Panic inside the tenant's code.
    let tenancy = plain.tenancy.clone();
    let joined = laravel::task::spawn(async move {
        tenancy
            .run(tenant("panics"), async {
                panic!("tenant code panicked");
            })
            .await
    })
    .await;
    assert!(joined.is_err(), "the task must have panicked");
    assert!(plain.registry.contains(&id("panics")));
    plain.read("evictor_one").await.unwrap();
    assert!(
        !plain.registry.contains(&id("panics")),
        "panic leaked a lease"
    );

    // Cancellation: the run future is dropped while it waits.
    let waiting = plain
        .tenancy
        .run(tenant("cancelled"), std::future::pending::<()>());
    let cancelled = tokio::time::timeout(Duration::from_millis(20), waiting).await;
    assert!(cancelled.is_err(), "the run must have been cancelled");
    assert!(plain.registry.contains(&id("cancelled")));
    plain.read("evictor_two").await.unwrap();
    assert!(
        !plain.registry.contains(&id("cancelled")),
        "cancel leaked a lease"
    );
    assert_eq!(plain.registry.len(), 1);
}

#[laravel::test(app = create)]
async fn registry_overflow_when_everything_is_in_flight_is_allowed(_app: Application) {
    let harness = Harness::new(1);
    let ids = names(3);
    seed_all(&harness, &ids).await;
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let spawn_held = |value: String| {
        let (tenancy, started, release) =
            (harness.tenancy.clone(), started.clone(), release.clone());
        laravel::task::spawn(async move {
            tenancy
                .run(tenant(&value), async {
                    started.notify_one();
                    release.notified().await;
                    read_marker().await
                })
                .await
        })
    };

    let first = spawn_held(ids[0].clone());
    started.notified().await;
    let second = spawn_held(ids[1].clone());
    started.notified().await;

    assert_eq!(
        harness.registry.len(),
        2,
        "soft cap: both leases are in flight"
    );
    release.notify_waiters();
    assert_eq!(first.await.unwrap().unwrap().unwrap(), marker(&ids[0]));
    assert_eq!(second.await.unwrap().unwrap().unwrap(), marker(&ids[1]));

    // Both leases are gone: the next miss evicts back to the cap.
    settle(&harness, &ids[2]).await;
    assert_eq!(harness.registry.len(), 1);
    assert!(harness.registry.contains(&id(&ids[2])));
}

#[laravel::test(app = create)]
async fn forget_removes_even_when_leased_and_the_next_ensure_re_adds(_app: Application) {
    let harness = Harness::new(4);
    harness.seed("acme").await;
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let in_flight = {
        let (tenancy, started, release) =
            (harness.tenancy.clone(), started.clone(), release.clone());
        laravel::task::spawn(async move {
            tenancy
                .run(tenant("acme"), async {
                    // The handle is taken before the pool is forgotten and is fenced by it.
                    let connection = db::connection("tenant:acme")?;
                    started.notify_one();
                    release.notified().await;
                    connection
                        .query("SELECT marker FROM info")
                        .scalar::<String>()
                        .await
                })
                .await
        })
    };
    started.notified().await;

    harness.registry.forget(&id("acme"));

    assert!(!harness.registry.contains(&id("acme")));
    assert!(
        harness
            .sink
            .removes()
            .contains(&("tenant:acme".to_owned(), true)),
        "forget closes the pools now"
    );
    release.notify_one();
    let read = in_flight.await.unwrap().unwrap();
    assert!(
        read.is_err(),
        "the forgotten handle still answered: {read:?}"
    );
    assert_eq!(harness.read("acme").await.unwrap(), marker("acme"));
    assert_eq!(harness.sink.adds_of("tenant:acme"), 2);
}

#[laravel::test(app = create)]
async fn run_nested_inside_central_uses_the_tenant_connection(_app: Application) {
    let harness = Harness::new(4);
    harness.seed("acme").await;

    let (inside, central_default, after) = harness
        .tenancy
        .central(async {
            let inside = harness
                .tenancy
                .run(tenant("acme"), async {
                    (read_marker().await, db::manager().default_connection_name())
                })
                .await
                .unwrap();
            (
                inside,
                db::manager().default_connection_name(),
                read_marker().await.is_err(),
            )
        })
        .await
        .unwrap();

    assert_eq!(inside.0.unwrap(), marker("acme"));
    assert_eq!(inside.1, "tenant:acme");
    // Back in central scope the default is the central connection again, which has no `info`.
    assert_eq!(central_default, "sqlite");
    assert!(after);
}

/// Two seeded tenant files behind a resolver that a test can switch between them.
async fn switching_targets(dir: &tempfile::TempDir) -> Arc<SwitchingTargets> {
    let files = [dir.path().join("one.sqlite"), dir.path().join("two.sqlite")];
    seed_file(&files[0], "from-file-one").await;
    seed_file(&files[1], "from-file-two").await;
    Arc::new(SwitchingTargets {
        files,
        active: AtomicUsize::new(0),
    })
}

async fn marker_through(handle: &Connection) -> laravel::Result<Option<String>> {
    handle
        .query("SELECT marker FROM info")
        .scalar::<String>()
        .await
}

#[laravel::test(app = create)]
async fn an_in_flight_handle_after_forget_never_reconnects_to_the_old_target(_app: Application) {
    let dir = tempfile::tempdir().unwrap();
    let targets = switching_targets(&dir).await;
    let harness = Harness::with_resolver(4, targets.clone());
    let lease = harness.registry.ensure(&tenant("acme")).unwrap();
    let old = db::connection("tenant:acme").unwrap();
    assert_eq!(
        marker_through(&old).await.unwrap().as_deref(),
        Some("from-file-one")
    );

    harness.registry.forget(&id("acme"));

    assert!(marker_through(&old).await.is_err(), "right after forget");
    targets.active.store(1, Ordering::SeqCst);
    assert_eq!(harness.read("acme").await.unwrap(), "from-file-two");
    assert!(
        marker_through(&old).await.is_err(),
        "after the re-registration"
    );
    assert!(old.begin().await.is_err(), "no transaction either");
    let new = db::connection("tenant:acme").unwrap();
    assert_eq!(
        marker_through(&new).await.unwrap().as_deref(),
        Some("from-file-two")
    );
    drop(lease);
}

#[laravel::test(app = create)]
async fn an_evicted_or_replaced_handle_is_retired(_app: Application) {
    let dir = tempfile::tempdir().unwrap();
    let targets = switching_targets(&dir).await;
    let harness = Harness::with_resolver(1, targets.clone());
    drop(harness.registry.ensure(&tenant("acme")).unwrap());
    let replaced = db::connection("tenant:acme").unwrap();
    assert!(marker_through(&replaced).await.is_ok());

    targets.active.store(1, Ordering::SeqCst);
    drop(harness.registry.ensure(&tenant("acme")).unwrap());

    assert!(marker_through(&replaced).await.is_err(), "replaced");
    let evicted = db::connection("tenant:acme").unwrap();
    assert_eq!(
        marker_through(&evicted).await.unwrap().as_deref(),
        Some("from-file-two")
    );

    drop(harness.registry.ensure(&tenant("beta")).unwrap());

    assert!(!harness.registry.contains(&id("acme")));
    assert!(marker_through(&evicted).await.is_err(), "evicted");
}

#[laravel::test(app = create)]
async fn forget_during_in_flight_work_then_re_ensure_is_consistent(_app: Application) {
    let dir = tempfile::tempdir().unwrap();
    let targets = switching_targets(&dir).await;
    let harness = Harness::with_resolver(1, targets.clone());
    let [started, probe, probed, resume] = [(); 4].map(|()| Arc::new(Notify::new()));
    let held = {
        let tenancy = harness.tenancy.clone();
        let (started, probe, probed, resume) = (
            started.clone(),
            probe.clone(),
            probed.clone(),
            resume.clone(),
        );
        laravel::task::spawn(async move {
            tenancy
                .run(tenant("acme"), async {
                    started.notify_one();
                    probe.notified().await;
                    let forgotten = read_marker().await;
                    probed.notify_one();
                    resume.notified().await;
                    (forgotten, read_marker().await)
                })
                .await
        })
    };
    started.notified().await;

    harness.registry.forget(&id("acme"));
    probe.notify_one();
    probed.notified().await;
    targets.active.store(1, Ordering::SeqCst);
    assert_eq!(harness.read("acme").await.unwrap(), "from-file-two");
    resume.notify_one();
    let (forgotten, re_ensured) = held.await.unwrap().unwrap();

    assert!(forgotten.is_err(), "no pool is registered: {forgotten:?}");
    assert_eq!(re_ensured.unwrap(), "from-file-two");
    assert_eq!(harness.registry.len(), 1);
    // The scope has ended: the new registration is idle and can be evicted.
    harness.read("beta").await.unwrap();
    assert!(!harness.registry.contains(&id("acme")));
    assert_eq!(harness.registry.len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn concurrent_rotation_and_ensure_never_serve_the_old_target() {
    let app = create();
    app.scope(async || {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("versioned.sqlite");
        seed_file(&file, "versioned").await;
        let targets = Arc::new(VersionedTargets {
            file,
            source: AtomicU64::new(0),
            leased: AtomicU64::new(0),
            resolves: AtomicU64::new(0),
            overtaken: AtomicUsize::new(0),
        });
        let shared = Arc::new(Rotation {
            harness: Harness::with_resolver(4, targets.clone()),
            targets: targets.clone(),
            published: AtomicU64::new(0),
            highest_served: AtomicU64::new(0),
            successes: AtomicUsize::new(0),
        });
        let readers: Vec<_> = (0..READERS)
            .map(|_| laravel::task::spawn(read_while_rotating(shared.clone())))
            .collect();

        for version in 1..=ROTATIONS {
            targets.source.store(version, Ordering::SeqCst);
            shared.harness.registry.forget(&id("acme"));
            shared.published.store(version, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        for reader in readers {
            reader.await.unwrap();
        }

        assert!(
            shared.successes.load(Ordering::SeqCst) > 0,
            "no read succeeded"
        );
        assert!(
            targets.overtaken.load(Ordering::SeqCst) > 0,
            "no resolve was late"
        );
        let last = served_version(&shared.harness, &targets, ROTATIONS).await;
        assert_eq!(last, Some(ROTATIONS));
    })
    .await;
}
