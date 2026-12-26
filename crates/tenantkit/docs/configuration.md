# Configuration reference

Everything tenantkit reads from the environment, the framework variables it checks, how to size the connection budget, and every error that can stop boot.

tenantkit reads its settings from the environment when the application starts. A value that does not parse (for example `TENANCY_INSTANCES=two`) stops the application with the framework's `the environment is invalid` error, which names the variable. The defaults below are the ones in `TenancyConfig`.

## `TENANCY_*` variables

| Variable | Type | Default | Meaning | Example |
|---|---|---|---|---|
| `TENANCY_CENTRAL_CONNECTION` | connection name | the default connection (`DB_CONNECTION`) | The connection that holds the `tenants` and `domains` tables and your central data. The default connection must be this one. | `postgres` |
| `TENANCY_TEMPLATE_CONNECTION` | connection name | the central connection | The connection tenant databases are modelled on, and the one used to create and drop them. On PostgreSQL it must be configured with a URL. | `template` |
| `TENANCY_CENTRAL_DOMAINS` | comma-separated hosts | none | Hosts that serve your own application. A request whose host is exactly one of these is central. Required unless `TENANCY_INSTALL_MIDDLEWARE=false`. | `app.example.com,admin.example.com` |
| `TENANCY_SHARED_HOSTS` | comma-separated hosts | none | Hosts that serve tenants named by a header or a path, never by the host itself. A shared host may be under a central domain but may not be one. See "Shared hosts" in [limits-and-operations.md](limits-and-operations.md). | `api.example.com` |
| `TENANCY_POOL_MAX_CONNECTIONS` | integer | `2` | Maximum connections in each tenant's pool. | `2` |
| `TENANCY_POOL_IDLE_TIMEOUT` | seconds | `60` | How long an idle tenant connection stays open. | `60` |
| `TENANCY_MAX_ACTIVE_POOLS` | integer | computed from the budget (38 with the defaults) | Cap on tenant pools open at once. It is soft (see below). `0` counts as `1`. | `40` |
| `TENANCY_SERVER_MAX_CONNECTIONS` | integer | `100` | The database server's `max_connections`. tenantkit does not read it from the server; you tell it. | `200` |
| `TENANCY_RESERVED_CONNECTIONS` | integer | `3` | Server connections kept away from tenant pools. | `13` |
| `TENANCY_INSTANCES` | integer | `1` | Application instances that share the server. | `2` |
| `TENANCY_EXPECTED_ACTIVE_TENANTS` | integer | unset | If set and larger than the capacity, boot logs a `CapacityBelowExpected` warning. It changes nothing else. | `60` |
| `TENANCY_SQLITE_DIRECTORY` | path | `tenants` | Where SQLite tenant files live. A relative path is under the application's `storage/` directory (default `storage/tenants/`); an absolute path is used as given. Boot creates the directory. | `tenants` |
| `TENANCY_ALLOW_DESTRUCTIVE` | boolean | `false` | Lets `tenants:delete --drop-database` (`Lifecycle::delete`, `Provisioning::destroy`) drop a tenant's database. With `false` the drop is refused. | `false` |
| `TENANCY_SUSPENDED_STATUS` | `403` or `503` | `403` | The HTTP status a `suspended` tenant is answered with. Any other value stops boot (`SuspendedStatusInvalid`). | `503` |
| `TENANCY_INSTALL_MIDDLEWARE` | boolean | `true` | Whether the provider installs the identification middleware. With `false` nothing identifies tenants: every request runs in no scope and your application owns identification. A gated application never gets the global middleware (see "Header and path identification"). | `true` |
| `TENANCY_ALLOW_UNAUTHORIZED_UNTRUSTED_RESOLVERS_IN_DEV` | boolean | `false` | **Local development and tests only.** Lets header and path resolvers run without an authorizer, so any client can pick any tenant. It works only when `APP_ENV` is `local` or `testing`. With an authorizer it does nothing. | `false` |
| `TENANCY_LOOKUP_CACHE_TTL` | seconds | `0` (off) | How long identification may answer from the tenant lookup cache; at most `3600`. It is also the longest a stale answer can live when an invalidation is lost. Read "The lookup cache" in [limits-and-operations.md](limits-and-operations.md) before you turn it on; `30` is a reasonable start. | `30` |
| `TENANCY_LOOKUP_CACHE_NEGATIVE_TTL` | seconds | `5` | How long "there is no such tenant" is cached; at most `60`, `0` caches no misses, and never longer than `TENANCY_LOOKUP_CACHE_TTL`. | `5` |
| `TENANCY_LOOKUP_CACHE_STORE` | cache store name | the default store (`CACHE_STORE`) | The store of the lookup cache. It must be a `redis` store; `memory` is accepted only when `APP_ENV` is `local` or `testing`. | `redis` |

