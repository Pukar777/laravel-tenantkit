//! Writes against the cache: the fence around every repository write. Each test that is about
//! the token drops the `hold` key first, so that `hold` alone cannot make it pass.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use laravel::Application;
use tenantkit::{TenancyError, TenantStatus};

use super::common::cache::{HOLD, Op, TOKEN};
use super::common::db::CENTRAL;
use super::common::harness::LogCapture;
use super::{
    ACME, SHOP, create, domain, get, id, lifecycle, repository, seed_two, store, stored_status,
    warm,
};

fn puts_token(op: &Op) -> bool {
    op.name == "put" && op.key.ends_with(TOKEN)
}

fn puts_fence(op: &Op) -> bool {
    op.name == "put" && (op.key.ends_with(TOKEN) || op.key.ends_with(HOLD))
}

/// The first operation of a reader after its first read of the cache: by then it has read the
/// database, whatever it does next (the fill, or a second read of the token).
fn after_the_database_read() -> impl Fn(&Op) -> bool + Send {
    let read = AtomicBool::new(false);
    move |op| read.fetch_or(op.name == "many", Ordering::SeqCst)
}

#[laravel::test(app = create)]
async fn suspend_invalidates_the_cached_lookup_before_returning(app: Application) {
    seed_two(&app).await;
    warm(&app, ACME).await;
    warm(&app, SHOP).await;

    lifecycle().await.suspend(&id("acme")).await.unwrap();
    store().await.forget_hold();

    assert_eq!(get(&app, ACME).await.0, 403);
    assert_eq!(get(&app, SHOP).await.0, 403);
}

#[laravel::test(app = create)]
async fn domain_removal_invalidates_the_domain_key(app: Application) {
    seed_two(&app).await;
    warm(&app, SHOP).await;
    let repo = repository().await;
    let shop = domain("shop.example.test");

    // Another tenant's domain is not removed.
    assert!(!repo.remove_domain(&id("globex"), &shop).await.unwrap());
    assert_eq!(get(&app, SHOP).await.0, 200);
    assert!(repo.remove_domain(&id("acme"), &shop).await.unwrap());
    let hold = store()
        .await
        .ops()
        .iter()
        .any(|op| op.key.ends_with(HOLD) && op.name == "put");
    assert!(hold, "removing a domain removes access");
    store().await.forget_hold();

    assert_eq!(get(&app, SHOP).await.0, 404);
    assert!(!repo.remove_domain(&id("acme"), &shop).await.unwrap());
}

#[laravel::test(app = create)]
async fn concurrent_suspend_and_requests_never_serve_after_invalidation(app: Application) {
    seed_two(&app).await;
    let lifecycle = lifecycle().await;
    let store = store().await;
    let after = AtomicUsize::new(0);

    for round in 0..5 {
        if round > 0 {
            lifecycle.activate(&id("acme")).await.unwrap();
        }
        store.forget_hold();
        warm(&app, ACME).await;
        let returned = AtomicBool::new(false);
        let requests = async || {
            let mut late = 0;
            while late < 3 {
                let started_late = returned.load(Ordering::SeqCst);
                let status = get(&app, ACME).await.0;
                if started_late {
                    assert_eq!(status, 403, "round {round}");
                    late += 1;
                    after.fetch_add(1, Ordering::SeqCst);
                } else {
                    assert!([200, 403].contains(&status), "{status}");
                }
                tokio::task::yield_now().await;
            }
        };
        let suspend = async {
            lifecycle.suspend(&id("acme")).await.unwrap();
            store.forget_hold();
            returned.store(true, Ordering::SeqCst);
        };
        tokio::join!(requests(), requests(), requests(), suspend, requests());
    }
    assert_eq!(after.load(Ordering::SeqCst), 5 * 4 * 3);
}

