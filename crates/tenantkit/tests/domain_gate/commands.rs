//! `tenants:domain`, `Domains` and `tenants:create --domain`.

use std::sync::{Arc, Mutex};

use laravel::Application;
use laravel::event::{Dispatcher, Event};
use laravel::testing::TestCommandResult;
use laravel::testing::prelude::*;
use tenantkit::events::{DomainAdded, DomainRemoved};
use tenantkit::{SqlTenantRepository, TenancyError, TenantRepository, TenantStatus};

use super::common::cache::{FaultStore, TOKEN};
use super::common::db::{CENTRAL, migrated, seed_tenant};
use super::support::{SHOP, domain, domains, gated, get, id, refused, seed_two};

fn text(result: &TestCommandResult) -> String {
    format!("{}\n{}", result.output(), result.error_output())
}

async fn domains_of(tenant: &str) -> Vec<String> {
    let found = SqlTenantRepository::new(CENTRAL)
        .domains_of(&id(tenant))
        .await
        .unwrap();
    found.iter().map(|d| d.as_str().to_owned()).collect()
}

fn with_hosts() -> Application {
    gated()
        .with_env("APP_URL", "http://www.example.test")
        .with_env("TENANCY_SHARED_HOSTS", "api.example.test")
        .create()
}

#[laravel::test(app = with_hosts)]
async fn domain_add_rejects_central_and_central_subdomains(app: Application) {
    seed_two(&app).await;
    for name in [
        "app.test",
        "APP.test.",
        "shop.app.test",
        "a.b.app.test",
        "api.example.test",
        "192.0.2.7",
        "127.0.0.1",
        "www.example.test",
    ] {
        let outcome = domains().await.add(&id("acme"), &domain(name)).await;
        assert!(
            matches!(outcome, Err(TenancyError::InvalidDomain { .. })),
            "{name}: {outcome:?}"
        );
        let result = app
            .command(&format!("tenants:domain add acme {name}"))
            .await;
        result.assert_failed();
        assert!(text(&result).contains("invalid domain name"), "{name}");
    }
    assert_eq!(domains_of("acme").await, ["shop.example.test"]);
}

/// What the listeners saw: the event, and who the row said owned the domain when it arrived.
#[derive(Clone, Default)]
struct Recorder(Arc<Mutex<Vec<String>>>);

impl Recorder {
    async fn record(&self, what: String, name: &str) -> laravel::Result<()> {
        let owner = SqlTenantRepository::new(CENTRAL)
            .find_by_domain(&domain(name))
            .await?;
        let owner = owner.map_or_else(|| "nobody".to_owned(), |t| t.id.to_string());
        self.0
            .lock()
            .unwrap()
            .push(format!("{what} (row: {owner})"));
        Ok(())
    }

    fn listen(&self, events: &mut Dispatcher) {
        let recorder = self.clone();
        events.listen(move |event: Event<DomainAdded>| {
            let recorder = recorder.clone();
            async move {
                let what = format!("added {} {}", event.id, event.domain);
                recorder.record(what, event.domain.as_str()).await
            }
        });
        let recorder = self.clone();
        events.listen(move |event: Event<DomainRemoved>| {
            let recorder = recorder.clone();
            async move {
                let what = format!("removed {} {}", event.id, event.domain);
                recorder.record(what, event.domain.as_str()).await
            }
        });
    }

    fn seen(&self) -> Vec<String> {
        self.0.lock().unwrap().clone()
    }
}

#[laravel::test(app = with_hosts)]
async fn domain_commands_emit_events_and_invalidate(_app: Application) {
    let recorder = Recorder::default();
    let listening = recorder.clone();
    let app = FaultStore::default()
        .register(gated())
        .with_env("TENANCY_LOOKUP_CACHE_TTL", "30")
        .with_events(move |events, _| listening.listen(events))
        .create();
    app.scope(async || {
        seed_two(&app).await;
        let new = "http://new.example.test/whoami";
        for _ in 0..2 {
            assert!(refused(&get(&app, new).await));
        }

        app.command("tenants:domain add acme new.example.test")
            .await
            .assert_successful();
        assert_eq!(get(&app, new).await, (200, "tenant:acme".to_owned()));
        assert_eq!(get(&app, new).await.0, 200);

        app.command("tenants:domain remove acme new.example.test")
            .await
            .assert_successful();
        assert!(refused(&get(&app, new).await));

        // Nothing happens, so nothing is announced.
        app.command("tenants:domain remove acme new.example.test")
            .await
            .assert_failed();
        app.command("tenants:domain add acme shop.example.test")
            .await
            .assert_failed();
        app.command("tenants:domain add globex shop.example.test")
            .await
            .assert_failed();

        assert_eq!(
            recorder.seen(),
            [
                "added acme new.example.test (row: acme)",
                "removed acme new.example.test (row: nobody)",
            ]
        );
    })
    .await;
}

