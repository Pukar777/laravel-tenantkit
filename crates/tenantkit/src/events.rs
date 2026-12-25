//! The lifecycle events, dispatched through the framework's event system
//! ([`laravel::event`]). Listen for them with `events.listen(..)` in `with_events` or in a
//! provider, or with `#[listener]`.
//!
//! # When a listener runs
//!
//! An event is dispatched after the central change it reports is committed. Inside your own
//! database transaction it waits for the outermost commit and is dropped on a rollback.
//! Listeners run in registration order, without a tenant scope you can rely on: enter one with
//! [`tenancy::run`](crate::tenancy::run).
//!
//! A listener's error is logged, scrubbed, and never fails the lifecycle call. It does stop the
//! later listeners of that event. A panic is not caught.
//!
//! **An event is delivered at most once.** A process that dies between the commit and the
//! dispatch loses it, and nothing replays it. Work that must happen belongs in the
//! [`TenantSeeder`](crate::TenantSeeder) or in a job you can run again.

use crate::domain::DomainName;
use crate::id::TenantId;
use crate::util::scrub;

/// A new tenant was registered (`pending`). A retry of the same tenant does not repeat it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct TenantCreated {
    /// The tenant.
    pub id: TenantId,
}

/// A tenant became `ready`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct TenantProvisioned {
    /// The tenant.
    pub id: TenantId,
}

/// A provisioning run failed and the tenant is `failed`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct TenantProvisioningFailed {
    /// The tenant.
    pub id: TenantId,
    /// The step that failed.
    pub step: crate::provision::ProvisioningStep,
    /// Why, scrubbed of credentials and SQL.
    pub error: String,
}

/// [`Lifecycle::suspend`](crate::Lifecycle::suspend) suspended a tenant.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct TenantSuspended {
    /// The tenant.
    pub id: TenantId,
}

/// [`Lifecycle::activate`](crate::Lifecycle::activate) made a suspended tenant `ready` again.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct TenantActivated {
    /// The tenant.
    pub id: TenantId,
}

/// A tenant's row became `deleted`, by [`Lifecycle::delete`](crate::Lifecycle::delete) or
/// [`Provisioning::destroy`](crate::Provisioning::destroy). It does not say the tenant's
/// database is gone, and a retried drop dispatches nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct TenantDeleted {
    /// The tenant.
    pub id: TenantId,
}

/// [`Provisioning`](crate::Provisioning) or [`Domains::add`](crate::Domains::add) (which
/// `tenants:domain add` runs) attached a domain to a tenant. A domain added through the
/// repository dispatches nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct DomainAdded {
    /// The tenant.
    pub id: TenantId,
    /// The domain.
    pub domain: DomainName,
}

/// [`Domains::remove`](crate::Domains::remove) (which `tenants:domain remove` runs) detached a
/// domain from a tenant. A domain removed through the repository dispatches nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct DomainRemoved {
    /// The tenant.
    pub id: TenantId,
    /// The domain.
    pub domain: DomainName,
}

/// Dispatches `event` once the current transaction commits, or now when there is none. Call it
/// only after the central write it reports succeeded. Nothing it does can fail the caller.
pub(crate) async fn emit<E: Send + Sync + 'static>(event: E) {
    let name = std::any::type_name::<E>();
    let registered = laravel::db::after_commit(move || async move {
        // The listener's error is handled here: passed on, it would fail a caller's commit and
        // stop the after-commit work registered after this one.
        if let Err(error) = laravel::event::dispatch(event).await {
            let cause = scrub(&format!("{error:#}"));
            tracing::error!(event = name, error = %cause, "a tenant event listener failed");
        }
        Ok(())
    })
    .await;
    if let Err(error) = registered {
        let cause = scrub(&format!("{error:#}"));
        tracing::error!(event = name, error = %cause, "a tenant event was not dispatched");
    }
}
