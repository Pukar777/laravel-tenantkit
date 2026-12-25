# M2-10: Testbed M2: engine matrix, SEC-09, SEC-10, failure injection

Milestone: M2. Executor: **Sonnet medium**. Reviewer: **Sonnet high**. Security-critical: no. It is a test harness, but its SEC assertions are reviewed line by line.
Repo: `/home/pukar777/projects/tenantkit-testbed`. **Do not commit.** Docker: only the `tenantkit-testbed` compose project, never prune.
Depends on: M2-02 … M2-09 (committed). **This brief is a draft: the planner refines it before execution.**

## Goal
The M2 exit criteria, black-box:
1. The matrix: `make test-all` runs the full suite on **pg, mysql, mariadb and sqlite** (compose services already exist; the testbed plan §3), and each engine reports separately.
2. SEC-09 over HTTP:
   - header and path identification with the testbed's real session authentication;
   - an unauthenticated request is 401;
   - a cross-tenant request is 403;
   - an own-tenant request is 200;
   - a production-mode boot without an authorizer exits non-zero.
3. SEC-10:
   - HTTP returns the configured status;
   - a real queued job (worker container) entering through `run_active` is refused for a suspended tenant and does not run;
   - a scheduled task is refused;
   - a `tenants:*` command is refused;
   - central admin can still view the tenant.
