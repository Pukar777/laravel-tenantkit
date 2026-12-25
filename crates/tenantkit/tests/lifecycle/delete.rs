//! Delete: the confirmation, the drop and its guards, the tombstone, and the races.

use std::panic::AssertUnwindSafe;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::task::Poll;

use laravel::Application;
use laravel::config::database::{ConnectionConfig, SqliteOptions};
use laravel::db;
use laravel::event::Event;
use laravel::testing::prelude::*;
use tenantkit::events::{TenantDeleted, TenantSuspended};
use tenantkit::tenancy;
use tenantkit::util::BoxFuture;
use tenantkit::{
    ConnectionRegistry, CreateTenant, DeleteConfirmation, DomainName, DropConfirmation, NewTenant,
    Provisioner, Provisioning, TenancyError, Tenant, TenantMigrator, TenantRepository,
    TenantStatus,
};
use tokio::sync::{Barrier, Notify};

use super::common::app::{provision, tenant_directory};
use super::common::db::{CENTRAL, migrated, seed_tenant};
use super::wrapped::{
    OnExists, Probed, Stall, Wrapped, lifecycle_over, provisioner, provisioning_over,
};
use super::{
    Hold, builder, count_projects, create, create_destructive, id, lifecycle,
    provision_with_project, repo, status_of,
};

fn keep(tenant: &str) -> DeleteConfirmation {
    DeleteConfirmation::for_tenant(&id(tenant))
}

fn drop_too(tenant: &str) -> DeleteConfirmation {
    keep(tenant).drop_database()
}

async fn file_of(tenant: &str) -> std::path::PathBuf {
    tenant_directory().await.join(format!("{tenant}.sqlite"))
}

fn domain(value: &str) -> DomainName {
    DomainName::parse(value).unwrap()
}

/// Runs one statement on a tenant file, outside tenantkit.
async fn on_tenant_file(tenant: &str, sql: &'static str) {
    let options = SqliteOptions::new().filename(file_of(tenant).await);
    let connection = db::manager()
        .connect(ConnectionConfig::sqlite(options))
        .unwrap();
    connection.query(sql).statement().await.unwrap();
    connection.close().await;
}

#[laravel::test(app = create_destructive)]
async fn delete_without_matching_confirmation_is_refused(app: Application) {
    migrated(&app).await;
    provision("acme", &[]).await;
    let lifecycle = lifecycle().await;

    for confirm in [keep("beta"), drop_too("beta"), keep("acm")] {
        let outcome = lifecycle.delete(&id("acme"), confirm).await;
        assert!(
            matches!(outcome, Err(TenancyError::Provisioning(ref text))
                if text.contains("confirmation")),
            "{outcome:?}"
        );
    }
    for line in [
        "tenants:delete acme",
        "tenants:delete acme --drop-database",
        "tenants:delete acme --confirm=beta",
        "tenants:delete acme --confirm=ACME --drop-database",
    ] {
        let result = app.command(line).await;
        result
            .assert_failed()
            .assert_error_output_contains("pass --confirm=<id> with the exact tenant id");
        let text = result.error_output().to_owned();
        assert!(!text.contains("beta") && !text.contains("ACME"), "{text}");
    }

    assert_eq!(status_of("acme").await, Some(TenantStatus::Ready));
    assert!(file_of("acme").await.is_file());
}

#[laravel::test(app = create)]
async fn delete_drop_database_needs_allow_destructive(app: Application) {
    migrated(&app).await;
    provision("acme", &[]).await;

    let outcome = lifecycle()
        .await
        .delete(&id("acme"), drop_too("acme"))
        .await;

    assert!(
        matches!(outcome, Err(TenancyError::Provisioning(ref text)) if text.contains("disabled")),
        "{outcome:?}"
    );
    app.command("tenants:delete acme --confirm=acme --drop-database")
        .await
        .assert_failed();
    assert_eq!(status_of("acme").await, Some(TenantStatus::Ready));
    assert!(file_of("acme").await.is_file());
}

