//! What boot refuses with the cache on, what the fenced repository forwards, and what the
//! lifecycle commands say when the cache cannot be invalidated.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use laravel::Application;
use laravel::config::cache::StoreConfig;
use laravel::foundation::ApplicationBuilder;
use laravel::testing::prelude::*;
use tenantkit::util::BoxFuture;
use tenantkit::{
    BootCheckError, DomainName, Identification, Identified, NewTenant, ProvisioningStep,
    SqlTenantRepository, TenancyError, Tenant, TenantId, TenantRepository, TenantStatus,
};

use super::common::app::{builder as app_builder, provision, tenant_directory};
use super::common::cache::{FaultStore, HOLD, TOKEN};
use super::common::db::{CENTRAL, migrated, seed_tenant};
use super::{
    ACME, builder, create, domain, get, id, repository, request_for, seed_two, store, stored_status,
};

/// The boot error of an application that must not boot.
async fn boot_error(app: &Application) -> BootCheckError {
    let error = app.boot().await.expect_err("the application must not boot");
    match error.downcast_ref::<TenancyError>() {
        Some(TenancyError::Boot(boot)) => boot.clone(),
        other => panic!("not a boot check error: {other:?} {error:#}"),
    }
}

fn base() -> ApplicationBuilder {
    builder(&FaultStore::default())
}

fn with_store(name: &str) -> Application {
    base().with_env("TENANCY_LOOKUP_CACHE_STORE", name).create()
}

/// An application that binds its own repository over the provider's.
fn unfenced(builder: ApplicationBuilder) -> ApplicationBuilder {
    builder.with_services(|app| {
        app.singleton_as::<dyn TenantRepository, _, _>(|_| async {
            let repository: Arc<dyn TenantRepository> = Arc::new(SqlTenantRepository::new(CENTRAL));
            Ok(repository)
        });
    })
}

#[laravel::test(app = create)]
async fn a_tenant_scoped_cache_store_is_refused_at_boot(_app: Application) {
    let tenant_driver = FaultStore::default();
    let app = base()
        .with_config(|config, _| {
            config
                .cache
                .add_store("tenant", StoreConfig::custom("tenant"));
        })
        .with_services(move |app| {
            app.cache().extend("tenant", move |_, _| {
                let store = tenant_driver.clone();
                async move { Ok(store) }
            });
        })
        .with_env("TENANCY_LOOKUP_CACHE_STORE", "tenant")
        .create();

    assert_eq!(
        boot_error(&app).await,
        BootCheckError::LookupCacheStoreRefused {
            store: "tenant".to_owned()
        }
    );
}

/// Every store but Redis, and memory in production.
async fn assert_unfit_stores_are_refused() {
    for name in ["database", "failover", "discard", "nope"] {
        let refused = BootCheckError::LookupCacheStoreRefused {
            store: name.to_owned(),
        };
        let app = with_store(name);
        assert_eq!(boot_error(&app).await, refused, "{name}");
    }
    let custom_memory = base()
        .with_config(|config, _| {
            config.cache.add_store("own", StoreConfig::custom("memory"));
        })
        .with_env("TENANCY_LOOKUP_CACHE_STORE", "own")
        .create();
    assert!(matches!(
        boot_error(&custom_memory).await,
        BootCheckError::LookupCacheStoreRefused { .. }
    ));

    let production = base().with_env("APP_ENV", "production").create();
    assert!(matches!(
        boot_error(&production).await,
        BootCheckError::LookupCacheStoreRefused { .. }
    ));
    let local = base().with_env("APP_ENV", "local").create();
    local.boot().await.expect("memory is accepted in local");
    // Nothing listens there: boot must not need the server, and no test touches a real one.
    let redis = base()
        .with_env("REDIS_URL", "redis://127.0.0.1:1")
        .with_env("TENANCY_LOOKUP_CACHE_STORE", "redis")
        .create();
    redis.boot().await.expect("redis is accepted");
}

