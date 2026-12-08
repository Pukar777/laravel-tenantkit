# Laravel Rust Multi-Tenancy

> An extensible, production-oriented multi-tenancy package for Laravel Rust applications.

## 1. Project Overview

### Objective

Build a reusable, open-source multi-tenancy package for the Laravel Rust ecosystem.

The package should provide a consistent and developer-friendly API for building multi-tenant SaaS applications using Laravel Rust.

The architecture should eventually be portable to Laravel Go, without coupling the Rust implementation to Go-specific or PHP-specific assumptions.

### Primary Goals

- Support multiple tenant isolation strategies.
- Automatically identify tenants from incoming requests.
- Safely manage tenant context across asynchronous operations.
- Provide tenant-aware database connections and queries.
- Support tenant-aware queues, cache, storage and sessions.
- Prevent cross-tenant data leakage.
- Provide simple APIs and sensible defaults.
- Be thoroughly tested and suitable for production use.

### Non-Goals

- Reimplementing an entire ORM.
- Replacing Laravel Rust's authentication system.
- Building a SaaS billing platform.
- Introducing unnecessary dependencies.
- Supporting every infrastructure provider in the initial release.

---

## 2. Development Philosophy

Follow these principles throughout development.

1. **Security first:** Tenant isolation must be enforced at the architecture level.
2. **Explicit context:** Never depend on unsafe global mutable tenant state.
3. **Concurrency safety:** Concurrent requests must never share or overwrite tenant context.
4. **Framework integration:** Prefer native Laravel Rust APIs over custom abstractions.
5. **Database agnostic:** Keep database-specific implementations behind well-defined interfaces.
6. **Modularity:** Each subsystem should be independently testable.
7. **Developer experience:** Common operations should require minimal configuration.
8. **Production readiness:** Every feature must include error handling, tests and documentation.
9. **No premature abstraction:** Implement actual requirements before introducing complex abstractions.
10. **Backward compatibility:** Public APIs should be versioned and changes documented.

---

## 3. Technology Stack

| Component | Technology |
|---|---|
| Language | Rust |
| Framework | Laravel Rust |
| Async runtime | Tokio |
| Database | MySQL / PostgreSQL |
| Serialization | Serde |
| Async database access | Framework-native ORM or supported database drivers |
| Cache | Framework cache integration |
| Redis | Redis-compatible backend |
| Testing | Rust unit and integration tests |
| Package distribution | crates.io |
| Documentation | Markdown + Rust documentation |

### Important

Before implementation:

- Inspect the installed Laravel Rust version.
- Read its official documentation.
- Inspect its public APIs and extension points.
- Verify available ORM, database, cache and queue integrations.
- Verify crate compatibility and maintenance status.
- Do not assume Laravel PHP APIs exist in Laravel Rust.
- Do not invent framework APIs or dependencies.

Use the framework's native abstractions wherever possible.

> Phase 0 findings (2026-12-08): the target is `laravel-rust` 0.2.x (Axum + Tokio + SQLx, MIT). See [docs/research/phase-0-research.md](docs/research/phase-0-research.md) and the proposed ADRs in [docs/adr/](docs/adr/README.md).

---

## 4. Multi-Tenancy Strategies

The package should support three isolation strategies.

### 4.1 Database Per Tenant

Each tenant receives an independent database.

Example:

- tenant_acme
- tenant_globex
- tenant_umbrella

Requirements:

- Dynamic database connection management.
- Tenant-specific database credentials.
- Connection pooling where supported.
- Database provisioning.
- Database deletion and cleanup.
- Tenant-specific migrations.
- Connection lifecycle management.
- Safe connection reuse.

### 4.2 Shared Database

All tenants share the same database and tables.

Each tenant-owned record contains a `tenant_id`.

Requirements:

- Automatic tenant query scoping where supported.
- Automatic tenant ID assignment on creation.
- Prevent querying records belonging to another tenant.
- Prevent modifying or deleting another tenant's records.
- Support explicit cross-tenant administrative operations.
- Ensure tenant context cannot be bypassed accidentally.

Security must not rely exclusively on developers remembering to add `WHERE tenant_id = ?`.

Investigate ORM-level global scopes, query middleware and database-level enforcement options.

### 4.3 Schema Per Tenant

Each tenant receives an independent schema within a shared database server.

Prioritize PostgreSQL initially if the framework and database driver support this reliably.

Requirements:

- Schema provisioning.
- Schema selection.
- Tenant-specific migrations.
- Schema isolation.
- Safe connection management.

This strategy may be delivered after the first stable release.

---

## 5. Tenant Identification

Provide a pluggable tenant resolution system.

Supported identification methods:

### Domain / Subdomain

Examples:

- acme.example.com
- globex.example.com

### Custom Domain

Examples:

- app.acme.com
- portal.globex.com

