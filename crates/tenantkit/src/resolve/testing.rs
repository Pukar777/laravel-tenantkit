//! Test helpers shared by the unit tests of this module tree.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use laravel::http::Request;

/// A request with this `Host` header and no `X-Forwarded-*` headers, built without an
/// application (`Request::host` only reads headers and the URI).
pub(crate) fn request(host: &str) -> Request {
    build(Some(host), None)
}

/// A request with a `Host` header and an `X-Forwarded-Host` header, exactly as they would reach
/// a handler when the kernel did NOT strip the forwarded header (a trusted proxy).
pub(crate) fn forwarded(host: &str, forwarded_host: &str) -> Request {
    build(Some(host), Some(forwarded_host))
}

/// A request with no `Host` header at all.
pub(crate) fn without_host() -> Request {
    build(None, None)
}

/// A request with every value in `hosts` as its own `Host` header and `uri` as its target
/// (absolute form when it carries an authority).
pub(crate) fn raw(uri: &str, hosts: &[&str]) -> Request {
    let mut builder = laravel::axum::http::Request::builder().uri(uri);
    for host in hosts {
        builder = builder.header("host", *host);
    }
    Request::from_http(builder.body(laravel::axum::body::Body::empty()).unwrap())
}

/// A request with a `Host` header and every value in `lines` as its own `X-Forwarded-Host`
/// header line, as a trusted proxy would pass them on.
pub(crate) fn forwarded_lines(host: &str, lines: &[&str]) -> Request {
    let mut builder = laravel::axum::http::Request::builder()
        .uri("/")
        .header("host", host);
    for line in lines {
        builder = builder.header("x-forwarded-host", *line);
    }
    Request::from_http(builder.body(laravel::axum::body::Body::empty()).unwrap())
}

fn build(host: Option<&str>, forwarded_host: Option<&str>) -> Request {
    let mut builder = laravel::axum::http::Request::builder().uri("/");
    if let Some(host) = host {
        builder = builder.header("host", host);
    }
    if let Some(forwarded_host) = forwarded_host {
        builder = builder.header("x-forwarded-host", forwarded_host);
    }
    Request::from_http(builder.body(laravel::axum::body::Body::empty()).unwrap())
}

#[cfg(any(feature = "postgres", feature = "mysql", feature = "sqlite"))]
pub(crate) use repository::FakeRepository;

#[cfg(any(feature = "postgres", feature = "mysql", feature = "sqlite"))]
mod repository {
    use std::collections::HashMap;
    use std::sync::Mutex;

    use crate::domain::DomainName;
    use crate::error::TenancyError;
    use crate::id::TenantId;
    use crate::repository::TenantRepository;
    use crate::status::TenantStatus;
    use crate::tenant::{NewTenant, Tenant};
    use crate::util::BoxFuture;

    /// An in-memory [`TenantRepository`]. Only `find` and `find_by_domain` work; every other
    /// method is a configuration error, so a resolver that calls anything else is caught.
    #[derive(Default)]
    pub(crate) struct FakeRepository {
        tenants: Mutex<HashMap<TenantId, Tenant>>,
        domains: Mutex<HashMap<DomainName, TenantId>>,
        failing: bool,
        /// When set, `find` answers with this tenant whatever id it is asked for.
        liar: Option<Tenant>,
    }

    impl FakeRepository {
        /// A repository whose every lookup fails, to prove a code path never reaches it or that
        /// an outage is an error.
        pub(crate) fn failing() -> Self {
            Self {
                failing: true,
                ..Self::default()
            }
        }

        /// A repository that answers every `find` with tenant `id`: a corrupted or confused
        /// registry that must never make a request run as the wrong tenant.
        pub(crate) fn lying_with(id: &str) -> Self {
            Self {
                liar: Some(Tenant::for_tests(id)),
                ..Self::default()
            }
        }

        pub(crate) fn with_tenant(self, id: &str, status: TenantStatus) -> Self {
            let mut tenant = Tenant::for_tests(id);
            tenant.status = status;
            self.tenants
                .lock()
                .unwrap()
                .insert(tenant.id.clone(), tenant);
            self
        }

        pub(crate) fn with_domain(self, domain: &str, id: &str) -> Self {
            self.domains.lock().unwrap().insert(
                DomainName::parse(domain).unwrap(),
                TenantId::parse(id).unwrap(),
            );
            self
        }

        fn unused<T>() -> BoxFuture<'static, Result<T, TenancyError>> {
            Box::pin(async { Err(TenancyError::Config("unused".into())) })
        }

        fn outage() -> TenancyError {
            TenancyError::Database("the central connection is not available".into())
        }
    }

    impl TenantRepository for FakeRepository {
        fn find<'a>(
            &'a self,
            id: &'a TenantId,
        ) -> BoxFuture<'a, Result<Option<Tenant>, TenancyError>> {
            Box::pin(async move {
                if self.failing {
                    return Err(Self::outage());
                }
                if let Some(liar) = &self.liar {
                    return Ok(Some(liar.clone()));
                }
                Ok(self.tenants.lock().unwrap().get(id).cloned())
            })
        }

        fn find_by_domain<'a>(
            &'a self,
            domain: &'a DomainName,
        ) -> BoxFuture<'a, Result<Option<Tenant>, TenancyError>> {
            Box::pin(async move {
                if self.failing {
                    return Err(Self::outage());
                }
                let id = self.domains.lock().unwrap().get(domain).cloned();
                Ok(id.and_then(|id| self.tenants.lock().unwrap().get(&id).cloned()))
            })
        }

        fn all(&self) -> BoxFuture<'_, Result<Vec<Tenant>, TenancyError>> {
            Self::unused()
        }

        fn domains_of<'a>(
            &'a self,
            _id: &'a TenantId,
        ) -> BoxFuture<'a, Result<Vec<DomainName>, TenancyError>> {
            Self::unused()
        }

        fn create<'a>(
            &'a self,
            _tenant: &'a NewTenant,
            _domains: &'a [DomainName],
        ) -> BoxFuture<'a, Result<Tenant, TenancyError>> {
            Self::unused()
        }

        fn add_domain<'a>(
            &'a self,
            _id: &'a TenantId,
            _domain: &'a DomainName,
        ) -> BoxFuture<'a, Result<(), TenancyError>> {
            Self::unused()
        }

        fn transition<'a>(
            &'a self,
            _id: &'a TenantId,
            _from: TenantStatus,
            _to: TenantStatus,
        ) -> BoxFuture<'a, Result<bool, TenancyError>> {
            Self::unused()
        }
    }
}
