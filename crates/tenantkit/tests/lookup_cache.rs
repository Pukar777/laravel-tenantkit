//! The tenant lookup cache (`TENANCY_LOOKUP_CACHE_TTL`) on an application with the real
//! provider, over [`FaultStore`]: a stale or broken entry never serves a suspended tenant,
//! routes a host to the wrong tenant, or turns an outage into "not found". SEC-10 and INV-1.
#![allow(clippy::unwrap_used, clippy::expect_used)]

#[path = "lookup_cache/boot.rs"]
mod boot;
mod common;
#[path = "lookup_cache/writes.rs"]
mod writes;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use laravel::Application;
use laravel::cache::Store as _;
use laravel::foundation::ApplicationBuilder;
use laravel::testing::prelude::*;
use tenantkit::{
    DomainName, Identification, Identified, Lifecycle, NewTenant, SqlTenantRepository, TenantId,
    TenantRepository, TenantStatus,
};

use common::app::{builder as app_builder, provision};
use common::cache::{DOMAIN, FaultStore, HOLD, ID, Op, TOKEN};
use common::db::{CENTRAL, migrated, seed_tenant};
use common::harness::LogCapture;

/// Served as `acme`, by subdomain.
pub const ACME: &str = "http://acme.app.test/whoami";
/// Served as `globex`, by subdomain.
pub const GLOBEX: &str = "http://globex.app.test/whoami";
/// Served as `acme`, by custom domain.
pub const SHOP: &str = "http://shop.example.test/whoami";

/// The store of the application under test.
pub struct Handle(pub FaultStore);

/// The application with the provider, the cache on and `store` as its default cache store.
pub fn builder(store: &FaultStore) -> ApplicationBuilder {
    let handle = store.clone();
    store
        .register(app_builder())
        .with_env("TENANCY_LOOKUP_CACHE_TTL", "30")
        .with_services(move |app| {
            app.singleton(move |_| {
                let handle = handle.clone();
                async move { Ok(Handle(handle)) }
            });
        })
}

/// The application of [`builder`] over a new store.
pub fn create() -> Application {
    builder(&FaultStore::default()).create()
}

/// The store of the running application.
pub async fn store() -> FaultStore {
    laravel::container::resolve::<Handle>()
        .await
        .unwrap()
        .0
        .clone()
}

/// The application's lifecycle service.
pub async fn lifecycle() -> std::sync::Arc<Lifecycle> {
    laravel::container::resolve::<Lifecycle>()
        .await
        .unwrap()
        .into()
}

/// The container's repository, as application code gets it.
pub async fn repository() -> std::sync::Arc<dyn TenantRepository> {
    laravel::container::resolve::<dyn TenantRepository>()
        .await
        .unwrap()
        .into()
}

/// A valid tenant id.
pub fn id(value: &str) -> TenantId {
    TenantId::parse(value).unwrap()
}

/// A valid domain.
pub fn domain(value: &str) -> DomainName {
    DomainName::parse(value).unwrap()
}

/// The status and the text of a GET.
pub async fn get(app: &Application, url: &str) -> (u16, String) {
    let response = app.get(url).await;
    (response.status().as_u16(), response.text())
}

/// Two requests: the first creates the token and fills nothing, the second fills the entry.
pub async fn warm(app: &Application, url: &str) {
    for _ in 0..2 {
        assert_eq!(get(app, url).await.0, 200, "{url}");
    }
}

/// A change that bypasses the repository, as raw SQL of an application does.
pub async fn raw_sql(sql: &'static str) {
    laravel::db::connection(CENTRAL)
        .unwrap()
        .query(sql)
        .statement()
        .await
        .unwrap();
}

/// The status column as stored.
pub async fn stored_status(tenant: &str) -> TenantStatus {
    let repo = SqlTenantRepository::new(CENTRAL);
    repo.find(&id(tenant)).await.unwrap().unwrap().status
}

