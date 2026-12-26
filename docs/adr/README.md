# Architecture Decision Records

Format: Context, Decision, Consequences. Status is one of Proposed, Accepted, Superseded.

ADRs 0001–0008 were accepted on 2026-12-08 after the M0 spikes ([spike-results.md](../research/spike-results.md)), which revised 0002–0007.

| ADR | Title | Status |
|---|---|---|
| [0001](0001-target-laravel-rust-0-2.md) | Target laravel-rust 0.2.x and ship as a ServiceProvider crate (amended 2026-12-11, retargeted 2026-12-23: 0.5) | Accepted |
| [0002](0002-tenant-context-via-laravel-context.md) | Tenant context is a tenantkit task-local, carried into jobs by `laravel::context` | Accepted |
| [0003](0003-future-wrapping-bootstrappers.md) | Bootstrappers wrap futures instead of bootstrap/revert | Accepted |
| [0004](0004-shared-database-enforcement.md) | Shared-database isolation: PostgreSQL RLS first, application guard as a weaker tier | Accepted |
| [0005](0005-database-and-schema-per-tenant.md) | Database- and schema-per-tenant via a bounded runtime connection registry | Accepted |
| [0006](0006-tenant-identification.md) | Pluggable resolver chain with an authorizer gate on untrusted sources (amended 2026-12-26: host gate) | Accepted |
| [0007](0007-infrastructure-isolation.md) | Cache, Redis, storage, session and queue isolation | Accepted |
| [0008](0008-portable-spec-for-laravel-go.md) | Language-neutral spec and conformance suite for Laravel Go portability | Accepted |
| [0009](0009-build-own-package-with-testbed.md) | Build our own package, gated by a separate testbed app | Accepted |
