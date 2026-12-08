# Framework spike results (M0-03, S1 to S7)

Date: 2026-12-08. Framework: Laravel Rust 0.2.0 (`laravel-rust` and its sub-crates). Database: PostgreSQL 17.12 (`max_connections=500` in the testbed container), PgBouncer 1.26.1 in `pool_mode=transaction`.
Where the code ran: the testbed app, `src/spikes/` behind the Cargo feature `spikes`. The spike code was **removed** after this file was written; the essential snippets are kept below.

`REG` below means `~/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f`. Every `file:line` is relative to it.

Command used for every result below. Final full run: `Summary [11.173s] 33 tests run: 33 passed, 4 skipped` (the 4 skipped are the testbed's own tests):

```
cd tenantkit-testbed && make up MATRIX=db-pg          # postgres, pgbouncer (profile pg)
cd app && cargo nextest run --features spikes -j1 --no-capture -E 'test(spike_)'
```

`-j1` is required: the spikes drop and recreate fixed database names (`spike_s1`, `spike_s2_*`, `spike_s3*_central`, `spike_s4`). The S3 and S2 tests also need `app/target/debug/app` to exist (they start the real binary).

## Summary

| Spike | Answer | One line |
|---|---|---|
| S1(a) | **No** (partial) | Only `ConnectionConfig::initialize(sql)` exists: it runs once per **physical** connection (`after_connect`). `before_acquire` and `after_release` cannot be set. |
| S1(b) | **Yes** | `db::transaction` plus `set_config(.., true)` as its first statement scopes models, the query builder and bulk queries. It holds through PgBouncer transaction mode. A session-level `set_config` in `initialize` is **unsafe** through PgBouncer (19 of 40 wrong). |
| S2 | **Yes** | A separate `migrations!` set runs against a runtime connection, and `laravel migrate` never applies it to central. Three runners work: `Migrator` directly, a second `Application` with the public API, a subprocess with `DATABASE_URL` (not `--database`). |
| S3 | **Partial** | `context::add` and `add_hidden` reach every carrier. The `using_connection` override reaches `task::spawn` and `dispatch_background` only, **not** the sync queue or a worker. |
| S4 | **Yes** (API), **partial** (coverage) | `#[model(hooks)]` works. `creating` runs on `create!`, builder `create`, `first_or_create`, `update_or_create`. It is skipped by `insert`, `upsert`, query-level `update`, `update_values` and query `delete`. There is no read hook. |
| S5 | **Yes** | A `Store` wrapper reads `laravel::context` on every call and prefixes keys. No trait method makes wrapping impossible. Flush needs tracked keys or a generation counter. |
| S6 | **No** (runtime extension), **Yes** (wildcard plus own check) | `TrustHosts` is fixed at boot. `trust_hosts(["*"])` plus a package middleware that checks the `domains` table gives 400 before and 200 after a domain is added. |
| S7 | **Yes** | 200 lazy pools cost about 8 us each and zero sockets. Each queried pool costs 1 fd per physical connection and about 40 kB. `remove_connection` takes about 9 ms for 200 and sockets close within 250 ms. |

## Contradictions and corrections to the ADRs

1. **ADR-0004: "an unset value raises an error".** True only on a physical connection that never had the setting. After one `set_config('app.tenant_id', x, true)` transaction, the GUC reverts to `''`, not NULL. The ADR's text-typed policy then returns **zero rows** instead of raising (still fail-closed, but silent). A typed policy (`::bigint`, `::uuid`) raises, because `''::uuid` and `''::bigint` are invalid input (observed in psql). Use a policy function that raises on NULL and empty (see S1).
2. **ADR-0004: "SQLx pool `before_acquire`/`after_release` hooks if the framework exposes them".** It does not. The transaction wrapper is the only per-unit-of-work mechanism.
3. **ADR-0005: `SET search_path TO "<schema>", public`.** It breaks the migrator. The migrations-table check is schema-agnostic (`to_regclass('migrations')`), so with `public` on the path it finds the **central** `migrations` table. The tenant's migrations are recorded in central, and the next tenant is **silently skipped** (0 migrations run, no error). Use the tenant schema alone for the migration connection.
4. **ADR-0005: "queue, session, cache and batch tables live on central. Boot verifies this."** The `database` queue and the `database` cache store resolve the **default connection at call time**. Dispatched inside `using_connection(tenant)`, a job lands in the tenant database's `jobs` table, where no central worker looks. Boot must verify that `DB_QUEUE_CONNECTION` and `DB_CACHE_CONNECTION` (and the session connection) name central explicitly.
5. **ADR-0002: "inherited by `laravel::task::spawn`".** Context values are **shared by reference** with spawned tasks, not copied. Sibling tasks that enter different tenants through context values overwrite each other (S3e: 1 of 32 read back its own value; S5h: 24 tasks ended up under 1 tenant). The in-process "current tenant" must be a per-task source (a Tokio task-local set by `tenancy::run` and re-entered by `tenancy::spawn`). The context value is only the carrier into jobs.
6. **ADR-0003: "no revert code paths".** Holds for `using_connection` (a task-local, restored on panic and early `?`). It does **not** hold for `context::add*`: a value added in a task that then panicked was still there afterwards (S3c). A bootstrapper that writes the context needs a drop guard.
7. **ADR-0007: cache store "fails closed when no tenant is in scope ... automatic when set as the default store".** The framework itself uses the **default** cache store outside any tenant: the scheduler (`laravel-rust-schedule-0.2.0/src/schedule/task.rs:750-755`), `queue:restart`/pause signals read by the worker (`laravel-rust-queue-0.2.0/src/queue/commands/control.rs:157,178`), job debounce (`laravel-rust-queue-0.2.0/src/queue/debounce.rs:57`), and password reset throttling (`laravel-rust-0.2.0/src/auth/passwords.rs:116`). A fail-closed default store breaks them. Keep the default store central, and expose the tenant store by name. `cache::memo()` is also not tenant-aware (S5f).
8. **ADR-0006: "runtime trusted-host registration or a wildcard plus our own validation".** Runtime registration is not possible. The wildcard route works, and a provider can install it.
9. **ADR-0005 numbers.** "LRU cap (for example 100)" with "2 to 5 connections per tenant" can mean 200 to 500 server connections per app instance. The default Postgres `max_connections` is 100. The cap must come from a connection budget (S7).

---

## S1: Pool hooks and RLS delivery (ADR-0004)

**Answer.** (a) **No**: only `initialize(sql)` (per physical connection) is public. (b) **Yes**: `db::transaction` with a transaction-local `set_config` scopes model and builder queries, also through PgBouncer in transaction mode.

### Evidence

(a) Pool construction, `REG/laravel-rust-database-0.2.0/src/db/pools.rs:636-665`:
- `PoolOptions::<DB>::new()` is built inside the framework. The only closure that takes user input is `.after_connect(.. DB::initialize(connection, &statements))` (`pools.rs:655-658`), fed by `ConnectionConfig::initialize` (`REG/laravel-rust-core-0.2.0/src/config/database.rs:328-329`, field `init_sql` at `:189`).
- `.before_acquire` is hard-wired to a ping after 60 s idle (`pools.rs:647-653`, `PING_IDLE_AFTER` at `:671`). `.after_release` exists only in `test_pool` (`pools.rs:691-724`). `ConnectionConfig` exposes no `PoolOptions` (`database.rs:184-450`).
- Test `spike_s1a_init_sql_runs_per_connection_not_per_checkout`: with `max_connections(1)` and `initialize("SELECT set_config('app.tenant_id','from_init',false)")`, checkout 1 reads `from_init`. After dirtying the session, checkout 2 (same physical connection) reads `dirty`: nothing re-ran or reset between checkouts. PASS.

(b) Setup in `setup()`: database `spike_s1` owned by role `s1_owner`; app role `s1_app` is `NOSUPERUSER NOBYPASSRLS`, owns nothing; tables `notes` (ADR policy `tenant_id = current_setting('app.tenant_id')`) and `notes_strict` (policy through a function that raises on NULL or `''`), both `ENABLE` and `FORCE ROW LEVEL SECURITY`, seeded A1, A2 (tenant a) and B1 (tenant b).

Test `spike_s1b_transaction_local_scope_direct` (one physical connection, `max_connections(1)`), all asserted:
1. The role is `s1_app`, not superuser, no BYPASSRLS, does not own `notes`.
2. Never-set connection, outside any scope: the model query fails with `unrecognized configuration parameter "app.tenant_id"`.
3. Inside `db::transaction(async |tx| { set_config('app.tenant_id', {tenant}, true); .. })`, only `set_config` goes through `tx`. `Note::query().get()`, `db::table("notes").pluck("body")` and `NoteStrict::query().get()` all return `["A1","A2"]` for tenant a and `["B1"]` for b. Queries inside the closure join the transaction on their own (`REG/laravel-rust-database-0.2.0/src/db.rs:205-213`, `db/connection.rs:230-245` `Enclosing::Joins`).
4. No leak to the next checkout, but the GUC is `''`, not unset: `current_setting` reads `""`; the ADR policy returns **0 rows** (no error); the strict policy raises `app.tenant_id is not set`.
5. `WITH CHECK`: inside a tenant-a scope, `create!(Note { tenant_id: "b", .. })` fails with `row-level security`. An own-tenant create works.
6. A query-level `Note::query().delete()` in scope a deleted 3 rows (A1, A2, A3) and left B1.

Test `spike_s1b_concurrent_scopes_do_not_cross_pool_checkouts`: 60 `task::spawn` tasks, tenants a and b, pool `max_connections(3)`: every task saw only its own rows (model, builder, strict). PASS.

Test `spike_s1b_transaction_local_scope_through_pgbouncer` (port 56432): 60 concurrent scoped transactions over a pool of 4 client connections. PgBouncer's own counter (`SHOW STATS`, `total_xact_count`) rose by 60 for `spike_s1`, so the traffic really went through it. Output: `S1 PgBouncer: PgBouncer 1.26.1; new transactions for spike_s1 = 60`, `pool_mode=transaction`, `default_pool_size=20`, `max_prepared_statements=200`. All three result sets correct. 30 unscoped reads through the bouncer returned no rows or an error naming `app.tenant_id`, never another tenant's rows. PASS.

Test `spike_s1c_session_level_init_sql_is_safe_direct_and_unsafe_through_pgbouncer`: per-tenant pools with `initialize("SELECT set_config('app.tenant_id','<t>',false)")`, alternating tenants, 40 queries each. Output: `S1c: wrong answers direct=0 bouncer=19 of 40 each`. So session-level delivery is correct direct and **wrong through PgBouncer transaction mode** (a tenant saw the other tenant's or no rows). PASS (asserts `wrong[0] == 0` and `wrong[1] > 0`).

Test `spike_s1d_transaction_scope_caveats`:
- A query from a `task::spawn` task inside the scoped transaction fails: `database connection ... has a transaction open in another task, such as the one that spawned this task, and the query ... can't join it from here; await the work inside the transaction instead of spawning it ...` (`db/connection.rs:236-244`). Fail-closed, not a leak.
- A handle from `db::default_connection()?.outside_transaction()` runs on another connection without the setting: 0 rows (or the strict error).
- A nested `db::transaction` (savepoint) keeps the setting (2 rows).

### Minimal code

```rust
// Rls bootstrapper: one tenant unit of work. Everything inside, model or builder, joins `tx`.
db::using_connection(connection, async {
    db::transaction(async |tx| {
        db::query!(tx, "SELECT set_config('app.tenant_id', {tenant}, true)")
            .scalar::<String>().await?;
        Note::query().get().await            // sees only `tenant`'s rows
    }).await
}).await
```

```sql
-- Policy that raises for NULL *and* for '' (the GUC reverts to '' after the first transaction).
CREATE FUNCTION app_tenant_id() RETURNS text LANGUAGE plpgsql STABLE AS $f$
  DECLARE v text := current_setting('app.tenant_id', true);
  BEGIN
    IF v IS NULL OR v = '' THEN
      RAISE EXCEPTION 'app.tenant_id is not set' USING ERRCODE = 'invalid_parameter_value';
    END IF;
    RETURN v;
  END $f$;
ALTER TABLE notes ENABLE ROW LEVEL SECURITY;  ALTER TABLE notes FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant_isolation ON notes
  USING (tenant_id = app_tenant_id()) WITH CHECK (tenant_id = app_tenant_id());
```

### Implication for ADR-0004

- **Mechanism:** the `Rls` bootstrapper wraps tenant work in `db::transaction` and runs `set_config(.., true)` first. The ADR's own fallback is the only option. The design needs no hook.
- Generate policies through a raising function (above), not a bare `current_setting(..)`, so both the never-set and the reverted-to-`''` cases error.
- Document three consequences: (1) work spawned inside the transaction cannot query (use `tenancy::spawn` outside it, or `task::background`); (2) `outside_transaction()` handles see no tenant (fail-closed); (3) every tenant unit of work pays BEGIN, `set_config`, COMMIT (cost not measured here).
- **Fallback:** a per-tenant pool with `initialize(set_config(.., false))` is valid only for direct connections. It must be refused or warned about when the DSN goes through PgBouncer transaction mode (S1c).

---

## S2: Programmatic migrations (ADR-0005)

**Answer.** **Yes.** A `laravel::db::migrations!` set runs against a connection added with `add_connection`, and a second set coexists with the app's central set without `laravel migrate` touching it.

### Evidence

- `migrations!(fn tenant_migrations = "src/spikes/s2_tenant_migrations");` builds a `Migrations` value that is **not** passed to `with_migrations` (`REG/laravel-rust-0.2.0/src/foundation/mod.rs:751`).
- Test `spike_s2a_tenant_set_runs_on_runtime_connections_and_stays_off_central`:
  - `app.command("migrate --database s2_central --force")` (in-process, `MakesConsoleRequests::command`, `REG/laravel-rust-0.2.0/src/testing/console.rs:52-90`) on a connection added at runtime: succeeds, creates `users`, **not** `projects`; the central `migrations` table has the app's 3 migrations only. `--database` resolves through `manager.connection(name)` (`REG/laravel-rust-0.2.0/src/db/commands.rs:507-518`), so it sees runtime connections inside the same process.
  - The tenant set through `Migrator { connection: db::connection("s2_t1")?, migrations: &set }.migrate(|_| {})` (`REG/laravel-rust-database-0.2.0/src/db/migrations.rs:170-173,232`): 2 migrations run, `projects` exists, `users` does not; the `migrations` table lists exactly the 2 tenant migrations. Second run: 0 (idempotent).
  - `migrate:status --database s2_central` output does not mention `projects`.
- `Migrator` is **not** re-exported by the `laravel` facade (`grep Migrator REG/laravel-rust-0.2.0/src`: only internal use in `db/commands.rs`). The spike used a direct dependency: `laravel-rust-database` renamed `laravel_database`, `use laravel_database::db::migrations::Migrator;`.
- Test `spike_s2b_public_api_only_second_application_runs_tenant_set`: public API only. A second `Application::configure().with_migrations(tenant_migrations()).create()`, the runtime connection added inside its `scope`, then `command("migrate --database s2_t3 --force")`: succeeds, `projects` yes, `users` no. Output: `S2b public-api second-app migrate took 95.8ms` (includes building the app). Not verified: behaviour of a second `Application` inside a long-lived production process (global tracing subscriber and similar).
- Test `spike_s2e_registering_the_tenant_set_on_the_app_applies_it_to_central` (negative control): `builder().with_migrations(tenant_migrations())` then `migrate`: `projects` **is** created in the central database. So the tenant set must never be registered on the app.
- Test `spike_s2d_subprocess_cannot_see_runtime_connections_but_database_url_works`: `target/debug/app migrate --database s2_sub --force` in a child process fails with stderr containing `isn't defined`. `DATABASE_URL=<url> app migrate --force --no-interaction` works (`users` created). Output: `S2d subprocess migrate wall time 140.7ms`.
- Concurrency (`spike_s2a`): two simultaneous `migrate` runs on one tenant database: `Err("duplicate key value violates unique constraint \"pg_class_relname_nsp_index\" (... create table \"migrations\" ...)") / Ok(2)`. No lock exists: serialize per tenant database yourself.
- Test `spike_s2c_schema_per_tenant_search_path`:
  - Variant 1, `initialize("SET search_path TO \"t_a\"")`: 2 migrations run, `t_a.projects` and `t_a.migrations` exist, nothing in `public`.
  - Variant 2, `"t_b", public` (the ADR draft) with a `public.migrations` table present: output `S2c variant 2 (t_b, public): ran=Ok(2) t_b.migrations_exists=false public.migrations rows=["central_marker", "2026_01_01_000000_create_projects_table", "2026_01_02_000000_add_status_to_projects_table"]`. The tables land in `t_b`, but both tenant migrations are recorded in the **central** table. Tenant C with the same path style: `migrate` returns 0 and `t_c` has **no tables**, and no error. Cause: `table_exists` calls `schema().has_table("migrations")` (`migrations.rs:198`) which uses `to_regclass($1)` (`db/schema/inspect.rs:150`), which follows the whole search path.

### Minimal code

```rust
laravel::db::migrations!(fn tenant_migrations = "database/tenant_migrations");   // NOT in with_migrations

// (a) direct
use laravel_database::db::migrations::Migrator;          // dep: laravel-rust-database
let set = tenant_migrations();
let ran = Migrator { connection: db::connection(&name)?, migrations: &set }.migrate(|_| {}).await?;

// (b) public API
let tenant_app = Application::configure().with_migrations(tenant_migrations()).create();
tenant_app.scope(async || db::manager().add_connection(&name, config)).await;
tenant_app.command(&format!("migrate --database {name} --force")).await.assert_successful();

// (c) subprocess: --database cannot see runtime connections; DATABASE_URL does.
Command::new(app_binary).args(["migrate", "--force", "--no-interaction"]).env("DATABASE_URL", url)
```

### Implication for ADR-0005

- **Mechanism:** the `tenants:migrate` runner calls `Migrator` directly (route a) and pins `laravel-rust-database = "=0.2.0"`, because the facade does not export it. Take the per-tenant lock (a Postgres advisory lock on the tenant database or an in-process mutex) around each run.
- **Fallback 1:** route (b), public API only, about 96 ms per run in the test, at the cost of a second `Application`. **Fallback 2:** the subprocess with `DATABASE_URL` (about 141 ms, offline command only). It works for database-per-tenant. For schema-per-tenant the schema must come through the URL, which this spike did not test.
- Schema per tenant: the **migration** connection must use `search_path` = the tenant schema alone. The runtime connection may keep `, public` if the app needs shared extensions. Fix the ADR text. A boot test should create two tenants with the central `migrations` table present and assert both get their tables.

---

## S3: Context and connection propagation (ADR-0002, ADR-0007)

**Answer.** **Partial.** `context::add` and `context::add_hidden` reach every carrier. `db::using_connection` reaches `task::spawn` and `dispatch_background`, but **not** the sync queue and not a worker.

### Evidence

Test `spike_s3a_in_process_carriers` and `spike_s3b_database_queue_real_worker` (each carrier writes what it sees into a sink table on central; the worker is the real binary `app queue:work --stop-when-empty`, a different pid):

| Carrier | `context::add` | `add_hidden` | `using_connection(ALT)` override |
|---|---|---|---|
| in the scope itself | yes | yes | yes (`s3_alt`) |
| `laravel::task::spawn` | yes | yes | yes |
| `event::dispatch_background` + `#[listener]` | yes | yes | yes |
| queued job, `sync` driver (`dispatch`, `dispatch_sync`) | yes | yes | **no** (default `postgres`) |
| queued job, `database` driver, real `queue:work` process | yes | yes | **no** (default `postgres`) |
| raw `tokio::spawn` (control) | helper panics | helper panics | not carried |

Sample output: `S3a task_spawn: Seen { ctx: "acme", hidden: "secret-acme", conn: "s3_alt", pid: 1093587 }`, `S3a queue_sync: Seen { ctx: "acme", hidden: "secret-acme", conn: "postgres", .. }`, `S3b worker saw Seen { ctx: "acme", hidden: "secret-acme", conn: "postgres", pid: 1093720 }`, worker exit 0.

Why (source): `task::spawn` runs the future inside the caller's own `Context` (`REG/laravel-rust-core-0.2.0/src/task.rs:204-212`), and `Context::current()` captures `database_defaults` (`core/src/context/mod.rs:441-449`). A queued job is restored with `Context::...fresh()` plus the serialized logged and hidden values (`REG/laravel-rust-queue-0.2.0/src/queue/payload.rs:334-343`; capture at `:96-97,179`). `fresh()` resets `database_defaults` (`context/mod.rs:652,656-661`), so the override is dropped.

Where the `database` queue and cache go (S3b, S3d): they use the default connection at call time (`laravel-rust-queue-0.2.0/src/queue/database.rs:345-346`, `laravel-rust-0.2.0/src/cache/database.rs:63-68`).
- `spike_s3b_database_queue_default_follows_the_using_connection_override`: dispatch inside `using_connection(ALT)`, `DB_QUEUE_CONNECTION` unset: `jobs rows central=0 alt=1`. Dispatched outside any override: central.
- With `DB_QUEUE_CONNECTION=postgres`: `central=1 alt=0`, and the worker runs it.
- `spike_s3d_database_cache_store_follows_the_using_connection_override`: `cache::put` inside `using_connection(ALT)`: `cache rows central=0 alt=1`.

Sharing (`spike_s3e_context_values_are_shared_between_spawned_tasks`): a child `task::spawn` that does `context::add("who","child")` changes the parent's value. 32 sibling tasks each write their own index, yield, read back: `siblings that read back their own value: 1 of 32`.

Cleanup (`spike_s3c_panic_and_early_return_leave_no_state`):
- A panic inside `using_connection(ALT, ..)` in a spawned task: the next task sees the default connection `postgres` again (the override is a task-local and is gone), **but** a `context::add("s3_tenant","LEAKED")` made by the panicking task is still visible (`Some("LEAKED")`).
- An early `?` return inside `using_connection` restores the previous default.
- Real worker with a job that adds context values and then panics inside `using_connection`: the next job on the same worker process sees `ctx=<none> hidden=<none> conn=postgres`; the poisoned job is in `failed_jobs` (1 row); the worker exits 0.

### Minimal code

```rust
// Carrier probe: runs INSIDE the carrier.
let ctx    = laravel::context::get::<String>("tenant");
let hidden = laravel::context::get_hidden::<String>("tenant_ref");
let conn   = db::manager().default_connection_name();      // what using_connection set
```

### Implication for ADR-0002 and ADR-0007

- `add_hidden` propagates to jobs exactly as `add` does, on both the sync driver and a real worker. The ADR-0002 spike is confirmed: `TenantRef` can travel in `add_hidden`.
- A worker or sync job never inherits the DB override. The `tenancy::job` middleware (ADR-0007) must read the `TenantRef` and re-enter `tenancy::run` itself. This is required, not optional.
- The in-process current tenant must **not** be a context value (shared by siblings). Keep a Tokio task-local for the scope, with `tenancy::spawn` re-entering it, and use the context value only as the job carrier. Not tested: whether a `dispatch` made while sibling tasks overwrite the context captures the wrong `TenantRef`. Treat that as a risk and have `tenancy::dispatch` write the tenant explicitly (M1 task).
- Add a drop guard for any context write the bootstrappers make. Panics do not undo them.
- Pin `DB_QUEUE_CONNECTION` and `DB_CACHE_CONNECTION` to central and make boot fail when they are unset (ADR-0005 boot check).

---

## S4: Model hooks (ADR-0004 tier B)

**Answer.** **Yes** for the API, **partial** for coverage.

### Evidence

API (`REG/laravel-rust-database-0.2.0/src/model/lifecycle.rs`): `#[model(table = "s4_items", hooks)]`, `impl Hooks for Item` with `async fn creating(draft: &mut Draft<Self>) -> Result<()>` (`:70`), `async fn updating(&mut self, changes: &Changes<Self>)` (`:83`), `async fn deleting(&self)` (`:93`); `Draft::get(Column)` and `Draft::set(Column, value)` (`:103-118`), `Changes::has(Column)` (`:169`). Docs: `laravel-rust-0.2.0/docs/models.md:1189,1372,1434,1528`.

Test `spike_s4_which_write_paths_run_the_hooks` (the hook logs into the hidden context and reads the tenant from `add_hidden`; all asserted):

| Write path | Hook ran? |
|---|---|
| `create!(Item { .. })` | **yes** (`creating`; `tenant_id` filled from context) |
| `Item::create().name(..)` builder | **yes** |
| `create!([Item {..}, Item {..}])` | **yes**, once per row |
| `create!` with a different `tenant_id` | **yes**, the hook refuses (403) |
| `first_or_create` when it inserts | **yes**; when it finds a row: no hook |
| `update_or_create` insert / update | **yes** (`creating` / `updating`) |
| `update!(model { .. })` | **yes** (`updating`) and can refuse a `tenant_id` change |
| `model.delete()`, `Item::destroy([id])` | **yes** (`deleting`) |
| `Item::insert(row!([..]))` | **no**: a row for another tenant was written from tenant `acme` |
| `Item::upsert(..)` | **no** |
| query-level `update!(Item::query().filter(..) { tenant_id: "other" })` | **no**: the row changed tenant |
| `Item::query().filter(..).update().tenant_id(..)` | **no** |
| `model.update_values(values!{..})` | **no** |
| `Item::query().filter(..).delete()` | **no**: other tenants' rows deleted |
| any read (`Item::query().get()`) | no hook exists: returned rows of both tenants |

### Minimal code

```rust
#[model(table = "s4_items", hooks)]
pub struct Item { pub id: i64, pub tenant_id: String, pub name: String }

impl Hooks for Item {
    async fn creating(draft: &mut Draft<Self>) -> laravel::Result<()> {
        let tenant = current_tenant()?;                         // context / task-local
        match draft.get(Item::tenant_id) {
            Some(given) if *given != tenant => return Err(laravel::abort_with(403, "tenant mismatch")),
            _ => draft.set(Item::tenant_id, tenant),
        }
        Ok(())
    }
    async fn updating(&mut self, changes: &Changes<Self>) -> laravel::Result<()> {
        if changes.has(Item::tenant_id) { return Err(laravel::abort_with(403, "tenant_id is immutable")); }
        Ok(())
    }
}
```

### Implication for ADR-0004

- The ADR's tier-B description is accurate: hooks cover instance writes only. State plainly: `insert`, `upsert`, query-level `update`/`delete` and **all reads** are unprotected, including the lookup condition of `first_or_create` and `update_or_create`.
- `#[tenant_scoped]` can generate the `Hooks` impl (stamp, refuse a mismatch, immutable `tenant_id`). Because it is a trait impl, a model that already has its own `Hooks` impl needs a composition story (M1).
- The statement guard (dev and test) is what catches the bulk paths. Keep it.

---

## S5: Tenant-prefixing cache store (ADR-0007)

**Answer.** **Yes.** `Store` can be wrapped, registered with `app.cache().extend("tenant", ..)` from a provider's `register`, and it reads the context on each call. No trait method makes wrapping impossible. Several defaults must be forwarded or scoped (below).

### Evidence

Source: `Drivers::extend<S: Store, F, Fut>(&mut self, name, factory)` with factory `Fn(Container, StoreDefinition) -> Fut` (`REG/laravel-rust-cache-0.2.0/src/cache/drivers.rs:79-93`); reached from a provider as `app.cache()` (`REG/laravel-rust-0.2.0/src/container/registrar.rs:183-185`); the factory runs once per configured store, on first use, and `definition.settings::<T>()` returns the per-store settings (`drivers.rs:183-193`). The `Store` trait: required `get/put/add/increment/forget/flush`; defaulted `increment_or_add`, `compare_and_swap` (**errors by default**), `touch`, `many`, `put_many`, `prune`, and five lock methods (**error by default**), `REG/laravel-rust-cache-0.2.0/src/cache/store.rs:68-275`.

Tests (all pass, `spike_s5a` to `spike_s5h`):
- `a_wrapper_reads_context_on_each_call_and_prefixes_keys`: one store instance, tenant switched between calls. 5 operations produced 5 context reads (`S5a context reads by the wrapper: 5 (5 operations)`). Keys sent to the inner store: `t:acme:tenantkit_testbed_cache_greeting`, `t:globex:...`, so the framework's own `CACHE_PREFIX` arrives **inside** the key and the wrapper prefixes in front. acme and globex values are separate; nothing is stored unprefixed; `cache::store("central")` is global and unaffected; a `laravel::task::spawn` task reads the tenant's value. Provider shape: `ServiceProvider::config` adds stores (`StoreConfig::custom("tenant").settings(..)`), `register` calls `app.cache().extend("tenant", ..)`.
- `fails_closed_without_a_tenant`: `get`, `put`, `add`, `increment`, `forget`, `flush` and `lock(..).acquire()` all return `cache: no tenant in scope, the tenant store fails closed`.
- `flush_is_scoped_to_the_tenant`, two strategies, both pass: tracked keys (forget what this tenant wrote) and a per-tenant **generation counter** in the key (flush bumps it with `increment_or_add`). After acme's flush, globex still reads its values. Generation flush leaves the old value in the inner store, unreachable until its TTL (`Some("\"acme-a\"")`); tracked flush deletes it. Control: the raw inner `flush()` also wipes globex (the trait says flush removes "every value in the store, whatever its prefix", `store.rs:106-111`).
- `locks_are_scoped_to_the_tenant`: same lock name, two tenants, both acquire; a second acme owner is refused. Lock name sent to the inner store: `t:acme:lock:tenantkit_testbed_cache_reports` (the cache prefix is already applied to lock names, `store.rs:66-67`). Flush leaves locks held (as documented).
- `trait_methods_with_defaults_stay_scoped`: `increment_or_add`, `touch`, `many`, `put_many` work through the defaults (they call the scoped primitives). `compare_and_swap` must be forwarded, because the default errors: `the cache store can't compare and swap `k`, which rate limiting needs`. A wrapper that forgets the lock methods gets `this cache store doesn't support locks`.
- `memo_is_not_tenant_aware`: `cache::memo()` stores by (store id, prefixed key) in the **context** (`REG/laravel-rust-cache-0.2.0/src/cache/repository.rs:719-734,777-781`, `memo.rs`). After switching acme to globex in the same context, a memoized read returned acme's `"gold"` for globex (whose value is `"free"`). Output: `S5f memoized read after switching acme -> globex ...: Some("gold")`.
- `default_store_outside_a_tenant_fails_closed`: with the tenant store as the default, `cache::put` with no tenant fails; inside a tenant it works.
- `fan_out_needs_a_per_task_tenant_source`: 24 `task::spawn` tasks, each entering its own tenant. Tenant read from `context::add_hidden`: `S5h tenant: ... wrote under 1 distinct tenants`. Tenant read from a Tokio task-local set around each task's work: `S5h tenant_local: ... wrote under 24 distinct tenants`.

### Minimal code

```rust
struct TenantStore<S: Store> { inner: S, /* flush mode, tenant source */ }

impl<S: Store> Store for TenantStore<S> {
    async fn get(&self, key: &str) -> Result<Option<String>> { self.inner.get(&self.key(key).await?).await }
    async fn put(&self, key: &str, v: String, ttl: Duration) -> Result<()> { self.inner.put(&self.key(key).await?, v, ttl).await }
    // add, increment, forget the same way ...
    async fn flush(&self) -> Result<()> {                       // never forward: the inner flush wipes every tenant
        let t = tenant()?;
        self.inner.increment_or_add(&format!("t:{t}:~gen"), 1, FOREVER).await?;   // generation mode
        Ok(())                                                  // or: forget the tracked keys of `t`
    }
    async fn compare_and_swap(&self, k: &str, cur: Option<&str>, new: String, ttl: Duration) -> Result<bool> {
        self.inner.compare_and_swap(&self.key(k).await?, cur, new, ttl).await     // default would error
    }
    async fn acquire_lock(&self, n: &str, o: &str, ttl: Duration) -> Result<bool> {
        self.inner.acquire_lock(&format!("t:{}:lock:{n}", tenant()?), o, ttl).await   // same for release/force/refresh/owner
    }
}
// key(): `t:{tenant}:{key}` (tracked) or `t:{tenant}:g{generation}:{key}`, where `generation` is read from the inner store.

fn tenant() -> Result<String> {                                 // fails closed
    LOCAL_TENANT.try_with(Clone::clone).ok()                    // tokio::task_local!, set by tenancy::run
        .ok_or_else(|| laravel::Error::msg("no tenant in scope"))
}

impl ServiceProvider for TenantCacheProvider {
    fn config(&self, c: &mut Config, _: &Env) { c.cache.add_store("tenant", StoreConfig::custom("tenant").settings(s)); }
    fn register(&self, app: &mut Registrar) {
        app.cache().extend("tenant", |_app, def| async move { Ok(TenantStore::new(inner_for(def)?, *def.settings::<S>()?)) });
    }
}
```

### Implication for ADR-0007

- **Mechanism:** the wrapper store as in the ADR, with these changes: (1) the tenant comes from the per-task source (task-local), not from `context::get_hidden`, because sibling tasks share the context; (2) **do not make it the default store**. The scheduler, the worker restart signal, debounce and password throttling use the default store outside a tenant. Keep the default central; give the tenant store its own name and a `tenancy::cache()` accessor; the central store stays `cache::store("central")`; (3) `flush` is never forwarded: use the generation counter when the inner store is shared across processes (Redis or database: the `Store` trait has no key listing, so a tracked-key registry would be per process), tracked keys only for an in-memory inner store; (4) forward `compare_and_swap`, `prune` and all five lock methods; (5) tell users `cache::memo()` on the tenant store is unsafe when a context ever serves two tenants.
- Tenant deletion cannot enumerate keys either. Deleting the prefixed keys on tenant deletion needs the tracked-key registry kept in the inner store (or a TTL on everything written, with the generation bump making the data unreachable at once).
- **Fallback:** if a wrapper proves too fragile, expose only a `tenancy::cache::key(k)` helper that prefixes (like the Redis helper in ADR-0007).

---

## S6: trust_hosts and custom domains (ADR-0006)

**Answer.** Runtime extension: **No.** Wildcard plus our own host validation: **Yes**, also installable from a provider's `register`.

### Evidence

Source: `TrustHosts` holds `Hosts::{AppUrl, Only(Vec<String>), Any}` (private enum) built by `TrustHosts::only(..)` and has no mutator (`REG/laravel-rust-http-0.2.0/src/http/middleware/hosts.rs:26-80`). The pipeline stores it in an `Arc<TrustHosts>` (`http/middleware/pipeline.rs:230,310-311`) and checks it synchronously in front of the stack (`pipeline.rs:255-261`). `MiddlewareConfig::trust_hosts(..)` is `replace(TrustHosts::only(hosts))` at build time (`pipeline.rs:1074-1079`). `Hosts::Any` (a `*` in the list, `hosts.rs:55-57`) and the `local`/`testing` environments skip the check (`hosts.rs:84,106`). A provider reaches the same config through `Registrar::middleware()` (`REG/laravel-rust-0.2.0/src/container/registrar.rs:335`).

Tests, `APP_ENV=production`, `APP_URL=https://tenantkit.test`, request to `/api/version` with `.header("host", ..)`:
- `spike_s6a_control_testing_env_checks_no_host`: `APP_ENV=testing`, `Host: evil.example.org` -> **200** (no check in testing, which is why the other tests force production).
- `spike_s6b_production_default_rejects_custom_domains`: `tenantkit.test` -> 200, `acme.tenantkit.test` -> 200, `shop.customer.example` -> **400**. After the domain is registered in the (stand-in) `domains` store at runtime: still **400**. The health route `/up` with the untrusted host -> 200: the kernel answers it before the middleware stack when request logging is off (`REG/laravel-rust-0.2.0/src/foundation/kernel.rs:365-394`).
- `spike_s6c_fixed_list_is_fixed_at_boot`: `trust_hosts(["tenantkit.test", "*.listed.example"])`: unlisted host before 400, after registering it 400; `a.listed.example` 200.
- `spike_s6d_wildcard_plus_package_gate`: `trust_hosts(["*"])` plus a prepended global middleware that checks the host against a registry: `unknown=400 after-registering=200 central=200 mixed-case=200 forged=400`.
- `spike_s6e_removing_trust_hosts_and_gating`: `remove::<TrustHosts>()` plus the gate: `before=400 after=200`.
- `spike_s6f_a_provider_can_install_the_gate_from_register`: the same gate installed from `ServiceProvider::register` via `app.middleware().trust_hosts(["*"]).prepend(gate)`: `before=400 after-registering=200 forged=400`.

### Minimal code

```rust
#[middleware]
pub async fn domain_gate(request: Request, next: Next) -> laravel::Result<Response> {
    let host = request.host();               // honours trusted-proxy forwarded headers, like TrustHosts (request.rs:485-489)
    if !domains::is_known(&host).await {     // central hosts + `domains` table, case-insensitive
        return Err(laravel::abort_with(400, "Bad request.").context(format!("the host `{host}` is not a known domain")));
    }
    Ok(next.run(request).await)
}

impl ServiceProvider for TenancyProvider {
    fn register(&self, app: &mut Registrar) {
        app.middleware().trust_hosts(["*"]).prepend(domain_gate);   // gate runs first, TrustHosts becomes a no-op
    }
}
```

### Implication for ADR-0006

- **Mechanism:** wildcard plus our own validation. The package installs `trust_hosts(["*"])` and a prepended global `domain_gate` from `TenancyServiceProvider::register`. The gate accepts the central hosts and subdomains from config, plus the `domains` table (through the lookup cache, ADR-0006). Unknown hosts get a 400. The status for an untrusted host is the same as the built-in check (400, body `Bad request.`).
- The gate must run first and use `request.host()` so it agrees with proxy handling. The application must not re-add its own `trust_hosts(list)` (it would replace ours). Boot should check that the gate is present in the global stack and that `TrustHosts` is the wildcard.
- The `/up` fast path skips all middleware when request logging is off. That is acceptable for a health check but must not be used for tenant routes.
- **Fallback:** none needed. Runtime registration is not available in 0.2.0.

---

## S7: Cost of many lazy pools (ADR-0005)

**Answer.** **Yes**, lazy pools are cheap, and `remove_connection` releases everything.

### Evidence

Mechanism: `add_connection` builds the entry and the pools with `connect_lazy_with` and `min_connections(0)` (`REG/laravel-rust-database-0.2.0/src/db/pools.rs:663`; `db.rs:551-560`), so nothing connects until the first query. `remove_connection` removes the entry; existing handles keep working and the pools close once nothing uses them (`db.rs:733-743`). Defaults: `max_connections` 10, `idle_timeout` 10 minutes, `max_lifetime` 30 minutes (`REG/laravel-rust-core-0.2.0/src/config/database.rs:303-307`).

Test `spike_s7_two_hundred_lazy_pools_fifty_queried_then_removed` (debug build, loopback Postgres, per-tenant `max_connections(2)`; the server count comes from `pg_stat_activity`):

```
S7 postgres max_connections=500; per-tenant pool max_connections=2; defaults: idle_timeout 10 min, max_lifetime 30 min
S7 0 baseline (app + admin pool, 1 conn)        rss= 51712 kB  fds=  11  threads= 2  server_conns=0
S7 1 after 200 add_connection, no queries       rss= 51840 kB  fds=  11  threads= 2  server_conns=0
S7 registering 200 connections took 1.66ms (8.3us each)
S7 first query (connect + init) on 50 pools: median=39.2ms p95=93.3ms max=114.0ms
S7 2 after 1 query on 50 pools                  rss= 52992 kB  fds=  61  threads= 2  server_conns=50
S7 3 after a 4-way burst on 50 pools (cap 2)    rss= 55936 kB  fds= 111  threads= 2  server_conns=100
S7 remove_connection x200: total=8.9ms median=3.2us max=1.34ms
S7 4a immediately after remove_connection x200  rss= 55936 kB  fds=  19  threads= 2  server_conns=51
S7 4b 250ms later                               rss= 55936 kB  fds=  11  threads= 2  server_conns=0
S7 4b 2s later                                  rss= 55936 kB  fds=  11  threads= 2  server_conns=0
S7 summary: fds 11->61->111->11  server_conns 100->0
```

Asserted: fds unchanged and no server connection after 200 registrations; one more fd and one server connection per queried pool; a 4-way burst stops at `max_connections` (100 server connections for 50 pools with cap 2); a removed name no longer resolves; server connections reach 0 and fds return to baseline within 2 s. A first run showed the same shape (first-query median 46.9 ms, p95 108.5 ms, 4a already at 42 fds, 4b at 11).

Reading the numbers:
- Registration: about 8 us per lazy pool and 0 sockets.
- Per **physical** connection: 1 fd, and about 40 kB of process RSS (the 4096 kB growth for the 100 connections of stages 2 and 3). RSS did not shrink after removal (allocator keeps pages). This is a debug build of a test binary; not measured: Postgres backend memory (each server connection is a backend process), release-build RSS.
- `remove_connection`: about 9 ms for 200 (synchronous part); the sockets close asynchronously and were all gone within 250 ms.
- First query on a cold pool costs a connect: median 39 to 47 ms, p95 93 to 108 ms here. This is the price of an LRU miss.

### Minimal code

```rust
let config = ConnectionConfig::new(url).max_connections(2).idle_timeout(60.seconds());
db::manager().add_connection(format!("tenant:{id}"), config);     // lazy: no socket
// ... LRU eviction:
db::manager().remove_connection(&format!("tenant:{id}"));          // sockets close within ~250 ms
```

### Implication for ADR-0005 (recommended defaults)

- **`max_connections` per tenant pool: 2** (allow 1 to 5 by tenant tier). Worst-case server connections per app instance = `lru_cap x max_connections`.
- **LRU cap: 50 active tenant pools** by default (100 server connections, about 100 fds and a few MB of RSS client-side). Compute the cap from a budget instead of fixing it: `lru_cap = floor(0.8 x (server max_connections - reserved) / (instances x max_connections))`. For stock Postgres (`max_connections=100`, 3 reserved, 1 instance) and `max_connections=2`, that is 38. With PgBouncer in transaction mode the server side is pooled, so the cap is bounded by client fds and the bouncer's `max_client_conn`.
- **`idle_timeout`: set 60 s for tenant pools** (the framework default of 10 minutes keeps up to `cap x max_connections` sockets idle for 10 minutes). Keep `min_connections(0)` (hard-wired).
- Eviction is cheap to do (`remove_connection` about 3 us each, re-`add_connection` about 8 us) but not free to undo: the next query pays a reconnect of about 40 to 110 ms. Do not set the cap below the working set of concurrently active tenants. The ADR's "for example 100" is fine for client resources but only safe on a Postgres with `max_connections` of roughly 300 or more at 2 per tenant.
- Evict only pools with no in-flight work: existing handles keep working after removal (framework doc, `db.rs:733-735`), so removal during a request is safe, but a later request needs a fresh `add_connection`.

---

## Reproducing

The spike code was removed. To rerun, restore the snippets above into a `spikes` module. The test names, in the order they ran:

```
s1: spike_s1a_init_sql_runs_per_connection_not_per_checkout, spike_s1b_transaction_local_scope_direct,
    spike_s1b_concurrent_scopes_do_not_cross_pool_checkouts, spike_s1b_transaction_local_scope_through_pgbouncer,
    spike_s1c_session_level_init_sql_is_safe_direct_and_unsafe_through_pgbouncer, spike_s1d_transaction_scope_caveats
s2: spike_s2a_tenant_set_runs_on_runtime_connections_and_stays_off_central, spike_s2b_public_api_only_second_application_runs_tenant_set,
    spike_s2c_schema_per_tenant_search_path, spike_s2d_subprocess_cannot_see_runtime_connections_but_database_url_works,
    spike_s2e_registering_the_tenant_set_on_the_app_applies_it_to_central
s3: spike_s3a_in_process_carriers, spike_s3b_database_queue_default_follows_the_using_connection_override,
    spike_s3b_database_queue_real_worker, spike_s3c_panic_and_early_return_leave_no_state,
    spike_s3d_database_cache_store_follows_the_using_connection_override, spike_s3e_context_values_are_shared_between_spawned_tasks
s4: spike_s4_which_write_paths_run_the_hooks
s5: spike_s5a .. spike_s5h (8 tests)
s6: spike_s6a .. spike_s6f (6 tests)
s7: spike_s7_two_hundred_lazy_pools_fifty_queried_then_removed
```

Result of the final full run: `Summary [11.173s] 33 tests run: 33 passed, 4 skipped`. The S7 table above is from an earlier full run (32 tests, 19.2 s) and a first run of S7 alone is quoted next to it; numbers vary a little per run.

## Not verified here

- Cost of BEGIN, `set_config` and COMMIT around every tenant unit of work (S1).
- A second `Application` in a long-lived production process (S2 route b).
- Whether a `dispatch` made while sibling tasks overwrite the shared context captures the right `TenantRef` (S3).
- Postgres-side memory per connection, and any release-build RSS numbers (S7).
- `search_path` supplied through the connection URL for the subprocess route in schema-per-tenant mode (S2).
