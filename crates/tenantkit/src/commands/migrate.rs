//! `tenants:migrate`.

use std::sync::Arc;

use laravel::console::{Console, clap};
use laravel::container::Inject;

use super::{FAILED, count};
use crate::id::TenantId;
use crate::migrate::TenantMigrator;
use crate::repository::TenantRepository;
use crate::tenant::Tenant;

/// Run the pending tenant migrations on one tenant or on every ready tenant, one at a time.
///
/// Without `--tenant`, the run stops at the first tenant that fails and exits with status 1.
/// Tenants that are not ready are skipped.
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

async fn migrate_one(
    console: &mut Console,
    repository: &dyn TenantRepository,
    migrator: &TenantMigrator,
    id: &TenantId,
) -> laravel::Result<u8> {
    let Some(tenant) = repository.find(id).await? else {
        console.error(format!("tenant `{id}` was not found"));
        return Ok(FAILED);
    };
    if !tenant.status.is_ready() {
        console.error(format!(
            "tenant `{id}` is `{}`, not ready; only ready tenants are migrated",
            tenant.status
        ));
        return Ok(FAILED);
    }
    match run(migrator, tenant).await {
        Ok(ran) => {
            console.success(format!("Tenant `{id}` migrated ({}).", ran_text(ran)));
            Ok(0)
        }
        Err(error) => Ok(report_failure(console, id, &error)),
    }
}

async fn migrate_all(
    console: &mut Console,
    repository: &dyn TenantRepository,
    migrator: &TenantMigrator,
) -> laravel::Result<u8> {
    let ready: Vec<Tenant> = repository
        .all()
        .await?
        .into_iter()
        .filter(|tenant| tenant.status.is_ready())
        .collect();
    if ready.is_empty() {
        console.line("No ready tenants.");
        return Ok(0);
    }
    let total = ready.len();
    let mut ran_in_total = 0;
    for (done, tenant) in ready.into_iter().enumerate() {
        let id = tenant.id.clone();
        match run(migrator, tenant).await {
            Ok(ran) => {
                console.line(format!("{id}: {}", ran_text(ran)));
                ran_in_total += ran;
            }
            Err(error) => {
                report_failure(console, &id, &error);
                console.error(format!(
                    "Stopped after {} of {}.",
                    count(done, "tenant"),
                    count(total, "tenant")
                ));
                return Ok(FAILED);
            }
        }
    }
    console.success(format!(
        "Migrated {} ({}).",
        count(total, "tenant"),
        ran_text(ran_in_total)
    ));
    Ok(0)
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
