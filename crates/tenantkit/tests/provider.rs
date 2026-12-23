//! Integration tests of the `TenancyServiceProvider`: configuration discovery, the registered
//! services, the central migrations, the global identification middleware, and the boot checks
//! that stop an unsafe configuration.
//!
//! A boot failure surfaces from `Application::boot()` (and so from the first request, command or
//! `scope`): the error is a `TenancyError::Boot(..)` that the tests downcast, and over HTTP every
//! request is a 500 and the health route a 503.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::sync::Arc;

use laravel::Application;
use laravel::config::database::ConnectionConfig;
use laravel::foundation::ApplicationBuilder;
use laravel::testing::prelude::*;
use tenantkit::tenancy;
use tenantkit::{
    BootCheckError, Bootstrapper, ConnectionRegistry, HostPolicy, Identification, Provisioning,
    TemplateTargets, Tenancy, TenancyConfig, TenancyError, TenantId, TenantMigrator,
    TenantRepository, TenantStatus,
};

use common::app::{
    CENTRAL_HOST, builder, builder_without_provider, create, file_has_table, provision,
    tenant_directory,
};
use common::db::{CENTRAL, migrated, scratch_path, seed_tenant};
use common::harness::tenant_migrations;

/// The boot error of an application that must not boot.
async fn boot_error(app: &Application) -> BootCheckError {
    let error = app.boot().await.expect_err("the application must not boot");
    match error.downcast_ref::<TenancyError>() {
        Some(TenancyError::Boot(boot)) => boot.clone(),
        Some(other) => panic!("not a boot check error: {other:?}"),
        None => panic!("not a tenancy error: {error:#}"),
    }
}

async fn central_count(sql: &'static str) -> i64 {
    laravel::db::connection(CENTRAL)
        .unwrap()
        .query(sql)
        .scalar::<i64>()
        .await
        .unwrap()
        .unwrap_or(0)
}

#[laravel::test(app = create)]
async fn the_provider_loads_tenancy_config_from_the_environment(_app: Application) {
    let app = builder().with_env("TENANCY_MAX_ACTIVE_POOLS", "7").create();

    let config = app.config().section::<TenancyConfig>().clone();

    assert_eq!(config.capacity(), 7);
    assert_eq!(config.central_domains, [CENTRAL_HOST]);
}

#[laravel::test(app = create)]
async fn every_singleton_resolves(_app: Application) {
    laravel::container::resolve::<Tenancy>().await.unwrap();
    laravel::container::resolve::<ConnectionRegistry>()
        .await
        .unwrap();
    laravel::container::resolve::<dyn TenantRepository>()
        .await
        .unwrap();
    laravel::container::resolve::<Provisioning>().await.unwrap();
    laravel::container::resolve::<TenantMigrator>()
        .await
        .unwrap();
    laravel::container::resolve::<Identification>()
        .await
        .unwrap();
    laravel::container::resolve::<HostPolicy>().await.unwrap();
    laravel::container::resolve::<TemplateTargets>()
        .await
        .unwrap();
}

#[laravel::test(app = create)]
async fn the_tenancy_runtime_is_built_from_the_central_connection_and_the_bootstrapper_chain(
    _app: Application,
) {
    let tenancy = laravel::container::resolve::<Tenancy>().await.unwrap();

    assert_eq!(tenancy.central_connection(), CENTRAL);
    assert_eq!(
        tenancy.bootstrapper_names(),
        ["database", "context-carrier"]
    );
}

struct Extra;

impl Bootstrapper for Extra {
    fn name(&self) -> &'static str {
        "extra"
    }

    fn wrap<'a>(
        &'a self,
        _tenant: &'a Arc<tenantkit::Tenant>,
        inner: tenantkit::ScopedFuture<'a>,
    ) -> tenantkit::ScopedFuture<'a> {
        inner
    }
}

