# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Changed

- **Breaking:** `TenancyConfig` has a new field, `shared_hosts`, so code that builds it with a struct literal must set it.
- **Breaking:** `TenancyError` has the new variants `DomainsFrozen` (409), `DomainNotOwned` (404) and `HostUnchecked` (500), and `BootCheckError` `SharedHostInvalid` and `SharedHostIsCentral`, which matters to a `match` without a wildcard arm. The text of `MiddlewareServiceUnavailable` names the host gate too.
- **Breaking:** `TenantRepository::add_domain` of the SQL repository refuses a `deleted` tenant (`TenancyError::DomainsFrozen`), and a custom repository should too.
- With `custom_domains()` only: a host that nobody vouches for is **400**, not 404 or served. That covers unknown hosts and subdomains, names two or more labels below a central domain, `deleted` tenants' hosts, unlisted `www`, IP and `localhost` hosts and hosts with a trailing dot, on unmatched routes, public files and preflight requests too, and in `local` and `testing` as well. See "Trusted hosts and custom domains" in `limits-and-operations.md`. Without the call, no request is answered differently, except through `TENANCY_SHARED_HOSTS`.
- **Breaking:** the path resolver reads a tenant only on a route whose pattern starts with `/{tenant}`, such as a group with `prefix("/{tenant}")`. A path tenant on a route declared any other way (`/api/{tenant}/..`, API routes with the default `/api` prefix, a `{account}` parameter, the root fallback) is no longer resolved.
- **Breaking:** `PathResolver` needs a matched route. Where there is none, as in global middleware, it returns the new `TenancyError::PathWithoutRoute` (500), so with a path resolver `identify_tenant` must be route middleware.
- A `deleted` tenant claimed by a header or a path is treated like an unknown id, also beside a tenant's host or another claim (before: 400 `AmbiguousTenant`).
- The text of `MiddlewareServiceUnavailable` names an invalid header resolver name as a second usual cause.
- **Breaking:** tenantkit now requires `laravel-rust` and `laravel-rust-database` 0.5 (`>=0.5, <0.6`). Use tenantkit 0.1.x with laravel-rust 0.2.
- **Breaking:** tenant and central migrations take `&mut laravel::db::Transaction<'_>`, following the framework's 0.3 database API.
- On laravel-rust 0.5, tenant SQLite files open with the framework's defaults: WAL and `synchronous=NORMAL`. A power loss can lose the last commits.
- A tenant status change runs inside a transaction, so the framework's lost-connection retry cannot turn a committed change into a false conflict.
- **Breaking:** a tenant pool that is forgotten, evicted or replaced is now retired. A connection handle kept to it fails instead of answering or reconnecting. Before, it kept working against the old target. Running statements, streams and open transactions still finish on their connection.
- **Breaking:** on PostgreSQL and MySQL/MariaDB, tenantkit puts a password provider on each tenant connection (not on the central or template connection), so a retired pool cannot log in again. A custom `TargetResolver` can no longer return a `read` or `write` endpoint given as a URL, or settings tenantkit cannot read: `ensure` returns a configuration error.
- **Breaking:** contracts of the two extension traits. A `TargetResolver` must never return older data from a later call than from an earlier one. A `ConnectionSink` must retire the connections it replaces or removes.
- A lease counts only for the registration it was taken on. After a replacement or `forget`, an earlier request no longer keeps the new pool from being evicted.
- **Breaking:** `Identification::identify` and `ResolverChain::resolve` take `&mut Request`.
- **Breaking:** `BootInputs` has three new fields (`untrusted_resolvers`, `authorizer`, `authorize_trusted`) and `TenancyConfig` one (`allow_unauthorized_untrusted_resolvers_in_dev`), so code that builds either with a struct literal must set them.
- **Breaking:** `TenancyError`, `BootCheckError` and `BootWarning` have new variants, which matters to a `match` without a wildcard arm.
- When several resolvers name the same tenant, the chain keeps the record of the first trusted one.
- **Breaking:** a `suspended` tenant is now answered with 403 (`TenancyError::TenantSuspended`, text `access refused`) instead of 503. To keep the old behaviour, set `TENANCY_SUSPENDED_STATUS=503`.
- **Breaking:** `Provisioning::take_over` takes the number of attempts you saw (`ProvisioningState::attempts`) and ends in `Conflict` when the tenant has been claimed since.
- **Breaking:** `TenancyConfig` has a new field, `suspended_status`, so code that builds it with a struct literal must set it.
- **Breaking:** for the lookup cache, `TenancyConfig` has three new fields (`lookup_cache_ttl`, `lookup_cache_negative_ttl`, `lookup_cache_store`) and `BootInputs` one (`repository_fences_lookups`), and `TenancyError`, `BootCheckError` and `BootWarning` have new variants.
- `tenants:migrate` over every tenant prints `<id>: skipped (suspended)` for a suspended one, and reads each tenant again just before its migration.
- `TenantRepository::find` and `find_by_domain` must return current data; the SQL repository reads them from the write connection.
- **Breaking:** run `migrate` after you upgrade. A new central migration adds `provisioning_step`, `provisioning_token`, `provisioning_error` and `attempts` to `tenants`.
- **Breaking:** an existing database is reused only when it carries the marker of its tenant row. A tenant of 0.1 left `failed` or `provisioning` with a database is refused until you adopt it by hand ("Provisioning" in `limits-and-operations.md`).
- **Breaking:** `Provisioning::destroy` drops only a database whose marker matches. A database made by 0.1 has none and is refused until you mark it.
- **Breaking:** a direct call of `Provisioning::destroy` drops a database only while the tenant's row is `deleted` (the call marks it `deleted` first). An id without a row is left alone, also when it is created while the call runs: nothing is marked, dispatched or dropped. A row that is gone although its database was proven, or that is not `deleted` right before the drop, is `TenancyError::Conflict`.
- **Breaking:** a custom `TenantRepository` must implement `provisioning_state`, `claim_provisioning`, `record_step` and `finish_provisioning` to create, resume or destroy tenants. The default bodies return `TenancyError::Unsupported`.
- `TenancyError` has the new variants `OrphanUnmarked` and `OrphanForeign`.
- The reason of a failed provisioning run is stored in the tenant row, scrubbed, as well as logged.
- The table name `tenantkit_meta` is reserved in every tenant database.

