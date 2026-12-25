//! The checks of the lookup cache. With `TENANCY_LOOKUP_CACHE_TTL=0`, the default, there are
//! none.

use std::time::Duration;

use laravel::config::cache::StoreConfig;

use super::{BootInputs, BootWarning, is_dev_environment};
use crate::error::BootCheckError;

const MAX_TTL: Duration = Duration::from_secs(3600);
const MAX_NEGATIVE_TTL: Duration = Duration::from_secs(60);

pub(super) fn check(inputs: &BootInputs<'_>) -> Result<Option<BootWarning>, BootCheckError> {
    let ttl: Duration = inputs.tenancy.lookup_cache_ttl.into();
    if ttl.is_zero() {
        return Ok(None);
    }
    let negative: Duration = inputs.tenancy.lookup_cache_negative_ttl.into();
    if ttl > MAX_TTL || negative > MAX_NEGATIVE_TTL {
        return Err(BootCheckError::LookupCacheTtlInvalid);
    }
    let warning = check_store(inputs)?;
    if inputs.config.app.key.as_deref().is_none_or(str::is_empty) {
        return Err(BootCheckError::LookupCacheKeyMissing);
    }
    if !inputs.repository_fences_lookups {
        return Err(BootCheckError::LookupCacheRepositoryUnfenced);
    }
    Ok(warning)
}

/// Only a store that every process shares and that keeps tenants apart from each other's
/// values is accepted: Redis, and memory where one process is the whole application.
///
/// The check reads the configuration. A driver registered under the name `redis` or `memory`,
/// or a store added to the `CacheManager` by code, replaces the built-in one unseen.
fn check_store(inputs: &BootInputs<'_>) -> Result<Option<BootWarning>, BootCheckError> {
    let config = inputs.config;
    let name = inputs
        .tenancy
        .lookup_cache_store
        .as_deref()
        .unwrap_or(&config.cache.default);
    match config.cache.stores.get(name) {
        Some(StoreConfig::Redis(_)) => Ok(None),
        Some(StoreConfig::Memory) if is_dev_environment(&config.app.env) => {
            Ok(Some(BootWarning::LookupCacheProcessLocal))
        }
        _ => Err(BootCheckError::LookupCacheStoreRefused {
            store: name.to_owned(),
        }),
    }
}
