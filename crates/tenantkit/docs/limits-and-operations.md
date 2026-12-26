# Limits and operations

What tenantkit does not do, what it refuses on purpose, and what you must do to run it safely. Read this before you put a real tenant on it.

tenantkit is an early, pre-1.0 release. It has been tested against PostgreSQL 17 and SQLite through a separate test application (the testbed), not by production use.

Each statement below is backed by code in the crate, by a passing test, by the `laravel-rust` documentation, or by a command run for this guide. A statement that is only a reading of the code, with no test, says so.

## What tenantkit isolates, and what it does not

tenantkit isolates **database access**. A tenant is a database (PostgreSQL) or a file (SQLite). Code that runs in a tenant's scope reads and writes that tenant's database only.

It does **not** isolate anything else yet:

| Not isolated | What this means for you |
|---|---|
| Cache | A cache key is shared by all tenants. Prefix keys with the tenant id yourself, or do not cache tenant data. |
| Queues and jobs | A job does not carry its tenant. A job handler runs in no tenant scope unless it enters one. Store a `TenantRef` in the job data and enter with `tenancy::run_active`, which refuses a tenant that is not `ready` (see "Suspending and deleting"). |
| File storage | Tenants share one storage disk and one directory tree. |
| Mail, notifications, broadcasting | tenantkit adds no tenant context to them. |
| Sessions | The default `SESSION_DRIVER` is `cookie`. The boot check pins the central connection only for the `database` driver. tenantkit does not tie a session to a tenant. A session cookie whose `Domain` covers several subdomains (`SESSION_DOMAIN=.app.test`) is sent to every tenant under it and is shared across tenants. Leave `SESSION_DOMAIN` unset so the cookie is host-only (the framework default), and do not share a cookie between tenant hosts. |
| Shared-database and schema-per-tenant | Not available. The only strategy is a database per tenant. |
| MySQL and MariaDB | Not provisioned. A MySQL or MariaDB template is refused at boot (`TemplateConnectionUnusable`). |

## Databases

- PostgreSQL 13 or newer. `DROP DATABASE ... WITH (FORCE)` needs 13. The testbed runs PostgreSQL 17; older versions are untested.
- SQLite, one file per tenant.
- The PostgreSQL template connection must be configured with a **URL** (`DATABASE_URL`). A connection built from typed options is refused at boot (`TemplateConnectionUnusable`), because tenantkit derives each tenant's URL from the template's.
- The role in that URL needs `CREATEDB` (to create tenant databases) and ownership of those databases (to drop them). Tenant databases are reached with the same role and password as the template. There is no per-tenant role.
- The central database gets two tables named `tenants` and `domains`, created by migrations named `..._tenantkit_create_tenants_table` and `..._tenantkit_create_domains_table`. The table names carry no prefix. If your application already has a table with either name, the tenantkit migration fails (`table `tenants` already exists`, checked on SQLite). The existing table is not reused and tenantkit does not rename its own. Check before you install.
- With a separate `TENANCY_TEMPLATE_CONNECTION`, a tenant can never be served the central or the template database. On SQLite the tenant directory must not contain the central or template file (boot refuses it). On PostgreSQL a tenant id whose database name `tenant_<id>` equals the central or template database name is unusable: that one tenant is refused when it is created or entered, not at boot.
- Boot creates the SQLite tenant directory if it does not exist. A relative `TENANCY_SQLITE_DIRECTORY` is under the application's `storage/` directory.

## Identification

- By default a tenant is identified by the **host of the request**, and nothing else. A header or a path selects a tenant only when you add that resolver **and** an authorizer (see "Header and path claims"). No token selects a tenant.
- Two host strategies: one label under a central domain (`acme.app.test` is the tenant `acme`), and a registered custom domain. See the table in the quickstart.
- An unknown host, an unparsable host, a host under a central domain with no matching tenant, and a `deleted` tenant are all **404** and look the same. With `custom_domains()` the host gate answers these first, with **400** (see "Trusted hosts and custom domains").
- A `suspended` tenant is **403**, or **503** with `TENANCY_SUSPENDED_STATUS=503`.
- A tenant that is `pending`, `provisioning` or `failed` is **503**. Only `ready` is served.
- A request that names its host ambiguously is **400** (`AmbiguousTenant`), before any lookup. See "Behind a proxy".
- A central host runs your central application: `tenancy::is_central()` is true, `tenancy::current()` is an error.
- A handler that needs a tenant and is reached on a central host gets `NoTenant`, which is a **500**. This is deliberate. It is a bug in the application (a tenant-only route served on a central host), not a user error, and a 404 would hide it. tenantkit never falls back to a default tenant or to the central database.
- Mark routes with the `tenant_only` and `central_only` route middleware (see "Route middleware" below). A route with neither keeps the default behaviour: a central route reached on a tenant host runs in that tenant's scope, and a tenant route reached on a central host runs in the central scope.
- A tenant id that contains an underscore cannot be a host label, so it is reachable only through its own domains. `tenants:create` warns about it, but only when the middleware is installed and `TENANCY_CENTRAL_DOMAINS` is set.

### Route middleware

`tenant_only` answers 404 unless a tenant scope is active. `central_only` answers 404 unless the request is central (`tenancy::is_central()`). Both only read the scope: they identify nothing, so `identify_tenant` must run **before** them.

```rust,ignore
use tenantkit::{central_only, identify_tenant, tenant_only};

// Host identification only: the provider installs `identify_tenant` as global middleware.
route.get("/projects", projects).middleware(tenant_only);
route.get("/signup", signup).middleware(central_only);

// Gated (a header or path resolver, or authorized host resolutions): all of it on the route.
route.get("/reports", reports).middleware((Authenticate, identify_tenant, tenant_only));
route.get("/plans", plans).middleware((identify_tenant, central_only));
route
    .prefix("/{tenant}")
    .middleware((Authenticate, identify_tenant))
    .group(|route| {
        route.get("/projects", projects).middleware(tenant_only);
    });
```

- Group middleware runs before route middleware, so the last form works. `(tenant_only, identify_tenant)` is a 404 for every request.
- With no scope at all (no `identify_tenant` before it) both refuse and log `tenant_only ran without identify_tenant before it` (or `central_only ..`) at `error`.
- **A route with neither keeps the behaviour it had.** Host only: a central host reaches a tenant route in the central scope, and a tenant host reaches a central route in the tenant's scope. Gated, without `identify_tenant`: no scope, on the central database.
- **tenantkit cannot find a route you forgot to mark.** It does not know which routes are meant to be tenant routes, and a provider cannot read the route table at boot. Write a test that walks the table, with the routes that may run anywhere in an allow-list:

