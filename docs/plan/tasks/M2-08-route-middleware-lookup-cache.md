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

## Planner refinement (2026-12-25)

Where this section differs from the text above, this section wins. Two parts, each with its own executor run, Opus review and commit: **A** (route middleware, squatting) then **B** (cache).
`$R` = `~/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f`; `http/` = `$R/laravel-rust-http-0.5.0/src`, `cache/` = `$R/laravel-rust-cache-0.5.0/src`, `core/` = `$R/laravel-rust-core-0.5.0/src`, `fw/` = `$R/laravel-rust-0.5.0/src`.

### Part A: route middleware and route squatting

**A1. `tenant_only`, `central_only`** — in `src/middleware.rs`, `#[middleware]` like `identify_tenant`, exported from `lib.rs`; attached with `.middleware(..)` on a route or group, alone or in a tuple (`http/http/middleware/pipeline.rs:967`).
- `tenant_only` passes iff `tenancy::try_current().is_some()`; `central_only` passes iff `tenancy::is_central()`. Nothing else: no resolver, repository or config.
- Refusal is `Err(laravel::abort(404))` (`core/error.rs:986`), not `TenancyError::TenantNotFound`: a central route refused on a tenant host must not say anything about tenants.
- With **no scope at all** (no `identify_tenant` before it) both refuse, and also log `tracing::error!("<name> ran without identify_tenant before it")`. No request data in the line.
- Order: `identify_tenant` first. Host-only apps: it is global (`fw/foundation/mod.rs:1349`), so it always is. Gated apps: `(Authenticate, identify_tenant, tenant_only)`, or the pair on the group and `tenant_only` per route (group middleware runs before route middleware, `http/routing/router.rs:390-420`, `:633`). `(tenant_only, identify_tenant)` is always 404. Gated **central** routes need `(identify_tenant, central_only)`.
- A route with neither keeps today's behaviour: host-only, a central host reaches a tenant route in the central scope and a tenant host reaches a central route in the tenant scope; gated without `identify_tenant`, no scope. Docs say so.
- **Boot cannot detect a tenant route without `tenant_only`.** A provider's `boot` gets only `&Container` (`fw/foundation/provider.rs:148`); the route table is on `Application::routes()` (`fw/foundation/mod.rs:283`), and tenantkit cannot know which routes are meant to be tenant routes. Instead document a test the app writes: walk `app.routes().iter()` and assert every route outside an allow-list carries `tenant_only` or `central_only` in `RouteInfo.middleware` (`http/routing/table.rs:168-197`).

**A2. Route squatting (required).** `PathResolver::resolve` reads the segment only when the matched route's pattern starts with the whole segment `{tenant}`: `request.current_route()` is `Some` and `uri()` is `/{tenant}` or starts with `/{tenant}/`. Put the rule in a private pure function `claimed(pattern: Option<&str>, path: &str) -> Option<TenantId>`; `split` stays as it is.
- The segment still comes raw from `request.path()`, never from `current_route().param("tenant")`, which is percent-decoded (`http/routing/table.rs:1016`). `/%61cme` still names nobody.
- `current_route()` (`http/routing/request.rs:46`) is `None` in global middleware and when no route matched (its doc, `:33-35`). In route middleware it is set: the route is recorded outermost, before group and route middleware (`http/routing/table.rs:800-853`, `:964-1013`). `None` gives `Ok(None)`: a path-only request is 404 (fail closed). Path resolvers make the app gated, so the provider never installs `identify_tenant` globally; an app that does so by hand loses the path claim, so a host tenant is served without the 400. Document it.
- Prefixes and groups: patterns are joined with one leading slash (`http/routing/router.rs:724-733`), so `prefix("{tenant}")` and `prefix("/{tenant}")` both read. `/api/{tenant}/..` does not (nor today). `{account}`, `{tenant?}`, `{tenant:slug}`, `{*tenant}` do not: the text must be exactly `{tenant}` (syntax in `http/routing/pattern.rs`).
- Fallbacks: the root one has the pattern `/{fallback}` (`http/routing/router.rs:301-313`) and is not read; one inside a tenant group is `/{tenant}/{fallback}` and is. A 405 runs no middleware (`http/routing/dispatch.rs:120-160`).
- Breaking: a path tenant on a route not declared under `{tenant}` is no longer resolved. CHANGELOG. The unit tests in `path.rs` that call `resolve` on unrouted requests move to the pure function.

