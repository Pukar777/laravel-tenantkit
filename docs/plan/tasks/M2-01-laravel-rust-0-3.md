# M2-01: Port tenantkit to laravel-rust 0.5

> **Retargeted 2026-12-23: the target is laravel-rust 0.5.0 (`>=0.5, <0.6`), not 0.3.0.** Everything below that says 0.3 means 0.5, and every 0.3.0 `file:line` must be checked again in `REG/laravel-rust-*-0.5.0/` (most items moved only in line number). The 0.4 and 0.5 sections of `REG/laravel-rust-0.5.0/docs/upgrade.md` apply too. See the item 8 section at the end. The file keeps its name so links stay valid.

Milestone: M2. Executor: **Sonnet high**. Reviewer: **Opus**. Security-critical: **yes**. The port rewrites the registry's target derivation (it refuses a tenant target that reaches the central or template database, SEC-11), the boot checks (INV-3) and the error paths that `util::scrub` protects.
Repo: `/home/pukar777/projects/laravel-tenancy` (branch `main`, **do not commit**; the orchestrator commits after a PASS).
Depends on: nothing in M2. Run `source ~/.cargo/env` first in every shell.

## Goal
tenantkit compiles and passes every gate against `laravel-rust` and `laravel-rust-database` **0.3.0**, with the dependency range `>=0.3, <0.4`, and behaves exactly as before. The only user-visible changes are:
- the framework version;
- the migration signature (`&mut Transaction<'_>`);
- any configuration that 0.3 no longer lets us check, which is now **refused** with a named error (decision D2 in `M2-plan.md`).

No boot check, target refusal or scrubbing rule may become weaker. If keeping one seems to need a weaker rule, stop and report instead of weakening it.

## Context to read first
- `docs/plan/tasks/M2-plan.md` (D1, D2). `AGENTS.md` (hard rules). `docs/plan/tasks/M1-plan.md` §1 (R1-R10) and §6, for why each piece exists.
- **The 0.3 upgrade guide:** `REG/laravel-rust-0.3.0/docs/upgrade.md`, section v0.3.0. It covers:
  - the `AnyConnection` → `Connection`, `AnyTransaction` → `Transaction`, `AnyRow` → `Row` and `sqlx::AssertSqlSafe` → `laravel::db::AssertSqlSafe` table;
  - `laravel::db::DatabaseError` with `as_server_error()`;
  - `PostgresOptions`, `MySqlOptions` and `SqliteOptions` in `laravel::config::database`;
  - PostgreSQL parameter type inference: an untyped `$1` in `concat(..)` or `$1 IS NULL` now needs a cast.
- `REG` = `~/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f`. The 0.3.0 crates are already downloaded there (`laravel-rust-*-0.3.0`). Read the 0.3 source for every API you use and **cite `file:line` from 0.3.0** in your report. Never invent an API. Never copy a 0.2 citation without re-checking it.
- A probe compile of tenantkit against 0.3 (orchestrator, 2026-12-11) gave about 30 errors. The non-mechanical ones are listed below. The rest are the renames in the upgrade table.

## Known non-mechanical changes (each one must be resolved as stated)

1. **`Migrations::by_name` moved** onto a trait: `laravel_database::db::migrations::MigrationsInternals::by_name` (`REG/laravel-rust-database-0.3.0/src/db/migrations.rs:118-130`, "unexported by `laravel`"). tenantkit already depends on `laravel-rust-database` directly. Use the trait from there in `src/migrations.rs` and `src/boot.rs`. The boot check that refuses a tenant migration set also registered on the application must keep working unchanged. Its existing test is `tenant_migrations_registered_on_the_app_are_reported_by_name`.
2. **`PostgresOptions` has no getters in 0.3** (`REG/laravel-rust-core-0.3.0/src/config/database.rs:558-700`: builders only, no `get_database` or `get_username`). `src/registry/targets.rs:223-236` (`pg_source_database`) read the database name of a typed (non-URL) PostgreSQL source to refuse a tenant target that would reach a separate central database. Find out what 0.3 really exposes about a `ConnectionConfig` (a URL accessor, `Debug`, a driver enum, anything public) and cite it.
   - If the database name of a typed source can still be read through a **public, documented** API, keep the comparison.
   - If it cannot, a **typed separate central PostgreSQL connection** is refused with a new named error, at construction of `TemplateTargets` and therefore at boot. Its text says to configure that connection with a URL. Never treat "unknown" as "different".
   - The existing test `a_typed_separate_central_connection_is_compared_by_its_effective_database` is replaced by the new contract test below. Say in the report which branch applied.
   - A typed PostgreSQL **template** is already refused (`a_typed_postgres_template_fails`). Keep that.