#[laravel::test(app = create)]
async fn an_unfit_store_key_or_repository_is_refused_at_boot(_app: Application) {
    assert_unfit_stores_are_refused().await;

    for key in [None, Some(String::new())] {
        let keyless = base()
            .with_config(move |config, _| config.app.key = key.clone())
            .create();
        assert_eq!(
            boot_error(&keyless).await,
            BootCheckError::LookupCacheKeyMissing
        );
    }

    for (name, value) in [
        ("TENANCY_LOOKUP_CACHE_TTL", "3601"),
        ("TENANCY_LOOKUP_CACHE_NEGATIVE_TTL", "61"),
    ] {
        let app = base().with_env(name, value).create();
        assert_eq!(
            boot_error(&app).await,
            BootCheckError::LookupCacheTtlInvalid,
            "{name}={value}"
        );
    }

    let app = unfenced(base()).create();
    assert_eq!(
        boot_error(&app).await,
        BootCheckError::LookupCacheRepositoryUnfenced
    );
}

#[laravel::test(app = create)]
async fn a_cache_that_is_off_boots_with_any_store_and_repository(_app: Application) {
    for name in ["database", "failover", "discard", "nope"] {
        let app = unfenced(app_builder())
            .with_env("TENANCY_LOOKUP_CACHE_STORE", name)
            .with_env("TENANCY_LOOKUP_CACHE_NEGATIVE_TTL", "600")
            .with_env("APP_ENV", "production")
            .create();
        app.boot().await.expect(name);
    }
}

/// The method names of the `TenantRepository` trait, read from its source.
fn trait_methods() -> Vec<String> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/repository/mod.rs");
    let source = std::fs::read_to_string(path).unwrap();
    let start = source.find("pub trait TenantRepository").unwrap();
    let body = &source[start..];
    let body = &body[..body.find("\n}\n").unwrap()];
    body.lines()
        .filter_map(|line| line.trim().strip_prefix("fn "))
        .map(|rest| rest.split(['<', '(']).next().unwrap_or_default().to_owned())
        .collect()
}

/// The methods of the registry: create, read and change tenants and their domains.
async fn call_registry_methods(repo: &dyn TenantRepository) {
    let (acme, shop, extra) = (
        id("acme"),
        domain("shop.example.test"),
        domain("extra.example.test"),
    );
    let new = NewTenant::new(acme.clone());
    repo.create(&new, std::slice::from_ref(&shop))
        .await
        .unwrap();
    repo.add_domain(&acme, &extra).await.unwrap();
    assert!(repo.find(&acme).await.unwrap().is_some());
    assert!(repo.find_by_domain(&extra).await.unwrap().is_some());
    assert_eq!(repo.all().await.unwrap().len(), 1);
    assert_eq!(repo.domains_of(&acme).await.unwrap().len(), 2);
    assert!(repo.remove_domain(&acme, &extra).await.unwrap());
    assert_eq!(repo.domains_of(&acme).await.unwrap(), [shop]);
}

/// The provisioning methods, on the `pending` tenant `acme`, and then a transition.
async fn call_provisioning_methods(repo: &dyn TenantRepository) {
    let acme = id("acme");
    let seen = repo.provisioning_state(&acme).await.unwrap().unwrap();
    let claim = repo
        .claim_provisioning(&acme, &seen, "token")
        .await
        .unwrap()
        .unwrap();
    let step = ProvisioningStep::ALL[0];
    assert!(repo.record_step(&acme, &claim, step).await.unwrap());
    let state = repo.provisioning_state(&acme).await.unwrap().unwrap();
    assert_eq!(state.step, Some(step));
    assert!(
        repo.finish_provisioning(&acme, &claim, Ok(()))
            .await
            .unwrap()
    );
    assert_eq!(stored_status("acme").await, TenantStatus::Ready);
    let moved = repo
        .transition(&acme, TenantStatus::Ready, TenantStatus::Suspended)
        .await;
    assert!(moved.unwrap());
}

