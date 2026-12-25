//! A repository double for the races and the lost answers, and a lifecycle built over it.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use tenantkit::util::BoxFuture;
use tenantkit::{
    ConnectionRegistry, DomainName, DropConfirmation, Lifecycle, NewTenant, Provisioner,
    Provisioning, ProvisioningState, ProvisioningStep, SqlTenantRepository, TenancyError, Tenant,
    TenantId, TenantMigrator, TenantRepository, TenantStatus,
};
use tokio::sync::{Barrier, Notify};

use super::common::db::CENTRAL;
use super::repo;

/// The central repository, which can stop two status writers until both have read, or lose the
/// answer of a status write it made.
pub(super) struct Wrapped {
    pub(super) inner: SqlTenantRepository,
    /// Two writers of a status, or claimers, wait here until both have read.
    pub(super) both_read: Option<Arc<Barrier>>,
    /// A status write is made and then answered with an error.
    pub(super) lose_the_answer: AtomicBool,
    /// A status write is not made and answers that the row had changed.
    pub(super) lose_the_race: AtomicBool,
    /// The tenant that is suspended right after `all` has listed it.
    pub(super) suspend_after_listing: Option<TenantId>,
    /// Stops the first `find` once it has read, until the test lets it go on.
    pub(super) stall: Mutex<Option<Stall>>,
    /// Stops the first status write before it is made, until the test lets it go on.
    pub(super) stall_write: Mutex<Option<Stall>>,
    /// Every `find` from now on fails.
    pub(super) fail_find: AtomicBool,
    /// Stops the first state read once it has read, until the test lets it go on.
    pub(super) stall_state: Mutex<Option<Stall>>,
    /// What the second state read answers instead of the truth.
    pub(super) second_state: Option<SecondState>,
    pub(super) state_reads: AtomicUsize,
    pub(super) finds: AtomicUsize,
}

/// A lie about the row, told to the second state read. The token stays the real one.
#[derive(Debug, Clone, Copy)]
pub(super) enum SecondState {
    Says(TenantStatus),
    NoRow,
    Fails,
}

/// A place where a call waits: `reached` is notified when it gets there; `go` lets it go on.
#[derive(Clone, Default)]
pub(super) struct Stall {
    pub(super) reached: Arc<Notify>,
    pub(super) go: Arc<Notify>,
}

impl Wrapped {
    pub(super) fn new(both_read: Option<Arc<Barrier>>) -> Self {
        Self {
            inner: repo(),
            both_read,
            lose_the_answer: AtomicBool::new(false),
            lose_the_race: AtomicBool::new(false),
            suspend_after_listing: None,
            stall: Mutex::new(None),
            stall_write: Mutex::new(None),
            fail_find: AtomicBool::new(false),
            stall_state: Mutex::new(None),
            second_state: None,
            state_reads: AtomicUsize::new(0),
            finds: AtomicUsize::new(0),
        }
    }

    async fn meet(&self) {
        if let Some(barrier) = &self.both_read {
            barrier.wait().await;
        }
    }
}

/// Stops here, once, when `place` holds a stall.
async fn wait_at(place: &Mutex<Option<Stall>>) {
    let stall = place.lock().unwrap().take();
    if let Some(stall) = stall {
        stall.wait().await;
    }
}

impl Stall {
    async fn wait(&self) {
        self.reached.notify_one();
        self.go.notified().await;
    }
}

impl TenantRepository for Wrapped {
    fn find<'a>(&'a self, id: &'a TenantId) -> BoxFuture<'a, Result<Option<Tenant>, TenancyError>> {
        Box::pin(async move {
            self.finds.fetch_add(1, Ordering::SeqCst);
            let found = self.inner.find(id).await;
            wait_at(&self.stall).await;
            if self.fail_find.load(Ordering::SeqCst) {
                return Err(TenancyError::Database("the read failed".to_owned()));
            }
            found
        })
    }

