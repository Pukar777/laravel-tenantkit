//! Resuming a run that failed or crashed, and what a resume leaves alone.

use std::path::Path;
use std::sync::{Arc, Mutex};

use laravel::Application;
use laravel::db;
use laravel_database::db::migrations::Migrator;
use tenantkit::util::BoxFuture;
use tenantkit::{
    DropConfirmation, ProvisioningState, ProvisioningStep, TenancyError, Tenant, TenantRepository,
    TenantSeeder, TenantStatus,
};

use super::common::db::{CENTRAL, create, migrated, seed_tenant};
use super::common::harness::{Harness, failing_migrations, tenant_migrations};
use super::failing::{Mode, Point, Probe, probed, probed_with};
use super::orphan::{marker_rows, on_file};
use super::{central_count, id, request, status_of};

laravel::db::migrations!(fn m1_migrations = "tests/fixtures/m1_central_migrations");

pub(super) async fn state_of(harness: &Harness, tenant_id: &str) -> ProvisioningState {
    harness
        .repo()
        .provisioning_state(&id(tenant_id))
        .await
        .unwrap()
        .expect("the tenant has a row")
}

/// The files of the tenant directory, without the SQLite and lock siblings of `tenant_id`.
fn foreign_files(harness: &Harness, tenant_id: &str) -> Vec<String> {
    let own = format!("{tenant_id}.sqlite");
    std::fs::read_dir(harness.dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| !name.starts_with(&own))
        .collect()
}

/// `ready`, one row, one marker holding the row's token, and files of this tenant only.
async fn assert_ready_without_orphans(harness: &Harness, tenant_id: &str, case: &str) {
    let state = state_of(harness, tenant_id).await;
    assert_eq!(state.status, TenantStatus::Ready, "{case}");
    assert_eq!((state.step, state.error.clone()), (None, None), "{case}");
    let token = state.token.clone().expect("a token");
    assert_eq!(
        marker_rows(&harness.path(tenant_id)).await,
        [(tenant_id.to_owned(), token)],
        "{case}"
    );
    let rows = harness.repo().all().await.unwrap();
    let own = rows.iter().filter(|t| t.id == id(tenant_id)).count();
    assert_eq!(own, 1, "{case}");
    assert_eq!(
        foreign_files(harness, tenant_id),
        Vec::<String>::new(),
        "{case}"
    );
}

fn points() -> Vec<Point> {
    use ProvisioningStep::{
        CreateDatabase, CreateUser, CreatingDatabase, MarkReady, Migrate, Seed,
    };
    let records = [
        CreateDatabase,
        CreatingDatabase,
        CreateUser,
        Migrate,
        Seed,
        MarkReady,
    ];
    let mut points: Vec<Point> = records.into_iter().map(Point::Record).collect();
    points.extend([
        Point::Claim,
        Point::BeforeCreate,
        Point::AfterCreate,
        Point::BeforeMigrate,
        Point::AfterMigrate,
        Point::Seed,
        Point::Finish,
    ]);
    points
}

/// Fails or crashes a create at `point`, then resumes it with nothing injected.
async fn fail_then_resume(case_number: usize, point: Point, mode: Mode) {
    let case = format!("{point:?} {mode:?}");
    let tenant_id = format!("tenant{case_number}");
    let harness = Harness::new(4);
    let probe = Probe::failing(point, mode);
    let faulty = probed(&harness, &probe);

    match mode {
        Mode::Error => {
            let outcome = faulty.create(request(&tenant_id, &[])).await;
            assert!(outcome.is_err(), "{case}: {outcome:?}");
        }
        Mode::Hang => probe.crash(faulty.create(request(&tenant_id, &[]))).await,
    }

    assert!(probe.fired(), "{case}: the fault was never reached");
    let expected = match (point, mode) {
        (Point::Claim, _) => TenantStatus::Pending,
        (_, Mode::Error) => TenantStatus::Failed,
        (_, Mode::Hang) => TenantStatus::Provisioning,
    };
    assert_eq!(
        status_of(&harness, &tenant_id).await,
        Some(expected),
        "{case}"
    );

    let retry = probed(&harness, &Probe::counting());
    let outcome = match expected {
        TenantStatus::Provisioning => {
            retry
                .take_over(
                    &id(&tenant_id),
                    state_of(&harness, &tenant_id).await.attempts,
                )
                .await
        }
        _ => retry.resume(&id(&tenant_id)).await,
    };
    let resumed = outcome.unwrap_or_else(|error| panic!("{case}: {error}"));
    assert_eq!(resumed.status, TenantStatus::Ready, "{case}");
    assert_ready_without_orphans(&harness, &tenant_id, &case).await;
}