**A3. Optional items.**
- Deleted-tenant probing: **do**. In `ResolverChain::find`, skip a match that is `!trusted && is_deleted(..)` before `agree()`, so it equals an unknown id (today: a tenant host plus a claim for a deleted id is 400, for an unknown id it is served). Keep the check in `authorize`.
- `MiddlewareServiceUnavailable`: **do**, text only: name an invalid header resolver name (gated apps) as a second usual cause; keep `TENANCY_CENTRAL_DOMAINS` and `configuration.md` in the text.
- Two wording notes on `owned_storage`/`destroy` in `provision/mod.rs`: **do**, doc comments only.
- Pool of a `suspended` tenant after a failed drop: **leave**. An early guard could close the pool of a tenant activated meanwhile; the gate refuses it anyway and a rerun closes the pool.
- Refused first proof closing a `ready` tenant's pool: **leave**. It costs one reconnect and serves nothing.

**A files:** `src/middleware.rs`, `src/lib.rs`, `src/resolve/{path,chain}.rs`, `src/error.rs`, `src/provision/mod.rs` (docs), `tests/route_middleware.rs` (new, with a `[[test]]` entry `required-features = ["sqlite"]` in `Cargo.toml`), `tests/common/untrusted.rs`. Do not add to `tests/untrusted_identification.rs` (765 lines).
Docs: the "no `tenant_only` yet" sentences in `limits-and-operations.md` ("Header and path claims") and on `provider.rs` / `identify.rs`; `configuration.md` ("Header and path identification"); `quickstart.md`; the agent skill under `crates/tenantkit/agents/skills/tenantkit/`; CHANGELOG (Added, Changed-breaking, Fixed).

### Part B: the lookup cache

Settled contradictions: invalidation is a **token rotation**, not a key delete; "Lifecycle and provisioning go through it" means their **writes** are fenced and their reads are uncached.

**B4. The stale fill race.** Keys (all `tenantkit:lookup:v1:`): `token` (random, `laravel::str::random(32)`, TTL 24 h), `hold` (TTL `WRITE_HOLD` = 60 s, a constant, **never deleted by us**), `id:<TenantId>`, `domain:<DomainName>`, `neg-count`.

Reader (`find`, `find_by_domain`):
1. `central.in_transaction()` (`$R/laravel-rust-database-0.5.0/src/db/connection.rs:161`): repository, no cache.
2. One `many::<serde_json::Value>([token, hold, entry])`, in that order (MGET on Redis, `cache/cache/redis.rs:173-178`; the default is sequential, `cache/cache/store.rs:189`). Error: repository, no fill.
3. `token` absent: `add` a new one (`cache/cache/repository.rs:297`), repository, no fill. `hold` present: repository, no fill.
4. A valid entry (B7) whose token equals `token` is the answer. Anything else: repository; `Err` propagates and stores nothing; `Ok` is stored under the token **read in step 2**.

Writer. A write **removes access** when it is `remove_domain`, or `transition` whose `from` is `ready` (the predicate lives in `gate.rs`, or `the_gate_is_the_only_status_check` fails). Only `transition` can leave `ready`: claim takes only pending/failed/provisioning (`repository/sql/provisioning.rs:108`).
- Removing: (open) `put hold`, then `put token=new`; if either fails, **write nothing** and return `TenancyError::LookupCacheUnavailable` (503). Then write. Then (close) `put token=new`.
- Every other write (`create`, `add_domain`, other `transition`, `claim_provisioning`, `finish_provisioning`): write, then close. Not `record_step`.
- Close runs on `Ok(true)`, `Ok(false)` and `Err` alike. Its failure is logged at `error` (scrubbed) and does not change the result.
- Inside the caller's central transaction, close is registered with `central.transaction(async |tx| tx.after_commit(close))` (`$R/laravel-rust-database-0.5.0/src/db/transaction.rs:299`), a savepoint on the central connection. Not `db::after_commit`: it binds the innermost frame (`core/db/callbacks.rs:619`), which may be another connection's and commit first. The callback never returns an error. Rollback discards it.