```rust,ignore
#[laravel::test(app = create)]
async fn every_route_says_where_it_may_run(app: Application) {
    app.boot().await.unwrap();
    // Routes that may run anywhere: your own, and those the framework adds. `/_workflow/resume`
    // is in every app, `/api/{fallback}` comes with API routes.
    let anywhere = ["/api/{fallback}", "/_workflow/resume"];
    for route in app.routes().iter() {
        let marked = route.middleware.iter().any(|name| {
            name.ends_with("::tenant_only") || name.ends_with("::central_only")
        });
        assert!(
            marked || anywhere.contains(&route.uri.as_str()),
            "{} has neither tenant_only nor central_only",
            route.uri
        );
    }
}
```

The failure message names a route that is missing from the list. Decide on each one before you add it: `/broadcasting/auth`, which `.channels(..)` registers, runs in the tenant's scope on a tenant host, and so does your own root fallback.

The test shows that a route carries one of the two, not that it is the right one or that `identify_tenant` comes first. Request each route from a central host and from a tenant host too.

### Header and path claims

The setup is in `configuration.md`, "Header and path identification". Know these limits:

- **A central host never resolves a tenant**, from a header or a path either. `https://app.example.com/acme/...` does not work when `app.example.com` is in `TENANCY_CENTRAL_DOMAINS`: the request is central. Serve path or header tenants from another host, such as `api.example.com`.
- **A gated route that forgets `identify_tenant` runs with no tenant**, on the central database. tenantkit cannot detect it. Add `tenant_only` after `identify_tenant` (see "Route middleware"), so the route answers 404 instead, start every tenant handler with `tenancy::current()?` and test each route with a claim for another tenant.
- **Put authentication before `identify_tenant`.** It loads the user from the central database before the tenant's scope is entered. Without a session and without a request guard, `request.user()` in the authorizer is a 500.
- **Tenant ids can be probed.** A signed-in user who is not a member gets 403 for a tenant that exists and 404 for an id that does not (or for a deleted tenant). With no authentication in front, a guest learns the same from 401 and 404. On a tenant's host, naming another tenant in the header or path is a 400 when that tenant exists and is ignored when it does not or is deleted, which shows the same thing. The host of a deleted tenant can be told from an unknown host in the same way: a claim for another existing tenant is a 400 there. If ids are secret, do not use guessable ones.
- A non-member of a suspended tenant gets the same 403 as for a ready one; only a member gets the suspended answer (403 "access refused", or 503).
- **Read the tenant from `tenancy::current()`, never from the `{tenant}` route parameter.** The two can differ: the path resolver does not percent-decode, and a segment that names no tenant leaves the host or the header to decide.
- **The path resolver reads the first segment only on a route whose pattern starts with `/{tenant}`.** Declare tenant path routes with exactly that: `prefix("/{tenant}")` or `prefix("{tenant}")`. `/api/{tenant}/..` is not read, and neither are `{account}`, `{tenant?}`, `{tenant:slug}` or `{*tenant}`. So a tenant whose id equals a route segment (`login`, `projects`) claims nothing on `/login`. API routes get the `/api` prefix by default, so a path tenant there is not read.
- A fallback counts by its pattern: the root `route.fallback(..)` is not read, a fallback inside the `/{tenant}` group is.
- **With a path resolver, `identify_tenant` must be route middleware.** Where no route has matched yet, as in global middleware, the resolver fails the request with a 500 (`PathWithoutRoute`) rather than ignore the path.
- Two `X-Tenant` lines are a 400, even with the same value. A header or path that names another tenant than the host is a 400 before anyone is asked.
- The authorizer protects the tenant's database only. Sessions, cache and queues are not isolated per tenant, and a web `POST` still needs CSRF protection.

### Middleware order and what runs outside a tenant

The points below are about a host-only application. A gated one installs no global middleware; see "Header and path claims".

- The identification middleware is **appended** to the global middleware, after the framework's own. Global middleware that runs before it runs **outside any tenant**: its database queries go to the central connection. Keep such middleware free of tenant data access.
- With `custom_domains()` the host gate is **prepended**, so it runs before the global middleware that exists when the provider is registered, and before what is appended later. Middleware that a later provider or `with_middleware` **prepends** runs before the gate, sees hosts nobody vouched for, and nothing can detect it. Prepend nothing that trusts the host.
- `TENANCY_INSTALL_MIDDLEWARE=false` removes the middleware. Then nothing identifies tenants and every request runs in no scope: you own identification and must call `tenancy::run` yourself. `CentralDomainsMissing` is then only a warning.
- The framework health route (`/up`, or the path you configure with `.health(..)`) runs before all middleware for `GET` and `HEAD` requests, so it is served for any host, including one that is not a tenant and one that is a tenant that is not `ready`. Checked with a scratch application: `/up` answered 200 for a central host, a ready tenant's host, a suspended tenant's host and an unknown host.

### Trusted hosts and custom domains

**Without `custom_domains()`** the framework's `TrustHosts` middleware is in charge, as in any application. In production it answers `400 Bad Request` for any host that is not `APP_URL`'s host or a subdomain of it, before tenantkit runs. Subdomain tenants under `APP_URL`'s domain work with no change. In `local` and `testing` it does not check hosts.

**To serve tenants on their own domains, call `custom_domains()` on the provider:**

```rust,ignore
providers.add(TenancyServiceProvider::new(tenant_migrations()).custom_domains());
```

That call, and nothing else, turns the framework's host check off (it sets `trust_hosts(["*"])`) and puts tenantkit's **host gate** in its place. Never write `trust_hosts(["*"])` yourself: it turns the check off and puts nothing in its place.

The gate runs on every request and in **every** environment, `local` and `testing` included. A host passes only when it is:

- a central domain (`TENANCY_CENTRAL_DOMAINS`) or a shared host (`TENANCY_SHARED_HOSTS`), exactly;
- one label under a central domain, when a tenant with that id exists (a `domains` row under a central domain counts for nothing);
- a registered custom domain of a tenant.

Every other host is **400 Bad Request**. A `ready`, `suspended`, `pending`, `provisioning` or `failed` tenant's host passes, and identification answers 200, 403 or 503 as before. The gate never enters a tenant. If the registry cannot be read, the answer is a 500, never a pass. Letter case and port do not matter; a trailing dot is refused.

