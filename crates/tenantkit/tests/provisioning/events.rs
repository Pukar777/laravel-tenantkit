//! The lifecycle events, what an error leaves behind, and the caller's transaction.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use laravel::Application;
use laravel::db;
use laravel::event::{Dispatcher, Event};
use tenantkit::events::{DomainAdded, TenantCreated, TenantProvisioned, TenantProvisioningFailed};
use tenantkit::{
    ProvisioningStep, SqlTenantRepository, TenancyError, TenantId, TenantRepository, TenantStatus,
};

use super::common::db::{CENTRAL, builder, migrated};
use super::common::harness::{Harness, LogCapture, failing_migrations, tenant_migrations};
use super::failing::{Mode, Point, Probe, probed, probed_with};
use super::{id, request, status_of};

/// What the listeners saw: the event, and the status the row had when it arrived.
#[derive(Clone, Default)]
struct Recorder {
    seen: Arc<Mutex<Vec<String>>>,
    errors: Arc<Mutex<Vec<String>>>,
    fail: bool,
}

impl Recorder {
    fn seen(&self) -> Vec<String> {
        self.seen.lock().unwrap().clone()
    }

    async fn record(&self, what: String, tenant: TenantId) -> laravel::Result<()> {
        let found = SqlTenantRepository::new(CENTRAL).find(&tenant).await?;
        let status = found.map_or("none", |tenant| tenant.status.as_str());
        self.seen
            .lock()
            .unwrap()
            .push(format!("{what} {tenant} ({status})"));
        if self.fail {
            return Err(laravel::Error::msg(
                "listener: postgres://admin:Sup3rS3cret@db/app is down",
            ));
        }
        Ok(())
    }

    fn listen(&self, events: &mut Dispatcher) {
        let recorder = self.clone();
        events.listen(move |event: Event<TenantCreated>| {
            let recorder = recorder.clone();
            async move { recorder.record("created".into(), event.id.clone()).await }
        });
        let recorder = self.clone();
        events.listen(move |event: Event<DomainAdded>| {
            let recorder = recorder.clone();
            async move {
                let what = format!("domain {}", event.domain.as_str());
                recorder.record(what, event.id.clone()).await
            }
        });
        let recorder = self.clone();
        events.listen(move |event: Event<TenantProvisioned>| {
            let recorder = recorder.clone();
            async move {
                recorder
                    .record("provisioned".into(), event.id.clone())
                    .await
            }
        });
        let recorder = self.clone();
        events.listen(move |event: Event<TenantProvisioningFailed>| {
            let recorder = recorder.clone();
            async move {
                recorder.errors.lock().unwrap().push(event.error.clone());
                let what = format!("failed at {}", event.step.as_str());
                recorder.record(what, event.id.clone()).await
            }
        });
    }

    fn app(&self) -> Application {
        let recorder = self.clone();
        builder()
            .with_events(move |events, _| recorder.listen(events))
            .create()
    }
}

#[tokio::test]
async fn events_are_dispatched_after_commit_in_order() {
    let recorder = Recorder::default();
    let app = recorder.app();
    migrated(&app).await;
    app.scope(async || {
        let harness = Harness::new(4);
        let failing = harness.provisioning(failing_migrations(), false);
        let good = harness.provisioning(tenant_migrations(), false);

        failing
            .create(request("acme", &["acme.test"]))
            .await
            .unwrap_err();
        good.create(request("acme", &["acme.test", "www.acme.test"]))
            .await
            .unwrap();
        good.resume(&id("acme")).await.unwrap();

        assert_eq!(
            recorder.seen(),
            [
                "created acme (pending)",
                "domain acme.test acme (pending)",
                "failed at migrate acme (failed)",
                "domain www.acme.test acme (failed)",
                "provisioned acme (ready)",
            ]
        );
    })
    .await;
}

