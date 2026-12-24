# M2-03: Registry generation and fingerprint hardening

Milestone: M2. Executor: **Sonnet high**. Reviewer: **Opus**. Security-critical: **yes**. This is the connection registry (SEC-11).
Repo: `/home/pukar777/projects/laravel-tenancy`. **Do not commit.** Run in a worktree with a private `CARGO_TARGET_DIR` if another step runs at the same time.
Depends on: M2-01 (committed). **This brief is a draft: the planner refines it before execution.**

## Goal
Close the three items carried from the M1-04 review (development plan §3, M2). Per-tenant credentials (M2-05) depend on all three:
1. **Stale targets are refused.**
   - Each tenant's entry carries a monotonically increasing `generation`.
   - `ensure` computes the target outside the lock. Under the lock it registers that target only if no newer generation has been registered meanwhile.
   - A concurrent `ensure` holding an older target can never overwrite a newer registration.
   - The generation source is decided by the planner: a per-tenant counter bumped by `forget` and by credential rotation, or a value from the `TargetResolver`. Either way, a fingerprint change alone must never be the only guard.
2. **Leases survive `forget` correctly.** A lease taken before `forget` must not count against the counter of a re-registered entry, and must not keep an orphaned counter from reaching zero. In-flight work keeps its own handle. Eviction decisions only see leases of the current registration.
3. **The fingerprint covers every target parameter.** On PostgreSQL that is host or `hostaddr`, port, database, user, `sslmode` and the TLS files, `options`, and the credentials hash. The MySQL and SQLite equivalents are listed by the planner from the 0.3 option types (`REG/laravel-rust-core-0.3.0/src/config/database.rs`). The descriptor stays secret-free.

## Files in scope
`crates/tenantkit/src/registry/{mod.rs,ledger.rs,fingerprint.rs,targets.rs}`, `crates/tenantkit/tests/registry.rs`. No new dependencies.

## Tests to write FIRST (names are the contract)
- `registry/mod.rs`:
  - `an_older_target_never_overwrites_a_newer_registration`: two threads, with the resolver barriered so the older call finishes last.
  - `a_lease_taken_before_forget_does_not_pin_the_new_registration`.
  - `a_lease_taken_before_forget_releases_its_own_counter`.
  - `forget_bumps_the_generation`.
  - `eviction_ignores_leases_of_a_replaced_registration`.
- `registry/fingerprint.rs`:
  - `sslmode_changes_the_fingerprint`.
  - `hostaddr_changes_the_fingerprint`.
  - `options_change_the_fingerprint`.
  - `tls_file_paths_change_the_fingerprint`.
  - `the_descriptor_never_contains_options_values_that_may_hold_secrets`.
- `tests/registry.rs`:
  - `concurrent_rotation_and_ensure_never_serve_the_old_target`: stress, 1,000 iterations.
  - `forget_during_in_flight_work_then_re_ensure_is_consistent`.

## Acceptance
`make check`, `make test`, `make test-features`, `make doc`, and `cargo nextest run -p laravel-tenantkit --all-features -E 'binary(registry)' --stress-count 50`. All must exit 0.

## SEC
SEC-11 ("credentials are rotated" now with a real generation).

## Out of scope
A hard cap with a wait queue (Q3 in `M2-plan.md`), per-tenant users (M2-05), commits.

## Added 2026-12-23 (laravel-rust 0.5)
- **Fence old handles after `forget`.**
  - 0.5 retries a query after a lost connection on the same handle (`laravel-rust-database-0.5.0/src/db/query.rs:1131-1140`). That handle keeps its `Arc<Entry>`, so after `forget` an in-flight handle can reopen pools to the tenant's **old** target.
  - `forget` must make old handles fail, not reconnect. Candidate: `Connection::close` (`db/connection.rs:303-309`). The planner checks whether a closed-pool error counts as `is_lost_connection` (`db/driver/error.rs:171-183`); if it does, the retry would undo the fence.
  - Test: `an_in_flight_handle_after_forget_never_reconnects_to_the_old_target`.
- **Fingerprint:** it also covers `sslrootcert=system` (`db/driver/options.rs:323-324`) and the MySQL `enable_cleartext_plugin`.

## Planner refinement (2026-12-24)

Replaces the 0.3 paths above. `db.rs` = `REG/laravel-rust-database-0.5.0/src/db.rs`, `DB` = its `src/db/` directory, `CFG` = `REG/laravel-rust-core-0.5.0/src/config/database.rs`. Where this section and the text above differ, this section wins.