    fn find_by_domain<'a>(
        &'a self,
        domain: &'a DomainName,
    ) -> BoxFuture<'a, Result<Option<Tenant>, TenancyError>> {
        self.inner.find_by_domain(domain)
    }

    fn all(&self) -> BoxFuture<'_, Result<Vec<Tenant>, TenancyError>> {
        Box::pin(async move {
            let listed = self.inner.all().await?;
            if let Some(id) = &self.suspend_after_listing {
                let (from, to) = (TenantStatus::Ready, TenantStatus::Suspended);
                assert!(self.inner.transition(id, from, to).await?);
            }
            Ok(listed)
        })
    }

    fn domains_of<'a>(
        &'a self,
        id: &'a TenantId,
    ) -> BoxFuture<'a, Result<Vec<DomainName>, TenancyError>> {
        self.inner.domains_of(id)
    }

    fn create<'a>(
        &'a self,
        tenant: &'a NewTenant,
        domains: &'a [DomainName],
    ) -> BoxFuture<'a, Result<Tenant, TenancyError>> {
        self.inner.create(tenant, domains)
    }

    fn add_domain<'a>(
        &'a self,
        id: &'a TenantId,
        domain: &'a DomainName,
    ) -> BoxFuture<'a, Result<(), TenancyError>> {
        self.inner.add_domain(id, domain)
    }

    fn transition<'a>(
        &'a self,
        id: &'a TenantId,
        from: TenantStatus,
        to: TenantStatus,
    ) -> BoxFuture<'a, Result<bool, TenancyError>> {
        Box::pin(async move {
            self.meet().await;
            wait_at(&self.stall_write).await;
            if self.lose_the_race.load(Ordering::SeqCst) {
                return Ok(false);
            }
            let changed = self.inner.transition(id, from, to).await?;
            if self.lose_the_answer.load(Ordering::SeqCst) {
                return Err(TenancyError::Database("the connection was lost".to_owned()));
            }
            Ok(changed)
        })
    }

    fn provisioning_state<'a>(
        &'a self,
        id: &'a TenantId,
    ) -> BoxFuture<'a, Result<Option<ProvisioningState>, TenancyError>> {
        Box::pin(async move {
            let read = self.state_reads.fetch_add(1, Ordering::SeqCst) + 1;
            let state = self.inner.provisioning_state(id).await?;
            wait_at(&self.stall_state).await;
            if read == 2 && matches!(self.second_state, Some(SecondState::Fails)) {
                return Err(TenancyError::Database("the read failed".to_owned()));
            }
            Ok(match self.second_state {
                Some(SecondState::Says(status)) if read == 2 => {
                    state.map(|state| ProvisioningState { status, ..state })
                }
                Some(SecondState::NoRow) if read == 2 => None,
                _ => state,
            })
        })
    }

    fn claim_provisioning<'a>(
        &'a self,
        id: &'a TenantId,
        seen: &'a ProvisioningState,
        new_token: &'a str,
    ) -> BoxFuture<'a, Result<Option<ProvisioningState>, TenancyError>> {
        Box::pin(async move {
            self.meet().await;
            self.inner.claim_provisioning(id, seen, new_token).await
        })
    }

    fn record_step<'a>(
        &'a self,
        id: &'a TenantId,
        claim: &'a ProvisioningState,
        step: ProvisioningStep,
    ) -> BoxFuture<'a, Result<bool, TenancyError>> {
        self.inner.record_step(id, claim, step)
    }

    fn finish_provisioning<'a>(
        &'a self,
        id: &'a TenantId,
        claim: &'a ProvisioningState,
        outcome: Result<(), &'a str>,
    ) -> BoxFuture<'a, Result<bool, TenancyError>> {
        self.inner.finish_provisioning(id, claim, outcome)
    }
}

