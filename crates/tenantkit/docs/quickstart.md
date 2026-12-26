# Quickstart

This guide takes a Laravel Rust application from nothing to two tenants that each have their own database. It uses SQLite so you need no server. The same steps work on PostgreSQL; the differences are marked.

tenantkit is an early, pre-1.0 release. Read [limits-and-operations.md](limits-and-operations.md) before you rely on it, and [configuration.md](configuration.md) for every setting.

How the code in this guide was checked:

- A Rust block with a `Source:` line is copied line for line from the TaskBoard app in the tenantkit testbed (commit `2c2375a`). The testbed is a separate Laravel Rust app whose tests run against real PostgreSQL and SQLite. The lines are quoted, not edited. A script compared each block with the testbed file and line range named in its `Source:` line. The testbed does not ship in the crate, and you do not need it: a `Source:` line only records where the block was checked.
- The code in section 10 is the function that the crate-level documentation compiles (`cargo test -p laravel-tenantkit --doc --all-features`). The block in this guide is the same text.
- The command output was produced by running these steps on a scratch app built from the testbed files, on SQLite.

## What you need

- Rust 1.99 or newer (the `rust-version` of the crate).
- A Laravel Rust 0.5 application (`laravel-rust` 0.5.x; tenantkit accepts `>=0.5, <0.6`).
- SQLite, or PostgreSQL 13 or newer with a role that may create and drop databases.

## 1. Install

Add the crate and turn on one database driver. tenantkit has no default features, so name the driver on both crates.

```toml
[dependencies]
laravel-rust = { version = "0.5", features = ["database-sqlite"] }
laravel-tenantkit = { version = "0.2", features = ["sqlite"] }
```

For PostgreSQL use `database-postgres` and `postgres`. You can enable both drivers. To use an unpublished copy of tenantkit, write `path = "<dir>"` in place of `version = "0.2"` and keep the features. `<dir>` is the directory that holds tenantkit's own `Cargo.toml` (`crates/tenantkit` in a checkout of the repository, `laravel-tenantkit-0.2.0` in an unpacked `.crate`), relative to your `Cargo.toml`. Add `redis` only for the optional tenant lookup cache ("The lookup cache" in [limits-and-operations.md](limits-and-operations.md)). The `mysql` and `s3` features exist but do nothing useful yet: a MySQL or MariaDB template is refused at boot.

## 2. Point the central connection at your own database

The central database holds the tenant registry (the `tenants` and `domains` tables) and your own central data. It is the connection you already have. tenantkit calls it the central connection and takes its name from `TENANCY_CENTRAL_CONNECTION`, or else from the default connection (`DB_CONNECTION`).

Two rules, both enforced at boot:

- The default connection must be the central connection. Inside a tenant, tenantkit makes the tenant's database the default connection for that request. Outside a tenant, the default must be central, or a stray query would hit the wrong database.
- Anything the framework keeps in the database by default (the queue, the cache, sessions) must be pinned to the central connection by name. See step 7.

## 3. Register the provider and the tenant migrations

Your tenant migrations are the ordinary Laravel Rust migration files for the tables each tenant has. Put them in their own directory, not in `database/migrations/`, and compile them with `laravel::db::migrations!`.

`database/tenant_migrations/2026_01_01_000001_create_projects_table.rs`:

Source: `app/database/tenant_migrations/2026_01_01_000001_create_projects_table.rs`, lines 1-11, with the transaction type renamed to `Transaction`, its name in `laravel-rust` 0.5.

```rust,ignore
use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("projects", |table| {
            table.id();
            table.string("name").length(100);
            table.timestamps();
        })
        .await
}
```

Compile the directory, for example in `src/taskboard/mod.rs`.

Source: `app/src/taskboard/mod.rs`, lines 13-14.

```rust,ignore
// The tenant set. It goes to `TenancyServiceProvider::new`, never to `with_migrations`.
laravel::db::migrations!(pub fn tenant_migrations = "database/tenant_migrations");
```

The macro embeds the directory when the crate is built. Add a `build.rs` that prints `cargo::rerun-if-changed=database/tenant_migrations` so a new migration file triggers a rebuild.

Register the provider where you build the application.

Source: `app/src/app.rs`, lines 12-19.

```rust,ignore
pub fn configure() -> ApplicationBuilder {
    Application::configure()
        // Central migrations only. The tenant set goes to the provider below; passing it here
        // too stops the boot (TenantMigrationsRegisteredOnApp).
        .with_migrations(migrations())
        .with_providers(|providers| {
            providers.add(TenancyServiceProvider::new(tenant_migrations()));
        })
```

The tenant migration set goes to `TenancyServiceProvider::new` and **not** to `with_migrations`. Your own central migrations go to `with_migrations` as before. If the tenant set is registered on the application too, `migrate` would also create the tenant tables in the central database, so boot stops with `TenantMigrationsRegisteredOnApp`.

