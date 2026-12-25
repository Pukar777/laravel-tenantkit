//! Integration tests of the central migrations and `SqlTenantRepository`, on a file-backed SQLite
//! central database (one fresh file per test).
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use laravel::Application;
use laravel::db;
use laravel::testing::prelude::*;
use laravel::time::{Timestamp, ToSpan};
use tenantkit::{
    DomainName, NewTenant, SqlTenantRepository, Strategy, TenancyError, TenantId, TenantRepository,
    TenantStatus,
};

use common::db::{CENTRAL, create, migrated};

fn id(value: &str) -> TenantId {
    TenantId::parse(value).unwrap()
}

fn domain(value: &str) -> DomainName {
    DomainName::parse(value).unwrap()
}

fn repository() -> SqlTenantRepository {
    SqlTenantRepository::new(CENTRAL)
}

async fn names(sql: &'static str, column: &str) -> Vec<String> {
    let central = db::connection(CENTRAL).unwrap();
    central
        .query(sql)
        .select()
        .await
        .unwrap()
        .iter()
        .map(|row| row.try_get::<String>(column).unwrap())
        .collect()
}

async fn count(sql: &'static str) -> i64 {
    let central = db::connection(CENTRAL).unwrap();
    central.query(sql).scalar::<i64>().await.unwrap().unwrap()
}

async fn create_tenant(
    repo: &SqlTenantRepository,
    tenant: &str,
    domains: &[&str],
) -> Result<tenantkit::Tenant, TenancyError> {
    let domains: Vec<DomainName> = domains.iter().map(|d| domain(d)).collect();
    repo.create(&NewTenant::new(id(tenant)), &domains).await
}

#[laravel::test(app = create)]
async fn central_migrations_create_the_tenants_and_domains_tables(app: Application) {
    migrated(&app).await;

    let tenants = names("PRAGMA table_info(tenants)", "name").await;
    assert_eq!(
        tenants,
        [
            "id",
            "status",
            "strategy",
            "data",
            "created_at",
            "updated_at",
            "provisioning_step",
            "provisioning_token",
            "provisioning_error",
            "attempts"
        ]
    );
    let domains = names("PRAGMA table_info(domains)", "name").await;
    assert_eq!(
        domains,
        ["id", "domain", "tenant_id", "created_at", "updated_at"]
    );
    let indexes = names(
        "SELECT name FROM sqlite_master WHERE type = 'index'",
        "name",
    )
    .await;
    for expected in [
        "tenants_status_index",
        "domains_domain_unique",
        "domains_tenant_id_index",
    ] {
        assert!(indexes.iter().any(|name| name == expected), "{expected}");
    }

    let before = count("SELECT COUNT(*) FROM migrations").await;
    migrated(&app).await;
    assert_eq!(count("SELECT COUNT(*) FROM migrations").await, before);

    app.command("migrate:status")
        .await
        .assert_successful()
        .assert_output_contains("2026_12_08_000001_tenantkit_create_tenants_table")
        .assert_output_contains("2026_12_08_000002_tenantkit_create_domains_table");
}

#[laravel::test(app = create)]
async fn create_inserts_a_pending_tenant_with_its_domains_atomically(app: Application) {
    migrated(&app).await;
    let repo = repository();

    let tenant = create_tenant(&repo, "acme", &["acme.test", "www.acme.test"])
        .await
        .unwrap();

    assert_eq!(tenant.id.as_str(), "acme");
    assert_eq!(tenant.status, TenantStatus::Pending);
    assert_eq!(tenant.strategy, Strategy::Database);
    let stored = repo.find(&id("acme")).await.unwrap().unwrap();
    assert_eq!(stored.status, TenantStatus::Pending);
    let domains = repo.domains_of(&id("acme")).await.unwrap();
    assert_eq!(domains, [domain("acme.test"), domain("www.acme.test")]);
}

#[laravel::test(app = create)]
async fn create_rejects_a_taken_id_with_already_exists_and_writes_nothing(app: Application) {
    migrated(&app).await;
    let repo = repository();
    create_tenant(&repo, "acme", &["acme.test"]).await.unwrap();

    let error = create_tenant(&repo, "acme", &["other.test"])
        .await
        .unwrap_err();

    assert!(matches!(error, TenancyError::AlreadyExists), "{error:?}");
    assert_eq!(
        repo.domains_of(&id("acme")).await.unwrap(),
        [domain("acme.test")]
    );
    assert_eq!(count("SELECT COUNT(*) FROM tenants").await, 1);
    assert_eq!(count("SELECT COUNT(*) FROM domains").await, 1);
}