#[test]
fn extra_bootstrappers_are_appended_after_database_and_carrier() {
    let app = builder_without_provider()
        .with_providers(|providers| {
            providers.add(
                tenantkit::TenancyServiceProvider::new(tenant_migrations()).bootstrapper(Extra),
            );
        })
        .create();

    laravel::testing::__run(async move {
        app.scope(async || {
            let tenancy = laravel::container::resolve::<Tenancy>().await.unwrap();
            assert_eq!(
                tenancy.bootstrapper_names(),
                ["database", "context-carrier", "extra"]
            );
        })
        .await;
    });
}

#[laravel::test(app = create)]
async fn central_migrations_are_registered_and_the_tenant_set_is_not(app: Application) {
    migrated(&app).await;

    assert_eq!(
        central_count("SELECT COUNT(*) FROM sqlite_master WHERE name IN ('tenants', 'domains')")
            .await,
        2
    );
    assert_eq!(
        central_count("SELECT COUNT(*) FROM sqlite_master WHERE name = 'projects'").await,
        0,
        "a tenant table reached the central database"
    );
    assert_eq!(central_count("SELECT COUNT(*) FROM migrations").await, 2);
    let recorded = laravel::db::connection(CENTRAL)
        .unwrap()
        .query("SELECT migration FROM migrations ORDER BY migration")
        .select_as::<(String,)>()
        .await
        .unwrap();
    let names: Vec<&str> = recorded.iter().map(|row| row.0.as_str()).collect();
    assert!(
        names.iter().all(|name| name.contains("tenantkit_create_")),
        "{names:?}"
    );
}

#[laravel::test(app = create)]
async fn the_identification_middleware_is_installed_by_default(app: Application) {
    migrated(&app).await;

    app.get("http://nope.app.test/whoami")
        .await
        .assert_not_found();

    let central = app.get("http://app.test/whoami").await;
    central.assert_ok();
    assert_eq!(central.text(), "central");
}

#[test]
fn install_middleware_false_leaves_requests_unidentified() {
    // The opt-out: the application then owns identification. A host that would be a 404 reaches
    // the handler, in no scope at all (neither a tenant nor the explicit central scope).
    let app = builder()
        .with_env("TENANCY_INSTALL_MIDDLEWARE", "false")
        .create();

    laravel::testing::__run(async move {
        migrated(&app).await;
        let response = app.get("http://nope.app.test/whoami").await;
        response.assert_ok();
        // "unscoped": no tenant and not the explicit central scope (`is_central()` is false).
        assert_eq!(response.text(), "unscoped");
    });
}

#[laravel::test(app = create)]
async fn the_404_fallback_runs_inside_the_identification_middleware(app: Application) {
    migrated(&app).await;
    provision("acme", &[]).await;
    seed_tenant("umbrella", TenantStatus::Suspended, &[]).await;

    // A path no route matches is answered by the framework's 404. The gate applies before
    // routing, so on a suspended tenant's host the same path is a 503, not a 404: proof that the
    // middleware wraps the unmatched-route path too.
    app.get("http://acme.app.test/no-such-route")
        .await
        .assert_not_found();
    app.get("http://app.test/no-such-route")
        .await
        .assert_not_found();
    app.get("http://umbrella.app.test/no-such-route")
        .await
        .assert_status(503);
    app.get("http://nope.app.test/no-such-route")
        .await
        .assert_not_found();
}

#[laravel::test(app = create)]
async fn the_api_group_runs_inside_the_identification_middleware(app: Application) {
    migrated(&app).await;
    provision("acme", &[]).await;
    seed_tenant("umbrella", TenantStatus::Suspended, &[]).await;

    assert_eq!(
        app.get("http://acme.app.test/api/whoami").await.text(),
        "tenant:acme"
    );
    assert_eq!(
        app.get("http://app.test/api/whoami").await.text(),
        "central"
    );
    app.get("http://umbrella.app.test/api/whoami")
        .await
        .assert_status(503);
    app.get("http://nope.app.test/api/whoami")
        .await
        .assert_not_found();
}

#[laravel::test(app = create)]
async fn the_framework_health_route_answers_before_any_middleware(app: Application) {
    migrated(&app).await;

    // Documented framework behaviour (`routing.md`, "The health route"): the route runs before
    // middleware, so it is served for any host and reaches no tenant handler. It must therefore
    // never be used for tenant data.
    let response = app.get("http://nope.app.test/up").await;
    response.assert_ok();
    assert!(!response.text().contains("tenant"));
}

