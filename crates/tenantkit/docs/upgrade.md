# Upgrading from 0.1 to 0.2

tenantkit 0.2 runs on laravel-rust 0.5. tenantkit 0.1.x stays for laravel-rust 0.2. Your central database and your tenant databases are upgraded in place. tenantkit 0.2 changes no tenant database by itself.

Do the steps in this order.

## Before you start

- Do steps 1 to 3 on your code first, and run one command of the new build with your production settings (for example `list`): 0.2 has new boot checks that can refuse a configuration 0.1 accepted.
- Then stop every process of the old application: web, queue workers, scheduler. Do not run 0.1 and 0.2 side by side. A tenant that 0.1 creates has no marker (step 6).
- Back up the central database and every tenant database. For SQLite, copy any `-wal` file with its database.

## 1. Upgrade the dependencies

```toml
[dependencies]
laravel-rust = { version = "0.5", features = ["database-sqlite"] }
laravel-tenantkit = { version = "0.2", features = ["sqlite"] }
```

Keep your own driver features (`database-postgres` and `postgres` for PostgreSQL).

Then upgrade the framework. Work through the sections v0.3.0, v0.4.0 and v0.5.0 of the framework's upgrade guide (`docs/upgrade.md` in the `laravel-rust` crate). It changes your application too, not only tenantkit.

## 2. Change the migration signatures

Every migration, tenant and central, takes a `Transaction`:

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

Before, it was `use laravel::db::AnyTransaction;` and `tx: &mut AnyTransaction<'_>`. A migration that already ran is not run again, so changing its signature is safe.

## 3. Fix what no longer compiles

| If your code | Then |
|---|---|
| builds `TenancyConfig` with a struct literal | set `shared_hosts`, `suspended_status`, `allow_unauthorized_untrusted_resolvers_in_dev`, `lookup_cache_ttl`, `lookup_cache_negative_ttl` and `lookup_cache_store`. Or start from the default and change what you need. |
| builds `BootInputs` with a struct literal | set `untrusted_resolvers`, `authorizer`, `authorize_trusted` and `repository_fences_lookups`. |
| calls `Identification::identify` or `ResolverChain::resolve` | pass `&mut Request`. |
| builds `PostgresProvisioner`, `PgAdvisoryLock` or `TemplateTargets` by hand | pass a `laravel::db::Connection` (before: `AnyConnection`). |
| implements `TenantRepository` | `find` and `find_by_domain` must return current data. `add_domain` should refuse a `deleted` tenant with `TenancyError::DomainsFrozen`. To create, resume or destroy tenants, implement `provisioning_state`, `claim_provisioning`, `record_step` and `finish_provisioning`: the default bodies return `TenancyError::Unsupported`. |
| implements `TargetResolver` | never return older data from a later call than from an earlier one. Give no `read` or `write` endpoint as a URL. |
| implements `ConnectionSink` | retire the connections you replace or remove. |

## 4. Check what behaves differently

