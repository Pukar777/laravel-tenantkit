//! A drop that is refused while a provisioning run owns the tenant: the pool is the run's.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use laravel::Application;
use laravel::db;
use tenantkit::{
    CreateTenant, DeleteConfirmation, DropConfirmation, NewTenant, Provisioning, ProvisioningState,
    ProvisioningStep, TenancyError, Tenant, TenantRepository, TenantStatus,
};

use super::common::db::{migrated, seed_tenant};
use super::races::{delete_row, found, has_file, registry};
use super::wrapped::{
    OnExists, Probed, SecondState, Stall, Wrapped, lifecycle_over, provisioner, provisioning_over,
};
use super::{create_destructive, id, provision_with_project, repo, status_of};

/// A provisioning service whose run stops once it has created the database, before it marks it.
async fn stopping_after_create() -> (Provisioning, Stall) {
    let created = Stall::default();
    let mut probed = Probed::new().await;
    probed.after_create = Some(created.clone());
    let provisioning = provisioning_over(Arc::new(repo()), Arc::new(probed)).await;
    (provisioning, created)
}

/// Registers the tenant's pool, as the run does next, and returns a handle that must go on
/// working: it fails once the pool is retired.
async fn open_pool(tenant: &str) -> db::Connection {
    let record = found(tenant).await;
    let lease = registry().await.ensure(&record).unwrap();
    let handle = db::connection(lease.connection_name()).unwrap();
    handle.query("SELECT 1").statement().await.unwrap();
    handle
}

async fn assert_pool_alive(tenant: &str, handle: &db::Connection) {
    let alive = handle.query("SELECT 1").statement().await;
    assert!(
        registry().await.contains(&id(tenant)) && alive.is_ok(),
        "{tenant}: the refused drop closed the run's pool: {alive:?}"
    );
}

/// Holds `refused` at `held`, lets `run` get as far as its unmarked database, then lets the drop
/// go on, and the run only after it. The drop must be a `Conflict` that leaves the pool alone.
async fn refused_beside_a_run(
    tenant: &str,
    (refused, held): (impl Future<Output = Result<(), TenancyError>>, &Stall),
    (run, created): (impl Future<Output = Result<Tenant, TenancyError>>, &Stall),
) {
    let ready_to_refuse = Stall::default();
    let handle = std::sync::OnceLock::new();
    let (outcome, ran) = tokio::time::timeout(Duration::from_secs(30), async {
        tokio::join!(
            async {
                let outcome = refused.await;
                ready_to_refuse.reached.notified().await;
                assert_pool_alive(tenant, handle.get().unwrap()).await;
                created.go.notify_one();
                outcome
            },
            async {
                held.reached.notified().await;
                tokio::join!(run, async {
                    created.reached.notified().await;
                    handle.set(open_pool(tenant).await).unwrap();
                    ready_to_refuse.reached.notify_one();
                    held.go.notify_one();
                })
                .0
            }
        )
    })
    .await
    .expect("the drop and the run meet");

    assert!(
        matches!(outcome, Err(TenancyError::Conflict)),
        "{tenant}: {outcome:?}"
    );
    assert!(ran.is_ok(), "{tenant}: the run failed: {ran:?}");
    assert_eq!(status_of(tenant).await, Some(TenantStatus::Ready));
}

fn request(tenant: &str) -> CreateTenant {
    CreateTenant {
        id: id(tenant),
        domains: vec![],
        data: serde_json::json!({}),
    }
}

