//! The console commands `tenants:create`, `tenants:provision`, `tenants:list`,
//! `tenants:migrate`, `tenants:suspend`, `tenants:activate`, `tenants:delete`, `tenants:domain`
//! and `tenants:install-skill`.
//!
//! The provider registers them. None prints a connection URL or a password: the only texts they
//! print are tenant ids, domains, statuses and the (scrubbed) text of a [`TenancyError`];
//! `tenants:install-skill` prints paths relative to the application base path only.

mod create;
mod domain;
mod install_skill;
mod lifecycle;
mod list;
mod migrate;
mod provision;

use laravel::console::Console;

use crate::repository::TenantRepository;
use crate::util::scrub;

pub use create::CreateTenantCommand;
pub use domain::DomainCommand;
pub use install_skill::InstallSkillCommand;
pub use lifecycle::{ActivateTenantCommand, DeleteTenantCommand, SuspendTenantCommand};
pub use list::ListTenantsCommand;
pub use migrate::MigrateTenantsCommand;
pub use provision::ProvisionTenantCommand;

use crate::error::TenancyError;

/// Exit status of a command that ran but whose work failed.
const FAILED: u8 = 1;

/// Reports a failed command. An outcome the operator caused (a taken id or domain, an unknown or
/// unavailable tenant) is reported on stderr (one line, plus a pointer to the recovery guide for
/// `Conflict`) and exit status 1. Any other error is returned, so
/// the framework prints it, reports it and exits with status 1.
pub(crate) fn fail(console: &mut Console, error: TenancyError) -> laravel::Result<u8> {
    match error {
        TenancyError::Conflict => {
            console.error(error.to_string());
            console.error(
                "if no run is alive for this tenant, `tenants:provision <id> --force` takes it over (a crash can leave a tenant in `provisioning`); see limits-and-operations.md, \"Provisioning\"",
            );
            Ok(FAILED)
        }
        TenancyError::AlreadyExists
        | TenancyError::DomainTaken
        | TenancyError::DomainsFrozen
        | TenancyError::DomainNotOwned
        | TenancyError::TenantNotFound
        | TenancyError::OrphanUnmarked
        | TenancyError::OrphanForeign
        | TenancyError::InvalidDomain { .. }
        | TenancyError::InvalidTenantId { .. } => {
            console.error(error.to_string());
            Ok(FAILED)
        }
        TenancyError::TenantUnavailable { status } => {
            console.error(format!("the tenant is `{status}`, not ready"));
            Ok(FAILED)
        }
        TenancyError::TenantSuspended => {
            console.error("the tenant is `suspended`, not ready");
            Ok(FAILED)
        }
        TenancyError::InvalidTransition { from, to } => {
            console.error(format!("the tenant is `{from}`; it cannot become `{to}`"));
            Ok(FAILED)
        }
        other => Err(other.into()),
    }
}

/// Drops the cached tenant lookups after a saved change, and returns the exit status. Without
/// a lookup cache there is nothing to do.
pub(crate) async fn drop_lookups(console: &mut Console, repository: &dyn TenantRepository) -> u8 {
    let Err(error) = repository.invalidate_lookups().await else {
        return 0;
    };
    console.error(scrub(&error.to_string()));
    console.error(
        "the change was saved, but cached tenant lookups may serve the old state for at most \
         TENANCY_LOOKUP_CACHE_TTL seconds; when the cache works again, run this command again \
         to drop them",
    );
    FAILED
}

/// `1 tenant`, `2 tenants`.
pub(crate) fn count(n: usize, noun: &str) -> String {
    if n == 1 {
        format!("1 {noun}")
    } else {
        format!("{n} {noun}s")
    }
}
