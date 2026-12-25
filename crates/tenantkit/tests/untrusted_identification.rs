//! SEC-09: a header or a path the client controls never selects a tenant without the
//! authorizer, and nothing enters a tenant scope before it allowed the request. Also SEC-04
//! (no mixing), INV-1 and INV-3.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::sync::Arc;

use laravel::Application;
use laravel::config::app::Environment;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use tenantkit::{
    Authorization, BootCheckError, ChainMode, ResolverChain, SuspendedStatus, TenancyError,
    TenancyServiceProvider, TenantStatus, identify_tenant,
};

use common::app::{builder_without_provider, provision, scope};
use common::db::migrated;
use common::harness::{LogCapture, tenant_migrations};
use common::untrusted::{
    API, Always, Options, blank_request, install, logging, probe, standard, token,
};

fn create() -> Application {
    common::untrusted::app(Options::default())
}

/// The header resolver runs before the host resolver.
fn create_header_first() -> Application {
    common::untrusted::app(Options {
        header_priority: -10,
        ..Options::default()
    })
}

fn create_custom_header() -> Application {
    common::untrusted::app(Options {
        header: "X-Org-Id",
        ..Options::default()
    })
}

fn create_first_match() -> Application {
    common::untrusted::app(Options {
        header_priority: -10,
        first_match: true,
        ..Options::default()
    })
}

/// `GET <API><path>` as user `user` with `X-Tenant: tenant`.
async fn claim(app: &Application, user: i64, path: &str, tenant: &str) -> TestResponse {
    app.get(format!("{API}{path}"))
        .token(token(user))
        .header("x-tenant", tenant)
        .await
}

/// The body in lower case, without the style sheet of the framework's error page.
fn visible(response: &TestResponse) -> String {
    let body = response.text().to_lowercase();
    match body.split_once("<style>") {
        Some((head, rest)) => {
            let after = rest.split_once("</style>").map_or("", |(_, after)| after);
            format!("{head}{after}")
        }
        None => body,
    }
}

/// Nothing ran: no tenant scope was entered and no handler was reached.
async fn assert_no_scope() {
    let probe = probe().await;
    assert_eq!(probe.wraps(), 0, "a tenant scope was entered");
    assert_eq!(probe.hits(), 0, "a handler ran");
}

#[laravel::test(app = create)]
async fn an_unauthenticated_x_tenant_request_is_401_and_enters_no_scope(app: Application) {
    let _harness = standard(&app).await;
    // With `Authenticate` in front, without it, and with authentication that allows guests.
    for path in ["/guarded/marker", "/open/marker", "/optional/marker"] {
        for tenant in ["acme", "globex"] {
            let response = app
                .get(format!("{API}{path}"))
                .header("x-tenant", tenant)
                .await;
            response.assert_status(401);
        }
    }
    // A token that no user has is no better.
    app.get(format!("{API}/guarded/marker"))
        .token("token-99")
        .header("x-tenant", "acme")
        .await
        .assert_status(401);
    app.get(format!("{API}/acme/marker"))
        .await
        .assert_status(401);
    assert_no_scope().await;
}

#[laravel::test(app = create)]
async fn user_a_with_x_tenant_b_is_403_and_enters_no_scope(app: Application) {
    let _harness = standard(&app).await;
    claim(&app, 1, "/guarded/marker", "globex")
        .await
        .assert_status(403);
    claim(&app, 1, "/open/marker", "globex")
        .await
        // No authentication middleware ran, so the token names nobody.
        .assert_status(401);
    assert_eq!(probe().await.calls(), 2, "the authorizer must have decided");
    assert_no_scope().await;
}

#[laravel::test(app = create)]
async fn user_a_with_x_tenant_a_succeeds(app: Application) {
    let _harness = standard(&app).await;
    let response = claim(&app, 1, "/guarded/marker", "acme").await;
    response.assert_ok();
    assert_eq!(response.text(), "tenant:acme:acme-marker");
    let probe = probe().await;
    assert_eq!((probe.wraps(), probe.hits(), probe.calls()), (1, 1, 1));
}

