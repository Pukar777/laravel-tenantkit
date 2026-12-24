//! [`Fingerprint`]: what a tenant's connection points at, compared before a pool is reused.

use std::collections::hash_map::DefaultHasher;
use std::fmt;
use std::hash::{Hash, Hasher};

/// Identifies the target of a tenant connection: a non-secret descriptor (for example
/// `pg:tenant_acme@db.internal:5432` or `sqlite:/srv/tenants/acme.sqlite`), a hash of the
/// credentials and, for a PostgreSQL target that tenantkit builds, a hash of the whole
/// connection URL.
///
/// The registry compares fingerprints before it reuses a pool: a different database, host,
/// file, user or password never matches, so a stale pool is never served to a tenant whose
/// target changed (SEC-11). The URL hash covers every other parameter too (`sslmode`, the TLS
/// file paths, `options`, `hostaddr` and so on), including ones tenantkit does not know. TLS
/// files are compared by path, not by content. Credentials and settings are only kept as 64-bit
/// hashes, and [`Debug`] prints the descriptor and redaction markers, never them or their hashes.
///
/// The hash is `std`'s `DefaultHasher`. It is for equality inside one process, not a security
/// primitive, and it is not stable across Rust releases.
///
/// [`Debug`]: fmt::Debug
#[derive(Clone, PartialEq, Eq)]
pub struct Fingerprint {
    descriptor: String,
    credentials: u64,
    settings: u64,
}

impl Fingerprint {
    /// A fingerprint for `descriptor` (it must not contain a secret) and the optional
    /// credentials (for example `user:password`). `None` hashes to `0`.
    #[must_use]
    pub fn new(descriptor: impl Into<String>, credentials: Option<&str>) -> Self {
        Self {
            descriptor: descriptor.into(),
            credentials: credentials.map_or(0, hash_of),
            settings: 0,
        }
    }

    /// Also compares `settings`, everything else the connection is opened with (for a URL target,
    /// the whole URL). Only its hash is kept, because it can hold secrets.
    #[must_use]
    pub(crate) fn with_settings(mut self, settings: &str) -> Self {
        self.settings = hash_of(settings);
        self
    }

    /// The non-secret descriptor.
    #[must_use]
    pub fn descriptor(&self) -> &str {
        &self.descriptor
    }
}

fn hash_of(value: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
}

impl fmt::Debug for Fingerprint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Fingerprint")
            .field("descriptor", &self.descriptor)
            .field("credentials", &"[redacted]")
            .field("settings", &"[redacted]")
            .finish()
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]
    use std::path::Path;

    use laravel::config::database::Source;
    use laravel::db::Driver;

    use super::super::TargetResolver;
    use super::super::targets::TemplateTargets;
    use super::Fingerprint;
    use crate::config::TenancyConfig;
    use crate::tenant::Tenant;

    /// The fingerprint the real producer gives the tenant `acme` for this PostgreSQL template.
    fn of_template(url: &str) -> Fingerprint {
        let targets = TemplateTargets::from_sources(
            Driver::Postgres,
            &Source::Url(url.to_owned()),
            None,
            &TenancyConfig::default(),
            Path::new("unused"),
            Path::new("."),
        )
        .unwrap();
        targets
            .target(&Tenant::for_tests("acme"))
            .unwrap()
            .fingerprint
    }

    /// The fingerprint of the template with this query string.
    fn with_query(query: &str) -> Fingerprint {
        of_template(&format!("postgres://app:secret@db:5432/central?{query}"))
    }

    #[test]
    fn an_unchanged_template_keeps_the_fingerprint() {
        assert_eq!(with_query("sslmode=require"), with_query("sslmode=require"));
    }

    #[test]
    fn sslmode_changes_the_fingerprint() {
        assert_ne!(
            with_query("sslmode=require"),
            with_query("sslmode=verify-full")
        );
        assert_ne!(with_query("sslmode=require"), with_query(""));
    }

    #[test]
    fn hostaddr_changes_the_fingerprint() {
        assert_ne!(
            with_query("hostaddr=10.0.0.1"),
            with_query("hostaddr=10.0.0.2")
        );
        assert_ne!(with_query("hostaddr=10.0.0.1"), with_query(""));
    }

    #[test]
    fn options_change_the_fingerprint() {
        assert_ne!(
            with_query("options=-c%20search_path%3Da"),
            with_query("options=-c%20search_path%3Db")
        );
    }

    #[test]
    fn tls_file_paths_change_the_fingerprint() {
        for file in ["sslrootcert", "sslcert", "sslkey"] {
            assert_ne!(
                with_query(&format!("{file}=/etc/tls/old.pem")),
                with_query(&format!("{file}=/etc/tls/new.pem")),
                "{file}"
            );
        }
    }

    #[test]
    fn sslrootcert_system_changes_the_fingerprint() {
        assert_ne!(
            with_query("sslmode=verify-full&sslrootcert=system"),
            with_query("sslmode=verify-full")
        );
    }

    #[test]
    fn enable_cleartext_plugin_changes_the_fingerprint() {
        // There is no MySQL producer yet (M2-05); its producer must pass the whole URL.
        let of = |url: &str| Fingerprint::new("mysql:acme@db:3306", None).with_settings(url);
        assert_ne!(
            of("mysql://app:secret@db/acme?ssl-mode=required"),
            of("mysql://app:secret@db/acme?ssl-mode=required&enable_cleartext_plugin=true")
        );
    }

    #[test]
    fn the_descriptor_never_contains_options_values_that_may_hold_secrets() {
        let fingerprint = of_template(
            "postgres://app:PASSMARK@db/central?options=OPTMARK&application_name=APPMARK&sslkey=KEYMARK",
        );
        let shown = format!(
            "{} {fingerprint:?} {fingerprint:#?}",
            fingerprint.descriptor()
        );
        assert_eq!(fingerprint.descriptor(), "pg:tenant_acme@db:5432");
        for marker in ["PASSMARK", "OPTMARK", "APPMARK", "KEYMARK"] {
            assert!(!shown.contains(marker), "{marker} in {shown}");
        }
        let settings = fingerprint.settings;
        assert!(!shown.contains(&settings.to_string()), "{shown}");
        assert!(!shown.contains(&format!("{settings:x}")), "{shown}");
    }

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
