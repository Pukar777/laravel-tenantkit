//! Applications with the host gate, the observers that see what it lets through, and a
//! repository that counts and can fail the two host lookups.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use laravel::Application;
use laravel::container::{Inject, Registrar};
use laravel::foundation::{ApplicationBuilder, ServiceProvider};
use laravel::http::header::HOST;
use laravel::http::{Next, Request, Response, middleware};
use laravel::prelude::*;
use laravel::testing::prelude::*;
use tenantkit::util::BoxFuture;
use tenantkit::{
    Bootstrapper, DomainName, Domains, NewTenant, ScopedFuture, SqlTenantRepository, TenancyError,
    TenancyServiceProvider, Tenant, TenantId, TenantRepository, TenantStatus,
};

use super::common::app::builder_without_provider;
use super::common::db::{CENTRAL, migrated, seed_tenant};
use super::common::harness::tenant_migrations;

pub const CENTRAL_URL: &str = "http://app.test/whoami";
pub const ACME: &str = "http://acme.app.test/whoami";
pub const SHOP: &str = "http://shop.example.test/whoami";
pub const UNKNOWN: &str = "http://nobody.example.test/whoami";

/// What ran behind the gate.
#[derive(Default)]
pub struct Counters {
    /// `(recorder, host)` of every global middleware run.
    pub recorded: Mutex<Vec<(&'static str, String)>>,
    /// Entries into a tenant scope.
    pub wraps: AtomicUsize,
}

impl Counters {
    pub fn recorded(&self) -> Vec<(&'static str, String)> {
        self.recorded.lock().unwrap().clone()
    }

    pub fn wraps(&self) -> usize {
        self.wraps.load(Ordering::SeqCst)
    }
}

pub struct Shared(pub Arc<Counters>);

pub async fn counters() -> Arc<Counters> {
    laravel::container::resolve::<Shared>()
        .await
        .unwrap()
        .0
        .clone()
}

pub struct Spy(pub Arc<Counters>);

impl Bootstrapper for Spy {
    fn name(&self) -> &'static str {
        "spy"
    }

    fn wrap<'a>(&'a self, _tenant: &'a Arc<Tenant>, inner: ScopedFuture<'a>) -> ScopedFuture<'a> {
        self.0.wraps.fetch_add(1, Ordering::SeqCst);
        inner
    }
}

fn record(shared: &Shared, name: &'static str, request: &Request) {
    let host = request.host();
    shared.0.recorded.lock().unwrap().push((name, host));
}

#[middleware]
pub async fn record_prepended(shared: Inject<Shared>, request: Request, next: Next) -> Response {
    record(&shared, "prepended", &request);
    next.run(request).await
}

#[middleware]
pub async fn record_appended(shared: Inject<Shared>, request: Request, next: Next) -> Response {
    record(&shared, "appended", &request);
    next.run(request).await
}

#[middleware]
pub async fn record_late(shared: Inject<Shared>, request: Request, next: Next) -> Response {
    record(&shared, "late", &request);
    next.run(request).await
}

/// Changes the host of a request as its `x-tamper-*` headers say, as a careless middleware
/// could. `x-tamper-forwarded` changes what `Request::host` reports and nothing else does, so
/// only a check of that difference can see it.
#[middleware]
pub async fn tamper(mut request: Request, next: Next) -> Response {
    let wanted = |request: &Request, name: &str| {
        let value = request.headers().get(name)?;
        Some(value.clone())
    };
    if wanted(&request, "x-tamper-drop-host").is_some() {
        request.headers_mut().remove(HOST);
    }
    if let Some(value) = wanted(&request, "x-tamper-host") {
        request.headers_mut().insert(HOST, value);
    }
    if let Some(value) = wanted(&request, "x-tamper-extra-host") {
        request.headers_mut().append(HOST, value);
    }
    // The kernel has already taken this header from the client, who is no trusted proxy.
    if let Some(value) = wanted(&request, "x-tamper-forwarded") {
        request.headers_mut().insert("x-forwarded-host", value);
    }
    next.run(request).await
}

/// The counters, and the middleware of a provider that is added **before** tenancy.
pub struct Earlier(pub Arc<Counters>);

impl ServiceProvider for Earlier {
    fn register(&self, app: &mut Registrar) {
        let counters = self.0.clone();
        app.singleton(move |_| {
            let counters = counters.clone();
            async move { Ok(Shared(counters)) }
        });
        app.middleware()
            .prepend(record_prepended)
            .append(record_appended);
        app.routing().web(routes);
    }
}

