//! [`HeaderResolver`]: the tenant id in a request header, `X-Tenant` by default.

use std::sync::Arc;

use laravel::axum::http::HeaderName;
use laravel::http::Request;

use super::{Resolution, Resolver, lookup};
use crate::error::TenancyError;
use crate::id::TenantId;
use crate::repository::{Direct, Lookup, TenantRepository};
use crate::util::BoxFuture;

/// The name of this resolver in [`Resolution::source`].
const NAME: &str = "header";

/// Resolves a tenant from a request header that holds its id.
///
/// **Untrusted**: the client writes the header, so a [`ResolverChain`](crate::ResolverChain)
/// takes this resolver only together with an [`Authorizer`](crate::Authorizer).
///
/// * The header name is matched without regard to case.
/// * A value that is not a valid [`TenantId`] (empty, not ASCII, a comma-joined list, ...), or
///   an id that no tenant has, is `Ok(None)`. The value is never logged or echoed.
/// * A request with the header **twice**, even with the same value, is
///   [`TenancyError::AmbiguousTenant`] (400): which line a proxy or a server reads is not
///   something to guess.
pub struct HeaderResolver {
    repo: Arc<dyn Lookup>,
    name: HeaderName,
}

impl HeaderResolver {
    /// The header used by default.
    pub const DEFAULT_HEADER: &'static str = "x-tenant";

    /// A resolver over `repo` for the header `name`.
    ///
    /// # Errors
    ///
    /// [`TenancyError::Config`] when `name` is not a valid header name. The text does not repeat
    /// it.
    pub fn try_new(repo: Arc<dyn TenantRepository>, name: &str) -> Result<Self, TenancyError> {
        Self::over(Arc::new(Direct(repo)), name)
    }

    /// A resolver over the provider's lookups, which may be cached.
    pub(crate) fn over(repo: Arc<dyn Lookup>, name: &str) -> Result<Self, TenancyError> {
        let name = HeaderName::from_bytes(name.as_bytes()).map_err(|_| {
            TenancyError::Config(
                "the header resolver needs a valid HTTP header name, such as x-tenant".to_owned(),
            )
        })?;
        Ok(Self { repo, name })
    }

    /// The id the header names, if it names one.
    fn claimed(&self, request: &Request) -> Result<Option<TenantId>, TenancyError> {
        // Every line: `Request::header` returns only the first one.
        let mut values = request.headers().get_all(&self.name).iter();
        let Some(value) = values.next() else {
            return Ok(None);
        };
        if values.next().is_some() {
            return Err(TenancyError::AmbiguousTenant {
                sources: vec![NAME],
            });
        }
        Ok(value
            .to_str()
            .ok()
            .and_then(|value| TenantId::parse(value).ok()))
    }
}

impl Resolver for HeaderResolver {
    fn name(&self) -> &'static str {
        NAME
    }

    fn trusted(&self) -> bool {
        false
    }

    fn resolve<'a>(
        &'a self,
        request: &'a Request,
    ) -> BoxFuture<'a, Result<Option<Resolution>, TenancyError>> {
        let claimed = self.claimed(request);
        Box::pin(async move {
            match claimed? {
                Some(id) => lookup(self.repo.as_ref(), id, NAME).await,
                None => Ok(None),
            }
        })
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]
    use std::sync::Arc;

    use laravel::axum::http::HeaderValue;
    use laravel::http::Request;

    use super::HeaderResolver;
    use crate::error::TenancyError;
    use crate::resolve::testing::{FakeRepository, request};
    use crate::resolve::{Resolution, Resolver};
    use crate::status::TenantStatus;

    fn resolver(repo: FakeRepository) -> HeaderResolver {
        HeaderResolver::try_new(Arc::new(repo), HeaderResolver::DEFAULT_HEADER).unwrap()
    }

    fn registry() -> FakeRepository {
        FakeRepository::default().with_tenant("acme", TenantStatus::Ready)
    }

    fn with_header(values: &[&[u8]]) -> Request {
        let mut request = request("api.example.test");
        for value in values {
            let value = HeaderValue::from_bytes(value).unwrap();
            request.headers_mut().append("x-tenant", value);
        }
        request
    }

    async fn resolve(
        repo: FakeRepository,
        values: &[&[u8]],
    ) -> Result<Option<Resolution>, TenancyError> {
        resolver(repo).resolve(&with_header(values)).await
    }

    #[tokio::test]
    async fn one_valid_value_is_the_tenant() {
        let found = resolve(registry(), &[b"acme"]).await.unwrap().unwrap();
        assert_eq!(found.tenant.id.as_str(), "acme");
        assert_eq!(found.source, "header");
        assert!(!resolver(registry()).trusted());
    }

    #[tokio::test]
    async fn an_absent_invalid_or_unknown_value_is_none_without_a_lookup() {
        // A repository that fails on every call: an invalid value never reaches it.
        let invalid: [&[u8]; 8] = [
            b"",
            b"Acme",
            b"acme,globex",
            b"acm\xc3\xa9",
            b"\xff\xfe",
            b"ac me",
            b" acme",
            b"acme.app.test",
        ];
        for value in invalid {
            let outcome = resolve(FakeRepository::failing(), &[value]).await;
            assert!(matches!(outcome, Ok(None)), "{value:?}: {outcome:?}");
        }
        let outcome = resolve(FakeRepository::failing(), &[]).await;
        assert!(matches!(outcome, Ok(None)), "{outcome:?}");
        assert!(resolve(registry(), &[b"nope"]).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn two_lines_are_ambiguous_whatever_they_say() {
        let cases: [[&[u8]; 2]; 3] = [
            [b"acme", b"acme"],
            [b"acme", b"globex"],
            [b"Not Valid", b"acme"],
        ];
        for values in cases {
            let outcome = resolve(FakeRepository::failing(), &values).await;
            assert!(
                matches!(outcome, Err(TenancyError::AmbiguousTenant { ref sources })
                    if sources == &["header"]),
                "{outcome:?}"
            );
        }
    }

    #[tokio::test]
    async fn a_failing_lookup_is_an_error_not_a_miss() {
        let outcome = resolve(FakeRepository::failing(), &[b"acme"]).await;
        assert!(
            matches!(outcome, Err(TenancyError::Database(_))),
            "{outcome:?}"
        );
    }

    #[tokio::test]
    async fn a_repository_that_answers_for_another_tenant_is_an_error() {
        let outcome = resolve(FakeRepository::lying_with("globex"), &[b"acme"]).await;
        assert!(
            matches!(outcome, Err(TenancyError::Database(_))),
            "{outcome:?}"
        );
    }

    #[test]
    fn a_bad_header_name_is_a_config_error_without_echo() {
        for name in ["", "x tenant", "x-tenant:", "sécret"] {
            let outcome = HeaderResolver::try_new(Arc::new(registry()), name);
            let Err(TenancyError::Config(text)) = outcome.map(|_| ()) else {
                panic!("{name}: accepted");
            };
            assert!(name.is_empty() || !text.contains(name), "{text}");
        }
    }
}
