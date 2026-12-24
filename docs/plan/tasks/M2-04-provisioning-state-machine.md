# M2-04: Provisioning state machine, orphan refusal, events

Milestone: M2. Executor: **Sonnet high**. Reviewer: **Opus**. Security-critical: **yes**. Reusing an orphan database would hand another tenant's leftover rows to a new tenant with the same id.
Repo: `/home/pukar777/projects/laravel-tenancy`. **Do not commit.**
Depends on: M2-01 (committed). **This brief is a draft: the planner refines it before execution.** The planner cites the 0.3 events API (`REG/laravel-rust-events-0.3.0`) with `file:line`.

## Goal
Decisions D7 and D8 of `M2-plan.md`:
1. **State in the `tenants` row.**
   - New central migration columns: `provisioning_step` (nullable text), `provisioning_token` (random, set once at create), `provisioning_error` (scrubbed text), `attempts`.
   - The migration is **additive**, so an M1 database upgrades in place. A test proves it.
2. **Idempotent steps** run in a fixed order: `create_database → create_user (no-op unless M2-05 enables it) → migrate → seed hook → mark_ready`.
   - Each step checks its precondition, and records itself before and after it runs.
   - A crash between two steps leaves a state from which `Provisioning::resume(id)` continues.
3. **Orphan refusal (carried from M1-07).**
   - `create_database` writes a marker into the new tenant database: a `tenantkit_meta` table holding the tenant id and the provisioning token.
   - If the database already exists, it is reused only when the marker matches this row's token, which means it is a resume.
   - An existing database with no marker or another token is refused with a named error. The operator decides what to do with it; tenantkit never drops it automatically.
   - SQLite uses the same marker in the file.
4. **Recovery command.** `tenants:provision <id>` resumes a tenant in `provisioning` or `failed`. `--retry-failed` resumes every failed tenant.
5. **Events** through the framework event system, dispatched after the central write commits: `TenantCreated`, `TenantProvisioned`, `TenantProvisioningFailed` and, for M2-06/M2-09 to use, `TenantSuspended`, `TenantActivated`, `TenantDeleted`, `DomainAdded`, `DomainRemoved`. A listener error is logged (scrubbed) and does not fail the lifecycle call.

## Files in scope
`crates/tenantkit/src/provision/**`, `src/events.rs` (new), `src/repository/**`, `src/commands/{mod.rs,provision.rs}`, `database/migrations/` (one new additive migration), `tests/provisioning.rs`, `tests/commands.rs`, and the failure-injection seam: a `Provisioner` test wrapper that fails at a named step.

## Tests to write FIRST (names are the contract)
- `a_create_that_fails_at_each_step_then_resumes_ends_ready_with_no_orphans`: table-driven over every step.
- `resume_is_idempotent_when_called_twice`.
- `an_existing_database_without_a_marker_is_refused_as_an_orphan`.
- `an_existing_database_with_another_token_is_refused_as_an_orphan`.
- `a_matching_marker_is_resumed_not_recreated`.
- `the_provisioning_error_is_scrubbed`.
- `m1_central_schema_upgrades_in_place`.
- `events_are_dispatched_after_commit_in_order`.
- `a_listener_error_does_not_fail_provisioning`.
- `tenants_provision_resumes_a_failed_tenant`.
- `tenants_provision_retry_failed_resumes_all_failed`.
- `a_ready_tenant_is_not_reprovisioned`.

## Acceptance
`make check`, `make test`, `make test-features`, `make doc`, `make test-doc`, all exit 0. Stress: `-E 'binary(provisioning)' --stress-count 20`.

## SEC
INV-1 (no data from another tenant). This is the development plan's failure-injection exit, at package level.

## Out of scope
MySQL (M2-05), suspend/activate/delete (M2-06), the lookup cache (M2-08), commits.

## Planner refinement (2026-12-24)

This section wins over the draft above where they differ. `R` = `~/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f`; `FW`=`R/laravel-rust-0.5.0/src`, `CORE`=`R/laravel-rust-core-0.5.0/src`, `DB`=`R/laravel-rust-database-0.5.0/src/db`, `EV`=`R/laravel-rust-events-0.5.0/src/event`.
**Gate:** amendment **A1** (§4) goes beyond D7. The orchestrator approves or rejects it before execution.

