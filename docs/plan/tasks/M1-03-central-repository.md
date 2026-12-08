# M1-03: Central migrations and the tenant repository

Milestone: M1. Executor: Sonnet medium. Reviewer: Sonnet high. Security-critical: partly (domain to tenant lookup feeds identification; every query must bind values and use the explicit central connection).
Repo: `/home/pukar777/projects/laravel-tenancy` (branch `main`, **do not commit**).
Depends on: M1-01 (committed). Independent of M1-02. Run `source ~/.cargo/env` first in every shell.

## Goal
Ship the two central tables (`tenants`, `domains`) as package migrations registered through `app.migrations().add(..)`, and the `TenantRepository` trait with a SQL implementation that always talks to the **explicitly named central connection**, so it works unchanged inside a tenant scope.

## Context to read first
- `docs/plan/tasks/M1-plan.md` §1 (R1), §3.3 (API), §4.1 (data model, migration file names), §6 (Database and migration rows), K7 and Q4 (JSON binding).
- `docs/adr/0005-database-and-schema-per-tenant.md` (central pinning), `docs/adr/0006-tenant-identification.md` (domains table).
- `docs/research/spike-results.md` S2 (a migration set; the tenant set must never be registered on an app; here we register only the **central** set, which is correct).
- Framework source, `REG=~/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f`:
  - `REG/laravel-rust-0.2.0/docs/migrations.md` lines 30-62 (migration shape `pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()>`), 251-294 (`migrations!`, `build.rs`, package migrations), and `docs/schema.md` lines 41-48, 191-215, 239, 341, 378-398 (columns, `length`, `primary`, `unique`, `json().default(..)`, `foreign(..).references(..)`, `cascade_on_delete`, `index`, `timestamps`).
  - `REG/laravel-rust-database-macros-0.2.0/src/migrations.rs` lines 40-60: the path is relative to the package's `CARGO_MANIFEST_DIR`, files directly inside the directory only.
  - `REG/laravel-rust-0.2.0/docs/database.md` lines 184-262 (`db::query!`, `{value}` binding, `select`, `select_one`, `scalar`, `update`, `statement`), 334-376 (`FromRow`, `row.try_get`), 463-500 (JSON), 725-760 (`db::transaction` / `connection.transaction`), 866-894 (`db::connection(name)?`, `db::query!(connection, "..")`).
  - `REG/laravel-rust-database-0.2.0/src/db/neutral.rs` lines 204-290 (`AnyConnection::{driver, transaction}`), `src/db/neutral/query.rs` lines 242-320 (`AnyQuery`), `REG/laravel-rust-0.2.0/src/db/mod.rs` lines 41-58 (the facade re-exports, including `is_unique_violation`, `Json`, `AnyRow`).
  - `REG/laravel-rust-0.2.0/docs/packages.md` lines 572-640 (package tests) and `docs/testing.md` lines 59-175.
- Never invent a framework API. Cite `file:line` in the report for each one you used that is not listed here.

