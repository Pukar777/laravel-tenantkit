//! [`PathResolver`]: the tenant id as the first segment of the path, `/{tenant}/...`.

use std::sync::Arc;

use laravel::http::Request;

use super::{Resolution, Resolver, lookup};
use crate::error::TenancyError;
use crate::id::TenantId;
use crate::repository::{Direct, Lookup, TenantRepository};
use crate::util::BoxFuture;

/// The name of this resolver in [`Resolution::source`].
const NAME: &str = "path";

/// Resolves a tenant from the first segment of the request path, on routes under `/{tenant}`.
///
/// **Untrusted**: the client writes the path, so a [`ResolverChain`](crate::ResolverChain)
/// takes this resolver only together with an [`Authorizer`](crate::Authorizer).
///
/// It reads the path only, never the query or the fragment, and does **not** percent-decode it:
/// `/%61cme` names no tenant. The router decodes route parameters, so reading the raw text can
/// only miss a tenant, never pick another one.
///
/// # Which routes it reads
///
/// Only those whose pattern starts with the whole segment `/{tenant}`, such as
/// `prefix("/{tenant}")` or `prefix("{tenant}")`, their group fallback included. It does not read
/// `/api/{tenant}/..` (API routes get the `/api` prefix by default), `{account}`, `{tenant?}`,
/// `{tenant:slug}`, `{*tenant}` or the root fallback. So a tenant whose id equals a route segment
/// claims nothing on that route.
///
/// It needs the matched route, so [`identify_tenant`](crate::identify_tenant) must be **route**
/// middleware. Where no route has matched, as in global middleware, the resolver fails with
/// [`TenancyError::PathWithoutRoute`] (500) rather than ignore the path.
///
/// The request is not rewritten. Register the tenant routes under a `{tenant}` prefix, with the
/// authentication before [`identify_tenant`](crate::identify_tenant):
///
/// ```no_run
/// use laravel::auth::Authenticate;
/// use laravel::prelude::*;
/// use tenantkit::identify_tenant;
///
/// async fn show(Params((_tenant, id)): Params<(String, u64)>) -> laravel::Result<String> {
///     // The scope, not the path parameter, says which tenant this is.
///     Ok(format!("{}: {id}", tenantkit::tenancy::current()?.id))
/// }
///
/// fn routes(route: &mut Router) {
///     route
///         .prefix("/{tenant}")
///         .middleware((Authenticate, identify_tenant))
///         .group(|route| {
///             route.get("/projects/{id}", show);
///         });
/// }
/// # fn main() {}
/// ```
///
/// `{tenant}` is a real route parameter, so a handler that reads other parameters takes a tuple
/// or a struct that includes it.
pub struct PathResolver {
    repo: Arc<dyn Lookup>,
}

impl PathResolver {
    /// A resolver over `repo`.
    #[must_use]
    pub fn new(repo: Arc<dyn TenantRepository>) -> Self {
        Self::over(Arc::new(Direct(repo)))
    }

    /// A resolver over the provider's lookups, which may be cached.
    pub(crate) fn over(repo: Arc<dyn Lookup>) -> Self {
        Self { repo }
    }

    /// The tenant id in the first segment of `path` and the path after it, which starts with
    /// `/` (`/acme` gives `/`). `None` when the first segment is not a valid [`TenantId`], or
    /// `path` does not start with `/`. It says nothing about whether such a tenant exists.
    #[must_use]
    pub fn split(path: &str) -> Option<(TenantId, &str)> {
        let rest = path.strip_prefix('/')?;
        let (segment, remaining) = match rest.find('/') {
            Some(end) => rest.split_at(end),
            None => (rest, "/"),
        };
        TenantId::parse(segment).ok().map(|id| (id, remaining))
    }
}

/// The route segment under which a path names a tenant.
const PREFIX: &str = "/{tenant}";

/// The tenant id that `path` claims on a route with `pattern`: its first segment, raw, and only
/// when the pattern starts with the **whole** segment `{tenant}`. Anywhere else the segment is
/// an ordinary part of the path, so a tenant cannot take over a route by its id.
fn claimed(pattern: Option<&str>, path: &str) -> Option<TenantId> {
    let rest = pattern?.strip_prefix(PREFIX)?;
    if !(rest.is_empty() || rest.starts_with('/')) {
        return None;
    }
    PathResolver::split(path).map(|(id, _)| id)
}

impl PathResolver {
    /// The tenant claimed by `path` on the matched route's `pattern`. No matched route is an
    /// error and not "no claim": a path that disagrees with the host must not go unnoticed.
    async fn find(
        &self,
        pattern: Option<&str>,
        path: &str,
    ) -> Result<Option<Resolution>, TenancyError> {
        if pattern.is_none() {
            tracing::error!(
                "the path resolver found no matched route: with a path resolver, \
                 identify_tenant must be route middleware, not global middleware"
            );
            return Err(TenancyError::PathWithoutRoute);
        }
        match claimed(pattern, path) {
            Some(id) => lookup(self.repo.as_ref(), id, NAME).await,
            None => Ok(None),
        }
    }
}