#[laravel::test(app = create)]
async fn user_a_on_path_b_is_403_and_enters_no_scope(app: Application) {
    let _harness = standard(&app).await;
    for path in ["/globex/marker", "/globex/whoami", "/globex/a/b"] {
        app.get(format!("{API}{path}"))
            .token(token(1))
            .await
            .assert_status(403);
    }
    assert_eq!(probe().await.calls(), 3);
    assert_no_scope().await;
}

#[laravel::test(app = create)]
async fn user_a_on_path_a_succeeds(app: Application) {
    let _harness = standard(&app).await;
    let response = app.get(format!("{API}/acme/marker")).token(token(1)).await;
    response.assert_ok();
    assert_eq!(response.text(), "tenant:acme:acme-marker");
    let probe = probe().await;
    assert_eq!((probe.wraps(), probe.hits(), probe.calls()), (1, 1, 1));
}

/// The real provider with untrusted resolvers and no authorizer, in the given environment.
fn unguarded_provider(environment: &str, flag: bool) -> Application {
    let app = builder_without_provider().with_env("APP_ENV", environment);
    let app = if flag {
        app.with_env(
            "TENANCY_ALLOW_UNAUTHORIZED_UNTRUSTED_RESOLVERS_IN_DEV",
            "true",
        )
    } else {
        app
    };
    app.with_providers(|providers| {
        providers.add(
            TenancyServiceProvider::new(tenant_migrations())
                .header_resolver("x-tenant", 10)
                .path_resolver(20),
        );
    })
    .create()
}

async fn boot_error(app: &Application) -> BootCheckError {
    let error = app.boot().await.expect_err("the application must not boot");
    match error.downcast_ref::<TenancyError>() {
        Some(TenancyError::Boot(boot)) => boot.clone(),
        other => panic!("not a boot check error: {other:?} ({error:#})"),
    }
}

#[tokio::test]
async fn boot_refuses_an_untrusted_resolver_without_an_authorizer_in_production() {
    // The flag is for local and testing only: it changes nothing anywhere else.
    for environment in ["production", "staging", "preview"] {
        for flag in [false, true] {
            let error = boot_error(&unguarded_provider(environment, flag)).await;
            assert!(
                matches!(&error, BootCheckError::AuthorizerMissing { resolvers }
                    if resolvers == &["header", "path"]),
                "{environment} {flag}: {error:?}"
            );
        }
    }
    // Local and testing without the flag refuse too.
    for environment in ["local", "testing"] {
        let error = boot_error(&unguarded_provider(environment, false)).await;
        assert!(matches!(error, BootCheckError::AuthorizerMissing { .. }));
    }
    // With the flag, and only there, they boot.
    for environment in ["local", "testing"] {
        unguarded_provider(environment, true).boot().await.unwrap();
    }
}

#[tokio::test]
async fn resolvers_run_by_priority_then_insertion_order() {
    let log = Arc::default();
    let chain = ResolverChain::builder()
        .resolver(logging("late", true, None, &log), 5)
        .resolver(logging("early", false, None, &log), -3)
        .resolver(logging("tie-first", true, None, &log), 0)
        .resolver(logging("last", true, None, &log), i32::MAX)
        .resolver(logging("tie-second", false, None, &log), 0)
        .resolver(logging("first", true, None, &log), i32::MIN)
        .authorizer(Arc::new(Always(Authorization::Allow)))
        .build()
        .unwrap();

    assert!(chain.resolve(&mut blank_request()).await.unwrap().is_none());

    assert_eq!(
        *log.lock().unwrap(),
        ["first", "early", "tie-first", "tie-second", "late", "last"]
    );
}

#[laravel::test(app = create)]
async fn host_and_header_disagreeing_is_400(app: Application) {
    let _harness = standard(&app).await;
    assert_host_and_header_disagree(&app).await;

    let header_first = create_header_first();
    header_first
        .scope(async || {
            let _harness = standard(&header_first).await;
            assert_host_and_header_disagree(&header_first).await;
        })
        .await;
}

/// `acme`'s subdomain with `X-Tenant: globex` is a 400 before the authorizer, for a member of
/// either; agreeing host and header are served.
async fn assert_host_and_header_disagree(app: &Application) {
    for user in [1, 2] {
        let response = app
            .get("http://acme.app.test/guarded/marker")
            .token(token(user))
            .header("x-tenant", "globex")
            .await;
        response.assert_status(400);
        assert!(!response.text().contains("acme"));
        assert!(!response.text().contains("globex"));
    }
    app.get("http://acme.app.test/globex/marker")
        .token(token(2))
        .await
        .assert_status(400);
    assert_eq!(probe().await.calls(), 0, "the conflict is found first");
    assert_no_scope().await;
    // Positive control: the same request with an agreeing header is served.
    app.get("http://acme.app.test/guarded/marker")
        .token(token(1))
        .header("x-tenant", "acme")
        .await
        .assert_ok();
}