Why it holds, for a commit the reader's database read did not see: the token was read before that read, so a close after the commit kills the entry. If close never runs (crash, cancelled future, failed `put`): for a removing write the reader either read the token before the open rotation (entry dead) or after it, and then `hold` was already set, so it did not fill. That fails only if the commit lands more than 60 s after the open.

| case | what can still be stale |
| --- | --- |
| write returns, close ran | nothing: the next lookup sees it |
| crash, cancel, failed close or lost commit answer on a removing write | nothing if the commit landed within 60 s of the open; else at most TTL |
| open fails | nothing was written |
| caller's transaction commits | nothing once `commit()` returns (before it, the old row is the committed one); a process dying before the callback is the crash row |
| caller's transaction rolls back | nothing changed |
| lost close on a granting write | only refusals: unknown for ≤ negative TTL, not-ready for ≤ TTL |
| writer without the fence (TTL 0, old release, raw SQL); Redis failover losing the rotation | at most TTL |

Rejected: **delete after commit** (the race itself); **per-key delete or per-key version** (a write cannot list the negative keys, and every domain of a tenant would need enumerating); **tombstone** (per key, same enumeration; a delete of it after commit reopens the race with concurrent writers); **compare-and-set** (`Repository::compare_and_swap` is `pub(crate)`, `cache/cache/repository.rs:388`); **started/finished counters** (no time limit, but a lost counter needs an era key, `increment` returns `None`, and one crash disables the cache until the era ends); **framework lock** (also TTL-bound, and readers would have to take it).

**B5. Stores** (checked only when TTL > 0, on `config.cache.stores[name]`, `core/config/cache.rs:45-125`):
- `Redis`: accepted. `Memory`: accepted in `local` and `testing` only, with `BootWarning::LookupCacheProcessLocal`, refused elsewhere (a CLI suspend could not reach a web process).
- Refused, `BootCheckError::LookupCacheStoreRefused`: `Database` (reads may hit a lagging replica, `:257`, so an old token matches an old entry; joins the caller's transaction; saves no query), `Failover` (old values return during a later outage), `Discard`, `Custom` (includes ADR-0007's `tenant` driver: this is the tenant-scoped refusal), and an undefined name. There is no file or array store in 0.5.
- "Central" therefore means: an accepted built-in variant. **Limit:** a driver registered as `redis` or `memory`, or `add_store`, replaces the built-in and boot cannot see it (`cache/cache.rs:218-221`). Resolve the `Repository` once, when the service is built.
- Also refused: no application key (`LookupCacheKeyMissing`; `core/config/app.rs:34`, needed by B7), and a bound `dyn TenantRepository` that does not fence (`LookupCacheRepositoryUnfenced`): add `fn fences_lookups(&self) -> bool { false }` to the trait, `true` only on the fenced wrapper.

**B6. Default off** (`TENANCY_LOOKUP_CACHE_TTL=0`). Off has no staleness and no new dependency. An uncached lookup is one indexed query (a join for a domain) on the writer; a hit is one cache round trip plus a decrypt. The gain is offloading the central database, not latency, so the app should choose it. Suggest 30 s in the docs.

**B7. Value.** `laravel::crypt::encrypt` of `{ v: 1, token, kind, value, expires_at, tenant: null | { id, status, strategy, data, created_at } }` (`core/crypt/mod.rs:68`). Encryption keeps `data` out of Redis in clear text, so it is cached, and a forged or foreign-app value fails to decrypt (`:283-288`). Use an entry only when all hold: it decrypts and parses with no unknown field; `v` is 1; `token` matches; `kind` and `value` equal what was asked; `expires_at` is ahead; for `id`, `tenant.id` equals the asked id; id, status and strategy parse through the normal parsers. Anything else is a miss (`warn`, without the value). The version is also in the key.

