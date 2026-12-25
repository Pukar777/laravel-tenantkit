//! The `identify_tenant`, `tenant_only` and `central_only` middleware.

use laravel::container::Inject;
use laravel::http::{Next, Request, Response, middleware};

use crate::identify::{Identification, Identified};
use crate::tenancy::{self, Tenancy};

/// Identifies the tenant of the request and runs the rest of the stack inside that tenant's
/// scope; a central host runs inside the explicit central scope. Identification itself, the
/// authorizer included, runs in central context: the tenant's scope is entered only afterwards.
///
/// # Where to attach it
///
/// * **Host resolvers only:** as global middleware (`middleware.append(identify_tenant)`),
///   after the framework's `TrustHosts`. `TenancyServiceProvider` does this.
/// * **With a header or path resolver, or with authorized host resolutions:** as **route**
///   middleware, after authentication:
///   `.middleware((Authenticate, identify_tenant))`. Global middleware runs before the session
///   and the authentication, so it cannot know who is asking. A route without this middleware
///   has **no tenant**, and its default connection is the central database. With a path
///   resolver, global middleware is a 500 (`TenancyError::PathWithoutRoute`): no route has
///   matched yet.
///
/// [`tenant_only`] and [`central_only`] go **after** it.
///
/// Any error of the identification is the response: 404 for an unknown tenant or a deleted one,
/// 401 or 403 when the authorizer does not allow a claimed tenant, 403 for a suspended one (503
/// with `TENANCY_SUSPENDED_STATUS=503`), 503 for any other tenant that is not `ready`, 400 for
/// ambiguous identification. A request that names no tenant is never served as central.
///
/// # Errors
///
/// The errors of [`Identification::identify`] and of [`Tenancy::run`].
#[middleware]
pub async fn identify_tenant(
    tenancy: Inject<Tenancy>,
    identification: Inject<Identification>,
    mut request: Request,
    next: Next,
) -> laravel::Result<Response> {
    let identified = tenancy
        .central(identification.identify(&mut request))
        .await??;
    match identified {
        Identified::Central => Ok(tenancy.central(next.run(request)).await?),
        Identified::Tenant(tenant) => Ok(tenancy.run(tenant, next.run(request)).await?),
    }
}

/// Route middleware: 404 unless a tenant scope is active.
///
/// It reads the scope and nothing else, so it never identifies a tenant. Attach it **after**
/// [`identify_tenant`]:
///
/// * host resolvers only (the provider installs `identify_tenant` globally):
///   `.middleware(tenant_only)`;
/// * gated: `.middleware((Authenticate, identify_tenant, tenant_only))`, or
///   `.middleware((Authenticate, identify_tenant))` on a group and `.middleware(tenant_only)` on
///   its routes (group middleware runs before route middleware).
///
/// `(tenant_only, identify_tenant)` is a 404 for every request. A route with neither
/// `tenant_only` nor [`central_only`] can run wherever identification puts it: a central host
/// reaches it in the central scope, and a gated route without `identify_tenant` has no scope.
///
/// # Errors
///
/// A 404 outside a tenant scope, which says nothing about tenants. With no scope at all it is
/// logged at `error` too, as `identify_tenant` did not run.
#[middleware]
pub async fn tenant_only(request: Request, next: Next) -> laravel::Result<Response> {
    if tenancy::try_current().is_none() {
        return Err(refused("tenant_only"));
    }
    Ok(next.run(request).await)
}

/// Route middleware: 404 unless the request is central, as
/// [`is_central`](crate::tenancy::is_central) says.
///
/// Like [`tenant_only`] it reads the scope and nothing else, and it goes **after**
/// [`identify_tenant`]; a gated central route needs `(identify_tenant, central_only)`. A route
/// with neither can be reached on a tenant host, in that tenant's scope.
///
/// # Errors
///
/// A 404 inside a tenant scope and with no scope at all; the latter is logged at `error` too.
#[middleware]
pub async fn central_only(request: Request, next: Next) -> laravel::Result<Response> {
    if !tenancy::is_central() {
        return Err(refused("central_only"));
    }
    Ok(next.run(request).await)
}

/// The refusal of `middleware`: a plain 404. The log line holds no request data.
fn refused(middleware: &'static str) -> laravel::Error {
    if tenancy::try_current().is_none() && !tenancy::is_central() {
        tracing::error!("{middleware} ran without identify_tenant before it");
    }
    laravel::abort(404)
}