/// `acme` (with `shop.example.test`) and `globex` (with `store.example.test`), both `ready`,
/// written without the cache's knowledge.
pub async fn seed_two(app: &Application) {
    migrated(app).await;
    seed_tenant("acme", TenantStatus::Ready, &["shop.example.test"]).await;
    seed_tenant("globex", TenantStatus::Ready, &["store.example.test"]).await;
}

/// The log lines tenantkit wrote. The framework's own debug events name cache keys.
pub fn own_lines(logs: &LogCapture) -> String {
    let text = logs.text();
    let own = |line: &&str| {
        line.split(' ')
            .nth(1)
            .is_some_and(|target| target.starts_with("tenantkit"))
    };
    text.lines().filter(own).collect::<Vec<_>>().join("\n")
}

fn fills(op: &Op) -> bool {
    op.fills_an_entry()
}

#[laravel::test(app = create)]
async fn the_cache_is_off_by_default(_app: Application) {
    let store = FaultStore::default();
    let app = store.register(app_builder()).create();
    app.scope(async || {
        seed_two(&app).await;
        for _ in 0..3 {
            assert_eq!(get(&app, ACME).await, (200, "tenant:acme".to_owned()));
        }
        lifecycle().await.suspend(&id("acme")).await.unwrap();
        assert_eq!(get(&app, ACME).await.0, 403);
        assert!(!repository().await.fences_lookups());
        assert!(store.ops().is_empty(), "{:?}", store.ops());
    })
    .await;
}

#[laravel::test(app = create)]
async fn a_cached_lookup_is_served_without_a_repository_call(app: Application) {
    seed_two(&app).await;
    warm(&app, ACME).await;
    warm(&app, SHOP).await;
    let filled = store().await.count(fills);
    assert_eq!(filled, 2);

    raw_sql("UPDATE tenants SET status = 'suspended' WHERE id = 'acme'").await;
    raw_sql("DELETE FROM domains WHERE domain = 'shop.example.test'").await;

    assert_eq!(get(&app, ACME).await, (200, "tenant:acme".to_owned()));
    assert_eq!(get(&app, SHOP).await, (200, "tenant:acme".to_owned()));
    assert_eq!(store().await.count(fills), filled, "a hit writes nothing");
}

#[laravel::test(app = create)]
async fn a_cache_error_falls_back_to_the_repository_not_to_not_found(app: Application) {
    seed_two(&app).await;
    warm(&app, ACME).await;
    store().await.fail(|_| true);
    let logs = LogCapture::start();

    assert_eq!(get(&app, ACME).await, (200, "tenant:acme".to_owned()));
    assert_eq!(get(&app, "http://nobody.app.test/whoami").await.0, 404);
    // The answer is the repository's, not the entry's.
    raw_sql("UPDATE tenants SET status = 'suspended' WHERE id = 'acme'").await;
    assert_eq!(get(&app, ACME).await.0, 403);

    let text = own_lines(&logs);
    assert!(text.contains("WARN"), "{text}");
    for forbidden in ["tenantkit:lookup", "acme", "nobody"] {
        assert!(!text.contains(forbidden), "`{forbidden}` in {text}");
    }
}

/// One failing operation at a time: the read, then the write of the entry.
#[laravel::test(app = create)]
async fn a_failed_read_or_fill_alone_never_changes_the_answer(app: Application) {
    seed_two(&app).await;
    assert_eq!(get(&app, ACME).await.0, 200);
    store().await.fail(fills);
    assert_eq!(get(&app, ACME).await, (200, "tenant:acme".to_owned()));
    store().await.heal();
    store().await.fail(|op| op.name == "many");
    let before = store().await.count(fills);
    assert_eq!(get(&app, ACME).await, (200, "tenant:acme".to_owned()));
    assert_eq!(
        store().await.count(fills),
        before,
        "no fill after a failed read"
    );
}

