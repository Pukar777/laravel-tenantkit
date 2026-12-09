//! The `identify_tenant` global middleware.

use laravel::container::Inject;
use laravel::http::{Next, Request, Response, middleware};

use crate::identify::{Identification, Identified};
use crate::tenancy::Tenancy;

/// Identifies the tenant of the request from its host and runs the rest of the stack inside that
/// tenant's scope; a central host runs inside the explicit central scope.
///
/// Register it as **global** middleware (`middleware.append(identify_tenant)`), after the
/// framework's `TrustHosts`. Any error of the identification is the response: 404 for an unknown
/// host or a deleted tenant, 503 for a tenant that is not `ready`, 400 for ambiguous
/// identification. A host that does not resolve is never served as central.
///
/// # Errors
///
/// The errors of [`Identification::identify`] and of [`Tenancy::run`].
#[middleware]
pub async fn identify_tenant(
    tenancy: Inject<Tenancy>,
    identification: Inject<Identification>,
    request: Request,
    next: Next,
) -> laravel::Result<Response> {
    match identification.identify(&request).await? {
        Identified::Central => Ok(tenancy.central(next.run(request)).await?),
        Identified::Tenant(tenant) => Ok(tenancy.run(tenant, next.run(request)).await?),
    }
}
