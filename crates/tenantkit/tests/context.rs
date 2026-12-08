//! Integration tests of the tenant context, the bootstrapper chain and the context carrier,
//! run inside a real application (`laravel::context` and `laravel::db` need one).
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::sync::Arc;
use std::time::Duration;

use laravel::Application;
use tenantkit::tenancy;
use tenantkit::util::BoxFuture;
use tenantkit::{Bootstrapper, ContextCarrier, ScopedFuture, Tenancy, TenancyError, Tenant};

use common::{tenant, tenant_ref};

/// Fails to enter and never polls the inner future.
struct FailingBootstrapper;

impl Bootstrapper for FailingBootstrapper {
    fn name(&self) -> &'static str {
        "failing"
    }

    fn wrap<'a>(&'a self, _tenant: &'a Arc<Tenant>, _inner: ScopedFuture<'a>) -> ScopedFuture<'a> {
        Box::pin(async { Err(TenancyError::Registry("cannot enter".to_owned())) })
    }
}

fn id_of(tenant: Result<Arc<Tenant>, TenancyError>) -> Option<String> {
    tenant.ok().map(|tenant| tenant.id.as_str().to_owned())
}

#[laravel::test(app = common::create)]
async fn free_run_resolves_the_runtime_from_the_container(_app: Application) {
    let seen = tenancy::run(tenant("acme"), async { id_of(tenancy::current()) })
        .await
        .unwrap();
    assert_eq!(seen.as_deref(), Some("acme"));
    assert!(tenancy::current().is_err());
}

#[laravel::test(app = common::create_without_runtime)]
async fn free_run_without_a_registered_runtime_is_a_config_error(_app: Application) {
    let polled = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = Arc::clone(&polled);
    let outcome = tenancy::run(tenant("acme"), async move {
        flag.store(true, std::sync::atomic::Ordering::SeqCst);
    })
    .await;
    assert!(
        matches!(outcome, Err(TenancyError::Config(_))),
        "{outcome:?}"
    );
    assert!(!polled.load(std::sync::atomic::Ordering::SeqCst));

    let central = tenancy::central(async {}).await;
    assert!(
        matches!(central, Err(TenancyError::Config(_))),
        "{central:?}"
    );
}

#[laravel::test(app = common::create)]
async fn run_writes_the_tenant_ref_and_restores_it_afterwards(_app: Application) {
    assert_eq!(common::carried(), None);
    tenancy::run(tenant("acme"), async {
        assert_eq!(common::carried(), Some(tenant_ref("acme")));
    })
    .await
    .unwrap();
    assert_eq!(common::carried(), None);
}

#[laravel::test(app = common::create)]
async fn nested_run_restores_the_outer_carrier_value(_app: Application) {
    tenancy::run(tenant("acme"), async {
        assert_eq!(common::carried(), Some(tenant_ref("acme")));
        tenancy::run(tenant("globex"), async {
            assert_eq!(common::carried(), Some(tenant_ref("globex")));
        })
        .await
        .unwrap();
        assert_eq!(common::carried(), Some(tenant_ref("acme")));
    })
    .await
    .unwrap();
    assert_eq!(common::carried(), None);
}

#[laravel::test(app = common::create)]
async fn central_clears_the_carrier_inside_and_restores_it(_app: Application) {
    tenancy::run(tenant("acme"), async {
        tenancy::central(async {
            assert_eq!(common::carried(), None);
            assert!(tenancy::is_central());
            assert!(tenancy::current().is_err());
        })
        .await
        .unwrap();
        assert_eq!(common::carried(), Some(tenant_ref("acme")));
        assert_eq!(id_of(tenancy::current()).as_deref(), Some("acme"));
    })
    .await
    .unwrap();
    assert_eq!(common::carried(), None);
}