3. **SQLite paths** (`src/registry/sqlite_paths.rs`): the module mirrors how the framework resolves a SQLite filename (relative to the application base path, URL options) so that a tenant file can never be the central file. It was written against sqlx's `SqliteConnectOptions` and the 0.2 `Backend::options`. Re-derive the 0.3 rules from the new driver layer (find where 0.3 turns a `sqlite:` URL or `SqliteOptions` into a file path, and cite it). Port the mirror so it gives the **same answer as the framework** for every case in the existing tests. Report every rule that changed in 0.3 (for example how `mode=memory` or a relative path is handled). The existing tests keep their names and assertions. A test whose assertion must change because 0.3 changed a rule is changed only with a sentence in the report saying which framework line forced it.
4. **`Env::set` is gone from the public API** (used by the test `reads_env_with_prefix_and_separator` in `src/config.rs`). Find the 0.3 seam (`REG/laravel-rust-core-0.3.0/src/config/env.rs`, `impl EnvInternals for Env` near line 240, or a builder) and use it. If the seam is not reachable from tenantkit, build the `Env` the way the framework's own tests do and cite that.
5. **Errors and scrubbing:** driver errors now come from `tokio-postgres`, `mysql_async` and `rusqlite`, wrapped in `laravel::db::DatabaseError`. Find how `DatabaseError` formats in `Display` and `Debug`, especially connection errors, and whether they can contain a URL, a user name or a password. Every path where tenantkit logs or returns a driver error must still go through `util::scrub()` (grep for `.to_string()`, `format!` and `tracing::` on error values in `repository/`, `provision/`, `migrate.rs`, `provider.rs` and `registry/`). Any place that downcast `sqlx::Error` now uses `DatabaseError` (`as_server_error()`, `db::is_unique_violation` and the like; cite them).
6. **Raw SQL audit (PostgreSQL inference change):** list every raw SQL statement in `repository/sql.rs`, `repository/sql/*`, `provision/postgres.rs` and `migrate.rs`. Any statement with an untyped parameter in a position where PostgreSQL cannot infer its type (`concat`, `IS NULL`, `COALESCE`, comparisons between two parameters) gets an explicit cast. Report the list, even if nothing changed. Package tests do not reach a PostgreSQL server; M2-02 runs these statements in the testbed.
7. **Migrations:** the central migrations (`database/migrations/*.rs`), the test fixtures (`tests/fixtures/**/*.rs`) and the inline migrations in `src/boot/tests.rs` take `&mut laravel::db::Transaction<'_>`.

## Files in scope
- `Cargo.toml` (workspace): `laravel` and `laravel_database` → `version = ">=0.3, <0.4"`. `Cargo.lock` is updated by cargo. **Do not change the crate's own version**; M2-11 sets 0.2.0.
- `crates/tenantkit/src/**`, `crates/tenantkit/database/migrations/**`, `crates/tenantkit/tests/**`.
- Docs that name the framework version or a renamed type:
  - `README.md`;
  - `crates/tenantkit/README.md`;
  - `crates/tenantkit/docs/quickstart.md`, `configuration.md` and `limits-and-operations.md`. In the "Upstream coupling" section, name `MigrationsInternals::by_name` and the 0.3 versions;
  - `crates/tenantkit/agents/skills/tenantkit/SKILL.md`: 0.2 → 0.3, and any snippet with `AnyTransaction`.
  
  Every code snippet in them must match the 0.3 API. Do not add new documentation.
- `crates/tenantkit/src/lib.rs` crate docs, if they name the version.
- **Not in scope:** `docs/adr/`, `docs/plan/`, `PROJECT.md`, `TASKS.md`, `CHANGELOG.md` (the orchestrator edits these), the testbed (M2-02), and any new feature.
- No new dependencies. If `sqlx` was a direct dependency, remove it. If you think a dependency is needed, stop and report.

## Tests to write FIRST (RED, then implement)
Test modules use `#![allow(clippy::unwrap_used, clippy::expect_used)]`. **The names are the contract.** Every existing test keeps its name, except `a_typed_separate_central_connection_is_compared_by_its_effective_database`, as item 2 says.

