# M2-09: Custom domains: `domain_gate` and `trust_hosts`

Milestone: M2. Executor: **Sonnet high**. Reviewer: **Opus**. Security-critical: **yes**. This is host validation: a mistake opens host-header injection (M1 plan R4, orchestrator amendment).
Repo: `/home/pukar777/projects/laravel-tenancy`. **Do not commit.**
Depends on: M2-08 (committed). **This brief is a draft: the planner refines it before execution.** The planner re-verifies spike S6 against 0.3: the `TrustHosts` behaviour, how `trust_hosts` replaces the list, global middleware ordering and `prepend`, and the `/up` fast path. Each one gets a `file:line` in `REG/laravel-rust-http-0.3.0` and `REG/laravel-rust-0.3.0`.

## Goal
The ADR-0006 host gate:
1. `TenancyServiceProvider::register` installs `trust_hosts(["*"])` and **prepends** the global `domain_gate` middleware.
2. `domain_gate` accepts:
   - the central hosts;
   - one-label subdomains of a central domain whose label is a registered tenant domain;
   - `domains` table entries, looked up through the M2-08 cache.
   
   Hosts are compared case-insensitively after `normalize_host(request.host())`. Everything else is 400 `Bad request.`, the same as the framework's check.
3. **Boot checks (INV-3):**
   - the gate is the first global middleware;
   - `TrustHosts` is the wildcard;
   - no app-level `trust_hosts(list)` replaced ours.
   
   Each failure is a named `BootCheckError`.
4. **Domain commands:** `tenants:domain add <id> <domain>` and `tenants:domain remove <id> <domain>`. A domain is valid if `DomainName` parses it, it is not central, and it is not under a central domain. Each command emits its event and invalidates the cache.
5. The docs drop the M1 workaround (adding custom domains to `trust_hosts([...])` by hand).

## Files in scope
`src/domain_gate.rs` (new), `src/provider.rs`, `src/boot.rs`, `src/commands/domain.rs`, `src/repository/**` (domain writes), `tests/domain_gate.rs` (new), and the docs sections on custom domains in `crates/tenantkit/docs/`.

## Tests to write FIRST (names are the contract)
- **Host matching:**
  - `an_unknown_host_is_400_bad_request`.
  - `a_mixed_case_known_domain_is_accepted`.
  - `a_newly_added_domain_is_accepted_without_restart`.
  - `a_removed_domain_is_400_after_invalidation`.
- **Forwarded headers:**
  - `a_forged_x_forwarded_host_without_trusted_proxies_is_ignored`.
  - `with_trusted_proxies_the_forwarded_host_is_gated_too`.
- **Boot checks:**
  - `the_gate_runs_before_any_other_global_middleware`.
  - `boot_refuses_when_the_gate_is_not_first`.
  - `boot_refuses_when_an_app_trust_hosts_list_replaced_the_wildcard`.
- **Health check:** `up_fast_path_never_enters_a_tenant`.
- **Domain commands:**
  - `domain_add_rejects_central_and_central_subdomains`.
  - `domain_commands_emit_events_and_invalidate`.

## Acceptance
The same gates as M2-04, plus `-E 'binary(domain_gate)' --stress-count 20`.

## SEC
SEC-09 (host conformance list in ADR-0006 consequences), SEC-04, INV-3.

## Out of scope
TLS and certificates, wildcard DNS, commits.

## Added 2026-12-25 (from M2-08)
1. `TenantRepository::remove_domain` exists and is fenced; the command and the `DomainRemoved` event are this step's. It answers `Ok(false)` for a tenant that does not own the domain **and** for a `deleted` tenant: the command must tell the two apart for the operator.
2. The domain commands call `invalidate_lookups()` after a change and report a failure as `tenants:suspend` does (`commands/lifecycle.rs`, `drop_lookups`).
3. The gate decides per request whether a host is known. Decide whether it may use the lookup cache (`repository/cached.rs`, crate-private `Lookup`). It must not cost a second lookup per request, and a cache problem must never let an unknown host pass.
4. Files near the 800-line limit: `repository/sql.rs`, `error.rs`, `boot/tests.rs`, `registry/mod.rs`. Put new code in new modules.

## Planner refinement (2026-12-25)

Where this differs from the draft above, this section wins. Citations replace the draft's 0.3 ones. `HTTP` = `laravel-rust-http-0.5.0/src`, `FW` = `laravel-rust-0.5.0/src`, `CORE` = `laravel-rust-core-0.5.0/src`, all under `~/.cargo/registry/src/index.crates.io-*/`. Items marked **(orchestrator)** need a yes before execution.

