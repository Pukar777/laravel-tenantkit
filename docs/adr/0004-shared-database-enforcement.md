# ADR-0004: Shared-database isolation: PostgreSQL RLS first, application guard as a weaker tier

Status: **Accepted** (revised after the M0 spikes; see [spike-results S1, S4](../research/spike-results.md)). Date: 2026-12-08

## Context
PROJECT.md §4.2: security must not depend on developers remembering `WHERE tenant_id = ?`. Laravel Rust has **no global scopes and no read hooks**.

What the spikes found:
- **No pool hooks for packages (S1a).** Only `ConnectionConfig::initialize(sql)` is public, and it runs once per physical connection. `before_acquire` is fixed inside the framework.
- **The transaction approach works (S1b).** Running `db::transaction` with `set_config('app.tenant_id', $1, true)` as its first statement scopes model, query-builder and bulk queries. It also holds through PgBouncer in transaction mode.
- **Session-level settings leak through PgBouncer (S1c).** Setting the value through `initialize` was wrong in 19 of 40 queries via PgBouncer.
- **An unset tenant can return zero rows instead of an error.** After the first transaction, the GUC reverts to `''`, not NULL. A bare `current_setting(..)` policy then silently returns zero rows instead of raising.
- **Hooks only cover single-model writes (S4).** The `creating`, `updating` and `deleting` hooks run for instance writes only. `insert`, `upsert`, query-level `update`/`delete`, `update_values`, and **every read** bypass them.

## Decision
Two tiers, named honestly in the docs.

**Tier A, enforced by the database (PostgreSQL, shared tables):**
- `ENABLE` and `FORCE ROW LEVEL SECURITY` on every tenant table.
- The policy goes through a raising function, so both the never-set case and the reverted-to-`''` case error:
  ```sql
  CREATE FUNCTION tenantkit_tenant_id() RETURNS text LANGUAGE plpgsql STABLE AS $f$
    DECLARE v text := current_setting('app.tenant_id', true);
    BEGIN
      IF v IS NULL OR v = '' THEN RAISE EXCEPTION 'app.tenant_id is not set'; END IF;
      RETURN v;
    END $f$;
  CREATE POLICY tenantkit_isolation ON <table>
    USING (tenant_id = tenantkit_tenant_id()) WITH CHECK (tenant_id = tenantkit_tenant_id());
  ```
- The app connects as a **non-owner role without BYPASSRLS**. Boot refuses to start if the role owns tenant tables or can bypass RLS.
- **Delivery:** the `Rls` bootstrapper wraps each tenant unit of work in `db::transaction` and runs `set_config(.., true)` first. Everything inside joins that transaction automatically.
- Per-tenant pools with a session-level `initialize(set_config(.., false))` are **refused** when the DSN goes through a transaction-mode pooler, and allowed only on direct connections with a warning.
- `tenants:rls` generates and verifies the policies and the function. The conformance suite checks them.
- Documented consequences:
  1. Work spawned inside the transaction cannot query. It fails closed with a clear error, so spawn with `tenancy::spawn` outside the transaction.
  2. `outside_transaction()` handles see no tenant (fail-closed).
  3. Every unit of work costs BEGIN, `set_config` and COMMIT. This is to be benchmarked in M3.

**Tier B, enforced by the application (MySQL, MariaDB, SQLite, or PostgreSQL without RLS):**
- `#[tenant_scoped]` generates a `Hooks` impl. `creating` stamps `tenant_id` from the task-local and refuses a mismatch. `updating` makes `tenant_id` immutable. Composing it with a user's own `Hooks` impl gets designed in M3.
- Typed `Model::tenant()` conditions for reads.
- **The statement guard (dev and test) is required in tier B.** It is the only thing that catches bulk writes and reads.
- The docs state plainly that tier B does **not** protect reads, `insert`, `upsert`, query-level `update`/`delete`, or raw SQL. Startup logs the tier.

## Consequences
- Database-enforced shared-table isolation exists only on PostgreSQL.
- An upstream request to file: a public pool-hook or per-checkout API would let RLS work without wrapping every unit of work in a transaction.
