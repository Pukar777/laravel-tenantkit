//! The central tenant registry: the [`TenantRepository`] trait and its SQL implementation.
//!
//! Every query goes through an explicitly named central connection, never the default one, so a
//! repository works unchanged while a tenant scope is active.

mod sql;

pub use sql::SqlTenantRepository;

use crate::domain::DomainName;
use crate::error::TenancyError;
use crate::id::TenantId;
use crate::status::TenantStatus;
use crate::tenant::{NewTenant, Tenant};
use crate::util::BoxFuture;

/// Reads and writes the central `tenants` and `domains` tables.
///
/// Every method can fail with [`TenancyError::Database`] when the central connection cannot be
/// resolved, a query fails, or a stored value is not one this crate writes. The text of that
/// error never contains a connection URL.
pub trait TenantRepository: Send + Sync + 'static {
    /// The tenant with this id, whatever its status, or `None`.
    fn find<'a>(&'a self, id: &'a TenantId) -> BoxFuture<'a, Result<Option<Tenant>, TenancyError>>;

    /// The tenant that owns this domain, whatever its status (deleted tenants included: the
    /// caller decides what a status means), or `None`.
    fn find_by_domain<'a>(
        &'a self,
        domain: &'a DomainName,
    ) -> BoxFuture<'a, Result<Option<Tenant>, TenancyError>>;

    /// Every tenant, ordered by id.
    fn all(&self) -> BoxFuture<'_, Result<Vec<Tenant>, TenancyError>>;

    /// The domains of a tenant, ordered by name. Empty for an unknown tenant.
    fn domains_of<'a>(
        &'a self,
        id: &'a TenantId,
    ) -> BoxFuture<'a, Result<Vec<DomainName>, TenancyError>>;

    /// Inserts the tenant as `pending` together with its domains, in one central transaction.
    /// Nothing is written when it fails.
    ///
    /// # Errors
    ///
    /// [`TenancyError::AlreadyExists`] when the id is taken, [`TenancyError::DomainTaken`] when
    /// a domain is already assigned (or listed twice), [`TenancyError::Database`] otherwise.
    fn create<'a>(
        &'a self,
        tenant: &'a NewTenant,
        domains: &'a [DomainName],
    ) -> BoxFuture<'a, Result<Tenant, TenancyError>>;

    /// Attaches a domain to an existing tenant.
    ///
    /// # Errors
    ///
    /// [`TenancyError::TenantNotFound`] for an unknown tenant, [`TenancyError::DomainTaken`]
    /// when the domain is already assigned, [`TenancyError::Database`] otherwise.
    fn add_domain<'a>(
        &'a self,
        id: &'a TenantId,
        domain: &'a DomainName,
    ) -> BoxFuture<'a, Result<(), TenancyError>>;

    /// Compare-and-set of the status: `UPDATE .. WHERE id = ? AND status = from`. Returns
    /// `Ok(true)` when exactly one row changed and `Ok(false)` when the tenant is unknown or
    /// not in `from` any more.
    ///
    /// # Errors
    ///
    /// [`TenancyError::InvalidTransition`] when `from -> to` is not allowed by
    /// [`TenantStatus::can_transition_to`], raised before any query;
    /// [`TenancyError::Database`] otherwise.
    fn transition<'a>(
        &'a self,
        id: &'a TenantId,
        from: TenantStatus,
        to: TenantStatus,
    ) -> BoxFuture<'a, Result<bool, TenancyError>>;
}
