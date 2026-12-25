//! Integration tests of `tenants:create`, `tenants:list` and `tenants:migrate`, run through
//! `app.command(..)` on an application with the real provider: their output, their exit status
//! and what they leave in the central registry and in the tenant files.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use laravel::Application;
use laravel::testing::prelude::*;
use tenantkit::{SqlTenantRepository, TenantId, TenantRepository, TenantStatus};

use common::app::{builder, create, file_has_table, ready_but_unmigrated, tenant_directory};
use common::db::{CENTRAL, migrated, seed_tenant};

fn repo() -> SqlTenantRepository {
    SqlTenantRepository::new(CENTRAL)
}

async fn status_of(id: &str) -> Option<TenantStatus> {
    repo()
        .find(&TenantId::parse(id).unwrap())
        .await
        .unwrap()
        .map(|tenant| tenant.status)
}

async fn tenant_count() -> usize {
    repo().all().await.unwrap().len()
}

/// Every stream of a finished command, to search for text that must not appear.
fn everything(result: &laravel::testing::TestCommandResult) -> String {
    format!("{}\n{}", result.output(), result.error_output())
}

/// The text a command may never print: the central connection URL and its file.
fn assert_no_connection_detail(text: &str) {
    for forbidden in [
        "sqlite://",
        "mode=rwc",
        "central-",
        "password",
        "DATABASE_URL",
    ] {
        assert!(!text.contains(forbidden), "`{forbidden}` in `{text}`");
    }
}

#[laravel::test(app = create)]
async fn tenants_create_provisions_a_tenant_and_prints_success(app: Application) {
    migrated(&app).await;

    let result = app
        .command("tenants:create acme --domain shop.example.test --domain acme.example.test")
        .await;

    result
        .assert_successful()
        .assert_error_output_contains("acme");
    assert_eq!(status_of("acme").await, Some(TenantStatus::Ready));
    let domains = repo()
        .domains_of(&TenantId::parse("acme").unwrap())
        .await
        .unwrap();
    let domains: Vec<&str> = domains.iter().map(|d| d.as_str()).collect();
    assert_eq!(domains, ["acme.example.test", "shop.example.test"]);
    let file = tenant_directory().await.join("acme.sqlite");
    assert!(
        file_has_table(&file, "projects").await,
        "the tenant migrations ran"
    );
    // The tenant is served on its custom domain.
    let response = app.get("http://shop.example.test/whoami").await;
    assert_eq!(response.text(), "tenant:acme");
}

#[laravel::test(app = create)]
async fn tenants_create_requires_a_domain(app: Application) {
    migrated(&app).await;

    let result = app.command("tenants:create acme").await;

    result
        .assert_failed()
        .assert_error_output_contains("--domain");
    assert_eq!(tenant_count().await, 0);
}

#[laravel::test(app = create)]
async fn tenants_create_rejects_an_invalid_id(app: Application) {
    migrated(&app).await;

    for id in ["Acme", "a", "a-b", "1abc"] {
        let result = app
            .command(&format!("tenants:create {id} --domain x.example.test"))
            .await;

        result.assert_failed();
        assert!(
            everything(&result).contains("invalid tenant id"),
            "{id}: {}",
            everything(&result)
        );
    }
    assert_eq!(tenant_count().await, 0);
    assert!(
        std::fs::read_dir(tenant_directory().await)
            .unwrap()
            .next()
            .is_none(),
        "a rejected id created a file"
    );
}

#[laravel::test(app = create)]
async fn tenants_create_rejects_an_invalid_domain(app: Application) {
    migrated(&app).await;

    let result = app
        .command_args(["tenants:create", "acme", "--domain", "not a host"])
        .await;

    result.assert_failed();
    assert!(
        everything(&result).contains("invalid domain name"),
        "{}",
        everything(&result)
    );
    assert_eq!(tenant_count().await, 0);
}

#[laravel::test(app = create)]
async fn tenants_create_twice_reports_already_exists_and_fails(app: Application) {
    migrated(&app).await;
    app.command("tenants:create acme --domain a.example.test")
        .await
        .assert_successful();

    let result = app
        .command("tenants:create acme --domain b.example.test")
        .await;

    result
        .assert_failed()
        .assert_error_output_contains("already exists");
    assert_eq!(status_of("acme").await, Some(TenantStatus::Ready));
    assert_eq!(tenant_count().await, 1);
    assert_no_connection_detail(&everything(&result));
}

