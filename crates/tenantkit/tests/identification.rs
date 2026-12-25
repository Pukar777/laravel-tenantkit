//! Integration tests of host identification and the `identify_tenant` middleware, through a real
//! application: SQLite central registry, SQLite tenant databases, the framework's own kernel and
//! trusted-proxy handling, and the test client's absolute-URI `Host`.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use laravel::Application;
use laravel::container::{Inject, Registrar};
use laravel::foundation::ServiceProvider;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use tenantkit::tenancy;
use tenantkit::util::BoxFuture;
use tenantkit::{
    DomainName, DomainResolver, HostPolicy, Identification, Resolution, Resolver, ResolverChain,
    SqlTenantRepository, SubdomainResolver, Tenancy, TenantRepository, TenantStatus,
    identify_tenant,
};

use common::db::{CENTRAL, builder, migrated, seed_tenant};
use common::harness::{Harness, read_marker};

const CENTRAL_HOST: &str = "app.test";

/// Where the test hands the tenancy runtime to the application once it has one (the harness
/// needs an application scope to be built).
struct Handoff(OnceLock<Arc<Tenancy>>);

/// Counts the handler runs of `/count`.
struct Hits(AtomicUsize);

/// What a package would register: repository, resolvers, identification, the middleware, and the
/// routes of the host application under test.
struct Provider {
    trusted_proxies: Option<&'static str>,
    conflicting: bool,
}

impl ServiceProvider for Provider {
    fn register(&self, app: &mut Registrar) {
        app.singleton(|_| async { Ok(Handoff(OnceLock::new())) });
        app.singleton(|_| async { Ok(Hits(AtomicUsize::new(0))) });
        app.singleton_as::<Tenancy, _, _>(|container| async move {
            let handoff = container.resolve::<Handoff>().await?;
            handoff
                .0
                .get()
                .cloned()
                .ok_or_else(|| laravel::Error::msg("the test installed no tenancy runtime"))
        });
        let conflicting = self.conflicting;
        app.singleton(move |_| async move { Ok(identification(conflicting)?) });
        app.middleware().append(identify_tenant);
        if let Some(proxies) = self.trusted_proxies {
            app.middleware().trust_proxies([proxies]);
        }
        app.routing().web(|route| {
            route.get("/whoami", whoami);
            route.get("/boom", boom);
            route.get("/count", count);
            route.get("/marker", marker);
            route.get("/slow", slow);
        });
    }
}

/// Always answers `globex`, to disagree with the subdomain resolver.
struct AlwaysGlobex;

impl Resolver for AlwaysGlobex {
    fn name(&self) -> &'static str {
        "always-globex"
    }

    fn trusted(&self) -> bool {
        true
    }

    fn resolve<'a>(
        &'a self,
        _request: &'a laravel::http::Request,
    ) -> BoxFuture<'a, Result<Option<Resolution>, tenantkit::TenancyError>> {
        Box::pin(async {
            Ok(Some(Resolution {
                tenant: common::tenant("globex").as_ref().clone(),
                source: "always-globex",
            }))
        })
    }
}

fn identification(conflicting: bool) -> Result<Identification, tenantkit::TenancyError> {
    let hosts = Arc::new(HostPolicy::new(vec![DomainName::parse(CENTRAL_HOST)?]));
    let repo: Arc<dyn TenantRepository> = Arc::new(SqlTenantRepository::new(CENTRAL));
    let mut resolvers: Vec<Arc<dyn Resolver>> = vec![
        Arc::new(SubdomainResolver::new(repo.clone(), hosts.clone())),
        Arc::new(DomainResolver::new(repo, hosts.clone())),
    ];
    if conflicting {
        resolvers.push(Arc::new(AlwaysGlobex));
    }
    Ok(Identification::new(
        ResolverChain::try_new(resolvers)?,
        hosts,
    ))
}

/// `tenant:<id>`, `central` (inside the central scope) or `unscoped` (no scope at all, which
/// means the middleware did not run).
fn scope() -> String {
    match tenancy::try_current() {
        Some(tenant) => format!("tenant:{}", tenant.id),
        None if tenancy::is_central() => "central".to_owned(),
        None => "unscoped".to_owned(),
    }
}

async fn whoami() -> String {
    scope()
}

async fn boom() -> String {
    let who = scope();
    panic!("exploded while serving {who}");
}

async fn count(hits: Inject<Hits>) -> String {
    hits.0.fetch_add(1, Ordering::SeqCst);
    scope()
}