#[laravel::test(app = create)]
async fn negative_entries_expire_quickly(app: Application) {
    migrated(&app).await;
    let url = "http://late.app.test/whoami";
    for _ in 0..3 {
        assert_eq!(get(&app, url).await.0, 404);
    }
    let fill = store().await.ops().into_iter().find(fills).unwrap();
    assert_eq!(fill.ttl, Some(Duration::from_secs(5)));
    assert_eq!(store().await.count(fills), 1, "the second miss is a hit");

    seed_tenant("late", TenantStatus::Ready, &[]).await;
    assert_eq!(get(&app, url).await.0, 404, "still the cached miss");
    app.travel(Duration::from_secs(6));
    assert_eq!(get(&app, url).await, (200, "tenant:late".to_owned()));
}

#[laravel::test(app = create)]
async fn negative_entries_are_capped_per_window(app: Application) {
    migrated(&app).await;
    // The first request creates the token, the second fills one negative entry and counts it.
    for name in ["first", "second"] {
        assert_eq!(
            get(&app, &format!("http://{name}.app.test/whoami")).await.0,
            404
        );
    }
    assert_eq!(store().await.count(fills), 1);
    store()
        .await
        .overwrite("tenantkit:lookup:v1:neg-count", "999".to_owned());

    assert_eq!(get(&app, "http://third.app.test/whoami").await.0, 404);
    assert_eq!(store().await.count(fills), 2, "the thousandth is stored");
    assert_eq!(get(&app, "http://fourth.app.test/whoami").await.0, 404);
    assert_eq!(store().await.count(fills), 2, "one more is not");
}

#[laravel::test(app = create)]
async fn a_new_tenant_is_served_at_once_after_a_cached_miss(app: Application) {
    migrated(&app).await;
    let custom = "http://new.example.test/whoami";
    for _ in 0..3 {
        assert_eq!(get(&app, ACME).await.0, 404);
        assert_eq!(get(&app, custom).await.0, 404);
    }

    provision("acme", &[]).await;
    assert_eq!(get(&app, ACME).await, (200, "tenant:acme".to_owned()));
    assert_eq!(get(&app, custom).await.0, 404);
    assert_eq!(get(&app, custom).await.0, 404);

    let added = repository()
        .await
        .add_domain(&id("acme"), &domain("new.example.test"))
        .await;
    added.unwrap();
    assert_eq!(get(&app, custom).await, (200, "tenant:acme".to_owned()));
}

#[laravel::test(app = create)]
async fn a_corrupted_or_foreign_entry_is_ignored(app: Application) {
    seed_two(&app).await;
    for url in [ACME, GLOBEX, SHOP, "http://store.example.test/whoami"] {
        warm(&app, url).await;
    }
    let store = store().await;
    let (acme_key, globex_key) = (format!("{ID}acme"), format!("{ID}globex"));
    let shop_key = format!("{DOMAIN}shop.example.test");
    let other_key = format!("{DOMAIN}store.example.test");

    // Not JSON, JSON that does not decrypt, and JSON that is not text.
    for garbage in ["garbage", "\"garbage\"", "{\"tenant\":null}"] {
        store.overwrite(&acme_key, garbage.to_owned());
        assert_eq!(
            get(&app, ACME).await,
            (200, "tenant:acme".to_owned()),
            "{garbage}"
        );
    }
    // A real entry under another key: of another tenant, of another host, of another kind.
    store.overwrite(&acme_key, store.raw(&globex_key).unwrap());
    assert_eq!(get(&app, ACME).await, (200, "tenant:acme".to_owned()));
    store.overwrite(&other_key, store.raw(&shop_key).unwrap());
    let served = get(&app, "http://store.example.test/whoami").await;
    assert_eq!(served, (200, "tenant:globex".to_owned()));
    store.overwrite(&shop_key, store.raw(&globex_key).unwrap());
    assert_eq!(get(&app, SHOP).await, (200, "tenant:acme".to_owned()));
}

