# ADR-0006: Pluggable resolver chain with an authorizer gate on untrusted sources

Status: **Accepted** (revised after the M0 spikes; see [spike-results S6](../research/spike-results.md)). Date: 2026-12-08. Amended 2026-12-26 (host gate).

## Context
PROJECT.md §5 asks for domain, subdomain, custom domain, header and path identification, with priority order, conflict detection, and no trust in client-supplied ids.

Laravel Rust's `TrustHosts` list is **fixed at boot** and returns 400 for unlisted hosts in production (S6). A `*` entry turns the check off, and a provider can install that from `register`.

## Decision
- `trait Resolver { async fn resolve(&self, req: &Request) -> Result<Option<Resolution>, TenancyError>; fn trusted(&self) -> bool; }`
- Built-in resolvers: `Subdomain`, `Domain` (custom domains from the `domains` table), `Path` (`/{tenant}/...`), and `Header` (`X-Tenant`). Header and Path are **untrusted**.
- **Chain:** resolvers run in their configured order. If more than one resolves and they disagree, the request gets 400 (conflict detection). A "first match wins" mode is available.
- **Untrusted sources need an `Authorizer`** (for example, "the user is a member of this tenant"). Boot refuses to start in production if one is missing.
- **Status gate:**
  - Suspended or pending tenants get 403 or 503.
  - Unknown or deleted tenants get 404.
  - None of these ever falls back to central.
- **Host gate (custom domains).** Amended 2026-12-26 to match what M2-09 built (see below):
  - `TenancyServiceProvider::custom_domains()` installs `trust_hosts(["*"])` and **prepends** the global `domain_gate` middleware, in one step. Without the call the framework's own host check stays.
  - The gate accepts central hosts, shared hosts (`TENANCY_SHARED_HOSTS`), one-label subdomains of a central domain whose tenant exists, and `domains` rows. A deleted tenant's hosts are refused. Hosts are compared case-insensitively using `request.host()`, which applies the trusted-proxy headers.
  - Unknown hosts get 400 `Bad request.`, the same as the framework's check, in every environment. If the lookup fails, the request is a 500, never a pass.
  - A boot check cannot see the middleware stack in 0.5. Instead the gate marks each request, and identification refuses a request without the mark, or whose host changed after it, with a 500 (`HostUnchecked`). A route that does not identify a tenant is not covered by this.
  - Apps should not add their own `trust_hosts(list)`: it still applies and narrows the gate.
  - The kernel's `/up` fast path skips middleware. That is fine for health checks, but tenant routes must never use it.
- **Central domains:** requests to central hosts never resolve a tenant. `central_only`/`tenant_only` route middleware enforces the split.
- **Lookup cache:** a TTL cache in the **central** cache store, invalidated whenever a tenant or domain changes.

## Consequences
- Host validation becomes our responsibility. The conformance suite covers it: unknown, mixed-case, forged forwarded headers, and newly added domains.

## Amendment 2026-12-26: the host gate is opt-in and proves itself per request
The first version of this decision installed the gate from `register` for every application, and had a boot check verify its place in the global stack. It was never built that way.

- **Opt-in:** turning the framework's host check off should be a line of code that a reviewer sees. Applications without custom domains gain nothing from the gate.
- **A mark, not a boot check:** laravel-rust 0.5 gives a provider no way to read the middleware stack. A mark on the request fails closed when the gate is missing.
