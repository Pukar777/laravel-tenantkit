//! Exactly what passes the gate, what it answers, and how often it looks a host up.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use laravel::Application;
use laravel::axum::http::Method;
use laravel::container::Registrar;
use laravel::foundation::ServiceProvider;
use laravel::http::Request;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use tenantkit::util::BoxFuture;
use tenantkit::{Authorization, Authorizer, TenancyError, Tenant, TenantStatus, identify_tenant};

use super::common::app::scope;
use super::common::cache::FaultStore;
use super::common::db::{migrated, scratch_path, seed_tenant};
use super::support::{
    ACME, Asked, CENTRAL_URL, Counters, Earlier, SHOP, UNKNOWN, base, counters, counting, gated,
    get, provider, refused, seed_two, tamper,
};

/// Production, one shared host, and a `tamper` that runs before the gate.
fn strict() -> Application {
    gated()
        .with_env("APP_ENV", "production")
        .with_env("TENANCY_SHARED_HOSTS", "api.example.test")
        .with_middleware(|middleware, _| {
            middleware.prepend(tamper);
        })
        .create()
}

/// `(Host, status)` for every class of host; see the order of the gate's checks.
const HOSTS: &[(&str, u16)] = &[
    ("app.test", 200),
    ("APP.test:8443", 200),
    ("acme.app.test", 200),
    ("shop.example.test", 200),
    // Shared: it passes, and no claim names a tenant.
    ("api.example.test", 404),
    // An IPv4 literal passes only as a registered row.
    ("192.0.2.7", 200),
    ("192.0.2.8", 400),
    ("127.0.0.1", 400),
    ("nope.app.test", 400),
    ("www.app.test", 400),
    // Deeper than one label, and rows under a central domain.
    ("a.acme.app.test", 400),
    ("a.b.app.test", 400),
    ("evil.app.test", 400),
    ("nobody.example.test", 400),
    ("[::1]", 400),
    ("[2001:db8::1]:80", 400),
    ("localhost", 400),
    ("a_b.app.test", 400),
    ("a@app.test", 400),
    ("app.test.evil.com", 400),
    ("app.test.", 400),
    ("app.test.:8000", 400),
    ("shop.example.test.", 400),
    ("acme.app.test.", 400),
    ("", 400),
];

#[laravel::test(app = strict)]
async fn only_vouched_hosts_pass(app: Application) {
    seed_two(&app).await;
    let rows = ["192.0.2.7", "a.b.app.test", "evil.app.test"];
    seed_tenant("rows", TenantStatus::Ready, &rows).await;
    for (host, expected) in HOSTS {
        let response = app
            .get("/whoami")
            .header("host", host)
            .header("accept", "application/json")
            .await;
        assert_eq!(response.status().as_u16(), *expected, "`{host}`");
        if *expected == 400 {
            assert!(response.text().contains("Bad request."), "`{host}`");
        }
    }
    let ran_for: Vec<String> = counters()
        .await
        .recorded()
        .into_iter()
        .map(|(_, host)| host)
        .collect();
    assert!(!ran_for.iter().any(|host| host.contains("nobody")));

    for (url, header, value) in [
        // No host at all.
        ("/whoami", "x-tamper-drop-host", "1"),
        // Two `Host` headers, even equal ones.
        (CENTRAL_URL, "x-tamper-extra-host", "app.test"),
        (ACME, "x-tamper-extra-host", "globex.app.test"),
    ] {
        let mut request = app
            .get(url)
            .header(header, value)
            .header("accept", "application/json");
        if url.starts_with('/') {
            request = request.header("host", "");
        }
        assert_refused_by_the_gate(&request.await, &format!("{url} {header}"));
    }
    // An absolute-form authority that disagrees with `Host`, both ways.
    for (url, host) in [
        (CENTRAL_URL, "acme.app.test"),
        (ACME, "app.test"),
        (ACME, "nobody.example.test"),
    ] {
        let response = app
            .get(url)
            .header("host", host)
            .header("accept", "application/json")
            .await;
        assert_refused_by_the_gate(&response, &format!("{url} {host}"));
    }
}

/// Identification answers an ambiguous host with a 400 too, so the status alone does not show
/// that the gate refused it.
fn assert_refused_by_the_gate(response: &TestResponse, case: &str) {
    assert_eq!(response.status().as_u16(), 400, "{case}");
    assert!(response.text().contains("Bad request."), "{case}");
}

#[laravel::test(app = strict)]
async fn unknown_and_deleted_tenant_hosts_answer_the_same(app: Application) {
    seed_two(&app).await;
    seed_tenant("gone", TenantStatus::Deleted, &["gone.example.test"]).await;
    for (deleted, unknown) in [
        ("http://gone.app.test/whoami", "http://nope.app.test/whoami"),
        ("http://gone.example.test/whoami", UNKNOWN),
    ] {
        let answer = get(&app, deleted).await;
        assert!(refused(&answer), "{deleted}: {answer:?}");
        assert_eq!(answer, get(&app, unknown).await, "{deleted}");
    }
}