#[laravel::test(app = create)]
async fn create_rejects_a_taken_domain_and_rolls_back_the_new_tenant(app: Application) {
    migrated(&app).await;
    let repo = repository();
    create_tenant(&repo, "acme", &["acme.test"]).await.unwrap();

    let error = create_tenant(&repo, "globex", &["globex.test", "acme.test"])
        .await
        .unwrap_err();

    assert!(matches!(error, TenancyError::DomainTaken), "{error:?}");
    assert!(repo.find(&id("globex")).await.unwrap().is_none());
    assert!(repo.domains_of(&id("globex")).await.unwrap().is_empty());
    assert_eq!(count("SELECT COUNT(*) FROM domains").await, 1);
}

#[laravel::test(app = create)]
async fn domains_are_stored_lowercase(app: Application) {
    migrated(&app).await;
    let repo = repository();
    let mixed = DomainName::parse("Acme.Example.TEST").unwrap();
    repo.create(&NewTenant::new(id("acme")), std::slice::from_ref(&mixed))
        .await
        .unwrap();

    let stored = names("SELECT domain FROM domains", "domain").await;

    assert_eq!(stored, ["acme.example.test"]);
}

#[laravel::test(app = create)]
async fn find_returns_none_for_an_unknown_id_and_the_tenant_for_a_known_one(app: Application) {
    migrated(&app).await;
    let repo = repository();
    create_tenant(&repo, "acme", &[]).await.unwrap();

    assert!(repo.find(&id("nobody")).await.unwrap().is_none());
    let found = repo.find(&id("acme")).await.unwrap().unwrap();
    assert_eq!(found.id.as_str(), "acme");
}

#[laravel::test(app = create)]
async fn find_by_domain_returns_the_owning_tenant(app: Application) {
    migrated(&app).await;
    let repo = repository();
    create_tenant(&repo, "acme", &["acme.test"]).await.unwrap();
    create_tenant(&repo, "globex", &["globex.test"])
        .await
        .unwrap();

    let found = repo.find_by_domain(&domain("globex.test")).await.unwrap();

    assert_eq!(found.unwrap().id.as_str(), "globex");
}

#[laravel::test(app = create)]
async fn find_by_domain_returns_none_for_an_unknown_domain(app: Application) {
    migrated(&app).await;
    let repo = repository();
    create_tenant(&repo, "acme", &["acme.test"]).await.unwrap();

    assert!(
        repo.find_by_domain(&domain("unknown.test"))
            .await
            .unwrap()
            .is_none()
    );
}

#[laravel::test(app = create)]
async fn find_by_domain_returns_a_deleted_tenant_with_status_deleted(app: Application) {
    migrated(&app).await;
    let repo = repository();
    create_tenant(&repo, "acme", &["acme.test"]).await.unwrap();
    let changed = repo
        .transition(&id("acme"), TenantStatus::Pending, TenantStatus::Deleted)
        .await
        .unwrap();
    assert!(changed);

    let found = repo.find_by_domain(&domain("acme.test")).await.unwrap();

    assert_eq!(found.unwrap().status, TenantStatus::Deleted);
}

#[laravel::test(app = create)]
async fn all_is_ordered_by_id(app: Application) {
    migrated(&app).await;
    let repo = repository();
    for tenant in ["zeta", "alpha", "mid"] {
        create_tenant(&repo, tenant, &[]).await.unwrap();
    }

    let all = repo.all().await.unwrap();

    let ids: Vec<&str> = all.iter().map(|tenant| tenant.id.as_str()).collect();
    assert_eq!(ids, ["alpha", "mid", "zeta"]);
}

#[laravel::test(app = create)]
async fn domains_of_is_sorted_and_empty_for_an_unknown_tenant(app: Application) {
    migrated(&app).await;
    let repo = repository();
    create_tenant(&repo, "acme", &["b.test", "a.test", "c.test"])
        .await
        .unwrap();

    assert_eq!(
        repo.domains_of(&id("acme")).await.unwrap(),
        [domain("a.test"), domain("b.test"), domain("c.test")]
    );
    assert!(repo.domains_of(&id("nobody")).await.unwrap().is_empty());
}

