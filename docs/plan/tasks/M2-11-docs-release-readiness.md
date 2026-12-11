# M2-11: Docs, changelog, agent skill, v0.2.0 readiness

Milestone: M2. Executor: **Sonnet medium**. Reviewer: **Sonnet high**. Security-critical: no.
Repo: `/home/pukar777/projects/laravel-tenancy` (and the testbed lockfile). **Do not commit, tag or publish.** Publishing needs the owner's explicit go-ahead.
Depends on: M2-10 (committed). **This brief is a draft: the planner refines it before execution.**

## Goal
1. The crate version becomes `0.2.0`. `CHANGELOG.md` gets a 0.2.0 entry that covers:
   - **Breaking:** laravel-rust 0.3 is required (`>=0.3, <0.4`), and migrations take `Transaction`. tenantkit 0.1.x remains for laravel-rust 0.2.
   - the new features M2-03 … M2-09;
   - the new boot checks;
   - the central schema migration (additive).
2. Guides in `crates/tenantkit/docs/`:
   - identification (header, path, `Authorizer`, priorities, `tenant_only`/`central_only`);
   - custom domains (`domain_gate`);
   - lifecycle (suspend, activate, delete, `run_active` for jobs and tasks; `run` does not check status);
   - MySQL and MariaDB;
   - recovery (`tenants:provision`);
   - an upgrade section for tenantkit 0.1 → 0.2.
   
   Every snippet is compiled, as a doctest or in a scratch app, and the report says which.
3. The agent skill (`crates/tenantkit/agents/skills/tenantkit/SKILL.md`) is updated for 0.2 and laravel-rust 0.3.
4. `docs/process/v0.2.0-readiness.md`, in the same shape as `v0.1.0-readiness.md`:
   - all gates;
   - `cargo package -p laravel-tenantkit`;
   - `cargo semver-checks` against 0.1.0 (breaking is expected; list the breaks);
   - the testbed matrix result;
   - SEC-09 and SEC-10 evidence.

## Acceptance
`make check`, `make test`, `make test-features`, `make doc`, `make test-doc` and `cargo package -p laravel-tenantkit`, all exit 0. The testbed `make test-all` is green against the packaged crate.

## Out of scope
Publishing, tagging, pushing, M3 work.