#[laravel::test(app = create)]
async fn a_fill_started_before_a_suspend_is_never_served(app: Application) {
    seed_two(&app).await;
    // The token exists and there is no entry: the next request reads the database and fills.
    assert_eq!(get(&app, ACME).await.0, 200);
    let store = store().await;
    let paused = store.pause(after_the_database_read());
    let lifecycle = lifecycle().await;

    let suspend = async {
        paused.reached().await;
        lifecycle.suspend(&id("acme")).await.unwrap();
        store.forget_hold();
        paused.release.notify_one();
    };
    let (reader, ()) = tokio::join!(get(&app, ACME), suspend);

    assert_eq!(reader.0, 200, "it read the row before the suspend");
    assert_eq!(get(&app, ACME).await.0, 403);
}

/// A suspend that runs while a lookup is on its first cache read is seen by that lookup: the
/// database is asked only after the token has been read.
#[laravel::test(app = create)]
async fn a_lookup_reads_the_token_before_the_database(app: Application) {
    seed_two(&app).await;
    assert_eq!(get(&app, ACME).await.0, 200);
    let store = store().await;
    let paused = store.pause(|op| op.name == "many");
    let lifecycle = lifecycle().await;

    let suspend = async {
        paused.reached().await;
        lifecycle.suspend(&id("acme")).await.unwrap();
        store.forget_hold();
        paused.release.notify_one();
    };
    let (reader, ()) = tokio::join!(get(&app, ACME), suspend);

    assert_eq!(reader.0, 403);
    assert_eq!(get(&app, ACME).await.0, 403);
}

#[laravel::test(app = create)]
async fn a_suspend_cancelled_before_the_fence_closes_is_not_served_stale(app: Application) {
    seed_two(&app).await;
    warm(&app, ACME).await;
    let store = store().await;
    let seen = AtomicUsize::new(0);
    // The first put of the token opens the fence, the second closes it.
    let paused = store.pause(move |op| puts_token(op) && seen.fetch_add(1, Ordering::SeqCst) == 1);
    let lifecycle = lifecycle().await;

    let acme = id("acme");
    tokio::select! {
        _ = lifecycle.suspend(&acme) => panic!("the suspend was not stopped"),
        () = paused.reached() => {}
    }
    assert_eq!(stored_status("acme").await, TenantStatus::Suspended);
    store.forget_hold();

    assert_eq!(get(&app, ACME).await.0, 403);
}

#[laravel::test(app = create)]
async fn the_fence_opens_before_the_row_is_written(app: Application) {
    seed_two(&app).await;
    warm(&app, ACME).await;
    let store = store().await;
    let hold = store.pause(|op| op.name == "put" && op.key.ends_with(HOLD));
    let token = store.pause(puts_token);
    let lifecycle = lifecycle().await;

    let watch = async {
        for paused in [&hold, &token] {
            paused.reached().await;
            assert_eq!(stored_status("acme").await, TenantStatus::Ready);
            paused.release.notify_one();
        }
    };
    let acme = id("acme");
    let (suspended, ()) = tokio::join!(lifecycle.suspend(&acme), watch);
    suspended.unwrap();

    let order: Vec<String> = store
        .ops()
        .into_iter()
        .filter(puts_fence)
        .map(|op| op.key.rsplit(':').next().unwrap_or_default().to_owned())
        .collect();
    assert_eq!(order, ["hold", "token", "token"]);
}

#[laravel::test(app = create)]
async fn a_suspend_in_a_caller_transaction_takes_effect_at_commit(app: Application) {
    seed_two(&app).await;
    warm(&app, ACME).await;
    let store = store().await;
    let lifecycle = lifecycle().await;
    let central = laravel::db::connection(CENTRAL).unwrap();
    let mut transaction = central.begin().await.unwrap();
    transaction
        .scope(async |_| Ok(lifecycle.suspend(&id("acme")).await?))
        .await
        .unwrap();

    let filled = store.count(Op::fills_an_entry);
    assert_eq!(get(&app, ACME).await.0, 200, "the committed row is `ready`");
    assert_eq!(
        store.count(Op::fills_an_entry),
        filled,
        "no fill while held"
    );
    // Even a fill of the old row, made while the transaction was open, dies at the commit.
    store.forget_hold();
    assert_eq!(get(&app, ACME).await.0, 200);
    assert_eq!(store.count(Op::fills_an_entry), filled + 1);
    transaction.commit().await.unwrap();

    assert_eq!(get(&app, ACME).await.0, 403);
}

