//! The orphan marker (orphan refusal, M2-04 D7): a database that is not proven to be this tenant record's own is
//! never reused and never dropped.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use laravel::Application;
use laravel::config::database::{ConnectionConfig, SqliteOptions};
use laravel::db::{self, Driver};
use tenantkit::util::BoxFuture;
use tenantkit::{
    DropConfirmation, NewTenant, Provisioner, Provisioning, ProvisioningStep, SqliteProvisioner,
    TenancyError, Tenant, TenantRepository, TenantStatus,
};

use super::common::db::{create, migrated};
use super::common::harness::{Harness, tenant_migrations};
use super::failing::{Mode, Point, Probe, probed};
use super::resume::state_of;
use super::{id, request, status_of};

laravel::db::migrations!(fn removing_marker = "tests/fixtures/removing_marker_migrations");

/// Runs one statement on the database file, returning the first column of its rows.
pub(super) async fn on_file(path: &Path, sql: &str) -> Vec<String> {
    let options = SqliteOptions::new().filename(path).create_if_missing(true);
    let connection = db::manager()
        .connect(ConnectionConfig::sqlite(options))
        .unwrap();
    let rows = connection
        .query(db::AssertSqlSafe(sql.to_owned()))
        .select_as::<(String,)>()
        .await
        .unwrap();
    connection.close().await;
    rows.into_iter().map(|row| row.0).collect()
}

/// The `(tenant_id, token)` rows of the marker table of a file.
pub(super) async fn marker_rows(path: &Path) -> Vec<(String, String)> {
    let options = SqliteOptions::new().filename(path).create_if_missing(false);
    let connection = db::manager()
        .connect(ConnectionConfig::sqlite(options))
        .unwrap();
    let rows = connection
        .query("SELECT tenant_id, token FROM tenantkit_meta")
        .select_as::<(String, String)>()
        .await
        .unwrap();
    connection.close().await;
    rows
}

async fn write_marker(path: &Path, tenant_id: &str, token: &str) {
    on_file(
        path,
        "CREATE TABLE tenantkit_meta (id integer primary key, tenant_id varchar(40) not null, \
         token varchar(64) not null)",
    )
    .await;
    on_file(
        path,
        &format!(
            "INSERT INTO tenantkit_meta (id, tenant_id, token) VALUES (1, '{tenant_id}', '{token}')"
        ),
    )
    .await;
}

async fn tables(path: &Path) -> Vec<String> {
    on_file(path, "SELECT name FROM sqlite_master ORDER BY name").await
}

#[laravel::test(app = create)]
async fn an_existing_database_without_a_marker_is_refused_as_an_orphan(app: Application) {
    migrated(&app).await;
    let harness = Harness::new(4);
    let probe = Probe::counting();
    let provisioning = probed(&harness, &probe);
    std::fs::File::create(harness.path("hollow")).unwrap();
    harness.seed("acme").await;

    for name in ["hollow", "acme"] {
        let first = provisioning.create(request(name, &[])).await;
        // A retry is refused the same way: the refusal records no intent to create.
        let second = provisioning.resume(&id(name)).await;

        for outcome in [first, second] {
            assert!(
                matches!(outcome, Err(TenancyError::OrphanUnmarked)),
                "{name}: {outcome:?}"
            );
        }
        let state = state_of(&harness, name).await;
        assert_eq!(state.status, TenantStatus::Failed, "{name}");
        assert_eq!(state.step, Some(ProvisioningStep::CreateDatabase), "{name}");
        assert!(
            !harness.registry.contains(&id(name)),
            "{name}: a pool is left"
        );
    }
    assert_eq!(probe.count("create") + probe.count("migrate"), 0);
    assert_eq!(probe.count("destroy"), 0);
    assert_eq!(tables(&harness.path("hollow")).await, Vec::<String>::new());
    assert_eq!(tables(&harness.path("acme")).await, ["info"]);
    let rows = on_file(&harness.path("acme"), "SELECT marker FROM info").await;
    assert_eq!(rows, ["acme-marker"]);
}

