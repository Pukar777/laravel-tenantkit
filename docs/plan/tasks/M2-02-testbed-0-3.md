# M2-02: Testbed on laravel-rust 0.5

Milestone: M2. Executor: **Sonnet medium**. Reviewer: **Sonnet high**. Security-critical: no. It ports test code, but the SEC tests it runs must keep their assertions.
Repo: `/home/pukar777/projects/tenantkit-testbed` (branch `main`, **do not commit**). The package repo is read-only for this step.
Depends on: M2-01 (committed). Run `source ~/.cargo/env` first in every shell. Docker: touch only the `tenantkit-testbed` compose project, and never prune.

## Goal
The testbed app builds on `laravel-rust` 0.5 against the M2-01 tenantkit, through the existing `[patch]` / `pkg-source` path, and `make test-all` is green on pg and sqlite with **every M1 test unchanged in name and assertion**. This is also the first run of tenantkit's PostgreSQL SQL under 0.3+ typed statements (M2-01, item 6).

## Context to read first
- `REG/laravel-rust-0.3.0/docs/upgrade.md`, section v0.3.0. The CSRF change from 419 to 403 with `TokenMismatch`, and the fallback and API 404/405 changes, may touch `app/src/routes` and the `http_edge` tests.
- The testbed `Makefile` (`pkg-source`, `test`, `test-all`), `app/Cargo.toml`, and `app/tests/`.
- The M2-01 report, for the 0.3 API names that changed.

## Files in scope
- `app/Cargo.toml`: `laravel-rust = "0.5"`. The tenantkit requirement becomes `>=0.0.0, <0.3`, so the crate's unchanged version 0.1.0 still matches through the patch.
- `app/Cargo.lock`.
- `app/src/**`, `app/database/**`, `app/tests/**`.
- `e2e/` only if it names the framework version.
- `README.md` lines that state the framework version.

## Tests (contract)
- Every existing test passes. A test whose expected status changes because of a 0.3 behaviour change (for example 419 → 403) is changed only with the framework line that forces it, and the change is listed in the report.
- New: `app/tests/http_edge.rs::csrf_mismatch_is_403_token_mismatch_on_0_3`.
- New: `app/tests/pg_live_migrate.rs::tenant_repository_queries_run_on_pg_with_typed_statements`. It runs a create, a list, `find`, `find_by_domain` and the status update against the real PostgreSQL container, so a missing cast in tenantkit's SQL fails here.

## Acceptance
```
cd /home/pukar777/projects/tenantkit-testbed
make test-all          # green on pg and sqlite; paste the summary and reports/ totals
```
If a failure comes from tenantkit itself (for example a missing cast), stop and report it with the failing SQL. Do not patch the package repo.

## Out of scope
New SEC tests, MySQL/MariaDB (M2-10), editing tenantkit, commits.

## Report
Files changed, framework lines behind each behaviour change, `make test-all` output summary, test counts before and after, any tenantkit defect found.

## Added 2026-12-23
The target is laravel-rust 0.5. Read the v0.4.0 and v0.5.0 sections of `REG/laravel-rust-0.5.0/docs/upgrade.md` as well. The testbed app is affected by:
- `RequestGuard::user(&mut Request)`;
- job dispatch returning `Option<JobId>`;
- `App` struct literals;
- validation arrays;
- the IPv6 `/64` rate limits;
- the remember-me cookie expiry.

New test: `app/tests/pg_live_migrate.rs::a_lost_connection_retry_stays_on_the_tenant_database`. It terminates the tenant's backend with `pg_terminate_backend` during a read, then checks that the retried query answers from that tenant's database.
