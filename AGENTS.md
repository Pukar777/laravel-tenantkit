# tenantkit

tenantkit is a database-per-tenant multi-tenancy crate for Laravel Rust (`laravel-rust` 0.5.x). The package is `laravel-tenantkit`; the library is imported as `tenantkit`. It is pre-1.0.

## Project Layout

- `crates/tenantkit/src/` — the crate. `tenancy.rs` is the tenant scope (`tenantkit::tenancy::run`, `central`, `current`, `try_current`, `is_central`, `spawn`); `resolve/` and `identify.rs` identify the tenant from the host, a header or a path; `middleware.rs` has `identify_tenant`, `tenant_only` and `central_only`; `domain_gate.rs` is the opt-in host gate and `domains.rs` adds and removes custom domains; `registry/` holds the bounded tenant connection pools; `provision/` creates tenant databases (PostgreSQL, SQLite); `gate.rs` is the status gate, `active.rs` holds `tenancy::run_active`, and `lifecycle.rs` suspends, activates and deletes tenants; `migrate.rs` runs the tenant migrations (`TenantMigrator`); `migrations.rs` holds the central `tenants` and `domains` migrations; `repository/` is the central `tenants` and `domains` store and the optional lookup cache (`fence.rs` invalidates it around every write, `cached.rs` is read by identification only); `boot.rs` and `provider.rs` hold `TenancyServiceProvider` and the boot checks; `commands/` has the `tenants:*` commands; `error.rs`, `util.rs` (`scrub`) and the id, domain and status types are the shared base.
- `crates/tenantkit-testing/` — placeholder for a public conformance test kit (no API yet).
- `crates/tenantkit/tests/` — integration tests (SQLite, plus PostgreSQL in `provider_postgres.rs`).
- `crates/tenantkit/docs/` — the guides that ship in the crate: quickstart, configuration, limits and operations.
- `docs/adr/` — architecture decisions. `docs/spec/` — the portable spec and the security scenarios. `docs/plan/tasks/` — one brief per step. `docs/process/` — the agent workflow.
- `PROJECT.md` — project concepts. `TASKS.md` — the task list.

## Commands

- Run `source ~/.cargo/env` first in a fresh shell.
- Full gate: `make check` (fmt, clippy `-D warnings`, `cargo deny`, `cargo audit`, rustdoc).
- Tests: `make test` (`cargo nextest run --workspace --all-features`); doctests: `make test-doc`.
- Driver builds: `make test-features` (postgres, mysql and sqlite, each alone).
- Rustdoc: `RUSTDOCFLAGS="-D warnings" cargo doc -p laravel-tenantkit --no-deps --all-features` (same as `make doc`).
- Stress one test binary: `cargo nextest run -p laravel-tenantkit --all-features -E 'binary(registry)' --stress-count 20`.
- Format: `make fmt`. Bare `cargo fmt` does not reach the modules declared inside the `cfg_db!` macro, so the Makefile also runs `rustfmt --edition 2024` on every source file.

## Workflow

One brief per step in `docs/plan/tasks/`. An executor writes tests first, then code. A reviewer re-runs the checks and returns PASS or a numbered fix list. At most 2 fix rounds, then the step goes back to the orchestrator. Only the orchestrator commits. The authority is [docs/process/agent-workflow.md](docs/process/agent-workflow.md) and [PROJECT.md §13](PROJECT.md#13-agentic-development-instructions); read them instead of relying on this summary.

## Hard rules

- Fail closed. Never fall back from "tenant unknown" to "central", and never weaken a boot check to make something pass.
- Test names written in a brief are a contract: use those names.
- No `unwrap` or `expect` outside tests. Functions under 50 lines, files under 800 lines.
- Never invent a framework API. Read the `laravel-rust` source under `~/.cargo/registry/src/*/laravel-rust*-0.5.*/` and cite `file:line`.
- Never commit, push, tag or publish unless the user approves.
- Driver and database errors go through `util::scrub()` before they are logged or returned.
- Never edit ADRs, `PROJECT.md`, `TASKS.md` or plans unless the brief says so; propose the change instead.

## Security model

- A tenant owns a database or a file. The tenant is an explicit task-local scope, never a global or a `static`.
- Code outside a scope has no tenant, and tenant-only APIs return an error instead of a default tenant.
- An unknown host or a `deleted` tenant is 404 (400 with `custom_domains()`, from the host gate in `domain_gate.rs`), a `suspended` tenant is 403 (503 with `TENANCY_SUSPENDED_STATUS=503`), a `pending`, `provisioning` or `failed` tenant is 503, an ambiguous host is 400.
- `gate.rs` is the only place that decides whether a tenant may be served. Jobs and scheduled tasks enter a tenant through `tenancy::run_active`; `tenancy::run` does not check the status.
- An unsafe configuration stops boot with a named error (INV-3); never route around it.
- Scenarios SEC-01 to SEC-12 and the invariants INV-1 to INV-3 are in [docs/spec/security-scenarios.md](docs/spec/security-scenarios.md).

## Skills

The `tenantkit` agent skill lives in `crates/tenantkit/agents/skills/tenantkit/` (it is for apps that use tenantkit; apps install it with `tenants:install-skill`).
