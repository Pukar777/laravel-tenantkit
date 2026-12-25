//! An application with a gated resolver chain (subdomain, header, path) and `identify_tenant`
//! as route middleware after a real request guard or a real session guard. A membership
//! authorizer reads a central table, a spy bootstrapper counts every entry into a tenant scope
//! (only `Tenancy::run` calls it), and every user, token and membership lives in the central
//! database only: a lookup made inside a tenant scope would fail.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use laravel::Application;
use laravel::auth::{Auth, Authenticatable, Authenticate, RememberToken, UserProvider};
use laravel::container::{Inject, Registrar};
use laravel::db;
use laravel::foundation::ServiceProvider;
use laravel::hash::PasswordHash;
use laravel::http::{Next, Request, Response, middleware};
use laravel::prelude::*;
use tenantkit::tenancy;
use tenantkit::util::BoxFuture;
use tenantkit::{
    Authorization, Authorizer, Bootstrapper, ChainMode, DomainName, HeaderResolver, HostPolicy,
    Identification, PathResolver, Resolution, Resolver, ResolverChain, ScopedFuture,
    SqlTenantRepository, SubdomainResolver, SuspendedStatus, Tenancy, TenancyError, Tenant,
    TenantRepository, TenantStatus, identify_tenant,
};

use super::db::{CENTRAL, builder, migrated, seed_tenant};
use super::harness::{Harness, read_marker};

/// A host that is neither central nor a tenant, so only the header or the path can name one.
pub const API: &str = "http://api.example.test";
/// The central host.
pub const CENTRAL_HOST: &str = "app.test";

/// How the application under test is configured.
#[derive(Clone, Copy)]
pub struct Options {
    pub header: &'static str,
    pub header_priority: i32,
    pub first_match: bool,
    /// What a suspended tenant answers.
    pub suspended: SuspendedStatus,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            header: "x-tenant",
            header_priority: 10,
            first_match: false,
            suspended: SuspendedStatus::default(),
        }
    }
}

/// What the authorizer saw on one call.
#[derive(Debug)]
pub struct Call {
    pub tenant: String,
    pub central: bool,
    /// Scope entries of the whole application at the time of the call.
    pub wraps: usize,
}

/// Everything the tests observe.
#[derive(Default)]
pub struct Probe {
    /// Entries into a tenant scope.
    pub wraps: AtomicUsize,
    /// Handler runs.
    pub hits: AtomicUsize,
    /// Requests that reached the route stack of the identification.
    pub reached: AtomicUsize,
    pub calls: Mutex<Vec<Call>>,
}

impl Probe {
    pub fn wraps(&self) -> usize {
        self.wraps.load(Ordering::SeqCst)
    }

    pub fn hits(&self) -> usize {
        self.hits.load(Ordering::SeqCst)
    }

    pub fn reached(&self) -> usize {
        self.reached.load(Ordering::SeqCst)
    }

    pub fn calls(&self) -> usize {
        self.calls.lock().unwrap().len()
    }
}

struct Shared(Arc<Probe>);

struct Handoff(OnceLock<Arc<Tenancy>>);

struct Spy(Arc<Probe>);

impl Bootstrapper for Spy {
    fn name(&self) -> &'static str {
        "spy"
    }

    fn wrap<'a>(&'a self, _tenant: &'a Arc<Tenant>, inner: ScopedFuture<'a>) -> ScopedFuture<'a> {
        self.0.wraps.fetch_add(1, Ordering::SeqCst);
        inner
    }
}

#[derive(Clone, laravel::auth::Authenticatable)]
pub struct Member {
    pub id: i64,
    pub password: Option<PasswordHash>,
    pub remember_token: Option<RememberToken>,
}

impl Member {
    fn new(id: i64) -> Self {
        Self {
            id,
            password: None,
            remember_token: None,
        }
    }
}

/// The session guard's users, on the default connection.
pub struct Members;

impl UserProvider for Members {
    type User = Member;

    async fn find(&self, id: &<Member as Authenticatable>::Id) -> laravel::Result<Option<Member>> {
        let id = *id;
        let found = db::query!("SELECT id FROM users WHERE id = {id}")
            .scalar::<i64>()
            .await?;
        Ok(found.map(Member::new))
    }

