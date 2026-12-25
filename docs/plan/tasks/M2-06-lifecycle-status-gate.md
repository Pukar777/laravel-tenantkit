# M2-06: Suspend, activate, delete with confirm, and the status gate

Milestone: M2. Executor: **Sonnet high**. Reviewer: **Opus**. Security-critical: **yes** (SEC-10).
Repo: `/home/pukar777/projects/laravel-tenancy`. **Do not commit.**
Depends on: M2-04 (committed). **This brief is a draft: the planner refines it before execution.**

## Goal
Decisions D4, D5 and D6 of `M2-plan.md`:
1. `Lifecycle` service: `suspend(id)`, `activate(id)`, and `delete(id, DeleteConfirmation)`, with the allowed transitions only:
   - `ready ↔ suspended`;
   - `ready | suspended | failed → deleted`.
   
   Every other transition is a named error. Each one emits its event after the commit and invalidates the lookup cache keys once M2-08 exists; leave a hook for that.
2. **One status gate:** `fn gate(tenant: &Tenant) -> Result<(), TenancyError>`.
   - `ready` passes.
   - `deleted` is `TenantNotFound`.
   - `suspended` is `TenantSuspended`, with a configurable HTTP status of 403 or 503 and a default of 403. The config key is set by the planner.
   - `pending | provisioning | failed` is `TenantUnavailable` (503).
   
   The identification middleware switches to it, and so do the tenant commands (`tenants:migrate` refuses suspended tenants unless `--include-suspended` is given; the planner checks this against SEC-10 wording) and the new `tenancy::run_active(id_or_tenant, fut)`, which loads the tenant from the repository, gates it, then calls `run`.
3. **Central admin access (D5):** `tenancy::central(async { repo.find(&id) })` returns a suspended tenant. A doc example shows it.
4. **Commands:** `tenants:suspend <id>`, `tenants:activate <id>`, `tenants:delete <id> --confirm=<id> [--drop-database]`. `--drop-database` also needs `allow_destructive`.
5. **Tombstone:** a deleted id cannot be created again (named error).

## Files in scope
`src/lifecycle.rs` (new), `src/identify.rs`, `src/tenancy.rs` (`run_active` only), `src/error.rs`, `src/config.rs`, `src/commands/**`, `tests/lifecycle.rs` (new), `tests/identification.rs`, `tests/commands.rs`.

## Tests to write FIRST (names are the contract)
- `suspended_tenant_http_returns_the_configured_status_and_never_runs_the_handler`.
- `run_active_refuses_a_suspended_tenant_without_running_the_future`.
- `run_active_refuses_unknown_and_deleted_as_not_found`.
- `a_tenant_command_refuses_a_suspended_tenant`.
- `a_scheduled_task_through_run_active_is_refused_for_a_suspended_tenant`.
- `central_admin_can_read_a_suspended_tenant_explicitly`.
- `activate_restores_access`.
- `invalid_transitions_are_named_errors`.
- `delete_without_matching_confirmation_is_refused`.
- `delete_drop_database_needs_allow_destructive`.
- `a_deleted_id_cannot_be_recreated`.
- `lifecycle_events_are_emitted_after_commit`.
- `the_gate_is_the_only_status_check` (a grep-style unit test, or a review checklist item, decided by the planner).

## Acceptance
The same gates as M2-04. Stress: `-E 'binary(lifecycle)' --stress-count 20`.

## SEC
**SEC-10** (HTTP, task and command at package level; queued jobs through `run_active`; the real worker in the testbed, M2-10). INV-2.

## Out of scope
Automatic job binding (M4), maintenance mode (M5), commits.

## Added 2026-12-24 (from the M2-04 review)
- **Tighten `take_over`.** It re-reads the state instead of using the one the caller saw. If `--force` is used on a run that is still alive, that run can end `failed` and be resumed by another caller; `take_over` would then replace the new run. Two runs never own the row at the same time, but the takeover is wider than the operator intended.
  - Give `take_over` the `attempts` value the caller saw, and refuse the takeover if it changed.
  - Test: `take_over_refuses_when_attempts_changed_since_the_read`.
- **Optional:** add a PostgreSQL test in which a superuser with `allow_system_table_mods` puts a plain table in `pg_toast`. The emptiness check must count it.
- **For the owner:** `PostgresProvisioner` could use `CREATE DATABASE ... TEMPLATE template0`. That removes the requirement that `template1` hold no relations, but new tenants would also stop inheriting anything a DBA adds to `template1` on purpose.
- **Delete builds on M2-04's marker rule.** `destroy` drops only a database whose marker matches, and refuses a missing or foreign marker.