/// The scope and the marker row of the database the handler sees as its default connection.
async fn marker() -> laravel::Result<String> {
    Ok(format!("{}:{}", scope(), read_marker().await?))
}

/// Sleeps, then reports the scope before and after a read of the default database (the tenant's
/// own; the central host has no `info` table and just reports its scope twice).
async fn slow() -> laravel::Result<String> {
    tokio::time::sleep(Duration::from_millis(5)).await;
    let first = scope();
    tokio::task::yield_now().await;
    let marker = if tenancy::try_current().is_some() {
        read_marker().await?
    } else {
        "-".to_owned()
    };
    Ok(format!("{first}:{marker}:{}", scope()))
}

fn create() -> Application {
    app_with(None, false)
}

fn create_behind_proxy() -> Application {
    app_with(Some("10.0.0.0/8"), false)
}

fn create_with_a_conflicting_resolver() -> Application {
    app_with(None, true)
}

fn app_with(trusted_proxies: Option<&'static str>, conflicting: bool) -> Application {
    builder()
        .with_env("APP_DEBUG", "false")
        .with_providers(move |providers| {
            providers.add(Provider {
                trusted_proxies,
                conflicting,
            });
        })
        .create()
}

/// Migrates the central database, seeds tenants (central rows and tenant files), and hands the
/// harness' runtime to the application.
async fn install(app: &Application, tenants: &[(&str, TenantStatus, &[&str])]) -> Harness {
    migrated(app).await;
    let harness = Harness::new(8);
    for (id, status, domains) in tenants {
        seed_tenant(id, *status, domains).await;
        harness.seed(id).await;
    }
    let handoff = laravel::container::resolve::<Handoff>().await.unwrap();
    assert!(
        handoff.0.set(harness.tenancy.clone()).is_ok(),
        "installed twice"
    );
    harness
}

const READY: TenantStatus = TenantStatus::Ready;

/// `acme` and `globex` are ready; `umbrella` is suspended.
async fn standard(app: &Application) -> Harness {
    install(
        app,
        &[
            ("acme", READY, &["shop.example.test"]),
            ("globex", READY, &[]),
            (
                "umbrella",
                TenantStatus::Suspended,
                &["umbrella.example.test"],
            ),
        ],
    )
    .await
}

async fn hits() -> usize {
    laravel::container::resolve::<Hits>()
        .await
        .unwrap()
        .0
        .load(Ordering::SeqCst)
}

fn assert_generic(response: &TestResponse, forbidden: &[&str]) {
    let body = response.text().to_lowercase();
    for word in forbidden {
        assert!(!body.contains(word), "the body leaks `{word}`: {body}");
    }
}

#[laravel::test(app = create)]
async fn central_host_serves_without_a_tenant(app: Application) {
    let _harness = standard(&app).await;
    let response = app.get("http://app.test/whoami").await;
    response.assert_ok();
    assert_eq!(response.text(), "central");
}

#[laravel::test(app = create)]
async fn a_subdomain_serves_its_ready_tenant(app: Application) {
    let _harness = standard(&app).await;
    let response = app.get("http://acme.app.test/whoami").await;
    response.assert_ok();
    assert_eq!(response.text(), "tenant:acme");
    assert_eq!(
        app.get("http://globex.app.test/whoami").await.text(),
        "tenant:globex"
    );
}

#[laravel::test(app = create)]
async fn a_custom_domain_serves_its_tenant(app: Application) {
    let _harness = standard(&app).await;
    let response = app.get("http://shop.example.test/whoami").await;
    response.assert_ok();
    assert_eq!(response.text(), "tenant:acme");
}

#[laravel::test(app = create)]
async fn the_handler_runs_inside_the_tenants_database(app: Application) {
    let _harness = standard(&app).await;
    assert_eq!(
        app.get("http://acme.app.test/marker").await.text(),
        "tenant:acme:acme-marker"
    );
    assert_eq!(
        app.get("http://globex.app.test/marker").await.text(),
        "tenant:globex:globex-marker"
    );
    assert_eq!(
        app.get("http://shop.example.test/marker").await.text(),
        "tenant:acme:acme-marker"
    );
}

#[laravel::test(app = create)]
async fn an_unknown_host_is_404_with_no_tenant_detail(app: Application) {
    let _harness = standard(&app).await;
    let response = app.get("http://unknown.example.test/whoami").await;
    response.assert_not_found();
    assert_generic(&response, &["unknown", "example", "acme", "tenant"]);
}