#[laravel::test(app = create)]
async fn boot_fails_with_a_named_error_when_the_default_connection_is_not_central(
    _app: Application,
) {
    let app = builder()
        .with_env("TENANCY_CENTRAL_CONNECTION", "tenantkit_central")
        .create();

    let error = boot_error(&app).await;

    assert!(
        matches!(&error, BootCheckError::CentralConnectionMissing { name } if name == "tenantkit_central"),
        "{error:?}"
    );
    assert!(error.to_string().contains("tenantkit_central"));
}

#[laravel::test(app = create)]
async fn boot_fails_when_the_default_connection_is_defined_but_not_the_central_one(
    _app: Application,
) {
    let app = builder()
        .with_env("TENANCY_CENTRAL_CONNECTION", "tenantkit_central")
        .with_config(|config, _| {
            let existing = config.database.connections[CENTRAL].clone();
            config
                .database
                .connections
                .insert("tenantkit_central".to_owned(), existing);
        })
        .create();

    let error = boot_error(&app).await;

    assert!(
        matches!(&error, BootCheckError::DefaultConnectionNotCentral { default, central }
            if default == CENTRAL && central == "tenantkit_central"),
        "{error:?}"
    );
}

#[laravel::test(app = create)]
async fn boot_fails_when_the_tenant_migrations_are_registered_with_with_migrations(
    _app: Application,
) {
    let app = builder().with_migrations(tenant_migrations()).create();

    let error = boot_error(&app).await;

    let BootCheckError::TenantMigrationsRegisteredOnApp { names } = &error else {
        panic!("{error:?}");
    };
    assert_eq!(
        names,
        &[
            "2026_01_01_000001_create_projects_table",
            "2026_01_02_000001_add_status_to_projects_table"
        ]
    );
}

#[laravel::test(app = create)]
async fn boot_fails_for_a_database_session_driver_not_pinned_to_central(_app: Application) {
    let app = builder().with_env("SESSION_DRIVER", "database").create();

    let error = boot_error(&app).await;

    assert!(
        matches!(&error, BootCheckError::SessionConnectionNotCentral { found: None, central }
            if central == CENTRAL),
        "{error:?}"
    );
    assert!(error.to_string().contains("SESSION_CONNECTION"));
}

#[laravel::test(app = create)]
async fn a_database_session_pinned_to_central_boots(_app: Application) {
    let app = builder()
        .with_env("SESSION_DRIVER", "database")
        .with_env("SESSION_CONNECTION", CENTRAL)
        .create();

    app.boot().await.unwrap();
}

#[laravel::test(app = create)]
async fn boot_fails_for_a_database_queue_not_pinned_to_central(_app: Application) {
    let app = builder().with_env("QUEUE_CONNECTION", "database").create();

    let error = boot_error(&app).await;

    assert!(
        matches!(
            &error,
            BootCheckError::QueueConnectionNotCentral { found: None, .. }
        ),
        "{error:?}"
    );
    assert!(error.to_string().contains("DB_QUEUE_CONNECTION"));
}

#[laravel::test(app = create)]
async fn boot_fails_for_a_database_cache_store_not_pinned_to_central(_app: Application) {
    let app = builder().with_env("CACHE_STORE", "database").create();

    let error = boot_error(&app).await;

    assert!(
        matches!(
            &error,
            BootCheckError::CacheConnectionNotCentral { found: None, .. }
        ),
        "{error:?}"
    );
    assert!(error.to_string().contains("DB_CACHE_CONNECTION"));
}

#[laravel::test(app = create)]
async fn boot_fails_without_central_domains_while_the_middleware_is_installed(_app: Application) {
    let app = builder().with_env("TENANCY_CENTRAL_DOMAINS", "").create();

    let error = boot_error(&app).await;

    assert!(
        matches!(error, BootCheckError::CentralDomainsMissing),
        "{error:?}"
    );
}