#[laravel::test(app = common::create)]
async fn panic_inside_run_restores_the_carrier(_app: Application) {
    // `laravel::task::spawn` shares the parent's context, so the guard's `Drop` during unwinding
    // is the only thing that can restore the carried value in the parent.
    let handle = laravel::task::spawn(async {
        tenancy::run(tenant("acme"), async {
            assert_eq!(common::carried(), Some(tenant_ref("acme")));
            panic!("boom inside a tenant scope");
        })
        .await
    });
    assert!(handle.await.unwrap_err().is_panic());
    assert_eq!(common::carried(), None);
}

#[laravel::test(app = common::create)]
async fn unguarded_context_write_survives_a_panic(_app: Application) {
    // Negative control (spike S3c): a bare `add_hidden` in a task that then panics is still there
    // afterwards. This is why the carrier is written behind a drop guard and not directly.
    let handle = laravel::task::spawn(async {
        laravel::context::add_hidden("k", "v");
        panic!("boom after an unguarded write");
    });
    assert!(handle.await.unwrap_err().is_panic());
    assert_eq!(
        laravel::context::get_hidden::<String>("k").as_deref(),
        Some("v")
    );
}

#[laravel::test(app = common::create)]
async fn cancelled_run_restores_the_carrier(_app: Application) {
    let outcome = tokio::time::timeout(
        Duration::from_millis(10),
        tenancy::run(tenant("acme"), async {
            assert_eq!(common::carried(), Some(tenant_ref("acme")));
            tokio::time::sleep(Duration::from_secs(3600)).await;
        }),
    )
    .await;
    assert!(outcome.is_err(), "the sleeping run must be cancelled");
    assert_eq!(common::carried(), None);
    assert!(tenancy::current().is_err());
}

#[laravel::test(app = common::create)]
async fn early_layer_error_restores_the_carrier(_app: Application) {
    let runtime = Tenancy::new(
        "sqlite",
        vec![Arc::new(ContextCarrier), Arc::new(FailingBootstrapper)],
    );
    let outcome = runtime.run(tenant("acme"), async {}).await;
    assert!(
        matches!(outcome, Err(TenancyError::Registry(_))),
        "{outcome:?}"
    );
    assert_eq!(common::carried(), None);
}

#[laravel::test(app = common::create)]
async fn dropping_a_guard_outside_a_context_is_a_no_op(app: Application) {
    // The guard is crate-private, so exercise it through `run`: poll a run that is sleeping inside
    // the context once (the carrier guard is now live), then drop the whole future outside any
    // context. The guard's `Drop` must be a no-op and must not panic.
    let runtime = Arc::new(Tenancy::new("sqlite", vec![Arc::new(ContextCarrier)]));
    let sleeping: BoxFuture<'static, ()> = Box::pin(async move {
        runtime
            .run(
                tenant("acme"),
                tokio::time::sleep(Duration::from_secs(3600)),
            )
            .await
            .unwrap();
    });
    // Returning the still-pending future is the point: it is dropped outside the context below.
    #[allow(clippy::async_yields_async)]
    let sleeping = app
        .scope(async move || {
            let mut sleeping = sleeping;
            let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
            assert!(sleeping.as_mut().poll(&mut cx).is_pending());
            assert_eq!(common::carried(), Some(tenant_ref("acme")));
            sleeping
        })
        .await;
    // A raw `tokio::spawn` runs outside any framework context.
    tokio::spawn(async move { drop(sleeping) }).await.unwrap();
}

#[laravel::test(app = common::create)]
async fn tenancy_spawn_reenters_the_callers_tenant(_app: Application) {
    let seen = tenancy::run(tenant("acme"), async {
        tenancy::spawn(async { id_of(tenancy::current()) })
            .await
            .unwrap()
    })
    .await
    .unwrap();
    assert_eq!(seen.as_deref(), Some("acme"));
}

