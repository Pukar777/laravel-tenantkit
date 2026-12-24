//! What the `tenants` row records about provisioning.

use std::fmt;
use std::str::FromStr;

use crate::error::TenancyError;
use crate::status::TenantStatus;

/// A step of a provisioning run. The steps run in the order of the variants, and the `tenants`
/// row holds the step being run (`provisioning_step`), so a later run can continue from it.
///
/// New steps can be added in a minor release, so match with a wildcard arm.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum ProvisioningStep {
    /// Looking for the tenant's database.
    CreateDatabase,
    /// The database name was seen free and the database is being created. From here on, an empty
    /// database without a marker may be adopted.
    CreatingDatabase,
    /// Creating the tenant's database user. Nothing to do in this release.
    CreateUser,
    /// Running the tenant migrations.
    Migrate,
    /// Running the [`TenantSeeder`](crate::TenantSeeder).
    Seed,
    /// Checking the database once more and marking the tenant `ready`.
    MarkReady,
}

impl ProvisioningStep {
    /// Every step, in the order they run.
    pub const ALL: [ProvisioningStep; 6] = [
        Self::CreateDatabase,
        Self::CreatingDatabase,
        Self::CreateUser,
        Self::Migrate,
        Self::Seed,
        Self::MarkReady,
    ];

    /// The stable name stored in the database.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::CreateDatabase => "create_database",
            Self::CreatingDatabase => "creating_database",
            Self::CreateUser => "create_user",
            Self::Migrate => "migrate",
            Self::Seed => "seed",
            Self::MarkReady => "mark_ready",
        }
    }
}

impl FromStr for ProvisioningStep {
    type Err = TenancyError;

    /// Case-sensitive; unknown input is [`TenancyError::InvalidStatus`].
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|step| step.as_str() == value)
            .ok_or(TenancyError::InvalidStatus)
    }
}

impl fmt::Display for ProvisioningStep {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The provisioning columns of one `tenants` row. A
/// [`TenantRepository`](crate::TenantRepository) returns it, and a run holds the one its claim
/// returned: `token` and `attempts` together say that the run still owns the tenant.
#[derive(Clone, PartialEq, Eq)]
pub struct ProvisioningState {
    /// The tenant's status.
    pub status: TenantStatus,
    /// The step the last run was at. `None` before the first run and after a successful one.
    pub step: Option<ProvisioningStep>,
    /// The identity of the tenant's storage, set by the first claim and never changed. The
    /// marker inside the tenant's database holds the same value. Do not log it.
    pub token: Option<String>,
    /// How often the tenant was claimed. A run owns the tenant only while this is the number its
    /// own claim set.
    pub attempts: i64,
    /// Why the last run failed, scrubbed of credentials and SQL.
    pub error: Option<String>,
}

impl fmt::Debug for ProvisioningState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProvisioningState")
            .field("status", &self.status)
            .field("step", &self.step)
            .field("token", &self.token.as_ref().map(|_| "***"))
            .field("attempts", &self.attempts)
            .field("error", &self.error)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]
    use super::{ProvisioningState, ProvisioningStep};
    use crate::status::TenantStatus;

    #[test]
    fn steps_round_trip_in_run_order_and_fit_the_column() {
        for step in ProvisioningStep::ALL {
            assert_eq!(step.as_str().parse::<ProvisioningStep>().unwrap(), step);
            assert!(step.to_string().len() <= 32);
        }
        assert!(ProvisioningStep::ALL.is_sorted());
        assert!("Migrate".parse::<ProvisioningStep>().is_err());
    }

    #[test]
    fn debug_never_shows_the_token() {
        let state = ProvisioningState {
            status: TenantStatus::Provisioning,
            step: None,
            token: Some("very-secret-token".to_owned()),
            attempts: 1,
            error: None,
        };
        let shown = format!("{state:?}");
        assert!(!shown.contains("very-secret-token"), "{shown}");
        assert!(shown.contains("***"), "{shown}");
    }
}