    async fn find_for_login(&self, _login: &str) -> laravel::Result<Option<Member>> {
        Ok(None)
    }

    async fn update_password(&self, _user: &Member, _hash: &PasswordHash) -> laravel::Result<()> {
        Ok(())
    }

    async fn update_remember_token(&self, _user: &Member, _token: &str) -> laravel::Result<()> {
        Ok(())
    }
}

/// A real request guard: `Authorization: Bearer token-<id>`, looked up in the central table.
pub struct TokenGuard;

impl laravel::auth::RequestGuard for TokenGuard {
    type User = Member;

    async fn user(&self, request: &mut Request) -> laravel::Result<Option<Member>> {
        let Some(token) = request.bearer_token() else {
            return Ok(None);
        };
        let found = db::query!("SELECT id FROM users WHERE token = {token}")
            .scalar::<i64>()
            .await?;
        Ok(found.map(Member::new))
    }
}

/// The bearer token of user `id`.
pub fn token(id: i64) -> String {
    format!("token-{id}")
}

/// Allows a logged-in member of the tenant.
struct Membership(Arc<Probe>);

impl Authorizer for Membership {
    fn authorize<'a>(
        &'a self,
        request: &'a mut Request,
        tenant: &'a Tenant,
    ) -> BoxFuture<'a, Result<Authorization, TenancyError>> {
        Box::pin(async move {
            self.0.calls.lock().unwrap().push(Call {
                tenant: tenant.id.to_string(),
                central: tenancy::is_central(),
                wraps: self.0.wraps(),
            });
            let Some(user) = request.user::<Member>().await? else {
                return Ok(Authorization::Unauthenticated);
            };
            let (user_id, tenant_id) = (user.id, tenant.id.as_str());
            let found = db::query!(
                "SELECT COUNT(*) FROM tenant_user WHERE user_id = {user_id} AND tenant_id = {tenant_id}"
            )
            .scalar::<i64>()
            .await?;
            Ok(if found.unwrap_or(0) > 0 {
                Authorization::Allow
            } else {
                Authorization::Deny
            })
        })
    }
}

/// A resolver that logs its calls and answers `answer`.
pub struct Logging {
    name: &'static str,
    trusted: bool,
    answer: Option<&'static str>,
    log: Arc<Mutex<Vec<&'static str>>>,
}

impl Resolver for Logging {
    fn name(&self) -> &'static str {
        self.name
    }

    fn trusted(&self) -> bool {
        self.trusted
    }

    fn resolve<'a>(
        &'a self,
        _request: &'a Request,
    ) -> BoxFuture<'a, Result<Option<Resolution>, TenancyError>> {
        self.log.lock().unwrap().push(self.name);
        let tenant = self.answer.map(|id| (*super::tenant(id)).clone());
        let source = self.name;
        Box::pin(async move { Ok(tenant.map(|tenant| Resolution { tenant, source })) })
    }
}

pub fn logging(
    name: &'static str,
    trusted: bool,
    answer: Option<&'static str>,
    log: &Arc<Mutex<Vec<&'static str>>>,
) -> Arc<dyn Resolver> {
    Arc::new(Logging {
        name,
        trusted,
        answer,
        log: Arc::clone(log),
    })
}

/// Gives the same answer to everybody.
pub struct Always(pub Authorization);

impl Authorizer for Always {
    fn authorize<'a>(
        &'a self,
        _request: &'a mut Request,
        _tenant: &'a Tenant,
    ) -> BoxFuture<'a, Result<Authorization, TenancyError>> {
        let answer = self.0;
        Box::pin(async move { Ok(answer) })
    }
}

pub fn blank_request() -> Request {
    Request::from_http(
        laravel::axum::http::Request::builder()
            .uri("/")
            .body(laravel::axum::body::Body::empty())
            .unwrap(),
    )
}

/// `tenant:<id>`, `central` or `unscoped`.
pub fn scope() -> String {
    match tenancy::try_current() {
        Some(tenant) => format!("tenant:{}", tenant.id),
        None if tenancy::is_central() => "central".to_owned(),
        None => "unscoped".to_owned(),
    }
}

