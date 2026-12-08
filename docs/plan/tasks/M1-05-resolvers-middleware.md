# M1-05: Host policy, resolvers, the resolver chain and the identification middleware

Milestone: M1. Executor: **Sonnet high**. Reviewer: **Opus**. Security-critical: **yes** (this decides which tenant a request becomes; ADR-0006, INV-1, SEC-04).
Repo: `/home/pukar777/projects/laravel-tenancy` (branch `main`, **do not commit**).
Depends on: M1-01, M1-02, M1-03 (committed). Independent of M1-04. Run `source ~/.cargo/env` first in every shell.

## Goal
Implement tenant identification for HTTP, fail closed:
1. `normalize_host` and `HostPolicy` (central domains).
2. `Resolver` trait with `SubdomainResolver` and `DomainResolver` (a custom domain from the `domains` table).
3. `ResolverChain` (untrusted resolvers rejected in M1; `Strict` and `FirstMatch` modes).
4. `Identification` (central host, chain, status gate) and the `identify_tenant` global middleware that enters `Tenancy::run`.

M1 resolves by **host only**. Header, path and token resolvers are M2 (they are untrusted and need the gate of ADR-0006).

## Context to read first
- `docs/plan/tasks/M1-plan.md` §1 (R4, R5), §3.5 (exact API), §6 (HTTP and errors rows), K8, K11, Q6, Q8.
- `docs/adr/0006-tenant-identification.md`, `docs/spec/security-scenarios.md` (INV-1, INV-2, INV-3, SEC-04, the suspended-tenant scenario near line 70).
- Framework source, `REG=~/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f`:
  - `REG/laravel-rust-http-0.2.0/src/http/request.rs` lines 170-180 (`Request::host()`, no port, proxy aware), 455-490 (`from_http`, `uri`, `path`). Read how `host()` decides whether to trust `X-Forwarded-Host` (it must not trust it without configured trusted proxies; report what you find).
  - `REG/laravel-rust-http-0.2.0/src/http/middleware/pipeline.rs` lines 60-125 (`#[middleware]` fn shape, `Next::run`), 1074-1115 (`MiddlewareConfig::append`, global middleware run before the web group and the session; `trust_hosts`). Docs: `REG/laravel-rust-0.2.0/docs/middleware.md` lines 33-126.
  - `REG/laravel-rust-core-0.2.0/src/error.rs` lines 452-460 (`?` into `laravel::Error`), 698-716 (4xx messages reach the client, 5xx do not; `abort_with`).
  - `REG/laravel-rust-0.2.0/docs/packages.md` lines 264-285 and 620-650 (a package test registers host-app routes with `.with_routing(|routing, _| routing.web(|route| route.get("/x", async |..| ..)))`), and `REG/laravel-rust-0.2.0/src/testing/request.rs` lines 100-125 (the test client takes the `Host` from an **absolute** request URI such as `app.get("http://acme.app.test/whoami")`, otherwise from `APP_URL`).
  - `REG/laravel-rust-0.2.0/docs/testing.md` lines 59-175.
- Never invent a framework API. Cite `file:line` in the report for each one you used that is not listed here.

## Files in scope
- `crates/tenantkit/src/resolve/{mod.rs,host.rs,subdomain.rs,domain.rs,chain.rs}`, `src/identify.rs`, `src/middleware.rs` (new), `src/lib.rs` (declare them in `cfg_db!` only where they need the repository, which is `subdomain`, `domain`, `identify`, `middleware`; `host.rs` and `chain.rs` and the `Resolver` trait stay always compiled, R1), `src/error.rs` (only if a variant listed below is missing).
- `crates/tenantkit/Cargo.toml`: `[[test]] name = "identification" required-features = ["sqlite"]`.
- `crates/tenantkit/tests/identification.rs` (new); reuse `tests/common/db.rs` from M1-03 (extend it with a helper to seed tenants and domains through `SqlTenantRepository`; do not change its existing behaviour).
- Nothing else. No new dependencies.

## What to implement (exact signatures and semantics)