### 1. Schema
New `database/migrations/2026_12_24_000001_tenantkit_add_provisioning_state_to_tenants.rs`, using `tx.schema().alter("tenants", ..)` (`DB/schema.rs:170`; columns `DB/schema/blueprint.rs:144,197,209,826,848`):

| column | definition | PostgreSQL | SQLite / MySQL (M2-05) |
|---|---|---|---|
| `provisioning_step` | `string(..).length(32).nullable()` | `varchar(32) null` | text / `varchar(32)` |
| `provisioning_token` | `string(..).length(64).nullable()` | `varchar(64) null` | text / `varchar(64)` |
| `provisioning_error` | `text(..).nullable()` | `text null` | text / `text` (no default, MySQL forbids it) |
| `attempts` | `big_integer(..).default(0)` | `bigint not null default 0` | integer / `bigint` |

An M1 database upgrades with a plain `laravel migrate`: only the new file runs, existing rows get NULL/NULL/NULL/0, and M1 `ready` tenants are never touched (they need no marker). Do not edit the two M1 migrations. Update the two-migration unit test in `src/migrations.rs` to three.

### 2. Token, ownership and compare-and-set
- **Token** = the identity of the tenant's storage. `laravel::str::random(40)` (`FW/str.rs:23`; OS CSPRNG `getrandom::fill`, `CORE/str/random.rs:23,42`; `try_random` is not re-exported by `laravel::str`). No new dependency. Set once, by the first claim (`COALESCE`), so M1 rows and repo-created rows get one too. Never logged, never in `Debug`, errors or events. Compared by SQL equality and Rust `==` on `tenant_id` **and** token; it is not a credential, so constant time is not needed.
- **`attempts`** = the ownership epoch (fence). Claim, in one central transaction under the write turn, as `do_transition` does (no retry of a lost write: `DB/query.rs:1131`):
  `UPDATE tenants SET status='provisioning', attempts=attempts+1, provisioning_token=COALESCE(provisioning_token,?), provisioning_error=NULL, updated_at=? WHERE id=? AND status=? AND attempts=?` (the last two as just read), then `SELECT` the state in the same transaction. 0 rows = `Conflict`. Two claimers of one state: the row lock and the re-checked `WHERE` let exactly one win.
- **Every later write is fenced:** `WHERE id=? AND status='provisioning' AND provisioning_token=? AND attempts=?`. 0 rows = the owner was superseded: return `Conflict`, write nothing more, emit nothing.
- Inside a caller's central transaction these are savepoints (`DB/connection.rs:226`); row locks last to the outer commit, so a competitor waits and then matches 0 rows. A lost COMMIT answer surfaces as an error; the row stays `provisioning` and `resume` recovers it.
- `TenantRepository` gets four methods **with default bodies returning `TenancyError::Unsupported`** (fail closed; `resolve/testing.rs` and external implementors still compile): `provisioning_state(id)`, `claim_provisioning(id, &seen, new_token) -> Option<ProvisioningState>`, `record_step(id, &claim, step) -> bool`, `finish_provisioning(id, &claim, Result<(), &str>) -> bool`. `ProvisioningState { status, step, token, attempts, error }` (redacted `Debug`); `Tenant` does not change. SQL goes in `repository/sql/provisioning.rs` (`sql.rs` is 681 lines). `transition` and `can_transition_to` stay as they are; `claim_provisioning` itself accepts only `pending|failed|provisioning`.

### 3. Step machine
Entry: `create` (new/`pending`/`failed`; `provisioning` stays `Conflict`; `ready|suspended|deleted` stay `AlreadyExists`) and new `Provisioning::resume(&id)`: `pending|failed|provisioning` are claimed and run (`provisioning` = take-over of a dead run); `ready` returns `Ok(tenant)` with no call and no event; `suspended|deleted` = `TenantUnavailable`; unknown = `TenantNotFound`. Both claim, then use one engine (`provision/run.rs`). `registry.check_target` runs first, as today.
`ProvisioningStep` order: `create_database < creating_database < create_user < migrate < seed < mark_ready`. The column is written **before** a step; writing the next name is the previous step's "after" record. It never moves backwards on a resume, except when the storage turns out to be absent.

