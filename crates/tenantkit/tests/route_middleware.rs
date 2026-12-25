//! `tenant_only`, `central_only` and the rule that a path names a tenant only on a route under
//! `/{tenant}`, on real routes of an application with the real provider. SEC-09 and INV-1.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use laravel::Application;
use laravel::container::{Inject, Registrar};
use laravel::foundation::{ApplicationBuilder, ServiceProvider};
use laravel::http::{Next, Request, Response, middleware};
use laravel::prelude::*;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use tenantkit::util::BoxFuture;
use tenantkit::{
    Authorization, Authorizer, Bootstrapper, PathResolver, Resolver, ScopedFuture,
    SqlTenantRepository, TenancyError, TenancyServiceProvider, Tenant, TenantStatus, central_only,
    identify_tenant, tenant_only,
};

use common::app::{builder_without_provider, provision, scope};
use common::db::{CENTRAL, migrated, seed_tenant};
use common::harness::{LogCapture, tenant_migrations};
use common::untrusted::blank_request;

/// A host that is neither central nor a tenant, so only the header or the path can name one.
const API: &str = "http://api.example.test";
const CENTRAL_URL: &str = "http://app.test";
const ACME: &str = "http://acme.app.test";

/// What the tests observe.
#[derive(Default)]
struct Counters {
    /// Handler runs.
    hits: AtomicUsize,
    /// Entries into a tenant scope.
    wraps: AtomicUsize,
    /// Calls of the authorizer.
    calls: AtomicUsize,
    /// Whether the global middleware [`peek`] saw a matched route.
    early: Mutex<Vec<bool>>,
}

impl Counters {
    fn hits(&self) -> usize {
        self.hits.load(Ordering::SeqCst)
    }

    fn wraps(&self) -> usize {
        self.wraps.load(Ordering::SeqCst)
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

struct Shared(Arc<Counters>);

async fn counters() -> Arc<Counters> {
    laravel::container::resolve::<Shared>()
        .await
        .unwrap()
        .0
        .clone()
}

struct Spy(Arc<Counters>);

impl Bootstrapper for Spy {
    fn name(&self) -> &'static str {
        "spy"
    }

    fn wrap<'a>(&'a self, _tenant: &'a Arc<Tenant>, inner: ScopedFuture<'a>) -> ScopedFuture<'a> {
        self.0.wraps.fetch_add(1, Ordering::SeqCst);
        inner
    }
}

struct AllowAndCount(Arc<Counters>);

impl Authorizer for AllowAndCount {
    fn authorize<'a>(
        &'a self,
        _request: &'a mut Request,
        _tenant: &'a Tenant,
    ) -> BoxFuture<'a, Result<Authorization, TenancyError>> {
        self.0.calls.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Ok(Authorization::Allow) })
    }
}

async fn page(shared: Inject<Shared>) -> String {
    shared.0.hits.fetch_add(1, Ordering::SeqCst);
    scope()
}

/// Global middleware that reads the matched route before there is one.
#[middleware]
async fn peek(shared: Inject<Shared>, request: Request, next: Next) -> Response {
    let matched = request.current_route().is_some();
    shared.0.early.lock().unwrap().push(matched);
    next.run(request).await
}

/// The counters, the routes and, when asked, a global middleware.
struct Routes {
    counters: Arc<Counters>,
    routes: fn(&mut Router),
    global: Option<Global>,
}

#[derive(Clone, Copy)]
enum Global {
    Peek,
    /// `identify_tenant` installed by hand, which a gated application must not do.
    Identify,
}

impl ServiceProvider for Routes {
    fn register(&self, app: &mut Registrar) {
        let counters = self.counters.clone();
        app.singleton(move |_| {
            let counters = counters.clone();
            async move { Ok(Shared(counters)) }
        });
        match self.global {
            Some(Global::Peek) => {
                app.middleware().append(peek);
            }
            Some(Global::Identify) => {
                app.middleware().append(identify_tenant);
            }
            None => {}
        }
        app.routing().web(self.routes);
    }
}

