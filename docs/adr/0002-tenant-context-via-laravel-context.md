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

### Amendment (M1-02 review, 2026-12-08): the context carrier is never trusted
The M1-02 Opus review proved the risk above is real and cannot be closed in laravel-rust 0.2:
- `task::spawn` siblings share one context, and guards that restore "the value seen on entry" leave a **stale tenant** after non-LIFO exits (a multi-thread stress run read the wrong tenant 3,922 times in 4,000 reads inside `run`).
- Context values have no atomic read-modify-write; concurrent `get_hidden`/`add_hidden` cycles **lose updates** (377 of 2,000 entries survived).
- Every queue dispatch path snapshots the whole context, and there is no dispatch-time hook, so no carrier design can make a plain `dispatch` fail-closed.

Decisions:
1. **Tenant jobs carry their `TenantRef` in the job's own data**, built with a fail-closed constructor (`TenantRef::current()` returns `NoTenant` outside a tenant scope). The job middleware gets it through `Job::middleware(&self)` and **never** reads `CARRIER_KEY` for authorisation.
2. The context carrier stays internal (`carried()` is crate-private). In M2 it is replaced by a **derived carrier**: per-context state held outside the context values (via `laravel::once`), one entry per registered scope, and the context key is written only when every entry agrees on one tenant; otherwise it is absent. It is best effort, only for framework-generated queued work (queued listeners, notifications, mail), and its residual hole (unscoped code running beside exactly one tenant scope) is documented and tested.
3. Upstream request: a dispatch-time hook or global job middleware that runs in the dispatching task.

