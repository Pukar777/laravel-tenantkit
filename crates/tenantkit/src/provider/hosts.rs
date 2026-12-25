//! The provider's part for hosts: the central and shared ones, identification, the domain
//! service and, with custom domains, the host gate.

use std::sync::Arc;

use laravel::container::{Container, Registrar};

use super::{GateSettings, lookup, suspended_status, tenancy_config};
use crate::boot::shared_hosts;
use crate::config::TenancyConfig;
use crate::domain::DomainName;
use crate::domain_gate::{HostGate, domain_gate};
use crate::domains::Domains;
use crate::error::TenancyError;
use crate::identify::Identification;
use crate::repository::{Lookup, TenantRepository};
use crate::resolve::{HostPolicy, authority, normalize_host};

/// What identification and the host gate look tenants up with: one object for both.
struct Lookups(Arc<dyn Lookup>);

pub(super) fn register(app: &mut Registrar, gate: GateSettings) {
    app.singleton(|app| async move { Ok(host_policy(tenancy_config(app.config())?)?) });
    app.singleton(|app| async move { Ok(build_lookups(&app).await?) });
    app.singleton(|app| async move {
        let repository = app.resolve::<dyn TenantRepository>().await?;
        let hosts = app.resolve::<HostPolicy>().await?;
        Ok(Domains::new(repository, hosts, &app.config().app.url))
    });
    if gate.custom_domains {
        install_gate(app);
    }
    app.singleton(move |app| {
        let gate = gate.clone();
        async move { Ok(build_identification(&app, &gate).await?) }
    });
}

/// The **only** place the framework's own host check is turned off: the gate that replaces it is
/// installed by the same call. The gate is prepended, so it runs before all other global
/// middleware that exists by now.
fn install_gate(app: &mut Registrar) {
    app.singleton(|app| async move { Ok(build_gate(&app).await?) });
    app.middleware().trust_hosts(["*"]).prepend(domain_gate);
}

async fn build_lookups(app: &Container) -> Result<Lookups, TenancyError> {
    let repository = app.resolve::<dyn TenantRepository>().await?;
    Ok(Lookups(lookup::identification(app, repository).await?))
}

async fn build_identification(
    app: &Container,
    gate: &GateSettings,
) -> Result<Identification, TenancyError> {
    let lookups = app.resolve::<Lookups>().await?;
    let hosts = app.resolve::<HostPolicy>().await?;
    let chain = gate.chain(lookups.0.clone(), hosts.clone(), app.config())?;
    let identification =
        Identification::new(chain, hosts).with_suspended_status(suspended_status(app.config())?);
    Ok(match gate.custom_domains {
        true => identification.requiring_host_gate(),
        false => identification,
    })
}

async fn build_gate(app: &Container) -> Result<HostGate, TenancyError> {
    let lookups = app.resolve::<Lookups>().await?;
    let hosts = app.resolve::<HostPolicy>().await?;
    Ok(HostGate::new(lookups.0.clone(), hosts))
}

/// The central and shared hosts. An invalid entry names the variable and its position, never its
/// value.
fn host_policy(tenancy: &TenancyConfig) -> Result<HostPolicy, TenancyError> {
    let mut central = Vec::with_capacity(tenancy.central_domains.len());
    for (index, entry) in tenancy.central_domains.iter().enumerate() {
        let domain = DomainName::parse(entry).map_err(|_| {
            TenancyError::Config(format!(
                "TENANCY_CENTRAL_DOMAINS entry {} is not a valid domain name; use bare host names without port, scheme or wildcard",
                index + 1
            ))
        })?;
        central.push(domain);
    }
    Ok(HostPolicy::new(central).with_shared(shared_hosts(tenancy)?))
}

/// With the gate on, `APP_URL` gets no pass of its own, which is easy to miss.
pub(super) async fn warn_unserved_app_url(app: &Container) {
    let Some(host) = normalize_host(authority(&app.config().app.url)) else {
        return;
    };
    let Ok(hosts) = app.resolve::<HostPolicy>().await else {
        return;
    };
    if !hosts.is_central(&host) && !hosts.is_shared(&host) {
        tracing::warn!(
            "the APP_URL host is neither a central domain nor a shared host, so the host gate \
             treats it like any other host: add it to TENANCY_CENTRAL_DOMAINS or \
             TENANCY_SHARED_HOSTS if the application is served there"
        );
    }
}
