//! `tenants:domain`.

use laravel::console::{Console, clap};
use laravel::container::Inject;

use super::{drop_lookups, fail};
use crate::domain::DomainName;
use crate::domains::Domains;
use crate::error::TenancyError;
use crate::id::TenantId;
use crate::repository::TenantRepository;
use crate::resolve::HostPolicy;
use crate::util::scrub;

#[derive(Debug, Clone, Copy, clap::ValueEnum)]
enum DomainAction {
    Add,
    Remove,
}

/// Add a custom domain to a tenant, or remove one.
///
/// Ownership is NOT verified. Before you add a domain, verify that the tenant controls it (for
/// example with a DNS TXT record), or the tenant can claim a name that points at your
/// application and belongs to somebody else. When you remove one, remove its DNS records too, or
/// another tenant can claim the dangling name. The domains of a deleted tenant stay reserved.
#[derive(clap::Parser)]
#[command(name = "tenants:domain")]
pub struct DomainCommand {
    /// `add` or `remove`.
    #[arg(value_enum)]
    action: DomainAction,
    /// The tenant's id.
    id: TenantId,
    /// The domain: a bare host name, without scheme or port.
    domain: DomainName,
}

#[laravel::console::command]
impl DomainCommand {
    async fn handle(
        self,
        console: &mut Console,
        domains: Inject<Domains>,
        hosts: Inject<HostPolicy>,
        repository: Inject<dyn TenantRepository>,
    ) -> laravel::Result<u8> {
        let Self { action, id, domain } = self;
        let outcome = match action {
            DomainAction::Add => domains.add(&id, &domain).await,
            DomainAction::Remove => domains.remove(&id, &domain).await,
        };
        if let Err(error) = outcome {
            let done = already_done(&*repository, action, &id, &domain, &error).await;
            return refuse(console, &*repository, done, error).await;
        }
        match action {
            DomainAction::Add => {
                console.success(format!("Domain `{domain}` now belongs to tenant `{id}`."));
            }
            DomainAction::Remove => {
                report_removed(console, &hosts, &*repository, &id, &domain).await
            }
        }
        Ok(drop_lookups(console, &*repository).await)
    }
}

/// Whether the registry is already where the command would put it: this may be the second run
/// after a failed invalidation.
async fn already_done(
    repository: &dyn TenantRepository,
    action: DomainAction,
    id: &TenantId,
    domain: &DomainName,
    error: &TenancyError,
) -> bool {
    match (action, error) {
        (DomainAction::Remove, TenancyError::DomainNotOwned) => true,
        (DomainAction::Add, TenancyError::DomainTaken) => repository
            .domains_of(id)
            .await
            .is_ok_and(|owned| owned.contains(domain)),
        _ => false,
    }
}

async fn refuse(
    console: &mut Console,
    repository: &dyn TenantRepository,
    already_done: bool,
    error: TenancyError,
) -> laravel::Result<u8> {
    let status = fail(console, error)?;
    if already_done && repository.fences_lookups() && drop_lookups(console, repository).await == 0 {
        console.error("cached lookups were dropped");
    }
    Ok(status)
}

/// What a removal leaves behind.
async fn report_removed(
    console: &mut Console,
    hosts: &HostPolicy,
    repository: &dyn TenantRepository,
    id: &TenantId,
    domain: &DomainName,
) {
    console.success(format!(
        "Domain `{domain}` no longer belongs to tenant `{id}`."
    ));
    if hosts.is_subdomain_of_central(domain) {
        console.warn(format!(
            "`{domain}` is under a central domain: removing its row does not stop subdomain \
             access; to stop serving a tenant, suspend or delete it"
        ));
    }
    match repository.domains_of(id).await {
        Ok(left) if left.is_empty() => {
            console.warn(format!("tenant `{id}` has no registered domain left"));
        }
        Ok(_) => {}
        // The removal is saved; only the listing failed.
        Err(error) => console.warn(format!(
            "the remaining domains could not be listed: {}",
            scrub(&error.to_string())
        )),
    }
}
