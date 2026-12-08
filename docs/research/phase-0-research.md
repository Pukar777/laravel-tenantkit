# Phase 0 Research: Multi-Tenancy for Laravel Rust

Date: 2026-12-08
Status: Draft. Based on documentation only. No code has been compiled or run yet (no Rust toolchain on the dev machine).

This report covers the research and feasibility work for [PROJECT.md](../../PROJECT.md) §12, Phase 0. The decisions it leads to are in [docs/adr/](../adr/).

---

## 1. Summary

1. **Laravel Rust exists and is very young.** The crate is `laravel-rust`, imported as `laravel::`. It is MIT-licensed, lives at `github.com/laravel/rust-framework`, and is at 0.2.0 (released 2026-12-04). The first release was 0.1.0 on 2026-11-29, and the public beta was announced on 2026-12-01. The docs say it is built on Axum, Tokio and SQLx. Before 1.0, APIs can break.
2. **The framework provides most of what a tenancy package needs:** task-local `context` that follows jobs into the queue, `db::using_connection`, runtime `DatabaseManager::add_connection` and `remove_connection`, `ServiceProvider`, custom cache, session and queue drivers, `route.domain("{account}.example.com")`, and model `creating` hooks.
3. **Four important framework pieces are missing:** no global query scopes or read hooks, no API for running migrations against a named connection from code, no global job middleware, and no cache, Redis or disk prefix that can change per request. These gaps decide how each strategy has to be built (§4).
4. **The space is already crowded.** Nine community tenancy crates appeared within about a week of launch (§5). None is official, all are 0.x, and most are labelled "prototype" or "beta". We are not first, so a new package has to be clearly better on specific points (§6).
5. **Recommendation:** build it, but compete on correctness rather than feature count. That means fail-closed by default, a single API over every strategy, cleanup that cannot be skipped because tenant state is scoped to futures, PostgreSQL RLS as the real enforcement for shared databases, and a published security conformance suite covering the 12 scenarios in PROJECT.md §11.

---

## 2. Laravel Rust: facts relevant to tenancy

Source: laravel.com/rust/docs (0.x). Quotes are from the docs. Items marked *unverified* came from partial or summarized page reads and need a spike to confirm.

### 2.1 Packaging and extension points
- A package is a library crate that depends on `laravel-rust` with default features turned off. The app registers it with `Application::configure().with_providers(|p| p.add(MyProvider))`.
- The `laravel::foundation::ServiceProvider` trait has `config(&self, &mut Config, &Env)`, `register(&self, &mut Registrar)`, and `async fn boot(&self, &Container) -> Result<()>`. Returning `Err` from `boot` stops startup, which is how we refuse unsafe configuration.
- Builders on the `Registrar`: `routing()`, `middleware()`, `events()`, `commands()`, `schedule()`, `ticks()`, `migrations()`, `sessions()`, `cache()`, `queue()`, `errors()`, `logging()`.
- Packages **cannot register auth guards**. Only the app can, through `with_auth`.
- Typed config uses `#[derive(Section)]` with `#[env("X", default = ..)]` and `config.discover(env!("CARGO_CRATE_NAME"), env)`. Config is loaded once at startup, so there is no per-request config.
- Spatie publishes `spatie-laravel-package-tools` for Rust, a helper for building packages. It is optional.

### 2.2 Context (the most important primitive)
- "Every request and console command runs in its own context: a Tokio task-local value." Values are written with `laravel::context::add(key, v)` and read with `get`, `has` and `forget`. Hidden values use `add_hidden`, which keeps them out of logs.
- Values are removed automatically when the request ends.
- **Queued jobs start with the dispatcher's context values.** The docs use "the active tenant" as their example.
- `laravel::task::spawn` carries the context. `tokio::spawn` **does not**, and framework helpers panic there.
- Conclusion: this is the safe, non-global store that PROJECT.md §6 asks for, and the framework already handles it.