#[laravel::test(app = create)]
async fn tenants_create_on_a_stuck_provisioning_tenant_points_to_the_recovery_guide(
    app: Application,
) {
    migrated(&app).await;
    seed_tenant("acme", TenantStatus::Provisioning, &["a.example.test"]).await;

    let result = app
        .command("tenants:create acme --domain a.example.test")
        .await;

    result
        .assert_failed()
        .assert_error_output_contains("conflicting concurrent change")
        .assert_error_output_contains("limits-and-operations.md")
        .assert_error_output_contains("Provisioning");
    assert_eq!(status_of("acme").await, Some(TenantStatus::Provisioning));
    assert_no_connection_detail(&everything(&result));
}

#[laravel::test(app = create)]
async fn tenants_create_rejects_a_taken_domain(app: Application) {
    migrated(&app).await;
    app.command("tenants:create acme --domain shop.example.test")
        .await
        .assert_successful();

    let result = app
        .command("tenants:create beta --domain shop.example.test")
        .await;

    result
        .assert_failed()
        .assert_error_output_contains("domain is already in use");
    assert_eq!(
        status_of("beta").await,
        None,
        "the tenant was created anyway"
    );
    assert!(!tenant_directory().await.join("beta.sqlite").exists());
    assert_no_connection_detail(&everything(&result));
}

#[laravel::test(app = create)]
async fn tenants_create_warns_about_an_underscore_in_the_id(app: Application) {
    migrated(&app).await;

    let result = app
        .command("tenants:create my_corp --domain corp.example.test")
        .await;

    result
        .assert_successful()
        .assert_error_output_contains("underscore");
    assert_eq!(status_of("my_corp").await, Some(TenantStatus::Ready));

    let plain = app
        .command("tenants:create corp --domain corp2.example.test")
        .await;
    plain.assert_successful();
    assert!(!everything(&plain).contains("underscore"));
}

#[laravel::test(app = create)]
async fn tenants_list_prints_a_table_with_status_and_domains(app: Application) {
    migrated(&app).await;
    app.command("tenants:create acme --domain shop.example.test --domain acme.example.test")
        .await
        .assert_successful();
    seed_tenant("beta", TenantStatus::Failed, &["beta.example.test"]).await;

    let result = app.command("tenants:list").await;

    result.assert_successful();
    let out = result.output();
    for header in ["ID", "STATUS", "STRATEGY", "DOMAINS", "CREATED"] {
        assert!(out.contains(header), "no `{header}` in {out}");
    }
    let acme = out.lines().find(|line| line.contains("acme")).unwrap();
    assert!(
        acme.contains("ready") && acme.contains("database"),
        "{acme}"
    );
    assert!(
        acme.contains("acme.example.test") && acme.contains("shop.example.test"),
        "{acme}"
    );
    let beta = out.lines().find(|line| line.contains("beta")).unwrap();
    assert!(
        beta.contains("failed") && beta.contains("beta.example.test"),
        "{beta}"
    );
    assert_no_connection_detail(&everything(&result));
}

#[laravel::test(app = create)]
async fn tenants_list_with_no_tenants_says_so(app: Application) {
    migrated(&app).await;

    let result = app.command("tenants:list").await;

    result
        .assert_successful()
        .assert_output_contains("No tenants.");
}

#[laravel::test(app = create)]
async fn tenants_migrate_runs_all_ready_tenants(app: Application) {
    migrated(&app).await;
    ready_but_unmigrated("acme", &[]).await;
    ready_but_unmigrated("beta", &[]).await;
    let dir = tenant_directory().await;
    assert!(!file_has_table(&dir.join("acme.sqlite"), "projects").await);

    let result = app.command("tenants:migrate").await;

    result.assert_successful();
    let text = everything(&result);
    assert!(text.contains("acme") && text.contains("beta"), "{text}");
    assert!(text.contains("2 tenants"), "a summary is printed: {text}");
    for id in ["acme", "beta"] {
        assert!(
            file_has_table(&dir.join(format!("{id}.sqlite")), "projects").await,
            "{id}"
        );
    }

    // Running again is a no-op that still succeeds.
    app.command("tenants:migrate").await.assert_successful();
}

#[laravel::test(app = create)]
async fn tenants_migrate_one_tenant_by_id(app: Application) {
    migrated(&app).await;
    ready_but_unmigrated("acme", &[]).await;
    ready_but_unmigrated("beta", &[]).await;
    let dir = tenant_directory().await;

    let result = app.command("tenants:migrate --tenant beta").await;

    result.assert_successful();
    assert!(file_has_table(&dir.join("beta.sqlite"), "projects").await);
    assert!(
        !file_has_table(&dir.join("acme.sqlite"), "projects").await,
        "another tenant was migrated"
    );
}

