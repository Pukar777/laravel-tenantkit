# M2-05: MySQL and MariaDB provisioners, per-tenant database users

Milestone: M2. Executor: **Sonnet high**. Reviewer: **Opus**. Security-critical: **yes** (credentials, registry targets).
Repo: `/home/pukar777/projects/laravel-tenancy`. **Do not commit.**
Depends on: M2-03 and M2-04 (committed). **This brief is a draft: the planner refines it before execution.** Owner question Q1 (where passwords come from) must be answered before this step runs.

## Goal
1. `MySqlProvisioner` (feature `mysql`) serves both MySQL and MariaDB.
   - The database is `tenant_<id>`, `utf8mb4`, with the template's collation (D10).
   - Names are quoted with the framework's identifier quoting (cite it in 0.3).
   - `exists` and `destroy` follow the same contract as `PostgresProvisioner`. `destroy` needs the `DropConfirmation` and `allow_destructive`.
2. MySQL target derivation in `TemplateTargets`.
   - From a URL template, only the database is replaced.
   - Every refusal the PostgreSQL path has is mirrored: a typed template is refused, and so is a target that reaches the central database or the template's own database.
3. Migration lock: `GET_LOCK('tenantkit:<id>', timeout)` / `RELEASE_LOCK` on one admin connection, held for the whole run and released on every path (drop guard). A test proves that a second migrator waits, then times out with a named error.
4. Optional per-tenant users (`per_tenant_users`, default off; PostgreSQL and MySQL).
   - Provisioning step `create_user`: the user `tenant_<id>`, granted on its own database only.
   - The registry target uses those credentials, and the fingerprint and generation change on rotation (M2-03).
   - `tenants:rotate-credentials <id>`.
   - Passwords follow the owner's answer to Q1.
   - A password never appears in a log, an error, `Debug`, or a central column in clear text.

## Files in scope
`src/provision/{mysql.rs,mod.rs,postgres.rs}`, `src/registry/targets.rs`, `src/migrate.rs`, `src/config.rs` (new keys), `src/commands/rotate.rs`, `tests/` (a new `provider_mysql.rs` without a server, like `provider_postgres.rs`). Live MySQL/MariaDB queries are exercised in the testbed (M2-10).

## Tests to write FIRST (names are the contract)
- `mysql_url_replaces_only_the_database`.
- `a_typed_mysql_template_fails`.
- `a_mysql_tenant_never_resolves_to_the_central_database`.
- `mysql_database_names_are_quoted_by_the_framework`.
- `mysql_destroy_needs_confirmation_and_allow_destructive`.
- `get_lock_is_held_for_the_whole_run_and_released_on_error`.
- `a_second_mysql_migrator_times_out_with_a_named_error` (testbed-backed where a server is needed; name kept).
- `per_tenant_user_is_granted_on_its_own_database_only` (SQL text assertion at package level; live in the testbed).
- `rotation_changes_the_fingerprint_and_generation`.
- `a_password_never_appears_in_debug_errors_or_logs`.
- `per_tenant_users_off_changes_nothing`.

## Acceptance
The same gates as M2-04, and `cargo build -p laravel-tenantkit --no-default-features --features mysql`.

## SEC
SEC-11 (real credential rotation), INV-1.

## Out of scope
The testbed (M2-10), MariaDB-only features, commits.

## Added 2026-12-23 (laravel-rust 0.5)
0.5 adds a framework `PasswordProvider` hook (`laravel-rust-core-0.5.0/src/config/database.rs`, `PasswordRequest` near line 520). The planner evaluates it first for per-tenant passwords (Q1), before any tenantkit-specific mechanism. MySQL `enable_cleartext_plugin` requires TLS in 0.5 (`laravel-rust-database-0.5.0/src/db/driver/options.rs:60`).