#[laravel::test(app = strict)]
async fn unready_tenant_hosts_keep_403_and_503(app: Application) {
    migrated(&app).await;
    for (tenant, status, expected) in [
        ("sleepy", TenantStatus::Suspended, 403),
        ("waiting", TenantStatus::Pending, 503),
        ("working", TenantStatus::Provisioning, 503),
        ("broken", TenantStatus::Failed, 503),
    ] {
        let custom = format!("{tenant}.example.test");
        seed_tenant(tenant, status, &[&custom]).await;
        for host in [custom, format!("{tenant}.app.test")] {
            let url = format!("http://{host}/whoami");
            assert_eq!(get(&app, &url).await.0, expected, "{url}");
        }
    }
    assert_eq!(counters().await.wraps(), 0);
}

struct Allow;

impl Authorizer for Allow {
    fn authorize<'a>(
        &'a self,
        _request: &'a mut Request,
        _tenant: &'a Tenant,
    ) -> BoxFuture<'a, Result<Authorization, TenancyError>> {
        Box::pin(async { Ok(Authorization::Allow) })
    }
}

async fn claimed() -> String {
    scope()
}

/// Routes that take a header or a path claim.
struct Claims;

impl ServiceProvider for Claims {
    fn register(&self, app: &mut Registrar) {
        app.routing().web(|route| {
            route.get("/claimed", claimed).middleware(identify_tenant);
            route
                .prefix("/{tenant}")
                .middleware(identify_tenant)
                .group(|route| {
                    route.get("/claimed", claimed);
                });
        });
    }
}

const SHARED: &str = "api.example.test,api.app.test";

fn claiming() -> Application {
    let counters = Arc::<Counters>::default();
    base()
        .with_env("APP_ENV", "production")
        .with_env("TENANCY_SHARED_HOSTS", SHARED)
        .with_providers(move |providers| {
            providers.add(Earlier(counters.clone()));
            providers.add(Claims);
            providers.add(
                provider()
                    .custom_domains()
                    .header_resolver("x-tenant", 10)
                    .path_resolver(20)
                    .authorizer(Arc::new(Allow)),
            );
        })
        .create()
}

/// The shared hosts without the gate: the rule is the resolvers', not the gate's.
fn shared_without_gate() -> Application {
    base()
        .with_env("TENANCY_SHARED_HOSTS", SHARED)
        .with_providers(|providers| {
            providers.add(provider());
        })
        .create()
}

#[laravel::test(app = claiming)]
async fn a_shared_host_serves_claims_and_never_resolves_by_host(app: Application) {
    seed_two(&app).await;
    // A tenant whose id is the shared label, and a row for a shared host: neither serves it.
    seed_tenant("api", TenantStatus::Ready, &["api.example.test"]).await;
    for host in ["api.example.test", "api.app.test", "API.example.test:80"] {
        let response = app.get("/claimed").header("host", host).await;
        assert_eq!(response.status().as_u16(), 404, "{host}");

        let by_header = app
            .get("/claimed")
            .header("host", host)
            .header("x-tenant", "globex")
            .await;
        assert_eq!(by_header.text(), "tenant:globex", "{host}");

        let by_path = app.get("/acme/claimed").header("host", host).await;
        assert_eq!(by_path.text(), "tenant:acme", "{host}");
    }
    let by_subdomain = get(&app, "http://acme.app.test/claimed").await;
    assert_eq!(by_subdomain, (200, "tenant:acme".to_owned()));

    let ungated = shared_without_gate();
    ungated
        .scope(async || {
            seed_two(&ungated).await;
            seed_tenant("api", TenantStatus::Ready, &["api.example.test"]).await;
            for url in [
                "http://api.example.test/whoami",
                "http://api.app.test/whoami",
            ] {
                assert_eq!(get(&ungated, url).await.0, 404, "{url}");
            }
        })
        .await;
}

#[laravel::test(app = strict)]
async fn one_request_looks_the_host_up_once(_app: Application) {
    let asked = Arc::new(Asked::default());
    let app = counting(
        gated().with_env("TENANCY_SHARED_HOSTS", "api.example.test"),
        &asked,
    )
    .create();
    app.scope(async || {
        seed_two(&app).await;
        for (url, status, lookups) in [
            (ACME, 200, 1),
            (SHOP, 200, 1),
            (UNKNOWN, 400, 1),
            ("http://nope.app.test/whoami", 400, 1),
            (CENTRAL_URL, 200, 0),
            ("http://api.example.test/whoami", 404, 0),
        ] {
            let before = asked.lookups();
            assert_eq!(get(&app, url).await.0, status, "{url}");
            assert_eq!(asked.lookups() - before, lookups, "{url}");
        }
    })
    .await;
}