#[laravel::test(app = common::create)]
async fn sibling_spawned_tasks_each_keep_their_own_tenant(_app: Application) {
    // Contrast with spike S5h: reading the tenant from the shared context gave 24 tasks under 1
    // tenant. Reading it from the task-local gives each task its own.
    let ids: Vec<String> = (0..24).map(|n| format!("tenant_{n:02}")).collect();
    let handles: Vec<_> = ids
        .iter()
        .map(|id| {
            let tenant = tenant(id);
            laravel::task::spawn(async move {
                tenancy::run(tenant, async {
                    tenancy::spawn(async {
                        for _ in 0..5 {
                            tokio::task::yield_now().await;
                        }
                        id_of(tenancy::current()).unwrap()
                    })
                    .await
                    .unwrap()
                })
                .await
                .unwrap()
            })
        })
        .collect();
    let mut seen = Vec::new();
    for handle in handles {
        seen.push(handle.await.unwrap());
    }
    assert_eq!(seen, ids);
}

#[laravel::test(app = common::create)]
async fn carrier_is_last_writer_wins_between_siblings(_app: Application) {
    // Two sibling tasks share one context, so the carried value is whichever task wrote last, or
    // nothing at all if the other task's guard has already restored it. Each task's own
    // task-local stays correct. This is why the carrier is never authoritative (ADR-0002, plan
    // K1): `tenancy::current()` is, `common::carried()` is not.
    let spawn_for = |id: &'static str| {
        laravel::task::spawn(async move {
            tenancy::run(tenant(id), async move {
                for _ in 0..5 {
                    tokio::task::yield_now().await;
                }
                (id_of(tenancy::current()).unwrap(), common::carried())
            })
            .await
            .unwrap()
        })
    };
    let (first, second) = (spawn_for("acme"), spawn_for("globex"));
    for (own, (current, carried)) in [
        ("acme", first.await.unwrap()),
        ("globex", second.await.unwrap()),
    ] {
        assert_eq!(
            current, own,
            "the task-local is always the task's own tenant"
        );
        assert!(
            carried.is_none()
                || carried == Some(tenant_ref("acme"))
                || carried == Some(tenant_ref("globex")),
            "the carried value is none or one of the two tenants, never anything else"
        );
    }
}

#[laravel::test(app = common::create)]
async fn interleaved_siblings_can_leave_a_stale_carrier_value(_app: Application) {
    // KNOWN LIMIT, asserted so that it is visible and cannot change unnoticed. Guards restore the
    // value they saw on entry, and that is only correct when scopes exit in LIFO order. Two
    // sibling tasks that share a context do not: A enters (saw nothing), B enters (saw A), A
    // exits (restores nothing), B exits (restores A). Every run has finished, yet the context
    // still carries A. The carrier is not authoritative, so `tenancy::current()` is unaffected,
    // but anything that read the carrier outside a run would see a stale tenant: the job
    // dispatch path must write the tenant explicitly from the task-local (ADR-0002).
    let (a_entered_tx, a_entered_rx) = tokio::sync::oneshot::channel::<()>();
    let (b_entered_tx, b_entered_rx) = tokio::sync::oneshot::channel::<()>();
    let (a_done_tx, a_done_rx) = tokio::sync::oneshot::channel::<()>();

    let task_a = laravel::task::spawn(async move {
        tenancy::run(tenant("acme"), async move {
            a_entered_tx.send(()).unwrap();
            b_entered_rx.await.unwrap();
        })
        .await
        .unwrap();
    });
    let task_b = laravel::task::spawn(async move {
        a_entered_rx.await.unwrap();
        tenancy::run(tenant("globex"), async move {
            b_entered_tx.send(()).unwrap();
            a_done_rx.await.unwrap();
        })
        .await
        .unwrap();
    });
    task_a.await.unwrap();
    a_done_tx.send(()).unwrap();
    task_b.await.unwrap();

    assert_eq!(
        common::carried(),
        Some(tenant_ref("acme")),
        "stale value left by non-LIFO exits"
    );
    assert!(tenancy::current().is_err(), "the task-local is never stale");
}

#[laravel::test(app = common::create)]
async fn spawn_without_a_scope_has_no_tenant(_app: Application) {
    let none = tenancy::spawn(async { tenancy::try_current().is_none() })
        .await
        .unwrap();
    assert!(none);
}

