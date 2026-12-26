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

## Orchestrator refinement (2026-12-26, binding; wins over everything above)
**Owner's decision (2026-12-26):** 0.2.0 ships with PostgreSQL and SQLite only. MySQL and MariaDB (M2-05, M2-10b) come in a later release. Publishing, tagging and pushing still need a separate go-ahead.

State found: the guides were updated step by step in M2-01 to M2-09, so this step checks and completes them; it does not rewrite them. Only 0.1.0 is on crates.io (2026-12-11, for laravel-rust 0.2). The repository has no CI workflow, so the proposed Redis CI job is a follow-up for when it has one.

### 1. Version
- `0.2.0` in the workspace `Cargo.toml` (package and the `tenantkit` dependency), `Cargo.lock`, and every install line (`version = "0.2"`) in both READMEs, the quickstart, the skill and the `lib.rs` docs.
- Wording that names 0.1 as the current version becomes version-free where possible ("does not isolate the cache yet"), so it does not go stale. This includes the error texts "not supported in tenantkit 0.1" in `boot.rs`, `provider.rs` and `registry/targets.rs`, their tests and `configuration.md`. The meaning stays the same: MySQL and MariaDB are refused. Text about databases or tenants **made by 0.1** stays.
- `SECURITY.md`: a table with 0.2.x (laravel-rust 0.5) and 0.1.x (laravel-rust 0.2). Do not promise support the owner has not promised: keep 0.1.x as it is listed today and say in the report that the owner should confirm it.

### 2. CHANGELOG
`## [0.2.0] - unreleased` (the owner's publishing day sets the date) and an empty `## [Unreleased]` above it. Merge the step-by-step entries into one that a 0.1 user can act on: first **Upgrading from 0.1** (numbered, in the order to do it), then Changed, Fixed, Added, Known limits. Every breaking change of today's list must survive. Changes to things that never shipped (made and altered between 0.1.0 and now) are told as their final state only. Correct what M2-09 made stale: `DomainRemoved` is dispatched.

### 3. Guides and skill
1. **Upgrade guide:** a section "Upgrading from 0.1 to 0.2" in `limits-and-operations.md`, or a new `upgrade.md` if it is longer than about 60 lines (add it to `docs/documentation.md` and both READMEs). Cover the framework upgrade 0.2 to 0.5, migration signatures, `migrate`, statuses 503 to 403, markers for databases made by 0.1, custom trait implementations, and struct literals.
2. The HTTP/2 wording of "Added 2026-12-23" above, in the docs and in the comments of `identify.rs` and `resolve/host.rs`.
3. READMEs: "What works" lists the 0.2 features, "What does not work yet" is true, "Early release" stays honest (not run in production). Keep the agent-first tone and the description in `Cargo.toml`, unless it is untrue.
4. The header and path guide says next to the first example that a claim needs a host that is not central (`TENANCY_SHARED_HOSTS`).
5. **Commands in a library crate:** the testbed found that a command which is only registered by its macro can be dropped by the linker. Check quickstart section 10 and the skill in a fresh `laravel new` style app layout (library plus binary). If the shown command is unknown to the binary, fix the docs with the registration that works, and cite the framework source.
6. Check every link, every `tenants:*` command and option (`--help`), every `TENANCY_*` variable and every error text in the docs against the source, with a throwaway script. List what was wrong.

### 4. Checks that prove the release
1. All gates: `make check`, `make test`, `make test-features`, `make doc`, `make test-doc`, builds with no features and with `postgres,sqlite,redis`, one stress run (`--stress-count 5`).
2. `cargo package -p laravel-tenantkit --allow-dirty`; list the files; nothing from `target/`, `.claude/` or private paths may be in it. The orchestrator repeats it without `--allow-dirty` after the commit.
3. `cargo semver-checks` against 0.1.0 from crates.io: list each break and check that the CHANGELOG names it.
4. The testbed `make test-all TESTBED_PG_PORT=55433` against the **unpacked package**, not the checkout. Its `Cargo.lock` then says 0.2.0.
5. **Upgrade with real data, SQLite:** build the testbed app of its last commit for tenantkit 0.1.0 and laravel-rust 0.2 in a scratch folder with the crates.io 0.1.0, create two tenants with rows, and stop it. Point the current testbed app at a copy of that data, follow the upgrade guide to the letter, and check: both tenants serve their own rows, `tenants:list` works, a new tenant can be created, one tenant is suspended and activated, and `tenants:delete --drop-database` on a 0.1 tenant behaves as the guide says. Fix the guide where it is wrong.
6. **Agent trial:** done by the orchestrator after the review, not by the executor.

### 5. `docs/process/v0.2.0-readiness.md`
The shape of the 0.1.0 report, shorter: the gate table with real numbers, the package file count, the semver breaks, the testbed table, the SEC-09, SEC-10, SEC-11 and INV-3 evidence with test names, the upgrade run, known limits, and open items. The open items include: M2 is not complete (four engines), the ADR-0006 wording waits for the owner, no CI, the owner confirms support for 0.1.x, and the publishing steps (push, tag, `cargo publish`, the date in the CHANGELOG).

### Rules
- No behaviour change in `src/` beyond the error texts. A bug found is reported.
- Every new or changed snippet is compiled or run, and the report says how.
- Do not edit ADRs, `PROJECT.md`, `TASKS.md` or plans.
