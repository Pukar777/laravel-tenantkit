# M2 plan: full identification, MySQL/MariaDB and lifecycle, v0.2

Author: Orchestrator. Date: 2026-12-11. Status: DRAFT. Steps M2-01 and M2-02 are approved to run; each later brief is refined by the planner (Sonnet high) and reviewed by the orchestrator before its executor starts.
Inputs: `docs/plan/development-plan.md` §3 (M2), ADR-0001, ADR-0005, ADR-0006, ADR-0007, `docs/spec/security-scenarios.md`, `M1-plan.md` (R1-R10 stay in force unless a row below replaces one), and the framework source.

`REG` = `~/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f`. From M2-01 on, every `file:line` cites `REG/laravel-rust-*-0.5.0/`. Line numbers taken from 0.3.0 before the retarget must be checked again.

## 0. What M2 delivers

1. tenantkit on **laravel-rust 0.5** (`>=0.5, <0.6`), the newest release when M2-01 ran (retargeted from 0.3 on 2026-12-23).
2. `Path` and `Header` resolvers, which are untrusted and pass through an `Authorizer` gate. The resolver chain gets explicit priorities. The `tenant_only` and `central_only` route middleware enforce the central/tenant split. A lookup cache in the central cache store is invalidated on every tenant or domain change (ADR-0006).
3. Custom domains in production: with `custom_domains()` the provider installs `trust_hosts(["*"])` and **prepends** `domain_gate` in one step, and identification refuses a request that skipped the gate (reworded in M2-09: 0.5 shows no provider the middleware stack, so no boot check can prove the order; opt-in differs from ADR-0006, whose new wording is proposed in the M2-09 brief).
4. MySQL and MariaDB provisioners, and optional per-tenant database users.
5. A provisioning state machine with idempotent, retryable steps, so a tenant stuck in `provisioning` or `failed` can be recovered. `Provisioning::create` refuses an orphan database that is already migrated.
6. Lifecycle: events, suspend, activate, and delete with a `confirm` safeguard. One status gate serves HTTP, tenant commands and the job/task entry point (SEC-10).
7. The registry items carried from the M1-04 review: a per-tenant generation that refuses stale targets, leases taken before `forget` that no longer count against an orphaned counter, and a fingerprint that covers every parameter that changes the target.
8. A testbed that is green on pg, mysql, mariadb and sqlite, with failure-injection tests.

**Exit (development plan):** SEC-09 and SEC-10 pass. The testbed is green on pg, mysql, mariadb and sqlite. A database create that fails halfway and is then retried ends `ready` with no orphans.

## 1. Orchestrator decisions (binding; a planner flags a wrong one and never changes it silently)

| # | Decision |
|---|---|
| D1 | **Upgrade to laravel-rust 0.5.0 first** (owner request, 2026-12-11; retargeted from 0.3.0 to 0.5.0 on 2026-12-23 after 0.4.0 (2026-12-16) and 0.5.0 (2026-12-22) shipped). 0.3.0 was released 2026-12-08. It replaces `sqlx` with the framework's own driver layer and renames the database API (`AnyConnection` → `Connection`, and so on; `REG/laravel-rust-0.3.0/docs/upgrade.md`). tenantkit 0.2 requires `>=0.5, <0.6`. The 0.4 and 0.5 breaking changes do not touch tenantkit's API surface. 0.5 retries a query once after a lost connection, writes included (`laravel-rust-database-0.5.0/src/db/query.rs:1131-1140`); M2-01 documents what that means for tenantkit, and M2-03 fences old handles after `forget`. tenantkit 0.1.x stays the line for laravel-rust 0.2. The two framework versions cannot share one codebase without a fork of the database layer, so 0.2 support is not kept. ADR-0001 is amended by the orchestrator. |
| D2 | The port changes nothing visible to users except the framework version and the migration signature (`&mut Transaction<'_>`). **No boot check, target refusal or scrubbing rule may become weaker.** Where 0.3 no longer exposes something a check needs (for example the database name of a typed `PostgresOptions`), the check refuses the configuration with a named error. It never assumes the safe case. |
| D3 | Untrusted resolvers (`Path`, `Header`) only run behind an `Authorizer`. Without one, `ResolverChain::try_new` keeps rejecting them, and in production boot refuses (SEC-09, INV-3). The authorizer runs **before** `tenancy::run`. A denial is 403, or 401 when the request is unauthenticated, and no tenant scope is entered. |
| D4 | There is **one** status gate function, used by the identification middleware, the tenant commands and a new checked entry point for jobs and scheduled tasks (`tenancy::run_active`, the name is final in M2-06). Automatic tenant binding of queued jobs stays in M4 (ADR-0007). M2 makes SEC-10 hold for any job or task that enters its tenant through the checked entry point, and the docs say that `tenancy::run` does not check status (M1 R5 stays). |
| D5 | Central admin reads a suspended tenant explicitly through the repository inside `tenancy::central` (SEC-10, last line). No route or middleware enters a suspended tenant's scope. |
| D6 | Delete is two-phase: the status becomes `deleted` first (404 from then on), and the database is dropped only with `allow_destructive` and a `DeleteConfirmation` built from the exact tenant id (`--confirm=<id>` in the command). A deleted id is never reused (the `tenants` row stays as a tombstone). |
| D7 | Provisioning is a state machine stored in the `tenants` row: `pending → provisioning(step) → ready | failed`. Each step (create database, create user, migrate, seed hook, mark ready) is idempotent and checks the state it needs before it acts. A retry starts at the recorded step. An existing database counts as "ours" only when a marker written by tenantkit inside it matches the tenant row's provisioning token. Otherwise `create` refuses it as an orphan (the carried M1-07 item). |
| D8 | Events go through the framework's event system (`laravel-rust-events` 0.3; the planner cites `file:line`). They are dispatched after the central write commits, and a listener error never rolls back a lifecycle change. The minimum set: `TenantCreated`, `TenantProvisioned`, `TenantProvisioningFailed`, `TenantSuspended`, `TenantActivated`, `TenantDeleted`, `DomainAdded`, `DomainRemoved`. |
| D9 | Per-tenant database users are optional (`per_tenant_users = false` by default). **Open for the owner (Q1):** where a tenant's password comes from. The planner's default proposal: derive it as HMAC-SHA256(app key, tenant id ‖ credential generation), so no secret is stored and a rotation bumps the generation. |
| D10 | MySQL and MariaDB: the database is `tenant_<id>` with `utf8mb4` and the template's collation. The migration lock is `GET_LOCK('tenantkit:<id>', timeout)` on the admin connection, held for the whole run and released in a `Drop`-safe way. MariaDB is a separate driver value only where the framework makes it one (`ConnectionConfig::mariadb`). |
| D11 | The lookup cache lives in the **central** cache store, keys are `tenantkit:lookup:v1:<kind>:<value>`, there is a TTL, and every repository write that changes a tenant or a domain replaces a random token **after** its commit, which drops every entry (reworded in M2-08: deleting keys alone lets a slow reader write an old row back). A write that removes access also holds readers off the cache first. The cache is off by default and takes only Redis (memory in `local` and `testing`). A cache error falls back to the repository. It never falls back to "not found" or to central. |

