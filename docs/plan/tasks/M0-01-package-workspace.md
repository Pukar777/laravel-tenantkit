# M0-01: Package workspace skeleton

Milestone: M0. Executor: Sonnet medium. Reviewer: Sonnet high. Security-critical: no.
Repo: `/home/pukar777/projects/laravel-tenancy` (git initialized, branch `main`, **do not commit**).

## Goal
Create the Cargo workspace for the `tenantkit` package with strict quality gates. **No tenancy logic yet.** `make check` and `make test` must pass.

## Context
- Read `PROJECT.md`, `docs/plan/development-plan.md` §2 and §5, and `docs/adr/0001-target-laravel-rust-0-2.md` first.
- Toolchain: rustc 1.100.1. Installed tools: cargo-nextest, cargo-deny, cargo-audit, cargo-semver-checks, cargo-llvm-cov. Run `source ~/.cargo/env` first in every shell.
- Framework: `laravel-rust` 0.2.0, imported as `laravel`. Its source is at `~/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/laravel-rust-0.2.0/`. Its feature names include `database-postgres`, `database-mysql`, `database-sqlite`, `redis`, `s3`. **Verify every feature name in that Cargo.toml before using it. Do not guess.**

## Deliverables
1. Root `Cargo.toml` workspace:
   - `resolver = "3"`, members `crates/*`.
   - `[workspace.package]`: `edition = "2024"`, `rust-version = "1.99"`, `license = "MIT"`, `repository` left as a TODO comment.
   - `[workspace.dependencies]`: `laravel = { package = "laravel-rust", version = ">=0.2, <0.3", default-features = false }`.
   - `[workspace.lints.rust]`: `unsafe_code = "forbid"`, `missing_docs = "warn"`.
   - `[workspace.lints.clippy]`: `all = { level = "deny", priority = -1 }`, `unwrap_used = "warn"`, `expect_used = "warn"`, `dbg_macro = "deny"`, `print_stdout = "warn"`.
2. `crates/tenantkit/`, a library:
   - Inherits the workspace package fields and lints.
   - Features: `default = []`, `postgres`, `mysql`, `sqlite`, `redis`, `s3`, each mapping to the matching `laravel` feature (verified).
   - `src/lib.rs` contains only crate-level rustdoc (purpose, "pre-alpha, no public API yet", links to PROJECT.md concepts) and `#![forbid(unsafe_code)]`. No speculative modules.
3. `crates/tenantkit-testing/`, a library: the same setup, with docs saying it will hold the public conformance test kit. It depends on `tenantkit` by path.
4. `rust-toolchain.toml`: `channel = "stable"`, components `rustfmt`, `clippy`, `llvm-tools`.
5. `rustfmt.toml` with minimal settings (`edition = "2024"`).
6. `deny.toml`:
   - Advisories: deny vulnerabilities and unmaintained crates.
   - Bans: warn on duplicates.
   - Sources: crates.io only.
   - Licenses: an allow-list of permissive licenses only. Start with MIT, Apache-2.0, Apache-2.0 WITH LLVM-exception, BSD-2-Clause, BSD-3-Clause, ISC, Unicode-3.0, Zlib, and add only what the real dependency tree needs. **Report every license you had to add and which crate needed it.** Never allow GPL, AGPL or LGPL. If a dependency needs one, stop and report it.
7. `.config/nextest.toml` with `default` and `ci` profiles. The `ci` profile writes JUnit to `target/nextest/ci/junit.xml`, uses `fail-fast = false`, and **`retries = 0`**.
8. `Makefile` targets:
   - `check`: `cargo fmt --all --check`, clippy (`--workspace --all-targets --all-features -- -D warnings`), `cargo deny check`, `cargo audit`
   - `test`: `cargo nextest run --workspace --all-features`
   - `test-features`: build each DB feature on its own with `--no-default-features`
   - `coverage`: `cargo llvm-cov nextest --workspace --all-features`
   - `fmt`, `clean`
9. Repo files:
   - `.gitignore` (target, IDE files, `.env*` except `.env.example`)
   - `LICENSE` (MIT, copyright "tenantkit contributors", year 2026)
   - `CHANGELOG.md` (Keep a Changelog format, `[Unreleased]` with "Initial workspace skeleton")
   - `SECURITY.md` (report privately via GitHub Security Advisories, 72h acknowledgement target, no email address)
   - `README.md` (one paragraph, pre-alpha warning, links to PROJECT.md and docs/)
10. One trivial unit test per crate (for example, asserting the crate version constant from `env!("CARGO_PKG_VERSION")` is not empty), so nextest has something to run.

## Out of scope
Any tenancy types or modules, CI workflow files, publishing, `docs/` content (do not edit anything under `docs/`), and git commits.

## Acceptance criteria (run these yourself and paste the output summary)
- `make check` exits 0.
- `make test` exits 0.
- `make test-features` exits 0.
- `cargo doc --workspace --no-deps --all-features` exits 0 with no warnings.

## Report
Files created, the exact commands with pass or fail, licenses added to deny.toml and why, any deviation from this brief, and anything surprising in the laravel-rust feature set.