#[laravel::test(app = create)]
async fn a_create_that_fails_at_each_step_then_resumes_ends_ready_with_no_orphans(
    app: Application,
) {
    migrated(&app).await;
    let mut case_number = 0;
    for point in points() {
        for mode in [Mode::Error, Mode::Hang] {
            case_number += 1;
            fail_then_resume(case_number, point, mode).await;
        }
    }
}

#[laravel::test(app = create)]
async fn resume_is_idempotent_when_called_twice(app: Application) {
    migrated(&app).await;
    let harness = Harness::new(4);
    let failing = harness.provisioning(failing_migrations(), false);
    failing.create(request("acme", &[])).await.unwrap_err();

    let first = Probe::counting();
    let resumed = probed(&harness, &first).resume(&id("acme")).await.unwrap();
    assert_eq!(resumed.status, TenantStatus::Ready);
    assert_eq!(first.count("seed"), 1);
    let after_first = state_of(&harness, "acme").await;

    let second = Probe::counting();
    let again = probed(&harness, &second).resume(&id("acme")).await.unwrap();

    assert_eq!(again.status, TenantStatus::Ready);
    assert_eq!(second.calls(), Vec::<String>::new());
    assert_eq!(state_of(&harness, "acme").await, after_first);
}

#[laravel::test(app = create)]
async fn resume_refuses_a_provisioning_tenant(app: Application) {
    migrated(&app).await;
    let harness = Harness::new(4);
    let crashing = Probe::failing(Point::BeforeMigrate, Mode::Hang);
    let faulty = probed(&harness, &crashing);
    crashing.crash(faulty.create(request("acme", &[]))).await;
    let left = state_of(&harness, "acme").await;
    let probe = Probe::counting();
    let provisioning = probed(&harness, &probe);

    let resumed = provisioning.resume(&id("acme")).await;
    let created = provisioning.create(request("acme", &[])).await;

    for outcome in [resumed, created] {
        assert!(
            matches!(outcome, Err(TenancyError::Conflict)),
            "{outcome:?}"
        );
    }
    assert_eq!(probe.calls(), Vec::<String>::new());
    assert_eq!(state_of(&harness, "acme").await, left);

    let taken = provisioning
        .take_over(&id("acme"), state_of(&harness, "acme").await.attempts)
        .await
        .unwrap();

    assert_eq!(taken.status, TenantStatus::Ready);
    assert_ready_without_orphans(&harness, "acme", "taken over").await;
}

#[laravel::test(app = create)]
async fn a_ready_tenant_is_not_reprovisioned(app: Application) {
    migrated(&app).await;
    let harness = Harness::new(4);
    let probe = Probe::counting();
    let provisioning = probed(&harness, &probe);
    provisioning.create(request("acme", &[])).await.unwrap();
    let calls = probe.calls();
    let state = state_of(&harness, "acme").await;

    let resumed = provisioning.resume(&id("acme")).await.unwrap();
    let created = provisioning.create(request("acme", &[])).await;

    assert_eq!(resumed.status, TenantStatus::Ready);
    assert!(
        matches!(created, Err(TenancyError::AlreadyExists)),
        "{created:?}"
    );
    assert_eq!(probe.calls(), calls);
    assert_eq!(state_of(&harness, "acme").await, state);
}

