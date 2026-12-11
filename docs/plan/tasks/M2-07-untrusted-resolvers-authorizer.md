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
