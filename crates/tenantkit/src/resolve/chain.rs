//! [`ResolverChain`]: resolvers in priority order, what to do when several match, and the
//! authorizer gate.

use std::sync::Arc;

use laravel::http::Request;

use super::{Resolution, Resolver};
use crate::authorize::{Authorization, Authorizer};
use crate::error::TenancyError;
use crate::gate::is_deleted;

/// What a [`ResolverChain`] does when more than one resolver matches.
///
/// More modes may be added in a minor release, so a `match` on it needs a wildcard arm.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum ChainMode {
    /// Run every resolver. Two different tenants are [`TenancyError::AmbiguousTenant`] (400);
    /// the same tenant twice is fine.
    #[default]
    Strict,
    /// The first resolver that matches wins and the others do not run. A chain with an untrusted
    /// resolver always behaves as [`Strict`](Self::Strict).
    FirstMatch,
}

/// A resolver of a chain, with its trust read once.
pub(super) struct Entry {
    pub(super) resolver: Arc<dyn Resolver>,
    pub(super) trusted: bool,
}

impl Entry {
    pub(super) fn new(resolver: Arc<dyn Resolver>) -> Self {
        let trusted = resolver.trusted();
        Self { resolver, trusted }
    }
}

/// What a resolver found, and whether its source can be forged.
struct Matched {
    resolution: Resolution,
    trusted: bool,
}

/// Resolvers in priority order, with the authorizer that guards the untrusted ones.
///
/// # Fails closed
///
/// A chain with a resolver that is not [`trusted`](Resolver::trusted) needs an
/// [`Authorizer`], so a header or a path a client controls can never pick a tenant by itself:
/// [`resolve`](Self::resolve) returns such a tenant only after the authorizer allowed it. A
/// tenant is *trusted* when at least one of the resolvers that named it is trusted. Two
/// resolvers that name different tenants make the request ambiguous
/// ([`TenancyError::AmbiguousTenant`], 400) before anything is authorized. The chain never
/// decides that a request is central, and "no match" is `Ok(None)`, which
/// [`Identification`](crate::Identification) turns into a 404.
///
/// A resolver error propagates at once: a failed lookup is never turned into "no match".
pub struct ResolverChain {
    pub(super) resolvers: Vec<Entry>,
    pub(super) mode: ChainMode,
    pub(super) authorizer: Option<Arc<dyn Authorizer>>,
    pub(super) authorize_trusted: bool,
    pub(super) unauthorized_in_dev: bool,
}

impl std::fmt::Debug for ResolverChain {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let resolvers: Vec<_> = self
            .resolvers
            .iter()
            .map(|entry| entry.resolver.name())
            .collect();
        f.debug_struct("ResolverChain")
            .field("resolvers", &resolvers)
            .field("mode", &self.mode)
            .field("authorizer", &self.authorizer.is_some())
            .field("authorize_trusted", &self.authorize_trusted)
            .finish()
    }
}

impl ResolverChain {
    /// A chain of trusted resolvers, all of priority 0, in [`ChainMode::Strict`] mode. For
    /// priorities and untrusted resolvers see [`builder`](Self::builder).
    ///
    /// # Errors
    ///
    /// [`TenancyError::Config`] for an empty list (nothing could ever match, so every non-central
    /// host would be a 404) and [`TenancyError::Unsupported`] for a resolver that is not
    /// [`trusted`](Resolver::trusted).
    pub fn try_new(resolvers: Vec<Arc<dyn Resolver>>) -> Result<Self, TenancyError> {
        resolvers
            .into_iter()
            .fold(Self::builder(), |chain, resolver| {
                chain.resolver(resolver, 0)
            })
            .build()
    }

    /// The same chain in another mode. A chain with an untrusted resolver stays
    /// [`ChainMode::Strict`].
    #[must_use]
    pub fn with_mode(mut self, mode: ChainMode) -> Self {
        self.mode = mode;
        self
    }

    /// The tenant of `request`, per the mode, **authorized** where it has to be. Its status is
    /// the caller's to judge, except for a `deleted` tenant: one that an untrusted resolver
    /// named counts as no match, and one that needs authorization is `Ok(None)` without asking.
    ///
    /// The authorizer runs in the context of the caller:
    /// [`identify_tenant`](crate::identify_tenant) calls this in central context.
    ///
    /// # Errors
    ///
    /// * The first error of a resolver or of the authorizer.
    /// * [`TenancyError::AmbiguousTenant`] when two resolvers return different tenants.
    /// * [`TenancyError::Forbidden`] and [`TenancyError::Unauthenticated`] when the authorizer
    ///   says so.
    pub async fn resolve(&self, request: &mut Request) -> Result<Option<Resolution>, TenancyError> {
        match self.find(request).await? {
            Some(matched) => self.authorize(request, matched).await,
            None => Ok(None),
        }
    }

