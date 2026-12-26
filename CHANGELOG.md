# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.2.0] - 2026-12-26

PostgreSQL and SQLite only, as 0.1. MySQL and MariaDB are planned for a later release.

### Upgrading from 0.1

The full steps, with what to run and what to expect, are in `crates/tenantkit/docs/upgrade.md`. In this order:

1. **Upgrade the framework.** tenantkit now requires `laravel-rust` and `laravel-rust-database` 0.5 (`>=0.5, <0.6`). tenantkit 0.1.x stays for laravel-rust 0.2. Set `laravel-rust = "0.5"` and `laravel-tenantkit = "0.2"` with the same driver features as before, and work through the v0.3.0, v0.4.0 and v0.5.0 sections of the framework's upgrade guide (`docs/upgrade.md` in the `laravel-rust` crate).
2. **Change your migration signatures.** Tenant and central migrations take `&mut laravel::db::Transaction<'_>`.
3. **Fix what no longer compiles:**
   - `TenancyConfig` has six new fields (`shared_hosts`, `suspended_status`, `allow_unauthorized_untrusted_resolvers_in_dev`, `lookup_cache_ttl`, `lookup_cache_negative_ttl`, `lookup_cache_store`) and `BootInputs` four (`untrusted_resolvers`, `authorizer`, `authorize_trusted`, `repository_fences_lookups`). Code that builds either with a struct literal must set them.
   - `Identification::identify` and `ResolverChain::resolve` take `&mut Request`.
   - `PostgresProvisioner::new`, `PgAdvisoryLock::new`, `TemplateTargets::new` and `TemplateTargets::with_central` take `laravel::db::Connection`, not the framework's removed `AnyConnection`.
   - A custom `TenantRepository` must return current data from `find` and `find_by_domain`, and `add_domain` should refuse a `deleted` tenant (`TenancyError::DomainsFrozen`). To create, resume or destroy tenants it must also implement `provisioning_state`, `claim_provisioning`, `record_step` and `finish_provisioning`; the default bodies return `TenancyError::Unsupported`.
   - A custom `TargetResolver` must never return older data from a later call than from an earlier one, and can no longer return a `read` or `write` endpoint given as a URL, or settings tenantkit cannot read: `ensure` returns a configuration error. A custom `ConnectionSink` must retire the connections it replaces or removes.
