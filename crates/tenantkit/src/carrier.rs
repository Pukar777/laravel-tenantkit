//! The context carrier: a bootstrapper that mirrors the entered tenant into `laravel::context`.
//!
//! # The carried value is never trustworthy
//!
//! `laravel::context` values are **not** task-local: a task spawned with `laravel::task::spawn`
//! shares the caller's context by reference, a value written there survives a panic, and every
//! `get_hidden`/`add_hidden` pair is a read-modify-write cycle that concurrent tasks interleave.
//! Under real multi-thread load most reads inside a `run` returned the wrong tenant.
//!
//! * The carrier is therefore only a **mirror**. The source of truth for the current tenant is
//!   the task-local behind [`tenancy::current`](crate::tenancy::current).
//! * **The carried value must never be used for authorisation or to pick a tenant**, not by
//!   application code and not by the future job middleware. Queued jobs carry their own
//!   `TenantRef` in the job data (planned for M2, which also replaces this carrier with a
//!   derived design). See the "Amendment (M1-02 review)" of `docs/adr/0002`.
//! * Restoration is correct **only for LIFO exits**. Each guard restores the value it saw when
//!   it was entered. Sibling tasks that share a context, and the branches of a `join!`, exit in
//!   any order and can leave a stale or wrong value behind, even after every run has finished.
//!
//! Every write is protected by a guard (`CarrierGuard`, crate-private) whose `Drop` restores the
//! previous value, so a panic, an early error and a cancelled future all leave a LIFO-nested
//! context as it was. The framework's context helpers panic outside an application context;
//! every call in this module is guarded by `Context::current().is_some()`, so the carrier is a
//! harmless no-op there.

use std::sync::Arc;

use laravel::context::Context;

use crate::bootstrap::{Bootstrapper, ScopedFuture};
use crate::tenant::{Tenant, TenantRef};

/// The hidden-context key under which the current [`TenantRef`] is carried.
pub const CARRIER_KEY: &str = "tenantkit.tenant";

fn in_context() -> bool {
    Context::current().is_some()
}

/// Bootstrapper that mirrors the entered tenant's [`TenantRef`] into the hidden context (under
/// [`CARRIER_KEY`]) for the duration of the tenant's future, restoring the previous value when
/// the future finishes, panics or is dropped.
///
/// **The mirrored value is never authoritative and must never be used for authorisation.**
/// Restoration is correct only when scopes exit in LIFO order; sibling tasks that share a context
/// and `join!` branches can leave a stale or wrong value. Use [`tenancy::current`] to learn the
/// tenant. See the [module docs](self) and the "Amendment (M1-02 review)" of `docs/adr/0002`.
///
/// [`tenancy::current`]: crate::tenancy::current
#[derive(Clone, Copy, Debug, Default)]
pub struct ContextCarrier;

impl ContextCarrier {
    /// The tenant reference currently carried by the context, or `None` when nothing is carried
    /// or when called outside a `laravel` context.
    #[must_use]
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn carried() -> Option<TenantRef> {
        if !in_context() {
            return None;
        }
        laravel::context::get_hidden::<TenantRef>(CARRIER_KEY)
    }

    /// Carries `tenant` until the returned guard is dropped, which restores the previous value.
    ///
    /// Outside a `laravel` context this does nothing and returns an inactive guard.
    #[must_use = "the carried value is restored when the guard is dropped"]
    pub(crate) fn enter(tenant: &TenantRef) -> CarrierGuard {
        if !in_context() {
            return CarrierGuard::inactive();
        }
        let previous = laravel::context::get_hidden::<TenantRef>(CARRIER_KEY);
        laravel::context::add_hidden(CARRIER_KEY, tenant);
        CarrierGuard {
            previous,
            active: true,
        }
    }

    /// Clears the mirror until the returned guard is dropped, which restores the previous value
    /// (LIFO exits only). Used by [`Tenancy::central`](crate::Tenancy::central); never relied on
    /// for job tenancy.
    ///
    /// Outside a `laravel` context this does nothing and returns an inactive guard.
    #[must_use = "the carried value is restored when the guard is dropped"]
    pub(crate) fn clear() -> CarrierGuard {
        if !in_context() {
            return CarrierGuard::inactive();
        }
        let previous = laravel::context::get_hidden::<TenantRef>(CARRIER_KEY);
        laravel::context::forget_hidden(CARRIER_KEY);
        CarrierGuard {
            previous,
            active: true,
        }
    }
}

impl Bootstrapper for ContextCarrier {
    fn name(&self) -> &'static str {
        "context-carrier"
    }

    fn wrap<'a>(&'a self, tenant: &'a Arc<Tenant>, inner: ScopedFuture<'a>) -> ScopedFuture<'a> {
        Box::pin(async move {
            // The guard lives inside the future, so a panic, an early error or a cancellation
            // drops it and restores the previous value.
            let _guard = Self::enter(&TenantRef::from(tenant.as_ref()));
            inner.await
        })
    }
}

/// Restores the previously carried tenant reference when dropped.
///
/// The guard restores into **whichever context is current at drop time**, not the one it was
/// created in; moved to another context it would write there. The restore is correct only for
/// LIFO exits (see the module docs). Dropping a guard outside a `laravel` context is a no-op and
/// never panics.
#[derive(Debug)]
#[must_use = "the carried value is restored when the guard is dropped"]
pub(crate) struct CarrierGuard {
    previous: Option<TenantRef>,
    active: bool,
}

impl CarrierGuard {
    fn inactive() -> Self {
        Self {
            previous: None,
            active: false,
        }
    }
}

impl Drop for CarrierGuard {
    fn drop(&mut self) {
        if !self.active || !in_context() {
            return;
        }
        match self.previous.take() {
            Some(previous) => laravel::context::add_hidden(CARRIER_KEY, &previous),
            None => laravel::context::forget_hidden(CARRIER_KEY),
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]
    use super::ContextCarrier;
    use crate::id::TenantId;
    use crate::status::Strategy;
    use crate::tenant::TenantRef;

    fn acme() -> TenantRef {
        TenantRef {
            id: TenantId::parse("acme").unwrap(),
            strategy: Strategy::Database,
        }
    }

    #[test]
    fn carried_is_none_outside_a_context() {
        assert_eq!(ContextCarrier::carried(), None);
    }

    #[test]
    fn enter_and_drop_outside_a_context_do_not_panic() {
        let entered = ContextCarrier::enter(&acme());
        drop(entered);
        let cleared = ContextCarrier::clear();
        drop(cleared);
        assert_eq!(ContextCarrier::carried(), None);
    }
}
