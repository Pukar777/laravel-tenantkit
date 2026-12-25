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