#[laravel::test(app = create)]
async fn suspended_and_deleted_tenants_are_not_resumed(app: Application) {
    migrated(&app).await;
    let harness = Harness::new(4);
    let probe = Probe::counting();
    let provisioning = probed(&harness, &probe);

    for (name, status) in [
        ("paused", TenantStatus::Suspended),
        ("gone", TenantStatus::Deleted),
    ] {
        seed_tenant(name, status, &[]).await;

        let outcome = provisioning.resume(&id(name)).await;

        assert!(
            matches!(outcome, Err(TenancyError::TenantUnavailable { status: s }) if s == status),
            "{name}: {outcome:?}"
        );
        assert_eq!(status_of(&harness, name).await, Some(status));
        assert!(!harness.path(name).exists());
    }
    let unknown = provisioning.resume(&id("nobody")).await;
    assert!(
        matches!(unknown, Err(TenancyError::TenantNotFound)),
        "{unknown:?}"
    );
    assert_eq!(probe.calls(), Vec::<String>::new());
}

/// Writes one row in the database that is the default inside the seeder.
#[derive(Default)]
struct RecordingSeeder {
    seen: Arc<Mutex<Vec<String>>>,
}

impl TenantSeeder for RecordingSeeder {
    fn seed<'a>(&'a self, tenant: &'a Tenant) -> BoxFuture<'a, laravel::Result<()>> {
        Box::pin(async move {
            let scoped = tenantkit::tenancy::try_current().map(|current| current.id.clone());
            assert_eq!(scoped.as_ref(), Some(&tenant.id));
            db::query!("INSERT INTO projects (name) VALUES ('seeded')")
                .insert()
                .await?;
            self.seen.lock().unwrap().push(tenant.id.to_string());
            Ok(())
        })
    }
}

#[laravel::test(app = create)]
async fn the_seeder_runs_in_the_tenant_scope_and_not_again_once_recorded(app: Application) {
    migrated(&app).await;
    let harness = Harness::new(4);
    let seeder = RecordingSeeder::default();
    let seen = seeder.seen.clone();
    // The run fails after the seed step was recorded as done (the next step is `mark_ready`).
    let probe = Probe::failing(Point::Finish, Mode::Error);
    let provisioning =
        probed(&harness, &probe).with_seeder(Arc::new(seeder), harness.tenancy.clone());

    provisioning.create(request("acme", &[])).await.unwrap_err();
    assert_eq!(
        state_of(&harness, "acme").await.step,
        Some(ProvisioningStep::MarkReady)
    );
    provisioning.resume(&id("acme")).await.unwrap();

    assert_eq!(*seen.lock().unwrap(), ["acme"]);
    let file = harness.path("acme");
    let rows = on_file(&file, "SELECT name FROM projects").await;
    assert_eq!(rows, ["seeded"]);
}

#[laravel::test(app = create)]
async fn a_seeder_runs_again_when_the_storage_turns_out_to_be_absent(app: Application) {
    migrated(&app).await;
    let harness = Harness::new(4);
    let probe = Probe::failing(Point::Finish, Mode::Error);
    let provisioning = probed(&harness, &probe);
    provisioning.create(request("acme", &[])).await.unwrap_err();
    // An operator removed the database of the failed tenant.
    harness.registry.forget(&id("acme"));
    std::fs::remove_file(harness.path("acme")).unwrap();

    provisioning.resume(&id("acme")).await.unwrap();

    assert_eq!(probe.count("seed"), 2);
    assert_eq!(probe.count("create"), 2);
    assert_ready_without_orphans(&harness, "acme", "storage removed").await;
}

/// The central schema of 0.1, run by the framework's migrator under the same names.
async fn migrate_to_m1() {
    let migrations = m1_migrations();
    Migrator {
        connection: db::connection(CENTRAL).unwrap(),
        migrations: &migrations,
    }
    .migrate(|_| {})
    .await
    .unwrap();
}

async fn central(sql: &str) {
    db::connection(CENTRAL)
        .unwrap()
        .query(db::AssertSqlSafe(sql.to_owned()))
        .statement()
        .await
        .unwrap();
}