fn builder() -> ApplicationBuilder {
    builder_without_provider().with_env("APP_DEBUG", "false")
}

/// Host identification only: the provider installs `identify_tenant` as global middleware.
fn host_only() -> Application {
    let counters = Arc::new(Counters::default());
    builder()
        .with_providers(move |providers| {
            providers.add(TenancyServiceProvider::new(tenant_migrations()));
            providers.add(Routes {
                counters,
                routes: host_only_routes,
                global: None,
            });
        })
        .create()
}

fn host_only_routes(route: &mut Router) {
    route.get("/only-tenant", page).middleware(tenant_only);
    route.get("/only-central", page).middleware(central_only);
}

/// Header and path identification behind an authorizer: `identify_tenant` is route middleware.
fn gated_with(routes: fn(&mut Router), global: Option<Global>) -> Application {
    let counters = Arc::new(Counters::default());
    builder()
        .with_providers(move |providers| {
            providers.add(
                TenancyServiceProvider::new(tenant_migrations())
                    .header_resolver("x-tenant", 10)
                    .path_resolver(20)
                    .authorizer(Arc::new(AllowAndCount(counters.clone())))
                    .bootstrapper(Spy(counters.clone())),
            );
            providers.add(Routes {
                counters,
                routes,
                global,
            });
        })
        .create()
}

fn gated_routes(route: &mut Router) {
    // Without identification before them.
    route.get("/bare-tenant", page).middleware(tenant_only);
    route.get("/bare-central", page).middleware(central_only);
    // As documented, on the route and on a group.
    route
        .get("/tenant", page)
        .middleware((identify_tenant, tenant_only));
    route
        .get("/central", page)
        .middleware((identify_tenant, central_only));
    route
        .prefix("/group")
        .middleware(identify_tenant)
        .group(|route| {
            route.get("/tenant", page).middleware(tenant_only);
            route.get("/central", page).middleware(central_only);
        });
    // The wrong order.
    route
        .get("/reversed", page)
        .middleware((tenant_only, identify_tenant));
    // A static segment that is also a valid tenant id.
    route.get("/login", page).middleware(identify_tenant);
    route
        .prefix("/{tenant}")
        .middleware(identify_tenant)
        .group(|route| {
            route.get("/items", page);
        });
}

fn gated() -> Application {
    gated_with(gated_routes, None)
}

/// Routes that have a tenant id in their path but are, or are not, under `/{tenant}`.
fn pattern_routes(route: &mut Router) {
    route
        .get("/v1/{tenant}/items", page)
        .middleware(identify_tenant);
    route
        .get("/{account}/settings", page)
        .middleware(identify_tenant);
    route
        .prefix("{tenant}")
        .middleware(identify_tenant)
        .group(|route| {
            route.get("/bare", page);
        });
    route
        .prefix("/{tenant}")
        .middleware(identify_tenant)
        .group(|route| {
            route.get("/items", page);
        });
    route.fallback(page).middleware(identify_tenant);
}

fn patterns() -> Application {
    gated_with(pattern_routes, None)
}

/// A fallback inside the tenant group, beside the root one.
fn group_fallback() -> Application {
    gated_with(
        |route| {
            route
                .prefix("/{tenant}")
                .middleware(identify_tenant)
                .group(|route| {
                    route.fallback(page);
                });
            route.fallback(page).middleware(identify_tenant);
        },
        None,
    )
}

fn peeking() -> Application {
    gated_with(gated_routes, Some(Global::Peek))
}

fn identifies_globally() -> Application {
    gated_with(
        |route| {
            route.get("/items", page);
            route.get("/{tenant}/items", page);
        },
        Some(Global::Identify),
    )
}

async fn ready(ids: &[&str]) {
    for id in ids {
        provision(id, &[]).await;
    }
}

/// Status and body.
fn answer(response: &TestResponse) -> (u16, String) {
    (response.status().as_u16(), response.text())
}

async fn get(app: &Application, url: &str) -> (u16, String) {
    answer(&app.get(url).await)
}

