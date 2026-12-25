//! The tenant context: [`run`], [`central`], [`current`] and [`spawn`], and the [`Tenancy`]
//! runtime that nests the [`Bootstrapper`] layers around the tenant's future.
//!
//! # The source of truth
//!
//! The current tenant is a Tokio **task-local** owned by this module, set only by [`run`] (and
//! hidden by [`central`]). It is never a default: with no scope, and inside [`central`],
//! [`current`] returns [`TenancyError::NoTenant`] (fail closed). The scope *is* the future it
//! wraps, so it is restored on a normal return, an early `?`, a panic and a cancelled future
//! alike; there is no `initialize()`/`end()` pair to forget.
//!
//! # Two rules for everything layered on top
//!
//! * **Only task-locals and drop-guarded writes in bootstrappers.** Process-wide state cannot be
//!   bootstrapped, by design (see [`Bootstrapper`]).
//! * **Sibling tasks share the framework context.** `laravel::task::spawn` runs a child inside
//!   the caller's own `laravel::context`, so concurrent tasks overwrite each other's context
//!   values and a write survives a panic. The context value written by the
//!   [`ContextCarrier`] is therefore only a *mirror*: never authoritative and never read for
//!   authorisation, including by a job middleware (a job carries its `TenantRef` in its own
//!   job data and enters with `run_active`). [`current`] is the source of truth.
//!
//! # Spawning
//!
//! A raw `tokio::spawn` loses the tenant (and the framework context). Use [`spawn`], which is
//! `laravel::task::spawn` plus re-entering the caller's scope.

use std::future::Future;
use std::sync::Arc;

use crate::bootstrap::{Bootstrapper, ScopedFuture};
use crate::carrier::ContextCarrier;
use crate::error::TenancyError;
use crate::gate::SuspendedStatus;
use crate::tenant::Tenant;

#[cfg(any(feature = "postgres", feature = "mysql", feature = "sqlite"))]
pub use crate::active::run_active;

tokio::task_local! {
    /// The scope of the running task. Unset means "no scope".
    static SCOPE: Scope;
}

/// What the running task is scoped to.
#[derive(Clone)]
enum Scope {
    /// Inside [`Tenancy::run`] for this tenant.
    Tenant(Arc<Tenant>),
    /// Inside [`Tenancy::central`]: explicitly not a tenant.
    Central,
}

/// The tenancy runtime: the central connection name and the ordered bootstrapper chain.
///
/// Register one in the application container (the tenancy service provider does) and use the
/// free functions [`run`] and [`central`], or call the methods directly.
pub struct Tenancy {
    central_connection: String,
    bootstrappers: Vec<Arc<dyn Bootstrapper>>,
    // Read by `run_active`, which needs a driver feature.
    #[cfg_attr(
        not(any(feature = "postgres", feature = "mysql", feature = "sqlite")),
        allow(dead_code)
    )]
    pub(crate) suspended: SuspendedStatus,
}

impl std::fmt::Debug for Tenancy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Tenancy")
            .field("central_connection", &self.central_connection)
            .field("bootstrappers", &self.bootstrapper_names())
            .finish()
    }
}

impl Tenancy {
    /// Creates a runtime. `central_connection` is the connection [`central`](Self::central)
    /// makes the default one; the first bootstrapper is the **outermost** layer of
    /// [`run`](Self::run).
    #[must_use]
    pub fn new(
        central_connection: impl Into<String>,
        bootstrappers: Vec<Arc<dyn Bootstrapper>>,
    ) -> Self {
        Self {
            central_connection: central_connection.into(),
            bootstrappers,
            suspended: SuspendedStatus::default(),
        }
    }

    /// Answers `run_active` for a suspended tenant with `suspended` instead of 403. The provider
    /// sets it from `TENANCY_SUSPENDED_STATUS`.
    #[must_use]
    pub fn with_suspended_status(mut self, suspended: SuspendedStatus) -> Self {
        self.suspended = suspended;
        self
    }

    /// The name of the central database connection.
    #[must_use]
    pub fn central_connection(&self) -> &str {
        &self.central_connection
    }