/// A lifecycle over the application's own services, with `repository` and `provisioner` in
/// their place.
pub(super) async fn lifecycle_over(
    repository: Arc<dyn TenantRepository>,
    provisioner: Arc<dyn Provisioner>,
) -> Lifecycle {
    let provisioning = provisioning_over(repository, provisioner).await;
    Lifecycle::new(Arc::new(provisioning), CENTRAL)
}

/// The same for the provisioning service alone, with destructive operations enabled.
pub(super) async fn provisioning_over(
    repository: Arc<dyn TenantRepository>,
    provisioner: Arc<dyn Provisioner>,
) -> Provisioning {
    let migrator = laravel::container::resolve::<TenantMigrator>()
        .await
        .unwrap();
    let registry = laravel::container::resolve::<ConnectionRegistry>()
        .await
        .unwrap();
    Provisioning::new(
        repository,
        provisioner,
        migrator.into(),
        registry.into(),
        true,
    )
}

pub(super) async fn provisioner() -> Arc<dyn Provisioner> {
    laravel::container::resolve::<dyn Provisioner>()
        .await
        .unwrap()
        .into()
}

/// What a chosen call of `exists` does instead of just answering.
pub(super) enum OnExists {
    Stall(Stall),
    /// Looks first, then waits, and answers what it saw before the wait.
    StallAfter(Stall),
    Fail,
}

/// The application's provisioner, watched: a chosen `exists` can wait or fail, `destroy` can
/// panic, and it is noted whether the tenant had a pool when `destroy` was called.
pub(super) struct Probed {
    inner: Arc<dyn Provisioner>,
    /// What the n-th `exists`, counted from 1, does.
    pub(super) on_exists: Option<(usize, OnExists)>,
    pub(super) panic_on_destroy: bool,
    /// Stops `create` once the storage is there.
    pub(super) after_create: Option<Stall>,
    exists_calls: AtomicUsize,
    pub(super) open_at_destroy: Mutex<Option<bool>>,
}

impl Probed {
    pub(super) async fn new() -> Self {
        Self {
            inner: provisioner().await,
            on_exists: None,
            panic_on_destroy: false,
            after_create: None,
            exists_calls: AtomicUsize::new(0),
            open_at_destroy: Mutex::new(None),
        }
    }
}

impl Provisioner for Probed {
    fn driver(&self) -> laravel::db::Driver {
        self.inner.driver()
    }

    fn create<'a>(&'a self, tenant: &'a Tenant) -> BoxFuture<'a, Result<(), TenancyError>> {
        Box::pin(async move {
            let created = self.inner.create(tenant).await;
            if let Some(stall) = &self.after_create {
                stall.wait().await;
            }
            created
        })
    }

    fn exists<'a>(&'a self, tenant: &'a Tenant) -> BoxFuture<'a, Result<bool, TenancyError>> {
        Box::pin(async move {
            let call = self.exists_calls.fetch_add(1, Ordering::SeqCst) + 1;
            match &self.on_exists {
                Some((nth, OnExists::Stall(stall))) if *nth == call => stall.wait().await,
                Some((nth, OnExists::Fail)) if *nth == call => {
                    return Err(TenancyError::Provisioning("injected failure".to_owned()));
                }
                _ => {}
            }
            let seen = self.inner.exists(tenant).await;
            if let Some((nth, OnExists::StallAfter(stall))) = &self.on_exists
                && *nth == call
            {
                stall.wait().await;
            }
            seen
        })
    }

    fn destroy<'a>(
        &'a self,
        tenant: &'a Tenant,
        confirm: &'a DropConfirmation,
    ) -> BoxFuture<'a, Result<(), TenancyError>> {
        Box::pin(async move {
            let registry = laravel::container::resolve::<ConnectionRegistry>()
                .await
                .unwrap();
            *self.open_at_destroy.lock().unwrap() = Some(registry.contains(&tenant.id));
            assert!(!self.panic_on_destroy, "the drop panics");
            self.inner.destroy(tenant, confirm).await
        })
    }
}
