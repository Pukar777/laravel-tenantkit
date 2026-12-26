//! The one status gate: whether a tenant may be used, and what a refusal is.
//!
//! Identification, [`run_active`](crate::tenancy::run_active) and `tenants:migrate` all ask
//! here, so a status means the same wherever a tenant is reached.

use crate::error::{BootCheckError, TenancyError};
use crate::status::TenantStatus;
use crate::tenant::Tenant;

/// What a suspended tenant is answered with: `TENANCY_SUSPENDED_STATUS`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SuspendedStatus {
    /// 403, [`TenancyError::TenantSuspended`]. The default.
    #[default]
    Forbidden,
    /// 503, [`TenancyError::TenantUnavailable`].
    Unavailable,
}

impl TryFrom<u16> for SuspendedStatus {
    type Error = BootCheckError;

    /// Accepts 403 and 503. Any other code is
    /// [`BootCheckError::SuspendedStatusInvalid`].
    fn try_from(code: u16) -> Result<Self, Self::Error> {
        match code {
            403 => Ok(Self::Forbidden),
            503 => Ok(Self::Unavailable),
            _ => Err(BootCheckError::SuspendedStatusInvalid),
        }
    }
}

/// Lets a `ready` tenant through and refuses every other one.
///
/// A `deleted` tenant is [`TenancyError::TenantNotFound`], indistinguishable from an unknown one;
/// a `suspended` one is what `suspended` says; the rest are
/// [`TenancyError::TenantUnavailable`].
pub(crate) fn gate(tenant: &Tenant, suspended: SuspendedStatus) -> Result<(), TenancyError> {
    match tenant.status {
        TenantStatus::Ready => Ok(()),
        TenantStatus::Deleted => Err(TenancyError::TenantNotFound),
        TenantStatus::Suspended => Err(match suspended {
            SuspendedStatus::Forbidden => TenancyError::TenantSuspended,
            SuspendedStatus::Unavailable => TenancyError::TenantUnavailable {
                status: TenantStatus::Suspended,
            },
        }),
        status @ (TenantStatus::Pending | TenantStatus::Provisioning | TenantStatus::Failed) => {
            Err(TenancyError::TenantUnavailable { status })
        }
    }
}

/// Whether the tenant is `deleted`, which hides it even from the question of who may see it.
pub(crate) fn is_deleted(tenant: &Tenant) -> bool {
    tenant.status == TenantStatus::Deleted
}