#[laravel::test(app = with_hosts)]
async fn domain_commands_tell_deleted_from_not_owned(app: Application) {
    seed_two(&app).await;
    seed_tenant("gone", TenantStatus::Deleted, &["gone.example.test"]).await;
    let service = domains().await;
    let shop = domain("shop.example.test");
    let gone = domain("gone.example.test");
    let fresh = domain("fresh.example.test");

    for outcome in [
        service.remove(&id("gone"), &gone).await,
        service.add(&id("gone"), &fresh).await,
    ] {
        assert!(
            matches!(outcome, Err(TenancyError::DomainsFrozen)),
            "{outcome:?}"
        );
    }
    let not_owned = service.remove(&id("globex"), &shop).await;
    assert!(
        matches!(not_owned, Err(TenancyError::DomainNotOwned)),
        "{not_owned:?}"
    );
    for outcome in [
        service.remove(&id("nobody"), &shop).await,
        service.add(&id("nobody"), &fresh).await,
    ] {
        assert!(
            matches!(outcome, Err(TenancyError::TenantNotFound)),
            "{outcome:?}"
        );
    }
    let taken = service.add(&id("globex"), &shop).await;
    assert!(matches!(taken, Err(TenancyError::DomainTaken)), "{taken:?}");

    the_command_says_why(&app).await;
    other_statuses_can_change().await;
    the_last_domain_and_central_rows_are_said(&app).await;
}

async fn the_command_says_why(app: &Application) {
    for (command, expected) in [
        ("remove gone gone.example.test", "the tenant is deleted"),
        ("add gone fresh.example.test", "the tenant is deleted"),
        ("remove globex shop.example.test", "does not own"),
        ("remove nobody shop.example.test", "not found"),
    ] {
        let result = app.command(&format!("tenants:domain {command}")).await;
        result.assert_failed();
        assert!(
            text(&result).contains(expected),
            "{command}: {}",
            text(&result)
        );
    }
    assert_eq!(domains_of("gone").await, ["gone.example.test"]);
}

async fn other_statuses_can_change() {
    let service = domains().await;
    for (tenant, status) in [
        ("sleepy", TenantStatus::Suspended),
        ("waiting", TenantStatus::Pending),
        ("broken", TenantStatus::Failed),
    ] {
        seed_tenant(tenant, status, &[]).await;
        let name = domain(&format!("{tenant}.example.test"));
        service.add(&id(tenant), &name).await.unwrap();
        service.remove(&id(tenant), &name).await.unwrap();
    }
}

async fn the_last_domain_and_central_rows_are_said(app: &Application) {
    seed_tenant(
        "rows",
        TenantStatus::Ready,
        &["rows.app.test", "r.example.test"],
    )
    .await;
    let first = app
        .command("tenants:domain remove rows rows.app.test")
        .await;
    first.assert_successful();
    let said = text(&first);
    assert!(said.contains("subdomain"), "{said}");
    assert!(!said.contains("no registered domain left"), "{said}");

    let last = app
        .command("tenants:domain remove rows r.example.test")
        .await;
    last.assert_successful();
    let said = text(&last);
    assert!(said.contains("no registered domain left"), "{said}");
    assert!(!said.contains("subdomain still"), "{said}");
}

#[laravel::test(app = with_hosts)]
async fn a_domain_command_reports_a_failed_invalidation(_app: Application) {
    let store = FaultStore::default();
    let app = store
        .register(gated())
        .with_env("TENANCY_LOOKUP_CACHE_TTL", "30")
        .create();
    app.scope(async || {
        seed_two(&app).await;
        for (command, owned) in [
            ("tenants:domain add acme new.example.test", true),
            ("tenants:domain remove acme new.example.test", false),
        ] {
            store.fail(|op| op.name == "put" && op.key.ends_with(TOKEN));
            let failed = app.command(command).await;
            assert_eq!(failed.exit_code(), 1, "{command}");
            let said = text(&failed);
            assert!(said.contains("the change was saved"), "{said}");
            assert!(said.contains("TENANCY_LOOKUP_CACHE_TTL"), "{said}");
            let has = domains_of("acme")
                .await
                .contains(&"new.example.test".to_owned());
            assert_eq!(has, owned, "{command}");

            store.heal();
            let drops = store.count(|op| op.name == "put" && op.key.ends_with(TOKEN));
            let again = app.command(command).await;
            assert_eq!(again.exit_code(), 1, "{command}");
            let said = text(&again);
            assert!(said.contains("cached lookups were dropped"), "{said}");
            let after = store.count(|op| op.name == "put" && op.key.ends_with(TOKEN));
            assert!(after > drops, "{command}");
        }
        assert_eq!(get(&app, SHOP).await.0, 200);
    })
    .await;
}

#[laravel::test(app = with_hosts)]
async fn tenants_create_refuses_a_shared_host(app: Application) {
    migrated(&app).await;
    for host in ["api.example.test", "API.Example.test."] {
        let result = app
            .command(&format!(
                "tenants:create acme --domain ok.example.test --domain {host}"
            ))
            .await;
        result.assert_failed();
        assert!(
            text(&result).contains("a shared host cannot be a tenant's domain"),
            "{}",
            text(&result)
        );
    }
    assert!(
        SqlTenantRepository::new(CENTRAL)
            .all()
            .await
            .unwrap()
            .is_empty()
    );
}
