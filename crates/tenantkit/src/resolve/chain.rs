//! [`ResolverChain`]: an ordered list of trusted resolvers and what to do when several match.

use std::sync::Arc;

use laravel::http::Request;

use super::{Resolution, Resolver};
use crate::error::TenancyError;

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
    /// The first resolver that matches wins and the others do not run.
    FirstMatch,
}

/// Trusted resolvers, run in order.
///
/// # Fails closed
///
/// [`try_new`](Self::try_new) refuses an empty chain and any resolver that is not
/// [`trusted`](Resolver::trusted), so a header or token a client controls can never pick a
/// tenant. Two resolvers that name different tenants make the request ambiguous
/// ([`TenancyError::AmbiguousTenant`], 400) in the default [`ChainMode::Strict`] mode. The chain
/// never decides that a request is central, and "no match" is `Ok(None)`, which
/// [`Identification`](crate::Identification) turns into a 404.
///
/// A resolver error propagates at once in both modes: a failed lookup is never turned into
/// "no match".
pub struct ResolverChain {
    resolvers: Vec<Arc<dyn Resolver>>,
    mode: ChainMode,
}

impl std::fmt::Debug for ResolverChain {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ResolverChain")
            .field(
                "resolvers",
                &self.resolvers.iter().map(|r| r.name()).collect::<Vec<_>>(),
            )
            .field("mode", &self.mode)
            .finish()
    }
}

impl ResolverChain {
    /// A chain in [`ChainMode::Strict`] mode.
    ///
    /// # Errors
    ///
    /// [`TenancyError::Config`] for an empty list (nothing could ever match, so every non-central
    /// host would be a 404) and [`TenancyError::Unsupported`] for a resolver that is not
    /// [`trusted`](Resolver::trusted): 0.1 has no authorizer gate for untrusted sources.
    pub fn try_new(resolvers: Vec<Arc<dyn Resolver>>) -> Result<Self, TenancyError> {
        if resolvers.is_empty() {
            return Err(TenancyError::Config(
                "the resolver chain is empty; add at least one resolver".to_owned(),
            ));
        }
        if let Some(untrusted) = resolvers.iter().find(|resolver| !resolver.trusted()) {
            return Err(TenancyError::Unsupported(format!(
                "the `{}` resolver is not trusted and needs the identification gate, which is not \
                 available yet",
                untrusted.name()
            )));
        }
        Ok(Self {
            resolvers,
            mode: ChainMode::default(),
        })
    }

    /// The same chain in another mode.
    #[must_use]
    pub fn with_mode(mut self, mode: ChainMode) -> Self {
        self.mode = mode;
        self
    }

    /// The tenant of `request`, per the mode.
    ///
    /// # Errors
    ///
    /// The first error of a resolver, or [`TenancyError::AmbiguousTenant`] in
    /// [`ChainMode::Strict`] when two resolvers return different tenants.
    pub async fn resolve(&self, request: &Request) -> Result<Option<Resolution>, TenancyError> {
        let mut matches: Vec<Resolution> = Vec::new();
        for resolver in &self.resolvers {
            let Some(resolution) = resolver.resolve(request).await? else {
                continue;
            };
            if self.mode == ChainMode::FirstMatch {
                return Ok(Some(resolution));
            }
            matches.push(resolution);
        }
        agree(matches)
    }
}

/// The single tenant all `matches` agree on, the first one found; two different tenants are
/// ambiguous.
fn agree(matches: Vec<Resolution>) -> Result<Option<Resolution>, TenancyError> {
    let disagree = matches.iter().any(|other| {
        matches
            .first()
            .is_some_and(|first| first.tenant.id != other.tenant.id)
    });
    if disagree {
        return Err(TenancyError::AmbiguousTenant {
            sources: matches.iter().map(|resolution| resolution.source).collect(),
        });
    }
    Ok(matches.into_iter().next())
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
        chain.resolve(&request("acme.app.test")).await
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
