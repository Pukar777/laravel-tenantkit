//! The lookup cache's part of the provider: the repository that fences it and the lookups of
//! identification and the host gate. With `TENANCY_LOOKUP_CACHE_TTL=0`, the default, no cache store is touched
//! and both are the plain SQL repository.

use std::sync::Arc;

use laravel::cache::CacheManager;
use laravel::config::Config;
use laravel::container::{Container, Registrar};

use super::{central_name, tenancy_config};
use crate::error::TenancyError;
use crate::repository::{
    CachedLookup, Direct, FencedRepository, Lookup, LookupStore, SqlTenantRepository,
    TenantRepository,
};

/// Whether `TENANCY_LOOKUP_CACHE_TTL` is above 0.
pub(super) fn is_on(config: &Config) -> Result<bool, TenancyError> {
    Ok(!tenancy_config(config)?.lookup_cache_ttl.is_zero())
}

/// The store of the cache, built once. Only asked for while the cache is on.
async fn build_store(app: &Container) -> Result<LookupStore, TenancyError> {
    let config = app.config();
    let tenancy = tenancy_config(config)?;
    let name = tenancy
        .lookup_cache_store
        .as_deref()
        .unwrap_or(&config.cache.default);
    // The framework's error is not echoed: it may describe the store's configuration.
    let cache = app
        .resolve::<CacheManager>()
        .await?
        .store(name)
        .map_err(|_| {
            TenancyError::Config(format!("the lookup cache store `{name}` is not available"))
        })?;
    Ok(LookupStore::new(
        cache,
        tenancy.lookup_cache_ttl.into(),
        tenancy.lookup_cache_negative_ttl.into(),
    ))
}

async fn build_repository(app: &Container) -> Result<Arc<dyn TenantRepository>, TenancyError> {
    let central = central_name(app.config())?;
    let repository = Arc::new(SqlTenantRepository::new(central.clone()));
    if !is_on(app.config())? {
        return Ok(repository);
    }
    let store = app.resolve::<LookupStore>().await?;
    Ok(Arc::new(FencedRepository::new(
        repository,
        LookupStore::clone(&store),
        central,
    )))
}

pub(super) fn register(app: &mut Registrar) {
    app.singleton(|app| async move { Ok(build_store(&app).await?) });
    app.singleton_as::<dyn TenantRepository, _, _>(|app| async move {
        Ok(build_repository(&app).await?)
    });
}

/// What identification and the host gate look tenants up with: the cache over `repository` while
/// it is on.
pub(super) async fn identification(
    app: &Container,
    repository: Arc<dyn TenantRepository>,
) -> Result<Arc<dyn Lookup>, TenancyError> {
    // A repository that does not fence would leave its writes in the cache. Boot refuses it;
    // should one be bound later, it is simply not cached.
    if !is_on(app.config())? || !repository.fences_lookups() {
        return Ok(Arc::new(Direct(repository)));
    }
    let store = app.resolve::<LookupStore>().await?;
    Ok(Arc::new(CachedLookup::new(
        repository,
        LookupStore::clone(&store),
        central_name(app.config())?,
    )))
}

/// For the boot check: whether the bound repository fences the cache. A repository that cannot
/// be built is left to the checks of the store and to the one that builds it.
pub(super) async fn repository_fences(app: &Container) -> bool {
    if !matches!(is_on(app.config()), Ok(true)) {
        return false;
    }
    app.resolve::<dyn TenantRepository>()
        .await
        .map_or(true, |repository| repository.fences_lookups())
}