**B8. Keys and negatives.** Only parsed `TenantId` (≤ 40) and `DomainName` (≤ 253, lowercase `[a-z0-9.-]`) reach a key, so no client input can contain `:` or name `token`, `hold` or another kind. The framework prefixes every key (`cache/cache/repository.rs:685`); apps sharing a Redis need different `CACHE_PREFIX` values, as for any cache. A negative is an entry with `tenant: null`, TTL `TENANCY_LOOKUP_CACHE_NEGATIVE_TTL`. Any write rotates the token, so asking early cannot hide a new tenant. Bound: store one only while `increment_or_add(neg-count, 1, negative_ttl)` (`repository.rs:371`) is ≤ 1000, so at most about 2000 are alive.

**B9. Who reads through it: identification only.**
- The container's `dyn TenantRepository` becomes `FencedRepository(SqlTenantRepository)` when TTL > 0: reads pass through uncached, writes are fenced. It must forward **every** method, including those with default bodies. `run_active`, `Lifecycle`, `Provisioning`, the drop proofs and the commands keep using it.
- `CachedLookup` is crate-private and does **not** implement `TenantRepository`, so none of them accepts it. Add a crate-private trait `Lookup { find, find_by_domain }`, implemented for it and for a newtype over `Arc<dyn TenantRepository>`; resolvers hold `Arc<dyn Lookup>`. Public constructors keep their signatures; the provider uses a crate-private one.

**B10. Invalidation points** are those in B4, inside the repository wrapper: not in `after_write` (it stays pool-only) and not through events. Add `remove_domain(id, domain) -> bool` to the trait (default `Unsupported`, `true` if a row went; SQL in a new `repository/sql/domains.rs`). `mark_deleted` and `destroy` go through `transition`, so they are covered. The command and event for removal stay in M2-09.

**B11. Errors.** A cache read, fill or decrypt error never changes the answer: the repository decides, so never "not found" and never central. A repository error propagates: no serving of an expired or rejected entry. Log `warn` with `scrub(format!("{error:#}"))`, with no key, value or connection URL. `LookupCacheUnavailable` has a fixed generic text and carries no cause. A hanging Redis delays requests by the connection's timeouts: document it.

**B files:** `src/repository/{cached,fence}.rs` (new), `src/repository/{mod,sql}.rs`, `src/repository/sql/domains.rs` (new), `src/gate.rs`, `src/resolve/{mod,subdomain,domain,header,path}.rs`, `src/provider.rs` (644: put wiring in `src/provider/lookup.rs`), `src/boot.rs` + `src/boot/lookup.rs` (new, with its tests; `boot/tests.rs` is 712), `src/config.rs`, `src/error.rs` (633), `src/lib.rs`, `tests/lookup_cache.rs` (new, `[[test]]` with `sqlite`), `tests/common/cache.rs` (new), `configuration.md`, `limits-and-operations.md`, the agent skill, CHANGELOG (Added; Breaking: new `TenancyConfig` and `BootInputs` fields, new error variants). `repository/sql.rs` is at 720 of 800: add nothing large.
**Config** (`TENANCY_`): `LOOKUP_CACHE_TTL` seconds, default 0 = off, max 3600; `LOOKUP_CACHE_NEGATIVE_TTL` default 5, max 60, 0 = none; `LOOKUP_CACHE_STORE`, default the app's default store. Out of range: `LookupCacheTtlInvalid`.

### Tests

**Part A** (`tests/route_middleware.rs`, real routes):
- `tenant_only_is_404_on_a_central_request`: central host, host-only and gated; also with no `identify_tenant` before it, and in the reversed order. Handler never runs.
- `central_only_is_404_inside_a_tenant`: tenant host; also with no scope.
- `route_middleware_never_resolves_a_tenant_itself`: tenant host and tenant header, neither route has `identify_tenant`: 404, zero scope entries, zero authorizer calls.
- `a_tenant_named_like_a_route_segment_does_not_break_that_route_for_others`: tenant `login` exists; a static `/login` on another tenant's host and on the shared host behaves as without that tenant.
- `a_path_tenant_is_read_only_under_a_tenant_prefix` (`/api/{tenant}`, `{account}`, root fallback: no; group fallback: yes); unit cases for `claimed` including `%61cme` and `{tenant?}`.
- `a_path_tenant_resolves_after_global_middleware_read_the_current_route`: `current_route()` caches its first answer (`http/routing/request.rs:46-58`); this pins that an early `None` does not stick.
- `an_untrusted_claim_for_a_deleted_tenant_is_answered_like_an_unknown_id`: with and without a tenant host.