#[tokio::test]
async fn an_untrusted_resolver_without_an_authorizer_is_rejected_by_the_chain() {
    let log = Arc::default();
    let untrusted = || logging("header", false, None, &log);

    let outcome = ResolverChain::try_new(vec![untrusted()]);
    assert!(
        matches!(outcome, Err(TenancyError::Unsupported(_))),
        "{outcome:?}"
    );
    let outcome = ResolverChain::builder().resolver(untrusted(), 0).build();
    assert!(
        matches!(outcome, Err(TenancyError::Unsupported(_))),
        "{outcome:?}"
    );
    for environment in [
        Environment::Production,
        Environment::Staging,
        Environment::Other("preview".to_owned()),
    ] {
        let outcome = ResolverChain::builder()
            .resolver(untrusted(), 0)
            .allow_unauthorized_untrusted_resolvers_in_dev(&environment);
        assert!(
            matches!(outcome, Err(TenancyError::Config(_))),
            "{environment}: {outcome:?}"
        );
    }
    for environment in [Environment::Local, Environment::Testing] {
        ResolverChain::builder()
            .resolver(untrusted(), 0)
            .allow_unauthorized_untrusted_resolvers_in_dev(&environment)
            .unwrap()
            .build()
            .unwrap();
    }
}

#[laravel::test(app = create)]
async fn the_authorizer_runs_before_the_scope_is_entered(app: Application) {
    let _harness = standard(&app).await;
    claim(&app, 1, "/guarded/marker", "globex")
        .await
        .assert_status(403);
    let probe = probe().await;
    assert_eq!(probe.wraps(), 0, "a denied request entered a scope");

    claim(&app, 1, "/guarded/marker", "acme").await.assert_ok();

    assert_eq!(probe.wraps(), 1);
    let calls = probe.calls.lock().unwrap();
    assert_eq!(calls.len(), 2);
    assert_eq!(
        (calls[0].tenant.as_str(), calls[1].tenant.as_str()),
        ("globex", "acme")
    );
    for call in calls.iter() {
        assert!(call.central, "the authorizer runs in central context");
        assert_eq!(call.wraps, 0, "a scope was entered before the authorizer");
    }
}

#[laravel::test(app = create)]
async fn an_invalid_header_value_is_none_and_never_echoed(app: Application) {
    let _harness = standard(&app).await;
    let logs = LogCapture::start();
    let too_long = "a".repeat(41);
    let values = [
        "",
        "ac me",
        "Sentinel-7f3",
        "ACME",
        "acme,globex",
        "acme, globex",
        "acme;globex",
        "ab",
        too_long.as_str(),
        "acme/../globex",
        "%61cme",
        "acme.app.test",
        "'; DROP TABLE tenants--",
    ];
    for value in values {
        let response = claim(&app, 1, "/guarded/marker", value).await;
        // Not a tenant at all: the same answer as any unknown host, and no echo.
        response.assert_not_found();
        if value.len() > 3 {
            assert!(
                !response.text().contains(value),
                "{value}: {}",
                response.text()
            );
        }
    }
    app.get(format!("{API}/guarded/marker"))
        .token(token(1))
        .header("x-test-non-ascii", "1")
        .await
        .assert_not_found();

    let text = logs.text();
    for value in [
        "Sentinel-7f3",
        "DROP TABLE",
        "acme,globex",
        too_long.as_str(),
    ] {
        assert!(!text.contains(value), "`{value}` was logged: {text}");
    }
    assert_eq!(probe().await.calls(), 0);
    assert_no_scope().await;
}

