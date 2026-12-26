# tenantkit

**Multi-tenancy for Laravel Rust, built for coding agents.** Your agent works from a version-matched tenantkit skill instead of guessing the API. tenantkit fails closed: code that runs with no tenant gets an error, never the central database. An unsafe setup stops the app at boot with a named error, and the [configuration guide](docs/configuration.md#boot-errors) gives the fix for each one, so your agent catches its own mistakes before your users do.

Database-per-tenant multi-tenancy for [Laravel Rust](https://laravel.com/rust) applications (`laravel-rust` 0.5.x). The package is `laravel-tenantkit`; you import it as `tenantkit`.

tenantkit is an early, pre-1.0 release that has not run in production. It isolates tenant **databases** on PostgreSQL 13 or newer and on SQLite. It does not isolate the cache, queues, file storage, mail or sessions, and it has no shared-database or schema-per-tenant strategy. Read `docs/limits-and-operations.md` before you rely on it. Coming from 0.1? Read `docs/upgrade.md`.

## Using a coding agent?

tenantkit ships a version-matched agent skill, so an agent does not have to guess the API. Add to `Cargo.toml` (tenantkit has no default features, so name a driver on both crates, as in [Install](#install) below):

```toml
[dependencies]
laravel-rust = { version = "0.5", features = ["database-sqlite"] }
laravel-tenantkit = { version = "0.2", features = ["sqlite"] }
```

Then wire the provider and the `.env` as `docs/quickstart.md` describes, and run:

```sh
cargo run -- tenants:install-skill
```

The command copies the skill into `.agents/skills/tenantkit/`. It only runs once the provider and the `.env` are in place, because a provider that fails its boot checks makes every command exit 1. For an app that is not wired yet, copy the skill by hand from the tenantkit package source (run it in the app directory):

```sh
mkdir -p .agents/skills && cp -r "$(cargo metadata --format-version 1 | python3 -c 'import json,os,sys; print(next(os.path.dirname(p["manifest_path"]) for p in json.load(sys.stdin)["packages"] if p["name"]=="laravel-tenantkit"))')/agents/skills/tenantkit" .agents/skills/
```

Paste this prompt to your agent:

```text
Add database-per-tenant multi-tenancy to this app with tenantkit.
Follow the tenantkit skill in .agents/skills/tenantkit/ and the guides it points to.
Do not guess APIs and do not weaken any boot check.
Run the verify commands the skill lists and show me the results.
Tell me what you could not verify.
```

An `llms.txt` is an open item, for when a docs site exists.

## What it does

- Identifies the tenant from the request host (a subdomain of a central domain, or a registered custom domain), and, behind an authorizer, from a header or a path.
- Runs tenant code in an explicit scope. Inside it, the default database connection is the tenant's own database.
- Creates a tenant's database, runs your tenant migrations in it, tracks its status, and resumes a run that failed or died.
- Refuses to start when the configuration is unsafe (for example a queue that would store jobs in a tenant's database).
- Suspends, activates and deletes tenants. A suspended tenant is refused over HTTP, by `tenancy::run_active` (jobs, scheduled tasks, commands) and by `tenants:migrate`.
- Offers the route middleware `tenant_only` and `central_only`, and an opt-in tenant lookup cache.
- Fails closed: an unknown host or a `deleted` tenant is a 404 (400 with the host gate of `custom_domains()`, which serves custom domains; ownership of a domain is not verified), a `suspended` tenant is a 403 (503 with `TENANCY_SUSPENDED_STATUS=503`), a `pending`, `provisioning` or `failed` tenant is a 503, an ambiguous host is a 400, and code outside a tenant scope has no tenant.

## Install

```toml
[dependencies]
laravel-rust = { version = "0.5", features = ["database-sqlite"] }
laravel-tenantkit = { version = "0.2", features = ["sqlite"] }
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
- `docs/limits-and-operations.md`: what tenantkit does not do and how to run it safely.
- `docs/upgrade.md`: from 0.1 to 0.2.

The API documentation is on [docs.rs](https://docs.rs/laravel-tenantkit).

## License

MIT.