Unit tests:
- `src/registry/targets/tests/central.rs`:
  - `a_typed_separate_central_postgres_connection_is_refused_or_compared`. Branch A (a public getter exists): the effective database is compared, and a tenant named like it is refused. Branch B (no getter): construction fails with the new named error, and its text contains neither a URL nor a password. Implement the branch that applies and assert it; the test name stays the same.
  - `a_url_separate_central_postgres_connection_is_still_compared`.
- `src/registry/targets/tests.rs`: `a_sqlite_url_source_resolves_like_the_framework`. It builds the same `sqlite:` URL through the 0.3 framework path and through tenantkit's mirror, and compares the two file paths for a relative path, an absolute path, `mode=rwc`, `?mode=ro`, and a path with `..`. If the framework offers no public way to get the resolved path, assert against the cited rule and say so in the report.
- `src/util.rs`:
  - `scrub_removes_credentials_from_database_error_display`. Build a 0.3 `DatabaseError` (or the real text it produces) for a failed PostgreSQL and a failed MySQL connection to a URL with a password. The scrubbed text has no password and no userinfo. If no public constructor exists, use the exact strings the drivers produce, copied from their source with a `file:line` in a comment.
  - `scrub_keeps_the_sqlstate_code_visible`.
- `src/boot/tests.rs`: `the_tenant_set_check_uses_the_framework_by_name`. A set registered on both the application and tenantkit is still reported, through the 0.3 trait.
- `src/migrations.rs`: `central_migrations_are_named_and_take_a_transaction`. The two central migrations are present by name through `MigrationsInternals::by_name`.

Integration tests: the existing `tests/*.rs` must all pass unchanged in name. Add `tests/provider.rs::boots_on_laravel_rust_0_3_with_sqlite_end_to_end`: boot, create a tenant, migrate, enter it, read a row from its table, all through the public API.

## Acceptance (run these yourself; paste the summaries)
```
source ~/.cargo/env
cd /home/pukar777/projects/laravel-tenancy
make check
make test
make test-features
make test-doc
make doc
cargo build -p laravel-tenantkit --no-default-features
cargo nextest run -p laravel-tenantkit --all-features -E 'binary(registry)' --stress-count 20
cargo nextest run -p laravel-tenantkit --all-features -E 'binary(identification)' --stress-count 20
cargo package -p laravel-tenantkit --allow-dirty --no-verify   # the package list still has the migrations and the skill
grep -rnE "AnyConnection|AnyTransaction|AnyRow|db::sqlx|sqlx::|connection_for" crates README.md   # no hits
```
All commands exit 0, and the grep prints nothing.

## Out of scope
New features of any kind, registry hardening (M2-03), MySQL provisioning (M2-05), the testbed, publishing, ADR and plan edits, and commits.

## Report
- Files changed.
- Every 0.3 API you used, with `file:line`.
- The branch taken for item 2 and why.
- Each SQLite rule that changed (item 3).
- How `DatabaseError` formats (item 5) and every scrub call site you checked.
- The raw SQL list (item 6).
- The commands run and their results, and the test counts before and after.
- Any test whose assertion changed, with the forcing framework line.
- Any deviation from this brief.

---

## Planner refinement (Sonnet high, 2026-12-11), reviewed by the orchestrator

**This section is binding where it differs from the sections above.**

Citation shorthand, all relative to `REG`:

| Shorthand | Path |
|---|---|
| `DB3` | `laravel-rust-database-0.3.0/src` |
| `CORE3` | `laravel-rust-core-0.3.0/src` |
| `FW3` | `laravel-rust-0.3.0/src` |

The orchestrator re-checked the two claims that change the brief:
- `PostgresOptions` has public fields (`CORE3/config/database.rs:558-572`).
- A `write` endpoint `Host::Url` replaces the writer source (`DB3/db.rs:175-195`).

### Orchestrator decisions on the refinement
- **O1. Item 2 takes branch A (compare).**
  - `PostgresOptions.database` and `.username` are public, documented fields (`CORE3/config/database.rs:566,570`).
  - The effective database is `database` when it is `Some` and non-empty, else `username`. The server falls back to the user name (`DB3/db/driver/postgres.rs:96-98`).
  - Add no new error. The existing test `a_typed_separate_central_connection_is_compared_by_its_effective_database` **keeps its name and assertions**; only the builder type changes. The two new tests from the brief are added as well, and `a_typed_separate_central_postgres_connection_is_refused_or_compared` asserts branch A.
  - A typed PostgreSQL **template** stays refused. Reword the doc comment at `targets.rs:90-91`, which says typed options expose no password; that is no longer true.
