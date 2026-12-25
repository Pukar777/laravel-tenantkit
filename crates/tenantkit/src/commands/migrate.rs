//! `tenants:migrate`.

use std::sync::Arc;

use laravel::console::{Console, clap};
use laravel::container::Inject;

use super::{FAILED, count};
use crate::error::TenancyError;
use crate::gate::{SuspendedStatus, gate};
use crate::id::TenantId;
use crate::migrate::TenantMigrator;
use crate::repository::TenantRepository;
use crate::tenant::Tenant;

/// Run the pending tenant migrations on one tenant or on every ready tenant, one at a time.
///
/// Without `--tenant`, the run stops at the first tenant that fails and exits with status 1.
/// Tenants that are not ready are skipped, a suspended one with a line saying so. Each tenant is
/// read again and gated just before its migration.
#[derive(clap::Parser)]
#[command(name = "tenants:migrate")]
pub struct MigrateTenantsCommand {
    /// Migrate only this tenant, which must be ready.
    #[arg(long, value_name = "ID")]
    tenant: Option<TenantId>,
}

#[laravel::console::command]
impl MigrateTenantsCommand {
    async fn handle(
        self,
        console: &mut Console,
        repository: Inject<dyn TenantRepository>,
        migrator: Inject<TenantMigrator>,
    ) -> laravel::Result<u8> {
        match self.tenant {
            Some(id) => migrate_one(console, &*repository, &migrator, &id).await,
            None => migrate_all(console, &*repository, &migrator).await,
        }
    }
}

/// Reads the tenant now and passes it through the status gate. `None` for an unknown tenant.
async fn read_and_gate(
    repository: &dyn TenantRepository,
    id: &TenantId,
) -> Result<Option<(Tenant, Result<(), TenancyError>)>, TenancyError> {
    Ok(repository.find(id).await?.map(|tenant| {
        // Which refusal a suspended tenant gets does not matter to a console.
        let verdict = gate(&tenant, SuspendedStatus::default());
        (tenant, verdict)
    }))
}

async fn migrate_one(
    console: &mut Console,
    repository: &dyn TenantRepository,
    migrator: &TenantMigrator,
    id: &TenantId,
) -> laravel::Result<u8> {
    let tenant = match read_and_gate(repository, id).await? {
        Some((tenant, Ok(()))) => tenant,
        Some((tenant, Err(_))) => {
            console.error(format!(
                "tenant `{id}` is `{}`, not ready; only ready tenants are migrated",
                tenant.status
            ));
            return Ok(FAILED);
        }
        None => {
            console.error(format!("tenant `{id}` was not found"));
            return Ok(FAILED);
        }
    };
    match run(migrator, tenant).await {
        Ok(ran) => {
            console.success(format!("Tenant `{id}` migrated ({}).", ran_text(ran)));
            Ok(0)
        }
        Err(error) => Ok(report_failure(console, id, &error)),
    }
}

/// How far a run over every tenant got.
#[derive(Default)]
struct Progress {
    migrated: usize,
    ran: usize,
}

async fn migrate_all(
    console: &mut Console,
    repository: &dyn TenantRepository,
    migrator: &TenantMigrator,
) -> laravel::Result<u8> {
    let listed = repository.all().await?;
    let mut progress = Progress::default();
    for (position, listed_tenant) in listed.iter().enumerate() {
        let id = &listed_tenant.id;
        let tenant = match read_and_gate(repository, id).await? {
            Some((tenant, Ok(()))) => tenant,
            Some((_, Err(TenancyError::TenantSuspended))) => {
                console.line(format!("{id}: skipped (suspended)"));
                continue;
            }
            _ => continue,
        };
        match run(migrator, tenant).await {
            Ok(ran) => {
                console.line(format!("{id}: {}", ran_text(ran)));
                progress.migrated += 1;
                progress.ran += ran;
            }
            Err(error) => {
                report_failure(console, id, &error);
                let left = would_migrate(&listed[position..]);
                console.error(format!(
                    "Stopped after {} of {}.",
                    count(progress.migrated, "tenant"),
                    count(progress.migrated + left, "tenant")
                ));
                return Ok(FAILED);
            }
        }
    }
    report_total(console, &progress);
    Ok(0)
}

/// How many of `listed` were ready when they were listed.
fn would_migrate(listed: &[Tenant]) -> usize {
    listed
        .iter()
        .filter(|tenant| gate(tenant, SuspendedStatus::default()).is_ok())
        .count()
}

fn report_total(console: &mut Console, progress: &Progress) {
    if progress.migrated == 0 {
        console.line("No ready tenants.");
        return;
    }
    console.success(format!(
        "Migrated {} ({}).",
        count(progress.migrated, "tenant"),
        ran_text(progress.ran)
    ));
}

async fn run(migrator: &TenantMigrator, tenant: Tenant) -> Result<usize, crate::TenancyError> {
    migrator.migrate(&Arc::new(tenant)).await
}

fn ran_text(ran: usize) -> String {
    format!("{} ran", count(ran, "migration"))
}

/// Logs the failure and prints one line; returns the exit status.
fn report_failure(console: &mut Console, id: &TenantId, error: &crate::TenancyError) -> u8 {
    tracing::error!(tenant = %id, error = %error, "tenant migration failed");
    console.error(format!("Tenant `{id}`: {error}"));
    FAILED
}
