//! `tenants:suspend`, `tenants:activate` and `tenants:delete`.
//!
//! After a change each drops the cached tenant lookups once more
//! ([`TenantRepository::invalidate_lookups`]) and, unlike the write itself, says when that
//! failed: the change is saved, the command exits 1, and running it again drops them.

use laravel::console::{Console, clap};
use laravel::container::Inject;

use super::{FAILED, fail};
use crate::error::TenancyError;
use crate::gate::is_deleted;
use crate::id::TenantId;
use crate::lifecycle::{DeleteConfirmation, Lifecycle};
use crate::repository::TenantRepository;
use crate::util::scrub;

/// Suspend a `ready` tenant: it is refused everywhere until it is activated again.
#[derive(clap::Parser)]
#[command(name = "tenants:suspend")]
pub struct SuspendTenantCommand {
    /// The tenant to suspend.
    id: TenantId,
}

#[laravel::console::command]
impl SuspendTenantCommand {
    async fn handle(
        self,
        console: &mut Console,
        lifecycle: Inject<Lifecycle>,
        repository: Inject<dyn TenantRepository>,
    ) -> laravel::Result<u8> {
        match lifecycle.suspend(&self.id).await {
            Ok(()) => {
                console.success(format!("Tenant `{}` is suspended.", self.id));
                Ok(drop_lookups(console, &*repository).await)
            }
            Err(error) => report(console, &lifecycle, &*repository, &self.id, error).await,
        }
    }
}

/// Make a suspended tenant `ready` again.
#[derive(clap::Parser)]
#[command(name = "tenants:activate")]
pub struct ActivateTenantCommand {
    /// The tenant to activate.
    id: TenantId,
}

#[laravel::console::command]
impl ActivateTenantCommand {
    async fn handle(
        self,
        console: &mut Console,
        lifecycle: Inject<Lifecycle>,
        repository: Inject<dyn TenantRepository>,
    ) -> laravel::Result<u8> {
        let id = self.id;
        match lifecycle.activate(&id).await {
            Ok(()) => {
                console.success(format!("Tenant `{id}` is ready."));
                console.warn(format!(
                    "tenant migrations released while it was suspended were not applied: run \
                     tenants:migrate --tenant {id}"
                ));
                Ok(drop_lookups(console, &*repository).await)
            }
            Err(error) => report(console, &lifecycle, &*repository, &id, error).await,
        }
    }
}

/// Delete a tenant. The id is never used again. The database is kept unless `--drop-database`.
#[derive(clap::Parser)]
#[command(name = "tenants:delete")]
pub struct DeleteTenantCommand {
    /// The tenant to delete.
    id: TenantId,
    /// The exact tenant id again, to confirm.
    #[arg(long, value_name = "ID")]
    confirm: Option<String>,
    /// Drop the tenant's database too. Needs TENANCY_ALLOW_DESTRUCTIVE=true.
    #[arg(long)]
    drop_database: bool,
}

#[laravel::console::command]
impl DeleteTenantCommand {
    async fn handle(
        self,
        console: &mut Console,
        lifecycle: Inject<Lifecycle>,
        repository: Inject<dyn TenantRepository>,
    ) -> laravel::Result<u8> {
        let id = self.id;
        // Compared as typed. The given value is not echoed.
        if self.confirm.as_deref() != Some(id.as_str()) {
            console.error("pass --confirm=<id> with the exact tenant id; nothing was changed");
            return Ok(FAILED);
        }
        let mut confirm = DeleteConfirmation::for_tenant(&id);
        if self.drop_database {
            confirm = confirm.drop_database();
        }
        match lifecycle.delete(&id, confirm).await {
            Ok(()) => {
                let fate = match self.drop_database {
                    true => "is deleted and its database is removed.",
                    false => "is deleted. Its database was kept.",
                };
                console.success(format!("Tenant `{id}` {fate}"));
                Ok(drop_lookups(console, &*repository).await)
            }
            Err(error) if self.drop_database => {
                let found = repository.find(&id).await;
                if matches!(&found, Ok(Some(tenant)) if is_deleted(tenant)) {
                    // The row did change, so its cached lookups must go.
                    drop_lookups(console, &*repository).await;
                    report_failed_drop(console, &id, &error)
                } else {
                    report(console, &lifecycle, &*repository, &id, error).await
                }
            }
            Err(error) => report(console, &lifecycle, &*repository, &id, error).await,
        }
    }
}

/// Drops the cached tenant lookups after a saved change, and returns the exit status. Without
/// a lookup cache there is nothing to do.
async fn drop_lookups(console: &mut Console, repository: &dyn TenantRepository) -> u8 {
    let Err(error) = repository.invalidate_lookups().await else {
        return 0;
    };
    console.error(scrub(&error.to_string()));
    console.error(
        "the change was saved, but cached tenant lookups may serve the old state for at most \
         TENANCY_LOOKUP_CACHE_TTL seconds; when the cache works again, run this command again \
         to drop them",
    );
    FAILED
}

/// A lifecycle command's failure. `Conflict` gets its own text: these commands take no run
/// over, so the recovery that `tenants:provision` suggests is not the way out.
async fn report(
    console: &mut Console,
    lifecycle: &Lifecycle,
    repository: &dyn TenantRepository,
    id: &TenantId,
    error: TenancyError,
) -> laravel::Result<u8> {
    // The tenant is already where the command would put it: this may be the second run after a
    // failed invalidation, so drop the lookups again.
    let already = matches!(error, TenancyError::InvalidTransition { from, to } if from == to);
    if already && repository.fences_lookups() {
        let status = fail(console, error)?;
        if drop_lookups(console, repository).await == 0 {
            console.error("cached lookups were dropped");
        }
        return Ok(status);
    }
    if !matches!(error, TenancyError::Conflict) {
        return fail(console, error);
    }
    console.error(error.to_string());
    console.error(match lifecycle.run_owns(id).await {
        true => format!(
            "a provisioning run owns tenant `{id}`; wait for it to finish, check `tenants:list` \
             and run this again (see limits-and-operations.md, \"Provisioning\")"
        ),
        false => {
            format!("tenant `{id}` changed meanwhile; check `tenants:list` and run this again")
        }
    });
    Ok(FAILED)
}

/// A drop that failed after the row became `deleted`. Another run may have dropped the database
/// meanwhile, so say only what this one did, and how to finish.
fn report_failed_drop(
    console: &mut Console,
    id: &TenantId,
    error: &TenancyError,
) -> laravel::Result<u8> {
    console.error(scrub(&error.to_string()));
    console.error(format!(
        "Tenant `{id}` is deleted, and this run did not drop its database; running \
         tenants:delete {id} --confirm={id} --drop-database again is safe"
    ));
    Ok(FAILED)
}
