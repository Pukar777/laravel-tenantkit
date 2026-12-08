# ADR-0002: Tenant context is a tenantkit task-local, carried into jobs by `laravel::context`

Status: **Accepted** (revised after the M0 spikes; see [spike-results S3, S5](../research/spike-results.md)). Date: 2026-12-08

## Context
PROJECT.md §6 forbids process-wide tenant state and requires cleanup on every path. Laravel Rust gives every request, command, job and listener a Tokio task-local `Context`.

The spikes found two facts that change the original draft:
- **Spawned tasks share their context with the caller.** `laravel::task::spawn` runs the child inside the caller's own `Context` (`laravel-rust-core/src/task.rs:204-212`). Sibling tasks that write `context::add` overwrite each other. In the spike, 1 of 32 tasks read back its own value (S3e), and 24 tasks ended up under 1 tenant (S5h).
- **Context writes survive a panic** (S3c).

Queued jobs do get the dispatcher's `add` and `add_hidden` values, in a fresh context (`queue/payload.rs:334-343`).

## Decision
- **The source of truth for the current tenant is a Tokio task-local owned by tenantkit**, set only by scoped calls:
  - `tenancy::run(tenant, fut)`: enters a tenant for the future's duration, nests, and restores on exit, including on panic or cancellation, because the scope is the future.
  - `tenancy::central(fut)`: the explicit, audited way to run central code.
  - `tenancy::current() -> Result<Arc<Tenant>, NoTenant>`: never returns a default.
  - `tenancy::spawn(fut)`: `laravel::task::spawn` plus re-entering the task-local with the caller's tenant.
- **`laravel::context` is used only as the carrier into queued jobs.** `run` writes a `TenantRef { id, strategy }` with `context::add_hidden`, guarded by a drop guard that restores the previous value. A job does **not** trust whatever happens to be in the shared context at dispatch time. `tenancy::dispatch` (or the job middleware, ADR-0007) writes the tenant explicitly from the task-local.
- There is no `initialize()`/`end()` pair. Request middleware does `tenancy::run(tenant, next.run(request))`.
- **Fail-closed:**
  - With no tenant in scope, tenant-only APIs return `NoTenant`.
  - No tenant connection is ever the default outside `run`.
  - Central code must use `central(..)`.

## Consequences
- PROJECT.md §9's illustrative `initialize()`/`clear()` API is replaced by `run`/`central`/`current`/`spawn`.
- Raw `tokio::spawn` loses the tenant, and framework helpers panic there. `laravel::task::spawn` keeps the framework context but **not** our task-local. Users must use `tenancy::spawn`. A debug-mode check reports tenant-only calls made with no scope.
- Open risk to test in M1: a dispatch made while sibling tasks mutate the shared context. This is mitigated by the explicit tenant write above.
