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
