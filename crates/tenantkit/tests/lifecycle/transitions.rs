//! The allowed transitions, and the events they emit.

use std::sync::{Arc, Mutex};

use laravel::Application;
use laravel::db;
use laravel::event::{Dispatcher, Event};
use tenantkit::events::{TenantActivated, TenantDeleted, TenantSuspended};
use tenantkit::{DeleteConfirmation, Lifecycle, TenancyError, TenantId, TenantStatus};

use super::common::db::{CENTRAL, migrated, seed_tenant};
use super::{builder, create_destructive, id, lifecycle, status_of};

#[derive(Clone, Copy, Debug)]
enum Call {
    Suspend,
    Activate,
    Delete,
}

async fn call(lifecycle: &Lifecycle, tenant: &TenantId, what: Call) -> Result<(), TenancyError> {
    match what {
        Call::Suspend => lifecycle.suspend(tenant).await,
        Call::Activate => lifecycle.activate(tenant).await,
        Call::Delete => {
            lifecycle
                .delete(tenant, DeleteConfirmation::for_tenant(tenant))
                .await
        }
    }
}

/// What a call from a status must give.
#[derive(Debug)]
enum Expected {
    To(TenantStatus),
    Invalid(TenantStatus),
    Conflict,
}

fn table() -> Vec<(TenantStatus, Call, Expected)> {
    use Call::{Activate, Delete, Suspend};
    use Expected::{Conflict as Busy, Invalid, To};
    use TenantStatus::{Deleted, Failed, Pending, Provisioning, Ready, Suspended};
    vec![
        (Pending, Suspend, Invalid(Suspended)),
        (Pending, Activate, Invalid(Ready)),
        (Pending, Delete, Invalid(Deleted)),
        (Provisioning, Suspend, Busy),
        (Provisioning, Activate, Busy),
        (Provisioning, Delete, Busy),
        (Failed, Suspend, Invalid(Suspended)),
        (Failed, Activate, Invalid(Ready)),
        (Failed, Delete, To(Deleted)),
        (Ready, Suspend, To(Suspended)),
        (Ready, Activate, Invalid(Ready)),
        (Ready, Delete, To(Deleted)),
        (Suspended, Suspend, Invalid(Suspended)),
        (Suspended, Activate, To(Ready)),
        (Suspended, Delete, To(Deleted)),
        (Deleted, Suspend, Invalid(Suspended)),
        (Deleted, Activate, Invalid(Ready)),
        (Deleted, Delete, Invalid(Deleted)),
    ]
}

#[laravel::test(app = create_destructive)]
async fn invalid_transitions_are_named_errors(app: Application) {
    migrated(&app).await;
    let lifecycle = lifecycle().await;

    for (case, (from, what, expected)) in table().into_iter().enumerate() {
        let name = format!("tenant_{case}");
        seed_tenant(&name, from, &[]).await;

        let outcome = call(&lifecycle, &id(&name), what).await;

        let label = format!("{from} {what:?}: {outcome:?}");
        let left = status_of(&name).await;
        match expected {
            Expected::To(status) => {
                assert!(outcome.is_ok(), "{label}");
                assert_eq!(left, Some(status), "{label}");
            }
            Expected::Invalid(wanted) => {
                assert!(
                    matches!(
                        outcome,
                        Err(TenancyError::InvalidTransition { from: seen, to })
                            if seen == from && to == wanted
                    ),
                    "{label}"
                );
                assert_eq!(left, Some(from), "{label}");
            }
            Expected::Conflict => {
                assert!(matches!(outcome, Err(TenancyError::Conflict)), "{label}");
                assert_eq!(left, Some(from), "{label}");
            }
        }
    }
    for what in [Call::Suspend, Call::Activate, Call::Delete] {
        let outcome = call(&lifecycle, &id("nobody"), what).await;
        assert!(
            matches!(outcome, Err(TenancyError::TenantNotFound)),
            "{what:?}: {outcome:?}"
        );
    }
    // A tenant in `provisioning` cannot be deleted with a drop either.
    seed_tenant("busy", TenantStatus::Provisioning, &[]).await;
    let confirm = DeleteConfirmation::for_tenant(&id("busy")).drop_database();
    let outcome = lifecycle.delete(&id("busy"), confirm).await;
    assert!(
        matches!(outcome, Err(TenancyError::Conflict)),
        "{outcome:?}"
    );
}