/// The methods called here are all the methods the trait declares.
fn assert_every_trait_method_is_called() {
    let mut called = [
        "find",
        "find_by_domain",
        "all",
        "domains_of",
        "create",
        "add_domain",
        "remove_domain",
        "transition",
        "provisioning_state",
        "claim_provisioning",
        "record_step",
        "finish_provisioning",
        "invalidate_lookups",
        "fences_lookups",
    ]
    .map(str::to_owned)
    .to_vec();
    called.sort();
    let mut declared = trait_methods();
    declared.sort();
    assert_eq!(
        declared, called,
        "add a new method here and to the fenced repository"
    );
}

/// Every method of the trait, through the container's repository. A default body that was not
/// forwarded answers `Unsupported`, `Ok` without doing anything, or `false`.
#[laravel::test(app = create)]
async fn the_fenced_repository_forwards_every_method(app: Application) {
    migrated(&app).await;
    let repo = repository().await;
    assert!(repo.fences_lookups());
    call_registry_methods(&*repo).await;
    call_provisioning_methods(&*repo).await;

    let tokens = || async {
        store()
            .await
            .count(|op| op.name == "put" && op.key.ends_with(TOKEN))
    };
    let before = tokens().await;
    repo.invalidate_lookups().await.unwrap();
    assert_eq!(tokens().await, before + 1);
    assert_every_trait_method_is_called();
}

fn create_destructive() -> Application {
    base()
        .with_env("TENANCY_ALLOW_DESTRUCTIVE", "true")
        .create()
}

/// Every write of the fence fails; reads work.
async fn break_invalidation() {
    store()
        .await
        .fail(|op| op.name == "put" && (op.key.ends_with(TOKEN) || op.key.ends_with(HOLD)));
}

async fn assert_reports_a_failed_invalidation(app: &Application, line: &str, done: &str) {
    let result = app.command(line).await;
    result.assert_failed();
    let text = format!("{}\n{}", result.output(), result.error_output());
    for expected in [
        done,
        "was saved",
        "TENANCY_LOOKUP_CACHE_TTL",
        "run this command again",
    ] {
        assert!(text.contains(expected), "`{expected}` is not in {text}");
    }
    assert!(!text.contains("tenantkit:lookup"), "{text}");
}

/// The retry the message promises: nothing changes, and the lookups are dropped.
async fn assert_retry_drops_lookups(app: &Application, line: &str) {
    let tokens = || async {
        store()
            .await
            .count(|op| op.name == "put" && op.key.ends_with(TOKEN))
    };
    let before = tokens().await;
    let result = app.command(line).await;
    result
        .assert_failed()
        .assert_error_output_contains("cannot become")
        .assert_error_output_contains("cached lookups were dropped");
    assert_eq!(tokens().await, before + 1, "{line}");
}

#[laravel::test(app = create_destructive)]
async fn suspend_command_reports_a_failed_invalidation(app: Application) {
    seed_two(&app).await;
    seed_tenant("initech", TenantStatus::Ready, &[]).await;
    super::warm(&app, ACME).await;
    let cases = [
        (
            "tenants:suspend acme",
            "Tenant `acme` is suspended.",
            TenantStatus::Suspended,
        ),
        (
            "tenants:activate acme",
            "Tenant `acme` is ready.",
            TenantStatus::Ready,
        ),
        (
            "tenants:delete acme --confirm=acme",
            "Tenant `acme` is deleted.",
            TenantStatus::Deleted,
        ),
    ];
    for (line, done, status) in cases {
        break_invalidation().await;
        assert_reports_a_failed_invalidation(&app, line, done).await;
        assert_eq!(stored_status("acme").await, status, "the change was saved");
        store().await.heal();
        assert_retry_drops_lookups(&app, line).await;
    }
    assert_eq!(get(&app, ACME).await.0, 404);

    // With a working cache the commands succeed.
    for line in [
        "tenants:suspend globex",
        "tenants:activate globex",
        "tenants:delete initech --confirm=initech",
    ] {
        app.command(line).await.assert_successful();
    }
}