### Host handling (`resolve/host.rs`, always compiled, pure)
```rust
pub fn normalize_host(raw: &str) -> Option<DomainName>;
```
Trim ASCII whitespace; strip **one** trailing `:<digits>` port; strip **one** trailing dot; ASCII-lowercase; return `None` for empty, for anything starting with `[` (IPv6 literal), for a value containing `/`, `@`, `\`, whitespace or a NUL, and when `DomainName::parse` (M1-01) rejects the result. IPv4 literals are returned as-is only if `DomainName` accepts them; if it does not, `None` (a literal IP is never a tenant). It never panics, for any input.

`HostPolicy` (`resolve/mod.rs`):
```rust
pub struct HostPolicy { /* central: Vec<DomainName> */ }
impl HostPolicy {
    pub fn new(central: Vec<DomainName>) -> Self;
    pub fn central(&self) -> &[DomainName];
    pub fn is_central(&self, host: &DomainName) -> bool;                 // exact match
    pub fn is_subdomain_of_central(&self, host: &DomainName) -> bool;   // strictly below a central domain: host ends with ".<central>" and is longer
    pub fn tenant_label(&self, host: &DomainName) -> Option<&str>;       // the single leftmost label when host is exactly one label below a central domain
}
```
`tenant_label` returns `None` for the central domain itself, for two or more labels below it (`a.b.central`) and for hosts outside every central domain. Matching is on whole labels: `evilapp.test` is **not** under `app.test`, and `app.test.evil.com` is not either.

### Resolver trait and results (`resolve/mod.rs`)
```rust
pub struct Resolution { pub tenant: Tenant, pub source: &'static str }
pub trait Resolver: Send + Sync + 'static {
    fn name(&self) -> &'static str;
    fn trusted(&self) -> bool;     // host-derived resolvers return true; M2 header and token resolvers return false
    fn resolve<'a>(&'a self, request: &'a laravel::http::Request) -> BoxFuture<'a, Result<Option<Resolution>, TenancyError>>;
}
```
(`BoxFuture` is the crate's local alias from M1-01.)

`SubdomainResolver::new(repo: Arc<dyn TenantRepository>, hosts: Arc<HostPolicy>)`, name `"subdomain"`, trusted. Reads `request.host()`, normalises, takes `hosts.tenant_label`, parses it with `TenantId::parse`; an invalid label is `Ok(None)` (not an error: `Www-Foo` or `a_b` is simply not a tenant). Then `repo.find(&id)`.
`DomainResolver::new(repo, hosts)`, name `"domain"`, trusted. Accepts only hosts that are **neither central nor under a central domain**, then `repo.find_by_domain(&host)`.
Both expose `pub(crate) async fn resolve_host(&self, host: &str) -> Result<Option<Resolution>, TenancyError>` and implement `resolve` as `self.resolve_host(request.host())`, so unit tests do not need a `Request` (Q6). If `Request::host()` returns `Option` or a different type in 0.2.0, adapt and report.
A repository error is returned as `Err` (500), never swallowed into `Ok(None)` (that would turn an outage into a 404 and, worse, could look like "central" to a caller).

### Chain (`resolve/chain.rs`, always compiled)
```rust
#[derive(Clone, Copy, Debug, PartialEq, Eq)] pub enum ChainMode { Strict, FirstMatch }   // default Strict
pub struct ResolverChain { /* resolvers: Vec<Arc<dyn Resolver>>, mode */ }
impl ResolverChain {
    pub fn try_new(resolvers: Vec<Arc<dyn Resolver>>) -> Result<Self, TenancyError>;   // Err(Unsupported(..)) if any resolver is not trusted(); Err(Config(..)) when empty
    pub fn with_mode(self, mode: ChainMode) -> Self;
    pub async fn resolve(&self, request: &laravel::http::Request) -> Result<Option<Resolution>, TenancyError>;
}
```
`resolve`: run the resolvers in order. `FirstMatch` returns the first `Some`. `Strict` runs **all**; if two resolvers return **different tenant ids** return `Err(TenancyError::AmbiguousTenant)` (400, named in M1-01); equal ids are fine; all `None` is `Ok(None)`. Any resolver `Err` propagates immediately. For unit tests, give `ResolverChain` a `pub(crate) async fn resolve_with<F>(&self, call: F)`-style seam, or test it through fake `Resolver`s with a `Request` built by `laravel::http::Request::from_http(..)` (`request.rs:455`), whichever works; fakes ignore the request.

### Identification (`identify.rs`, cfg_db not required: it only uses the trait objects)
```rust
pub enum Identified { Central, Tenant(Arc<Tenant>) }
pub struct Identification { .. }
impl Identification {
    pub fn new(chain: ResolverChain, hosts: Arc<HostPolicy>) -> Self;
    pub async fn identify(&self, request: &laravel::http::Request) -> Result<Identified, TenancyError>;
}
```
`identify` (binding order):
1. `normalize_host(request.host())`; `None` -> `Err(TenantNotFound)` (fail closed: an unparsable host is never central).
2. `hosts.is_central(&host)` -> `Ok(Identified::Central)`. **Only an exact central host is central.**
3. `chain.resolve(request)`; `None` -> `Err(TenantNotFound)`; `Err` propagates.
4. Status gate (R5): `Ready` -> `Tenant(Arc)`; `Deleted` -> `Err(TenantNotFound)` (a deleted tenant is indistinguishable from an unknown one); `Pending | Provisioning | Failed | Suspended` -> `Err(TenantUnavailable { status })` (503). The gate lives **here**, not in `Tenancy::run`.
Use the exact error variants M1-01 defined (`TenantNotFound`, `TenantUnavailable`, `AmbiguousTenant`); if a name differs in the committed code, use the committed name and report it.

### Middleware (`middleware.rs`)
```rust
#[laravel::http::middleware]
pub async fn identify_tenant(tenancy: Inject<Tenancy>, identification: Inject<Identification>,
                             request: Request, next: Next) -> laravel::Result<Response>
