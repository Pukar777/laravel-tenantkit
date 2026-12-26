---
name: tenantkit
description: Adds and maintains database-per-tenant multi-tenancy with tenantkit in a Laravel for Rust application, covering tenant identification by host, header or path, tenant-scoped code, tenant provisioning and migrations, boot errors, and tests that involve tenants. Use when adding multi-tenancy, writing code that reads or writes tenant data, running tenants:* commands, fixing a tenantkit boot error, or testing with tenants.
---

# tenantkit

Database-per-tenant tenancy for Laravel for Rust 0.5. tenantkit 0.2 isolates database access only; cache, queues, files and sessions are not isolated. Never guess its API or the framework's.

## 1. Read the installed docs first

First add `laravel-tenantkit` to `Cargo.toml` (setup step 1; the crate is imported as `tenantkit`): the script finds the docs through `cargo metadata`, so it fails until the dependency is there. Then run `.agents/skills/tenantkit/scripts/docs-path.sh`. It prints the docs directory of the installed tenantkit. Open `<docs>/documentation.md`, then `quickstart.md` (setup), `configuration.md` (settings, boot errors), `limits-and-operations.md` (what is not isolated, proxies, provisioning) and, for an app that used 0.1, `upgrade.md`. For framework APIs use the `writing-laravel-rust-apps` skill.

## 2. Setup checklist

Follow `quickstart.md` steps 1 to 5 and step 7. The list below has the same content.