    async fn find(&self, request: &Request) -> Result<Option<Matched>, TenancyError> {
        // `with_mode` can ask for first-match after `build`: a header must still never win.
        let first_match =
            self.mode == ChainMode::FirstMatch && self.resolvers.iter().all(|entry| entry.trusted);
        let mut matches = Vec::new();
        for entry in &self.resolvers {
            let Some(resolution) = entry.resolver.resolve(request).await? else {
                continue;
            };
            // A deleted tenant that a client claims is an unknown id: it cannot disagree with
            // another source either.
            if !entry.trusted && is_deleted(&resolution.tenant) {
                continue;
            }
            matches.push(Matched {
                resolution,
                trusted: entry.trusted,
            });
            if first_match {
                break;
            }
        }
        agree(matches)
    }

    /// The gate. Nothing that needs authorization leaves the chain without `Allow`.
    async fn authorize(
        &self,
        request: &mut Request,
        matched: Matched,
    ) -> Result<Option<Resolution>, TenancyError> {
        let Matched {
            resolution,
            trusted,
        } = matched;
        if trusted && !self.authorize_trusted {
            return Ok(Some(resolution));
        }
        let Some(authorizer) = &self.authorizer else {
            // Only `allow_unauthorized_untrusted_resolvers_in_dev` builds such a chain.
            return match self.unauthorized_in_dev {
                true => Ok(Some(resolution)),
                false => Err(TenancyError::Forbidden),
            };
        };
        // Indistinguishable from an unknown id, for members too.
        if is_deleted(&resolution.tenant) {
            return Ok(None);
        }
        match authorizer.authorize(request, &resolution.tenant).await? {
            Authorization::Allow => Ok(Some(resolution)),
            Authorization::Deny => Err(TenancyError::Forbidden),
            Authorization::Unauthenticated => Err(TenancyError::Unauthenticated),
        }
    }
}