### R1. Generation: a per-tenant counter in the ledger, not a resolver value
Reason: a resolver cannot be trusted to be monotonic, `TemplateTargets` has nothing to derive one from, and `forget` (the rotation call; M2-05 calls it after changing credentials) must count even when no entry exists.
- `Ledger.generations: HashMap<TenantId, u64>`, never removed. **Bumped by `forget` (with or without an entry) and by every `insert` (register or replace).** Not by eviction.
- `ensure`, at most `MAX_RESOLVE_ATTEMPTS = 8` times:
  1. lock, `seen = generation(id)`, unlock (**before** calling the resolver);
  2. `targets.target(tenant)?` with no lock held;
  3. lock. If the entry's fingerprint equals the target's: touch and lease (nothing is overwritten). Else if `generation(id) == seen`: register and lease. Else: retry.
  Exhausted: `TenancyError::Registry` (fail closed, nothing registered).
- Document on `TargetResolver`: a call that starts later never returns older data than one that started earlier.
- The counter is per process. It is not M2-05's "credential generation" (D9), which must be persisted.

### R2. Leases: one `Registration` per registration
- `struct Registration { in_flight: AtomicUsize, revoked: AtomicBool }`. `Entry.registration: Arc<Registration>`; `Lease { name, registration: Arc<Registration> }`; `Drop` decrements its own.
- `insert` always makes a new `Registration` and returns the replaced one. `remove` (eviction) and `forget` return the removed one. `evictable_overflow` reads only the current entry's `in_flight`.

### R3. Fencing: retire every handle that is unregistered, and gate logins
What 0.5 does (checked in source, and by a throwaway experiment on SQLite and a fake PostgreSQL listener):
- `DatabaseManager::disconnect` (`db.rs:430-434`) calls `Entry::disconnect`, which installs **fresh pools** (`db.rs:199-209`). It is not a fence. `remove_connection` (`db.rs:460-468`) only drops the name; existing clones keep the `Entry`. So today's `forget` leaves old handles fully usable.
- `Connection::close` (`DB/connection.rs:307-309`) retires the pools (`DB/pools.rs:694-701`, `820-827`). Every later acquire is `PoolClosed` (`pools.rs:262-277`, `725-726`).
- `PoolClosed` is **not** `is_lost_connection` (`DB/driver/error.rs:171-183`, `_ => false`), so it triggers no retry.
- But `close` alone is not enough on PostgreSQL/MySQL: a statement already running that then loses its connection calls `disconnect()` (`DB/query.rs:1131-1140`; also `connection.rs:215`), which reopens. `connection.rs:299-301` lets app code do the same.
- The gate: `ConnectionConfig.password_provider` (`CFG:227`) is asked before **every** new physical connection, before any socket (`pools.rs:345-346`, `382-399`), for every PostgreSQL/MySQL login, sockets included (`DB/driver/options.rs:148-183`). Its error is `DatabaseError::Password`, not a lost connection.

Mechanism:
1. **Gate (new `registry/fence.rs`).** Before `sink.add`, set `config.password_provider` to a closure holding the `Registration`: if `revoked`, return an error (fixed text, no host or user); else return the inner provider's password if the config had one, else the configured password; check `revoked` again after awaiting.
   - Configured password: PostgreSQL URL = last `password` query parameter, else the **percent-decoded** authority password (reuse `targets::percent_decode`), else `""`. MySQL/MariaDB URL = decoded authority only. Typed options = `options.password` (`""` if none).
   - SQLite: set no provider (`pools.rs:850-855` rejects it).
   - Fail closed with `TenancyError::Config`: a `Source` variant this build cannot read, or a `read`/`write` endpoint given as a URL (the provider would override its password).
2. **Retire.** `fn retire(&Connection)`: pin `close()` and poll it **once** with `std::task::Waker::noop()`. `retire` runs before the first await, so this is synchronous and needs no dependency. Do not await the drain.
3. In `impl ConnectionSink for DatabaseManager`: `add` = take the old handle, `add_connection`, retire the old one; `remove` (both `close_now` values) = take the handle, `remove_connection`, retire it. Keep the trait signature; document that a sink must retire.
4. In the registry, on **forget, eviction and replacement**: store `revoked = true` (`SeqCst`) **before** calling the sink, under the ledger lock.

Why eviction and replacement too: `forget` can no longer reach an `Entry` that already left the manager, and its idle pooled connections need no login. Retiring at unregistration is the only way without keeping every old handle alive (which would break the bound).

Guarantee, and its limits (document all of these; do not claim more):
- PostgreSQL/MySQL: after `forget` returns, an old handle cannot take a pooled connection or open a new one, even after `disconnect()`.
- SQLite: it cannot, unless app code itself calls `disconnect()` on the old handle. The framework never does this for SQLite (`classify_sqlite`, `error.rs:292-303`, has no lost-connection kind). There is no login hook to block it.
- **Not fenced:** a connection already checked out (running statement, stream, open transaction) finishes on the old target.