1. `Cargo.toml`: `laravel-rust = { version = "0.5", features = ["database-sqlite"] }` and `laravel-tenantkit = { version = "0.2", features = ["sqlite"] }`. There are no default features: name the driver on both crates (`database-postgres` and `postgres` for PostgreSQL). For an unpublished copy, write `path = "<dir>"` in place of `version = "0.2"` and keep the features. `<dir>` is the directory that holds tenantkit's own `Cargo.toml` (`crates/tenantkit` in a checkout of the repository, `laravel-tenantkit-0.2.0` in an unpacked `.crate`), relative to your `Cargo.toml`.
2. Put tenant migrations in their own directory, `database/tenant_migrations/`, never in `database/migrations/`. Compile them with `laravel::db::migrations!(pub fn tenant_migrations = "database/tenant_migrations");` and add `println!("cargo::rerun-if-changed=database/tenant_migrations");` to `build.rs`.
3. Register the provider. Tenant migrations go to `TenancyServiceProvider::new(tenant_migrations())` and **never** to `with_migrations`; central migrations go to `with_migrations`.
4. The central connection is the app's existing one. `DB_CONNECTION` must name it. Queue, cache and sessions that use the `database` driver must name it too (`DB_QUEUE_CONNECTION`, `DB_CACHE_CONNECTION`, `SESSION_CONNECTION`); boot checks these. Boot does not check failed jobs, job batches, feature flags or workflows: on the `database` driver pin them yourself (`DB_QUEUE_FAILED_CONNECTION`, `queue.batches.connection` (no variable; the code is in `limits-and-operations.md`), `DB_FEATURE_CONNECTION`, `DB_WORKFLOW_CONNECTION`). Set every one of these variables to the central connection's name (`sqlite` in step 5). The skeleton `.env` uses the `database` session and cache drivers and leaves `SESSION_CONNECTION`, `DB_CACHE_CONNECTION`, `DB_QUEUE_CONNECTION` and `DB_QUEUE_FAILED_CONNECTION` empty. The framework reads an empty value as unset, which means the default connection: the tenant's database inside a tenant scope. Boot refuses that for the queue, cache and sessions only. `DB_CACHE_LOCK_CONNECTION` is the exception: leave it empty or set it to the central connection. See "Database-backed services that you must pin yourself" in `limits-and-operations.md`. This sets them all in `.env`; replace `sqlite` with your central connection's name, and run it again with `f=.env.example` (with that file's `DB_CONNECTION` name, if it differs):

   ```sh
   f=.env; [ -z "$(tail -c 1 "$f")" ] || echo >> "$f"
   for k in SESSION_CONNECTION DB_CACHE_CONNECTION DB_QUEUE_CONNECTION DB_QUEUE_FAILED_CONNECTION DB_FEATURE_CONNECTION DB_WORKFLOW_CONNECTION; do
     if grep -q "^$k=" "$f"; then sed -i.bak "s/^$k=.*/$k=sqlite/" "$f"; else printf '%s=sqlite\n' "$k" >> "$f"; fi
   done; rm -f "$f.bak"
   ```
5. `.env` (SQLite): `DB_CONNECTION=sqlite`, `DATABASE_URL=sqlite://storage/central.sqlite?mode=rwc`, `DB_QUEUE_CONNECTION=sqlite`, `TENANCY_CENTRAL_DOMAINS=app.test`. PostgreSQL needs `DATABASE_URL` as a URL. SQLite: add `/storage/tenants/` and `/storage/*.sqlite*` to `.gitignore`, or tenant data gets committed.
6. `cargo run -- migrate`, then `cargo run -- tenants:create acme --domain acme.app.test`. The id is 3 to 40 characters (lowercase letters, digits, underscore; starts with a letter). `--domain` is required. An id with an underscore cannot be a host label.

Only when the app serves tenants on their own domains: call `.custom_domains()` on the provider. It replaces the framework's host check with tenantkit's host gate, in every environment, so a host nobody owns is 400. Set `APP_URL` to a central host: the skeleton's `localhost` is then 400 too. Never write `trust_hosts(["*"])` yourself, and prepend no global middleware that runs before the gate. Add and remove domains with `cargo run -- tenants:domain <add|remove> <id> <domain>` (or `tenantkit::Domains`); with the lookup cache off (the default) a running server follows it at once. Ownership is **not** verified: ask the user how it is verified before you add one, and in app code pass the authenticated tenant's id, never one from the input. Hosts that serve header or path tenants for everybody go in `TENANCY_SHARED_HOSTS`.

## 3. Scope rules

- On a tenant host a request handler runs inside that tenant's scope, and the default connection is the tenant's database: use `db::query!` and never name a connection. On a central host the same handler runs in the central scope against the central database, so a tenant-only handler starts with `tenantkit::tenancy::current()?` even when it does not need the tenant; a central-host request then fails closed (500 `NoTenant`) instead of reading central tables.
- Global middleware runs before identification, outside any tenant, on the central connection. Keep tenant data access out of it.
- Gated applications (below) have no global identification: only a route with `.middleware((Authenticate, identify_tenant))` has a tenant. Every other route runs on the central database.
- Writes use the framework's query methods: `db::query!(..).insert()`, `.insert_returning_id()`, `.update()`, `.delete()` or `.statement()`. There is no `.execute()`.
- Get the tenant with `tenantkit::tenancy::current()?`. It is an error (500 `NoTenant`) on a central host, outside a scope and inside `central`. It never returns a default tenant.
- Mark routes with the route middleware `tenantkit::tenant_only` and `tenantkit::central_only`: each answers 404 outside its scope. Neither identifies anything, so `identify_tenant` runs before them. Host only: `.middleware(tenant_only)` or `.middleware(central_only)`. Gated: `.middleware((Authenticate, identify_tenant, tenant_only))` or `.middleware((identify_tenant, central_only))`. `(tenant_only, identify_tenant)` is always 404. A route with neither runs wherever it is reached, and tenantkit cannot detect a route you forgot: write a test that walks `app.routes()` ("Route middleware" in `limits-and-operations.md`).
- Outside a request (command, script, test), enter a tenant with `tenantkit::tenancy::run(Arc::new(tenant), async { .. }).await??`. The first `?` is entering the tenant, the second is your future. `run` does not check the tenant's status; in a command, a scheduled task or a job use `tenantkit::tenancy::run_active(&tenant, async { .. }).await??`, which reads the tenant again and refuses one that is not `ready`.
- Central work from tenant code: `tenantkit::tenancy::central(async { .. }).await??`.
- Spawn tenant work with `tenantkit::tenancy::spawn`. It keeps the caller's tenant. A raw `tokio::spawn` loses the tenant.
- Do not keep a connection handle (`db::connection("tenant:<id>")`) past the request or `tenancy::run` that made it, and do not call `disconnect` or `purge` on a tenant connection. Once tenantkit evicts, replaces or forgets the pool, the handle only returns errors. A spawned task does not keep the pool registered: if it can outlive the request, enter the tenant in it with `tenancy::run`.
- A queued job does not carry the tenant. Store a `tenantkit::TenantRef` in the job data and enter the scope with `tenancy::run_active`. Never use `tenancy::run` there: it would run a suspended tenant's job. The refusal is the job's error ("access refused", without the tenant's id), and the job lands in `queue:failed`.
- Never keep tenant data in a `static`, `OnceLock`, `thread_local!` or process-wide cache. Cache keys are shared by all tenants: prefix them with the tenant id or do not cache tenant data.
- Never read the tenant from `laravel::context`. Use `tenancy::current()`.

A tenant-only handler and a central-only handler (`quickstart.md` steps 8 and 9 show the same patterns). The checks inside them work with or without the route middleware:

```rust
use laravel::db;
use laravel::prelude::*;
use serde::Serialize;
use serde_json::{Value, json};

#[derive(Serialize, db::FromRow)]
struct Row {
    id: i64,
    name: String,
}

// Tenant hosts only: `current()?` comes first, so a central host gets 500 `NoTenant`.
pub async fn tenant_index() -> laravel::Result<Json<Value>> {
    let tenant = tenantkit::tenancy::current()?.id.to_string();
    let rows = db::query!("SELECT id, name FROM projects ORDER BY id")
        .select_as::<Row>()
        .await?;
    Ok(Json(json!({ "tenant": tenant, "rows": rows })))
}

// Central hosts only: a tenant host gets 404 before any query runs.
pub async fn central_index() -> laravel::Result<Json<Value>> {
    laravel::abort_unless(tenantkit::tenancy::is_central(), 404)?;
    let rows = db::query!("SELECT id, name FROM plans ORDER BY id")
        .select_as::<Row>()
        .await?;
    Ok(Json(json!({ "rows": rows })))
}
```

A job and its dispatch (outside a request, take the tenant from `Inject<dyn TenantRepository>`):

```rust,ignore
use laravel::db;
use laravel::queue::{Queueable, job};
use tenantkit::{TenantRef, tenancy};

#[derive(Queueable)]
pub struct AddTask {
    pub tenant: TenantRef,
    pub title: String,
}

#[job]
impl AddTask {
    async fn handle(self) -> laravel::Result<()> {
        let title = self.title.clone();
        // `run_active`, never `run`: a suspended tenant's job must not run.
        tenancy::run_active(&self.tenant, async move {
            db::query!("INSERT INTO tasks (title) VALUES ({title})").insert().await
        })
        .await??;
        Ok(())
    }
}

// In a tenant's request:
let tenant = TenantRef::from(&*tenancy::current()?);
AddTask { tenant, title }.dispatch().await?;
```

**Seeding and events.** To give every new tenant its first rows, implement `tenantkit::TenantSeeder` and register it with `TenancyServiceProvider::new(..).seeder(MySeeder)`. It runs inside the tenant's scope after the tenant migrations and **must be idempotent** (a resume can seed again). `tenantkit::events` (`TenantCreated`, `TenantProvisioned`, `TenantProvisioningFailed`, `TenantSuspended`, `TenantActivated`, `TenantDeleted`, `DomainAdded`, `DomainRemoved`) are framework events, delivered at most once after the central commit; do not put required setup in a listener.

## 4. Boot errors

A boot error stops the app; every command exits 1 and prints `booting ... failed: <text>`. Fix the cause. Never turn a check off.

| Variant | Text | Fix |
|---|---|---|
| `CentralConnectionMissing` | the central connection `{name}` is not defined in the database configuration; define it, or set DB_CONNECTION (or TENANCY_CENTRAL_CONNECTION) to a connection that is defined | Fix the connection name or define the connection. |
| `DefaultConnectionNotCentral` | the default database connection is `{default}` but the central connection is `{central}`; set DB_CONNECTION={central} | Make `DB_CONNECTION` the central connection. |
| `QueueConnectionNotCentral` | the database queue connection `{queue}` must set DB_QUEUE_CONNECTION={central} explicitly (found {found:?}) | Set `DB_QUEUE_CONNECTION` to the central connection. |
| `CacheConnectionNotCentral` | the database cache store `{store}` must set DB_CACHE_CONNECTION={central} explicitly (found {found:?}) | Set `DB_CACHE_CONNECTION` to the central connection. |
| `CacheLockConnectionNotCentral` | the database cache store `{store}` keeps its locks on `{found}`; set DB_CACHE_LOCK_CONNECTION={central} or leave it unset | Set it to the central connection or remove it. |
| `SessionConnectionNotCentral` | the database session driver must set SESSION_CONNECTION={central} explicitly (found {found:?}) | Set `SESSION_CONNECTION` to the central connection. |
| `TenantMigrationsRegisteredOnApp` | tenant migrations are registered on the application ({names:?}); keep them out of the central migrations (`with_migrations` and the central `migrations!` directory) and pass them only to TenancyServiceProvider::new | Move those files out of the central directory. Do not pass the tenant set to `with_migrations`. |
| `TemplateConnectionUnusable` | the template connection `{name}` is not usable for tenant provisioning: {reason}; see configuration.md, "Boot errors", for the fix of each reason | Look the reason up in `configuration.md`, "Boot errors". |
| `CentralDomainsMissing` | no central domain is configured; set TENANCY_CENTRAL_DOMAINS to the comma-separated hosts that serve the central application (TENANCY_INSTALL_MIDDLEWARE=false is only for an application that identifies tenants itself) | Set `TENANCY_CENTRAL_DOMAINS`. Do not set `TENANCY_INSTALL_MIDDLEWARE=false`. |
| `AuthorizerMissing` | no authorizer is configured, but identification needs one (untrusted resolvers: {resolvers:?}; it is also needed by authorize_trusted_resolutions); register one with TenancyServiceProvider::authorizer (only in the local and testing environments, TENANCY_ALLOW_UNAUTHORIZED_UNTRUSTED_RESOLVERS_IN_DEV=true lets untrusted resolvers run without one) | Write an `Authorizer` that checks membership and register it with `.authorizer(..)`. Never set the dev variable to make boot pass. |
| `SuspendedStatusInvalid` | TENANCY_SUSPENDED_STATUS must be 403 or 503; set it to one of the two, or leave it unset for 403 | Set it to `403` or `503`, or remove it. |
| `LookupCacheTtlInvalid` | TENANCY_LOOKUP_CACHE_TTL must be at most 3600 seconds and TENANCY_LOOKUP_CACHE_NEGATIVE_TTL at most 60 seconds | Lower the value. |
| `LookupCacheStoreRefused` | the cache store `{store}` cannot hold tenant lookups: set TENANCY_LOOKUP_CACHE_STORE to a `redis` store (`memory` is accepted only when APP_ENV is local or testing), or set TENANCY_LOOKUP_CACHE_TTL=0 | Use a `redis` store, or turn the cache off. Never change `APP_ENV` to make `memory` pass. |
| `LookupCacheKeyMissing` | the tenant lookup cache encrypts its entries and needs APP_KEY; set it, or set TENANCY_LOOKUP_CACHE_TTL=0 | Set `APP_KEY`. |
| `LookupCacheRepositoryUnfenced` | the tenant lookup cache needs the provider's repository, which invalidates it on every write; remove the application's own `dyn TenantRepository` binding, or set TENANCY_LOOKUP_CACHE_TTL=0 | Remove the binding, or turn the cache off. |
| `MiddlewareServiceUnavailable` | the identification middleware or the host gate needs the `{service}` service, which could not be built; the cause is in the error log line just before this one, and the usual causes are an invalid TENANCY_CENTRAL_DOMAINS entry and, with header identification, an invalid header resolver name (see configuration.md, "Boot errors") | Read the log line above it. Entries are bare host names: no port, scheme or wildcard. A header resolver name must be a valid HTTP header name. |
| `SharedHostInvalid` | TENANCY_SHARED_HOSTS entry {position} is not a valid domain name; use bare host names without port, scheme or wildcard | Fix that entry. |
| `SharedHostIsCentral` | TENANCY_SHARED_HOSTS entry {position} is also in TENANCY_CENTRAL_DOMAINS; a host is central or shared, not both | Take the host out of one list. |

## 5. HTTP outcomes

By default the tenant comes from the request host only. Never read a tenant from a header, path or token in your own code. When the application needs header or path tenants, use the provider's resolvers with an authorizer (`configuration.md`, "Header and path identification"):

```rust,ignore
TenancyServiceProvider::new(tenant_migrations())
    .header_resolver("x-tenant", 10)
    .path_resolver(20) // read only on routes under `/{tenant}`
    .authorizer(Arc::new(Members)) // returns Allow only for a member of `tenant`
```

This makes the application **gated**:

- The provider installs no global middleware. Put `.middleware((Authenticate, identify_tenant))`, authentication first, on **every** tenant route, host-identified ones included. A route you forget has no tenant and reads the central database.
- A central host never resolves a tenant, from a header or a path either. A claim needs a host that is not central: list it in `TENANCY_SHARED_HOSTS`. The list is required for a host under a central domain (else it is read as a tenant's subdomain) and with `custom_domains()`.
- The path resolver reads a tenant only on a route whose pattern starts with `/{tenant}` (`prefix("/{tenant}")`), never on `/api/{tenant}/..`, `{account}` or the root fallback. API routes get the `/api` prefix by default. With a path resolver, never install `identify_tenant` as global middleware: it is a 500 (`PathWithoutRoute`).
- Handlers call `tenancy::current()?`; never use the `{tenant}` route parameter as the tenant.
- A signed-in non-member gets 403, an unknown id 404, so ids can be probed.
- Test each tenant route with a member (200), a non-member (403) and a guest (401). Log in through the real guard at least once: `acting_as` alone hides a wrong middleware order.

| Status | Meaning | Next step |
|---|---|---|
| 401 | A header or path named a tenant and nobody is signed in. | Sign in. Put authentication before `identify_tenant`. |
| 403 | The authorizer denied the signed-in user for this tenant, or the tenant is `suspended` ("access refused"). | Check the membership data and `tenants:list`. Never loosen the authorizer to make it pass. Activate a suspended tenant only when the user asks. |
| 404 | Unknown host, unknown subdomain, unknown claimed id or deleted tenant. All look the same. Also `tenant_only` or `central_only` refusing, and a path tenant on a route not under `/{tenant}`. | Compare the host with `tenants:list` and `TENANCY_CENTRAL_DOMAINS`, and the route with its middleware and pattern. A log line `tenant_only ran without identify_tenant before it` means `identify_tenant` is missing from the route or comes after it. Never remove the middleware to get rid of a 404. |
| 503 | The tenant exists but is not `ready` (also a `suspended` one with `TENANCY_SUSPENDED_STATUS=503`). | `tenants:list`. For `failed` or `pending`: `tenants:provision <id>`. For `provisioning`: `resume` and `tenants:provision <id>` refuse it; see "Provisioning" in `limits-and-operations.md` before you use `--force` or `take_over`. |
| 400 | The host is stated two ways, the tenant header is sent twice, or the resolvers disagree (host, header, path name different tenants). With `custom_domains()`: a host that is not central, shared, an existing tenant's subdomain or a registered domain (a deleted tenant's too), or one with a trailing dot. Without it, in production: a host that is not under `APP_URL` (the framework's `TrustHosts` runs first). | Fix the client or proxy ("Behind a proxy" in `limits-and-operations.md`); check `tenants:list` and the two host lists; for a custom domain see "Trusted hosts and custom domains". Never `trust_hosts(["*"])`, and never remove the gate. |
| 500 | `HostUnchecked` (with `custom_domains()`: a middleware dropped the host gate or changed the host after it), `NoTenant` (tenant-only code ran on a central host or outside a scope), `PathWithoutRoute` (`identify_tenant` is global middleware beside a path resolver), or the tenant registry is down (never served as central). | Check `is_central()` for the route, or make `identify_tenant` route middleware. Do not catch the error. |

## 6. Testing

Never call `refresh_database()` in a test that touches tenants, and do not use the skeleton's `testing::create()` for them: it calls `refresh_database()`, which pins connections in transactions and breaks tenant switching. Build a fresh application per test, with its own central database and tenant directory, and request with the tenant's host. Add `tempfile` and `serde_json` as dev-dependencies. Keep the other test overrides of the skeleton's `src/testing.rs` (its `with_envs` list, such as `FEATURE_STORE` and `WORKFLOW_STORE`) in your builder; drop only `.refresh_database()`.

Tests that touch no tenant keep `testing::create()` and its `refresh_database()`, but they boot the provider too: add `("TENANCY_CENTRAL_DOMAINS", "app.test,localhost")` to the `with_envs` list in `src/testing.rs` (`localhost` is the host the generated tests request), or they fail with `CentralDomainsMissing` or 404. Do not create a `.env.testing` for it: the framework reads that file **instead of** `.env`, so `APP_KEY` and every pinned connection would be gone.

```rust
use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

use laravel::Application;
use laravel::testing::prelude::*;
use serde_json::json;

// scratch paths for tests only; never tenant data
static SCRATCH: OnceLock<tempfile::TempDir> = OnceLock::new();
static NEXT: AtomicUsize = AtomicUsize::new(0);

fn scratch(name: &str) -> PathBuf {
    let dir = SCRATCH.get_or_init(|| tempfile::tempdir().unwrap()).path();
    dir.join(format!("{}-{name}", NEXT.fetch_add(1, Ordering::SeqCst)))
}

fn create() -> Application {
    let central = scratch("central.sqlite");
    app::configure() // the application's own builder
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        // Add the `.with_envs([..])` list of src/testing.rs here, or split that file into a base
        // builder and one that calls `.refresh_database()`, and start from the base.
        .with_env("DB_CONNECTION", "sqlite")
        .with_env("DATABASE_URL", format!("sqlite://{}?mode=rwc", central.display()))
        .with_env("QUEUE_CONNECTION", "sync")
        .with_env("CACHE_STORE", "memory")
        .with_env("SESSION_DRIVER", "memory")
        .with_env("TENANCY_CENTRAL_DOMAINS", "app.test")
        .with_env("TENANCY_SQLITE_DIRECTORY", scratch("tenants").display().to_string())
        .create()
}

#[laravel::test(app = create)]
async fn a_tenant_never_reads_another_tenants_rows(app: Application) {
    app.command("migrate --force --no-interaction").await.assert_successful();
    app.command("tenants:create acme --domain acme.app.test").await.assert_successful();
    app.command("tenants:create globex --domain globex.app.test").await.assert_successful();

    app.post("http://acme.app.test/api/tasks").json(json!({ "title": "acme-only" })).await.assert_created();

    app.get("http://acme.app.test/api/tasks").await.assert_ok().assert_see("acme-only");
    // assert_ok first: an error page never contains the row, so without it this line proves nothing.
    app.get("http://globex.app.test/api/tasks").await.assert_ok().assert_dont_see("acme-only");
    // 400 instead of 404 with `custom_domains()`: the host gate refuses unknown hosts.
    app.get("http://nobody.app.test/api/tasks").await.assert_status(404);
    // A central host is never served as a tenant or from central tables.
    app.get("http://app.test/api/tasks").await.assert_status(500);
}
```

Write this isolation test for every tenant-scoped route before you say the work is done; the handler must call `tenantkit::tenancy::current()?` so the central-host line holds. On a route with `tenant_only` the central host gets 404: assert that instead of 500. Outside HTTP, enter a tenant with `tenancy::run_active`: take the tenant from `Inject<dyn TenantRepository>` in a command, or from `app.resolve::<dyn TenantRepository>().await` in a test. When the app has jobs, test that a suspended tenant's job is refused: `tenants:suspend acme`, dispatch, and check that nothing was written.

## 7. Never do

- `trust_hosts(["*"])`. For custom domains call `custom_domains()`.
- Add a domain to a tenant without the user saying how ownership was verified, or take the tenant id for a domain change from request input.
- Set `TENANCY_ALLOW_DESTRUCTIVE=true`, except as a one-off operator task. Never in a committed env file, a test setup or a script.
- Remove or reorder the identification middleware, or set `TENANCY_INSTALL_MIDDLEWARE=false`, to make a 404 go away.
- Write an authorizer that returns `Allow` without checking the user against the tenant.
- Set `TENANCY_ALLOW_UNAUTHORIZED_UNTRUSTED_RESOLVERS_IN_DEV` in a committed env file or anywhere outside your own machine.
- Register tenant migrations on the app (`with_migrations`).
- Point `TENANCY_SQLITE_DIRECTORY` at a directory that contains the central or template SQLite file.
- Catch `NoTenant`, or use `try_current()`, to fall back to central data or a default tenant.
- Edit the `tenants` or `domains` table by hand. The only exception is adopting a database, in "Provisioning" in `limits-and-operations.md`, and only when the user asks for it.
- Turn the lookup cache on (`TENANCY_LOOKUP_CACHE_TTL`, off by default) without the user asking: it lets identification answer with stale data for up to that long when an invalidation is lost. With it on, a change to `tenants` or `domains` outside the bound `dyn TenantRepository` must be followed, after its commit, by `invalidate_lookups()` ("The lookup cache" in `limits-and-operations.md`).
- Run `tenants:provision <id> --force`, or call `Provisioning::take_over`, while a run for that tenant may still be alive. Never add either to a retry loop or use it to get past a conflict.
- Write, copy or change a `tenantkit_meta` marker to get past an "orphan" refusal, or drop the refused database. It may be somebody's data: show the user the error and ask.
- Create, change or drop a table named `tenantkit_meta` in a tenant migration.
- Run a tenant's job or scheduled task through `tenancy::run` or `TenantMigrator::migrate`: neither checks the status. Use `tenancy::run_active`.
- Run `tenants:suspend`, `tenants:activate` or `tenants:delete`, or call `Lifecycle`, unless the user asks for it for that tenant. Never add `--drop-database` on your own: it cannot be undone.
- Call `Provisioning::create` inside a central transaction.
- Set `SESSION_DOMAIN` to share a cookie between tenant hosts.
- Commit `.env` files that hold secrets.

## 8. Verify

Run these from the app root before you say the work is done, and show the output:

1. `cargo fmt --check`
2. `cargo clippy --all-targets -- -D warnings`
3. `cargo test`: the isolation test above must pass.
4. `cargo run -- migrate`, then `cargo run -- tenants:list`: exit 0 means boot passed (`no such table: tenants` means `migrate` has not run). After adding a tenant migration, run `cargo run -- tenants:migrate` too.
