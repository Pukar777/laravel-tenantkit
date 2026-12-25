//! The service provider: one drop-in registration that wires every tenancy service, the central
//! migrations, the console commands and the identification middleware, and refuses to boot an
//! unsafe configuration (INV-3).
//!
//! # What boot does
//!
//! [`TenancyServiceProvider::boot`](ServiceProvider::boot) never runs a query. It reads the
//! configuration and the in-memory migration sets, runs the pure [`run_boot_checks`], and then
//! builds [`TemplateTargets`] once so a template whose own database would collide with the tenant
//! naming scheme stops boot with [`BootCheckError::TemplateConnectionUnusable`]. Building the
//! targets prepares the SQLite tenant directory (it creates it), the only file access at boot.
//! With the middleware installed it also builds [`Tenancy`] and [`Identification`], so a service
//! that cannot be built stops boot instead of failing every request.

use std::path::PathBuf;
use std::sync::Arc;
#[cfg(any(feature = "postgres", feature = "sqlite"))]
use std::time::Duration;

use laravel::config::database::Source;
use laravel::config::{Config, Env};
use laravel::container::{Container, Registrar};
use laravel::db::{Connection, DatabaseManager, Driver, Migrations};
use laravel::foundation::ServiceProvider;

use crate::authorize::Authorizer;
use crate::boot::{BootInputs, BootWarning, is_dev_environment, run_boot_checks};
use crate::bootstrap::Bootstrapper;
use crate::carrier::ContextCarrier;
use crate::commands::{
    ActivateTenantCommand, CreateTenantCommand, DeleteTenantCommand, DomainCommand,
    InstallSkillCommand, ListTenantsCommand, MigrateTenantsCommand, ProvisionTenantCommand,
    SuspendTenantCommand,
};
use crate::config::TenancyConfig;
use crate::database::DatabaseBootstrapper;
use crate::domain_gate::HostGate;
use crate::error::{BootCheckError, TenancyError};
use crate::gate::SuspendedStatus;
use crate::identify::Identification;
use crate::lifecycle::Lifecycle;
use crate::middleware::identify_tenant;
use crate::migrate::{MigrationLock, TenantMigrator};
use crate::migrations::central_migrations;
use crate::provision::{Provisioner, Provisioning, TenantSeeder};
use crate::registry::{ConnectionRegistry, ConnectionSink, TargetResolver, TemplateTargets};
use crate::repository::{Lookup, TenantRepository};
use crate::resolve::{
    DomainResolver, HeaderResolver, HostPolicy, PathResolver, ResolverChain, ResolverChainBuilder,
    SubdomainResolver,
};
use crate::tenancy::Tenancy;
use crate::util::scrub;

mod hosts;
mod lookup;

/// How long a tenant migration waits for the tenant's lock before it gives up with a conflict.
#[cfg(any(feature = "postgres", feature = "sqlite"))]
const MIGRATION_LOCK_TIMEOUT: Duration = Duration::from_secs(30);