### R4. Fingerprint
`Fingerprint` gets `settings: u64` (a hash, omitted or redacted in `Debug`), set by `pub(crate) with_settings(&str)`. **`pg_target_parts` passes the whole rewritten tenant URL**, so every parameter is covered, including ones this list misses. The descriptor stays `pg:<db>@<host>:<port>` / `sqlite:<path>`; the credentials hash is unchanged. Nothing else goes into the descriptor.
- PostgreSQL (`CFG:655`; `options.rs:254-343`), all hashed: host, port, socket (`host=/…`), user, password, database/`dbname`, `sslmode`/`ssl-mode`, `sslrootcert` (a path or `system`), `sslcert`, `sslkey`, `application_name`, `options`, `statement_cache_capacity`/`statement-cache-capacity`, `hostaddr`. Descriptor: database, host, port only. **`hostaddr` is ignored by 0.5** (`options.rs:341`; no such field); it is hashed anyway.
- MySQL/MariaDB (`CFG:815`; `options.rs:359-399`): host, port, socket, user, password, database, `ssl-mode`/`sslmode`, `ssl-ca`/`sslrootcert`, `ssl-cert`/`sslcert`, `ssl-key`/`sslkey`, `charset`, `statement_cache_capacity`, `enable_cleartext_plugin`/`enable-cleartext-plugin`. There is no producer until M2-05, which must pass its whole URL (or every typed field) to `with_settings`.
- SQLite (`CFG:1064`; `options.rs:403-488`): filename, in_memory, create_if_missing, read_only, shared_cache, journal_mode, synchronous, busy_timeout, foreign_keys, statement_cache_capacity. `TemplateTargets` builds typed options where only the filename varies, and the descriptor holds it.
- TLS files are compared by path, not content: after replacing a file at the same path, call `forget`.
- Pool settings come from `TenancyConfig` and are not target parameters.

### R5. Tests (write first; contract names kept)
`registry/mod.rs` (the `Fixed` resolver puts the descriptor in the URL; `Recorder` records it):
- `an_older_target_never_overwrites_a_newer_registration`: the first resolve reads the old value, then waits on two barriers while a second thread changes it and calls `ensure`. The old URL is never added.
- `a_lease_taken_before_forget_does_not_pin_the_new_registration`: capacity 1; hold, forget, re-ensure and drop, ensure another tenant: the first is evicted.
- `a_lease_taken_before_forget_releases_its_own_counter`: two leases around `forget`; dropping the old one leaves the new count at 1.
- `forget_bumps_the_generation`: with and without an entry.
- `eviction_ignores_leases_of_a_replaced_registration`: replace by fingerprint while leased; the next miss evicts.
- Added `a_forget_during_resolve_discards_that_target` (barrier) and `a_target_that_never_settles_is_an_error` (resolver bumps the generation on each call).

`registry/fingerprint.rs` (build targets through `TemplateTargets::from_sources`, so the real producer is proven):
- `sslmode_changes_the_fingerprint`, `hostaddr_changes_the_fingerprint`, `options_change_the_fingerprint`, `tls_file_paths_change_the_fingerprint` (each of the three files): two templates differing only there are unequal.
- `the_descriptor_never_contains_options_values_that_may_hold_secrets`: marker strings in `options`, `application_name`, `sslkey` and the password appear in neither descriptor nor `Debug`.
- Added `sslrootcert_system_changes_the_fingerprint`, and `enable_cleartext_plugin_changes_the_fingerprint` (on `with_settings` with two MySQL URLs).

`registry/fence.rs`:
- Added `a_forgotten_postgres_handle_never_opens_a_socket_even_after_disconnect` (`postgres` feature): a local `TcpListener` counts accepts. Control query: 1. Forget, `handle.disconnect()`, query: error, no new accept. No server needed.
- Added `the_gate_keeps_the_configured_password` (encoded password, `password=`, inner provider) and `the_gate_refuses_a_url_endpoint`.

`tests/registry.rs`:
- `concurrent_rotation_and_ensure_never_serve_the_old_target`: multi-thread; one rotator does `source=v; forget; published=v` for v in 1..=1000 while readers loop. One seeded file; version v is `init_sql` `CREATE TEMP TABLE target_version AS SELECT v AS v` (`AssertSqlSafe`), fingerprint `v{v}`. Each successful read is >= `published` as loaded before it. Errors are allowed, stale successes are not; some reads must succeed and the final read is 1000.
- `forget_during_in_flight_work_then_re_ensure_is_consistent`: notifies hold a scope; after `forget` its by-name query errors; after re-ensure it reads the new target; one entry, evictable once the scope ends.
- `an_in_flight_handle_after_forget_never_reconnects_to_the_old_target`: take the handle, forget, switch files, re-ensure: the old handle errors, a new one reads the new file.
- Added `an_evicted_or_replaced_handle_is_retired`.

