# Security Conformance Scenarios (spec v0)

Language-neutral ([ADR-0008](../adr/0008-portable-spec-for-laravel-go.md)). Each scenario has a stable id. Every implementation (Rust now, Go later) must have tests named after these ids. The testbed runs them across all matrix cells.

**Shared fixtures:**
- Tenants `A` (acme) and `B` (globex) are ready. Tenant `S` (umbrella) is suspended.
- Each tenant owns records whose content embeds its tenant id, so a leak is visible in the data alone.
- User `uA` is a member of A only.

**Term:** "Isolation tier" is **DB** (enforced by the database: separate DB, schema, or RLS) or **APP** (enforced by application code only).

---

### SEC-01: Cross-tenant read is impossible
- **Given** a request scoped to A.
- **When** it reads B's record by id, by listing, by search, or through a relationship, using the ORM, the query builder, or raw SQL.
- **Then** no B data is returned. A by-id lookup behaves as "not found" (404), not "forbidden".
- **Tier note:** on APP-tier cells, raw SQL is out of guarantee. The test must instead prove that the dev/test SQL guard flags it.

### SEC-02: Cross-tenant update is impossible
- **Given** a request scoped to A.
- **When** it updates B's record by id, in bulk, or with an upsert.
- **Then** zero B rows change, and A's response does not reveal that B's record exists.

### SEC-03: Cross-tenant delete is impossible
- **Given** and **When** as in SEC-02, but deleting.
- **Then** zero B rows are deleted.

### SEC-04: Concurrent requests never share context
- **Given** N ≥ 50 tenants.
- **When** M ≥ 1,000 requests are interleaved concurrently across them. The requests include slow handlers, nested `run` calls, spawned tasks, and DB, cache and queue work.
- **Then** every response's served-tenant marker equals the tenant it was requested for. **Zero mismatches.**

### SEC-05: Failure paths leave no tenant context behind
- **Given** a worker that has just served A.
- **When** the request for A ends by panic, early error return, timeout, or client disconnect, and the same worker then serves a request with no tenant, and then a request for B.
- **Then** the no-tenant request sees no tenant (fail-closed), and the B request sees only B.

### SEC-06: Queue jobs never inherit another job's tenant
- **Given** interleaved jobs dispatched by A and B on one queue and one worker.
- **When** they are processed in any order, including after a failed job.
- **Then** each job runs only as its dispatcher's tenant.
- A job whose tenant is missing, suspended or deleted at run time **fails without running its handler**.
- A job dispatched from central code runs as central and cannot touch tenant data.

### SEC-07: Cache keys never collide
- **Given** A and B.
- **When** both write the same logical key.
- **Then** each reads back only its own value.
- Flushing A's cache never removes B's entries.
- Using the tenant cache with no tenant in scope is an error.
- Explicit global (central) cache entries remain shared by design.

### SEC-08: Storage paths cannot escape the tenant root
- **Given** A's tenant disk.
- **When** paths include `..`, absolute paths, encoded traversal (`%2e%2e`), backslashes, NUL bytes, or symlinks pointing outside the root.
- **Then** the operation is rejected, and nothing outside A's root is read or written.
- A cannot list, read or write under B's root.

### SEC-09: Untrusted identifiers cannot authorize access
- **Given** header- or path-based identification.
- **When** an unauthenticated client, or `uA`, sends `X-Tenant: B` (or `/B/...`).
- **Then** the request is rejected (401 or 403) and no tenant scope for B is entered.
- With `uA` sending `X-Tenant: A`, the request succeeds.
- The system refuses to boot in production if an untrusted resolver has no authorizer configured.

### SEC-10: Suspended tenants cannot access protected resources
- **Given** tenant S.
- **When** S is reached over HTTP, by a queued job, by a scheduled task, or by a tenant command.
- **Then** HTTP returns the configured status (403 or 503), and jobs, tasks and commands are refused without running.
- Central admin can still view S explicitly.

### SEC-11: No wrong database connection after a tenant switch
- **Given** the DB or schema strategy with a bounded connection registry.
- **When** tenants are switched rapidly, connections are evicted and re-created, a tenant's DB is dropped and re-provisioned, or its credentials are rotated.
- **Then** every query runs on that tenant's current connection target, and no pool is ever reused for a different tenant.

### SEC-12: Cross-tenant operations require explicit authorization
- **Given** central admin code.
- **When** it reads or modifies several tenants' data.
- **Then** this is only possible through the explicit cross-tenant API, and only with the required capability.
- Each such operation writes an audit record (actor, tenants, action, time).
- Without the capability, the operation fails, and nothing is partially applied.

---

## Fail-closed invariants (apply to every scenario)
- **INV-1:** no code path falls back from "tenant unknown" to "central" implicitly.
- **INV-2:** tenant-only APIs return a `NoTenant` error when no tenant is in scope.
- **INV-3:** an unsafe configuration stops boot with a named error.
