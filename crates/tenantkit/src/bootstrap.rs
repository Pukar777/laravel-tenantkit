//! The [`Bootstrapper`] trait: how a subsystem is scoped to the current tenant.
//!
//! A bootstrapper **wraps** the tenant's future instead of mutating global state and reverting
//! it later (ADR-0003). Because the scope is the future, it is undone on every exit path: normal
//! return, early `?`, panic and cancellation.
//!
//! # Rules for implementors
//!
//! 1. **Only task-locals and drop-guarded writes** are allowed in a bootstrapper. A task-local
//!    (for example `laravel::db::using_connection`) is restored by the runtime when the wrapped
//!    future finishes, panics or is dropped. Any other shared write (for example
//!    `laravel::context::add_hidden`) is **not** undone by a panic, so it must be restored by a
//!    guard whose `Drop` runs the revert, and the guard must live inside the returned future.
//! 2. **Sibling tasks share the framework context.** `laravel::task::spawn` runs the child inside
//!    the caller's own context, so concurrent tasks overwrite each other's context values. A
//!    context value written by a bootstrapper is therefore only a *mirror*: never authoritative
//!    and never read for authorisation, including by the job middleware. Jobs carry their
//!    `TenantRef` in their own job data (see the ADR-0002 amendment). The source of truth is the
//!    task-local of [`tenancy`](crate::tenancy) ([`current`](crate::tenancy::current)).
//!
//! # Contract of [`Bootstrapper::wrap`]
//!
//! * If the layer cannot be entered, the returned future resolves to `Err` and **never polls
//!   `inner`**.
//! * The returned future must await or drive `inner` to completion at most once, and on
//!   success return the result of `inner` unchanged. A layer that returns `Ok(())` without
//!   running `inner` makes [`Tenancy::run`](crate::Tenancy::run) fail closed with an error; it
//!   never runs the tenant's code without the layer and never returns a default value.
//! * Work done before polling `inner` happens when the returned future is first polled, not when
//!   `wrap` is called, so a future that is dropped before it starts has no effect.

use std::sync::Arc;

use crate::error::TenancyError;
use crate::tenant::Tenant;
use crate::util::BoxFuture;

/// The future a bootstrapper receives and returns: it resolves to `Ok(())` once the tenant's
/// code has run inside the layer (its output travels through a slot owned by
/// [`Tenancy::run`](crate::Tenancy::run)), or to the error that stopped the layer from being
/// entered.
///
/// The lifetime `'a` ties the future to the borrows it holds: the bootstrapper itself, the
/// tenant, and (for the innermost future) the caller's own future and output slot. It is not
/// `'static`, so tenant code may borrow local variables.
pub type ScopedFuture<'a> = BoxFuture<'a, Result<(), TenancyError>>;

/// A layer that scopes one subsystem to the current tenant. See the [module docs](self) for the
/// rules every implementation follows.
pub trait Bootstrapper: Send + Sync + 'static {
    /// A stable, human-readable name, used in logs and boot diagnostics.
    fn name(&self) -> &'static str;

    /// Runs `inner` with this subsystem scoped to `tenant`.
    ///
    /// If the layer cannot be entered, return an `Err` and never poll `inner`. Only task-locals
    /// and drop-guarded writes are allowed here.
    fn wrap<'a>(&'a self, tenant: &'a Arc<Tenant>, inner: ScopedFuture<'a>) -> ScopedFuture<'a>;
}