### R1. Can it be installed safely in 0.5? Yes for the pair, no for a boot check
- Order: every provider's `register` (framework providers, then application providers as added, `FW/foundation/mod.rs:1048`, `1093`), then `with_routing`/`with_middleware` callbacks (`mod.rs:1102`; documented as able to undo providers, `mod.rs:624-650`), then `assemble` (`mod.rs:1214`), then `boot` on first use.
- **The stack cannot be read at boot.** `assemble` moves `MiddlewareConfig` out of the `Registrar`, turns `global` into the kernel's chain (`mod.rs:1234`, `1340-1358`) and binds neither in the container; `ServiceProvider::boot` gets only `&Container`. So the draft's three checks (gate first, `TrustHosts` is `*`, no list replaced it) **cannot be written**. Do not add a check that pretends to.
- What holds instead:
  1. **One statement installs both:** `app.middleware().trust_hosts(["*"]).prepend(domain_gate);` (`HTTP/http/middleware/pipeline.rs:1080`, `1115`).
  2. **The gate cannot be named outside the crate** (`pub(crate)` in a private module, never re-exported), so no app or provider can `remove::<_>` or `replace` it (both work by type, `pipeline.rs:658-690`, `1090-1104`), and route `without` only filters the `web`/`api` groups (`HTTP/routing/table.rs:743-744`). The only way to drop it is to assign `middleware.global` wholesale (`pub`, doc-hidden, `pipeline.rs:1020`), which drops the wildcard too unless the app writes its own `*`.
  3. **Runtime proof:** the gate marks the request; the provider's `Identification` refuses an unmarked one (`TenancyError::HostUnchecked`, 500). No gate means no tenant and no central scope.
- A later `trust_hosts(list)` replaces only the wildcard (`pipeline.rs:1080-1096`): the framework then refuses more, never less. An *earlier* provider's list is overwritten by our `*`, so only the gate applies; document that.
- **Before the gate:** the kernel only (`FW/foundation/kernel.rs:47-55`): proxy-header stripping (`kernel.rs:386`), slash trim, `/up`, request id, origin snapshot, span, error boundary, boot, and `global`'s body limits. Middleware prepended later (a later provider or `with_middleware`) also runs before it. That is the same exposure the framework's own `TrustHosts` has (second in the default stack, `HTTP/defaults.rs:15-22`), so the gate is no weaker. State it in the docs; it is not detectable.

### R2. Off by default; opt in with `TenancyServiceProvider::custom_domains()` **(orchestrator: differs from ADR-0006, "register installs")**
Why: turning the framework's host check off must be a reviewed line of code (not an env var that drifts), and apps without custom domains gain nothing and would have shared hosts, `www` and test hosts turn into 400. Propose ADR-0006 wording; do not edit the ADR.

