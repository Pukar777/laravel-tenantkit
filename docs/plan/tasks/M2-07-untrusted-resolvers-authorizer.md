# M2-07: Path and Header resolvers, the Authorizer gate, chain priorities

Milestone: M2. Executor: **Sonnet high**. Reviewer: **Opus**. Security-critical: **yes** (SEC-09, ADR-0006).
Repo: `/home/pukar777/projects/laravel-tenancy`. **Do not commit.** Use a worktree with a private `CARGO_TARGET_DIR` if it runs alongside M2-03 or M2-04.
Depends on: M2-01 (committed). **This brief is a draft: the planner refines it before execution.** The planner cites the 0.3 request, auth and middleware APIs (`REG/laravel-rust-http-0.3.0`, `REG/laravel-rust-0.3.0/docs/authentication.md`, `authorization.md`, `middleware.md`).

## Goal
Decision D3 of `M2-plan.md`:
1. **`HeaderResolver`** (default header `X-Tenant`, configurable) and **`PathResolver`** (`/{tenant}/...`, first path segment).
   - Both return `trusted() == false`.
   - An id is parsed with `TenantId::parse`. An invalid value is `Ok(None)`, never an error that leaks the value.
   - The path resolver exposes the remaining path for routing. The planner decides, from the 0.3 routing API, whether it rewrites the URI or apps register routes under `/{tenant}`. The decision is recorded.
2. **`Authorizer` trait:**
   ```rust
   async fn authorize(&self, request: &Request, tenant: &Tenant) -> Result<Authorization, TenancyError>
   ```
   with `Authorization::{Allow, Deny, Unauthenticated}`.
   - Untrusted resolutions **must** pass it before `tenancy::run`. A trusted (host-based) resolution skips it unless the app opts in.
   - `Deny` → 403 and `Unauthenticated` → 401. Both have generic bodies with no tenant id.
3. **Chain:** `ResolverChain::try_new` accepts untrusted resolvers only together with an authorizer (`ResolverChain::builder().resolver(r, priority).authorizer(a)`).
   - Resolvers run by ascending priority. Ties keep insertion order.
   - Strict mode still returns 400 on disagreement.
   - A request where the host resolves tenant A and `X-Tenant` says B is a conflict (400), never "the header wins".
4. **Boot check (INV-3):** in production, an untrusted resolver without an authorizer refuses boot with a named `BootCheckError`. In local and testing environments it is also refused unless an explicit `allow_unauthorized_untrusted_resolvers_in_dev` flag is set. Nothing is silently allowed.

## Files in scope
`src/resolve/{header.rs,path.rs,chain.rs,mod.rs}`, `src/authorize.rs` (new), `src/identify.rs`, `src/middleware.rs`, `src/boot.rs`, `src/config.rs`, `src/error.rs`, `tests/untrusted_identification.rs` (new).

## Tests to write FIRST (names are the contract)
- **SEC-09 core:**
  - `an_unauthenticated_x_tenant_request_is_401_and_enters_no_scope`.
  - `user_a_with_x_tenant_b_is_403_and_enters_no_scope`.
  - `user_a_with_x_tenant_a_succeeds`.
  - `user_a_on_path_b_is_403_and_enters_no_scope`.
  - `user_a_on_path_a_succeeds`.
  - `boot_refuses_an_untrusted_resolver_without_an_authorizer_in_production`.
- **Chain:**
  - `resolvers_run_by_priority_then_insertion_order`.
  - `host_and_header_disagreeing_is_400`.
  - `an_untrusted_resolver_without_an_authorizer_is_rejected_by_the_chain`.
  - `the_authorizer_runs_before_the_scope_is_entered` (a spy proves `tenancy::run` was not called on deny).
- **Parsing:**
  - `an_invalid_header_value_is_none_and_never_echoed`.
  - `header_name_matching_is_case_insensitive`.
  - `a_repeated_x_tenant_header_is_refused`.
  - `path_resolution_never_reads_query_or_fragment`.
- **Bodies:** `deny_and_unauthenticated_bodies_contain_no_tenant_id`.
- **Concurrency:** `concurrent_mixed_header_requests_never_mix_tenants`.

## Acceptance
The same gates as M2-04. Stress: `-E 'binary(untrusted_identification)' --stress-count 20`.

## SEC
**SEC-09**, SEC-04 (no mixing), INV-1, INV-3.

## Out of scope
Token/JWT resolvers, `tenant_only`/`central_only` (M2-08), the lookup cache (M2-08), the domain gate (M2-09), commits.

## Planner refinement (2026-12-24)

Where this differs from the text above, this wins. `FW`=`REG/laravel-rust-0.5.0`, `HTTP`=`REG/laravel-rust-http-0.5.0/src`, `CORE`=`REG/laravel-rust-core-0.5.0/src`. 0.5 serves HTTP/1 only (`FW/src/foundation/connections.rs:79-80`).

