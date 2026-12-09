# M1 plan: core plus database-per-tenant (PostgreSQL and SQLite), v0.1

Author: Planner (Sonnet high). Date: 2026-12-08. Status: APPROVED by the orchestrator 2026-12-08. R1-R10 accepted; Q1-Q13 planner defaults accepted; R4 tightened and Q14 added (see those rows). ADR-0003 and ADR-0005 amended to match.
Inputs: `M1-00-planning.md` (16 binding decisions), ADRs 0001-0009, `docs/research/spike-results.md`, `docs/spec/security-scenarios.md`, the framework source at `REG` (see §6).
Briefs: `M1-01-core-types.md` ... `M1-08-docs-release-readiness.md`, then `M1-09-agent-kit.md` (added 2026-12-09 at the owner's request), in this directory. Each brief is self-contained.

`REG` = `~/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f`. Every `file:line` below is relative to it.

## 0. What M1 delivers

A `tenantkit` crate that, with one provider and one tenant migration set, gives a Laravel Rust app:

1. `tenancy::run / central / current / spawn` with a Tokio task-local as the source of truth (ADR-0002).
2. A bootstrapper chain that wraps the tenant's future: `Database` (`using_connection`) and `ContextCarrier` (drop-guarded `add_hidden`) (ADR-0003).
3. A bounded, validated registry of runtime tenant connections (`tenant:<id>`), with an LRU cap computed from a connection budget (ADR-0005).
4. PostgreSQL and SQLite provisioning, tenant migrations with a per-tenant lock, and central `tenants` and `domains` tables.
5. `Subdomain` and `Domain` resolvers, a resolver chain with conflict detection, and the identification middleware that wraps `next.run(request)` in `tenancy::run` (ADR-0006, M1 subset).
6. `TenancyServiceProvider`, the typed `TenancyConfig` section, boot checks that stop an unsafe configuration, and the commands `tenants:create`, `tenants:list`, `tenants:migrate`.
7. A testbed TaskBoard (database-per-tenant) where SEC-04, SEC-05 and SEC-11 pass on `db-pg` and `db-sqlite`.

## 1. Refinements and disagreements with the binding decisions

The decisions stay as written. These are the places where the framework forced a refinement. Each is one sentence for the orchestrator to accept or reject. The planner did not silently change any decision.

| # | Decision | Refinement | Why |
|---|---|---|---|
| R1 | 1 ("compiles with any feature set"), 14 | The framework's `database` feature **does not compile without a driver feature** (verified: `cargo check` of `laravel-rust` with `features = ["database"]` fails with 57 errors in `laravel-rust-database`). Every tenantkit module that touches `laravel::db` is therefore gated by `cfg(any(feature = "postgres", feature = "mysql", feature = "sqlite"))` through one internal macro `cfg_db!`. With no driver feature the crate still compiles (pure types, context, resolver traits, config) and exposes no DB API. Integration tests that need a database set `required-features = ["sqlite"]`. | `make test-features` builds each driver alone, and `--no-default-features` must not break. |
| R2 | 10 / ADR-0003 | The `Bootstrapper` trait is **one non-generic method** `wrap(&self, tenant, inner) -> ScopedFuture` with `ScopedFuture = Pin<Box<dyn Future<Output = Result<(), TenancyError>> + Send>>`. The user's output is moved through a slot that `Tenancy::run` owns. The ADR sketch's `prepare` + generic `scope<T>` cannot be a trait object (generic method), and a prepare/scope split races with LRU eviction (the pool could be evicted between the two calls). Folding "prepare" into `wrap` lets `Database::wrap` take the connection lease and register the pool in one critical section. | Dyn-compatibility and SEC-11. |
| R3 | 8 | Tenant migrations take the **lock on the admin (template) connection** for PostgreSQL: one central-side transaction holding `pg_advisory_xact_lock(key)` for the whole run. This avoids the session-level advisory lock problem (a pooled connection cannot be trusted to still hold a session lock). SQLite uses a `<file>.lock` file with `std::fs::File::try_lock` (stable since Rust 1.89; the framework itself uses it at `laravel-rust-database-0.2.0/src/db/migrations/refresh.rs:309`). | Same decision, concrete mechanism. |
| R4 | 9 | In production the framework's `TrustHosts` rejects any host not under `APP_URL` with 400 **before** our middleware runs, so a `Domain` (custom domain) resolver in production cannot work until the M2 `domain_gate`. M1 does **not** touch `trust_hosts`. The identification middleware is **appended** (after `TrustHosts`) and is itself fail-closed: any non-central host that does not resolve is 404, never central. The quickstart tells apps that want custom domains in production before M2 to add those domains to `trust_hosts([...])` explicitly. **Orchestrator amendment:** the docs must not recommend `trust_hosts(["*"])` before the M2 `domain_gate`; it is only safe while the identification middleware is installed and central domains are configured, and a misconfiguration would silently open host-header injection. | Spike S6; the gate is M2. |
| R5 | 2, 4 | `tenancy::run` does **not** check the tenant's status. `tenants:create` must enter a `provisioning` tenant to migrate it. The status gate (ready only; 503 otherwise, 404 for deleted) lives in the identification middleware (M1-05). M2 adds the same gate to the job middleware. | Provisioning needs `run`. |
| R6 | ADR-0005 | `Provisioner` has `create`, `exists`, `destroy` in M1. `create_user` (per-tenant DB roles) is M2 with credentials overrides. Destructive `destroy` needs a `DropConfirmation` token and `allow_destructive`. Events are M2 (no event types in M1). | Decision 6 lists database or file only. |
| R7 | SEC-11 | In M1 the target of a tenant connection is derived only from the tenant id and the template. "Credentials rotated" is therefore covered at package level by a fake `TargetResolver` that changes the target for one tenant, and in the testbed by drop and re-provision. Real per-tenant credentials are M2. | Decision 6 has no per-tenant overrides. |
| R8 | 15 | Testbed tests for M1 live in `app/tests/` (in-process, through the real middleware pipeline and, for client disconnect, a real server socket). The `e2e/` tree of the testbed plan §5 starts in M2. | `e2e/` has only a README today, and the in-process path already exercises the full stack. |
| R9 | 12 | `tenants:migrate` stops at the first failing tenant and exits 1 in M1. `--concurrency` and `--continue-on-error` (ADR-0005) are M2. | Decision 12 lists `--tenant` only. |
| R10 | 11 | The boot check on the three connection pins applies only when the **driver in use is `database`** (default queue connection, default cache store and the `database` cache store, session driver). With `QUEUE_CONNECTION=sync`, `CACHE_STORE=memory`, `SESSION_DRIVER=memory` (the `for_testing` fallbacks, `REG/laravel-rust-0.2.0/src/foundation/mod.rs:430-443`) nothing needs pinning. | Otherwise package tests could not boot. |

## 2. Module layout

All paths under `crates/tenantkit/`. `cfg_db!` means the module is compiled only with a driver feature (R1).

```
Cargo.toml                         deps in §7; per-driver features forward to laravel and laravel_database
build.rs                           println!("cargo::rerun-if-changed=database/migrations");  (framework requirement)
database/migrations/               central migrations (compiled by laravel::db::migrations!)
  2026_12_08_000001_tenantkit_create_tenants_table.rs
  2026_12_08_000002_tenantkit_create_domains_table.rs
src/
  lib.rs                           docs, #![forbid(unsafe_code)], module tree, re-exports, cfg_db! macro
  util.rs                          BoxFuture alias, fnv1a64
  error.rs                         TenancyError (Status), BootCheckError
  id.rs                            TenantId
  domain.rs                        DomainName
  status.rs                        TenantStatus, Strategy
  tenant.rs                        Tenant, NewTenant, TenantRef
  naming.rs                        connection_name, database_name, sqlite_file_name, advisory_lock_key
  config.rs                        TenancyConfig (derive Section), ConnectionBudget
  bootstrap.rs                     Bootstrapper, ScopedFuture
  carrier.rs                       ContextCarrier, CarrierGuard, CARRIER_KEY
  tenancy.rs                       Tenancy runtime, free fns run/central/current/try_current/is_central/spawn
  cfg_db! {
    repository/mod.rs              TenantRepository trait
    repository/sql.rs              SqlTenantRepository
    migrations.rs                  central_migrations()
    registry/mod.rs                ConnectionRegistry, Lease, ConnectionSink, TargetResolver, TenantTarget
    registry/ledger.rs             Ledger (pure LRU bookkeeping)
    registry/fingerprint.rs        Fingerprint
    registry/targets.rs            TemplateTargets (builds the pg URL / sqlite options per tenant)
    database.rs                    DatabaseBootstrapper
    provision/mod.rs               Provisioner trait, DropConfirmation, Provisioning service
    provision/postgres.rs          PostgresProvisioner            (cfg feature = "postgres")
    provision/sqlite.rs            SqliteProvisioner              (cfg feature = "sqlite")
    migrate.rs                     TenantMigrator, MigrationLock, PgAdvisoryLock, SqliteFileLock
    identify/mod.rs                Identification, Identified
    identify/host.rs               HostPolicy, normalize_host
    identify/resolver.rs           Resolver, Resolution
    identify/subdomain.rs          SubdomainResolver
    identify/domain.rs             DomainResolver
    identify/chain.rs              ResolverChain, ChainMode
    identify/middleware.rs         identify_tenant (#[middleware])
    boot_check.rs                  run_boot_checks
    provider.rs                    TenancyServiceProvider
    commands/mod.rs, create.rs, list.rs, migrate.rs
  }
tests/                             integration tests (sqlite), see each brief
```

Public path convention (decision 2): free functions live in `tenantkit::tenancy` (`tenantkit::tenancy::run(..)`). Types are re-exported at the crate root (`tenantkit::Tenant`, `tenantkit::TenantId`, ...).

## 3. Public API (complete, with signatures)

The executors use exactly these names. Signatures that mention `BoxFuture` use the alias in `util.rs`:
`pub type BoxFuture<'a, T> = std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send + 'a>>;`

### 3.1 M1-01: core types

```rust
// id.rs
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]   // Debug and Display print the id
pub struct TenantId(String);
impl TenantId {
    pub const MIN_LEN: usize = 3;
    pub const MAX_LEN: usize = 40;
    pub fn parse(value: &str) -> Result<Self, TenancyError>;      // ^[a-z][a-z0-9_]{2,39}$, no normalisation
    pub fn as_str(&self) -> &str;
}
impl std::str::FromStr for TenantId { type Err = TenancyError; }
impl TryFrom<String> for TenantId { type Error = TenancyError; }
impl AsRef<str> for TenantId;  impl std::fmt::Display for TenantId;
impl serde::Serialize for TenantId;          // as a string
impl<'de> serde::Deserialize<'de> for TenantId;   // validates through parse

// domain.rs
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub struct DomainName(String);
impl DomainName {
    pub fn parse(value: &str) -> Result<Self, TenancyError>;   // lowercases ASCII, drops ONE trailing dot, LDH labels, label <= 63, total <= 253, no port, no wildcard, no IDN (punycode only)
    pub fn as_str(&self) -> &str;
    pub fn is_subdomain_of(&self, parent: &DomainName) -> bool;   // strict: "a.b.test" of "b.test" true, "b.test" of "b.test" false
}
impl FromStr, TryFrom<String>, AsRef<str>, Display, Serialize, Deserialize for DomainName (same rules as TenantId)

// status.rs
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TenantStatus { Pending, Provisioning, Ready, Suspended, Failed, Deleted }
impl TenantStatus {
    pub const fn as_str(self) -> &'static str;
    pub const fn can_transition_to(self, next: TenantStatus) -> bool;   // table below
    pub const fn is_ready(self) -> bool;
}
impl FromStr for TenantStatus { type Err = TenancyError; }  impl Display;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Strategy { Database }
impl Strategy { pub const fn as_str(self) -> &'static str; }  impl FromStr; impl Display;

// tenant.rs
#[derive(Clone, Debug)]
pub struct Tenant {
    pub id: TenantId,
    pub status: TenantStatus,
    pub strategy: Strategy,
    pub data: serde_json::Value,                       // JSON object, "{}" by default
    pub created_at: laravel::time::Timestamp,
}
#[derive(Clone, Debug)]
pub struct NewTenant { pub id: TenantId, pub strategy: Strategy, pub data: serde_json::Value }
impl NewTenant { pub fn new(id: TenantId) -> Self;  /* strategy Database, data {} */ }

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TenantRef { pub id: TenantId, pub strategy: Strategy }
impl From<&Tenant> for TenantRef;
```

Status transition table (`can_transition_to`; everything not listed is `false`, a status never transitions to itself):

| from | to |
|---|---|
| pending | provisioning, deleted |
| provisioning | ready, failed |
| failed | provisioning, deleted |
| ready | suspended, deleted |
| suspended | ready, deleted |
| deleted | none |

```rust
// error.rs
#[derive(Debug, thiserror::Error, laravel::errors::Status)]
#[non_exhaustive]
pub enum TenancyError {
    #[error("no tenant is in scope")]                                   NoTenant,                         // 500
    #[error("invalid tenant id: {reason}")] #[status(422)]              InvalidTenantId { reason: &'static str },
    #[error("invalid domain name: {reason}")] #[status(422)]            InvalidDomain { reason: &'static str },
    #[error("invalid tenant status")] #[status(422)]                    InvalidStatus,
    #[error("not found")] #[status(404)]                                TenantNotFound,                   // generic text on purpose
    #[error("service unavailable")] #[status(503)]                      TenantUnavailable { status: TenantStatus },
    #[error("ambiguous tenant identification")] #[status(400)]          AmbiguousTenant { sources: Vec<&'static str> },
    #[error("tenant already exists")] #[status(409)]                    AlreadyExists,
    #[error("domain is already in use")] #[status(409)]                 DomainTaken,
    #[error("conflicting concurrent change")] #[status(409)]            Conflict,
    #[error("invalid status transition")]                               InvalidTransition { from: TenantStatus, to: TenantStatus }, // 500 (logic error)
    #[error("database error: {0}")]                                     Database(String),                 // 500
    #[error("provisioning failed: {0}")]                                Provisioning(String),             // 500
    #[error("tenant migration failed: {0}")]                            Migration(String),                // 500
    #[error("connection registry error: {0}")]                          Registry(String),                 // 500
    #[error("unsupported: {0}")]                                        Unsupported(String),              // 500
    #[error("configuration error: {0}")]                                Config(String),                   // 500
    #[error(transparent)]                                               Boot(#[from] BootCheckError),     // 500
}
impl From<laravel::Error> for TenancyError { /* Database(format!("{error:#}")) */ }   // laravel::Error is not std::error::Error, so no #[from]
```
Rules: variants without `#[status]` are 500 (the derive's default, `REG/laravel-rust-0.2.0/docs/errors.md:126`). Only 4xx messages reach the client (`REG/laravel-rust-core-0.2.0/src/error.rs:698-700`), so every 4xx `#[error]` text is generic and never contains an id, a host, a path or a SQL fragment. 5xx messages go to logs and to the CLI only. No error may format a connection URL.

```rust
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum BootCheckError {
    #[error("the central connection `{name}` is not defined; set TENANCY_CENTRAL_CONNECTION or define the default connection")]
    CentralConnectionMissing { name: String },
    #[error("the default database connection is `{default}` but the central connection is `{central}`; set DB_CONNECTION={central}")]
    DefaultConnectionNotCentral { default: String, central: String },
    #[error("the database queue connection `{queue}` must set DB_QUEUE_CONNECTION={central} explicitly (found {found:?})")]
    QueueConnectionNotCentral { queue: String, found: Option<String>, central: String },
    #[error("the database cache store `{store}` must set DB_CACHE_CONNECTION={central} explicitly (found {found:?})")]
    CacheConnectionNotCentral { store: String, found: Option<String>, central: String },
    #[error("the database session driver must set SESSION_CONNECTION={central} explicitly (found {found:?})")]
    SessionConnectionNotCentral { found: Option<String>, central: String },
    #[error("tenant migrations are registered on the application ({names:?}); pass them to TenancyServiceProvider::new instead of with_migrations")]
    TenantMigrationsRegisteredOnApp { names: Vec<String> },
    #[error("the template connection `{name}` is not usable for tenant provisioning: {reason}")]
    TemplateConnectionUnusable { name: String, reason: String },
}

// config.rs
#[derive(Debug, Clone, laravel::config::Section)]     // Section derives Default; do not derive Default
pub struct TenancyConfig {
    #[env("TENANCY_CENTRAL_CONNECTION")]                         pub central_connection: Option<String>,
    #[env("TENANCY_TEMPLATE_CONNECTION")]                        pub template_connection: Option<String>,
    #[env("TENANCY_CENTRAL_DOMAINS", separator = ",")]           pub central_domains: Vec<String>,
    #[env("TENANCY_POOL_MAX_CONNECTIONS", default = 2)]          pub pool_max_connections: u32,
    #[env("TENANCY_POOL_IDLE_TIMEOUT", seconds, default = 60)]   pub pool_idle_timeout: laravel::time::ExactDuration,
    #[env("TENANCY_MAX_ACTIVE_POOLS")]                           pub max_active_pools: Option<usize>,
    #[env("TENANCY_SERVER_MAX_CONNECTIONS", default = 100)]      pub server_max_connections: u32,
    #[env("TENANCY_RESERVED_CONNECTIONS", default = 3)]          pub reserved_connections: u32,
    #[env("TENANCY_INSTANCES", default = 1)]                     pub instances: u32,
    #[env("TENANCY_EXPECTED_ACTIVE_TENANTS")]                    pub expected_active_tenants: Option<usize>,
    #[env("TENANCY_SQLITE_DIRECTORY", default = "tenants")]      pub sqlite_directory: String,   // under storage_path
    #[env("TENANCY_ALLOW_DESTRUCTIVE", default = false)]         pub allow_destructive: bool,
    #[env("TENANCY_INSTALL_MIDDLEWARE", default = true)]         pub install_middleware: bool,
}
impl TenancyConfig {
    pub fn central_connection_name<'a>(&'a self, database_default: &'a str) -> &'a str;
    pub fn template_connection_name<'a>(&'a self, database_default: &'a str) -> &'a str;   // template defaults to central
    pub fn budget(&self) -> ConnectionBudget;
    pub fn capacity(&self) -> usize;                    // max_active_pools or budget().capacity()
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConnectionBudget { pub server_max_connections: u32, pub reserved: u32, pub instances: u32, pub per_tenant: u32 }
impl ConnectionBudget {
    /// floor(0.8 * (server_max - reserved) / (instances * per_tenant)), computed with integers as
    /// (8 * (max - reserved)) / (10 * instances * per_tenant), saturating, never below 1.
    pub const fn capacity(&self) -> usize;
}
```
Default capacity for stock Postgres: `8*97/(10*1*2) = 38` (ADR-0005).

```rust
// naming.rs
pub const CONNECTION_PREFIX: &str = "tenant:";
pub fn connection_name(id: &TenantId) -> String;            // "tenant:<id>"
pub fn database_name(id: &TenantId) -> String;              // "tenant_<id>"   (<= 47 chars, valid unquoted PG identifier)
pub fn sqlite_file_name(id: &TenantId) -> String;           // "<id>.sqlite"
pub fn advisory_lock_key(id: &TenantId) -> i64;             // fnv1a64("tenantkit:migrate:<id>") as i64
// util.rs
pub fn fnv1a64(bytes: &[u8]) -> u64;
```

### 3.2 M1-02: context and bootstrappers

```rust
// bootstrap.rs
pub type ScopedFuture<'a> = BoxFuture<'a, Result<(), TenancyError>>;
pub trait Bootstrapper: Send + Sync + 'static {
    fn name(&self) -> &'static str;
    /// Run `inner` with this subsystem scoped to `tenant`. If the layer cannot be entered it returns
    /// Err and never polls `inner`. Only task-locals and drop-guarded writes are allowed here.
    fn wrap<'a>(&'a self, tenant: &'a std::sync::Arc<Tenant>, inner: ScopedFuture<'a>) -> ScopedFuture<'a>;
}

// carrier.rs
pub const CARRIER_KEY: &str = "tenantkit.tenant";
pub struct ContextCarrier;                          // implements Bootstrapper
impl ContextCarrier {
    pub fn carried() -> Option<TenantRef>;          // None outside a laravel Context
    pub fn enter(tenant: &TenantRef) -> CarrierGuard;
    pub fn clear() -> CarrierGuard;                 // used by Tenancy::central
}
pub struct CarrierGuard { /* previous: Option<TenantRef>, active: bool */ }   // Drop restores; safe with no Context

// tenancy.rs
pub struct Tenancy { /* central connection name, Vec<Arc<dyn Bootstrapper>> */ }
impl Tenancy {
    pub fn new(central_connection: impl Into<String>, bootstrappers: Vec<std::sync::Arc<dyn Bootstrapper>>) -> Self;
    pub fn central_connection(&self) -> &str;
    pub fn bootstrapper_names(&self) -> Vec<&'static str>;
    pub async fn run<F>(&self, tenant: std::sync::Arc<Tenant>, fut: F) -> Result<F::Output, TenancyError>
        where F: std::future::Future + Send, F::Output: Send;
    pub async fn central<F>(&self, fut: F) -> Result<F::Output, TenancyError>
        where F: std::future::Future + Send, F::Output: Send;
}
// free functions in the same module (tenantkit::tenancy)
pub async fn run<F>(tenant: Arc<Tenant>, fut: F) -> Result<F::Output, TenancyError>;      // resolves Tenancy from the app container, then Tenancy::run
pub async fn central<F>(fut: F) -> Result<F::Output, TenancyError>;
pub fn current() -> Result<Arc<Tenant>, TenancyError>;       // Err(NoTenant) outside run and inside central
pub fn try_current() -> Option<Arc<Tenant>>;
pub fn is_central() -> bool;                                 // true only inside central(..)
pub fn spawn<F>(fut: F) -> tokio::task::JoinHandle<F::Output>
    where F: Future + Send + 'static, F::Output: Send + 'static;    // laravel::task::spawn + re-enter the caller's scope
```
Semantics (binding for the executor and the tests):

- The task-local is `enum Scope { Tenant(Arc<Tenant>), Central }`, declared with `tokio::task_local!`. Unset means "no scope".
- `Tenancy::run`: set the task-local **outermost**, then nest the layers so the first bootstrapper is the outermost layer, with the user's future innermost. The user's output goes through a slot owned by `run`. If any layer returns `Err`, the user's future is never polled and `run` returns that error. Nesting restores the previous scope on exit, on panic and on cancel because the scope is the future.
- `Tenancy::central`: `Scope::Central` plus `db::using_connection(self.central_connection, fut)` plus `ContextCarrier::clear()` guard. It runs no other bootstrapper.
- `current()` never returns a default (INV-1, INV-2). `Scope::Central` and "unset" are both `Err(NoTenant)`.
- `spawn` captures the caller's scope (a clone of the `Scope`) and spawns with `laravel::task::spawn(SCOPE.scope(scope, fut))`. With no scope it is exactly `laravel::task::spawn`. It panics outside a laravel Context, as `laravel::task::spawn` does (`REG/laravel-rust-core-0.2.0/src/task.rs:200-212`). `laravel::task::spawn` already carries the `using_connection` override (spike S3), so only the task-local needs re-entering.
- `ContextCarrier`: `enter` reads the previous `get_hidden::<TenantRef>(CARRIER_KEY)`, writes the new one with `add_hidden`, and the guard's `Drop` restores the previous value (or `forget_hidden`). Both the write and the restore are guarded with `laravel::context::Context::current().is_some()` (the context helpers panic outside a Context, `REG/laravel-rust-core-0.2.0/src/context/values.rs:61`). The guard is stored inside the wrapped future so a panic, early return or cancellation drops it.

### 3.3 M1-03: central migrations and repository

```rust
// repository/mod.rs
pub trait TenantRepository: Send + Sync + 'static {
    fn find<'a>(&'a self, id: &'a TenantId) -> BoxFuture<'a, Result<Option<Tenant>, TenancyError>>;
    fn find_by_domain<'a>(&'a self, domain: &'a DomainName) -> BoxFuture<'a, Result<Option<Tenant>, TenancyError>>;
    fn all(&self) -> BoxFuture<'_, Result<Vec<Tenant>, TenancyError>>;                       // ordered by id
    fn domains_of<'a>(&'a self, id: &'a TenantId) -> BoxFuture<'a, Result<Vec<DomainName>, TenancyError>>;
    /// One central transaction: insert the tenant as `pending` and its domains.
    /// Errors: AlreadyExists (id taken), DomainTaken (a domain is taken). Nothing is written on error.
    fn create<'a>(&'a self, tenant: &'a NewTenant, domains: &'a [DomainName]) -> BoxFuture<'a, Result<Tenant, TenancyError>>;
    fn add_domain<'a>(&'a self, id: &'a TenantId, domain: &'a DomainName) -> BoxFuture<'a, Result<(), TenancyError>>;
    /// Compare-and-set: `UPDATE ... WHERE id = ? AND status = ?`. Ok(true) when one row changed.
    /// Refuses (InvalidTransition) a pair that `can_transition_to` forbids, before touching the database.
    fn transition<'a>(&'a self, id: &'a TenantId, from: TenantStatus, to: TenantStatus) -> BoxFuture<'a, Result<bool, TenancyError>>;
}
// repository/sql.rs
pub struct SqlTenantRepository { /* central connection name */ }
impl SqlTenantRepository { pub fn new(central_connection: impl Into<String>) -> Self; }
// migrations.rs
laravel::db::migrations!(fn central_migrations = "database/migrations");   // pub(crate) fn re-exported as pub fn central_migrations() -> laravel::db::Migrations
```
Every query uses `db::query!(central, ..)` with an **explicit** `db::connection(&self.central)?` handle (never the default), so the repository works inside a tenant scope.

### 3.4 M1-04: registry, Database bootstrapper, provisioning, migrator

```rust
// registry
#[derive(Clone, PartialEq, Eq)]   // Debug redacts
pub struct Fingerprint { descriptor: String /* non secret: "pg:<db>@<host>:<port>" or "sqlite:<abs path>" */, credentials: u64 /* hash of userinfo, 0 when none */ }
pub struct TenantTarget { pub config: laravel::config::database::ConnectionConfig, pub fingerprint: Fingerprint }
pub trait TargetResolver: Send + Sync + 'static { fn target(&self, tenant: &Tenant) -> Result<TenantTarget, TenancyError>; }
pub trait ConnectionSink: Send + Sync + 'static {
    fn add(&self, name: &str, config: laravel::config::database::ConnectionConfig);
    fn remove(&self, name: &str, close_now: bool);                  // for DatabaseManager: remove_connection(name); when close_now, disconnect(name) first (eviction passes false, forget passes true)
}
impl ConnectionSink for laravel::db::DatabaseManager;
pub struct TemplateTargets { /* template driver, template URL (pg), sqlite dir, pool settings */ }
impl TemplateTargets {
    pub fn new(template: &laravel::db::AnyConnection, config: &TenancyConfig, sqlite_dir: std::path::PathBuf) -> Result<Self, TenancyError>;
}
impl TargetResolver for TemplateTargets;

pub struct ConnectionRegistry { /* Mutex<Ledger>, sink, targets, capacity */ }
impl ConnectionRegistry {
    pub fn new(sink: Arc<dyn ConnectionSink>, targets: Arc<dyn TargetResolver>, capacity: usize) -> Self;
    /// Validate or (re)register `tenant`'s pool and take an in-flight lease, atomically.
    /// Hit with equal fingerprint: touch + lease. Miss: add + lease, then evict down to capacity.
    /// Hit with a different fingerprint: remove, add, lease (SEC-11).
    pub fn ensure(&self, tenant: &Tenant) -> Result<Lease, TenancyError>;
    pub fn forget(&self, id: &TenantId);                 // remove even if leased; in-flight handles keep working
    pub fn contains(&self, id: &TenantId) -> bool;
    pub fn len(&self) -> usize;
    pub fn capacity(&self) -> usize;
}
pub struct Lease { /* name, Arc<AtomicUsize> */ }
impl Lease { pub fn connection_name(&self) -> &str; }   // Drop decrements in-flight

// database.rs
pub struct DatabaseBootstrapper { /* Arc<ConnectionRegistry> */ }
impl DatabaseBootstrapper { pub fn new(registry: Arc<ConnectionRegistry>) -> Self; }   // impl Bootstrapper, name "database"

// provision
pub trait Provisioner: Send + Sync + 'static {
    fn driver(&self) -> laravel::db::Driver;
    fn create<'a>(&'a self, tenant: &'a Tenant) -> BoxFuture<'a, Result<(), TenancyError>>;                 // idempotent
    fn exists<'a>(&'a self, tenant: &'a Tenant) -> BoxFuture<'a, Result<bool, TenancyError>>;
    fn destroy<'a>(&'a self, tenant: &'a Tenant, confirm: &'a DropConfirmation) -> BoxFuture<'a, Result<(), TenancyError>>;
}
pub struct DropConfirmation(TenantId);
impl DropConfirmation { pub fn for_tenant(id: &TenantId) -> Self; pub fn matches(&self, id: &TenantId) -> bool; }
#[cfg(feature = "postgres")] pub struct PostgresProvisioner;   // new(admin: laravel::db::AnyConnection)
#[cfg(feature = "sqlite")]   pub struct SqliteProvisioner;     // new(dir: PathBuf)

pub struct Provisioning { /* repo, provisioner, migrator, registry, allow_destructive */ }
impl Provisioning {
    /// pending -> provisioning -> (create, migrate) -> ready | failed. Resumes pending or failed tenants.
    pub async fn create(&self, request: CreateTenant) -> Result<Tenant, TenancyError>;
    /// Evicts the pool first, then Provisioner::destroy. Refused unless allow_destructive and the confirm token matches.
    pub async fn destroy(&self, tenant: &Tenant, confirm: &DropConfirmation) -> Result<(), TenancyError>;
}
pub struct CreateTenant { pub id: TenantId, pub domains: Vec<DomainName>, pub data: serde_json::Value }

// migrate.rs
pub trait MigrationLock: Send + Sync + 'static {
    /// Run `work` while holding the per-tenant lock; release on every path.
    fn guard<'a>(&'a self, tenant: &'a Tenant, work: BoxFuture<'a, Result<usize, TenancyError>>) -> BoxFuture<'a, Result<usize, TenancyError>>;
}
pub struct PgAdvisoryLock;      // new(admin: AnyConnection, timeout: Duration); one transaction on `admin` polling pg_try_advisory_xact_lock until the timeout (Conflict)
pub struct SqliteFileLock;      // new(dir: PathBuf, timeout: Duration)
pub struct TenantMigrator { /* Migrations (tenant set), Arc<dyn MigrationLock>, Arc<Tenancy> */ }
impl TenantMigrator {
    pub fn new(migrations: laravel::db::Migrations, lock: Arc<dyn MigrationLock>, tenancy: Arc<Tenancy>) -> Self;
    /// Returns the number of migrations that ran. Takes the lock, then `Tenancy::run(tenant, Migrator{..}.migrate(..))`.
    pub async fn migrate(&self, tenant: &Arc<Tenant>) -> Result<usize, TenancyError>;
}
```

### 3.5 M1-05: identification

```rust
pub struct Resolution { pub tenant: Tenant, pub source: &'static str }
pub trait Resolver: Send + Sync + 'static {
    fn name(&self) -> &'static str;
    fn trusted(&self) -> bool;
    fn resolve<'a>(&'a self, request: &'a laravel::http::Request) -> BoxFuture<'a, Result<Option<Resolution>, TenancyError>>;
}
pub struct HostPolicy { /* central: Vec<DomainName> */ }
impl HostPolicy {
    pub fn new(central: Vec<DomainName>) -> Self;
    pub fn is_central(&self, host: &DomainName) -> bool;                    // exact match with a central domain
    pub fn is_subdomain_of_central(&self, host: &DomainName) -> bool;       // strict subdomain of a central domain
}
pub fn normalize_host(raw: &str) -> Option<DomainName>;                     // lowercase, strip port/trailing dot; None if invalid (IPv6 literal, empty)
pub struct SubdomainResolver;   // new(repo: Arc<dyn TenantRepository>, hosts: Arc<HostPolicy>)  accepts strict subdomains of a central domain
pub struct DomainResolver;      // new(repo, hosts)                                               accepts hosts that are neither central nor under one
pub enum ChainMode { Strict /* disagreement = 400 */, FirstMatch }
pub struct ResolverChain;       // try_new(resolvers: Vec<Arc<dyn Resolver>>) -> Result<Self, TenancyError> (Unsupported if any !trusted()); with_mode(self, ChainMode) -> Self
impl ResolverChain { pub async fn resolve(&self, request: &Request) -> Result<Option<Resolution>, TenancyError>; }
pub enum Identified { Central, Tenant(Arc<Tenant>) }
pub struct Identification;      // new(chain: ResolverChain, hosts: Arc<HostPolicy>)
impl Identification {
    /// Central host -> Central. Otherwise chain; None -> Err(TenantNotFound). Status gate:
    /// Ready -> Tenant; Deleted -> TenantNotFound; anything else -> TenantUnavailable { status }. AmbiguousTenant propagates.
    pub async fn identify(&self, request: &Request) -> Result<Identified, TenancyError>;
}
#[laravel::http::middleware]
pub async fn identify_tenant(tenancy: Inject<Tenancy>, identification: Inject<Identification>, request: Request, next: Next) -> laravel::Result<Response>;
```
The middleware: `Identified::Central` -> `Ok(next.run(request).await)`. `Identified::Tenant(t)` -> `tenancy.run(t, next.run(request)).await?`. Errors convert through `?` into `laravel::Error` (statuses come from `#[status]`).

### 3.6 M1-06: provider, boot checks, commands

```rust
pub struct TenancyServiceProvider { /* tenant_migrations: laravel::db::Migrations, extra: Vec<Arc<dyn Bootstrapper>> */ }
impl TenancyServiceProvider {
    pub fn new(tenant_migrations: laravel::db::Migrations) -> Self;
    pub fn bootstrapper(self, bootstrapper: impl Bootstrapper) -> Self;     // appended after Database and ContextCarrier
}
impl laravel::foundation::ServiceProvider for TenancyServiceProvider {
    fn config(&self, config: &mut Config, env: &Env);          // config.discover(env!("CARGO_CRATE_NAME"), env)
    fn register(&self, app: &mut Registrar);                   // services, central migrations, commands, middleware
    async fn boot(&self, app: &Container) -> laravel::Result<()>;   // run_boot_checks, fail with TenancyError::Boot
}
pub struct BootInputs<'a> { pub config: &'a Config, pub tenancy: &'a TenancyConfig, pub app_migrations: &'a Migrations, pub tenant_migrations: &'a Migrations, pub template_driver: Driver, pub template_is_url: bool }
pub fn run_boot_checks(inputs: &BootInputs<'_>) -> Result<Vec<BootWarning>, BootCheckError>;     // pure
#[derive(Debug, PartialEq, Eq)] pub enum BootWarning { NoCentralDomains, CapacityBelowExpected { capacity: usize, expected: usize } }
// commands (registered with app.commands().add::<T>())
tenants:create <id> --domain <host> [--domain <host>...]    struct CreateTenantCommand
tenants:list                                                struct ListTenantsCommand
tenants:migrate [--tenant <id>]                             struct MigrateTenantsCommand
```
Services registered as container singletons: `Tenancy`, `ConnectionRegistry`, `dyn TenantRepository` (via `singleton_as`), `Provisioning`, `TenantMigrator`, `Identification`.

## 4. Data model and naming

### 4.1 Central tables (package migrations, registered with `app.migrations().add(central_migrations())`)

Migration file names (the framework tracks migrations by file name, so the names carry a `tenantkit_` marker to avoid clashes with an app's own migrations): `2026_12_08_000001_tenantkit_create_tenants_table`, `2026_12_08_000002_tenantkit_create_domains_table`.

`tenants`

| column | type | constraints |
|---|---|---|
| `id` | string(40) | primary key |
| `status` | string(20) | not null; index `tenants_status_index` |
| `strategy` | string(20) | not null |
| `data` | json | not null, default `{}` |
| `created_at`, `updated_at` | timestamp | nullable (schema builder's `timestamps()`); the repository always writes both |

`domains`

| column | type | constraints |
|---|---|---|
| `id` | bigint | primary key, auto-increment (`table.id()`) |
| `domain` | string(253) | not null, unique (`domains_domain_unique`); always lowercase because `DomainName` lowercases |
| `tenant_id` | string(40) | not null, foreign key to `tenants.id`, `cascade_on_delete`; index `domains_tenant_id_index` |
| `created_at`, `updated_at` | timestamp | nullable |

The table names are fixed by decision 5. An application that already has its own `tenants` or `domains` table will collide; the quickstart says so (M1-08).

### 4.2 Naming scheme

| Thing | Name | Source of truth |
|---|---|---|
| Runtime connection | `tenant:<id>` | `naming::connection_name` |
| PostgreSQL database | `tenant_<id>` (quoted with `laravel_database::db::identifier::quote`, `REG/laravel-rust-database-0.2.0/src/db/identifier.rs:5`) | `naming::database_name` |
| SQLite file | `<storage>/<TENANCY_SQLITE_DIRECTORY>/<id>.sqlite` (default `storage/tenants/<id>.sqlite`) via `config.app.storage_path(..)` (`REG/laravel-rust-core-0.2.0/src/config/app.rs:63`) | `naming::sqlite_file_name` |
| SQLite lock file | `<sqlite file>.lock` | `SqliteFileLock` |
| PG advisory lock key | `fnv1a64("tenantkit:migrate:<id>")` as `i64`, taken with `pg_advisory_xact_lock($1)` on the admin connection | `naming::advisory_lock_key` |
| Context carrier key | `tenantkit.tenant` | `carrier::CARRIER_KEY` |
| Central migration names | `..._tenantkit_create_tenants_table`, `..._tenantkit_create_domains_table` | `database/migrations/` |

`TenantId` (`^[a-z][a-z0-9_]{2,39}$`) guarantees: the database name is at most 47 characters (PostgreSQL limit 63), it contains only characters valid in an unquoted identifier, and the SQLite path has no separator, no dot and no NUL. The identifier is nevertheless always quoted, and the SQLite path is asserted to have the configured directory as its parent.

## 5. Framework behaviour the design depends on (from the spikes, re-checked)

| # | Fact | Consequence |
|---|---|---|
| F1 | `laravel::context` values are shared by reference between a task and its spawned children, and writes survive a panic (S3c, S3e). | Current tenant is a Tokio task-local. The context value is only the job carrier, behind a drop guard. |
| F2 | `db::using_connection` is a task-local, restored on panic and early return, and reaches `task::spawn` (S3). | `DatabaseBootstrapper` uses it. |
| F3 | The `database` queue and cache stores resolve the default connection at call time (S3). | Boot pins them to central. |
| F4 | `add_connection` is lazy (about 8 us, 0 sockets), `remove_connection` closes sockets in about 250 ms (S7). | LRU with eviction is cheap. |
| F5 | `Migrator` is not re-exported (S2). | Direct `laravel-rust-database` dependency. |
| F6 | No lock exists around migrate; concurrent runs collide (S2). | Per-tenant lock (R3). |
| F7 | `TrustHosts` is fixed at boot (S6). | R4. |
| F8 | `search_path` with `public` breaks the migrations table (S2c). | Not used in M1 (database per tenant); noted for M5. |
| F9 | `refresh_database()` pins connections in never-committed transactions (S1 and `REG/laravel-rust-0.2.0/src/foundation/mod.rs:778-833`). | Tenant tests never use it; package tests use a tempdir SQLite central and run `migrate` through the console. |

## 6. Framework APIs used (verified in the 0.2.0 source)

`REG`-relative paths. "VERIFIED" means read in the source during this planning pass. The final section lists what is not verified.

### Provider, container, config
| API | Where |
|---|---|
| `trait ServiceProvider { fn config(&self, &mut Config, &Env); fn register(&self, &mut Registrar); fn boot(&self, &Container) -> impl Future<Output = Result<()>> + Send }`, all optional, order config then register then boot | `laravel-rust-0.2.0/src/foundation/provider.rs:66-113` |
| `Registrar::config() -> &Config`, `cache()`, `middleware() -> &mut MiddlewareConfig`, `commands() -> &mut Commands`, `migrations() -> &mut Migrations` (cfg database), `singleton(Fn(Container) -> Fut<Result<T>>)`, `singleton_as::<dyn Trait>` | `laravel-rust-0.2.0/src/container/registrar.rs:147,183,335,386,441,584,633` |
| `Container::resolve::<T>() -> Result<Arc<T>>`, `Container::config()` | `laravel-rust-core-0.2.0/src/container/services.rs:477,491` |
| `laravel::container::resolve::<T>() -> Future<Result<Inject<T>>>` (needs the app context) | `laravel-rust-core-0.2.0/src/container/mod.rs:234` |
| `config.discover(env!("CARGO_CRATE_NAME"), env)` loads derived sections of a package crate (an app's own crate is discovered automatically; a package must opt in) | `laravel-rust-0.2.0/docs/packages.md:184-196`; filter by crate at `laravel-rust-core-0.2.0/src/config/section.rs:140-146`; `Config::discover` at `config/mod.rs:373` |
| `#[derive(Section)]` with `#[env("NAME", required / default = .. / seconds / minutes / separator = ",")]`; derives `Default` and `from_env`; registers by inventory with `crate_name` | `laravel-rust-macros-0.2.0/src/lib.rs:51`, `src/section.rs:36-66`; docs `configuration.md:167-203` |
| `Config::set`, `Config::section::<T>()`, `Config::section_mut::<T>()` | `laravel-rust-core-0.2.0/src/config/mod.rs:341,414,458` |
| Config sections used by boot checks: `Config.database.{default, connections}`, `Config.queue.{default, connections: BTreeMap<_, ConnectionConfig>}` with `ConnectionConfig::Database(DatabaseQueue { connection: Option<String>, .. })`, `Config.cache.{default, stores}` with `StoreConfig::Database(DatabaseStore { connection: Option<String>, .. })`, `Config.session.{driver: Driver::Database, connection: Option<String>}` | `config/database.rs:41-47`, `config/queue.rs:47,119,282`, `config/cache.rs:45,107,272`, `config/session.rs:17-40,93`; field names `config/mod.rs:260-291` |
| `Config.app.storage_path(path)` | `config/app.rs:63` |
| The framework's final application `Migrations` is bound as an instance and can be resolved at boot | `laravel-rust-0.2.0/src/foundation/mod.rs:1129-1131` |
| `Migrations::add`, `by_name()` (public but `#[doc(hidden)]`), `validate()`; `Migrations: Clone + Default` | `laravel-rust-database-0.2.0/src/db/migrations.rs:66-130` |

### Database
| API | Where |
|---|---|
| `DatabaseManager::add_connection(name, ConnectionConfig)` (lazy, replaces), `remove_connection(name)`, `disconnect(name)`, `purge(name)`, `default_connection_name()`, `connection(name) -> Result<AnyConnection>`, `connect(config)`, `using_connection(name, fut)` | `laravel-rust-database-0.2.0/src/db.rs:551,579,639,662,693,711,736` (free fns `manager()` `:790`, `connection` `:848`, `using_connection` `:1069`) |
| `ConnectionConfig::new(url)`, `::sqlite(SqliteConnectOptions)`, `.max_connections(n)`, `.idle_timeout(span)`, `.initialize(sql)`; public fields; `Source::{Url, Sqlite, Postgres, MySql, MariaDb}` | `laravel-rust-core-0.2.0/src/config/database.rs:184-260,328,359,385,481` |
| `AnyConnection::{query(AssertSqlSafe(sql)), begin, transaction(AsyncFnOnce(&mut AnyTransaction) -> Result<T>), driver(), configuration(), close()}` | `laravel-rust-database-0.2.0/src/db/neutral.rs:204,216,235,246,273,334` |
| `AnyQuery::{select, select_one, select_as, scalar, statement, update, bind}`; `db::query!(conn, "... {value}")` binds every `{}` | `db/neutral/query.rs:242,256,275,304,317`; docs `database.md:184-262,866-894` |
| Dynamic DDL precedent: `server.query(AssertSqlSafe(format!("CREATE DATABASE \"{}\"", name.replace('"', "\"\"")))).statement()` | `laravel-rust-database-0.2.0/src/db/migrations/missing_database.rs:80-90` |
| `identifier::quote(driver, ident)`, `is_identifier_path` (module is `pub` in `laravel-rust-database`, not re-exported by the facade) | `db/identifier.rs:5,88`; `db.rs:11` |
| `Migrator { connection: AnyConnection, migrations: &Migrations }`, `.migrate(starting: impl FnMut(&str)) -> Result<usize>`, `.ran()`; creates the `migrations` table itself | `db/migrations.rs:170-262`; `pub mod migrations` at `db.rs:14` |
| `laravel::db::migrations!(fn name = "dir")`: directory relative to `CARGO_MANIFEST_DIR`, embeds every `.rs` file directly inside; package needs a `build.rs` watching the directory | `laravel-rust-database-macros-0.2.0/src/migrations.rs:49-50`; docs `migrations.md:251-294` |
| Migration file shape: `pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()>`, schema builder `tx.schema().create("t", |table| { table.id(); table.string("x").length(n).unique(); table.json("c").default("{}"); table.foreign([..]).references("t", ["id"]).cascade_on_delete(); table.timestamps(); table.index(..) })` | docs `migrations.md:46-62`; `schema.md:41-48,239,341,386-398` |
| Facade re-exports under `laravel::db`: `AnyConnection, AnyTransaction, AnyRow, Driver, Migrations, Source, DatabaseManager, FromRow, Json, connection, manager, using_connection, sqlx` | `laravel-rust-0.2.0/src/db/mod.rs:41-58` |
| `laravel::time::{Timestamp, ToSpan, ExactDuration}`, `laravel::now()` | `laravel-rust-0.2.0/src/time.rs:27-28`; `laravel-rust-core-0.2.0/src/clock.rs:35` |

### Context and tasks
| API | Where |
|---|---|
| `context::add_hidden(key, impl Serialize)`, `get_hidden::<T: DeserializeOwned>(key) -> Option<T>`, `forget_hidden(key)`; all panic outside an application context | `laravel-rust-core-0.2.0/src/context/values.rs:61,92,128` |
| `Context::current() -> Option<Context>` | `laravel-rust-core-0.2.0/src/context/mod.rs:441` |
| `task::spawn(future) -> tokio JoinHandle`: runs inside the caller's own Context (shared, not copied), panics outside the app | `laravel-rust-core-0.2.0/src/task.rs:182-212` |

### HTTP and errors
| API | Where |
|---|---|
| `#[middleware] async fn f(<Inject/Section/..>, request: Request, next: Next) -> laravel::Result<Response>`; `Next::run(request) -> Response` | `laravel-rust-http-0.2.0/src/http/middleware/pipeline.rs:60-125`; docs `middleware.md:33-80` |
| `MiddlewareConfig::{prepend, append, trust_hosts, replace, remove}`: global middleware run before the `web`/`api` groups (so before the session) | `pipeline.rs:1074-1115`; docs `middleware.md:104-126,79` |
| `Request::host()` (without port; proxy-aware), `Request::from_http(http::Request<Body>)`, `uri()`, `path()` | `laravel-rust-http-0.2.0/src/http/request.rs:175,455,463,487` |
| `#[derive(Status)]` + `#[status(404)]` per variant, default 500 | `laravel-rust-macros-0.2.0/src/lib.rs:46`; docs `errors.md:115-146` |
| `?` converts any `E: Into<anyhow::Error>` into `laravel::Error`; `laravel::Error` is **not** `std::error::Error` | `laravel-rust-core-0.2.0/src/error.rs:452-460` |
| Only 4xx messages are shown to the client | `error.rs:698-700` |
| `abort_with(status, message)` | `error.rs:716` |

### Console
| API | Where |
|---|---|
| `Commands::add::<C: Command>()`; package commands are registered explicitly | `laravel-rust-console-0.2.0/src/console/mod.rs:344`; docs `console.md:175-210` |
| Command struct: `#[derive(clap::Parser)] #[command(name = "..")]` plus `#[laravel::console::command] impl X { async fn handle(self, console: &mut Console, <Inject<T>>) -> laravel::Result<()> }`; `clap` is imported from `laravel::console` | docs `console.md:46-210`; trait at `console/mod.rs:168-187` |
| `Console::{line, info, success, warn, error, table(headers, rows)}` | `console/output.rs:381,431,444,464,472,626` |

### Testing
| API | Where |
|---|---|
| `Application::configure().for_testing(env!("CARGO_MANIFEST_DIR")).with_providers(\|p\| { p.add(..); }).with_env(k, v).create()`; fallbacks `QUEUE_CONNECTION=sync`, `SESSION_DRIVER=memory`, `CACHE_STORE=memory` | `laravel-rust-0.2.0/src/foundation/mod.rs:420-446`; docs `packages.md:572-640` |
| `#[laravel::test(app = create)] async fn t(app: Application)`; `app.get(uri).header(name, value)`; `app.command("migrate --force")` returning `TestCommand` with `.assert_successful()`; `app.scope(async \|\| ..)` | docs `testing.md:59-175`; `testing/request.rs:57,195`; `testing/console.rs:52-90`; `foundation/mod.rs:174` |
| `Application::serve(addr)` for a real socket | `laravel-rust-0.2.0/src/foundation/console.rs:192` |
| Env defines the default connection from `DATABASE_URL` and `DB_CONNECTION` | `laravel-rust-core-0.2.0/src/config/database.rs:59-130` |

### Not verified (open questions, §10)
Q1 native-options password getter; Q2 `Migrations::by_name` being `#[doc(hidden)]`; Q3 `clap` accepting `TenantId: FromStr`; Q4 binding `serde_json::Value` as a JSON column on both drivers; Q5 `AnyConnection::begin` semantics inside an ambient transaction; Q6 `Request::host()` outside a running app (unit tests); Q9 `Application::serve` ephemeral port discovery; plus the exact `File::try_lock` error type on the toolchain in use (used by the framework at `refresh.rs:309`, signature not read).

## 7. Dependencies

Direct dependencies of `tenantkit` after M1 (all already present in `Cargo.lock`, so `cargo deny` sees no new license; versions from the lock):

| Crate | Spec | Features | Justification |
|---|---|---|---|
| `laravel` (existing) | `>=0.2, <0.3`, no default features | driver features forwarded by `postgres`/`mysql`/`sqlite` | the framework |
| `laravel_database` | `package = "laravel-rust-database"`, `>=0.2, <0.3`, `default-features = false`; `postgres`, `mysql`, `sqlite` features also forward to `laravel_database/database-*` | | `Migrator` and `identifier::quote` are not re-exported by the facade (ADR-0005, spike S2). Same range as the framework's exact pin, so it unifies. Drop when upstream re-exports. |
| `tokio` | `1` (lock 1.54.1) | `rt`, `sync`, `time` | `task_local!`, `JoinHandle`, `sleep` for the SQLite lock poll. Already a framework dependency. |
| `serde` | `1` (1.0.229) | `derive` | `TenantRef` must be `Serialize + DeserializeOwned` for `add_hidden`/`get_hidden`; ids and enums serialise. |
| `serde_json` | `1` (1.0.157) | | `Tenant::data`. |
| `thiserror` | `2` (2.0.21) | | `TenancyError`, `BootCheckError` (decision 13). |
| `tracing` | `0.1` (0.1.44) | | warnings on soft-cap overflow and boot warnings; the framework already logs through it. |
| `url` | `2` (2.5.9) | | Rewrite the database name of the template URL without hand-parsing (userinfo, IPv6 hosts, query). Already pulled by sqlx. |

Dev-dependencies: `tokio` with `macros`, `rt-multi-thread`, `time`; `tempfile` `3` (3.27.0, already in the lock and used by the framework).

Not added, on purpose: `lru` and `sha2` (only transitive through the S3 SDK; the registry uses a `HashMap` plus a tick counter, the fingerprint uses `std::hash::DefaultHasher`), `async-trait` and `futures-util` (a local `BoxFuture` alias), `fs4`/`fs2` (std `File::try_lock`), `uuid`.

Workspace changes (M1-01 does these once): add `tokio`, `serde`, `serde_json`, `thiserror`, `tracing`, `url`, `laravel_database`, `tempfile` to `[workspace.dependencies]`.

## 8. Step order, dependencies and parallelism

```text
M1-01 core types ──▶ M1-02 context ──▶ M1-04 registry + provisioning + migrator ──▶ M1-06 provider + boot + commands ──▶ M1-07 testbed ──▶ M1-08 docs ──▶ M1-09 agent kit
        │                                      ▲                                          ▲
        └────▶ M1-03 central migrations + repo ┴──────────▶ M1-05 resolvers + middleware ─┘
```

| Step | Depends on | Notes |
|---|---|---|
| M1-01 | none | Adds workspace deps, `cfg_db!`, `build.rs` is NOT here (M1-03). |
| M1-02 | M1-01 | Context and bootstrappers have no DB dependency. |
| M1-03 | M1-01 | Needs `cfg_db!` and the types. Independent of M1-02. |
| M1-04 | M1-01, M1-02, M1-03 | Uses `Tenancy` (migrator), the repository (`Provisioning`), `Bootstrapper`. |
| M1-05 | M1-01, M1-02, M1-03 | Uses `Tenancy` and `TenantRepository`. Independent of M1-04. |
| M1-06 | M1-04, M1-05 | Wires everything. |
| M1-07 | M1-06 | Different repository (`../tenantkit-testbed`). |
| M1-08 | M1-06, M1-07 | Docs and the readiness checklist. |
| M1-09 | M1-08 | Agent kit: root `AGENTS.md`, docs bundled in the crate, the `tenantkit` skill, `tenants:install-skill`, and an orchestrator-run agent trial. |

Parallelism rule (agent workflow rule 5 and the planning brief: one package executor at a time): the package repo has **one executor at a time**, so the serial order is **M1-01, M1-02, M1-03, M1-04, M1-05, M1-06**. M1-02 and M1-03 are logically independent, and so are M1-04 and M1-05, but they share `lib.rs` and `Cargo.toml` and must not run concurrently in one worktree. The only safe parallelism is across repositories: the **M1-07 testbed scaffolding that does not need the package API** (TaskBoard migrations, models, routes, the Makefile `PKG_SOURCE` switch, test helpers written against the planned API) can start while M1-05 or M1-06 is in review, but its tests cannot go green until M1-06 is committed. The plan recommends starting M1-07 only after M1-06 PASS to avoid rework; the orchestrator may override.

Reviewer assignment (from decision table): M1-02, M1-04, M1-05 are security-critical (tenant context, connection registry, resolvers): executor Sonnet high, reviewer **Opus**. M1-01 executor Sonnet high (ids feed database names), reviewer Sonnet high. M1-03, M1-06, M1-07, M1-08, M1-09 executor Sonnet medium, reviewer Sonnet high (M1-06 was raised to Sonnet high / Opus by the orchestrator).

Commit after each PASS (agent workflow rule 8): `feat: add TenantId and core types (M1-01)`, and so on. The step briefs never commit.

## 9. Test strategy

- **Package unit tests** (no Docker, no DB): ids, domains, statuses, naming, budget math, ledger/LRU, task-local semantics, carrier guard, resolver chain with fake resolvers, host policy, boot checks, the PG URL rewrite function.
- **Package integration tests** (`tests/`, `required-features = ["sqlite"]` where they need a DB): a tempdir SQLite central database (`DB_CONNECTION=sqlite`, `DATABASE_URL=sqlite://<tmp>/central.sqlite?mode=rwc`), built with `Application::configure().for_testing(..)` and the provider, central tables created with `app.command("migrate --force --no-interaction")`. **Never `refresh_database()`** (F9). Each test builds its own application and its own tempdir.
- **Testbed** (M1-07): PostgreSQL, concurrency and the SEC tests (cells `db-pg`, `db-sqlite`).
- **Lint gates that bite executors** (`make check` runs clippy with `-D warnings`): `missing_docs` is warn, so every `pub` item needs rustdoc; `unwrap_used`, `expect_used`, `print_stdout`, `dbg_macro` are on. Test modules use `#![allow(clippy::unwrap_used, clippy::expect_used)]` at the top of the file. `cargo deny` and `cargo audit` run in `make check`.
- Coverage target 80 percent for new code (`make coverage` is available, not a gate in M1).
- Test names in the briefs are the contract. Executors may add tests, not drop them.

## 10. Risks

| # | Risk | Impact | Mitigation |
|---|---|---|---|
| K1 | Context writes in a shared Context can interleave across sibling tasks, so the carrier (`add_hidden`) is **not** a reliable tenant source. | A job dispatched in M2 could capture the wrong `TenantRef`. | In M1 the carrier is written only; nothing reads it for authorisation. M2's `tenancy::dispatch` writes the tenant explicitly from the task-local (ADR-0002). A test documents the sibling-overwrite behaviour. |
| K2 | The default cap (38) is below the working set of a busy node, causing evict-and-reconnect churn (40-110 ms per cold query). | Latency, not safety. | Boot warning `CapacityBelowExpected`; `TENANCY_MAX_ACTIVE_POOLS` override; the SEC-04 stress test runs with a deliberately small cap to prove correctness under churn. |
| K3 | When every pooled tenant has in-flight work, no pool is evictable and the registry exceeds its cap. | Server connection exhaustion under a burst. | Soft cap: allow the overflow, log `warn`, and evict as leases drop (`ensure` evicts again on the next miss). Documented. Open question Q7. |
| K4 | The tenant set is detected on the app by name intersection through the `#[doc(hidden)]` `Migrations::by_name`. | A framework patch release could hide or remove it (the dependency range is `<0.3`). | Weekly upstream build (development plan §5). Fallback in M1-06: compare `format!("{:?}")` of both sets (derived `Debug` prints names). Q2. |
| K5 | Typed connection sources (`Source::Postgres(PgConnectOptions)`) expose no password getter, so a fingerprint cannot be built from them. | A template configured with typed options cannot be used. | M1 requires the Postgres template to be a URL (boot check `TemplateConnectionUnusable`). SQLite needs no password. Q1. |
| K6 | The central-transaction advisory lock holds a central connection for the whole migration run. | Long migrations hold one central connection; a central `idle_in_transaction_session_timeout` can abort the run. | Documented in the quickstart; M2 can move to a dedicated lock connection. The lock key is stable so a retry just re-takes it. |
| K7 | JSON binding of `serde_json::Value` may differ between drivers (native JSON vs text). | `Tenant::data` round trip fails on one engine. | M1-03 tests the round trip on SQLite; M1-07 on PG. Fallback: bind `sqlx::types::Json(&value)` (`laravel::db::Json`), then a `text` column with explicit parse. Q4. |
| K8 | Provider boot ordering: the identification middleware is appended after `TrustHosts`; an app that later calls `trust_hosts(list)` is unaffected, but an app that prepends its own DB-touching global middleware runs it outside any tenant. | Surprising central scope. | Documented; `tenant_only` route middleware is M2. |
| K9 | `DROP DATABASE ... WITH (FORCE)` needs PostgreSQL 13 or newer and the CREATEDB/ownership privileges. | `destroy` fails on old servers. | Documented; the testbed runs PG 17. |
| K10 | A second `Application` per test (package tests) is heavy. | Slower test suite. | One application per test file section; keep integration tests few and focused; unit tests carry most assertions. |
| K11 | `NoTenant` maps to 500. A central-host request reaching a tenant-only handler returns 500, not 404. | Confusing status for a routing mistake. | Deliberate (INV-2 fail-closed; no information leak). M2's `tenant_only` middleware returns 404. Q8. |
| K12 | SEC-04 in the testbed creates 50 tenant databases and 1,000 concurrent requests against PG with 2 connections each (100 server connections, below the testbed `max_connections=500`). | Flaky on a slow machine. | Concurrency capped by a semaphore (64 in flight); the cap is set below 50 to force eviction; no retries (flaky equals failing), so the test must be deterministic in what it asserts (served marker equals requested tenant), not in timing. |

## 11. Open questions for the orchestrator

| # | Question | Planner's default |
|---|---|---|
| Q1 | Typed native sources have no password getter. Require a URL template for Postgres in M1? | Yes (K5). SQLite typed options are fine. |
| Q2 | Detecting "tenant set registered on the app" needs `Migrations::by_name()` (public, `#[doc(hidden)]`). Accept the risk, with the Debug-string fallback? | Accept. Ask upstream to make it public API together with the `Migrator` re-export request. |
| Q3 | `tenants:create <id>` needs `TenantId: FromStr` to satisfy clap's `value_parser`. If clap rejects it (it needs `Clone + Send + Sync + 'static` and `Err: Into<Box<dyn Error + Send + Sync>>`), the executor parses a `String` argument instead. | Executor decides; no API change. |
| Q4 | JSON bind across drivers (K7). If `serde_json::Value` does not bind natively, store `data` as `text` and parse. | Keep decision 5 (`data` JSON); fall back only if tests force it, and report. |
| Q5 | `AnyConnection::begin`/`transaction` semantics when an ambient transaction exists on the same connection name (the advisory-lock transaction runs on the admin connection, which is also the central connection in the default setup). | Executor verifies with a test; if a nested call would join the lock transaction, run the lock on `db::manager().connect(config)` (an unnamed on-demand handle, `db.rs:693`). |
| Q6 | Is `Request::host()` usable in a unit test without a running app (it reads trusted-proxy state)? | If not, resolver unit tests exercise the pure `resolve_host(&DomainName)` function and only the integration tests build requests. |
| Q7 | Soft cap when nothing is evictable (K3): exceed and warn, or fail the request with 503? | Exceed and warn (availability over the cap). |
| Q8 | `NoTenant` is 500 (K11). Prefer 404 until `tenant_only` exists? | 500; it is a programming error, not a routing outcome. |
| Q9 | Testbed SEC-05 client disconnect uses a real socket (`Application::serve` plus a client that drops). If port discovery is awkward, bind a `std::net::TcpListener` on port 0, read the port, drop it, then serve on it. | Executor decides; report the approach. |
| Q10 | Testbed test location `app/tests/` (R8) instead of `e2e/tests/`. | Accept for M1. |
| Q11 | MySQL/MariaDB: a template with those drivers returns `Unsupported` in M1 (R1 gating still compiles). OK? | Yes. |
| Q12 | The ADR text for `Provisioner` lists `create_user`; M1 omits it (R6). | Accept. |
| Q14 | (orchestrator) A tenant left in `provisioning` by a crash returns `Conflict` forever in M1. | Accept for M1; document the manual recovery in `limits-and-operations.md`; M2 adds a stale-provisioning retry command. |
| Q13 | Tenant data written on provisioning failure (error text) is not persisted in M1; the failure reason is logged and printed by the command. | Accept; M2 adds `last_error`. |