### Request Header

Example:

`X-Tenant-ID: tenant_123`

Header-based resolution must be configurable and must not trust arbitrary client-supplied tenant identifiers without authorization.

### URL Path

Examples:

- example.com/tenant/acme/dashboard
- example.com/tenant/globex/dashboard

### Resolver Architecture

Create a common resolver interface.

Each identification method should be independently configurable and replaceable.

Support resolver priority and conflict detection.

---

## 6. Tenant Context

Tenant context is one of the most critical parts of this package.

Requirements:

- Set the current tenant.
- Retrieve the current tenant.
- Determine whether a tenant is initialized.
- Clear tenant context.
- Execute operations within a specific tenant context.
- Restore previous context when nested operations complete.
- Propagate context to supported asynchronous tasks.
- Prevent context leakage between concurrent requests.

### Critical Security Requirement

Never use a single mutable global variable, static tenant instance or process-wide current tenant.

The implementation must be safe with Tokio concurrency and asynchronous execution.

Use request-scoped or task-scoped context with explicit propagation where necessary.

Every request must clean up its tenant context, including exceptional and early-return paths.

---

## 7. Tenant Lifecycle

Provide a tenant management API.

Expected operations:

- Create tenant.
- Retrieve tenant.
- Update tenant.
- Suspend tenant.
- Activate tenant.
- Delete tenant.
- Provision tenant database.
- Run tenant migrations.
- Remove tenant resources.

Tenant lifecycle operations should support failure handling and retry-safe execution.

Destructive operations must require explicit authorization and safeguards.

---

## 8. Tenant-Aware Infrastructure

### Database

- Tenant-specific database connections.
- Shared database isolation.
- Connection lifecycle management.
- Migration support.

### Cache

- Tenant-specific cache namespaces.
- Prevent cache collisions between tenants.
- Support explicit global cache entries.

### Redis

- Tenant-specific key prefixes.
- Tenant-aware locks.
- Tenant-aware distributed cache.

### Storage

- Tenant-specific storage directories or buckets.
- Tenant-aware file operations.
- Isolation between tenants.

Example:

`storage/tenants/{tenant_id}/`

### Queues

- Capture tenant context when dispatching jobs.
- Restore tenant context when executing jobs.
- Clear context after job completion.
- Handle missing, suspended or deleted tenants.
- Prevent context leakage between consecutive jobs.

### Sessions

- Configurable tenant-aware session isolation.
- Prevent session collisions across tenant domains.

---

## 9. Proposed Public API

The final API must follow Laravel Rust conventions. The following is illustrative, not an assumption about existing framework APIs.

> Revised 2026-12-08 ([ADR-0002](docs/adr/0002-tenant-context-via-laravel-context.md)): the tenant is set only by **scoped** calls. There is no `initialize()`/`clear()` pair, because a forgotten `clear()` would be a cross-tenant leak.

```rust
// Execute within a tenant. The previous context is restored on exit, panic or cancellation.
tenancy::run(tenant, async {
    let tenant = tenancy::current()?;      // Err(NoTenant) outside a scope: never a default
    // Tenant-scoped operations.
}).await?;

// Explicit, audited central (landlord) work.
tenancy::central(async { /* ... */ }).await?;

// Spawn work that keeps the tenant (raw tokio::spawn does not).
tenancy::spawn(async { /* ... */ });
```

The package should expose simple, discoverable APIs while keeping internal infrastructure modular.

Avoid forcing application developers to interact directly with internal connection managers or context storage.

---

## 10. Proposed Architecture

Organize the project around independent subsystems.

```text
src/
├── lib.rs
├── config.rs
├── error.rs
│
├── tenant/
│   ├── mod.rs
│   ├── model.rs
│   ├── repository.rs
│   └── lifecycle.rs
│
├── context/
│   ├── mod.rs
│   ├── manager.rs
│   └── scope.rs
│
├── resolver/
│   ├── mod.rs
│   ├── domain.rs
│   ├── header.rs
│   ├── path.rs
│   └── custom_domain.rs
│
├── database/
│   ├── mod.rs
│   ├── manager.rs
│   ├── connection.rs
│   ├── provisioning.rs
│   └── migrations.rs
│
├── strategies/
│   ├── mod.rs
│   ├── database_per_tenant.rs
│   ├── shared_database.rs
│   └── schema_per_tenant.rs
│
├── cache/
│   └── mod.rs
│
├── redis/
│   └── mod.rs
│
├── storage/
│   └── mod.rs
│
├── queue/
│   └── mod.rs
│
└── middleware/
    └── mod.rs

tests/
├── unit/
├── integration/
├── concurrency/
└── security/
```

This is a proposed structure. Adjust it to match actual framework conventions and avoid unnecessary modules.

---

## 11. Security Requirements

