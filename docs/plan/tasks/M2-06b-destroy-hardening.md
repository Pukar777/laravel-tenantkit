# M2-06b: `Provisioning::destroy` never drops a tenant that is not `deleted`

Milestone: M2. Executor: **Sonnet high**. Reviewer: **Opus**. Security-critical: **yes** (data loss).
Repo: `/home/pukar777/projects/laravel-tenancy`, branch `main`. **The executor does not commit.**
Depends on: M2-06 (committed). Replaces items 1 and 2, and the timeout of item 3, in the "Added 2026-12-25" section of the M2-08 brief.

## Problems (both reproduced by the M2-06 reviewer)
1. **Data loss.** `destroy(tenant, confirm)` is called directly for an id without a `tenants` row and without storage. The first proof finds nothing, and `mark_deleted` answers `Ok(false)` for the missing row, the same answer as for a row that is already `deleted`. If the id is created before the second proof, that proof reads the **new** row's token, matches the new marker, and the database of a `ready` tenant is dropped. The guard also closes the new tenant's pool.
2. **Open pool.** On a retry the row is already `deleted`. The first proof opens a pool. If the row read in `mark_deleted` then fails or is cancelled, the guard does not exist yet and the pool stays open.

## Decisions
1. **Only a `deleted` row allows a drop.** `drop_owned` checks the status in the **same** `provisioning_state` read that gives the token for the second proof: anything but `Deleted`, a missing row included, is `Conflict` and drops nothing. `deleted` is final (no transition leaves it, no claim accepts it), so this check has no window after it.
2. **`mark_deleted` tells the three cases apart** (a small `pub(crate)` enum: moved, already deleted, no row). `Lifecycle::delete` keeps its behaviour: anything but "moved" is `Conflict`.
3. **No row in `destroy`:** it arms no guard, emits nothing and never reaches the drop. If the first proof found no storage it returns `Ok(())` as today (a missing database is not an error); if it found storage, the row disappeared meanwhile: `Conflict`.
4. **Row already `deleted` on entry:** the guard is created before the first proof. `refuse_provisioning` already reads the row; use that read. No live run can own a `deleted` row. For every other status the guard stays where it is, right after `mark_deleted`, with no `.await` in between.
5. The rule of M2-06 stands: nobody closes a pool they do not own. The refused first proof that closes the pool of a `ready` tenant is **out of scope**: `destroy_refuses_a_database_with_a_missing_or_foreign_marker` asserts it.

## Files
`src/provision/mod.rs`, `src/lifecycle.rs` (the match only), `tests/lifecycle/{delete,races,wrapped}.rs`, `docs/limits-and-operations.md` and rustdoc where a sentence changes, `CHANGELOG.md`.

## Tests to write FIRST (names are the contract)
- `destroy_without_a_row_never_drops_a_tenant_created_meanwhile`: the id is created completely between the first and the second look at the storage. The new tenant is `ready`, its file and its data are there, its pool is still registered.
- `destroy_never_drops_a_database_whose_row_is_not_deleted`: a repository wrapper makes the second state read answer a `ready` row with a matching token; the result is `Conflict` and the file is there. It proves decision 1 on its own, without decision 3.
- `destroy_of_a_row_that_disappears_is_a_conflict`: storage was proven, then the row is gone: `Conflict`, the file is there, no event.
- `destroy_without_a_row_and_without_storage_is_ok`: no event either.
- `a_retried_drop_that_fails_early_still_closes_the_pool`: a `deleted` row, once with a failing row read and once cancelled there.
- Give `a_delete_cancelled_in_a_listener_still_closes_the_pool` a timeout, so that a regression fails instead of hanging.

The reviewer's probes `h3`, `h4` and `h6` are in `target/m2-06/review/reviewer-tests/round3-probe.rs.txt`.

## Acceptance
`make fmt`, `make check`, `make test`, `make test-features`, `make doc`, `make test-doc`; stress `lifecycle` 20 and `provisioning` 10; the PostgreSQL tests. Mutants, all killed: the status check of decision 1 removed; "no row" treated as "already deleted"; the early guard removed; the early guard armed for every status.

## Out of scope
The cache (M2-08), `registry/`, the marker proof, commits.

## Correction (2026-12-25, orchestrator; found by the executor)
Decision 3 as written left the loss open: `mark_deleted` reads the row **after** the first proof, so an id created in between is found `ready`, moved to `deleted` by this very call, and dropped. **The row read on entry decides.** When there was no row on entry, `destroy` never calls `mark_deleted`, arms no guard, emits nothing and never drops. The no-row answer of `mark_deleted` still covers a row that disappears after the entry read.

## Fix round 1 (2026-12-25, from the Opus review)
Decision 5 exempts only a `ready` tenant with a wrong marker. **A refused proof must not close the pool of a live provisioning run** (this was already wrong in `c470a4e`):
1. In `owned_storage`, a state read that says `provisioning` is `Conflict` before anything is proven or closed.
2. When the proof fails, the state is read again before the pool is closed. If it is no longer the state that was read before the proof (status or `attempts`), a run owns the tenant or has owned it since: `Conflict`, and the pool is left alone. If that second read fails, the outcome stays as today.

## Fix round 2 (2026-12-25, from the Opus re-review)
When the second read after a refused proof shows `suspended` or `deleted`, no run owns the tenant and no pool may stay: the answer is still `Conflict`, but the pool is closed. For every other changed state the pool is left alone.
