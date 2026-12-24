//! Concurrent provisioning: many creates on one SQLite central database, and who owns a tenant
//! when two runs want it.

use std::sync::Arc;

use laravel::task;
use tenantkit::{NewTenant, ProvisioningStep, TenantRepository, TenantStatus};

use super::common::db::{create, migrated};
use super::common::harness::{Harness, tenant_migrations};
use super::{central_count, domain, id, request};

/// Fifty tenants created eight at a time on a file-backed SQLite central database with the
/// framework's default pragmas (the setup of an application that provisions tenants from
/// concurrent requests or workers), each with one domain. None may fail.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn fifty_concurrent_creates_on_a_sqlite_central_database_all_succeed() {
    const TENANTS: usize = 50;
    const IN_FLIGHT: usize = 8;

    let app = create();
    migrated(&app).await;
    app.scope(async || {
        let harness = Harness::new(IN_FLIGHT);
        let provisioning = Arc::new(harness.provisioning(tenant_migrations(), false));
        let permits = Arc::new(tokio::sync::Semaphore::new(IN_FLIGHT));
        let mut handles = Vec::new();
        for n in 0..TENANTS {
            let permit = permits.clone().acquire_owned().await.unwrap();
            let provisioning = provisioning.clone();
            handles.push(task::spawn(async move {
                let domain = format!("tenant{n}.example.test");
                let created = provisioning
                    .create(request(&format!("tenant{n}"), &[&domain]))
                    .await;
                drop(permit);
                created
            }));
        }
        let mut failures = Vec::new();
        for handle in handles {
            if let Err(error) = handle.await.unwrap() {
                failures.push(format!("{error} ({error:?})"));
            }
        }
        assert!(failures.is_empty(), "{failures:?}");
        assert_eq!(
            central_count("SELECT COUNT(*) FROM tenants WHERE status = 'ready'").await,
            TENANTS as i64
        );
        assert_eq!(
            central_count("SELECT COUNT(*) FROM domains").await,
            TENANTS as i64
        );
    })
    .await;
}

/// Lookups by id and by domain (what request identification does), listings and domain reads,
/// each through a repository of its own, run while tenants are being created. The creates and
/// the reads share the central queue across instances: neither may deadlock, fail, or starve
/// the other, so the whole run finishes well inside the timeout.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn reads_alongside_creates_neither_deadlock_nor_fail() {
    const TENANTS: usize = 24;
    const IN_FLIGHT: usize = 4;
    const READERS: usize = 4;
    const DEADLINE: std::time::Duration = std::time::Duration::from_secs(60);

    let app = create();
    migrated(&app).await;
    app.scope(async || {
        let harness = Harness::new(IN_FLIGHT);
        let provisioning = Arc::new(harness.provisioning(tenant_migrations(), false));
        let permits = Arc::new(tokio::sync::Semaphore::new(IN_FLIGHT));
        let done = Arc::new(std::sync::atomic::AtomicBool::new(false));

        let readers: Vec<_> = (0..READERS)
            .map(|reader| {
                let repo = harness.repo();
                let done = done.clone();
                task::spawn(async move {
                    let mut reads = 0_usize;
                    while !done.load(std::sync::atomic::Ordering::SeqCst) {
                        let n = reads % TENANTS;
                        let tenant_id = id(&format!("tenant{n}"));
                        let host = domain(&format!("tenant{n}.example.test"));
                        repo.find_by_domain(&host).await.unwrap();
                        repo.find(&tenant_id).await.unwrap();
                        repo.domains_of(&tenant_id).await.unwrap();
                        if reader == 0 {
                            repo.all().await.unwrap();
                        }
                        reads += 1;
                    }
                    reads
                })
            })
            .collect();

        let creates = async {
            let mut handles = Vec::new();
            for n in 0..TENANTS {
                let permit = permits.clone().acquire_owned().await.unwrap();
                let provisioning = provisioning.clone();
                handles.push(task::spawn(async move {
                    let domain = format!("tenant{n}.example.test");
                    let created = provisioning
                        .create(request(&format!("tenant{n}"), &[&domain]))
                        .await;
                    drop(permit);
                    created
                }));
            }
            let mut failures = Vec::new();
            for handle in handles {
                if let Err(error) = handle.await.unwrap() {
                    failures.push(format!("{error} ({error:?})"));
                }
            }
            failures
        };
        let failures = tokio::time::timeout(DEADLINE, creates)
            .await
            .expect("the creates deadlocked or starved behind the reads");
        done.store(true, std::sync::atomic::Ordering::SeqCst);

        let mut reads = 0;
        for reader in readers {
            reads += tokio::time::timeout(DEADLINE, reader)
                .await
                .expect("a reader deadlocked or starved behind the creates")
                .unwrap();
        }
        assert!(failures.is_empty(), "{failures:?}");
        assert!(reads > 0, "the readers never ran");
        assert_eq!(
            central_count("SELECT COUNT(*) FROM tenants WHERE status = 'ready'").await,
            TENANTS as i64
        );
    })
    .await;
}

#[laravel::test(app = create)]
async fn two_concurrent_claims_have_exactly_one_winner(app: laravel::Application) {
    migrated(&app).await;
    let repo = Harness::new(1).repo();
    repo.create(&NewTenant::new(id("acme")), &[]).await.unwrap();
    let acme = id("acme");

    // Both runs read the same state, then both try to claim it, for a new tenant and again for
    // a take-over of the winner's claim.
    for expected_attempts in [1, 2] {
        let seen = repo.provisioning_state(&acme).await.unwrap().unwrap();
        let (first, second) = tokio::join!(
            repo.claim_provisioning(&acme, &seen, "first-token"),
            repo.claim_provisioning(&acme, &seen, "second-token"),
        );

        let winners: Vec<_> = [first.unwrap(), second.unwrap()]
            .into_iter()
            .flatten()
            .collect();
        assert_eq!(winners.len(), 1, "{winners:?}");
        assert_eq!(winners[0].attempts, expected_attempts);
        assert_eq!(winners[0].status, TenantStatus::Provisioning);
    }
}

#[laravel::test(app = create)]
async fn a_superseded_owner_cannot_record_mark_ready_or_failed(app: laravel::Application) {
    migrated(&app).await;
    let repo = Harness::new(1).repo();
    repo.create(&NewTenant::new(id("acme")), &[]).await.unwrap();
    let acme = id("acme");
    let seen = repo.provisioning_state(&acme).await.unwrap().unwrap();
    let old = repo
        .claim_provisioning(&acme, &seen, "the-token")
        .await
        .unwrap()
        .unwrap();
    let new = repo
        .claim_provisioning(&acme, &old, "another-token")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(new.token, old.token, "the token is set once");

    let step = ProvisioningStep::MarkReady;
    assert!(!repo.record_step(&acme, &old, step).await.unwrap());
    assert!(!repo.finish_provisioning(&acme, &old, Ok(())).await.unwrap());
    let failed = repo.finish_provisioning(&acme, &old, Err("late")).await;
    assert!(!failed.unwrap());

    let now = repo.provisioning_state(&acme).await.unwrap().unwrap();
    assert_eq!(now.status, TenantStatus::Provisioning);
    assert_eq!((now.step, now.error), (None, None));
    assert!(repo.record_step(&acme, &new, step).await.unwrap());
    assert!(repo.finish_provisioning(&acme, &new, Ok(())).await.unwrap());
    // A finished claim is spent: nothing more is written through it.
    assert!(
        !repo
            .finish_provisioning(&acme, &new, Err("x"))
            .await
            .unwrap()
    );
}