Existing tests whose assertions now invert (keep the names; list them in the report):
- `forget_removes_even_when_leased_and_the_next_ensure_re_adds` (`tests/registry.rs`): the old handle must now fail.
- `a_different_fingerprint_re_registers_and_keeps_the_leases` (`mod.rs`): the old lease no longer pins.
- `replace_keeps_a_single_entry_and_resets_nothing_else` (`ledger.rs`): the counters are distinct. Other ledger helpers follow the new signatures.

### R6. Scope, risks, prohibitions
Files: the four listed, `tests/registry.rs`, **new `registry/fence.rs`**, optionally `registry/tests.rs` if `mod.rs` would pass 800 lines, and `crates/tenantkit/docs/{configuration,limits-and-operations}.md` for the guarantee, limits and behaviour change (also update the module, `forget` and `ConnectionSink` docs). `targets.rs` changes only to call `with_settings`. Functions under 50 lines (split `ensure`).
Risks:
- After a replacement, a scope holding the old lease does not pin the new entry; under capacity pressure its next by-name query can fail `isn't defined`. It fails closed.
- A replacement keeps the framework's connection id (`db.rs:300-303`), so by-name queries inside an already open transaction stay on the old connection. After `forget` the id is new, so such a query runs outside that transaction, on the new target (as today).
- A query racing a rotation can get `PoolClosed`.

Do not: use `disconnect`/`purge`/`shutdown` as a fence; put a provider on SQLite; share a counter between registrations; hold the ledger lock across an `.await`; log or return a config, URL or password; weaken any target refusal; add dependencies; edit ADRs, `PROJECT.md`, `TASKS.md` or `M2-plan.md`; commit.

### R7. Open questions (the executor follows the default unless the orchestrator changes it)
1. Eviction and replacement now break old handles, including ones a spawned task kept past its scope. This goes beyond "forget" and narrows "in-flight work keeps its own handle". **Default: yes, fence all three.**
2. Checked-out work is not fenced client-side. PostgreSQL `destroy` already ends sessions (`DROP DATABASE .. WITH (FORCE)`, `provision/postgres.rs:117-121`). **Default: accept and document; M2-05 rotation and M2-06 delete must end server sessions.** Owner to confirm, since `forget` alone does not meet SEC-11 for an open transaction.
3. A template with `hostaddr` is silently connected by `host` (other unknown parameters are ignored too). Refusing it would be fail-closed. **Default: not in this step; owner decides.**
4. `forget` reaches one process. Another process sees a rotation only when its fingerprint changes, and a drop and re-provision with an identical target not at all. **Default: document; M2-05 decides.**
5. For M2-05: tenant configs do not copy the template's `password_provider` or `init_sql` (existing behaviour). The gate wraps a provider if one is set on the tenant config.

## Orchestrator decisions (2026-12-24)
1. **R5, the three changed M1 tests:**
   - The new lease and fence behaviour is a strengthening that this brief requires, so changing these tests is allowed.
   - A name that still describes what the test now asserts stays.
   - A name that describes the old behaviour is renamed. For example, `a_different_fingerprint_re_registers_and_keeps_the_leases` must not keep its name while asserting the opposite.
   - List each test with its old and new assertion in the report. No other existing assertion may change.
2. **Open question 1:** fence on `forget`, on eviction and on replacement.
   - A handle kept past its scope fails with an error.
   - It never reconnects to an old target.
   - Document this.
3. **Open questions 2 and 4:** accept them and document them in `limits-and-operations.md`.
   - Running statements, streams and open transactions cannot be fenced from the client.
   - `forget` acts on one process only.
   - These go to the owner as notes; M2-05 and M2-06 pick them up.
4. **Open question 3 (`hostaddr`):** no refusal in this step.
   - 0.5 ignores the parameter, so the connection really goes to `host`.
   - Hashing the whole URL into the fingerprint covers it.
   - Note it in the limits doc.
5. **The gated `password_provider`:**
   - It must return exactly the password the tenant config would have used.
   - It must never be installed on the central or template connection.
   - It must fail closed (no login) once the registration is revoked.
   - If the template already has its own `password_provider`, keep the M2-01 behaviour: tenants do not inherit it, and they fail closed.