#[laravel::test(app = create)]
async fn header_name_matching_is_case_insensitive(app: Application) {
    let _harness = standard(&app).await;
    for name in ["X-TENANT", "x-tenant", "X-Tenant"] {
        let response = app
            .get(format!("{API}/guarded/marker"))
            .token(token(1))
            .header(name, "acme")
            .await;
        assert_eq!(response.text(), "tenant:acme:acme-marker", "{name}");
    }

    let custom = create_custom_header();
    custom
        .scope(async || {
            let _harness = standard(&custom).await;
            for name in ["x-org-id", "X-ORG-ID"] {
                let response = custom
                    .get(format!("{API}/guarded/marker"))
                    .token(token(1))
                    .header(name, "acme")
                    .await;
                assert_eq!(response.text(), "tenant:acme:acme-marker", "{name}");
            }
            // The default name is not read by this application.
            claim(&custom, 1, "/guarded/marker", "acme")
                .await
                .assert_not_found();
        })
        .await;
}

#[laravel::test(app = create)]
async fn a_repeated_x_tenant_header_is_refused(app: Application) {
    let _harness = standard(&app).await;
    for second in ["acme", "globex", "", "Not A Tenant"] {
        let response = app
            .get(format!("{API}/guarded/marker"))
            .token(token(1))
            .header("x-tenant", "acme")
            .header("x-test-append", second)
            .await;
        response.assert_status(400);
        assert!(!response.text().contains("acme"));
    }
    assert_eq!(probe().await.calls(), 0);
    assert_no_scope().await;
}

#[laravel::test(app = create)]
async fn path_resolution_never_reads_query_or_fragment(app: Application) {
    let _harness = standard(&app).await;
    let refused = [
        "/?tenant=acme",
        "/?/acme",
        "/x?/acme",
        "/x?tenant=/acme/",
        "/#acme",
        "/x#/acme",
        "/%61cme/x",
        "/acme%2Fx",
        "/.",
        "/..",
        "/../acme",
        "//acme",
        "/ACME",
    ];
    for path in refused {
        let response = app.get(format!("{API}{path}")).token(token(1)).await;
        assert!(
            matches!(response.status().as_u16(), 404),
            "{path}: {} {}",
            response.status(),
            response.text()
        );
    }
    let seen = probe().await;
    assert!(
        seen.reached() > 0,
        "the identification saw none of the paths"
    );
    assert_eq!(seen.calls(), 0, "a path named a tenant");
    assert_no_scope().await;
    // Positive control: the same catch-all route with the tenant as the first segment.
    let response = app
        .get(format!("{API}/acme/x/y?tenant=globex#globex"))
        .token(token(1))
        .await;
    assert_eq!(response.text(), "tenant:acme");
}

