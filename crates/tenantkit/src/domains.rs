//! [`Domains`]: attach a custom domain to a tenant, and detach it.

use std::net::Ipv4Addr;
use std::sync::Arc;

use crate::domain::DomainName;
use crate::error::TenancyError;
use crate::events::{DomainAdded, DomainRemoved, emit};
use crate::gate::is_deleted;
use crate::id::TenantId;
use crate::repository::TenantRepository;
use crate::resolve::{HostPolicy, authority, normalize_host};

/// Why a shared host is refused, here and in `tenants:create --domain`.
pub(crate) const SHARED_HOST_REASON: &str = "a shared host cannot be a tenant's domain";

/// Attaches and detaches the custom domains of tenants; a service of
/// [`TenancyServiceProvider`](crate::TenancyServiceProvider), and what `tenants:domain` runs.
///
/// # Ownership is not verified
///
/// tenantkit does not check who owns a domain. **Verify that the tenant controls it before you
/// add it**, for example with a DNS `TXT` record only they can publish. Otherwise a tenant can
/// claim a name that points at your application but belongs to somebody else. When you remove a
/// domain, remove the DNS records that point it at you too, or another tenant can claim the
/// dangling name. An application that lets tenants manage their own domains passes the id of the
/// authenticated tenant, never an id from the request's input.
pub struct Domains {
    repository: Arc<dyn TenantRepository>,
    hosts: Arc<HostPolicy>,
    /// The host of `APP_URL`, which links point at outside a request.
    app_host: Option<DomainName>,
}

impl std::fmt::Debug for Domains {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Domains")
            .field("hosts", &self.hosts)
            .finish_non_exhaustive()
    }
}

impl Domains {
    pub(crate) fn new(
        repository: Arc<dyn TenantRepository>,
        hosts: Arc<HostPolicy>,
        app_url: &str,
    ) -> Self {
        Self {
            repository,
            hosts,
            app_host: normalize_host(authority(app_url)),
        }
    }

    /// Attaches `domain` to the tenant `id` and dispatches [`DomainAdded`]. Every status but
    /// `deleted` can have domains.
    ///
    /// # Errors
    ///
    /// * [`TenancyError::InvalidDomain`]: a central domain or a name under one, a shared host,
    ///   an IPv4 address or the host of `APP_URL`.
    /// * [`TenancyError::TenantNotFound`] and [`TenancyError::DomainsFrozen`] (the tenant is
    ///   `deleted`).
    /// * [`TenancyError::DomainTaken`] when a tenant, this one included, has the domain.
    pub async fn add(&self, id: &TenantId, domain: &DomainName) -> Result<(), TenancyError> {
        self.check_name(domain)?;
        self.check_tenant(id).await?;
        self.repository.add_domain(id, domain).await?;
        emit(DomainAdded {
            id: id.clone(),
            domain: domain.clone(),
        })
        .await;
        Ok(())
    }

    /// Detaches `domain` from the tenant `id` and dispatches [`DomainRemoved`]. Removing the
    /// last domain is allowed.
    ///
    /// It does not stop `<id>.<central domain>`, which is not a registered domain.
    ///
    /// # Errors
    ///
    /// * [`TenancyError::TenantNotFound`].
    /// * [`TenancyError::DomainsFrozen`]: the tenant is `deleted`, so its domains stay
    ///   reserved.
    /// * [`TenancyError::DomainNotOwned`]: the tenant does not have this domain.
    pub async fn remove(&self, id: &TenantId, domain: &DomainName) -> Result<(), TenancyError> {
        if !self.repository.remove_domain(id, domain).await? {
            // Nothing was removed: read the tenant to say why.
            self.check_tenant(id).await?;
            return Err(TenancyError::DomainNotOwned);
        }
        emit(DomainRemoved {
            id: id.clone(),
            domain: domain.clone(),
        })
        .await;
        Ok(())
    }

    /// Whether `domain` can be a custom domain at all.
    fn check_name(&self, domain: &DomainName) -> Result<(), TenancyError> {
        let refused = |reason| Err(TenancyError::InvalidDomain { reason });
        if self.hosts.is_central(domain) {
            return refused("a central domain cannot be a tenant's domain");
        }
        if self.hosts.is_subdomain_of_central(domain) {
            return refused(
                "a name under a central domain is served as a tenant's subdomain, never as a \
                 custom domain",
            );
        }
        if self.hosts.is_shared(domain) {
            return refused(SHARED_HOST_REASON);
        }
        if domain.as_str().parse::<Ipv4Addr>().is_ok() {
            return refused("an IP address cannot be a tenant's domain");
        }
        if self.app_host.as_ref() == Some(domain) {
            return refused("the host of APP_URL cannot be a tenant's domain");
        }
        Ok(())
    }

    /// The tenant exists and is not `deleted`.
    async fn check_tenant(&self, id: &TenantId) -> Result<(), TenancyError> {
        match self.repository.find(id).await? {
            None => Err(TenancyError::TenantNotFound),
            Some(tenant) if is_deleted(&tenant) => Err(TenancyError::DomainsFrozen),
            Some(_) => Ok(()),
        }
    }
}