async fn insert_m1_tenant(tenant_id: &str, status: &str) {
    central(&format!(
        "INSERT INTO tenants (id, status, strategy, data, created_at, updated_at) VALUES \
         ('{tenant_id}', '{status}', 'database', '{{}}', '2026-12-01 00:00:00', \
         '2026-12-01 00:00:00')"
    ))
    .await;
}

#[laravel::test(app = create)]
async fn m1_central_schema_upgrades_in_place(app: Application) {
    migrate_to_m1().await;
    insert_m1_tenant("kept", "ready").await;
    insert_m1_tenant("broken", "failed").await;
    insert_m1_tenant("stuck", "provisioning").await;

    migrated(&app).await;

    let harness = Harness::new(4);
    for (name, status) in [
        ("kept", TenantStatus::Ready),
        ("broken", TenantStatus::Failed),
        ("stuck", TenantStatus::Provisioning),
    ] {
        let state = state_of(&harness, name).await;
        assert_eq!(state.status, status);
        assert_eq!((state.step, state.token, state.error), (None, None, None));
        assert_eq!(state.attempts, 0);
    }
    assert_eq!(central_count("SELECT COUNT(*) FROM migrations").await, 3);
    let provisioning = harness.provisioning(tenant_migrations(), false);
    provisioning.resume(&id("broken")).await.unwrap();
    provisioning
        .take_over(&id("stuck"), state_of(&harness, "stuck").await.attempts)
        .await
        .unwrap();
    // Both are ready, each with the marker of its own row.
    for name in ["broken", "stuck"] {
        assert_eq!(status_of(&harness, name).await, Some(TenantStatus::Ready));
        let token = state_of(&harness, name).await.token.expect("a token");
        assert_eq!(
            marker_rows(&harness.path(name)).await,
            [(name.to_owned(), token)]
        );
    }
}

/// Step 3 of "Adopting a database by hand" in "limits-and-operations.md", as written there.
async fn mark_by_hand(file: &Path, tenant_id: &str, token: &str) {
    on_file(
        file,
        "CREATE TABLE tenantkit_meta (id integer PRIMARY KEY, tenant_id varchar(40) NOT NULL, \
         token varchar(64) NOT NULL)",
    )
    .await;
    on_file(
        file,
        &format!(
            "INSERT INTO tenantkit_meta (id, tenant_id, token) VALUES (1, '{tenant_id}', '{token}')"
        ),
    )
    .await;
}

/// The steps of "limits-and-operations.md" for a tenant of 0.1 that already has a database.
#[laravel::test(app = create)]
async fn a_database_adopted_by_hand_is_resumed_and_can_be_destroyed(app: Application) {
    migrate_to_m1().await;
    insert_m1_tenant("broken", "failed").await;
    migrated(&app).await;
    let harness = Harness::new(4);
    let provisioning = harness.provisioning(tenant_migrations(), true);
    harness.seed("broken").await;

    let refused = provisioning.resume(&id("broken")).await;
    assert!(
        matches!(refused, Err(TenancyError::OrphanUnmarked)),
        "{refused:?}"
    );
    let token = state_of(&harness, "broken").await.token.unwrap();
    let file = harness.path("broken");
    mark_by_hand(&file, "broken", &token).await;

    let resumed = provisioning.resume(&id("broken")).await.unwrap();

    assert_eq!(
        on_file(&file, "SELECT marker FROM info").await,
        ["broken-marker"]
    );
    provisioning
        .destroy(&resumed, &DropConfirmation::for_tenant(&id("broken")))
        .await
        .unwrap();
    assert!(!file.exists());
}