async fn whoami(shared: Inject<Shared>) -> String {
    shared.0.hits.fetch_add(1, Ordering::SeqCst);
    scope()
}

/// The scope and the marker row of the database the handler sees as its default connection.
async fn marker(shared: Inject<Shared>) -> laravel::Result<String> {
    shared.0.hits.fetch_add(1, Ordering::SeqCst);
    Ok(format!("{}:{}", scope(), read_marker().await?))
}

async fn login(auth: Auth<Member>, Params(id): Params<i64>) -> laravel::Result<&'static str> {
    auth.login(&Member::new(id)).await?;
    Ok("logged in")
}

#[middleware]
async fn reached(shared: Inject<Shared>, request: Request, next: Next) -> Response {
    shared.0.reached.fetch_add(1, Ordering::SeqCst);
    next.run(request).await
}

/// Test-only: puts on the request what the test client cannot send (a second header line, or
/// bytes that are not ASCII). It stands for a client that sends them itself.
#[middleware]
async fn tamper(mut request: Request, next: Next) -> Response {
    let appended = request.headers().get("x-test-append").cloned();
    if let Some(value) = appended {
        request.headers_mut().append("x-tenant", value);
    }
    if request.headers().contains_key("x-test-non-ascii") {
        let value = laravel::axum::http::HeaderValue::from_bytes(b"acm\xc3\xa9").unwrap();
        request.headers_mut().insert("x-tenant", value);
    }
    next.run(request).await
}

struct Gated {
    options: Options,
    probe: Arc<Probe>,
}

impl ServiceProvider for Gated {
    fn register(&self, app: &mut Registrar) {
        let probe = self.probe.clone();
        app.singleton(move |_| {
            let probe = probe.clone();
            async move { Ok(Shared(probe)) }
        });
        app.singleton(|_| async { Ok(Handoff(OnceLock::new())) });
        app.singleton(|_| async { Ok(Members) });
        app.singleton(|_| async { Ok(TokenGuard) });
        app.singleton_as::<Tenancy, _, _>(|container| async move {
            let handoff = container.resolve::<Handoff>().await?;
            handoff
                .0
                .get()
                .cloned()
                .ok_or_else(|| laravel::Error::msg("the test installed no tenancy runtime"))
        });
        let (options, probe) = (self.options, self.probe.clone());
        app.singleton(move |_| {
            let probe = probe.clone();
            async move { Ok(identification(options, probe)?) }
        });
        app.middleware().append(tamper);
        routes(app);
    }
}

fn routes(app: &mut Registrar) {
    app.routing().web(|route| {
        route.post("/login/{id}", login);
        route
            .prefix("/guarded")
            .middleware((Authenticate::via::<TokenGuard>(), identify_tenant))
            .group(|route| {
                route.get("/marker", marker);
                route.get("/whoami", whoami);
            });
        route
            .prefix("/optional")
            .middleware((
                Authenticate::via::<TokenGuard>().optional(),
                identify_tenant,
            ))
            .group(|route| {
                route.get("/marker", marker);
            });
        route
            .prefix("/open")
            .middleware(identify_tenant)
            .group(|route| {
                route.get("/marker", marker);
            });
        route
            .prefix("/session")
            .middleware((Authenticate, identify_tenant))
            .group(|route| {
                route.get("/marker", marker);
            });
        route
            .prefix("/{tenant}")
            .middleware((Authenticate::via::<TokenGuard>(), identify_tenant))
            .group(|route| {
                route.get("/marker", marker);
                route.get("/whoami", whoami);
            });
        tenant_fallback(route);
        // Any other path, so that the identification sees it whatever it looks like.
        route
            .middleware((reached, Authenticate::via::<TokenGuard>(), identify_tenant))
            .group(|route| {
                route.get("/", whoami);
                route.fallback(whoami);
            });
    });
}

