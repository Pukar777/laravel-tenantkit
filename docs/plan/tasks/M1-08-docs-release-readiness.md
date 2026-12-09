# M1-08: Documentation, crate metadata and v0.1.0 readiness (no publish)

Milestone: M1. Executor: **Sonnet medium**. Reviewer: **Sonnet high**. Security-critical: no, but every claim written here is a promise to users, so each one must be checked against the code or a test.
Repo: `/home/pukar777/projects/laravel-tenancy` (branch `main`, **do not commit**; the testbed is read-only in this step).
Depends on: M1-06 and M1-07 (committed). Run `source ~/.cargo/env` first in every shell.

## Goal
Make the v0.1.0 candidate ready for the owner to decide on publishing, **without publishing anything**:
1. A rustdoc pass over the whole public API, with a compile-checked crate-level quickstart.
2. User guides: quickstart, configuration reference, and the operational limits of v0.1.
3. Crate metadata, version `0.1.0`, a packaging check (`cargo package`, never `cargo publish`).
4. The `[0.1.0]` changelog entry and a README that tells the truth about the maturity.
5. `docs/process/v0.1.0-readiness.md`: the gate checklist, filled from real command output, plus the list of decisions that belong to the owner.

## Hard rules
- **Never run `cargo publish`** (not even `--dry-run`), never create a git tag, never push, never commit, never edit the ADRs (`docs/adr/`), `PROJECT.md`, `TASKS.md` or the plans (the orchestrator owns them; propose changes in the readiness file instead).
- Never claim a feature, status code, limit or behaviour you did not confirm in the code or a passing test. If a guide sentence cannot be backed, delete it or list it as an open item.
- No emojis. No marketing language. Short sentences.

## Context to read first
- `docs/plan/tasks/M1-plan.md` (all of it: the refinements R1-R10 and the risks K1-K12 become the "limits" documentation), `docs/plan/development-plan.md` M1 and the release rules section (search for "release" and "readiness"), `docs/plan/testbed-plan.md` section 7.
- `docs/adr/0003`, `0005`, `0006` (note the places where M1 deliberately differs: `prepare` folded into `wrap`, no `create_user`, lock mechanism, host-only identification; the readiness file proposes the ADR text changes).
- `PROJECT.md`, `README.md`, `CHANGELOG.md`, `SECURITY.md`, `Cargo.toml`, `crates/tenantkit/Cargo.toml`, `deny.toml`, `Makefile`.
- The committed source of `crates/tenantkit` (all of `src/`, the test names in `tests/`) and the testbed's `app/src/taskboard`, `app/src/app.rs`, `app/.env.testing`, `README.md` (the quickstart must match what the testbed really does).
- Cargo reference for packaging metadata: `https://doc.rust-lang.org/cargo/reference/manifest.html` (use only the facts you need; do not send any project details to any external service).

## Files in scope
- `crates/tenantkit/src/lib.rs` (crate docs) and rustdoc comments across `crates/tenantkit/src/**` (comments only; **no code changes** beyond doc attributes, `#[doc(..)]`, and adding missing `#[non_exhaustive]` or visibility fixes that the API audit below finds, each listed in the report).
- `crates/tenantkit/Cargo.toml`, `Cargo.toml` (workspace version and the `tenantkit` workspace dependency version), `crates/tenantkit/README.md`, `crates/tenantkit/LICENSE` (copies; see below), `Cargo.lock` (changes only through cargo).
- `docs/guide/quickstart.md`, `docs/guide/configuration.md`, `docs/guide/limits-and-operations.md`, `docs/guide/README.md` (index) (new).
- `README.md`, `CHANGELOG.md`, `docs/README.md` if it exists (link the guides), `Makefile` (two optional targets), `docs/process/v0.1.0-readiness.md` (new).
- Nothing in the testbed, nothing else.

## What to produce

### 1. Rustdoc pass
- `#![warn(missing_docs)]` is already a workspace lint; the build must be warning-free with `RUSTDOCFLAGS="-D warnings" cargo doc -p tenantkit --no-deps --all-features`.
- Crate-level docs in `lib.rs`: what the crate is, the isolation model in three sentences (database per tenant, explicit scope, fail closed), a feature table (`postgres`, `sqlite`, `mysql` (reserved, not usable for provisioning in 0.1), `redis`, `s3` (reserved)), and the **quickstart as a `no_run` doctest** that compiles: provider registration, tenant migrations, the `TENANCY_*` environment, creating a tenant, and reading data inside `tenantkit::run`. Doctests run only with a driver feature, so gate them: `#[cfg_attr(feature = "sqlite", doc = "...")]` is clumsy, so prefer `no_run` examples marked ```` ```no_run ```` and a `[package.metadata.docs.rs] all-features = true` entry. Run `cargo test -p tenantkit --doc --all-features`.
- Every public type, trait, function, enum variant and config field has a doc comment that says what it guarantees and, where relevant, what it **does not**. Error variants state their HTTP status (from `#[status]`). Security-relevant items (`Tenancy::run`, `central`, `ConnectionRegistry`, `DropConfirmation`, `ResolverChain`, `Identification`) say how they fail closed.
- Each module has a `//!` header of one to three sentences.
- Remove stale or misleading comments you find; report each.