#[laravel::test(app = create)]
async fn a_deleted_id_cannot_be_recreated(app: Application) {
    migrated(&app).await;
    provision("acme", &[]).await;
    lifecycle()
        .await
        .delete(&id("acme"), keep("acme"))
        .await
        .unwrap();
    let provisioning = laravel::container::resolve::<Provisioning>().await.unwrap();

    let created = provisioning
        .create(CreateTenant {
            id: id("acme"),
            domains: vec![],
            data: serde_json::json!({}),
        })
        .await;
    let inserted = repo().create(&NewTenant::new(id("acme")), &[]).await;
    let resumed = provisioning.resume(&id("acme")).await;
    let command = app
        .command("tenants:create acme --domain new.example.test")
        .await;

    assert!(
        matches!(created, Err(TenancyError::AlreadyExists)),
        "{created:?}"
    );
    assert!(
        matches!(inserted, Err(TenancyError::AlreadyExists)),
        "{inserted:?}"
    );
    assert!(
        matches!(
            resumed,
            Err(TenancyError::TenantUnavailable {
                status: TenantStatus::Deleted
            })
        ),
        "{resumed:?}"
    );
    command
        .assert_failed()
        .assert_error_output_contains("already exists");
    assert_eq!(status_of("acme").await, Some(TenantStatus::Deleted));
}

#[laravel::test(app = create)]
async fn delete_without_drop_keeps_the_database_and_domains(app: Application) {
    migrated(&app).await;
    provision_with_project("acme", &["shop.example.test"]).await;
    let registry = laravel::container::resolve::<ConnectionRegistry>()
        .await
        .unwrap();

    lifecycle()
        .await
        .delete(&id("acme"), keep("acme"))
        .await
        .unwrap();

    assert_eq!(status_of("acme").await, Some(TenantStatus::Deleted));
    assert!(file_of("acme").await.is_file(), "the database was dropped");
    assert!(!registry.contains(&id("acme")), "the pool stayed");
    let domains = repo().domains_of(&id("acme")).await.unwrap();
    assert_eq!(domains, [domain("shop.example.test")]);
    app.get("http://shop.example.test/whoami")
        .await
        .assert_not_found();
    let taken = repo()
        .create(&NewTenant::new(id("beta")), &[domain("shop.example.test")])
        .await;
    assert!(matches!(taken, Err(TenancyError::DomainTaken)), "{taken:?}");
}

#[laravel::test(app = create_destructive)]
async fn a_foreign_marker_refuses_the_drop_and_leaves_the_status(app: Application) {
    migrated(&app).await;
    provision("acme", &[]).await;
    on_tenant_file("acme", "UPDATE tenantkit_meta SET token = 'other'").await;
    let lifecycle = lifecycle().await;

    let outcome = lifecycle.delete(&id("acme"), drop_too("acme")).await;

    assert!(
        matches!(outcome, Err(TenancyError::OrphanForeign)),
        "{outcome:?}"
    );
    assert_eq!(status_of("acme").await, Some(TenantStatus::Ready));
    assert!(file_of("acme").await.is_file());
    // Deleting without the drop is still possible.
    lifecycle.delete(&id("acme"), keep("acme")).await.unwrap();
    assert!(file_of("acme").await.is_file());
}

/// Fails the first `destroy`, then does what the inner provisioner does.
struct FailsOnce {
    inner: Arc<dyn Provisioner>,
    drops: AtomicUsize,
}

impl Provisioner for FailsOnce {
    fn driver(&self) -> laravel::db::Driver {
        self.inner.driver()
    }

    fn create<'a>(&'a self, tenant: &'a Tenant) -> BoxFuture<'a, Result<(), TenancyError>> {
        self.inner.create(tenant)
    }

    fn exists<'a>(&'a self, tenant: &'a Tenant) -> BoxFuture<'a, Result<bool, TenancyError>> {
        self.inner.exists(tenant)
    }

    fn destroy<'a>(
        &'a self,
        tenant: &'a Tenant,
        confirm: &'a DropConfirmation,
    ) -> BoxFuture<'a, Result<(), TenancyError>> {
        if self.drops.fetch_add(1, Ordering::SeqCst) == 0 {
            return Box::pin(async {
                Err(TenancyError::Provisioning("injected failure".to_owned()))
            });
        }
        self.inner.destroy(tenant, confirm)
    }
}

