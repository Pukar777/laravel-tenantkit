//! `tenants:create`.

use laravel::config::Section;
use laravel::console::{Console, clap};
use laravel::container::Inject;

use super::{FAILED, fail};
use crate::config::TenancyConfig;
use crate::domain::DomainName;
use crate::domains::SHARED_HOST_REASON;
use crate::error::TenancyError;
use crate::id::TenantId;
use crate::provision::{CreateTenant, Provisioning};

/// Create a tenant: register it, create its database, run its migrations and make it ready.
///
/// The success line names the tenant and its status only; it does not say how many migrations
/// ran (`tenants:migrate` does). Run it again for a tenant left `failed` or `pending` to resume
/// it, or use `tenants:provision`. Only an id that is new, `pending` or `failed` is accepted: a `ready`, `suspended` or
/// `deleted` tenant is refused with "tenant already exists", and one that is being provisioned
/// right now with "conflicting concurrent change".
#[derive(clap::Parser)]
#[command(name = "tenants:create")]
pub struct CreateTenantCommand {
    /// The tenant's id: 3 to 40 lowercase letters, digits and underscores, starting with a letter.
    id: TenantId,
    /// A domain that serves the tenant. Repeat the option to attach more than one.
    #[arg(long = "domain", value_name = "HOST", required = true)]
    domains: Vec<DomainName>,
}

#[laravel::console::command]
impl CreateTenantCommand {
    async fn handle(
        self,
        console: &mut Console,
        provisioning: Inject<Provisioning>,
        config: Section<TenancyConfig>,
    ) -> laravel::Result<u8> {
        if takes_a_shared_host(&self.domains, &config) {
            let error = TenancyError::InvalidDomain {
                reason: SHARED_HOST_REASON,
            };
            console.error(error.to_string());
            return Ok(FAILED);
        }
        if unreachable_by_subdomain(&self.id, &config) {
            console.warn(format!(
                "the id `{}` contains an underscore, which a host name cannot, so the tenant is \
                 unreachable by subdomain; it is served on its own domains only",
                self.id
            ));
        }
        let request = CreateTenant {
            id: self.id.clone(),
            domains: self.domains,
            data: serde_json::json!({}),
        };
        match provisioning.create(request).await {
            Ok(tenant) => {
                console.success(format!("Tenant `{}` is {}.", tenant.id, tenant.status));
                Ok(0)
            }
            Err(error) => fail(console, error),
        }
    }
}

/// Whether one of `domains` is a shared host, which no tenant may have.
fn takes_a_shared_host(domains: &[DomainName], config: &TenancyConfig) -> bool {
    let shared = config.shared_hosts.iter();
    let shared: Vec<DomainName> = shared
        .filter_map(|host| DomainName::parse(host).ok())
        .collect();
    domains.iter().any(|domain| shared.contains(domain))
}

/// Whether subdomain identification is on and `id` can never be a host label.
fn unreachable_by_subdomain(id: &TenantId, config: &TenancyConfig) -> bool {
    config.install_middleware && !config.central_domains.is_empty() && id.as_str().contains('_')
}
