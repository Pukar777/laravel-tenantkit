//! # tenantkit-testing
//!
//! Public conformance test kit for [`tenantkit`](https://docs.rs/laravel-tenantkit).
//! It will hold fixtures and isolation assertions that application authors
//! can run against their own tenancy setup.
//!
//! **Status: pre-alpha. This crate has no public API yet.**
//!
//! See `PROJECT.md` at the repository root for the concepts under test.
#![forbid(unsafe_code)]

// Keeps cargo's unused-dependency lint quiet until real code uses `tenantkit`. Remove then.
use tenantkit as _;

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