### 2. Public API audit (read-only unless a fix is trivial and listed)
Produce a table in the readiness file: every `pub` item reachable from the crate root (use `cargo doc` output plus `grep -rn "pub "` and `cargo rustdoc -- -Z unstable-options --output-format json` only if available on stable-compatible tooling; otherwise manual). For each: kept public on purpose (yes or no), `#[non_exhaustive]` where the plan said so (`TenancyError`, `BootCheckError`, `TenantStatus`, `Strategy`, `BootWarning`), constructor invariants enforced (`TenantId`, `DomainName` cannot be built unchecked). Flag anything public that the plan did not list (`pub(crate)` candidates). Fix only the trivial ones.

### 3. Guides (`docs/guide/`)
- `quickstart.md`: install (dependency lines with the features), the central connection and `DB_CONNECTION`, adding the provider, the tenant migrations directory and the `migrations!` call (stressing that the tenant set is **not** passed to `with_migrations`), `.env` values, `tenants:create`, how a request is identified, reading data in a handler (no connection name anywhere), running code for a tenant from a command (`tenantkit::run`), and a worked 5-minute example that is the testbed TaskBoard reduced. Every code block is either compiled (the doctest) or copied verbatim from the testbed with a `Source:` line naming the file. Run the commands you document against the testbed or a scratch crate where practical and say in the report which you ran.
- `configuration.md`: a table of **every** `TENANCY_*` variable (name, type, default, meaning, example) generated from `TenancyConfig` and checked against the code; the connection pin variables the boot checks require (`DB_QUEUE_CONNECTION`, `DB_CACHE_CONNECTION`, `SESSION_CONNECTION`: confirm the real names from the M1-06 code); the connection budget formula with the worked default (38 pools) and how to size it for 2 and 4 instances; the list of every boot error with its cause and fix (one row per `BootCheckError` variant, text copied from the code).
- `limits-and-operations.md` (the honest page). It must cover, each backed by the plan or a test: only PostgreSQL 13+ and SQLite are provisioned (MySQL and MariaDB return `Unsupported`); the Postgres template connection must be configured as a **URL** (K5); identification is by host only; the default `trust_hosts` blocks custom domains in production unless the app configures hosts itself, and what to do: list the custom domains explicitly in `trust_hosts([...])`; do **not** recommend `["*"]` before the M2 `domain_gate` (R4, K8); a tenant left in `provisioning` by a crash returns `Conflict` until an operator moves it to `failed` with a documented SQL statement, then `tenants:create` resumes it (Q14); an unknown host is 404 and a non-ready tenant is 503 (R5); a central-host request to a tenant-only handler is a 500 `NoTenant` and why (K11); the soft connection cap and the `CapacityBelowExpected` warning (K2, K3); the migration lock holds one central connection for the length of a tenant migration and the idle-in-transaction caveat (K6); `tenants:migrate` is sequential and stops at the first failure (R9); the failure reason is logged, not stored (Q13); destructive operations need `TENANCY_ALLOW_DESTRUCTIVE=true` and a typed confirmation; the tables named `tenants` and `domains` are created in the central database (collision risk with an app's own tables); no cache, queue, storage, mail or session isolation yet (M2 and later) and no shared-database or schema strategies (M3, M5); the package depends on `laravel-rust` `>=0.2, <0.3` and on two upstream details (`Migrator` and `identifier` from `laravel-rust-database`, `Migrations::by_name`), with what happens if upstream changes them.
- `README.md` (index) linking the three guides and the ADRs.

### 4. Metadata, version, packaging
- Set the workspace version to `0.1.0` and update `tenantkit = { path = "crates/tenantkit", version = "0.1.0" }` in the workspace dependencies. (The testbed's dependency range `>=0.0.0, <0.2` keeps resolving; run `make test-all` there once at the end to prove it.)
- `crates/tenantkit/Cargo.toml`: `description` (one honest sentence), `readme = "README.md"`, `keywords` (at most 5, for example `laravel`, `multi-tenancy`, `tenant`, `saas`, `database`), `categories` (for example `web-programming`, `database`), `documentation` (docs.rs URL for the crate name), `[package.metadata.docs.rs] all-features = true`, `exclude` for `tests/fixtures` if not needed in the published package (tests need them, so exclude **tests** entirely only if the owner agrees; default: include `tests/` so downstream can read them, and report the package size), and make sure `database/migrations/*.rs` and `build.rs` **are included** (the `laravel::db::migrations!` macro embeds the directory relative to the manifest dir at build time, so the package breaks without it).
- Leave `repository` and `homepage` unset (`# TODO` already in the workspace manifest): the public repository URL is an owner decision. List it as a blocker for publishing in the readiness file; do not invent a URL.
- `crates/tenantkit/README.md`: a short crate README (what, status, a 15-line example, links by **relative description** because the repository URL is not decided: say "see the guides in the repository"). `crates/tenantkit/LICENSE`: a copy of the root `LICENSE` so the crate archive carries it.
- Packaging check: `cargo package -p tenantkit --list` (paste the file list, confirm `build.rs`, `database/migrations/*`, `README.md`, `LICENSE`, `src/**` are present and nothing unexpected such as `target/`, `.env`, editor files or `docs/` is), then `cargo package -p tenantkit` (builds and verifies the tarball locally; it needs the working tree clean or `--allow-dirty`, use `--allow-dirty` and say so). Paste the result and the archive size. Delete the generated `target/package` output if you want, never publish it.
- Optional Makefile targets: `doc` (`RUSTDOCFLAGS="-D warnings" cargo doc -p tenantkit --no-deps --all-features`) and `test-doc` (`cargo test -p tenantkit --doc --all-features`), and add `doc` to `check` only if it adds under 30 seconds; report either way.

### 5. Changelog and README
- `CHANGELOG.md`: replace the `[Unreleased]` placeholder content with a clean `[Unreleased]` (empty) and a new `## [0.1.0] - Unreleased` section (leave the date for the owner; Keep a Changelog format) listing: Added (core types, scoped context, bootstrapper chain, connection registry, resolvers and middleware, provider and boot checks, provisioning and migrator, three commands, central migrations, testbed-verified SEC-04, SEC-05, SEC-11), Known limits (a short list pointing at `limits-and-operations.md`). Only claim what is merged and tested.
- `README.md`: keep the pre-alpha warning (this is a 0.1 candidate, not production ready), add a short "What works in 0.1" and "What does not yet" list, a link to the quickstart, and the testbed command. No claims of production readiness.

### 6. `docs/process/v0.1.0-readiness.md`
Sections:
1. **Gate table**: each gate, the exact command, the result and date, filled from **runs you did in this step** (not copied from earlier reports): package `make check`; `make test`; `make test-features`; `cargo build -p tenantkit --no-default-features` (and with `--features postgres`, `--features sqlite`, `--features postgres,sqlite`); `RUSTDOCFLAGS="-D warnings" cargo doc ...`; `cargo test --doc`; `cargo nextest run -p tenantkit --all-features --stress-count 20` (zero failures); `cargo deny check`; `cargo audit`; the testbed `make test-all` (once here; three consecutive green runs were required in M1-07); `cargo package -p tenantkit` result; `grep -rn "unsafe" crates/tenantkit/src` (must be empty: the workspace forbids it); `grep -rnE "unwrap\(\)|expect\(|dbg!|println!" crates/tenantkit/src` outside `#[cfg(test)]` (must be empty or justified).
2. **SEC scenario mapping**: SEC-04, SEC-05, SEC-11 (and the invariants INV-1, INV-2, INV-3 as covered in M1) with the test file and test names that prove them, and what each does not yet cover (cache and queue in SEC-04 are M2).
3. **Public API audit table** (section 2 above).
4. **Deviations from the ADRs** (proposed text for the orchestrator, do not edit the ADRs): R1 to R10 in one line each with the ADR it touches.
5. **Owner decisions and blockers before publishing**: the public repository URL (`repository`, `homepage`, docs link), final crate name availability (run `cargo search tenantkit --limit 5` once, read-only, report the result as data, do not register anything), the licence holder line in `LICENSE`, the `SECURITY.md` contact path, the release date and the version tag, whether to ship `tests/` in the crate, whether to request upstream re-exports (`Migrator`, `identifier`, `Migrations::by_name`) from `laravel-rust`, and the go or no-go call. Mark each as open.
6. **Known limits** (link to the guide) and the **recommended next step** (M2 scope reminder).

## Acceptance (run these yourself; paste the output summary)
```
source ~/.cargo/env
cd /home/pukar777/projects/laravel-tenancy
make check
make test
make test-features
RUSTDOCFLAGS="-D warnings" cargo doc -p tenantkit --no-deps --all-features
cargo test -p tenantkit --doc --all-features
cargo nextest run -p tenantkit --all-features --stress-count 20
cargo package -p tenantkit --list
cargo package -p tenantkit --allow-dirty
cd /home/pukar777/projects/tenantkit-testbed && make test-all     # exit 0
git -C /home/pukar777/projects/laravel-tenancy status --short      # only the intended files
```
All exit 0. `git status` must show no tag, no new remote, no changes under `docs/adr/`, `PROJECT.md`, `TASKS.md`, `docs/plan/` except the new files named above.

## Out of scope
Publishing in any form, tags, pushing, a CI configuration, docs.rs build verification beyond the local `cargo doc`, a documentation website, code changes beyond doc comments and the trivial API fixes listed, new features, M2 work, edits to ADRs or plans, the testbed.

## Report
Files created and edited; the full gate table as run (command, exit code, one-line result); the package file list and archive size; every code-adjacent change beyond comments (visibility, `non_exhaustive`), with the reason; every guide statement you could not verify and removed or listed as open; the unresolved owner decisions; anything that makes you think the candidate is **not** ready, stated plainly.

## Orchestrator addition (from the M1-06 Opus review)
Document, each in the user-facing docs:
- DB-backed services tenantkit does NOT pin-check: failed jobs (`queue.failed`), job batches, a non-default `database` cache store, feature and workflow stores. Tell users to set `DB_*_CONNECTION` to central explicitly.
- `TENANCY_TEMPLATE_CONNECTION`: the tenant directory must never contain the central or template SQLite file (boot refuses it); with Postgres, a central database named `tenant_<id>` makes that one id unusable (refused per tenant, not at boot).
- The framework health route (`/up`) runs outside identification.
- A DB-touching global middleware installed before tenantkit's runs unscoped.
- `TENANCY_INSTALL_MIDDLEWARE=false` means the app owns identification (and `CentralDomainsMissing` becomes a warning).
- Boot creates the SQLite tenant directory.
- Never recommend `trust_hosts(["*"])` (R4); production custom domains need explicit `trust_hosts([...])` until M2.
- The boot error surface: `Application::boot()` returns the `BootCheckError`, `serve` refuses to bind, commands exit 1.
- `tenants:create` prints no migration count (accepted deviation); ids with `_` are unreachable by subdomain.

## Orchestrator addition (2026-12-09, for M1-09)
- Write the user guides under **`crates/tenantkit/docs/`** (`quickstart.md`, `configuration.md`, `limits-and-operations.md`), not `docs/guide/`, so they ship inside the crate as version-matched docs, the way `laravel-rust` ships its docs. `docs/guide/README.md` becomes a short index that links there. Do not exclude `docs/` from the package. M1-09 adds `documentation.md` and the agent skill next to them.

## Orchestrator addition (from the M1-07 Opus review)
- Proxy requirements in `limits-and-operations.md`: forward a valid host; never send a central `Host` upstream; a repeated `Host`, or a `Host` that disagrees with the absolute-form authority or HTTP/2 `:authority`, is refused with 400 (package fix after M1-07); behind a trusted proxy the first `X-Forwarded-Host` wins and a bad or empty one falls back to `Host`.
- `APP_DEBUG=false` in production: with debug on, the framework's 503 page for a suspended tenant echoes the host.
- The soft connection cap: busy pools are never evicted, so open pools can exceed `TENANCY_MAX_ACTIVE_POOLS` under load and drain back on the next miss; the real bound is in-flight requests times the pool size. Give the sizing formula.
- Never call `Provisioning::create` inside a central transaction: CREATE DATABASE and the tenant migrations run outside it, so a rollback leaves an orphan database that a later create of the same id would reuse (M2 refuses an already-migrated orphan; see the development plan).
- A destroyed tenant is `deleted` (404) and its id is never provisioned again unless an operator removes the row.
- The framework cancels a handler when the client disconnects.
- Release gate: add the testbed required-test list (every `sec_*` and `http_edge_*` passed, no unexpected skips) to the readiness checklist, and consider the SQLite `sec_` stress run.
- Proxy chains: the edge proxy must **overwrite** `X-Forwarded-Host`, never append. More than one value (a list or repeated lines, even the same value twice) is refused with 400 (package fix after M1-07), so two appending proxies make every request a 400.

