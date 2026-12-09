# M1-07: Testbed TaskBoard, cells db-pg and db-sqlite, SEC-04, SEC-05 and SEC-11

Milestone: M1. Executor: **Sonnet medium**. Reviewer: **Sonnet high**. Security-critical: **yes** (these tests are the proof of the isolation claims; a weak assertion here is a false release gate).
Repo: **`/home/pukar777/projects/tenantkit-testbed`** (a separate repository, branch as it is now, **do not commit**). The package lives in `/home/pukar777/projects/laravel-tenancy` and is **read-only** in this step: if the package needs a change, stop and report it as a finding, do not edit it.
Depends on: M1-06 (committed in the package repo). Run `source ~/.cargo/env` first in every shell. Docker must be running (`docker compose` v2).

## Goal
Make the testbed consume `tenantkit` as a real customer would and prove, against real PostgreSQL 17 and real SQLite files, that:
1. A small TaskBoard app (organisations = tenants, projects, tasks) works end to end: provisioning, host-based identification, tenant migrations, isolation of data.
2. **SEC-04** (concurrent requests never share context), **SEC-05** (failure paths leave no tenant context behind) and **SEC-11** (no wrong database connection after a tenant switch) hold.
3. `make test-all` runs the cells `db-pg` and `db-sqlite` and exits 0 only if everything passes, three times in a row (flaky equals failing).

## Context to read first
- `docs/plan/testbed-plan.md` (in the package repo) sections 2, 4, 5, 8; `docs/spec/security-scenarios.md` SEC-04, SEC-05, SEC-11 and INV-1/2; `docs/plan/tasks/M1-plan.md` §1 (R4, R7, R8), §9, K10, K12, Q9, Q10.
- The testbed: `README.md`, `Makefile`, `app/CLAUDE.md` and `app/AGENTS.md` (framework conventions for this app, read first), `app/src/{app.rs,lib.rs,testing.rs}`, `app/src/routes/`, `app/.env.testing`, `app/.config/nextest.toml`, `docker/compose.yml` (postgres runs with `max_connections=500`, data on tmpfs), `scripts/summary.py`.
- The package's public API as built in M1-01 to M1-06: read `crates/tenantkit/src/lib.rs` and its rustdoc (`cargo doc -p tenantkit --open` is not needed, read the sources). **The committed code wins over the plan.**
- Framework docs and source (`REG=~/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f`): `REG/laravel-rust-0.2.0/docs/{testing.md,routing.md,database.md,migrations.md,middleware.md}`; `docs/packages.md` lines 572-650; `src/foundation/console.rs` line 192 (`Application::serve`) for the real-socket tests; `src/testing/request.rs` lines 57-125, 195 (absolute-URI hosts, `.header`).
- Never invent a framework or package API. Cite `file:line` in the report for each one you used that is not obvious from the docs above.

## Files in scope (all under `/home/pukar777/projects/tenantkit-testbed`)
- `app/Cargo.toml`: the `tenantkit` dependency, a `testbed-debug` feature, dev-dependencies, test `[[test]]` settings if needed.
- `app/src/taskboard/{mod.rs,handlers.rs,routes.rs,debug.rs}` (new), `app/src/lib.rs`, `app/src/app.rs`, `app/src/routes/{web.rs,api.rs}` (wire the TaskBoard routes), `app/database/tenant_migrations/*.rs` (new directory, **not** `database/migrations`), `app/.env.testing`.
- `app/tests/common/mod.rs` plus `harness.rs` (new), and the test files named below. The existing `welcome.rs`, `api.rs`, `infrastructure.rs` keep passing untouched (they use `refresh_database()` and run on the central DB: confirm they still pass with the provider installed; if the provider breaks them, report instead of editing them).
- `Makefile`, `scripts/pkg-source.sh` (new), `app/.config/nextest.toml`, `scripts/summary.py` (small, optional), `README.md`, `.gitignore` (generated files).
- Nothing in the package repo. No `docs/` edits there.

## What to build

