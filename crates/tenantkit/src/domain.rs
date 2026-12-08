//! [`DomainName`].

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::error::TenancyError;

/// A validated, normalised host name.
///
/// Rules applied by [`DomainName::parse`]:
///
/// * ASCII only. An internationalised name must arrive as punycode (`xn--..`).
/// * Letters are lowercased, so the stored value is always lowercase.
/// * **One** trailing dot is dropped (`"a.test."` becomes `"a.test"`); two are an error.
/// * One or more labels separated by `.`; each label is 1 to 63 characters of `[a-z0-9-]` and
///   neither starts nor ends with `-`.
/// * Total length 1 to 253 characters.
/// * No port, wildcard, underscore, whitespace, NUL, path or scheme.
///
/// `"localhost"` and `"127.0.0.1"` are valid names.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub struct DomainName(String);

impl DomainName {
    /// Validates and normalises `value`.
    ///
    /// # Errors
    ///
    /// [`TenancyError::InvalidDomain`] with a fixed reason. The error never contains `value`.
    pub fn parse(value: &str) -> Result<Self, TenancyError> {
        const MAX_NAME_LEN: usize = 253;
        const MAX_LABEL_LEN: usize = 63;
        let invalid = |reason: &'static str| TenancyError::InvalidDomain { reason };

        if !value.is_ascii() {
            return Err(invalid(
                "only ASCII is allowed; use punycode for international names",
            ));
        }
        let trimmed = value.strip_suffix('.').unwrap_or(value);
        if trimmed.is_empty() {
            return Err(invalid("empty"));
        }
        if trimmed.len() > MAX_NAME_LEN {
            return Err(invalid("too long"));
        }
        let name = trimmed.to_ascii_lowercase();
        for label in name.split('.') {
            if label.is_empty() {
                return Err(invalid("empty label"));
            }
            if label.len() > MAX_LABEL_LEN {
                return Err(invalid("label too long"));
            }
            if label.starts_with('-') || label.ends_with('-') {
                return Err(invalid("a label must not start or end with a hyphen"));
            }
            if !label
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
            {
                return Err(invalid(
                    "only letters, digits, hyphens and dots are allowed",
                ));
            }
        }
        Ok(Self(name))
    }

    /// The normalised name as a string slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Whether `self` is a strict subdomain of `parent`: `self` ends with `"." + parent`.
    ///
    /// `a.b.test` is a subdomain of `b.test`; `b.test` is not a subdomain of itself, and `ab.test`
    /// is not a subdomain of `b.test`.
    #[must_use]
    pub fn is_subdomain_of(&self, parent: &DomainName) -> bool {
        self.0
            .strip_suffix(parent.0.as_str())
            .is_some_and(|prefix| prefix.len() > 1 && prefix.ends_with('.'))
    }
}

impl FromStr for DomainName {
    type Err = TenancyError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::parse(value)
    }
}

impl TryFrom<String> for DomainName {
    type Error = TenancyError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(&value)
    }
}

impl AsRef<str> for DomainName {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for DomainName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Serialize for DomainName {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for DomainName {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        Self::parse(&value).map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]
    use super::DomainName;
    use crate::error::TenancyError;

    fn domain(value: &str) -> DomainName {
        DomainName::parse(value).unwrap()
    }

    #[test]
    fn parses_and_lowercases() {
        assert_eq!(domain("Acme.Example.TEST").as_str(), "acme.example.test");
        assert_eq!(domain("acme.test").to_string(), "acme.test");
    }

    #[test]
    fn drops_exactly_one_trailing_dot() {
        assert_eq!(domain("a.test.").as_str(), "a.test");
        assert!(DomainName::parse("a.test..").is_err());
    }

    #[test]
    fn accepts_single_label_and_ip_like_names() {
        assert_eq!(domain("localhost").as_str(), "localhost");
        assert_eq!(domain("127.0.0.1").as_str(), "127.0.0.1");
        assert_eq!(domain("xn--caf-dma.test").as_str(), "xn--caf-dma.test");
    }

    #[test]
    fn rejects_malformed_names() {
        for value in [
            "",
            ".",
            "a..b",
            ".a.test",
            "-a.test",
            "a-.test",
            "a_b.test",
            "a b.test",
            "a.test:8080",
            "*.a.test",
            "http://a.test",
            "a.test/x",
            "a\0.test",
            "a.test\n",
            " a.test",
        ] {
            assert!(
                matches!(
                    DomainName::parse(value),
                    Err(TenancyError::InvalidDomain { .. })
                ),
                "{value:?}"
            );
        }
    }

    #[test]
    fn rejects_non_ascii_and_oversized() {
        assert!(DomainName::parse("caf\u{e9}.test").is_err());
        assert!(DomainName::parse(&format!("{}.test", "a".repeat(64))).is_err());
        assert!(DomainName::parse(&format!("{}.test", "a".repeat(63))).is_ok());

        // Exactly 253 characters: three 63-character labels, three dots and a 61-character label.
        let label = "a".repeat(63);
        let name_253 = format!("{label}.{label}.{label}.{}", "b".repeat(61));
        assert_eq!(name_253.len(), 253);
        assert!(DomainName::parse(&name_253).is_ok());
        let name_254 = format!("{name_253}c");
        assert_eq!(name_254.len(), 254);
        assert!(DomainName::parse(&name_254).is_err());
    }

    #[test]
    fn subdomain_relation_is_strict_and_dot_aligned() {
        let parent = domain("b.test");
        assert!(domain("a.b.test").is_subdomain_of(&parent));
        assert!(domain("x.a.b.test").is_subdomain_of(&parent));
        assert!(!parent.is_subdomain_of(&parent));
        assert!(!domain("ab.test").is_subdomain_of(&parent));
        assert!(!parent.is_subdomain_of(&domain("a.b.test")));
    }

    #[test]
    fn serde_round_trip_and_rejects_invalid() {
        let name = domain("acme.test");
        let json = serde_json::to_string(&name).unwrap();
        assert_eq!(json, "\"acme.test\"");
        assert_eq!(serde_json::from_str::<DomainName>(&json).unwrap(), name);
        assert_eq!(
            serde_json::from_str::<DomainName>("\"ACME.test.\"").unwrap(),
            name
        );
        for json in ["\"a b\"", "\"\"", "42", "null", "[\"a.test\"]"] {
            assert!(serde_json::from_str::<DomainName>(json).is_err(), "{json}");
        }
    }

    #[test]
    fn error_never_echoes_the_input() {
        for payload in [
            "s3cr3t:8080",
            "s3cr3t_x.test",
            "s3cr3t\u{e9}",
            &format!("s3cr3t{}", "a".repeat(300)),
        ] {
            let error = DomainName::parse(payload).unwrap_err();
            assert!(!error.to_string().contains("s3cr3t"));
            assert!(!format!("{error:?}").contains("s3cr3t"));
        }
    }

    #[test]
    fn conversions_agree() {
        let name = domain("acme.test");
        assert_eq!("ACME.test".parse::<DomainName>().unwrap(), name);
        assert_eq!(DomainName::try_from("acme.test".to_owned()).unwrap(), name);
        assert_eq!(name.as_ref() as &str, "acme.test");
    }
}