#[laravel::test(app = create)]
async fn add_domain_attaches_a_domain(app: Application) {
    migrated(&app).await;
    let repo = repository();
    create_tenant(&repo, "acme", &[]).await.unwrap();

    repo.add_domain(&id("acme"), &domain("acme.test"))
        .await
        .unwrap();

    assert_eq!(
        repo.domains_of(&id("acme")).await.unwrap(),
        [domain("acme.test")]
    );
}

#[laravel::test(app = create)]
async fn add_domain_to_an_unknown_tenant_is_tenant_not_found(app: Application) {
    migrated(&app).await;

    let error = repository()
        .add_domain(&id("nobody"), &domain("x.test"))
        .await
        .unwrap_err();

    assert!(matches!(error, TenancyError::TenantNotFound), "{error:?}");
}

#[laravel::test(app = create)]
async fn add_domain_taken_by_another_tenant_is_domain_taken(app: Application) {
    migrated(&app).await;
    let repo = repository();
    create_tenant(&repo, "acme", &["acme.test"]).await.unwrap();
    create_tenant(&repo, "globex", &[]).await.unwrap();

    let error = repo
        .add_domain(&id("globex"), &domain("acme.test"))
        .await
        .unwrap_err();

    assert!(matches!(error, TenancyError::DomainTaken), "{error:?}");
}

#[laravel::test(app = create)]
async fn transition_applies_a_legal_change_and_returns_true(app: Application) {
    migrated(&app).await;
    let repo = repository();
    create_tenant(&repo, "acme", &[]).await.unwrap();

    let changed = repo
        .transition(
            &id("acme"),
            TenantStatus::Pending,
            TenantStatus::Provisioning,
        )
        .await
        .unwrap();

    assert!(changed);
    let tenant = repo.find(&id("acme")).await.unwrap().unwrap();
    assert_eq!(tenant.status, TenantStatus::Provisioning);
    let central = db::connection(CENTRAL).unwrap();
    let row = central
        .query("SELECT created_at, updated_at FROM tenants")
        .select_one()
        .await
        .unwrap()
        .unwrap();
    let created: Timestamp = row.try_get("created_at").unwrap();
    let updated: Timestamp = row.try_get("updated_at").unwrap();
    assert!(updated >= created);
}

#[laravel::test(app = create)]
async fn transition_returns_false_when_the_current_status_differs(app: Application) {
    migrated(&app).await;
    let repo = repository();
    create_tenant(&repo, "acme", &[]).await.unwrap();

    let changed = repo
        .transition(&id("acme"), TenantStatus::Provisioning, TenantStatus::Ready)
        .await
        .unwrap();

    assert!(!changed);
    let tenant = repo.find(&id("acme")).await.unwrap().unwrap();
    assert_eq!(tenant.status, TenantStatus::Pending);
}

#[laravel::test(app = create)]
async fn transition_refuses_an_illegal_pair_before_touching_the_database(app: Application) {
    // No migration is run: a query would fail with a database error, not InvalidTransition.
    let _ = &app;
    let error = repository()
        .transition(&id("acme"), TenantStatus::Pending, TenantStatus::Ready)
        .await
        .unwrap_err();

    assert!(
        matches!(
            error,
            TenancyError::InvalidTransition {
                from: TenantStatus::Pending,
                to: TenantStatus::Ready
            }
        ),
        "{error:?}"
    );
}

#[laravel::test(app = create)]
async fn transition_leaves_the_row_unchanged_when_the_pair_is_illegal(app: Application) {
    migrated(&app).await;
    let repo = repository();
    create_tenant(&repo, "acme", &[]).await.unwrap();

    let result = repo
        .transition(&id("acme"), TenantStatus::Pending, TenantStatus::Ready)
        .await;

    assert!(matches!(
        result,
        Err(TenancyError::InvalidTransition { .. })
    ));
    let tenant = repo.find(&id("acme")).await.unwrap().unwrap();
    assert_eq!(tenant.status, TenantStatus::Pending);
}