The provider does the rest:

- loads the `TENANCY_*` settings;
- registers the central `tenants` and `domains` migrations, which `migrate` runs;
- registers the commands `tenants:create`, `tenants:provision`, `tenants:list`, `tenants:migrate`, `tenants:suspend`, `tenants:activate`, `tenants:delete`, `tenants:domain` and `tenants:install-skill` (which copies the tenantkit agent skill into `.agents/skills/tenantkit/`);
- appends the identification middleware to the global middleware, after the framework's `TrustHosts`;
- runs the boot checks and refuses to start an unsafe configuration.

A compiled version of this registration, with a signup function and a command, is in the crate-level documentation (`cargo doc -p laravel-tenantkit --open`).

## 4. Set the environment

SQLite:

```env
DB_CONNECTION=sqlite
DATABASE_URL=sqlite://storage/central.sqlite?mode=rwc
DB_QUEUE_CONNECTION=sqlite
TENANCY_CENTRAL_DOMAINS=app.test
```

PostgreSQL:

```env
DB_CONNECTION=postgres
DATABASE_URL=postgres://tenantkit:secret@127.0.0.1:5432/app
DB_QUEUE_CONNECTION=postgres
TENANCY_CENTRAL_DOMAINS=app.test
```

- `TENANCY_CENTRAL_DOMAINS` lists the hosts that serve your own application, comma separated. It is required. Without it boot stops with `CentralDomainsMissing`.
- `DB_QUEUE_CONNECTION` is there because the framework's default queue is `database` (`QUEUE_CONNECTION` unset), and tenantkit refuses to boot until a database queue names the central connection. Set it to the name of your central connection (here `sqlite` or `postgres`, the value of `DB_CONNECTION`). If you use another queue driver, for example `QUEUE_CONNECTION=sync`, you do not need it.
- On PostgreSQL the connection must be a **URL** (`DATABASE_URL`), because tenantkit derives each tenant's connection by replacing the database name in it. A connection built from typed options is refused with `TemplateConnectionUnusable`. Each tenant database is reached with the same role as the central one, so that role needs permission to create and drop databases.
- On SQLite each tenant is a file under `storage/tenants/`. Keep the data out of git: add `/storage/tenants/` and `/storage/*.sqlite*` to `.gitignore`.
- With `custom_domains()`, set `APP_URL` to a central host (`http://app.test:8000`). The skeleton's `localhost` is answered with 400 unless it is central.

## 5. Create the central tables and your first tenants

```sh
cargo run -- migrate
```

```text
Migrating `2026_12_08_000001_tenantkit_create_tenants_table`...
Migrating `2026_12_08_000002_tenantkit_create_domains_table`...
2 migrations ran.
```

Create two tenants. A tenant id is 3 to 40 characters: lowercase letters, digits and underscores, starting with a letter. At least one `--domain` is required.

```sh
cargo run -- tenants:create acme --domain acme.app.test
cargo run -- tenants:create globex --domain globex.example.test
```

```text
Tenant `acme` is ready.
Tenant `globex` is ready.
```

Each command registers the tenant, creates its database (`CREATE DATABASE tenant_acme` on PostgreSQL, or `storage/tenants/acme.sqlite` on SQLite), runs your tenant migrations in it, and marks it `ready`. If a step fails the tenant is marked `failed` and the command exits 1; run it again, or `tenants:provision <id>`, to resume. The success line names the tenant and its status only: `tenants:create` prints no migration count (`tenants:migrate` does).

```sh
cargo run -- tenants:list
```

```text
┌────────┬────────┬──────────┬─────────────────────┬─────────────────────┐
│ ID     ┆ STATUS ┆ STRATEGY ┆ DOMAINS             ┆ CREATED             │
╞════════╪════════╪══════════╪═════════════════════╪═════════════════════╡
│ acme   ┆ ready  ┆ database ┆ acme.app.test       ┆ 2026-12-10 10:43:25 │
│ globex ┆ ready  ┆ database ┆ globex.example.test ┆ 2026-12-10 10:43:25 │
└────────┴────────┴──────────┴─────────────────────┴─────────────────────┘
```

When you add a tenant migration later, run it on every ready tenant with `tenants:migrate` (or one tenant with `--tenant <id>`). It runs one tenant at a time and stops at the first failure.

## 6. How a request finds its tenant

The identification middleware as this guide sets it up looks at the host of every request and nothing else. To let a header or a path name the tenant too, behind an authorizer, see "Header and path identification" in `configuration.md`; it changes where the middleware goes.