4. **Check what behaves differently.** A `suspended` tenant is now answered with **403** (`TenancyError::TenantSuspended`, text `access refused`), not 503; set `TENANCY_SUSPENDED_STATUS=503` to keep the old answer. A connection handle kept past its request or `tenancy::run` can now fail (see "Changed"). `TenancyError`, `BootCheckError` and `BootWarning` have new variants: check what your `_` arm does with them. **Breaking:** boot now refuses a central or template connection whose write or read endpoint is a URL (for example from `DB_WRITE_URL`), and a separate central connection that it cannot inspect (for example typed PostgreSQL options while tenantkit's `postgres` feature is off).
5. **Run `migrate`** after you deploy, before you create or provision a tenant. A new central migration adds `provisioning_step`, `provisioning_token`, `provisioning_error` and `attempts` to `tenants`. It only adds.
6. **Mark the databases that 0.1 made**, before you drop one or resume a tenant that 0.1 left `failed` or `provisioning`. 0.1 wrote no marker, and tenantkit now refuses to drop or reuse a database without the marker of its row. `ready` tenants keep working without it.
7. **Update the agent skill** if you installed it with 0.1: `cargo run -- tenants:install-skill --force`. The old copy tells an agent to use `tenancy::run` in jobs, which would run a suspended tenant's job.

### Changed

- **Breaking:** the framework, the migration signatures, the new struct fields, `&mut Request`, the trait contracts, the 403 for a suspended tenant, the refused database endpoints and the markers, as listed above.
- **Breaking:** a tenant pool that is forgotten, evicted or replaced is now retired. A connection handle kept to it fails instead of answering or reconnecting; before, it kept working against the old target. Running statements, streams and open transactions still finish on their connection.
- **Breaking:** on PostgreSQL and MySQL/MariaDB, tenantkit puts a password provider on each tenant connection (not on the central or template connection), so a retired pool cannot log in again.
- **Breaking:** an existing database is reused only when it carries the marker of its tenant row.
- **Breaking:** `Provisioning::destroy` drops only a database whose marker matches, and only while the tenant's row is `deleted` (the call marks it `deleted` first). An id without a row is left alone, also when it is created while the call runs: nothing is marked, dispatched or dropped. A row that is gone although its database was proven, or that is not `deleted` right before the drop, is `TenancyError::Conflict`.
- The table name `tenantkit_meta` is reserved in every tenant database.
- The reason of a failed provisioning run is stored in the tenant row, scrubbed, as well as logged.
- `tenants:migrate` over every tenant prints `<id>: skipped (suspended)` for a suspended one, and reads each tenant again just before its migration.
- A tenant status change runs inside a transaction, so the framework's lost-connection retry cannot turn a committed change into a false conflict.
- On laravel-rust 0.5, tenant SQLite files open with the framework's defaults: WAL and `synchronous=NORMAL`. A power loss can lose the last commits.
- The text of `TenancyError::MiddlewareServiceUnavailable` names the host gate and an invalid header resolver name as causes.
- The error texts for an unsupported database no longer name a tenantkit version.

### Fixed

- A concurrent `ensure` holding an older target can no longer replace a newer registration, and a target resolved before `forget` is not registered after it.
- A changed `sslmode`, TLS file path, `options` or other URL parameter of a PostgreSQL target now replaces the tenant's pool. Before, only the database, host, port, user and password did.
- A lease counts only for the registration it was taken on. After a replacement or `forget`, an earlier request no longer keeps the new pool from being evicted.

### Added

- **Header and path identification:** `HeaderResolver` (`X-Tenant` by convention) and `PathResolver` (`/{tenant}/...`), behind an `Authorizer` that must allow the claim before the tenant's scope is entered. `TenancyServiceProvider` gains `header_resolver`, `path_resolver`, `authorizer` and `authorize_trusted_resolutions`. An application that uses them is gated: it attaches `identify_tenant` to its tenant routes, after authentication, and no global middleware is installed. The path resolver reads a tenant only on a route whose pattern starts with `/{tenant}`, and needs a matched route (`TenancyError::PathWithoutRoute`, 500, as global middleware). A claim of an unknown or `deleted` id is treated alike.
- `ResolverChain::builder()` with resolver priorities. When several resolvers name the same tenant, the chain keeps the record of the first trusted one.
- `TenancyError::Unauthenticated` (401) and `TenancyError::Forbidden` (403).
- **Route middleware** `tenant_only` and `central_only`: 404 unless a tenant scope, or the central scope, is active. They resolve nothing, so attach them after `identify_tenant`. A route with neither behaves as before.
- **Custom domains:** `TenancyServiceProvider::custom_domains` replaces the framework's `TrustHosts` check with tenantkit's host gate. Off unless called. With it, a host that nobody vouches for is **400**, on unmatched routes, public files and preflight requests too, and in `local` and `testing` as well ("Trusted hosts and custom domains" in `limits-and-operations.md`).
- `tenantkit::Domains` and the command `tenants:domain <add|remove> <id> <domain>`. **Domain ownership is not verified**: verify it before you add a domain.
- `TENANCY_SHARED_HOSTS`: hosts that serve header or path tenants and never name a tenant by themselves. `tenants:create --domain` refuses them. `HostPolicy::with_shared` and `is_shared`.
- **Lifecycle:** `Lifecycle::suspend`, `activate` and `delete` (with a `DeleteConfirmation`), and the commands `tenants:suspend`, `tenants:activate` and `tenants:delete --confirm=<id> [--drop-database]`. A delete keeps the database unless asked to drop it; a deleted id is never used again.
- `tenancy::run_active`: `tenancy::run` for jobs, scheduled tasks and commands, which reads the tenant again and refuses one that is not `ready`.
- `TENANCY_SUSPENDED_STATUS` (403, the default, or 503) and `SuspendedStatus`.
- **Recovery:** `Provisioning::resume` and the command `tenants:provision <id>` / `--retry-failed` continue a `pending` or `failed` tenant from the step it stopped at. A tenant left in `provisioning` is taken over only on request: `Provisioning::take_over` or `tenants:provision <id> --force`. Two runs never both own a tenant.
- `TenantSeeder`, registered with `TenancyServiceProvider::seeder` (or `Provisioning::with_seeder`).
- Events in `tenantkit::events`, dispatched after the central commit: `TenantCreated`, `DomainAdded`, `DomainRemoved`, `TenantProvisioned`, `TenantProvisioningFailed`, `TenantSuspended`, `TenantActivated` and `TenantDeleted`.
- **Lookup cache,** off by default: `TENANCY_LOOKUP_CACHE_TTL`, `TENANCY_LOOKUP_CACHE_NEGATIVE_TTL` and `TENANCY_LOOKUP_CACHE_STORE`. It caches identification's lookups (encrypted, in Redis) and every write through the bound repository drops them. Stale answers are bounded by the TTL ("The lookup cache" in `limits-and-operations.md`).
- `TenantRepository::remove_domain` (the default returns `TenancyError::Unsupported`; the domains of a `deleted` tenant stay reserved), `invalidate_lookups` and `fences_lookups`. Call `invalidate_lookups` after changing `tenants` or `domains` with raw SQL. `tenants:suspend`, `tenants:activate` and `tenants:delete` call it, and exit 1 when it fails although the change was saved.
- **New boot checks:** `AuthorizerMissing`, `SharedHostInvalid`, `SharedHostIsCentral`, `SuspendedStatusInvalid`, `LookupCacheStoreRefused`, `LookupCacheKeyMissing`, `LookupCacheRepositoryUnfenced` and `LookupCacheTtlInvalid`, and the warnings `UnauthorizedUntrustedResolvers` and `LookupCacheProcessLocal`. `TENANCY_ALLOW_UNAUTHORIZED_UNTRUSTED_RESOLVERS_IN_DEV` lifts `AuthorizerMissing` for header and path resolvers in `local` and `testing` only.
- `limits-and-operations.md` says what `forget`, eviction and replacement guarantee for kept handles, and explains laravel-rust 0.5's retry after a lost connection: tenantkit's own writes are never applied twice, but an app's tenant writes outside a transaction can be, so protect them with a unique index.

### Known limits

- Only the database is isolated. Cache, queues, file storage, mail and sessions are not.
- Only a database per tenant. No shared-database or schema-per-tenant strategy.
- MySQL and MariaDB are not provisioned.
- Ownership of a custom domain is not verified.
- A route that is missing `identify_tenant`, `tenant_only` or `central_only` is not detected.
- Not yet run in production.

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

[0.2.0]: https://github.com/Pukar777/laravel-tenantkit/releases/tag/v0.2.0
[0.1.0]: https://github.com/Pukar777/laravel-tenantkit/releases/tag/v0.1.0