#[laravel::test(app = create)]
async fn concurrent_transitions_only_one_wins(app: Application) {
    migrated(&app).await;
    let repo = std::sync::Arc::new(repository());
    create_tenant(&repo, "acme", &[]).await.unwrap();

    let handles: Vec<_> = (0..8)
        .map(|_| {
            let repo = std::sync::Arc::clone(&repo);
            laravel::task::spawn(async move {
                repo.transition(
                    &id("acme"),
                    TenantStatus::Pending,
                    TenantStatus::Provisioning,
                )
                .await
            })
        })
        .collect();
    let mut results = Vec::new();
    for handle in handles {
        results.push(handle.await.unwrap());
    }

    let wins = results.iter().filter(|r| matches!(r, Ok(true))).count();
    let misses = results.iter().filter(|r| matches!(r, Ok(false))).count();
    assert_eq!((wins, misses), (1, 7), "{results:?}");
}

// A query on a pooled connection is run again after a lost connection, and a retried status
// change that had committed would be reported as a conflict. Refusing transactions shows that
// the update is made in one, and a transaction's queries are not retried.
#[laravel::test(app = create)]
async fn a_status_transition_runs_in_a_central_transaction(app: Application) {
    migrated(&app).await;
    let repo = repository();
    create_tenant(&repo, "acme", &[]).await.unwrap();
    let manager = laravel::container::resolve::<db::DatabaseManager>()
        .await
        .unwrap();
    manager.before_starting_transaction(|_, _| Err(laravel::Error::msg("transaction refused")));

    let result = repo
        .transition(
            &id("acme"),
            TenantStatus::Pending,
            TenantStatus::Provisioning,
        )
        .await;

    assert!(
        matches!(result, Err(TenancyError::Database(_))),
        "{result:?}"
    );
    let tenant = repo.find(&id("acme")).await.unwrap().unwrap();
    assert_eq!(tenant.status, TenantStatus::Pending);
}

#[laravel::test(app = create)]
async fn data_round_trips_nested_json(app: Application) {
    migrated(&app).await;
    let repo = repository();
    let data = serde_json::json!({"plan": "pro", "limits": {"seats": 5}, "tags": ["a", "b"]});
    let new = NewTenant {
        id: id("acme"),
        strategy: Strategy::Database,
        data: data.clone(),
    };
    repo.create(&new, &[]).await.unwrap();

    let found = repo.find(&id("acme")).await.unwrap().unwrap();

    assert_eq!(found.data, data);
    assert_eq!(repo.all().await.unwrap()[0].data, data);
}

#[laravel::test(app = create)]
async fn created_at_is_set_on_insert_and_decoded(app: Application) {
    migrated(&app).await;
    let repo = repository();
    let tenant = create_tenant(&repo, "acme", &[]).await.unwrap();

    let found = repo.find(&id("acme")).await.unwrap().unwrap();

    let now = laravel::now().timestamp();
    for created in [tenant.created_at, found.created_at] {
        assert!(created > now - 5.seconds(), "{created}");
        assert!(created < now + 5.seconds(), "{created}");
    }
}

#[laravel::test(app = create)]
async fn repository_uses_the_named_central_connection_even_when_the_default_is_overridden(
    app: Application,
) {
    migrated(&app).await;
    let repo = repository();
    create_tenant(&repo, "acme", &["acme.test"]).await.unwrap();

    let found = db::using_connection("does_not_exist", async { repo.find(&id("acme")).await })
        .await
        .unwrap();

    assert_eq!(found.unwrap().id.as_str(), "acme");
}

#[laravel::test(app = create)]
async fn unknown_central_connection_is_a_database_error(app: Application) {
    migrated(&app).await;

    let error = SqlTenantRepository::new("nope")
        .find(&id("acme"))
        .await
        .unwrap_err();

    let TenancyError::Database(text) = &error else {
        panic!("expected a database error, got {error:?}");
    };
    assert!(!text.contains("sqlite://"), "{text}");
    assert!(!text.contains("password"), "{text}");
}

#[laravel::test(app = create)]
async fn created_tenant_equals_the_tenant_read_back(app: Application) {
    migrated(&app).await;
    let repo = repository();

    let created = create_tenant(&repo, "acme", &[]).await.unwrap();

    let found = repo.find(&id("acme")).await.unwrap().unwrap();
    assert_eq!(created.created_at, found.created_at);
    assert_eq!(created.data, found.data);
}