/// A `failed` row of `tenant_id` whose token is `token`, as a run that failed leaves it.
async fn failed_row_with_token(harness: &Harness, tenant_id: &str, token: &str) {
    let repo = harness.repo();
    let tenant = id(tenant_id);
    repo.create(&NewTenant::new(tenant.clone()), &[])
        .await
        .unwrap();
    let seen = repo.provisioning_state(&tenant).await.unwrap().unwrap();
    let claim = repo
        .claim_provisioning(&tenant, &seen, token)
        .await
        .unwrap()
        .unwrap();
    assert!(
        repo.finish_provisioning(&tenant, &claim, Err("earlier failure"))
            .await
            .unwrap()
    );
}

#[laravel::test(app = create)]
async fn an_existing_database_with_another_token_is_refused_as_an_orphan(app: Application) {
    migrated(&app).await;
    let harness = Harness::new(4);
    let provisioning = harness.provisioning(tenant_migrations(), false);
    failed_row_with_token(&harness, "acme", "token-of-acme").await;
    failed_row_with_token(&harness, "beta", "token-of-beta").await;
    // Same tenant id, another token; same token, another tenant id.
    write_marker(&harness.path("acme"), "acme", "token-of-a-deleted-acme").await;
    write_marker(&harness.path("beta"), "other", "token-of-beta").await;

    for name in ["acme", "beta"] {
        let before = marker_rows(&harness.path(name)).await;

        let outcome = provisioning.resume(&id(name)).await;

        assert!(
            matches!(outcome, Err(TenancyError::OrphanForeign)),
            "{name}: {outcome:?}"
        );
        assert_eq!(status_of(&harness, name).await, Some(TenantStatus::Failed));
        assert_eq!(marker_rows(&harness.path(name)).await, before);
        assert_eq!(tables(&harness.path(name)).await, ["tenantkit_meta"]);
        assert!(!harness.registry.contains(&id(name)));
    }
}

#[laravel::test(app = create)]
async fn a_matching_marker_is_resumed_not_recreated(app: Application) {
    migrated(&app).await;
    let harness = Harness::new(4);
    let failing = probed(&harness, &Probe::failing(Point::BeforeMigrate, Mode::Error));
    failing.create(request("acme", &[])).await.unwrap_err();
    let file = harness.path("acme");
    on_file(&file, "CREATE TABLE sentinel (value text)").await;
    on_file(&file, "INSERT INTO sentinel (value) VALUES ('kept')").await;
    let marked = marker_rows(&file).await;

    let probe = Probe::counting();
    probed(&harness, &probe).resume(&id("acme")).await.unwrap();

    assert_eq!(probe.count("create"), 0);
    assert_eq!(on_file(&file, "SELECT value FROM sentinel").await, ["kept"]);
    assert_eq!(marker_rows(&file).await, marked);
}

#[laravel::test(app = create)]
async fn a_tenant_migration_that_removes_the_marker_fails_the_tenant(app: Application) {
    migrated(&app).await;
    let harness = Harness::new(4);
    let provisioning = harness.provisioning(removing_marker(), false);

    let outcome = provisioning.create(request("acme", &[])).await;

    assert!(
        matches!(outcome, Err(TenancyError::OrphanUnmarked)),
        "{outcome:?}"
    );
    let state = state_of(&harness, "acme").await;
    assert_eq!(state.status, TenantStatus::Failed);
    assert_eq!(state.step, Some(ProvisioningStep::MarkReady));
    // The database is no longer proven to be this tenant's, so a resume does not take it back.
    let again = provisioning.resume(&id("acme")).await;
    assert!(
        matches!(again, Err(TenancyError::OrphanUnmarked)),
        "{again:?}"
    );
}

#[laravel::test(app = create)]
async fn an_empty_database_left_between_create_and_marker_is_adopted(app: Application) {
    migrated(&app).await;
    let harness = Harness::new(4);
    let probe = Probe::failing(Point::AfterCreate, Mode::Error);
    let provisioning = probed(&harness, &probe);
    provisioning.create(request("acme", &[])).await.unwrap_err();
    assert_eq!(
        state_of(&harness, "acme").await.step,
        Some(ProvisioningStep::CreatingDatabase)
    );
    assert_eq!(tables(&harness.path("acme")).await, Vec::<String>::new());

    let resumed = provisioning.resume(&id("acme")).await.unwrap();

    assert_eq!(resumed.status, TenantStatus::Ready);
    assert_eq!(probe.count("create"), 1, "the database was not recreated");
}