The requests that change to **400** when you turn the gate on (before: a 404, or served):

- a host that is none of the above, `www.` names, IP addresses and `localhost` among them, unless listed or registered;
- an unknown subdomain of a central domain, and any name two or more labels below one;
- a `deleted` tenant's subdomain and custom domains;
- a host written with a trailing dot;
- the host of `APP_URL`, when it is neither central nor shared (boot logs a warning);
- on such hosts also: unmatched routes (404), wrong methods (405), public files, preflight requests, routes without `identify_tenant`, and a header or path tenant served on a host of its own, such as `api.example.net` (list it in `TENANCY_SHARED_HOSTS`);
- a request whose host an earlier global middleware changed, so that it differs from the one the framework saw when the request arrived.

What else to know:

- Identification refuses, with a 500 (`HostUnchecked`), a request that did not pass the gate or whose host changed after it. So a `with_middleware` that rebuilds the global stack and drops the gate fails closed on every route that identifies. A route that does not identify (a gated application, or `TENANCY_INSTALL_MIDDLEWARE=false`) is then unprotected: do not rebuild `global`.
- With `TENANCY_INSTALL_MIDDLEWARE=false` the gate and the wildcard are still installed.
- A `trust_hosts([..])` of your own still applies, so it **narrows** the gate: a registered domain that is not in your list is refused by the framework. A list set by an earlier provider is replaced. You normally need none.
- The health route (`/up`) runs before all middleware and is served for any host. So are a debug build's reload stream and the Reverb server, which have their own routers.
- The gate's 400 does not carry the headers of `SecurityHeaders`, which runs behind it.
- The gate checks no port, limits no rate and remembers no address. Each unknown host costs one registry lookup, and the lookup cache does not change that for made-up hosts, which are new each time. Limit floods at the edge; the pool of the central connection is the only bound inside the application.
- The gate and identification share one lookup: identification uses the tenant the gate read up to **1 second** earlier. So a request that was already past the gate when a tenant was suspended, or its domain removed, can still be served within that second.

#### Adding and removing domains

```sh
cargo run -- tenants:domain add acme shop.customer.test
cargo run -- tenants:domain remove acme shop.customer.test
```

In code, `tenantkit::Domains` does the same (`add`, `remove`).

> **tenantkit does not verify who owns a domain. Do it before you add one**, for example with a DNS `TXT` record that only the tenant can publish. Otherwise a tenant can claim a domain that points at your application but belongs to somebody else. When you remove a domain, remove the DNS records that point it at you too, or another tenant can claim the dangling name. An application that lets tenants manage their own domains passes the authenticated tenant's id, never an id from the request's input.

- `add` refuses a central domain, any name under one, a shared host, an IPv4 address and the host of `APP_URL`. A domain that any tenant already has is refused.
- A `deleted` tenant gets no new domain and loses none: its domains stay reserved.
- Removing the last domain is allowed. Removing a row under a central domain does not stop `<id>.<central domain>`; suspend or delete the tenant for that.
- With the lookup cache on, both drop the cached lookups; a command that cannot says so and exits 1 (the change is saved; run it again).

#### Shared hosts

`TENANCY_SHARED_HOSTS` names hosts, such as `api.example.com`, that serve many tenants: a header or a path names the tenant (see "Header and path claims"), and the host never does, not even under a central domain, and not through a `domains` row. A shared host is not central: a request with no claim is 404. The rule holds with and without `custom_domains()`. Without it, `TrustHosts` still has to accept the host.

### Behind a proxy

The proxy must send tenantkit a host that names the tenant, and nothing that disagrees with it.

- Forward the tenant's host as `Host`, or as a single `X-Forwarded-Host` from a proxy you list in `trust_proxies`. Never forward your central `Host` upstream for a tenant request: the request would be served as central.
- The framework strips `X-Forwarded-*` headers unless the peer is in `trust_proxies([...])`. From a peer you do not trust, they are ignored.
- A repeated `Host` header, or a `Host` that disagrees with the URL authority of an absolute-form request line, is refused with **400**. The framework's own server never speaks HTTP/2 (`laravel-rust-0.5.0/src/foundation/connections.rs:79`), so the same check of an HTTP/2 `:authority` applies only when something in front of the app delivers an HTTP/2 request, for example a server the app provides. Behind an HTTP/2 proxy, the app sees HTTP/1.1 from the proxy.
- More than one `X-Forwarded-Host` value is refused with **400**: a comma-separated list, or repeated lines, even the same value twice. The edge proxy must **overwrite** `X-Forwarded-Host`, never append to it. Two proxies that both append make every request a 400.
- A single `X-Forwarded-Host` value is used in place of `Host`. When it is empty or not a valid host, the framework falls back to `Host`.
- `localhost` is accepted only if the client named it. A request with no usable host is not treated as `localhost`; it is a 404.
- With `custom_domains()` the gate checks the forwarded host of a trusted proxy the same way, and answers 400 where identification would answer 404.

### Production settings

- Set `APP_DEBUG=false` in production. With debug on, the framework's 503 page for a tenant that is not `ready` shows the request host (checked: the host appears in the page body).
- `TENANCY_CENTRAL_DOMAINS` must list every host that serves your own application.

## Provisioning

`tenants:create` and `Provisioning::create` drive a tenant through `pending`, `provisioning`, then `ready` or `failed`. A run claims the tenant and goes through the steps `create_database`, `creating_database`, `create_user` (nothing to do yet), `migrate`, `seed` and `mark_ready`. The `tenants` row records the step it is at (`provisioning_step`), why the last run failed (`provisioning_error`, scrubbed of credentials and SQL, at most 2000 characters) and how often it was claimed (`attempts`). Run `migrate` after you upgrade: these columns come from a new central migration.

