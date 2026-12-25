//! What boot refuses, what a request that skipped the gate gets, and what stays unchanged
//! without the gate.

use laravel::Application;
use laravel::http::middleware::TrustHosts;
use laravel::http::{MiddlewareGroup, Request};
use tenantkit::{
    BootCheckError, Identification, Identified, TenancyError, TenancyServiceProvider,
    identify_tenant,
};

use super::support::{
    ACME, CENTRAL_URL, SHOP, UNKNOWN, base, counters, create, gated, get, provider, refused,
    seed_two, with_provider,
};

fn request(host: &str) -> Request {
    Request::from_http(
        laravel::axum::http::Request::builder()
            .uri("/")
            .header("host", host)
            .body(laravel::axum::body::Body::empty())
            .unwrap(),
    )
}

async fn identify(host: &str) -> Result<Identified, TenancyError> {
    let identification = laravel::container::resolve::<Identification>()
        .await
        .unwrap();
    identification.identify(&mut request(host)).await
}

/// `with_middleware` runs after every provider, so it can drop the gate with the whole stack.
fn without_the_gate() -> Application {
    gated()
        .with_env("APP_ENV", "production")
        .with_middleware(|middleware, _| {
            middleware.global = MiddlewareGroup::new().with(identify_tenant);
        })
        .create()
}

#[laravel::test(app = without_the_gate)]
async fn a_request_that_skipped_the_gate_is_refused(app: Application) {
    seed_two(&app).await;
    for url in [CENTRAL_URL, ACME, SHOP, UNKNOWN] {
        assert_eq!(get(&app, url).await.0, 500, "{url}");
    }
    assert_eq!(counters().await.wraps(), 0);
    for host in [
        "app.test",
        "acme.app.test",
        "nobody.example.test",
        "a@b.test",
    ] {
        let outcome = identify(host).await;
        assert!(
            matches!(outcome, Err(TenancyError::HostUnchecked)),
            "{host}: {outcome:?}"
        );
    }
}

fn with_a_host_list() -> Application {
    gated()
        .with_env("APP_ENV", "production")
        .with_middleware(|middleware, _| {
            middleware.trust_hosts(["app.test", "nobody.example.test"]);
        })
        .create()
}

#[laravel::test(app = with_a_host_list)]
async fn an_app_trust_hosts_list_only_narrows_the_gate(app: Application) {
    seed_two(&app).await;
    // A known domain that the list lacks, and a listed host that nobody owns.
    for url in [SHOP, ACME, UNKNOWN] {
        assert_eq!(get(&app, url).await.0, 400, "{url}");
    }
    assert_eq!(get(&app, CENTRAL_URL).await, (200, "central".to_owned()));
}

/// An earlier provider removes `TrustHosts`, so `trust_hosts(["*"])` has nothing to replace.
struct NoTrustHosts;

impl laravel::foundation::ServiceProvider for NoTrustHosts {
    fn register(&self, app: &mut laravel::container::Registrar) {
        app.middleware().remove::<TrustHosts>();
    }
}

fn without_trust_hosts() -> Application {
    let counters = std::sync::Arc::default();
    base()
        .with_env("APP_ENV", "production")
        .with_providers(move |providers| {
            providers.add(super::support::Earlier(std::sync::Arc::clone(&counters)));
            providers.add(NoTrustHosts);
            providers.add(provider().custom_domains());
        })
        .create()
}

#[laravel::test(app = without_trust_hosts)]
async fn the_gate_holds_without_the_framework_trust_hosts(app: Application) {
    seed_two(&app).await;
    for url in [UNKNOWN, "http://nope.app.test/whoami"] {
        assert!(refused(&get(&app, url).await), "{url}");
    }
    assert_eq!(get(&app, SHOP).await, (200, "tenant:acme".to_owned()));
}

