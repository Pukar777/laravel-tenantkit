//! [`FencedRepository`]: the repository whose writes invalidate the lookup cache.
//!
//! The invalidation lives around the write, not in events or `after_write`, so that every
//! caller of the repository gets it.
//!
//! - A write that **removes access** (detaching a domain, a transition away from `ready`):
//!   `hold`, a new token, the write, a new token.
//! - Every other write: the write, a new token.
//!
//! The closing token is written whether the write succeeded or not, since a lost answer may
//! hide a commit, and after the commit when the caller holds a central transaction.

use std::sync::Arc;

use laravel::db;

use super::TenantRepository;
use super::lookup_store::{LookupStore, log_lost_invalidation};
use crate::domain::DomainName;
use crate::error::TenancyError;
use crate::gate::removes_access;
use crate::id::TenantId;
use crate::provision::{ProvisioningState, ProvisioningStep};
use crate::status::TenantStatus;
use crate::tenant::{NewTenant, Tenant};
use crate::util::BoxFuture;

type Answer<'a, T> = BoxFuture<'a, Result<T, TenancyError>>;

/// Reads go straight to `inner` and are never cached here.
pub(crate) struct FencedRepository {
    inner: Arc<dyn TenantRepository>,
    store: LookupStore,
    /// Name of the central connection.
    central: String,
}

impl FencedRepository {
    pub(crate) fn new(
        inner: Arc<dyn TenantRepository>,
        store: LookupStore,
        central: String,
    ) -> Self {
        Self {
            inner,
            store,
            central,
        }
    }

    /// Runs `write`, which has not started yet, inside the fence.
    fn fenced<'a, T: Send + 'a>(&'a self, removes: bool, write: Answer<'a, T>) -> Answer<'a, T> {
        Box::pin(async move {
            if removes {
                self.store.open().await;
            }
            let result = write.await;
            if !self.drop_entries_at_commit().await {
                self.store.close().await;
            }
            result
        })
    }

    /// Inside a central transaction, arranges for the entries to be dropped once it has
    /// committed, and says so. A rollback discards the arrangement with the write.
    async fn drop_entries_at_commit(&self) -> bool {
        let Ok(central) = db::connection(&self.central) else {
            return false;
        };
        if !central.in_transaction() {
            return false;
        }
        let store = self.store.clone();
        // A savepoint of the caller's transaction, which gives us a handle on it.
        let arranged = central
            .transaction(async |tx| {
                tx.after_commit(move || async move {
                    store.close().await;
                    Ok(())
                })
                .await
            })
            .await;
        match arranged {
            Ok(()) => true,
            Err(error) => {
                log_lost_invalidation(&error);
                false
            }
        }
    }
}

impl TenantRepository for FencedRepository {
    fn find<'a>(&'a self, id: &'a TenantId) -> Answer<'a, Option<Tenant>> {
        self.inner.find(id)
    }

    fn find_by_domain<'a>(&'a self, domain: &'a DomainName) -> Answer<'a, Option<Tenant>> {
        self.inner.find_by_domain(domain)
    }

    fn all(&self) -> Answer<'_, Vec<Tenant>> {
        self.inner.all()
    }

    fn domains_of<'a>(&'a self, id: &'a TenantId) -> Answer<'a, Vec<DomainName>> {
        self.inner.domains_of(id)
    }

    fn create<'a>(
        &'a self,
        tenant: &'a NewTenant,
        domains: &'a [DomainName],
    ) -> Answer<'a, Tenant> {
        self.fenced(false, self.inner.create(tenant, domains))
    }

    fn add_domain<'a>(&'a self, id: &'a TenantId, domain: &'a DomainName) -> Answer<'a, ()> {
        self.fenced(false, self.inner.add_domain(id, domain))
    }

    fn remove_domain<'a>(&'a self, id: &'a TenantId, domain: &'a DomainName) -> Answer<'a, bool> {
        self.fenced(true, self.inner.remove_domain(id, domain))
    }

    fn transition<'a>(
        &'a self,
        id: &'a TenantId,
        from: TenantStatus,
        to: TenantStatus,
    ) -> Answer<'a, bool> {
        let write = self.inner.transition(id, from, to);
        // A transition that is not allowed writes nothing.
        if !from.can_transition_to(to) {
            return write;
        }
        self.fenced(removes_access(from), write)
    }

    fn invalidate_lookups(&self) -> Answer<'_, ()> {
        Box::pin(async move {
            // Now, and once more after the caller's commit.
            self.drop_entries_at_commit().await;
            self.store.rotate().await.map_err(|error| {
                log_lost_invalidation(&error);
                TenancyError::LookupCacheUnavailable
            })
        })
    }

    fn fences_lookups(&self) -> bool {
        true
    }

    fn provisioning_state<'a>(&'a self, id: &'a TenantId) -> Answer<'a, Option<ProvisioningState>> {
        self.inner.provisioning_state(id)
    }

    fn claim_provisioning<'a>(
        &'a self,
        id: &'a TenantId,
        seen: &'a ProvisioningState,
        new_token: &'a str,
    ) -> Answer<'a, Option<ProvisioningState>> {
        self.fenced(false, self.inner.claim_provisioning(id, seen, new_token))
    }

    /// Changes only the provisioning step, which no lookup returns.
    fn record_step<'a>(
        &'a self,
        id: &'a TenantId,
        claim: &'a ProvisioningState,
        step: ProvisioningStep,
    ) -> Answer<'a, bool> {
        self.inner.record_step(id, claim, step)
    }

    fn finish_provisioning<'a>(
        &'a self,
        id: &'a TenantId,
        claim: &'a ProvisioningState,
        outcome: Result<(), &'a str>,
    ) -> Answer<'a, bool> {
        self.fenced(false, self.inner.finish_provisioning(id, claim, outcome))
    }
}