    /// The names of the registered bootstrappers, outermost first.
    #[must_use]
    pub fn bootstrapper_names(&self) -> Vec<&'static str> {
        self.bootstrappers
            .iter()
            .map(|bootstrapper| bootstrapper.name())
            .collect()
    }

    /// Runs `fut` as `tenant`: the task-local scope is set outermost, then every bootstrapper
    /// wraps the future (the first one outermost) and `fut` runs innermost.
    ///
    /// `fut` need not be `'static`. The tenant's status is **not** checked, so provisioning can
    /// enter a tenant that is still `provisioning`. A job, a scheduled task or a command uses
    /// `run_active`, which checks it.
    ///
    /// # Fails closed
    ///
    /// If any layer cannot be entered (for example the tenant's database target is refused),
    /// `fut` is never polled and the error is returned: the code never runs against the wrong
    /// database or with no database scope. The scope ends on every exit path, including a panic
    /// and a dropped future.
    ///
    /// # Errors
    ///
    /// Returns the error of the first layer that cannot be entered; `fut` is then never polled.
    /// Returns [`TenancyError::Registry`] if a layer completes without running `fut` (a bug in
    /// that bootstrapper): the run fails closed and never returns a default value.
    pub async fn run<F>(&self, tenant: Arc<Tenant>, fut: F) -> Result<F::Output, TenancyError>
    where
        F: Future + Send,
        F::Output: Send,
    {
        let mut slot: Option<F::Output> = None;
        {
            let slot_ref = &mut slot;
            let user: ScopedFuture<'_> = Box::pin(async move {
                *slot_ref = Some(fut.await);
                Ok(())
            });
            // `rev()`: the last bootstrapper wraps first, so the first ends up outermost.
            let chain = self
                .bootstrappers
                .iter()
                .rev()
                .fold(user, |inner, bootstrapper| {
                    bootstrapper.wrap(&tenant, inner)
                });
            SCOPE
                .scope(Scope::Tenant(Arc::clone(&tenant)), chain)
                .await?;
        }
        slot.ok_or_else(|| {
            TenancyError::Registry(
                "a bootstrapper completed without running the tenant future".to_owned(),
            )
        })
    }

    /// Runs `fut` as central code: [`current`] is `Err(NoTenant)` and [`is_central`] is true
    /// inside, the carried tenant is cleared, and (with a database driver feature) the central
    /// connection is the default one. No other bootstrapper runs.
    ///
    /// This is the explicit, auditable way to leave a tenant, including from inside
    /// [`run`](Self::run). The previous task-local scope and default connection are restored
    /// afterwards on every exit path; the carrier mirror is restored only when scopes exit in
    /// LIFO order (see [`ContextCarrier`]).
    ///
    /// # Errors
    ///
    /// Currently never fails; the `Result` keeps the signature uniform with [`run`](Self::run).
    pub async fn central<F>(&self, fut: F) -> Result<F::Output, TenancyError>
    where
        F: Future + Send,
        F::Output: Send,
    {
        let scoped = async {
            let _carrier = ContextCarrier::clear();
            self.with_central_connection(fut).await
        };
        Ok(SCOPE.scope(Scope::Central, scoped).await)
    }

    /// Makes the central connection the default one while `fut` runs.
    ///
    /// Outside a `laravel` context there is no database manager (every query would panic), so
    /// nothing is overridden there; that keeps `Tenancy` usable in plain unit tests.
    #[cfg(any(feature = "postgres", feature = "mysql", feature = "sqlite"))]
    async fn with_central_connection<F: Future>(&self, fut: F) -> F::Output {
        if laravel::context::Context::current().is_none() {
            return fut.await;
        }
        laravel::db::using_connection(self.central_connection.clone(), fut).await
    }

    /// Without a database driver feature there is no connection to override.
    #[cfg(not(any(feature = "postgres", feature = "mysql", feature = "sqlite")))]
    async fn with_central_connection<F: Future>(&self, fut: F) -> F::Output {
        fut.await
    }
}

/// Resolves the [`Tenancy`] runtime registered in the application container.
pub(crate) async fn runtime() -> Result<laravel::container::Inject<Tenancy>, TenancyError> {
    laravel::container::resolve::<Tenancy>()
        .await
        .map_err(|error| {
            let error = crate::util::scrub(&format!("{error:#}"));
            tracing::warn!(%error, "the tenancy runtime could not be resolved");
            TenancyError::Config(
                "the tenancy runtime is not registered; add TenancyServiceProvider".to_owned(),
            )
        })
}

/// Runs `fut` as `tenant` on the application's [`Tenancy`] runtime. See [`Tenancy::run`].
///
/// # Errors
///
/// [`TenancyError::Config`] when no runtime is registered, plus the errors of
/// [`Tenancy::run`].
///
/// # Panics
///
/// Panics outside an application context, like every container lookup.
pub async fn run<F>(tenant: Arc<Tenant>, fut: F) -> Result<F::Output, TenancyError>
where
    F: Future + Send,
    F::Output: Send,
{
    runtime().await?.run(tenant, fut).await
}

