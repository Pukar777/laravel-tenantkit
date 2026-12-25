//! The host gate of `TenancyServiceProvider::custom_domains` on an application with the real
//! provider: the framework's host check is off, so this gate is what stands between a forged
//! `Host` and the application. SEC-09, SEC-04 and INV-3.
#![allow(clippy::unwrap_used, clippy::expect_used)]

#[path = "domain_gate/boot.rs"]
mod boot;
#[path = "domain_gate/commands.rs"]
mod commands;
mod common;
#[path = "domain_gate/rules.rs"]
mod rules;
#[path = "domain_gate/support.rs"]
mod support;

use laravel::Application;
use laravel::testing::prelude::*;
use tenantkit::{Lifecycle, TenantStatus};

use common::cache::FaultStore;
use common::db::seed_tenant;
use support::{
    ACME, CENTRAL_URL, SHOP, UNKNOWN, counters, create, domain, domains, gated, get, id,
    production, record_late, refused, seed_two, status_with,
};

/// The gate with the lookup cache on.
fn cached() -> Application {
    FaultStore::default()
        .register(gated())
        .with_env("TENANCY_LOOKUP_CACHE_TTL", "30")
        .create()
}

#[laravel::test(app = production)]
async fn an_unknown_host_is_400_bad_request(app: Application) {
    for app in [app, create()] {
        app.scope(async || {
            seed_two(&app).await;
            for url in [UNKNOWN, "http://nope.app.test/whoami"] {
                let answer = get(&app, url).await;
                assert!(refused(&answer), "{url}: {answer:?}");
            }
            assert_eq!(counters().await.recorded(), []);
            assert_eq!(counters().await.wraps(), 0);
            assert_eq!(get(&app, ACME).await, (200, "tenant:acme".to_owned()));
        })
        .await;
    }
}

#[laravel::test(app = production)]
async fn a_mixed_case_known_domain_is_accepted(app: Application) {
    seed_two(&app).await;
    for (host, scope) in [
        ("SHOP.Example.TEST:8443", "tenant:acme"),
        ("Acme.APP.Test:8000", "tenant:acme"),
        ("App.TEST:8000", "central"),
    ] {
        let response = app.get("/whoami").header("host", host).await;
        assert_eq!(
            (response.status().as_u16(), response.text()),
            (200, scope.to_owned()),
            "{host}"
        );
    }
}

#[laravel::test(app = cached)]
async fn a_newly_added_domain_is_accepted_without_restart(app: Application) {
    seed_two(&app).await;
    let new = "http://new.example.test/whoami";
    // Twice: the second miss is cached.
    for _ in 0..2 {
        assert!(refused(&get(&app, new).await));
    }

    domains()
        .await
        .add(&id("acme"), &domain("new.example.test"))
        .await
        .unwrap();

    assert_eq!(get(&app, new).await, (200, "tenant:acme".to_owned()));
}

#[laravel::test(app = cached)]
async fn a_removed_domain_is_400_after_invalidation(app: Application) {
    seed_two(&app).await;
    for _ in 0..2 {
        assert_eq!(get(&app, SHOP).await, (200, "tenant:acme".to_owned()));
    }

    domains()
        .await
        .remove(&id("acme"), &domain("shop.example.test"))
        .await
        .unwrap();

    let answer = get(&app, SHOP).await;
    assert!(refused(&answer), "{answer:?}");
}

#[laravel::test(app = production)]
async fn a_forged_x_forwarded_host_without_trusted_proxies_is_ignored(app: Application) {
    seed_two(&app).await;
    let forged = app
        .get(UNKNOWN)
        .header("x-forwarded-host", "shop.example.test")
        .await;
    assert_eq!(forged.status().as_u16(), 400);
    for value in [
        "evil.example.test",
        "globex.app.test",
        "evil.example.test, app.test",
    ] {
        let served = app.get(SHOP).header("x-forwarded-host", value).await;
        assert_eq!(
            (served.status().as_u16(), served.text()),
            (200, "tenant:acme".to_owned()),
            "{value}"
        );
    }
    let link = app
        .get("http://shop.example.test/where")
        .header("x-forwarded-host", "evil.example.test")
        .await;
    assert_eq!(link.text(), "tenant:acme http://shop.example.test");
}

fn behind_a_proxy() -> Application {
    gated()
        .with_env("APP_ENV", "production")
        .with_middleware(|middleware, _| {
            middleware.trust_proxies(["127.0.0.1"]);
        })
        .create()
}

#[laravel::test(app = behind_a_proxy)]
async fn with_trusted_proxies_the_forwarded_host_is_gated_too(app: Application) {
    seed_two(&app).await;
    let forwarded = "x-forwarded-host";
    for unknown in ["nobody.example.test", "nope.app.test", "app.test."] {
        let status = status_with(&app, CENTRAL_URL, forwarded, unknown).await;
        assert_eq!(status, 400, "{unknown}");
    }
    let known = app
        .get(CENTRAL_URL)
        .header(forwarded, "shop.example.test")
        .await;
    assert_eq!(
        (known.status().as_u16(), known.text()),
        (200, "tenant:acme".to_owned())
    );
    for list in [
        "shop.example.test, acme.app.test",
        "nobody.test, shop.example.test",
    ] {
        let status = status_with(&app, CENTRAL_URL, forwarded, list).await;
        assert_eq!(status, 400, "{list}");
    }
}

fn with_a_late_recorder() -> Application {
    gated()
        .with_env("APP_ENV", "production")
        .with_middleware(|middleware, _| {
            middleware.append(record_late);
        })
        .create()
}

#[laravel::test(app = with_a_late_recorder)]
async fn the_gate_runs_before_any_other_global_middleware(app: Application) {
    seed_two(&app).await;
    for url in [UNKNOWN, "http://nope.app.test/whoami"] {
        assert!(refused(&get(&app, url).await), "{url}");
    }
    assert_eq!(counters().await.recorded(), []);

    assert_eq!(get(&app, SHOP).await.0, 200);
    let ran: Vec<&str> = counters().await.recorded().iter().map(|r| r.0).collect();
    assert_eq!(ran, ["prepended", "appended", "late"]);
}

#[laravel::test(app = production)]
async fn up_fast_path_never_enters_a_tenant(app: Application) {
    seed_two(&app).await;
    seed_tenant("sleepy", TenantStatus::Ready, &["sleepy.example.test"]).await;
    let lifecycle = laravel::container::resolve::<Lifecycle>().await.unwrap();
    lifecycle.suspend(&id("sleepy")).await.unwrap();

    for url in [
        "http://app.test/up",
        "http://acme.app.test/up",
        "http://sleepy.example.test/up",
        "http://nobody.example.test/up",
    ] {
        assert_eq!(get(&app, url).await.0, 200, "{url}");
    }

    assert_eq!(counters().await.recorded(), []);
    assert_eq!(counters().await.wraps(), 0);
}
