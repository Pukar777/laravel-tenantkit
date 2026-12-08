# M1-00: Plan milestone M1 (v0.1: core plus database-per-tenant on PostgreSQL and SQLite)

Role: **Planner**, Sonnet high. Output: `docs/plan/tasks/M1-plan.md` plus one brief per step (`docs/plan/tasks/M1-01-*.md` … `M1-08-*.md`). **Write plans only. No code.**

## Read first
- `PROJECT.md`, `docs/plan/development-plan.md` §3 (M1) and §4, `docs/plan/testbed-plan.md`
- **All accepted ADRs** in `docs/adr/` (0001–0009). They are binding.
- `docs/research/spike-results.md`. It has verified framework APIs with file:line references. Reuse them and don't re-research them.
- `docs/spec/security-scenarios.md` (SEC-04, SEC-05 and SEC-11 must pass in M1)
- `docs/process/agent-workflow.md`, the brief format the executors will receive
- Framework source: `~/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/laravel-rust-*-0.2.0/`. Docs: `https://laravel.com/rust/docs/0.x/<page>.md` (packages, container, database, middleware, configuration, context, console, migrations, testing). **Every framework API named in your plan must be verified in the source, with file:line.**

## Orchestrator decisions (binding; flag any you believe are wrong, but don't silently change them)
1. **Crate:** `tenantkit` (lib name `tenantkit`). Workspace at `/home/pukar777/projects/laravel-tenancy` (M0-01 skeleton). Features: `postgres`, `mysql`, `sqlite`, `redis`, `s3`. M1 implements Postgres and SQLite. MySQL and MariaDB provisioning is M2. The code compiles with any feature set.
2. **Public API (ADR-0002):**
   - `tenancy::run(tenant, fut)`, `tenancy::central(fut)`, `tenancy::current() -> Result<Arc<Tenant>, TenancyError::NoTenant>`, `tenancy::spawn(fut)`.
   - The current tenant is a `tokio::task_local!` owned by tenantkit.
   - `laravel::context::add_hidden(TenantRef)` is only the job carrier, behind a drop guard.
   - **No `initialize`/`end`.**
   - Pick the module path (for example `tenantkit::tenancy::run`, or root re-exports) and keep it consistent.
3. **Identifiers:**
   - `TenantId` is a validated newtype matching `^[a-z][a-z0-9_]{2,39}$`, because it is interpolated into database names and file paths. Parse, don't validate.
   - Hosts are mapped to tenants **only** through the `domains` table. Subdomains resolve by looking up `<sub>.<central_domain>` there, so the subdomain text never becomes the id directly.
4. **Statuses:** `pending | provisioning | ready | suspended | failed | deleted`, defined now. M1 only needs `pending → provisioning → ready | failed` and treats any non-`ready` tenant as inaccessible (503). Full lifecycle and suspend/activate are M2.
5. **Central schema (package migrations, registered via `app.migrations().add(..)`):**
   - `tenants`: id PK, status, strategy, `data` JSON, timestamps
   - `domains`: domain unique and lowercase, tenant_id FK, timestamps
6. **Strategy in M1:** database-per-tenant only.
   - Postgres: database `tenant_<id>` created from the template connection's server.
   - SQLite: file `storage/tenants/<id>.sqlite`.
   - Connection name `tenant:<id>`.
7. **Connection registry (ADR-0005):**
   - Per-tenant `max_connections = 2` and `idle_timeout = 60s`.
   - The LRU cap is computed from a connection budget (formula in ADR-0005) and is overridable.
   - Each entry holds a fingerprint of the target (database or file plus credentials hash). A mismatch removes and re-adds the pool (SEC-11).
   - Only pools with no in-flight work are evicted.
8. **Tenant migrations (ADR-0005):**
   - A `laravel::db::migrations!` set the app passes to the tenantkit provider builder, never to `with_migrations`.
   - Run with `Migrator` through a direct `laravel-rust-database` dependency in the `>=0.2, <0.3` range.
   - Each run holds a per-tenant lock: a Postgres advisory lock, or a file lock for SQLite.
9. **Identification (ADR-0006, M1 subset):**
   - `Subdomain` and `Domain` resolvers, a chain with priority order and conflict detection (400), and identification middleware that wraps `next.run(request)` in `tenancy::run`.
   - Central hosts never resolve a tenant.
   - **No** header or path resolvers, no authorizer, no `domain_gate`, no lookup cache in M1 (all M2).