Security is non-negotiable.

The following scenarios must be tested:

1. Tenant A cannot read Tenant B's records.
2. Tenant A cannot update Tenant B's records.
3. Tenant A cannot delete Tenant B's records.
4. Concurrent requests cannot overwrite each other's tenant context.
5. Failed requests cannot leave tenant context behind.
6. Queue jobs cannot inherit another job's tenant context.
7. Cache keys cannot collide between tenants.
8. Storage paths cannot escape tenant boundaries.
9. Untrusted request headers cannot authorize tenant access.
10. Suspended tenants cannot access protected resources.
11. Tenant switching cannot reuse an incorrectly configured database connection.
12. Explicit cross-tenant operations require appropriate authorization.

Never consider a feature complete without relevant isolation tests.

---

## 12. Development Phases

### Phase 0: Research and Feasibility

- Inspect Laravel Rust documentation.
- Inspect existing multi-tenancy crates.
- Review their APIs, architecture, licensing and limitations.
- Identify available database and ORM integrations.
- Verify framework extension points.
- Document architectural decisions.

Deliverable: Architecture Decision Records (ADRs).

### Phase 1: Core Foundation

- Initialize Rust crate.
- Configure dependencies.
- Implement tenant model.
- Implement tenant repository abstraction.
- Implement tenant context.
- Implement error handling.
- Implement configuration.

Deliverable: Working tenant context with concurrency tests.

### Phase 2: Tenant Resolution

- Domain resolver.
- Custom domain resolver.
- Header resolver.
- Path resolver.
- Resolution priority.
- Request middleware integration.

Deliverable: Requests can resolve and initialize tenant context.

### Phase 3: Database Isolation

- Database-per-tenant.
- Shared database.
- Automatic tenant scoping.
- Database provisioning.
- Migration management.
- Connection cleanup.

Deliverable: Verified tenant database isolation.

### Phase 4: Infrastructure

- Cache isolation.
- Redis isolation.
- Storage isolation.
- Queue context propagation.
- Session isolation.

Deliverable: Tenant-aware infrastructure integrations.

### Phase 5: Advanced Features

- Schema-per-tenant.
- Tenant lifecycle automation.
- Tenant events.
- Custom resolvers.
- Extensibility hooks.
- Administrative cross-tenant operations.

### Phase 6: Production Hardening

- Security testing.
- Concurrency testing.
- Failure recovery.
- Performance benchmarks.
- Documentation.
- Example applications.
- API stability review.

Deliverable: First stable release candidate.

---

## 13. Agentic Development Instructions

These instructions apply to every AI coding agent working on this repository. Roles, models and the brief → execute → review loop are defined in [docs/process/agent-workflow.md](docs/process/agent-workflow.md).

### Before Making Changes

1. Read this PROJECT.md completely.
2. Inspect the current repository structure.
3. Read the existing framework documentation.
4. Inspect dependency versions and compatibility.
5. Identify existing implementations before writing new abstractions.
6. Review relevant existing tests.

### During Development

- Work incrementally.
- Implement one logical feature at a time.
- Avoid large, unrelated refactors.
- Do not introduce dependencies without justification.
- Do not invent APIs.
- Do not silently ignore errors.
- Do not use unsafe Rust without a documented and justified reason.
- Do not use global mutable tenant state.
- Write tests alongside implementations.
- Keep public APIs documented.
- Update this document when architectural decisions change.

### Before Completing a Task

Run:

- Formatting checks.
- Clippy.
- Unit tests.
- Relevant integration tests.
- Security and concurrency tests.

Report:

1. What was implemented.
2. Files changed.
3. Dependencies added.
4. Tests executed and results.
5. Known limitations.
6. Remaining work.

Never claim tests passed unless they were actually executed.

### Task Management

Maintain these repository documents:

- `PROJECT.md`: Overall specification and project direction.
- `TASKS.md`: Implementation checklist and progress.
- `CHANGELOG.md`: User-facing changes.
- `docs/`: Technical documentation.
- `docs/adr/`: Architectural decisions.

---

## 14. Definition of Done

A feature is complete only when:

- Implementation is functional.
- Error cases are handled.
- Unit tests pass.
- Relevant integration tests pass.
- Security implications are addressed.
- Public APIs are documented.
- No known cross-tenant isolation vulnerability remains.
- Relevant examples are updated.

A successful compilation alone does not mean a feature is complete.

---

## 15. Long-Term Vision

Build a multi-tenancy ecosystem for:

1. Laravel Rust.
2. Laravel Go.

Both implementations should share architectural concepts and developer-facing conventions where practical.

However, each implementation must remain idiomatic to its language and framework.

The long-term goal is to provide a reliable, extensible and production-grade multi-tenancy solution for developers building SaaS applications with Laravel's compiled-language frameworks.