| step | precondition / action | idempotency and resume |
|---|---|---|
| `create_database` | record it if NULL; `provisioner.exists()`. If absent: record `creating_database`, then `provisioner.create()`. Then the marker check (§4). | Always re-checked on every run (it proves ownership). |
| `create_user` | marker is ours; no-op (M2-05) | no-op |
| `migrate` | marker is ours; `TenantMigrator::migrate` | **Always runs** (idempotent; a deploy may have added migrations since the failure) |
| `seed` | run the optional seeder inside `tenancy.run` | Skipped if the recorded step is `mark_ready` and storage existed. Otherwise runs again, so seeders must be idempotent. |
| `mark_ready` | re-read the marker (a migration or seeder may have removed it); fenced write `ready`, step and error NULL | 0 rows = `Conflict` |

- On error: `registry.forget(id)`, fenced write `failed` with `scrub(error.to_string())` cut to 2000 chars on a char boundary, step kept; log as today (`tenant provisioning failed`); return the **original** error. A failing status write is logged, never replaces it.
- `resume` from `failed` = claim, then start at the recorded step under the rules above (D7).
- **Crash windows** (status stays as shown; `resume` recovers): after insert (`pending`); after claim, step NULL; after `creating_database`, no database (create it); after CREATE before the marker row (empty, unmarked: A1); after the marker (matches); mid-migrate (PG/SQLite migrations are transactional; locks die with the process); mid- or post-seed (seed reruns); before the `ready` commit (re-verify); after it, before events: **events are lost** (at most once, document).
- **Seed hook:** `provision/seed.rs`: `pub trait TenantSeeder { fn seed<'a>(&'a self, t: &'a Tenant) -> BoxFuture<'a, laravel::Result<()>>; }`, `Provisioning::with_seeder(seeder, tenancy)` and `TenancyServiceProvider::seeder(..)`. No seeder = no-op. `Provisioning::new` is unchanged.

### 4. Orphan marker
- Table in the **tenant** database: `tenantkit_meta(id integer primary key, tenant_id varchar(40) not null, token varchar(64) not null)`, one row, `id = 1`. New `provision/marker.rs`, one portable implementation for PG, SQLite and later MySQL: lease `registry.ensure(tenant)`, `db::connection(lease.connection_name())`, `schema().has_table` (`DB/schema/inspect.rs:143`) and `schema().create` (`DB/schema.rs:136`); if create fails, re-check `has_table`. `Provisioner` and its two implementations do **not** change.
- Written after `create()` returns and before any migration. The `INSERT` is the atomic claim: on a unique violation re-read and compare.
- Read result: **Ours** (tenant_id and token match): continue. **Foreign** (any mismatch): refuse. **Absent** (no table or no row): claim it only if (created by this run, or A1) and the database is empty; else refuse. Any read or connect error is an error, never "absent".
- **A1:** the recorded step is `creating_database` (an earlier or this attempt saw the name free) **and** the database is empty ⇒ claim the marker. Without this, a crash or error between `CREATE DATABASE` and the marker leaves a tenant `resume` can never finish. An empty database holds nothing to leak (INV-1); the `INSERT` still picks one owner. "Created by this run" is just this rule, so `create()` need not report created-vs-existed (PG returns Ok on a lost race, `provision/postgres.rs`). If A1 is rejected: claim only when this run saw it absent and `create` succeeded; the operator drops the empty database after a crash, and the failure table skips that point.
- **Empty** = no table or view other than `tenantkit_meta`. SQLite: `sqlite_master`, `type IN ('table','view')`, excluding `sqlite_%`. PG: `pg_class` join `pg_namespace`, `relkind IN ('r','p','v','m','f')`, outside `pg_catalog`, `information_schema`, `pg_toast%`. A `template1` with tables therefore fails closed (document).
- SQLite: the existence check is the current `is_file()`; a 0-byte file is an empty database. Opening an orphan may switch it to WAL; no table or row is changed.
- Errors: `TenancyError::OrphanUnmarked` and `TenancyError::OrphanForeign` (500; generic text pointing to limits-and-operations.md "Provisioning"; no name, path or token). Nothing is ever dropped. Add both to the status test and to `commands::fail`.
- Migrations: the marker is not a migration and exists before them, so a tenant migration creating `tenantkit_meta` fails. One that drops or rewrites it is caught by the `mark_ready` re-read. Full app SQL access cannot be prevented: document the name as reserved. `migrate:fresh`/`drop_all` on a tenant connection removes it (`DB/migrations/database.rs:11`); harmless once `ready`.
- A caller transaction that rolls back after `create` leaves a marked database; the next `create` has a new token and gets `OrphanForeign`. This replaces the "reuses it" warning in the guide.

