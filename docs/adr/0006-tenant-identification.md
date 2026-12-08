# ADR-0006: Pluggable resolver chain with an authorizer gate on untrusted sources

Status: **Accepted** (revised after the M0 spikes; see [spike-results S6](../research/spike-results.md)). Date: 2026-12-08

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
- **Host gate (custom domains):**
  - `TenancyServiceProvider::register` installs `trust_hosts(["*"])` and **prepends** a global `domain_gate` middleware.
  - The gate accepts the central hosts and subdomains from config, plus `domains` table entries (looked up through the lookup cache), compared case-insensitively using `request.host()`, which applies the trusted-proxy headers.
  - Unknown hosts get 400 `Bad request.`, the same as the framework's check.
  - A boot check verifies the gate is first in the global stack and that `TrustHosts` is the wildcard. Apps must not add their own `trust_hosts(list)`, because that replaces ours.
  - The kernel's `/up` fast path skips middleware. That is fine for health checks, but tenant routes must never use it.
- **Central domains:** requests to central hosts never resolve a tenant. `central_only`/`tenant_only` route middleware enforces the split.
- **Lookup cache:** a TTL cache in the **central** cache store, invalidated whenever a tenant or domain changes.

## Consequences
- Host validation becomes our responsibility. The conformance suite covers it: unknown, mixed-case, forged forwarded headers, and newly added domains.