```
Body: `match identification.identify(&request).await? { Identified::Central => Ok(next.run(request).await), Identified::Tenant(t) => Ok(tenancy.run(t, next.run(request)).await?) }`. `tenancy.run` returns `Result<T, TenancyError>`; check how `Next::run` is typed (`pipeline.rs:60-125`) and adapt (a `Response` is `Ok`, so `?` converts the `TenancyError`). The `#[middleware]` macro and `Inject` import paths are in `middleware.md:33-80`; if the macro wants a different signature, follow the docs and report. This step does **not** register the middleware globally (M1-06 appends it); the integration tests register it themselves.

Do not call `trust_hosts` and do not read `X-Forwarded-Host` yourself: `Request::host()` is the single source (plan R4, K8).

## Tests to write FIRST (RED, then implement)
Test modules use `#![allow(clippy::unwrap_used, clippy::expect_used)]`. Names are the contract.

Unit tests:
- `host.rs` (`normalize_host`): `lowercases_and_strips_port_and_trailing_dot`, `rejects_empty_and_whitespace_only`, `rejects_ipv6_literals`, `rejects_userinfo_paths_and_backslashes` (`a@b.test`, `a.test/x`, `a\.test`), `rejects_nul_and_control_characters`, `rejects_a_second_port_or_a_non_numeric_port` (`a.test:80:90`, `a.test:abc`), `keeps_internationalised_labels_out` (a Unicode host returns `None`; M1 supports ASCII hosts only, state it in the rustdoc), `never_panics_on_arbitrary_input` (a table of 40 hostile strings, no assertion except "returns without panic"), `idempotent_on_normalised_output`.
- `resolve/mod.rs` (`HostPolicy`): `exact_central_match_only`, `subdomain_requires_a_label_boundary` (`evilapp.test`, `xapp.test`, `app.test.evil.com` are not under `app.test`), `tenant_label_is_one_label_only` (`a.app.test` yes, `a.b.app.test` no, `app.test` no), `central_domain_is_not_its_own_subdomain`, `supports_several_central_domains`, `an_empty_policy_treats_nothing_as_central`.
- `chain.rs` (fake resolvers): `rejects_an_untrusted_resolver`, `rejects_an_empty_chain`, `first_match_stops_at_the_first_some`, `strict_returns_ambiguous_when_two_resolvers_disagree`, `strict_accepts_agreeing_resolvers`, `strict_with_all_none_is_none`, `a_resolver_error_propagates_even_after_a_match` (Strict), `resolvers_run_in_order`.
- `subdomain.rs` and `domain.rs` through `resolve_host` with an in-memory `TenantRepository` fake defined in the test module (implement the trait from M1-03 with a `Mutex<HashMap>`; every method not needed returns `Err(TenancyError::Config("unused".into()))`): `subdomain_resolves_a_known_tenant_label`, `subdomain_with_an_invalid_label_is_none_not_an_error` (`UPPER`, `a_b`, `-x`, `ab`, 41 chars), `subdomain_ignores_hosts_outside_the_central_domains`, `subdomain_unknown_tenant_is_none`, `a_repository_error_is_an_error_not_none`, `domain_resolves_a_registered_custom_domain`, `domain_never_accepts_a_central_or_central_subdomain_host`, `domain_unknown_host_is_none`, `domain_match_is_case_insensitive_through_normalisation`.
- `identify.rs` (fake chain + fake repository; build a minimal `Request` as the other tests do, or use an `identify_host(&str)` `pub(crate)` seam if `Request::host()` needs an app, Q6): `exact_central_host_is_central_without_running_the_chain` (a chain that panics if called), `unparsable_host_is_not_found_never_central`, `unknown_host_is_not_found`, `ready_tenant_is_returned`, `deleted_tenant_is_not_found`, `suspended_is_unavailable_with_its_status`, `pending_provisioning_and_failed_are_unavailable`, `ambiguous_chain_result_propagates_as_ambiguous`, `central_subdomain_without_a_tenant_is_not_found` (`nope.app.test`, never central).