#[laravel::test(app = create)]
async fn no_central_domains_boots_when_the_application_identifies_tenants_itself(
    _app: Application,
) {
    let app = builder()
        .with_env("TENANCY_CENTRAL_DOMAINS", "")
        .with_env("TENANCY_INSTALL_MIDDLEWARE", "false")
        .create();

    app.boot().await.unwrap();
}

#[laravel::test(app = create)]
async fn boot_fails_when_the_identification_service_cannot_be_built(_app: Application) {
    let app = builder()
        .with_services(|services| {
            services.singleton::<Identification, _, _>(|_| async {
                Err(laravel::Error::msg(
                    "postgres://admin:s3cret@db/app is down",
                ))
            });
        })
        .create();

    let error = boot_error(&app).await;

    assert!(
        matches!(&error, BootCheckError::MiddlewareServiceUnavailable { service } if *service == "identification"),
        "{error:?}"
    );
    let text = format!("{error} {error:?}");
    assert!(
        !text.contains("s3cret") && !text.contains("postgres://"),
        "{text}"
    );
}

#[laravel::test(app = create)]
async fn boot_fails_when_the_tenancy_runtime_cannot_be_built(_app: Application) {
    let app = builder()
        .with_services(|services| {
            services.singleton::<Tenancy, _, _>(|_| async { Err(laravel::Error::msg("nope")) });
        })
        .create();

    let error = boot_error(&app).await;

    assert!(
        matches!(&error, BootCheckError::MiddlewareServiceUnavailable { service } if *service == "tenancy"),
        "{error:?}"
    );
}

#[laravel::test(app = create)]
async fn the_services_are_not_required_when_the_middleware_is_not_installed(_app: Application) {
    let app = builder()
        .with_env("TENANCY_INSTALL_MIDDLEWARE", "false")
        .with_services(|services| {
            services.singleton::<Identification, _, _>(|_| async { Err(laravel::Error::msg("x")) });
        })
        .create();

    app.boot().await.unwrap();
}

#[laravel::test(app = create)]
async fn boot_fails_when_the_central_sqlite_file_is_inside_the_tenant_directory(_app: Application) {
    let directory = scratch_path("shared", "");
    std::fs::create_dir_all(&directory).unwrap();
    let central = directory.join("central.sqlite");
    let app = builder()
        .with_env(
            "DATABASE_URL",
            format!("sqlite://{}?mode=rwc", central.display()),
        )
        .with_env("TENANCY_SQLITE_DIRECTORY", directory.display().to_string())
        .create();

    let error = boot_error(&app).await;

    let BootCheckError::TemplateConnectionUnusable { name, reason } = &error else {
        panic!("{error:?}");
    };
    assert_eq!(name, CENTRAL);
    assert!(reason.contains("tenant directory"), "{reason}");
    let text = format!("{error} {error:?}");
    assert!(!text.contains(directory.to_str().unwrap()), "{text}");
}

/// A builder whose template is a separate SQLite connection `tpl` (its file is elsewhere) and
/// whose central connection is the usual one, with its file at `central`.
fn builder_with_separate_template(
    central: &std::path::Path,
    tenants: &std::path::Path,
) -> ApplicationBuilder {
    let template = scratch_path("template", "sqlite");
    builder()
        .with_env(
            "DATABASE_URL",
            format!("sqlite://{}?mode=rwc", central.display()),
        )
        .with_env("TENANCY_TEMPLATE_CONNECTION", "tpl")
        .with_env("TENANCY_SQLITE_DIRECTORY", tenants.display().to_string())
        .with_config(move |config, _| {
            let url = format!("sqlite://{}?mode=rwc", template.display());
            config
                .database
                .connections
                .insert("tpl".to_owned(), ConnectionConfig::new(url));
        })
}

