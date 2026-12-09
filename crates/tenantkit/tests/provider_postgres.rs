//! The provider's wiring on a PostgreSQL template. No server is contacted: connections are lazy,
//! and the boot checks and the factories only read configuration. The queries against a real
//! server are the testbed's (M1-07).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use laravel::Application;
use laravel::config::database::ConnectionConfig;
use laravel::db::Migrations;
use laravel::db::sqlx::postgres::PgConnectOptions;
use tenantkit::{
    BootCheckError, MigrationLock, Provisioner, Provisioning, TemplateTargets, Tenancy,
    TenancyError, TenancyServiceProvider, TenantMigrator,
};

const URL: &str = "postgres://tenantkit:s3cret@127.0.0.1:1/central";

fn builder() -> laravel::foundation::ApplicationBuilder {
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_env("DB_CONNECTION", "pg")
        .with_env("DATABASE_URL", URL)
        .with_env("TENANCY_CENTRAL_DOMAINS", "app.test")
        .with_providers(|providers| {
            providers.add(TenancyServiceProvider::new(Migrations::default()));
        })
}

fn create() -> Application {
    builder().create()
}

#[laravel::test(app = create)]
async fn a_postgres_template_boots_and_resolves_every_service_without_a_server(app: Application) {
    app.boot().await.unwrap();

    laravel::container::resolve::<Tenancy>().await.unwrap();
    laravel::container::resolve::<TemplateTargets>()
        .await
        .unwrap();
    laravel::container::resolve::<Provisioning>().await.unwrap();
    laravel::container::resolve::<TenantMigrator>()
        .await
        .unwrap();
    laravel::container::resolve::<dyn MigrationLock>()
        .await
        .unwrap();
}

#[laravel::test(app = create)]
async fn the_postgres_admin_is_an_on_demand_handle_never_the_named_central_connection(
    _app: Application,
) {
    // `PostgresProvisioner::new` and `PgAdvisoryLock::new` refuse a registered connection, so this
    // only builds when the provider hands them `manager.connect(..)`.
    let provisioner = laravel::container::resolve::<dyn Provisioner>()
        .await
        .unwrap();

    assert_eq!(provisioner.driver(), laravel::db::Driver::Postgres);
    laravel::container::resolve::<dyn MigrationLock>()
        .await
        .unwrap();
}

#[laravel::test(app = create)]
async fn boot_fails_for_a_postgres_template_without_a_url(_app: Application) {
    let app = builder()
        .with_config(|config, _| {
            config.database.connections.insert(
                "pg".to_owned(),
                ConnectionConfig::postgres(PgConnectOptions::new().host("127.0.0.1")),
            );
        })
        .create();

    let error = app
        .boot()
        .await
        .expect_err("a typed PostgreSQL template is refused");

    let Some(TenancyError::Boot(BootCheckError::TemplateConnectionUnusable { name, reason })) =
        error.downcast_ref::<TenancyError>()
    else {
        panic!("{error:#}");
    };
    assert_eq!(name, "pg");
    assert!(reason.contains("URL"), "{reason}");
}

#[laravel::test(app = create)]
async fn no_error_text_of_a_postgres_template_holds_the_url_or_the_password(_app: Application) {
    // A central connection that is not defined, with a URL (and a password) on the template.
    let app = builder()
        .with_env("TENANCY_CENTRAL_CONNECTION", "missing")
        .create();

    let error = app
        .boot()
        .await
        .expect_err("the central connection is undefined");

    let text = format!("{error:#} {error:?}");
    assert!(
        !text.contains("s3cret") && !text.contains("postgres://"),
        "{text}"
    );
}

#[laravel::test(app = create)]
async fn a_tenant_database_named_like_the_central_database_is_refused_with_a_separate_template(
    _app: Application,
) {
    use tenantkit::{Strategy, TargetResolver, Tenant, TenantId, TenantStatus};

    // The central database is `tenant_acme`; the template is another database of the same
    // server. Tenant `acme` would be the central database: provisioning it would then migrate
    // into it, and `destroy` would drop it.
    let app = builder()
        .with_env(
            "DATABASE_URL",
            "postgres://tenantkit:s3cret@127.0.0.1:1/tenant_acme",
        )
        .with_env("TENANCY_TEMPLATE_CONNECTION", "tpl")
        .with_config(|config, _| {
            config.database.connections.insert(
                "tpl".to_owned(),
                ConnectionConfig::new("postgres://tenantkit:s3cret@127.0.0.1:1/template_db"),
            );
        })
        .create();

    app.boot().await.unwrap();
    app.scope(async || {
        let targets = laravel::container::resolve::<TemplateTargets>()
            .await
            .unwrap();
        let tenant = |id: &str| Tenant {
            id: TenantId::parse(id).unwrap(),
            status: TenantStatus::Ready,
            strategy: Strategy::Database,
            data: serde_json::json!({}),
            created_at: laravel::time::Timestamp::UNIX_EPOCH,
        };

        let error = targets.target(&tenant("acme")).err().expect("refused");

        assert!(matches!(error, TenancyError::Registry(_)), "{error:?}");
        let text = format!("{error} {error:?}");
        assert!(
            !text.contains("tenant_acme") && !text.contains("s3cret"),
            "{text}"
        );
        assert!(targets.target(&tenant("beta")).is_ok());
    })
    .await;
}