#[laravel::test(app = create)]
async fn a_failed_drop_leaves_the_tenant_deleted_and_a_retry_drops_it(app: Application) {
    migrated(&app).await;
    provision("acme", &[]).await;
    let failing = Arc::new(FailsOnce {
        inner: provisioner().await,
        drops: AtomicUsize::new(0),
    });
    let lifecycle = lifecycle_over(Arc::new(repo()), failing).await;

    let failed = lifecycle.delete(&id("acme"), drop_too("acme")).await;

    assert!(
        matches!(failed, Err(TenancyError::Provisioning(_))),
        "{failed:?}"
    );
    assert_eq!(status_of("acme").await, Some(TenantStatus::Deleted));
    assert!(file_of("acme").await.is_file());

    lifecycle
        .delete(&id("acme"), drop_too("acme"))
        .await
        .unwrap();

    assert!(!file_of("acme").await.exists());
    assert_eq!(status_of("acme").await, Some(TenantStatus::Deleted));
}

#[laravel::test(app = create_destructive)]
async fn a_drop_is_refused_inside_a_central_transaction(app: Application) {
    migrated(&app).await;
    provision("acme", &[]).await;
    let lifecycle = lifecycle().await;
    let central = db::connection(CENTRAL).unwrap();

    central
        .transaction(async |_tx| {
            let outcome = lifecycle.delete(&id("acme"), drop_too("acme")).await;
            assert!(
                matches!(outcome, Err(TenancyError::Unsupported(_))),
                "{outcome:?}"
            );
            Ok(())
        })
        .await
        .unwrap();

    assert_eq!(status_of("acme").await, Some(TenantStatus::Ready));
    assert!(file_of("acme").await.is_file());
}

#[laravel::test(app = create)]
async fn a_delete_racing_a_resume_has_one_winner(app: Application) {
    migrated(&app).await;
    seed_tenant("acme", TenantStatus::Failed, &[]).await;
    let both_read = Arc::new(Barrier::new(2));
    let repository = Arc::new(Wrapped::new(Some(both_read)));
    let lifecycle = lifecycle_over(repository.clone(), provisioner().await).await;
    let provisioning = Provisioning::new(
        repository,
        provisioner().await,
        laravel::container::resolve::<TenantMigrator>()
            .await
            .unwrap()
            .into(),
        laravel::container::resolve::<ConnectionRegistry>()
            .await
            .unwrap()
            .into(),
        false,
    );

    let tenant = id("acme");
    let (deleted, resumed) = tokio::time::timeout(std::time::Duration::from_secs(30), async {
        tokio::join!(
            lifecycle.delete(&tenant, keep("acme")),
            provisioning.resume(&tenant)
        )
    })
    .await
    .expect("both reach the barrier");

    let status = status_of("acme").await;
    match (&deleted, &resumed) {
        (Ok(()), Err(TenancyError::Conflict)) => assert_eq!(status, Some(TenantStatus::Deleted)),
        (Err(TenancyError::Conflict), Ok(_)) => assert_eq!(status, Some(TenantStatus::Ready)),
        _ => panic!("not one winner: {deleted:?} {resumed:?} {status:?}"),
    }
}

#[tokio::test]
async fn a_failed_status_write_emits_no_event_and_drops_nothing() {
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
    migrated(&app).await;
    app.scope(async || {
        provision_with_project("acme", &[]).await;
        provision_with_project("beta", &[]).await;
        let repository = Arc::new(Wrapped::new(None));
        repository.lose_the_answer.store(true, Ordering::SeqCst);
        let lifecycle = lifecycle_over(repository, provisioner().await).await;
        let registry = laravel::container::resolve::<ConnectionRegistry>()
            .await
            .unwrap();

        let suspend = lifecycle.suspend(&id("acme")).await;
        let delete = lifecycle.delete(&id("beta"), drop_too("beta")).await;

        for outcome in [suspend, delete] {
            assert!(
                matches!(outcome, Err(TenancyError::Database(_))),
                "{outcome:?}"
            );
        }
        // The writes were applied; only their answers were lost.
        assert_eq!(status_of("acme").await, Some(TenantStatus::Suspended));
        assert_eq!(status_of("beta").await, Some(TenantStatus::Deleted));
        assert!(!registry.contains(&id("acme")), "the pool stayed");
        assert!(!registry.contains(&id("beta")), "the pool stayed");
        assert!(file_of("beta").await.is_file(), "something was dropped");
        assert_eq!(events.load(Ordering::SeqCst), 0);
    })
    .await;
}