#[laravel::test(app = create)]
async fn duplicate_domain_within_one_create_is_domain_taken_and_writes_nothing(app: Application) {
    migrated(&app).await;
    let repo = repository();

    let error = create_tenant(&repo, "acme", &["a.test", "A.test"])
        .await
        .unwrap_err();

    assert!(matches!(error, TenancyError::DomainTaken), "{error:?}");
    assert_eq!(count("SELECT COUNT(*) FROM tenants").await, 0);
    assert_eq!(count("SELECT COUNT(*) FROM domains").await, 0);
}

#[laravel::test(app = create)]
async fn repository_ignores_a_real_other_default_connection(app: Application) {
    migrated(&app).await;
    let directory = tempfile::tempdir().unwrap();
    let url = format!(
        "sqlite://{}?mode=rwc",
        directory.path().join("other.sqlite").display()
    );
    db::manager().add_connection(
        "other",
        laravel::config::database::ConnectionConfig::new(url),
    );
    let repo = repository();

    db::using_connection("other", async {
        let default = db::default_connection().unwrap();
        assert_eq!(default.name(), "other");
        create_tenant(&repo, "acme", &["acme.test"]).await.unwrap();
        assert!(repo.find(&id("acme")).await.unwrap().is_some());
    })
    .await;

    assert_eq!(count("SELECT COUNT(*) FROM tenants").await, 1);
    let other = db::connection("other").unwrap();
    let tables = other
        .query("SELECT COUNT(*) FROM sqlite_master WHERE name = 'tenants'")
        .scalar::<i64>()
        .await
        .unwrap();
    assert_eq!(tables, Some(0));
}

type CreateResult = Result<tenantkit::Tenant, TenancyError>;

/// Runs one `create` per `(id, domain)` pair concurrently on separate worker threads.
async fn create_concurrently(pairs: Vec<(String, String)>) -> Vec<CreateResult> {
    let repo = std::sync::Arc::new(repository());
    let handles: Vec<_> = pairs
        .into_iter()
        .map(|(tenant, host)| {
            let repo = std::sync::Arc::clone(&repo);
            laravel::task::spawn(async move {
                repo.create(&NewTenant::new(id(&tenant)), &[domain(&host)])
                    .await
            })
        })
        .collect();
    let mut results = Vec::new();
    for handle in handles {
        results.push(handle.await.unwrap());
    }
    results
}

