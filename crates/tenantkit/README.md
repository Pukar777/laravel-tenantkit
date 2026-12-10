# tenantkit

Database-per-tenant multi-tenancy for [Laravel Rust](https://laravel.com/rust) applications (`laravel-rust` 0.2.x).

tenantkit 0.1 is an early release. It isolates tenant **databases** on PostgreSQL 13 or newer and on SQLite. It does not isolate the cache, queues, file storage, mail or sessions, and it has no shared-database or schema-per-tenant strategy. Read `docs/limits-and-operations.md` before you rely on it.

## What it does

- Identifies the tenant from the request host (a subdomain of a central domain, or a registered custom domain).
- Runs tenant code in an explicit scope. Inside it, the default database connection is the tenant's own database.
- Creates a tenant's database, runs your tenant migrations in it, and tracks its status.
- Refuses to start when the configuration is unsafe (for example a queue that would store jobs in a tenant's database).
- Fails closed: an unknown host is a 404, a tenant that is not ready is a 503, and code outside a tenant scope has no tenant.

## Install

```toml
[dependencies]
laravel-rust = { version = "0.2", features = ["database-sqlite"] }
tenantkit = { version = "0.1", features = ["sqlite"] }
```

Use `database-postgres` and `postgres` for PostgreSQL. No feature is on by default.

## Use

Register the provider with your tenant migrations:

```rust,ignore
laravel::db::migrations!(fn tenant_migrations = "database/tenant_migrations");

pub fn configure() -> laravel::foundation::ApplicationBuilder {
    laravel::Application::configure().with_providers(|providers| {
        providers.add(tenantkit::TenancyServiceProvider::new(tenant_migrations()));
    })
}
```

Set the environment. The central connection, the queue pin and the central domain are all required: the default queue is `database`, and boot stops with `QueueConnectionNotCentral` until `DB_QUEUE_CONNECTION` names the central connection.

```env
DB_CONNECTION=sqlite
DATABASE_URL=sqlite://storage/central.sqlite?mode=rwc
DB_QUEUE_CONNECTION=sqlite
TENANCY_CENTRAL_DOMAINS=app.test
```

For PostgreSQL use `DB_CONNECTION=postgres`, a `postgres://` `DATABASE_URL` and `DB_QUEUE_CONNECTION=postgres`. `docs/quickstart.md` has the full list.

Create the central tables and a tenant:

```sh
cargo run -- migrate
cargo run -- tenants:create acme --domain acme.app.test
```

A request with the host `acme.app.test` now runs against `acme`'s database. A handler needs no connection name.

## Documentation

The guides ship in this crate, in `docs/`:

- `docs/quickstart.md`: from nothing to two working tenants.
- `docs/configuration.md`: every `TENANCY_*` variable, the connection budget and every boot error.
- `docs/limits-and-operations.md`: what 0.1 does not do and how to run it safely.

The API documentation is on docs.rs once the crate is published.

## License

MIT.