/// The error of an application that must not boot.
async fn boot_error(app: &Application) -> BootCheckError {
    let error = app.boot().await.expect_err("the application must not boot");
    match error.downcast_ref::<TenancyError>() {
        Some(TenancyError::Boot(boot)) => boot.clone(),
        Some(other) => panic!("not a boot check error: {other:?}"),
        None => panic!("not a tenancy error: {error:#}"),
    }
}

#[laravel::test(app = create)]
async fn boot_refuses_an_invalid_or_central_shared_host(_app: Application) {
    let configure: [fn(TenancyServiceProvider) -> TenancyServiceProvider; 2] =
        [|provider| provider, TenancyServiceProvider::custom_domains];
    for configure in configure {
        for (value, position) in [
            ("api.example.test,http://api.example.test", 2),
            ("*.example.test", 1),
            ("api.example.test:8080", 1),
        ] {
            let app = with_provider(configure)
                .with_env("TENANCY_SHARED_HOSTS", value)
                .create();
            let error = boot_error(&app).await;
            assert_eq!(
                error,
                BootCheckError::SharedHostInvalid { position },
                "{value}"
            );
        }
        for value in ["app.test", "APP.test.", "api.example.test, app.test"] {
            let app = with_provider(configure)
                .with_env("TENANCY_SHARED_HOSTS", value)
                .create();
            let error = boot_error(&app).await;
            assert!(
                matches!(error, BootCheckError::SharedHostIsCentral { .. }),
                "{value}: {error:?}"
            );
        }
    }
}

#[laravel::test(app = create)]
async fn boot_refuses_when_the_host_gate_cannot_be_built(_app: Application) {
    let app = gated()
        .with_env("TENANCY_INSTALL_MIDDLEWARE", "false")
        .with_env("TENANCY_CENTRAL_DOMAINS", "not_a_host")
        .create();
    let error = boot_error(&app).await;
    assert_eq!(
        error,
        BootCheckError::MiddlewareServiceUnavailable {
            service: "host gate"
        }
    );
}

fn gate_only() -> Application {
    gated()
        .with_env("APP_ENV", "production")
        .with_env("TENANCY_INSTALL_MIDDLEWARE", "false")
        .create()
}

#[laravel::test(app = gate_only)]
async fn without_the_identification_middleware_the_gate_still_runs(app: Application) {
    seed_two(&app).await;
    assert!(refused(&get(&app, UNKNOWN).await));
    assert_eq!(get(&app, SHOP).await, (200, "unscoped".to_owned()));
    let outcome = identify("acme.app.test").await;
    assert!(
        matches!(outcome, Err(TenancyError::HostUnchecked)),
        "{outcome:?}"
    );
}

fn plain() -> Application {
    with_provider(|provider| provider)
        .with_env("APP_ENV", "production")
        .create()
}

#[laravel::test(app = plain)]
async fn without_custom_domains_the_framework_host_check_is_unchanged(app: Application) {
    seed_two(&app).await;
    // Not under `APP_URL`, so the framework refuses it, registered or not.
    assert_eq!(get(&app, SHOP).await.0, 400);
    assert_eq!(get(&app, UNKNOWN).await.0, 400);
    // Under `APP_URL`, so identification answers: an unknown subdomain is a 404.
    assert_eq!(get(&app, "http://nope.app.test/whoami").await.0, 404);
    assert_eq!(get(&app, ACME).await, (200, "tenant:acme".to_owned()));
    assert_eq!(get(&app, CENTRAL_URL).await, (200, "central".to_owned()));
    let outcome = identify("acme.app.test").await;
    assert!(matches!(outcome, Ok(Identified::Tenant(_))), "{outcome:?}");

    // In testing the framework checks nothing, and without the gate nothing else does.
    let local = with_provider(|provider| provider).create();
    local
        .scope(async || {
            seed_two(&local).await;
            assert_eq!(get(&local, SHOP).await, (200, "tenant:acme".to_owned()));
            assert_eq!(get(&local, UNKNOWN).await.0, 404);
        })
        .await;
}
