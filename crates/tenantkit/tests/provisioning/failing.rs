//! The failure-injection seam: wrappers of the public traits a provisioning run goes through.
//! Each one records its calls and, when armed for its point, fails once (the run returns an
//! error) or hangs once (the test drops the run, which is what a crash leaves behind).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use laravel::db::{Driver, Migrations};
use tenantkit::util::BoxFuture;
use tenantkit::{
    DomainName, DropConfirmation, MigrationLock, NewTenant, Provisioner, Provisioning,
    ProvisioningState, ProvisioningStep, TenancyError, Tenant, TenantId, TenantMigrator,
    TenantRepository, TenantSeeder, TenantStatus,
};
use tokio::sync::Notify;

use super::common::harness::{Harness, tenant_migrations};

/// Where a run can be made to fail.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Point {
    Claim,
    Record(ProvisioningStep),
    BeforeCreate,
    AfterCreate,
    BeforeMigrate,
    AfterMigrate,
    Seed,
    Finish,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Mode {
    Error,
    Hang,
}

/// The calls the wrappers saw, and the one fault they inject.
#[derive(Default)]
pub(super) struct Probe {
    calls: Mutex<Vec<String>>,
    fault: Option<(Point, Mode)>,
    armed: AtomicBool,
    hung: Notify,
}

impl Probe {
    /// A probe that only records.
    pub(super) fn counting() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub(super) fn failing(point: Point, mode: Mode) -> Arc<Self> {
        Arc::new(Self {
            fault: Some((point, mode)),
            armed: AtomicBool::new(true),
            ..Self::default()
        })
    }

    pub(super) fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }

    pub(super) fn count(&self, call: &str) -> usize {
        self.calls().iter().filter(|seen| *seen == call).count()
    }

    pub(super) fn fired(&self) -> bool {
        self.fault.is_some() && !self.armed.load(Ordering::SeqCst)
    }

    fn saw(&self, call: &str) {
        self.calls.lock().unwrap().push(call.to_owned());
    }

    /// Fails or hangs when `point` is the armed one; `false` means "go on".
    async fn trips(&self, point: Point) -> bool {
        let Some((wanted, mode)) = self.fault else {
            return false;
        };
        if wanted != point || !self.armed.swap(false, Ordering::SeqCst) {
            return false;
        }
        if mode == Mode::Hang {
            self.hung.notify_one();
            std::future::pending::<()>().await;
        }
        true
    }

    /// Runs `run` until it hangs at the armed point, then drops it: a crash.
    pub(super) async fn crash<T: std::fmt::Debug>(&self, run: impl Future<Output = T>) {
        tokio::select! {
            outcome = run => panic!("the run ended instead of hanging: {outcome:?}"),
            () = self.hung.notified() => {}
            () = tokio::time::sleep(Duration::from_secs(30)) => panic!("the run never hung"),
        }
    }
}

fn injected() -> TenancyError {
    TenancyError::Provisioning("injected failure".to_owned())
}

/// The harness's provisioning service with every boundary wrapped in `probe`.
pub(super) fn probed(harness: &Harness, probe: &Arc<Probe>) -> Provisioning {
    probed_with(harness, probe, tenant_migrations())
}

pub(super) fn probed_with(
    harness: &Harness,
    probe: &Arc<Probe>,
    migrations: Migrations,
) -> Provisioning {
    let lock = Arc::new(Lock {
        inner: harness.lock(Duration::from_secs(5)),
        probe: probe.clone(),
    });
    let migrator = TenantMigrator::new(migrations, lock, harness.tenancy.clone());
    Provisioning::new(
        Arc::new(Repository {
            inner: harness.repo(),
            probe: probe.clone(),
        }),
        Arc::new(Storage {
            inner: harness.provisioner(),
            probe: probe.clone(),
        }),
        Arc::new(migrator),
        harness.registry.clone(),
        false,
    )
    .with_seeder(
        Arc::new(Seeder {
            probe: probe.clone(),
        }),
        harness.tenancy.clone(),
    )
}

pub(super) struct Storage {
    pub(super) inner: Arc<dyn Provisioner>,
    pub(super) probe: Arc<Probe>,
}

impl Provisioner for Storage {
    fn driver(&self) -> Driver {
        self.inner.driver()
    }

