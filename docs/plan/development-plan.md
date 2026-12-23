# Development Plan

Date: 2026-12-08. Status: Draft for owner review.
Package name: **`tenantkit`** (decided 2026-12-08).

This plan turns [PROJECT.md](../../PROJECT.md) and the [Phase 0 research](../research/phase-0-research.md) into ordered, shippable milestones. It covers three tracks:

| Track | What | When |
|---|---|---|
| **A. Package** | `tenantkit`, the open-source multi-tenancy crate for Laravel Rust | Now |
| **T. Testbed** | `tenantkit-testbed`, a separate Laravel Rust SaaS app that consumes the package and runs fully automated tests on local Docker ([testbed plan](testbed-plan.md)) | Now, alongside A |
| **B. Commercial** | Pro add-ons, a billing add-on, sponsorship and support ([monetization plan](monetization-plan.md)) | After the package gains traction |
| **C. Platform** | A hosting platform where others run and earn from their SaaS ([monetization plan §4](monetization-plan.md#4-track-c-the-platform)) | Only after Track B gate signals are met |

---

## 1. Guiding rules

1. **Testbed green or no release.** A package version is published only after the full testbed matrix passes against that exact version.
2. **Security scenarios first.** Each milestone names the `SEC-xx` scenarios ([PROJECT.md §11](../../PROJECT.md#11-security-requirements)) that must pass before the milestone is done.
3. **Fail-closed by default** ([ADR-0002](../adr/0002-tenant-context-via-laravel-context.md)). A feature with a fallback to central is a bug.
4. **One milestone = one minor version.** Each milestone ships a usable 0.x release with a changelog.
5. **Docs ship with code.** A public API without rustdoc and an example does not merge.
6. **Local first, remote later.** Every test runs with one command on a laptop using Docker. Remote CI later reuses the same entry points, so nothing is rewritten.

---

## 2. Repositories

```text
projects/
├── laravel-tenancy/            # Track A, the package (this repo; may be renamed to tenantkit/)
│   ├── crates/
│   │   ├── tenantkit/          # core crate: context, resolvers, strategies, provider
│   │   ├── tenantkit-macros/   # proc macros (#[tenant_scoped], etc.), only if needed
│   │   └── tenantkit-testing/  # public test kit: fixtures, SEC assertions for app authors
│   ├── docs/                   # research, ADRs, plan, spec, guides
│   ├── docker/                 # compose for package integration tests (DB engines)
│   └── Makefile                # make check | test | test-integration
│
└── tenantkit-testbed/          # Track T, a separate project and a real app
    ├── app/                    # Laravel Rust app (laravel new --rust) using tenantkit
    ├── e2e/                    # black-box test runner (Rust) + Playwright browser tests
    ├── docker/                 # compose: app, worker, proxy, pg, mysql, mariadb, redis, minio
    └── Makefile                # make test-all → everything green or a non-zero exit
```

Later, when Track B starts: `tenantkit-pro/` (private) and `tenantkit-billing/`. Later, when Track C starts: `platform/`.

---

## 3. Milestones (Track A + T together)

Sizes are rough for one developer working with AI agents: **S** ≈ 1 week, **M** ≈ 2–3 weeks, **L** ≈ 4–6 weeks. Laravel Rust's pace of change can move them.

### M0: Foundation and spikes (S–M)
- Install Rust 1.99+ (rustup), the Laravel CLI, and cargo tools (`nextest`, `deny`, `audit`, `semver-checks`, `llvm-cov`).
- Create the testbed app with `laravel new tenantkit-testbed --rust`, plus the Docker infrastructure ([testbed plan §3](testbed-plan.md#3-docker-environment)).
- Run spikes 1–7 ([TASKS.md](../../TASKS.md)) as small throwaway code in the testbed. Record the results in the ADRs.
- Set up the package workspace, `make check` (fmt, clippy `-D warnings`, deny, audit), and the docs skeleton.
- Write `docs/spec/` v0: concepts and SEC-01…12 as Given/When/Then ([ADR-0008](../adr/0008-portable-spec-for-laravel-go.md)).
- Decide the final crate name.

**Exit:** ADRs 0001–0008 Accepted or revised. `make test-all` in the testbed runs, with zero tests and green. The spike answers are written down.

### M1, v0.1: Core and database-per-tenant on PostgreSQL and SQLite (M)
- The `Tenant` model and the `TenantRepository` trait (central DB implementation), with typed `TenantId` and statuses `pending|provisioning|ready|suspended|failed|deleted`.
- `TenancyError` (thiserror), mapped to HTTP status codes.
- Context: `run`, `central`, `current`, `spawn`, and fail-closed behaviour ([ADR-0002](../adr/0002-tenant-context-via-laravel-context.md)).
- The bootstrapper trait and the Database bootstrapper ([ADR-0003](../adr/0003-future-wrapping-bootstrappers.md)).
- The connection registry with an LRU cap and validation ([ADR-0005](../adr/0005-database-and-schema-per-tenant.md)).
- Subdomain and Domain resolvers, and the identification middleware.
- `TenancyServiceProvider`, the config section, and boot-time safety checks.
- Commands: `tenants:create`, `tenants:list`, `tenants:migrate`.
- The testbed gets a "Projects & Tasks" SaaS domain on database-per-tenant.

**Exit:** SEC-04, SEC-05 and SEC-11 pass, including a concurrency stress test (1,000 parallel requests across 50 tenants with zero mismatches). The testbed matrix is green for pg and sqlite.

### M2, v0.2: Full identification, MySQL/MariaDB, lifecycle (M)
- First, port to laravel-rust 0.5 (0.3 released 2026-12-08, 0.5 on 2026-12-22; ADR-0001 amendment of 2026-12-11, retargeted 2026-12-23). tenantkit 0.2 requires `>=0.5, <0.6`. The step list is in [M2-plan.md](tasks/M2-plan.md).
- Path and Header resolvers, the chain with priorities and conflict detection, the `Authorizer` gate, central domains, `tenant_only`/`central_only` middleware, and a lookup cache with invalidation ([ADR-0006](../adr/0006-tenant-identification.md)).
- The MySQL and MariaDB provisioners, and optional per-tenant DB users.
- A provisioning state machine with idempotent steps that are safe to retry. Events: `TenantCreated`, `TenantProvisioned`, `TenantSuspended`, `TenantDeleted`, and others.
- Suspend and activate. Delete with a `confirm` safeguard.
- Custom domains working with `trust_hosts`.
- Carried from the M1-07 review: `Provisioning::create` must refuse a tenant database that already exists and is migrated while the central row is new (an orphan left by a rolled-back caller transaction), instead of reusing it; consider a hard connection cap with a wait queue.
- Carried from the M1-04 review, required with per-tenant credentials: the registry must refuse stale targets (a per-tenant generation/version so a concurrent `ensure` holding an older target cannot overwrite a newer registration), leases taken before `forget` must not count against an orphaned counter, and the fingerprint must cover `hostaddr`, `sslmode` and `options`.

**Exit:** SEC-09 and SEC-10 pass. The testbed is green on pg, mysql, mariadb and sqlite. Failure-injection tests pass: a DB create failing halfway, then a retry, ends `ready` with no orphans.

### M3, v0.3: Shared database (M–L)
- Tier A, PostgreSQL RLS: the `Rls` bootstrapper, a `tenants:rls` generator and verifier, and a boot check for role ownership and BYPASSRLS ([ADR-0004](../adr/0004-shared-database-enforcement.md)).
- Tier B, application-level: a `#[tenant_scoped]` creating hook, `Model::tenant()` conditions, and an optional SQL guard in dev and test.
- Tenant-scoped unique and exists validation helpers.
- Documentation of the security tiers.

**Exit:** SEC-01, SEC-02 and SEC-03 pass on pg-rls (database-enforced, including raw SQL) and on mysql/sqlite tier B (with documented limits, and a test proving that raw SQL bypass is detected in dev).

### M4, v0.4: Tenant-aware infrastructure (M–L)
- A wrapping cache store, Redis key helpers and a key registry, the tenant storage disk with confinement, a session tenant binding, queue job middleware with a status check, and logs/tracing fields ([ADR-0007](../adr/0007-infrastructure-isolation.md)).
- Tenant deletion cleans up cache, Redis keys and storage.

**Exit:** SEC-06, SEC-07 and SEC-08 pass. Queue tests run a real worker container processing interleaved jobs for 20 tenants with zero leaks. Storage path fuzzing (proptest) finds no escape.

### M5, v0.5: Advanced (L)
- PostgreSQL schema-per-tenant.
- **Per-tenant strategy override.** For example, enterprise tenants on a dedicated database while the rest share RLS. No other Laravel Rust crate does this today.
- Pending (pre-provisioned) tenants and maintenance mode.
- Administrative cross-tenant operations behind an explicit capability, with audit logging.
- Impersonation (signed and time-limited).
- `tenants:run`, `tenants:seed`, and parallel `tenants:migrate --concurrency`.
- The `tenantkit-testing` public test kit, so app authors can run the SEC suite on their own app.

**Exit:** SEC-12 passes. The full matrix is green for all strategies × engines.

### M6, v0.9 RC: Production hardening (M)
- A full security review: the internal checklist plus an outside reviewer if the budget allows. `cargo fuzz` on resolvers and path handling. Loom tests on our sync structures.
- Benchmarks (criterion) and a soak test in the testbed (1 hour of mixed load, checking memory, file descriptors and pools).
- A docs site (mdBook): quickstart in 5 minutes, a page per strategy, a security-tiers page, a migration guide from stancl concepts, and example apps.
- An API stability review with `cargo semver-checks` baselines.

**Exit:** no known isolation bug, docs complete, and three example apps building.

### M7, v1.0: Stable
- Align with Laravel Rust's stability. If upstream is still 0.x, ship 1.0 with a documented upstream version range, and release a new major version for each upstream breaking change.
- Publish an LTS and support policy.

---

## 4. Testing strategy (summary; detail in the [testbed plan](testbed-plan.md))

| Layer | Where | Tool | Docker? |
|---|---|---|---|
| Unit | package | `cargo nextest`, `proptest` | No |
| Integration (DB engines) | package | `cargo nextest` + compose services | Yes |
| In-app feature | testbed | `#[laravel::test]` (Laravel Rust's PHPUnit-equivalent) | Yes |
| Black-box E2E (real HTTP, real worker) | testbed | Rust runner (`reqwest` + `tokio`) | Yes |
| Browser (sessions, cookies, Inertia) | testbed | Playwright | Yes |
| Concurrency and soak | testbed | Rust load runner (`goose`) with per-response tenant assertions | Yes |
| Security conformance SEC-01…12 | both | Tests tagged `sec_xx`, listed in a report | Yes |

**PHPUnit does not fit here.** There is no PHP in this stack. The Rust equivalents are `cargo nextest` with Laravel Rust's `#[laravel::test]` helpers, and Playwright for browser flows. One command, `make test-all`, runs all layers and exits non-zero on any failure.

Coverage target: 80%+ lines on the package (`cargo llvm-cov`), with 100% on `context/`, `resolver/` and `storage` confinement.

---

## 5. Release and maintenance process

- **Versioning:** SemVer, plus `cargo semver-checks` in CI.
- **Release flow:** bump with `release-plz` or `cargo-release` → the testbed pins the release candidate → `make test-all` is green → tag → publish to crates.io → changelog and GitHub release.
- **Upstream tracking:** a weekly job builds the testbed against the newest `laravel-rust`. A failure opens an issue.
- **Supply chain:** `cargo deny` (licenses, advisories, duplicates), `cargo audit`, and Renovate or Dependabot.
- **Security policy:** `SECURITY.md` with private disclosure and a 72h acknowledgement, plus GitHub security advisories.
- **Repo hygiene:** issue and PR templates, `CONTRIBUTING.md`, a code of conduct, and conventional commits.

---

## 6. Risks

| Risk | Likelihood | Impact | Mitigation |
|---|---|---|---|
| Laravel Rust breaks APIs before 1.0 | High | Medium | A version range, a weekly upstream build, a thin adapter layer over framework calls |
| A spike fails (no pool hooks, no programmatic migrations) | Medium | Medium | The fallbacks already in ADR-0004 and ADR-0005 |
| Crowded field (9+ crates) | High | High | Differentiate on correctness, the published SEC suite, per-tenant strategy override, and docs. Track adoption. |
| Laravel ships an official tenancy package | Medium | High | Stay close to framework idioms so we can contribute upstream or provide a migration path |
| A security bug ships | Low–Medium | Very high | The SEC suite, fuzzing, an outside review before 1.0, a disclosure process |
| Solo maintainer burnout | Medium | High | Scope discipline, automation, Track B revenue to fund time |
| Local machine limits (11 GB RAM) for the full matrix | Medium | Low | Compose profiles per engine, `make test-all` runs engines in sequence |
