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
- **Fingerprint:** it also covers `sslrootcert=system` (`db/driver/options.rs:287`) and the MySQL `enable_cleartext_plugin`.