## 2. Steps

| Step | Brief | Executor | Reviewer | Security-critical | Depends on |
|---|---|---|---|---|---|
| M2-01 | [Port to laravel-rust 0.5](M2-01-laravel-rust-0-3.md) | Sonnet high | **Opus** | yes (registry targets, boot checks, scrubbing) | — |
| M2-02 | [Testbed on laravel-rust 0.5](M2-02-testbed-0-3.md) | Sonnet medium | Sonnet high | no | M2-01 |
| M2-03 | [Registry generation and fingerprint hardening](M2-03-registry-hardening.md) | Sonnet high | **Opus** | yes (connection registry, SEC-11) | M2-01 |
| M2-04 | [Provisioning state machine, orphan refusal, events](M2-04-provisioning-state-machine.md) | Sonnet high | **Opus** | yes (a reused orphan serves stale data to a new tenant) | M2-01 |
| M2-05 | [MySQL and MariaDB provisioners, per-tenant users](M2-05-mysql-mariadb.md) | Sonnet high | **Opus** | yes (credentials, registry targets) | M2-03, M2-04 |
| M2-06 | [Suspend, activate, delete, the status gate](M2-06-lifecycle-status-gate.md) | Sonnet high | **Opus** | yes (SEC-10) | M2-04 |
| M2-07 | [Path and Header resolvers, Authorizer, priorities](M2-07-untrusted-resolvers-authorizer.md) | Sonnet high | **Opus** | yes (SEC-09) | M2-01 |
| M2-08 | [`tenant_only`/`central_only`, lookup cache](M2-08-route-middleware-lookup-cache.md) | Sonnet high | **Opus** | yes (resolvers) | M2-04, M2-07 |
| M2-09 | [Custom domains: `domain_gate` and `trust_hosts`](M2-09-domain-gate.md) | Sonnet high | **Opus** | yes (host validation) | M2-08 |
| M2-10 | [Testbed M2: engines matrix, SEC-09, SEC-10, failure injection](M2-10-testbed-m2.md) | Sonnet medium | Sonnet high | no | M2-02 … M2-09 (without M2-05) |
| M2-10b | [Testbed M2 on MySQL and MariaDB, credential rotation](M2-10b-testbed-mysql-mariadb.md) | Sonnet medium | Sonnet high | no | M2-05, M2-10 |
| M2-11 | [Docs, changelog, skill, v0.2.0 readiness](M2-11-docs-release-readiness.md) | Sonnet medium | Sonnet high | no | M2-10 |

M2-03, M2-04 and M2-07 can each run in parallel in their own worktree once M2-01 is committed (private `CARGO_TARGET_DIR` for each). They touch different modules. M2-04 and M2-06 both edit `provision/` and the repository, so they run one after the other.

## 3. SEC and exit mapping

| Scenario | Steps | Where it is proven |
|---|---|---|
| SEC-09 | M2-07, M2-08, M2-09 | package: `tests/untrusted_identification.rs`; testbed: M2-10 |
| SEC-10 | M2-06 | package: `tests/lifecycle.rs`; testbed: HTTP, job, scheduled task and command (M2-10) |
| SEC-11 (re-run with real per-tenant credentials) | M2-03, M2-05 | package: `tests/registry.rs`; testbed: credential rotation (M2-10b) |
| INV-3 (unsafe config stops boot) | M2-01, M2-07, M2-09 | `boot/tests.rs` |
| Failure injection (exit) | M2-04, M2-05 | package: `tests/provisioning.rs`; testbed: M2-10 |

## 4. Open questions for the owner

- **Q1 (D9):** where per-tenant database passwords come from: derived from the app key (proposed), stored encrypted in `tenants.data`, or supplied by the app through a trait. New input: 0.5 has a framework `PasswordProvider` hook (`laravel-rust-core-0.5.0/src/config/database.rs`, `PasswordRequest` near line 520), which the planner of M2-05 must evaluate first.
- **Q2:** whether to publish a tenantkit 0.1.x note saying that 0.1 is for laravel-rust 0.2 only, or to let the 0.2.0 changelog say it.
- **Q3 (carried):** a hard connection cap with a wait queue (the M1-07 review said "consider"). The default proposal is to keep the soft cap in M2, add a metric and a warning, and decide in M6 with the soak test.