#[laravel::test(app = create)]
async fn a_rolled_back_suspend_keeps_the_tenant_served(app: Application) {
    seed_two(&app).await;
    warm(&app, ACME).await;
    let lifecycle = lifecycle().await;
    let central = laravel::db::connection(CENTRAL).unwrap();
    let mut transaction = central.begin().await.unwrap();
    transaction
        .scope(async |_| Ok(lifecycle.suspend(&id("acme")).await?))
        .await
        .unwrap();
    store().await.forget_hold();
    assert_eq!(get(&app, ACME).await.0, 200);
    let tokens = store().await.count(puts_token);
    transaction.rollback().await.unwrap();

    assert_eq!(get(&app, ACME).await.0, 200);
    assert_eq!(stored_status("acme").await, TenantStatus::Ready);
    assert_eq!(
        store().await.count(puts_token),
        tokens,
        "a rollback closes nothing"
    );
}

/// Without `hold`, a reader between the open and the commit would leave the old row behind
/// when the close is lost.
#[laravel::test(app = create)]
async fn a_lost_close_after_a_removing_write_is_not_served_stale(app: Application) {
    seed_two(&app).await;
    warm(&app, ACME).await;
    let store = store().await;
    let lifecycle = lifecycle().await;
    let central = laravel::db::connection(CENTRAL).unwrap();
    let mut transaction = central.begin().await.unwrap();
    transaction
        .scope(async |_| Ok(lifecycle.suspend(&id("acme")).await?))
        .await
        .unwrap();
    assert_eq!(get(&app, ACME).await.0, 200);
    store.fail(puts_token);
    let logs = LogCapture::start();
    transaction.commit().await.unwrap();
    store.heal();

    let text = super::own_lines(&logs);
    assert!(text.contains("ERROR"), "{text}");
    assert_eq!(get(&app, ACME).await.0, 403, "held");
    store.forget_hold();
    assert_eq!(get(&app, ACME).await.0, 403, "nothing old was filled");
}

#[laravel::test(app = create)]
async fn a_cache_outage_never_blocks_a_suspend(app: Application) {
    seed_two(&app).await;
    warm(&app, ACME).await;
    let store = store().await;
    let lifecycle = lifecycle().await;
    let logs = LogCapture::start();

    // Only the opening fails: the close still works.
    store.fail_times(2, puts_fence);
    lifecycle.suspend(&id("acme")).await.unwrap();
    assert_eq!(stored_status("acme").await, TenantStatus::Suspended);
    assert_eq!(get(&app, ACME).await.0, 403);
    let text = super::own_lines(&logs);
    assert!(text.contains("ERROR"), "{text}");
    assert!(
        !text.contains("tenantkit:lookup") && !text.contains("acme"),
        "{text}"
    );

    lifecycle.activate(&id("acme")).await.unwrap();
    store.forget_hold();
    warm(&app, ACME).await;
    store.fail(|_| true);
    lifecycle.suspend(&id("acme")).await.unwrap();
    assert_eq!(stored_status("acme").await, TenantStatus::Suspended);
    assert_eq!(
        get(&app, ACME).await.0,
        403,
        "an outage reads the repository"
    );
    let repo = repository().await;
    let failed = repo.invalidate_lookups().await;
    assert!(
        matches!(failed, Err(TenancyError::LookupCacheUnavailable)),
        "{failed:?}"
    );

    store.heal();
    repo.invalidate_lookups().await.unwrap();
    assert_eq!(get(&app, ACME).await.0, 403);
}

#[laravel::test(app = create)]
async fn invalidate_lookups_drops_what_raw_sql_left_behind(app: Application) {
    seed_two(&app).await;
    warm(&app, ACME).await;
    super::raw_sql("UPDATE tenants SET status = 'suspended' WHERE id = 'acme'").await;
    assert_eq!(get(&app, ACME).await.0, 200);

    repository().await.invalidate_lookups().await.unwrap();

    assert_eq!(get(&app, ACME).await.0, 403);
}