## Planner refinement (2026-12-24)

This wins over the text above. `R`=`~/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f`; `FW`=`R/laravel-rust-0.5.0`, `CORE`=`R/laravel-rust-core-0.5.0/src`, `DB`=`R/laravel-rust-database-0.5.0/src`. Source paths without a prefix are in `crates/tenantkit/src/`. **Orchestrator approval needed: the deviations in R2 (503 variant) and R4 (no `--include-suspended`).**

### R1. Transitions (new `lifecycle.rs`: `Lifecycle::{suspend, activate, delete}`)
| from | suspend | activate | delete |
|---|---|---|---|
| `pending` | `InvalidTransition` | `InvalidTransition` | `InvalidTransition` |
| `provisioning` | `Conflict` | `Conflict` | `Conflict` |
| `failed` | `InvalidTransition` | `InvalidTransition` | to `deleted` |
| `ready` | to `suspended` | `InvalidTransition` | to `deleted` |
| `suspended` | `InvalidTransition` | to `ready` | to `deleted` |
| `deleted` | `InvalidTransition` | `InvalidTransition` | with drop: retry the drop, no status write; else `InvalidTransition` |
| unknown id | `TenantNotFound` | `TenantNotFound` | `TenantNotFound` |

- `InvalidTransition { from, to }` (existing). A `pending` tenant is provisioned (ready or failed) before it can be deleted.
- **CAS:** read with `find`, then `repo.transition(id, from, to)` (`repository/sql.rs:307`; `UPDATE .. WHERE id AND status = from`). `false` = `Conflict`. No new repository method.
- **Against provisioning runs (M2-04):** lifecycle never writes a `provisioning` row. A claim is `WHERE status = seen AND attempts = seen`, every run write `WHERE status='provisioning' AND token AND attempts` (`repository/sql/provisioning.rs`). So `failed` to `deleted` and `failed` to `provisioning` have exactly one winner, and a superseded run can never turn `suspended` or `deleted` back into anything. Lifecycle needs no `attempts` check.
- **Lost connection during commit:** a transaction is not retried (`repository/sql.rs:319-323`; only plain queries are, `DB/db/query.rs:1131-1140`). `transition` returns `Database`; the change may or may not be applied. Then: forget the pool anyway, emit no event, never drop, return the error. The operator checks `tenants:list` and reruns (`InvalidTransition` means it applied; a delete with drop goes on from `deleted`).

### R2. The gate (new `gate.rs`, not driver-gated)
- `pub enum SuspendedStatus { Forbidden /* 403, default */, Unavailable /* 503 */ }`, `TryFrom<u16>`.
- `pub(crate) fn gate(tenant: &Tenant, suspended: SuspendedStatus) -> Result<(), TenancyError>`: `ready` = Ok; `deleted` = `TenantNotFound`; `pending|provisioning|failed` = `TenantUnavailable { status }`; `suspended` = `TenantSuspended` (403) or, when 503 is configured, `TenantUnavailable { status: Suspended }`.
- **Why two variants:** `#[derive(Status)]` fixes one status per variant (`R/laravel-rust-macros-0.5.0/src/status.rs`, `expand`), and the same error must give the right status from middleware, `Identification::identify` and `?` in a handler. `TenantSuspended`: `#[status(403)]`, generic text `access refused` (no "suspended", no "tenant"). Add it to the status and generic-text tests.
- **Config:** `TenancyConfig::suspended_status: u16`, env `TENANCY_SUSPENDED_STATUS`, default 403. Other values refuse boot with `BootCheckError::SuspendedStatusInvalid` (no value in the text), checked in `run_boot_checks` before services are built; the `Tenancy` and `Identification` factories also use `try_from` and fail. A value that is not a number is already recorded by `Env` and stops startup (`CORE/config/env.rs:22-25`). Add the variant to `ALL`, `samples()`, `docs/configuration.md`, `SKILL.md`.
- Carried by `Tenancy::with_suspended_status` and `Identification::with_suspended_status` (both default 403), set in `provider.rs`.
- **Status checks today:**

