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