- **A failed step marks the tenant `failed`** and the error is returned. The reason is logged (`tenant provisioning failed` at `error` level, with the tenant id) and stored: `SELECT provisioning_step, provisioning_error FROM tenants WHERE id = 'acme';`.
- **Resume with `tenants:provision <id>`**, or `--retry-failed` for every `failed` tenant, one at a time; a tenant that fails again is reported, the others still run, and the command exits 1. `tenants:create <id> --domain <host>` also resumes a `pending` or `failed` tenant and attaches domains it does not have yet; it refuses a `ready`, `suspended` or `deleted` one with "tenant already exists". In code, `Provisioning::resume`, which refuses a `provisioning` tenant with a conflict.
- **A crash or a cancelled future leaves a tenant in `provisioning`.** The process died, or the future was dropped (the framework cancels a handler when the client disconnects), between the claim and the end. `tenants:create`, `Provisioning::create`, `Provisioning::resume` and `tenants:provision <id>` all refuse it, because tenantkit cannot tell a dead run from a live one. **Be sure no run is alive for that id**, then run `tenants:provision <id> --force`, or call `Provisioning::take_over` in code. A run that is still alive is superseded: it can write nothing more to the row, emits no event and ends with a conflict. It does not stop at once, though. A migration it is running holds the migration lock until it ends, and a seeder it is running keeps running beside the new run.
- Never call `take_over` or pass `--force` from a retry loop or to get past a conflict you do not understand.
- Do not rely on request code to finish a `create`. Run it in a detached task (`tenantkit::tenancy::spawn`), or use the command. The TaskBoard signup handler in the testbed calls it directly, for brevity.

### Orphan databases

A database can be left over from a deleted record, a rolled-back transaction, another installation or another application. tenantkit marks each database it provisions with a table, `tenantkit_meta`, holding the tenant id and the random `provisioning_token` of its row. **The table name is reserved**: a tenant migration must not create, change or drop it, or the tenant fails.

An existing database is used only when its marker matches the row. An unmarked database is adopted only when the row recorded that this record was about to create it (`creating_database`, a crash between creating and marking) **and** it is empty: on PostgreSQL no relation outside `pg_catalog` and `information_schema` (the toast tables and indexes in `pg_toast` of the system catalogs do not count) and no large object, on SQLite nothing in `sqlite_master`. Everything else is refused, and so is every case where the database cannot be read. The tenant is `failed`, and **nothing is dropped or changed**:

- "holds no tenantkit marker": look at the database. If it is a leftover you do not want, rename it or remove it yourself, then run `tenants:provision <id>`.
- "belongs to another tenant record": the marker is from another record or another installation. Do not edit it to get past the check unless you know the data is this tenant's.

**The PostgreSQL template database must be empty.** tenantkit runs `CREATE DATABASE` without naming a template, so PostgreSQL copies `template1`. If `template1` holds a table, view, sequence or any other relation, or a large object (PostGIS adds `spatial_ref_sys`, a DBA may keep tables there), every new tenant database has it too and does not count as empty. The error is then misleading: `tenants:create` reports that "the tenant database already exists and holds no tenantkit marker" for a database it has just created itself, and the tenant is `failed`. To fix it:

1. Connect to `template1` and list what it holds:

   ```sql
   SELECT n.nspname, c.relname, c.relkind FROM pg_class AS c JOIN pg_namespace AS n ON n.oid = c.relnamespace
   WHERE n.nspname NOT IN ('pg_catalog', 'information_schema', 'pg_toast');
   SELECT oid FROM pg_largeobject_metadata;
   ```

   Remove those objects from `template1`, or move them elsewhere. A table that belongs to an extension goes with `DROP EXTENSION`.
2. For each tenant that failed this way, the leftover database still holds its copy. Check that it holds nothing else, then drop it yourself, for example `DROP DATABASE tenant_acme;`. tenantkit never drops it for you.
3. Run `tenants:provision <id>`.

**Adopting a database by hand.** Needed for a tenant of 0.1 that was left `failed` or `provisioning` with a database: 0.1 wrote no marker.

1. Run `tenants:provision <id>` (with `--force` if it is `provisioning`). It is refused, and the row now has a token.
2. On the central database: `SELECT provisioning_token FROM tenants WHERE id = 'acme';`
3. **In the tenant's database**, as the user your application connects with (on PostgreSQL, in the schema that connection uses first, usually `public`):

   ```sql
   CREATE TABLE tenantkit_meta (id integer PRIMARY KEY, tenant_id varchar(40) NOT NULL, token varchar(64) NOT NULL);
   INSERT INTO tenantkit_meta (id, tenant_id, token) VALUES (1, 'acme', '<the token>');
   ```
4. Run `tenants:provision <id>` again.

A `ready` tenant of 0.1 needs none of this to keep working: its database is opened as before, and `resume` leaves it alone. Only a drop (`tenants:delete --drop-database`, `destroy`) refuses it until it is marked. Its row has no token, so first give it one on the central database (`UPDATE tenants SET provisioning_token = '<40 random characters>' WHERE id = 'acme' AND provisioning_token IS NULL;`), then do step 3. A test runs these steps on SQLite, both for a `failed` tenant and for a `ready` one. On PostgreSQL the steps for a `failed` tenant were run too, in the testbed; those for a `ready` one were not.

### Seeding

Implement `tenantkit::TenantSeeder` and register it with `TenancyServiceProvider::new(..).seeder(MySeeder)`. It runs after the tenant migrations, inside the tenant's scope, before the tenant is `ready`; an error fails the tenant. **It must be idempotent**: a resume seeds again unless an earlier run got past the seed step, and a run that was taken over can seed beside the new one.

### Events

`tenantkit::events` has `TenantCreated`, `DomainAdded`, `TenantProvisioned`, `TenantProvisioningFailed`, `TenantSuspended`, `TenantActivated`, `TenantDeleted` and `DomainRemoved` (from `Domains::remove` and `tenants:domain remove`; a domain changed through the repository dispatches nothing). Listen with the framework's event system.

- An event is dispatched after the central change is committed. Inside your own transaction it waits for the outermost commit, and a rollback drops it.
- Listeners run in order, inside the call. A listener's error is logged and does not fail the call, but it stops the later listeners of that event. A panic is not caught.
- **Delivery is at most once.** A process that dies between the commit and the dispatch loses the event.

### Other things to know