#[laravel::test(app = create)]
async fn an_unknown_subdomain_is_404(app: Application) {
    let _harness = standard(&app).await;
    let response = app.get("http://nope.app.test/whoami").await;
    response.assert_not_found();
    assert_generic(&response, &["nope", "app.test", "acme"]);
    assert_ne!(response.text(), "central");
}

#[laravel::test(app = create)]
async fn a_suspended_tenant_is_403_and_its_handler_never_runs(app: Application) {
    let _harness = standard(&app).await;
    for host in ["umbrella.app.test", "umbrella.example.test"] {
        let response = app.get(format!("http://{host}/count")).await;
        response.assert_status(403);
        assert_generic(&response, &["umbrella", "suspended", "example"]);
    }
    assert_eq!(hits().await, 0, "the handler of a suspended tenant ran");
    // The same route serves a ready tenant, so the counter is not simply broken.
    app.get("http://acme.app.test/count").await.assert_ok();
    assert_eq!(hits().await, 1);
}

#[laravel::test(app = create)]
async fn a_deleted_tenant_is_404(app: Application) {
    let _harness = install(
        &app,
        &[
            ("acme", READY, &[]),
            ("gone", TenantStatus::Deleted, &["gone.example.test"]),
        ],
    )
    .await;
    for host in ["gone.app.test", "gone.example.test"] {
        let response = app.get(format!("http://{host}/count")).await;
        response.assert_not_found();
        assert_generic(&response, &["gone", "deleted", "example"]);
    }
    assert_eq!(hits().await, 0);
}

#[laravel::test(app = create)]
async fn a_pending_tenant_is_503(app: Application) {
    let _harness = install(
        &app,
        &[
            ("waiting", TenantStatus::Pending, &[]),
            ("building", TenantStatus::Provisioning, &[]),
            ("broken", TenantStatus::Failed, &[]),
        ],
    )
    .await;
    for id in ["waiting", "building", "broken"] {
        let response = app.get(format!("http://{id}.app.test/count")).await;
        response.assert_status(503);
        assert_generic(&response, &[id, "pending", "provisioning", "failed"]);
    }
    assert_eq!(hits().await, 0);
}

#[laravel::test(app = create)]
async fn a_second_request_on_the_same_app_sees_no_leaked_tenant(app: Application) {
    let _harness = standard(&app).await;
    assert_eq!(
        app.get("http://acme.app.test/whoami").await.text(),
        "tenant:acme"
    );
    assert_eq!(app.get("http://app.test/whoami").await.text(), "central");
    assert_eq!(
        app.get("http://globex.app.test/whoami").await.text(),
        "tenant:globex"
    );
    app.get("http://nope.app.test/whoami")
        .await
        .assert_not_found();
    assert_eq!(app.get("http://app.test/whoami").await.text(), "central");
}

#[laravel::test(app = create)]
async fn a_panicking_handler_leaves_no_tenant_behind(app: Application) {
    let _harness = standard(&app).await;
    let response = app.get("http://acme.app.test/boom").await;
    response.assert_status(500);
    assert_eq!(app.get("http://app.test/whoami").await.text(), "central");
    assert_eq!(
        app.get("http://globex.app.test/whoami").await.text(),
        "tenant:globex"
    );
}

#[laravel::test(app = create)]
async fn forwarded_host_header_does_not_change_the_tenant(app: Application) {
    let _harness = standard(&app).await;
    // No trusted proxy is configured, so the kernel removes the header before any middleware.
    let response = app
        .get("http://acme.app.test/whoami")
        .header("x-forwarded-host", "globex.app.test")
        .await;
    assert_eq!(response.text(), "tenant:acme");
    // A forwarded central host does not make a tenant request central, and a forwarded tenant
    // host does not turn the central host into a tenant.
    let response = app
        .get("http://acme.app.test/whoami")
        .header("x-forwarded-host", "app.test")
        .await;
    assert_eq!(response.text(), "tenant:acme");
    let response = app
        .get("http://app.test/whoami")
        .header("x-forwarded-host", "acme.app.test")
        .await;
    assert_eq!(response.text(), "central");
    let response = app
        .get("http://nope.app.test/whoami")
        .header("x-forwarded-host", "acme.app.test")
        .header("x-forwarded-for", "10.0.0.1")
        .await;
    response.assert_not_found();
}