### Fixed

- A tenant whose id equals a route segment (`login`, `projects`) no longer claims that route: with a path resolver, `/login` on another tenant's host or with another tenant's header was a 400.
- A concurrent `ensure` holding an older target can no longer replace a newer registration, and a target resolved before `forget` is not registered after it.
- A changed `sslmode`, TLS file path, `options` or other URL parameter of a PostgreSQL target now replaces the tenant's pool. Before, only the database, host, port, user and password did.

### Added

- `TenancyServiceProvider::custom_domains`: serves tenants on their own domains by replacing the framework's `TrustHosts` check with tenantkit's host gate. Off unless called.
- `tenantkit::Domains` and the command `tenants:domain <add|remove> <id> <domain>`. **Domain ownership is not verified**: verify it before you add a domain. `DomainRemoved` is now dispatched.
- `TENANCY_SHARED_HOSTS`: hosts that serve header or path tenants and never name a tenant by themselves. `tenants:create --domain` refuses them. `HostPolicy::with_shared` and `is_shared`.
- The tenant lookup cache, off by default: `TENANCY_LOOKUP_CACHE_TTL`, `TENANCY_LOOKUP_CACHE_NEGATIVE_TTL` and `TENANCY_LOOKUP_CACHE_STORE`. It caches identification's lookups (encrypted, in Redis) and every write through the bound repository drops them. Stale answers are bounded by the TTL; see "The lookup cache" in `limits-and-operations.md`.
- `TenantRepository::remove_domain` (the default returns `TenancyError::Unsupported`; the domains of a `deleted` tenant stay reserved), `invalidate_lookups` and `fences_lookups`. Call `invalidate_lookups` after changing `tenants` or `domains` with raw SQL. `tenants:suspend`, `tenants:activate` and `tenants:delete` call it, and exit 1 when it fails although the change was saved.
- The boot checks `LookupCacheStoreRefused`, `LookupCacheKeyMissing`, `LookupCacheRepositoryUnfenced` and `LookupCacheTtlInvalid`, and the warning `LookupCacheProcessLocal`.
- The route middleware `tenant_only` and `central_only`: 404 unless a tenant scope, or the central scope, is active. They resolve nothing, so attach them after `identify_tenant`. A route with neither behaves as before.
- `limits-and-operations.md` says what `forget`, eviction and replacement guarantee for kept handles, and what they do not.
- `Provisioning::resume` and the command `tenants:provision <id>` / `--retry-failed` continue a `pending` or `failed` tenant from the step it stopped at. A tenant left in `provisioning` is taken over only on request: `Provisioning::take_over` or `tenants:provision <id> --force`. Two runs never both own a tenant.
- `TenantSeeder`, registered with `TenancyServiceProvider::seeder` (or `Provisioning::with_seeder`).
- `Lifecycle::suspend`, `activate` and `delete` (with a `DeleteConfirmation`), and the commands `tenants:suspend`, `tenants:activate` and `tenants:delete --confirm=<id> [--drop-database]`. A delete keeps the database unless asked to drop it; a deleted id is never used again.
- `tenancy::run_active`: `tenancy::run` for jobs, scheduled tasks and commands, which reads the tenant again and refuses one that is not `ready`.
- `TENANCY_SUSPENDED_STATUS` (403, the default, or 503), `SuspendedStatus`, and the boot check `SuspendedStatusInvalid`.
- Lifecycle events in `tenantkit::events`, dispatched after the central commit. This release dispatches `TenantCreated`, `DomainAdded`, `TenantProvisioned`, `TenantProvisioningFailed`, `TenantSuspended`, `TenantActivated` and `TenantDeleted`.
- Boot refuses a central or template connection whose write or read endpoint is a URL, for example from `DB_WRITE_URL`. Such an endpoint points somewhere tenantkit's target checks cannot see.
- Boot refuses a separate central connection that tenantkit cannot inspect. For example, typed PostgreSQL options while tenantkit's `postgres` feature is off. Before, it was treated as a different database.
- Header and path identification: `HeaderResolver` (`X-Tenant` by convention) and `PathResolver` (`/{tenant}/...`), behind an `Authorizer` that must allow the claim before the tenant's scope is entered. `TenancyServiceProvider` gains `header_resolver`, `path_resolver`, `authorizer` and `authorize_trusted_resolutions`. Such an application attaches `identify_tenant` to its tenant routes, after authentication; no global middleware is installed.
- `ResolverChain::builder()` with resolver priorities.
- `TenancyError::Unauthenticated` (401) and `TenancyError::Forbidden` (403).
- Boot refuses header or path resolvers without an authorizer (`AuthorizerMissing`). `TENANCY_ALLOW_UNAUTHORIZED_UNTRUSTED_RESOLVERS_IN_DEV` lifts that in `local` and `testing` only.
- `limits-and-operations.md` explains laravel-rust 0.5's retry after a lost connection. tenantkit's own writes are never applied twice. An app's tenant writes outside a transaction can be applied twice, so protect them with a unique index.

