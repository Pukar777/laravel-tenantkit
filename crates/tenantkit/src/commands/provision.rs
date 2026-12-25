//! `tenants:provision`.

use laravel::console::{Console, clap};
use laravel::container::Inject;

use super::{FAILED, fail};
use crate::id::TenantId;
use crate::provision::Provisioning;
use crate::repository::TenantRepository;
use crate::status::TenantStatus;
use crate::util::scrub;

/// Continue provisioning a tenant that stopped: after a failed step or a crash.
///
/// Give a tenant id, or `--retry-failed` for every `failed` tenant. A `failed` or `pending`
/// tenant is resumed from the step it stopped at. A tenant in `provisioning` may still have a
/// run that is alive, so it is refused unless `--force` is given. A database that is not proven
/// to be the tenant's is never reused.
#[derive(clap::Parser)]
#[command(name = "tenants:provision")]
pub struct ProvisionTenantCommand {
    /// The tenant to resume.
    #[arg(
        required_unless_present = "retry_failed",
        conflicts_with = "retry_failed"
    )]
    id: Option<TenantId>,
    /// Resume every `failed` tenant, one at a time. Other tenants are not touched.
    #[arg(long)]
    retry_failed: bool,
    /// Take over a tenant in `provisioning`. Use it only when its run is dead.
    #[arg(long, conflicts_with = "retry_failed")]
    force: bool,
}

#[laravel::console::command]
impl ProvisionTenantCommand {
    async fn handle(
        self,
        console: &mut Console,
        provisioning: Inject<Provisioning>,
        repository: Inject<dyn TenantRepository>,
    ) -> laravel::Result<u8> {
        match self.id {
            Some(id) => resume_one(console, &*repository, &provisioning, &id, self.force).await,
            None => retry_failed(console, &*repository, &provisioning).await,
        }
    }
}

async fn resume_one(
    console: &mut Console,
    repository: &dyn TenantRepository,
    provisioning: &Provisioning,
    id: &TenantId,
    force: bool,
) -> laravel::Result<u8> {
    // Read once: a take-over names the attempts this decision was made on.
    let Some(state) = repository.provisioning_state(id).await? else {
        console.error(format!("tenant `{id}` was not found"));
        return Ok(FAILED);
    };
    // Only `--force` on a tenant seen in `provisioning` takes over. Every other case uses
    // `resume`, which refuses a tenant that a run has claimed just now.
    let outcome = match state.status {
        TenantStatus::Ready => {
            console.success(format!("Tenant `{id}` is already ready."));
            return Ok(0);
        }
        TenantStatus::Provisioning if !force => {
            console.error(format!(
                "tenant `{id}` is `provisioning`: a run may still be active. Run again with \
                 --force only when you are sure it is dead."
            ));
            return Ok(FAILED);
        }
        TenantStatus::Provisioning => {
            console.warn(format!(
                "taking over tenant `{id}` after attempt {}: a run that is still alive is superseded",
                state.attempts
            ));
            provisioning.take_over(id, state.attempts).await
        }
        _ => provisioning.resume(id).await,
    };
    match outcome {
        Ok(_) => {
            console.success(format!("Tenant `{id}` is ready."));
            Ok(0)
        }
        Err(error) => fail(console, error),
    }
}

/// Every `failed` tenant in id order; a failure is reported and the run goes on.
async fn retry_failed(
    console: &mut Console,
    repository: &dyn TenantRepository,
    provisioning: &Provisioning,
) -> laravel::Result<u8> {
    let failed: Vec<TenantId> = repository
        .all()
        .await?
        .into_iter()
        .filter(|tenant| tenant.status == TenantStatus::Failed)
        .map(|tenant| tenant.id)
        .collect();
    if failed.is_empty() {
        console.line("No failed tenants.");
        return Ok(0);
    }
    let mut status = 0;
    for id in failed {
        match provisioning.resume_failed(&id).await {
            Ok(_) => console.line(format!("{id}: ready")),
            Err(error) => {
                console.error(format!("Tenant `{id}`: {}", scrub(&error.to_string())));
                status = FAILED;
            }
        }
    }
    Ok(status)
}
