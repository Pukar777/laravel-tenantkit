# M1-04: Connection registry, Database bootstrapper, provisioners and the tenant migrator

Milestone: M1. Executor: **Sonnet high**. Reviewer: **Opus**. Security-critical: **yes** (the connection registry decides which database every tenant query hits; SEC-11).
Repo: `/home/pukar777/projects/laravel-tenancy` (branch `main`, **do not commit**).
Depends on: M1-01, M1-02, M1-03 (committed). Run `source ~/.cargo/env` first in every shell.

## Goal
Implement, for database-per-tenant on PostgreSQL and SQLite:
1. `ConnectionRegistry`: bounded, LRU, fingerprint-validated registration of runtime connections named `tenant:<id>` (ADR-0005, SEC-11).
2. `DatabaseBootstrapper`: wraps the tenant's future in `db::using_connection(tenant:<id>)` while holding an in-flight lease.
3. `Provisioner` (PostgreSQL, SQLite) and the `Provisioning` service: `pending -> provisioning -> ready | failed`, idempotent, resumable.
4. `TenantMigrator`: runs the app's **tenant** migration set against a tenant with `Migrator`, under a per-tenant lock.

PostgreSQL-specific behaviour (database creation, the advisory lock) cannot be integration-tested here without Docker; it is covered by pure unit tests in this step and by the testbed in M1-07.