/// Wires tenancy into an application.
///
/// Register it with `with_providers(|providers| providers.add(..))`, passing the application's
/// **tenant** migrations. It:
///
/// * discovers [`TenancyConfig`] from the `TENANCY_*` environment variables;
/// * registers the central `tenants` and `domains` migrations (never the tenant set: that is run
///   per tenant by [`TenantMigrator`], and passing it to `with_migrations` too stops boot);
/// * registers the services [`Tenancy`], [`ConnectionRegistry`], [`TemplateTargets`],
///   `dyn` [`TenantRepository`], `dyn` [`Provisioner`], `dyn` [`MigrationLock`], [`Provisioning`],
///   [`TenantMigrator`], [`Lifecycle`], [`Domains`](crate::Domains), [`HostPolicy`] and
///   [`Identification`];
/// * registers the commands `tenants:create`, `tenants:provision`, `tenants:list`,
///   `tenants:migrate`, `tenants:suspend`, `tenants:activate`, `tenants:delete`,
///   `tenants:domain` and `tenants:install-skill`;
/// * with [`custom_domains`](Self::custom_domains) only, replaces the framework's host check
///   with the host gate;
/// * appends the [`identify_tenant`] global middleware unless `TENANCY_INSTALL_MIDDLEWARE=false`
///   or identification is gated (below);
/// * runs the boot checks and stops boot with a named [`BootCheckError`] on an unsafe setup.
///
/// # The lookup cache
///
/// Off by default. With `TENANCY_LOOKUP_CACHE_TTL` above 0, identification answers from the
/// cache store when it can, and `dyn` [`TenantRepository`] is wrapped so that every write
/// through it drops the cached lookups. Its reads stay uncached.
///
/// # The identification middleware
///
/// It is **appended**, so it runs after the framework's `TrustHosts`, which this provider leaves
/// untouched unless [`custom_domains`](Self::custom_domains) is called: in production
/// `TrustHosts` rejects a host that is not under `APP_URL`. Global
/// middleware an application prepends, or installs before this one, runs outside any tenant:
/// keep it free of database access. On a central host the middleware runs the request inside
/// [`Tenancy::central`], so [`is_central`](crate::tenancy::is_central) is true there. Mark
/// routes with [`tenant_only`](crate::tenant_only) and [`central_only`](crate::central_only): a
/// route with neither runs wherever it is reached, so a central route on a tenant host runs in
/// that tenant's scope.
///
/// With `TENANCY_INSTALL_MIDDLEWARE=false` nothing identifies tenants and every request runs in
/// no scope at all: the application then owns identification.
///
/// # Header and path identification (gated)
///
/// [`header_resolver`](Self::header_resolver), [`path_resolver`](Self::path_resolver) and
/// [`authorize_trusted_resolutions`](Self::authorize_trusted_resolutions) make identification
/// **gated**: it needs to know who is logged in, so the provider does **not** install the global
/// middleware. Attach [`identify_tenant`] to every tenant route, after authentication:
/// `.middleware((Authenticate, identify_tenant))`. This holds for host-identified tenants too.
/// A route without it has **no tenant**, and its default connection is the central database.
/// Add [`tenant_only`](crate::tenant_only) after it on tenant routes and
/// `(identify_tenant, central_only)` on central ones.
///
/// The path is read only on routes under `/{tenant}`, and with a path resolver
/// `identify_tenant` must not be global middleware (see [`PathResolver`]).
///
/// Register an [`Authorizer`] with [`authorizer`](Self::authorizer), or boot fails with
/// [`BootCheckError::AuthorizerMissing`].
pub struct TenancyServiceProvider {
    tenant_migrations: Migrations,
    extra: Vec<Arc<dyn Bootstrapper>>,
    gate: GateSettings,
    seeder: Option<Arc<dyn TenantSeeder>>,
}

/// What the application configured beyond the host resolvers.
#[derive(Clone, Default)]
struct GateSettings {
    headers: Vec<(String, i32)>,
    path: Option<i32>,
    authorizer: Option<Arc<dyn Authorizer>>,
    authorize_trusted: bool,
    /// The host gate is on, and the framework's own host check off.
    custom_domains: bool,
}

impl GateSettings {
    /// Names of the resolvers a client can forge.
    fn untrusted(&self) -> Vec<&'static str> {
        let header = (!self.headers.is_empty()).then_some("header");
        let path = self.path.map(|_| "path");
        header.into_iter().chain(path).collect()
    }

    /// Whether the middleware belongs on routes, after authentication, and not in the global
    /// stack.
    fn is_gated(&self) -> bool {
        self.authorize_trusted || !self.untrusted().is_empty()
    }

    /// The host resolvers at priority 0, then what the application added.
    fn chain(
        &self,
        repository: Arc<dyn Lookup>,
        hosts: Arc<HostPolicy>,
        config: &Config,
    ) -> Result<ResolverChain, TenancyError> {
        let mut subdomain = SubdomainResolver::over(repository.clone(), hosts.clone());
        let mut domain = DomainResolver::over(repository.clone(), hosts);
        // The gate asks the same lookups, so identification need not ask again.
        if self.custom_domains {
            subdomain = subdomain.reusing_gate_answers();
            domain = domain.reusing_gate_answers();
        }
        let mut chain = ResolverChain::builder()
            .resolver(Arc::new(subdomain), 0)
            .resolver(Arc::new(domain), 0);
        for (name, priority) in &self.headers {
            let header = HeaderResolver::over(repository.clone(), name)?;
            chain = chain.resolver(Arc::new(header), *priority);
        }
        if let Some(priority) = self.path {
            chain = chain.resolver(Arc::new(PathResolver::over(repository)), priority);
        }
        self.guard(chain, config)?.build()
    }

    /// The authorizer, or the development opt-out where it applies.
    fn guard(
        &self,
        mut chain: ResolverChainBuilder,
        config: &Config,
    ) -> Result<ResolverChainBuilder, TenancyError> {
        if self.authorize_trusted {
            chain = chain.authorize_trusted_resolutions();
        }
        if let Some(authorizer) = &self.authorizer {
            return Ok(chain.authorizer(authorizer.clone()));
        }
        let opted_out = !self.untrusted().is_empty()
            && tenancy_config(config)?.allow_unauthorized_untrusted_resolvers_in_dev;
        if opted_out && is_dev_environment(&config.app.env) {
            return chain.allow_unauthorized_untrusted_resolvers_in_dev(&config.app.env);
        }
        Ok(chain)
    }
}

