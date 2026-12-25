# M2-10b: Testbed M2 on MySQL and MariaDB, credential rotation

Milestone: M2. Executor: **Sonnet medium**. Reviewer: **Sonnet high**. Security-critical: no.
Repo: `/home/pukar777/projects/tenantkit-testbed`. **Do not commit.**
Depends on: M2-05 (blocked on the owner's Q1 to Q3) and M2-10 (committed). **This brief is a draft: the planner refines it before execution.**

Split from [M2-10](M2-10-testbed-m2.md) on 2026-12-25. The M2 exit criterion "green on pg, mysql, mariadb and sqlite" is **not met** until this step is done.

## Goal
1. Cells `db-mysql` and `db-mariadb` in `make test-all`, with every suite that runs in both current cells.
2. `failure_injection_create_then_resume_is_ready_without_orphans_<engine>` for both engines.
3. `sec_11_rotation_never_serves_old_pool_<engine>` with per-tenant users, on every engine that has them.
4. `scripts/summary.py` requires the new cells and tests, and the README no longer says that the exit criterion is not met.

## Acceptance
`make test-all` green on all four engines, with no allowed skip.
