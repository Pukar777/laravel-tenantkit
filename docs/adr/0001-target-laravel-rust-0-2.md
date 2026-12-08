# ADR-0001: Target laravel-rust 0.2.x and ship as a ServiceProvider crate

Status: **Accepted**. Date: 2026-12-08

## Context
Laravel Rust (`laravel-rust`, MIT, github.com/laravel/rust-framework) is at 0.2.0 and changes quickly: four releases in its first week. Before 1.0, APIs may break. Packages integrate through `laravel::foundation::ServiceProvider`, which the app registers explicitly with `with_providers`. At least six community tenancy crates export the library name `tenancy`, so their names collide.

## Decision
- Depend on `laravel-rust = { version = ">=0.2, <0.3", default-features = false }`. Enable driver features through our own features: `postgres`, `mysql`, `sqlite`, `redis`, `s3`.
- Do not pin an exact version. Run CI against both the **oldest and newest** 0.2.x releases, plus a weekly job against the latest upstream to catch breakage early.
- Ship one `TenancyServiceProvider`, which registers the config section, middleware, commands, central migrations, and cache and session drivers.
- Use a crate and library name that no one else uses (to be chosen, for example `tenantkit`). Do not use `tenancy`.
- Rust edition and MSRV follow the framework (Rust 1.99+).
- Do not depend on `spatie-laravel-package-tools` at first. We may adopt it if it removes real boilerplate.
- A direct dependency on `laravel-rust-database` (same `>=0.2, <0.3` range) is allowed **only** for `Migrator`, which the facade does not re-export (spike S2). It always unifies with the framework's exact pin. Drop it if upstream re-exports `Migrator`.

## Consequences
- Every upstream minor bump (0.3) needs a deliberate migration and a changelog entry.
- If the framework adds native tenancy primitives (global scopes, job middleware), we adopt them and drop our workarounds.
