//! Two callers on one tenant: one wins, one event, and what the loser is told.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use laravel::Application;
use laravel::container::Registrar;
use laravel::db;
use laravel::event::Event;
use laravel::foundation::ServiceProvider;
use laravel::testing::prelude::*;
use tenantkit::events::{TenantDeleted, TenantSuspended};
use tenantkit::tenancy;
use tenantkit::util::BoxFuture;
use tenantkit::{
    ConnectionRegistry, CreateTenant, DropConfirmation, NewTenant, Provisioning, Tenancy,
    TenancyError, Tenant, TenantMigrator, TenantRepository, TenantSeeder, TenantStatus,
};
use tokio::sync::Barrier;

use super::common::app::{file_has_table, ready_but_unmigrated, tenant_directory};
use super::common::db::{CENTRAL, migrated, seed_tenant};
use super::wrapped::{
    OnExists, Probed, SecondState, Stall, Wrapped, lifecycle_over, provisioner, provisioning_over,
};
use super::{
    builder, count_projects, create, create_destructive, id, provision_with_project, repo,
    status_of,
};

/// An application that counts the suspensions and deletions it dispatched.
fn counting() -> (Application, Arc<AtomicUsize>) {
    let events = Arc::new(AtomicUsize::new(0));
    let (suspended, deleted) = (events.clone(), events.clone());
    let app = builder()
        .with_events(move |dispatcher, _| {
            let counted = suspended.clone();
            dispatcher.listen(move |_: Event<TenantSuspended>| {
                counted.fetch_add(1, Ordering::SeqCst);
                async {}
            });
            let counted = deleted.clone();
            dispatcher.listen(move |_: Event<TenantDeleted>| {
                counted.fetch_add(1, Ordering::SeqCst);
                async {}
            });
        })
        .create();
    (app, events)
}

fn assert_one_winner(first: &Result<(), TenancyError>, second: &Result<(), TenancyError>) {
    assert!(
        matches!(
            (first, second),
            (Ok(()), Err(TenancyError::Conflict)) | (Err(TenancyError::Conflict), Ok(()))
        ),
        "not one winner: {first:?} {second:?}"
    );
}

/// Both callers have read the row before either writes it.
async fn writing_together() -> Arc<tenantkit::Lifecycle> {
    let both_read = Arc::new(Barrier::new(2));
    let repository = Arc::new(Wrapped::new(Some(both_read)));
    Arc::new(lifecycle_over(repository, provisioner().await).await)
}

#[tokio::test]
async fn two_racing_suspends_have_one_winner_and_one_event() {
    let (app, events) = counting();
    migrated(&app).await;
    app.scope(async || {
        seed_tenant("acme", TenantStatus::Ready, &[]).await;
        let lifecycle = writing_together().await;
        let acme = id("acme");

        let (first, second) = tokio::time::timeout(Duration::from_secs(30), async {
            tokio::join!(lifecycle.suspend(&acme), lifecycle.suspend(&acme))
        })
        .await
        .expect("both reach the barrier");

        assert_one_winner(&first, &second);
        assert_eq!(events.load(Ordering::SeqCst), 1);
        assert_eq!(status_of("acme").await, Some(TenantStatus::Suspended));
    })
    .await;
}

/// The loser has read `ready` but not yet started its write when the winner deletes the tenant:
/// it then finds the row `deleted` and writes nothing.
async fn a_delete_that_comes_second() -> [Result<(), TenancyError>; 2] {
    let stall = Stall::default();
    let slow = Wrapped::new(None);
    *slow.stall.lock().unwrap() = Some(stall.clone());
    let loser = lifecycle_over(Arc::new(slow), provisioner().await).await;
    let winner = lifecycle_over(Arc::new(Wrapped::new(None)), provisioner().await).await;
    let beta = id("beta");

    let (lost, won) = tokio::time::timeout(Duration::from_secs(30), async {
        tokio::join!(loser.delete(&beta, keep("beta")), async {
            stall.reached.notified().await;
            let won = winner.delete(&beta, keep("beta")).await;
            stall.go.notify_one();
            won
        })
    })
    .await
    .expect("the loser is let go");
    [won, lost]
}