| place | becomes |
|---|---|
| `identify.rs:90,97-106` (`fn gate`) | removed; calls `crate::gate::gate` |
| `resolve/chain.rs:172` (deleted skips the authorizer) | `crate::gate::is_deleted`, same behaviour |
| `commands/migrate.rs:51`, `:76` (`is_ready`) | `gate`, on a fresh read per tenant (R4) |
| `commands/provision.rs:64-80,103`; `provision/mod.rs:208,230,248,253,267-276,308-317,409,453-460`; `repository/sql/provisioning.rs:108` | stay: state-machine preconditions, not serving checks |
| `provision/run.rs:37,48`; `status.rs` | stay: writes and definitions |

- **Order kept (M2-07):** deleted = 404, then authorizer, then gate. A non-member of a suspended tenant gets 403 `forbidden` whatever the configured status.
- **Enforcement:** unit test `the_gate_is_the_only_status_check` in `gate.rs` reads every `src/**/*.rs` (stops at `#[cfg(test)] mod tests`; skips `tests.rs`, `testing.rs`, comment lines) and fails when `TenantStatus::`, `.is_ready(`, `.status ==`, `.status !=` or `match tenant.status` appears outside an allow-list: `gate.rs`, `status.rs`, `lifecycle.rs`, `provision/{mod,run,state}.rs`, `repository/sql*`, `commands/provision.rs`. It also asserts it finds hits in `gate.rs`. A new file that checks status must be argued into the list.
- **Freshness:** `find` and `find_by_domain` get `.use_write_connection()` (`DB/db/query.rs:470`), so a replica cannot serve a suspended tenant. Document on `TenantRepository` that both return current data.

### R3. `tenancy::run_active` (new `active.rs`, inside `cfg_db!`, re-exported from `tenancy`)
```rust
pub async fn run_active<F>(tenant: &(impl AsRef<TenantId> + Sync + ?Sized), fut: F)
    -> Result<F::Output, TenancyError> where F: Future + Send, F::Output: Send
// and Tenancy::run_active(&self, repo: &dyn TenantRepository, tenant, fut)
```
- Implement `AsRef<TenantId>` for `TenantId`, `Tenant`, `TenantRef`. Only the id is used: the row is always read again from the central `TenantRepository` (named central connection, writer), then gated, then `run`. A refused `fut` is never polled. Unknown and deleted = `TenantNotFound`.
- The free function takes `Tenancy` and `dyn TenantRepository` from the container (`CORE/container/mod.rs:235`).
- Inside another tenant's scope: same id is allowed; a different id is refused with `Unsupported` (use `tenancy::central(tenancy::run_active(..))` to switch on purpose). From central or no scope it runs. `run` itself is unchanged and unchecked.
- **Window:** a suspension committed after the read does not stop this run. Suspension does not stop running requests, jobs, tasks, spawned tasks, open transactions or streams, checked-out connections, callers of `run` or `TenantMigrator::migrate`, or (their pools) other processes. State this in rustdoc and the limits page.
- **Jobs (0.5):** the job stores a `TenantRef` and calls `run_active(&self.tenant, async { .. }).await??` in `handle`, which may take `Inject`/`Section`/`&Attempt` (`FW/docs/queues.md:353`). A refusal is the job's error: one attempt by default (`queues.md:643`); with `tries > 1` each attempt gates again; `Attempt::fail` ends it at once (`R/laravel-rust-queue-0.5.0/src/queue/attempt.rs:132`).
- **Scheduled tasks:** `schedule.call(f)` (`R/laravel-rust-schedule-0.5.0/src/schedule/mod.rs:179`, `FW/docs/scheduling.md:40-48`) loops over `repo.all()` and calls `run_active` for each, skipping `TenantSuspended`/`TenantUnavailable`/`TenantNotFound`. `schedule.command(..)` starts a new process (`schedule/mod.rs:229-246`), so the command itself must use `run_active`. Show both in rustdoc.
- D5 doc example on `Lifecycle`: `tenancy::central(async { repo.find(&id).await })` returns a suspended tenant.