- **O2. Adopt both stricter PostgreSQL URL rules.**
  - `pg_template_database` falls back to the user `"postgres"` when the URL names no user (`CORE3/config/database.rs:604`). sqlx read `PGUSER`; 0.3 reads no environment variable.
  - An empty last `dbname` resolves to the effective user (`DB3/db/driver/options.rs:275`). This removes the "accepted M1 limit" at `targets.rs:390-395`.
  - New test: `an_empty_dbname_parameter_names_the_user_database`.
- **O3. Adopt Risk 1 (D2).** A template or separate central connection whose `write` or `read` endpoint holds a `Host::Url` connects somewhere the `source` comparison does not describe (`DB3/db.rs:175-195`, `DB3/db/pools.rs:810-812`).
  - `TemplateTargets::with_central` and `TemplateTargets::new` refuse it with a `Config` error that does not echo the URL. They read `configuration().write/read` `.hosts` (`CORE3/config/database.rs:214,217,1103`).
  - `Host::Address` keeps the database and stays allowed.
  - New test: `a_template_or_central_with_a_write_url_endpoint_is_refused`.
  - This gap already existed in 0.2. Name it in the report as a fix, not as a port.
- **O4.** If `cargo deny check` or `cargo audit` fails on the new dependency tree, **stop and report**. Do not edit `deny.toml`, and do not ignore an advisory.
- **O5.** Do not use the `EnvInternals` backdoor (`DB3/lib.rs:17`). Replace `Env::set` with `FromIterator`: `let env: Env = [("K","V"),..].into_iter().collect();` (`CORE3/config/env.rs:273-284`).
- **O6. Docs.**
  - Add one line to `limits-and-operations.md`: 0.3 no longer reads `PG*` environment variables, so put the user and database in the URL.
  - The `SqlTenantRepository` doc comment (`repository/sql.rs:24-54`) describes sqlx's rollback-journal behaviour. Correct it to the 0.3 facts (`DB3/db/driver/sqlite.rs:423-430`: one worker thread per connection, WAL by default for writable files), and cite them. Make no other new documentation.
- **O7. Scrubbing.** Keep the `scrub` rules unchanged; their SQL marker still matches 0.3's message shape (`DB3/db/diagnostics.rs:93-108`). Do not extend any doc promise: `scrub` masks passwords and userinfo, never user, host or database names.

### Verified 0.3 facts for the executor
1. **`MigrationsInternals`.**
   - Import with `use laravel_database::db::migrations::MigrationsInternals as _;` (`DB3/db/migrations.rs:124-135`; module paths `DB3/lib.rs:11`, `DB3/db.rs:15`). Do this in `src/boot.rs`, `src/migrations.rs` and its tests.
   - `laravel::db::migrations` is `pub(crate)` (`FW3/db/mod.rs:40`).
   - `Migrator { connection, migrations }` is unchanged (`DB3/db/migrations.rs:176-179`), and `migrate` is at `:238`.
   - `laravel` pins `laravel-rust-database = "=0.3.0"`, so the types unify.
2. **SQLite mirror** (`registry/sqlite_paths.rs`). The framework rule is at `DB3/db/driver/options.rs:98-105`: if `!in_memory && !filename.is_absolute() && filename != ":memory:"`, then `base_path.join(filename)`, with no normalisation. Rewrite `url_options` to return `{ filename: PathBuf, in_memory: bool }`, following `parse_sqlite_url` (`options.rs:327-414`). The differences from 0.2:
   - **R1.** One `strip_prefix("sqlite:")`, then `split_once('?')`, then `strip_prefix("//")`. Without the prefix it is an error.
   - **R2.** An empty path or `:memory:` is in memory.
   - **R3.** `mode=memory` sets `filename = ":memory:"`.
   - **R4.** `mode=ro` sets `in_memory = false` and `create_if_missing = false`. A file exists if and only if it is neither `in_memory` nor `filename == ":memory:"`.
   - **R5.** Unknown query keys are ignored, but an unknown `mode` value is still an error, and the error never echoes the URL.
   - **R6.** The framework parses `journal_mode`, `synchronous`, `busy_timeout`, `foreign_keys` and `statement_cache_capacity` itself. Delete `FRAMEWORK_PRAGMAS` and the stripping code. `framework_pragma_options_are_removed_before_parsing` keeps its name and its assertions; only `get_filename()` becomes `.filename`.
   - **R7.** Percent-decoding is lossy. Reuse `percent_decode` from `targets.rs`, made byte-exact with `char::to_digit(16)` (no `+`).
   - **Typed `Source::Sqlite`:** the public fields are `filename` and `in_memory` (`CORE3/config/database.rs:951-955`). `SqliteOptions::new()` is in memory until `.filename(p)` is called (`:1001-1005`).
   - **The tenant target** becomes `SqliteOptions::new().filename(&path).create_if_missing(false)`.
   - **New tests:** `memory_mode_and_empty_paths_mean_no_file`, `unknown_query_parameters_do_not_change_the_file`, `a_url_path_is_percent_decoded_lossily`.
   - **For `a_sqlite_url_source_resolves_like_the_framework`,** use the framework as the oracle: `DatabaseManager::new(&Database::default(), base)` (`DB3/db.rs:269`), then `.connect(ConnectionConfig::new(url))` (`:404`), then `SELECT 1`. Compare the file that was created. If no application scope can run it, assert against the cited rule and say so.
