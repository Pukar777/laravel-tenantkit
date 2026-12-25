//! The central tenant registry: the [`TenantRepository`] trait and its SQL implementation.
//!
//! Every query goes through an explicitly named central connection, never the default one, so a
//! repository works unchanged while a tenant scope is active.

mod cached;
mod entry;
mod fence;
mod lookup_store;
mod sql;

pub use sql::SqlTenantRepository;

pub(crate) use cached::{CachedLookup, Direct, Lookup};
pub(crate) use fence::FencedRepository;
pub(crate) use lookup_store::LookupStore;

use crate::domain::DomainName;
use crate::error::TenancyError;
use crate::id::TenantId;
use crate::provision::{ProvisioningState, ProvisioningStep};
use crate::status::TenantStatus;
use crate::tenant::{NewTenant, Tenant};
use crate::util::BoxFuture;

/// Reads and writes the central `tenants` and `domains` tables.
///
/// Every method can fail with [`TenancyError::Database`] when the central connection cannot be
/// resolved, a query fails, or a stored value is not one this crate writes. The text of that
/// error never contains a connection URL.
///
/// [`find`](Self::find) and [`find_by_domain`](Self::find_by_domain) decide who is served, so
/// both must return **current** data: not a lagging replica, and not a cache that outlives a
/// status change.
///
/// # The lookup cache
///
/// With `TENANCY_LOOKUP_CACHE_TTL` above 0 the provider binds a repository that **fences** the
/// cache: its reads are still uncached, and every write through it invalidates the cached
/// lookups. Only identification reads the cache. An application that binds its own
/// `dyn TenantRepository` cannot turn the cache on
/// ([`BootCheckError::LookupCacheRepositoryUnfenced`](crate::BootCheckError::LookupCacheRepositoryUnfenced)).
/// A change that does not go through the bound repository (raw SQL, another
/// [`SqlTenantRepository`]) must be followed by
/// [`invalidate_lookups`](Self::invalidate_lookups).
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

    /// Attaches a domain to an existing tenant that is not `deleted`: an implementation checks
    /// that in the same write, as for [`remove_domain`](Self::remove_domain).
    ///
    /// # Errors
    ///
    /// [`TenancyError::TenantNotFound`] for an unknown tenant, [`TenancyError::DomainsFrozen`]
    /// for a `deleted` one, [`TenancyError::DomainTaken`] when the domain is already assigned,
    /// [`TenancyError::Database`] otherwise.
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

    /// Detaches a domain from the tenant. `Ok(true)` when it was removed, `Ok(false)` when the
    /// tenant does not own it or is `deleted` (nothing is removed then). The domains of a deleted
    /// tenant stay reserved, so that no other tenant can take over its hosts: an implementation
    /// checks that in the same write.
    ///
    /// # Errors
    ///
    /// [`TenancyError::Unsupported`] by default, [`TenancyError::Database`] otherwise.
    fn remove_domain<'a>(
        &'a self,
        id: &'a TenantId,
        domain: &'a DomainName,
    ) -> BoxFuture<'a, Result<bool, TenancyError>> {
        let _ = (id, domain);
        unsupported()
    }

    /// Drops every cached tenant lookup. Call it after a change that did not go through this
    /// repository, raw SQL for example, **after** that change is committed. Inside a
    /// transaction on the central connection it drops them now and again after the commit.
    ///
    /// Without a lookup cache it does nothing and returns `Ok`.
    ///
    /// # Errors
    ///
    /// [`TenancyError::LookupCacheUnavailable`] when the cache could not be written: cached
    /// lookups may serve the old state for at most `TENANCY_LOOKUP_CACHE_TTL`.
    fn invalidate_lookups(&self) -> BoxFuture<'_, Result<(), TenancyError>> {
        Box::pin(async { Ok(()) })
    }

    /// Whether writes through this repository invalidate the lookup cache. Boot refuses a
    /// lookup cache over a repository that answers `false`, the default.
    fn fences_lookups(&self) -> bool {
        false
    }

    /// The provisioning columns of a tenant's row, or `None` for an unknown tenant.
    ///
    /// This method and the three below are what [`Provisioning`](crate::Provisioning) needs to
    /// create, resume and destroy tenants. Their default bodies refuse, so a repository that
    /// only serves lookups need not implement them. An implementation must make every write an
    /// atomic compare-and-set, or two runs could own one tenant.
    ///
    /// # Errors
    ///
    /// [`TenancyError::Unsupported`] by default, [`TenancyError::Database`] otherwise.
    fn provisioning_state<'a>(
        &'a self,
        id: &'a TenantId,
    ) -> BoxFuture<'a, Result<Option<ProvisioningState>, TenancyError>> {
        let _ = id;
        unsupported()
    }

    /// Claims the tenant for one run: only when its status and `attempts` are still those of
    /// `seen`, sets `provisioning`, adds one to `attempts`, clears the error and, if the row has
    /// no token yet, stores `new_token`. Returns the new state, or `None` when somebody else
    /// changed the row first.
    ///
    /// # Errors
    ///
    /// [`TenancyError::InvalidTransition`] unless `seen` is `pending`, `failed` or
    /// `provisioning` (a take-over), [`TenancyError::Unsupported`] by default,
    /// [`TenancyError::Database`] otherwise.
    fn claim_provisioning<'a>(
        &'a self,
        id: &'a TenantId,
        seen: &'a ProvisioningState,
        new_token: &'a str,
    ) -> BoxFuture<'a, Result<Option<ProvisioningState>, TenancyError>> {
        let _ = (id, seen, new_token);
        unsupported()
    }

    /// Records the step of the run that holds `claim`. `false`, with nothing written, when the
    /// claim does not own the tenant any more: the status, the token or `attempts` differ.
    ///
    /// # Errors
    ///
    /// [`TenancyError::Unsupported`] by default, [`TenancyError::Database`] otherwise.
    fn record_step<'a>(
        &'a self,
        id: &'a TenantId,
        claim: &'a ProvisioningState,
        step: ProvisioningStep,
    ) -> BoxFuture<'a, Result<bool, TenancyError>> {
        let _ = (id, claim, step);
        unsupported()
    }

    /// Ends the run that holds `claim`: `Ok` moves the tenant to `ready` and clears the step and
    /// error, `Err` moves it to `failed` and stores the text. `false` as for
    /// [`record_step`](Self::record_step).
    ///
    /// # Errors
    ///
    /// [`TenancyError::Unsupported`] by default, [`TenancyError::Database`] otherwise.
    fn finish_provisioning<'a>(
        &'a self,
        id: &'a TenantId,
        claim: &'a ProvisioningState,
        outcome: Result<(), &'a str>,
    ) -> BoxFuture<'a, Result<bool, TenancyError>> {
        let _ = (id, claim, outcome);
        unsupported()
    }
}

fn unsupported<'a, T: Send + 'a>() -> BoxFuture<'a, Result<T, TenancyError>> {
    Box::pin(async {
        Err(TenancyError::Unsupported(
            "this tenant repository cannot provision tenants".to_owned(),
        ))
    })
}
