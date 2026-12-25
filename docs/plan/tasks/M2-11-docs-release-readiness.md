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

## Added 2026-12-23 (from M2-02)
laravel-rust 0.5 serves only HTTP/1 (`laravel-rust-0.5.0/src/foundation/connections.rs:79`). The HTTP/2 `:authority` text in `identify.rs:64`, `resolve/host.rs:76` and `docs/limits-and-operations.md:83` must say:
- the framework's own server never speaks HTTP/2;
- the `:authority` check applies only when something in front of the app delivers an HTTP/2 request, for example an app-provided server;
- behind an HTTP/2 proxy, the app sees HTTP/1.1 from the proxy.

Keep the check itself. Also, the testbed cannot bind port 55432 on this machine while another project's PostgreSQL holds it. The M2-02 wrapper remaps the port to 55433; consider making the testbed port configurable in M2-10.

## Added 2026-12-25 (from M2-10)
1. **The four-engine exit criterion is open** (M2-05 and M2-10b). The readiness report says so, and the owner decides whether 0.2.0 ships with PostgreSQL and SQLite only.
2. The brief above still says laravel-rust 0.3 (`>=0.3, <0.4`). It is 0.5 (`>=0.5, <0.6`).
3. Propose a CI job with a `redis:7` service that runs one `#[ignore]` lookup-cache test: fill the cache, lose an invalidation, rerun the command, check that the entry is gone. CI has no real-Redis test.
4. The hand-adoption recipe ("Adopting a database by hand") was run on PostgreSQL in the testbed and works as written.
5. Say in the header and path guide that a claim needs a shared host (`TENANCY_SHARED_HOSTS`) or a host that is not central, because a central host ignores claims. The M2-10 plan got this wrong, so readers will too.
6. A command registered only through its macro inside a library crate can be dropped by the linker; the testbed registers it with `.with_commands`. Check whether the guides or the skill suggest otherwise.