### R1. `Authorizer` (new `src/authorize.rs`, not driver-gated)
```rust
pub trait Authorizer: Send + Sync + 'static {
    fn authorize<'a>(&'a self, request: &'a mut Request, tenant: &'a Tenant)
        -> BoxFuture<'a, Result<Authorization, TenancyError>>;
}
pub enum Authorization { Allow, Deny, Unauthenticated }
```
- `BoxFuture`, like `Resolver` and `Bootstrapper`: object safe, no `async-trait` dependency.
- `&mut Request` (the draft said `&Request`): `RequestGuard::user` takes `&mut Request` (`HTTP/auth/mod.rs:536`), so an authorizer can run a guard itself. `Request::user::<U>()` takes `&self` (`HTTP/auth/request.rs:27`).
- It runs in **central** context (R2). An `Err` propagates and no scope is entered. A `Deny` is never cached.

Example (rustdoc, `no_run`):
```rust
Box::pin(async move {
    let Some(user) = request.user::<User>().await? else { return Ok(Authorization::Unauthenticated) };
    let (user_id, tenant_id) = (user.id, tenant.id.as_str());
    let found = db::query!("SELECT COUNT(*) FROM tenant_user WHERE user_id = {user_id} AND tenant_id = {tenant_id}")
        .scalar::<i64>().await?;
    Ok(if found.unwrap_or(0) > 0 { Authorization::Allow } else { Authorization::Deny })
})
```

### R2. Ordering: untrusted chains identify as ROUTE middleware
- Global middleware wraps the router (`FW/src/foundation/mod.rs:1340-1350`), so it runs before `StartSession` and cannot see the session or its user (`FW/docs/middleware.md:246`). Without a `Session`, the session guard is stateless and `user()` fails (`HTTP/auth/guard.rs:467-480`).
- Route order is global, `web`/`api` group, route group, route (`FW/docs/middleware.md:235-244`; `HTTP/routing/table.rs:837-840`). `web` holds `StartSession` (`HTTP/http/middleware/pipeline.rs:996`). `Authenticate::via` stores the user in the request (`HTTP/auth/middleware.rs:365`).
- **Decision.** A chain is *gated* when it has an untrusted resolver or opts in to authorizing trusted ones. For a gated chain the provider does **not** append `identify_tenant`. The app attaches the same middleware after authentication: `.middleware((Authenticate, identify_tenant))` (tuples run in order, `middleware.md:166-172`). Host-only chains stay global, unchanged.
- Rejected: global middleware that passes an unauthorized claim on to a later gate. A route without the gate would then run unscoped on central, and adding `X-Tenant` would turn an unknown-host 404 into a served route.
- `identify_tenant` body: `tenancy.central(identification.identify(&mut request)).await??`, then `run` or `central` around `next.run(request)`. So resolvers and authorizer run centrally, and the user is loaded and cached before the scope.
- Route mode logs one `info` line at boot saying the middleware must be attached to tenant routes. The docs say: a route without it has no tenant and its default connection is central. Always put authentication before it.

### R3. Path routing: apps register routes under `/{tenant}`; no URI rewrite
- Route middleware runs after routing, so a rewrite cannot affect matching (only global middleware can, `pipeline.rs:723-729`). Apps use `route.prefix("/{tenant}").middleware(..).group(..)` (`HTTP/routing/router.rs:316,435,470,543`). Dispatch matches the raw `uri().path()` (`HTTP/routing/dispatch.rs:92`).
- "Remaining path" = the path after the first segment, starting with `/` (`/acme` gives `/`). It is exposed by a pure `PathResolver::split(path) -> Option<(TenantId, &str)>`. The request is never changed.
- `{tenant}` is a real route parameter, so handlers with other parameters take a struct or a tuple that includes it (`FW/docs/routing.md:202,318`). Show this in the rustdoc.

### R4. Parsing
- `HeaderResolver::try_new(repo, name)`; `DEFAULT_HEADER = "x-tenant"`. The name goes through `laravel::axum::http::HeaderName`, so matching ignores case; a bad name is `Config` without echo.
- Use `request.headers().get_all(name)`, not `header()`, which returns only the first value (`HTTP/http/request.rs:625-632`). Two or more values, even identical, give `Err(AmbiguousTenant { sources: vec!["header"] })` (400).
- Non-ASCII, empty, comma-joined or otherwise invalid (`TenantId::parse`) is `Ok(None)`. Never log or echo the value.
- `PathResolver` reads only `request.path()` (`request.rs:530`: no query, no fragment). Strip one leading `/`, take up to the next `/`, parse the raw text with **no percent-decoding**. So `%61cme`, `.`, `..`, `//acme` and `/` are `Ok(None)`. The router decodes params; raw parsing can only miss, never pick another tenant.
- An unknown id is `Ok(None)`. A repository error propagates.
- Unchanged per ADR-0006: an exact central host never runs the chain. Tests use a non-central, non-tenant host (`api.example.test`). See Q1.