#[tokio::test]
async fn a_listener_error_does_not_fail_provisioning() {
    let recorder = Recorder {
        fail: true,
        ..Recorder::default()
    };
    let app = recorder.app();
    migrated(&app).await;
    app.scope(async || {
        let logs = LogCapture::start();
        let harness = Harness::new(4);
        let provisioning = harness.provisioning(tenant_migrations(), false);

        let created = provisioning
            .create(request("acme", &["acme.test"]))
            .await
            .unwrap();
        // Inside a caller's transaction the commit succeeds too.
        let central = db::connection(CENTRAL).unwrap();
        central
            .transaction(async |_tx| {
                provisioning.create(request("beta", &["beta.test"])).await?;
                Ok(())
            })
            .await
            .unwrap();

        assert_eq!(created.status, TenantStatus::Ready);
        assert_eq!(status_of(&harness, "beta").await, Some(TenantStatus::Ready));
        assert_eq!(recorder.seen().len(), 6, "{:?}", recorder.seen());
        let captured = logs.text();
        assert!(captured.contains("listener"), "{captured}");
        assert!(!captured.contains("Sup3rS3cret"), "{captured}");
    })
    .await;
}

/// The recorder's application with one more listener, of the kind the framework runs inside the
/// dispatching transaction, and how often it ran.
fn app_listening_at_dispatch(recorder: &Recorder) -> (Application, Arc<AtomicUsize>) {
    let ran = Arc::new(AtomicUsize::new(0));
    let (recorder, counted) = (recorder.clone(), ran.clone());
    let app = builder()
        .with_events(move |events, _| {
            recorder.listen(events);
            let counted = counted.clone();
            events.listen_at_dispatch(move |_: Event<TenantProvisioned>| {
                let counted = counted.clone();
                async move {
                    counted.fetch_add(1, Ordering::SeqCst);
                }
            });
        })
        .create();
    (app, ran)
}

#[tokio::test]
async fn events_wait_for_the_callers_commit_and_are_dropped_on_rollback() {
    let recorder = Recorder::default();
    let (app, at_dispatch) = app_listening_at_dispatch(&recorder);
    migrated(&app).await;
    app.scope(async || {
        let harness = Harness::new(4);
        let provisioning = harness.provisioning(tenant_migrations(), false);
        let central = db::connection(CENTRAL).unwrap();

        central
            .transaction(async |_tx| {
                provisioning.create(request("acme", &[])).await?;
                assert_eq!(recorder.seen(), Vec::<String>::new());
                assert_eq!(at_dispatch.load(Ordering::SeqCst), 0);
                Ok(())
            })
            .await
            .unwrap();
        let committed = ["created acme (ready)", "provisioned acme (ready)"];
        assert_eq!(recorder.seen(), committed);
        assert_eq!(at_dispatch.load(Ordering::SeqCst), 1);

        let rolled_back = central
            .transaction(async |_tx| {
                provisioning.create(request("beta", &[])).await?;
                Err::<(), _>(laravel::Error::msg("roll back"))
            })
            .await;
        assert!(rolled_back.is_err());
        assert_eq!(recorder.seen(), committed);
        assert_eq!(status_of(&harness, "beta").await, None);

        // The database the rolled-back create left belongs to a record that never existed.
        let again = provisioning.create(request("beta", &[])).await;
        assert!(
            matches!(again, Err(TenancyError::OrphanForeign)),
            "{again:?}"
        );
        assert!(harness.path("beta").is_file());
    })
    .await;
}

const SECRET_ERROR: &str = "connect to postgres://admin:Sup3rS3cret@db:5432/app?password=hunter2 \
                            failed (Connection: tenant:acme, SQL: SELECT secret_column FROM t)";

/// A seeder that fails with a driver-like text holding a URL, a password and SQL.
struct LeakingSeeder;