### 5. Events (`src/events.rs`, `pub mod events`)
- Plain `Debug + Clone` `#[non_exhaustive]` structs (any `Send+Sync+'static` type is an event): `TenantCreated`, `TenantProvisioned`, `TenantSuspended`, `TenantActivated`, `TenantDeleted { id }`; `TenantProvisioningFailed { id, step, error }` (scrubbed); `DomainAdded`, `DomainRemoved { id, domain }`. M2-04 emits `TenantCreated`, `DomainAdded`, `TenantProvisioned`, `TenantProvisioningFailed`.
- API: `laravel::event::{Event, dispatch}` (`FW/event.rs:50`; `EV/mod.rs:466`). Apps register with `events.listen(f)` (`EV/mod.rs:268`) in `with_events` (`FW/foundation/mod.rs:552`), with `app.events()` in a provider (`R/laravel-rust-0.5.0/src/container/registrar.rs:218`) or with `#[listener]`.
- One helper emits everything: `laravel::db::after_commit(move || async move { if let Err(e) = dispatch(ev).await { tracing::error!(.. scrub(e)) } Ok(()) })`, and only logs an error from `after_commit` itself. It runs now with no transaction, else after the **outermost** commit on any connection, and is dropped on rollback (`CORE/db/callbacks.rs:619`; commit task `DB/transaction.rs:316`). Call it only after the central write has returned `true`. Swallowing inside the callback matters: plain `dispatch` in a caller's transaction would fail the caller's commit with `AfterCommitError`, and a failing after-commit callback stops later ones (`CORE/db/callbacks.rs:526,594`).
- Order: `TenantCreated` (only when the row was inserted here), one `DomainAdded` per domain attached, then work, then `TenantProvisioned` or `TenantProvisioningFailed`. A retry never repeats `TenantCreated`.
- Listeners run **synchronously**, in registration order, in the caller's task (after an outer commit: in the commit task, with no tenant scope guaranteed). The first error skips the remaining listeners of that event (`EV/mod.rs:391`). `#[listener(queued)]` exists (`EV/queued.rs:30`) but needs a `Queueable` event; not derived in M2-04 (adding it later is non-breaking). Panics are not caught (document).

### 6. Commands (`commands/provision.rs`, registered in `provider.rs`, same shape as `migrate.rs`)
- `tenants:provision [ID] [--retry-failed]`: clap `required_unless_present` / `conflicts_with`; `Inject<Provisioning>`, `Inject<dyn TenantRepository>`.
- With an id: `resume`. Success ``Tenant `x` is ready.``; already `ready` says so, exit 0; a `provisioning` tenant first warns that any run still alive is superseded; errors go through `fail`.
- `--retry-failed`: `repo.all()`, filter `Failed`, one at a time through a `pub(crate)` entry that claims **only** from `failed` (never takes over a live run). One line per tenant, continue after errors, exit 1 if any failed; none: "No failed tenants." exit 0.
- Change the `Conflict` hint in `commands/mod.rs` to name `tenants:provision` (keep the `limits-and-operations.md` mention; a test asserts it).

