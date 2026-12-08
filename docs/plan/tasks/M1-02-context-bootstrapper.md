# M1-02: Tenant context, bootstrappers and the context carrier

Milestone: M1. Executor: **Sonnet high**. Reviewer: **Opus**. Security-critical: **yes** (tenant context is the core isolation primitive; SEC-04 and SEC-05 depend on it).
Repo: `/home/pukar777/projects/laravel-tenancy` (branch `main`, **do not commit**).
Depends on: M1-01 (committed). Run `source ~/.cargo/env` first in every shell.

## Goal
Implement the scoped tenant context of ADR-0002 and the bootstrapper chain of ADR-0003: a Tokio task-local current tenant set only by `run`, the explicit `central` scope, `current`/`try_current`/`is_central`, `spawn`, the dyn-compatible `Bootstrapper` trait, the `Tenancy` runtime that nests the layers, and the `ContextCarrier` bootstrapper whose context write is protected by a drop guard. **No database access in this step** (the `Database` bootstrapper is M1-04); `central` only touches `laravel::db` through `using_connection`.

## Context to read first
- `docs/plan/tasks/M1-plan.md` §1 (R1, R2, R5), §3.2 (exact API and semantics), §5 (F1, F2), §6 (Context and tasks rows).
- `docs/adr/0002-tenant-context-via-laravel-context.md`, `docs/adr/0003-future-wrapping-bootstrappers.md`, `docs/research/spike-results.md` sections S3 (context sharing, panics) and S5 (task-local vs context).
- `docs/spec/security-scenarios.md`: SEC-04, SEC-05, INV-1, INV-2.
- Framework source, `REG=~/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f`:
  - `REG/laravel-rust-core-0.2.0/src/context/values.rs` lines 40-135 (`add_hidden`, `get_hidden`, `forget_hidden` **panic outside an application context**), `context/mod.rs` line 441 (`Context::current() -> Option<Context>`).
  - `REG/laravel-rust-core-0.2.0/src/task.rs` lines 180-212 (`task::spawn` shares the caller's context and panics outside the app).
  - `REG/laravel-rust-database-0.2.0/src/db.rs` lines 625-650 and 1040-1075 (`using_connection`: task-local, restored on panic and drop, reaches `task::spawn`, the name is not checked until a query).
  - `REG/laravel-rust-0.2.0/docs/packages.md` lines 572-640 (package testing: `for_testing`, `with_providers`, `#[laravel::test(app = create)]`) and `docs/testing.md` lines 59-175.
  - `REG/laravel-rust-0.2.0/src/container/registrar.rs` line 584 (`Registrar::singleton`) and `REG/laravel-rust-core-0.2.0/src/container/mod.rs` line 234 (`laravel::container::resolve::<T>()`).
- Never invent a framework API. Cite `file:line` in the report for each one you used that is not listed here.

## Files in scope
- `crates/tenantkit/src/bootstrap.rs`, `carrier.rs`, `tenancy.rs` (new), `lib.rs` (add `pub mod bootstrap; pub mod carrier; pub mod tenancy;` and the re-exports `Bootstrapper`, `ScopedFuture`, `ContextCarrier`, `CarrierGuard`, `Tenancy`; remove the `use tokio as _;` placeholder if M1-01 added one).
- `crates/tenantkit/src/tenant.rs`: add a `#[cfg(test)] pub(crate) fn for_tests(id: &str) -> Tenant` helper only.
- `crates/tenantkit/Cargo.toml`: add `[[test]] name = "context" required-features = ["sqlite"]` (the integration file touches `laravel::db`).
- `crates/tenantkit/tests/context.rs`, `crates/tenantkit/tests/common/mod.rs` (new).
- Nothing else. `central`'s connection override is compiled only with a driver feature: use `#[cfg(any(feature = "postgres", feature = "mysql", feature = "sqlite"))]` on that one statement (R1); without a driver `central` sets the scope and the carrier only.

## What to implement (exact signatures and semantics)

```rust
// bootstrap.rs
pub type ScopedFuture<'a> = BoxFuture<'a, Result<(), TenancyError>>;     // BoxFuture is in util.rs
pub trait Bootstrapper: Send + Sync + 'static {
    fn name(&self) -> &'static str;
    /// Run `inner` with this subsystem scoped to `tenant`. If the layer cannot be entered, return Err
    /// and never poll `inner`. Only task-locals and drop-guarded writes are allowed here.
    fn wrap<'a>(&'a self, tenant: &'a std::sync::Arc<Tenant>, inner: ScopedFuture<'a>) -> ScopedFuture<'a>;
}

// carrier.rs
pub const CARRIER_KEY: &str = "tenantkit.tenant";
pub struct ContextCarrier;                          // impl Bootstrapper, name() == "context-carrier"
impl ContextCarrier {
    pub fn carried() -> Option<TenantRef>;          // get_hidden::<TenantRef>(CARRIER_KEY), None outside a Context
    pub fn enter(tenant: &TenantRef) -> CarrierGuard;
    pub fn clear() -> CarrierGuard;                 // like enter, but writes "nothing" (forget_hidden)
}
pub struct CarrierGuard { /* previous: Option<TenantRef>, active: bool */ }   // Send; Drop restores

// tenancy.rs
pub struct Tenancy { /* central connection name, Vec<Arc<dyn Bootstrapper>> */ }
impl Tenancy {
    pub fn new(central_connection: impl Into<String>, bootstrappers: Vec<std::sync::Arc<dyn Bootstrapper>>) -> Self;
    pub fn central_connection(&self) -> &str;
    pub fn bootstrapper_names(&self) -> Vec<&'static str>;
    pub async fn run<F>(&self, tenant: std::sync::Arc<Tenant>, fut: F) -> Result<F::Output, TenancyError>
        where F: std::future::Future + Send, F::Output: Send;
    pub async fn central<F>(&self, fut: F) -> Result<F::Output, TenancyError>
        where F: std::future::Future + Send, F::Output: Send;
}
// free functions in tenantkit::tenancy
pub async fn run<F>(tenant: Arc<Tenant>, fut: F) -> Result<F::Output, TenancyError>;
pub async fn central<F>(fut: F) -> Result<F::Output, TenancyError>;
pub fn current() -> Result<Arc<Tenant>, TenancyError>;
pub fn try_current() -> Option<Arc<Tenant>>;
pub fn is_central() -> bool;
pub fn spawn<F>(fut: F) -> tokio::task::JoinHandle<F::Output>
    where F: std::future::Future + Send + 'static, F::Output: Send + 'static;
```

Semantics (the reviewer checks each one):
1. The task-local is `tokio::task_local! { static SCOPE: Scope; }` with a private `enum Scope { Tenant(Arc<Tenant>), Central }` (`Clone`). Unset means "no scope".
2. `current()` returns `Err(NoTenant)` when unset **and** when the scope is `Central`. It never returns a default (INV-1, INV-2). `is_central()` is true only inside `central(..)`.
3. `Tenancy::run`: build the user future into a `ScopedFuture` that stores the output in a local `Option<F::Output>` slot owned by `run` (a mutable borrow, so `fut` need not be `'static`), wrap it with the bootstrappers so that **the first bootstrapper is the outermost layer**, and run the whole chain inside `SCOPE.scope(Scope::Tenant(tenant.clone()), chain)` so the task-local is set outermost (layers can read `try_current()`). If any layer returns `Err`, return it and leave the user future unpolled. If the chain returns `Ok(())` but the slot is empty (a layer skipped `inner`), fail closed with `TenancyError::Registry("a bootstrapper completed without running the tenant future")`; never panic and never return a default.
4. `Tenancy::central`: `Scope::Central` outermost, then `ContextCarrier::clear()` guard held across the future, then (with a driver feature) `laravel::db::using_connection(self.central_connection.clone(), fut)`. It runs no other bootstrapper.
5. `ContextCarrier::enter`: only when `laravel::context::Context::current().is_some()` does it read the previous value and `add_hidden(CARRIER_KEY, tenant_ref)`; the guard restores on `Drop` (`add_hidden` of the previous value, or `forget_hidden` when there was none), again guarded by `Context::current().is_some()` so dropping a guard outside a Context is a no-op and never panics. Outside a Context `enter` returns an inactive guard. The `Bootstrapper::wrap` for `ContextCarrier` holds the guard inside the returned future (`let _guard = ..; inner.await`) so a panic, an early error or a cancellation drops it.
6. `spawn`: capture `SCOPE.try_with(Clone::clone).ok()`, then `laravel::task::spawn(async move { match scope { Some(s) => SCOPE.scope(s, fut).await, None => fut.await } })`. `laravel::task::spawn` already carries the framework Context and the `using_connection` override (spike S3), so only the task-local is re-entered. It panics outside a Context exactly like `laravel::task::spawn` (document it). Document that raw `tokio::spawn` loses the tenant.
7. The free functions `run` and `central` resolve `Tenancy` with `laravel::container::resolve::<Tenancy>().await` and map a resolution failure to `TenancyError::Config("the tenancy runtime is not registered; add TenancyServiceProvider")`. They then call the method. `current`, `try_current`, `is_central` and `spawn` need no runtime.
8. `run` does **not** check `tenant.status` (R5): provisioning must be able to enter a `provisioning` tenant.
9. Every `pub` item has rustdoc; the module docs explain the two rules "only task-locals and drop-guarded writes in bootstrappers" and "sibling tasks share the framework Context, so the context value is only a job carrier and never authoritative".

## Tests to write FIRST (RED, then implement)
Test modules use `#![allow(clippy::unwrap_used, clippy::expect_used)]`. Names are the contract.

Unit tests in `tenancy.rs` (`#[tokio::test]`, `Tenancy::new("central", vec![..])`, no application; the carrier is a no-op without a Context):
- `current_is_no_tenant_outside_any_scope`: `current()` is `Err(NoTenant)`, `try_current()` is `None`, `is_central()` is false.
- `run_sets_the_current_tenant_and_returns_the_output`: inside, `current().unwrap().id` equals the tenant; the returned value is the future's output.
- `run_restores_the_previous_scope`: after `run` returns, `current()` is `Err(NoTenant)` again.
- `nested_run_enters_the_inner_tenant_and_restores_the_outer`: A inside A-run, B inside B-run nested, A again after.
- `central_inside_run_hides_the_tenant_and_restores_it`: inside `central`, `current()` is `Err(NoTenant)` and `is_central()` is true; after it, `current()` is A and `is_central()` is false.
- `run_inside_central_enters_the_tenant`.
- `early_question_mark_inside_run_restores_the_scope`: the future returns `Err` via `?`; afterwards `current()` is `Err(NoTenant)`.
- `panic_inside_run_leaves_no_scope_on_the_worker`: `#[tokio::test(flavor = "multi_thread", worker_threads = 1)]`; spawn a task that panics inside `run`, `JoinError::is_panic()` is true; then spawn a second task on the same single worker: `current()` is `Err(NoTenant)`.
- `dropped_future_leaves_no_scope`: `tokio::time::timeout(10ms, tenancy.run(a, sleep(1h)))` returns `Err(Elapsed)`; `current()` is `Err(NoTenant)` afterwards.
- `layer_error_short_circuits_and_never_polls_the_user_future`: a test bootstrapper returns `Err(TenancyError::Registry(..))`; a flag set by the user future stays unset; `run` returns that error.
- `a_layer_that_skips_the_inner_future_is_an_error_not_a_panic`: a bootstrapper returns `Ok(())` without polling `inner`; `run` returns `Err(Registry(_))`.
- `layers_nest_with_the_first_bootstrapper_outermost`: bootstrappers A and B record `A-enter, B-enter, user, B-exit, A-exit` into a shared `Mutex<Vec<&str>>`.
- `layers_see_the_current_tenant`: a bootstrapper's wrapped future observes `try_current()` equal to the entered tenant.
- `wrap_receives_the_same_arc`: `Arc::ptr_eq` between the tenant passed to `run` and the one passed to `wrap`.
- `run_accepts_a_future_that_borrows_locals`: the future mutates a local `i32` through `&mut`; the mutation is visible after `run`.
- `raw_tokio_spawn_loses_the_scope`: inside `run`, `tokio::spawn(async { try_current() })` returns `None` (documents why `tenancy::spawn` exists).
- `central_without_a_driver_feature_still_sets_the_scope` (compiled only with no driver feature; skip if awkward and report).

Carrier unit tests in `carrier.rs` (plain `#[test]`, no Context):
- `carried_is_none_outside_a_context`.
- `enter_and_drop_outside_a_context_do_not_panic`.

Integration tests in `tests/context.rs` using `tests/common/mod.rs` (a `TestProvider` implementing `ServiceProvider::register` with `app.singleton(|_| async { Ok(Tenancy::new("sqlite", vec![Arc::new(ContextCarrier)])) })`, and `fn create() -> Application { Application::configure().for_testing(env!("CARGO_MANIFEST_DIR")).with_env("DB_CONNECTION", "sqlite").with_env("DATABASE_URL", "sqlite::memory:").with_providers(|p| { p.add(TestProvider); }).create() }`; tests are `#[laravel::test(app = common::create)] async fn name(app: Application)`):
- `free_run_resolves_the_runtime_from_the_container`: `tenancy::run(t, async { tenancy::current() })` works.
- `free_run_without_a_registered_runtime_is_a_config_error`: an application without `TestProvider` returns `Err(TenancyError::Config(_))`.
- `run_writes_the_tenant_ref_and_restores_it_afterwards`: `ContextCarrier::carried()` is `None`, then `Some(TenantRef{acme})` inside `run`, then `None`.
- `nested_run_restores_the_outer_carrier_value`: `Some(acme)`, nested `Some(globex)`, back to `Some(acme)`, then `None`.
- `central_clears_the_carrier_inside_and_restores_it`.
- `panic_inside_run_restores_the_carrier`: `laravel::task::spawn` a task that panics inside `tenancy::run`; the join error is a panic; afterwards `ContextCarrier::carried()` in the parent is `None` (the guard ran during unwinding).
- `unguarded_context_write_survives_a_panic`: negative control proving why the guard exists. A task that calls `laravel::context::add_hidden("k", "v")` then panics leaves `get_hidden::<String>("k") == Some("v")` in the parent (spike S3c). Assert it, with a comment.
- `cancelled_run_restores_the_carrier`: `tokio::time::timeout` drops a `run` that is sleeping; `carried()` is `None` afterwards.
- `early_layer_error_restores_the_carrier`: bootstrappers `[ContextCarrier, FailingBootstrapper]`; after `run` returns the error, `carried()` is `None`.
- `dropping_a_guard_outside_a_context_is_a_no_op`: obtain a `CarrierGuard` from `app.scope(async || ContextCarrier::enter(..))`, drop it in plain test code; no panic.
- `tenancy_spawn_reenters_the_callers_tenant`: inside `run(A)`, `tenancy::spawn(async { tenancy::current() })` returns A.
- `sibling_spawned_tasks_each_keep_their_own_tenant`: 24 tenants, each `run` spawns a child via `tenancy::spawn` that yields five times and then returns `current().id`; the 24 results equal the 24 inputs (contrast with spike S5h: 24 tasks under 1 tenant when the source was the shared context).
- `carrier_is_last_writer_wins_between_siblings`: two concurrent `run`s for A and B in sibling tasks; each task's `current()` stays its own, while `ContextCarrier::carried()` may be either (assert it is one of the two). Comment: this is why the carrier is never authoritative (ADR-0002, plan K1).
- `spawn_without_a_scope_has_no_tenant`: `tenancy::spawn(async { try_current() })` returns `None`.
- `central_sets_the_default_connection_name`: inside `tenancy::central`, `laravel::db::manager().default_connection_name()` is `"sqlite"`; inside `run` with only the carrier bootstrapper it is unchanged.
- `central_inside_run_restores_the_default_connection_after`.

## Acceptance (run these yourself; paste the output summary)
```
source ~/.cargo/env
cd /home/pukar777/projects/laravel-tenancy
make check
make test
make test-features
cargo build -p tenantkit --no-default-features
cargo doc -p tenantkit --no-deps --all-features   # no warnings
```
All exit 0. Run the new tests 20 times (`cargo nextest run -p tenantkit --all-features context --stress-count 20` or a loop) and report that none failed: flaky equals failing.

## Out of scope
The `Database` bootstrapper and the registry (M1-04), the repository, resolvers, middleware, the provider, commands, migrations, `tenancy::dispatch` and the job middleware (M2), any cache, storage or session scoping (M2+), the `Rls` bootstrapper (M3), the public conformance kit in `tenantkit-testing` (a later milestone), the testbed, `docs/` edits, git commits.

## Report
Files created and edited, commands run with results, the number of tests added and the stress-run result, every framework API used with `file:line` beyond those listed, any deviation from this brief or the plan, and the lifetimes you needed on `ScopedFuture` (so the reviewer can check `run` is sound for non-`'static` futures). State explicitly how a panic, an early return and a cancelled future were each tested.