#[laravel::test(app = create)]
async fn tenants_migrate_unknown_tenant_fails(app: Application) {
    migrated(&app).await;

    let result = app.command("tenants:migrate --tenant nobody").await;

    result.assert_failed();
    assert!(
        everything(&result).contains("nobody"),
        "{}",
        everything(&result)
    );
    assert_no_connection_detail(&everything(&result));
}

#[laravel::test(app = create)]
async fn tenants_migrate_rejects_an_invalid_tenant_id(app: Application) {
    migrated(&app).await;

    app.command("tenants:migrate --tenant Bad-Id")
        .await
        .assert_failed();
}

#[laravel::test(app = create)]
async fn tenants_migrate_skips_non_ready_tenants_when_running_all(app: Application) {
    migrated(&app).await;
    ready_but_unmigrated("acme", &[]).await;
    seed_tenant("broken", TenantStatus::Failed, &[]).await;
    seed_tenant("paused", TenantStatus::Suspended, &[]).await;
    let dir = tenant_directory().await;
    // A failed tenant has no usable file; a file would show it was touched.
    assert!(!dir.join("broken.sqlite").exists());

    let result = app.command("tenants:migrate").await;

    result.assert_successful();
    assert!(file_has_table(&dir.join("acme.sqlite"), "projects").await);
    assert!(
        !dir.join("broken.sqlite").exists(),
        "a failed tenant was touched"
    );
    assert!(
        !dir.join("paused.sqlite").exists(),
        "a suspended tenant was touched"
    );
    assert_eq!(status_of("broken").await, Some(TenantStatus::Failed));
}

#[laravel::test(app = create)]
async fn tenants_migrate_named_non_ready_tenant_fails(app: Application) {
    migrated(&app).await;
    seed_tenant("paused", TenantStatus::Suspended, &[]).await;
    seed_tenant("broken", TenantStatus::Failed, &[]).await;

    for id in ["paused", "broken"] {
        let result = app.command(&format!("tenants:migrate --tenant {id}")).await;

        result.assert_failed();
        let text = everything(&result);
        assert!(text.contains(id) && text.contains("not ready"), "{text}");
    }
    assert!(!tenant_directory().await.join("paused.sqlite").exists());
}

#[laravel::test(app = create)]
async fn tenants_migrate_stops_at_the_first_failure(app: Application) {
    migrated(&app).await;
    // Both are ready; `acme` sorts first and has lost its file (no pool holds it open).
    ready_but_unmigrated("acme", &[]).await;
    ready_but_unmigrated("beta", &[]).await;
    let dir = tenant_directory().await;
    std::fs::remove_file(dir.join("acme.sqlite")).unwrap();

    let result = app.command("tenants:migrate").await;

    result.assert_failed();
    let text = everything(&result);
    assert!(text.contains("acme"), "{text}");
    assert!(
        !text.contains("beta"),
        "the run went on after the failure: {text}"
    );
    assert!(
        !file_has_table(&dir.join("beta.sqlite"), "projects").await,
        "the run migrated a tenant after the failure"
    );
    assert_no_connection_detail(&text);
}

#[laravel::test(app = create)]
async fn tenants_migrate_with_no_ready_tenants_exits_zero(app: Application) {
    migrated(&app).await;
    seed_tenant("paused", TenantStatus::Suspended, &[]).await;

    app.command("tenants:migrate")
        .await
        .assert_successful()
        .assert_output_contains("No ready tenants.");
}

#[laravel::test(app = create)]
async fn no_command_output_contains_a_connection_url(app: Application) {
    migrated(&app).await;
    ready_but_unmigrated("acme", &["shop.example.test"]).await;
    ready_but_unmigrated("beta", &[]).await;
    seed_tenant("paused", TenantStatus::Suspended, &[]).await;
    std::fs::remove_file(tenant_directory().await.join("acme.sqlite")).unwrap();

    let failures = [
        "tenants:create Bad --domain x.example.test",
        "tenants:create acme --domain z.example.test",
        "tenants:create gamma --domain shop.example.test",
        "tenants:create gamma",
        "tenants:migrate --tenant nobody",
        "tenants:migrate --tenant paused",
        "tenants:migrate",
    ];
    for line in failures {
        let result = app.command(line).await;
        result.assert_failed();
        assert_no_connection_detail(&everything(&result));
    }
    assert_no_connection_detail(&everything(&app.command("tenants:list").await));
}