fn keep(tenant: &str) -> tenantkit::DeleteConfirmation {
    tenantkit::DeleteConfirmation::for_tenant(&id(tenant))
}

#[tokio::test]
async fn two_racing_deletes_have_one_winner_and_one_event() {
    let (app, events) = counting();
    migrated(&app).await;
    app.scope(async || {
        seed_tenant("acme", TenantStatus::Ready, &[]).await;
        seed_tenant("beta", TenantStatus::Ready, &[]).await;
        let lifecycle = writing_together().await;
        let acme = id("acme");

        let (first, second) = tokio::time::timeout(Duration::from_secs(30), async {
            tokio::join!(
                lifecycle.delete(&acme, keep("acme")),
                lifecycle.delete(&acme, keep("acme"))
            )
        })
        .await
        .expect("both reach the barrier");

        assert_one_winner(&first, &second);
        assert_eq!(events.load(Ordering::SeqCst), 1);

        let [won, lost] = a_delete_that_comes_second().await;

        assert!(won.is_ok(), "{won:?}");
        assert!(matches!(lost, Err(TenancyError::Conflict)), "{lost:?}");
        assert_eq!(events.load(Ordering::SeqCst), 2);
    })
    .await;
}

/// Puts `repository` in the place of the application's own.
struct Replaces(fn() -> Wrapped);

impl ServiceProvider for Replaces {
    fn register(&self, app: &mut Registrar) {
        let repository = self.0;
        app.singleton_as::<dyn TenantRepository, _, _>(move |_| async move {
            Ok(Arc::new(repository()) as Arc<dyn TenantRepository>)
        });
    }
}

fn replacing(repository: fn() -> Wrapped) -> Application {
    builder()
        .with_env("TENANCY_ALLOW_DESTRUCTIVE", "true")
        .with_providers(move |providers| {
            providers.add(Replaces(repository));
        })
        .create()
}

fn create_suspending_zeta() -> Application {
    replacing(|| Wrapped {
        suspend_after_listing: Some(id("zeta")),
        ..Wrapped::new(None)
    })
}

fn create_losing() -> Application {
    replacing(|| Wrapped {
        lose_the_race: AtomicBool::new(true),
        ..Wrapped::new(None)
    })
}

#[laravel::test(app = create_suspending_zeta)]
async fn tenants_migrate_refuses_a_tenant_suspended_after_the_listing(app: Application) {
    migrated(&app).await;
    ready_but_unmigrated("acme", &[]).await;
    ready_but_unmigrated("zeta", &[]).await;

    app.command("tenants:migrate")
        .await
        .assert_successful()
        .assert_output_contains("zeta: skipped (suspended)");

    assert_eq!(status_of("zeta").await, Some(TenantStatus::Suspended));
    let directory = tenant_directory().await;
    assert!(file_has_table(&directory.join("acme.sqlite"), "projects").await);
    assert!(
        !file_has_table(&directory.join("zeta.sqlite"), "projects").await,
        "a suspended tenant was migrated"
    );
}

/// Runs `line`, which must fail with `told` and must not point at taking a run over.
async fn refused_without_force(app: &Application, line: &str, told: &str) {
    let result = app.command(line).await;
    result.assert_failed().assert_error_output_contains(told);
    let text = result.error_output();
    assert!(!text.contains("--force"), "{line}: {text}");
}

#[laravel::test(app = create_losing)]
async fn a_lifecycle_command_that_loses_a_race_says_the_tenant_changed(app: Application) {
    migrated(&app).await;
    seed_tenant("acme", TenantStatus::Ready, &[]).await;
    seed_tenant("beta", TenantStatus::Suspended, &[]).await;

    for (line, tenant) in [
        ("tenants:suspend acme", "acme"),
        ("tenants:activate beta", "beta"),
        ("tenants:delete acme --confirm=acme", "acme"),
        ("tenants:delete acme --confirm=acme --drop-database", "acme"),
    ] {
        let told =
            format!("tenant `{tenant}` changed meanwhile; check `tenants:list` and run this again");
        refused_without_force(&app, line, &told).await;
    }
}