3. **`DatabaseError`** (`DB3/db/driver/error.rs:10-44`, re-exported at `FW3/db/mod.rs:48`).
   - `Display` of `Database(ServerError)` is the message only (`:64-68`).
   - A connection failure says ``couldn't connect to database `name` at `host:port` `` (`DB3/db/pools.rs:709-729`). It has no user or password, and the drivers never see a URL.
   - The classifiers `db::is_unique_violation` and `is_foreign_key_violation` keep their `&laravel::Error` signature (`DB3/db/diagnostics.rs:239,248`), so `repository/sql.rs:265,295-296` stay as they are.
   - **The scrub sinks to keep:**
     - `error.rs:134,143,150`;
     - `provider.rs:442`;
     - `tenancy.rs:195`;
     - the already-scrubbed values logged at `commands/migrate.rs:120-121`, `commands/mod.rs:32,43`, `provision/mod.rs:242-253` and `provider.rs:407`.
   - **For `scrub_removes_credentials_from_database_error_display`,** build `DatabaseError::Protocol(..)`, `::Tls(..)` or `::Io(..)` (public variants) wrapped in `laravel::Error`, with these driver texts copied into the test with their citations:
     - tokio-postgres: `error connecting to server` and `invalid configuration` (`tokio-postgres-0.7.19/src/error/mod.rs:399,402`);
     - mysql_async: ``URL error: `{}'`` (`mysql_async-0.37.1/src/error/mod.rs:47`).
     
     Interpolate a URL with a password into each. `ServerError` is `non_exhaustive` and cannot be built.
   - **For `scrub_keeps_the_sqlstate_code_visible`,** use texts that contain a code, such as `ERROR 1062 (23000): Duplicate entry ...` and `(SQLSTATE 23505)`.
4. **Raw SQL audit: no cast is needed.**
   - Every text, JSON or timestamp parameter is compared with or assigned to a typed column.
   - `provision/postgres.rs:13` (`datname = $1`) resolves.
   - `migrate.rs:47` binds `i64`, which matches the `bigint` overload.
   - Never add `::` casts to the shared `query!` statements, because SQLite rejects them; use `CAST(.. AS TEXT)` if one is ever needed.
   - The `Timestamp` → `timestamp without time zone` assignment relies on `SET TIME ZONE 'UTC'` (`DB3/db/driver/postgres.rs:139`). M2-02 proves it on PostgreSQL.
   - Include the planner's statement list in the report: `repository/sql.rs:171,178,190-195,211-216,314-319,332-337,351-359,368-373,387-391`, `provision/postgres.rs:13`, `migrate.rs:47`.
5. **Query API shapes** (`DB3/db/query.rs`):

   | Item | Signature | Line |
   |---|---|---|
   | `select` | `-> Vec<Row>` | `:445` |
   | `select_one` | `-> Option<Row>` | `:464` |
   | `scalar` | — | `:498` |
   | `statement` | — | `:523` |
   | `update` | `-> u64` | `:717` |
   | `bind` | `<T: Into<Value>>` | `:341` |
   | `Transaction::query` | `&mut self` | `DB3/db/transaction.rs:188` |
   | `AssertSqlSafe<S: Into<String>>` | — | `CORE3/db/sql.rs:65-90` |
6. **Unchanged APIs** (cite them in the report, no work needed):
   - `DatabaseManager::{add_connection :291, remove_connection :458, disconnect :428, connect :404, connection :380}` (`DB3/db.rs`);
   - `ConnectionConfig.max_connections` and `.idle_timeout` (`CORE3/config/database.rs:199,209`);
   - `Driver`;
   - `context::add_hidden`;
   - `Request::host()` (`laravel-rust-http-0.3.0/src/http/request.rs:487`);
   - `#[middleware]`;
   - the `Registrar` methods;
   - the `Section` derive;
   - the testing builder (`FW3/foundation/mod.rs:426,466,506`).
