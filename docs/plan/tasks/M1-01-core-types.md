# M1-01: Core types, errors and config

Milestone: M1. Executor: **Sonnet high** (the id feeds database names and file paths). Reviewer: Sonnet high. Security-critical: **yes** (input validation of identifiers).
Repo: `/home/pukar777/projects/laravel-tenancy` (branch `main`, **do not commit**).
Depends on: M0-01 (workspace skeleton, already committed). Run `source ~/.cargo/env` first in every shell.

## Goal
Add the foundational, database-free types of `tenantkit`: `TenantId`, `DomainName`, `TenantStatus`, `Strategy`, `Tenant`, `NewTenant`, `TenantRef`, `TenancyError`, `BootCheckError`, `TenancyConfig` (a derived config section) with its connection budget, and the naming helpers. Also add the workspace dependencies that every later step uses and the `cfg_db!` gating macro. **No context, no database access, no HTTP.**

## Context to read first
- `docs/plan/tasks/M1-plan.md` §1 (R1), §3.1 (the exact public API for this step), §4 (naming), §7 (dependencies). This brief repeats the signatures; if they differ, the plan wins and you report the difference.
- `docs/adr/0002-tenant-context-via-laravel-context.md` and `docs/adr/0005-database-and-schema-per-tenant.md` (budget formula), `PROJECT.md` (concepts).
- Framework source, `REG=~/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f`:
  - `REG/laravel-rust-macros-0.2.0/src/section.rs` and `REG/laravel-rust-0.2.0/docs/configuration.md` lines 167-203: `#[derive(Section)]`, `#[env("NAME", default = .., seconds, separator = ",")]`. The derive **generates `Default` and `from_env`**, so do not also derive `Default`.
  - `REG/laravel-rust-0.2.0/docs/errors.md` lines 112-146: `#[derive(Status)]`, `#[status(404)]`, default 500. `REG/laravel-rust-core-0.2.0/src/error.rs` lines 452-460 (`From<E: Into<anyhow::Error>> for laravel::Error`), 698-716 (only 4xx messages are shown to the client).
  - `REG/laravel-rust-core-0.2.0/src/config/env.rs` line 98 (`Env::set(Vec<(String, String)>)`), `Env: Default`.
- Facade paths: `laravel::config::{Section, Env}`, `laravel::errors::Status`, `laravel::time::{Timestamp, ExactDuration}`.
- Never invent a framework API. Cite `file:line` in the report for each one you used that is not in the plan.

## Files in scope
Create or edit only these:
- `Cargo.toml` (workspace): add to `[workspace.dependencies]` (versions from the lock): `tokio = { version = "1", default-features = false }`, `serde = { version = "1", features = ["derive"] }`, `serde_json = "1"`, `thiserror = "2"`, `tracing = "0.1"`, `url = "2"`, `laravel_database = { package = "laravel-rust-database", version = ">=0.2, <0.3", default-features = false }`, `tempfile = "3"`.
- `crates/tenantkit/Cargo.toml`:
  - `[dependencies]`: `laravel.workspace`, `serde.workspace`, `serde_json.workspace`, `thiserror.workspace`, `tracing.workspace`, `tokio = { workspace = true, features = ["rt", "sync", "time"] }`, `url.workspace`, `laravel_database.workspace`.
  - Driver features keep forwarding to `laravel/database-*` and now also to `laravel_database/database-*`: `postgres = ["laravel/database-postgres", "laravel_database/database-postgres"]` (same for `mysql`, `sqlite`). `redis` and `s3` unchanged.
  - `[dev-dependencies]`: `tokio = { workspace = true, features = ["macros", "rt-multi-thread", "time"] }`, `tempfile.workspace`.
  - Dependencies that this step does not use yet (`tokio`, `url`, `laravel_database`, `tracing`) will trip the unused-dependency lint if the repo has one; silence each with `use x as _;` in `lib.rs` plus a `// used from M1-02/M1-04 on` comment, and remove those lines in the step that starts using the crate.
- `crates/tenantkit/src/lib.rs`, `util.rs`, `error.rs`, `id.rs`, `domain.rs`, `status.rs`, `tenant.rs`, `naming.rs`, `config.rs` (new, except `lib.rs`).
- `deny.toml` only if `cargo deny check` needs it (report every change; all listed crates are already in `Cargo.lock`, so none is expected).

## What to implement (exact signatures)