### 2.3 Database
- SQLx underneath, re-exported as `laravel::db::sqlx`. Drivers are PostgreSQL, MySQL/MariaDB and SQLite, each behind a Cargo feature.
- Named connections: `database.add_connection("x", ConnectionConfig::new(url))` and `db::connection("x")?`.
- **Connections can be added at runtime:** `DatabaseManager::add_connection` (the pool opens lazily), `remove_connection` (closes the pool after active queries finish), and `connect(cfg)` for a one-off pool. The docs warn: "keep the number of named connections bounded."
- **`db::using_connection("tenant_42", async { .. })`** changes the default connection for every query inside the future, including the query builder and models. The docs call this out for "each tenant in its own database". `task::spawn` inherits the override. Raw Tokio tasks do not.
- Postgres schemas: there is no schema option. The only hook is `ConnectionConfig::postgres(..).initialize("SET search_path TO ..")`, which runs on each new pooled connection.
- Transactions: `db::transaction`, savepoints, and `db::after_commit`. Queue dispatch and events wait for commit.
- `db::listen` is diagnostics only. It cannot rewrite queries.

### 2.4 Models
- `#[model(table, connection, route_key)]`.
- "Scopes" are plain functions that return a `Condition` and are applied explicitly. **There are no global scopes, no default scopes, and no read hooks.**
- *Unverified:* write hooks via `#[model(hooks)]` and `impl Hooks` with `creating(&mut Draft<Self>)`, `updating` and `deleting`. A `creating` hook can set a column, which is how `tenant_id` would be assigned automatically. Hooks **do not run** for `insert`, `upsert`, `update_values`, or query-level `update!` and `delete`.
- Model events `Created<M>`, `Updated<M>` and `Deleted<M>` (*unverified*).

### 2.5 Migrations
- Migrations are Rust files compiled in with `laravel::db::migrations!(fn migrations = "database/migrations")`. They run forward only, with no down migrations.
- They run through the CLI: `laravel migrate --database <name>`. **No documented Rust API runs migrations against an arbitrary connection.** Running per-tenant migrations needs a spike (ADR-0005).
- `migrate` does not take a distributed lock.

### 2.6 Routing and middleware
- `#[middleware] async fn f(request: Request, next: Next) -> Result<Response>`. It can be added globally, to the `web` or `api` group, to a route group, or to a single route. Packages add it through `app.middleware().web(..)`.
- Global middleware runs before routing and before the session starts.
- Domain routing: `route.domain("{account}.example.com").group(..)`. Domain parameters come first in `Params`.
- `trust_hosts`: in production only the `APP_URL` host and its subdomains are accepted. **Custom tenant domains get a 400 unless they are trusted**, so the package has to handle this.

### 2.7 Cache, Redis, storage, sessions, queues, events
| Area | What the framework provides | Gap for tenancy |
|---|---|---|
| Cache | `CACHE_PREFIX` set once per app. Named stores. Custom drivers via the `cache::Store` trait and `app.cache().extend(..)`. | No per-request prefix. Fix: a wrapping store driver that reads the tenant from context. `flush` ignores the prefix. |
| Redis | Named connections. `redis::manager().add_connection/remove_connection` at runtime. | **No key prefixing at all**, and queue keys are not prefixed. Fix: a prefix helper or a per-tenant DB index or server. |
| Storage | Disks configured at startup. `storage::build(LocalDisk::new(..))` builds a disk at runtime, but without URLs or HTTP mounts. The path API rejects `..` and leading `/`. | No per-request disk root. Fix: a tenant disk helper, plus tenant-aware URL generation. |
| Sessions | Drivers: database, redis, file, cookie. Custom drivers via the `SessionStore` trait. Cookie name and domain come from env at startup. | No per-tenant cookie config. Fix: bind each session to its tenant and empty it on mismatch, or use a wrapping store. |
| Queues | Context propagates to jobs. Per-job `middleware()`. Custom `Driver` trait (`push`, `reserve`, `clear`). | **No global job middleware**, so DB scope and tenant status checks need per-job opt-in or another approach (ADR-0006). |
| Events | `#[derive(Event)]`, `#[listener]`, queued listeners, `event::fake()`. | No gap. Use for `TenantCreated` and similar lifecycle events. |
| Console | `#[command("tenants:migrate")]`, and packages can register commands. | No gap. |
| Testing | `#[laravel::test]`, `refresh_database()` (a numbered DB copy per test, inside a transaction), `assert_database_*().connection("x")`. | No helper for refreshing several connections, so multi-DB tests need our own fixtures. |

