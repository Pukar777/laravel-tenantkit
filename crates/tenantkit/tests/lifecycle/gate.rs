//! The status gate, over HTTP, `run_active`, a command and a scheduled task.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use laravel::Application;
use laravel::config::database::{ConnectionConfig, Endpoint};
use laravel::container::Inject;
use laravel::db;
use laravel::http::Request;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use tenantkit::tenancy;
use tenantkit::util::BoxFuture;
use tenantkit::{
    Authorization, Authorizer, BootCheckError, ConnectionRegistry, DomainName, SqlTenantRepository,
    TenancyError, TenancyServiceProvider, Tenant, TenantRef, TenantRepository, TenantStatus,
    identify_tenant,
};

use super::common::app::{
    builder_without_provider, file_has_table, provision, ready_but_unmigrated, scope,
    tenant_directory,
};
use super::common::db::{CENTRAL, central_file, migrated, scratch_path, seed_tenant};
use super::common::harness::tenant_migrations;
use super::{Hits, Ran, builder, create, create_503, id, lifecycle, provision_with_project, repo};

async fn hits() -> usize {
    laravel::container::resolve::<Hits>()
        .await
        .unwrap()
        .0
        .load(Ordering::SeqCst)
}

/// Runs `run_active` for `tenant` with a future that only records that it was polled.
async fn try_run(tenant: &str) -> (Result<(), TenancyError>, bool) {
    let polled = AtomicBool::new(false);
    let outcome = tenancy::run_active(&id(tenant), async {
        polled.store(true, Ordering::SeqCst);
    })
    .await;
    (outcome, polled.load(Ordering::SeqCst))
}

#[tokio::test]
async fn suspended_tenant_http_returns_the_configured_status_and_never_runs_the_handler() {
    for (app, expected) in [(create(), 403), (create_503(), 503)] {
        migrated(&app).await;
        app.scope(async || {
            provision("acme", &["shop.example.test"]).await;
            provision("globex", &[]).await;
            lifecycle().await.suspend(&id("acme")).await.unwrap();

            for host in ["acme.app.test", "shop.example.test"] {
                for accept in ["text/html", "application/json"] {
                    let response = app
                        .get(format!("http://{host}/count"))
                        .header("accept", accept)
                        .await;
                    response.assert_status(expected);
                    let body = response.text().to_lowercase();
                    for word in ["acme", "suspended", "example"] {
                        assert!(!body.contains(word), "`{word}` in {body}");
                    }
                }
            }
            assert_eq!(hits().await, 0, "the handler of a suspended tenant ran");
            app.get("http://globex.app.test/count").await.assert_ok();
            assert_eq!(hits().await, 1);
        })
        .await;
    }
}

#[laravel::test(app = create)]
async fn run_active_refuses_a_suspended_tenant_without_running_the_future(app: Application) {
    migrated(&app).await;
    provision("acme", &[]).await;
    lifecycle().await.suspend(&id("acme")).await.unwrap();

    let (outcome, polled) = try_run("acme").await;

    assert!(
        matches!(outcome, Err(TenancyError::TenantSuspended)),
        "{outcome:?}"
    );
    assert!(!polled, "the future of a suspended tenant was polled");
}

#[laravel::test(app = create)]
async fn run_active_refuses_unknown_and_deleted_as_not_found(app: Application) {
    migrated(&app).await;
    seed_tenant("gone", TenantStatus::Deleted, &[]).await;

    for tenant in ["gone", "nobody"] {
        let (outcome, polled) = try_run(tenant).await;

        assert!(
            matches!(outcome, Err(TenancyError::TenantNotFound)),
            "{tenant}: {outcome:?}"
        );
        assert!(!polled, "{tenant}");
    }
}

