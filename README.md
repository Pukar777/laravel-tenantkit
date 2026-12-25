# tenantkit

**Multi-tenancy for Laravel Rust, built for coding agents.** Your agent works from a version-matched tenantkit skill instead of guessing the API. tenantkit fails closed: code that runs with no tenant gets an error, never the central database. An unsafe setup stops the app at boot with a named error, and the [configuration guide](crates/tenantkit/docs/configuration.md#boot-errors) gives the fix for each one, so your agent catches its own mistakes before your users do.

tenantkit is a multi-tenancy toolkit for Laravel Rust (`laravel-rust` 0.5.x) applications. It isolates tenants with one database per tenant. The package is `laravel-tenantkit`; you import it as `tenantkit`.

> **Early release:** version 0.1.0 is the first release. It has not run in production. Do not use it for data you cannot lose or expose.

## Using a coding agent?

tenantkit ships a version-matched agent skill, so an agent does not have to guess the API. Add to `Cargo.toml` (tenantkit has no default features, so name a driver on both crates, as in the [quickstart](crates/tenantkit/docs/quickstart.md)):

```toml
[dependencies]
laravel-rust = { version = "0.5", features = ["database-sqlite"] }
laravel-tenantkit = { version = "0.1", features = ["sqlite"] }
```

Then wire the provider and the `.env` as the quickstart describes, and run:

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

## What works in 0.1

- Tenant identification by request host: a subdomain of a central domain, or a registered custom domain.
- An explicit tenant scope. Inside it, the default database connection is the tenant's own database. Code outside a scope has no tenant.
- Database per tenant on PostgreSQL 13 or newer and on SQLite.
- Provisioning: create a tenant's database, run your tenant migrations in it, track its status.
- A bounded registry of tenant connection pools.
- Boot checks that refuse to start an unsafe configuration (for example a database queue that is not pinned to the central connection).
- Commands: `tenants:create`, `tenants:provision`, `tenants:list`, `tenants:migrate`, `tenants:install-skill`.
- Tests against real PostgreSQL 17 and SQLite in a separate test application (the testbed). SEC-04 (concurrent requests), SEC-05 (failure cleanup) and SEC-11 (connection reuse after a tenant switch) are verified on PostgreSQL and SQLite. They do not cover cache or queue work, which 0.1 does not isolate.

## What does not work yet

- No isolation of the cache, queues and jobs, file storage, mail or sessions.
- No shared-database or schema-per-tenant strategy.
- No MySQL or MariaDB provisioning.
- No verification that a tenant owns its custom domain. `tenant_only` and `central_only` route middleware exist, but nothing detects a route you forget to mark.

The full list, with what to do about each, is in [limits-and-operations.md](crates/tenantkit/docs/limits-and-operations.md).

## Start here

- [Quickstart](crates/tenantkit/docs/quickstart.md)
- [Configuration reference](crates/tenantkit/docs/configuration.md)
- [Limits and operations](crates/tenantkit/docs/limits-and-operations.md)
- [Guide index](docs/guide/README.md)
- [PROJECT.md](PROJECT.md) for the project concepts, and [docs/](docs/) for research, ADRs and the development plan.

## Testing

The testbed is a separate repository that uses tenantkit like a customer would. With Docker running, from the testbed directory:

```sh
make test-all
```

It starts the databases it needs, runs every test cell, prints a summary and removes its containers.