Notes on single variables:

- **`TENANCY_TEMPLATE_CONNECTION`.** Leave it unset unless the central database cannot create databases. When it is set, the central connection and the template are different databases, and tenantkit refuses any layout in which a tenant could reach either of them. With SQLite the tenant directory must not contain the central or the template file; boot refuses it. With PostgreSQL a tenant id whose database name `tenant_<id>` equals the central or template database name is unusable: that tenant is refused when it is created or entered, not at boot.
- **`TENANCY_CENTRAL_DOMAINS`.** Entries are bare host names: lower-cased, one trailing dot dropped. An entry with a port, scheme, wildcard or underscore, or any other invalid host name, makes the identification service fail to build, and boot stops with `MiddlewareServiceUnavailable`, but only while the middleware is installed (`TENANCY_INSTALL_MIDDLEWARE=true`); the error log names the variable and the position of the entry, never its value.
- **`TENANCY_SHARED_HOSTS`.** Bare host names, as above. An invalid entry or a central one stops boot (`SharedHostInvalid`, `SharedHostIsCentral`), with and without the middleware.
- **Custom domains** have no variable: call `custom_domains()` on the provider ("Trusted hosts and custom domains" in [limits-and-operations.md](limits-and-operations.md)).
- **`TENANCY_INSTALL_MIDDLEWARE=false`.** The provider still registers every service and the commands. Boot no longer requires central domains; with none it logs the `NoCentralDomains` warning.
- **`TENANCY_ALLOW_DESTRUCTIVE`.** Guards every drop of a tenant's database. Deleting a tenant and keeping its database does not need it (see "Suspending and deleting" on the limits page).
- **`TENANCY_ALLOW_UNAUTHORIZED_UNTRUSTED_RESOLVERS_IN_DEV`.** `APP_ENV` unset means `production`, and every other name (`staging`, `preview`) counts as production too: boot fails there whether the flag is set or not. In `local` and `testing` boot logs the `UnauthorizedUntrustedResolvers` warning every time.

## Header and path identification

By default the tenant comes from the request host, which the framework and your proxy check. You can also let a request name its tenant in a header or in the first path segment. A client writes both, so tenantkit treats them as **claims** that an authorizer must allow.

```rust,ignore
TenancyServiceProvider::new(tenant_migrations())
    .header_resolver("x-tenant", 10)   // priority; the host resolvers have 0
    .path_resolver(20)                 // routes under /{tenant}: the first segment
    .authorizer(Arc::new(Members))     // required
```

