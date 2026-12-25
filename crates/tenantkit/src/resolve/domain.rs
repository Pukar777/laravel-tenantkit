//! [`DomainResolver`]: a custom domain from the `domains` table.

use std::sync::Arc;

use laravel::http::Request;

use super::{HostPolicy, Resolution, Resolver, normalize_host, request_host};
use crate::error::TenancyError;
use crate::repository::{Direct, Lookup, TenantRepository};
use crate::util::BoxFuture;

/// The name of this resolver in [`Resolution::source`].
const NAME: &str = "domain";

/// Resolves a tenant from a registered custom domain (`shop.example.test`).
///
/// Trusted. It accepts only hosts that are **neither a central domain nor under one**, so a
/// custom domain can never shadow the application's own namespace, and a registry row such as
/// `evil.app.test` (should somebody insert one) is not honoured here.
pub struct DomainResolver {
    repo: Arc<dyn Lookup>,
    hosts: Arc<HostPolicy>,
}

impl DomainResolver {
    /// A resolver over `repo` that keeps out of the central domains of `hosts`.
    #[must_use]
    pub fn new(repo: Arc<dyn TenantRepository>, hosts: Arc<HostPolicy>) -> Self {
        Self::over(Arc::new(Direct(repo)), hosts)
    }

    /// A resolver over the provider's lookups, which may be cached.
    pub(crate) fn over(repo: Arc<dyn Lookup>, hosts: Arc<HostPolicy>) -> Self {
        Self { repo, hosts }
    }

    /// Resolves a raw host string (no request needed).
    pub(crate) async fn resolve_host(
        &self,
        host: &str,
    ) -> Result<Option<Resolution>, TenancyError> {
        let Some(host) = normalize_host(host) else {
            return Ok(None);
        };
        if self.hosts.is_central(&host) || self.hosts.is_subdomain_of_central(&host) {
            return Ok(None);
        }
        let found = self.repo.find_by_domain(&host).await?;
        Ok(found.map(|tenant| Resolution {
            tenant,
            source: NAME,
        }))
    }
}

impl Resolver for DomainResolver {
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
        Box::pin(async move {
            match host {
                Some(host) => self.resolve_host(host.as_str()).await,
                None => Ok(None),
            }
        })
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]
    use std::sync::Arc;

    use super::DomainResolver;
    use crate::domain::DomainName;
    use crate::error::TenancyError;
    use crate::resolve::testing::FakeRepository;
    use crate::resolve::{HostPolicy, Resolver};
    use crate::status::TenantStatus;

    fn resolver(repo: FakeRepository) -> DomainResolver {
        let hosts = HostPolicy::new(vec![DomainName::parse("app.test").unwrap()]);
        DomainResolver::new(Arc::new(repo), Arc::new(hosts))
    }

    /// Domains are registered even under the central domain, to prove the resolver refuses them.
    fn registry() -> FakeRepository {
        FakeRepository::default()
            .with_tenant("acme", TenantStatus::Ready)
            .with_tenant("globex", TenantStatus::Suspended)
            .with_domain("shop.example.test", "acme")
            .with_domain("old.example.test", "globex")
            .with_domain("app.test", "acme")
            .with_domain("evil.app.test", "acme")
            .with_domain("a.b.app.test", "acme")
    }

    async fn found(resolver: &DomainResolver, host: &str) -> Option<String> {
        resolver
            .resolve_host(host)
            .await
            .unwrap()
            .map(|resolution| resolution.tenant.id.as_str().to_owned())
    }

    #[tokio::test]
    async fn domain_resolves_a_registered_custom_domain() {
        let resolver = resolver(registry());
        let resolution = resolver
            .resolve_host("shop.example.test")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(resolution.tenant.id.as_str(), "acme");
        assert_eq!(resolution.source, "domain");
        assert_eq!(resolver.name(), "domain");
        assert!(resolver.trusted());
        // The status is the caller's business: a suspended tenant is still found.
        assert_eq!(
            found(&resolver, "old.example.test").await.as_deref(),
            Some("globex")
        );
    }

    #[tokio::test]
    async fn domain_never_accepts_a_central_or_central_subdomain_host() {
        let resolver = resolver(registry());
        for host in [
            "app.test",
            "evil.app.test",
            "a.b.app.test",
            "APP.test",
            "evil.app.test:80",
        ] {
            let outcome = resolver.resolve_host(host).await;
            assert!(matches!(outcome, Ok(None)), "{host}: {outcome:?}");
        }
        // The same registry does serve a lookalike that is NOT under the central domain.
        let lookalike = self::resolver(registry().with_domain("evilapp.test", "acme"));
        assert_eq!(
            found(&lookalike, "evilapp.test").await.as_deref(),
            Some("acme")
        );
    }

    #[tokio::test]
    async fn domain_unknown_host_is_none() {
        let resolver = resolver(registry());
        for host in [
            "unknown.example.test",
            "example.test",
            "shop.example.test.evil.com",
            "",
        ] {
            let outcome = resolver.resolve_host(host).await;
            assert!(matches!(outcome, Ok(None)), "{host}: {outcome:?}");
        }
    }

    #[tokio::test]
    async fn domain_match_is_case_insensitive_through_normalisation() {
        let resolver = resolver(registry());
        for host in [
            "SHOP.Example.TEST",
            "shop.example.test.",
            "shop.example.test:8443",
            " shop.example.test ",
        ] {
            assert_eq!(
                found(&resolver, host).await.as_deref(),
                Some("acme"),
                "{host}"
            );
        }
    }

    #[tokio::test]
    async fn domain_unparsable_host_is_none_and_never_reaches_the_repository() {
        let resolver = resolver(FakeRepository::failing());
        for host in [
            "[::1]",
            "a@shop.example.test",
            "shop.example.test/x",
            "shop_x.example.test",
            "caf\u{e9}.test",
        ] {
            let outcome = resolver.resolve_host(host).await;
            assert!(matches!(outcome, Ok(None)), "{host}: {outcome:?}");
        }
    }

    #[tokio::test]
    async fn a_repository_error_is_an_error_not_none() {
        let resolver = resolver(FakeRepository::failing());
        let outcome = resolver.resolve_host("shop.example.test").await;
        assert!(
            matches!(outcome, Err(TenancyError::Database(_))),
            "{outcome:?}"
        );
    }

    #[tokio::test]
    async fn resolves_through_the_request_host() {
        let resolver = resolver(registry());
        let request = crate::resolve::testing::request("shop.example.test");
        let resolution = resolver.resolve(&request).await.unwrap().unwrap();
        assert_eq!(resolution.tenant.id.as_str(), "acme");
    }

    #[tokio::test]
    async fn a_request_without_a_usable_host_never_matches_a_localhost_domain() {
        // `Request::host` reports `localhost` for a request without a usable host; a tenant
        // that registered `localhost` (a development setup) must not be served for it.
        let resolver = resolver(registry().with_domain("localhost", "acme"));
        let bare = crate::resolve::testing::request("localhost");
        assert!(resolver.resolve(&bare).await.unwrap().is_some());
        for request in [
            crate::resolve::testing::request(""),
            crate::resolve::testing::request("a@b.test"),
            crate::resolve::testing::without_host(),
        ] {
            assert_eq!(request.host(), "localhost");
            assert!(resolver.resolve(&request).await.unwrap().is_none());
        }
    }
}