| Host | Result |
|---|---|
| exactly a `TENANCY_CENTRAL_DOMAINS` entry (`app.test`) | central: no tenant |
| one label under a central domain (`acme.app.test`) | the tenant whose id is `acme`, if it exists |
| a host outside every central domain (`globex.example.test`) | the tenant that owns that domain in the `domains` table |
| anything else, or a host that is not valid | 404 (400 with `custom_domains()`) |
| a `suspended` tenant | 403 (503 with `TENANCY_SUSPENDED_STATUS=503`) |
| any other tenant that exists but is not `ready` | 503 |
| a tenant that was deleted | 404 (400 with `custom_domains()`) |

Details that follow from the table:

- The subdomain form uses the tenant **id**. It needs no `domains` row. A domain row under a central domain (such as `acme.app.test` above) is stored but never used to identify a tenant. Domain rows matter for hosts outside your central domains.
- An id with an underscore cannot be a host name, so such a tenant is reachable only through its own domains. `tenants:create` warns about it (only when the middleware is installed and `TENANCY_CENTRAL_DOMAINS` is set).
- A request never falls back to central. A host that does not resolve is a 404 (400 with `custom_domains()`), not your central application.
- A request that names its host two different ways (two `Host` headers, or a `Host` that disagrees with the URL's authority) is refused with 400.

In production the framework's own `TrustHosts` runs first and rejects hosts that are not under `APP_URL`. To serve custom domains, call `custom_domains()` on the provider: tenantkit's host gate then replaces that check, and a host that nobody owns is **400** instead of 404.

```rust,ignore
providers.add(TenancyServiceProvider::new(tenant_migrations()).custom_domains());
```

Add a domain with `tenants:domain add <id> <domain>`, **after** you have verified that the tenant owns it: tenantkit does not. See "Trusted hosts and custom domains" in [limits-and-operations.md](limits-and-operations.md).

## 7. Pin everything else the framework stores in the database

Inside a tenant request the default connection is the tenant's. A component that stores data through "the default connection" would write to the tenant's database. tenantkit checks the three that matter most and stops boot if they are not pinned to the central connection:

| Component | Variable | When it applies |
|---|---|---|
| Queue | `DB_QUEUE_CONNECTION` | the default queue connection is `database` |
| Cache | `DB_CACHE_CONNECTION` (and `DB_CACHE_LOCK_CONNECTION` if you set it) | the default cache store is a `database` store, or a failover store that falls back to one |
| Sessions | `SESSION_CONNECTION` | `SESSION_DRIVER=database` |

Set each to the name of your central connection. Other database-backed stores are **not** checked. See "Database-backed services that you must pin yourself" in [limits-and-operations.md](limits-and-operations.md).

## 8. Read tenant data in a handler

A handler needs no connection name. The middleware has already put the request inside the tenant's scope, so the default connection is the tenant's database.

Source: `app/src/taskboard/handlers.rs`, lines 4-8.

```rust,ignore
use laravel::db;
use laravel::prelude::*;
use serde::Serialize;
use serde_json::{Value, json};
use tenantkit::tenancy::{current, is_central, try_current};
```

Source: `app/src/taskboard/handlers.rs`, lines 11-15.

```rust,ignore
#[derive(Serialize, db::FromRow)]
struct Project {
    id: i64,
    name: String,
}
```

Source: `app/src/taskboard/handlers.rs`, lines 58-64.

```rust,ignore
pub async fn list_projects() -> laravel::Result<Json<Value>> {
    let tenant = current()?.id.to_string();
    let projects = db::query!("SELECT id, name FROM projects ORDER BY id")
        .select_as::<Project>()
        .await?;
    Ok(Json(json!({ "tenant": tenant, "projects": projects })))
}
```

`current()` returns the `Arc<Tenant>` of the request. It is an error (`NoTenant`, status 500) on a central host, outside any scope, and inside `tenancy::central`. It never returns a default tenant.

Register the routes. The TaskBoard registers its routes on the API router, so the paths start with `/api`.

Source: `app/src/taskboard/routes.rs`, lines 8-9.

```rust,ignore
    route.get("/projects", handlers::list_projects);
    route.post("/projects", handlers::create_project);
```

The create handler is the same shape.

Source: `app/src/taskboard/handlers.rs`, lines 25-28.

```rust,ignore
#[laravel::input]
pub struct NewProject {
    name: String,
}
```

Source: `app/src/taskboard/handlers.rs`, lines 66-76.

```rust,ignore
pub async fn create_project(request: Request) -> laravel::Result<(StatusCode, Json<Value>)> {
    let tenant = current()?.id.to_string();
    let NewProject { name } = request.parse()?;
    let id = db::query!("INSERT INTO projects (name) VALUES ({name}) RETURNING id")
        .insert_returning_id()
        .await?;
    Ok((
        StatusCode::CREATED,
        Json(json!({ "tenant": tenant, "id": id, "name": name })),
    ))
}
```

## 9. Try it

Start the app and send requests with a `Host` header. Use `SERVER_PORT` if port 8000 is taken.

```sh
cargo run
```

```sh
curl -i -X POST -H "Host: acme.app.test" -H "Content-Type: application/json" \
  -d '{"name":"Alpha"}' http://127.0.0.1:8000/api/projects
curl -H "Host: acme.app.test" http://127.0.0.1:8000/api/projects
curl -H "Host: globex.example.test" http://127.0.0.1:8000/api/projects
curl -i -H "Host: nobody.app.test" http://127.0.0.1:8000/api/projects
```

```text
HTTP/1.1 201 Created
{"tenant":"acme","id":1,"name":"Alpha"}
{"tenant":"acme","projects":[{"id":1,"name":"Alpha"}]}
{"tenant":"globex","projects":[]}
HTTP/1.1 404 Not Found
```

The output above shows the status line and the body; the other response headers are left out. Project "Alpha" exists only in `acme`'s database. A request to `globex` cannot see it, because it runs against a different database.

A request on a central host to a tenant handler fails closed:

```sh
curl -i -H "Host: app.test" http://127.0.0.1:8000/api/projects
```

```text
HTTP/1.1 500 Internal Server Error
```

The handler called `current()`, there was no tenant, and `NoTenant` is a 500 on purpose. To answer 404 instead, attach `tenantkit::tenant_only` to a tenant route and `tenantkit::central_only` to a central one:

```rust,ignore
route.get("/projects", handlers::list_projects).middleware(tenant_only);
route.post("/signup", handlers::signup).middleware(central_only);
```

A route with neither keeps the behaviour shown above. See "Route middleware" in [limits-and-operations.md](limits-and-operations.md) for the order with `identify_tenant` and for a test that finds unmarked routes. A handler can also check `is_central()` itself, as the TaskBoard's signup route does:

Source: `app/src/taskboard/handlers.rs`, lines 113-117.

```rust,ignore
pub async fn signup(
    provisioning: Inject<Provisioning>,
    request: Request,
) -> laravel::Result<(StatusCode, Json<Value>)> {
    laravel::abort_unless(is_central(), 404)?;
```

## 10. Run code for a tenant outside a request

A command, a script or a test is not inside a tenant until you put it there. `tenantkit::tenancy::run` takes the tenant and a future. Inside the future the default connection is that tenant's database, and no connection is named anywhere.

```rust,ignore
use std::sync::Arc;

use laravel::console::{Console, command};
use laravel::container::Inject;
use laravel::db;
use tenantkit::{TenantId, TenantRepository, tenancy};

/// Runs code for one tenant outside a request. Inside `tenancy::run`, the default connection
/// is that tenant's database, and no connection is named anywhere.
#[command("projects:count")]
pub async fn count_projects(
    id: TenantId,
    console: &mut Console,
    tenants: Inject<dyn TenantRepository>,
) -> laravel::Result<()> {
    let Some(tenant) = tenants.find(&id).await? else {
        console.error(format!("tenant `{id}` was not found"));
        return Ok(());
    };
    let count = tenancy::run(Arc::new(tenant), async {
        db::query!("SELECT COUNT(*) FROM projects").scalar::<i64>().await
    })
    .await??;
    console.line(format!("{id}: {} projects", count.unwrap_or(0)));
    Ok(())
}
```

The framework finds a `#[command]` function like this one by itself, in any module of the `app` library crate that is declared with `mod`; `cargo run -- projects:count acme` runs it. A command **struct**, or a command in a library crate with another name, is not found: register it with `.with_commands(|commands, _| { .. })` in `src/app.rs` (`commands.add::<MyCommand>()`, or `commands.discover("<crate name>")`; see the framework's console guide).

The two `?` after `await` are two different errors. The first is `tenancy::run` failing to enter the tenant (for example a database that does not exist). The second is your own future's result.

Two rules for work inside a tenant:

- `tenancy::run` does not check the tenant's status. In a command, a scheduled task or a job use `tenancy::run_active(&tenant, async { .. })` instead: it reads the tenant again and refuses one that is not `ready`, so a suspended tenant's work does not run. Requests are checked by the middleware before they get this far.
- A raw `tokio::spawn` loses the tenant. Use `tenantkit::tenancy::spawn`. A queued job does not carry the tenant: store a `TenantRef` in it and use `run_active` ("Queued jobs" in the limits page).

## Next

- [configuration.md](configuration.md): every `TENANCY_*` variable, how to size the connection budget, and every boot error with its fix.
- [limits-and-operations.md](limits-and-operations.md): what tenantkit does not do, and how to run it behind a proxy.