/// A request passes the gate, the tenant is deleted with its database, and the request goes on:
/// it registers a pool again, and that pool must not create an empty file.
#[laravel::test(app = create_destructive)]
async fn an_in_flight_request_cannot_recreate_a_dropped_sqlite_database(app: Application) {
    migrated(&app).await;
    let acme = Arc::new(provision("acme", &[]).await);
    let hold = laravel::container::resolve::<Hold>().await.unwrap();
    let registry = laravel::container::resolve::<ConnectionRegistry>()
        .await
        .unwrap();
    let client = app.clone();
    let mut request = tokio::task::JoinSet::new();
    request.spawn(async move {
        let response = client.get("http://acme.app.test/hold").await;
        (response.status().as_u16(), response.text())
    });
    tokio::time::timeout(std::time::Duration::from_secs(30), hold.entered.notified())
        .await
        .expect("the request passed the gate");

    lifecycle()
        .await
        .delete(&id("acme"), drop_too("acme"))
        .await
        .unwrap();
    assert!(!file_of("acme").await.exists());
    hold.release.notify_one();
    let (status, body) = request.join_next().await.unwrap().unwrap();

    assert_eq!((status, body.as_str()), (200, "false:false"));
    assert!(
        registry.contains(&id("acme")),
        "the pool was not registered again, so the test proves nothing"
    );
    assert!(!file_of("acme").await.exists(), "the database came back");
    // The same from a tenant record read before the delete.
    let again = tenancy::run(acme, count_projects()).await.unwrap();
    assert!(again.is_err(), "{again:?}");
    assert!(!file_of("acme").await.exists(), "the database came back");
}

/// `activate` keeps the pool when it succeeds, but not when its answer is lost.
#[laravel::test(app = create)]
async fn a_failed_activate_write_still_closes_the_pool(app: Application) {
    migrated(&app).await;
    provision_with_project("acme", &[]).await;
    // Suspended with its pool still open, as a request past the gate leaves it.
    let (from, to) = (TenantStatus::Ready, TenantStatus::Suspended);
    assert!(repo().transition(&id("acme"), from, to).await.unwrap());
    let registry = laravel::container::resolve::<ConnectionRegistry>()
        .await
        .unwrap();
    assert!(registry.contains(&id("acme")));
    let repository = Arc::new(Wrapped::new(None));
    repository.lose_the_answer.store(true, Ordering::SeqCst);
    let lifecycle = lifecycle_over(repository, provisioner().await).await;

    let outcome = lifecycle.activate(&id("acme")).await;

    assert!(
        matches!(outcome, Err(TenancyError::Database(_))),
        "{outcome:?}"
    );
    assert_eq!(status_of("acme").await, Some(TenantStatus::Ready));
    assert!(!registry.contains(&id("acme")), "the pool stayed");
}

/// The output of `work`, or `None` when it panicked.
async fn catching<F: Future>(work: F) -> Option<F::Output> {
    let mut work = std::pin::pin!(work);
    std::future::poll_fn(|context| {
        match std::panic::catch_unwind(AssertUnwindSafe(|| work.as_mut().poll(context))) {
            Ok(Poll::Pending) => Poll::Pending,
            Ok(Poll::Ready(output)) => Poll::Ready(Some(output)),
            Err(_) => Poll::Ready(None),
        }
    })
    .await
}

/// After an interrupted delete: the row is `deleted`, no pool is left, and a drop that did not
/// happen can be run again.
async fn assert_closed_and_retry_drops(with_drop: bool) {
    assert_eq!(status_of("acme").await, Some(TenantStatus::Deleted));
    let registry = laravel::container::resolve::<ConnectionRegistry>()
        .await
        .unwrap();
    assert!(
        !registry.contains(&id("acme")),
        "drop={with_drop}: the pool of a deleted tenant stayed"
    );
    assert!(file_of("acme").await.is_file());
    if with_drop {
        lifecycle()
            .await
            .delete(&id("acme"), drop_too("acme"))
            .await
            .unwrap();
        assert!(!file_of("acme").await.exists());
    }
}

fn confirmation(with_drop: bool) -> DeleteConfirmation {
    match with_drop {
        true => drop_too("acme"),
        false => keep("acme"),
    }
}