fn multi_thread_app() -> Application {
    create()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_creates_of_distinct_tenants_all_succeed() {
    let app = multi_thread_app();
    migrated(&app).await;
    let pairs = (0..8)
        .map(|n| (format!("tenant{n}"), format!("t{n}.test")))
        .collect();

    let results = app.scope(async || create_concurrently(pairs).await).await;

    assert!(results.iter().all(Result::is_ok), "{results:?}");
    app.scope(async || {
        assert_eq!(count("SELECT COUNT(*) FROM tenants").await, 8);
        assert_eq!(count("SELECT COUNT(*) FROM domains").await, 8);
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_creates_of_the_same_id_have_one_winner_and_already_exists_for_the_rest() {
    let app = multi_thread_app();
    migrated(&app).await;
    let pairs = (0..8)
        .map(|n| ("acme".to_owned(), format!("t{n}.test")))
        .collect();

    let results = app.scope(async || create_concurrently(pairs).await).await;

    let wins = results.iter().filter(|r| r.is_ok()).count();
    let exists = results
        .iter()
        .filter(|r| matches!(r, Err(TenancyError::AlreadyExists)))
        .count();
    assert_eq!((wins, exists), (1, 7), "{results:?}");
    app.scope(async || {
        assert_eq!(count("SELECT COUNT(*) FROM tenants").await, 1);
        assert_eq!(count("SELECT COUNT(*) FROM domains").await, 1);
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_creates_of_the_same_domain_have_one_winner_and_domain_taken_for_the_rest() {
    let app = multi_thread_app();
    migrated(&app).await;
    let pairs = (0..8)
        .map(|n| (format!("tenant{n}"), "shared.test".to_owned()))
        .collect();

    let results = app.scope(async || create_concurrently(pairs).await).await;

    let wins = results.iter().filter(|r| r.is_ok()).count();
    let taken = results
        .iter()
        .filter(|r| matches!(r, Err(TenancyError::DomainTaken)))
        .count();
    assert_eq!((wins, taken), (1, 7), "{results:?}");
    app.scope(async || {
        assert_eq!(count("SELECT COUNT(*) FROM tenants").await, 1);
        assert_eq!(count("SELECT COUNT(*) FROM domains").await, 1);
    })
    .await;
}

/// Its domains stay with a deleted tenant, so that no other tenant can take over its hosts.
#[laravel::test(app = create)]
async fn the_domain_of_a_deleted_tenant_cannot_be_released(app: Application) {
    migrated(&app).await;
    let repo = repository();
    create_tenant(&repo, "acme", &["shop.example.test"])
        .await
        .unwrap();
    create_tenant(&repo, "globex", &[]).await.unwrap();
    for (from, to) in [
        (TenantStatus::Pending, TenantStatus::Provisioning),
        (TenantStatus::Provisioning, TenantStatus::Ready),
        (TenantStatus::Ready, TenantStatus::Deleted),
    ] {
        assert!(repo.transition(&id("acme"), from, to).await.unwrap());
    }
    let shop = domain("shop.example.test");

    assert!(!repo.remove_domain(&id("acme"), &shop).await.unwrap());

    assert_eq!(
        repo.domains_of(&id("acme")).await.unwrap(),
        std::slice::from_ref(&shop)
    );
    let taken = repo.add_domain(&id("globex"), &shop).await;
    assert!(matches!(taken, Err(TenancyError::DomainTaken)), "{taken:?}");
}

#[laravel::test(app = create)]
async fn add_domain_refuses_a_deleted_tenant(app: Application) {
    migrated(&app).await;
    let repo = repository();
    create_tenant(&repo, "acme", &["shop.example.test"])
        .await
        .unwrap();
    assert!(
        repo.transition(&id("acme"), TenantStatus::Pending, TenantStatus::Deleted)
            .await
            .unwrap()
    );

    let refused = repo
        .add_domain(&id("acme"), &domain("new.example.test"))
        .await;

    assert!(
        matches!(refused, Err(TenancyError::DomainsFrozen)),
        "{refused:?}"
    );
    assert_eq!(
        repo.domains_of(&id("acme")).await.unwrap(),
        [domain("shop.example.test")]
    );
}

/// The central migrations on the PostgreSQL connection `pg`.
#[cfg(feature = "postgres")]
struct PgCentral;

#[cfg(feature = "postgres")]
impl laravel::foundation::ServiceProvider for PgCentral {
    fn register(&self, app: &mut laravel::container::Registrar) {
        app.migrations().add(tenantkit::central_migrations());
    }
}

/// The insert of a domain on PostgreSQL: its parameters in a `SELECT` list must bind.
#[cfg(feature = "postgres")]
#[tokio::test]
#[ignore = "needs a PostgreSQL server: TENANTKIT_TEST_PG_URL"]
async fn add_domain_refuses_a_deleted_tenant_on_postgres() {
    let url = std::env::var("TENANTKIT_TEST_PG_URL").expect("set TENANTKIT_TEST_PG_URL");
    let app = Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_env("DB_CONNECTION", "pg")
        .with_env("DATABASE_URL", url)
        .with_providers(|providers| {
            providers.add(PgCentral);
        })
        .create();
    app.scope(async || {
        migrated(&app).await;
        let repo = SqlTenantRepository::new("pg");
        let run = std::process::id();
        let tenant = id(&format!("pg_{run}"));
        let name = |label: &str| domain(&format!("{label}-{run}.example.test"));
        repo.create(&NewTenant::new(tenant.clone()), &[])
            .await
            .unwrap();

        repo.add_domain(&tenant, &name("first")).await.unwrap();
        let taken = repo.add_domain(&tenant, &name("first")).await;
        assert!(matches!(taken, Err(TenancyError::DomainTaken)), "{taken:?}");
        let unknown = repo.add_domain(&id("nobody_here"), &name("x")).await;
        assert!(
            matches!(unknown, Err(TenancyError::TenantNotFound)),
            "{unknown:?}"
        );
        assert!(
            repo.transition(&tenant, TenantStatus::Pending, TenantStatus::Deleted)
                .await
                .unwrap()
        );
        let refused = repo.add_domain(&tenant, &name("second")).await;
        assert!(
            matches!(refused, Err(TenancyError::DomainsFrozen)),
            "{refused:?}"
        );
        assert_eq!(repo.domains_of(&tenant).await.unwrap(), [name("first")]);
    })
    .await;
}