#[laravel::test(app = create_destructive)]
async fn a_lifecycle_command_on_a_provisioning_tenant_names_the_run(app: Application) {
    migrated(&app).await;
    seed_tenant("acme", TenantStatus::Provisioning, &[]).await;

    for line in [
        "tenants:suspend acme",
        "tenants:activate acme",
        "tenants:delete acme --confirm=acme",
        "tenants:delete acme --confirm=acme --drop-database",
    ] {
        refused_without_force(&app, line, "a provisioning run owns tenant `acme`").await;
    }
    assert_eq!(status_of("acme").await, Some(TenantStatus::Provisioning));
}

/// Fails the first seeding. The next one waits, then queries the tenant's database by name.
#[derive(Default)]
struct PausingSeeder {
    runs: AtomicUsize,
    running: Stall,
}

impl TenantSeeder for PausingSeeder {
    fn seed<'a>(&'a self, _tenant: &'a Tenant) -> BoxFuture<'a, laravel::Result<()>> {
        Box::pin(async move {
            if self.runs.fetch_add(1, Ordering::SeqCst) == 0 {
                return Err(laravel::Error::msg("the first seeding fails"));
            }
            self.running.reached.notify_one();
            self.running.go.notified().await;
            db::query!("SELECT COUNT(*) FROM projects")
                .scalar::<i64>()
                .await?;
            Ok(())
        })
    }
}

/// A `failed` tenant with its database, and the service whose next run of it stops half way.
async fn failed_with_database(tenant: &str) -> (Provisioning, Arc<PausingSeeder>) {
    let seeder = Arc::new(PausingSeeder::default());
    let migrator = laravel::container::resolve::<TenantMigrator>()
        .await
        .unwrap();
    let registry = laravel::container::resolve::<ConnectionRegistry>()
        .await
        .unwrap();
    let tenancy = laravel::container::resolve::<Tenancy>().await.unwrap();
    let provisioning = Provisioning::new(
        Arc::new(repo()),
        provisioner().await,
        migrator.into(),
        registry.into(),
        false,
    )
    .with_seeder(seeder.clone(), tenancy.into());
    let first = provisioning
        .create(CreateTenant {
            id: id(tenant),
            domains: vec![],
            data: serde_json::json!({}),
        })
        .await;
    assert!(first.is_err(), "{first:?}");
    assert_eq!(status_of(tenant).await, Some(TenantStatus::Failed));
    (provisioning, seeder)
}

/// Runs `delete`, holds it at `held`, lets a resume of the tenant claim it and get half way,
/// and then lets the delete go on. The delete must be refused and the run must still succeed.
async fn refused_while_a_run_is_alive(
    delete: impl Future<Output = Result<(), TenancyError>>,
    held: &Stall,
    run: (Provisioning, Arc<PausingSeeder>),
    tenant: &str,
) {
    let (provisioning, seeder) = run;
    let tenant_id = id(tenant);
    let (deleted, resumed) = tokio::time::timeout(Duration::from_secs(30), async {
        tokio::join!(
            async {
                let deleted = delete.await;
                seeder.running.go.notify_one();
                deleted
            },
            async {
                held.reached.notified().await;
                let claim = provisioning.resume(&tenant_id);
                let release = async {
                    seeder.running.reached.notified().await;
                    held.go.notify_one();
                };
                tokio::join!(claim, release).0
            }
        )
    })
    .await
    .expect("the delete and the run meet");

    assert!(
        matches!(deleted, Err(TenancyError::Conflict)),
        "{deleted:?}"
    );
    assert!(
        resumed.is_ok(),
        "the refused delete broke the run: {resumed:?}"
    );
    assert_eq!(status_of(tenant).await, Some(TenantStatus::Ready));
}