    fn create<'a>(&'a self, tenant: &'a Tenant) -> BoxFuture<'a, Result<(), TenancyError>> {
        Box::pin(async move {
            self.probe.saw("create");
            if self.probe.trips(Point::BeforeCreate).await {
                return Err(injected());
            }
            self.inner.create(tenant).await?;
            if self.probe.trips(Point::AfterCreate).await {
                return Err(injected());
            }
            Ok(())
        })
    }

    fn exists<'a>(&'a self, tenant: &'a Tenant) -> BoxFuture<'a, Result<bool, TenancyError>> {
        self.probe.saw("exists");
        self.inner.exists(tenant)
    }

    fn destroy<'a>(
        &'a self,
        tenant: &'a Tenant,
        confirm: &'a DropConfirmation,
    ) -> BoxFuture<'a, Result<(), TenancyError>> {
        self.probe.saw("destroy");
        self.inner.destroy(tenant, confirm)
    }
}

struct Lock {
    inner: Arc<dyn MigrationLock>,
    probe: Arc<Probe>,
}

impl MigrationLock for Lock {
    fn guard<'a>(
        &'a self,
        tenant: &'a Tenant,
        work: BoxFuture<'a, Result<usize, TenancyError>>,
    ) -> BoxFuture<'a, Result<usize, TenancyError>> {
        let wrapped: BoxFuture<'a, Result<usize, TenancyError>> = Box::pin(async move {
            self.probe.saw("migrate");
            if self.probe.trips(Point::BeforeMigrate).await {
                return Err(injected());
            }
            let ran = work.await?;
            if self.probe.trips(Point::AfterMigrate).await {
                return Err(injected());
            }
            Ok(ran)
        });
        self.inner.guard(tenant, wrapped)
    }
}

struct Seeder {
    probe: Arc<Probe>,
}

impl TenantSeeder for Seeder {
    fn seed<'a>(&'a self, _tenant: &'a Tenant) -> BoxFuture<'a, laravel::Result<()>> {
        Box::pin(async move {
            self.probe.saw("seed");
            if self.probe.trips(Point::Seed).await {
                return Err(laravel::Error::msg("injected failure"));
            }
            Ok(())
        })
    }
}

struct Repository {
    inner: Arc<dyn TenantRepository>,
    probe: Arc<Probe>,
}

impl TenantRepository for Repository {
    fn find<'a>(&'a self, id: &'a TenantId) -> BoxFuture<'a, Result<Option<Tenant>, TenancyError>> {
        self.inner.find(id)
    }

    fn find_by_domain<'a>(
        &'a self,
        domain: &'a DomainName,
    ) -> BoxFuture<'a, Result<Option<Tenant>, TenancyError>> {
        self.inner.find_by_domain(domain)
    }

    fn all(&self) -> BoxFuture<'_, Result<Vec<Tenant>, TenancyError>> {
        self.inner.all()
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
        self.inner.transition(id, from, to)
    }

    fn provisioning_state<'a>(
        &'a self,
        id: &'a TenantId,
    ) -> BoxFuture<'a, Result<Option<ProvisioningState>, TenancyError>> {
        self.inner.provisioning_state(id)
    }

    fn claim_provisioning<'a>(
        &'a self,
        id: &'a TenantId,
        seen: &'a ProvisioningState,
        new_token: &'a str,
    ) -> BoxFuture<'a, Result<Option<ProvisioningState>, TenancyError>> {
        Box::pin(async move {
            if self.probe.trips(Point::Claim).await {
                return Err(injected());
            }
            self.inner.claim_provisioning(id, seen, new_token).await
        })
    }

    fn record_step<'a>(
        &'a self,
        id: &'a TenantId,
        claim: &'a ProvisioningState,
        step: ProvisioningStep,
    ) -> BoxFuture<'a, Result<bool, TenancyError>> {
        Box::pin(async move {
            if self.probe.trips(Point::Record(step)).await {
                return Err(injected());
            }
            self.inner.record_step(id, claim, step).await
        })
    }

    fn finish_provisioning<'a>(
        &'a self,
        id: &'a TenantId,
        claim: &'a ProvisioningState,
        outcome: Result<(), &'a str>,
    ) -> BoxFuture<'a, Result<bool, TenancyError>> {
        Box::pin(async move {
            if self.probe.trips(Point::Finish).await {
                return Err(injected());
            }
            self.inner.finish_provisioning(id, claim, outcome).await
        })
    }
}