async fn get_claiming(app: &Application, url: &str, tenant: &str) -> (u16, String) {
    answer(&app.get(url).header("x-tenant", tenant).await)
}

fn served(scope: &str) -> (u16, String) {
    (200, scope.to_owned())
}

/// A refusal is a 404 that says nothing about tenants.
async fn assert_refused(app: &Application, url: &str) {
    let response = app.get(url).header("accept", "application/json").await;
    response.assert_status(404);
    let body = response.text().to_lowercase();
    assert!(!body.contains("tenant"), "{url}: {body}");
    assert!(!body.contains("central"), "{url}: {body}");
}

/// Asserts that tenantkit's middleware logged exactly `count` lines, each the fixed text that
/// says `name` ran unscoped: no request data in them.
fn assert_unscoped_lines(logs: &LogCapture, name: &str, count: usize) {
    let message = format!("{name} ran without identify_tenant before it");
    assert_error_lines(logs, "tenantkit::middleware", &message, count);
}

/// Asserts that `target` logged exactly `count` lines, each an error with the fixed `message` and
/// no other field.
fn assert_error_lines(logs: &LogCapture, target: &str, message: &str, count: usize) {
    let expected = format!("ERROR {target} message={message}");
    let text = logs.text();
    let lines: Vec<&str> = text.lines().filter(|line| line.contains(target)).collect();
    assert_eq!(lines, vec![expected.as_str(); count]);
}

#[laravel::test(app = host_only)]
async fn tenant_only_is_404_on_a_central_request(app: Application) {
    migrated(&app).await;
    ready(&["acme"]).await;
    let logs = LogCapture::start();

    assert_refused(&app, "http://app.test/only-tenant").await;
    assert_eq!(counters().await.hits(), 0, "the handler ran");
    assert_eq!(
        get(&app, "http://acme.app.test/only-tenant").await,
        served("tenant:acme")
    );

    let gated = gated();
    gated
        .scope(async || {
            migrated(&gated).await;
            ready(&["acme"]).await;
            for path in ["/tenant", "/group/tenant"] {
                assert_refused(&gated, &format!("{CENTRAL_URL}{path}")).await;
            }
            // A central request is a scope: nothing to report.
            assert_unscoped_lines(&logs, "tenant_only", 0);
            // No scope at all: before nothing, and in the wrong order.
            for path in ["/bare-tenant", "/reversed"] {
                assert_refused(&gated, &format!("{CENTRAL_URL}{path}")).await;
                assert_refused(&gated, &format!("{ACME}{path}")).await;
            }
            assert_eq!(counters().await.hits(), 0, "the handler ran");
            assert_unscoped_lines(&logs, "tenant_only", 4);
            for path in ["/tenant", "/group/tenant"] {
                let url = format!("{ACME}{path}");
                assert_eq!(get(&gated, &url).await, served("tenant:acme"), "{path}");
            }
        })
        .await;
}

#[laravel::test(app = host_only)]
async fn central_only_is_404_inside_a_tenant(app: Application) {
    migrated(&app).await;
    ready(&["acme"]).await;
    let logs = LogCapture::start();

    assert_refused(&app, "http://acme.app.test/only-central").await;
    assert_eq!(counters().await.hits(), 0, "the handler ran");
    assert_eq!(
        get(&app, "http://app.test/only-central").await,
        served("central")
    );

    let gated = gated();
    gated
        .scope(async || {
            migrated(&gated).await;
            ready(&["acme"]).await;
            for path in ["/central", "/group/central"] {
                assert_refused(&gated, &format!("{ACME}{path}")).await;
            }
            assert_unscoped_lines(&logs, "central_only", 0);
            // No scope at all, on the central host too.
            assert_refused(&gated, &format!("{CENTRAL_URL}/bare-central")).await;
            assert_refused(&gated, &format!("{ACME}/bare-central")).await;
            assert_eq!(counters().await.hits(), 0, "the handler ran");
            assert_unscoped_lines(&logs, "central_only", 2);
            for path in ["/central", "/group/central"] {
                let url = format!("{CENTRAL_URL}{path}");
                assert_eq!(get(&gated, &url).await, served("central"), "{path}");
            }
        })
        .await;
}