#[laravel::test(app = create)]
async fn boot_fails_when_a_separate_template_leaves_the_central_file_inside_the_tenant_directory(
    _app: Application,
) {
    // The template guard alone would pass: the template file is elsewhere. The tenant "central"
    // would then be `<dir>/central.sqlite`, the central database itself: created into by
    // `tenants:create`, deleted by `destroy`.
    let directory = scratch_path("shared", "");
    std::fs::create_dir_all(&directory).unwrap();
    let central = directory.join("central.sqlite");
    let app = builder_with_separate_template(&central, &directory).create();

    let error = boot_error(&app).await;

    let BootCheckError::TemplateConnectionUnusable { name, reason } = &error else {
        panic!("{error:?}");
    };
    assert_eq!(name, "tpl");
    assert!(reason.contains("tenant directory"), "{reason}");
    let text = format!("{error} {error:?}");
    assert!(!text.contains(directory.to_str().unwrap()), "{text}");
    assert!(!text.contains("central.sqlite"), "{text}");
}

#[laravel::test(app = create)]
async fn a_separate_template_boots_with_the_central_file_outside_the_tenant_directory(
    _app: Application,
) {
    let tenants = scratch_path("own_tenants", "");
    let central = scratch_path("own_central", "sqlite");
    let app = builder_with_separate_template(&central, &tenants).create();

    app.boot().await.unwrap();
    app.scope(async || {
        let targets = laravel::container::resolve::<TemplateTargets>()
            .await
            .unwrap();
        assert_eq!(
            targets.sqlite_directory().unwrap(),
            tenants.canonicalize().unwrap()
        );
    })
    .await;
}

#[laravel::test(app = create)]
async fn a_failed_boot_stays_failed(_app: Application) {
    let app = builder()
        .with_env("TENANCY_CENTRAL_CONNECTION", "tenantkit_central")
        .create();

    let first = boot_error(&app).await;
    // The application boots once: every later attempt (and so every request, which boots first;
    // the test client panics with "the application failed to boot") gets the same answer.
    let second = boot_error(&app).await;

    assert_eq!(first, second);
}

#[laravel::test(app = create)]
async fn an_invalid_central_domain_is_a_config_error_naming_the_variable(_app: Application) {
    let app = builder()
        .with_env("TENANCY_CENTRAL_DOMAINS", "not a host!")
        .with_env("TENANCY_INSTALL_MIDDLEWARE", "false")
        .create();

    app.scope(async || {
        let error = laravel::container::resolve::<HostPolicy>()
            .await
            .expect_err("an invalid central domain must not build");
        let text = format!("{error:#}");
        assert!(text.contains("TENANCY_CENTRAL_DOMAINS"), "{text}");
        assert!(!text.contains("not a host"), "{text}");
    })
    .await;
}

#[laravel::test(app = create)]
async fn boot_logs_the_warnings_without_failing(_app: Application) {
    let app = builder()
        .with_env("TENANCY_MAX_ACTIVE_POOLS", "2")
        .with_env("TENANCY_EXPECTED_ACTIVE_TENANTS", "9")
        .create();
    let logs = common::harness::LogCapture::start();

    app.boot().await.unwrap();

    let text = logs.text();
    assert!(text.contains("WARN"), "{text}");
    assert!(
        text.contains("capacity=2") && text.contains("expected=9"),
        "{text}"
    );
}

#[laravel::test(app = create)]
async fn provisioning_end_to_end_through_the_container(app: Application) {
    migrated(&app).await;

    let acme = provision("acme", &["shop.example.test"]).await;
    provision("globex", &[]).await;
    assert_eq!(acme.status, TenantStatus::Ready);
    let tenant = Arc::new(acme);
    tenancy::run(tenant, async {
        laravel::db::query!("INSERT INTO projects (name) VALUES ('alpha')")
            .statement()
            .await
    })
    .await
    .unwrap()
    .unwrap();

    for host in ["acme.app.test", "shop.example.test"] {
        let response = app.get(format!("http://{host}/projects")).await;
        response.assert_ok();
        assert_eq!(response.text(), "tenant:acme:alpha", "{host}");
    }
    assert_eq!(
        app.get("http://globex.app.test/projects").await.text(),
        "tenant:globex:"
    );
    // The central database holds neither the tenant tables nor the tenant's rows.
    assert_eq!(
        central_count("SELECT COUNT(*) FROM sqlite_master WHERE name = 'projects'").await,
        0
    );
}