#[tokio::test]
async fn a_panicking_deleted_listener_still_closes_the_pool() {
    for with_drop in [false, true] {
        let app = builder()
            .with_env("TENANCY_ALLOW_DESTRUCTIVE", "true")
            .with_events(|events, _| {
                events.listen(|event: Event<TenantDeleted>| async move {
                    assert_eq!(event.id.as_str(), "nobody", "the listener panics");
                });
            })
            .create();
        migrated(&app).await;
        app.scope(async || {
            provision_with_project("acme", &[]).await;
            let lifecycle = lifecycle().await;
            let acme = id("acme");

            let outcome = catching(lifecycle.delete(&acme, confirmation(with_drop))).await;

            assert!(outcome.is_none(), "the listener did not panic: {outcome:?}");
            assert_closed_and_retry_drops(with_drop).await;
        })
        .await;
    }
}

#[tokio::test]
async fn a_delete_cancelled_in_a_listener_still_closes_the_pool() {
    for with_drop in [false, true] {
        let entered = Arc::new(Notify::new());
        let listening = entered.clone();
        let app = builder()
            .with_env("TENANCY_ALLOW_DESTRUCTIVE", "true")
            .with_events(move |events, _| {
                events.listen(move |_: Event<TenantDeleted>| {
                    let entered = listening.clone();
                    async move {
                        entered.notify_one();
                        std::future::pending::<()>().await;
                    }
                });
            })
            .create();
        migrated(&app).await;
        app.scope(async || {
            provision_with_project("acme", &[]).await;
            let lifecycle = lifecycle().await;
            let acme = id("acme");

            // The listener never returns: a second event would hang the retry below.
            tokio::time::timeout(std::time::Duration::from_secs(30), async {
                // The delete is dropped as soon as its listener runs.
                tokio::select! {
                    outcome = lifecycle.delete(&acme, confirmation(with_drop)) => {
                        panic!("the delete finished: {outcome:?}")
                    }
                    () = entered.notified() => {}
                }

                assert_closed_and_retry_drops(with_drop).await;
            })
            .await
            .expect("the delete reaches its listener and the retry ends");
        })
        .await;
    }
}

#[laravel::test(app = create_destructive)]
async fn the_pool_is_closed_before_the_database_is_dropped(app: Application) {
    migrated(&app).await;
    provision_with_project("acme", &[]).await;
    let probed = Arc::new(Probed::new().await);
    let lifecycle = lifecycle_over(Arc::new(repo()), probed.clone()).await;

    lifecycle
        .delete(&id("acme"), drop_too("acme"))
        .await
        .unwrap();

    assert_eq!(*probed.open_at_destroy.lock().unwrap(), Some(false));
}

/// How a drop can end without finishing, once the row is `deleted`.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Stops {
    CancelledInTheProof,
    FailedProof,
    PanickingDrop,
}

/// Deletes `tenant` with its database and stops it as `how` says.
async fn drop_that_stops(tenant: &str, how: Stops) {
    let stall = Stall::default();
    let mut probed = Probed::new().await;
    // The second `exists` is the proof made after the row changed.
    probed.on_exists = match how {
        Stops::CancelledInTheProof => Some((2, OnExists::Stall(stall.clone()))),
        Stops::FailedProof => Some((2, OnExists::Fail)),
        Stops::PanickingDrop => None,
    };
    probed.panic_on_destroy = how == Stops::PanickingDrop;
    let lifecycle = lifecycle_over(Arc::new(repo()), Arc::new(probed)).await;
    let id = id(tenant);
    let delete = lifecycle.delete(&id, drop_too(tenant));
    match how {
        Stops::CancelledInTheProof => tokio::select! {
            outcome = delete => panic!("the delete finished: {outcome:?}"),
            () = stall.reached.notified() => {}
        },
        Stops::FailedProof => assert!(delete.await.is_err()),
        Stops::PanickingDrop => assert!(catching(delete).await.is_none()),
    }
}

#[laravel::test(app = create_destructive)]
async fn a_drop_that_stops_after_the_row_changed_still_closes_the_pool(app: Application) {
    migrated(&app).await;
    let registry = laravel::container::resolve::<ConnectionRegistry>()
        .await
        .unwrap();
    for (tenant, how) in [
        ("cancelled", Stops::CancelledInTheProof),
        ("failing", Stops::FailedProof),
        ("panicking", Stops::PanickingDrop),
    ] {
        provision_with_project(tenant, &[]).await;

        drop_that_stops(tenant, how).await;

        assert_eq!(
            status_of(tenant).await,
            Some(TenantStatus::Deleted),
            "{how:?}"
        );
        assert!(!registry.contains(&id(tenant)), "{how:?}: the pool stayed");
    }
}