impl TenancyServiceProvider {
    /// A provider that runs `tenant_migrations` (compiled with `laravel::db::migrations!`) on
    /// every tenant.
    #[must_use]
    pub fn new(tenant_migrations: Migrations) -> Self {
        Self {
            tenant_migrations,
            extra: Vec::new(),
            gate: GateSettings::default(),
            seeder: None,
        }
    }

    /// Identifies tenants by the request header `name` too (by convention
    /// [`HeaderResolver::DEFAULT_HEADER`]), at `priority`. The host resolvers have priority 0,
    /// and a lower one runs first. The header is **untrusted**: it needs an
    /// [`authorizer`](Self::authorizer), and identification becomes gated (see the type).
    #[must_use]
    pub fn header_resolver(mut self, name: impl Into<String>, priority: i32) -> Self {
        self.gate.headers.push((name.into(), priority));
        self
    }

    /// Identifies tenants by the first path segment too, on routes under `/{tenant}`, at
    /// `priority`; see [`PathResolver`]. The path is **untrusted**: it needs an
    /// [`authorizer`](Self::authorizer), and identification becomes gated (see the type).
    #[must_use]
    pub fn path_resolver(mut self, priority: i32) -> Self {
        self.gate.path = Some(priority);
        self
    }

    /// The gate for tenants that a header or a path claims. It does **not** run for
    /// host-identified tenants unless
    /// [`authorize_trusted_resolutions`](Self::authorize_trusted_resolutions) is set too, so on
    /// its own, with host identification only, it is never called.
    #[must_use]
    pub fn authorizer(mut self, authorizer: Arc<dyn Authorizer>) -> Self {
        self.gate.authorizer = Some(authorizer);
        self
    }

    /// Asks the [`authorizer`](Self::authorizer) for host-identified tenants too. Identification
    /// becomes gated (see the type).
    #[must_use]
    pub fn authorize_trusted_resolutions(mut self) -> Self {
        self.gate.authorize_trusted = true;
        self
    }

    /// Serves tenants on their own domains: **turns the framework's `TrustHosts` host check off
    /// and puts tenantkit's host gate in its place.** Without this call no host check changes.
    ///
    /// The gate is prepended to the global middleware and runs in **every** environment, `local`
    /// and `testing` included. A request passes only when its host is a central domain, a shared
    /// host (`TENANCY_SHARED_HOSTS`), the subdomain of an existing tenant or a registered custom
    /// domain; a `deleted` tenant's hosts are as unknown ones. Everything else is a 400,
    /// unmatched routes, public files and preflight requests included. Identification then
    /// refuses, with [`TenancyError::HostUnchecked`] (500), a request that skipped the gate or
    /// whose host changed after it.
    ///
    /// Global middleware that a **later** provider or `with_middleware` prepends runs before the
    /// gate, which nothing can detect: prepend nothing that trusts the host. A `trust_hosts([..])`
    /// list of the application still applies, so it narrows the gate and never widens it; the
    /// list an earlier provider set is replaced.
    ///
    /// Domains are added with `tenants:domain` or [`Domains`](crate::Domains). Neither verifies
    /// who owns a domain; see [`Domains`](crate::Domains).
    #[must_use]
    pub fn custom_domains(mut self) -> Self {
        self.gate.custom_domains = true;
        self
    }

