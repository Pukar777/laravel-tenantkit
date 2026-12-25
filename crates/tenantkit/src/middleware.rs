//! The `identify_tenant` middleware.

use laravel::container::Inject;
use laravel::http::{Next, Request, Response, middleware};

use crate::identify::{Identification, Identified};
use crate::tenancy::Tenancy;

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
///   has **no tenant**, and its default connection is the central database.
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
