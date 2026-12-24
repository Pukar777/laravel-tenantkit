//! [`ResolverChainBuilder`]: priorities, the authorizer and the rules an untrusted chain obeys.

use std::sync::Arc;

use laravel::config::app::Environment;

use super::chain::Entry;
use super::{ChainMode, Resolver, ResolverChain};
use crate::authorize::Authorizer;
use crate::error::TenancyError;

/// Builds a [`ResolverChain`]; start with [`ResolverChain::builder`].
///
/// ```no_run
/// # #[cfg(any(feature = "postgres", feature = "sqlite"))]
/// # fn chain(
/// #     repo: std::sync::Arc<dyn tenantkit::TenantRepository>,
/// #     hosts: std::sync::Arc<tenantkit::HostPolicy>,
/// #     members: std::sync::Arc<dyn tenantkit::Authorizer>,
/// # ) -> Result<tenantkit::ResolverChain, tenantkit::TenancyError> {
/// use std::sync::Arc;
/// use tenantkit::{HeaderResolver, ResolverChain, SubdomainResolver};
///
/// ResolverChain::builder()
///     .resolver(Arc::new(SubdomainResolver::new(repo.clone(), hosts)), 0)
///     .resolver(Arc::new(HeaderResolver::try_new(repo, "x-tenant")?), 10)
///     .authorizer(members)
///     .build()
/// # }
/// ```
#[derive(Default)]
#[must_use = "a builder does nothing until `build` is called"]
pub struct ResolverChainBuilder {
    resolvers: Vec<(i32, Arc<dyn Resolver>)>,
    mode: ChainMode,
    authorizer: Option<Arc<dyn Authorizer>>,
    authorize_trusted: bool,
    unauthorized_in_dev: bool,
}

impl std::fmt::Debug for ResolverChainBuilder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let resolvers: Vec<_> = self
            .resolvers
            .iter()
            .map(|(priority, resolver)| (resolver.name(), *priority))
            .collect();
        f.debug_struct("ResolverChainBuilder")
            .field("resolvers", &resolvers)
            .field("mode", &self.mode)
            .field("authorizer", &self.authorizer.is_some())
            .field("authorize_trusted", &self.authorize_trusted)
            .field("unauthorized_in_dev", &self.unauthorized_in_dev)
            .finish()
    }
}

impl ResolverChain {
    /// An empty builder, in [`ChainMode::Strict`] mode and without an authorizer.
    pub fn builder() -> ResolverChainBuilder {
        ResolverChainBuilder::default()
    }
}

impl ResolverChainBuilder {
    /// Adds a resolver. A lower `priority` runs first; equal priorities run in the order they
    /// were added.
    pub fn resolver(mut self, resolver: Arc<dyn Resolver>, priority: i32) -> Self {
        self.resolvers.push((priority, resolver));
        self
    }

    /// The gate every claim of an untrusted resolver must pass.
    pub fn authorizer(mut self, authorizer: Arc<dyn Authorizer>) -> Self {
        self.authorizer = Some(authorizer);
        self
    }

    /// What to do when several resolvers match. [`ChainMode::FirstMatch`] is refused with an
    /// untrusted resolver.
    pub fn mode(mut self, mode: ChainMode) -> Self {
        self.mode = mode;
        self
    }

    /// Asks the authorizer for tenants a trusted resolver named too, not only for claims.
    pub fn authorize_trusted_resolutions(mut self) -> Self {
        self.authorize_trusted = true;
        self
    }

    /// **For local development and tests only.** Lets the chain have untrusted resolvers without
    /// an authorizer: every claim is then allowed. With an authorizer it changes nothing.
    ///
    /// # Errors
    ///
    /// [`TenancyError::Config`] unless `environment` is [`Environment::Local`] or
    /// [`Environment::Testing`].
    pub fn allow_unauthorized_untrusted_resolvers_in_dev(
        mut self,
        environment: &Environment,
    ) -> Result<Self, TenancyError> {
        if !matches!(environment, Environment::Local | Environment::Testing) {
            return Err(TenancyError::Config(
                "unauthorized untrusted resolvers are only for the local and testing environments"
                    .to_owned(),
            ));
        }
        self.unauthorized_in_dev = true;
        Ok(self)
    }

    /// The chain.
    ///
    /// # Errors
    ///
    /// * [`TenancyError::Config`] for a chain without resolvers, for
    ///   [`authorize_trusted_resolutions`](Self::authorize_trusted_resolutions) without an
    ///   authorizer, and for [`ChainMode::FirstMatch`] with an untrusted resolver.
    /// * [`TenancyError::Unsupported`] for an untrusted resolver without an authorizer.
    pub fn build(mut self) -> Result<ResolverChain, TenancyError> {
        if self.resolvers.is_empty() {
            return Err(TenancyError::Config(
                "the resolver chain is empty; add at least one resolver".to_owned(),
            ));
        }
        // A stable sort: equal priorities keep the order they were added in.
        self.resolvers.sort_by_key(|(priority, _)| *priority);
        let entries: Vec<Entry> = self
            .resolvers
            .iter()
            .map(|(_, resolver)| Entry::new(resolver.clone()))
            .collect();
        self.check(entries.iter().find(|entry| !entry.trusted))?;
        Ok(ResolverChain {
            resolvers: entries,
            mode: self.mode,
            authorizer: self.authorizer,
            authorize_trusted: self.authorize_trusted,
            unauthorized_in_dev: self.unauthorized_in_dev,
        })
    }

    fn check(&self, untrusted: Option<&Entry>) -> Result<(), TenancyError> {
        if let Some(entry) = untrusted {
            let name = entry.resolver.name();
            if self.authorizer.is_none() && !self.unauthorized_in_dev {
                return Err(TenancyError::Unsupported(format!(
                    "the `{name}` resolver is not trusted and needs an authorizer; build the \
                     chain with ResolverChain::builder().authorizer(..)"
                )));
            }
            if self.mode == ChainMode::FirstMatch {
                return Err(TenancyError::Config(format!(
                    "the first-match mode cannot be used with the untrusted `{name}` resolver: it \
                     could win over the host"
                )));
            }
        }
        if self.authorize_trusted && self.authorizer.is_none() {
            return Err(TenancyError::Config(
                "authorize_trusted_resolutions() needs an authorizer".to_owned(),
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