---

## 3. Reference designs (Laravel PHP)

### stancl/tenancy (archtechx/tenancy), v3 stable, v4 docs public
- **Core:** a `Tenant` model (custom columns plus a JSON `data` column), `Domain` models, and `tenancy()->initialize($t)`, `end()` and `$tenant->run(fn)`.
- **Event-driven lifecycle:** `TenancyInitialized` fires `BootstrapTenancy`, which runs the **bootstrappers**. Each bootstrapper has `bootstrap($tenant)` and `revert()`. Built-in bootstrappers cover the database, cache (tags in v3, prefix in v4), filesystem (path suffix), queue (tenant id in the payload) and Redis (prefix).
- **Provisioning:** `TenantCreated` triggers a `JobPipeline` of `CreateDatabase`, `MigrateDatabase` and `SeedDatabase`, which can be queued.
- **Identification middleware:** by domain, subdomain, domain-or-subdomain, path, or request data (header or query). There are also `PreventAccessFromCentralDomains`, a resolver cache with invalidation on save, and central domains.
- **Single database:** the `BelongsToTenant` global scope. Its documented gaps are that raw queries are not scoped, `unique` and `exists` validation rules are not scoped, and secondary models need `BelongsToPrimaryModel`.
- **Database managers** for MySQL, PostgreSQL (database or schema), SQLite and SQL Server. They support permission-controlled per-tenant DB users and template connections.
- v4 adds: early identification, **experimental PostgreSQL RLS**, parallel migrations, pending tenants, and prefix-based cache.

### Spatie laravel-multitenancy v4
- A minimal design. A `TenantFinder` resolves the tenant and a configurable list of `SwitchTenantTask`s runs when the tenant changes. It does nothing implicitly.

### What to take and what to drop
- **Take:** bootstrappers as the extension unit, an event-driven provisioning pipeline, the identification middleware set, central domains, a resolver cache, pending tenants, and `tenants:*` commands.
- **Drop:** stancl's mutable `bootstrap()`/`revert()` model. In async Rust, a revert that never runs because of a panic or early return is exactly the leak PROJECT.md §6 forbids. Instead, each bootstrapper should **wrap the future**, so cleanup comes from scope exit (ADR-0003).
- **Learn from:** stancl's single-database pitfalls (raw queries, validation rules, secondary models). Laravel Rust has **no global scopes**, so ORM-level automatic scoping is impossible today (ADR-0004).

---

## 4. Feasibility per strategy

| Strategy | Feasible now? | How | Risk |
|---|---|---|---|
| Database per tenant | **Yes** | `DatabaseManager::add_connection` plus `db::using_connection` inside a scoped future, with a bounded LRU of open pools. | Pool exhaustion with many tenants. Per-tenant migrations need a spike. |
| Schema per tenant (Postgres) | **Yes, with a pool per schema** | A per-tenant `ConnectionConfig` with `.initialize("SET search_path TO \"t_x\", public")`, using the same mechanism as database per tenant. | Many pools. A shared pool with per-checkout `SET search_path` needs pool hooks, which the framework doesn't document. |
| Shared database, PostgreSQL | **Yes, enforced by RLS** | Policies on `current_setting('app.tenant_id')`, `FORCE ROW LEVEL SECURITY`, a non-owner app role, and the setting set transaction-local. | Getting the setting onto every pooled checkout needs a spike: SQLx has `before_acquire`/`after_release`, but the framework may not expose them. |
| Shared database, MySQL/SQLite | **Partial** | A `creating` hook sets `tenant_id`, typed `scoped()` conditions, and an optional SQL guard, all at the application level. | **No database-level enforcement.** Raw queries and bulk `update!`/`delete` bypass hooks. Must be documented as a weaker tier. |

---

## 5. Existing Laravel Rust tenancy crates (as of 2026-12-08)

All are community projects, MIT unless noted, and released 2026-12-02 or later. Download counts are not shown on docs.rs.