10. **Bootstrappers (ADR-0003):** the trait, plus `Database` (`using_connection`) and `ContextCarrier` (drop-guarded `add_hidden`). Prove the panic behaviour with tests.
11. **Provider and boot checks:**
    - `TenancyServiceProvider` with a typed config section (`#[derive(Section)]`, env prefix `TENANCY_`).
    - Boot fails, with a named error, when `DB_QUEUE_CONNECTION`, `DB_CACHE_CONNECTION` or the session connection is not explicitly the central connection, when the central connection is missing, or when a tenant migration set is registered on the app.
12. **Commands:** `tenants:create <id> --domain <host>` (provision and migrate), `tenants:list`, `tenants:migrate [--tenant <id>]`.
13. **Errors:** a `thiserror` `TenancyError` that maps to HTTP statuses using the framework's status mechanism (verify how). Never leak internals in responses.
14. **Testing split:**
    - Package unit tests have no Docker (ids, resolver chain, LRU, task-local semantics).
    - Package integration tests use SQLite only, with no Docker, through the framework's package-testing helpers (`for_testing`, `#[laravel::test(app = ..)]`).
    - Postgres, concurrency and SEC tests live in the testbed.
15. **Testbed (M1-07):**
    - The minimal TaskBoard: tenant-DB `projects` and `tasks`, routes on tenant domains, and a `testbed-debug` feature adding the `X-Debug-Tenant` header.
    - Depends on tenantkit by path (`PKG_SOURCE=path`).
    - Tests SEC-04 (≥50 tenants × ≥1,000 concurrent requests, zero mismatches), SEC-05 (panic, early error, timeout, client disconnect) and SEC-11 (eviction and re-provisioning).
    - Cells `db-pg` and `db-sqlite` stay green.
16. **No new third-party dependencies** without a one-line justification in the plan. Prefer what laravel-rust already pulls in (check `Cargo.lock`, for example `tokio`, `thiserror`, `serde`, an LRU if one is already present). Run `cargo deny` against any new license.

## Steps to plan (refine order and boundaries if needed, and justify the changes)
| Step | Scope | Executor | Reviewer |
|---|---|---|---|
| M1-01 | Core types: `TenantId`, `TenantStatus`, `Strategy`, `Tenant`, `TenantRef`, `TenancyError`, config section | Sonnet high (the id feeds DB names) | Sonnet high |
| M1-02 | Context: task-local, `run`, `central`, `current`, `spawn`, `Bootstrapper` trait, `ContextCarrier` | **Sonnet high** | **Opus** |
| M1-03 | Central migrations and `TenantRepository` (trait plus DB impl), domains lookup | Sonnet medium | Sonnet high |
| M1-04 | Connection registry, `Database` bootstrapper, provisioners (pg, sqlite), tenant migrator with lock | **Sonnet high** | **Opus** |
| M1-05 | Resolvers (subdomain, domain), chain, identification middleware | **Sonnet high** | **Opus** |
| M1-06 | `TenancyServiceProvider`, boot checks, commands | Sonnet medium | Sonnet high |
| M1-07 | Testbed TaskBoard, SEC-04/05/11, cells | Sonnet medium | Sonnet high |
| M1-08 | Rustdoc pass, quickstart guide, CHANGELOG, v0.1.0 readiness (no publish) | Sonnet medium | Sonnet high |

## What `M1-plan.md` must contain
1. The module layout (`crates/tenantkit/src/...`) and the **complete public API surface with Rust signatures**, so every step's executor uses the same names.
2. A data model table (central tables, columns, indexes) and a naming scheme for connections, databases and files.
3. Framework APIs used, each with file:line. Mark any you couldn't verify as an open question. **Do not invent.**
4. A dependency list with justification.
5. The step order, dependencies between steps, and which steps can run in parallel (separate repos only; one package executor at a time).
6. A risk list for M1 and open questions for the orchestrator.

## What each step brief must contain (same format as `M0-01`)
Goal, context to read, files in scope, exact signatures to implement, **tests to write first** (names and what each asserts, including the failure and panic cases), acceptance commands (`make check`, `make test`, and for M1-07 `make test-all`), out-of-scope items, and the report format.

## Report back
A short summary: the files written, any orchestrator decisions you disagree with and why, the open questions, and any framework API you could not verify.