/// The guide's steps for a `ready` tenant of 0.1: it has a database, no token and no marker.
#[laravel::test(app = create)]
async fn a_ready_tenant_of_0_1_is_not_destroyed_until_marked(app: Application) {
    migrate_to_m1().await;
    insert_m1_tenant("kept", "ready").await;
    migrated(&app).await;
    let harness = Harness::new(4);
    let provisioning = harness.provisioning(tenant_migrations(), true);
    harness.seed("kept").await;
    let file = harness.path("kept");
    let before = state_of(&harness, "kept").await;
    // It needs nothing to keep working: its database opens and `resume` leaves it alone.
    let kept = provisioning.resume(&id("kept")).await.unwrap();
    assert_eq!(harness.read("kept").await.unwrap(), "kept-marker");
    let confirm = DropConfirmation::for_tenant(&id("kept"));

    let refused = provisioning.destroy(&kept, &confirm).await;

    assert!(
        matches!(refused, Err(TenancyError::OrphanUnmarked)),
        "{refused:?}"
    );
    assert_eq!(state_of(&harness, "kept").await, before);
    let tables = on_file(&file, "SELECT name FROM sqlite_master").await;
    assert_eq!(tables, ["info"]);

    let token = "0123456789012345678901234567890123456789";
    central(&format!(
        "UPDATE tenants SET provisioning_token = '{token}' WHERE id = 'kept' \
         AND provisioning_token IS NULL"
    ))
    .await;
    mark_by_hand(&file, "kept", token).await;
    provisioning.destroy(&kept, &confirm).await.unwrap();

    assert!(!file.exists());
    let status = status_of(&harness, "kept").await;
    assert_eq!(status, Some(TenantStatus::Deleted));
}

/// A run that another one took over: it ends in `Conflict` and writes nothing.
#[laravel::test(app = create)]
async fn a_superseded_run_ends_in_conflict_and_changes_nothing(app: Application) {
    migrated(&app).await;
    let harness = Harness::new(4);
    let gate = Arc::new(Gate::default());
    let old = probed_with(&harness, &Probe::counting(), tenant_migrations())
        .with_seeder(gate.clone(), harness.tenancy.clone());
    let new = harness.provisioning(tenant_migrations(), false);

    let take_over = async {
        gate.reached.notified().await;
        let ready = new
            .take_over(&id("acme"), state_of(&harness, "acme").await.attempts)
            .await
            .unwrap();
        gate.release.notify_one();
        ready
    };
    let (outcome, ready) = tokio::join!(old.create(request("acme", &[])), take_over);

    assert!(
        matches!(outcome, Err(TenancyError::Conflict)),
        "{outcome:?}"
    );
    assert_eq!(ready.status, TenantStatus::Ready);
    assert_ready_without_orphans(&harness, "acme", "superseded").await;
    assert!(
        harness.registry.contains(&id("acme")),
        "the pool was closed"
    );
}

#[derive(Default)]
struct Gate {
    reached: tokio::sync::Notify,
    release: tokio::sync::Notify,
}

impl TenantSeeder for Gate {
    fn seed<'a>(&'a self, _tenant: &'a Tenant) -> BoxFuture<'a, laravel::Result<()>> {
        Box::pin(async move {
            self.reached.notify_one();
            self.release.notified().await;
            Ok(())
        })
    }
}

/// A take-over names the attempts it saw: a run claimed since then is not superseded.
#[laravel::test(app = create)]
async fn take_over_refuses_when_attempts_changed_since_the_read(app: Application) {
    migrated(&app).await;
    let harness = Harness::new(4);
    let provisioning = harness.provisioning(tenant_migrations(), false);
    seed_tenant("acme", TenantStatus::Pending, &[]).await;
    let seen = state_of(&harness, "acme").await;
    // Another run claims the tenant after the read.
    harness
        .repo()
        .claim_provisioning(&id("acme"), &seen, "token-of-the-other-run")
        .await
        .unwrap()
        .expect("claimed");
    let claimed = state_of(&harness, "acme").await;

    let refused = provisioning.take_over(&id("acme"), seen.attempts).await;

    assert!(
        matches!(refused, Err(TenancyError::Conflict)),
        "{refused:?}"
    );
    assert_eq!(state_of(&harness, "acme").await, claimed);
    assert!(!harness.path("acme").exists(), "something was created");

    let taken = provisioning
        .take_over(&id("acme"), claimed.attempts)
        .await
        .unwrap();
    assert_eq!(taken.status, TenantStatus::Ready);
    // An old number is refused on a tenant that is ready by now, too.
    let late = provisioning.take_over(&id("acme"), claimed.attempts).await;
    assert!(matches!(late, Err(TenancyError::Conflict)), "{late:?}");
}