`lib.rs`: crate docs (update the "no public API yet" sentence), `#![forbid(unsafe_code)]`, the module tree, root re-exports (`TenantId`, `DomainName`, `TenantStatus`, `Strategy`, `Tenant`, `NewTenant`, `TenantRef`, `TenancyError`, `BootCheckError`, `TenancyConfig`, `ConnectionBudget`), and:
```rust
/// Compiles the items only when a database driver feature is enabled. The framework's `database`
/// feature does not compile without a driver, so everything that touches `laravel::db` is gated.
macro_rules! cfg_db {
    ($($item:item)*) => { $( #[cfg(any(feature = "postgres", feature = "mysql", feature = "sqlite"))] $item )* };
}
```
(`#[allow(unused_macros)]` until M1-03 uses it. Declare it before the modules that will use it.)

`util.rs`:
```rust
pub type BoxFuture<'a, T> = std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send + 'a>>;
pub fn fnv1a64(bytes: &[u8]) -> u64;   // 64-bit FNV-1a: offset 0xcbf29ce484222325, prime 0x100000001b3
```

`id.rs`:
```rust
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TenantId(String);
impl TenantId {
    pub const MIN_LEN: usize = 3;
    pub const MAX_LEN: usize = 40;
    pub fn parse(value: &str) -> Result<Self, TenancyError>;
    pub fn as_str(&self) -> &str;
}
// FromStr (Err = TenancyError), TryFrom<String>, AsRef<str>, Display, Debug (prints `TenantId("acme")`),
// Serialize (as a string), Deserialize (through parse; a non-string or invalid string is an error).
```
Rule: `^[a-z][a-z0-9_]{2,39}$`. **Implement it with a byte check, not with a regex crate**: a regex `$` accepts a trailing `\n`, which would let `"acme\n"` through into a database name. No normalisation: `"Acme"` is rejected, not lowercased. `parse` returns `InvalidTenantId { reason }` where `reason` is a `&'static str` such as `"too short"`, `"too long"`, `"must start with a lowercase letter"`, `"only lowercase letters, digits and underscores are allowed"`. The error never contains the input.

`domain.rs`:
```rust
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub struct DomainName(String);
impl DomainName {
    pub fn parse(value: &str) -> Result<Self, TenancyError>;
    pub fn as_str(&self) -> &str;
    pub fn is_subdomain_of(&self, parent: &DomainName) -> bool;
}
// FromStr, TryFrom<String>, AsRef<str>, Display, Serialize, Deserialize like TenantId.
```
Rules for `parse`: ASCII only (an IDN must arrive as punycode `xn--..`); lowercase ASCII letters in the result (input may have uppercase); drop **one** trailing dot (`"a.test."` becomes `"a.test"`, `"a.test.."` is an error); one or more labels separated by `.`; each label 1 to 63 characters of `[a-z0-9-]`, not starting or ending with `-`; total length 1 to 253; no port, no `*`, no `_`, no whitespace, no NUL, no path or scheme. `"localhost"` and `"127.0.0.1"` are valid names. `is_subdomain_of`: `self` ends with `"." + parent` (strict; equal names are not subdomains; `"ba.test"` is not a subdomain of `"a.test"`). Errors: `InvalidDomain { reason }`, never echoing the input.

`status.rs`: `TenantStatus` and `Strategy` exactly as in plan §3.1, including the transition table (copy it into the rustdoc). `Strategy` is `#[non_exhaustive]` with the single variant `Database`. `as_str` values: `pending provisioning ready suspended failed deleted`, `database`. `FromStr` is case sensitive and returns `InvalidStatus` on unknown input.

`tenant.rs`: `Tenant { id, status, strategy, data: serde_json::Value, created_at: laravel::time::Timestamp }`, `NewTenant { id, strategy, data }` with `NewTenant::new(id)` (strategy `Database`, `data` = an empty JSON object), `TenantRef { id, strategy }` with serde, and `impl From<&Tenant> for TenantRef`. Derive `Clone, Debug` on `Tenant` and `NewTenant`; `Clone, Debug, PartialEq, Eq, Serialize, Deserialize` on `TenantRef`.

`error.rs`: `TenancyError` and `BootCheckError` exactly as in plan §3.1 (names, fields, `#[status]` codes, texts). Add `impl From<laravel::Error> for TenancyError` mapping to `Database(format!("{error:#}"))` (`laravel::Error` is not `std::error::Error`, so `#[from]` is impossible). Rustdoc each variant and state the rule: 4xx texts are generic because they reach the client; 5xx texts go to logs and the CLI; **no variant may carry or print a connection URL, a password, a host header or a SQL fragment**.