## Files in scope
- `crates/tenantkit/build.rs` (new): `#[allow(clippy::print_stdout)] fn main() { println!("cargo::rerun-if-changed=database/migrations"); }` (the workspace lint `print_stdout` is on).
- `crates/tenantkit/database/migrations/2026_12_08_000001_tenantkit_create_tenants_table.rs` and `..._000002_tenantkit_create_domains_table.rs` (new). **The names are part of the contract** (the framework tracks migrations by file name; the `tenantkit_` marker avoids clashes with an app's migrations; `tenants` sorts before `domains` because of the foreign key).
- `crates/tenantkit/src/migrations.rs`, `src/repository/mod.rs`, `src/repository/sql.rs` (new), `src/lib.rs` (declare them inside `cfg_db! { .. }` and re-export `central_migrations`, `TenantRepository`, `SqlTenantRepository`).
- `crates/tenantkit/Cargo.toml`: `[[test]] name = "repository" required-features = ["sqlite"]`.
- `crates/tenantkit/tests/repository.rs` and `tests/common/db.rs` (new; if M1-02 already created `tests/common/mod.rs`, add `pub mod db;` to it).
- No new dependencies. If the embedded migration files trip `missing_docs`, add `#![allow(missing_docs)]` at the top of each migration file and report it.

## What to implement

Migrations (declarative; use exactly this shape, verified against `schema.md`):
```rust
// 2026_12_08_000001_tenantkit_create_tenants_table.rs
use laravel::db::AnyTransaction;
pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema().create("tenants", |table| {
        table.string("id").length(40).primary();
        table.string("status").length(20);
        table.string("strategy").length(20);
        table.json("data").default("{}");
        table.timestamps();
        table.index("status").name("tenants_status_index");
    }).await
}
// 2026_12_08_000002_tenantkit_create_domains_table.rs
    tx.schema().create("domains", |table| {
        table.id();
        table.string("domain").length(253).unique().name("domains_domain_unique");   // verify where `.name` applies for a column unique; use `table.unique("domain").name(..)` if needed
        table.string("tenant_id").length(40);
        table.foreign(["tenant_id"]).references("tenants", ["id"]).cascade_on_delete();
        table.timestamps();
        table.index("tenant_id").name("domains_tenant_id_index");
    }).await
```
Adapt the builder calls to what the schema API really accepts; the resulting tables must match plan §4.1 (columns, nullability, the unique index on `domain`, the foreign key, the two indexes).

`src/migrations.rs`: `laravel::db::migrations!(fn central_migrations = "database/migrations");` exposed as `pub fn central_migrations() -> laravel::db::Migrations` (rustdoc: "Registered by the provider with `app.migrations().add(..)`. Never pass the **tenant** set to `with_migrations`.").

`src/repository/mod.rs`: the trait exactly as in plan §3.3 (`find`, `find_by_domain`, `all`, `domains_of`, `create`, `add_domain`, `transition`, all returning `BoxFuture`), with rustdoc on each method stating its errors.

`src/repository/sql.rs`: `SqlTenantRepository::new(central_connection: impl Into<String>)`. Rules, all binding:
1. Every query is `db::query!(central, "...")` (or `central.query(..)` with binds) where `central = laravel::db::connection(&self.central)?` is resolved **per call**, never the default connection. A failure to resolve is `TenancyError::Database(..)`.
2. Values are always bound (`{value}`), never formatted into the SQL. There is no dynamic SQL in this file.
3. `create`: one `connection.transaction(async |tx| ..)`; insert the tenant with status `pending`, `data`, `created_at` and `updated_at` set to now, then each domain. A pre-check inside the transaction maps an existing id to `AlreadyExists` and an existing domain to `DomainTaken`; if a concurrent insert still raises a unique violation (`laravel::db::is_unique_violation`), re-read the tenant id to decide `AlreadyExists` (id exists) or `DomainTaken`. Nothing is written when it fails.
4. `transition`: first `if !from.can_transition_to(to) { return Err(InvalidTransition { from, to }) }` **before any query**; then `UPDATE tenants SET status = {to}, updated_at = {now} WHERE id = {id} AND status = {from}`; return `Ok(rows_affected == 1)`.
5. `find_by_domain`: one query joining `domains` to `tenants` on `tenants.id = domains.tenant_id` with `WHERE domains.domain = {domain}`. It returns deleted tenants too (the middleware decides what a status means).
6. `add_domain`: unknown tenant is `TenantNotFound`; a taken domain is `DomainTaken`.
7. `all` is ordered by `id`; `domains_of` by `domain`.
8. Decode rows with `row.try_get` (or a `FromRow` struct) into `Tenant`; an unknown `status` or `strategy` value in the database is `TenancyError::Database("unexpected status in the tenants table")` (do not echo the value into a client-visible text; these are 500s anyway). `data` is stored as JSON and read back as `serde_json::Value`: use `laravel::db::Json` / `#[db(json)]` (`database.md:463-500`). **If JSON binding of `serde_json::Value` does not work on both drivers, fall back to a text-typed bind of `value.to_string()` and report it** (plan K7, Q4). `created_at` is a `laravel::time::Timestamp` (`schema.md:173`); if binding or decoding it fails, report the type that works.

## Tests to write FIRST (RED, then implement)
`tests/common/db.rs`: a `TestProvider` whose `register` calls `app.migrations().add(central_migrations())` and registers `SqlTenantRepository::new("sqlite")` as a singleton; `fn create() -> Application` builds `Application::configure().for_testing(env!("CARGO_MANIFEST_DIR"))` with `DB_CONNECTION=sqlite`, `DATABASE_URL=sqlite://<file>?mode=rwc` where `<file>` is a **unique file** `central-<n>.sqlite` inside one process-wide `static OnceLock<tempfile::TempDir>` (atomic counter for `<n>`), and the provider. A helper `async fn migrated(app: &Application)` runs `app.command("migrate --force --no-interaction").await.assert_successful()`. **Never call `.refresh_database()`** (it pins connections in never-committed transactions). Each test makes its own application.

`tests/repository.rs` (`#[laravel::test(app = common::db::create)]`, module `#![allow(clippy::unwrap_used, clippy::expect_used)]`):
- `central_migrations_create_the_tenants_and_domains_tables`: after `migrated`, both tables exist with the documented columns; running `migrate` again changes nothing; `migrate:status` output lists both `tenantkit_` migration names.
- `create_inserts_a_pending_tenant_with_its_domains_atomically`.
- `create_rejects_a_taken_id_with_already_exists_and_writes_nothing`: the original row and its domains are untouched.
- `create_rejects_a_taken_domain_and_rolls_back_the_new_tenant`: the new tenant id does not exist afterwards.
- `domains_are_stored_lowercase`: create with `DomainName::parse("Acme.Example.TEST")`; a direct `SELECT domain` returns the lowercase form.
- `find_returns_none_for_an_unknown_id_and_the_tenant_for_a_known_one`.
- `find_by_domain_returns_the_owning_tenant`, `find_by_domain_returns_none_for_an_unknown_domain`.
- `find_by_domain_returns_a_deleted_tenant_with_status_deleted`: `transition(pending -> deleted)` then lookup.
- `all_is_ordered_by_id` (insert `zeta`, `alpha`, `mid`).
- `domains_of_is_sorted_and_empty_for_an_unknown_tenant`.
- `add_domain_attaches_a_domain`, `add_domain_to_an_unknown_tenant_is_tenant_not_found`, `add_domain_taken_by_another_tenant_is_domain_taken`.
- `transition_applies_a_legal_change_and_returns_true`: `pending -> provisioning`, status updated, `updated_at` not before `created_at`.
- `transition_returns_false_when_the_current_status_differs`: the compare-and-set miss; the status is unchanged.
- `transition_refuses_an_illegal_pair_before_touching_the_database`: `pending -> ready` is `InvalidTransition`, and the row is unchanged.
- `concurrent_transitions_only_one_wins`: 8 `laravel::task::spawn` tasks run `pending -> provisioning` on one tenant; exactly one returns `true`, seven `false`, none errors.
- `data_round_trips_nested_json`: `{"plan":"pro","limits":{"seats":5},"tags":["a","b"]}` is stored and read back equal.
- `created_at_is_set_on_insert_and_decoded`: it is within a few seconds of `laravel::now()`.
- `repository_uses_the_named_central_connection_even_when_the_default_is_overridden`: inside `laravel::db::using_connection("does_not_exist", async { repo.find(..).await })`, the call succeeds (proves the repository never uses the default).
- `unknown_central_connection_is_a_database_error`: `SqlTenantRepository::new("nope").find(..)` is `Err(TenancyError::Database(_))` and the message names no credentials.

Unit tests in `src/migrations.rs`:
- `central_migrations_has_exactly_the_two_named_migrations`: names (via `Migrations::by_name()`, `#[doc(hidden)]` but public; or the derived `Debug` output if `by_name` is not usable) are the two file names without `.rs`.
- `tenants_migration_sorts_before_domains_migration` (foreign key order).

## Acceptance (run these yourself; paste the output summary)
```
source ~/.cargo/env
cd /home/pukar777/projects/laravel-tenancy
make check
make test
make test-features
cargo build -p tenantkit --no-default-features
cargo doc -p tenantkit --no-deps --all-features   # no warnings
```
All exit 0. Run `cargo nextest run -p tenantkit --all-features repository --stress-count 10` and report the result.

## Out of scope
Registering the central migrations from a provider (M1-06 does it; the test provider here does it for tests only), tenant migrations, the registry, provisioning, resolvers, middleware, commands, PostgreSQL-specific tests (the testbed covers PG in M1-07), the testbed, `docs/` edits, git commits.

## Report
Files created and edited, commands and results, test count and stress result, every framework API used with `file:line` beyond those listed, how `data` and `created_at` were bound and decoded (and any fallback taken), whether the embedded migration files needed `#![allow(missing_docs)]`, and any deviation from this brief or the plan.