#[laravel::test(app = create)]
async fn a_tenant_command_refuses_a_suspended_tenant(app: Application) {
    migrated(&app).await;
    ready_but_unmigrated("acme", &[]).await;
    lifecycle().await.suspend(&id("acme")).await.unwrap();

    let result = app.command("tenants:migrate --tenant acme").await;

    result
        .assert_failed()
        .assert_error_output_contains("`suspended`");
    let file = tenant_directory().await.join("acme.sqlite");
    assert!(
        !file_has_table(&file, "projects").await,
        "a suspended tenant was migrated"
    );
}

/// The scheduled task of an application: every tenant through `run_active`, refused ones
/// skipped.
async fn report(tenants: Inject<dyn TenantRepository>, ran: Inject<Ran>) -> laravel::Result<()> {
    for tenant in tenants.all().await? {
        let body = async {
            let id = tenancy::current().map(|tenant| tenant.id.to_string());
            ran.bodies.lock().unwrap().push(id.unwrap_or_default());
        };
        match tenancy::run_active(&tenant, body).await {
            Ok(()) => {}
            Err(
                error @ (TenancyError::TenantSuspended
                | TenancyError::TenantUnavailable { .. }
                | TenancyError::TenantNotFound),
            ) => {
                let line = format!("{}: {error:?}", tenant.id);
                ran.refused.lock().unwrap().push(line);
            }
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

fn create_scheduled() -> Application {
    builder()
        .with_schedule(|schedule, _| {
            schedule.call(report).every_minute();
        })
        .create()
}

#[laravel::test(app = create_scheduled)]
async fn a_scheduled_task_through_run_active_is_refused_for_a_suspended_tenant(app: Application) {
    migrated(&app).await;
    provision("acme", &[]).await;
    provision("sleepy", &[]).await;
    lifecycle().await.suspend(&id("sleepy")).await.unwrap();

    app.command("schedule:run").await.assert_successful();

    let ran = laravel::container::resolve::<Ran>().await.unwrap();
    assert_eq!(*ran.bodies.lock().unwrap(), ["acme"]);
    assert_eq!(*ran.refused.lock().unwrap(), ["sleepy: TenantSuspended"]);
}

#[laravel::test(app = create)]
async fn central_admin_can_read_a_suspended_tenant_explicitly(app: Application) {
    migrated(&app).await;
    provision("acme", &[]).await;
    lifecycle().await.suspend(&id("acme")).await.unwrap();

    let found = tenancy::central(async {
        assert!(matches!(tenancy::current(), Err(TenancyError::NoTenant)));
        repo().find(&id("acme")).await
    })
    .await
    .unwrap()
    .unwrap()
    .expect("central code sees a suspended tenant");

    assert_eq!(found.status, TenantStatus::Suspended);
}

#[laravel::test(app = create)]
async fn activate_restores_access(app: Application) {
    migrated(&app).await;
    provision_with_project("acme", &[]).await;
    let lifecycle = lifecycle().await;
    lifecycle.suspend(&id("acme")).await.unwrap();
    app.get("http://acme.app.test/projects")
        .await
        .assert_status(403);

    lifecycle.activate(&id("acme")).await.unwrap();

    let response = app.get("http://acme.app.test/projects").await;
    response.assert_ok();
    assert_eq!(response.text(), "tenant:acme:alpha");
    assert!(try_run("acme").await.1);
}

#[tokio::test]
async fn an_unsupported_suspended_status_stops_boot() {
    for value in ["404", "500", "0"] {
        let app = builder()
            .with_env("TENANCY_SUSPENDED_STATUS", value)
            .create();

        let error = app.boot().await.expect_err("the application must not boot");

        let boot = match error.downcast_ref::<TenancyError>() {
            Some(TenancyError::Boot(boot)) => boot.clone(),
            _ => panic!("{value}: not a boot check error: {error:#}"),
        };
        assert_eq!(boot, BootCheckError::SuspendedStatusInvalid, "{value}");
    }
}

#[laravel::test(app = create)]
async fn run_active_refuses_switching_from_one_tenant_to_another(app: Application) {
    migrated(&app).await;
    let acme = Arc::new(provision("acme", &[]).await);
    provision("globex", &[]).await;

    tenancy::run(acme, async {
        let (outcome, polled) = try_run("globex").await;
        assert!(
            matches!(outcome, Err(TenancyError::Unsupported(_))),
            "{outcome:?}"
        );
        assert!(!polled);
        // Switching on purpose goes through the central scope.
        let switched = tenancy::central(tenancy::run_active(&id("globex"), async { scope() }))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(switched, "tenant:globex");
    })
    .await
    .unwrap();
}

#[laravel::test(app = create)]
async fn run_active_ignores_the_callers_stale_status(app: Application) {
    migrated(&app).await;
    let ready = provision("acme", &[]).await;
    assert_eq!(ready.status, TenantStatus::Ready);
    let reference = TenantRef::from(&ready);
    let lifecycle = lifecycle().await;
    lifecycle.suspend(&id("acme")).await.unwrap();
    let suspended = repo().find(&id("acme")).await.unwrap().unwrap();

    let stale_ready = tenancy::run_active(&ready, async {}).await;
    let by_reference = tenancy::run_active(&reference, async {}).await;
    lifecycle.activate(&id("acme")).await.unwrap();
    let stale_suspended = tenancy::run_active(&suspended, async { scope() }).await;

    for outcome in [stale_ready, by_reference] {
        assert!(
            matches!(outcome, Err(TenancyError::TenantSuspended)),
            "{outcome:?}"
        );
    }
    assert_eq!(stale_suspended.unwrap(), "tenant:acme");
}

#[laravel::test(app = create)]
async fn run_active_gates_again_inside_the_same_tenants_scope(app: Application) {
    migrated(&app).await;
    let acme = Arc::new(provision("acme", &[]).await);
    let lifecycle = lifecycle().await;

    tenancy::run(acme, async {
        assert!(try_run("acme").await.1, "the same tenant is allowed");
        lifecycle.suspend(&id("acme")).await.unwrap();

        let (outcome, polled) = try_run("acme").await;

        assert!(
            matches!(outcome, Err(TenancyError::TenantSuspended)),
            "{outcome:?}"
        );
        assert!(!polled);
    })
    .await
    .unwrap();
}

#[laravel::test(app = create)]
async fn suspend_forgets_the_pool(app: Application) {
    migrated(&app).await;
    provision_with_project("acme", &[]).await;
    let registry = laravel::container::resolve::<ConnectionRegistry>()
        .await
        .unwrap();
    assert!(registry.contains(&id("acme")));

    lifecycle().await.suspend(&id("acme")).await.unwrap();

    assert!(!registry.contains(&id("acme")), "the pool stayed");
    assert!(laravel::db::connection("tenant:acme").is_err());
}

/// Allows only a request that says it is a member.
struct Members;

impl Authorizer for Members {
    fn authorize<'a>(
        &'a self,
        request: &'a mut Request,
        _tenant: &'a Tenant,
    ) -> BoxFuture<'a, Result<Authorization, TenancyError>> {
        let member = request.headers().contains_key("x-member");
        Box::pin(async move {
            Ok(match member {
                true => Authorization::Allow,
                false => Authorization::Deny,
            })
        })
    }
}

/// Host and header identification, both behind [`Members`], with `status` configured.
fn gated(status: &str) -> Application {
    builder_without_provider()
        .with_env("APP_DEBUG", "false")
        .with_env("TENANCY_SUSPENDED_STATUS", status)
        .with_providers(|providers| {
            providers.add(
                TenancyServiceProvider::new(tenant_migrations())
                    .header_resolver("x-tenant", 10)
                    .authorizer(Arc::new(Members))
                    .authorize_trusted_resolutions(),
            );
        })
        .with_routing(|routing, _| {
            routing.web(|route| {
                route.middleware(identify_tenant).group(|route| {
                    route.get("/gated", || async { scope() });
                });
            });
        })
        .create()
}

/// `GET /gated` for `tenant`, by its host and by the header.
async fn ask(app: &Application, tenant: &str, member: bool, accept: &str) -> [TestResponse; 2] {
    let by_host = app
        .get(format!("http://{tenant}.app.test/gated"))
        .header("accept", accept);
    let by_header = app
        .get("http://api.example.test/gated")
        .header("x-tenant", tenant)
        .header("accept", accept);
    match member {
        true => [
            by_host.header("x-member", "yes").await,
            by_header.header("x-member", "yes").await,
        ],
        false => [by_host.await, by_header.await],
    }
}

#[tokio::test]
async fn a_non_member_gets_the_same_answer_for_a_suspended_and_a_ready_tenant() {
    for (configured, member_status) in [("403", 403), ("503", 503)] {
        let app = gated(configured);
        migrated(&app).await;
        app.scope(async || {
            seed_tenant("awake", TenantStatus::Ready, &[]).await;
            seed_tenant("asleep", TenantStatus::Suspended, &[]).await;

            for accept in ["text/html", "application/json"] {
                let ready = ask(&app, "awake", false, accept).await;
                let suspended = ask(&app, "asleep", false, accept).await;
                for (ready, suspended) in ready.iter().zip(&suspended) {
                    ready.assert_status(403);
                    assert_eq!(suspended.status(), ready.status(), "{configured} {accept}");
                    assert_eq!(suspended.text(), ready.text(), "{configured} {accept}");
                }
            }
            // The control: the setting is in force, and only a member sees it.
            for response in ask(&app, "asleep", true, "application/json").await {
                response.assert_status(member_status);
            }
        })
        .await;
    }
}

#[laravel::test(app = create_503)]
async fn run_active_answers_the_configured_status_of_a_suspended_tenant(app: Application) {
    migrated(&app).await;
    seed_tenant("acme", TenantStatus::Suspended, &[]).await;

    let (outcome, polled) = try_run("acme").await;

    assert!(
        matches!(
            outcome,
            Err(TenancyError::TenantUnavailable {
                status: TenantStatus::Suspended
            })
        ),
        "{outcome:?}"
    );
    assert!(!polled);
}

/// A connection over the central database whose reads go to a copy of it, taken now.
async fn replicated_as_of_now(name: &str) {
    let replica = scratch_path("replica", "sqlite");
    db::connection(CENTRAL)
        .unwrap()
        .query(db::AssertSqlSafe(format!(
            "VACUUM INTO '{}'",
            replica.display()
        )))
        .statement()
        .await
        .unwrap();
    let primary = format!("sqlite://{}?mode=rwc", central_file().display());
    let mut config = ConnectionConfig::new(primary);
    config.read = Some(Endpoint::new(format!("sqlite://{}", replica.display())));
    db::manager().add_connection(name, config);
}

/// A lagging replica still says `ready` after a suspension: the lookups that decide access must
/// not ask it.
#[laravel::test(app = create)]
async fn a_stale_replica_cannot_serve_a_suspended_tenant(app: Application) {
    migrated(&app).await;
    seed_tenant("acme", TenantStatus::Ready, &["shop.example.test"]).await;
    replicated_as_of_now("replicated").await;
    lifecycle().await.suspend(&id("acme")).await.unwrap();
    let stale = db::connection("replicated")
        .unwrap()
        .query("SELECT status FROM tenants WHERE id = 'acme'")
        .scalar::<String>()
        .await
        .unwrap();
    assert_eq!(stale.as_deref(), Some("ready"), "reads go to the replica");

    let repository = SqlTenantRepository::new("replicated");
    let by_id = repository.find(&id("acme")).await.unwrap().unwrap();
    let domain = DomainName::parse("shop.example.test").unwrap();
    let by_domain = repository.find_by_domain(&domain).await.unwrap().unwrap();

    assert_eq!(by_id.status, TenantStatus::Suspended, "find");
    assert_eq!(by_domain.status, TenantStatus::Suspended, "find_by_domain");
}