/// A `failed` tenant whose database name is taken by a file without a marker.
async fn failed_with_an_orphan_file(id: &str) {
    seed_tenant(id, TenantStatus::Failed, &[]).await;
    let file = tenant_directory().await.join(format!("{id}.sqlite"));
    std::fs::File::create(file).unwrap();
}

#[laravel::test(app = create)]
async fn tenants_provision_resumes_a_failed_tenant(app: Application) {
    migrated(&app).await;
    seed_tenant("acme", TenantStatus::Failed, &["a.example.test"]).await;

    app.command("tenants:provision acme")
        .await
        .assert_successful()
        .assert_error_output_contains("Tenant `acme` is ready.");

    assert_eq!(status_of("acme").await, Some(TenantStatus::Ready));
    let file = tenant_directory().await.join("acme.sqlite");
    assert!(file_has_table(&file, "projects").await);
    let again = app.command("tenants:provision acme").await;
    again.assert_successful();
    assert!(
        everything(&again).contains("already ready"),
        "{}",
        everything(&again)
    );
    app.command("tenants:provision nobody")
        .await
        .assert_failed()
        .assert_error_output_contains("not found");
    app.command("tenants:provision").await.assert_failed();
    app.command("tenants:provision acme --retry-failed")
        .await
        .assert_failed();
}

#[laravel::test(app = create)]
async fn tenants_provision_retry_failed_resumes_all_failed(app: Application) {
    migrated(&app).await;
    app.command("tenants:provision --retry-failed")
        .await
        .assert_successful()
        .assert_output_contains("No failed tenants.");
    seed_tenant("acme", TenantStatus::Failed, &[]).await;
    seed_tenant("beta", TenantStatus::Failed, &[]).await;
    seed_tenant("busy", TenantStatus::Provisioning, &[]).await;
    seed_tenant("idle", TenantStatus::Pending, &[]).await;

    let result = app.command("tenants:provision --retry-failed").await;

    result.assert_successful();
    let text = everything(&result);
    assert!(text.contains("acme") && text.contains("beta"), "{text}");
    assert!(!text.contains("busy") && !text.contains("idle"), "{text}");
    for (id, status) in [
        ("acme", TenantStatus::Ready),
        ("beta", TenantStatus::Ready),
        ("busy", TenantStatus::Provisioning),
        ("idle", TenantStatus::Pending),
    ] {
        assert_eq!(status_of(id).await, Some(status), "{id}");
    }
}

#[laravel::test(app = create)]
async fn tenants_provision_retry_failed_reports_a_failure_and_continues(app: Application) {
    migrated(&app).await;
    // `acme` sorts first and fails.
    failed_with_an_orphan_file("acme").await;
    seed_tenant("beta", TenantStatus::Failed, &[]).await;

    let result = app.command("tenants:provision --retry-failed").await;

    result
        .assert_failed()
        .assert_error_output_contains("Tenant `acme`")
        .assert_error_output_contains("marker");
    assert_eq!(status_of("acme").await, Some(TenantStatus::Failed));
    assert_eq!(status_of("beta").await, Some(TenantStatus::Ready));
    assert_no_connection_detail(&everything(&result));

    // One tenant by id reports the same refusal in one line.
    app.command("tenants:provision acme")
        .await
        .assert_failed()
        .assert_error_output_contains("limits-and-operations.md");
}

#[laravel::test(app = create)]
async fn tenants_provision_refuses_a_provisioning_tenant_without_force(app: Application) {
    migrated(&app).await;
    seed_tenant("acme", TenantStatus::Provisioning, &[]).await;

    let refused = app.command("tenants:provision acme").await;

    refused
        .assert_failed()
        .assert_error_output_contains("may still be active")
        .assert_error_output_contains("--force");
    assert_eq!(status_of("acme").await, Some(TenantStatus::Provisioning));
    assert!(!tenant_directory().await.join("acme.sqlite").exists());

    app.command("tenants:provision acme --force")
        .await
        .assert_successful()
        .assert_error_output_contains("superseded");
    assert_eq!(status_of("acme").await, Some(TenantStatus::Ready));
    app.command("tenants:provision --retry-failed --force")
        .await
        .assert_failed();
}

fn create_destructive() -> Application {
    builder()
        .with_env("TENANCY_ALLOW_DESTRUCTIVE", "true")
        .create()
}