/// The single tenant all `matches` agree on; two different tenants are ambiguous. The record of
/// the first trusted resolver is kept, so that an untrusted one never supplies the tenant that a
/// trusted one also found.
fn agree(matches: Vec<Matched>) -> Result<Option<Matched>, TenancyError> {
    let disagree = matches.iter().any(|other| {
        matches
            .first()
            .is_some_and(|first| first.resolution.tenant.id != other.resolution.tenant.id)
    });
    if disagree {
        return Err(TenancyError::AmbiguousTenant {
            sources: matches.iter().map(|m| m.resolution.source).collect(),
        });
    }
    let chosen = matches.iter().position(|m| m.trusted).unwrap_or(0);
    Ok(matches.into_iter().nth(chosen))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]
    use std::sync::{Arc, Mutex};

    use super::{ChainMode, ResolverChain};
    use crate::error::TenancyError;
    use crate::resolve::testing::request;
    use crate::resolve::{Resolution, Resolver};
    use crate::tenant::Tenant;
    use crate::util::BoxFuture;

    #[derive(Clone, Copy)]
    enum Outcome {
        Nothing,
        Tenant(&'static str),
        Fails,
    }

    struct Fake {
        name: &'static str,
        trusted: bool,
        outcome: Outcome,
        log: Arc<Mutex<Vec<&'static str>>>,
    }

    impl Resolver for Fake {
        fn name(&self) -> &'static str {
            self.name
        }

        fn trusted(&self) -> bool {
            self.trusted
        }

        fn resolve<'a>(
            &'a self,
            _request: &'a laravel::http::Request,
        ) -> BoxFuture<'a, Result<Option<Resolution>, TenancyError>> {
            Box::pin(async move {
                self.log.lock().unwrap().push(self.name);
                match self.outcome {
                    Outcome::Nothing => Ok(None),
                    Outcome::Tenant(id) => Ok(Some(Resolution {
                        tenant: Tenant::for_tests(id),
                        source: self.name,
                    })),
                    Outcome::Fails => Err(TenancyError::Database("down".to_owned())),
                }
            })
        }
    }

    fn fake(
        name: &'static str,
        outcome: Outcome,
        log: &Arc<Mutex<Vec<&'static str>>>,
    ) -> Arc<dyn Resolver> {
        Arc::new(Fake {
            name,
            trusted: true,
            outcome,
            log: Arc::clone(log),
        })
    }

    fn log() -> Arc<Mutex<Vec<&'static str>>> {
        Arc::default()
    }

    async fn resolve(chain: &ResolverChain) -> Result<Option<Resolution>, TenancyError> {
        chain.resolve(&mut request("acme.app.test")).await
    }

    #[test]
    fn rejects_an_untrusted_resolver() {
        let log = log();
        let untrusted: Arc<dyn Resolver> = Arc::new(Fake {
            name: "header",
            trusted: false,
            outcome: Outcome::Nothing,
            log: Arc::clone(&log),
        });
        let outcome = ResolverChain::try_new(vec![fake("a", Outcome::Nothing, &log), untrusted]);
        assert!(
            matches!(outcome, Err(TenancyError::Unsupported(_))),
            "{outcome:?}"
        );
    }

    #[test]
    fn rejects_an_empty_chain() {
        let outcome = ResolverChain::try_new(Vec::new());
        assert!(
            matches!(outcome, Err(TenancyError::Config(_))),
            "{outcome:?}"
        );
    }

    #[tokio::test]
    async fn first_match_stops_at_the_first_some() {
        let log = log();
        let chain = ResolverChain::try_new(vec![
            fake("none", Outcome::Nothing, &log),
            fake("one", Outcome::Tenant("acme"), &log),
            fake("two", Outcome::Tenant("globex"), &log),
        ])
        .unwrap()
        .with_mode(ChainMode::FirstMatch);
        let found = resolve(&chain).await.unwrap().unwrap();
        assert_eq!(found.tenant.id.as_str(), "acme");
        assert_eq!(found.source, "one");
        assert_eq!(*log.lock().unwrap(), ["none", "one"]);
    }

    #[tokio::test]
    async fn strict_returns_ambiguous_when_two_resolvers_disagree() {
        let log = log();
        let chain = ResolverChain::try_new(vec![
            fake("one", Outcome::Tenant("acme"), &log),
            fake("two", Outcome::Tenant("globex"), &log),
        ])
        .unwrap();
        let outcome = resolve(&chain).await;
        match outcome {
            Err(TenancyError::AmbiguousTenant { sources }) => {
                assert_eq!(sources, ["one", "two"]);
            }
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test]
    async fn strict_accepts_agreeing_resolvers() {
        let log = log();
        let chain = ResolverChain::try_new(vec![
            fake("one", Outcome::Tenant("acme"), &log),
            fake("none", Outcome::Nothing, &log),
            fake("two", Outcome::Tenant("acme"), &log),
        ])
        .unwrap();
        let found = resolve(&chain).await.unwrap().unwrap();
        assert_eq!(found.tenant.id.as_str(), "acme");
        assert_eq!(found.source, "one");
        assert_eq!(
            *log.lock().unwrap(),
            ["one", "none", "two"],
            "strict runs all"
        );
    }

    #[tokio::test]
    async fn strict_with_all_none_is_none() {
        let log = log();
        let chain = ResolverChain::try_new(vec![
            fake("one", Outcome::Nothing, &log),
            fake("two", Outcome::Nothing, &log),
        ])
        .unwrap();
        assert!(resolve(&chain).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn a_resolver_error_propagates_even_after_a_match() {
        let log = log();
        let chain = ResolverChain::try_new(vec![
            fake("one", Outcome::Tenant("acme"), &log),
            fake("two", Outcome::Fails, &log),
        ])
        .unwrap();
        let outcome = resolve(&chain).await;
        assert!(
            matches!(outcome, Err(TenancyError::Database(_))),
            "{outcome:?}"
        );

        let first_match = ResolverChain::try_new(vec![
            fake("none", Outcome::Nothing, &log),
            fake("two", Outcome::Fails, &log),
            fake("one", Outcome::Tenant("acme"), &log),
        ])
        .unwrap()
        .with_mode(ChainMode::FirstMatch);
        let outcome = resolve(&first_match).await;
        assert!(
            matches!(outcome, Err(TenancyError::Database(_))),
            "{outcome:?}"
        );
    }

    #[tokio::test]
    async fn resolvers_run_in_order() {
        let log = log();
        let chain = ResolverChain::try_new(vec![
            fake("first", Outcome::Nothing, &log),
            fake("second", Outcome::Nothing, &log),
            fake("third", Outcome::Nothing, &log),
        ])
        .unwrap();
        resolve(&chain).await.unwrap();
        assert_eq!(*log.lock().unwrap(), ["first", "second", "third"]);
    }

    #[test]
    fn the_default_mode_is_strict() {
        assert_eq!(ChainMode::default(), ChainMode::Strict);
    }
}
