//! What identification asks: [`Lookup`], answered by the repository or through the lookup
//! cache.
//!
//! [`CachedLookup`] is deliberately **not** a
//! [`TenantRepository`]: code that needs the current row (`run_active`, the lifecycle,
//! provisioning, drop proofs, commands) asks for one, and so cannot be given the cache.

use std::sync::Arc;

use laravel::db;

use super::TenantRepository;
use super::entry::{self, Asked, Kind};
use super::lookup_store::{LookupStore, domain_key, id_key, warn};
use crate::domain::DomainName;
use crate::error::TenancyError;
use crate::id::TenantId;
use crate::tenant::Tenant;
use crate::util::BoxFuture;

type Found<'a> = BoxFuture<'a, Result<Option<Tenant>, TenancyError>>;

/// The two lookups that identify a tenant.
pub(crate) trait Lookup: Send + Sync {
    fn find<'a>(&'a self, id: &'a TenantId) -> Found<'a>;

    fn find_by_domain<'a>(&'a self, domain: &'a DomainName) -> Found<'a>;
}

/// Every lookup goes to the repository.
pub(crate) struct Direct(pub(crate) Arc<dyn TenantRepository>);

impl Lookup for Direct {
    fn find<'a>(&'a self, id: &'a TenantId) -> Found<'a> {
        self.0.find(id)
    }

    fn find_by_domain<'a>(&'a self, domain: &'a DomainName) -> Found<'a> {
        self.0.find_by_domain(domain)
    }
}

/// Lookups answered from the cache when it holds a current answer.
pub(crate) struct CachedLookup {
    repository: Arc<dyn TenantRepository>,
    store: LookupStore,
    /// Name of the central connection.
    central: String,
}

impl CachedLookup {
    pub(crate) fn new(
        repository: Arc<dyn TenantRepository>,
        store: LookupStore,
        central: String,
    ) -> Self {
        Self {
            repository,
            store,
            central,
        }
    }

    /// Inside a central transaction the repository sees rows nobody else does, and rows that a
    /// rollback takes back: such an answer is neither taken from the cache nor put into it.
    fn in_transaction(&self) -> bool {
        db::connection(&self.central).is_ok_and(|central| central.in_transaction())
    }

    /// The cached answer for `key`, or the repository's, stored under the token that was read
    /// **before** the repository was asked. A cache failure never changes the answer.
    async fn answer(
        &self,
        kind: Kind,
        value: &str,
        key: String,
        from_repository: Found<'_>,
    ) -> Result<Option<Tenant>, TenancyError> {
        if self.in_transaction() {
            return from_repository.await;
        }
        let Some(snapshot) = self.store.read(&key).await else {
            return from_repository.await;
        };
        let Some(token) = snapshot.token else {
            self.store.add_token().await;
            return from_repository.await;
        };
        if snapshot.held {
            return from_repository.await;
        }
        let asked = Asked {
            kind,
            value,
            token: &token,
        };
        let cached = snapshot
            .entry
            .and_then(|sealed| entry::open(&sealed, asked));
        if let Some(cached) = cached {
            return Ok(cached);
        }
        let found = from_repository.await?;
        self.fill(&key, asked, found.as_ref()).await;
        Ok(found)
    }

    async fn fill(&self, key: &str, asked: Asked<'_>, found: Option<&Tenant>) {
        let ttl = match found {
            // A repository that answers for another tenant is refused later; never keep it.
            Some(tenant) if asked.kind == Kind::Id && tenant.id.as_str() != asked.value => return,
            Some(_) => self.store.ttl(),
            None => {
                let Some(ttl) = self.store.negative_ttl() else {
                    return;
                };
                if !self.store.negative_room(ttl).await {
                    return;
                }
                ttl
            }
        };
        match entry::seal(asked, found, ttl) {
            Ok(sealed) => self.store.put_entry(key, sealed, ttl).await,
            Err(error) => warn("a tenant lookup could not be encrypted", &error),
        }
    }
}

impl Lookup for CachedLookup {
    fn find<'a>(&'a self, id: &'a TenantId) -> Found<'a> {
        let from_repository = self.repository.find(id);
        Box::pin(self.answer(Kind::Id, id.as_str(), id_key(id), from_repository))
    }

    fn find_by_domain<'a>(&'a self, domain: &'a DomainName) -> Found<'a> {
        let from_repository = self.repository.find_by_domain(domain);
        Box::pin(self.answer(
            Kind::Domain,
            domain.as_str(),
            domain_key(domain),
            from_repository,
        ))
    }
}