fn routes(route: &mut Router) {
    route.get("/where", where_am_i);
}

/// The scope, and the root of a generated link.
async fn where_am_i() -> String {
    format!("{} {}", super::common::app::scope(), laravel::url::to(""))
}

/// The base builder: no provider yet, `APP_URL` on the central host, plain error pages.
pub fn base() -> ApplicationBuilder {
    builder_without_provider()
        .with_env("APP_DEBUG", "false")
        .with_env("APP_URL", "http://app.test")
}

pub fn provider() -> TenancyServiceProvider {
    TenancyServiceProvider::new(tenant_migrations())
}

/// [`base`] with the observers and, after them, the provider `configure` makes.
pub fn with_provider(
    configure: impl FnOnce(TenancyServiceProvider) -> TenancyServiceProvider + 'static,
) -> ApplicationBuilder {
    let counters = Arc::new(Counters::default());
    base().with_providers(move |providers| {
        providers.add(Earlier(counters.clone()));
        providers.add(configure(provider().bootstrapper(Spy(counters.clone()))));
    })
}

/// The application with custom domains.
pub fn gated() -> ApplicationBuilder {
    with_provider(TenancyServiceProvider::custom_domains)
}

pub fn create() -> Application {
    gated().create()
}

pub fn production() -> Application {
    gated().with_env("APP_ENV", "production").create()
}

/// The status and the text of a GET. It asks for JSON, so that an error shows its message and
/// not only the status page.
pub async fn get(app: &Application, url: &str) -> (u16, String) {
    let response = app.get(url).header("accept", "application/json").await;
    (response.status().as_u16(), response.text())
}

/// The status of a GET of `url` with one more header.
pub async fn status_with(app: &Application, url: &str, name: &str, value: &str) -> u16 {
    app.get(url).header(name, value).await.status().as_u16()
}

/// Whether the answer is the gate's refusal.
pub fn refused(answer: &(u16, String)) -> bool {
    answer.0 == 400 && answer.1.contains("Bad request.")
}

pub fn id(value: &str) -> TenantId {
    TenantId::parse(value).unwrap()
}

pub fn domain(value: &str) -> DomainName {
    DomainName::parse(value).unwrap()
}

/// `acme` (with `shop.example.test`) and `globex` (with `store.example.test`), both `ready`.
pub async fn seed_two(app: &Application) {
    migrated(app).await;
    seed_tenant("acme", TenantStatus::Ready, &["shop.example.test"]).await;
    seed_tenant("globex", TenantStatus::Ready, &["store.example.test"]).await;
}

pub async fn domains() -> Arc<Domains> {
    laravel::container::resolve::<Domains>()
        .await
        .unwrap()
        .into()
}

/// What the counting repository was asked, and whether it is broken.
#[derive(Default)]
pub struct Asked {
    pub finds: AtomicUsize,
    pub domains: AtomicUsize,
    pub broken: AtomicBool,
}

impl Asked {
    pub fn lookups(&self) -> usize {
        self.finds.load(Ordering::SeqCst) + self.domains.load(Ordering::SeqCst)
    }

    fn answer(&self) -> Result<(), TenancyError> {
        match self.broken.load(Ordering::SeqCst) {
            true => Err(TenancyError::Database(
                "the central database is down".to_owned(),
            )),
            false => Ok(()),
        }
    }
}

struct Counting {
    inner: SqlTenantRepository,
    asked: Arc<Asked>,
}

impl TenantRepository for Counting {
    fn find<'a>(&'a self, id: &'a TenantId) -> BoxFuture<'a, Result<Option<Tenant>, TenancyError>> {
        self.asked.finds.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move {
            self.asked.answer()?;
            self.inner.find(id).await
        })
    }

    fn find_by_domain<'a>(
        &'a self,
        domain: &'a DomainName,
    ) -> BoxFuture<'a, Result<Option<Tenant>, TenancyError>> {
        self.asked.domains.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move {
            self.asked.answer()?;
            self.inner.find_by_domain(domain).await
        })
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
}

/// `builder` with the counting repository over the provider's.
pub fn counting(builder: ApplicationBuilder, asked: &Arc<Asked>) -> ApplicationBuilder {
    let asked = asked.clone();
    builder.with_services(move |app| {
        app.singleton_as::<dyn TenantRepository, _, _>(move |_| {
            let asked = asked.clone();
            async move {
                let repository: Arc<dyn TenantRepository> = Arc::new(Counting {
                    inner: SqlTenantRepository::new(CENTRAL),
                    asked,
                });
                Ok(repository)
            }
        });
    })
}