#[laravel::test(app = create)]
async fn deny_and_unauthenticated_bodies_contain_no_tenant_id(app: Application) {
    let _harness = standard(&app).await;
    for accept in ["text/html", "application/json"] {
        let denied = app
            .get(format!("{API}/guarded/marker"))
            .token(token(2))
            .header("x-tenant", "acme")
            .header("accept", accept)
            .await;
        let guest = app
            .get(format!("{API}/optional/marker"))
            .header("x-tenant", "acme")
            .header("accept", accept)
            .await;
        denied.assert_status(403);
        guest.assert_status(401);
        for response in [&denied, &guest] {
            let body = visible(response);
            for secret in ["acme", "globex", "tenant", "header", "subdomain"] {
                assert!(!body.contains(secret), "{accept} leaks `{secret}`: {body}");
            }
        }
        if accept == "application/json" {
            assert_eq!(denied.text(), r#"{"message":"forbidden"}"#);
            assert_eq!(guest.text(), r#"{"message":"unauthenticated"}"#);
        }
    }
    assert_no_scope().await;
}

#[laravel::test(app = create)]
async fn concurrent_mixed_header_requests_never_mix_tenants(app: Application) {
    const TENANTS: [&str; 8] = [
        "tena", "tenb", "tenc", "tend", "tene", "tenf", "teng", "tenh",
    ];
    let fixtures: Vec<_> = TENANTS.map(|id| (id, TenantStatus::Ready)).to_vec();
    let members: Vec<(i64, &str)> = (1..).zip(TENANTS).collect();
    // A pool cap below the number of tenants, so pools are closed and reopened under load.
    let _harness = install(4, &app, &fixtures, 8, &members).await;
    let mut requests = tokio::task::JoinSet::new();
    for index in 0..400_usize {
        let user = index % TENANTS.len();
        // Every third request claims one of the seven other tenants.
        let claimed = if index % 3 == 0 {
            (user + 1 + index / 3 % 7) % TENANTS.len()
        } else {
            user
        };
        let app = app.clone();
        requests.spawn(async move {
            let id = i64::try_from(user).unwrap() + 1;
            let response = claim(&app, id, "/guarded/marker", TENANTS[claimed]).await;
            let outcome = (response.status().as_u16(), response.text());
            (user, claimed, outcome)
        });
    }
    let (mut served, mut denied, mut mismatches) = (0, 0, Vec::new());
    while let Some(joined) = requests.join_next().await {
        let (user, claimed, (status, body)) = joined.unwrap();
        let id = TENANTS[claimed];
        match status {
            200 if user == claimed && body == format!("tenant:{id}:{id}-marker") => served += 1,
            403 if user != claimed => denied += 1,
            _ => mismatches.push(format!("user {user} claimed {id}: {status} {body}")),
        }
    }
    assert!(mismatches.is_empty(), "{mismatches:#?}");
    assert_eq!(served + denied, 400);
    assert!(
        denied > 100 && served > 200,
        "{served} served, {denied} denied"
    );
    let probe = probe().await;
    assert_eq!((probe.wraps(), probe.hits()), (served, served));
}

#[laravel::test(app = create)]
async fn a_session_logged_in_member_is_allowed_on_a_web_route(app: Application) {
    let _harness = standard(&app).await;
    app.get(format!("{API}/session/marker"))
        .header("x-tenant", "acme")
        .await
        .assert_status(401);
    let login = app
        .post(format!("{API}/login/1"))
        .header("sec-fetch-site", "same-origin")
        .await;
    login.assert_ok();

    let own = app
        .get(format!("{API}/session/marker"))
        .with_cookies_from(&login)
        .header("x-tenant", "acme")
        .await;
    assert_eq!(own.text(), "tenant:acme:acme-marker");
    app.get(format!("{API}/session/marker"))
        .with_cookies_from(&login)
        .header("x-tenant", "globex")
        .await
        .assert_status(403);
    // The session alone, without `Authenticate` in front, also reaches the authorizer.
    let without = app
        .get(format!("{API}/open/marker"))
        .with_cookies_from(&login)
        .header("x-tenant", "acme")
        .await;
    assert_eq!(without.text(), "tenant:acme:acme-marker");
    let probe = probe().await;
    assert_eq!((probe.wraps(), probe.hits()), (2, 2));
}

/// The real provider with `provider`'s settings and one route with and one without the
/// middleware.
fn with_scope_routes(provider: TenancyServiceProvider) -> Application {
    builder_without_provider()
        .with_providers(|providers| {
            providers.add(provider);
        })
        .with_routing(|routing, _| {
            routing.web(|route| {
                route.get("/plain", async || scope());
                route
                    .get("/scoped", async || scope())
                    .middleware(identify_tenant);
            });
        })
        .create()
}

/// Allows everybody, so that the test of the provider needs no users.
fn gated_provider() -> Application {
    with_scope_routes(
        TenancyServiceProvider::new(tenant_migrations())
            .header_resolver("x-tenant", 10)
            .authorizer(Arc::new(Always(Authorization::Allow))),
    )
}

/// Host resolvers only, asking to authorize them, with an authorizer that denies.
fn opted_in_provider() -> Application {
    with_scope_routes(
        TenancyServiceProvider::new(tenant_migrations())
            .authorize_trusted_resolutions()
            .authorizer(Arc::new(Always(Authorization::Deny))),
    )
}

#[laravel::test(app = opted_in_provider)]
async fn the_provider_opt_in_gates_and_authorizes_host_tenants(app: Application) {
    migrated(&app).await;
    provision("acme", &[]).await;

    let plain = app.get("http://acme.app.test/plain").await;
    assert_eq!(plain.text(), "unscoped", "no global middleware");
    app.get("http://acme.app.test/scoped")
        .await
        .assert_status(403);
    assert_eq!(app.get("http://app.test/scoped").await.text(), "central");
}

#[tokio::test]
async fn the_provider_opt_in_without_an_authorizer_refuses_boot() {
    // The development flag covers untrusted resolvers only.
    let app = builder_without_provider()
        .with_env("APP_ENV", "testing")
        .with_env(
            "TENANCY_ALLOW_UNAUTHORIZED_UNTRUSTED_RESOLVERS_IN_DEV",
            "true",
        )
        .with_providers(|providers| {
            providers.add(
                TenancyServiceProvider::new(tenant_migrations()).authorize_trusted_resolutions(),
            );
        })
        .create();

    let error = boot_error(&app).await;

    assert!(
        matches!(&error, BootCheckError::AuthorizerMissing { resolvers } if resolvers.is_empty()),
        "{error:?}"
    );
}

#[laravel::test(app = gated_provider)]
async fn a_gated_provider_does_not_install_the_global_middleware(app: Application) {
    migrated(&app).await;
    provision("acme", &[]).await;

    for url in [
        "http://acme.app.test/plain",
        "http://app.test/plain",
        "http://unknown.example.test/plain",
    ] {
        assert_eq!(app.get(url).await.text(), "unscoped", "{url}");
    }
    assert_eq!(
        app.get("http://acme.app.test/scoped").await.text(),
        "tenant:acme"
    );
    assert_eq!(app.get("http://app.test/scoped").await.text(), "central");
    app.get("http://unknown.example.test/scoped")
        .await
        .assert_not_found();
    let claimed = app
        .get("http://api.example.test/scoped")
        .header("x-tenant", "acme")
        .await;
    assert_eq!(claimed.text(), "tenant:acme");
}

#[laravel::test(app = create)]
async fn a_deleted_tenant_claim_is_404_and_skips_the_authorizer(app: Application) {
    let _harness = standard(&app).await;
    // User 3 is a member of `gone`, user 1 is not: both get the answer of an unknown id.
    for user in [1, 3] {
        claim(&app, user, "/guarded/marker", "gone")
            .await
            .assert_not_found();
        app.get(format!("{API}/gone/marker"))
            .token(token(user))
            .await
            .assert_not_found();
    }
    assert_eq!(probe().await.calls(), 0);
    assert_no_scope().await;
}

/// The setting of `TENANCY_SUSPENDED_STATUS=503`: this harness builds its own
/// `Identification`, so it is set on the builder.
fn create_suspended_503() -> Application {
    common::untrusted::app(Options {
        suspended: SuspendedStatus::Unavailable,
        ..Options::default()
    })
}

#[laravel::test(app = create_suspended_503)]
async fn a_suspended_tenant_claim_is_403_for_a_non_member_and_503_for_a_member(app: Application) {
    let _harness = standard(&app).await;
    claim(&app, 1, "/guarded/marker", "umbrella")
        .await
        .assert_status(403);
    claim(&app, 3, "/guarded/marker", "umbrella")
        .await
        .assert_status(503);
    app.get(format!("{API}/guarded/marker"))
        .header("x-tenant", "umbrella")
        .await
        .assert_status(401);
    assert_eq!(probe().await.calls(), 2);
    assert_no_scope().await;
}

#[laravel::test(app = create_first_match)]
async fn first_match_mode_never_lets_a_header_win_over_the_host(app: Application) {
    let _harness = standard(&app).await;
    // The header resolver runs first and the chain was switched to `FirstMatch` after `build`.
    for user in [1, 2] {
        app.get("http://acme.app.test/guarded/marker")
            .token(token(user))
            .header("x-tenant", "globex")
            .await
            .assert_status(400);
    }
    assert_no_scope().await;

    let log = Arc::default();
    let outcome = ResolverChain::builder()
        .resolver(logging("header", false, None, &log), 0)
        .authorizer(Arc::new(Always(Authorization::Allow)))
        .mode(ChainMode::FirstMatch)
        .build();
    assert!(
        matches!(outcome, Err(TenancyError::Config(_))),
        "{outcome:?}"
    );
}

#[laravel::test(app = create)]
async fn a_central_host_never_resolves_a_tenant_from_the_header_or_the_path(app: Application) {
    let _harness = standard(&app).await;
    for path in ["/guarded/whoami", "/acme/whoami"] {
        let response = app
            .get(format!("http://app.test{path}"))
            .token(token(1))
            .header("x-tenant", "acme")
            .await;
        assert_eq!(response.text(), "central", "{path}");
    }
    let probe = probe().await;
    assert_eq!((probe.wraps(), probe.calls()), (0, 0));
}
