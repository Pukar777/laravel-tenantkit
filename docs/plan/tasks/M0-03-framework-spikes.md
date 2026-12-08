# M0-03: Framework spikes 1–7

Milestone: M0. Executor: Sonnet high (the results drive security-critical design). Reviewer: the orchestrator.
Where: inside the testbed app `/home/pukar777/projects/tenantkit-testbed/app`, in `src/spikes/` behind a Cargo feature `spikes`. Use its Docker services (`make up MATRIX=db-pg`; pgbouncer is in the `pg` profile).

## Goal
Answer seven questions about Laravel Rust 0.2.0 **with running code**, not by reading alone. Each answer decides a design in [ADR-0002 through ADR-0007](../../adr/README.md). An answer of "not possible" is a valid result. A guess is not.

## Rules
- Read the framework source under `~/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/laravel-rust-*-0.2.0/` and the docs at `https://laravel.com/rust/docs/0.x/<page>.md`. Cite file paths and line numbers for every API you rely on.
- Each spike is a test (`#[laravel::test]` or a plain `#[tokio::test]`), run with `cargo nextest run --features spikes -E 'test(spike_)'`. It must **assert** the behaviour, not print it.
- Do not edit the package repo except to write the results file below. No git commits. Clean up the Docker containers when you finish (`make down`).
- Memory is limited (about 11 GB). No parallel heavy builds.

## Questions

**S1: Pool hooks and RLS delivery (ADR-0004).**
- (a) Can app or package code set SQLx `PoolOptions` hooks (`after_connect`, `before_acquire`, `after_release`) on a Laravel Rust connection? Look at `ConnectionConfig` and the pool construction.
- (b) Independent of (a), build the real scenario on Postgres:
  - A `notes(tenant_id, body)` table with `ENABLE` and `FORCE ROW LEVEL SECURITY` and a policy using `current_setting('app.tenant_id')`.
  - The app connects as a **non-owner role without BYPASSRLS** (create it in the spike).
- Prove which mechanism scopes **model and query-builder** queries correctly:
  - `db::transaction(async |tx| { set_config('app.tenant_id', $1, true); <model queries> })`. Do model queries inside the closure use the same transaction automatically?
  - The pool hooks, if (a) is possible.
- Assert that:
  - Outside the scope, queries error (missing setting).
  - The setting does not leak to the next checkout.
  - The above holds when connecting **through pgbouncer** in transaction mode (port 56432).

**S2: Programmatic migrations (ADR-0005).**
- Can a `laravel::db::migrations!` set be run from Rust against a connection added at runtime with `DatabaseManager::add_connection`?
- Can a separate "tenant" migration set coexist with the app's central set, without the tenant set being applied to central by `laravel migrate`?
- If neither is possible, evaluate the fallback: start `laravel migrate --database <name>` (or the app binary's `migrate` subcommand) as a subprocess. Does `--database` accept a connection that only exists at runtime? What would be needed?

**S3: Context and connection propagation (ADR-0002, ADR-0007).**
For each carrier — `laravel::task::spawn`, a queued job on the `sync` driver, a queued job on the `database` driver processed by a real `queue:work` worker, and an event `dispatch_background` — report whether each of these is visible inside the carrier:
- (a) a `context::add` value
- (b) a `context::add_hidden` value
- (c) the `db::using_connection` override

Also: does a panic or early `?` inside `using_connection` leave any state behind for the next task on that worker? (A small check is enough.)

**S4: Model hooks (ADR-0004 tier B).**
- Confirm the exact `#[model(hooks)]` / `Hooks` API from the source.
- A `creating` hook sets `tenant_id` from context. Assert which write paths run it and which skip it: `create!`, the builder `create()`, `insert`, `upsert`, `update!` and query-level `delete`, `first_or_create`.

**S5: Tenant-prefixing cache store (ADR-0007).**
- Implement the `laravel::cache::Store` trait as a wrapper around an inner store, registered with `app.cache().extend("tenant", ..)` from a provider's `register`.
- Prove it can read `laravel::context` on **each call**, and that it prefixes keys.
- Report how `flush` and locks can be scoped. Report any trait methods that make wrapping impossible.

**S6: trust_hosts and custom domains (ADR-0006).**
- With `APP_ENV=production`, can trusted hosts be extended at runtime (after boot) for newly created custom domains?
- If not, can the check be disabled or wildcarded so a package can validate hosts itself against a `domains` table?
- Show the HTTP status for an untrusted host before and after.

**S7: Cost of many lazy pools (ADR-0005).**
- Register 200 connections lazily (no queries), then run one query on 50 of them, then `remove_connection` them all.
- Measure process RSS and open file descriptors (`/proc/self/status`, `/proc/self/fd`) at each stage, and the time `remove_connection` takes.
- Report the numbers and a recommended default LRU cap and `max_connections` per tenant.

## Deliverable
Write `/home/pukar777/projects/laravel-tenancy/docs/research/spike-results.md`. For each spike:
- **Answer** (yes, no or partial, one line)
- **Evidence** (the test name, assertion, command output summary, and source file:line references)
- **Minimal code** (the essential snippet)
- **Implication** for the named ADR (the recommended mechanism and the fallback if needed)

Then remove the `src/spikes/` code and the `spikes` feature from the testbed, so `make test-all` still passes unchanged. Keep the snippets in the results file.

## Acceptance
- Every spike has an asserted test whose output is in the results file.
- `make test-all` in the testbed still exits 0 after cleanup.
