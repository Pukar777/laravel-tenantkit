//! The host gate of
//! [`custom_domains`](crate::TenancyServiceProvider::custom_domains): the check of the `Host`
//! that replaces the framework's own, which that method turns off.
//!
//! A host passes only when somebody vouches for it: it is a central or a shared host, the
//! subdomain of an existing tenant, or a registered custom domain. Everything else is a 400. The
//! gate never enters a tenant and decides no status (`gate.rs` does, at identification), and a
//! failing lookup is an error, never a pass.

use std::sync::Arc;
use std::time::Instant;

use laravel::container::Inject;
use laravel::http::{Next, Request, Response};

use crate::admitted::Admitted;
use crate::domain::DomainName;
use crate::error::TenancyError;
use crate::gate::is_deleted;
use crate::repository::Lookup;
use crate::resolve::{
    DomainResolver, HostPolicy, SubdomainResolver, authority, host_is_ambiguous, normalize_host,
    request_host,
};
use crate::tenancy::Tenancy;
use crate::tenant::Tenant;

/// Who vouches for a host.
pub(crate) struct HostGate {
    hosts: Arc<HostPolicy>,
    subdomain: SubdomainResolver,
    domain: DomainResolver,
}

impl HostGate {
    pub(crate) fn new(lookups: Arc<dyn Lookup>, hosts: Arc<HostPolicy>) -> Self {
        Self {
            subdomain: SubdomainResolver::over(lookups.clone(), hosts.clone()),
            domain: DomainResolver::over(lookups, hosts.clone()),
            hosts,
        }
    }

    /// The mark of a request whose host may pass, or `None` when nobody vouches for it.
    async fn admit(
        &self,
        tenancy: &Tenancy,
        request: &Request,
    ) -> Result<Option<Admitted>, TenancyError> {
        let Some(host) = single_host(request) else {
            return Ok(None);
        };
        // Taken before the lookup, so the answer is never younger than it looks.
        let asked = Instant::now();
        if self.hosts.is_central(&host) || self.hosts.is_shared(&host) {
            return Ok(Some(Admitted::new(host, None, asked)));
        }
        let found = tenancy.central(self.tenant_of(&host)).await??;
        // A deleted tenant answers like an unknown host.
        Ok(found
            .filter(|tenant| !is_deleted(tenant))
            .map(|tenant| Admitted::new(host, Some(tenant), asked)))
    }

    /// Each resolver ignores the hosts of the other: under a central domain only the subdomain
    /// of an existing tenant counts, and a registry row there is not honoured.
    async fn tenant_of(&self, host: &DomainName) -> Result<Option<Tenant>, TenancyError> {
        let found = match self.subdomain.resolve_host(host.as_str()).await? {
            Some(resolution) => Some(resolution),
            None => self.domain.resolve_host(host.as_str()).await?,
        };
        Ok(found.map(|resolution| resolution.tenant))
    }
}

/// The host of `request` when it names exactly one, the same everywhere the application reads
/// it: in the headers as they are now, and in the origin the framework took when the request
/// arrived, which `url` and the redirects use.
fn single_host(request: &Request) -> Option<DomainName> {
    if host_is_ambiguous(request) || ends_with_dot(&request.host()) {
        return None;
    }
    let live = request_host(request)?;
    let origin = laravel::url::to("");
    let arrived = authority(&origin);
    let same = !ends_with_dot(arrived) && normalize_host(arrived).as_ref() == Some(&live);
    same.then_some(live)
}

/// Whether the host of `authority` is written with a trailing dot.
fn ends_with_dot(authority: &str) -> bool {
    let name = authority
        .rsplit_once(':')
        .map_or(authority, |(name, _)| name);
    name.ends_with('.')
}

/// The global middleware that runs the gate. It is installed with the framework's `TrustHosts`
/// set to accept every host, by one function and never apart from it.
#[laravel::http::middleware]
pub(crate) async fn domain_gate(
    gate: Inject<HostGate>,
    tenancy: Inject<Tenancy>,
    mut request: Request,
    next: Next,
) -> laravel::Result<Response> {
    let Some(admitted) = gate.admit(&tenancy, &request).await? else {
        // The normalised name only, never what the client sent.
        let host = request_host(&request);
        tracing::debug!(
            host = host.as_ref().map(DomainName::as_str),
            "the host gate refused a request"
        );
        return Err(laravel::abort_with(400, "Bad request."));
    };
    request.extensions_mut().insert(admitted);
    Ok(next.run(request).await)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use laravel::http::Request;

    use crate::admitted::Admitted;
    use crate::domain::DomainName;
    use crate::resolve::testing::{FakeRepository, request};
    use crate::resolve::{DomainResolver, HostPolicy, Resolver, SubdomainResolver};
    use crate::status::TenantStatus;
    use crate::tenant::Tenant;

    fn name(value: &str) -> DomainName {
        DomainName::parse(value).unwrap()
    }

    /// The registry has both tenants `ready`; the gate's mark says they were `suspended`.
    fn resolvers() -> (SubdomainResolver, DomainResolver) {
        let repository = || {
            FakeRepository::default()
                .with_tenant("acme", TenantStatus::Ready)
                .with_domain("shop.example.test", "acme")
        };
        let hosts = Arc::new(HostPolicy::new(vec![name("app.test")]));
        let subdomain = SubdomainResolver::new(Arc::new(repository()), hosts.clone());
        let domain = DomainResolver::new(Arc::new(repository()), hosts);
        (
            subdomain.reusing_gate_answers(),
            domain.reusing_gate_answers(),
        )
    }

    fn marked(host: &str, marked_host: &str, age: Duration) -> Request {
        let mut tenant = Tenant::for_tests("acme");
        tenant.status = TenantStatus::Suspended;
        let at = Instant::now().checked_sub(age).unwrap();
        let mut request = request(host);
        let mark = Admitted::new(name(marked_host), Some(tenant), at);
        request.extensions_mut().insert(mark);
        request
    }

    async fn status(resolver: &dyn Resolver, request: &Request) -> TenantStatus {
        let found = resolver.resolve(request).await.unwrap();
        found.unwrap().tenant.status
    }

    #[tokio::test]
    async fn an_old_gate_answer_is_looked_up_again() {
        let (subdomain, domain) = resolvers();
        let cases: [(&dyn Resolver, &str); 2] = [
            (&subdomain, "acme.app.test"),
            (&domain, "shop.example.test"),
        ];
        for (resolver, host) in cases {
            let fresh = marked(host, host, Duration::ZERO);
            assert_eq!(status(resolver, &fresh).await, TenantStatus::Suspended);
            let old = marked(host, host, Duration::from_secs(2));
            assert_eq!(status(resolver, &old).await, TenantStatus::Ready);
            // An answer for another host is not this host's answer.
            let other = marked(host, "other.example.test", Duration::ZERO);
            assert_eq!(status(resolver, &other).await, TenantStatus::Ready);
        }
    }
}