/// Retries the drop of a `deleted` tenant and stops it at the read of the row that follows the
/// first proof, which has opened a pool by then: the read fails, or the call is cancelled.
async fn retry_that_stops_at_the_row_read(tenant: &str, cancelled: bool) {
    let registry = laravel::container::resolve::<ConnectionRegistry>()
        .await
        .unwrap();
    let (looking, reading) = (Stall::default(), Stall::default());
    let mut probed = Probed::new().await;
    probed.on_exists = Some((1, OnExists::Stall(looking.clone())));
    let repository = Arc::new(Wrapped::new(None));
    let provisioning = provisioning_over(repository.clone(), Arc::new(probed)).await;
    let record = repo().find(&id(tenant)).await.unwrap().unwrap();
    let confirm = DropConfirmation::for_tenant(&record.id);
    let destroy = provisioning.destroy(&record, &confirm);
    let until_the_read = async {
        looking.reached.notified().await;
        *repository.stall.lock().unwrap() = Some(reading.clone());
        looking.go.notify_one();
        reading.reached.notified().await;
        assert!(registry.contains(&record.id), "the proof opened no pool");
    };
    if cancelled {
        tokio::select! {
            outcome = destroy => panic!("the drop finished: {outcome:?}"),
            () = until_the_read => {}
        }
        return;
    }
    let (outcome, ()) = tokio::join!(destroy, async {
        until_the_read.await;
        repository.fail_find.store(true, Ordering::SeqCst);
        reading.go.notify_one();
    });
    assert!(
        matches!(outcome, Err(TenancyError::Database(_))),
        "{outcome:?}"
    );
}

#[laravel::test(app = create_destructive)]
async fn a_retried_drop_that_fails_early_still_closes_the_pool(app: Application) {
    migrated(&app).await;
    let registry = laravel::container::resolve::<ConnectionRegistry>()
        .await
        .unwrap();
    for (tenant, cancelled) in [("failing", false), ("cancelled", true)] {
        provision_with_project(tenant, &[]).await;
        lifecycle()
            .await
            .delete(&id(tenant), keep(tenant))
            .await
            .unwrap();

        tokio::time::timeout(
            std::time::Duration::from_secs(30),
            retry_that_stops_at_the_row_read(tenant, cancelled),
        )
        .await
        .expect("the retry reads the row");

        assert!(!registry.contains(&id(tenant)), "{tenant}: the pool stayed");
        assert!(file_of(tenant).await.is_file());
    }
}

/// The first proof of a retried drop has opened a pool and has not returned yet.
#[laravel::test(app = create_destructive)]
async fn a_retry_cancelled_inside_the_first_proof_leaves_no_pool(app: Application) {
    migrated(&app).await;
    provision_with_project("acme", &[]).await;
    lifecycle()
        .await
        .delete(&id("acme"), keep("acme"))
        .await
        .unwrap();
    let registry = laravel::container::resolve::<ConnectionRegistry>()
        .await
        .unwrap();
    let repository = Arc::new(Wrapped::new(None));
    let provisioning = provisioning_over(repository.clone(), provisioner().await).await;
    let record = repo().find(&id("acme")).await.unwrap().unwrap();
    let confirm = DropConfirmation::for_tenant(&record.id);
    assert!(!registry.contains(&record.id));

    let opened = async {
        while !registry.contains(&record.id) {
            tokio::task::yield_now().await;
        }
    };
    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        // In this order, so that the drop is left as soon as the pool is there.
        tokio::select! {
            biased;
            () = opened => {}
            outcome = provisioning.destroy(&record, &confirm) => {
                panic!("the drop finished: {outcome:?}")
            }
        }
    })
    .await
    .expect("the proof opens a pool");

    let finds = repository.finds.load(Ordering::SeqCst);
    assert_eq!(finds, 1, "the first proof had returned already");
    assert!(!registry.contains(&record.id), "the pool stayed");
    assert!(file_of("acme").await.is_file());
}