- A `suspended` tenant is answered with **403** ("access refused"), not 503. Set `TENANCY_SUSPENDED_STATUS=503` to keep the old answer.
- 0.1 had no `tenancy::run_active`. In a job, a scheduled task or a command, replace `tenancy::run` with `tenancy::run_active(&tenant, ..)`. `run` does not check the status, so a suspended tenant's work would run.
- A tenant connection handle that you keep past its request or `tenancy::run` fails once its pool is evicted, replaced or forgotten. Take it inside the scope and drop it.
- If you listed custom domains in `trust_hosts([..])`, that keeps working. To add and remove domains without a restart, call `custom_domains()` on the provider and **remove your list**: a list narrows the gate. Then an unknown host is **400**, not 404 ("Trusted hosts and custom domains" in [limits-and-operations.md](limits-and-operations.md)).
- Boot now refuses a central or template connection with a `read` or `write` endpoint given as a URL. `DB_WRITE_URL` is always a URL: remove it, or give the endpoint as host addresses. The same holds for a `DB_READ_HOSTS` entry with `://`. Boot also refuses a separate central connection that it cannot inspect (for example typed PostgreSQL options without tenantkit's `postgres` feature). See "Boot errors" in [configuration.md](configuration.md).
- `TenancyError`, `BootCheckError` and `BootWarning` have new variants. Your code still compiles: check what your `_` arm does with them.
- Nothing else is turned on for you. Header and path identification, the lookup cache and the route middleware are opt-in.

## 5. Run the central migrations

```sh
cargo run -- migrate
```

In production `migrate` asks first: a deploy script needs `migrate --force`. The new tenantkit migration only adds columns to `tenants` (`provisioning_step`, `provisioning_token`, `provisioning_error`, `attempts`):

```text
Migrating `2026_12_24_000001_tenantkit_add_provisioning_state_to_tenants`...
```

Then check, before you start the web process:

```sh
cargo run -- tenants:list
```

You do not need `tenants:migrate` for the upgrade itself: your tenant databases already have the migrations that 0.1 ran. Run it if your release adds a tenant migration.

## 6. Mark the databases that 0.1 made

tenantkit 0.2 writes a marker (the table `tenantkit_meta`) into each database it provisions, and drops or reuses only a database that carries the marker of its tenant row. 0.1 wrote none.

- A `ready` tenant of 0.1 keeps working without a marker. You can suspend, activate and migrate it.
- `tenants:delete --drop-database` refuses it with `the tenant database already exists and holds no tenantkit marker; it was not reused or dropped`. The command exits 1, the tenant stays `ready` and nothing is dropped. Mark it first.
- A tenant that 0.1 left `failed` or `provisioning` with a database cannot be resumed until you mark it (see below).

The table name `tenantkit_meta` is now reserved in every tenant database. If one of your tenant migrations uses it, rename your table before you upgrade.

### A `ready` or `suspended` tenant, before you drop it

1. On the **central** database, give the row a token. SQLite:

   ```sql
   UPDATE tenants SET provisioning_token = lower(hex(randomblob(20)))
   WHERE id = 'acme' AND provisioning_token IS NULL;
   ```

   PostgreSQL 13 or newer:

   ```sql
   UPDATE tenants SET provisioning_token = replace(gen_random_uuid()::text, '-', '')
   WHERE id = 'acme' AND provisioning_token IS NULL;
   ```

2. Read it: `SELECT provisioning_token FROM tenants WHERE id = 'acme';`
3. **In the tenant's database** (`storage/tenants/acme.sqlite`, or `tenant_acme` on PostgreSQL), as the user your application connects with (on PostgreSQL, in the schema that connection uses first, usually `public`):

   ```sql
   CREATE TABLE tenantkit_meta (id integer PRIMARY KEY, tenant_id varchar(40) NOT NULL, token varchar(64) NOT NULL);
   INSERT INTO tenantkit_meta (id, tenant_id, token) VALUES (1, 'acme', '<the token>');
   ```

4. Now the drop works:

   ```sh
   TENANCY_ALLOW_DESTRUCTIVE=true cargo run -- tenants:delete acme --confirm=acme --drop-database
   ```

### A `failed` or `provisioning` tenant

Fix what made it fail first (the tenant database keeps what 0.1 already did to it). Then follow "Adopting a database by hand" under "Provisioning" in [limits-and-operations.md](limits-and-operations.md): run `tenants:provision <id>` once. Add `--force` if `tenants:list` shows `provisioning` (you stopped every old process, so no run is alive). It is refused and gives the row a token. Create the marker with that token. Then run `tenants:provision <id>` again. It runs the pending tenant migrations and marks the tenant `ready`.

A tenant that 0.1 left without a database needs no marker: `tenants:provision <id>` creates one (add `--force` if it is `provisioning`).

## 7. Update the agent skill

If you ran `tenants:install-skill` with 0.1, run it again. The old copy tells an agent to use `tenancy::run` in jobs, which does not check the tenant's status.

```sh
cargo run -- tenants:install-skill --force
```

`--force` replaces the skill's files, with any changes you made to them.

## After the upgrade

Start the web process, the workers and the scheduler. Request a page of two tenants and check that each shows its own data.

## How this page was checked

The steps were run on SQLite with real data: tenants created by tenantkit 0.1.0 from crates.io on laravel-rust 0.2, then served by 0.2.0 on laravel-rust 0.5. The PostgreSQL token statement was run on PostgreSQL 17 on its own table. For the `provisioning` case the status was set by hand on a tenant that 0.1 had left `failed`. The marker steps for a `ready` tenant were not run on PostgreSQL.
