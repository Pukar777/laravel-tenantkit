//! SEC-10: suspended tenants cannot access protected resources, over HTTP, by a scheduled
//! task, by a tenant command or through `tenancy::run_active`; central code can still read
//! them. Also the lifecycle transitions, the events and delete (INV-2).
//!
//! Queued jobs are covered through `run_active`: a job calls it in its handler.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;
#[path = "lifecycle/delete.rs"]
mod delete;
#[path = "lifecycle/gate.rs"]
mod gate;
#[path = "lifecycle/live_runs.rs"]
mod live_runs;
#[cfg(feature = "postgres")]
#[path = "lifecycle/postgres.rs"]
mod postgres;
#[path = "lifecycle/races.rs"]
mod races;
#[path = "lifecycle/transitions.rs"]
mod transitions;
#[path = "lifecycle/wrapped.rs"]
mod wrapped;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use laravel::Application;
use laravel::container::{Inject, Registrar};
use laravel::db;
use laravel::foundation::{ApplicationBuilder, ServiceProvider};
use tenantkit::tenancy;
use tenantkit::{Lifecycle, SqlTenantRepository, TenantId, TenantRepository, TenantStatus};
use tokio::sync::Notify;

use common::app::provision;
use common::db::CENTRAL;

/// Handler runs of `/count`.
#[derive(Default)]
struct Hits(AtomicUsize);

/// Lets a test stop the handler of `/hold` half way.
#[derive(Default)]
struct Hold {
    entered: Notify,
    release: Notify,
}

/// What a scheduled task did: the tenants whose body ran, and the refusals it got.
#[derive(Default)]
struct Ran {
    bodies: Mutex<Vec<String>>,
    refused: Mutex<Vec<String>>,
}

/// The routes and services of the application under test, next to the tenancy provider.
struct Extras;

impl ServiceProvider for Extras {
    fn register(&self, app: &mut Registrar) {
        app.singleton(|_| async { Ok(Hits::default()) });
        app.singleton(|_| async { Ok(Hold::default()) });
        app.singleton(|_| async { Ok(Ran::default()) });
        app.routing().web(|route| {
            route.get("/count", count);
            route.get("/hold", hold);
        });
    }
}

async fn count(hits: Inject<Hits>) -> String {
    hits.0.fetch_add(1, Ordering::SeqCst);
    common::app::scope()
}

/// How many projects the default connection holds.
async fn count_projects() -> laravel::Result<i64> {
    let found = db::query!("SELECT COUNT(*) FROM projects")
        .scalar::<i64>()
        .await?;
    Ok(found.unwrap_or(0))
}

/// Waits inside the tenant's scope, then reads the database twice: on the pool the request
/// started on, and on one that a fresh `run` of the same tenant registers.
async fn hold(hold: Inject<Hold>) -> laravel::Result<String> {
    let tenant = tenancy::current()?;
    hold.entered.notify_one();
    hold.release.notified().await;
    let kept = count_projects().await.is_ok();
    let again = tenancy::run(tenant, count_projects()).await?.is_ok();
    Ok(format!("{kept}:{again}"))
}

fn builder() -> ApplicationBuilder {
    common::app::builder()
        .with_env("APP_DEBUG", "false")
        .with_providers(|providers| {
            providers.add(Extras);
        })
}

fn create() -> Application {
    builder().create()
}

fn create_503() -> Application {
    builder()
        .with_env("TENANCY_SUSPENDED_STATUS", "503")
        .create()
}

fn create_destructive() -> Application {
    builder()
        .with_env("TENANCY_ALLOW_DESTRUCTIVE", "true")
        .create()
}

fn id(value: &str) -> TenantId {
    TenantId::parse(value).unwrap()
}

fn repo() -> SqlTenantRepository {
    SqlTenantRepository::new(CENTRAL)
}

async fn lifecycle() -> Arc<Lifecycle> {
    laravel::container::resolve::<Lifecycle>()
        .await
        .unwrap()
        .into()
}

async fn status_of(tenant: &str) -> Option<TenantStatus> {
    repo()
        .find(&id(tenant))
        .await
        .unwrap()
        .map(|found| found.status)
}

/// Provisions `tenant` with one project called `alpha` in its own database.
async fn provision_with_project(tenant: &str, domains: &[&str]) {
    let created = provision(tenant, domains).await;
    tenancy::run(Arc::new(created), async {
        db::query!("INSERT INTO projects (name) VALUES ('alpha')")
            .insert()
            .await
    })
    .await
    .unwrap()
    .unwrap();
}