7. **Test helpers that also need porting** (the compiler lists them):
   - `tests/common/{app,db,harness}.rs`. `central_file()` hand-parses `sqlite://<abs>?mode=rwc`.
   - `tests/{registry,migrator,provider_postgres}.rs`.
   - `src/registry/targets/tests*`. `sqlite_target_does_not_create_missing_files` uses the framework oracle instead of sqlx `connect()` and keeps its assertions.

### Order of work
1. Record the test counts on the current tree (`make test`).
2. Bump the dependencies and run `cargo update -p laravel-rust -p laravel-rust-database`. `cargo tree -i sqlx` must be empty. Run `cargo deny check` and `cargo audit` right away (O4).
3. Mechanical renames.
4. Migrations and fixtures to `&mut Transaction<'_>`, and the `MigrationsInternals` imports.
5. Port the test helpers (fact 7).
6. Write the new tests and see them fail.
7. Implement the SQLite mirror and the targets changes (O1-O3).
8. `Env`.
9. Docs (O6).
10. The acceptance block, with before and after test counts.

### Risks to watch
- 0.3's SQLite driver uses one worker thread per connection and WAL. Re-run the `registry` and `identification` stress runs, and report any flake.
- Do not add anything beyond O1-O7.

---

## Retarget to 0.5 (orchestrator, 2026-12-23)

**This section is binding where it differs from the sections above.**

### What changes
- **Dependency range:** `>=0.5, <0.6`. Docs and snippets say `laravel-rust = "0.5"`.
- **Facts re-checked by the orchestrator in 0.5.0:**
  - `MigrationsInternals`: `laravel-rust-database-0.5.0/src/db/migrations.rs:139`.
  - `PostgresOptions.database` and `.username` are public: `laravel-rust-core-0.5.0/src/config/database.rs:663,667`.
  - `SqliteOptions.filename` and `.in_memory`: `:1066,1068`.
  - `Env: FromIterator`: `config/env.rs:273`.
  - `DatabaseError`: `db/driver/error.rs:11`.
  - `parse_sqlite_url` (`db/driver/options.rs:403`) is byte-identical to 0.3, so rules R1-R7 stand.
- **PostgreSQL TLS:** `parse_postgres_url` (`:287`) adds `sslrootcert=system`. The fingerprint must cover it; that is M2-03's job.
- **MySQL TLS:** `DriverOptions::resolve` (`:60`) adds a TLS requirement for MySQL `enable_cleartext_plugin`.
- **0.4 and 0.5 breaking changes:** none touches tenantkit's code (orchestrator grep). The executor confirms with its own grep.

### Item 8: retry after a lost connection (0.5)
- **What 0.5 does:** a query outside a transaction that fails with a lost connection is run once more after `connection.disconnect()`, writes included (`db/query.rs:1131-1140`). `Connection::begin` retries the same way (`db/connection.rs:207-216`).
- **Why it stays on the tenant:**
  - The retry uses the same `Connection` handle.
  - That handle owns its `Arc<Entry>` (`connection.rs:25-28`).
  - `disconnect` rebuilds pools from that entry's own configuration (`connection.rs:299-301`).
  - So a retry cannot reach the default or central connection, or another tenant.
- **Edge case:** `forget` is `DatabaseManager::disconnect` plus `remove_connection` (`db.rs:430-468`). A handle that was in flight before `forget` keeps the old `Entry`. If it then hits a lost connection, it reopens pools to **the same tenant's old target**.

### Work for this step
1. Verify or correct the reading above, with citations.
2. Add `a_lost_connection_retry_stays_on_the_tenant_connection` to `tests/registry.rs` if a lost connection can be simulated honestly. If it cannot, give the reason; no fake test.
3. Document the double-write risk in `limits-and-operations.md`:
   - which tenantkit writes run outside a transaction, and whether each one is idempotent;
   - the unique-index advice for apps.
   
   Report any write that is not idempotent; do not fix it here.
4. Leave `forget` unchanged here. Fencing old handles (for example with `Connection::close`, `connection.rs:303-309`, which fails every handle until a reconnect) is added to M2-03.
