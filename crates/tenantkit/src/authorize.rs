//! [`Authorizer`]: whether a request may use the tenant it claims.
//!
//! The host of a request is checked by the framework and by the proxy in front of it, so a
//! host-based resolver is *trusted*. A header or a path is whatever the client typed, so the
//! tenant it names is only a claim until an [`Authorizer`] allowed it. Nothing enters the
//! tenant's scope before that.

use laravel::http::Request;

use crate::error::TenancyError;
use crate::tenant::Tenant;
use crate::util::BoxFuture;

/// The answer of an [`Authorizer`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Authorization {
    /// The request may run as this tenant.
    Allow,
    /// Somebody is logged in but may not use this tenant: 403.
    Deny,
    /// Nobody is logged in: 401.
    Unauthenticated,
}

/// Decides whether a request may run as the tenant it claims, typically "is the logged-in user
/// a member of this tenant".
///
/// # When it runs
///
/// [`ResolverChain`](crate::ResolverChain) calls it once per request, after the resolvers agreed
/// on a tenant, for a tenant that only untrusted resolvers named (and for every tenant with
/// [`authorize_trusted_resolutions`](crate::ResolverChainBuilder::authorize_trusted_resolutions)).
/// The [`identify_tenant`](crate::identify_tenant) middleware calls it in **central** context:
/// the default connection is the central database and there is no current tenant. It does not
/// run for a `deleted` tenant (404). It does run for a suspended or pending tenant, so that
/// only somebody who may use the tenant learns its state.
///
/// An error propagates as the response and no tenant scope is entered. No answer is cached.
///
/// # The logged-in user
///
/// Attach the authentication middleware **before** `identify_tenant`:
/// `.middleware((Authenticate, identify_tenant))`. Without a session and without a request
/// guard, `request.user()` fails with a server error.
///
/// The request is mutable so that an authorizer can run a
/// [`RequestGuard`](laravel::auth::RequestGuard) itself.
///
/// # Example
///
/// ```no_run
/// # #[cfg(any(feature = "postgres", feature = "sqlite"))]
/// # mod app {
/// use laravel::db;
/// use laravel::http::Request;
/// use tenantkit::util::BoxFuture;
/// use tenantkit::{Authorization, Authorizer, TenancyError, Tenant};
///
/// #[derive(Clone, laravel::auth::Authenticatable)]
/// pub struct User {
///     pub id: i64,
///     pub password: Option<laravel::hash::PasswordHash>,
///     pub remember_token: Option<laravel::auth::RememberToken>,
/// }
///
/// pub struct Members;
///
/// impl Authorizer for Members {
///     fn authorize<'a>(
///         &'a self,
///         request: &'a mut Request,
///         tenant: &'a Tenant,
///     ) -> BoxFuture<'a, Result<Authorization, TenancyError>> {
///         Box::pin(async move {
///             let Some(user) = request.user::<User>().await? else {
///                 return Ok(Authorization::Unauthenticated);
///             };
///             let (user_id, tenant_id) = (user.id, tenant.id.as_str());
///             let found = db::query!(
///                 "SELECT COUNT(*) FROM tenant_user WHERE user_id = {user_id} AND tenant_id = {tenant_id}"
///             )
///             .scalar::<i64>()
///             .await?;
///             Ok(if found.unwrap_or(0) > 0 {
///                 Authorization::Allow
///             } else {
///                 Authorization::Deny
///             })
///         })
///     }
/// }
/// # }
/// # fn main() {}
/// ```
pub trait Authorizer: Send + Sync + 'static {
    /// Whether `request` may run as `tenant`.
    fn authorize<'a>(
        &'a self,
        request: &'a mut Request,
        tenant: &'a Tenant,
    ) -> BoxFuture<'a, Result<Authorization, TenancyError>>;
}