/// Any other path under a tenant segment: the path resolver reads no other fallback.
fn tenant_fallback(route: &mut Router) {
    route
        .prefix("/{tenant}")
        .middleware((reached, Authenticate::via::<TokenGuard>(), identify_tenant))
        .group(|route| {
            route.fallback(whoami);
        });
}

fn identification(options: Options, probe: Arc<Probe>) -> Result<Identification, TenancyError> {
    let hosts = Arc::new(HostPolicy::new(vec![DomainName::parse(CENTRAL_HOST)?]));
    let repo: Arc<dyn TenantRepository> = Arc::new(SqlTenantRepository::new(CENTRAL));
    let header = HeaderResolver::try_new(repo.clone(), options.header)?;
    let chain = ResolverChain::builder()
        .resolver(
            Arc::new(SubdomainResolver::new(repo.clone(), hosts.clone())),
            0,
        )
        .resolver(Arc::new(header), options.header_priority)
        .resolver(Arc::new(PathResolver::new(repo)), 20)
        .authorizer(Arc::new(Membership(probe)))
        .build()?;
    let chain = if options.first_match {
        chain.with_mode(ChainMode::FirstMatch)
    } else {
        chain
    };
    Ok(Identification::new(chain, hosts).with_suspended_status(options.suspended))
}

/// An application with its own probe; [`probe`] reads it inside the application scope.
pub fn app(options: Options) -> Application {
    let probe = Arc::new(Probe::default());
    builder()
        .with_env("APP_DEBUG", "false")
        .with_auth(|auth, _| {
            auth.session::<Members>();
        })
        .with_providers(move |providers| {
            providers.add(Gated { options, probe });
        })
        .create()
}

/// The probe of the current application.
pub async fn probe() -> Arc<Probe> {
    laravel::container::resolve::<Shared>()
        .await
        .unwrap()
        .0
        .clone()
}

/// A tenant of the fixtures: id and status.
pub type Fixture = (&'static str, TenantStatus);

/// Migrates the central database, seeds the tenants (central rows and tenant files), the users
/// `1..=users` and the memberships `(user, tenant)`, and hands the runtime to the application.
pub async fn install(
    capacity: usize,
    app: &Application,
    tenants: &[Fixture],
    users: i64,
    members: &[(i64, &str)],
) -> Harness {
    migrated(app).await;
    db::query!("CREATE TABLE users (id INTEGER PRIMARY KEY, token TEXT NOT NULL)")
        .statement()
        .await
        .unwrap();
    db::query!("CREATE TABLE tenant_user (user_id INTEGER NOT NULL, tenant_id TEXT NOT NULL)")
        .statement()
        .await
        .unwrap();
    for id in 1..=users {
        let value = token(id);
        db::query!("INSERT INTO users (id, token) VALUES ({id}, {value})")
            .insert()
            .await
            .unwrap();
    }
    for (user, tenant) in members {
        let (user, tenant) = (*user, *tenant);
        db::query!("INSERT INTO tenant_user (user_id, tenant_id) VALUES ({user}, {tenant})")
            .insert()
            .await
            .unwrap();
    }
    let spy: Arc<dyn Bootstrapper> = Arc::new(Spy(probe().await));
    let harness = Harness::with_inner(capacity, vec![spy]);
    for (id, status) in tenants {
        seed_tenant(id, *status, &[]).await;
        harness.seed(id).await;
    }
    let handoff = laravel::container::resolve::<Handoff>().await.unwrap();
    assert!(
        handoff.0.set(harness.tenancy.clone()).is_ok(),
        "installed twice"
    );
    harness
}

/// The security fixtures: `acme` (A) and `globex` (B) are ready, `umbrella` is suspended and
/// `gone` is deleted. User 1 is a member of `acme` only (`uA`), user 2 of `globex`, user 3 of
/// `umbrella` and `gone`.
pub async fn standard(app: &Application) -> Harness {
    install(
        8,
        app,
        &[
            ("acme", TenantStatus::Ready),
            ("globex", TenantStatus::Ready),
            ("umbrella", TenantStatus::Suspended),
            ("gone", TenantStatus::Deleted),
        ],
        3,
        &[(1, "acme"), (2, "globex"), (3, "umbrella"), (3, "gone")],
    )
    .await
}