#[laravel::test(app = create_destructive)]
async fn tenants_suspend_activate_and_delete_report_and_exit(app: Application) {
    migrated(&app).await;
    for id in ["acme", "beta"] {
        app.command(&format!("tenants:create {id} --domain {id}.example.test"))
            .await
            .assert_successful();
    }
    let dir = tenant_directory().await;

    let suspended = app.command("tenants:suspend acme").await;
    suspended.assert_successful();
    assert!(everything(&suspended).contains("Tenant `acme` is suspended."));
    assert_eq!(status_of("acme").await, Some(TenantStatus::Suspended));
    app.command("tenants:suspend acme")
        .await
        .assert_failed()
        .assert_error_output_contains("the tenant is `suspended`; it cannot become `suspended`");

    let activated = app.command("tenants:activate acme").await;
    activated.assert_successful();
    let text = everything(&activated);
    assert!(text.contains("Tenant `acme` is ready."), "{text}");
    assert!(text.contains("tenants:migrate --tenant acme"), "{text}");
    app.command("tenants:activate acme")
        .await
        .assert_failed()
        .assert_error_output_contains("the tenant is `ready`; it cannot become `ready`");
    an_unknown_tenant_is_not_found(&app).await;

    let kept = app.command("tenants:delete acme --confirm=acme").await;
    kept.assert_successful();
    assert!(everything(&kept).contains("Tenant `acme` is deleted. Its database was kept."));
    assert!(dir.join("acme.sqlite").is_file());
    app.command("tenants:delete acme --confirm=acme")
        .await
        .assert_failed()
        .assert_error_output_contains("cannot become `deleted`");
    let dropped = app
        .command("tenants:delete acme --confirm=acme --drop-database")
        .await;
    dropped.assert_successful();
    assert!(everything(&dropped).contains("Tenant `acme` is deleted and its database is removed."));
    assert!(!dir.join("acme.sqlite").exists());
    assert_eq!(status_of("acme").await, Some(TenantStatus::Deleted));

    a_failed_drop_prints_how_to_retry(&app, &dir).await;
}

async fn an_unknown_tenant_is_not_found(app: &Application) {
    for line in ["tenants:suspend nobody", "tenants:activate nobody"] {
        app.command(line)
            .await
            .assert_failed()
            .assert_error_output_contains("not found");
    }
}

/// A tenant directory that cannot be written makes the drop fail after the status is
/// `deleted`. Only a process that file permissions bind can show this.
#[cfg(unix)]
async fn a_failed_drop_prints_how_to_retry(app: &Application, dir: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt;
    let set = |mode| std::fs::set_permissions(dir, std::fs::Permissions::from_mode(mode)).unwrap();
    set(0o500);
    if std::fs::File::create(dir.join("probe")).is_ok() {
        set(0o700);
        return;
    }

    let failed = app
        .command("tenants:delete beta --confirm=beta --drop-database")
        .await;

    set(0o700);
    failed.assert_failed().assert_error_output_contains(
        "Tenant `beta` is deleted, and this run did not drop its database; \
         running tenants:delete beta --confirm=beta --drop-database again is safe",
    );
    assert_no_connection_detail(&everything(&failed));
    assert_eq!(status_of("beta").await, Some(TenantStatus::Deleted));
    assert!(dir.join("beta.sqlite").is_file());
    app.command("tenants:delete beta --confirm=beta --drop-database")
        .await
        .assert_successful();
    assert!(!dir.join("beta.sqlite").exists());
}

#[cfg(not(unix))]
async fn a_failed_drop_prints_how_to_retry(_app: &Application, _dir: &std::path::Path) {}

#[laravel::test(app = create)]
async fn tenants_migrate_skips_a_suspended_tenant_and_migrates_the_rest(app: Application) {
    migrated(&app).await;
    for id in ["acme", "paused", "zeta"] {
        ready_but_unmigrated(id, &[]).await;
    }
    app.command("tenants:suspend paused")
        .await
        .assert_successful();

    let result = app.command("tenants:migrate").await;

    result.assert_successful();
    let text = everything(&result);
    assert!(text.contains("paused: skipped (suspended)"), "{text}");
    assert!(text.contains("Migrated 2 tenants"), "{text}");
    let dir = tenant_directory().await;
    for id in ["acme", "zeta"] {
        assert!(file_has_table(&dir.join(format!("{id}.sqlite")), "projects").await);
    }
    assert!(
        !file_has_table(&dir.join("paused.sqlite"), "projects").await,
        "a suspended tenant was migrated"
    );
}