`config.rs`: `TenancyConfig` with the fields, env names and defaults in plan §3.1 (`#[derive(Debug, Clone, laravel::config::Section)]`), its methods `central_connection_name`, `template_connection_name`, `budget`, `capacity`, and `ConnectionBudget` with `capacity()`:
```rust
// (8 * (server_max_connections - reserved)) / (10 * instances * per_tenant), integer math, saturating
// subtraction, `instances` and `per_tenant` treated as at least 1, result never below 1.
pub const fn capacity(&self) -> usize;
```
`capacity()` on `TenancyConfig` returns `max_active_pools` when set (clamped to at least 1) else `budget().capacity()`. Document each field with its env variable.

`naming.rs`: `CONNECTION_PREFIX`, `connection_name`, `database_name`, `sqlite_file_name`, `advisory_lock_key` exactly as in plan §3.1 (`advisory_lock_key` = `fnv1a64(format!("tenantkit:migrate:{id}").as_bytes()) as i64`).

Every `pub` item has rustdoc (`missing_docs` is `-D warnings` under `make check`).

## Tests to write FIRST (RED, then implement)
Put unit tests in each module's `#[cfg(test)] mod tests` with `#![allow(clippy::unwrap_used, clippy::expect_used)]` on the module. Write them, run them, see them fail to compile or fail, then implement. Names below are the contract.

`id.rs`
- `parses_valid_ids`: `abc`, `acme`, `a_b`, `a12`, `t_0_x`, and a 40-character id are accepted and `as_str` returns the input.
- `rejects_empty_and_too_short`: `""`, `"a"`, `"ab"` give `InvalidTenantId`.
- `rejects_too_long`: 41 characters is rejected, 40 is accepted.
- `rejects_uppercase_without_normalising`: `"Acme"`, `"ACME"` are errors (not lowercased).
- `rejects_bad_first_character`: `"1abc"`, `"_abc"` are errors.
- `rejects_separators_and_punctuation`: `"a-b"`, `"a.b"`, `"a/b"`, `"a b"`, `"a:b"`, `"a\\b"` are errors.
- `rejects_nul_newline_and_non_ascii`: `"acme\0"`, `"acme\n"`, `"acme "`, `"\u{e1}cme"`, `"acm\u{e9}"` are errors (the trailing newline case is the regex trap).
- `rejects_sql_and_path_payloads`: `"a'; drop table x;--"`, `"../etc"`, `"tenant_x\""`, `"a%2e%2e"` are errors.
- `error_never_echoes_the_input`: for a payload `"s3cr3t'; --"` the error's `to_string()` and `{:?}` do not contain `s3cr3t`.
- `every_accepted_id_is_a_safe_identifier_and_path`: over a table of accepted ids, each is ASCII lowercase letters, digits and `_` only, starts with a letter, and `database_name(&id)` is at most 47 characters.
- `display_fromstr_and_tryfrom_agree`: `Display` equals the input, `"acme".parse()`, `TenantId::try_from("acme".to_owned())` equal `parse`.
- `serde_round_trip_as_plain_string`: `serde_json::to_string` gives `"\"acme\""`, and parsing it back is equal.
- `deserialize_rejects_invalid_and_non_strings`: `"\"Acme\""`, `"\"a\""`, `"42"`, `"null"`, `"[\"acme\"]"` all fail.

`domain.rs`
- `parses_and_lowercases`: `"Acme.Example.TEST"` becomes `"acme.example.test"`.
- `drops_exactly_one_trailing_dot`: `"a.test."` is `"a.test"`; `"a.test.."` is an error.
- `accepts_single_label_and_ip_like_names`: `"localhost"`, `"127.0.0.1"` are accepted.
- `rejects_malformed_names`: `""`, `"."`, `"a..b"`, `".a.test"`, `"-a.test"`, `"a-.test"`, `"a_b.test"`, `"a b.test"`, `"a.test:8080"`, `"*.a.test"`, `"http://a.test"`, `"a.test/x"`, `"a\0.test"` are errors.
- `rejects_non_ascii_and_oversized`: `"caf\u{e9}.test"` is an error; a 64-character label is an error, 63 is fine; a 254-character name is an error, 253 is fine.
- `subdomain_relation_is_strict_and_dot_aligned`: `a.b.test` is a subdomain of `b.test`; `b.test` is not of `b.test`; `ab.test` is not a subdomain of `b.test`; `b.test` is not a subdomain of `a.b.test`.
- `serde_round_trip_and_rejects_invalid`.
- `error_never_echoes_the_input` (same as for ids).

`status.rs`
- `as_str_and_from_str_round_trip_for_every_status`.
- `from_str_is_case_sensitive_and_rejects_unknown`: `"Ready"`, `"READY"`, `"unknown"`, `""` give `InvalidStatus`.
- `transition_table_is_exactly_the_documented_one`: build the full 6x6 matrix and assert `can_transition_to` equals the table in the plan (so a new allowed pair is a conscious change).
- `no_status_transitions_to_itself`.
- `deleted_is_terminal`.
- `is_ready_is_true_only_for_ready`.
- `serde_uses_snake_case_strings`.
- `strategy_round_trip_and_display`.