#[laravel::test(app = create)]
async fn boots_on_laravel_rust_0_3_with_sqlite_end_to_end(app: Application) {
    app.boot().await.unwrap();
    migrated(&app).await;

    let tenant = provision("acme", &[]).await;
    app.command("tenants:migrate").await.assert_successful();
    let name = tenancy::run(Arc::new(tenant), async {
        laravel::db::query!("INSERT INTO projects (name) VALUES ('first')")
            .statement()
            .await?;
        laravel::db::query!("SELECT name FROM projects")
            .scalar::<String>()
            .await
    })
    .await
    .unwrap()
    .unwrap();

    assert_eq!(name.as_deref(), Some("first"));
}

/// Nothing but the tenant's file, its lock and SQLite's own siblings is in the directory.
fn assert_only_acme_files(directory: &std::path::Path) {
    let entries: Vec<String> = std::fs::read_dir(directory)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        entries.iter().all(|name| name.starts_with("acme.sqlite")),
        "{entries:?}"
    );
}

#[test]
fn sqlite_registry_provisioner_and_lock_share_one_directory() {
    // The configured directory is spelled with a `..` through a directory that does not exist.
    // The registry canonicalises it; a provisioner or lock built on the configured spelling
    // would create `<root>/missing` while resolving it.
    let root = scratch_path("share", "");
    std::fs::create_dir_all(&root).unwrap();
    let spelled = root.join("missing").join("..").join("tenants");
    let app = builder()
        .with_env("TENANCY_SQLITE_DIRECTORY", spelled.display().to_string())
        .create();

    laravel::testing::__run(async move {
        migrated(&app).await;
        app.scope(async || {
            let directory = tenant_directory().await;
            let canonical = root.canonicalize().unwrap().join("tenants");
            assert_eq!(directory, canonical);

            provision("acme", &[]).await;

            assert!(
                directory.join("acme.sqlite").is_file(),
                "the provisioner's file"
            );
            assert!(
                directory.join("acme.sqlite.lock").is_file(),
                "the lock's file"
            );
            assert!(file_has_table(&directory.join("acme.sqlite"), "projects").await);
            assert!(
                !root.join("missing").exists(),
                "something was built on the configured spelling of the directory"
            );
            // The registry opened the very file the provisioner created and migrated.
            let id = TenantId::parse("acme").unwrap();
            let registry = laravel::container::resolve::<ConnectionRegistry>()
                .await
                .unwrap();
            assert!(registry.contains(&id));
            assert_eq!(
                app.get("http://acme.app.test/projects").await.text(),
                "tenant:acme:"
            );
            assert_only_acme_files(&directory);
        })
        .await;
    });
}

#[test]
fn the_tenant_directory_is_absolute_and_created_at_boot() {
    let root = scratch_path("absolute", "");
    let app = builder()
        .with_env("TENANCY_SQLITE_DIRECTORY", root.display().to_string())
        .create();

    laravel::testing::__run(async move {
        app.boot().await.unwrap();
        assert!(
            root.is_dir(),
            "the boot check builds the targets, which prepares the directory"
        );
        app.scope(async || assert!(tenant_directory().await.is_absolute()))
            .await;
    });
}

#[laravel::test(app = create)]
async fn the_default_tenant_directory_is_under_the_storage_path(_app: Application) {
    let app = Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_env(
            "APP_BASE_PATH",
            scratch_path("base", "").display().to_string(),
        )
        .with_env("DB_CONNECTION", CENTRAL)
        .with_env("DATABASE_URL", "sqlite::memory:")
        .with_env("TENANCY_CENTRAL_DOMAINS", CENTRAL_HOST)
        .with_providers(|providers| {
            providers.add(tenantkit::TenancyServiceProvider::new(tenant_migrations()));
        })
        .create();
    let base = app.config().app.base_path.clone();

    app.scope(async || {
        let directory = tenant_directory().await;
        assert_eq!(
            directory,
            base.canonicalize().unwrap().join("storage").join("tenants")
        );
    })
    .await;
}