#[laravel::test(app = create)]
async fn an_empty_unmarked_database_left_by_a_crash_after_create_is_adopted_once(app: Application) {
    migrated(&app).await;
    let harness = Harness::new(4);
    let probe = Probe::failing(Point::AfterCreate, Mode::Hang);
    let provisioning = probed(&harness, &probe);
    probe.crash(provisioning.create(request("acme", &[]))).await;
    assert!(harness.path("acme").is_file());

    provisioning
        .take_over(&id("acme"), state_of(&harness, "acme").await.attempts)
        .await
        .unwrap();
    let marked = marker_rows(&harness.path("acme")).await;
    provisioning.resume(&id("acme")).await.unwrap();

    assert_eq!(marked.len(), 1);
    assert_eq!(marker_rows(&harness.path("acme")).await, marked);
    // Once adopted it is this record's: a new record of the same id cannot take it.
    db::connection("sqlite")
        .unwrap()
        .query("DELETE FROM tenants WHERE id = 'acme'")
        .statement()
        .await
        .unwrap();
    let other = provisioning.create(request("acme", &[])).await;
    assert!(
        matches!(other, Err(TenancyError::OrphanForeign)),
        "{other:?}"
    );
    assert_eq!(marker_rows(&harness.path("acme")).await, marked);
}

#[laravel::test(app = create)]
async fn an_unmarked_non_empty_database_is_refused_after_a_recorded_intent(app: Application) {
    migrated(&app).await;
    let harness = Harness::new(4);
    // Any object makes the database non-empty, the marker table without its row included.
    let contents = [
        ("table", "CREATE TABLE leftover (value text)"),
        ("view", "CREATE VIEW leftover AS SELECT 1 AS value"),
        (
            "rowless",
            "CREATE TABLE tenantkit_meta (id integer primary key, tenant_id varchar(40), \
             token varchar(64))",
        ),
    ];
    for (name, statement) in contents {
        let probe = Probe::failing(Point::AfterCreate, Mode::Hang);
        let provisioning = probed(&harness, &probe);
        probe.crash(provisioning.create(request(name, &[]))).await;
        on_file(&harness.path(name), statement).await;
        let before = tables(&harness.path(name)).await;

        let outcome = provisioning
            .take_over(&id(name), state_of(&harness, name).await.attempts)
            .await;

        assert!(
            matches!(outcome, Err(TenancyError::OrphanUnmarked)),
            "{name}: {outcome:?}"
        );
        assert_eq!(tables(&harness.path(name)).await, before, "{name}");
        assert_eq!(status_of(&harness, name).await, Some(TenantStatus::Failed));
    }
}

#[laravel::test(app = create)]
async fn a_database_that_cannot_be_read_is_never_adopted(app: Application) {
    migrated(&app).await;
    let harness = Harness::new(4);
    let probe = Probe::failing(Point::AfterCreate, Mode::Hang);
    let provisioning = probed(&harness, &probe);
    probe.crash(provisioning.create(request("acme", &[]))).await;
    let garbage = b"this is not a database file, and it is longer than one header".repeat(4);
    std::fs::write(harness.path("acme"), &garbage).unwrap();

    let outcome = provisioning
        .take_over(&id("acme"), state_of(&harness, "acme").await.attempts)
        .await;

    assert!(
        matches!(outcome, Err(TenancyError::Database(_))),
        "{outcome:?}"
    );
    assert_eq!(std::fs::read(harness.path("acme")).unwrap(), garbage);
    assert_eq!(
        status_of(&harness, "acme").await,
        Some(TenantStatus::Failed)
    );
    assert!(!harness.registry.contains(&id("acme")));
}