#[laravel::test(app = gated)]
async fn route_middleware_never_resolves_a_tenant_itself(app: Application) {
    migrated(&app).await;
    ready(&["acme"]).await;
    let counters = counters().await;
    let before = counters.wraps();

    for path in ["/bare-tenant", "/bare-central"] {
        assert_refused(&app, &format!("{ACME}{path}")).await;
        let claimed = get_claiming(&app, &format!("{API}{path}"), "acme").await;
        assert_eq!(claimed.0, 404, "{path}");
    }
    assert_eq!(counters.wraps(), before, "a tenant scope was entered");
    assert_eq!(counters.calls(), 0, "the authorizer was asked");
    assert_eq!(counters.hits(), 0, "the handler ran");

    // Positive control: the same header, with identification in front.
    let identified = get_claiming(&app, &format!("{API}/tenant"), "acme").await;
    assert_eq!(identified, served("tenant:acme"));
    assert_eq!((counters.wraps() - before, counters.calls()), (1, 1));
}

#[laravel::test(app = gated)]
async fn a_tenant_named_like_a_route_segment_does_not_break_that_route_for_others(
    app: Application,
) {
    migrated(&app).await;
    ready(&["acme"]).await;
    let requests = async || {
        [
            get(&app, &format!("{ACME}/login")).await,
            get_claiming(&app, &format!("{API}/login"), "acme").await,
            get(&app, &format!("{CENTRAL_URL}/login")).await,
            (get(&app, &format!("{API}/login")).await.0, String::new()),
        ]
    };
    let expected = [
        served("tenant:acme"),
        served("tenant:acme"),
        served("central"),
        (404, String::new()),
    ];
    assert_eq!(requests().await, expected, "without the tenant");

    ready(&["login"]).await;

    assert_eq!(requests().await, expected, "with the tenant");
    // The tenant itself is still reached under its own prefix.
    assert_eq!(
        get(&app, &format!("{API}/login/items")).await,
        served("tenant:login")
    );
}

#[laravel::test(app = patterns)]
async fn a_path_tenant_is_read_only_under_a_tenant_prefix(app: Application) {
    migrated(&app).await;
    ready(&["acme"]).await;
    // `/v1/{tenant}`, `/{account}` and the root fallback: the path names nobody.
    let elsewhere = ["/v1/acme/items", "/acme/settings", "/acme", "/acme/no/such"];
    for path in elsewhere {
        let url = format!("{API}{path}");
        assert_eq!(get(&app, &url).await.0, 404, "{path}");
    }
    assert_eq!(counters().await.hits(), 0);
    // Positive control: those routes do run identification.
    for path in elsewhere {
        let outcome = get_claiming(&app, &format!("{API}{path}"), "acme").await;
        assert_eq!(outcome, served("tenant:acme"), "{path}");
    }
    // Under the prefix, however it was written.
    for path in ["/acme/items", "/acme/bare"] {
        let url = format!("{API}{path}");
        assert_eq!(get(&app, &url).await, served("tenant:acme"), "{path}");
    }
    // The segment is read raw, although the router decodes the parameter.
    assert_eq!(get(&app, &format!("{API}/%61cme/items")).await.0, 404);

    let grouped = group_fallback();
    grouped
        .scope(async || {
            migrated(&grouped).await;
            ready(&["acme"]).await;
            for path in ["/acme", "/acme/no/such/route"] {
                let url = format!("{API}{path}");
                assert_eq!(get(&grouped, &url).await, served("tenant:acme"), "{path}");
            }
        })
        .await;
}