    /// Adds a bootstrapper after the database bootstrapper and the context carrier, so it is
    /// the innermost layer of every tenant scope.
    #[must_use]
    pub fn bootstrapper(mut self, bootstrapper: impl Bootstrapper) -> Self {
        self.extra.push(Arc::new(bootstrapper));
        self
    }

    /// Seeds every tenant with `seeder` after its migrations, before it is `ready`. There is one
    /// seeder: a second call replaces the first.
    #[must_use]
    pub fn seeder(mut self, seeder: impl TenantSeeder) -> Self {
        self.seeder = Some(Arc::new(seeder));
        self
    }
}

impl ServiceProvider for TenancyServiceProvider {
    fn config(&self, config: &mut Config, env: &Env) {
        // A package's derived sections are not discovered automatically.
        config.discover(env!("CARGO_CRATE_NAME"), env);
    }

    fn register(&self, app: &mut Registrar) {
        app.migrations().add(central_migrations());
        register_database_services(app);
        register_tenancy_services(app, self.extra.clone(), self.tenant_migrations.clone());
        register_provisioning(app, self.seeder.clone());
        hosts::register(app, self.gate.clone());
        app.commands()
            .add::<CreateTenantCommand>()
            .add::<ProvisionTenantCommand>()
            .add::<ListTenantsCommand>()
            .add::<MigrateTenantsCommand>()
            .add::<SuspendTenantCommand>()
            .add::<ActivateTenantCommand>()
            .add::<DeleteTenantCommand>()
            .add::<DomainCommand>()
            .add::<InstallSkillCommand>();
        if installs_middleware(app.config()) && !self.gate.is_gated() {
            // Global middleware, appended so it runs after the framework's `TrustHosts`, which
            // stays untouched (plan R4, K8). This is the only place the middleware is installed.
            // A gated chain runs after the session and authentication, which only route
            // middleware does.
            app.middleware().append(identify_tenant);
        }
    }

    async fn boot(&self, app: &Container) -> laravel::Result<()> {
        let warnings = boot_checks(&self.tenant_migrations, &self.gate, app).await?;
        for warning in warnings {
            log_warning(&warning);
        }
        if self.gate.custom_domains {
            hosts::warn_unserved_app_url(app).await;
        }
        if self.gate.is_gated() && installs_middleware(app.config()) {
            tracing::info!(
                "identification is gated, so no global middleware is installed: attach \
                 identify_tenant to the tenant routes, after authentication"
            );
        }
        Ok(())
    }
}

fn installs_middleware(config: &Config) -> bool {
    config
        .get::<TenancyConfig>()
        .is_none_or(|tenancy| tenancy.install_middleware)
}

fn tenancy_config(config: &Config) -> Result<&TenancyConfig, TenancyError> {
    config.get::<TenancyConfig>().ok_or_else(|| {
        TenancyError::Config("the tenancy configuration section is not set".to_owned())
    })
}

/// `TENANCY_SUSPENDED_STATUS`, which the boot check refuses first; no factory serves without it.
fn suspended_status(config: &Config) -> Result<SuspendedStatus, TenancyError> {
    Ok(SuspendedStatus::try_from(
        tenancy_config(config)?.suspended_status,
    )?)
}

/// The central connection name, from `TENANCY_CENTRAL_CONNECTION` or the database default.
fn central_name(config: &Config) -> Result<String, TenancyError> {
    let tenancy = tenancy_config(config)?;
    Ok(tenancy
        .central_connection_name(&config.database.default)
        .to_owned())
}

/// The template connection name, from `TENANCY_TEMPLATE_CONNECTION` or the central connection.
fn template_name(config: &Config) -> Result<String, TenancyError> {
    let tenancy = tenancy_config(config)?;
    Ok(tenancy
        .template_connection_name(&config.database.default)
        .to_owned())
}