impl tenantkit::TenantSeeder for LeakingSeeder {
    fn seed<'a>(
        &'a self,
        _tenant: &'a tenantkit::Tenant,
    ) -> tenantkit::util::BoxFuture<'a, laravel::Result<()>> {
        Box::pin(async {
            let padding = "é".repeat(3000);
            Err(laravel::Error::msg(format!("{padding} {SECRET_ERROR}")))
        })
    }
}

fn assert_scrubbed(text: &str, place: &str) {
    for forbidden in [
        "Sup3rS3cret",
        "hunter2",
        "secret_column",
        "SELECT",
        "admin:",
    ] {
        assert!(
            !text.contains(forbidden),
            "`{forbidden}` in {place}: {text}"
        );
    }
}

/// A lock that fails with a raw, unscrubbed error.
struct LeakingLock;

impl tenantkit::MigrationLock for LeakingLock {
    fn guard<'a>(
        &'a self,
        _tenant: &'a tenantkit::Tenant,
        _work: tenantkit::util::BoxFuture<'a, Result<usize, TenancyError>>,
    ) -> tenantkit::util::BoxFuture<'a, Result<usize, TenancyError>> {
        Box::pin(async { Err(TenancyError::Migration(SECRET_ERROR.to_owned())) })
    }
}

async fn stored_error(tenant: &str) -> String {
    db::connection(CENTRAL)
        .unwrap()
        .query("SELECT provisioning_error FROM tenants WHERE id = ?")
        .bind(tenant.to_owned())
        .scalar::<String>()
        .await
        .unwrap()
        .expect("an error is stored")
}

#[tokio::test]
async fn the_provisioning_error_is_scrubbed() {
    let recorder = Recorder::default();
    let app = recorder.app();
    migrated(&app).await;
    app.scope(async || {
        let logs = LogCapture::start();
        let harness = Harness::new(4);
        let migrator = tenantkit::TenantMigrator::new(
            tenant_migrations(),
            Arc::new(LeakingLock),
            harness.tenancy.clone(),
        );
        let leaking_migration = tenantkit::Provisioning::new(
            harness.repo(),
            harness.provisioner(),
            Arc::new(migrator),
            harness.registry.clone(),
            false,
        );
        let leaking_seeder = harness
            .provisioning(tenant_migrations(), false)
            .with_seeder(Arc::new(LeakingSeeder), harness.tenancy.clone());

        leaking_migration
            .create(request("acme", &[]))
            .await
            .unwrap_err();
        let seeded = leaking_seeder.create(request("beta", &[])).await;

        let seeded = seeded.unwrap_err();
        assert_scrubbed(&format!("{seeded} {seeded:?}"), "the seeder's error");
        for name in ["acme", "beta"] {
            let stored = stored_error(name).await;
            assert_scrubbed(&stored, "the column");
            assert!(stored.chars().count() <= 2000, "{}", stored.len());
        }
        assert!(stored_error("acme").await.contains("***@db:5432"));
        for error in recorder.errors.lock().unwrap().iter() {
            assert_scrubbed(error, "the event");
        }
        assert_eq!(recorder.errors.lock().unwrap().len(), 2);
        assert_scrubbed(&logs.text(), "the log");
        assert!(logs.text().contains("tenant provisioning failed"));
    })
    .await;
}

#[tokio::test]
async fn a_failed_resume_emits_no_second_created_event() {
    let recorder = Recorder::default();
    let app = recorder.app();
    migrated(&app).await;
    app.scope(async || {
        let harness = Harness::new(4);
        let probe = Probe::failing(Point::Claim, Mode::Error);
        probed(&harness, &probe)
            .create(request("acme", &[]))
            .await
            .unwrap_err();
        let again = Probe::failing(Point::Record(ProvisioningStep::Seed), Mode::Error);
        probed_with(&harness, &again, tenant_migrations())
            .create(request("acme", &[]))
            .await
            .unwrap_err();

        assert_eq!(
            recorder.seen(),
            ["created acme (pending)", "failed at seed acme (failed)"]
        );
    })
    .await;
}