/// The run claims the tenant after the drop has seen that no run owns it.
#[laravel::test(app = create)]
async fn a_refused_drop_leaves_the_pool_of_a_live_provisioning_run_alone(app: Application) {
    migrated(&app).await;
    let run = failed_with_database("acme").await;
    let held = Stall::default();
    let mut probed = Probed::new().await;
    probed.on_exists = Some((1, OnExists::Stall(held.clone())));
    let lifecycle = lifecycle_over(Arc::new(repo()), Arc::new(probed)).await;
    let acme = id("acme");

    let delete = lifecycle.delete(&acme, keep("acme").drop_database());

    refused_while_a_run_is_alive(delete, &held, run, "acme").await;
}

/// The run claims the tenant just before the delete writes the status.
#[laravel::test(app = create)]
async fn a_delete_that_loses_the_write_leaves_the_winners_pool_alone(app: Application) {
    migrated(&app).await;
    for (tenant, with_drop) in [("kept", false), ("dropped", true)] {
        let run = failed_with_database(tenant).await;
        let held = Stall::default();
        let repository = Wrapped::new(None);
        *repository.stall_write.lock().unwrap() = Some(held.clone());
        let lifecycle = lifecycle_over(Arc::new(repository), provisioner().await).await;
        let tenant_id = id(tenant);
        let mut confirm = keep(tenant);
        if with_drop {
            confirm = confirm.drop_database();
        }

        let delete = lifecycle.delete(&tenant_id, confirm);

        refused_while_a_run_is_alive(delete, &held, run, tenant).await;
    }
}

#[laravel::test(app = create)]
async fn a_suspend_that_loses_the_write_leaves_the_pool_alone(app: Application) {
    migrated(&app).await;
    provision_with_project("acme", &[]).await;
    let repository = Wrapped::new(None);
    repository.lose_the_race.store(true, Ordering::SeqCst);
    let lifecycle = lifecycle_over(Arc::new(repository), provisioner().await).await;
    let registry = laravel::container::resolve::<ConnectionRegistry>()
        .await
        .unwrap();
    assert!(registry.contains(&id("acme")));

    let outcome = lifecycle.suspend(&id("acme")).await;

    assert!(
        matches!(outcome, Err(TenancyError::Conflict)),
        "{outcome:?}"
    );
    assert!(
        registry.contains(&id("acme")),
        "the winner's pool was closed"
    );
}

/// Removes a tenant's row, as only something outside tenantkit can.
pub(super) async fn delete_row(tenant: &str) {
    let central = db::connection(CENTRAL).unwrap();
    let removed = db::query!(central, "DELETE FROM tenants WHERE id = {tenant}")
        .delete()
        .await
        .unwrap();
    assert_eq!(removed, 1);
}

/// What a caller of `destroy` holds for an id that has no row and never had storage.
async fn record_without_a_row(tenant: &str) -> Tenant {
    let new = NewTenant::new(id(tenant));
    let record = repo().create(&new, &[]).await.unwrap();
    delete_row(tenant).await;
    record
}

pub(super) async fn found(tenant: &str) -> Tenant {
    repo().find(&id(tenant)).await.unwrap().unwrap()
}

pub(super) async fn registry() -> Arc<ConnectionRegistry> {
    laravel::container::resolve::<ConnectionRegistry>()
        .await
        .unwrap()
        .into()
}

pub(super) async fn has_file(tenant: &str) -> bool {
    let file = tenant_directory().await.join(format!("{tenant}.sqlite"));
    file.is_file()
}