**Part B** (`tests/lookup_cache.rs`). Test double `FaultStore` over an in-memory map, registered as driver `memory` (`cache/cache/drivers.rs:79`), which can fail or pause a named operation and records TTLs. No sleeps.
- `a_cached_lookup_is_served_without_a_repository_call`: warm, change the row with raw SQL, same answer.
- `suspend_invalidates_the_cached_lookup_before_returning`: warm, suspend, **forget `hold`**, next request 403.
- `domain_removal_invalidates_the_domain_key`: the same with `remove_domain`.
- `a_cache_error_falls_back_to_the_repository_not_to_not_found`: `many` and `put` fail; 200, and an unknown host stays 404.
- `negative_entries_expire_quickly`: recorded TTL is the negative one; after expiry the repository is asked again.
- `a_tenant_scoped_cache_store_is_refused_at_boot`: custom `tenant` driver.
- `concurrent_suspend_and_requests_never_serve_after_invalidation`: many requests around a suspend; every one started after it returns is 403.
- `a_fill_started_before_a_suspend_is_never_served`: pause the reader's entry `put`, suspend, forget `hold`, release: 403.
- `a_suspend_cancelled_before_the_fence_closes_is_not_served_stale`: pause the close `put`, drop the future: 403.
- `a_suspend_in_a_caller_transaction_takes_effect_at_commit`: forget `hold`, request during it (200, no fill), commit: 403.
- `a_rolled_back_suspend_keeps_the_tenant_served`: the same, rolled back: 200.
- `a_suspend_writes_nothing_when_the_fence_cannot_open`: named error, row still `ready`.
- `a_new_tenant_is_served_at_once_after_a_cached_miss`.
- `a_corrupted_or_foreign_entry_is_ignored`: garbage, and a valid entry copied to another key.
- `tenant_data_is_not_readable_in_the_cache_store`; `negative_entries_are_capped_per_window`.
- `an_unfit_store_key_or_repository_is_refused_at_boot` (each refusal; memory in `production`); TTL 0 boots with any store.
- `the_fenced_repository_forwards_every_method`.
Gates as in Acceptance; stress `binary(lookup_cache)` 20 times.

### Mutants the tests must kill
- **A:** `tenant_only` as `!is_central()` or `central_only` as `try_current().is_none()` (both pass with no scope); `claimed` using `contains("{tenant}")`, `starts_with("/{tenant")`, no pattern check, or the decoded route parameter; the deleted filter removed or applied to trusted matches.
- **B:** token read after the repository call; `hold` ignored; token not compared; no close; close skipped on `Err`; immediate close inside a caller transaction; open failure ignored or open after the write; `kind`/`value`/id check removed; cache error mapped to `Ok(None)`; fill while in a transaction; negative TTL = TTL; cap removed; `Database`, `Failover` or production `Memory` accepted; a default trait method not forwarded.

### Known limits (document them)
- The bounds in the B4 table. Every process, web, worker and CLI, needs the same cache settings; during a rolling deploy that turns it on, old processes do not fence.
- Each removing write turns the cache off fleet-wide for 60 s (other writes only invalidate). A write always drops all entries: a busy signup flow lowers the hit rate.
- With the central database down, cached tenants keep passing identification.
- Redis write access can replay the app's own entries, for at most their TTL.
- Requests already past identification are not stopped by a suspend (unchanged).
- A route with neither middleware, and a gated route without `identify_tenant`, keep today's behaviour.

### Open questions for the owner (default chosen)
1. A cache outage **blocks** suspend, delete and domain removal (nothing written). The other choice writes anyway and reports possible staleness. To force it now: turn the cache off on every process.
2. The `database` store is refused, so an app without Redis gets no cache. Keep?
3. Default off. Keep?
4. D11 in `M2-plan.md` and ADR-0006 say "delete on change"; the orchestrator should propose "rotate a token" wording (not edited here).

