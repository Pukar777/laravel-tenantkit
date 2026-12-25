//! Tenant resolvers: how an HTTP request becomes a tenant.
//!
//! The host resolvers are *trusted*: the host comes from
//! [`Request::host`](laravel::http::Request::host), which the framework derives from the `Host`
//! header (and from the `X-Forwarded-Host` of a configured trusted proxy, never otherwise). The
//! header and path resolvers are *untrusted*: the client writes them, so the chain takes them
//! only with an [`Authorizer`](crate::Authorizer).
//!
//! * [`normalize_host`] turns a raw host into a [`DomainName`] or nothing.
//! * [`HostPolicy`] says which hosts are central and which label is a tenant label.
//! * [`SubdomainResolver`], [`DomainResolver`], [`HeaderResolver`] and [`PathResolver`] look a
//!   tenant up in the central registry.
//! * [`ResolverChain`] runs resolvers by priority, in [`ChainMode::Strict`] or
//!   [`ChainMode::FirstMatch`] mode, and asks the authorizer. [`ResolverChainBuilder`] builds it.
//!
//! None of them decides what a status means or falls back to central: that is the job of
//! [`Identification`](crate::Identification).

mod builder;
mod chain;
mod host;

cfg_db! {
    mod domain;
    mod header;
    mod path;
    mod subdomain;
}
#[cfg(test)]
pub(crate) mod testing;

pub use builder::ResolverChainBuilder;
pub use chain::{ChainMode, ResolverChain};
pub use host::normalize_host;
pub(crate) use host::{host_is_ambiguous, request_host};
cfg_db! {
    pub(crate) use host::authority;
}

cfg_db! {
    pub use domain::DomainResolver;
    pub use header::HeaderResolver;
    pub use path::PathResolver;
    pub use subdomain::SubdomainResolver;
}

use crate::domain::DomainName;
use crate::error::TenancyError;
use crate::tenant::Tenant;
use crate::util::BoxFuture;

/// A tenant found by a [`Resolver`], with the name of the resolver that found it.
#[derive(Clone, Debug)]
pub struct Resolution {
    /// The tenant, whatever its status. The caller decides what a status means.
    pub tenant: Tenant,
    /// [`Resolver::name`] of the resolver that matched.
    pub source: &'static str,
}

/// Finds the tenant a request is for.
pub trait Resolver: Send + Sync + 'static {
    /// A short fixed name, used in [`TenancyError::AmbiguousTenant`] and logs.
    fn name(&self) -> &'static str;

    /// Whether the source cannot be forged by the client. Host-derived resolvers return `true`;
    /// header, path and token resolvers return `false`, and a chain takes them only with an
    /// [`Authorizer`](crate::Authorizer) ([`ResolverChain::builder`]).
    fn trusted(&self) -> bool;

    /// The tenant for this request, `Ok(None)` when this resolver does not recognise it, and an
    /// error when the lookup itself failed (an outage is never a "not found").
    fn resolve<'a>(
        &'a self,
        request: &'a laravel::http::Request,
    ) -> BoxFuture<'a, Result<Option<Resolution>, TenancyError>>;
}

cfg_db! {
    /// The tenant `id` as the resolver `source` found it, or nothing when there is none.
    async fn lookup(
        repo: &dyn crate::repository::Lookup,
        id: crate::id::TenantId,
        source: &'static str,
    ) -> Result<Option<Resolution>, TenancyError> {
        let Some(tenant) = repo.find(&id).await? else {
            return Ok(None);
        };
        // A repository that answers for another tenant must never be served as this one.
        if tenant.id != id {
            return Err(TenancyError::Database(
                "the repository returned a different tenant than the one asked for".to_owned(),
            ));
        }
        Ok(Some(Resolution { tenant, source }))
    }
}

/// Which hosts are the application's own (central) hosts, and which are shared ones.
///
/// A **shared** host (`TENANCY_SHARED_HOSTS`) serves tenants that a header or a path names: it
/// is never central, and the host itself never names a tenant, even under a central domain.
///
/// Matching is on whole labels: `evilapp.test` and `app.test.evil.com` are not under `app.test`.
/// With several central domains that overlap (`app.test` and `eu.app.test`) a host that equals
/// any central domain is central and never a tenant host.
#[derive(Clone, Debug, Default)]
pub struct HostPolicy {
    central: Vec<DomainName>,
    shared: Vec<DomainName>,
}

impl HostPolicy {
    /// A policy with these central domains. An empty list treats nothing as central.
    #[must_use]
    pub fn new(central: Vec<DomainName>) -> Self {
        Self {
            central,
            shared: Vec::new(),
        }
    }

    /// The same policy with these shared hosts.
    #[must_use]
    pub fn with_shared(mut self, shared: Vec<DomainName>) -> Self {
        self.shared = shared;
        self
    }

    /// Whether `host` is exactly a shared host.
    #[must_use]
    pub fn is_shared(&self, host: &DomainName) -> bool {
        self.shared.contains(host)
    }

