//! [`Identification`]: central host, resolver chain and status gate, fail closed.
//!
//! The order of [`Identification::identify`] is the security contract of HTTP identification:
//!
//! 1. A host that does not normalise is `TenantNotFound`, never central.
//! 2. Only an **exact** central host is [`Identified::Central`].
//! 3. Every other host goes through the chain; no match is `TenantNotFound`, never central. The
//!    chain authorizes a claim of an untrusted source before it returns it.
//! 4. The status gate, the one `tenancy::run_active` and `tenants:migrate` use too: only a
//!    `ready` tenant is served.

use std::sync::Arc;

use laravel::http::Request;

use crate::admitted::Admitted;
use crate::domain::DomainName;
use crate::error::TenancyError;
use crate::gate::{SuspendedStatus, gate};
use crate::resolve::{HostPolicy, ResolverChain, host_is_ambiguous, request_host};
use crate::tenant::Tenant;

/// Who a request is for.
#[derive(Clone, Debug)]
pub enum Identified {
    /// A central host: no tenant.
    Central,
    /// A `ready` tenant.
    Tenant(Arc<Tenant>),
}

/// Identifies the tenant of an HTTP request.
///
/// # Fails closed
///
/// A request is central only when its host **exactly** equals a configured central domain. A
/// host that does not parse, that no resolver recognises or that names a `deleted` tenant is a
/// 404 (`TenancyError::TenantNotFound`) and never falls back to central. A request that names
/// its host in two ways that disagree is a 400 before any lookup. A `suspended` tenant is a 403
/// (503 with `TENANCY_SUSPENDED_STATUS=503`), a `pending`, `provisioning` or `failed` one is a
/// 503, and neither's handler runs. A failing lookup is an error, never "not found" and never
/// central.
///
/// A central host never names a tenant, so a header or a path sent to a central host is
/// ignored: the request is central.
///
/// What it does not do: it identifies no token, and it does not know whether a route should be
/// central or tenant. Mark a route with [`central_only`](crate::central_only) or
/// [`tenant_only`](crate::tenant_only) for that; a route with neither, reached on a tenant host,
/// runs in that tenant's scope.
#[derive(Debug)]
pub struct Identification {
    chain: ResolverChain,
    hosts: Arc<HostPolicy>,
    suspended: SuspendedStatus,
    /// With custom domains: only a request the host gate admitted is identified.
    behind_host_gate: bool,
}

impl Identification {
    /// Identification over `chain`, with `hosts` naming the central domains.
    #[must_use]
    pub fn new(chain: ResolverChain, hosts: Arc<HostPolicy>) -> Self {
        Self {
            chain,
            hosts,
            suspended: SuspendedStatus::default(),
            behind_host_gate: false,
        }
    }

    /// Answers a suspended tenant with `suspended` instead of 403. The provider sets it from
    /// `TENANCY_SUSPENDED_STATUS`.
    #[must_use]
    pub fn with_suspended_status(mut self, suspended: SuspendedStatus) -> Self {
        self.suspended = suspended;
        self
    }

    /// Refuses a request that the host gate did not admit, or whose host changed after it.
    #[cfg_attr(
        not(any(feature = "postgres", feature = "mysql", feature = "sqlite")),
        allow(dead_code)
    )]
    pub(crate) fn requiring_host_gate(mut self) -> Self {
        self.behind_host_gate = true;
        self
    }

    /// The tenant of `request`, or central.
    ///
    /// # Errors
    ///
    /// * [`TenancyError::TenantNotFound`] (404): the host does not parse, no resolver matched, or
    ///   the tenant is `deleted` (indistinguishable from an unknown one).
    /// * [`TenancyError::TenantSuspended`] (403): the tenant is `suspended`.
    /// * [`TenancyError::TenantUnavailable`] (503): the tenant is `pending`, `provisioning` or
    ///   `failed`, or `suspended` with `TENANCY_SUSPENDED_STATUS=503`.
    /// * [`TenancyError::AmbiguousTenant`] (400): the request names its host ambiguously (a
    ///   repeated `Host` header, a `Host` that disagrees with the URI authority, or more than one
    ///   `X-Forwarded-Host` value), checked before anything else; or the resolvers disagree.
    ///   The URI authority is HTTP/2's `:authority` only when something in front of the app
    ///   delivers an HTTP/2 request: the framework's own server never speaks HTTP/2.
    /// * [`TenancyError::HostUnchecked`] (500): with
    ///   [`custom_domains`](crate::TenancyServiceProvider::custom_domains), the request did not
    ///   pass the host gate, or its host is not the one that did.
    /// * [`TenancyError::Unauthenticated`] (401) and [`TenancyError::Forbidden`] (403): the
    ///   [`Authorizer`](crate::Authorizer) did not allow the claimed tenant.
    /// * Every other resolver or authorizer error, unchanged.
    ///
    /// The authorizer runs in the context of the caller, so call this in central context, as
    /// [`identify_tenant`](crate::identify_tenant) does.
    pub async fn identify(&self, request: &mut Request) -> Result<Identified, TenancyError> {
        if host_is_ambiguous(request) {
            return Err(TenancyError::AmbiguousTenant {
                sources: vec!["host header", "uri authority"],
            });
        }
        let host = request_host(request);
        if self.behind_host_gate && !admitted_as(request, host.as_ref()) {
            return Err(TenancyError::HostUnchecked);
        }
        let Some(host) = host else {
            return Err(TenancyError::TenantNotFound);
        };
        if self.hosts.is_central(&host) {
            return Ok(Identified::Central);
        }
        match self.chain.resolve(request).await? {
            Some(resolution) => {
                gate(&resolution.tenant, self.suspended)?;
                Ok(Identified::Tenant(Arc::new(resolution.tenant)))
            }
            None => Err(TenancyError::TenantNotFound),
        }
    }
}

