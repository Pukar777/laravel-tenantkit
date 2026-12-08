# ADR-0007: Cache, Redis, storage, session and queue isolation

Status: **Accepted** (revised after the M0 spikes; see [spike-results S3, S5](../research/spike-results.md)). Date: 2026-12-08

## Context
- The framework's `CACHE_PREFIX` is fixed when the app starts. Redis has no key prefix. Disks are configured at startup. Session cookie config is static.

What the spikes found:
- **A cache store wrapper works (S5).** A `Store` wrapper registered with `app.cache().extend("tenant", ..)` can scope every operation, including locks. The default `compare_and_swap` and the lock methods return errors unless forwarded. The inner `flush` wipes every tenant.
- **The framework uses the default cache store outside any tenant.** The scheduler, the worker restart and pause signals, job debounce and password-reset throttling all do. A fail-closed default store would break them.
- **`cache::memo()` is not tenant-aware.**
- **Queued jobs don't keep the connection override (S3).** They receive context values but **not** the `using_connection` override.

## Decision
| Area | Approach | Automatic? |
|---|---|---|
| Cache | A named `tenant` store, a wrapper registered with `app.cache().extend("tenant", ..)`. **The default store stays central.** The tenant comes from the tenantkit task-local and fails closed when none is set. Keys look like `t:<id>:g<gen>:<key>`. `flush` bumps a per-tenant **generation counter** and is never forwarded. `compare_and_swap`, `prune` and all five lock methods are forwarded with tenant-prefixed names. Accessed through `tenancy::cache()`. The docs warn against `cache::memo()` on the tenant store. | Opt-in through `tenancy::cache()` |
| Redis | `tenancy::redis::key(k)` adds the prefix. Optional per-tenant connection or DB index through `redis::manager().add_connection`. Tenant deletion bumps the generation and deletes the tracked keys. | Helper (no framework hook) |
| Storage | `tenancy::storage::disk(name)` builds a disk rooted at `tenants/<id>/` with `storage::build`, with path confinement. A tenant-aware URL helper is included. | Helper |
| Session | A session-store wrapper binds each session to its tenant and **invalidates** it on mismatch. The session table is pinned to central ([ADR-0005](0005-database-and-schema-per-tenant.md)). | Yes |
| Queue | **Required** `tenancy::job` middleware. At run time it takes the `TenantRef` **from the job's own data** (passed via `Job::middleware(&self)`, never from hidden context; see the ADR-0002 amendment), checks the tenant's status (fails the job without running the handler if the tenant is missing, suspended or deleted), and re-enters `tenancy::run` (task-local, DB scope, RLS). `tenancy::dispatch` writes the tenant explicitly. A boot or test helper flags tenant jobs that lack the middleware. The jobs table is pinned to central. | Per job (no global job middleware in 0.2.0). An upstream request is to be filed. |
| Logs and tracing | Add the tenant id as a field. Never log credentials. | Yes |

## Consequences
- Plain `laravel::cache` calls stay central. That is safe by default, but developers must choose `tenancy::cache()` for tenant data. Tier docs and an optional dev-mode lint cover this.
- Generation-based flush leaves orphaned values until their TTL expires. The package writes every tenant cache entry with a TTL, with a configurable maximum.