- **Never call `Provisioning::create` inside a central transaction.** `CREATE DATABASE` and the tenant migrations run outside it. If your transaction rolls back, the row is gone and the database stays; a later `create` of the same id refuses it as an orphan, and you have to remove it yourself.
- A `Provisioning::create` request for domains that already belong to another tenant fails with `DomainTaken` before anything is created.
- **Concurrent creates on a SQLite central database.** Cause of an earlier failure: SQLite has one write lock, and a writer that has just committed can take it again ahead of writers sleeping in the busy handler's backoff. With 8 concurrent creates, an unlucky create waited past the default busy timeout (5 s) and failed with `database is locked by another connection's write, and the busy timeout passed`. It was found by running the testbed's SEC-04 test ten times on SQLite (3 of 10 runs failed in its setup, which creates tenants 8 at a time). `SqlTenantRepository` now queues its own central access inside the process when the central database is SQLite: writes take an exclusive turn, first-come first-served, and every central read (lookups by id and by domain, which request identification uses, listings and domain reads) takes a shared turn, because in a rollback-journal mode a run of commits can starve reads as well. The queue is one per central connection name for the whole process, shared by every repository over that name. A test creates 50 tenants concurrently (`fifty_concurrent_creates_on_a_sqlite_central_database_all_succeed`; it failed 11 of 20 runs before the change). What is outside the queue still depends on SQLite's own busy handling: your application's other queries on the same file (sessions, cache, jobs), any other process, and a second connection name pointing at the same file. For that case:
  - Use WAL and a generous `busy_timeout` (milliseconds) in the central URL, for example `DATABASE_URL=sqlite://storage/central.sqlite?mode=rwc&journal_mode=wal&busy_timeout=30000`. WAL lets readers and the writer run side by side and shortens commits. The framework accepts `journal_mode`, `synchronous` and `busy_timeout` in a SQLite URL. Without them it opens a writable database file in WAL mode with a busy timeout of 5 seconds.
  - With several application processes sharing one central SQLite file, create tenants from one process, or use PostgreSQL.
  - Do not treat `synchronous=normal` as a fix: on its own it did not remove the failure.
  - On SQLite, do not call the repository (or anything that identifies a tenant, such as a request through `identify_tenant`) inside a central transaction of your own. Your transaction can hold SQLite's write lock while it waits for the queue's turn, and the writer holding that turn can be waiting on your lock. It resolves only when `busy_timeout` expires.
  - A write that is cancelled mid-transaction frees its turn before the rollback finishes, so the next writer may briefly meet SQLite's own busy handling, bounded by `busy_timeout`.

## Suspending and deleting

| Command | In code | What it does |
|---|---|---|
| `tenants:suspend <id>` | `Lifecycle::suspend` | A `ready` tenant becomes `suspended`. |
| `tenants:activate <id>` | `Lifecycle::activate` | A `suspended` tenant becomes `ready`. Then run `tenants:migrate --tenant <id>`: migrations released meanwhile were not applied to it. |
| `tenants:delete <id> --confirm=<id>` | `Lifecycle::delete` with `DeleteConfirmation::for_tenant` | A `failed`, `ready` or `suspended` tenant becomes `deleted`. **Its database is kept.** |
| `tenants:delete <id> --confirm=<id> --drop-database` | the same with `.drop_database()` | The database is removed too. Needs `TENANCY_ALLOW_DESTRUCTIVE=true`. |

Every other move is refused with a message naming the two statuses, and a tenant in `provisioning` with a conflict. None of these asks who you are: put your own authorization in front of code that calls `Lifecycle`.

### Where a suspended tenant is refused

| Path | Refused? |
|---|---|
| A request identified by `identify_tenant` | Yes: 403, or 503 with `TENANCY_SUSPENDED_STATUS=503`. The handler does not run. |
| A queued job or a scheduled task that uses `tenancy::run_active` | Yes. The work does not run. |
| `tenants:migrate` | Yes. With `--tenant` it exits 1; a run over every tenant prints `<id>: skipped (suspended)` and goes on. |
| Your own command that uses `tenancy::run_active` | Yes. |
| `tenancy::run` and `TenantMigrator::migrate` | **No.** They do not check the status. |

- **Jobs.** Store a `TenantRef` in the job and call `tenancy::run_active(&self.tenant, async { .. }).await??` in `handle`. A refusal is the job's error. A job runs once by default; with more tries, each attempt is gated again, and `Attempt::fail` ends it.
- **Scheduled tasks.** In a `schedule.call(..)` closure, call `run_active` for each tenant and skip `TenantSuspended`, `TenantUnavailable` and `TenantNotFound`. `schedule.command(..)` starts a new process, so that command must use `run_active` itself.
- **Central code can still read a suspended or deleted tenant**: `tenancy::central(async { repo.find(&id).await })`.
- `run_active` reads the row again on every call, never the lookup cache, whatever your record says. Inside one tenant's scope it refuses to switch to another; wrap it in `tenancy::central` to switch on purpose.

### Queued jobs

The job carries a `TenantRef` and enters the tenant itself:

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

Outside a request (a command, central code), read the tenant with `Inject<dyn TenantRepository>` and build the reference with `TenantRef::from(&tenant)`. The worker prints only `access refused` for a suspended tenant's job, without the tenant's id, and the job lands in `queue:failed`. Log the id in your job when operators need it.

### What suspending does not stop

The check is made when work **starts**.

- A tenant suspended or deleted after the check is not noticed by that request, job or task. Spawned tasks, open transactions and streams, and checked-out connections go on.
- Suspend and delete close the tenant's pool in the process that runs them. Running work there loses the database at its next query made by name, so **it can end half done**. A request that already passed the check can register the pool again. On SQLite that pool cannot create a file: a dropped database does not come back.
- Other processes keep their pools until those are idle. Restart them, or end the sessions on the database server, when revoking access must take effect at once.
- If the status write fails (a connection lost during the commit), the command reports the error, no event is sent and nothing is dropped. The write may have been committed: check with `tenants:list`.

### Deleting