impl Resolver for PathResolver {
    fn name(&self) -> &'static str {
        NAME
    }

    fn trusted(&self) -> bool {
        false
    }

    fn resolve<'a>(
        &'a self,
        request: &'a Request,
    ) -> BoxFuture<'a, Result<Option<Resolution>, TenancyError>> {
        let pattern = request.current_route().map(|route| route.uri());
        Box::pin(self.find(pattern, request.path()))
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]
    use std::sync::Arc;

    use super::{PathResolver, claimed};
    use crate::error::TenancyError;
    use crate::resolve::testing::{FakeRepository, raw};
    use crate::resolve::{Resolution, Resolver};
    use crate::status::TenantStatus;

    fn registry() -> FakeRepository {
        FakeRepository::default().with_tenant("acme", TenantStatus::Ready)
    }

    /// What the resolver finds for `uri` on a route under `/{tenant}`.
    async fn resolve(repo: FakeRepository, uri: &str) -> Result<Option<Resolution>, TenancyError> {
        let request = raw(uri, &["api.example.test"]);
        PathResolver::new(Arc::new(repo))
            .find(Some("/{tenant}/{fallback}"), request.path())
            .await
    }

    fn split(path: &str) -> Option<(String, &str)> {
        PathResolver::split(path).map(|(id, rest)| (id.to_string(), rest))
    }

    #[test]
    fn split_takes_the_first_segment_and_keeps_the_rest() {
        let cases = [
            ("/acme", "/"),
            ("/acme/", "/"),
            ("/acme/projects/7", "/projects/7"),
            ("/acme//x", "//x"),
        ];
        for (path, rest) in cases {
            assert_eq!(split(path), Some(("acme".to_owned(), rest)), "{path}");
        }
    }

    #[test]
    fn split_refuses_anything_that_is_not_an_id_as_written() {
        for path in [
            "",
            "/",
            "//acme",
            "acme",
            "*",
            "/.",
            "/..",
            "/../acme",
            "/%61cme",
            "/acme%2Fx",
            "/acme%00",
            "/ACME",
            "/ac",
            "/acme;x",
            "/ acme",
            "/acme ",
        ] {
            assert_eq!(split(path), None, "{path:?}");
        }
    }

    #[test]
    fn claimed_reads_the_segment_only_under_a_tenant_prefix() {
        let claim = |pattern, path| claimed(Some(pattern), path).map(|id| id.to_string());
        for pattern in ["/{tenant}", "/{tenant}/x", "/{tenant}/{fallback}"] {
            assert_eq!(
                claim(pattern, "/acme/x").as_deref(),
                Some("acme"),
                "{pattern}"
            );
        }
        for pattern in [
            "/",
            "/login",
            "/{fallback}",
            "/{account}",
            "/{account}/x",
            "/{tenant?}",
            "/{tenant:slug}",
            "/{*tenant}",
            "/{tenants}",
            "/{tenant}x",
            "/t-{tenant}",
            "/api/{tenant}",
            "/api/{tenant}/x",
            "{tenant}",
        ] {
            assert_eq!(claim(pattern, "/acme/x"), None, "{pattern}");
        }
        // The segment is the raw text of the path.
        assert_eq!(claim("/{tenant}/x", "/%61cme/x"), None);
        assert_eq!(claimed(None, "/acme"), None);
    }

    #[tokio::test]
    async fn the_query_is_never_read() {
        for uri in ["/?tenant=acme", "/?/acme", "/x?/acme", "/x?tenant=/acme/"] {
            let outcome = resolve(registry(), uri).await;
            assert!(matches!(outcome, Ok(None)), "{uri}: {outcome:?}");
        }
        let found = resolve(registry(), "/acme/x?tenant=globex").await;
        assert_eq!(found.unwrap().unwrap().source, "path");
    }

    #[tokio::test]
    async fn an_invalid_segment_never_reaches_the_repository() {
        let outcome = resolve(FakeRepository::failing(), "/%61cme").await;
        assert!(matches!(outcome, Ok(None)), "{outcome:?}");
    }

    #[tokio::test]
    async fn a_failing_lookup_is_an_error_not_a_miss() {
        let outcome = resolve(FakeRepository::failing(), "/acme").await;
        assert!(
            matches!(outcome, Err(TenancyError::Database(_))),
            "{outcome:?}"
        );
        assert!(!PathResolver::new(Arc::new(registry())).trusted());
    }
}