| Crate | Ver | Strategies | Fail-closed? | Notes |
|---|---|---|---|---|
| `laravel-tenants` (mateffy) | 0.3.0 | DB, PG schema | **Yes** ("never fall back") | Task-local scope. Provisioning state machine. Claims 100% line coverage on 4 engines. Calls itself a "prototype". No shared-DB mode. |
| `laravel-rust-tenancy` (jonobuilds) | 0.2.0-beta.8 | DB, single-DB (experimental) | **Yes** | Broadest ops: per-tenant DB roles, backup and restore, scheduled deletion, maintenance mode, rolling migrations. Pinned to `=0.2.0`. |
| `tenancy-laravel-rust` (sitefinitysteve) | 0.14.0 | DB, PG schema, **PG RLS** | Opt-in (`TENANCY_STRICT`) | Widest set of isolation modes. Daily CI against the oldest and newest laravel-rust 0.2. |
| `laravel-tenancy-rust` (reynotech) | 0.2.0 | DB, schema, PG RLS | Partial | Per-tenant mail and config, resource sync. Built on Spatie package tools. 53% doc coverage. |
| `laravel-tenanted` (cole-robertson) | 0.5.0 | SQLite file per tenant, PG schema, DB | **Yes** (refuses production boot without an authorizer) | Opinionated, after Basecamp's activerecord-tenanted. Rejects RLS and `tenant_id` columns by design. Fast churn. |
| `laravel-tenantry` (redhaven-rs) | 0.1.2 | Shared tenant_id with a **SQL-parsing guard**, plus DB | Mixed | The guard reads SQL text, not bound values. A request with no tenant falls through to central. |
| `laravel-rust-multitenancy` (yousefkadah) | 0.1.0 | DB, PG schema, manual single-DB | Not stated | Targets laravel-rust 0.1.4, which is outdated. Mentions a sibling Go package. |
| `laravel-tenancy-kit` | 0.1.1 | DB, manual single-DB | Not stated | Cache, storage and sessions are not isolated. 19 tests. |
| `rupirate-tenancy` | 0.4.0 | DB | **No** (fail-open by default) | `run_as` leaves the tenant set after returning. |

**Problems in the ecosystem:**
- Six crates export the library name `tenancy`, which collides.
- Fail-open defaults are common.
- Every crate needs per-job opt-in for queues.
- None has automatic Redis prefixing, cleanup of shared-store keys on tenant deletion, isolation for external search engines, or independent security verification.
- Shared-database enforcement on MySQL and SQLite is manual everywhere.

---

## 6. Where a new package can win

The user's goal is a fully featured, maintained package that covers every tenancy strategy behind a simple, easy-to-integrate API. Given §5, the defensible points are:

1. **One API across all four strategies.** `tenancy::run`, the `Tenant` extractor and the bootstrappers behave the same whichever isolation mode is configured. A per-tenant strategy override (for example, enterprise tenants on a dedicated DB, the rest on shared RLS) is something no existing crate offers as a first-class feature.
2. **Fail-closed by construction.** There is no "fall back to central" path. Central access is explicit (`tenancy::central(..)`), and unsafe configs are refused at `boot`.
3. **Cleanup that cannot be skipped.** Every bootstrapper wraps the future and nothing is mutated and reverted, so panics and early returns cannot leak tenant state.
4. **A published security conformance suite.** All 12 scenarios from PROJECT.md §11 run in CI on PostgreSQL, MySQL, MariaDB and SQLite, plus concurrency stress tests. The suite is also a reusable test kit for apps.
5. **Honest security tiers.** The docs state which strategy gives database-enforced isolation (DB-per-tenant, schema, RLS) and which gives application-level isolation only (shared DB on MySQL or SQLite).
6. **Maintenance discipline.** A version range of `>=0.2,<0.3`, CI against both ends of that range, a unique crate and lib name, and a changelog.
7. **A spec that ports to Laravel Go.** The concepts and conformance scenarios are written in a language-neutral form (ADR-0008).

**Alternative to consider:** contribute to one of the stronger existing crates (`laravel-tenants` or `laravel-rust-tenancy`) instead of starting a tenth. This is the user's decision.

