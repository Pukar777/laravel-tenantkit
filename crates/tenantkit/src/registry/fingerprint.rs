//! [`Fingerprint`]: what a tenant's connection points at, compared before a pool is reused.

use std::collections::hash_map::DefaultHasher;
use std::fmt;
use std::hash::{Hash, Hasher};

/// Identifies the target of a tenant connection: a non-secret descriptor (for example
/// `pg:tenant_acme@db.internal:5432` or `sqlite:/srv/tenants/acme.sqlite`) plus a hash of the
/// credentials.
///
/// The registry compares fingerprints before it reuses a pool: a different database, host,
/// file, user or password never matches, so a stale pool is never served to a tenant whose
/// target changed (SEC-11). The credentials are only kept as a 64-bit hash, and [`Debug`]
/// prints the descriptor and a redaction marker, never the credentials or their hash.
///
/// The hash is `std`'s `DefaultHasher`. It is for equality inside one process, not a security
/// primitive, and it is not stable across Rust releases.
///
/// [`Debug`]: fmt::Debug
#[derive(Clone, PartialEq, Eq)]
pub struct Fingerprint {
    descriptor: String,
    credentials: u64,
}

impl Fingerprint {
    /// A fingerprint for `descriptor` (it must not contain a secret) and the optional
    /// credentials (for example `user:password`). `None` hashes to `0`.
    #[must_use]
    pub fn new(descriptor: impl Into<String>, credentials: Option<&str>) -> Self {
        Self {
            descriptor: descriptor.into(),
            credentials: credentials.map_or(0, |value| {
                let mut hasher = DefaultHasher::new();
                value.hash(&mut hasher);
                hasher.finish()
            }),
        }
    }

    /// The non-secret descriptor.
    #[must_use]
    pub fn descriptor(&self) -> &str {
        &self.descriptor
    }
}

impl fmt::Debug for Fingerprint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Fingerprint")
            .field("descriptor", &self.descriptor)
            .field("credentials", &"[redacted]")
            .finish()
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]
    use super::Fingerprint;

    #[test]
    fn equal_inputs_are_equal() {
        let a = Fingerprint::new("pg:tenant_acme@h:5432", Some("u:p"));
        let b = Fingerprint::new("pg:tenant_acme@h:5432", Some("u:p"));
        assert_eq!(a, b);
        assert_eq!(Fingerprint::new("x", None), Fingerprint::new("x", None));
    }

    #[test]
    fn a_different_descriptor_differs() {
        let a = Fingerprint::new("pg:tenant_acme@h:5432", Some("u:p"));
        let b = Fingerprint::new("pg:tenant_beta@h:5432", Some("u:p"));
        assert_ne!(a, b);
    }

    #[test]
    fn a_different_credential_differs() {
        let a = Fingerprint::new("pg:tenant_acme@h:5432", Some("u:p1"));
        let b = Fingerprint::new("pg:tenant_acme@h:5432", Some("u:p2"));
        assert_ne!(a, b);
    }

    #[test]
    fn none_and_some_credentials_differ() {
        let none = Fingerprint::new("sqlite:/a", None);
        assert_ne!(none, Fingerprint::new("sqlite:/a", Some("")));
        assert_ne!(none, Fingerprint::new("sqlite:/a", Some("u:p")));
    }

    #[test]
    fn debug_never_contains_the_credential_or_its_hash() {
        let secret = "admin:Sup3rS3cret";
        let fingerprint = Fingerprint::new("pg:tenant_acme@h:5432", Some(secret));
        let hash = fingerprint.credentials;
        let text = format!("{fingerprint:?} {fingerprint:#?}");
        assert!(text.contains("pg:tenant_acme@h:5432"));
        assert!(!text.contains("Sup3rS3cret"), "{text}");
        assert!(!text.contains(&hash.to_string()), "{text}");
        assert!(!text.contains(&format!("{hash:x}")), "{text}");
        assert!(!text.contains(&format!("{hash:X}")), "{text}");
    }
}