- The row stays as a tombstone. **A deleted id is never used again**: `create` refuses it and `resume` does not continue it. Never delete a row of `tenants` by hand: tenantkit relies on a row staying with its id.
- **Its domains stay assigned to it**: they answer 404 (400 with `custom_domains()`), and no other tenant can take them. `remove_domain` answers `Ok(false)` and `add_domain` `DomainsFrozen` for a `deleted` tenant.
- Without `--drop-database` the database is kept, and you can drop it later with `tenants:delete <id> --confirm=<id> --drop-database`.
- **A database is dropped only when its marker matches the row.** Without a marker, with another one, or when it cannot be read, the drop is refused and the row and the database stay as they are. Deleting without the drop is still possible.
- The row becomes `deleted` **before** the database goes, so identification answers 404 and never a 500 on storage that is gone. If the drop then fails, the tenant stays `deleted` with its data: run the same command again. Two drops of the same tenant at once can end with a connection error for one of them although the database is gone: run it again.
- `TenantDeleted` listeners run after the row is written and **before** the database is dropped. A slow listener delays the drop. One that panics stops it: the tenant stays `deleted` with its database, and running the delete again with `--drop-database` works. The tenant's pool is closed in both cases.
- On PostgreSQL the drop ends the database's sessions (`DROP DATABASE ... WITH (FORCE)`). The server can refuse it (prepared transactions, a logical replication slot, a role that may not end a session): the tenant is then `deleted` with its database. SQLite can end nothing: a connection that is still open keeps reading the removed file.
- A drop inside a transaction on the central connection is refused: a rollback would bring the row back without its database. On SQLite do not call `Lifecycle` inside a central transaction of your own at all (see the queue above).
- Enable the drop for the one run only: set `TENANCY_ALLOW_DESTRUCTIVE=true` in the environment of the single process that drops, never in a committed env file, a test setup or a script. The confirmation and the variable guard against a slip; they do not authenticate anybody.
- Rare leftovers, to check by hand: a run that was taken over and is still alive can create an empty, unmarked database after the drop; a SQLite drop that failed half way can leave `<id>.sqlite-wal` or `-shm`, which a retry does not remove; a `tenants:migrate` that is running while its tenant is deleted fails.
- `Provisioning::destroy` is the drop half of this, for code that already uses it. It needs `TENANCY_ALLOW_DESTRUCTIVE=true` and a `DropConfirmation::for_tenant(&id)`, and also accepts a `pending` tenant. It drops a database only while the tenant's row is `deleted` (the call marks it `deleted` first). For an id without a row it marks, announces and drops nothing, also when the id is created while the call runs; with no database either, it returns `Ok`.

## The lookup cache

Off by default (`TENANCY_LOOKUP_CACHE_TTL=0`). Without it, identification asks the central database for every request: one indexed query, a join for a custom domain. Turn it on to take that load off the central database, not to make requests faster; a hit still costs a cache round trip and a decryption.

To turn it on you need:

- the `redis` feature of tenantkit and a `redis` cache store (`CACHE_STORE=redis`, or `TENANCY_LOOKUP_CACHE_STORE`). `memory` is accepted in `local` and `testing`, for one process. A build without the feature boots, but every cache operation fails;
- `APP_KEY`: entries are encrypted with it, so the store holds no readable status or tenant `data`;
- the provider's own `dyn TenantRepository`.

Boot checks the configured store by its kind. A driver you register under the name `redis` or `memory`, or a store you add to the `CacheManager` in code, replaces the built-in one, and boot cannot see that.

### What is cached, and what is not

Identification's two lookups, by id and by domain, including "no such tenant" (for `TENANCY_LOOKUP_CACHE_NEGATIVE_TTL`, and at most 1000 new misses in one such period, so made-up hosts cannot fill the store). Everything else reads the row: `tenancy::run_active`, `Lifecycle`, provisioning, the checks before a database is dropped, the commands and your own calls of the repository. A lookup inside a transaction on the central connection neither reads nor fills the cache.

### How it is invalidated

Every write through the bound `dyn TenantRepository` drops **all** cached lookups: create, add or remove a domain, a status change, a provisioning claim and its end. A write that takes access away (removing a domain, or a status change away from `ready`) also keeps identification off the cache for 60 seconds, from before the write. Inside your own central transaction the entries are dropped after the commit.

**After a change that does not go through that repository**, raw SQL for example, call `invalidate_lookups()` on the bound repository once the change is committed. Without it the old answer can be served for `TENANCY_LOOKUP_CACHE_TTL`.

### How stale an answer can be

| Case | What can still be stale |
|---|---|
| A write returns and the cache answered | Nothing: the next lookup sees it. |
| A write that takes access away, and the process dies, the call is cancelled, the last cache write fails or the database's answer to the commit is lost | Nothing, if the commit happened within 60 seconds of the start of the write. Else at most `TENANCY_LOOKUP_CACHE_TTL`. |
| The same, and Redis **evicts** the 60-second `hold` key meanwhile | At most `TENANCY_LOOKUP_CACHE_TTL`. |
| The cache cannot be written before such a write | Nothing, if the cache takes the write after it. Else at most `TENANCY_LOOKUP_CACHE_TTL`. |
| The second row, on **Redis Cluster** | At most `TENANCY_LOOKUP_CACHE_TTL`, even within the 60 seconds: the keys are on different nodes and are not read together, so a lookup can miss the `hold` key and still store the old row. |
| A write inside your transaction | Nothing once `commit()` returns `Ok`. Before it, the old row is the committed one. When the entries are not dropped after the commit, this is the second row, or for a change that only grants access the row on a lost last write. That happens when the process dies, when the application shuts down during `commit()`, or when `commit()` returns an `AfterCommitError` (an after-commit callback failed, and those registered after it did not run). **Call `invalidate_lookups()` after such a `commit()`.** |
| The transaction rolls back | Nothing changed. |
| The last cache write is lost after a change that only grants access (create, activate, add a domain) | Only refusals: unknown for at most the negative lifetime, not ready for at most `TENANCY_LOOKUP_CACHE_TTL`. |
| A writer that does not invalidate (a process with the cache off, an older release, raw SQL), or a Redis failover that loses the last writes | At most `TENANCY_LOOKUP_CACHE_TTL`. |

### When the cache is down

- A lookup asks the database. An outage never becomes "not found", never the central application and never another tenant.
- **A write is never refused** because of the cache: a tenant can always be suspended. The failure is logged at `error`, and cached lookups may serve the old state for at most `TENANCY_LOOKUP_CACHE_TTL` once the cache answers again.
- `tenants:suspend`, `tenants:activate` and `tenants:delete` drop the lookups once more after the change. When that fails they say that the change was saved, and exit 1. Run the same command again when the cache is back: it reports that nothing is left to change, drops the lookups and still exits 1.
- Code that calls `Lifecycle` or changes rows itself, and must know, calls `invalidate_lookups()` and handles `TenancyError::LookupCacheUnavailable` (503).
- A caller waits at most 2 seconds for each cache operation, and a call makes up to three of them. The worst delays a silent cache adds:

  | Call | Delay |
  |---|---|
  | A lookup whose read gets no answer | 2 seconds |
  | A lookup whose steps each answer just in time | just under 6 seconds |
  | `Lifecycle::suspend`, or `remove_domain` | 6 seconds |
  | `tenants:suspend` | 8 seconds |