#[laravel::test(app = create)]
async fn tenant_data_is_not_readable_in_the_cache_store(app: Application) {
    migrated(&app).await;
    let repo = SqlTenantRepository::new(CENTRAL);
    let new = NewTenant {
        data: serde_json::json!({"billing_secret": "do-not-leak-42"}),
        ..NewTenant::new(id("acme"))
    };
    repo.create(&new, &[]).await.unwrap();
    for (from, to) in [
        (TenantStatus::Pending, TenantStatus::Provisioning),
        (TenantStatus::Provisioning, TenantStatus::Ready),
    ] {
        assert!(repo.transition(&id("acme"), from, to).await.unwrap());
    }
    warm(&app, ACME).await;

    let dump = store().await.dump();
    assert!(dump.iter().any(|(key, _)| key.contains(ID)), "{dump:?}");
    for (_, value) in dump {
        for forbidden in ["do-not-leak-42", "billing_secret", "ready", "database"] {
            assert!(!value.contains(forbidden), "`{forbidden}` in {value}");
        }
    }
}

#[laravel::test(app = create)]
async fn a_lookup_inside_a_central_transaction_neither_reads_nor_fills(app: Application) {
    seed_two(&app).await;
    warm(&app, ACME).await;
    let identification = laravel::container::resolve::<Identification>()
        .await
        .unwrap();
    let store = store().await;
    let before = store.ops().len();
    let central = laravel::db::connection(CENTRAL).unwrap();
    let mut transaction = central.begin().await.unwrap();

    transaction
        .scope(async |_| {
            for host in ["acme.app.test", "globex.app.test", "nobody.app.test"] {
                let mut request = request_for(host);
                let found = identification.identify(&mut request).await;
                match host {
                    "nobody.app.test" => assert!(found.is_err()),
                    _ => assert!(matches!(found, Ok(Identified::Tenant(_))), "{host}"),
                }
            }
            Ok(())
        })
        .await
        .unwrap();
    transaction.rollback().await.unwrap();

    assert_eq!(store.ops().len(), before, "{:?}", store.ops());
}

fn request_for(host: &str) -> laravel::http::Request {
    laravel::http::Request::from_http(
        laravel::axum::http::Request::builder()
            .uri("/")
            .header("host", host)
            .body(laravel::axum::body::Body::empty())
            .unwrap(),
    )
}

#[laravel::test(app = create)]
async fn a_hanging_cache_does_not_hang_a_request_or_a_suspend(app: Application) {
    seed_two(&app).await;
    warm(&app, ACME).await;
    let store = store().await;
    let limit = Duration::from_secs(20);

    let _read = store.pause(|op| op.name == "many");
    let answered = tokio::time::timeout(limit, get(&app, ACME)).await;
    assert_eq!(
        answered.expect("the request hangs"),
        (200, "tenant:acme".to_owned())
    );

    // Every operation of the fence hangs once.
    let puts = std::sync::Arc::new(AtomicUsize::new(0));
    let _hung: Vec<_> = (0..3)
        .map(|_| {
            let puts = puts.clone();
            store.pause(move |op| op.name == "put" && puts.fetch_add(1, Ordering::SeqCst) < 3)
        })
        .collect();
    let lifecycle = lifecycle().await;
    let suspended = tokio::time::timeout(limit, lifecycle.suspend(&id("acme"))).await;
    suspended.expect("the suspend hangs").unwrap();
    assert_eq!(stored_status("acme").await, TenantStatus::Suspended);
}

/// Waits, without a sleep, until the tasks the caller left behind have made `done` true.
async fn eventually(done: impl Fn() -> bool) {
    let waiting = async {
        while !done() {
            tokio::task::yield_now().await;
        }
    };
    tokio::time::timeout(Duration::from_secs(5), waiting)
        .await
        .expect("it never happened");
}

/// The caller stops waiting; the operation goes on, so that the framework's own timeout can
/// still be reached and drop a connection that went silent.
#[laravel::test(app = create)]
async fn a_timed_out_cache_write_keeps_running_after_its_caller_went_on(app: Application) {
    seed_two(&app).await;
    assert_eq!(get(&app, ACME).await.0, 200);
    let store = store().await;
    let key = format!("{ID}acme");
    let paused = store.pause(fills);

    assert_eq!(get(&app, ACME).await, (200, "tenant:acme".to_owned()));
    assert_eq!(store.raw(&key), None, "the put is still waiting");

    paused.release.notify_one();
    eventually(|| store.raw(&key).is_some()).await;
}