4. Failure injection: a database create killed halfway (a container-level fault, or the package's step-failure seam) followed by `tenants:provision <id>` ends `ready`, with no orphan database on the engine (checked by listing databases).
5. Credential rotation with per-tenant users (if Q1 is answered and M2-05 enabled it): the old pool is never served (SEC-11).
6. Custom domain through the proxy, with `domain_gate` in production mode.

## Tests (contract; files under `app/tests/` or `e2e/`, the planner decides)
- `sec_09_unauthenticated_header_is_401`.
- `sec_09_cross_tenant_header_is_403`.
- `sec_09_cross_tenant_path_is_403`.
- `sec_09_own_tenant_succeeds`.
- `sec_09_production_boot_without_authorizer_fails`.
- `sec_10_http_suspended_is_configured_status`.
- `sec_10_job_refused_without_running`.
- `sec_10_scheduled_task_refused`.
- `sec_10_command_refused`.
- `sec_10_central_admin_can_view`.
- `failure_injection_create_then_resume_is_ready_without_orphans_<engine>`.
- `sec_11_rotation_never_serves_old_pool_<engine>`.
- `custom_domain_through_proxy_is_served_and_unknown_is_400`.

## Acceptance
`make test-all` green on all four engines. Paste the summary and the `reports/` totals.

## Out of scope
Shared-database strategies (M3), automatic job binding (M4), commits.

## Added 2026-12-25 (from M2-08)
1. Run the testbed once with the lookup cache on and a real Redis: suspend, activate, domain removal, and Redis stopped and paused. CI has no real-Redis test yet; propose one.
2. Path tenants work only on routes under `/{tenant}`, and `identify_tenant` must then be route middleware. Mark every testbed route with `tenant_only` or `central_only` and add the route-walking test from `limits-and-operations.md`.

## Added 2026-12-25 (from M2-09)
1. Run the testbed with `custom_domains()` in production mode, behind a proxy with `trust_proxies`, over real sockets: add a domain without a restart, remove it, forge `X-Forwarded-Host`, and send an unknown host.
2. Optional, low: on PostgreSQL, `add_domain` or `remove_domain` that overlaps an uncommitted delete behaves as if it ran before the delete. The result is consistent; a row lock would remove the overlap.

## Orchestrator decisions (2026-12-25, binding)
1. **Engines: PostgreSQL and SQLite only.** M2-05 is blocked on the owner's Q1 to Q3, so there is no MySQL or MariaDB provisioner to test. Goal 1 for those two engines, goal 5 and `sec_11_rotation_never_serves_old_pool_<engine>` move to a new step **M2-10b**, which depends on M2-05. The M2 exit criterion "green on four engines" stays unmet until then. No empty cell, stub or allowed skip may make it look met.
2. **Port.** `sajilo-db-1`, another project's container, holds 127.0.0.1:55432. The published PostgreSQL port becomes a variable (default 55432) used by compose, the Makefile and every test that names it. Runs on this machine use 55433. Never stop or change another project's container.
3. **Worker and scheduler** are real separate processes of the built `app` binary on the host, against the compose Redis and database, not the Docker image. The image build does not contain the sibling checkout and is heavy; a separate process proves the same thing. Fixing the image is a follow-up.
4. **Redis faults** go through a small TCP relay inside the test, in front of the real Redis: it can cut connections ("stopped") and stay silent ("paused"). Tests run in parallel, so no test stops a shared container.
5. **Failure injection** is a real `SIGKILL` of a `tenants:create` process at a known step, not a mocked error.
6. The app gains real session login, a `Membership`-style authorizer, `tenant_only` / `central_only` on every route and the route-walking test. Existing tests keep their assertions. Where the crate's behaviour changed since M2-02, the new assertion cites the CHANGELOG entry.
7. A bug found in tenantkit is reported, not worked around in the testbed and not fixed in this step.

## Planner refinement (2026-12-25)

Where this section and the draft above differ, this section and the Orchestrator decisions win.
Testbed paths are relative to `tenantkit-testbed/`. `tk/` = `laravel-tenancy/crates/tenantkit/`.
`fw/` = `~/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/`.

### 0. Rules for the executor
- `source ~/.cargo/env`; `export CARGO_BUILD_JOBS=4`; one cargo build at a time.
- Always pass `TESTBED_PG_PORT=55433` here. Never run bare `cargo test` or `cargo nextest` without `DATABASE_URL` set: `app/.env.testing` points at 55432, which is another project's server.
- Use only `make up` / `make down` / `make test` (compose project `tenantkit-testbed`). Kill only processes you started.
- No commits. No change in tenantkit. A tenantkit bug is reported (decision 7).

### 1. What breaks from M2-02 to now
The testbed compiles unchanged (`target/m2-10/logs/baseline-check.log`). SQLite baseline: 44 run, 42 passed, 2 failed, 27 filtered (`baseline-sqlite.log`). No tenantkit bug found.

| Test | Seen | Cause (`CHANGELOG.md`, Unreleased) | Fix |
|---|---|---|---|
| `taskboard.rs:233 an_unknown_host_is_404_and_a_suspended_tenant_is_503` (fails at :258) | run, SQLite: 403 | line 32, "**Breaking:** a `suspended` tenant is now answered with 403 ... instead of 503" | assert 403 and the text `access refused`; rename to `..._is_403`; cite the entry |
| `http_edge.rs:484 http_edge_error_bodies_echo_the_host_only_on_the_debug_suspended_page` (fails at :455) | run, SQLite: 403 | same entry (line 32) | case at :437 expects 403. Add a case `pending tenant` expecting 503 (create the row only: `repository.create(&NewTenant::new(id), &[])`, as `pg_live_lock.rs:28`), so the `debug && status == 503` echo at :477 keeps a positive case. Rename `..._debug_unavailable_page`; update the doc comments ("eight cases"). Whether the debug 403 page echoes the host is unknown; if it does, :477 fails: report it, do not loosen it |
| `provisioning_pg.rs:246 pg_failed_provisioning_marks_the_tenant_failed_and_a_retry_succeeds` | by reading (PostgreSQL not run) | line 39, "an existing database is reused only when it carries the marker of its tenant row" | the database made by `provisioner.create` + `CREATE TABLE projects` is unmarked and not empty. Assert the first create is `Err(TenancyError::OrphanUnmarked..)`, status `failed`, 503. Then adopt by hand exactly as "Provisioning" in `tk/docs/limits-and-operations.md:211-245` says (token from central `tenants.provisioning_token`; create `tenantkit_meta` in the tenant database). Next create: `Migration` error, `failed`, 503. `DROP TABLE projects`; next create: `ready`. The docs say the recipe was never run on PostgreSQL, so report the result |

Read and expected to stay green on PostgreSQL: destroy tests, `pg_a_central_database_named_like_a_tenant...`, the concurrent create tests, `sec_11`, `pg_live_*`. Anything else that fails there is new information: give its CHANGELOG line or report a bug.

Two more assertions change because of decision 6, not because of the crate alone (CHANGELOG line 61, `tenant_only`): `taskboard.rs:212-228` and `http_edge.rs:438` expect 500 for a central host on `/api/whoami`; with `tenant_only` it is 404. Change both to 404. Keep the INV-2 proof (500, `TenancyError::NoTenant`, no marker in the body) on a new unmarked `testbed-debug` probe `GET /api/unguarded` (same handler as `/whoami`, in `taskboard/probes.rs`), asserted in the same `taskboard.rs` test. This is the only place where "existing tests keep their assertions" and "mark every route" cannot both hold literally.

### 2. App changes by file (`app/`)
- `Cargo.toml`: add `"redis"` to the `laravel-tenantkit` features (the lookup cache needs it outside `memory`). Add a `[[test]]` with `required-features = ["testbed-debug"]` for each new test file.
- `src/setup.rs` (new): `Setup { mode: Host|Gated, authorizer: bool (default true), custom_domains: bool, trusted_proxies: Vec<String>, scope_log: Option<PathBuf>, seeder: bool, seed_hold: Option<PathBuf> }`, with `Default` and `from_env()` reading `TESTBED_MODE=gated`, `TESTBED_NO_AUTHORIZER`, `TESTBED_CUSTOM_DOMAINS`, `TESTBED_TRUSTED_PROXIES` (comma list), `TESTBED_SCOPE_LOG`, `TESTBED_SEEDER`, `TESTBED_SEED_HOLD`. Export it from `lib.rs`.
- `src/app.rs`: `configure()` = `configure_with(Setup::from_env())`. Children get the setup from env, in-process tests pass the struct (never set process env in a test). `configure_with` builds the provider: `TenancyServiceProvider::new(..)` (`tk/src/provider.rs:204`), in `Gated` `.header_resolver("x-tenant", 10)` (:218) `.path_resolver(20)` (:227) and, if `authorizer`, `.authorizer(Arc::new(Members))` (:237); then optionally `.custom_domains()` (:269), `.bootstrapper(..)` (:277), `.seeder(..)` (:285). Routing (`fw/laravel-rust-0.5.0/src/foundation/mod.rs:620`): `Host` = today's web, api, channels, `/up`; `Gated` = only `routes::gated::routes` as web routes plus `/up` (the gated app has no global identification, so today's API routes would have no tenant there). Middleware: `trust_proxies(..)` when the list is not empty (`fw/laravel-rust-http-0.5.0/src/http/middleware/pipeline.rs:1042`); append `tenant_header` only in `Host` (globally it would run outside a gated route's `identify_tenant` and always say `none`).
- `src/routes/gated.rs` (new). Every line states its whole middleware (`fw/laravel-rust-http-0.5.0/src/routing/router.rs:345,470,543,633`; `Authenticate` at `.../auth/middleware.rs:29`; tenantkit `middleware.rs:36,71,89`):

| Route | Middleware | Handler |
|---|---|---|
| `POST /login` | none (allow-listed; central data only) | email + password → `Auth<User>::attempt` (`fw/laravel-rust-http-0.5.0/src/auth/guard.rs:650`), 204 |
| `GET /whoami` | `Authenticate, identify_tenant, tenant_only` | `handlers::whoami` |
| `GET /guest-whoami` | `identify_tenant, tenant_only` | `handlers::whoami`; proves the authorizer alone refuses a guest |
| `GET /{tenant}/whoami` (`prefix("/{tenant}")`) | `Authenticate, identify_tenant, tenant_only` | `handlers::whoami`; never read the `{tenant}` parameter |
| `GET /admin/tenants/{id}` | `Authenticate, identify_tenant, central_only` | 403 unless the user is in `admins`; JSON `{id,status,domains}` from `Inject<dyn TenantRepository>` (`find`, `domains_of`) |

  A web `POST` needs `Sec-Fetch-Site: same-origin` (or a token). Session + authorizer need the web group; the API group has no session.
- Memberships are central: one new migration in `database/migrations/` with `tenant_user(user_id, tenant_id string(40), primary(user_id, tenant_id))` and `admins(user_id primary)`. Users are the existing `users` table and `UserFactory` (password `password`).
- `src/taskboard/access.rs` (new): `Members: tenantkit::Authorizer` (`tk/src/authorize.rs:95`; copy the shape of `tk/docs/configuration.md:41-100`): `request.user::<User>()` (`fw/laravel-rust-http-0.5.0/src/auth/request.rs:27`) `None` → `Unauthenticated`; a `tenant_user` row → `Allow`; else `Deny`.
- `src/taskboard/routes.rs` (host mode): `tenant_only` on the four project/task routes, `/whoami` and every probe; `central_only` on `/signup`. `src/routes/web.rs`: `central_only` on `/`. Allow-listed (unmarked, on purpose): `/api/context`, `/_debug/context` (report the scope on both kinds of host), `/api/unguarded`, `/api/version`, `/up`, the fallbacks, `/broadcasting/auth`, and any framework route the walking test prints (name each with a reason).
- `src/taskboard/scope_log.rs` (new): `ScopeLog(path): tenantkit::Bootstrapper` (`tk/src/bootstrap.rs:46,58`): in the returned future append `"<tenant id>\n"` to the file, then await `inner`. It is the evidence that a tenant scope was, or was not, entered.
- `src/taskboard/seed.rs` (new): `HoldSeeder: tenantkit::TenantSeeder` (`tk/src/provision/seed.rs:21`): insert a project `default` only when none has that name (idempotent); then, if `seed_hold` is set, create that file and await `std::future::pending()`.
- `src/taskboard/work.rs` (new):
  - `NoteJob { tenant: TenantRef, note: String }` (`tk/src/tenant.rs:68,75`), `#[job(tries = 1)]` (`fw/laravel-rust-queue-macros-0.5.0/src/job.rs:69`); `handle` = `tenancy::run_active(&self.tenant, insert_project(note)).await??` (`tk/src/active.rs:135`). Dispatch with `.dispatch().await` (`fw/laravel-rust-queue-0.5.0/src/queue/dispatch.rs:44`).
  - `heartbeat(repo: Inject<dyn TenantRepository>)`: for **every** tenant of `repo.all()` (no status filter) call `run_active` inserting project `heartbeat`; on `TenantSuspended` / `TenantUnavailable` / `TenantNotFound` print `skipped <id>: <error>` and go on; any other error is returned.
  - command `board:note <tenant> <note>` (struct form as `tk/src/commands/domain.rs:28-55`): same body through `run_active`; on error print it and return 1.
  - Nothing outside the `run_active` future writes anything. That is what "did not run" means.
- `src/console/mod.rs`: in the existing `#[schedule::tasks]` add `schedule.call(..heartbeat).every_minute().name("tenant-heartbeat")` (`fw/laravel-rust-schedule-0.5.0/src/schedule/mod.rs:179`, `frequencies.rs:41`, `task.rs:126`).
- `tests/routes.rs`: the walking test of `tk/docs/limits-and-operations.md` (`app.routes().iter()`, fields `uri`, `middleware`; `fw/laravel-rust-http-0.5.0/src/routing/table.rs:168-193`), for both modes. Unmarked routes must equal the allow-list exactly (a stale entry fails too). In `Gated` also: `identify_tenant` sits before the mark on every marked route.

### 3. Child processes (`tests/common/process.rs`, new)
- Binary: `env!("CARGO_BIN_EXE_app")`. Cargo builds it with the same features as the tests (`testbed-debug`); no extra build step.
- Environment: `env_clear()`, `current_dir` = a fresh tempdir (no `.env`; `fw/laravel-rust-core-0.5.0/src/config/env.rs:66` reads `.env` of the CWD), `APP_BASE_PATH` = that dir (`.../config/app.rs:58`). Variables, later wins: the lines of `.env.testing`, `TEST_ENVS`, the cell values and `Options::env` values that `build_app` uses, then the test's extras. In `harness.rs` keep that list on the `World` and add `World::child_env(extra)` and `Options::setup(Setup)`; keep the file under 800 lines.
- API, no more than this:
  - `run(env, args, limit) -> Out { status, stdout, stderr }` (kills and panics at `limit`);
  - `Proc::spawn(env, args)`, two threads draining stdout and stderr into one shared line buffer, `wait_line(text, limit)`, `output()`, `kill_and_wait()`;
  - `impl Drop for Proc`: `kill()` then `wait()`. This covers a panicking test. The harness `run` drops the body before `World::cleanup`.
- `serve`: `serve --host 127.0.0.1 --port 0` (`fw/laravel-rust-0.5.0/src/foundation/commands.rs:43`), take the port from `Server running at` (`.../foundation/console.rs:220,231`). Then use `common/server.rs`'s raw client, extended only as needed to take an address and extra headers.
- Worker: `queue:work --stop-when-empty` (`fw/laravel-rust-queue-0.5.0/src/queue/commands.rs:43,64,126`) with `QUEUE_CONNECTION=database`, `DB_QUEUE_CONNECTION` and `DB_QUEUE_FAILED_CONNECTION` = the central connection. Each world has its own central database, so queues are isolated without Redis names.
- Scheduler: `schedule:run` (`fw/laravel-rust-schedule-0.5.0/src/schedule/commands.rs:113`). Not `schedule:work`: it waits up to a minute.
- Isolation: a database and tenants directory per world (exists), port 0, and for cache tests `CACHE_PREFIX=tb_<w.tag>_`.
- Every wait is a poll with a deadline (serve ready 20 s, command 30 s, worker 30 s). No fixed sleep used as proof.
- `app/.config/nextest.toml`: group `process = { max-threads = 2 }`, `slow-timeout = { period = "60s", terminate-after = 2 }` for `test(/^(lookup_cache_|failure_injection_|custom_domain_|process_guard_)/)`. The `sec_*` ones stay in `heavy`; give `heavy` the same slow-timeout only for `test(/^sec_(09|10)_/)`. nextest kills the test's process group on timeout.

### 4. Kill test (`tests/failure_injection.rs`)
The test holds the run, sees the step in `tenants.provisioning_step` (names: `tk/src/provision/state.rs:44`), then `Child::kill` (SIGKILL; assert `ExitStatusExt::signal() == Some(9)`).

| Hold at | How | Seen by |
|---|---|---|
| `migrate` | PostgreSQL: `SELECT pg_advisory_lock(<key>)` on a session on the central database (= template), key = `tenantkit::naming::advisory_lock_key(&id)` (`tk/src/naming.rs:34`; as `pg_live_lock.rs:42`). SQLite: `File::lock` on `<tenants_dir>/<id>.sqlite.lock` (`tk/src/migrate.rs:137`) | the row says `migrate` (deadline 20 s; the run gives up at 30 s, `provider.rs:60`) |
| `seed` | child env `TESTBED_SEEDER=1`, `TESTBED_SEED_HOLD=<file>` | the file exists and the row says `seed` |

For each, one tenant: `tenants:create <id> --domain <host>` → kill → status `provisioning`, host 503 → `tenants:create` again: non-zero → `tenants:provision <id>`: exit 1, `may still be active` (`tk/src/commands/provision.rs:72`) → release the held lock → `tenants:provision <id> --force` (seeder on, no hold, for the seed case): exit 0, `is ready` (:88) → host 200; seed case has exactly one `default` project.
Orphans, after both rounds: PostgreSQL: `SELECT datname FROM pg_database WHERE datname LIKE 'tenant\_%<w.tag>x%'` equals exactly `tenant_<id>` of the `ready` rows. SQLite: the files of this world's `tenants_dir`, with `-wal`, `-shm`, `-journal`, `.lock` stripped, give exactly the `<id>.sqlite` of the `ready` rows. Both: one `tenants` row and one domain per id.
Not covered: a kill between `CREATE DATABASE` and the marker write (no cheap hold). Say so in the README.

### 5. Lookup cache with real Redis (`tests/lookup_cache.rs`, `tests/common/relay.rs`)
Relay (std threads, independent of the test's runtime): listens on `127.0.0.1:0`, forwards to the Redis of `REDIS_URL`. `Up` forwards. `Cut`: closes all connections and drops new ones at once. `Silent`: keeps and accepts connections, reads and **discards** bytes both ways. Every switch back to `Up` closes all held connections, so no late write reaches Redis.
Server child **and** command children: `CACHE_STORE=redis`, `REDIS_URL=<relay>`, `CACHE_PREFIX`, `TENANCY_LOOKUP_CACHE_TTL=<per test>`. Tenants are provisioned in-process before the server starts. Positive control in every test, before anything else: warm with one 200, `UPDATE tenants SET status='suspended'` by raw SQL (no invalidation), expect still **200** (the cache really answers), set it back to `ready`.
Delays from "The lookup cache" in `limits-and-operations.md` and `tk/src/repository/lookup_store.rs:32` (2 s per operation).

1. `lookup_cache_suspend_activate_and_domain_removal_take_effect_at_once` (TTL 60): `tenants:suspend` exit 0 → next request 403 `access refused` on the subdomain and on a second, custom domain given at provisioning; `tenants:activate` → next 200; request an unregistered `shop-<tag>.example.test` → 404, `tenants:domain add` → next 200 (`commands/domain.rs:59`); `remove` → next 404 (:110), subdomain still 200.
2. `lookup_cache_redis_cut_is_bounded_by_the_ttl` (TTL 15): `Cut`; request 200 in < 3 s; `tenants:suspend` → exit 1 with `the change was saved` (`commands/mod.rs:84`) in < 10 s; next request 403 (database); `Up`; poll until a **200** is seen (the documented stale entry, deadline 8 s), then until 403 (deadline 20 s). No rerun. Fails if entries do not expire.
3. `lookup_cache_redis_silent_stays_bounded_and_rerun_drops_lookups` (TTL 60): `Silent`; request 200 in < 8 s; `tenants:suspend` → exit 1, `the change was saved`, < 15 s (documented 8 s plus boot); request 403 in < 8 s; `Up`; poll until a 200 is seen (deadline 10 s); `tenants:suspend` again → exit 1 with `cached lookups were dropped` (`commands/lifecycle.rs:142-147`); next request 403.

CI proposal (not in this step): in tenantkit, a CI job with a `redis:7` service running one `#[ignore]` test (fill, lose an invalidation, rerun drops). Record it in the report.

### 6. Custom domains behind a real proxy (`tests/custom_domain_proxy.rs`)
This machine runs the native Docker engine (Docker 29.4.1 on Ubuntu/WSL2, context `default`), so an nginx container with `network_mode: host` reaches a `127.0.0.1` app and can listen on `127.0.0.1` only. Use it. No nginx image is present yet: pull `nginx:stable-alpine` and record the digest.
- `docker/compose.yml`: service `proxy`, profile `proxy`, `network_mode: host`, mounts `./nginx.conf:/etc/nginx/nginx.conf:ro`, healthcheck `nginx -t -q`. No `ports:`.
- `docker/nginx.conf`: a complete file with **no `include`** (the image's `default.conf` listens on `0.0.0.0:80`): `listen 127.0.0.1:58081;` `proxy_bind 127.0.0.3;` `proxy_pass http://127.0.0.1:58090;` `proxy_http_version 1.1;` `proxy_set_header Host testbed.internal;` `proxy_set_header X-Forwarded-Host $host;` `proxy_set_header X-Forwarded-For $remote_addr;` `proxy_set_header Connection "";`.
- After the first `up`, check `ss -ltnp` shows nginx only on `127.0.0.1:58081`.
- `Makefile`: both cells add `--profile proxy`; add it to `ALL_PROFILES`.
- App child: `APP_ENV=production`, `APP_DEBUG=false`, `APP_URL=http://app.test`, `TESTBED_CUSTOM_DOMAINS=1`, `TESTBED_TRUSTED_PROXIES=127.0.0.3`, `serve --port 58090`. Tenants are provisioned in-process first.

`Host testbed.internal` is registered nowhere, so a 200 through the proxy proves the trusted `X-Forwarded-Host` is honoured. The test's own connections come from 127.0.0.1, which is not trusted.
Steps, one server process throughout: unregistered `shop-<tag>.example.test` through the proxy → 400 `Bad request.` (the host gate, `tk/src/domain_gate.rs:110-114`); `tenants:domain add acme` it → 200, acme's marker; acme's and globex's subdomains → their own marker; a never-registered host → 400; through the proxy with a forged `X-Forwarded-Host: shop-...`: `Host` unregistered → 400, `Host` globex → globex (nginx overwrites the header); **direct** to 58090: `Host: <unregistered>` + `X-Forwarded-Host: shop-...` → 400, `Host: shop-...` + `X-Forwarded-Host: <globex>` → acme; `tenants:domain remove` → proxy 400 again, acme's subdomain still 200.

### 7. PostgreSQL port
Variable `TESTBED_PG_PORT`, default 55432. 55432 occurs in: `docker/compose.yml:14` (`"127.0.0.1:${TESTBED_PG_PORT:-55432}:5432"`); `Makefile:24` (`TESTBED_PG_PORT ?= 55432`, `export`, used in `DATABASE_URL`); `app/.env.testing:14` (keep as default; add a comment that the Makefile overrides it); `README.md:43,55` (document the variable). No test source names it; `pgbouncer` uses the compose network.

### 8. Tests
"Both" = db-pg and db-sqlite. Every refusal is told apart by body text or error type **and** has a passing control in the same test.

| Test (file) | Cells | Arrange / act | Assert | Fails if |
|---|---|---|---|---|
| `sec_09_unauthenticated_header_is_401` (`sec_09.rs`, gated, in-process, A and B ready, scope log) | both | guest: `/whoami` and `/guest-whoami` with `X-Tenant: B`, `/B/whoami` | all 401; `/guest-whoami` error is `Unauthenticated`; log delta has no B. Control: a member of B gets 200 on `/whoami` | the guest is served, or B's scope is entered |
| `sec_09_cross_tenant_header_is_403` | both | uA (member of A) logs in through `POST /login`, cookie reused (`with_cookies_from`, `fw/laravel-rust-0.5.0/src/testing/request.rs:269`; `header` :196); `X-Tenant: B` | 403, error `Forbidden`; no B in the log delta. Control: `X-Tenant: A` 200 | membership is not checked |
| `sec_09_cross_tenant_path_is_403` | both | uA: `/B/whoami` | as above; control `/A/whoami` | the path resolver skips the authorizer |
| `sec_09_own_tenant_succeeds` | both | uA: header A and `/A/whoami` | 200, `tenant` = A, A's marker, A in the log delta (proves the log works) | scope or login order is wrong |
| `sec_09_production_boot_without_authorizer_fails` | both | child `serve`, `APP_ENV=production`, gated, `TESTBED_NO_AUTHORIZER=1`; once more with `TENANCY_ALLOW_UNAUTHORIZED_UNTRUSTED_RESOLVERS_IN_DEV=true` | exits non-zero, never `Server running`, output has `no authorizer is configured`. Control: same env with the authorizer serves `/up` 200 | boot passes or fails for another reason |
| `sec_10_http_suspended_is_configured_status` (`sec_10.rs`, host) | both | two worlds: status unset, and `TENANCY_SUSPENDED_STATUS=503`; POST `before`, `tenants:suspend`, GET and POST `during`, `tenants:activate` | 403 `access refused` / 503 error `TenantUnavailable`; afterwards `before` is listed, `during` is not | wrong status, or the handler ran |
| `sec_10_job_refused_without_running` | both | dispatch jobs for acme (ready), umbrella (already suspended), globex (suspended after dispatch); one child worker | acme has the note; the others none; `failed_jobs.error` holds two entries with `access refused`, none for acme | status read at dispatch time, job runs, or fails for another reason |
| `sec_10_scheduled_task_refused` | both | acme ready, umbrella suspended; child `schedule:run` | acme has `heartbeat`, umbrella none; output has `skipped <umbrella>: access refused`; exit 0 | task runs for S, or silently for nobody |
| `sec_10_command_refused` | both | child `board:note` for umbrella and acme; `tenants:migrate --tenant` for both | umbrella: exit 1, `access refused`, no row; migrate: exit 1, ``is `suspended`, not ready`` (`commands/migrate.rs:66`). acme: exit 0, row | command reaches S's database |
| `sec_10_central_admin_can_view` (gated) | both | admin, a member of S who is not admin, guest: `GET app.test/admin/tenants/S` | 200 with `suspended` and S's domains / 403 / 401 | admin is blocked, or non-admins see it |
| `failure_injection_create_then_resume_is_ready_without_orphans_pg` / `..._sqlite` | pg / sqlite | section 4; the first uses `run_pg`, the second asserts `cell()` is SQLite (no early return) | section 4 | stuck tenant, orphan, double seed |
| `custom_domain_through_proxy_is_served_and_unknown_is_400` | both | section 6 | section 6 | gate, proxy trust or domain change broken |
| the three `lookup_cache_*` | both | section 5 | section 5 | stale beyond the bound, unbounded wait, cache not in use |
| `routes_every_route_is_marked_or_allow_listed`, `routes_every_gated_route_identifies_before_its_mark` (`routes.rs`) | both | section 2 | section 2 | a route is added unmarked |
| `process_guard_kills_the_child_when_a_test_panics` (`failure_injection.rs`) | both | `catch_unwind` around a `Proc` running `serve`, then panic | `/proc/<pid>` is gone | children leak |

New: 18 required per cell. With the existing ones: db-pg 86, db-sqlite 62.

### 9. Gate, nextest, README, Makefile
- `scripts/summary.py`: a name ending `_pg` → db-pg, `_sqlite` → db-sqlite (after the prefix rules). `MIN_DISCOVERED`: `sec_` 21, `routes_` 2, `lookup_cache_` 3, `failure_injection_` 2, `custom_domain_` 1, `process_guard_` 1 (others unchanged). `allowed-skips.txt` stays empty.
- `Makefile`: `CELL_FILTER` also excludes `test(/_sqlite$/)` (db-pg) and `test(/_pg$/)` (db-sqlite); the port; the proxy profile; `TEST_ARGS ?=` appended to the `nextest run` line for narrow runs.
- `README.md`: port variable, proxy service, what the new suites prove and do not (kill window, engines), and one plain line: **the M2 exit criterion (four engines) is not met; MySQL and MariaDB are M2-10b.**
- `nextest.toml`: section 3.

### 10. Order of work
`T` = `make test TESTBED_PG_PORT=55433 MATRIX=db-sqlite TEST_ARGS='<args>'` (it runs `up` and `down`). First build with the `redis` feature: about 5 minutes; later ones about 1 to 2. Run long commands in the background.

| # | Work | Check | Suite time |
|---|---|---|---|
| 1 | port variable, `TEST_ARGS`, `_pg/_sqlite` filters | `make up down TESTBED_PG_PORT=55433` | < 1 min |
| 2 | section 1 fixes | `T --test taskboard --test http_edge`; then `MATRIX=db-pg` with `--test taskboard --test http_edge --test provisioning_pg` | < 1 min each |
| 3 | `Setup`, route marks, `unguarded`, `routes.rs` (host test) | `T --test routes --test taskboard --test http_edge --test welcome --test api` | < 1 min |
| 4 | users, `Members`, gated routes, scope log, SEC-09 in-process, gated route test | `T --test sec_09 --test routes` | < 1 min |
| 5 | `process.rs`, guard test, production boot test | `T --test sec_09 --test failure_injection` | < 1 min |
| 6 | job, task, command, admin, SEC-10 | `T --test sec_10` | < 1 min |
| 7 | seeder, kill test | `T --test failure_injection`, then db-pg | < 1 min |
| 8 | relay, cache tests | `T --test lookup_cache` | about 1 min |
| 9 | nginx, proxy test | `T --test custom_domain_proxy` | < 1 min |
| 10 | gate, README, full run | `make test-all TESTBED_PG_PORT=55433`; paste `reports/summary.md` and totals; then `pgrep -af '/debug/app '` is empty | about 5 min with build |

Before reporting: stress the timing tests with `TEST_ARGS='--test lookup_cache --test failure_injection --stress-count 5'` on both cells.

### 11. Risks, open questions, out of scope
Risks:
- The stale-200 polls in tests 2 and 3 depend on the server's Redis client reconnecting within the deadline. If it does not, report the timing; do not drop the assertion.
- `trust_proxies`, `proxy_bind 127.0.0.3` and host networking are Linux-native. Docker Desktop needs host networking switched on; say so in the README.
- A SIGKILL of nextest itself can leave a child; check with `pgrep` after an aborted run and kill only testbed `app` processes.

Open questions:
1. The two 500 → 404 assertions (section 1). Recommendation: accept, with the `unguarded` probe.
2. If the nginx pull fails (no network): use the already present `caddy:2` the same way, not an in-test proxy, and say so.

Out of scope: MySQL, MariaDB, rotation (M2-10b); the Docker image build; the tenantkit CI Redis job; the optional `add_domain` / `remove_domain` row lock (M2-09 item 2): it is a tenantkit change, forbidden here by decision 7, so keep it as a follow-up.

## Orchestrator answers to the plan (2026-12-25, binding)
1. Open question 1: accepted. The two central-host assertions become 404 because of `tenant_only`, and `/api/unguarded` keeps the 500 `NoTenant` proof.
2. Open question 2: accepted. If `nginx:stable-alpine` cannot be pulled, use `caddy:2` the same way.
3. **Add the kill between `CREATE DATABASE` and the marker, PostgreSQL only.** It is the most likely moment to leave an orphan. Suggested hold: an event trigger on `ddl_command_start` in the template database that waits on an advisory lock only when `current_database()` is this test's tenant database, so that parallel tests are untouched. Check in the source which template `CREATE DATABASE` copies. Install it over a connection that is closed at once, and drop it again at the end, also after a failure. Expected after the kill: the database exists without a marker. Then take what `provision/` and `limits-and-operations.md` say about an empty unmarked database as the expected result, and assert it. If this hold makes other tests flaky or needs more than a small helper, stop, leave it out, and report why.
4. The provisioning test of section 1 runs the hand-adoption recipe of `limits-and-operations.md` on PostgreSQL for the first time. If the recipe is wrong, report the exact failure; the docs are fixed in the tenantkit repo, not here.
5. A test may not pass by accepting two outcomes. If an expectation of this plan does not match what happens, stop at that test, find the cause in the source, and report it as a tenantkit bug, a docs error or a plan error.

## Review round 1 (2026-12-25): fixes, binding
Verdict: no tenantkit bug, but three tests stay green while the feature is broken. Paths are in the testbed.
1. HIGH, `lookup_cache.rs`: a suspend keeps identification off the cache for 60 s (`hold` key), so activate, domain add and domain removal never met the cache (a plan error, section 5 test 1). Delete the `hold` key in Redis after the suspend, over a socket with a read timeout, prove that the cache answers again (a raw SQL change stays invisible), and only then test activate, add and removal. Prove the same before the removal.
2. MEDIUM, `lookup_cache.rs`: the silent case must prove the stall: the first request takes at least 1900 ms.
3. MEDIUM, `failure_injection.rs`: prove that a resume runs the seeder (it prints `seeding <id>`; the take-over output contains it), next to the count of 1.
4. LOW, `failure_injection.rs`: the second `tenants:create` is refused with its exact error text, and the 503 is told apart by error type or body.
5. Taken from the optional list: the SEC-09 refusal tests assert that the scope log names A after the passing control; the admin view also refuses a signed-in user who is neither admin nor member; the SEC-10 503 case matches the `Suspended` status; the scheduler test has a ready tenant that comes after the refused one; `/login` is throttled; nginx sets `X-Forwarded-Proto` to `$scheme`.
