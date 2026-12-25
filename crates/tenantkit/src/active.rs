//! `run_active`: [`tenancy::run`] behind the status gate, for jobs, scheduled tasks and
//! commands.

use std::future::Future;
use std::sync::Arc;

use crate::error::TenancyError;
use crate::gate::gate;
use crate::id::TenantId;
use crate::repository::TenantRepository;
use crate::tenancy::{self, Tenancy};

impl Tenancy {
    /// [`tenancy::run_active`] over an explicit runtime and repository.
    ///
    /// # Errors
    ///
    /// Those of [`tenancy::run_active`], except the container ones.
    pub async fn run_active<F>(
        &self,
        repo: &dyn TenantRepository,
        tenant: &(impl AsRef<TenantId> + Sync + ?Sized),
        fut: F,
    ) -> Result<F::Output, TenancyError>
    where
        F: Future + Send,
        F::Output: Send,
    {
        let id = tenant.as_ref();
        refuse_switching(id)?;
        // Always read again: the caller's record can be older than a suspension.
        let found = repo.find(id).await?.ok_or(TenancyError::TenantNotFound)?;
        gate(&found, self.suspended)?;
        self.run(Arc::new(found), fut).await
    }
}

/// Inside one tenant's scope, another tenant is not entered by accident.
fn refuse_switching(id: &TenantId) -> Result<(), TenancyError> {
    match tenancy::try_current() {
        Some(current) if current.id != *id => Err(TenancyError::Unsupported(
            "run_active does not switch from one tenant to another; wrap it in tenancy::central to switch on purpose".to_owned(),
        )),
        _ => Ok(()),
    }
}

/// Runs `fut` as `tenant`, **only when that tenant is `ready` now**: the way a queued job, a
/// scheduled task or a command enters a tenant.
///
/// Only the id of `tenant` is used. The row is read again from the central database on every
/// call, whatever status the caller's record holds, also inside that tenant's own scope. A
/// refused `fut` is never polled.
///
/// Inside another tenant's scope it refuses to switch. Wrap the call in
/// [`tenancy::central`] to switch on purpose. [`tenancy::run`] stays unchecked, for
/// provisioning and migrations.
///
/// # What it does not do
///
/// It gates the **start** of the work. A tenant suspended or deleted after the read is not
/// noticed by this run. Suspension does not stop a running request, job or task, a task it
/// spawned, an open transaction or stream, or a connection already checked out. It does not
/// reach callers of [`tenancy::run`] or
/// [`TenantMigrator::migrate`](crate::TenantMigrator::migrate), or the pools of other
/// processes.
///
/// # In a queued job
///
/// Store a [`TenantRef`](crate::TenantRef) in the job and call this in `handle`:
///
/// ```
/// use laravel::queue::{Queueable, job};
/// use tenantkit::{TenantRef, tenancy};
///
/// #[derive(Queueable)]
/// struct SendInvoices {
///     tenant: TenantRef,
/// }
///
/// #[job]
/// impl SendInvoices {
///     async fn handle(self) -> laravel::Result<()> {
///         tenancy::run_active(&self.tenant, async {
///             // Queries here reach the tenant's database.
///             Ok::<_, laravel::Error>(())
///         })
///         .await??;
///         Ok(())
///     }
/// }
/// ```
///
/// A refusal is the job's error. A job runs once by default; with more tries, each attempt is
/// gated again. A job that has no reason to retry ends itself with `Attempt::fail`.
///
/// # In a scheduled task
///
/// `schedule.call(..)` runs in the scheduler's process, so loop over the tenants and skip the
/// refused ones:
///
/// ```
/// use laravel::container::Inject;
/// use tenantkit::{TenancyError, TenantRepository, tenancy};
///
/// async fn report(tenants: Inject<dyn TenantRepository>) -> laravel::Result<()> {
///     for tenant in tenants.all().await? {
///         match tenancy::run_active(&tenant, async { /* the tenant's work */ }).await {
///             Ok(())
///             | Err(TenancyError::TenantSuspended)
///             | Err(TenancyError::TenantUnavailable { .. })
///             | Err(TenancyError::TenantNotFound) => {}
///             Err(error) => return Err(error.into()),
///         }
///     }
///     Ok(())
/// }
/// ```
///
/// `schedule.command(..)` starts a new process, so the command itself must use `run_active`.
///
/// # Errors
///
/// [`TenancyError::TenantNotFound`] for an unknown or `deleted` tenant;
/// [`TenancyError::TenantSuspended`] for a `suspended` one
/// ([`TenancyError::TenantUnavailable`] with `TENANCY_SUSPENDED_STATUS=503`);
/// [`TenancyError::TenantUnavailable`] for a `pending`, `provisioning` or `failed` one;
/// [`TenancyError::Unsupported`] inside another tenant's scope;
/// [`TenancyError::Config`] when the tenancy services are not registered; the errors of the
/// lookup; and those of [`tenancy::run`].
///
/// # Panics
///
/// Panics outside an application context, like the container it reads the services from.
pub async fn run_active<F>(
    tenant: &(impl AsRef<TenantId> + Sync + ?Sized),
    fut: F,
) -> Result<F::Output, TenancyError>
where
    F: Future + Send,
    F::Output: Send,
{
    let runtime = tenancy::runtime().await?;
    let repo = laravel::container::resolve::<dyn TenantRepository>()
        .await
        .map_err(|error| {
            tracing::error!(error = %crate::util::scrub(&format!("{error:#}")), "no tenant repository");
            TenancyError::Config(
                "the tenant repository is not registered; add TenancyServiceProvider".to_owned(),
            )
        })?;
    runtime.run_active(&*repo, tenant, fut).await
}