/// The id is created completely right after the first look at the storage saw nothing.
#[laravel::test(app = create_destructive)]
async fn destroy_without_a_row_never_drops_a_tenant_created_meanwhile(app: Application) {
    migrated(&app).await;
    let stale = record_without_a_row("acme").await;
    let looked = Stall::default();
    let mut probed = Probed::new().await;
    probed.on_exists = Some((1, OnExists::StallAfter(looked.clone())));
    let provisioning = provisioning_over(Arc::new(repo()), Arc::new(probed)).await;
    let confirm = DropConfirmation::for_tenant(&stale.id);

    let (outcome, ()) = tokio::time::timeout(Duration::from_secs(30), async {
        tokio::join!(provisioning.destroy(&stale, &confirm), async {
            looked.reached.notified().await;
            provision_with_project("acme", &[]).await;
            looked.go.notify_one();
        })
    })
    .await
    .expect("the destroy and the create meet");

    assert!(
        has_file("acme").await,
        "the database of a new tenant was dropped: {outcome:?}"
    );
    assert!(outcome.is_ok(), "{outcome:?}");
    assert_eq!(status_of("acme").await, Some(TenantStatus::Ready));
    assert!(
        registry().await.contains(&id("acme")),
        "the pool of the new tenant was closed"
    );
    let created = Arc::new(found("acme").await);
    let projects = tenancy::run(created, count_projects()).await.unwrap();
    assert_eq!(projects.unwrap(), 1);
}

/// The status is checked on the read the drop acts on, whatever this call wrote before.
#[laravel::test(app = create_destructive)]
async fn destroy_never_drops_a_database_whose_row_is_not_deleted(app: Application) {
    migrated(&app).await;
    for (tenant, lie) in [
        ("ready", SecondState::Says(TenantStatus::Ready)),
        ("gone", SecondState::NoRow),
    ] {
        provision_with_project(tenant, &[]).await;
        let record = found(tenant).await;
        let repository = Wrapped {
            second_state: Some(lie),
            ..Wrapped::new(None)
        };
        let provisioning = provisioning_over(Arc::new(repository), provisioner().await).await;
        let confirm = DropConfirmation::for_tenant(&record.id);

        let outcome = provisioning.destroy(&record, &confirm).await;

        assert!(has_file(tenant).await, "{lie:?}: the database was dropped");
        assert!(
            matches!(outcome, Err(TenancyError::Conflict)),
            "{lie:?}: {outcome:?}"
        );
    }
}

#[tokio::test]
async fn destroy_of_a_row_that_disappears_is_a_conflict() {
    let (app, events) = counting();
    migrated(&app).await;
    app.scope(async || {
        provision_with_project("acme", &[]).await;
        let record = found("acme").await;
        // The first proof has the token in hand when the row goes.
        let proving = Stall::default();
        let repository = Wrapped::new(None);
        *repository.stall_state.lock().unwrap() = Some(proving.clone());
        let provisioning = provisioning_over(Arc::new(repository), provisioner().await).await;
        let confirm = DropConfirmation::for_tenant(&record.id);

        let (outcome, ()) = tokio::time::timeout(Duration::from_secs(30), async {
            tokio::join!(provisioning.destroy(&record, &confirm), async {
                proving.reached.notified().await;
                delete_row("acme").await;
                proving.go.notify_one();
            })
        })
        .await
        .expect("the proof reads the row");

        assert!(
            matches!(outcome, Err(TenancyError::Conflict)),
            "{outcome:?}"
        );
        assert!(has_file("acme").await, "the database was dropped");
        assert_eq!(events.load(Ordering::SeqCst), 0);
        assert!(
            registry().await.contains(&id("acme")),
            "a guard was armed for a row that is not there"
        );
    })
    .await;
}

#[tokio::test]
async fn destroy_without_a_row_and_without_storage_is_ok() {
    let (app, events) = counting();
    migrated(&app).await;
    app.scope(async || {
        let stale = record_without_a_row("acme").await;
        let provisioning = provisioning_over(Arc::new(repo()), provisioner().await).await;
        let confirm = DropConfirmation::for_tenant(&stale.id);

        let outcome = provisioning.destroy(&stale, &confirm).await;

        assert!(outcome.is_ok(), "{outcome:?}");
        assert_eq!(events.load(Ordering::SeqCst), 0);
        assert_eq!(status_of("acme").await, None);
        assert!(!has_file("acme").await);
    })
    .await;
}