| Situation | Behaviour |
|---|---|
| Upgrade, no call | Nothing changes: no wildcard, no gate, no mark required. |
| Call + M1 `trust_hosts([...])` workaround | The list replaces `*` and narrows: a custom domain not listed stays 400. Docs: delete the list. |
| Call + `TENANCY_INSTALL_MIDDLEWARE=false` | Gate and wildcard installed; identification is the app's. The provider's `Identification` still requires the mark. |
| Call, gated identification | Gate is global, `identify_tenant` stays on routes. |
| Call, no central domains | Only shared hosts and `domains` rows pass (with the middleware installed boot already fails, `CentralDomainsMissing`). |
| Subdomain-only app | Should not call it. The provider always has both host resolvers. |
| `local` / `testing` | The framework checks nothing (`hosts.rs:110`); **the gate checks in every environment**. `127.0.0.1` and `localhost` (the test client's `APP_URL` host) must be central or shared. |

The draft's "TrustHosts is wildcard" wording stays true: keep `*`, do **not** `remove::<TrustHosts>()`, which would turn an app's later list into a silent no-op.

### R3. Shared hosts: `TENANCY_SHARED_HOSTS`
- `TenancyConfig::shared_hosts: Vec<String>` (comma separated, default empty): exact hosts such as `api.example.com` that serve header or path tenants. Bare names, no port or wildcard. May be under a central domain; may not **be** one.
- `HostPolicy::with_shared(Vec<DomainName>)` and `is_shared`. A shared host is not central and **never resolves a tenant by host**: `tenant_label` returns `None` for it and `DomainResolver` skips it (in the resolvers, so it holds with and without the gate). A tenant whose id equals the label (`api`) loses its subdomain; a `domains` row for a shared host is ignored.
- There the chain runs as usual: header/path claim, authorizer, status gate; no claim is 404, never central.

### R4. Exactly what passes (new module `src/domain_gate.rs`), in this order
1. `host_is_ambiguous(request)` → 400 (repeated `Host`; `Host` against absolute-form authority or HTTP/2 `:authority`; several `X-Forwarded-Host`).
2. `request.host()` ends with `.` → 400. `TrustHosts` compares exactly (`hosts.rs:68-78`), so it refuses `app.test.` today; `normalize_host` would strip it.
3. `request_host(request)` is `None` → 400 (empty, missing, non-ASCII, userinfo, `_`, IPv6 literal, the framework's `localhost` fallback, `HTTP/http/request.rs:1169-1215`). IDN must be punycode. Ports are ignored, as `TrustHosts` does; case is folded.
4. The snapshot host differs (R5) → 400.
5. Central → pass. Shared → pass.
6. Under a central domain: **only a one-label subdomain whose tenant exists** (`SubdomainResolver::resolve_host`). Deeper names → 400, `domains` rows under central are not honoured.
7. Otherwise `DomainResolver::resolve_host` (the `domains` table). IPv4 literals pass only if central, shared or a row.
8. No tenant, or a `deleted` one → 400 `Bad request.` via `laravel::abort_with(400, ..)` (`hosts.rs:125-131`). Unknown and deleted answer identically. `ready`, `suspended`, `pending`, `provisioning`, `failed` pass; `identify_tenant` answers 200, 403/503, 503 as today. No new signal. The gate never enters a tenant.

Chosen over "any one-label subdomain" (draft and ADR read "subdomains from config"): an attacker's label then reaches no handler, central routes of gated apps included. Cost is nil (the answer is reused, R6). Effect: an unknown subdomain is 400 instead of 404; `www`/`api` must be listed. `APP_URL`'s host gets no special pass; log a `warn` at boot when it is neither central nor shared (queued-mail links would be 400). Log refusals with the normalised host or nothing, never the raw header.

### R5. Forwarded headers: one host
- The kernel strips `forwarded`/`x-forwarded-*` from untrusted peers before anything (`HTTP/http/middleware/proxies.rs:95-105`, `kernel.rs:386`), then snapshots the origin (`kernel.rs:412`, `470`). `TrustHosts` (`hosts.rs:87-88`) and URL generation (`HTTP/routing/url.rs:63,84`, signed URLs, redirects) use that **snapshot** (`RequestState::origin`, `CORE/context/mod.rs:308`, immutable). `Request::host()` and domain-route dispatch re-read **live** headers (`request.rs:554`, `HTTP/routing/dispatch.rs:83-85`).
- So the gate checks both: `normalize_host(request.host())` and the authority of `laravel::url::to("")` (public, `FW/url.rs:29`; snapshot inside a request) must be equal and admitted.
- The mark stores that host. `Identification::identify` compares it with `request_host` and refuses a difference (`HostUnchecked`), so a later rewrite of `Host` cannot move the tenant.

### R6. One lookup, the cache, failures
- Private `#[derive(Clone)] struct Admitted { host: DomainName, tenant: Option<Arc<Tenant>>, at: Instant }`, stored with `request.extensions_mut()` and read with `request.extension()` (`request.rs:845-852`). No client or app can construct it.
- The gate owns a `SubdomainResolver`, a `DomainResolver` and the **same `Arc<dyn Lookup>`** as identification (bind it once; cached when the cache is on), and runs the lookup inside `tenancy.central`. The host resolvers reuse `Admitted.tenant` only when the host matches and `at` is under **1 s** old; otherwise they ask again. Reason: `SpoofMethods`, CSRF or auth may read a slow body between the two, and a status read before a suspend must not serve a request long after it. Normal requests do one lookup.
- A repository error → return it (`TenancyError::Database`, 500). Never pass, never cache. Central and shared hosts need no lookup. A cache error falls back to the repository (D11); a removal closes the fence first (`repository/fence.rs`, `removes = true`). A lost invalidation keeps a removed domain admitted for at most the TTL, as D11 already states.
- Flood: with the cache off, each well-formed unknown host is one indexed query (today the framework refuses a foreign host without one). The negative cache (1000 per window) does not bound random hosts. No in-process limiter or negative map (it would delay a new domain); document rate limiting at the edge and that the central pool is the bound.

### R7. What runs without the gate (none enters a tenant)
- `GET`/`HEAD` `/up` or the health path: never reaches global middleware, fast path or not (`kernel.rs:397-403`, `546-547`).
- The debug-only reload stream (`kernel.rs:548-549`).
- `reverb:start`: its own router with only `with_reverb` middleware (`FW/reverb.rs:47-60`); no tenant, no host check, as before.
- Public files, package assets, storage URLs, 404, 405, `OPTIONS` and CORS preflight are inside the router that global middleware wraps (`HTTP/routing/table.rs:777-812`, `dispatch.rs:125-160`, `mod.rs:1347-1350`): **gated**. Queue, schedule and console have no host.

### R8. Domain commands and API
- `tenantkit::Domains` (`src/domains.rs`, a singleton like `Lifecycle`): `add(&TenantId, &DomainName)`, `remove(&TenantId, &DomainName)`. Command `tenants:domain <add|remove> <id> <domain>` (action as a clap `ValueEnum`) in `commands/domain.rs`.
- `add` rejects (`InvalidDomain`, fixed reason): central, anything under central, shared, IPv4 literals, `APP_URL`'s host. `remove` validates nothing beyond parsing, so any stored row can go.
- Statuses: any but `deleted`. New `TenancyError::DomainsFrozen` (409, "the tenant is deleted; its domains stay reserved") and `DomainNotOwned` (404). Unknown id stays `TenantNotFound`. `remove_domain` → `false`: read the tenant again to choose between them.
- `SqlTenantRepository::add_domain` must refuse a `deleted` tenant in the insert itself (`INSERT .. SELECT .. FROM tenants WHERE id = .. AND status <> 'deleted'`): a tombstone would hold the domain for ever. Move `do_add_domain` into `repository/sql/domains.rs`. A concurrent delete can still race; it only burns a name, never serves it.
- Removing the last domain is allowed; the command says the tenant has none left. Removing a row under a central domain does not stop subdomain access (that comes from the id); say so in its output.
- Events: `DomainAdded`/`DomainRemoved` with `emit` (after commit), only when the write happened; fix both doc comments in `events.rs`.
- Both commands then call `invalidate_lookups()` and report as `tenants:suspend` does (move `drop_lookups` to `commands/mod.rs`, with a text that says "the change was saved"). A rerun that finds the domain already there, or already gone, drops the lookups again and exits 1.
- `tenants:create --domain` is unchanged (the quickstart passes a subdomain of the central domain, which the resolvers ignore as a row).
- **Ownership is not verified.** Docs must say: verify control (for example a DNS TXT record) before `add`, or a tenant can claim a domain that points at you but belongs to someone else; remove DNS records when you remove a domain, or another tenant can claim the dangling name; a deleted tenant's domains stay reserved; an app that offers self-service passes the authenticated tenant's own id, never one from input.

### R9. Boot errors (always checked, new module `boot/hosts.rs`)
| Name | Condition | Text |
|---|---|---|
| `BootCheckError::SharedHostInvalid { position }` | a `TENANCY_SHARED_HOSTS` entry does not parse | `TENANCY_SHARED_HOSTS entry {position} is not a valid domain name; use bare host names without port, scheme or wildcard` |
| `BootCheckError::SharedHostIsCentral { position }` | an entry equals a central domain | `TENANCY_SHARED_HOSTS entry {position} is also in TENANCY_CENTRAL_DOMAINS; a host is central or shared, not both` |
| `MiddlewareServiceUnavailable { service: "host gate" }` | with `custom_domains()`, the gate's service cannot be built (also with the middleware off) | existing; reword "the identification middleware needs" so it covers the gate |

Runtime, not boot: `TenancyError::HostUnchecked` (500) `the request did not pass tenantkit's host gate, or its host changed afterwards; check what changes the global middleware`.

### R10. Tests (write first; `tests/domain_gate.rs` with submodules under `tests/domain_gate/`)
`P` = `APP_ENV=production`. Apps call `custom_domains()` unless said. **(orchestrator)** Two contract names keep the name but change meaning, because R1 makes a boot refusal impossible.

| Test | Proves, and how |
|---|---|
| `an_unknown_host_is_400_bad_request` | P and testing: foreign host and unknown subdomain give 400 and `Bad request.`; a provider-appended recorder never ran |
| `a_mixed_case_known_domain_is_accepted` | `SHOP.Example.TEST:8443` is the tenant |
| `a_newly_added_domain_is_accepted_without_restart` | cache on: 400, `Domains::add`, 200 |
| `a_removed_domain_is_400_after_invalidation` | cache on, warmed: 200, remove, 400 |
| `a_forged_x_forwarded_host_without_trusted_proxies_is_ignored` | forged known host on unknown `Host` is 400; forged unknown on known is served; `url::to` shows the real host |
| `with_trusted_proxies_the_forwarded_host_is_gated_too` | `trust_proxies(["127.0.0.1"])`: unknown forwarded is 400, known served, a list is 400 |
| `the_gate_runs_before_any_other_global_middleware` | recorders appended and prepended by an earlier provider, and appended in `with_middleware`, see no unknown host |
| `boot_refuses_when_the_gate_is_not_first` | **meaning: refused at the first request.** `with_middleware` rebuilds `global` with `identify_tenant` and no gate: 500, no tenant, no central scope |
| `boot_refuses_when_an_app_trust_hosts_list_replaced_the_wildcard` | **meaning: a list only narrows.** P: boots; a known custom domain outside the list is 400; a listed unknown host is 400 |
| `up_fast_path_never_enters_a_tenant` | `/up` 200 on tenant, suspended and unknown hosts, no recorder or scope |
| `domain_add_rejects_central_and_central_subdomains` | also shared, IPv4, `APP_URL` host; no row written |
| `domain_commands_emit_events_and_invalidate` | listeners see one event each, after commit; cached answer changes at once |
| `without_custom_domains_the_framework_host_check_is_unchanged` | P: a registered custom domain is 400, unknown subdomain 404, `HostUnchecked` never occurs |
| `only_vouched_hosts_pass` | table of R4: each class with its status, incl. deeper label, `www`, IPv4, IPv6, trailing dot, userinfo, empty, missing, repeated `Host`, disagreeing authority |
| `unknown_and_deleted_tenant_hosts_answer_the_same` | status and body, subdomain and custom domain |
| `unready_tenant_hosts_keep_403_and_503` | suspended 403, pending and failed 503 |
| `a_shared_host_serves_claims_and_never_resolves_by_host` | header and path tenant served when authorized; no claim 404; a row and a matching tenant id for the host do nothing |
| `boot_refuses_an_invalid_or_central_shared_host` | both R9 errors, gate on and off (`boot/tests.rs` or submodule) |
| `one_request_looks_the_host_up_once` | counting repository: one `find`/`find_by_domain` |
| `an_old_gate_answer_is_looked_up_again` | unit: `Admitted` older than 1 s is not reused |
| `a_host_rewritten_around_the_gate_is_refused` | rewrite before the gate: 400; after it, before `identify_tenant`: 500 |
| `a_failing_lookup_never_passes_a_host` | broken repository: tenant host 500, central 200 |
| `a_broken_lookup_cache_never_passes_an_unknown_host` | cache down: unknown 400, known 200 |
| `the_gate_covers_unmatched_routes_files_and_options` | unknown host: 404 path, 405, preflight, public file all 400 |
| `domain_commands_tell_deleted_from_not_owned` | both errors and unknown id; other statuses can change; last-domain message |
| `a_domain_command_reports_a_failed_invalidation` | cache write fails: exit 1, text; rerun drops |
| `add_domain_refuses_a_deleted_tenant` | `tests/repository.rs`, direct repository call |

Acceptance: as M2-04, plus `-E 'binary(domain_gate)' --stress-count 20`.
Mutants that must die: `append` for `prepend`; wildcard without gate; gate installed without opt-in; any subdomain or any depth passes; lookup error treated as 400 or pass; `deleted` passes; snapshot or live host unchecked; mark not required, or reused for another host; trailing dot accepted; shared host resolved by host; removal not fenced or event not sent; `add` validation dropped.

### R11. Files, config, docs, breaking
- New: `src/domain_gate.rs`, `src/domains.rs`, `src/commands/domain.rs`, `src/boot/hosts.rs`, `src/provider/hosts.rs` (move `host_policy` and `register_identification` there; `provider.rs` is 665 lines).
- Change: `provider.rs`, `provider/lookup.rs`, `config.rs`, `boot.rs`, `identify.rs`, `resolve/{mod,subdomain,domain}.rs`, `repository/sql/domains.rs`, `repository/mod.rs` (docs), `events.rs`, `commands/{mod,lifecycle}.rs`, `error.rs` (715 lines: move its tests out if it passes 780), `lib.rs`. `repository/sql.rs` (729) and `registry/mod.rs` must not grow. Functions under 50 lines.
- Config: `TENANCY_SHARED_HOSTS`. No env var for the opt-in.
- Docs: `limits-and-operations.md` "Trusted hosts" (rewrite: opt-in, what passes, R1 exposure, do not prepend before the gate, ownership, floods), "Behind a proxy", "Middleware order", checklist item on `trust_hosts`; `configuration.md` (variable, boot errors); `quickstart.md` §6; `documentation.md`/README index if headings move; provider rustdoc ("0.1 has no per-domain gate"); SKILL.md (troubleshooting 400 row, "never `trust_hosts([\"*\"])` yourself" kept, `custom_domains()`, shared hosts, `tenants:domain`).
- CHANGELOG: Added `custom_domains()`, `tenants:domain`, `Domains`, shared hosts, `DomainRemoved` dispatched. **Breaking:** `TenancyConfig` has a new field; new `TenancyError` and `BootCheckError` variants; `add_domain` refuses a `deleted` tenant. With `custom_domains()` only: unknown subdomains 400 not 404, unlisted `www`/IP hosts 400, checks also in `local`/`testing`. Without it, request behaviour is unchanged.

### R12. Known limits
- Middleware prepended after the provider runs before the gate, undetectably (same as before `TrustHosts`).
- The gate's 400 lacks `SecurityHeaders` (it runs first); error views render it with the refused host, as for the framework's own 400.
- Ports are not checked, so a generated link can carry the client's port (framework behaviour).
- No rate limit; no ownership proof; a status read may be up to 1 s old by identification time.
- `tenants:create` accepts a shared host as `--domain`; the row never serves.

### Open questions for the owner (the default above applies until answered)
1. Opt-in instead of ADR-0006's always-on? Default: **opt-in**, framework check stays.
2. Boot cannot prove the stack; accept the runtime refusal and the two changed test meanings, or ask upstream for a boot-visible middleware list first? Default: **runtime refusal**; also the M2 plan's goal 3 ("a boot check proves the gate is first") needs rewording.
3. Admit unknown one-label subdomains (404 as today)? Default: **no**, 400.
4. Should `add` require a verification step or an app hook? Default: **no hook**, documented duty of the operator.

## Orchestrator decisions (2026-12-25)

The refinement is accepted with these changes. Where they differ from it, **this section wins**.
1. **Opt-in through `custom_domains()`** is built as the refinement says. It differs from ADR-0006, so the owner is asked; nothing is committed before the answer. Keep the installation in one function, so that "always on" would be one call.
2. **The runtime refusal replaces the three boot checks**, because 0.5 cannot show a provider the middleware stack. The two tests get names that say what they prove:
   - `boot_refuses_when_the_gate_is_not_first` becomes `a_request_that_skipped_the_gate_is_refused`;
   - `boot_refuses_when_an_app_trust_hosts_list_replaced_the_wildcard` becomes `an_app_trust_hosts_list_only_narrows_the_gate`.
3. **Unknown one-label subdomains are 400** with the gate on, as R4 says.
4. **No ownership hook.** `Domains::add` is public, so an app can verify before it calls it. The docs state the duty prominently, next to the command.
5. **`trust_hosts` on a stack without `TrustHosts`:** check what `replace` does when an earlier provider removed it (`pipeline.rs`, `replace`), and keep the pair fail-closed in that case too. Report the answer with `file:line`.
6. **`tenants:create --domain` refuses a shared host**, with the same reason text as `Domains::add`: such a row would never serve. Its other rules stay.
7. The two sources of the host (snapshot and live headers) are compared after normalisation, so a request that is served today for a known host is not refused for its letter case or port.

**Owner's answer (2026-12-25):** asked to choose between opt-in (recommended) and always on, the owner answered "best solution". Decision 1 is therefore settled: **opt-in through `custom_domains()`**. This removes the hold on the commit; the review still has to pass.

Proposed wording for ADR-0006 (not applied; the ADR is edited only when the owner approves the text):
- "`TenancyServiceProvider::custom_domains()` installs `trust_hosts(["*"])` and prepends the global `domain_gate` middleware, in one step. Without the call the framework's own host check stays."
- "A boot check cannot see the middleware stack in 0.5. Instead the gate marks each request, and identification refuses a request without the mark."
- "The gate accepts central hosts, shared hosts, one-label subdomains whose tenant exists, and `domains` rows."