`tenant.rs`
- `tenant_ref_json_shape`: `serde_json::to_value(TenantRef{..})` equals `{"id":"acme","strategy":"database"}` and round-trips.
- `tenant_ref_from_tenant_copies_id_and_strategy`.
- `new_tenant_defaults_to_database_strategy_and_empty_object_data`.

`error.rs` (needs `laravel::Error`; if constructing one needs an application context, wrap the test in `#[laravel::test]` and report that)
- `statuses_match_the_documented_mapping`: `laravel::Error::from(variant).status().as_u16()` is: `NoTenant` 500, `InvalidTenantId` 422, `InvalidDomain` 422, `InvalidStatus` 422, `TenantNotFound` 404, `TenantUnavailable` 503, `AmbiguousTenant` 400, `AlreadyExists` 409, `DomainTaken` 409, `Conflict` 409, `InvalidTransition` 500, `Database` 500, `Provisioning` 500, `Migration` 500, `Registry` 500, `Unsupported` 500, `Config` 500, `Boot(..)` 500.
- `client_visible_texts_are_generic`: the `to_string()` of every 4xx variant contains no tenant id, host, resolver name or SQL (construct `AmbiguousTenant { sources: vec!["subdomain", "domain"] }` and assert the text lacks `subdomain`).
- `from_laravel_error_becomes_database`: a `laravel::Error` converts to `TenancyError::Database(_)`.
- `boot_check_errors_name_the_environment_variable_to_set`: `to_string()` of `QueueConnectionNotCentral`, `CacheConnectionNotCentral`, `SessionConnectionNotCentral`, `DefaultConnectionNotCentral` contain `DB_QUEUE_CONNECTION`, `DB_CACHE_CONNECTION`, `SESSION_CONNECTION`, `DB_CONNECTION` respectively.

`config.rs`
- `defaults_are_the_documented_ones`: `TenancyConfig::default()` has pool max 2, idle timeout 60 s, server max 100, reserved 3, instances 1, sqlite directory `tenants`, `allow_destructive == false`, `install_middleware == true`, no central domains.
- `default_capacity_is_38`.
- `budget_examples`: (100, 3, 1, 2) gives 38; (100, 3, 2, 2) gives 19; (500, 3, 1, 2) gives 198; (10, 3, 1, 5) gives 1; `reserved >= server_max` gives 1; `per_tenant == 0` and `instances == 0` do not panic and give a value of at least 1.
- `explicit_max_active_pools_overrides_the_budget` and `zero_max_active_pools_is_clamped_to_one`.
- `connection_names_fall_back_to_the_database_default`: central is `"sqlite"` when unset and the default is `"sqlite"`; template falls back to central.
- `reads_env_with_prefix_and_separator`: build an `Env` with `TENANCY_CENTRAL_DOMAINS=a.test,b.test`, `TENANCY_POOL_MAX_CONNECTIONS=4`, `TENANCY_POOL_IDLE_TIMEOUT=30`, `TENANCY_MAX_ACTIVE_POOLS=7`, `TENANCY_ALLOW_DESTRUCTIVE=true` and call `TenancyConfig::from_env(&env)`; assert the values.

`naming.rs` and `util.rs`
- `fnv1a64_known_vectors`: `""` is `0xcbf29ce484222325`, `"a"` is `0xaf63dc4c8601ec8c`, `"foobar"` is `0x85944171f73967e8`.
- `connection_database_and_file_names`: `tenant:acme`, `tenant_acme`, `acme.sqlite`.
- `database_name_is_at_most_47_chars_for_a_40_char_id`.
- `advisory_key_is_stable_and_differs_between_tenants`.

## Acceptance (run these yourself; paste the output summary)
```
source ~/.cargo/env
cd /home/pukar777/projects/laravel-tenancy
make check
make test
make test-features
cargo build -p tenantkit --no-default-features
cargo doc -p tenantkit --no-deps --all-features   # no warnings
```
All exit 0. `make test` must show the new tests (count them in the report).

## Out of scope
Anything touching `laravel::db`, the task-local context, `Bootstrapper`, the repository, resolvers, the provider, commands, migrations, `build.rs`, the testbed, `docs/` edits, git commits. Do not add dependencies other than those listed.

## Report
Files created and edited, the exact commands and their results, the number of tests added, every framework API used with `file:line` (beyond those in the plan), any deviation from this brief or the plan (and why), whether constructing `laravel::Error` in a plain unit test works without an application, and anything surprising.
