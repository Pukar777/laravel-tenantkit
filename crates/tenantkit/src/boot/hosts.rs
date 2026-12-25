//! The shared hosts: bare host names, none of them a central domain.

use crate::config::TenancyConfig;
use crate::domain::DomainName;
use crate::error::BootCheckError;

/// `TENANCY_SHARED_HOSTS`, parsed. An error names the position of an entry, never its value.
pub(crate) fn shared_hosts(tenancy: &TenancyConfig) -> Result<Vec<DomainName>, BootCheckError> {
    let entries = tenancy.shared_hosts.iter().enumerate();
    entries
        .map(|(index, entry)| {
            DomainName::parse(entry).map_err(|_| BootCheckError::SharedHostInvalid {
                position: index + 1,
            })
        })
        .collect()
}

/// Every shared host is a host name, and none is central.
pub(super) fn check(tenancy: &TenancyConfig) -> Result<(), BootCheckError> {
    let central = tenancy.central_domains.iter();
    // An invalid central entry has its own error, when the host policy is built.
    let central: Vec<DomainName> = central
        .filter_map(|entry| DomainName::parse(entry).ok())
        .collect();
    let shared = shared_hosts(tenancy)?;
    match shared.iter().position(|host| central.contains(host)) {
        Some(index) => Err(BootCheckError::SharedHostIsCentral {
            position: index + 1,
        }),
        None => Ok(()),
    }
}
