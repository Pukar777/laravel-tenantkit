//! [`SubdomainResolver`]: `<tenant>.<central domain>`.

use std::sync::Arc;

use laravel::http::Request;

use super::{HostPolicy, Resolution, Resolver, lookup, normalize_host, request_host};
use crate::admitted::Admitted;
use crate::error::TenancyError;
use crate::id::TenantId;
use crate::repository::{Direct, Lookup, TenantRepository};
use crate::tenant::Tenant;
use crate::util::BoxFuture;

/// The name of this resolver in [`Resolution::source`].
const NAME: &str = "subdomain";

/// Resolves a tenant from the single label below a central domain: `acme.app.test` is the tenant
/// `acme` when `app.test` is central.
///
/// Trusted. A label that is not a valid [`TenantId`](crate::TenantId) (`Www-Foo`, `a_b`, two
/// characters, 41 characters) is simply not a tenant: `Ok(None)`, and the repository is not
/// asked. Host names are case-insensitive, so `ACME.app.test` is `acme`. A tenant id with an
/// underscore has no valid host label and is never reachable this way.
pub struct SubdomainResolver {
    repo: Arc<dyn Lookup>,
    hosts: Arc<HostPolicy>,
    /// Whether the host gate asked the same registry, so its fresh answer can be used.
    reuses_gate: bool,
}

impl SubdomainResolver {
    /// A resolver over `repo` for the central domains of `hosts`.
    #[must_use]
    pub fn new(repo: Arc<dyn TenantRepository>, hosts: Arc<HostPolicy>) -> Self {
        Self::over(Arc::new(Direct(repo)), hosts)
    }

    /// A resolver over the provider's lookups, which may be cached.
    pub(crate) fn over(repo: Arc<dyn Lookup>, hosts: Arc<HostPolicy>) -> Self {
        Self {
            repo,
            hosts,
            reuses_gate: false,
        }
    }

    /// Uses the tenant the host gate found instead of asking again, while that is fresh.
    pub(crate) fn reusing_gate_answers(mut self) -> Self {
        self.reuses_gate = true;
        self
    }

    /// Resolves a raw host string (no request needed).
    pub(crate) async fn resolve_host(
        &self,
        host: &str,
    ) -> Result<Option<Resolution>, TenancyError> {
        self.resolve_known(host, None).await
    }

    /// [`resolve_host`](Self::resolve_host), with the tenant somebody just found for the host.
    async fn resolve_known(
        &self,
        host: &str,
        known: Option<Tenant>,
    ) -> Result<Option<Resolution>, TenancyError> {
        let Some(host) = normalize_host(host) else {
            return Ok(None);
        };
        let Some(label) = self.hosts.tenant_label(&host) else {
            return Ok(None);
        };
        let Ok(id) = TenantId::parse(label) else {
            return Ok(None);
        };
        match known.filter(|tenant| tenant.id == id) {
            Some(tenant) => Ok(Some(Resolution {
                tenant,
                source: NAME,
            })),
            None => lookup(self.repo.as_ref(), id, NAME).await,
        }
    }
}

