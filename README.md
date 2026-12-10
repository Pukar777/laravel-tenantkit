# tenantkit

tenantkit is a multi-tenancy toolkit for Laravel Rust (`laravel-rust` 0.2.x) applications. Version 0.1 isolates tenants with one database per tenant.

> **Pre-alpha warning:** version 0.1.0 is a release candidate. It is not published and it has not run in production. Do not use it for data you cannot lose or expose.

## What works in 0.1

- Tenant identification by request host: a subdomain of a central domain, or a registered custom domain.
- An explicit tenant scope. Inside it, the default database connection is the tenant's own database. Code outside a scope has no tenant.
- Database per tenant on PostgreSQL 13 or newer and on SQLite.
- Provisioning: create a tenant's database, run your tenant migrations in it, track its status.
- A bounded registry of tenant connection pools.
- Boot checks that refuse to start an unsafe configuration (for example a database queue that is not pinned to the central connection).
- Commands: `tenants:create`, `tenants:list`, `tenants:migrate`.
- Tests against real PostgreSQL 17 and SQLite in a separate test application (the testbed). SEC-04 (concurrent requests), SEC-05 (failure cleanup) and SEC-11 (connection reuse after a tenant switch) are verified on PostgreSQL and SQLite. They do not cover cache or queue work, which 0.1 does not isolate.

## What does not work yet

- No isolation of the cache, queues and jobs, file storage, mail or sessions.
- No shared-database or schema-per-tenant strategy.
- No MySQL or MariaDB provisioning.
- No central-only and tenant-only route middleware, no per-domain verification, no command to retry a tenant stuck in `provisioning`.
- Not published to crates.io.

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