### R4. Commands (lifecycle ones in new `commands/lifecycle.rs`)
- **`--include-suspended` is not compatible with SEC-10** ("by a tenant command ... refused without running"; only *viewing* is excepted). **Do not add it.** `tenants:migrate --tenant <suspended>` keeps its text (``tenant `x` is `suspended`, not ready; only ready tenants are migrated``), exit 1. The all-tenants run prints `x: skipped (suspended)` and goes on. Each tenant is read again and gated just before its migration.
- Gated: `tenants:migrate` (and app commands, through `run_active`). Not gated: `list` (central view), `create` and `provision` (they already refuse suspended and deleted), `install-skill`, the lifecycle commands.
- `tenants:suspend <id>`: ``Tenant `x` is suspended.``, exit 0. No prompt (reversible).
- `tenants:activate <id>`: ``Tenant `x` is ready.``, then a warning to run `tenants:migrate --tenant x` (migrations released meanwhile were not applied). Exit 0.
- `tenants:delete <id> [--confirm=<id>] [--drop-database]`: `--confirm` is `Option<String>`, compared exactly with the id (no parse or trim). Missing or different: ``pass --confirm=<id> with the exact tenant id; nothing was changed``, exit 1, given value not echoed. No prompt, so `-n` behaves the same.
  - Without drop: ``Tenant `x` is deleted. Its database was kept.`` With drop: ``Tenant `x` is deleted and its database is removed.`` Exit 0.
  - Failure with the row now `deleted`: the error, then ``Tenant `x` is deleted but its database was not dropped; run tenants:delete x --confirm=x --drop-database again``, exit 1.
- Refusals go through `commands::fail` (stderr, exit 1). Add `InvalidTransition` (``the tenant is `ready`; it cannot become `ready` ``) and `TenantSuspended`.