---

## 7. Open questions that need spikes (Rust 1.99+ toolchain required)

1. **Pool hooks:** can a package set `before_acquire`/`after_release` on Laravel Rust pools (for RLS and a shared search_path)? If not, the fallback is to wrap tenant work in `db::transaction` and use `set_config(.., true)`.
2. **Programmatic migrations:** can `migrations()` output be run against a runtime connection from Rust, or must we start `laravel migrate --database tenant_x` as a subprocess?
3. **`using_connection` and queues:** is the connection override carried into jobs the way context values are? We expect not, so a job wrapper is needed.
4. **Hooks:** confirm the `#[model(hooks)]` and `creating` API (the read was partial), and that it fires for `create!`.
5. **Custom cache store wrapping:** can a store driver resolve the inner store and read `laravel::context` on each call?
6. **`trust_hosts`:** can a package add custom tenant domains at runtime, or must it use a wildcard plus its own host validation?
7. **Pool limits:** measure the memory and file descriptors used by N lazy SQLx pools, to size the LRU defaults.

---

## Sources

- [Laravel Rust site](https://laravel.com/rust), [docs](https://laravel.com/rust/docs), [launch blog](https://laravel.com/blog/introducing-laravel-for-rust), [Laravel News](https://laravel-news.com/laravel-rust), [SiliconANGLE](https://siliconangle.com/2026/12/01/laravel-launches-rust-framework-in-beta-and-opens-laravel-cloud-to-rails-django-and-go/)
- Docs pages read (0.x): packages, container, database, middleware, configuration, queues, context, models, cache, filesystem, redis, session, routing, events, tasks, migrations, testing, lifecycle, console (`https://laravel.com/rust/docs/0.x/<page>.md`)
- [laravel-rust on docs.rs](https://docs.rs/crate/laravel-rust/latest), [Spatie package tools for Rust](https://spatie.be/docs/laravel-package-tools-rust/v1/installation-and-setup)
- [stancl/tenancy v3 docs](https://tenancyforlaravel.com/docs/v3/introduction), [v4 docs](https://v4.tenancyforlaravel.com/), [archtechx/tenancy](https://github.com/archtechx/tenancy), [Spatie laravel-multitenancy](https://spatie.be/docs/laravel-multitenancy/v4/introduction)
- Community crates: [laravel-tenants](https://github.com/mateffy/laravel-rust-tenants), [laravel-tenanted](https://github.com/cole-robertson/laravel-tenanted), [laravel-rust-tenancy](https://docs.rs/laravel-rust-tenancy/latest/laravel_rust_tenancy/), [laravel-rust-multitenancy](https://docs.rs/laravel-rust-multitenancy/latest/tenancy/), [tenancy-laravel-rust](https://docs.rs/tenancy-laravel-rust/latest/tenancy/), [laravel-tenancy-rust](https://docs.rs/laravel-tenancy-rust/latest/tenancy/), [laravel-tenancy-kit](https://docs.rs/laravel-tenancy-kit/latest/tenancy/), [laravel-tenantry](https://docs.rs/laravel-tenantry/latest/laravel_tenantry/), [rupirate-tenancy](https://docs.rs/rupirate-tenancy/latest/rupirate_tenancy/)
- Non-Laravel Rust prior art: [tenaxum](https://docs.rs/tenaxum) (Axum + SQLx + RLS), [rustango tenancy](https://docs.rs/crate/rustango/latest), [axum-tenancy](https://docs.rs/crate/axum-tenancy/latest)
- RLS pitfalls: [Bytebase: RLS footguns](https://www.bytebase.com/blog/postgres-row-level-security-footguns/), [AWS RLS guidance](https://docs.aws.amazon.com/prescriptive-guidance/latest/saas-multitenant-managed-postgresql/rls.html), [two traps that disable RLS](https://dev.to/wenceslaudev/postgres-rls-multi-tenancy-two-traps-that-silently-disable-your-policies-5gn8)
- Tokio task-locals across spawn: [tokio discussion #6404](https://github.com/tokio-rs/tokio/discussions/6404)
