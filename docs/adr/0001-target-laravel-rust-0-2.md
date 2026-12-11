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

## Amendment 2026-12-11: move to laravel-rust 0.3

Status: **Accepted** (owner request, 2026-12-11). laravel-rust 0.3.0 was released on 2026-12-08, three days before tenantkit 0.1.0. It replaces `sqlx` with the framework's own driver layer and renames the database API (`AnyConnection` → `Connection`, `AnyTransaction` → `Transaction`, `laravel::db::sqlx` removed). See `laravel-rust-0.3.0/docs/upgrade.md`.

- tenantkit 0.2 depends on `laravel-rust` and `laravel-rust-database` at `>=0.3, <0.4`. The port is the first M2 step ([M2-01](../plan/tasks/M2-01-laravel-rust-0-3.md)).
- tenantkit 0.1.x stays the line for laravel-rust 0.2. One codebase cannot serve both framework versions without forking the database layer, so 0.2 support is not kept on `main`.
- The direct `laravel-rust-database` dependency now also covers `MigrationsInternals::by_name`, which 0.3 moved off `Migrations` onto a trait that `laravel` does not re-export. It is used by the boot check that refuses a tenant migration set also registered on the application.
- Where 0.3 no longer exposes a value a safety check needs, the check refuses the configuration with a named error. It never assumes the safe case (M2 plan, D2).
- The rule above stands: every upstream minor bump is a deliberate migration step with a changelog entry, and a tenantkit release names the framework versions it was tested with.