### R5. Chain (builder in new `src/resolve/builder.rs`)
`ResolverChain::builder()` with `.resolver(Arc<dyn Resolver>, priority: i32)`, `.authorizer(Arc<dyn Authorizer>)`, `.mode(ChainMode)`, `.authorize_trusted_resolutions()`, `.allow_unauthorized_untrusted_resolvers_in_dev(&Environment)`, `.build() -> Result<_, TenancyError>`.
- Lower priority runs first; a stable sort keeps insertion order on ties. `try_new(vec)` stays: all priority 0, no authorizer, same errors (`Config` empty, `Unsupported` untrusted). `build()` returns the same errors.
- Opt-in without an authorizer is a `Config` error. `FirstMatch` with any untrusted resolver is a `Config` error; because `with_mode` returns `Self`, `resolve` must also treat such a chain as `Strict`, so a header can never win.
- **The gate lives inside `resolve(&mut Request)`**, so no unauthorized `Resolution` leaves the chain: collect, `agree()` (disagreement is 400, before the authorizer), then authorize once.
- A result is *trusted* if at least one matching resolver is trusted. Untrusted-only results are always authorized. Trusted results (including host and header agreeing) are authorized only with the opt-in. Track this in the chain; do not add a field to `Resolution`.
- Needs authorization and status `Deleted`: return `Ok(None)` (404, authorizer not called). Every other status is authorized **before** the status gate, so a non-member gets 403, not 503.
- `Allow` returns the resolution; `Deny` is `Err(Forbidden)`; `Unauthenticated` is `Err(Unauthenticated)`. Only an `Ok(Identified::Tenant)` reaches `tenancy.run`.
- `Identification::identify` and `ResolverChain::resolve` now take `&mut Request` (breaking, pre-1.0). Update existing test calls only mechanically.
- The dev method succeeds only for `Environment::Local` or `Testing`, else `Config`.

### R6. Responses
- New `TenancyError::Unauthenticated` (`#[status(401)]`, text `unauthenticated`) and `Forbidden` (403, `forbidden`). Add both to `client_visible_texts_are_generic` and the status mapping test.
- Unchanged: 404 `not found`, 503 `service unavailable`, 400 `ambiguous tenant identification`. No body carries an id, resolver or header name.
- A guest stopped earlier by `Authenticate` gets the framework's 401 or login redirect. Ours is a plain 401, no redirect.

### R7. Boot check and provider
- Environment is `config.app.env` (`CORE/config/app.rs:106-160`): default `Production`, unknown names are `Other`. Allow-list `Local | Testing` only.
- Flag: `TenancyConfig::allow_unauthorized_untrusted_resolvers_in_dev`, env `TENANCY_ALLOW_UNAUTHORIZED_UNTRUSTED_RESOLVERS_IN_DEV`, default false.
- New `BootCheckError::AuthorizerMissing { resolvers: Vec<String> }` (check 7, in new `src/boot/untrusted.rs` with its tests). Fails when there is no authorizer and either (a) an untrusted resolver exists and not (flag and dev env), or (b) trusted authorization is opted in. The text names `TenancyServiceProvider::authorizer` and the variable, never `APP_ENV`'s value.
- Flag used: `BootWarning::UnauthorizedUntrustedResolvers { resolvers }`, logged at `warn` each boot. With an authorizer the flag does nothing: the authorizer runs.
- `BootInputs` gains `untrusted_resolvers: &[&str]`, `authorizer: bool`, `authorize_trusted: bool` (breaking).
- Provider: `.header_resolver(name, priority)`, `.path_resolver(priority)`, `.authorizer(Arc<dyn Authorizer>)`, `.authorize_trusted_resolutions()`. Subdomain and Domain stay at priority 0. It calls the dev method only when there is no authorizer, the flag is set and the env is dev. `require_service` checks stay in route mode.
- `error.rs` tests require every variant in `ALL`, `name()`, `samples()`, `docs/configuration.md` and the skill's `SKILL.md`.

