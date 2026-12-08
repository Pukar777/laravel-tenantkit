# ADR-0009: Build our own package, gated by a separate testbed app

Status: Accepted. Date: 2026-12-08

## Context
Nine community tenancy crates already exist for Laravel Rust (see [research §5](../research/phase-0-research.md#5-existing-laravel-rust-tenancy-crates-as-of-2026-12-08)). The owner wants a fully featured, maintained package that covers every tenancy strategy, with a path to commercial add-ons and, later, a hosting platform.

## Decision
- Build `tenantkit` (working name) instead of contributing to an existing crate. The aim is to differentiate on fail-closed design, one API across all strategies, per-tenant strategy override, and a published security conformance suite.
- Create a **separate project**, `tenantkit-testbed`: a real Laravel Rust app whose `make test-all` (local Docker) is the release gate for every package version ([testbed plan](../plan/testbed-plan.md)).
- Commercial work (Pro add-ons, billing add-on, platform) goes in separate crates and repos, so the core stays MIT ([monetization plan](../plan/monetization-plan.md)).

## Consequences
- We take on the full maintenance burden in a crowded field. Adoption is tracked against the Track C gate.
- Reading competitors' code for ideas is fine. Copying it requires following its licence (most are MIT).