impl Resolver for SubdomainResolver {
    fn name(&self) -> &'static str {
        NAME
    }

    fn trusted(&self) -> bool {
        true
    }

    fn resolve<'a>(
        &'a self,
        request: &'a Request,
    ) -> BoxFuture<'a, Result<Option<Resolution>, TenancyError>> {
        let host = request_host(request);
        let known = host
            .as_ref()
            .filter(|_| self.reuses_gate)
            .and_then(|host| Admitted::answer(request, host));
        Box::pin(async move {
            match host {
                Some(host) => self.resolve_known(host.as_str(), known).await,
                None => Ok(None),
            }
        })
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]
    use std::sync::Arc;

    use super::SubdomainResolver;
    use crate::domain::DomainName;
    use crate::error::TenancyError;
    use crate::resolve::testing::FakeRepository;
    use crate::resolve::{HostPolicy, Resolver};
    use crate::status::TenantStatus;

    fn resolver(repo: FakeRepository) -> SubdomainResolver {
        let hosts = HostPolicy::new(vec![DomainName::parse("app.test").unwrap()]);
        SubdomainResolver::new(Arc::new(repo), Arc::new(hosts))
    }

    fn registry() -> FakeRepository {
        FakeRepository::default()
            .with_tenant("acme", TenantStatus::Ready)
            .with_tenant("globex", TenantStatus::Suspended)
            .with_tenant("upper", TenantStatus::Ready)
    }

    async fn found(resolver: &SubdomainResolver, host: &str) -> Option<String> {
        resolver
            .resolve_host(host)
            .await
            .unwrap()
            .map(|resolution| resolution.tenant.id.as_str().to_owned())
    }

    #[tokio::test]
    async fn subdomain_resolves_a_known_tenant_label() {
        let resolver = resolver(registry());
        let resolution = resolver
            .resolve_host("acme.app.test")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(resolution.tenant.id.as_str(), "acme");
        assert_eq!(resolution.source, "subdomain");
        assert_eq!(resolver.name(), "subdomain");
        assert!(resolver.trusted());
        // The status is the caller's business: a suspended tenant is still found.
        assert_eq!(
            found(&resolver, "globex.app.test").await.as_deref(),
            Some("globex")
        );
        // A port and a trailing dot do not matter.
        assert_eq!(
            found(&resolver, "acme.app.test:8000").await.as_deref(),
            Some("acme")
        );
        assert_eq!(
            found(&resolver, "acme.app.test.").await.as_deref(),
            Some("acme")
        );
    }

    #[tokio::test]
    async fn subdomain_with_an_invalid_label_is_none_not_an_error() {
        // The repository fails every call, so `Ok(None)` also proves it was never asked.
        let resolver = resolver(FakeRepository::failing());
        let too_long = format!("{}.app.test", "a".repeat(41));
        for host in [
            "a_b.app.test",
            "-x.app.test",
            "ab.app.test",
            "www-foo.app.test",
            &too_long,
        ] {
            let outcome = resolver.resolve_host(host).await;
            assert!(matches!(outcome, Ok(None)), "{host}: {outcome:?}");
        }
        // `UPPER` is a valid label once host names are lowercased: it is the tenant `upper`
        // (see the next test); with no such tenant it is just not found.
        let empty = self::resolver(FakeRepository::default());
        assert!(found(&empty, "UPPER.app.test").await.is_none());
    }

    #[tokio::test]
    async fn subdomain_label_is_matched_case_insensitively() {
        let resolver = resolver(registry());
        assert_eq!(
            found(&resolver, "UPPER.app.test").await.as_deref(),
            Some("upper")
        );
        assert_eq!(
            found(&resolver, "Acme.APP.Test").await.as_deref(),
            Some("acme")
        );
    }

    #[tokio::test]
    async fn subdomain_ignores_hosts_outside_the_central_domains() {
        // The tenant exists, but the host is not under a central domain.
        let resolver = resolver(registry());
        for host in [
            "acme.example.test",
            "acme.app.test.evil.com",
            "acmeapp.test",
            "evilapp.test",
            "acme.evilapp.test",
            "app.test",
            "a.acme.app.test",
            "acme.a.app.test",
            "acme",
            "127.0.0.1",
            "[::1]",
            "",
        ] {
            let outcome = resolver.resolve_host(host).await;
            assert!(matches!(outcome, Ok(None)), "{host}: {outcome:?}");
        }
    }

    #[tokio::test]
    async fn subdomain_unknown_tenant_is_none() {
        let resolver = resolver(registry());
        assert!(found(&resolver, "nope.app.test").await.is_none());
    }

    #[tokio::test]
    async fn a_repository_error_is_an_error_not_none() {
        let resolver = resolver(FakeRepository::failing());
        let outcome = resolver.resolve_host("acme.app.test").await;
        assert!(
            matches!(outcome, Err(TenancyError::Database(_))),
            "{outcome:?}"
        );
    }

    #[tokio::test]
    async fn resolves_through_the_request_host() {
        let resolver = resolver(registry());
        let request = crate::resolve::testing::request("acme.app.test:8000");
        let resolution = resolver.resolve(&request).await.unwrap().unwrap();
        assert_eq!(resolution.tenant.id.as_str(), "acme");
    }

    #[tokio::test]
    async fn a_repository_answering_for_another_tenant_is_an_error() {
        // A confused registry must never make `acme.app.test` run as `globex`.
        let resolver = resolver(FakeRepository::lying_with("globex"));
        let outcome = resolver.resolve_host("acme.app.test").await;
        assert!(
            matches!(outcome, Err(TenancyError::Database(_))),
            "{outcome:?}"
        );
        let ok = resolver
            .resolve_host("globex.app.test")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(ok.tenant.id.as_str(), "globex");
    }
}