### 1. Dependency switch (`PKG_SOURCE`)
`app/Cargo.toml`: `tenantkit = { version = ">=0.0.0, <0.2", default-features = false, features = ["postgres", "sqlite"] }` (check the exact feature names in the package's `Cargo.toml`). The range is deliberate: the workspace version is still `0.0.0` while this step runs (M1-08 bumps it to `0.1.0`), and a `[patch]` entry must satisfy the version requirement, so a plain `"0.1"` would not resolve yet.
`Makefile`: `PKG_SOURCE ?= path`. A script `scripts/pkg-source.sh <mode>` writes the gitignored file `app/.cargo/pkg-source.toml`:
- `path`: `[patch.crates-io]` with `tenantkit = { path = "../../laravel-tenancy/crates/tenantkit" }` (path relative to `app/`; verify that it resolves).
- `git`: `tenantkit = { git = "$TENANTKIT_GIT", rev = "$TENANTKIT_REV" }` with both variables required, else the script exits non-zero with a clear message.
- `crates`: an empty file (resolves from crates.io, which only works after the release).
- anything else: exit non-zero.
All `cargo` invocations in the Makefile pass `--config .cargo/pkg-source.toml` (cargo reads `[patch]` from config files). If cargo rejects that, fall back to the script rewriting a marked block in `app/Cargo.toml`, and report. Add a Makefile target `pkg-source` that runs the script and is a prerequisite of `test`. `PKG_SOURCE=git` and `crates` are implemented but only `path` is exercised in M1: say so in the README.
`Makefile` `clean` must also remove `app/storage/tenants` and `app/.cargo/pkg-source.toml`.
Add the feature `testbed-debug = []` (not default). The Makefile `test` target passes `--features testbed-debug` to `cargo nextest run`. A test `debug_feature_is_enabled_in_tests` asserts `cfg!(feature = "testbed-debug")` so a forgotten flag fails loudly.
Per-cell nextest filter: in the `db-sqlite` cell pass `-E 'not test(/^pg_/)'`; tests whose name starts with `pg_` run only in `db-pg`. Keep `--no-tests=fail`.

### 2. The TaskBoard app (small, real, deterministic)
- Tenant migrations in `app/database/tenant_migrations/` via `laravel::db::migrations!(fn tenant_migrations = "database/tenant_migrations")` in `app/src/taskboard/mod.rs`: `projects(id, name, timestamps)` and `tasks(id, project_id fk cascade, title, done bool default false, timestamps)`, ANSI-portable column types that work on PostgreSQL and SQLite (read `schema.md`; the framework's schema builder does this).
- `app/src/app.rs`: `.with_providers(|p| { p.add(TenancyServiceProvider::new(tenant_migrations())); })` and the routes. The **tenant set must never be passed to `with_migrations`** (the provider's boot check will fail the boot if it is; that failure is the point).
- Routes (host-based; central host is `app.test`, set `TENANCY_CENTRAL_DOMAINS=app.test` in `.env.testing`):
  - `GET /api/projects`, `POST /api/projects` (`{name}`), `GET /api/projects/{id}/tasks`, `POST /api/projects/{id}/tasks` (`{title}`): tenant data, via `laravel::db::query!` on the default connection (inside a request the default connection is the tenant's; **do not name a connection in handlers**, that is the whole point). Responses include the tenant id from `tenantkit::current()`.
  - `GET /api/whoami`: JSON `{ "tenant": "<id>", "marker": "<first projects.name>" }`. Fails with `NoTenant` (500) on a central request.
  - `GET /api/context`: JSON `{ "tenant": <id|null>, "central": <bool> }` from `tenantkit::try_current()` and `is_central()`. Works for central and tenant hosts.
  - SEC-04 helpers: `GET /api/slow?ms=N` (sleep before and after the query, `N` capped at 100), `GET /api/nested` (inside the tenant, runs `tenantkit::central(|| ..)` reading a central table and then reads the tenant marker again), `GET /api/spawned` (reads the marker inside `tenantkit::spawn(..)` and awaits it).
  - SEC-05 helpers: `GET /api/boom` (panics), `GET /api/fail` (returns an error early), `GET /api/hang` (increments a static `STARTED` counter, then awaits forever while holding a guard that increments `DROPPED` on drop).
  - Central admin (small): `POST /api/signup` `{id, domain}` on the central host only (calls `Provisioning::create`, returns 201 or the error status; a request on a tenant host returns 404). Keep it under 40 lines; it exists so the provisioning path is exercised through HTTP once.
  - `testbed-debug` only (`app/src/taskboard/debug.rs`): a global response middleware adding `X-Debug-Tenant: <id|none>` from `try_current()`, and `GET /_debug/context` (same JSON as `/api/context`, plus `started` and `dropped` counters).
- Every row's content embeds its tenant id (`marker-<id>` for the seeded project) so a leak is visible in the data.
- Keep handlers short (< 30 lines each); put shared helpers in `handlers.rs`.

### 3. Test harness (`app/tests/common/harness.rs`)
Do **not** use `refresh_database()` for tenant tests (the framework pins connections in never-committed transactions, plan F9). Each test gets an isolated world:
- A unique central database per test: PostgreSQL, `CREATE DATABASE testbed_c_<pid>_<n>` through an admin connection to the cell's base `DATABASE_URL`; SQLite, a unique file in a per-process tempdir. The central DB URL is passed with `.with_envs([...])` (verify it beats the process env and `.env.testing`; if not, use the mechanism that does and report). Central tables via `app.command("migrate --force --no-interaction")`.
- Tenant ids unique per test: `<prefix>_<n>` where the prefix is the test name's first 8 characters (valid `TenantId`: `^[a-z][a-z0-9_]{2,39}$`), plus a process counter, so parallel nextest processes never collide on `tenant_<id>` databases.
- Env for each test: `TENANCY_CENTRAL_DOMAINS=app.test`, `TENANCY_ALLOW_DESTRUCTIVE=true`, `TENANCY_SQLITE_DIRECTORY` under the test's tempdir (SQLite cell), `TENANCY_MAX_ACTIVE_POOLS` set per test (default 8).
- Helpers: `provision(&app, id, domains) -> Tenant` through the container's `Provisioning`, `seed(&app, id)` (inserts `marker-<id>` inside `tenantkit::run`), `get(&app, host, path)` (absolute URI `http://<host><path>`), and `cell()` returning `Pg | Sqlite` from `DB_CONNECTION`.
- Cleanup: PostgreSQL data is on tmpfs and `make down` removes it; a best-effort `Drop` that drops the test's central database is welcome but must never panic. SQLite tempdirs clean themselves.
- Creating the raw admin connection before an app exists: use what the facade re-exports (`laravel::db::sqlx`, `REG/laravel-rust-0.2.0/docs/database.md` lines 866-900). If it cannot be done without a new direct dependency, add `sqlx` as a **dev-dependency** matching the framework's version and report.
- Add `tokio` features `sync`, `time`, `rt-multi-thread`, `net` and `reqwest` (`default-features = false`, no TLS) as **dev-dependencies** only if the tests below need them.

## Tests to write FIRST (RED, then implement). Names are the contract.

Heavy tests live in their own files, and nextest runs the `sec_` tests with `max-threads = 1` (`app/.config/nextest.toml`: a test group `heavy`, `filter = 'test(/^sec_/)'`), so the 50-tenant PostgreSQL work does not overlap and `max_connections=500` is never exceeded. Every SEC test asserts **zero mismatches** and prints the counts it checked.

`app/tests/taskboard.rs` (functional, both cells):
- `debug_feature_is_enabled_in_tests`
- `signup_through_http_provisions_a_tenant_that_serves_requests`
- `signup_on_a_tenant_host_is_404`
- `a_tenant_sees_only_its_own_projects`: acme and globex, same route, different bodies.
- `creating_a_project_on_a_host_writes_only_that_tenants_database`: verified by reading both databases through `tenantkit::run`.
- `tasks_cascade_when_a_project_is_deleted_or_are_listed_per_project` (pick the simpler of the two and keep it).
- `a_central_request_to_a_tenant_route_fails_closed` (`/api/whoami` on `app.test` is 500 `NoTenant`, never data) (INV-2, Q8).
- `an_unknown_host_is_404_and_a_suspended_tenant_is_503` (suspend through the repository's `transition`).
- `a_custom_domain_serves_its_tenant`.
- `the_app_boots_with_the_provider_and_the_tenant_migrations_are_not_central`: the central DB has no `projects` table.
- `tenants_migrate_command_applies_a_new_tenant_migration_to_existing_tenants` only if cheap; otherwise `tenants_create_and_list_commands_work`.

`app/tests/sec_04_concurrency.rs` (both cells):
- `sec_04_fifty_tenants_twelve_hundred_requests_zero_mismatches`: 50 provisioned tenants (provision with bounded concurrency 8), each seeded `marker-<id>`; `TENANCY_MAX_ACTIVE_POOLS=8` so eviction and reconnection happen constantly; 1,200 requests in a deterministic (fixed-seed) interleaving across the tenants, at most 64 in flight (a `tokio::sync::Semaphore`), cycling through `/api/whoami`, `/api/slow?ms=..`, `/api/nested`, `/api/spawned`, `/api/projects`. For **every** response assert: the `X-Debug-Tenant` header equals the requested tenant, the body's `tenant` equals it, the body's marker equals `marker-<id>`, and nested and spawned variants report the same tenant before and after. Collect all mismatches and assert the list is empty with a message listing the first 10. No retries.
- `sec_04_central_requests_interleaved_with_tenant_requests_never_see_a_tenant`: 200 `/api/context` requests on `app.test` mixed into the same kind of load; each reports `tenant: null, central: true`.
- A comment states what SEC-04 in the spec also lists and M1 does not yet cover (cache and queue work; M2).

`app/tests/sec_05_failure_cleanup.rs` (both cells):
- `sec_05_panic_leaves_no_tenant_behind`: loop 20 times: `acme/api/boom` (500), then `app.test/api/context` -> `tenant: null`, then `globex/api/context` -> `globex`. Also run the whole loop with the requests interleaved concurrently (16 tasks).
- `sec_05_early_error_leaves_no_tenant_behind` (`/api/fail`, same shape).
- `sec_05_timeout_leaves_no_tenant_behind`: wrap `get(acme, /api/hang)` in `tokio::time::timeout(100ms)` so the request future is dropped mid-handler; then the same follow-ups; assert the `DROPPED` counter reached the `STARTED` count (the handler's future was dropped, not leaked).
- `sec_05_client_disconnect_leaves_no_tenant_behind`: a **real socket**. Serve with `Application::serve` on an ephemeral port (`foundation/console.rs:192`; if the port cannot be read back, bind a `std::net::TcpListener` on port 0, read the port, drop it, then serve on it, Q9); send a raw HTTP/1.1 request to `/api/hang` with `Host: acme.app.test`, wait until `STARTED` increments, close the socket, wait (bounded, 5 s) for `DROPPED` or report that the handler outlived the connection, then issue central and `globex` requests over fresh connections and assert they see no tenant and only globex. **Report whether the framework cancelled the handler on disconnect**; both outcomes are acceptable for the assertions, but the finding matters.
- `sec_05_a_failed_request_does_not_poison_the_connection_registry`: after the failures above, `acme` still reads its own marker and the registry has no entry stuck in flight (a second batch of 100 requests with the small cap still completes without errors).

`app/tests/sec_11_connection_reuse.rs` (both cells unless prefixed `pg_`):
- `sec_11_rapid_switching_with_a_cap_of_two_never_crosses_data`: `TENANCY_MAX_ACTIVE_POOLS=2`, 6 tenants, 400 requests in a fixed pseudo-random order, each reading its own marker.
- `sec_11_eviction_and_recreation_serve_the_right_database`: with cap 2, touch A, B, C (A is evicted), touch A again; its marker is correct; then 100 more switches.
- `sec_11_drop_and_reprovision_serves_the_new_database`: provision A, write a row, `Provisioning::destroy` (confirmation for A), provision A again; A's data is now the new empty database (marker only from the re-seed), proving the old pool was not reused.
- `sec_11_a_new_tenant_with_a_reused_id_after_destroy_never_sees_old_rows`: the same as above with explicit old-row assertions (old project name absent).
- `pg_sec_11_credential_rotation_replaces_the_pool`: create role `tb_rot` with password `p1` and grant it on the tenant database, build a `ConnectionRegistry` directly with a `TargetResolver` that returns a URL with the role and the **current** password (a shared `Mutex<String>`), a counting `ConnectionSink` around the app's `DatabaseManager`, and a `Tenancy` with `DatabaseBootstrapper`; query works; `ALTER ROLE tb_rot PASSWORD 'p2'`, change the resolver's password, query again: it works on the **new** pool, the sink saw two `add` calls, and a query through a stale-password registry fails. (SEC-11 "credentials rotated"; the role names and passwords are local-only test values.)
- `pg_sec_11_forced_drop_kills_open_connections_and_the_next_request_recovers`: hold a long query on tenant A's pool, `destroy` A (`DROP DATABASE ... WITH (FORCE)`), re-provision, next request succeeds against the new database.

`app/tests/provisioning_pg.rs` (`pg_` prefix, db-pg cell only; these cover what the package's SQLite tests could not):
- `pg_create_database_is_idempotent_and_named_tenant_id`: the database `tenant_<id>` exists in `pg_database`; provisioning twice is `Ok`.
- `pg_url_rewrite_keeps_credentials_and_options`: with `?sslmode=disable` appended to the base URL, tenants still connect.
- `pg_concurrent_migrate_of_one_tenant_is_serialised_by_the_advisory_lock`: 6 concurrent `TenantMigrator::migrate` calls on one tenant all return `Ok` and the counts sum to the migration count (no "already exists").
- `pg_migrate_lock_times_out_with_conflict_while_another_session_holds_it`: hold `pg_advisory_lock` for the tenant's key on a separate connection, call `migrate` with a short timeout configuration, expect `Conflict`; release; it succeeds.
- `pg_destroy_requires_the_flag_and_the_confirmation` (flag off -> error; wrong confirmation -> error; both right -> database gone).
- `pg_failed_provisioning_marks_the_tenant_failed_and_a_retry_succeeds` (use a tenant id whose migration is made to fail by pre-creating a conflicting table in the freshly created database through the template connection, then fix and retry).

Findings policy: if a test exposes a package bug, **do not fix the package and do not weaken the test**. Keep the test, mark it `#[ignore = "BUG: <one line>"]` only if it blocks the rest, and report it as a finding with the minimal reproduction. A bug in the testbed is yours to fix.

## Acceptance (run these yourself; paste the output summary)
```
source ~/.cargo/env
cd /home/pukar777/projects/tenantkit-testbed
cd app && cargo fmt --check && cargo clippy --all-targets --features testbed-debug -- -D warnings   # clean
cd ..
make test-all            # run it THREE times in a row; all three exit 0
cat reports/summary.md   # both cells, 0 failed, 0 skipped tests unaccounted for
cd app && source $HOME/.cargo/env && DB_CONNECTION=sqlite DATABASE_URL='sqlite://storage/testbed-db-sqlite.sqlite?mode=rwc' cargo nextest run --features testbed-debug -E 'test(/^sec_/)' --stress-count 5    # zero failures
```
Also confirm: `docker ps` shows no testbed container afterwards, and `git status` in the testbed shows only the intended files (no `app/storage/tenants`, no `.cargo/pkg-source.toml`, no `reports/`).

## Out of scope
Cache, queue, storage, mail and session isolation tests (SEC-06 to SEC-10 are M2 and later), MySQL and MariaDB cells, Redis-backed behaviour, browser and Playwright tests, goose load tests (the SEC-04 here is an in-process concurrent test), file attachments, the admin console, the authorizer, `PKG_SOURCE=git` and `crates` verification, Docker image changes, any change to the package repo, git commits.

## Report
Files created and edited; every command and its result, including the three `make test-all` runs and the stress run; test counts per cell and per file; how each SEC scenario's assertion maps to the spec text (and what is deliberately not covered yet); the answers to Q9 (how the real socket was served) and Q10 (tests live in `app/tests/`); whether `--config .cargo/pkg-source.toml` patching worked; whether `with_envs` beat the process env; how the raw admin connection was made; whether the framework cancelled the handler on client disconnect; any package bug found (with reproduction); timing of each cell; any deviation from this brief.

## Orchestrator addition (from the M1-03 review): PostgreSQL repository coverage
Add PG-cell tests for what the package suite only covered on SQLite: the `data` JSON round trip (nested object), `created_at` Timestamp round trip, `all()` ordering of ids with `_` and digits under the server collation (assert the order the repository documents), the unique-violation fallback path of `create` and `add_domain`, and a concurrent-create test (8 tasks: same id, same domain, distinct ids) asserting no partial rows and 409-class errors for the losers.

## Orchestrator addition (from the M1-04 Opus review): live PostgreSQL must-test list
1. `CREATE DATABASE "tenant_x"` idempotency via `exists`, plus the concurrent-create race (a failing CREATE then `exists`=true is Ok).
2. `DROP DATABASE IF EXISTS ... WITH (FORCE)` with a live tenant pool and an in-flight query; after drop, nothing reaches the old database; drop then re-provision serves the new empty database (SEC-11 on PG).
3. `PgAdvisoryLock`: 4 concurrent migrates of one tenant serialise (counts sum to N); a held lock times out with `Conflict`; release on success, migration error, panic and cancelled future; release within about one poll interval.
4. Provisioning and migrate called from inside an open central transaction: CREATE DATABASE does not run in a transaction block and the xact lock does not outlive the run (M1-04 F2).
5. Central `idle_in_transaction_session_timeout` shorter than a migration run (K6): the failure surfaces and the tenant can be resumed.
6. Template URL variants live: `sslmode=require`, IPv6 host, Unix socket `host=/...`, percent-encoded password, and `?dbname=central` (must land in `tenant_x`).
7. Scrubbing on real connect failures (wrong password, unreachable host, missing database): no password, userinfo or SQL in `TenancyError` text or captured logs.
8. A typed `Source::Postgres` template is rejected at boot (Q1/K5).
9. Central-collision guard: a central database named `tenant_<id>` cannot be reached as tenant `<id>`.
10. Registry under load on PG: the SEC-04/SEC-11 marker test across more tenants than the cap, pool budget (`max_connections=2`, `idle_timeout=60s`), and server `max_connections` never exceeded.
11. A tenant migration that queries the central connection while the lock is held: verify it does not join the lock transaction (on-demand admin, M1-04 F2).
12. A run with `APP_BASE_PATH` different from the process cwd and a relative SQLite central database (`DATABASE_URL=sqlite:database/database.sqlite`): no tenant id can reach the central file (M1-04 round-2 bypass A).

## Orchestrator addition (from the M1-05 Opus review)
13. Real server and a real trusted proxy: a malformed or empty first `X-Forwarded-Host` while the proxy sends a central upstream Host. Assert the observed behaviour and document the proxy requirement (forward a valid host; never send a central Host upstream).
14. Over real hyper: duplicate Host headers, and an absolute-form request line whose authority differs from Host; HTTP/2 `:authority` vs Host.
15. Client disconnect mid-handler over a real connection; the next request on the worker is unaffected.
16. 4xx/5xx bodies never echo the host or tenant id, with `APP_DEBUG=false` and `APP_DEBUG=true` (record the debug-mode policy).

Housekeeping: the testbed `app/Cargo.lock` pins `serde` 1.0.229, which is now yanked; run `cargo update -p serde -p serde_derive -p serde_core` first.

## Orchestrator addition (from the M1-06 Opus review)
17. Live PG: assert the admin handle's `name() == "on-demand"` and that the migration lock's transaction is not ambient on a central transaction the caller holds open (Q5).
18. Live PG: `destroy` with a separate `TENANCY_TEMPLATE_CONNECTION`; a central database named `tenant_<id>` is refused for that id.
19. Live PG: concurrent `tenants:create` and `tenants:migrate` of the same id under the advisory lock.
20. Boot fails for a typed (non-URL) PG template; JSON round-trip of tenant data (K7).