#[laravel::test(app = create)]
async fn destroy_refuses_a_database_with_a_missing_or_foreign_marker(app: Application) {
    migrated(&app).await;
    let harness = Harness::new(4);
    let provisioning = harness.provisioning(tenant_migrations(), true);
    let created = provisioning.create(request("acme", &[])).await.unwrap();
    let confirm = DropConfirmation::for_tenant(&id("acme"));
    let file = harness.path("acme");
    let token = state_of(&harness, "acme").await.token.unwrap();

    on_file(&file, "UPDATE tenantkit_meta SET token = 'somebody-else'").await;
    let foreign = provisioning.destroy(&created, &confirm).await;
    on_file(&file, "DELETE FROM tenantkit_meta").await;
    let rowless = provisioning.destroy(&created, &confirm).await;
    on_file(&file, "DROP TABLE tenantkit_meta").await;
    let missing = provisioning.destroy(&created, &confirm).await;

    assert!(
        matches!(foreign, Err(TenancyError::OrphanForeign)),
        "{foreign:?}"
    );
    for outcome in [rowless, missing] {
        assert!(
            matches!(outcome, Err(TenancyError::OrphanUnmarked)),
            "{outcome:?}"
        );
    }
    assert_eq!(status_of(&harness, "acme").await, Some(TenantStatus::Ready));
    assert!(tables(&file).await.contains(&"projects".to_owned()));
    assert!(!harness.registry.contains(&id("acme")));

    // With the marker back, the same destroy goes through.
    write_marker(&file, "acme", &token).await;
    provisioning.destroy(&created, &confirm).await.unwrap();
    assert!(!file.exists());
}

#[laravel::test(app = create)]
async fn destroy_refuses_a_database_whose_tenant_has_no_row(app: Application) {
    migrated(&app).await;
    let harness = Harness::new(4);
    let provisioning = harness.provisioning(tenant_migrations(), true);
    harness.seed("plain").await;
    write_marker(&harness.path("marked"), "marked", "some-token").await;

    let outcomes = [("plain", false), ("marked", true)];
    for (name, has_marker) in outcomes {
        let tenant = super::tenant(name);

        let outcome = provisioning
            .destroy(&tenant, &DropConfirmation::for_tenant(&id(name)))
            .await;

        match outcome {
            Err(TenancyError::OrphanForeign) if has_marker => {}
            Err(TenancyError::OrphanUnmarked) if !has_marker => {}
            other => panic!("{name}: {other:?}"),
        }
        assert!(harness.path(name).is_file(), "{name} was dropped");
    }
}

/// A provisioner under which the database changes owner between the two looks of a `destroy`.
struct ChangesOwner {
    inner: Arc<SqliteProvisioner>,
    looks: AtomicUsize,
    file: PathBuf,
}

impl Provisioner for ChangesOwner {
    fn driver(&self) -> Driver {
        self.inner.driver()
    }

    fn create<'a>(&'a self, tenant: &'a Tenant) -> BoxFuture<'a, Result<(), TenancyError>> {
        self.inner.create(tenant)
    }

    fn exists<'a>(&'a self, tenant: &'a Tenant) -> BoxFuture<'a, Result<bool, TenancyError>> {
        Box::pin(async move {
            if self.looks.fetch_add(1, Ordering::SeqCst) == 1 {
                let sql = "UPDATE tenantkit_meta SET token = 'somebody-else'";
                on_file(&self.file, sql).await;
            }
            self.inner.exists(tenant).await
        })
    }

    fn destroy<'a>(
        &'a self,
        tenant: &'a Tenant,
        confirm: &'a DropConfirmation,
    ) -> BoxFuture<'a, Result<(), TenancyError>> {
        self.inner.destroy(tenant, confirm)
    }
}

#[laravel::test(app = create)]
async fn destroy_reads_the_marker_again_right_before_the_drop(app: Application) {
    migrated(&app).await;
    let harness = Harness::new(4);
    let created = harness
        .provisioning(tenant_migrations(), false)
        .create(request("acme", &[]))
        .await
        .unwrap();
    let file = harness.path("acme");
    let changing = ChangesOwner {
        inner: harness.provisioner(),
        looks: AtomicUsize::new(0),
        file: file.clone(),
    };
    let provisioning = Provisioning::new(
        harness.repo(),
        Arc::new(changing),
        harness.migrator(tenant_migrations(), Duration::from_secs(5)),
        harness.registry.clone(),
        true,
    );

    let outcome = provisioning
        .destroy(&created, &DropConfirmation::for_tenant(&id("acme")))
        .await;

    assert!(
        matches!(outcome, Err(TenancyError::OrphanForeign)),
        "{outcome:?}"
    );
    assert!(tables(&file).await.contains(&"projects".to_owned()));
    assert!(!harness.registry.contains(&id("acme")));
}
