# M2-08: `tenant_only` / `central_only` route middleware and the lookup cache

Milestone: M2. Executor: **Sonnet high**. Reviewer: **Opus**. Security-critical: **yes** (resolvers; a stale cache entry could route a request to the wrong tenant).
Repo: `/home/pukar777/projects/laravel-tenancy`. **Do not commit.**
Depends on: M2-04 and M2-07 (committed). **This brief is a draft: the planner refines it before execution.** The planner cites the 0.3 cache API (`REG/laravel-rust-cache-0.3.0`) and route middleware registration.

## Goal
1. **Route middleware.**
   - `tenant_only` returns 404 unless a tenant scope is active.
   - `central_only` returns 404 unless the request is central (`tenancy::is_central()`).
   - Both are pure checks of the task-local: they never resolve anything themselves.
   - A route with neither keeps today's behaviour, which the docs state.
2. **Lookup cache (D11).**
   - The repository is wrapped with `CachedTenantRepository`, which caches `find` and `find_by_domain` in the **central** cache store under `tenantkit:lookup:<kind>:<value>`, with a TTL (config key and default set by the planner).
   - Negative results are cached for at most a short TTL.
   - Every repository write deletes the affected keys **after** its commit: a status change, a domain add or remove, or a delete.
   - Lifecycle (M2-06) and provisioning (M2-04) go through it.
   - A cache read or write error falls back to the repository and logs a warning. A cache **delete** error after a write is logged as an error, and the write still succeeds. This is documented as a bounded staleness of at most one TTL.
   - The cached value is the tenant row with its status, so a cached `ready` entry for a tenant that is now suspended can live only until the invalidation or the TTL. The status gate always runs on the cached row; the planner states the exact staleness bound.
3. **Boot check:** the lookup cache store must be a central store, never a tenant-scoped store (ADR-0007).

## Files in scope
`src/middleware.rs` (or `src/route_middleware.rs`), `src/repository/cached.rs` (new), `src/provider.rs`, `src/boot.rs`, `src/config.rs`, `tests/route_middleware.rs` (new), `tests/lookup_cache.rs` (new).

## Tests to write FIRST (names are the contract)
- `tenant_only_is_404_on_a_central_request`.
- `central_only_is_404_inside_a_tenant`.
- `route_middleware_never_resolves_a_tenant_itself`.
- `a_cached_lookup_is_served_without_a_repository_call`.
- `suspend_invalidates_the_cached_lookup_before_returning`.
- `domain_removal_invalidates_the_domain_key`.
- `a_cache_error_falls_back_to_the_repository_not_to_not_found`.
- `negative_entries_expire_quickly`.
- `a_tenant_scoped_cache_store_is_refused_at_boot`.
- `concurrent_suspend_and_requests_never_serve_after_invalidation`.

## Acceptance
The same gates as M2-04. Stress: `-E 'binary(lookup_cache)' --stress-count 20`.

## SEC
SEC-09 (route split), SEC-10 (no stale `ready`), INV-1.

## Out of scope
The domain gate (M2-09), the tenant cache store for apps (M4), commits.

## Added 2026-12-24 (from the M2-07 review)
1. **Route squatting (required).** The path resolver reads the first segment of every identified request. A tenant whose id equals a route segment, for example `projects`, therefore makes `/projects/...` return 400 for every other tenant.
   - Read the segment only when the matched route's pattern starts with `/{tenant}`. The relevant API is `Request::current_route()` (`laravel-rust-http-0.5.0/src/routing/request.rs:46`) and `CurrentRoute::uri()` (`routing/table.rs:96-99`); `WithCurrentRoute` is built at `table.rs:837-841`. Confirm that route middleware sees it.
   - Keep parsing the raw segment, with no percent-decoding.
   - Test: `a_tenant_named_like_a_route_segment_does_not_break_that_route_for_others`.
2. **Optional: deleted-tenant probing.** In `ResolverChain::find`, drop untrusted matches whose status is `Deleted` before `agree()`, so that a deleted tenant looks unknown everywhere.
3. **Optional wording.** When `require_service::<Identification>` fails in a gated app, the error shows up as `MiddlewareServiceUnavailable`, and that text names `TENANCY_CENTRAL_DOMAINS` as the usual cause. Make the text accurate for an invalid resolver name.
4. **`tenant_only`** must come after `identify_tenant` on gated routes (M2-07 decision 2).

## Added 2026-12-25 (from the M2-06 review)
**Items 1 and 2, and the test timeout of item 3, moved to [M2-06b](M2-06b-destroy-hardening.md)**, a small fix that is independent of the cache and lands first. The reviewer's probes for them were in `target/m2-06/review/reviewer-tests/round3-probe.rs.txt` (git-ignored, may be gone).
1. **`Provisioning::destroy` on an id without a row can drop a tenant created meanwhile (required, data loss).** A direct call with destructive operations allowed, for an id that has no `tenants` row, drops the database if the same id is created before the second marker proof. `Lifecycle::delete` and `tenants:delete` are not affected: they refuse a missing row first. Refuse when `mark_deleted` found no row, or read the row again just before the drop.
   - Test: `destroy_without_a_row_never_drops_a_tenant_created_meanwhile`.
2. **A retried drop can leave a `deleted` tenant's pool open (required, low).** If the row is already `deleted`, the first proof opens a pool; when the row read in `mark_deleted` then fails or is cancelled, no guard exists yet. Create the guard before the first proof when the row is `deleted` on entry.
   - Test: `a_retried_drop_that_fails_early_still_closes_the_pool`.
3. **Optional:** a drop refused by the first proof closes the pool of a tenant that stays `ready`, so its requests in flight can fail once. Also give `a_delete_cancelled_in_a_listener_still_closes_the_pool` a timeout, so that a regression fails instead of hanging CI.
4. **The hook for the cache is `after_write` in `lifecycle.rs`.** It runs after every attempted status write, also after an error and a lost race. Status writes go only through `TenantRepository::transition`. Invalidate there or in a repository decorator, after the commit; do not rely on events.
5. **`run_active` must keep reading the row uncached,** from the writer. A cache delete that fails after a suspend leaves the tenant open until the TTL ends: treat it as an error the operator sees.

## Added 2026-12-25 (from the M2-06b review)
- **Optional, low:** a drop of a `suspended` tenant can leave its pool open when the row read in `mark_deleted` fails or is cancelled after the first proof opened it. The gate still refuses the tenant, and running the drop again closes the pool. A plain early guard for `suspended` could also close the pool of a tenant activated meanwhile, so the planner decides.
- **Optional wording** in `provision/mod.rs`: the docs of `owned_storage` and `destroy` say that a run that claims the tenant during the proof is `Conflict`. That holds when the proof fails; when it passes, `mark_deleted` decides, and a run that also finished in that time leaves a `ready` tenant that the confirmed drop removes.
