# ADR-0005: Database- and schema-per-tenant via a bounded runtime connection registry

Status: **Accepted** (revised after the M0 spikes; see [spike-results S2, S3, S7](../research/spike-results.md)). Date: 2026-12-08

## Context
- `DatabaseManager::add_connection` registers lazy pools at runtime. In the spike this took about 8 µs and opened 0 sockets.
- `remove_connection` closes their sockets within about 250 ms.
- `db::using_connection(name, fut)` reroutes every query in the future.

What the spikes found:
- **Migrations (S2):** `Migrator { connection, migrations }.migrate(..)` runs a separate `migrations!` set against a runtime connection. `Migrator` is public in `laravel-rust-database` but **not** re-exported by the `laravel` facade (`pub(crate) use`).
- **The tenant migration set must never be registered on the app.** If it is, `laravel migrate` applies it to central.
- **Concurrent migrate runs on the same database collide.** There is no lock.
- **`search_path = "<schema>", public` breaks migrations.** The migrations-table check follows the search path, finds the central table, records tenant migrations there, and silently skips the next tenant.
- **Framework stores follow the override (S3).** The `database` queue and cache stores resolve the default connection at call time, so inside `using_connection(tenant)` they write to the **tenant** database.
- **Lazy pools are cheap (S7).** A queried pool costs one fd and about 40 kB per physical connection. A cold first query costs 40–110 ms.

## Decision
- **Connection registry:**
  - Connections are named `tenant:<id>`, built from a template connection plus the tenant's overrides (database, schema, credentials).
  - Each pool must match the tenant's current target before use, so a stale or wrong pool is never reused (SEC-11).
  - Defaults per tenant pool: `max_connections = 2` (1–5 by tier), `idle_timeout = 60s`.
  - **LRU cap is computed from a connection budget**, not fixed: `floor(0.8 × (server_max_connections − reserved) / (instances × max_connections))`. The default is 38 for stock Postgres. It can be overridden, and boot warns when the cap is below the expected working set.
  - Only pools with no in-flight work are evicted.
- **Schema per tenant (Postgres):**
  - The same registry. The schema name is validated against `^[a-z][a-z0-9_]{0,62}$` and always quoted.
  - **The migration connection uses `search_path = "<schema>"` alone.** The runtime connection may add `, public` only when the app needs shared extensions.
  - A boot or conformance test creates two tenants while the central `migrations` table exists, and asserts both get their tables.
- **Central pinning (boot check):**
  - `DB_QUEUE_CONNECTION`, `DB_CACHE_CONNECTION` and the session connection must **explicitly** name the central connection, otherwise boot fails.
  - The tenants and domains tables live on central.
- **Tenant migrations:**
  - They live in `database/tenant_migrations`. They are compiled with `laravel::db::migrations!` and **never** passed to `with_migrations`.
  - The runner calls `Migrator` directly. This needs a dependency on `laravel-rust-database` with the same `>=0.2, <0.3` range. That always unifies with the version the framework pins (`=0.2.0`).
  - Each run holds a per-tenant lock. **Amended (M1):** on PostgreSQL this is a transaction-scoped `pg_try_advisory_xact_lock` polled inside one transaction on the central/admin connection, because a session-level lock cannot be trusted on a pooled or PgBouncer connection. SQLite uses `File::try_lock` on `<file>.lock`. MySQL is decided when MySQL provisioning lands.
  - `tenants:migrate` supports `--tenant`, `--concurrency` and `--continue-on-error`, and records per-tenant status. (M1 ships `--tenant` only, sequential, stop at first failure.)
  - Fallback if `Migrator` becomes unusable: a second `Application` with the tenant set (public API, about 96 ms per run). Offline fallback: a subprocess with `DATABASE_URL`.
  - **Upstream request:** re-export `Migrator` from `laravel::db`.
- **Provisioning:**
  - A `Provisioner` trait per driver: `create`, `destroy`, `exists` (M1); `create_user` arrives with per-tenant credentials in M2.
  - States: `pending → provisioning → ready | failed`. Every step is idempotent so retries are safe.
  - Destructive operations need an explicit `confirm` token, are refused unless `TENANCY_ALLOW_DESTRUCTIVE=true`, and fire events (events from M2).

## Consequences
- The direct dependency on a framework sub-crate is a maintenance risk. It is covered by the weekly upstream build ([development plan §5](../plan/development-plan.md#5-release-and-maintenance-process)).