/// The run claims after the entry read; the drop reads the row when the run owns it.
#[laravel::test(app = create_destructive)]
async fn a_drop_that_meets_a_live_run_leaves_its_pool_alone(app: Application) {
    migrated(&app).await;

    // Through `Lifecycle::delete`, on a `failed` tenant.
    seed_tenant("failed", TenantStatus::Failed, &[]).await;
    let looking = Stall::default();
    let mut probed = Probed::new().await;
    probed.on_exists = Some((1, OnExists::Stall(looking.clone())));
    let lifecycle = lifecycle_over(Arc::new(repo()), Arc::new(probed)).await;
    let (provisioning, created) = stopping_after_create().await;
    let tenant = id("failed");
    let confirm = DeleteConfirmation::for_tenant(&tenant).drop_database();
    refused_beside_a_run(
        "failed",
        (lifecycle.delete(&tenant, confirm), &looking),
        (provisioning.resume(&tenant), &created),
    )
    .await;

    // Directly, for an id that has no row when the drop starts.
    seed_tenant("rowless", TenantStatus::Pending, &[]).await;
    let stale = found("rowless").await;
    delete_row("rowless").await;
    let looking = Stall::default();
    let mut probed = Probed::new().await;
    probed.on_exists = Some((1, OnExists::Stall(looking.clone())));
    let dropper = provisioning_over(Arc::new(repo()), Arc::new(probed)).await;
    let (provisioning, created) = stopping_after_create().await;
    let confirm = DropConfirmation::for_tenant(&stale.id);
    refused_beside_a_run(
        "rowless",
        (dropper.destroy(&stale, &confirm), &looking),
        (provisioning.create(request("rowless")), &created),
    )
    .await;
}

/// Claims the tenant, as a run does when it starts.
async fn claim(tenant: &str) -> ProvisioningState {
    let seen = repo()
        .provisioning_state(&id(tenant))
        .await
        .unwrap()
        .unwrap();
    let claim = repo().claim_provisioning(&id(tenant), &seen, "token").await;
    claim.unwrap().expect("nobody else claims it")
}

async fn fail(tenant: &str, claim: &ProvisioningState) {
    let (repo, tenant) = (repo(), id(tenant));
    let failed = repo.finish_provisioning(&tenant, claim, Err("died")).await;
    assert!(failed.unwrap());
}

/// A `failed` tenant as a run leaves it that died between creating its database and marking it.
async fn failed_before_the_marker(tenant: &str) -> Tenant {
    let new = NewTenant::new(id(tenant));
    let record = repo().create(&new, &[]).await.unwrap();
    let claim = claim(tenant).await;
    let step = ProvisioningStep::CreatingDatabase;
    assert!(repo().record_step(&record.id, &claim, step).await.unwrap());
    provisioner().await.create(&record).await.unwrap();
    fail(tenant, &claim).await;
    record
}

/// A dropper that stops once it has read the row for its proof.
async fn stopping_after_the_state_read() -> (Provisioning, Stall) {
    let reading = Stall::default();
    let repository = Wrapped::new(None);
    *repository.stall_state.lock().unwrap() = Some(reading.clone());
    let provisioning = provisioning_over(Arc::new(repository), provisioner().await).await;
    (provisioning, reading)
}

/// The drop has read the row before the run claims it, and proves the storage afterwards.
#[laravel::test(app = create_destructive)]
async fn a_run_that_claims_during_the_proof_keeps_its_pool(app: Application) {
    migrated(&app).await;

    // A run that is still alive when the proof fails: it has not marked its database yet.
    let record = failed_before_the_marker("live").await;
    let (dropper, reading) = stopping_after_the_state_read().await;
    let looked = Stall::default();
    let mut probed = Probed::new().await;
    probed.on_exists = Some((1, OnExists::StallAfter(looked.clone())));
    let provisioning = provisioning_over(Arc::new(repo()), Arc::new(probed)).await;
    let confirm = DropConfirmation::for_tenant(&record.id);
    refused_beside_a_run(
        "live",
        (dropper.destroy(&record, &confirm), &reading),
        (provisioning.resume(&record.id), &looked),
    )
    .await;

    // A run that has come and gone: the status is the same again, the attempts are not.
    let record = failed_before_the_marker("gone").await;
    let (dropper, reading) = stopping_after_the_state_read().await;
    let confirm = DropConfirmation::for_tenant(&record.id);
    let handle = std::sync::OnceLock::new();
    let (outcome, ()) = tokio::time::timeout(Duration::from_secs(30), async {
        tokio::join!(dropper.destroy(&record, &confirm), async {
            reading.reached.notified().await;
            let claim = claim("gone").await;
            fail("gone", &claim).await;
            handle.set(open_pool("gone").await).unwrap();
            reading.go.notify_one();
        })
    })
    .await
    .expect("the proof reads the row");

    assert!(
        matches!(outcome, Err(TenancyError::Conflict)),
        "{outcome:?}"
    );
    assert_pool_alive("gone", handle.get().unwrap()).await;
    assert_eq!(status_of("gone").await, Some(TenantStatus::Failed));
}