/// Whether the host gate admitted `request` with the host it has now.
fn admitted_as(request: &Request, host: Option<&DomainName>) -> bool {
    let admitted = Admitted::of(request).map(Admitted::host);
    admitted.is_some() && admitted == host
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::{Identification, Identified};
    use crate::domain::DomainName;
    use crate::error::TenancyError;
    use crate::resolve::testing::{forwarded, forwarded_lines, raw, request, without_host};
    use crate::resolve::{HostPolicy, Resolution, Resolver, ResolverChain};
    use crate::status::TenantStatus;
    use crate::tenant::Tenant;
    use crate::util::BoxFuture;

    #[derive(Clone)]
    enum Behaviour {
        Nothing,
        Tenant(&'static str, TenantStatus),
        Disagree,
        Panics,
    }

    struct Fake {
        behaviour: Behaviour,
        calls: Arc<AtomicUsize>,
    }

    impl Resolver for Fake {
        fn name(&self) -> &'static str {
            "fake"
        }

        fn trusted(&self) -> bool {
            true
        }

        fn resolve<'a>(
            &'a self,
            _request: &'a laravel::http::Request,
        ) -> BoxFuture<'a, Result<Option<Resolution>, TenancyError>> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move {
                match &self.behaviour {
                    Behaviour::Nothing => Ok(None),
                    Behaviour::Tenant(id, status) => {
                        let mut tenant = Tenant::for_tests(id);
                        tenant.status = *status;
                        Ok(Some(Resolution {
                            tenant,
                            source: "fake",
                        }))
                    }
                    Behaviour::Disagree => Err(TenancyError::AmbiguousTenant {
                        sources: vec!["a", "b"],
                    }),
                    Behaviour::Panics => panic!("the chain must not run for a central host"),
                }
            })
        }
    }

    fn identification(behaviour: Behaviour) -> (Identification, Arc<AtomicUsize>) {
        let calls = Arc::new(AtomicUsize::new(0));
        let resolver: Arc<dyn Resolver> = Arc::new(Fake {
            behaviour,
            calls: Arc::clone(&calls),
        });
        let chain = ResolverChain::try_new(vec![resolver]).unwrap();
        let hosts = HostPolicy::new(vec![DomainName::parse("app.test").unwrap()]);
        (Identification::new(chain, Arc::new(hosts)), calls)
    }

    async fn identify(behaviour: Behaviour, host: &str) -> Result<Identified, TenancyError> {
        identification(behaviour)
            .0
            .identify(&mut request(host))
            .await
    }

    fn ready(id: &'static str) -> Behaviour {
        Behaviour::Tenant(id, TenantStatus::Ready)
    }

    #[tokio::test]
    async fn exact_central_host_is_central_without_running_the_chain() {
        let (identification, calls) = identification(Behaviour::Panics);
        for host in ["app.test", "APP.test", "app.test:8000", "app.test."] {
            let outcome = identification.identify(&mut request(host)).await;
            assert!(
                matches!(outcome, Ok(Identified::Central)),
                "{host}: {outcome:?}"
            );
        }
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn unparsable_host_is_not_found_never_central() {
        let (identification, calls) = identification(ready("acme"));
        let empty = laravel::axum::http::Request::builder()
            .uri("/")
            .header("host", "")
            .body(laravel::axum::body::Body::empty())
            .unwrap();
        let mut requests = vec![
            request("[::1]"),
            request("[::1]:8000"),
            request("evil.test:@app.test"),
            request("a_b.app.test"),
            request("a..app.test"),
            request("-a.app.test"),
            laravel::http::Request::from_http(empty),
            without_host(),
        ];
        requests.push(request("app.test.."));
        for request in &mut requests {
            let outcome = identification.identify(request).await;
            assert!(
                matches!(outcome, Err(TenancyError::TenantNotFound)),
                "{}: {outcome:?}",
                request.host()
            );
        }
        // None of these reached a resolver that would have answered `acme`.
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn unknown_host_is_not_found() {
        for host in [
            "unknown.example.test",
            "127.0.0.1",
            "localhost",
            "evilapp.test",
            "app.test.evil.com",
        ] {
            let outcome = identification(Behaviour::Nothing)
                .0
                .identify(&mut request(host))
                .await;
            assert!(
                matches!(outcome, Err(TenancyError::TenantNotFound)),
                "{host}: {outcome:?}"
            );
        }
    }

    #[tokio::test]
    async fn ready_tenant_is_returned() {
        let outcome = identify(ready("acme"), "acme.app.test").await.unwrap();
        match outcome {
            Identified::Tenant(tenant) => assert_eq!(tenant.id.as_str(), "acme"),
            Identified::Central => panic!("a ready tenant must not be central"),
        }
    }

    #[tokio::test]
    async fn deleted_tenant_is_not_found() {
        let outcome = identify(
            Behaviour::Tenant("acme", TenantStatus::Deleted),
            "acme.app.test",
        )
        .await;
        assert!(
            matches!(outcome, Err(TenancyError::TenantNotFound)),
            "{outcome:?}"
        );
    }

    #[tokio::test]
    async fn suspended_is_refused_as_suspended_by_default() {
        let outcome = identify(
            Behaviour::Tenant("acme", TenantStatus::Suspended),
            "acme.app.test",
        )
        .await;
        assert!(
            matches!(outcome, Err(TenancyError::TenantSuspended)),
            "{outcome:?}"
        );
    }

    #[tokio::test]
    async fn pending_provisioning_and_failed_are_unavailable() {
        for status in [
            TenantStatus::Pending,
            TenantStatus::Provisioning,
            TenantStatus::Failed,
        ] {
            let outcome = identify(Behaviour::Tenant("acme", status), "acme.app.test").await;
            match outcome {
                Err(TenancyError::TenantUnavailable { status: seen }) => assert_eq!(seen, status),
                other => panic!("{status}: {other:?}"),
            }
        }
    }

    #[tokio::test]
    async fn only_ready_is_served() {
        for status in TenantStatus::ALL {
            let outcome = identify(Behaviour::Tenant("acme", status), "acme.app.test").await;
            assert_eq!(
                matches!(outcome, Ok(Identified::Tenant(_))),
                status.is_ready(),
                "{status}"
            );
        }
    }

    #[tokio::test]
    async fn ambiguous_chain_result_propagates_as_ambiguous() {
        let outcome = identify(Behaviour::Disagree, "acme.app.test").await;
        assert!(
            matches!(outcome, Err(TenancyError::AmbiguousTenant { .. })),
            "{outcome:?}"
        );
    }

    #[tokio::test]
    async fn central_subdomain_without_a_tenant_is_not_found() {
        for host in ["nope.app.test", "a.b.app.test"] {
            let outcome = identify(Behaviour::Nothing, host).await;
            assert!(
                matches!(outcome, Err(TenancyError::TenantNotFound)),
                "{host}: {outcome:?}"
            );
        }
    }

    #[tokio::test]
    async fn a_forwarded_host_is_whatever_request_host_says() {
        // Without the kernel in front, `Request::host` honours `X-Forwarded-Host`: the
        // identification must follow `host()` and nothing else (the kernel strips the header of
        // an untrusted peer before any middleware runs; see tests/identification.rs).
        let (identification, _) = identification(ready("acme"));
        let outcome = identification
            .identify(&mut forwarded("evil.test", "app.test"))
            .await;
        assert!(matches!(outcome, Ok(Identified::Central)), "{outcome:?}");
    }

    #[tokio::test]
    async fn an_ambiguous_host_is_400_before_any_resolver_or_central_check() {
        let (identification, calls) = identification(ready("acme"));
        for mut request in [
            raw("/", &["acme.app.test", "app.test"]),
            raw("http://acme.app.test/", &["app.test"]),
            raw("http://app.test/", &["acme.app.test"]),
            forwarded("app.test", "evil.app.test, acme.app.test"),
            forwarded_lines("app.test", &["evil.app.test", "acme.app.test"]),
        ] {
            let outcome = identification.identify(&mut request).await;
            assert!(
                matches!(outcome, Err(TenancyError::AmbiguousTenant { .. })),
                "{outcome:?}"
            );
        }
        assert_eq!(calls.load(Ordering::SeqCst), 0, "no resolver may run");
    }
}