#[laravel::test(app = common::create)]
async fn central_sets_the_default_connection_name(_app: Application) {
    tenancy::central(async {
        assert_eq!(laravel::db::manager().default_connection_name(), "sqlite");
    })
    .await
    .unwrap();

    // With a runtime whose central connection differs from the application default the override
    // is observable: inside `central` the name is the central one, inside `run` with only the
    // carrier it is unchanged, and afterwards it is the application default again.
    let runtime = Tenancy::new("central_alt", vec![Arc::new(ContextCarrier)]);
    let name = || laravel::db::manager().default_connection_name();
    assert_eq!(name(), "sqlite");
    runtime
        .central(async { assert_eq!(name(), "central_alt") })
        .await
        .unwrap();
    runtime
        .run(tenant("acme"), async { assert_eq!(name(), "sqlite") })
        .await
        .unwrap();
    assert_eq!(name(), "sqlite");
}

#[laravel::test(app = common::create)]
async fn central_inside_run_restores_the_default_connection_after(_app: Application) {
    // Stands in for the `Database` bootstrapper of M1-04, which wraps `using_connection`.
    let runtime = Tenancy::new("central_alt", vec![Arc::new(ContextCarrier)]);
    let name = || laravel::db::manager().default_connection_name();
    laravel::db::using_connection("tenant:acme", async {
        runtime
            .run(tenant("acme"), async {
                assert_eq!(name(), "tenant:acme");
                runtime
                    .central(async { assert_eq!(name(), "central_alt") })
                    .await
                    .unwrap();
                assert_eq!(name(), "tenant:acme");
            })
            .await
            .unwrap();
    })
    .await;
    assert_eq!(name(), "sqlite");
}

/// Yields `count` times, reading `current()` after each yield. Returns (reads, mismatches
/// against `expected`).
async fn read_current(expected: &str, count: usize) -> (usize, usize) {
    let mut mismatches = 0;
    for _ in 0..count {
        tokio::task::yield_now().await;
        if id_of(tenancy::current()).as_deref() != Some(expected) {
            mismatches += 1;
        }
    }
    (count, mismatches)
}

/// `#[laravel::test]` runs on a current-thread runtime, so it cannot show real parallelism. This
/// test boots the application by hand on an 8-worker runtime: 400 tasks over 50 tenants, each
/// reading `current()` inside `run` and inside a nested `tenancy::spawn`.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn task_local_is_correct_under_true_parallelism() {
    const TENANTS: usize = 50;
    const TASKS: usize = 400;
    const READS_PER_SCOPE: usize = 4;

    let app = common::create();
    let (reads, mismatches) = app
        .scope(async || {
            let handles: Vec<_> = (0..TASKS)
                .map(|n| {
                    let id = format!("tenant_{:02}", n % TENANTS);
                    laravel::task::spawn(async move {
                        let (reads, mismatches) = tenancy::run(tenant(&id), async {
                            let (own_reads, own_mismatches) =
                                read_current(&id, READS_PER_SCOPE).await;
                            let child_id = id.clone();
                            let child = tenancy::spawn(async move {
                                read_current(&child_id, READS_PER_SCOPE).await
                            });
                            let (child_reads, child_mismatches) = child.await.unwrap();
                            (own_reads + child_reads, own_mismatches + child_mismatches)
                        })
                        .await
                        .unwrap();
                        let scope_left_behind = tenancy::current().is_ok();
                        (reads, mismatches + usize::from(scope_left_behind))
                    })
                })
                .collect();
            let mut totals = (0, 0);
            for handle in handles {
                let (reads, mismatches) = handle.await.unwrap();
                totals = (totals.0 + reads, totals.1 + mismatches);
            }
            totals
        })
        .await;
    assert_eq!(reads, TASKS * READS_PER_SCOPE * 2);
    assert_eq!(
        mismatches, 0,
        "a current() read returned another task's tenant"
    );
}