### 7. Failure-injection seam
Test code only, in `tests/provisioning/failing.rs`; **no `testing` feature and no public API**: every boundary already goes through a public trait. Wrappers: `Provisioner` (before / **after** the inner `create`), `TenantRepository` (fail `record_step(S)` or `finish`; forward every other method), `MigrationLock` (before / after the work), `TenantSeeder`. Two modes: **Error** (returns a raw error: tenant ends `failed`) and **Hang** (`pending()`; the test drops the future with `tokio::time::timeout`: tenant stays `provisioning`, a real crash). (`#[cfg(test)]` items are invisible to integration tests anyway.)

### 8. Tests (write first)
Contract names, unchanged:
- `a_create_that_fails_at_each_step_then_resumes_ends_ready_with_no_orphans`: table of every point in §7 × both modes; ends `ready`, one marker with the row's token, one row, files only for that tenant.
- `resume_is_idempotent_when_called_twice`: both `Ok`; the second makes no provisioner, seeder or event call.
- `an_existing_database_without_a_marker_is_refused_as_an_orphan`: pre-made file (empty, and with a table) → `OrphanUnmarked`, `failed`, rows intact, no pool left.
- `an_existing_database_with_another_token_is_refused_as_an_orphan`: seeded foreign marker (and foreign tenant_id) → `OrphanForeign`, intact.
- `a_matching_marker_is_resumed_not_recreated`: sentinel row survives; `create` not called again.
- `the_provisioning_error_is_scrubbed`: injected URL, password and SQL absent from column, log and event.
- `m1_central_schema_upgrades_in_place`: migrate with `tests/fixtures/m1_central_migrations` (same two names), insert rows, migrate with `central_migrations()`; rows and defaults checked, a `failed` row resumes.
- `events_are_dispatched_after_commit_in_order`: recording listeners read the committed status.
- `a_listener_error_does_not_fail_provisioning`: `Ok`, row `ready`, also inside a caller transaction whose commit succeeds.
- `a_ready_tenant_is_not_reprovisioned`: counting wrappers see nothing; `create` still says `AlreadyExists`.
- `tenants_provision_resumes_a_failed_tenant` and `tenants_provision_retry_failed_resumes_all_failed` (`tests/commands.rs`): output, exit status, statuses; `provisioning` rows untouched by retry.

Added:
- `two_concurrent_claims_have_exactly_one_winner`: two claims from one state: one `Some`.
- `a_superseded_owner_cannot_record_mark_ready_or_failed`: old claim gets `false` everywhere.
- `an_empty_database_left_between_create_and_marker_is_adopted` (A1) and `an_unmarked_non_empty_database_is_refused_after_a_recorded_intent`.
- `a_tenant_migration_that_removes_the_marker_fails_the_tenant` (new fixture set).
- `events_wait_for_the_callers_commit_and_are_dropped_on_rollback`; the rollback leftover is then `OrphanForeign`.
- `suspended_and_deleted_tenants_are_not_resumed`.
- `the_seeder_runs_in_the_tenant_scope_and_not_again_once_recorded`.
- `tenants_provision_retry_failed_reports_a_failure_and_continues` (`tests/commands.rs`).
- `a_postgres_database_is_marked_refused_and_adopted`: `cfg(feature="postgres")`, `#[ignore]`, `TENANTKIT_TEST_PG_URL`; covers the PG emptiness SQL. Reviewer runs it with a server or reports it as not run.

**Split:** keep the binary name `provisioning` (stress filter). Move the two concurrency tests (lines 696-823) to `tests/provisioning/concurrency.rs` (leaves ~695 lines); new tests go in `tests/provisioning/{resume,orphan,events}.rs`. Declare each with `#[path = "provisioning/x.rs"] mod x;` (a bare `mod x;` would make cargo treat `tests/x.rs` as the file). No `main.rs` in that directory.