#[laravel::test(app = create_behind_proxy)]
async fn forwarded_host_is_honoured_only_from_a_configured_trusted_proxy(app: Application) {
    let _harness = standard(&app).await;
    // The operator trusted 10.0.0.0/8: the proxy's forwarded host is the host.
    let from_proxy = app
        .get("http://proxy.internal/whoami")
        .with_ip([10, 0, 0, 1])
        .header("x-forwarded-host", "globex.app.test")
        .await;
    assert_eq!(from_proxy.text(), "tenant:globex");
    // Any other peer still cannot forge it.
    let from_stranger = app
        .get("http://acme.app.test/whoami")
        .with_ip([192, 168, 1, 1])
        .header("x-forwarded-host", "globex.app.test")
        .await;
    assert_eq!(from_stranger.text(), "tenant:acme");
}

#[laravel::test(app = create)]
async fn a_host_header_with_a_port_resolves_the_same_tenant(app: Application) {
    let _harness = standard(&app).await;
    assert_eq!(
        app.get("http://acme.app.test:8000/whoami").await.text(),
        "tenant:acme"
    );
    assert_eq!(
        app.get("http://app.test:8000/whoami").await.text(),
        "central"
    );
    assert_eq!(
        app.get("http://shop.example.test:8443/whoami").await.text(),
        "tenant:acme"
    );
}

/// A request for `/whoami` whose `Host` header is exactly `host`, whatever the URI says.
async fn with_host(app: &Application, host: &str) -> TestResponse {
    app.get("/whoami").header("host", host).await
}

#[laravel::test(app = create)]
async fn hosts_are_matched_case_insensitively_without_port_or_trailing_dot(app: Application) {
    let _harness = standard(&app).await;
    let served = [
        ("app.test", "central"),
        ("APP.TEST", "central"),
        ("app.test.", "central"),
        ("app.test:8000", "central"),
        ("App.Test.:8000", "central"),
        ("ACME.App.Test", "tenant:acme"),
        ("acme.app.test.", "tenant:acme"),
        ("acme.app.test.:8000", "tenant:acme"),
        ("SHOP.example.TEST", "tenant:acme"),
    ];
    for (host, expected) in served {
        let response = with_host(&app, host).await;
        assert_eq!(response.text(), expected, "{host}");
    }
}

#[laravel::test(app = create)]
async fn hosts_that_are_not_ours_are_404_and_never_central(app: Application) {
    let _harness = standard(&app).await;
    let refused = [
        // Suffix and prefix tricks against the central domain.
        "evilapp.test",
        "xapp.test",
        "evilacme.app.test",
        "acme.evilapp.test",
        "acme.app.test.evil.com",
        "app.test.evil.com",
        "acmeapp.test",
        // Deeper subdomains and a tenant label repeated.
        "a.b.app.test",
        "acme.acme.app.test",
        "x.acme.app.test",
        "acme.x.app.test",
        // Not host names at all.
        "[::1]",
        "[::1]:8000",
        "[2001:db8::1]",
        "127.0.0.1",
        "127.0.0.1:8000",
        "10.0.0.5",
        "localhost",
        "localhost:3000",
        "acme.app.test:@evil.test",
        "acme.app.test@evil.test",
        "acme.app.test:80:90",
        "acme.app.test:abc",
        "acme.app.test..",
        "ac_me.app.test",
        "-acme.app.test",
        "xn--acme-9ta.app.test",
        "",
        " ",
    ];
    for host in refused {
        let response = with_host(&app, host).await;
        response.assert_not_found();
        assert_ne!(response.text(), "central", "{host:?}");
        assert!(!response.text().starts_with("tenant:"), "{host:?}");
    }
    assert_eq!(hits().await, 0);
}

#[laravel::test(app = create)]
async fn a_host_that_disagrees_with_the_request_authority_is_400(app: Application) {
    let _harness = standard(&app).await;
    // The test client builds the request URI from the Host header, so this Host does not
    // parse while the authority (`acme.app.test`) does: two different names, refused.
    let response = with_host(&app, "acme.app.test/evil").await;
    response.assert_status(400);
    assert_ne!(response.text(), "central");
    assert!(!response.text().starts_with("tenant:"));
    assert!(!response.text().contains("acme"));
    assert_eq!(hits().await, 0);
}

#[laravel::test(app = create)]
async fn a_domain_registered_under_the_central_domain_is_never_served(app: Application) {
    let _harness = install(
        &app,
        &[(
            "acme",
            READY,
            &["trap.app.test", "app.test.evil.test", "deep.sub.app.test"],
        )],
    )
    .await;
    for host in ["trap.app.test", "deep.sub.app.test"] {
        app.get(format!("http://{host}/whoami"))
            .await
            .assert_not_found();
    }
    // Outside the central domain the same kind of row is an ordinary custom domain.
    assert_eq!(
        app.get("http://app.test.evil.test/whoami").await.text(),
        "tenant:acme"
    );
}