## Context to read first
- `docs/plan/tasks/M1-plan.md` §1 (R1, R2, R3, R6, R7), §3.4 (API), §4.2 (naming), §5, §6 (Database, Context rows), K2, K3, K5, K6, Q1, Q5, Q7.
- `docs/adr/0003-future-wrapping-bootstrappers.md`, `docs/adr/0005-database-and-schema-per-tenant.md`, `docs/spec/security-scenarios.md` SEC-11.
- `docs/research/spike-results.md` S2 (migrations: `Migrator` direct, no lock exists, the tenant set never goes to `with_migrations`) and S7 (lazy pools, `remove_connection`, budget numbers).
- Framework source, `REG=~/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f`:
  - `REG/laravel-rust-database-0.2.0/src/db.rs` lines 540-600 (`add_connection` replaces; "you may call it during requests"), 625-745 (`using_connection`, `connection`, `connect`, `disconnect`, `purge`, `remove_connection`: existing handles keep working, pools close when unused), 790 (`manager()`), 1069 (`using_connection`).
  - `REG/laravel-rust-core-0.2.0/src/config/database.rs` lines 184-260 (`ConnectionConfig`: **public fields** `source`, `max_connections`, `idle_timeout: Option<ExactDuration>`; `new(url)`, `sqlite(options)`), 481-520 (`Source`).
  - `REG/laravel-rust-database-0.2.0/src/db/neutral.rs` lines 195-340 (`AnyConnection::{name, driver, configuration, query, begin, transaction, close}`), `src/db/neutral/query.rs` lines 242-320.
  - `REG/laravel-rust-database-0.2.0/src/db/migrations.rs` lines 66-262 (`Migrations`, `Migrator { connection, migrations }`, `.migrate(|name| ..) -> Result<usize>`; it creates the `migrations` table itself), `src/db/migrations/missing_database.rs` lines 78-92 (the framework's own `CREATE DATABASE` with `AssertSqlSafe`), `src/db/identifier.rs` lines 1-30 and 80-95 (`quote`, `is_identifier_path`; `pub mod identifier` at `db.rs:11`), `src/db/migrations/refresh.rs` line 309 (`File::try_lock` precedent).
  - `REG/laravel-rust-0.2.0/docs/database.md` lines 866-900 and `src/db/mod.rs` lines 41-58 (facade re-exports: `sqlx`, `AnyConnection`, `Driver`, `Source`, `Migrations`, `DatabaseManager`).
  - `REG/laravel-rust-0.2.0/docs/migrations.md` lines 251-294 and `REG/laravel-rust-database-macros-0.2.0/src/migrations.rs` lines 40-60 (`laravel::db::migrations!` path is relative to the package manifest dir).
- Never invent a framework API. Cite `file:line` in the report for each one you used that is not listed here.

## Files in scope
- `crates/tenantkit/src/registry/{mod.rs,ledger.rs,fingerprint.rs,targets.rs}`, `src/database.rs`, `src/provision/{mod.rs,postgres.rs,sqlite.rs}`, `src/migrate.rs` (new), and `src/lib.rs` (declare them in `cfg_db!`, with `provision::postgres` under `#[cfg(feature = "postgres")]` and `provision::sqlite` under `#[cfg(feature = "sqlite")]`; re-export the public types; remove the `use x as _;` placeholders for `tokio`, `url`, `tracing`, `laravel_database` that M1-01 added).
- `crates/tenantkit/Cargo.toml`: `[[test]]` entries `registry`, `provisioning`, `migrator`, each with `required-features = ["sqlite"]`.
- `crates/tenantkit/tests/registry.rs`, `provisioning.rs`, `migrator.rs`, `tests/common/harness.rs` (new; add `pub mod harness;` to `tests/common/mod.rs`), `tests/fixtures/tenant_migrations/` (two migrations), `tests/fixtures/failing_migrations/` (one migration that fails).
- No new dependencies beyond M1-01's list. `tokio` needs only `rt`, `sync`, `time` (use `tokio::task::spawn_blocking` for the few `std::fs` calls).

## What to implement (exact signatures and semantics)

### Registry (`registry/`)
```rust
#[derive(Clone, PartialEq, Eq)]   // manual Debug: prints the descriptor, redacts the credentials
pub struct Fingerprint { /* descriptor: String (non secret), credentials: u64 */ }
impl Fingerprint { pub fn new(descriptor: impl Into<String>, credentials: Option<&str>) -> Self; }  // std DefaultHasher over the credentials; None hashes to 0
pub struct TenantTarget { pub config: laravel::config::database::ConnectionConfig, pub fingerprint: Fingerprint }
pub trait TargetResolver: Send + Sync + 'static { fn target(&self, tenant: &Tenant) -> Result<TenantTarget, TenancyError>; }
pub trait ConnectionSink: Send + Sync + 'static {
    fn add(&self, name: &str, config: laravel::config::database::ConnectionConfig);
    fn remove(&self, name: &str, close_now: bool);   // DatabaseManager: remove_connection(name); when close_now, disconnect(name) first
}
impl ConnectionSink for laravel::db::DatabaseManager { .. }
```
`TemplateTargets` (`targets.rs`):
- `pub fn new(template: &laravel::db::AnyConnection, config: &TenancyConfig, sqlite_dir: std::path::PathBuf) -> Result<Self, TenancyError>`. Decide by `template.driver()` (`neutral.rs:204`): `Driver::Postgres` requires `template.configuration().source` to be `Source::Url(url)` (a typed `Source::Postgres` has no password getter, plan K5): otherwise `Config("the template connection must be configured with a URL")`; `Driver::Sqlite` needs only the directory; `Driver::MySql | Driver::MariaDb` is `Unsupported("MySQL and MariaDB provisioning arrives in M2")`.
- `pub fn pg_tenant_url(template_url: &str, database: &str) -> Result<String, TenancyError>` (pure, `pub(crate)` is fine): parse with `url::Url`, require scheme `postgres` or `postgresql`, replace the path with `/<database>` (the database name is already validated, still pass it through `Url::set_path` so it is encoded), keep user, password, host, port and query (for example `sslmode`). Never put the URL or password in an error text.
- Postgres target: `ConnectionConfig::new(url)` with `max_connections = config.pool_max_connections` and `idle_timeout = Some(config.pool_idle_timeout)` (assign the public fields). Fingerprint: descriptor `pg:<database>@<host>:<port>`, credentials = `<user>:<password>` hashed.
- SQLite target (under `#[cfg(feature = "sqlite")]`): `ConnectionConfig::sqlite(SqliteConnectOptions::new().filename(&path).create_if_missing(false))` (`laravel::db::sqlx::sqlite::SqliteConnectOptions`, `core/config/database.rs:238-240`) so a never-provisioned tenant **fails closed** instead of silently creating a file; same pool settings; fingerprint descriptor `sqlite:<absolute path>`, no credentials. The path is `sqlite_dir.join(naming::sqlite_file_name(id))`; assert its parent equals `sqlite_dir` and return `Registry(..)` otherwise.
- The connection name is **always** `naming::connection_name(&tenant.id)`; a target cannot choose it.

`ConnectionRegistry` (`registry/mod.rs`, internal `Ledger` in `ledger.rs`, a `Mutex` that is **never held across an await**; handle poisoning with `PoisonError::into_inner`):
```rust
pub struct ConnectionRegistry { .. }
impl ConnectionRegistry {
    pub fn new(sink: Arc<dyn ConnectionSink>, targets: Arc<dyn TargetResolver>, capacity: usize) -> Self; // capacity clamped to >= 1
    pub fn ensure(&self, tenant: &Tenant) -> Result<Lease, TenancyError>;
    pub fn forget(&self, id: &TenantId);
    pub fn contains(&self, id: &TenantId) -> bool;
    pub fn len(&self) -> usize;
    pub fn capacity(&self) -> usize;
}
pub struct Lease { .. }
impl Lease { pub fn connection_name(&self) -> &str; }   // Drop decrements the in-flight counter; Send + Sync
```
`ensure` algorithm (binding, one critical section): compute `target` first (outside the lock). Under the lock: **hit with an equal fingerprint** -> touch and lease; **hit with a different fingerprint** -> `sink.add(name, config)` (it replaces; the old pools close when unused), store the new fingerprint, lease (SEC-11); **miss** -> `sink.add`, insert, lease. Then compute the overflow: while `len > capacity`, pick the least recently used entry with `in_flight == 0` that is **not the entry just touched**, `sink.remove(name, false)` and drop it from the ledger. If `len` still exceeds `capacity` because everything is in flight, keep going (soft cap, plan K3/Q7) and `tracing::warn!(len, capacity, "tenant connection registry over capacity; every pool has work in flight")` (no tenant data beyond counts). The lease is taken inside the same critical section as the registration, so an entry can never be evicted between registration and use. `forget` removes the entry (even when leased) and calls `sink.remove(name, true)`; in-flight handles keep working (framework contract), and the next `ensure` re-adds.

`Ledger` (pure, unit-tested; recency by a `u64` tick, no LRU crate): `new`, `len`, `contains`, `get`, `touch`, `insert` (replaces and returns the shared in-flight counter), `remove`, and `evictable_overflow(capacity, protect: &TenantId) -> Vec<TenantId>` returning victims oldest-first among entries with in-flight 0 until `len - victims <= capacity`.

### Database bootstrapper (`database.rs`)
```rust
pub struct DatabaseBootstrapper { .. }
impl DatabaseBootstrapper { pub fn new(registry: Arc<ConnectionRegistry>) -> Self; }   // impl Bootstrapper, name() == "database"
```
`wrap`: `Box::pin(async move { let lease = self.registry.ensure(tenant)?; let name = lease.connection_name().to_owned(); let out = laravel::db::using_connection(name, inner).await; drop(lease); out })`. The lease lives in the future's state, so it is released on completion, panic and cancellation.

### Provisioning (`provision/`)
```rust
pub trait Provisioner: Send + Sync + 'static {
    fn driver(&self) -> laravel::db::Driver;
    fn create<'a>(&'a self, tenant: &'a Tenant) -> BoxFuture<'a, Result<(), TenancyError>>;     // idempotent
    fn exists<'a>(&'a self, tenant: &'a Tenant) -> BoxFuture<'a, Result<bool, TenancyError>>;
    fn destroy<'a>(&'a self, tenant: &'a Tenant, confirm: &'a DropConfirmation) -> BoxFuture<'a, Result<(), TenancyError>>;
}
#[derive(Debug, Clone, PartialEq, Eq)] pub struct DropConfirmation(TenantId);
impl DropConfirmation { pub fn for_tenant(id: &TenantId) -> Self; pub fn matches(&self, id: &TenantId) -> bool; }
pub struct CreateTenant { pub id: TenantId, pub domains: Vec<DomainName>, pub data: serde_json::Value }
pub struct Provisioning { .. }
impl Provisioning {
    pub fn new(repo: Arc<dyn TenantRepository>, provisioner: Arc<dyn Provisioner>, migrator: Arc<TenantMigrator>,
               registry: Arc<ConnectionRegistry>, allow_destructive: bool) -> Self;
    pub async fn create(&self, request: CreateTenant) -> Result<Tenant, TenancyError>;
    pub async fn destroy(&self, tenant: &Tenant, confirm: &DropConfirmation) -> Result<(), TenancyError>;
}
```
- `PostgresProvisioner::new(admin: laravel::db::AnyConnection)`: `exists` is `SELECT 1 FROM pg_database WHERE datname = {name}`; `create` checks `exists` first, then `admin.query(AssertSqlSafe(format!("CREATE DATABASE {}", identifier::quote(Driver::Postgres, &name)))).statement()` (`laravel::db::sqlx::AssertSqlSafe`; `identifier` is `laravel_database::db::identifier`); if the statement fails, re-check `exists` and treat an existing database as success (a race), otherwise return `Provisioning(..)` without the URL; `destroy` requires `confirm.matches(&tenant.id)`, then `DROP DATABASE IF EXISTS <quoted> WITH (FORCE)` (PostgreSQL 13 or newer, plan K9). The name comes only from `naming::database_name`, is validated by `identifier::is_identifier_path`, and is always quoted.
- `SqliteProvisioner::new(dir: PathBuf)`: `create` makes the directory and creates the file **without truncating an existing one** (`OpenOptions::new().create(true).append(true)`, owner-only mode `0o600` on Unix via `OpenOptionsExt`), `exists` is `is_file`, `destroy` requires the confirmation, removes the file and any `-wal`, `-shm`, `-journal` siblings, and ignores `NotFound`. Assert the path's parent equals `dir` before every operation. File operations run through `tokio::task::spawn_blocking`.
- `Provisioning::create` state machine (all steps idempotent): (1) `repo.find(id)`: none -> `repo.create(NewTenant{..}, &domains)` (status `pending`); `pending` or `failed` -> resume (add any missing domains with `repo.add_domain`); `provisioning` -> `Err(Conflict)`; `ready`, `suspended`, `deleted` -> `Err(AlreadyExists)`. (2) `repo.transition(id, current, Provisioning)`; `Ok(false)` -> `Err(Conflict)`. (3) `provisioner.create`, then `migrator.migrate(&Arc::new(tenant))`. (4) success -> `transition(Provisioning, Ready)` and return the tenant with `status: Ready`. (5) any failure in step 3 -> `tracing::error!` (id and error text, no URL) then `transition(Provisioning, Failed)` (log, do not hide, a failing transition) and return the original error. The failure reason is not persisted in M1 (Q13).
- `Provisioning::destroy`: `Err(Provisioning("destructive operations are disabled"))` unless `allow_destructive`; `confirm.matches(&tenant.id)` else `Err(Provisioning("confirmation does not match"))`; then `registry.forget(&tenant.id)`, then `provisioner.destroy`. It does not change the tenant's status (M2 lifecycle).

### Tenant migrator (`migrate.rs`)
```rust
pub trait MigrationLock: Send + Sync + 'static {
    fn guard<'a>(&'a self, tenant: &'a Tenant, work: BoxFuture<'a, Result<usize, TenancyError>>) -> BoxFuture<'a, Result<usize, TenancyError>>;
}
pub struct PgAdvisoryLock;   // PgAdvisoryLock::new(admin: AnyConnection, timeout: Duration)
pub struct SqliteFileLock;   // SqliteFileLock::new(dir: PathBuf, timeout: Duration)
pub struct TenantMigrator;
impl TenantMigrator {
    pub fn new(migrations: laravel::db::Migrations, lock: Arc<dyn MigrationLock>, tenancy: Arc<Tenancy>) -> Self;
    pub async fn migrate(&self, tenant: &Arc<Tenant>) -> Result<usize, TenancyError>;
}
```
- `migrate`: `lock.guard(tenant, work)` where `work` is `self.tenancy.run(tenant.clone(), async { let connection = laravel::db::connection(&naming::connection_name(&tenant.id))?; Migrator { connection, migrations: &self.migrations }.migrate(|_| {}).await })` with errors mapped to `TenancyError::Migration(..)`. `Migrator` is `laravel_database::db::migrations::Migrator` (`migrations.rs:170`); the connection handle is explicit and the run is also inside `Tenancy::run` so migration code sees `current()` and the tenant as the default connection. Returns the number of migrations that ran.
- `PgAdvisoryLock::guard` (R3): on the admin connection run `admin.transaction(async |tx| { poll `SELECT pg_try_advisory_xact_lock({key})` (`scalar::<bool>`), sleeping 50 ms between tries up to `timeout`; when acquired run `work`, store its result in an outer `Option`; return `Ok(())` })`. Timeout -> `Err(Conflict)`. The transaction commit releases the lock on every path. `key = naming::advisory_lock_key(&tenant.id)`.
- `SqliteFileLock::guard`: create the directory, open `<dir>/<id>.sqlite.lock` (create, owner-only), poll `file.try_lock()` every 25 ms until `timeout` (`Conflict` on timeout), run `work`, drop the file (unlocks). Two opens in one process conflict (flock).
- Q5: if running `work` inside the admin transaction makes a nested query on the admin connection join that transaction in a way that breaks provisioning, switch the lock to an unnamed handle from `laravel::db::manager().connect(config)` (`db.rs:693`) and report it.

### Orchestrator addition (from the M1-01 review): no connection URL in any error text
`From<laravel::Error> for TenancyError` keeps the full cause chain (`{error:#}`), and an sqlx connect error can contain the connection URL including the password. Every place in this step, **and the existing `repository/sql.rs` from M1-03 (via its `From<laravel::Error>` path)**, that turns a driver or framework error into `TenancyError::{Database, Provisioning, Migration, Registry}` must pass the text through one `pub(crate) fn scrub(text: &str) -> String` (in `util.rs`) that replaces any `scheme://userinfo@` with `scheme://***@` and any value of a `password=` query parameter with `***`. It also cuts any SQL statement text that sqlx/SQLite appends to an error (for example a trailing `SQL: INSERT INTO ...` part), keeping only the driver's message, because `error.rs` forbids SQL fragments in error text. Extra test: `scrub_removes_appended_sql_text`. Tests: `scrub_removes_userinfo_password`, `scrub_removes_password_query_parameter`, `scrub_leaves_plain_text_unchanged`, and `provisioning_error_never_contains_the_template_password` (build a failing PG/SQLite target whose URL carries a known password and assert the error text and `tracing` output do not contain it).

### Orchestrator addition (from the M1-02 review, N5): a tenant run inside `central` must not inherit central's connection
`DatabaseBootstrapper::wrap` always sets `using_connection("tenant:<id>")` itself, so `central(async { run(a, ..) })` queries tenant A's database. Test: `run_nested_inside_central_uses_the_tenant_connection`.

## Tests to write FIRST (RED, then implement)
Test modules use `#![allow(clippy::unwrap_used, clippy::expect_used)]`. Names are the contract.

Unit tests (no DB), in the modules:
- `ledger.rs`: `evicts_least_recently_used_first`, `touch_refreshes_recency`, `never_evicts_in_flight_entries`, `returns_nothing_when_at_or_under_capacity`, `never_evicts_the_protected_entry`, `replace_keeps_a_single_entry_and_resets_nothing_else`, `remove_returns_the_name`, `all_in_flight_returns_no_victims`.
- `fingerprint.rs`: `equal_inputs_are_equal`, `a_different_descriptor_differs`, `a_different_credential_differs`, `none_and_some_credentials_differ`, `debug_never_contains_the_credential_or_its_hash`.
- `targets.rs`: `pg_url_replaces_only_the_database` (user, password, host, port and `?sslmode=require` preserved), `pg_url_without_a_database_in_the_template`, `pg_url_keeps_a_percent_encoded_password`, `pg_url_accepts_the_postgresql_scheme_and_ipv6_hosts`, `pg_url_rejects_other_schemes_and_garbage_without_echoing_the_input` (assert the error text lacks the password), `pg_descriptor_excludes_the_password`, `different_tenants_get_different_urls_and_fingerprints`, `capacity_budget_is_wired_from_config` (a `TenancyConfig` with default values gives pool max 2 and idle timeout 60 s on the produced `ConnectionConfig`), `typed_postgres_source_is_rejected` (cfg postgres), `mysql_template_is_unsupported` (use a fake driver input if the real one cannot be built; otherwise skip and report), `sqlite_target_does_not_create_missing_files` (cfg sqlite).
- `provision/mod.rs`: `drop_confirmation_matches_only_its_tenant`.
- `database.rs`: `bootstrapper_name_is_database`.

Integration tests (`tests/registry.rs`; harness: central SQLite app like M1-03, one SQLite file per tenant seeded with `CREATE TABLE info(marker TEXT)` and one row `<tenant>-marker`; `Tenancy::new("sqlite", [DatabaseBootstrapper, ContextCarrier])`; a counting `ConnectionSink` wrapper around the real `DatabaseManager` where the test needs call counts):
- `ensure_registers_a_lazy_connection_named_after_the_tenant`: `db::manager().connection_names()` contains `tenant:acme`.
- `queries_inside_run_hit_the_tenants_own_database`: three tenants; inside `tenancy.run(t, async { db::query!("SELECT marker FROM info").scalar::<String>().await })` each gets its own marker.
- `rapid_switching_with_a_small_cap_never_crosses_data`: cap 2, 6 tenants, 300 switches in a deterministic pseudo-random order (fixed seed LCG); every read returns the requested tenant's marker; `registry.len() <= 2` after each run completes.
- `concurrent_runs_across_more_tenants_than_the_cap_never_cross_data`: cap 3, 12 tenants, 240 `JoinSet` tasks each doing run, query, a short `sleep`, assert marker; zero errors; `len() <= 3` once all finished.
- `a_leased_tenant_is_never_evicted_while_work_is_in_flight`: tenant A's future waits on a `Notify`; 20 other tenants cycle through a cap-2 registry; `registry.contains(A)` stays true; A then finishes and still reads its own marker.
- `an_evicted_tenant_is_re_registered_on_next_use_and_reads_its_own_database`.
- `drop_and_reprovision_serves_the_new_database_not_the_old_pool` (SEC-11): provision A through `Provisioning`, insert a row, `destroy` (with `allow_destructive`), provision A again; reading A now returns the **new, empty** database, and the registry entry was rebuilt (counting sink saw a second `add`).
- `a_changed_target_replaces_the_pool` (SEC-11, credential-rotation analogue): a fake `TargetResolver` returns file1 then file2 for the same tenant with different fingerprints; after the second `ensure`, queries read file2's marker; the sink saw `add` twice.
- `an_equal_fingerprint_keeps_the_pool`: two `ensure` calls produce one `add`.
- `a_never_provisioned_sqlite_tenant_fails_closed_and_creates_no_file`: a query inside `run` errors and the file does not exist afterwards.
- `lease_is_released_after_panic_cancel_and_early_error`: after each, in-flight is 0 (the entry becomes evictable: verify by filling the cap and observing it is evicted).
- `registry_overflow_when_everything_is_in_flight_is_allowed`: cap 1, two concurrent leases -> `len() == 2` (soft cap); after both finish, the next miss evicts back to 1.
- `forget_removes_even_when_leased_and_the_next_ensure_re_adds`.

`tests/provisioning.rs` (SQLite provisioner, a real `SqlTenantRepository`, a `TenantMigrator` over `tests/fixtures/tenant_migrations`, a `SqliteFileLock`):
- `create_provisions_migrates_and_marks_ready`: status `ready` in the repository, file exists, `projects` table exists.
- `create_resumes_a_failed_tenant`: first run uses the failing set (status `failed`), second `Provisioning` with the good set ends `ready`, no duplicate rows.
- `failed_provisioning_never_leaves_status_ready_and_returns_the_error`.
- `create_refuses_a_ready_tenant_with_already_exists_and_a_provisioning_tenant_with_conflict`.
- `create_attaches_domains_and_rejects_a_taken_domain_before_creating_any_file`: `DomainTaken`; no tenant row, no sqlite file.
- `destroy_requires_allow_destructive`, `destroy_requires_a_matching_confirmation`, `destroy_evicts_the_pool_then_removes_the_file`, `destroy_is_idempotent_when_the_file_is_missing`.
- `sqlite_create_is_idempotent_and_never_truncates`: data survives a second `create`.
- `sqlite_files_are_owner_only` (`#[cfg(unix)]`, mode `0o600`).
- `sqlite_path_never_escapes_the_directory`: for a table of valid edge ids the path's parent equals the directory.

`tests/migrator.rs`:
- `migrates_a_fresh_tenant_and_reports_the_count`: first run returns 2, second returns 0.
- `tenant_migrations_never_touch_the_central_database`: after migrating a tenant, central has no `projects` table and central's `migrations` table lists only the `tenantkit_` migrations (spike S2).
- `two_tenants_get_their_own_tables_and_data_stays_separate`.
- `the_migrator_enters_the_tenant_scope_through_tenancy_run`: a recording bootstrapper in the `Tenancy` sees the enter and exit around the run.
- `concurrent_migrates_of_one_tenant_serialise_under_the_file_lock`: 4 concurrent `migrate` calls all return `Ok`, and the counts sum to exactly 2 (no duplicate run, no "table already exists").
- `a_held_lock_times_out_with_conflict_and_releases_afterwards`: hold the lock file manually, call `migrate` with a 200 ms timeout -> `Err(Conflict)`; release; `migrate` succeeds.
- `a_failing_migration_returns_migration_error_and_releases_the_lock`: the failing fixture set -> `Err(Migration(_))` with no URL in the text; the next `guard` acquires immediately.
- `migrating_an_unprovisioned_tenant_fails_closed`: error, and no file is created.

## Acceptance (run these yourself; paste the output summary)
```
source ~/.cargo/env
cd /home/pukar777/projects/laravel-tenancy
make check
make test
make test-features
cargo build -p tenantkit --no-default-features
cargo doc -p tenantkit --no-deps --all-features   # no warnings
cargo nextest run -p tenantkit --all-features registry provisioning migrator --stress-count 20   # zero failures
```
All exit 0. Flaky equals failing: report the stress result for every concurrency test.

## Out of scope
Resolvers, middleware, the provider and boot checks, commands (M1-06), schema-per-tenant and RLS, per-tenant DB users and credentials overrides, MySQL and MariaDB provisioning, `create_user`, events, job middleware, cache or storage scoping, `--concurrency` and `--continue-on-error`, PostgreSQL integration tests (M1-07), the testbed, `docs/` edits, git commits.

## Report
Files created and edited, commands and results, test counts and stress results, every framework API used with `file:line` beyond those listed, the answers to Q1 and Q5 as observed (typed source handling; whether the admin transaction affected nested queries), any deviation from this brief or the plan, and an explicit list of what is **not** covered here and left to the testbed (PostgreSQL `CREATE DATABASE`, `DROP DATABASE ... WITH (FORCE)`, the advisory lock).