/// Without a second look at the row, a refused proof closes the pool, as it did before.
#[laravel::test(app = create_destructive)]
async fn a_refused_proof_with_an_unreadable_row_answers_as_before(app: Application) {
    migrated(&app).await;
    provision_with_project("acme", &[]).await;
    db::connection("tenant:acme")
        .unwrap()
        .query("UPDATE tenantkit_meta SET token = 'other'")
        .statement()
        .await
        .unwrap();
    let record = found("acme").await;
    let repository = Arc::new(Wrapped {
        second_state: Some(SecondState::Fails),
        ..Wrapped::new(None)
    });
    let provisioning = provisioning_over(repository.clone(), provisioner().await).await;
    let confirm = DropConfirmation::for_tenant(&record.id);

    let outcome = provisioning.destroy(&record, &confirm).await;

    assert!(
        matches!(outcome, Err(TenancyError::OrphanForeign)),
        "{outcome:?}"
    );
    assert_eq!(repository.state_reads.load(Ordering::SeqCst), 2);
    assert!(!registry().await.contains(&record.id), "the pool stayed");
    assert!(has_file("acme").await);
    assert_eq!(status_of("acme").await, Some(TenantStatus::Ready));
}

/// Another caller suspends or deletes the tenant between the read and the proof. That closed its
/// pool, the refused proof opened a new one, and no run owns it.
#[laravel::test(app = create_destructive)]
async fn a_refused_proof_closes_the_pool_of_a_tenant_suspended_or_deleted_meanwhile(
    app: Application,
) {
    migrated(&app).await;
    for (tenant, meanwhile) in [
        ("suspended", TenantStatus::Suspended),
        ("deleted", TenantStatus::Deleted),
    ] {
        provision_with_project(tenant, &[]).await;
        let marker = db::connection(&format!("tenant:{tenant}")).unwrap();
        let foreign = "UPDATE tenantkit_meta SET token = 'other'";
        marker.query(foreign).statement().await.unwrap();
        let record = found(tenant).await;
        let (dropper, reading) = stopping_after_the_state_read().await;
        let other = lifecycle_over(Arc::new(repo()), provisioner().await).await;
        let confirm = DropConfirmation::for_tenant(&record.id);

        let (outcome, ()) = tokio::time::timeout(Duration::from_secs(30), async {
            tokio::join!(dropper.destroy(&record, &confirm), async {
                reading.reached.notified().await;
                let keep = DeleteConfirmation::for_tenant(&record.id);
                match meanwhile {
                    TenantStatus::Suspended => other.suspend(&record.id).await.unwrap(),
                    _ => other.delete(&record.id, keep).await.unwrap(),
                }
                assert!(!registry().await.contains(&record.id));
                reading.go.notify_one();
            })
        })
        .await
        .expect("the proof reads the row");

        assert!(
            matches!(outcome, Err(TenancyError::Conflict)),
            "{tenant}: {outcome:?}"
        );
        assert!(
            !registry().await.contains(&record.id),
            "{tenant}: the pool stayed"
        );
        assert_eq!(status_of(tenant).await, Some(meanwhile));
        assert!(has_file(tenant).await);
    }
}
