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