## Orchestrator decisions (2026-12-25)

The refinement is accepted with these changes. Where they differ from it, **this section wins**.

**Part A**
1. **A path resolver without a matched route is an error, not "no claim".** When `current_route()` is `None`, `PathResolver::resolve` returns a named `TenancyError` (HTTP 500, generic response text; the log says that `identify_tenant` must be route middleware when a path resolver is configured). `Ok(None)` would let an app that installs `identify_tenant` globally lose the 400 for a host and a path that disagree, without noticing. A known route whose pattern does not start with `/{tenant}` stays `Ok(None)`.
   - Test: `a_path_resolver_without_a_matched_route_is_refused`.
   - Mutant: `None` mapped to `Ok(None)`.
2. The optional items are done or left as A3 says.

**Part B**
3. **A cache outage never blocks a write.** Refusing a suspend leaves the tenant open until somebody succeeds; writing leaves it open for at most one TTL. This is also what D11 and Goal 2 say. So:
   - The open step is best effort: if it fails, log it at `error` and write anyway. `LookupCacheUnavailable` is not returned by a write.
   - `TenantRepository` gains `invalidate_lookups(&self) -> Result<(), TenancyError>` (default `Ok(())`). The fenced repository rotates the token in it and returns `LookupCacheUnavailable` when that fails.
   - After a successful status change, `tenants:suspend`, `tenants:activate` and `tenants:delete` call it. On failure the command says that the change was saved, that cached lookups may serve the old state for at most the TTL, and how to retry; it exits non-zero. It is documented for apps that call `Lifecycle` or change rows with raw SQL.
   - The table of B4 changes: "open fails" becomes "nothing if the close succeeds; else at most TTL".
   - `a_suspend_writes_nothing_when_the_fence_cannot_open` is replaced by `a_cache_outage_never_blocks_a_suspend` (the row is suspended, the error is logged, the next request is 403 once the close works) and `suspend_command_reports_a_failed_invalidation`.
   - Mutants: the write skipped when the open fails; the command ignoring the failure.
4. **A cache that hangs must not hang requests or a suspend.** Check whether the framework bounds a Redis command (cite it). If it does not, or the bound is above 2 s, wrap each cache operation in a 2 s timeout and treat it as an error. A late `put` is harmless: tokens are random and used once, and an entry carries its token.
5. The other defaults stand: off by default, only Redis (memory in `local` and `testing`), the `database` store refused, encrypted entries.
6. An evicted `hold` key weakens only the crash row of the table to "at most TTL". Document it next to the bounds.
7. The orchestrator updates the wording of D11 in `M2-plan.md` with part B. ADR-0006 is not edited; the new wording is proposed to the owner.

## Part B, fix round 1 (2026-12-25, from the Opus review)

The review's probes are in `target/m2-08/review-b/` (git-ignored). All five fixes are required; decisions:
1. **A dead Redis connection must recover.** Dropping a cache call after 2 s keeps the framework from ever dropping the silent connection. Run each operation in a spawned task and put the 2 s limit on waiting for it, so that the framework's own response timeout is reached in the background. Bound the task itself at 30 s, so that `response_timeout = None` cannot pile up tasks; document that the framework then never drops such a connection. A late write is harmless (random, single-use tokens).
2. **`remove_domain` refuses the domains of a `deleted` tenant** in the same statement (`Ok(false)`): they stay reserved.
3. **Docs:** `AfterCommitError`, or a shutdown during `commit()`, falls under the "lost close" row; the caller then calls `invalidate_lookups()`.
4. **Redis Cluster:** document "at most the TTL" for a lost close there. No hash tag: it would put every entry on one node.
5. **Tests** for the 60 s hold, the entry's own expiry, and a new token for every fenced write (none for `record_step`).
6. **Also do the optional ones:** tests for the negative TTL cut to the TTL, the failed after-commit registration, the invalidation after a failed `--drop-database`, an empty `APP_KEY`, the cache over an unfenced repository, and `run_active` refusing a tenant suspended by raw SQL while its entry is cached; and the measured worst delays in the docs.
