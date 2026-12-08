# ADR-0003: Bootstrappers wrap futures instead of bootstrap/revert

Status: **Accepted** (revised after the M0 spikes; see [spike-results S1, S3](../research/spike-results.md)). Date: 2026-12-08

## Context
stancl/tenancy's bootstrappers mutate global state in `bootstrap()` and undo it in `revert()`. In async Rust, a revert that is skipped by a panic, a cancelled future or an early `?` is a cross-tenant leak.

The spikes confirmed that `db::using_connection(name, fut)` is a task-local that is restored on panic and on an early return (S3c), so it is a safe wrapper. They also showed that `laravel::context::add*` writes are **not** undone by a panic.

## Decision
The extension unit is a bootstrapper that wraps the tenant's future:

```rust
// Final M1 signature (amended 2026-12-08, see docs/plan/tasks/M1-plan.md R2).
pub type ScopedFuture<'a> = BoxFuture<'a, Result<(), TenancyError>>;
pub trait Bootstrapper: Send + Sync + 'static {
    fn name(&self) -> &'static str;
    /// Run `inner` with this subsystem scoped to `tenant`. If the layer cannot be
    /// entered it returns Err and never polls `inner`.
    fn wrap<'a>(&'a self, tenant: &'a Arc<Tenant>, inner: ScopedFuture<'a>) -> ScopedFuture<'a>;
}
```

- `tenancy::run` sets the tenantkit task-local ([ADR-0002](0002-tenant-context-via-laravel-context.md)) outermost, then nests every bootstrapper's `wrap` around the user's future (first registered = outermost). The user's output travels through a slot owned by `run`.
- **Amendment (M1):** the earlier sketch had a separate `prepare` plus a generic `scope<T>`. Both were dropped: a generic method is not dyn-compatible, and a prepare/scope split lets the connection registry evict a pool between the two calls. Preparing now happens inside `wrap`, in the same critical section that takes the in-flight lease.
- Built-in bootstrappers:
  - **Database**: `using_connection(tenant:<id>)`.
  - **Rls**: `db::transaction` plus `set_config(.., true)`; see [ADR-0004](0004-shared-database-enforcement.md).
  - **Context carrier**: `add_hidden(TenantRef)`, **with a drop guard** that restores the previous value, because context writes are not task-local and survive panics.
  - The cache, storage and session pieces read the task-local and don't wrap anything ([ADR-0007](0007-infrastructure-isolation.md)).
- Apps can register their own bootstrappers. Any bootstrapper that writes shared state must use a drop guard, and the bootstrapper test kit checks this with a panic test.

## Consequences
- Rule: **only task-locals and drop-guarded writes** are allowed in bootstrappers. Process-wide config cannot be bootstrapped, by design.