### R5. Delete
- `DeleteConfirmation::for_tenant(&id)`, `.drop_database()`; `delete(id, c) -> Result<(), _>`; a token for another id is refused first (reuse `require_confirmation`'s error).
- **One status writer, one drop path.** `Provisioning::mark_deleted` (`provision/mod.rs:449`) becomes `pub(crate)`, returns whether it flipped the row, and emits `TenantDeleted` when it did. Without drop: `Lifecycle` checks R1, calls it, forgets the pool. With drop: `Lifecycle` checks R1, then calls `Provisioning::destroy(tenant, &DropConfirmation::for_tenant(id))`. Never a second drop implementation. `destroy` stays public (documented as the drop half; it also accepts `pending`).
- `destroy` order, unchanged: `allow_destructive`, confirmation, target check, not `provisioning`, marker proof, **status `deleted`**, proof again, **forget**, **drop**, forget. PostgreSQL ends the sessions inside the drop (`DROP DATABASE .. WITH (FORCE)`, `provision/postgres.rs`); add no separate terminate step. SQLite can end nothing: unlinking leaves other processes and open handles on the old file; their statements finish and their writes are lost.
- Refused **before** the flip (destructive disabled, missing or foreign marker, unreadable): nothing changes. The operator may delete without drop. Failed **after** it (second proof, `DROP`, crash, cancellation): the tenant stays `deleted`, the data stays; rerun with `--drop-database` (marker proof applies again).
- `delete` with drop is refused with `Unsupported`, before anything, when the central connection is in a transaction (`db::connection(central)?.in_transaction()`, `DB/db/connection.rs:161`): a rollback would undo the status but not the drop. Delete still needs `--confirm` but not `allow_destructive` when nothing is dropped.
- **Domains are kept** on the deleted tenant: still 404, `DomainTaken` for anyone else. Releasing them would let another tenant receive the old tenant's traffic.
- **Tombstone:** `create` (service and command) and `repo.create` keep returning `AlreadyExists`; `resume` keeps `TenantUnavailable { Deleted }`. No new variant. Remove the guide's advice to delete rows by hand to reuse an id (`docs/limits-and-operations.md:173`; D6).

### R6. Pool, events, M2-08 hook
- Suspend and delete call `registry.forget` after the write (fail closed; it frees connections and retires old handles, M2-03 R3). Consequence: in this process, work already running loses the database at its next query by name, so it may end half done; checked-out work finishes. A request that passed the gate just before can re-register a pool. Activate forgets nothing.
- Order: CAS, `after_write` (forget), event, then the drop. Events only when the CAS returned `true`: `TenantSuspended`, `TenantActivated`, `TenantDeleted` via `events::emit` (`db::after_commit`, `CORE/db/callbacks.rs:619`). `TenantDeleted` does not promise the database is gone; retrying a drop emits nothing. At most once.
- **Hook:** one private `after_write(id, forget)` in `lifecycle.rs` (and the same point in `mark_deleted`), called after **every** attempted status write, `Err` included. Status writes go only through `TenantRepository::transition`. M2-08 must: invalidate there or in a repository decorator, after commit; not rely on events; keep `run_active` reading uncached; and treat a failed cache delete after suspend as open until TTL.

### R7. `take_over`
- `pub async fn take_over(&self, id: &TenantId, seen_attempts: i64)`. It reads the state; `attempts != seen_attempts` = `Conflict` (also when the row is `ready` by now), nothing claimed. The claim's own CAS on `attempts` closes the rest.
- `tenants:provision` reads `repo.provisioning_state(id)` once (not `find`), routes on its `status` and passes its `attempts`; the `--force` warning prints the number. Update existing callers mechanically.
- `take_over_refuses_when_attempts_changed_since_the_read` (`tests/provisioning/resume.rs`): read state, claim again through the repo, `take_over` with the old number = `Conflict`, row and files untouched; with the new number it succeeds.
- Optional, ignored (superuser, `allow_system_table_mods`): `a_table_in_pg_toast_is_counted_by_the_emptiness_check`.

### R8. Tests (write first; `tests/lifecycle.rs` unless noted)
Contract names:
- `suspended_tenant_http_returns_the_configured_status_and_never_runs_the_handler`: real provider, default and `503`; status, generic body, hit counter 0.
- `run_active_refuses_a_suspended_tenant_without_running_the_future`: flag in the future stays false; `TenantSuspended`.
- `run_active_refuses_unknown_and_deleted_as_not_found`: both `TenantNotFound`, flag false.
- `a_tenant_command_refuses_a_suspended_tenant`: `tenants:migrate --tenant` with a pending migration: exit 1, migration not applied.
- `a_scheduled_task_through_run_active_is_refused_for_a_suspended_tenant`: `with_schedule` (`FW/src/foundation/mod.rs:767`) + `schedule:run`; A's body ran, S's did not.
- `central_admin_can_read_a_suspended_tenant_explicitly`: `central` + `find`; `current()` is `NoTenant`.
- `activate_restores_access`: 403, activate, 200 with the tenant's marker.
- `invalid_transitions_are_named_errors`: the whole R1 table; refused rows unchanged.
- `delete_without_matching_confirmation_is_refused`: API and command (missing, wrong); row and file unchanged.
- `delete_drop_database_needs_allow_destructive`: refused, status still `ready`.
- `a_deleted_id_cannot_be_recreated`: create, `tenants:create`, `repo.create`, `resume`.
- `lifecycle_events_are_emitted_after_commit`: listener reads the committed status; inside a caller transaction they wait, and a rollback drops them.
- `the_gate_is_the_only_status_check`: R2 (unit test).
Added:
- `an_unsupported_suspended_status_stops_boot` (404, 500, 0).
- `run_active_refuses_switching_from_one_tenant_to_another`; `run_active_ignores_the_callers_stale_status`.
- `suspend_forgets_the_pool`.
- `delete_without_drop_keeps_the_database_and_domains`.
- `a_foreign_marker_refuses_the_drop_and_leaves_the_status`.
- `a_failed_drop_leaves_the_tenant_deleted_and_a_retry_drops_it`: failing `Provisioner` wrapper.
- `a_drop_is_refused_inside_a_central_transaction`.
- `a_delete_racing_a_resume_has_one_winner`: barrier in a repository wrapper.
- `a_failed_status_write_emits_no_event_and_drops_nothing`: repository wrapper returns `Err` after writing.
- `tests/commands.rs`: `tenants_suspend_activate_and_delete_report_and_exit`; `tenants_migrate_skips_a_suspended_tenant_and_migrates_the_rest`.
- `a_drop_ends_open_sessions_on_postgres`: `#[ignore]`, `cfg(feature = "postgres")`, `TENANTKIT_TEST_PG_URL` as in `tests/provisioning/postgres.rs:30,229`.

**Existing tests that now expect 403:** `tests/identification.rs:294` (rename to `..._is_403_...`), `:570-572`, `:631-646`; `identify.rs:281` expects `TenantSuspended`. In `tests/untrusted_identification.rs:702` set `TENANCY_SUSPENDED_STATUS=503` so the name stays true. List each with old and new assertion; no other assertion changes.

### R9. Scope, limits, risks, do not
- **Files:** `gate.rs`, `lifecycle.rs`, `active.rs`, `commands/lifecycle.rs` (new); `identify.rs`, `resolve/chain.rs`, `tenancy.rs` (field, builder, re-export only), `tenant.rs`, `error.rs`, `config.rs`, `boot.rs`, `provider.rs`, `lib.rs`, `provision/mod.rs`, `commands/{mod,migrate,provision}.rs`, `repository/{sql,mod}.rs`, rustdoc in `status.rs`, `events.rs`, `middleware.rs`; `Cargo.toml` (`[[test]] lifecycle`, `required-features = ["sqlite"]`); tests above.
- **Docs:** `docs/configuration.md`, `docs/limits-and-operations.md` (lines 39-55, 106, 162, 171-175, 187, 266), `quickstart.md` if it mentions status or delete, `SKILL.md`, "503 when not ready" rustdoc (`lib.rs:18`, `status.rs:26`, `identify.rs:37,65`, `middleware.rs:24`). `AGENTS.md` says the same: propose the change, do not edit. Changelog (M2-11): suspended is now 403 by default (was 503); `take_over` signature.
- **Sizes:** `sql.rs` 717 (two calls only), `tenancy.rs` 664 and `provider.rs` 624 (keep additions under 40 lines), `boot/tests.rs` 712 (add nothing; boot tests go elsewhere). Split the integration file into `tests/lifecycle/{gate,delete}.rs` with `#[path]`. Files < 800, functions < 50.
- **Risks:** a superseded run can still create an empty, unmarked database after a drop (narrow window); a half-removed SQLite database can leave `-wal`/`-shm` files that a retry does not remove; `migrate` running during a delete fails; on SQLite never call lifecycle inside a caller's central transaction (queue turn); PostgreSQL may refuse a forced drop (other roles' sessions, prepared transactions, replication slots): the tenant stays `deleted`, retry.
- **Do not:** add `--include-suspended`; touch `registry/`; weaken the marker proof or a boot check; release domains; make a tombstone reusable; add dependencies; edit ADRs, `PROJECT.md`, `TASKS.md` or plans; commit.
- **Gates:** as M2-04, plus `make test-features` and `-E 'binary(lifecycle)' --stress-count 20`.