#[laravel::test(app = create)]
async fn the_hold_key_lives_sixty_seconds_and_the_token_a_day(app: Application) {
    seed_two(&app).await;
    warm(&app, ACME).await;

    lifecycle().await.suspend(&id("acme")).await.unwrap();

    let ops = store().await.ops();
    let lifetimes = |name: &str, key: &str| -> Vec<Option<Duration>> {
        ops.iter()
            .filter(|op| op.name == name && op.key.ends_with(key))
            .map(|op| op.ttl)
            .collect()
    };
    assert_eq!(lifetimes("put", HOLD), [Some(Duration::from_secs(60))]);
    let day = Some(Duration::from_secs(24 * 60 * 60));
    assert_eq!(lifetimes("put", TOKEN), [day, day]);
    assert_eq!(lifetimes("add", TOKEN), [day]);
}

/// The entry carries its own expiry, so a store that keeps it too long changes nothing.
#[laravel::test(app = create)]
async fn an_entry_is_a_miss_past_its_own_expiry_even_if_the_store_keeps_it(app: Application) {
    seed_two(&app).await;
    warm(&app, ACME).await;
    raw_sql("UPDATE tenants SET status = 'suspended' WHERE id = 'acme'").await;
    store().await.persist(&format!("{ID}acme"));

    app.travel(Duration::from_secs(29));
    assert_eq!(get(&app, ACME).await.0, 200, "within its 30 seconds");
    app.travel(Duration::from_secs(2));
    assert_eq!(get(&app, ACME).await.0, 403);
}

#[laravel::test(app = create)]
async fn the_negative_lifetime_is_cut_to_the_ttl(_app: Application) {
    let store = FaultStore::default();
    let app = builder(&store)
        .with_env("TENANCY_LOOKUP_CACHE_TTL", "3")
        .with_env("TENANCY_LOOKUP_CACHE_NEGATIVE_TTL", "60")
        .create();
    app.scope(async || {
        migrated(&app).await;
        for _ in 0..2 {
            assert_eq!(get(&app, "http://nobody.app.test/whoami").await.0, 404);
        }
        let fill = store.ops().into_iter().find(fills).unwrap();
        assert_eq!(fill.ttl, Some(Duration::from_secs(3)));
    })
    .await;
}

/// Jobs and scheduled tasks ask the row, whatever identification has cached.
#[laravel::test(app = create)]
async fn run_active_refuses_a_tenant_suspended_while_its_entry_is_cached(app: Application) {
    seed_two(&app).await;
    warm(&app, ACME).await;
    raw_sql("UPDATE tenants SET status = 'suspended' WHERE id = 'acme'").await;
    assert_eq!(get(&app, ACME).await.0, 200, "identification is cached");

    let ran = tenantkit::tenancy::run_active(&id("acme"), async {}).await;

    assert!(
        matches!(ran, Err(tenantkit::TenancyError::TenantSuspended)),
        "{ran:?}"
    );
}

/// The store itself: a fault and a pause reach the caller, as the other tests rely on.
#[laravel::test(app = create)]
async fn the_fault_store_fails_what_it_is_told_to(_app: Application) {
    let store = FaultStore::default();
    let ttl = Duration::from_secs(5);
    store.fail_times(1, |op| op.key.ends_with(TOKEN));
    assert!(store.put(TOKEN, "a".to_owned(), ttl).await.is_err());
    store.put(TOKEN, "b".to_owned(), ttl).await.unwrap();
    assert_eq!(store.get(TOKEN).await.unwrap(), Some("b".to_owned()));
    assert!(!store.add(TOKEN, "c".to_owned(), ttl).await.unwrap());
}