- An operation that was given up on goes on in the background, for at most 30 seconds, until the framework's Redis response timeout (5 seconds by default) drops a connection that went silent. With the default, about three lookups take 2 seconds and the next ones are fast again. **If you turn that response timeout off, or set it to 30 seconds or more, a silent connection is never dropped**: every cache operation on it fails after 2 seconds until the connection closes.

### Operating it

- **Every process needs the same cache settings**: web, queue workers, the scheduler and the console. A process with the cache off does not invalidate. While a rolling deploy turns it on, changes made by old processes are seen after at most `TENANCY_LOOKUP_CACHE_TTL`.
- **Applications (and environments) that share a Redis database need different `CACHE_PREFIX` values.** With the same prefix and `APP_KEY` one would answer with the other's tenants.
- Every write drops everything, so a busy signup flow lowers the hit rate. Every write that takes access away turns the cache off for the whole fleet for 60 seconds.
- With the central database down, cached tenants keep passing identification until their entries expire.
- Somebody who can write to your Redis can replay entries your application wrote, for at most their lifetime. Entries cannot be forged or moved to another host or id.
- A request that already passed identification is not stopped by a suspend, with or without the cache. With `custom_domains()` this holds from the host gate on, for at most 1 second.
- The keys start with `tenantkit:lookup:v1:` and end in tenant ids and hosts. tenantkit logs neither, but the framework's `debug`-level cache events name keys.

## Migrations

- Central migrations (yours and the two from tenantkit) run with the framework's `migrate`. Tenant migrations run only through tenantkit: `tenants:create` runs them on the new tenant, `tenants:migrate` on existing ones.
- `tenants:migrate` runs **one tenant at a time** and **stops at the first failure**, exiting with status 1. Without `--tenant`, tenants that are not `ready` are skipped, a suspended one with a line saying so. With `--tenant <id>` for a tenant that is not `ready`, the command refuses and exits 1. Each tenant is read again just before its migration. Run it again after you fix the failure: finished tenants have nothing pending.
- Migrations on one tenant are serialised by a lock. On PostgreSQL it is an advisory transaction lock taken on a separate connection to the template database. That connection is held for the whole migration run of one tenant, so size `TENANCY_RESERVED_CONNECTIONS` for it. A PostgreSQL `idle_in_transaction_session_timeout` shorter than your longest tenant migration aborts the run, because the lock transaction sits idle while the migration works on the tenant's own connection. On SQLite the lock is a `.lock` file in the tenant directory.
- The lock times out after 30 seconds and the run fails with a conflict. The lock is released on success, error, panic and cancellation.
- tenantkit never rolls back migrations that already ran on other tenants. Fix the failing migration and run `tenants:migrate` again.
- New tenants get all tenant migrations. Do not edit a tenant migration after it has run on any tenant: add a new one.

## Connections

- Each tenant has its own pool, opened on its first query. The number of open tenant pools is capped **softly** (default 38). A pool with a request in flight is never closed to make room, so under load more pools can be open than the cap, and they drain back down at the next pool miss. The real bound is requests in flight times `TENANCY_POOL_MAX_CONNECTIONS`. The formula and examples are in [configuration.md](configuration.md).
- A tenant that is not used for `TENANCY_POOL_IDLE_TIMEOUT` seconds loses its idle connections.
- If the number of active tenants is larger than the cap, requests still succeed. Pools are closed and reopened as traffic moves between tenants, and each reopen costs a reconnect. Set `TENANCY_EXPECTED_ACTIVE_TENANTS` to get a boot warning (`CapacityBelowExpected`) when the cap is below your expected number.
- tenantkit does not read the database server's `max_connections`. You tell it with `TENANCY_SERVER_MAX_CONNECTIONS`. If you set it too high, the server runs out of connections under load.
- A connection's tenant is checked against a fingerprint of its target, so a pool is never reused for a different database. A tenant that resolves to the central database is refused. For PostgreSQL the fingerprint covers the whole connection URL (host, port, user, password, database, `sslmode`, the TLS file paths, `options` and every other parameter). TLS files are compared by path: after you replace a file at the same path, call `forget` (see below).
- A target that was resolved before a newer registration or a `forget` of the same tenant is never registered; it is resolved again. If it keeps changing, the request fails with `connection registry error: the tenant's connection target kept changing while it was resolved`.
- `laravel-rust` 0.5 ignores a `hostaddr` parameter in the URL: the connection goes to `host`. Do not rely on `hostaddr`.
- `laravel-rust` 0.5 does not read the `PG*` environment variables (`PGUSER`, `PGDATABASE` and so on) to connect, so put the user and the database in the URL. A URL without a user connects as `postgres`.

### Forgetting, eviction and replacement

`ConnectionRegistry::forget(&id)` removes a tenant's pool. Call it before you drop or replace a tenant's database, and after you change its credentials or a TLS file. A pool is also removed when it is evicted to make room, and replaced when the tenant's target changes. In all three cases the old pool is **retired**:

- A handle you kept (`db::connection("tenant:<id>")`, or a clone of it) fails from then on. It does not reconnect, also not for the framework's retry after a lost connection. Take a handle inside the tenant's scope, use it, and drop it. A task started with `tenancy::spawn` holds no lease, so its tenant's pool can be evicted under it.
- PostgreSQL and MySQL/MariaDB: the handle cannot take a pooled connection or open a new one, even after `disconnect()`. To do this, tenantkit puts a password provider on each tenant connection. It gives the configured password until the pool is retired. The central and template connections are not touched.
- SQLite has no login, so one thing gets through: your own code calling `disconnect()` on an old handle opens the old file again. Do not do that.
- Never call `db::purge` on a tenant connection, or register one yourself under a `tenant:<id>` name, on any database. It detaches the handles already taken from the fence: they keep their idle connections to the old target after `forget`.

What is **not** fenced:

- **Work already on a connection.** A running statement, a stream and an open transaction finish on the old target. The client cannot stop them. After rotating credentials or revoking access, end the tenant's sessions on the database server (on PostgreSQL, `pg_terminate_backend`; dropping a database with `WITH (FORCE)`, as `destroy` does, ends them).
- **Other processes.** `forget` acts on the process that calls it. Another instance replaces its pool only when it sees a different fingerprint on its next use of the tenant. It does not notice a database that was dropped and created again with the same target. Restart the other instances, or call `forget` in each of them.

Side effects you can see:

- A query that races a rotation or an eviction can fail with a closed-pool or retired-connection error.
- After a replacement, a request that entered the tenant before it no longer protects the new pool from eviction. Under capacity pressure its next query can fail with `database connection ... isn't defined`.
- A replacement keeps the framework's connection identity, so a query made by name inside a transaction opened before it stays on the old connection. After `forget` or an eviction the identity is new, and such a query runs outside that transaction, on the new pool.

A custom `TargetResolver` must never go back in time (a later call never returns older data than an earlier one), and its connection settings must be ones tenantkit can fence: no `read` or `write` endpoint given as a URL. A custom `ConnectionSink` must retire what it removes or replaces, which forwarding to the `DatabaseManager` does.

### How tenant SQLite files are opened

tenantkit gives the framework only the path of a tenant's SQLite file (`SqliteOptions::new().filename(..).create_if_missing(false)`) and leaves `journal_mode` and `synchronous` unset (`laravel-rust-core` 0.5.0, `config/database.rs` lines 1105-1106). The framework therefore opens the writable file in WAL mode (`laravel-rust-database` 0.5.0, `db/driver/sqlite.rs` lines 437-439) with `synchronous=NORMAL` (line 446). A power loss or an operating system crash (not a crash of your application) can then lose a tenant's last commits. Tenant files cannot override this in this version. The central connection can: put `synchronous=full` in its SQLite URL, for example `DATABASE_URL=sqlite://storage/central.sqlite?mode=rwc&synchronous=full` (the framework reads the parameter in `db/driver/options.rs`, `parse_sqlite_url`).

### A lost connection is retried once

When a connection drops during a query outside a transaction, `laravel-rust` 0.5 reconnects and runs the query once more, writes included. The retry uses the same connection handle, so it reaches the same database, never another tenant's or the central one. A handle whose pool was retired in the meantime does not reconnect (see above): the retry returns an error. Your tenant writes outside a transaction can then be applied twice: protect a write that must not repeat with a unique index, as the framework's upgrade guide says. The same holds for a tenant migration that takes `&Connection`. tenantkit's own writes are not applied twice: tenant and domain rows are inserted in transactions, which are not retried; creating a PostgreSQL database that already exists counts as done; and a drop uses `IF EXISTS`. A status change also runs in a central transaction and is not retried: a lost connection returns an error. If the connection dropped during the commit, the change may have been applied: check with `tenants:list`, and repair a tenant left in `provisioning` as described under "Provisioning". This section is a reading of the framework's and tenantkit's code: SQLite cannot report a lost connection, so no test loses one. A test does check that a status change is made in a transaction.

## Database-backed services that you must pin yourself

tenantkit checks the default queue, the default cache store and sessions (see [configuration.md](configuration.md)). It does **not** check any of these. If you use one with the `database` driver, set it to the central connection by name, or its rows land in a tenant's database:

- failed jobs (`DB_QUEUE_FAILED_CONNECTION`);
- job batches (`queue.batches.connection`, in code);
- a `database` cache store that is not the default store (`DB_CACHE_CONNECTION`);
- feature flags and workflows (`DB_FEATURE_CONNECTION`, `DB_WORKFLOW_CONNECTION`).

The same goes for any framework component or package you add that stores data through the default connection.

Job batches have no variable. Set them in a config section, for example `src/config/queue.rs` (add `mod queue;` to `src/config/mod.rs`):

```rust,ignore
use laravel::config::queue::Queue;
use laravel::config::{self, Env};

#[config::section]
fn queue(env: &Env) -> Queue {
    let mut queue = Queue::from_env(env);
    // The central connection.
    queue.batches.connection = env.get("DB_CONNECTION");
    queue
}
```

## Upstream coupling

tenantkit depends on `laravel-rust` and `laravel-rust-database` at `>=0.5, <0.6`. It relies on a few upstream details that the framework does not promise as public API:

- `Migrator` (from `laravel-rust-database`'s `db::migrations`), to run the tenant set on a tenant's connection, and the `identifier` module, to quote database names.
- `MigrationsInternals::by_name`, a framework-only trait that `laravel-rust` does not re-export, to refuse a tenant set that was also registered on the application.

If a later 0.5.x release changes one of them, tenantkit may stop compiling or its boot check may stop working. Pin your `laravel-rust` version and upgrade it together with tenantkit. A tenantkit release will state which `laravel-rust` versions it was tested with.

The tested versions are the ones in the repository's `Cargo.lock`.

## Before you go to production: checklist

1. `TENANCY_CENTRAL_DOMAINS` lists your central hosts. `APP_DEBUG=false`.
2. `DB_CONNECTION` is the central connection; the queue, cache and session variables are pinned (see configuration).
3. Failed jobs, batches and any other database-backed service are pinned to the central connection.
4. Custom domains: `custom_domains()` is called, you verify ownership before `tenants:domain add`, and nothing is prepended before the gate. No `trust_hosts(["*"])` of your own.
5. Your proxy overwrites `X-Forwarded-Host` and the proxy's address is in `trust_proxies`.
6. `TENANCY_SERVER_MAX_CONNECTIONS`, `TENANCY_RESERVED_CONNECTIONS` and `TENANCY_INSTANCES` match your servers. Boot logs no `CapacityBelowExpected` warning.
7. Your tables do not collide with `tenants` and `domains`.
8. Tenant data in cache keys, queued jobs and file paths is separated by your own code. Jobs and scheduled tasks enter a tenant with `tenancy::run_active`.
9. `TENANCY_ALLOW_DESTRUCTIVE` stays `false` except while you drop a tenant's database.
10. You have tested a tenant create, a tenant migration and a recovery from `provisioning` on a copy of your setup.
11. With header or path identification: every tenant route has authentication and then `identify_tenant`, your authorizer denies a non-member, and `TENANCY_ALLOW_UNAUTHORIZED_UNTRUSTED_RESOLVERS_IN_DEV` is unset.
12. With the lookup cache on: every process has the same `TENANCY_LOOKUP_CACHE_*` settings, the `CACHE_PREFIX` is this application's own, and code that changes `tenants` or `domains` with raw SQL calls `invalidate_lookups()`.

## Known gaps in this guide

- Behaviour on MySQL and MariaDB is not documented because it is not supported.
- The recovery statement was run on SQLite only.
- The cancellation behaviour of `Provisioning::create` is read from the code and has no test.
- Behaviour with a connection pooler in front of PostgreSQL (for example transaction pooling) was not tested.