#[laravel::test(app = peeking)]
async fn a_path_tenant_resolves_after_global_middleware_read_the_current_route(app: Application) {
    migrated(&app).await;
    ready(&["acme"]).await;

    let outcome = get(&app, &format!("{API}/acme/items")).await;

    assert_eq!(outcome, served("tenant:acme"));
    assert_eq!(*counters().await.early.lock().unwrap(), [false]);
}

#[laravel::test(app = identifies_globally)]
async fn a_path_resolver_without_a_matched_route_is_refused(app: Application) {
    migrated(&app).await;
    ready(&["acme", "globex"]).await;
    let logs = LogCapture::start();
    let before = counters().await.wraps();

    // Neither the path claim nor the host tenant is served, nor a disagreement of the two.
    for url in [
        format!("{API}/acme/items"),
        format!("{ACME}/items"),
        format!("{ACME}/globex/items"),
    ] {
        let response = app
            .get(url.clone())
            .header("accept", "application/json")
            .await;
        response.assert_status(500);
        let body = response.text().to_lowercase();
        for leaked in ["identify_tenant", "path", "acme", "globex"] {
            assert!(!body.contains(leaked), "{url} leaks `{leaked}`: {body}");
        }
    }
    let counters = counters().await;
    assert_eq!((counters.hits(), counters.wraps() - before), (0, 0));
    assert_error_lines(
        &logs,
        "tenantkit::resolve::path",
        "the path resolver found no matched route: with a path resolver, \
         identify_tenant must be route middleware, not global middleware",
        3,
    );
    // A central host never runs the resolvers.
    assert_eq!(
        get(&app, &format!("{CENTRAL_URL}/items")).await,
        served("central")
    );

    let resolver = PathResolver::new(Arc::new(SqlTenantRepository::new(CENTRAL)));
    let outcome = resolver.resolve(&blank_request()).await;
    assert!(
        matches!(outcome, Err(TenancyError::PathWithoutRoute)),
        "{outcome:?}"
    );
}

#[laravel::test(app = gated)]
async fn an_untrusted_claim_for_a_deleted_tenant_is_answered_like_an_unknown_id(app: Application) {
    migrated(&app).await;
    ready(&["acme"]).await;
    seed_tenant("gone", TenantStatus::Deleted, &[]).await;
    let mut answers = Vec::new();
    for id in ["gone", "nobody"] {
        answers.push([
            // With a tenant host.
            get_claiming(&app, &format!("{ACME}/tenant"), id).await,
            get(&app, &format!("{ACME}/{id}/items")).await,
            // Without one.
            (
                get_claiming(&app, &format!("{API}/tenant"), id).await.0,
                String::new(),
            ),
            (
                get(&app, &format!("{API}/{id}/items")).await.0,
                String::new(),
            ),
            // Beside another claim.
            get_claiming(&app, &format!("{API}/acme/items"), id).await,
        ]);
    }

    assert_eq!(answers[0], answers[1], "deleted differs from unknown");
    let tenant = served("tenant:acme");
    let missing = (404, String::new());
    assert_eq!(
        answers[0],
        [
            tenant.clone(),
            tenant.clone(),
            missing.clone(),
            missing,
            tenant
        ]
    );
    // A deleted tenant named by the **host** still counts: a claim cannot take its place.
    let beside_host = get_claiming(&app, "http://gone.app.test/tenant", "acme").await;
    assert_eq!(beside_host.0, 400);
    assert_eq!(get(&app, "http://gone.app.test/tenant").await.0, 404);
}

/// The check the docs ask an application to write: every route says where it may run.
#[laravel::test(app = host_only)]
async fn the_route_table_names_the_route_middleware(app: Application) {
    app.boot().await.unwrap();
    let marked = |uri: &str, name: &str| {
        app.routes()
            .iter()
            .find(|route| route.uri == uri)
            .unwrap()
            .middleware
            .iter()
            .any(|entry| entry.ends_with(name))
    };
    assert!(marked("/only-tenant", "::tenant_only"));
    assert!(marked("/only-central", "::central_only"));
    assert!(!marked("/only-tenant", "::central_only"));
    assert!(!marked("/only-central", "::tenant_only"));
}
