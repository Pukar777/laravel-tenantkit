//! `tenants:list`.

use laravel::console::{Console, clap};
use laravel::container::Inject;

use crate::repository::TenantRepository;

/// List the tenants with their status, strategy, domains and creation time.
#[derive(clap::Parser)]
#[command(name = "tenants:list")]
pub struct ListTenantsCommand;

#[laravel::console::command]
impl ListTenantsCommand {
    async fn handle(
        self,
        console: &mut Console,
        repository: Inject<dyn TenantRepository>,
    ) -> laravel::Result<()> {
        let tenants = repository.all().await?;
        if tenants.is_empty() {
            console.line("No tenants.");
            return Ok(());
        }
        let mut rows = Vec::with_capacity(tenants.len());
        for tenant in &tenants {
            let domains = repository.domains_of(&tenant.id).await?;
            let domains: Vec<&str> = domains.iter().map(|domain| domain.as_str()).collect();
            rows.push([
                tenant.id.to_string(),
                tenant.status.to_string(),
                tenant.strategy.to_string(),
                domains.join(", "),
                tenant.created_at.strftime("%Y-%m-%d %H:%M:%S").to_string(),
            ]);
        }
        console.table(["ID", "STATUS", "STRATEGY", "DOMAINS", "CREATED"], rows);
        Ok(())
    }
}
