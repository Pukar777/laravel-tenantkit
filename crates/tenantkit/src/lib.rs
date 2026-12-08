//! # tenantkit
//!
//! Multi-tenancy toolkit for [Laravel Rust](https://github.com/laravel/rust-framework)
//! applications: tenant identification, explicit tenant context, and
//! isolation strategies (database per tenant, shared database, schema per
//! tenant).
//!
//! **Status: pre-alpha. This crate has no public API yet.**
//!
//! The concepts this crate will implement are described in `PROJECT.md` at
//! the repository root (overview, isolation strategies, tenant
//! identification) and the design decisions in `docs/adr/`.
#![forbid(unsafe_code)]

// Keeps cargo's unused-dependency lint quiet until real code uses `laravel`. Remove then.
use laravel as _;

/// Version of this crate, as set in `Cargo.toml`.
#[cfg(test)]
const VERSION: &str = env!("CARGO_PKG_VERSION");

#[cfg(test)]
mod tests {
    use super::VERSION;

    #[test]
    fn crate_version_is_not_empty() {
        assert!(!VERSION.is_empty());
    }
}