/// The absolute tenant directory: under the storage path unless the setting is itself absolute.
/// Absolute, because [`TemplateTargets`] joins a relative directory to the base path again.
fn tenant_directory(config: &Config) -> Result<PathBuf, TenancyError> {
    let tenancy = tenancy_config(config)?;
    let configured = config.app.storage_path(&tenancy.sqlite_directory);
    std::path::absolute(configured)
        .map_err(|_| TenancyError::Config("the tenant directory is not a valid path".to_owned()))
}

/// The database manager and a handle to the template connection.
async fn template_connection(
    app: &Container,
) -> Result<(Arc<DatabaseManager>, Connection), TenancyError> {
    let manager = app.resolve::<DatabaseManager>().await?;
    let name = template_name(app.config())?;
    // The framework's error is not echoed: it may describe the connection's configuration.
    let template = manager.connection(&name).map_err(|_| {
        TenancyError::Config(format!(
            "the template connection `{name}` is not available; set TENANCY_TEMPLATE_CONNECTION to a defined connection or leave it unset"
        ))
    })?;
    Ok((manager, template))
}

/// The central connection when it is not the template, `None` when they are the same.
fn separate_central(
    manager: &DatabaseManager,
    config: &Config,
) -> Result<Option<Connection>, TenancyError> {
    let central = central_name(config)?;
    if central == template_name(config)? {
        return Ok(None);
    }
    let connection = manager.connection(&central).map_err(|_| {
        TenancyError::Config(format!(
            "the central connection `{central}` is not available; set DB_CONNECTION or TENANCY_CENTRAL_CONNECTION to a defined connection"
        ))
    })?;
    Ok(Some(connection))
}

/// The targets of the tenants. No tenant may resolve to the template's database or to the
/// central one, which differ when `TENANCY_TEMPLATE_CONNECTION` is set (INV-3).
async fn build_targets(app: &Container) -> Result<TemplateTargets, TenancyError> {
    let config = app.config();
    let (manager, template) = template_connection(app).await?;
    let central = separate_central(&manager, config)?;
    TemplateTargets::with_central(
        &template,
        central.as_ref(),
        tenancy_config(config)?,
        &tenant_directory(config)?,
        &config.app.base_path,
    )
}

/// The directory the SQLite provisioner and lock work in: the registry's own canonical one.
#[cfg(feature = "sqlite")]
fn sqlite_directory(targets: &TemplateTargets) -> Result<PathBuf, TenancyError> {
    targets
        .sqlite_directory()
        .map(std::path::Path::to_path_buf)
        .ok_or_else(|| TenancyError::Config("the template is not a SQLite database".to_owned()))
}

/// An on-demand handle with the template's configuration, for the PostgreSQL admin statements.
/// Never a named connection: their constructors refuse it.
#[cfg(feature = "postgres")]
fn admin_handle(
    manager: &DatabaseManager,
    template: &Connection,
) -> Result<Connection, TenancyError> {
    manager
        .connect(template.configuration().clone())
        .map_err(TenancyError::from)
}

fn register_database_services(app: &mut Registrar) {
    app.singleton(|app| async move { Ok(build_targets(&app).await?) });
    app.singleton(|app| async move {
        let targets = app.resolve::<TemplateTargets>().await?;
        let manager = app.resolve::<DatabaseManager>().await?;
        let capacity = tenancy_config(app.config())?.capacity();
        let sink: Arc<dyn ConnectionSink> = manager;
        let targets: Arc<dyn TargetResolver> = targets;
        Ok(ConnectionRegistry::new(sink, targets, capacity))
    });
    app.singleton_as::<dyn Provisioner, _, _>(
        |app| async move { Ok(build_provisioner(&app).await?) },
    );
    app.singleton_as::<dyn MigrationLock, _, _>(|app| async move { Ok(build_lock(&app).await?) });
}

