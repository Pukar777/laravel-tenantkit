//! [`TenantStatus`] and [`Strategy`].

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::error::TenancyError;

/// Lifecycle status of a tenant.
///
/// # Transitions
///
/// [`TenantStatus::can_transition_to`] allows exactly these moves; everything not listed is
/// forbidden, and a status never transitions to itself.
///
/// | from | to |
/// |---|---|
/// | `pending` | `provisioning`, `deleted` |
/// | `provisioning` | `ready`, `failed` |
/// | `failed` | `provisioning`, `deleted` |
/// | `ready` | `suspended`, `deleted` |
/// | `suspended` | `ready`, `deleted` |
/// | `deleted` | none (terminal) |
///
/// Only `ready` tenants are served: `deleted` is a 404, `suspended` is a 403 (503 with
/// `TENANCY_SUSPENDED_STATUS=503`) and every other status is a 503 (see
/// [`Identification::identify`](crate::Identification::identify)).
///
/// New statuses can be added in a minor release, so match with a wildcard arm. The wildcard is
/// the safe default for a status you do not know: treat it as not serving.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum TenantStatus {
    /// Registered, storage not created yet.
    Pending,
    /// Storage is being created and migrated.
    Provisioning,
    /// Serving requests.
    Ready,
    /// Temporarily not serving requests.
    Suspended,
    /// Provisioning failed; can be retried.
    Failed,
    /// Removed. Terminal.
    Deleted,
}

impl TenantStatus {
    /// Every status, in declaration order.
    pub const ALL: [TenantStatus; 6] = [
        Self::Pending,
        Self::Provisioning,
        Self::Ready,
        Self::Suspended,
        Self::Failed,
        Self::Deleted,
    ];

    /// The stable lowercase name stored in the database.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Provisioning => "provisioning",
            Self::Ready => "ready",
            Self::Suspended => "suspended",
            Self::Failed => "failed",
            Self::Deleted => "deleted",
        }
    }

    /// Whether the lifecycle allows moving from `self` to `next` (see the table on the type).
    #[must_use]
    pub const fn can_transition_to(self, next: TenantStatus) -> bool {
        matches!(
            (self, next),
            (Self::Pending, Self::Provisioning | Self::Deleted)
                | (Self::Provisioning, Self::Ready | Self::Failed)
                | (Self::Failed, Self::Provisioning | Self::Deleted)
                | (Self::Ready, Self::Suspended | Self::Deleted)
                | (Self::Suspended, Self::Ready | Self::Deleted)
        )
    }

    /// Whether the tenant serves requests: true only for [`TenantStatus::Ready`].
    #[must_use]
    pub const fn is_ready(self) -> bool {
        matches!(self, Self::Ready)
    }
}

impl FromStr for TenantStatus {
    type Err = TenancyError;

    /// Case-sensitive; unknown input is [`TenancyError::InvalidStatus`].
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|status| status.as_str() == value)
            .ok_or(TenancyError::InvalidStatus)
    }
}

impl fmt::Display for TenantStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// How a tenant's data is isolated. Only database-per-tenant exists in this release.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Strategy {
    /// One database (PostgreSQL) or file (SQLite) per tenant.
    Database,
}

impl Strategy {
    /// The stable lowercase name stored in the database.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Database => "database",
        }
    }
}

impl FromStr for Strategy {
    type Err = TenancyError;

    /// Case-sensitive; unknown input is [`TenancyError::InvalidStatus`].
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "database" => Ok(Self::Database),
            _ => Err(TenancyError::InvalidStatus),
        }
    }
}

impl fmt::Display for Strategy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]
    use super::{Strategy, TenantStatus};
    use crate::error::TenancyError;
    use TenantStatus::{Deleted, Failed, Pending, Provisioning, Ready, Suspended};

    #[test]
    fn as_str_and_from_str_round_trip_for_every_status() {
        let expected = [
            (Pending, "pending"),
            (Provisioning, "provisioning"),
            (Ready, "ready"),
            (Suspended, "suspended"),
            (Failed, "failed"),
            (Deleted, "deleted"),
        ];
        for (status, text) in expected {
            assert_eq!(status.as_str(), text);
            assert_eq!(status.to_string(), text);
            assert_eq!(text.parse::<TenantStatus>().unwrap(), status);
        }
        assert_eq!(TenantStatus::ALL.len(), expected.len());
    }

    #[test]
    fn from_str_is_case_sensitive_and_rejects_unknown() {
        for value in ["Ready", "READY", "unknown", "", " ready", "ready\n"] {
            assert!(
                matches!(
                    value.parse::<TenantStatus>(),
                    Err(TenancyError::InvalidStatus)
                ),
                "{value:?}"
            );
        }
    }

    #[test]
    fn transition_table_is_exactly_the_documented_one() {
        let allowed: &[(TenantStatus, TenantStatus)] = &[
            (Pending, Provisioning),
            (Pending, Deleted),
            (Provisioning, Ready),
            (Provisioning, Failed),
            (Failed, Provisioning),
            (Failed, Deleted),
            (Ready, Suspended),
            (Ready, Deleted),
            (Suspended, Ready),
            (Suspended, Deleted),
        ];
        for from in TenantStatus::ALL {
            for to in TenantStatus::ALL {
                let expected = allowed.contains(&(from, to));
                assert_eq!(from.can_transition_to(to), expected, "{from} -> {to}");
            }
        }
    }

    #[test]
    fn no_status_transitions_to_itself() {
        for status in TenantStatus::ALL {
            assert!(!status.can_transition_to(status), "{status}");
        }
    }

    #[test]
    fn deleted_is_terminal() {
        for to in TenantStatus::ALL {
            assert!(!Deleted.can_transition_to(to));
        }
    }

    #[test]
    fn is_ready_is_true_only_for_ready() {
        for status in TenantStatus::ALL {
            assert_eq!(status.is_ready(), status == Ready);
        }
    }

    #[test]
    fn serde_uses_snake_case_strings() {
        for status in TenantStatus::ALL {
            let json = serde_json::to_string(&status).unwrap();
            assert_eq!(json, format!("\"{}\"", status.as_str()));
            assert_eq!(serde_json::from_str::<TenantStatus>(&json).unwrap(), status);
        }
        assert!(serde_json::from_str::<TenantStatus>("\"Ready\"").is_err());
    }

    #[test]
    fn strategy_round_trip_and_display() {
        assert_eq!(Strategy::Database.as_str(), "database");
        assert_eq!(Strategy::Database.to_string(), "database");
        assert_eq!("database".parse::<Strategy>().unwrap(), Strategy::Database);
        assert!(matches!(
            "Database".parse::<Strategy>(),
            Err(TenancyError::InvalidStatus)
        ));
        assert!(matches!(
            "".parse::<Strategy>(),
            Err(TenancyError::InvalidStatus)
        ));
        assert_eq!(
            serde_json::to_string(&Strategy::Database).unwrap(),
            "\"database\""
        );
        assert_eq!(
            serde_json::from_str::<Strategy>("\"database\"").unwrap(),
            Strategy::Database
        );
    }
}