## [0.1.0] - 2026-12-11

### Added

- The package is named `laravel-tenantkit`; the library is imported as `tenantkit`.
- Core types: tenant id, domain name, tenant status and strategy, tenant, errors.
- Explicit tenant scope (`tenancy::run`, `central`, `current`, `try_current`, `is_central`, `spawn`) with a bootstrapper chain.
- A bounded, fingerprint-checked registry of tenant connection pools.
- Host-based identification: subdomain and custom-domain resolvers, a resolver chain and the `identify_tenant` middleware. Unknown host is 404, a tenant that is not ready is 503, an ambiguous host is 400.
- `TenancyServiceProvider` with the `TENANCY_*` configuration section and boot checks that stop an unsafe configuration.
- Provisioning and tenant migrations for PostgreSQL (13 or newer) and SQLite, with a per-tenant migration lock.
- The commands `tenants:create`, `tenants:list`, `tenants:migrate` and `tenants:install-skill`.
- Agent kit: `AGENTS.md` and `CLAUDE.md` for contributors, and a version-matched `tenantkit` agent skill that `tenants:install-skill` copies into an app's `.agents/skills/`.
- Central migrations for the `tenants` and `domains` tables.
- Guides in `crates/tenantkit/docs/`: quickstart, configuration reference, limits and operations.
- Security scenarios SEC-04 (concurrent requests), SEC-05 (failure cleanup) and SEC-11 (connection reuse after a tenant switch), verified on PostgreSQL and SQLite in the testbed. SEC-04 does not cover cache or queue work, which 0.1 does not isolate.

### Fixed

- Concurrent tenant creation on a SQLite central database no longer fails with a lock timeout (`database is locked ... the busy timeout passed`), because `SqlTenantRepository` now queues its own central writes (exclusive) and reads (shared) first-come, first-served inside the process, one queue per central connection name. Queries outside that queue, such as other queries on the file or other processes, still depend on SQLite's busy handling, so use `?journal_mode=wal&busy_timeout=30000` (see `limits-and-operations.md`).

### Known limits

- Only the database is isolated. Cache, queues, file storage, mail and sessions are not.
- Only a database per tenant. No shared-database or schema-per-tenant strategy.
- MySQL and MariaDB are not provisioned.
- Not yet run in production.

See `crates/tenantkit/docs/limits-and-operations.md` for the full list.

[0.1.0]: https://github.com/Pukar777/laravel-tenantkit/releases/tag/v0.1.0