#[laravel::test(app = strict)]
async fn a_failing_lookup_never_passes_a_host(_app: Application) {
    let asked = Arc::new(Asked::default());
    let app = counting(gated().with_env("APP_ENV", "production"), &asked).create();
    app.scope(async || {
        seed_two(&app).await;
        asked.broken.store(true, Ordering::SeqCst);
        for url in [ACME, SHOP, UNKNOWN] {
            let answer = get(&app, url).await;
            assert_eq!(answer.0, 500, "{url}: {answer:?}");
        }
        assert_eq!(counters().await.recorded(), []);
        assert_eq!(get(&app, CENTRAL_URL).await, (200, "central".to_owned()));
    })
    .await;
}

#[laravel::test(app = strict)]
async fn a_broken_lookup_cache_never_passes_an_unknown_host(_app: Application) {
    let store = FaultStore::default();
    let app = store
        .register(gated())
        .with_env("TENANCY_LOOKUP_CACHE_TTL", "30")
        .create();
    app.scope(async || {
        seed_two(&app).await;
        for _ in 0..2 {
            assert_eq!(get(&app, ACME).await.0, 200);
        }
        store.fail(|_| true);
        assert!(refused(&get(&app, UNKNOWN).await));
        assert!(refused(&get(&app, "http://nope.app.test/whoami").await));
        assert_eq!(get(&app, ACME).await, (200, "tenant:acme".to_owned()));
        assert_eq!(get(&app, SHOP).await, (200, "tenant:acme".to_owned()));
    })
    .await;
}

#[laravel::test(app = strict)]
async fn the_gate_covers_unmatched_routes_files_and_options(_app: Application) {
    let root = scratch_path("public-base", "");
    std::fs::create_dir_all(root.join("public")).unwrap();
    std::fs::write(root.join("public/hello.txt"), "a public file").unwrap();
    let app = gated()
        .with_env("APP_ENV", "production")
        .with_env("APP_BASE_PATH", root.display().to_string())
        .create();
    app.scope(async || {
        seed_two(&app).await;
        for (method, path, known) in [
            (Method::GET, "/nothing-here", 404),
            (Method::POST, "/whoami", 405),
            (Method::GET, "/hello.txt", 200),
            (Method::OPTIONS, "/whoami", 200),
        ] {
            for (host, expected) in [("shop.example.test", known), ("nobody.example.test", 400)] {
                let response = app
                    .request(method.clone(), path)
                    .header("host", host)
                    .header("origin", "http://elsewhere.test")
                    .header("access-control-request-method", "GET")
                    .await;
                let status = response.status().as_u16();
                // A preflight may answer 200 or 204.
                let status = if status == 204 { 200 } else { status };
                assert_eq!(status, expected, "{method} {path} {host}");
            }
        }
    })
    .await;
}

/// `tamper` runs after the gate and before `identify_tenant`.
struct RewriteAfterTheGate;

impl ServiceProvider for RewriteAfterTheGate {
    fn register(&self, app: &mut Registrar) {
        app.middleware().append(tamper);
    }
}

fn rewritten_after() -> Application {
    let counters = Arc::<Counters>::default();
    base()
        .with_env("APP_ENV", "production")
        .with_providers(move |providers| {
            providers.add(Earlier(counters.clone()));
            providers.add(RewriteAfterTheGate);
            providers.add(provider().custom_domains());
        })
        .create()
}

#[laravel::test(app = strict)]
async fn a_host_rewritten_around_the_gate_is_refused(app: Application) {
    seed_two(&app).await;
    // Before the gate: what the request says now is not what the kernel saw.
    for (url, header, host) in [
        (ACME, "x-tamper-forwarded", "shop.example.test"),
        (ACME, "x-tamper-forwarded", "nobody.example.test"),
        (UNKNOWN, "x-tamper-forwarded", "acme.app.test"),
        (CENTRAL_URL, "x-tamper-forwarded", "acme.app.test"),
        (ACME, "x-tamper-forwarded", "app.test"),
        (ACME, "x-tamper-host", "shop.example.test"),
        (UNKNOWN, "x-tamper-host", "acme.app.test"),
    ] {
        let response = app.get(url).header(header, host).await;
        assert_eq!(response.status().as_u16(), 400, "{url} {header} {host}");
    }
    // Letter case and port are not a difference.
    let same = app
        .get(ACME)
        .header("x-tamper-forwarded", "ACME.app.test:9999")
        .await;
    assert_eq!(same.text(), "tenant:acme");

    let app = rewritten_after();
    app.scope(async || {
        seed_two(&app).await;
        for host in [
            "globex.app.test",
            "app.test",
            "nobody.example.test",
            "[::1]",
        ] {
            let response = app.get(ACME).header("x-tamper-forwarded", host).await;
            assert_eq!(response.status().as_u16(), 500, "{host}");
        }
        // A `Host` that now disagrees with the URI is ambiguous, as it always was.
        let response = app
            .get(ACME)
            .header("x-tamper-host", "globex.app.test")
            .await;
        assert_eq!(response.status().as_u16(), 400);
        assert_eq!(counters().await.wraps(), 0);
        assert_eq!(get(&app, ACME).await, (200, "tenant:acme".to_owned()));
    })
    .await;
}