/// Runs `fut` as central code on the application's [`Tenancy`] runtime. See
/// [`Tenancy::central`].
///
/// # Errors
///
/// [`TenancyError::Config`] when no runtime is registered.
///
/// # Panics
///
/// Panics outside an application context, like every container lookup.
pub async fn central<F>(fut: F) -> Result<F::Output, TenancyError>
where
    F: Future + Send,
    F::Output: Send,
{
    runtime().await?.central(fut).await
}

/// The tenant the running task is scoped to.
///
/// # Errors
///
/// [`TenancyError::NoTenant`] outside [`run`] and inside [`central`]. It never returns a
/// default tenant.
pub fn current() -> Result<Arc<Tenant>, TenancyError> {
    try_current().ok_or(TenancyError::NoTenant)
}

/// Like [`current`], as an `Option`: `None` outside [`run`] and inside [`central`].
#[must_use]
pub fn try_current() -> Option<Arc<Tenant>> {
    SCOPE
        .try_with(|scope| match scope {
            Scope::Tenant(tenant) => Some(Arc::clone(tenant)),
            Scope::Central => None,
        })
        .ok()
        .flatten()
}

/// Whether the running task is inside [`central`]. False outside any scope and inside [`run`].
#[must_use]
pub fn is_central() -> bool {
    SCOPE
        .try_with(|scope| matches!(scope, Scope::Central))
        .unwrap_or(false)
}

