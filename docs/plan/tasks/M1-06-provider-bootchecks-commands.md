# M1-06: Service provider, boot checks and console commands

Milestone: M1. **Orchestrator override (2026-12-09): executor Sonnet high, reviewer Opus**, because this step wires the delete path and the central-collision boot checks. Original line follows. Executor: **Sonnet medium**. Reviewer: **Sonnet high**. Security-critical: **partly** (the boot checks are the INV-3 gate: an unsafe configuration must stop boot with a named error).
Repo: `/home/pukar777/projects/laravel-tenancy` (branch `main`, **do not commit**).
Depends on: M1-04 and M1-05 (committed). Run `source ~/.cargo/env` first in every shell.

## Goal
Wire everything into one drop-in provider and make unsafe setups impossible to boot:
1. `TenancyServiceProvider`: discovers `TenancyConfig`, registers the singletons, the central migrations, the commands and the identification middleware, and runs the boot checks.
2. `run_boot_checks`: a **pure** function that returns every named `BootCheckError` and the `BootWarning`s.
3. Commands `tenants:create`, `tenants:list`, `tenants:migrate`.

## Context to read first
- `docs/plan/tasks/M1-plan.md` §1 (R1, R4, R9, R10), §3.6 (exact API), §4.2 (naming), §6 (Provider, Console, Testing rows), K4, K8, Q2, Q3, Q8, Q11.
- `docs/adr/0003-future-wrapping-bootstrappers.md`, `docs/adr/0005-database-and-schema-per-tenant.md` (boot checks, budget), `docs/research/spike-results.md` S2 (the tenant set must never reach `with_migrations`), S3 (database queue and cache stores resolve the default connection at call time), S7 (budget numbers).
- `docs/spec/security-scenarios.md` INV-3.
- Framework source, `REG=~/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f`:
  - `REG/laravel-rust-0.2.0/src/foundation/provider.rs` lines 60-115 (hook order and signatures: `config`, `register`, `boot`), `REG/laravel-rust-0.2.0/docs/packages.md` lines 60-200 (providers, `config.discover(env!("CARGO_CRATE_NAME"), env)`, `with_providers`), 264-285 (routes), 572-650 (package tests).
  - `REG/laravel-rust-0.2.0/src/container/registrar.rs` lines 147, 183, 335, 386, 441, 575-640 (`config()`, `cache()`, `middleware()`, `commands()`, `migrations()`, `singleton`, `singleton_as`). The factory is `Fn(Container) -> Future<Result<T>>`; inside it `app.config()` reads config and `app.resolve::<laravel::db::DatabaseManager>().await?` resolves the manager (used at `REG/laravel-rust-0.2.0/src/foundation/mod.rs:864`, `console.rs:288,691`); `laravel::db::manager()` is the free-function equivalent (`REG/laravel-rust-database-0.2.0/src/db.rs:790`) and needs the app context.
  - `REG/laravel-rust-0.2.0/src/foundation/mod.rs` lines 1120-1135 (the application's final `Migrations` is bound as an instance and can be resolved at `boot`).
  - `REG/laravel-rust-database-0.2.0/src/db/migrations.rs` lines 66-130 (`Migrations::{add, by_name, validate}`; `by_name` is public but `#[doc(hidden)]`, Q2; `Migrations: Clone + Default`).
  - `REG/laravel-rust-core-0.2.0/src/config/{database.rs:41-130, queue.rs:47,119,282, cache.rs:45,107,272, session.rs:17-40,93, app.rs:63}` and `config/mod.rs:260-291` (the config structs the checks read; also how an env var such as `DB_QUEUE_CONNECTION` surfaces as `DatabaseQueue.connection: Option<String>`; confirm the env var names by reading these files, do not trust the names in this brief).
  - `REG/laravel-rust-console-0.2.0/src/console/mod.rs` lines 168-187, 330-350 and docs `REG/laravel-rust-0.2.0/docs/console.md` lines 46-210 (command shape, `Commands::add::<C>()`), `console/output.rs` lines 381-626 (`line`, `info`, `success`, `warn`, `error`, `table`).
  - `REG/laravel-rust-0.2.0/docs/testing.md` lines 59-175 and `src/testing/console.rs` lines 52-90 (`app.command("..")`, `.assert_successful()`, `.assert_failed()`, output assertions: read the real method names there).
  - `REG/laravel-rust-http-0.2.0/src/http/middleware/pipeline.rs` lines 1074-1115 (`MiddlewareConfig::append`).
- Everything built in M1-01 to M1-05 (read the committed code, not just the plan; where the code differs from the plan, the code wins and the report says so).
- Never invent a framework API. Cite `file:line` in the report for each one you used that is not listed here.

## Files in scope
- `crates/tenantkit/src/provider.rs`, `src/boot.rs`, `src/commands/{mod.rs,create.rs,list.rs,migrate.rs}` (new), `src/lib.rs` (declare in `cfg_db!`; `boot.rs` and its pure types compile always so the checks are unit-testable without a driver; re-export `TenancyServiceProvider`, `run_boot_checks`, `BootInputs`, `BootWarning`).
- `crates/tenantkit/Cargo.toml`: `[[test]]` entries `provider`, `boot_commands`, `commands` with `required-features = ["sqlite"]`.
- `crates/tenantkit/tests/provider.rs`, `tests/commands.rs` (new), extending `tests/common/`.
- `crates/tenantkit/tests/fixtures/tenant_migrations/` already exists from M1-04; reuse it.
- Nothing else. No new dependencies (`clap` comes through `laravel::console::clap`).

## What to implement (exact signatures and semantics)

### Provider (`provider.rs`)
```rust
pub struct TenancyServiceProvider { tenant_migrations: laravel::db::Migrations, extra: Vec<Arc<dyn Bootstrapper>> }
impl TenancyServiceProvider {
    pub fn new(tenant_migrations: laravel::db::Migrations) -> Self;
    pub fn bootstrapper(self, bootstrapper: impl Bootstrapper) -> Self;   // appended after Database and ContextCarrier
}
impl laravel::foundation::ServiceProvider for TenancyServiceProvider { config, register, boot }
```
- `config(&self, config, env)`: `config.discover(env!("CARGO_CRATE_NAME"), env)` so `TenancyConfig` is loaded from `TENANCY_*` (a derived section of a package crate is not discovered automatically, `packages.md:184-196`). Verify with a test that `app.config().section::<TenancyConfig>()` returns the env values.
- `register(&self, app: &mut Registrar)` in this order:
  1. `app.migrations().add(central_migrations())` (the **central** set only).
  2. Singletons built from `app.config()`: `SqlTenantRepository::new(<central connection name>)` registered with `singleton_as::<dyn TenantRepository>`; `HostPolicy` from `central_domains` (parse each with `DomainName::parse`, a bad value is a factory error naming the variable, not its value); `ConnectionRegistry` (`TemplateTargets::new(&template_connection, &tenancy_config, sqlite_dir)`, `DatabaseManager` as the sink, `capacity = tenancy_config.capacity()`); `Tenancy` (`Tenancy::new(<driver name>, [DatabaseBootstrapper, ContextCarrier, ..extra])`; read M1-02 for the real constructor); the provisioner chosen by the template driver (`PostgresProvisioner::new(admin)` on `cfg(feature = "postgres")`, `SqliteProvisioner::new(dir)` on `cfg(feature = "sqlite")`, otherwise `Unsupported`), where `admin` is the **template connection handle**; `TenantMigrator::new(self.tenant_migrations.clone(), lock, tenancy)` with `PgAdvisoryLock` or `SqliteFileLock` by driver and a 30 s timeout constant; `Provisioning` (with `allow_destructive`); `ResolverChain::try_new([SubdomainResolver, DomainResolver])` and `Identification`.
  3. `app.commands().add::<CreateTenantCommand>().add::<ListTenantsCommand>().add::<MigrateTenantsCommand>()`.
  4. When `install_middleware` is true: `app.middleware().append(identify_tenant)` (R4, K8). Keep the line in one place and document that `trust_hosts` is untouched.
  Resolve the connection names once, from `config.database.default` and `TenancyConfig::{central_connection_name, template_connection_name}`; never hard-code `"default"`.
  Each singleton factory returns `Err(laravel::Error)` (from `TenancyError`) on bad config instead of panicking.
- `boot(&self, app: &Container) -> laravel::Result<()>`: assemble `BootInputs` (config, the `TenancyConfig`, the application's resolved `Migrations`, `self.tenant_migrations`, the template driver and whether its source is a URL), call `run_boot_checks`; on `Err(e)` return `Err(TenancyError::Boot(e).into())` so boot stops with the **named** message; on `Ok(warnings)` log each with `tracing::warn!` (no tenant data). If resolving the app's `Migrations` fails (it must exist when the `database` feature is on), treat that as a boot error `TemplateConnectionUnusable`-free: return the framework error.
- The provider must not run a query. It only reads configuration and the in-memory migration sets. No network or file access at boot.

### Boot checks (`boot.rs`, pure)
```rust
pub struct BootInputs<'a> {
    pub config: &'a laravel::config::Config,
    pub tenancy: &'a TenancyConfig,
    pub app_migrations: &'a laravel::db::Migrations,
    pub tenant_migrations: &'a laravel::db::Migrations,
    pub template_driver: laravel::db::Driver,
    pub template_is_url: bool,
}
pub fn run_boot_checks(inputs: &BootInputs<'_>) -> Result<Vec<BootWarning>, BootCheckError>;
#[derive(Debug, PartialEq, Eq)] pub enum BootWarning { NoCentralDomains, CapacityBelowExpected { capacity: usize, expected: usize } }
```
Checks, **in this order**, first failure returned (each maps to the named `BootCheckError` variant already defined in M1-01; reuse the committed names and texts):
1. `CentralConnectionMissing`: the central connection name is not in `config.database.connections`.
2. `DefaultConnectionNotCentral`: `config.database.default != central`. (The default connection must be central: it is where the session, cache, queue and any untouched query go when no tenant is in scope.)
3. R10 pin checks, **only when the driver in use is `database`**: queue (`QueueConnectionNotCentral` for the default queue connection when it is a database queue whose `connection` is not exactly the central name; `None` fails, the connection must be pinned **explicitly**), cache (`CacheConnectionNotCentral`, default store when it is a database store), session (`SessionConnectionNotCentral`, when `driver == database`). A `sync`/`memory`/`redis` driver never triggers these.
4. `TenantMigrationsRegisteredOnApp`: any migration name in `tenant_migrations` also present in `app_migrations` (intersection by name through `by_name()`; fallback in K4/Q2: if `by_name` is not callable, compare the derived `Debug` output of both sets and document it). `names` is sorted.
5. `TemplateConnectionUnusable`: Postgres template with `template_is_url == false` ("must be a URL, see the quickstart"); MySQL or MariaDB driver ("not supported in M1").
Warnings (only when no error): `NoCentralDomains` when `central_domains` is empty; `CapacityBelowExpected { capacity, expected }` when `expected_active_tenants` is set and `tenancy.capacity() < expected`.
Never include a connection URL, a password or an env var **value** in any error text, only names.

### Commands (`commands/`)
All three: `#[derive(clap::Parser)] #[command(name = "tenants:..")]` (import `clap` from `laravel::console`), `#[laravel::console::command] impl X { async fn handle(self, console: &mut Console, <Inject<T> ..>) -> laravel::Result<()> }`, exactly the shape in `console.md:46-210`. Short rustdoc on the struct (clap prints it as the description).
- `tenants:create <ID> --domain <HOST>...`: `id` parsed to `TenantId` (try `value_parser` with `FromStr`; if clap rejects `TenantId`, take a `String` and parse in `handle`, Q3). `--domain` repeatable (`num_args`/`action = Append`), at least one, each parsed with `DomainName::parse`. Calls `Provisioning::create`. Success: `console.success(...)` with the id and the number of migrations that ran. Failure: print the error text through `console.error` and return the error (non-zero exit); a taken id or domain gives a clear one-line message.
- `tenants:list`: a table (`console.table`) with `ID`, `STATUS`, `STRATEGY`, `DOMAINS`, created date, from `TenantRepository::list` (M1-03). An empty list prints `No tenants.` and exits 0.
- `tenants:migrate [--tenant <ID>]`: with `--tenant`, migrate that one (unknown -> error, non-zero). Without, `repo.list()`, filter to `Ready`, migrate **sequentially**, stop at the first failure (R9, no concurrency flags in M1), and print one line per tenant plus a final summary. Zero ready tenants prints `No ready tenants.` and exits 0. A tenant that is not `Ready` and was named with `--tenant` is an error (`TenantUnavailable`), not a silent skip.
No command prints a URL or a password.

### Orchestrator addition (from the M1-04 review)
- Build the PostgreSQL admin handle for `PostgresProvisioner` and `PgAdvisoryLock` with `db::manager().connect(template_config)` (an on-demand handle), never the named central connection; their constructors refuse a named one (M1-04 F2).
- Pass an **absolute** SQLite tenant directory: `config.app.storage_path(tenancy.sqlite_directory)`, never a cwd-relative path.
- `TemplateTargets::new` takes a fourth argument `base_path: &Path` (M1-04 round 2): pass the app base path from `config.app` (the same base the framework uses to resolve relative SQLite paths, `laravel-rust-database-0.2.0/src/db/backend.rs:317-323`). Never the process cwd.
- The base path must be the **same** value the framework's `DatabaseManager` resolved central with (`config.app.base_path`, `laravel-rust-core-0.2.0/src/config/app.rs:52`); tenantkit cannot cross-check it because the framework keeps its own copy private (accepted M1-04 limit).
- Build `SqliteProvisioner` and `SqliteFileLock` on `TemplateTargets::sqlite_directory()` (the canonical directory), never on a separately computed path: `Provisioning::destroy` checks the registry's directory but the provisioner deletes in its own, so a mismatch could delete central. Test: `sqlite_registry_provisioner_and_lock_share_one_directory`.
- Boot check (INV-3): construct `TemplateTargets` at boot so a template whose own database would collide with a tenant naming scheme (a central SQLite file inside the tenant directory) fails the boot with `TemplateConnectionUnusable`. Test: `boot_fails_when_the_central_sqlite_file_is_inside_the_tenant_directory`.

### Orchestrator addition (from the M1-05 Opus review)
- Register `identify_tenant` with `append` so it runs after `TrustHosts` (K8); leave `trust_hosts` untouched (R4). Document that a DB-touching global middleware placed before it runs outside any tenant, and that central routes reached on a tenant host run in that tenant's scope until M2 adds `central_only`/`tenant_only`.
- Note: on a central host the middleware runs `tenancy.central(..)` (accepted deviation D1), so `is_central()` is true there.
- Boot checks (INV-3), each with a test: refuse an empty central-domain list while `SubdomainResolver` is configured (`BootCheckError`, not just the `NoCentralDomains` warning); refuse appending the middleware when `Tenancy` or `Identification` is not registered.
- Verify the global middleware covers every route that reaches a handler: the 404 fallback, the `api` group, and framework routes. Add one test per kind.
- `tenants:create` warns when the id contains `_` and subdomain identification is configured (such ids are unreachable by subdomain).

 (RED, then implement)
Test modules use `#![allow(clippy::unwrap_used, clippy::expect_used)]`. Names are the contract.

Unit tests, `boot.rs` (build `Config` values programmatically or through the test helper you find in the framework; `Config` has public section fields, `config/mod.rs:260-291`; if building one is awkward, add a small `fn config_with(..)` test helper and say so):
- `a_correct_setup_passes_with_no_warnings`
- `a_missing_central_connection_fails_with_its_name`
- `a_default_connection_that_is_not_central_fails`
- `an_unpinned_database_queue_fails` (found `None`), `a_database_queue_pinned_elsewhere_fails`, `a_database_queue_pinned_to_central_passes`, `a_sync_queue_needs_no_pin` (R10)
- `an_unpinned_database_cache_store_fails`, `a_memory_cache_store_needs_no_pin`
- `an_unpinned_database_session_fails`, `a_memory_session_needs_no_pin`
- `tenant_migrations_registered_on_the_app_are_reported_by_name` (sorted names)
- `disjoint_migration_sets_pass`
- `a_typed_postgres_template_fails` (`template_is_url = false`, `Driver::Postgres`)
- `a_sqlite_template_needs_no_url`
- `a_mysql_template_is_unsupported_in_m1`
- `checks_run_in_the_documented_order` (two violations at once return the earlier one)
- `no_central_domains_is_a_warning_not_an_error`
- `capacity_below_expected_warns_with_both_numbers`
- `error_texts_never_contain_a_url_or_a_password` (feed a config whose connection URL contains `s3cret`; assert no error `Display` or `Debug` contains it)

Integration tests (`tests/provider.rs`; the M1-03 central SQLite harness extended with the provider through `Application::configure().for_testing(env!("CARGO_MANIFEST_DIR")).with_providers(|p| { p.add(TenancyServiceProvider::new(tenant_migrations())); })`; `TENANCY_CENTRAL_DOMAINS=app.test`; `TENANCY_SQLITE_DIRECTORY` and `APP_STORAGE` or the equivalent storage path set to a unique tempdir; read `foundation` docs for the env var that moves `storage_path`, else configure through `with_config`):
- `the_provider_loads_tenancy_config_from_the_environment`: `TENANCY_MAX_ACTIVE_POOLS=7` is visible as `capacity() == 7`.
- `every_singleton_resolves`: `Tenancy`, `ConnectionRegistry`, `dyn TenantRepository`, `Provisioning`, `TenantMigrator`, `Identification`, `HostPolicy` each resolve from the container.
- `central_migrations_are_registered_and_the_tenant_set_is_not`: after `migrate --force`, the central database has `tenants` and `domains`, and **not** the fixture's `projects` table.
- `the_identification_middleware_is_installed_by_default`: `http://nope.app.test/` -> 404, `http://app.test/` -> not 404 (a host-app route is registered for the test).
- `install_middleware_false_leaves_requests_unidentified`: `TENANCY_INSTALL_MIDDLEWARE=false`, `http://nope.app.test/whoami` reaches the handler and `is_central()` is false (no tenant, no gate): document in the test that this is the opt-out and the app then owns identification.
- `boot_fails_with_a_named_error_when_the_default_connection_is_not_central`: set `TENANCY_CENTRAL_CONNECTION=tenantkit_central` (not defined) -> application boot/`create` + first use fails with the `CentralConnectionMissing` text (find out where boot errors surface in a test app and assert there; report it).
- `boot_fails_when_the_tenant_migrations_are_registered_with_with_migrations`: the test builder passes the fixture set to `.with_migrations(..)` as well -> `TenantMigrationsRegisteredOnApp`.
- `boot_fails_for_a_database_session_driver_not_pinned_to_central`: `SESSION_DRIVER=database` without `SESSION_CONNECTION`.
- `provisioning_end_to_end_through_the_container`: resolve `Provisioning`, `create` tenant `acme` with a domain, then `http://acme.app.test/whoami` serves `tenant:acme` and a query inside returns data from `acme`'s own SQLite file (SQLite provisioner; this is the first test that exercises M1-02, 03, 04 and 05 together).

`tests/commands.rs` (`app.command("..")`; `TestCommand` helpers per `testing/console.rs:52-90`):
- `tenants_create_provisions_a_tenant_and_prints_success`, `tenants_create_requires_a_domain` (clap error, failed), `tenants_create_rejects_an_invalid_id` (`Acme`, `a`, `a-b`), `tenants_create_twice_reports_already_exists_and_fails`, `tenants_create_rejects_a_taken_domain`.
- `tenants_list_prints_a_table_with_status_and_domains`, `tenants_list_with_no_tenants_says_so`.
- `tenants_migrate_runs_all_ready_tenants`, `tenants_migrate_one_tenant_by_id`, `tenants_migrate_unknown_tenant_fails`, `tenants_migrate_skips_non_ready_tenants_when_running_all` (a `failed` tenant is not touched), `tenants_migrate_named_non_ready_tenant_fails`, `tenants_migrate_stops_at_the_first_failure` (use a tenant whose SQLite file was deleted), `tenants_migrate_with_no_ready_tenants_exits_zero`.
- `no_command_output_contains_a_connection_url` over the failure cases.

## Acceptance (run these yourself; paste the output summary)
```
source ~/.cargo/env
cd /home/pukar777/projects/laravel-tenancy
make check
make test
make test-features
cargo build -p tenantkit --no-default-features
cargo build -p tenantkit --no-default-features --features sqlite
cargo build -p tenantkit --no-default-features --features postgres
cargo doc -p tenantkit --no-deps --all-features   # no warnings
cargo nextest run -p tenantkit --all-features provider commands boot --stress-count 10   # zero failures
```
All exit 0.

## Out of scope
Schema-per-tenant, RLS, per-tenant credentials, MySQL and MariaDB provisioning, `tenants:delete`, `tenants:suspend` and other lifecycle commands, events, queue, cache, storage and mail bootstrappers, `--concurrency`, `--continue-on-error`, `tenant_only` and `central_only` middleware, `trust_hosts` changes, PostgreSQL integration tests (M1-07), the testbed, `docs/` edits, git commits.

## Report
Files created and edited, commands and results, test counts and stress results, every framework API used with `file:line` beyond those listed, how a boot error surfaces in a test application (where and how asserted), the answers to Q2 (was `by_name` usable or did the Debug fallback ship) and Q3 (did clap accept `TenantId`), the env var names you confirmed for the queue, cache and session pins, whether `config.discover` worked as documented, any deviation from this brief or the plan.