#[laravel::test(app = create)]
async fn a_registry_outage_is_a_500_never_central(app: Application) {
    // No migrations: the central tables do not exist, so every lookup fails.
    let harness = Harness::new(8);
    let handoff = laravel::container::resolve::<Handoff>().await.unwrap();
    assert!(handoff.0.set(harness.tenancy.clone()).is_ok());
    for host in ["acme.app.test", "shop.example.test"] {
        let response = app.get(format!("http://{host}/whoami")).await;
        response.assert_status(500);
        assert_generic(
            &response,
            &["acme", "shop", "no such table", "sqlite", "from tenants"],
        );
    }
    // A central host needs no lookup and is still served.
    assert_eq!(app.get("http://app.test/whoami").await.text(), "central");
}

#[laravel::test(app = create)]
async fn tenant_data_is_not_readable_from_the_error_body_for_5xx(app: Application) {
    let _harness = standard(&app).await;
    let boom = app.get("http://acme.app.test/boom").await;
    boom.assert_status(500);
    assert_generic(&boom, &["acme", "exploded", "tenant"]);
    let suspended = app.get("http://umbrella.app.test/whoami").await;
    suspended.assert_status(403);
    assert_generic(&suspended, &["umbrella", "suspended", "tenant"]);
}

#[laravel::test(app = create)]
async fn concurrent_requests_for_different_tenants_never_mix(app: Application) {
    let _harness = install(
        &app,
        &[
            ("acme", READY, &[]),
            ("globex", READY, &[]),
            ("initech", READY, &[]),
            ("umbrella", READY, &["umbrella.example.test"]),
        ],
    )
    .await;
    let hosts = [
        "acme.app.test",
        "globex.app.test",
        "initech.app.test",
        "umbrella.example.test",
        "app.test",
    ];
    let mut requests = tokio::task::JoinSet::new();
    for index in 0..200 {
        let host = hosts[index % hosts.len()];
        let app = app.clone();
        requests.spawn(async move {
            let response = app.get(format!("http://{host}/slow")).await;
            (host, response.status().as_u16(), response.text())
        });
    }
    let mut mismatches = Vec::new();
    let mut served = 0;
    while let Some(joined) = requests.join_next().await {
        let (host, status, body) = joined.unwrap();
        served += 1;
        let tenant = match host {
            "app.test" => None,
            "umbrella.example.test" => Some("umbrella"),
            other => other.split('.').next(),
        };
        let expected = tenant.map_or_else(
            || "central:-:central".to_owned(),
            |id| format!("tenant:{id}:{id}-marker:tenant:{id}"),
        );
        if status != 200 || body != expected {
            mismatches.push(format!("{host}: {status} {body}"));
        }
    }
    assert_eq!(served, 200);
    assert!(mismatches.is_empty(), "{mismatches:#?}");
}

#[laravel::test(app = create)]
async fn json_clients_get_only_generic_messages_on_every_refusal(app: Application) {
    let _harness = standard(&app).await;
    let cases = [
        ("http://unknown.example.test/whoami", 404, "not found"),
        ("http://nope.app.test/whoami", 404, "not found"),
        ("http://umbrella.app.test/whoami", 403, "access refused"),
    ];
    for (url, status, message) in cases {
        let response = app.get(url).header("accept", "application/json").await;
        response.assert_status(status);
        let body = response.text().to_lowercase();
        assert!(body.contains(message), "{url}: {body}");
        for secret in [
            "unknown",
            "nope",
            "umbrella",
            "example",
            "app.test",
            "suspended",
            "acme",
        ] {
            assert!(!body.contains(secret), "{url} leaks `{secret}`: {body}");
        }
    }
}

#[laravel::test(app = create_with_a_conflicting_resolver)]
async fn a_resolver_conflict_is_400_and_the_handler_never_runs(app: Application) {
    let _harness = standard(&app).await;
    // `acme.app.test` is `acme` for the subdomain resolver and `globex` for the other one.
    let response = app
        .get("http://acme.app.test/count")
        .header("accept", "application/json")
        .await;
    response.assert_status(400);
    let body = response.text().to_lowercase();
    for secret in ["acme", "globex", "always", "subdomain"] {
        assert!(!body.contains(secret), "leaks `{secret}`: {body}");
    }
    assert_eq!(hits().await, 0);
    // The central host never runs the chain, so it is unaffected.
    assert_eq!(app.get("http://app.test/whoami").await.text(), "central");
}