#[laravel::test(app = create_destructive)]
async fn a_drop_reports_a_failed_invalidation_too(app: Application) {
    migrated(&app).await;
    provision("acme", &[]).await;
    break_invalidation().await;
    let line = "tenants:delete acme --confirm=acme --drop-database";

    assert_reports_a_failed_invalidation(&app, line, "database is removed").await;

    store().await.heal();
    app.command(line).await.assert_successful();
}

/// The drop fails after the row became `deleted`: the lookups are dropped once more, and a
/// failure to do so is reported with it. Only a process that file permissions bind can show this.
#[cfg(unix)]
#[laravel::test(app = create_destructive)]
async fn a_failed_drop_drops_the_lookups_too(app: Application) {
    use std::os::unix::fs::PermissionsExt;
    migrated(&app).await;
    provision("acme", &[]).await;
    let dir = tenant_directory().await;
    let set = |mode| std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(mode)).unwrap();
    set(0o500);
    if std::fs::File::create(dir.join("probe")).is_ok() {
        set(0o700);
        return;
    }
    break_invalidation().await;

    let failed = app
        .command("tenants:delete acme --confirm=acme --drop-database")
        .await;

    set(0o700);
    failed.assert_failed();
    let text = format!("{}\n{}", failed.output(), failed.error_output());
    for expected in ["did not drop its database", "the change was saved"] {
        assert!(text.contains(expected), "`{expected}` is not in {text}");
    }
}

/// The token and hold puts since it was last asked.
#[derive(Default)]
struct FencePuts {
    tokens: usize,
    holds: usize,
}

impl FencePuts {
    async fn added(&mut self) -> (usize, usize) {
        let store = store().await;
        let puts = |key: &str| store.count(|op| op.name == "put" && op.key.ends_with(key));
        let (tokens, holds) = (puts(TOKEN), puts(HOLD));
        let added = (tokens - self.tokens, holds - self.holds);
        (self.tokens, self.holds) = (tokens, holds);
        added
    }
}

/// The provisioning writes: the claim and the end drop the lookups, a step does not.
async fn assert_provisioning_tokens(repo: &dyn TenantRepository, puts: &mut FencePuts) {
    let acme = id("acme");
    let seen = repo.provisioning_state(&acme).await.unwrap().unwrap();
    let claimed = repo.claim_provisioning(&acme, &seen, "token").await;
    let claim = claimed.unwrap().unwrap();
    assert_eq!(puts.added().await, (1, 0), "claim_provisioning");
    let step = ProvisioningStep::ALL[0];
    assert!(repo.record_step(&acme, &claim, step).await.unwrap());
    assert_eq!(puts.added().await, (0, 0), "record_step");
    let finished = repo.finish_provisioning(&acme, &claim, Ok(())).await;
    assert!(finished.unwrap());
    assert_eq!(puts.added().await, (1, 0), "finish_provisioning");
}

#[laravel::test(app = create)]
async fn each_write_stores_a_new_token_and_a_recorded_step_none(app: Application) {
    migrated(&app).await;
    let repo = repository().await;
    let (acme, extra) = (id("acme"), domain("extra.example.test"));
    let mut puts = FencePuts::default();

    repo.create(&NewTenant::new(acme.clone()), &[])
        .await
        .unwrap();
    assert_eq!(puts.added().await, (1, 0), "create");
    repo.add_domain(&acme, &extra).await.unwrap();
    assert_eq!(puts.added().await, (1, 0), "add_domain");
    assert_provisioning_tokens(&*repo, &mut puts).await;

    // Removing access: the hold, the opening token and the closing one.
    let (ready, suspended) = (TenantStatus::Ready, TenantStatus::Suspended);
    assert!(repo.transition(&acme, ready, suspended).await.unwrap());
    assert_eq!(puts.added().await, (2, 1), "suspend");
    assert!(repo.transition(&acme, suspended, ready).await.unwrap());
    assert_eq!(puts.added().await, (1, 0), "activate");
    assert!(repo.remove_domain(&acme, &extra).await.unwrap());
    assert_eq!(puts.added().await, (2, 1), "remove_domain");
}

