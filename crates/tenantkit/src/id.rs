//! [`TenantId`].

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::error::TenancyError;

/// A validated tenant identifier.
///
/// The id feeds database names and file paths, so it is deliberately narrow: it must match
/// `^[a-z][a-z0-9_]{2,39}$` (3 to 40 characters, a lowercase ASCII letter first, then lowercase
/// ASCII letters, digits and underscores). There is **no normalisation**: `"Acme"` is rejected,
/// not lowercased.
///
/// The rule is checked byte by byte rather than with a regular expression, because a regex `$`
/// accepts a trailing `\n`, which would let `"acme\n"` reach a database name.
///
/// The `Debug` output is `TenantId("acme")`; `Display` prints the bare id.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TenantId(String);

impl TenantId {
    /// Shortest accepted id, in characters.
    pub const MIN_LEN: usize = 3;
    /// Longest accepted id, in characters.
    pub const MAX_LEN: usize = 40;

    /// Validates `value` and wraps it.
    ///
    /// # Errors
    ///
    /// [`TenancyError::InvalidTenantId`] with a fixed reason. The error never contains `value`.
    pub fn parse(value: &str) -> Result<Self, TenancyError> {
        let bytes = value.as_bytes();
        if bytes.len() < Self::MIN_LEN {
            return Err(TenancyError::InvalidTenantId {
                reason: "too short",
            });
        }
        if bytes.len() > Self::MAX_LEN {
            return Err(TenancyError::InvalidTenantId { reason: "too long" });
        }
        if !bytes[0].is_ascii_lowercase() {
            return Err(TenancyError::InvalidTenantId {
                reason: "must start with a lowercase letter",
            });
        }
        let is_allowed =
            |byte: &u8| byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'_';
        if !bytes.iter().all(is_allowed) {
            return Err(TenancyError::InvalidTenantId {
                reason: "only lowercase letters, digits and underscores are allowed",
            });
        }
        Ok(Self(value.to_owned()))
    }

    /// The id as a string slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for TenantId {
    type Err = TenancyError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::parse(value)
    }
}

impl TryFrom<String> for TenantId {
    type Error = TenancyError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(&value)
    }
}

impl AsRef<str> for TenantId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for TenantId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl fmt::Debug for TenantId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "TenantId({:?})", self.0)
    }
}

impl Serialize for TenantId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for TenantId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        Self::parse(&value).map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]
    use super::TenantId;
    use crate::error::TenancyError;

    fn is_invalid(value: &str) -> bool {
        matches!(
            TenantId::parse(value),
            Err(TenancyError::InvalidTenantId { .. })
        )
    }

    #[test]
    fn parses_valid_ids() {
        let forty = format!("a{}", "b".repeat(39));
        for value in ["abc", "acme", "a_b", "a12", "t_0_x", forty.as_str()] {
            let id = TenantId::parse(value).unwrap();
            assert_eq!(id.as_str(), value);
        }
    }

    #[test]
    fn rejects_empty_and_too_short() {
        for value in ["", "a", "ab"] {
            assert!(is_invalid(value), "{value:?}");
        }
    }

    #[test]
    fn rejects_too_long() {
        assert!(TenantId::parse(&format!("a{}", "b".repeat(39))).is_ok());
        assert!(is_invalid(&format!("a{}", "b".repeat(40))));
        assert_eq!(format!("a{}", "b".repeat(40)).len(), 41);
    }

    #[test]
    fn rejects_uppercase_without_normalising() {
        for value in ["Acme", "ACME", "aCme"] {
            assert!(is_invalid(value), "{value:?}");
        }
    }

    #[test]
    fn rejects_bad_first_character() {
        for value in ["1abc", "_abc"] {
            assert!(is_invalid(value), "{value:?}");
        }
    }

    #[test]
    fn rejects_separators_and_punctuation() {
        for value in ["a-b", "a.b", "a/b", "a b", "a:b", "a\\b"] {
            assert!(is_invalid(value), "{value:?}");
        }
    }

    #[test]
    fn rejects_nul_newline_and_non_ascii() {
        for value in [
            "acme\0",
            "acme\n",
            "acme ",
            "\u{e1}cme",
            "acm\u{e9}",
            "acme\r\n",
            "\nacme",
        ] {
            assert!(is_invalid(value), "{value:?}");
        }
    }

    #[test]
    fn rejects_sql_and_path_payloads() {
        for value in ["a'; drop table x;--", "../etc", "tenant_x\"", "a%2e%2e"] {
            assert!(is_invalid(value), "{value:?}");
        }
    }

    #[test]
    fn error_never_echoes_the_input() {
        let error = TenantId::parse("s3cr3t'; --").unwrap_err();
        assert!(!error.to_string().contains("s3cr3t"));
        assert!(!format!("{error:?}").contains("s3cr3t"));
        let too_long = format!("s3cr3t{}", "x".repeat(50));
        let error = TenantId::parse(&too_long).unwrap_err();
        assert!(!error.to_string().contains("s3cr3t"));
        assert!(!format!("{error:?}").contains("s3cr3t"));
    }

    #[test]
    fn every_accepted_id_is_a_safe_identifier_and_path() {
        let forty = format!("z{}", "9".repeat(39));
        for value in [
            "abc",
            "acme",
            "a_b",
            "a12",
            "t_0_x",
            "a__",
            "zzz",
            forty.as_str(),
        ] {
            let id = TenantId::parse(value).unwrap();
            let text = id.as_str();
            assert!(text.is_ascii());
            assert!(text.chars().next().unwrap().is_ascii_lowercase());
            assert!(
                text.chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
            );
            assert!(!text.contains(['/', '\\', '.', '\0']));
            assert!(crate::naming::database_name(&id).len() <= 47);
        }
    }

    #[test]
    fn display_fromstr_and_tryfrom_agree() {
        let id = TenantId::parse("acme").unwrap();
        assert_eq!(id.to_string(), "acme");
        assert_eq!(format!("{id:?}"), "TenantId(\"acme\")");
        assert_eq!("acme".parse::<TenantId>().unwrap(), id);
        assert_eq!(TenantId::try_from("acme".to_owned()).unwrap(), id);
        assert_eq!(id.as_ref() as &str, "acme");
        assert!(TenantId::try_from("Acme".to_owned()).is_err());
        assert!("Acme".parse::<TenantId>().is_err());
    }

    #[test]
    fn serde_round_trip_as_plain_string() {
        let id = TenantId::parse("acme").unwrap();
        let json = serde_json::to_string(&id).unwrap();
        assert_eq!(json, "\"acme\"");
        assert_eq!(serde_json::from_str::<TenantId>(&json).unwrap(), id);
    }

    #[test]
    fn deserialize_rejects_invalid_and_non_strings() {
        for json in [
            "\"Acme\"",
            "\"a\"",
            "42",
            "null",
            "[\"acme\"]",
            "\"acme\\n\"",
        ] {
            assert!(serde_json::from_str::<TenantId>(json).is_err(), "{json}");
        }
    }

    #[test]
    fn minimum_and_maximum_lengths_are_the_documented_constants() {
        assert_eq!(TenantId::MIN_LEN, 3);
        assert_eq!(TenantId::MAX_LEN, 40);
    }
}
