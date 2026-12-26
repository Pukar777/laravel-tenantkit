# Tasks

Plan: [docs/plan/development-plan.md](docs/plan/development-plan.md), [testbed plan](docs/plan/testbed-plan.md), and [monetization plan](docs/plan/monetization-plan.md).

## Phase 0 research (done)

- [x] Inspect the Laravel Rust documentation (0.x): [research §2](docs/research/phase-0-research.md#2-laravel-rust-facts-relevant-to-tenancy)
- [x] Review the reference designs (stancl/tenancy, Spatie): [research §3](docs/research/phase-0-research.md#3-reference-designs-laravel-php)
- [x] Survey the existing Laravel Rust tenancy crates: [research §5](docs/research/phase-0-research.md#5-existing-laravel-rust-tenancy-crates-as-of-2026-12-08)
- [x] Draft the ADRs 0001–0008 (Proposed): [docs/adr](docs/adr/README.md)
- [x] Decide to build our own package plus a separate testbed: [ADR-0009](docs/adr/0009-build-own-package-with-testbed.md)
- [x] Write the development, testbed and monetization plans

## M0: Foundation and spikes

### Tooling
- [x] Install Rust 1.99+ via rustup (installed rustc 1.100.1, 2026-12-08)
- [x] Install the Laravel CLI (installed 0.5.2 in `~/.laravel/bin`). A smoke app built against laravel-rust 0.2.0 with no OpenSSL dependency.
- [x] Install cargo tools: nextest 0.9.152, deny 0.22.3, audit 0.23.0, semver-checks 0.52.0, llvm-cov 0.9.4 (plus the `llvm-tools` component)
- [x] Initialise git in both repos (branch `main`, no commits yet)

### Testbed skeleton (`../tenantkit-testbed`)
- [x] Testbed app at `../tenantkit-testbed/app` ([M0-02](docs/plan/tasks/M0-02-testbed-skeleton.md); reviewer PASS)
- [x] `docker/compose.yml`: pg, pgbouncer (transaction mode), mysql, mariadb, redis, minio, mailpit, app and worker profiles, all on 127.0.0.1
- [x] app Dockerfile (cargo-chef, non-root) and a worker service. The image builds (about 8 min cold).
- [x] `Makefile`: `make test-all` is green on cells db-pg and db-sqlite (4/4 each, about 20 s warm), and a failure turns the run red as it should

### Package skeleton
- [x] Cargo workspace: `crates/tenantkit`, `crates/tenantkit-testing` ([M0-01](docs/plan/tasks/M0-01-package-workspace.md); reviewer PASS)
- [x] `make check` (fmt, clippy -D warnings, deny, audit), `make test`, `make test-features`, all green
- [x] `docs/spec/` v0 with SEC-01…12 as Given/When/Then ([security-scenarios.md](docs/spec/security-scenarios.md))
- [x] Git initialized in the package repo (no commits yet)

### Spikes (in the testbed `app/src/spikes/`, deleted after they are answered)
Results: [spike-results.md](docs/research/spike-results.md). The executor was paused during its final cleanup and then resumed. The orchestrator reviewed the results and re-checked the key claims against the framework source. The testbed stayed green with no spike code left behind.
- [x] 1: No pool hooks for packages. RLS works via `db::transaction` plus a transaction-local `set_config`, including through PgBouncer.
- [x] 2: `Migrator` runs a separate tenant set on runtime connections. It is not re-exported, so we need a direct `laravel-rust-database` dependency.
- [x] 3: Context values reach jobs. The `using_connection` override does **not**. The context is shared with spawned tasks.
- [x] 4: Hooks cover instance writes only. Reads and bulk writes are unprotected.
- [x] 5: A tenant cache store wrapper works. It must not be the default store.
- [x] 6: No runtime `trust_hosts`. Use a wildcard plus our own `domain_gate`.
- [x] 7: Lazy pools are cheap. The LRU cap comes from a connection budget (default per-tenant `max_connections` of 2).

### Close-out
- [x] Final crate name: `tenantkit` (owner decision, 2026-12-08; free on crates.io)
- [x] ADRs 0001–0008 accepted; 0002–0007 revised from the spike findings. PROJECT.md §9 updated to the scoped `run`/`central`/`spawn` API.
- [ ] File upstream requests with laravel/rust-framework: re-export `Migrator`, a public pool checkout hook, global job middleware or a dispatch-time hook that runs in the dispatching task, public `Migrations::by_name` (needs owner approval before posting)

## M2 (v0.2): see [docs/plan/tasks/M2-plan.md](docs/plan/tasks/M2-plan.md)

- [x] M2-01 Port to laravel-rust 0.5
- [x] M2-02 Testbed on laravel-rust 0.5
- [x] M2-03 Registry generation and fingerprint hardening
- [x] M2-04 Provisioning state machine, orphan refusal, events
- [ ] M2-05 MySQL and MariaDB provisioners, per-tenant users
- [x] M2-06 Suspend, activate, delete, the status gate (SEC-10)
- [x] M2-06b `destroy` never drops a tenant that is not deleted
- [x] M2-07 Path and Header resolvers, Authorizer (SEC-09)
- [x] M2-08 tenant_only / central_only, lookup cache
- [x] M2-09 Custom domains: domain_gate and trust_hosts
- [x] M2-10 Testbed M2 on PostgreSQL and SQLite: SEC-09, SEC-10, failure injection, lookup cache, custom domains
- [ ] M2-10b Testbed M2 on MySQL and MariaDB, credential rotation (needs M2-05)
- [x] M2-11 Docs, changelog, skill, v0.2.0 readiness (PostgreSQL and SQLite; not published)

## M3–M7
See [development plan §3](docs/plan/development-plan.md#3-milestones-track-a--t-together).