async fn build_provisioner(app: &Container) -> Result<Arc<dyn Provisioner>, TenancyError> {
    let (manager, template) = template_connection(app).await?;
    match template.driver() {
        #[cfg(feature = "postgres")]
        Driver::Postgres => Ok(Arc::new(crate::provision::PostgresProvisioner::new(
            admin_handle(&manager, &template)?,
        )?)),
        #[cfg(feature = "sqlite")]
        Driver::Sqlite => {
            let targets = app.resolve::<TemplateTargets>().await?;
            Ok(Arc::new(crate::provision::SqliteProvisioner::new(
                sqlite_directory(&targets)?,
            )))
        }
        other => {
            let _ = manager;
            Err(TenancyError::Unsupported(format!(
                "tenant provisioning is not supported on {other} in this build of tenantkit 0.1; use a PostgreSQL or SQLite template connection and enable the matching tenantkit feature (`postgres` or `sqlite`)"
            )))
        }
    }
}

async fn build_lock(app: &Container) -> Result<Arc<dyn MigrationLock>, TenancyError> {
    let (manager, template) = template_connection(app).await?;
    match template.driver() {
        #[cfg(feature = "postgres")]
        Driver::Postgres => Ok(Arc::new(crate::migrate::PgAdvisoryLock::new(
            admin_handle(&manager, &template)?,
            MIGRATION_LOCK_TIMEOUT,
        )?)),
        #[cfg(feature = "sqlite")]
        Driver::Sqlite => {
            let targets = app.resolve::<TemplateTargets>().await?;
            Ok(Arc::new(crate::migrate::SqliteFileLock::new(
                sqlite_directory(&targets)?,
                MIGRATION_LOCK_TIMEOUT,
            )))
        }
        other => {
            let _ = manager;
            Err(TenancyError::Unsupported(format!(
                "tenant migration locks are not supported on {other} in this build of tenantkit 0.1; use a PostgreSQL or SQLite template connection and enable the matching tenantkit feature (`postgres` or `sqlite`)"
            )))
        }
    }
}

fn register_tenancy_services(
    app: &mut Registrar,
    extra: Vec<Arc<dyn Bootstrapper>>,
    tenant_migrations: Migrations,
) {
    app.singleton(move |app| {
        let extra = extra.clone();
        async move {
            let registry = app.resolve::<ConnectionRegistry>().await?;
            let mut chain: Vec<Arc<dyn Bootstrapper>> = vec![
                Arc::new(DatabaseBootstrapper::new(registry)),
                Arc::new(ContextCarrier),
            ];
            chain.extend(extra);
            let suspended = suspended_status(app.config())?;
            let tenancy = Tenancy::new(central_name(app.config())?, chain);
            Ok(tenancy.with_suspended_status(suspended))
        }
    });
    lookup::register(app);
    app.singleton(move |app| {
        let migrations = tenant_migrations.clone();
        async move {
            let lock = app.resolve::<dyn MigrationLock>().await?;
            let tenancy = app.resolve::<Tenancy>().await?;
            Ok(TenantMigrator::new(migrations, lock, tenancy))
        }
    });
}

fn register_provisioning(app: &mut Registrar, seeder: Option<Arc<dyn TenantSeeder>>) {
    app.singleton(move |app| {
        let seeder = seeder.clone();
        async move {
            let provisioning = Provisioning::new(
                app.resolve::<dyn TenantRepository>().await?,
                app.resolve::<dyn Provisioner>().await?,
                app.resolve::<TenantMigrator>().await?,
                app.resolve::<ConnectionRegistry>().await?,
                tenancy_config(app.config())?.allow_destructive,
            );
            Ok(match seeder {
                Some(seeder) => provisioning.with_seeder(seeder, app.resolve::<Tenancy>().await?),
                None => provisioning,
            })
        }
    });
    app.singleton(|app| async move {
        let provisioning = app.resolve::<Provisioning>().await?;
        Ok(Lifecycle::new(provisioning, central_name(app.config())?))
    });
}

