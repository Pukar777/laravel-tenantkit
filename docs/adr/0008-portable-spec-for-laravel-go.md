# ADR-0008: Language-neutral spec and conformance suite for Laravel Go portability

Status: **Accepted**. Date: 2026-12-08

## Context
PROJECT.md §15 targets a later Laravel Go port. The two implementations should share concepts but stay idiomatic to each language. One community crate already mentions a sibling Go package.

## Decision
- Keep `docs/spec/` as the language-neutral source of truth. It covers the concepts (Tenant, Domain, Strategy, Resolver, Bootstrapper, Provisioner), the lifecycle states and events, config keys, command names (`tenants:*`), and the 12 security scenarios written as Given/When/Then.
- The Rust conformance tests map one-to-one to the spec scenarios by id (`SEC-01` … `SEC-12`), so a Go port can reuse the same list.
- Rust-only mechanisms, such as task-local context and future wrapping, stay out of the spec. The spec states the guarantee ("context never leaks across concurrent requests"), not the mechanism.

## Consequences
- Spec changes need a matching ADR or changelog entry.