/// Whether leaving `from` can take access away, which the lookup cache must treat with more
/// care than a change that only grants it: only a `ready` tenant is served.
#[cfg(any(feature = "postgres", feature = "mysql", feature = "sqlite"))]
pub(crate) fn removes_access(from: TenantStatus) -> bool {
    from == TenantStatus::Ready
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]
    use std::path::{Path, PathBuf};

    use super::{SuspendedStatus, gate, is_deleted};
    use crate::error::{BootCheckError, TenancyError};
    use crate::status::TenantStatus;
    use crate::tenant::Tenant;

    /// The files that may look at a tenant's status, each with the reason. Everything else asks
    /// [`gate`] or [`is_deleted`].
    const MAY_CHECK_STATUS: [(&str, &str); 9] = [
        ("gate.rs", "the gate itself"),
        ("tenant.rs", "a test-only constructor builds a ready tenant"),
        (
            "lifecycle.rs",
            "the allowed transitions of suspend, activate and delete",
        ),
        (
            "provision/mod.rs",
            "which statuses a run or a drop may start from",
        ),
        ("provision/run.rs", "the statuses a run writes"),
        ("repository/sql.rs", "reads and writes the status column"),
        (
            "repository/sql/domains.rs",
            "the write guard that keeps a deleted tenant's domains",
        ),
        (
            "repository/sql/provisioning.rs",
            "the compare-and-swap of a claim",
        ),
        ("commands/provision.rs", "routes to resume or take over"),
    ];

    fn source_files(dir: &Path, found: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            if path.is_dir() {
                if name != "tests" {
                    source_files(&path, found);
                }
            } else if name.ends_with(".rs") && name != "tests.rs" && name != "testing.rs" {
                found.push(path);
            }
        }
    }

    /// The lines of `source` before its test module, without comments.
    fn code_lines(source: &str) -> impl Iterator<Item = (usize, &str)> {
        let lines: Vec<&str> = source.lines().map(str::trim).collect();
        let end = lines
            .windows(2)
            .position(|pair| pair[0] == "#[cfg(test)]" && pair[1].starts_with("mod tests"))
            .unwrap_or(lines.len());
        lines
            .into_iter()
            .take(end)
            .enumerate()
            .filter(|(_, line)| !line.starts_with("//"))
            .map(|(index, line)| (index + 1, line))
    }

    /// A scan of the text, so it is a reminder and not a proof. It does not see raw SQL on the
    /// `status` column, `TenantStatus` imported under another name (or its variants imported on
    /// their own), or anything inside an allow-listed file.
    fn checks_a_status(line: &str) -> bool {
        [
            "TenantStatus::",
            ".is_ready(",
            ".status ==",
            ".status !=",
            ".status.as_str(",
        ]
        .iter()
        .any(|pattern| line.contains(pattern))
            || (line.contains("match ") && line.contains(".status {"))
    }

    /// SEC-10: one gate. A new status check anywhere else fails here.
    #[test]
    fn the_gate_is_the_only_status_check() {
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = Vec::new();
        source_files(&src, &mut files);
        let mut outside = Vec::new();
        let mut inside = std::collections::BTreeSet::new();
        for path in files {
            let name = path.strip_prefix(&src).unwrap();
            let name = name.to_string_lossy().replace('\\', "/");
            let source = std::fs::read_to_string(&path).unwrap();
            for (number, line) in code_lines(&source) {
                if !checks_a_status(line) {
                    continue;
                }
                if MAY_CHECK_STATUS.iter().any(|(file, _)| *file == name) {
                    inside.insert(name.clone());
                } else {
                    outside.push(format!("{name}:{number}: {line}"));
                }
            }
        }
        assert!(
            outside.is_empty(),
            "a status is checked outside the gate; call `crate::gate::gate`:\n{}",
            outside.join("\n")
        );
        for (file, reason) in MAY_CHECK_STATUS {
            assert!(
                inside.contains(file),
                "`{file}` ({reason}) checks no status: the scan is broken or the entry is stale"
            );
        }
    }

    fn tenant(status: TenantStatus) -> Tenant {
        let mut tenant = Tenant::for_tests("acme");
        tenant.status = status;
        tenant
    }

    #[test]
    fn only_ready_passes_whatever_is_configured() {
        for status in TenantStatus::ALL {
            for configured in [SuspendedStatus::Forbidden, SuspendedStatus::Unavailable] {
                let outcome = gate(&tenant(status), configured);
                assert_eq!(
                    outcome.is_ok(),
                    status.is_ready(),
                    "{status} {configured:?}: {outcome:?}"
                );
            }
            assert_eq!(
                is_deleted(&tenant(status)),
                status == TenantStatus::Deleted,
                "{status}"
            );
        }
    }

    #[test]
    fn each_status_has_its_own_refusal() {
        let refused = |status, configured| gate(&tenant(status), configured).unwrap_err();
        for configured in [SuspendedStatus::Forbidden, SuspendedStatus::Unavailable] {
            assert!(matches!(
                refused(TenantStatus::Deleted, configured),
                TenancyError::TenantNotFound
            ));
            for status in [
                TenantStatus::Pending,
                TenantStatus::Provisioning,
                TenantStatus::Failed,
            ] {
                assert!(matches!(
                    refused(status, configured),
                    TenancyError::TenantUnavailable { status: seen } if seen == status
                ));
            }
        }
        assert!(matches!(
            refused(TenantStatus::Suspended, SuspendedStatus::Forbidden),
            TenancyError::TenantSuspended
        ));
        assert!(matches!(
            refused(TenantStatus::Suspended, SuspendedStatus::Unavailable),
            TenancyError::TenantUnavailable {
                status: TenantStatus::Suspended
            }
        ));
    }

    #[test]
    fn only_403_and_503_are_accepted() {
        assert_eq!(SuspendedStatus::default(), SuspendedStatus::Forbidden);
        assert_eq!(
            SuspendedStatus::try_from(403),
            Ok(SuspendedStatus::Forbidden)
        );
        assert_eq!(
            SuspendedStatus::try_from(503),
            Ok(SuspendedStatus::Unavailable)
        );
        for code in [0, 200, 401, 404, 500, 502, u16::MAX] {
            assert_eq!(
                SuspendedStatus::try_from(code),
                Err(BootCheckError::SuspendedStatusInvalid),
                "{code}"
            );
        }
    }
}