Integration tests (`tests/identification.rs`; the M1-03 central SQLite harness plus a provider that registers `SqlTenantRepository`, `HostPolicy` (`app.test` central), `ResolverChain::try_new([Subdomain, Domain])`, `Identification`, a `Tenancy` with `ContextCarrier` only, and `app.middleware().append(identify_tenant)`; routes from `.with_routing`: `GET /whoami` returns `tenant:<id>` from `tenantkit::current()` or `central` when `is_central()`, and `GET /boom` panics inside a handler; requests use absolute URIs such as `app.get("http://acme.app.test/whoami")`):
- `central_host_serves_without_a_tenant`: `http://app.test/whoami` -> body `central`.
- `a_subdomain_serves_its_ready_tenant`: `http://acme.app.test/whoami` -> `tenant:acme`.
- `a_custom_domain_serves_its_tenant`: seed domain `shop.example.test` -> `tenant:acme`.
- `an_unknown_host_is_404_with_no_tenant_detail`: body has no tenant id, status 404.
- `an_unknown_subdomain_is_404`.
- `a_suspended_tenant_is_503_and_its_handler_never_runs` (a counter proves the handler was not entered).
- `a_deleted_tenant_is_404`.
- `a_pending_tenant_is_503`.
- `a_second_request_on_the_same_app_sees_no_leaked_tenant`: after `acme`, a central request reports `central` (SEC-05 shape at HTTP level).
- `a_panicking_handler_leaves_no_tenant_behind`: `acme/boom` -> 500, then `app.test/whoami` -> `central`, then `globex.app.test/whoami` -> `tenant:globex`.
- `forwarded_host_header_does_not_change_the_tenant`: request to `acme.app.test` with `X-Forwarded-Host: globex.app.test` still serves `acme` (no trusted proxies configured).
- `a_host_header_with_a_port_resolves_the_same_tenant`: `http://acme.app.test:8000/whoami`.
- `concurrent_requests_for_different_tenants_never_mix`: 4 tenants, 200 concurrent requests (a `JoinSet`), each handler awaits a short `tokio::time::sleep` before answering; every body equals the tenant of the request host. Zero mismatches. (The full SEC-04 test is M1-07; this is the package-level smoke.)
- `tenant_data_is_not_readable_from_the_error_body_for_5xx`: a 503/500 body contains no tenant id (only 4xx messages reach clients, `error.rs:698-700`; assert the observed behaviour and report it).

If a test in this list cannot be written because the test client cannot do it (for example `X-Forwarded-Host` handling), keep the test name, mark it `#[ignore = "<reason>"]` **only with the orchestrator's note in the report**, never silently drop it.

## Acceptance (run these yourself; paste the output summary)
```
source ~/.cargo/env
cd /home/pukar777/projects/laravel-tenancy
make check
make test
make test-features
cargo build -p tenantkit --no-default-features
cargo doc -p tenantkit --no-deps --all-features   # no warnings
cargo nextest run -p tenantkit --all-features identification --stress-count 20   # zero failures
```
All exit 0.

## Out of scope
Header, path, query and token resolvers, the identification gate for untrusted resolvers, `trust_hosts` handling or changes, wildcard certificates, `tenant_only` and `central_only` route middleware, redirecting unknown hosts, session or cookie scoping, registering the middleware globally (M1-06), provisioning (M1-04), commands, the testbed, `docs/` edits, git commits.

## Report
Files created and edited, commands and results, test counts and the stress result, every framework API used with `file:line` beyond those listed, how `Request::host()` treats `X-Forwarded-Host` (observed), the answer to Q6 (could the resolvers be tested without an app), whether the `#[middleware]` signature needed changes, any `#[ignore]`d test with the reason, any deviation from this brief or the plan.