### R10. Open questions (default chosen)
1. 503 is reported as `TenantUnavailable { Suspended }`, not `TenantSuspended`. **Default: yes** (R2). Alternative: carry the status in the error and re-wrap it in the middleware with `laravel::Error::new` (`CORE/error.rs:128`), which misses direct `identify` and `run_active` callers.
2. No `--include-suspended`, so a reactivated tenant can serve on an old schema until migrated. **Default: omit and warn on activate.** Allowing it needs a SEC-10 wording change.
3. `pending` tenants cannot be deleted through `Lifecycle`. **Default: keep the brief.**
4. Should suspend forget the pool, breaking work in flight? **Default: yes.**
5. Releasing a deleted tenant's domains. **Default: kept; an explicit audited command can come later.**
6. `tenants:provision --force` covers only the read-to-claim window, not the operator's earlier judgement. **Default: print `attempts`; no `--attempts` flag.**
7. From M2-04: `CREATE DATABASE .. TEMPLATE template0`. **Default: not in this step.**

## Orchestrator decisions (2026-12-24)
These win over everything above. The planner refinement is approved, including both deviations (R2: the 503 variant; R4: no `--include-suspended`) and every default in R10. Conditions:
1. **An in-flight request must not bring a dropped database back.** A request that passed the gate just before a delete can re-register the pool (R6). After the drop, that must never create an empty database: on SQLite, opening a missing file must fail, not create it. Check how the registry and the framework open tenant files, cite `file:line`, and prove it with `an_in_flight_request_cannot_recreate_a_dropped_sqlite_database`. If it cannot be done without touching `registry/`, stop and report instead of changing the registry.
2. **A non-member learns nothing about suspension.** Test `a_non_member_gets_the_same_answer_for_a_suspended_and_a_ready_tenant`: same status and same body, with `TENANCY_SUSPENDED_STATUS` at 403 and at 503.
3. **`run_active` always gates, also for the same tenant.** Inside tenant A's scope, `run_active(A)` reads A's row again and refuses if A was suspended meanwhile. Test: `run_active_gates_again_inside_the_same_tenants_scope`.
4. **The allow-list of the gate scan holds file names with a one-line reason each,** so that a reviewer sees why a file may read a status.
5. **Changelog now, not in M2-11:** add the entries of this step under Unreleased, with the 503 to 403 default marked **Breaking**, and say how to keep the old behaviour (`TENANCY_SUSPENDED_STATUS=503`).
6. `AGENTS.md`: propose the new sentence in the final report; the orchestrator edits it.