/// Spawns `fut` like `laravel::task::spawn` (same framework context, same default-connection
/// override) and re-enters the caller's tenancy scope, so [`current`] returns the same tenant
/// (or [`is_central`] stays true) inside the child. With no scope it is exactly
/// `laravel::task::spawn`.
///
/// A raw `tokio::spawn` loses the tenant scope: use this function instead.
///
/// # Panics
///
/// Panics outside an application context, exactly like `laravel::task::spawn`.
#[track_caller]
pub fn spawn<F>(fut: F) -> tokio::task::JoinHandle<F::Output>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    let scope = SCOPE.try_with(Clone::clone).ok();
    laravel::task::spawn(async move {
        match scope {
            Some(scope) => SCOPE.scope(scope, fut).await,
            None => fut.await,
        }
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use super::{Tenancy, current, is_central, try_current};
    use crate::bootstrap::{Bootstrapper, ScopedFuture};
    use crate::error::TenancyError;
    use crate::tenant::Tenant;

    fn tenant(id: &str) -> Arc<Tenant> {
        Arc::new(Tenant::for_tests(id))
    }

    fn bare() -> Tenancy {
        Tenancy::new("central", vec![])
    }

    fn current_id() -> Option<String> {
        try_current().map(|tenant| tenant.id.as_str().to_owned())
    }

    /// Records `<name>-enter` and `<name>-exit` around the inner future.
    struct Recorder {
        name: &'static str,
        log: Arc<Mutex<Vec<String>>>,
    }

    impl Bootstrapper for Recorder {
        fn name(&self) -> &'static str {
            self.name
        }

        fn wrap<'a>(
            &'a self,
            _tenant: &'a Arc<Tenant>,
            inner: ScopedFuture<'a>,
        ) -> ScopedFuture<'a> {
            Box::pin(async move {
                self.log
                    .lock()
                    .unwrap()
                    .push(format!("{}-enter", self.name));
                let result = inner.await;
                self.log.lock().unwrap().push(format!("{}-exit", self.name));
                result
            })
        }
    }

    /// Fails to enter: returns an error and never polls `inner`.
    struct Failing;

    impl Bootstrapper for Failing {
        fn name(&self) -> &'static str {
            "failing"
        }

        fn wrap<'a>(
            &'a self,
            _tenant: &'a Arc<Tenant>,
            _inner: ScopedFuture<'a>,
        ) -> ScopedFuture<'a> {
            Box::pin(async { Err(TenancyError::Registry("cannot enter".to_owned())) })
        }
    }

    /// Violates the contract: succeeds without running the tenant's future.
    struct Skipping;

    impl Bootstrapper for Skipping {
        fn name(&self) -> &'static str {
            "skipping"
        }

        fn wrap<'a>(
            &'a self,
            _tenant: &'a Arc<Tenant>,
            _inner: ScopedFuture<'a>,
        ) -> ScopedFuture<'a> {
            Box::pin(async { Ok(()) })
        }
    }

    /// Records what a layer sees through `try_current()` and the tenant it was handed.
    struct Observer {
        seen: Arc<Mutex<Vec<Option<String>>>>,
        same_arc: Arc<AtomicBool>,
        expected: Arc<Tenant>,
    }

    impl Bootstrapper for Observer {
        fn name(&self) -> &'static str {
            "observer"
        }

        fn wrap<'a>(
            &'a self,
            tenant: &'a Arc<Tenant>,
            inner: ScopedFuture<'a>,
        ) -> ScopedFuture<'a> {
            Box::pin(async move {
                self.seen.lock().unwrap().push(current_id());
                self.same_arc
                    .store(Arc::ptr_eq(tenant, &self.expected), Ordering::SeqCst);
                inner.await
            })
        }
    }

    #[tokio::test]
    async fn current_is_no_tenant_outside_any_scope() {
        assert!(matches!(current(), Err(TenancyError::NoTenant)));
        assert!(try_current().is_none());
        assert!(!is_central());
    }

    #[tokio::test]
    async fn run_sets_the_current_tenant_and_returns_the_output() {
        let output = bare()
            .run(tenant("acme"), async {
                assert_eq!(current().unwrap().id.as_str(), "acme");
                42
            })
            .await
            .unwrap();
        assert_eq!(output, 42);
    }

    #[tokio::test]
    async fn run_restores_the_previous_scope() {
        bare().run(tenant("acme"), async {}).await.unwrap();
        assert!(matches!(current(), Err(TenancyError::NoTenant)));
        assert!(!is_central());
    }

    #[tokio::test]
    async fn nested_run_enters_the_inner_tenant_and_restores_the_outer() {
        let tenancy = bare();
        tenancy
            .run(tenant("alpha"), async {
                assert_eq!(current_id().as_deref(), Some("alpha"));
                tenancy
                    .run(tenant("bravo"), async {
                        assert_eq!(current_id().as_deref(), Some("bravo"));
                    })
                    .await
                    .unwrap();
                assert_eq!(current_id().as_deref(), Some("alpha"));
            })
            .await
            .unwrap();
        assert_eq!(current_id(), None);
    }

    #[tokio::test]
    async fn central_inside_run_hides_the_tenant_and_restores_it() {
        let tenancy = bare();
        tenancy
            .run(tenant("alpha"), async {
                tenancy
                    .central(async {
                        assert!(matches!(current(), Err(TenancyError::NoTenant)));
                        assert!(try_current().is_none());
                        assert!(is_central());
                    })
                    .await
                    .unwrap();
                assert_eq!(current_id().as_deref(), Some("alpha"));
                assert!(!is_central());
            })
            .await
            .unwrap();
        assert!(!is_central());
    }

    #[tokio::test]
    async fn run_inside_central_enters_the_tenant() {
        let tenancy = bare();
        tenancy
            .central(async {
                assert!(is_central());
                tenancy
                    .run(tenant("alpha"), async {
                        assert_eq!(current_id().as_deref(), Some("alpha"));
                        assert!(!is_central());
                    })
                    .await
                    .unwrap();
                assert!(is_central());
                assert!(current().is_err());
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn early_question_mark_inside_run_restores_the_scope() {
        async fn failing() -> Result<(), TenancyError> {
            assert!(current().is_ok());
            Err(TenancyError::Conflict)?;
            Ok(())
        }
        let output = bare().run(tenant("alpha"), failing()).await.unwrap();
        assert!(matches!(output, Err(TenancyError::Conflict)));
        assert!(matches!(current(), Err(TenancyError::NoTenant)));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn panic_inside_run_leaves_no_scope_on_the_worker() {
        let tenancy = Arc::new(bare());
        let panicking = tokio::spawn({
            let tenancy = Arc::clone(&tenancy);
            async move {
                tenancy
                    .run(tenant("alpha"), async {
                        assert!(current().is_ok());
                        panic!("boom inside a tenant scope");
                    })
                    .await
            }
        });
        assert!(panicking.await.unwrap_err().is_panic());

        let next =
            tokio::spawn(async { (current().is_err(), try_current().is_none(), is_central()) });
        assert_eq!(next.await.unwrap(), (true, true, false));
    }

    #[tokio::test]
    async fn dropped_future_leaves_no_scope() {
        let tenancy = bare();
        let outcome = tokio::time::timeout(
            Duration::from_millis(10),
            tenancy.run(
                tenant("alpha"),
                tokio::time::sleep(Duration::from_secs(3600)),
            ),
        )
        .await;
        assert!(outcome.is_err(), "the sleeping run must be cancelled");
        assert!(matches!(current(), Err(TenancyError::NoTenant)));
    }

    #[tokio::test]
    async fn layer_error_short_circuits_and_never_polls_the_user_future() {
        let polled = Arc::new(AtomicBool::new(false));
        let tenancy = Tenancy::new("central", vec![Arc::new(Failing)]);
        let flag = Arc::clone(&polled);
        let outcome = tenancy
            .run(tenant("alpha"), async move {
                flag.store(true, Ordering::SeqCst);
            })
            .await;
        assert!(matches!(outcome, Err(TenancyError::Registry(ref text)) if text == "cannot enter"));
        assert!(!polled.load(Ordering::SeqCst));
        assert!(matches!(current(), Err(TenancyError::NoTenant)));
    }

    #[tokio::test]
    async fn a_layer_that_skips_the_inner_future_is_an_error_not_a_panic() {
        let tenancy = Tenancy::new("central", vec![Arc::new(Skipping)]);
        let outcome = tenancy.run(tenant("alpha"), async { 7 }).await;
        assert!(
            matches!(outcome, Err(TenancyError::Registry(_))),
            "{outcome:?}"
        );
    }

    #[tokio::test]
    async fn layers_nest_with_the_first_bootstrapper_outermost() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let layer = |name| -> Arc<dyn Bootstrapper> {
            Arc::new(Recorder {
                name,
                log: Arc::clone(&log),
            })
        };
        let tenancy = Tenancy::new("central", vec![layer("A"), layer("B")]);
        let user_log = Arc::clone(&log);
        tenancy
            .run(tenant("alpha"), async move {
                user_log.lock().unwrap().push("user".to_owned());
            })
            .await
            .unwrap();
        assert_eq!(
            *log.lock().unwrap(),
            ["A-enter", "B-enter", "user", "B-exit", "A-exit"]
        );
        assert_eq!(tenancy.bootstrapper_names(), ["A", "B"]);
    }

    #[tokio::test]
    async fn layers_see_the_current_tenant() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let tenant_a = tenant("alpha");
        let observer = Observer {
            seen: Arc::clone(&seen),
            same_arc: Arc::new(AtomicBool::new(false)),
            expected: Arc::clone(&tenant_a),
        };
        let tenancy = Tenancy::new("central", vec![Arc::new(observer)]);
        tenancy.run(tenant_a, async {}).await.unwrap();
        assert_eq!(*seen.lock().unwrap(), [Some("alpha".to_owned())]);
    }

    #[tokio::test]
    async fn wrap_receives_the_same_arc() {
        let same_arc = Arc::new(AtomicBool::new(false));
        let tenant_a = tenant("alpha");
        let observer = Observer {
            seen: Arc::default(),
            same_arc: Arc::clone(&same_arc),
            expected: Arc::clone(&tenant_a),
        };
        let tenancy = Tenancy::new("central", vec![Arc::new(observer)]);
        tenancy.run(tenant_a, async {}).await.unwrap();
        assert!(same_arc.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn run_accepts_a_future_that_borrows_locals() {
        let mut counter = 0_i32;
        let words = ["x".to_owned()];
        let output = bare()
            .run(tenant("alpha"), async {
                counter += 1;
                words.len()
            })
            .await
            .unwrap();
        assert_eq!(counter, 1);
        assert_eq!(output, 1);
    }

    #[tokio::test]
    async fn raw_tokio_spawn_loses_the_scope() {
        // Documents why `tenancy::spawn` exists: a raw `tokio::spawn` does not carry the
        // task-local.
        let inside = bare()
            .run(tenant("alpha"), async {
                tokio::spawn(async { try_current().is_none() })
                    .await
                    .unwrap()
            })
            .await
            .unwrap();
        assert!(inside);
    }

    #[tokio::test]
    async fn central_sets_the_scope_and_runs_no_bootstrapper() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let tenancy = Tenancy::new(
            "central",
            vec![Arc::new(Recorder {
                name: "A",
                log: Arc::clone(&log),
            })],
        );
        let output = tenancy
            .central(async { (is_central(), current().is_err()) })
            .await
            .unwrap();
        assert_eq!(output, (true, true));
        assert!(log.lock().unwrap().is_empty());
    }
}