#[laravel::test(app = create)]
async fn invalidate_lookups_in_a_caller_transaction_runs_again_at_commit(app: Application) {
    seed_two(&app).await;
    warm(&app, ACME).await;
    let repo = repository().await;
    let central = laravel::db::connection(CENTRAL).unwrap();
    let mut transaction = central.begin().await.unwrap();
    transaction
        .scope(async |_| {
            super::raw_sql("UPDATE tenants SET status = 'suspended' WHERE id = 'acme'").await;
            Ok(repo.invalidate_lookups().await?)
        })
        .await
        .unwrap();
    // A request before the commit fills the old row under the new token.
    assert_eq!(get(&app, ACME).await.0, 200);
    transaction.commit().await.unwrap();

    assert_eq!(get(&app, ACME).await.0, 403);
}

/// When the close cannot be left to the commit of the caller's transaction, it runs at once.
#[laravel::test(app = create)]
async fn a_close_that_cannot_wait_for_the_commit_runs_at_once(app: Application) {
    seed_two(&app).await;
    let repo = repository().await;
    let store = store().await;
    let central = laravel::db::connection(CENTRAL).unwrap();
    let mut transaction = central.begin().await.unwrap();
    transaction
        .scope(async |_| {
            // Committing a level under an open one leaves the transaction unusable.
            let outer = central.begin().await?;
            let inner = central.begin().await?;
            assert!(outer.commit().await.is_err());
            drop(inner);
            assert!(central.in_transaction());
            let (ready, suspended) = (TenantStatus::Ready, TenantStatus::Suspended);
            let failed = repo.transition(&id("acme"), ready, suspended).await;
            assert!(failed.is_err(), "{failed:?}");
            Ok(())
        })
        .await
        .unwrap();

    assert_eq!(store.count(puts_token), 2, "opened and closed");
}

/// The fence closes after a write that failed too, and after one that changed nothing.
#[laravel::test(app = create)]
async fn a_failed_write_still_closes_the_fence(app: Application) {
    seed_two(&app).await;
    let repo = repository().await;
    let store = store().await;

    let taken = repo
        .add_domain(&id("globex"), &domain("shop.example.test"))
        .await;
    assert!(matches!(taken, Err(TenancyError::DomainTaken)), "{taken:?}");
    assert_eq!(store.count(puts_token), 1);

    let lost = repo
        .transition(&id("acme"), TenantStatus::Suspended, TenantStatus::Ready)
        .await;
    assert!(!lost.unwrap(), "`acme` is not suspended");
    assert_eq!(store.count(puts_token), 2);

    // A refused transition writes nothing and leaves the fence alone.
    let refused = repo
        .transition(&id("acme"), TenantStatus::Ready, TenantStatus::Pending)
        .await;
    assert!(matches!(
        refused,
        Err(TenancyError::InvalidTransition { .. })
    ));
    assert_eq!(store.count(puts_token), 2);
    assert_eq!(store.count(|op| op.key.ends_with(HOLD)), 0);

    // A removing write that fails: the table is gone.
    super::raw_sql("ALTER TABLE tenants RENAME TO tenants_away").await;
    let failed = repo
        .transition(&id("acme"), TenantStatus::Ready, TenantStatus::Suspended)
        .await;
    super::raw_sql("ALTER TABLE tenants_away RENAME TO tenants").await;
    assert!(failed.is_err(), "{failed:?}");
    assert_eq!(store.count(puts_token), 4, "opened and closed");
}

#[laravel::test(app = create)]
async fn a_write_keeps_its_return_value_behind_the_fence(app: Application) {
    seed_two(&app).await;
    let lifecycle = Arc::clone(&lifecycle().await);

    lifecycle.suspend(&id("acme")).await.unwrap();
    let again = lifecycle.suspend(&id("acme")).await;
    assert!(
        matches!(again, Err(TenancyError::InvalidTransition { .. })),
        "{again:?}"
    );
    let unknown = lifecycle.suspend(&id("nobody")).await;
    assert!(
        matches!(unknown, Err(TenancyError::TenantNotFound)),
        "{unknown:?}"
    );
}