/// A repository whose answer to "do you fence?" can change, as if another had been bound after
/// boot.
struct Changing {
    inner: SqlTenantRepository,
    fences: Arc<AtomicBool>,
}

impl TenantRepository for Changing {
    fn find<'a>(&'a self, id: &'a TenantId) -> BoxFuture<'a, Result<Option<Tenant>, TenancyError>> {
        self.inner.find(id)
    }

    fn find_by_domain<'a>(
        &'a self,
        domain: &'a DomainName,
    ) -> BoxFuture<'a, Result<Option<Tenant>, TenancyError>> {
        self.inner.find_by_domain(domain)
    }

    fn all(&self) -> BoxFuture<'_, Result<Vec<Tenant>, TenancyError>> {
        self.inner.all()
    }

    fn domains_of<'a>(
        &'a self,
        id: &'a TenantId,
    ) -> BoxFuture<'a, Result<Vec<DomainName>, TenancyError>> {
        self.inner.domains_of(id)
    }

    fn create<'a>(
        &'a self,
        tenant: &'a NewTenant,
        domains: &'a [DomainName],
    ) -> BoxFuture<'a, Result<Tenant, TenancyError>> {
        self.inner.create(tenant, domains)
    }

    fn add_domain<'a>(
        &'a self,
        id: &'a TenantId,
        domain: &'a DomainName,
    ) -> BoxFuture<'a, Result<(), TenancyError>> {
        self.inner.add_domain(id, domain)
    }

    fn transition<'a>(
        &'a self,
        id: &'a TenantId,
        from: TenantStatus,
        to: TenantStatus,
    ) -> BoxFuture<'a, Result<bool, TenancyError>> {
        self.inner.transition(id, from, to)
    }

    fn fences_lookups(&self) -> bool {
        self.fences.load(Ordering::SeqCst)
    }
}

/// [`base`] with a [`Changing`] repository, and no middleware: identification is built on demand.
fn changing(store: &FaultStore, fences: Arc<AtomicBool>) -> Application {
    builder(store)
        .with_services(move |app| {
            let fences = fences.clone();
            app.singleton_as::<dyn TenantRepository, _, _>(move |_| {
                let fences = fences.clone();
                async move {
                    let inner = SqlTenantRepository::new(CENTRAL);
                    let repository: Arc<dyn TenantRepository> =
                        Arc::new(Changing { inner, fences });
                    Ok(repository)
                }
            });
        })
        .with_env("TENANCY_INSTALL_MIDDLEWARE", "false")
        .create()
}

#[laravel::test(app = create)]
async fn a_repository_that_does_not_fence_is_never_cached_over(_app: Application) {
    let store = FaultStore::default();
    let fences = Arc::new(AtomicBool::new(true));
    let app = changing(&store, fences.clone());
    app.scope(async || {
        app.boot().await.expect("it fences at boot");
        seed_two(&app).await;
        fences.store(false, Ordering::SeqCst);
        let identification = laravel::container::resolve::<Identification>()
            .await
            .unwrap();

        for _ in 0..2 {
            let mut request = request_for("acme.app.test");
            let found = identification.identify(&mut request).await;
            assert!(matches!(found, Ok(Identified::Tenant(_))));
        }

        assert!(store.ops().is_empty(), "{:?}", store.ops());
    })
    .await;
}

#[laravel::test(app = create)]
async fn with_the_cache_off_the_commands_say_nothing_about_it(_app: Application) {
    let app = app_builder().create();
    app.scope(async || {
        seed_two(&app).await;
        app.command("tenants:suspend acme")
            .await
            .assert_successful();
        let again = app.command("tenants:suspend acme").await;
        again.assert_failed();
        let text = format!("{}\n{}", again.output(), again.error_output());
        assert!(!text.contains("lookup"), "{text}");
    })
    .await;
}
