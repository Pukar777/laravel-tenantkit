//! An application with the real `TenancyServiceProvider` on a file-backed SQLite central
//! database, and a directory of SQLite tenant files of its own. The routes of the host
//! application under test are registered here too.

use std::path::{Path, PathBuf};

use laravel::Application;
use laravel::foundation::ApplicationBuilder;
use tenantkit::tenancy;
use tenantkit::{
    CreateTenant, DomainName, Provisioning, TemplateTargets, TenancyServiceProvider, Tenant,
    TenantId, TenantStatus,
};

use super::db::{CENTRAL, scratch_path, seed_tenant};
use super::harness::{read_marker, tenant_migrations};

/// The central host of the test application.
pub const CENTRAL_HOST: &str = "app.test";

/// `tenant:<id>`, `central` (inside the central scope) or `unscoped` (no scope at all, which
/// means the identification middleware did not run).
pub fn scope() -> String {
    match tenancy::try_current() {
        Some(tenant) => format!("tenant:{}", tenant.id),
        None if tenancy::is_central() => "central".to_owned(),
        None => "unscoped".to_owned(),
    }
}

async fn whoami() -> String {
    scope()
}

/// The scope and the tenant's `projects` names, from the connection the handler sees as default.
async fn projects() -> laravel::Result<String> {
    let names = laravel::db::query!(
        "SELECT COALESCE(group_concat(name), '') FROM (SELECT name FROM projects ORDER BY name)"
    )
    .scalar::<String>()
    .await?;
    Ok(format!("{}:{}", scope(), names.unwrap_or_default()))
}

/// The scope and the `info` marker of the tenant's own database (only seeded files have one).
async fn marker() -> laravel::Result<String> {
    Ok(format!("{}:{}", scope(), read_marker().await?))
}

/// The builder behind [`create`]: the provider with the fixture tenant migrations, the central
/// domain `app.test`, a fresh central file and a fresh absolute tenant directory.
pub fn builder() -> ApplicationBuilder {
    builder_without_provider().with_providers(|providers| {
        providers.add(TenancyServiceProvider::new(tenant_migrations()));
    })
}

/// [`builder`] without the provider, for tests that add their own configured one.
pub fn builder_without_provider() -> ApplicationBuilder {
    let tenants = scratch_path("tenants", "");
    let central = scratch_path("central", "sqlite");
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_env("DB_CONNECTION", CENTRAL)
        .with_env(
            "DATABASE_URL",
            format!("sqlite://{}?mode=rwc", central.display()),
        )
        .with_env("TENANCY_CENTRAL_DOMAINS", CENTRAL_HOST)
        .with_env("TENANCY_SQLITE_DIRECTORY", tenants.display().to_string())
        .with_routing(|routing, _| {
            routing
                .web(|route| {
                    route.get("/whoami", whoami);
                    route.get("/projects", projects);
                    route.get("/marker", marker);
                })
                .api(|route| {
                    route.get("/whoami", whoami);
                })
                .health("/up");
        })
}

/// An application with the provider and its routes.
pub fn create() -> Application {
    builder().create()
}

/// The canonical directory of the tenant files, as the registry, provisioner and lock use it.
pub async fn tenant_directory() -> PathBuf {
    laravel::container::resolve::<TemplateTargets>()
        .await
        .unwrap()
        .sqlite_directory()
        .expect("a SQLite template has a tenant directory")
        .to_path_buf()
}

/// Provisions a tenant through the container, as `tenants:create` does.
pub async fn provision(id: &str, domains: &[&str]) -> Tenant {
    let provisioning = laravel::container::resolve::<Provisioning>().await.unwrap();
    provisioning
        .create(CreateTenant {
            id: TenantId::parse(id).unwrap(),
            domains: domains
                .iter()
                .map(|d| DomainName::parse(d).unwrap())
                .collect(),
            data: serde_json::json!({}),
        })
        .await
        .unwrap()
}

/// Registers a `ready` tenant whose database file exists but holds no table, so a migration run
/// has work to do.
pub async fn ready_but_unmigrated(id: &str, domains: &[&str]) -> Tenant {
    let tenant = seed_tenant(id, TenantStatus::Ready, domains).await;
    let dir = tenant_directory().await;
    std::fs::File::create(dir.join(format!("{id}.sqlite"))).unwrap();
    tenant
}

/// Whether the SQLite file at `path` has a table called `table`.
pub async fn file_has_table(path: &Path, table: &str) -> bool {
    use laravel::config::database::ConnectionConfig;
    use laravel::db::sqlx::sqlite::SqliteConnectOptions;

    let options = SqliteConnectOptions::new().filename(path).read_only(true);
    let connection = laravel::db::manager()
        .connect(ConnectionConfig::sqlite(options))
        .unwrap();
    let found = connection
        .query("SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?")
        .bind(table)
        .scalar::<i64>()
        .await
        .unwrap();
    connection.close().await;
    found == Some(1)
}