/// Another caller deletes the tenant between the entry read and this call's own write: nothing
/// is announced a second time, and the pool this call opened is closed even when its drop fails.
#[tokio::test]
async fn a_drop_that_another_caller_beat_to_the_row_still_closes_the_pool() {
    let (app, events) = counting();
    migrated(&app).await;
    app.scope(async || {
        provision_with_project("acme", &[]).await;
        let record = found("acme").await;
        let entry = Stall::default();
        let repository = Wrapped::new(None);
        *repository.stall.lock().unwrap() = Some(entry.clone());
        let mut probed = Probed::new().await;
        probed.on_exists = Some((2, OnExists::Fail));
        let provisioning = provisioning_over(Arc::new(repository), Arc::new(probed)).await;
        let winner = lifecycle_over(Arc::new(repo()), provisioner().await).await;
        let confirm = DropConfirmation::for_tenant(&record.id);

        let (outcome, ()) = tokio::time::timeout(Duration::from_secs(30), async {
            tokio::join!(provisioning.destroy(&record, &confirm), async {
                entry.reached.notified().await;
                winner.delete(&record.id, keep("acme")).await.unwrap();
                entry.go.notify_one();
            })
        })
        .await
        .expect("the other delete runs");

        assert!(
            matches!(outcome, Err(TenancyError::Provisioning(_))),
            "{outcome:?}"
        );
        assert!(!registry().await.contains(&record.id), "the pool stayed");
        assert_eq!(events.load(Ordering::SeqCst), 1);
        assert!(has_file("acme").await);
    })
    .await;
}

/// The id is created before the first look: its storage is proven, but it is not this call's.
#[tokio::test]
async fn destroy_without_a_row_of_a_tenant_created_before_the_look_is_a_conflict() {
    let (app, events) = counting();
    migrated(&app).await;
    app.scope(async || {
        let stale = record_without_a_row("acme").await;
        let looking = Stall::default();
        let mut probed = Probed::new().await;
        probed.on_exists = Some((1, OnExists::Stall(looking.clone())));
        let provisioning = provisioning_over(Arc::new(repo()), Arc::new(probed)).await;
        let confirm = DropConfirmation::for_tenant(&stale.id);

        let (outcome, ()) = tokio::time::timeout(Duration::from_secs(30), async {
            tokio::join!(provisioning.destroy(&stale, &confirm), async {
                looking.reached.notified().await;
                provision_with_project("acme", &[]).await;
                looking.go.notify_one();
            })
        })
        .await
        .expect("the destroy and the create meet");

        assert!(
            matches!(outcome, Err(TenancyError::Conflict)),
            "{outcome:?}"
        );
        assert_eq!(status_of("acme").await, Some(TenantStatus::Ready));
        assert!(has_file("acme").await, "the database was dropped");
        assert!(registry().await.contains(&stale.id), "the pool was closed");
        assert_eq!(events.load(Ordering::SeqCst), 0);
    })
    .await;
}

#[tokio::test]
async fn destroy_of_a_row_that_vanishes_without_storage_is_ok() {
    let (app, events) = counting();
    migrated(&app).await;
    app.scope(async || {
        let new = NewTenant::new(id("acme"));
        let record = repo().create(&new, &[]).await.unwrap();
        let entry = Stall::default();
        let repository = Wrapped::new(None);
        *repository.stall.lock().unwrap() = Some(entry.clone());
        let provisioning = provisioning_over(Arc::new(repository), provisioner().await).await;
        let confirm = DropConfirmation::for_tenant(&record.id);

        let (outcome, ()) = tokio::time::timeout(Duration::from_secs(30), async {
            tokio::join!(provisioning.destroy(&record, &confirm), async {
                entry.reached.notified().await;
                delete_row("acme").await;
                entry.go.notify_one();
            })
        })
        .await
        .expect("the entry read happens");

        assert!(outcome.is_ok(), "{outcome:?}");
        assert_eq!(events.load(Ordering::SeqCst), 0);
        assert!(!registry().await.contains(&record.id));
    })
    .await;
}