**A claim needs a host that is not central.** A central host ignores headers and paths: with `TENANCY_CENTRAL_DOMAINS=app.example.com`, the request `https://app.example.com/acme/projects` is central. Serve claims from a host of their own, such as `api.example.com`, and list it in `TENANCY_SHARED_HOSTS`. That is required for a host under a central domain (else it is read as a tenant's subdomain) and with `custom_domains()` (else the host gate answers 400).

An authorizer answers `Allow`, `Deny` (403) or `Unauthenticated` (401). This one reads a membership table in the central database:

```rust,ignore
pub struct Members;

impl Authorizer for Members {
    fn authorize<'a>(
        &'a self,
        request: &'a mut Request,
        tenant: &'a Tenant,
    ) -> tenantkit::util::BoxFuture<'a, Result<Authorization, TenancyError>> {
        Box::pin(async move {
            let Some(user) = request.user::<User>().await? else {
                return Ok(Authorization::Unauthenticated);
            };
            let (user_id, tenant_id) = (user.id, tenant.id.as_str());
            let found = db::query!(
                "SELECT COUNT(*) FROM tenant_user WHERE user_id = {user_id} AND tenant_id = {tenant_id}"
            )
            .scalar::<i64>()
            .await?;
            Ok(if found.unwrap_or(0) > 0 {
                Authorization::Allow
            } else {
                Authorization::Deny
            })
        })
    }
}
```

**The application is then gated: the provider installs no global middleware.** You attach `identify_tenant` to every tenant route, **after** authentication, because a global middleware runs before the session and cannot know who is asking:

```rust,ignore
route
    .prefix("/{tenant}")
    .middleware((Authenticate, identify_tenant))
    .group(|route| {
        route.get("/projects", projects).middleware(tenant_only);
    });
route.get("/plans", plans).middleware((identify_tenant, central_only));
```

- This holds for host-identified tenants too. Adding a header or path resolver to a host-only application turns the global middleware off, so every existing tenant route needs the route middleware.
- **A route without `identify_tenant` has no tenant.** Its default connection is the central database, and an unknown host is not a 404 there. Start tenant handlers with `tenancy::current()?`, so such a route fails instead of reading central tables.
- **The path is read only on a route whose pattern starts with `/{tenant}`**, such as `prefix("/{tenant}")`, its group fallback included. `/api/{tenant}/..` is not read (API routes get the `/api` prefix by default), and neither are `{account}`, `{tenant?}` or the root fallback. A path tenant declared any other way is not resolved, and a tenant whose id equals a route segment claims nothing on that route.
- **With a path resolver, `identify_tenant` must be route middleware.** Installed as global middleware it runs before routing, so every request for a non-central host is a 500 (`PathWithoutRoute`).
- `tenant_only` and `central_only` are optional route middleware that answer 404 outside their scope. They go after `identify_tenant`; see "Route middleware" in [limits-and-operations.md](limits-and-operations.md).
- The authorizer runs in the central scope, before the tenant's scope is entered. It is asked on every request; nothing is cached.
- It is **not** asked for a tenant that the host named (also when a header or path names the same one). Add `.authorize_trusted_resolutions()` to ask for those too, which gates the application even without a header or path resolver.
- With `ResolverChain` built by hand, use `ResolverChain::builder()`; `ResolverChain::try_new` still takes only trusted resolvers.

## Connections the boot checks require

Inside a tenant request the default connection is the tenant's database. Anything that stores data "on the default connection" would store it in the tenant's database. The boot checks refuse to start unless the components below, **when they use the `database` driver**, name the central connection explicitly. A check passes only when the variable equals the central connection's name. An unset variable does not pass, because "unset" means the default connection at the time of the call.

| Check | Variable | Applies when |
|---|---|---|
| Default connection | `DB_CONNECTION` | always: it must equal the central connection |
| Queue | `DB_QUEUE_CONNECTION` | the default queue connection (`QUEUE_CONNECTION`, which defaults to `database`) is a `database` queue |
| Cache | `DB_CACHE_CONNECTION` | the default cache store (`CACHE_STORE`) is a `database` store, or a `failover` store with a `database` store anywhere in its chain |
| Cache locks | `DB_CACHE_LOCK_CONNECTION` | a checked `database` cache store sets it: it must then be the central connection. Leave it unset to follow the store's own connection. |
| Sessions | `SESSION_CONNECTION` | `SESSION_DRIVER=database` |

A `sync`, `memory`, `redis` or `cookie` driver needs no pin. The failover chain is followed to any depth; each store is checked once, so a cycle ends.

These are **not** checked, and tenantkit cannot pin them for you. If you use them, point each at the central connection yourself:

| Component | Variable or setting |
|---|---|
| Failed jobs | `DB_QUEUE_FAILED_CONNECTION` (`queue.failed`) |
| Job batches | `queue.batches.connection` (set in code, no variable; the code is in "Database-backed services that you must pin yourself" in [limits-and-operations.md](limits-and-operations.md)) |
| A `database` cache store that is not the default store | `DB_CACHE_CONNECTION` |
| Feature flags (`FEATURE_STORE` defaults to `database` when the framework's `database` feature is on) | `DB_FEATURE_CONNECTION`, or `FEATURE_STORE=memory` |
| Workflows (`WORKFLOW_STORE` defaults to `database`) | `DB_WORKFLOW_CONNECTION`, or `WORKFLOW_STORE=memory` |

Check any other framework component you enable the same way: if it stores data through the default connection, it will use the tenant's database inside a tenant request.

## The connection budget

Every tenant has its own connection pool, and a pool is opened lazily on the tenant's first query. The server has a fixed number of connections, so tenantkit keeps at most `capacity` tenant pools open and closes the least recently used idle one when it needs room.

```text
capacity = floor( 0.8 * (server_max - reserved) / (instances * per_tenant) )
```

Computed with integers as `(8 * (server_max - reserved)) / (10 * instances * per_tenant)`. `server_max` is `TENANCY_SERVER_MAX_CONNECTIONS`, `reserved` is `TENANCY_RESERVED_CONNECTIONS`, `instances` is `TENANCY_INSTANCES` and `per_tenant` is `TENANCY_POOL_MAX_CONNECTIONS`. The subtraction saturates, `instances` and `per_tenant` count as at least 1, and the result is never below 1. `TENANCY_MAX_ACTIVE_POOLS`, when set, replaces the result.

Worked example with the defaults (`server_max = 100`, `reserved = 3`, `instances = 1`, `per_tenant = 2`):

```text
8 * (100 - 3) / (10 * 1 * 2) = 776 / 20 = 38.8, so capacity = 38
```

For several instances, set `TENANCY_INSTANCES` to the number of application processes that connect to the same server. Each one keeps up to `capacity` pools, so the formula divides the budget by it:

| Instances | `server_max` | `reserved` | `per_tenant` | Capacity |
|---|---|---|---|---|
| 1 | 100 | 3 | 2 | 38 |
| 2 | 100 | 3 | 2 | 19 |
| 4 | 100 | 3 | 2 | 9 |
| 1 | 500 | 3 | 2 | 198 |

The 38, 19 and 198 rows are asserted by a unit test of `ConnectionBudget`. The 9 row and the table below were computed from the formula with a script, not asserted by a test.

What the formula does not count:

- **The central pool.** Each instance also holds a pool on the central database. The framework's default for a connection is 10 (`DB_MAX_CONNECTIONS`). The 20% headroom (the 0.8 factor) absorbs it with one instance, but not with four: 4 instances * 9 pools * 2 connections = 72, plus 4 * 10 central connections = 112, more than 100. To count the central pools, add `instances * DB_MAX_CONNECTIONS` to `TENANCY_RESERVED_CONNECTIONS`. With the defaults that gives:

  | Instances | `reserved` | Capacity |
  |---|---|---|
  | 1 | 13 | 34 |
  | 2 | 23 | 15 |
  | 4 | 43 | 5 |

  A small capacity is correct, not a bug: a stock PostgreSQL server with 100 connections serves few tenants at once. Raise the server's `max_connections`, use a connection pooler in front of it, or lower `TENANCY_POOL_MAX_CONNECTIONS`.
- **Migration and provisioning.** Creating a tenant, dropping one and running its migrations use an extra connection to the template database, held for the length of the operation (see the limits page). Keep `TENANCY_RESERVED_CONNECTIONS` large enough for the operations you run in parallel.
- **Work in flight.** The cap is soft. A pool with a request in flight is never closed to make room, so under load more than `capacity` pools can be open. They drain back down at the next pool miss. The real bound is the number of requests in flight times `per_tenant`. When this happens tenantkit logs `tenant connection registry over capacity; every pool has work in flight`. A pool that is closed to make room is retired: a handle kept past its request fails with an error instead of reconnecting (see "Forgetting, eviction and replacement" in [limits-and-operations.md](limits-and-operations.md)).

When active tenants outnumber the capacity, requests still succeed. Pools are closed and reopened as requests alternate, and each reopen costs a reconnect on the next query. Set `TENANCY_EXPECTED_ACTIVE_TENANTS` to the number you expect to be active at once to get a boot warning when the capacity is below it.

## Boot errors

`Application::boot()` returns the first failing check. The error is a `TenancyError::Boot(BootCheckError)`: `error.downcast_ref::<TenancyError>()` on the returned error gives it. `serve` refuses to bind a port, and every console command exits with status 1 and prints:

```text
booting `tenantkit::provider::TenancyServiceProvider` failed: <the text below>
```

The checks run in the order of this table. No error text contains a connection URL, a password or the value of an environment variable.

| Variant | Text | Cause and fix |
|---|---|---|
| `CentralConnectionMissing` | the central connection `{name}` is not defined in the database configuration; define it, or set DB_CONNECTION (or TENANCY_CENTRAL_CONNECTION) to a connection that is defined | The central connection name (from `TENANCY_CENTRAL_CONNECTION`, or else the default connection) is not in your database configuration. Fix the name or define the connection. |
| `DefaultConnectionNotCentral` | the default database connection is `{default}` but the central connection is `{central}`; set DB_CONNECTION={central} | `DB_CONNECTION` and the central connection differ. Make them the same: set `DB_CONNECTION` to the central connection, or drop `TENANCY_CENTRAL_CONNECTION`. |
| `QueueConnectionNotCentral` | the database queue connection `{queue}` must set DB_QUEUE_CONNECTION={central} explicitly (found {found:?}) | The default queue is a `database` queue that is not pinned. Set `DB_QUEUE_CONNECTION` to the central connection, or use another queue driver (`QUEUE_CONNECTION=sync`, `redis`). |
| `CacheConnectionNotCentral` | the database cache store `{store}` must set DB_CACHE_CONNECTION={central} explicitly (found {found:?}) | The default cache store, or a store in its failover chain, is a `database` store that is not pinned. Set `DB_CACHE_CONNECTION`, or use `CACHE_STORE=memory` or `redis`. |
| `CacheLockConnectionNotCentral` | the database cache store `{store}` keeps its locks on `{found}`; set DB_CACHE_LOCK_CONNECTION={central} or leave it unset | A database cache store keeps its locks on another connection. Set `DB_CACHE_LOCK_CONNECTION` to the central connection or remove it. |
| `SessionConnectionNotCentral` | the database session driver must set SESSION_CONNECTION={central} explicitly (found {found:?}) | `SESSION_DRIVER=database` without `SESSION_CONNECTION`. Set it to the central connection, or use another session driver. |
| `TenantMigrationsRegisteredOnApp` | tenant migrations are registered on the application ({names:?}); keep them out of the central migrations (`with_migrations` and the central `migrations!` directory) and pass them only to TenancyServiceProvider::new | The tenant migration set was also given to `with_migrations`. Remove it there; keep it in `TenancyServiceProvider::new`. |
| `TemplateConnectionUnusable` | the template connection `{name}` is not usable for tenant provisioning: {reason}; see configuration.md, "Boot errors", for the fix of each reason | See the reasons below. |
| `CentralDomainsMissing` | no central domain is configured; set TENANCY_CENTRAL_DOMAINS to the comma-separated hosts that serve the central application (TENANCY_INSTALL_MIDDLEWARE=false is only for an application that identifies tenants itself) | The middleware is installed but no host could be central. Set `TENANCY_CENTRAL_DOMAINS`. |
| `SharedHostInvalid` | TENANCY_SHARED_HOSTS entry {position} is not a valid domain name; use bare host names without port, scheme or wildcard | Fix the entry at that position (counted from 1). |
| `SharedHostIsCentral` | TENANCY_SHARED_HOSTS entry {position} is also in TENANCY_CENTRAL_DOMAINS; a host is central or shared, not both | Take the host out of one of the two lists. |
| `AuthorizerMissing` | no authorizer is configured, but identification needs one (untrusted resolvers: {resolvers:?}; it is also needed by authorize_trusted_resolutions); register one with TenancyServiceProvider::authorizer (only in the local and testing environments, TENANCY_ALLOW_UNAUTHORIZED_UNTRUSTED_RESOLVERS_IN_DEV=true lets untrusted resolvers run without one) | A header or path resolver, or `authorize_trusted_resolutions`, is configured without an authorizer. Register one with `.authorizer(..)`. |
| `SuspendedStatusInvalid` | TENANCY_SUSPENDED_STATUS must be 403 or 503; set it to one of the two, or leave it unset for 403 | The variable is another number. A value that is not a number stops startup earlier, in the framework's own configuration check. |
| `MiddlewareServiceUnavailable` | the identification middleware or the host gate needs the `{service}` service, which could not be built; the cause is in the error log line just before this one, and the usual causes are an invalid TENANCY_CENTRAL_DOMAINS entry and, with header identification, an invalid header resolver name (see configuration.md, "Boot errors") | A service the middleware or the host gate needs failed to build (`host gate` is checked whenever `custom_domains()` is called). The cause is in the error log line just above, with credentials and SQL removed. The usual cause is an invalid `TENANCY_CENTRAL_DOMAINS` entry. In a gated application, also check the name given to `header_resolver`: it must be a valid HTTP header name. |
| `LookupCacheTtlInvalid` | TENANCY_LOOKUP_CACHE_TTL must be at most 3600 seconds and TENANCY_LOOKUP_CACHE_NEGATIVE_TTL at most 60 seconds | A lifetime of the lookup cache is out of range. Lower it. |
| `LookupCacheStoreRefused` | the cache store `{store}` cannot hold tenant lookups: set TENANCY_LOOKUP_CACHE_STORE to a `redis` store (`memory` is accepted only when APP_ENV is local or testing), or set TENANCY_LOOKUP_CACHE_TTL=0 | The store is not defined, or is a `database`, `failover`, `discard` or custom store (a tenant-scoped store among them), or `memory` outside `local` and `testing`. |
| `LookupCacheKeyMissing` | the tenant lookup cache encrypts its entries and needs APP_KEY; set it, or set TENANCY_LOOKUP_CACHE_TTL=0 | The application has no key. |
| `LookupCacheRepositoryUnfenced` | the tenant lookup cache needs the provider's repository, which invalidates it on every write; remove the application's own `dyn TenantRepository` binding, or set TENANCY_LOOKUP_CACHE_TTL=0 | The application binds its own repository, whose writes would not invalidate the cache. |

`{found:?}` prints `None` when the variable is unset. The queue, cache and session variables must equal the central connection's name; the name is not checked against anything else.

Reasons you can see in `TemplateConnectionUnusable`:

| Reason | Fix |
|---|---|
| `a PostgreSQL template must be configured with a URL, see the quickstart` | Configure the connection with `DATABASE_URL` (or `ConnectionConfig::new(url)`), not with typed `PostgresOptions`. |
| `configuration error: the central connection's settings cannot be read, ...` | A PostgreSQL central connection with typed options, in a build that has the framework's PostgreSQL driver but not tenantkit's `postgres` feature. Enable that feature, or configure the central connection with a URL. |
| `configuration error: the template or central connection has a read or write endpoint given as a URL; ...` | A URL in `read` or `write` replaces the connection's own URL, so tenantkit cannot tell which database it reaches. Give the endpoint as host addresses (`host` or `host:port`, which keep the database and the credentials), or remove it. This also applies to `DB_WRITE_URL`, which is always a URL, and to `DB_READ_HOSTS` entries that contain `://`. |
| `MySQL and MariaDB are not supported yet; use PostgreSQL or SQLite` | Use PostgreSQL or SQLite. MySQL and MariaDB are not provisioned yet. |
| `the connection is not defined or its driver is not compiled in` | `TENANCY_TEMPLATE_CONNECTION` names a connection that does not exist, or the tenantkit feature for its driver is off. |
| `connection registry error: the tenant directory must not contain the template or central database file; move TENANCY_SQLITE_DIRECTORY or the SQLite database file` | The SQLite central or template file sits inside `TENANCY_SQLITE_DIRECTORY`. Move one of them. |
| `connection registry error: the tenant directory could not be prepared; check TENANCY_SQLITE_DIRECTORY and the directory's permissions` | Boot could not create or resolve the tenant directory. Check the path and its permissions. |
| `configuration error: ...the template connection URL is not valid`, `...must use the postgres or postgresql scheme`, `...must have the form postgres://host/database` | Fix the PostgreSQL URL. |

## Boot warnings

Warnings are logged at `warn` level and never stop boot.

| Warning | When | Text logged |
|---|---|---|
| `NoCentralDomains` | `TENANCY_CENTRAL_DOMAINS` is empty and `TENANCY_INSTALL_MIDDLEWARE=false` | no central domain is configured (TENANCY_CENTRAL_DOMAINS): no host is served as the central application |
| `UnauthorizedUntrustedResolvers` | header or path resolvers run without an authorizer: `APP_ENV` is `local` or `testing` and `TENANCY_ALLOW_UNAUTHORIZED_UNTRUSTED_RESOLVERS_IN_DEV=true` | untrusted resolvers run without an authorizer, so any client can pick any tenant (TENANCY_ALLOW_UNAUTHORIZED_UNTRUSTED_RESOLVERS_IN_DEV, for development only) (with a `resolvers` field) |
| `LookupCacheProcessLocal` | the lookup cache is on a `memory` store (`local` or `testing`) | the tenant lookup cache is on a memory store, which other processes do not see: use it with one process only |
| `CapacityBelowExpected` | `TENANCY_EXPECTED_ACTIVE_TENANTS` is larger than the capacity | the tenant pool capacity is below the expected number of active tenants; raise TENANCY_MAX_ACTIVE_POOLS or the connection budget (with `capacity` and `expected` fields) |

## Where the settings are read

- In a console command, take `Section<TenancyConfig>` as a parameter, as `tenants:create` does.
- `TenancyConfig::budget()` returns the `ConnectionBudget`, and `TenancyConfig::capacity()` the effective capacity.