    /// The central domains.
    #[must_use]
    pub fn central(&self) -> &[DomainName] {
        &self.central
    }

    /// Whether `host` is exactly a central domain.
    #[must_use]
    pub fn is_central(&self, host: &DomainName) -> bool {
        self.central.iter().any(|central| central == host)
    }

    /// Whether `host` is strictly below a central domain (`host` ends with `.<central>` and is
    /// longer). The central domain itself is not a subdomain of itself.
    #[must_use]
    pub fn is_subdomain_of_central(&self, host: &DomainName) -> bool {
        self.central
            .iter()
            .any(|central| host.is_subdomain_of(central))
    }

    /// The tenant label of `host`: its single leftmost label when `host` is exactly one label
    /// below a central domain. `None` for a central domain, for two or more labels below one
    /// (`a.b.central`), for a host outside every central domain and for a shared host.
    #[must_use]
    pub fn tenant_label<'h>(&self, host: &'h DomainName) -> Option<&'h str> {
        if self.is_central(host) || self.is_shared(host) {
            return None;
        }
        self.central.iter().find_map(|central| {
            let prefix = host.as_str().strip_suffix(central.as_str())?;
            let label = prefix.strip_suffix('.')?;
            (!label.is_empty() && !label.contains('.')).then_some(label)
        })
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]
    use super::HostPolicy;
    use crate::domain::DomainName;

    fn name(value: &str) -> DomainName {
        DomainName::parse(value).unwrap()
    }

    fn policy(central: &[&str]) -> HostPolicy {
        HostPolicy::new(central.iter().map(|value| name(value)).collect())
    }

    #[test]
    fn exact_central_match_only() {
        let hosts = policy(&["app.test"]);
        assert!(hosts.is_central(&name("app.test")));
        assert!(hosts.is_central(&name("APP.test.")));
        for other in [
            "acme.app.test",
            "evilapp.test",
            "app.test.evil.com",
            "test",
            "app.tes",
        ] {
            assert!(!hosts.is_central(&name(other)), "{other}");
        }
        assert_eq!(hosts.central(), [name("app.test")]);
    }

    #[test]
    fn subdomain_requires_a_label_boundary() {
        let hosts = policy(&["app.test"]);
        for lookalike in [
            "evilapp.test",
            "xapp.test",
            "app.test.evil.com",
            "app-test",
            "pp.test",
        ] {
            assert!(
                !hosts.is_subdomain_of_central(&name(lookalike)),
                "{lookalike}"
            );
            assert!(
                hosts.tenant_label(&name(lookalike)).is_none(),
                "{lookalike}"
            );
        }
        assert!(hosts.is_subdomain_of_central(&name("a.app.test")));
        assert!(hosts.is_subdomain_of_central(&name("a.b.app.test")));
    }

    #[test]
    fn tenant_label_is_one_label_only() {
        let hosts = policy(&["app.test"]);
        assert_eq!(hosts.tenant_label(&name("a.app.test")), Some("a"));
        assert_eq!(hosts.tenant_label(&name("acme.app.test")), Some("acme"));
        assert_eq!(hosts.tenant_label(&name("a.b.app.test")), None);
        assert_eq!(hosts.tenant_label(&name("x.a.b.app.test")), None);
        assert_eq!(hosts.tenant_label(&name("app.test")), None);
        assert_eq!(hosts.tenant_label(&name("shop.example.test")), None);
    }

    #[test]
    fn central_domain_is_not_its_own_subdomain() {
        let hosts = policy(&["app.test"]);
        assert!(!hosts.is_subdomain_of_central(&name("app.test")));
        assert!(hosts.tenant_label(&name("app.test")).is_none());
    }

    #[test]
    fn supports_several_central_domains() {
        let hosts = policy(&["app.test", "admin.example.test"]);
        assert!(hosts.is_central(&name("app.test")));
        assert!(hosts.is_central(&name("admin.example.test")));
        assert_eq!(
            hosts.tenant_label(&name("acme.admin.example.test")),
            Some("acme")
        );
        assert_eq!(hosts.tenant_label(&name("acme.app.test")), Some("acme"));
        assert!(!hosts.is_central(&name("example.test")));
        assert!(!hosts.is_subdomain_of_central(&name("example.test")));
    }

    #[test]
    fn overlapping_central_domains_never_make_a_central_host_a_tenant() {
        let hosts = policy(&["app.test", "eu.app.test"]);
        assert!(hosts.is_central(&name("eu.app.test")));
        assert_eq!(hosts.tenant_label(&name("eu.app.test")), None);
        assert_eq!(hosts.tenant_label(&name("acme.eu.app.test")), Some("acme"));
    }

    #[test]
    fn an_empty_policy_treats_nothing_as_central() {
        let hosts = policy(&[]);
        assert!(hosts.central().is_empty());
        for host in ["app.test", "localhost", "a.b.test"] {
            assert!(!hosts.is_central(&name(host)));
            assert!(!hosts.is_subdomain_of_central(&name(host)));
            assert!(hosts.tenant_label(&name(host)).is_none());
        }
    }
}