/// Runs every boot check and returns the warnings.
async fn boot_checks(
    tenant_migrations: &Migrations,
    gate: &GateSettings,
    app: &Container,
) -> laravel::Result<Vec<BootWarning>> {
    let config = app.config();
    let tenancy = tenancy_config(config)?;
    let app_migrations = app.resolve::<Migrations>().await?;
    let template = template_facts(app).await?;
    let (driver, is_url) = template.unwrap_or((Driver::Sqlite, true));
    let warnings = run_boot_checks(&BootInputs {
        config,
        tenancy,
        app_migrations: &app_migrations,
        tenant_migrations,
        template_driver: driver,
        template_is_url: is_url,
        untrusted_resolvers: &gate.untrusted(),
        authorizer: gate.authorizer.is_some(),
        authorize_trusted: gate.authorize_trusted,
        repository_fences_lookups: lookup::repository_fences(app).await,
    })
    .map_err(TenancyError::Boot)?;
    let name = template_name(config)?;
    if template.is_none() {
        let reason = "the connection is not defined or its driver is not compiled in";
        return Err(unusable(name, reason).into());
    }
    // INV-3: a tenant must never resolve to the template's or the central database.
    // The registry's error texts name no path, database or URL; they go into the boot error as
    // they are, so they must stay that way (a path in `reason` would leak into the log).
    build_targets(app)
        .await
        .map_err(|error| unusable(name, &error.to_string()))?;
    require_services(app, tenancy, gate).await?;
    Ok(warnings)
}

/// Builds what requests will need, so that a service that cannot be built stops boot.
async fn require_services(
    app: &Container,
    tenancy: &TenancyConfig,
    gate: &GateSettings,
) -> laravel::Result<()> {
    if tenancy.install_middleware {
        require_service::<Tenancy>(app, "tenancy").await?;
        require_service::<Identification>(app, "identification").await?;
    }
    if gate.custom_domains {
        // With no identification middleware too: the gate runs on every request.
        require_service::<Tenancy>(app, "tenancy").await?;
        require_service::<HostGate>(app, "host gate").await?;
    }
    if lookup::is_on(app.config())? {
        // With gated or no middleware too: a cache that cannot be built must not wait for the
        // first request or the first write.
        require_service::<dyn TenantRepository>(app, "repository").await?;
    }
    Ok(())
}

/// The driver and whether the template is configured by URL, or `None` when the connection is
/// not available.
async fn template_facts(app: &Container) -> Result<Option<(Driver, bool)>, TenancyError> {
    let manager = app.resolve::<DatabaseManager>().await?;
    let name = template_name(app.config())?;
    Ok(manager.connection(&name).ok().map(|template| {
        let is_url = matches!(template.configuration().source, Source::Url(_));
        (template.driver(), is_url)
    }))
}

fn unusable(name: String, reason: &str) -> TenancyError {
    TenancyError::Boot(BootCheckError::TemplateConnectionUnusable {
        name,
        reason: reason.to_owned(),
    })
}

/// Fails boot when a service the identification middleware or the host gate needs cannot be
/// built. The cause is
/// logged (scrubbed), never put in the error.
async fn require_service<T: ?Sized + Send + Sync + 'static>(
    app: &Container,
    service: &'static str,
) -> Result<(), TenancyError> {
    match app.resolve::<T>().await {
        Ok(_) => Ok(()),
        Err(error) => {
            let cause = scrub(&format!("{error:#}"));
            tracing::error!(
                service,
                cause,
                "a service of the identification middleware or the host gate cannot be built"
            );
            Err(BootCheckError::MiddlewareServiceUnavailable { service }.into())
        }
    }
}

fn log_warning(warning: &BootWarning) {
    match warning {
        BootWarning::UnauthorizedUntrustedResolvers { resolvers } => tracing::warn!(
            ?resolvers,
            "untrusted resolvers run without an authorizer, so any client can pick any tenant \
             (TENANCY_ALLOW_UNAUTHORIZED_UNTRUSTED_RESOLVERS_IN_DEV, for development only)"
        ),
        BootWarning::LookupCacheProcessLocal => tracing::warn!(
            "the tenant lookup cache is on a memory store, which other processes do not see: \
             use it with one process only"
        ),
        BootWarning::NoCentralDomains => tracing::warn!(
            "no central domain is configured (TENANCY_CENTRAL_DOMAINS): no host is served as the central application"
        ),
        BootWarning::CapacityBelowExpected { capacity, expected } => tracing::warn!(
            capacity,
            expected,
            "the tenant pool capacity is below the expected number of active tenants; \
             raise TENANCY_MAX_ACTIVE_POOLS or the connection budget"
        ),
    }
}