/// What the listeners saw: the event and the status the row had when it arrived.
#[derive(Clone, Default)]
struct Recorder(Arc<Mutex<Vec<String>>>);

impl Recorder {
    fn seen(&self) -> Vec<String> {
        self.0.lock().unwrap().clone()
    }

    async fn record(&self, what: &str, tenant: &TenantId) {
        let status = status_of(tenant.as_str())
            .await
            .map_or("none", TenantStatus::as_str);
        self.0
            .lock()
            .unwrap()
            .push(format!("{what} {tenant} ({status})"));
    }

    fn listen(&self, events: &mut Dispatcher) {
        let recorder = self.clone();
        events.listen(move |event: Event<TenantSuspended>| {
            let recorder = recorder.clone();
            async move { recorder.record("suspended", &event.id).await }
        });
        let recorder = self.clone();
        events.listen(move |event: Event<TenantActivated>| {
            let recorder = recorder.clone();
            async move { recorder.record("activated", &event.id).await }
        });
        let recorder = self.clone();
        events.listen(move |event: Event<TenantDeleted>| {
            let recorder = recorder.clone();
            async move { recorder.record("deleted", &event.id).await }
        });
    }
}

#[tokio::test]
async fn lifecycle_events_are_emitted_after_commit() {
    let recorder = Recorder::default();
    let listening = recorder.clone();
    let app = builder()
        .with_env("TENANCY_ALLOW_DESTRUCTIVE", "true")
        .with_events(move |events, _| listening.listen(events))
        .create();
    migrated(&app).await;
    app.scope(async || {
        let lifecycle = lifecycle().await;
        seed_tenant("acme", TenantStatus::Ready, &[]).await;
        lifecycle.suspend(&id("acme")).await.unwrap();
        lifecycle.activate(&id("acme")).await.unwrap();
        let drop = DeleteConfirmation::for_tenant(&id("acme")).drop_database();
        lifecycle.delete(&id("acme"), drop.clone()).await.unwrap();
        // A retried drop deletes nothing new.
        lifecycle.delete(&id("acme"), drop).await.unwrap();
        let expected = vec![
            "suspended acme (suspended)".to_owned(),
            "activated acme (ready)".to_owned(),
            "deleted acme (deleted)".to_owned(),
        ];
        assert_eq!(recorder.seen(), expected);

        in_a_caller_transaction(&lifecycle, &recorder, expected).await;
    })
    .await;
}

/// Inside the caller's transaction the events wait for its commit, and a rollback drops them.
/// `expected` is what was seen before.
async fn in_a_caller_transaction(
    lifecycle: &Lifecycle,
    recorder: &Recorder,
    mut expected: Vec<String>,
) {
    seed_tenant("beta", TenantStatus::Ready, &[]).await;
    let before = expected.len();
    let central = db::connection(CENTRAL).unwrap();
    central
        .transaction(async |_tx| {
            lifecycle.suspend(&id("beta")).await?;
            assert_eq!(
                recorder.seen().len(),
                before,
                "dispatched before the commit"
            );
            Ok(())
        })
        .await
        .unwrap();
    expected.push("suspended beta (suspended)".to_owned());
    assert_eq!(recorder.seen(), expected);

    let rolled_back = central
        .transaction(async |_tx| {
            lifecycle.activate(&id("beta")).await?;
            Err::<(), _>(laravel::Error::msg("roll back"))
        })
        .await;
    assert!(rolled_back.is_err());
    assert_eq!(
        recorder.seen(),
        expected,
        "a rolled-back change was reported"
    );
    assert_eq!(status_of("beta").await, Some(TenantStatus::Suspended));
}