### 9. Scope, risks, do not
**Files:** the draft list, plus `src/{lib.rs,error.rs,provider.rs,migrations.rs}`, `repository/sql/provisioning.rs`, `provision/{run,marker,state,seed}.rs`, `tests/provisioning/**`, the two new fixture directories, and `docs/limits-and-operations.md` "Provisioning" section only (its manual `UPDATE`, "no retry command", "not stored" and "reuses it" text become false); update the module doc in `provision/mod.rs`.
**Risks:**
- `provision/` also compiles with `mysql` alone, where `TenancyError::provisioning_from` is gated out: widen the `cfg` or use `scrub` (`make test-features` catches it).
- ~7 central writes per create on SQLite: rerun the 50-create test under stress.
- M2-03 and M2-07 run in parallel: use `ensure`/`forget`/`check_target` only; expect small merges in `provider.rs` and `lib.rs`.
- A take-over can leave the old run finishing its migration or seeder beside the new one: migrations are serialized by the lock and central writes are fenced; seeders are not serialized (document).
- M1 `failed`/`provisioning` tenants that already have a database are now refused. Document the manual adoption: after one refused `resume` (which sets the token), create `tenantkit_meta` in that database and insert `(1, <id>, <token>)`.
- MySQL (M2-05): affected-rows semantics for unchanged values; every fenced write here changes a value. CREATE cannot be atomic with the marker, which is why A1 is portable.

**Do not:** drop or truncate any database or file in a provisioning path; treat a marker read error as absent; log or print the token; add a feature, dependency or `unsafe`; dispatch before the fenced write returns; edit M1 migrations, ADRs, `TASKS.md` or plans; commit. Files < 800 lines, functions < 50.
**Acceptance adds:** stress covers `binary(provisioning)` (unchanged command).

### 10. Open questions (owner / orchestrator)
1. **A1** (blocks execution): adopt an empty, unmarked database after a recorded `creating_database`? Recommended: yes.
2. **`destroy` on a tenant that refused an orphan** still drops the database by name, which may belong to someone else. Recommended: M2-06 refuses a Foreign marker (and unmarked non-empty for `failed` rows). Should M2-04 do the Foreign case now? Not included.
3. **`tenants:provision` on `provisioning`** takes over without proof the run is dead. Recommended: accept with the warning; alternative: require `--force`.
4. **M1 half-provisioned tenants:** is the documented manual adoption enough, or is an `--adopt` flag wanted? Recommended: manual.
5. **Seed hook:** confirm the public `TenantSeeder` ships now (D7 names the step), not just an empty slot.

## Orchestrator decisions (2026-12-24)
1. **A1: approved, with conditions.** The database is adopted only when all of these hold:
   - The row has recorded `creating_database`, and the current run holds the claim (the compare-and-set on `attempts` succeeded).
   - The database is provably empty: on PostgreSQL, no relation in any schema other than `pg_catalog` and `information_schema`; on SQLite, no row in `sqlite_master`.
   - The marker `INSERT` still settles the owner.

   Any doubt counts as refusal: an error while checking emptiness is a refusal, never an adoption. Add the test `an_empty_unmarked_database_left_by_a_crash_after_create_is_adopted_once`, and a test that a non-empty unmarked database is still refused.
2. **Never drop a database tenantkit does not own.** The cleanup and `destroy` paths read the marker first. A missing or foreign marker refuses the drop with a named error, and nothing is dropped. Add the test `destroy_refuses_a_database_with_a_missing_or_foreign_marker`. The failure cleanup of an orphan refusal never drops anything. M2-06 builds its delete flow on this.
3. **Taking over a `provisioning` tenant needs `--force`.**
   - `tenants:provision <id>` resumes a `failed` tenant without it.
   - On a tenant in `provisioning` it refuses, saying a run may still be active, unless `--force` is given.
   - With `--force`, the claim still goes through the `attempts` compare-and-set, so the old run's later writes get `Conflict`.
   - `--retry-failed` touches only `failed` tenants.
   - Add the test `tenants_provision_refuses_a_provisioning_tenant_without_force`.
4. **Upgraded M1 tenants** that are `failed` or `provisioning` and already have a database: document manual adoption in `limits-and-operations.md`. Do not add an `--adopt` flag.
5. **`TenantSeeder`:** ship it, keeping the public surface minimal (one trait and one registration point), and document it.
