//! Delete with drop against a real PostgreSQL server. Ignored by default: see
//! `tests/provisioning/postgres.rs` for `TENANTKIT_TEST_PG_URL`.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use laravel::Application;
use laravel::config::database::ConnectionConfig;
use laravel::db::{self, Connection};
use tenantkit::{
    CreateTenant, DeleteConfirmation, Lifecycle, PostgresProvisioner, Provisioning,
    TemplateTargets, TenancyConfig,
};

use super::common::db::{CENTRAL, create, migrated};
use super::common::harness::{Harness, tenant_migrations};
use super::{id, status_of};

fn connect(url: &str) -> Connection {
    db::manager().connect(ConnectionConfig::new(url)).unwrap()
}

async fn databases(url: &str, tenant: &str) -> usize {
    let connection = connect(url);
    let sql = format!("SELECT datname::text FROM pg_database WHERE datname = 'tenant_{tenant}'");
    let rows = connection
        .query(db::AssertSqlSafe(sql))
        .select_as::<(String,)>()
        .await
        .unwrap();
    connection.close().await;
    rows.len()
}

/// A central SQLite registry whose tenants live on the server at `url`.
fn postgres(url: &str) -> (Harness, Arc<Provisioning>) {
    let targets = TemplateTargets::new(
        &connect(url),
        &TenancyConfig::default(),
        Path::new("unused"),
        Path::new(env!("CARGO_MANIFEST_DIR")),
    )
    .unwrap();
    let harness = Harness::with_resolver(4, Arc::new(targets));
    let provisioning = Provisioning::new(
        harness.repo(),
        Arc::new(PostgresProvisioner::new(connect(url)).unwrap()),
        harness.migrator(tenant_migrations(), Duration::from_secs(5)),
        harness.registry.clone(),
        true,
    );
    (harness, Arc::new(provisioning))
}

#[laravel::test(app = create)]
#[ignore = "needs a PostgreSQL server: TENANTKIT_TEST_PG_URL"]
async fn a_drop_ends_open_sessions_on_postgres(app: Application) {
    migrated(&app).await;
    let url = std::env::var("TENANTKIT_TEST_PG_URL").expect("set TENANTKIT_TEST_PG_URL");
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .subsec_nanos();
    let tenant = format!("drop_{}_{nanos}", std::process::id());
    let (harness, provisioning) = postgres(&url);
    let created = provisioning
        .create(CreateTenant {
            id: id(&tenant),
            domains: vec![],
            data: serde_json::json!({}),
        })
        .await
        .unwrap();
    let lifecycle = Lifecycle::new(provisioning.clone(), CENTRAL);
    // A session outside every pool tenantkit knows, held open on the tenant's database.
    let mut tenant_url = url::Url::parse(&url).unwrap();
    tenant_url.set_path(&format!("tenant_{tenant}"));
    let outsider = connect(tenant_url.as_str());
    let in_scope = harness.tenancy.run(Arc::new(created), async {
        db::transaction(async |tx| {
            tx.query("SELECT 1").statement().await?;
            outsider.query("SELECT 1").statement().await?;

            let confirm = DeleteConfirmation::for_tenant(&id(&tenant)).drop_database();
            lifecycle.delete(&id(&tenant), confirm).await?;

            let after = tx.query("SELECT 1").statement().await;
            assert!(after.is_err(), "the open transaction outlived the drop");
            Ok(())
        })
        .await
    });

    let outcome = in_scope.await.unwrap();

    // The transaction's session is gone, so its commit fails.
    assert!(outcome.is_err(), "{outcome:?}");
    assert!(outsider.query("SELECT 1").statement().await.is_err());
    assert_eq!(databases(&url, &tenant).await, 0);
    assert_eq!(
        status_of(&tenant).await,
        Some(tenantkit::TenantStatus::Deleted)
    );
}