### R8. Tests (contract names unchanged; in `tests/untrusted_identification.rs`)
Rig: a real app; `identify_tenant` on routes after `Authenticate::via::<TokenGuard>()`; a membership authorizer on a central table; a spy `Bootstrapper` via `Harness::with_inner` counting `wrap` (only `run` calls it). Do **not** rely only on `acting_as` (`FW/src/testing/request.rs:390`): it is visible even to global middleware and would hide an ordering bug.
- `an_unauthenticated_x_tenant_request_is_401_and_enters_no_scope`: with and without `Authenticate`; 401, spy 0, handler hits 0.
- `user_a_with_x_tenant_b_is_403_and_enters_no_scope`: 403, spy 0, hits 0.
- `user_a_with_x_tenant_a_succeeds`: A's database marker, spy 1 (positive control).
- `user_a_on_path_b_is_403_and_enters_no_scope`: `/globex/..` is 403, spy 0.
- `user_a_on_path_a_succeeds`: `/acme/..` serves A's marker.
- `boot_refuses_an_untrusted_resolver_without_an_authorizer_in_production`: real provider, `APP_ENV=production`, downcast to `AuthorizerMissing`; also with the flag set.
- `resolvers_run_by_priority_then_insertion_order`: logging fakes, mixed and equal priorities.
- `host_and_header_disagreeing_is_400`: A's subdomain plus `X-Tenant: globex`, both priority orders; authorizer calls 0.
- `an_untrusted_resolver_without_an_authorizer_is_rejected_by_the_chain`: `try_new` and `build()`; dev method refused for Production, Staging, Other.
- `the_authorizer_runs_before_the_scope_is_entered`: authorizer records `is_central()` and spy 0; on `Deny` spy stays 0.
- `an_invalid_header_value_is_none_and_never_echoed`: table of bad values; absent from body and captured logs.
- `header_name_matching_is_case_insensitive`: `X-TENANT`, and a custom name.
- `a_repeated_x_tenant_header_is_refused`: two lines, same and different, give 400.
- `path_resolution_never_reads_query_or_fragment`: `/?tenant=acme`, `/x?/acme`, `#acme`, encodings and `..` from R4.
- `deny_and_unauthenticated_bodies_contain_no_tenant_id`: HTML and JSON.
- `concurrent_mixed_header_requests_never_mix_tenants`: 8 tenants, pool capacity 4, 400 mixed allowed and denied requests; zero mismatches.
Added:
- `a_session_logged_in_member_is_allowed_on_a_web_route`: real login through the session guard, so the R2 order is proven.
- `a_gated_provider_does_not_install_the_global_middleware`: real provider; a route without the middleware is unscoped, one with it is scoped.
- `a_deleted_tenant_claim_is_404_and_skips_the_authorizer`, and `a_suspended_tenant_claim_is_403_for_a_non_member_and_503_for_a_member`.
- `first_match_mode_never_lets_a_header_win_over_the_host`.
- `boot/untrusted.rs`: env by flag by authorizer table, including opt-in.

### R9. Scope, sizes, limits
- Also in scope: `src/resolve/builder.rs`, `src/boot/untrusted.rs`, `src/provider.rs`, `src/lib.rs`, `Cargo.toml` (only a `[[test]]` entry with `required-features = ["sqlite"]`), `tests/common/untrusted.rs`, `docs/configuration.md`, `agents/skills/tenantkit/SKILL.md`, rustdoc on changed types. `header.rs`/`path.rs` go inside `cfg_db!`.
- Sizes now: `identify.rs` 361, `boot.rs` 250, `chain.rs` 332, `provider.rs` 465, `error.rs` 556, `boot/tests.rs` 709. Do not add tests to `boot/tests.rs` beyond the new `BootInputs` fields. Keep the integration file under 800 by putting the rig in `tests/common/untrusted.rs`.
- Risks: a forgotten route middleware (R2); M2-04 runs in parallel and may also touch `error.rs`, `provider.rs`, `lib.rs` (keep additions localized); a path resolver on a tenant host reads the first segment, so `/globex` on A's subdomain is a 400 (fail closed); sessions and cache are not tenant-isolated; web POSTs still need CSRF.
- Executor must not: commit; edit ADRs, `PROJECT.md`, `TASKS.md` or plans; touch `registry/`, `provision/`, `repository/`, events or commands; add dependencies; weaken a boot check; let central hosts resolve; rewrite URIs; add `tenant_only`/`central_only`.
- Gates: as M2-04, plus `make test-features` and the stress run.

### R10. Open questions for the owner
- **Q1:** ADR-0006 says central hosts never resolve a tenant, so `app.test/{tenant}` path tenancy does not work when `app.test` is central. Allow gated route mode to resolve on central hosts? Kept forbidden here.
- **Q2:** In route mode a forgotten `identify_tenant` runs the route on central. Accept until M2-08's `tenant_only`, or require a safeguard now? (M2-08 must place it after `identify_tenant`.)
- **Q3:** An authenticated non-member gets 403 for an existing tenant and 404 for an unknown one, which reveals ids. Keep (brief) or answer 404 for both?
