//! The gate of the chain, with fake resolvers and authorizers.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use laravel::config::app::Environment;
use laravel::http::Request;

use crate::authorize::{Authorization, Authorizer};
use crate::error::TenancyError;
use crate::resolve::testing::request;
use crate::resolve::{ChainMode, Resolution, Resolver, ResolverChain};
use crate::status::TenantStatus;
use crate::tenant::Tenant;
use crate::util::BoxFuture;

struct Fake {
    name: &'static str,
    trusted: bool,
    status: TenantStatus,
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
        _request: &'a Request,
    ) -> BoxFuture<'a, Result<Option<Resolution>, TenancyError>> {
        let mut tenant = Tenant::for_tests("acme");
        tenant.status = self.status;
        let source = self.name;
        Box::pin(async move { Ok(Some(Resolution { tenant, source })) })
    }
}

fn host(status: TenantStatus) -> Arc<dyn Resolver> {
    Arc::new(Fake {
        name: "host",
        trusted: true,
        status,
    })
}

fn header(status: TenantStatus) -> Arc<dyn Resolver> {
    Arc::new(Fake {
        name: "header",
        trusted: false,
        status,
    })
}

/// Gives a fixed answer, or fails, and counts its calls.
struct Gate {
    answer: Option<Authorization>,
    calls: AtomicUsize,
}

impl Authorizer for Gate {
    fn authorize<'a>(
        &'a self,
        _request: &'a mut Request,
        _tenant: &'a Tenant,
    ) -> BoxFuture<'a, Result<Authorization, TenancyError>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let answer = self.answer;
        Box::pin(async move { answer.ok_or_else(|| TenancyError::Database("down".to_owned())) })
    }
}

fn gate(answer: Option<Authorization>) -> Arc<Gate> {
    Arc::new(Gate {
        answer,
        calls: AtomicUsize::new(0),
    })
}

async fn resolve(chain: &ResolverChain) -> Result<Option<Resolution>, TenancyError> {
    chain.resolve(&mut request("api.example.test")).await
}

const READY: TenantStatus = TenantStatus::Ready;

#[tokio::test]
async fn an_untrusted_claim_needs_allow() {
    for (answer, expected) in [
        (Some(Authorization::Allow), "allowed"),
        (Some(Authorization::Deny), "forbidden"),
        (Some(Authorization::Unauthenticated), "unauthenticated"),
        (None, "database"),
    ] {
        let gate = gate(answer);
        let chain = ResolverChain::builder()
            .resolver(header(READY), 0)
            .authorizer(gate.clone())
            .build()
            .unwrap();
        let outcome = match resolve(&chain).await {
            Ok(Some(_)) => "allowed",
            Ok(None) => "none",
            Err(TenancyError::Forbidden) => "forbidden",
            Err(TenancyError::Unauthenticated) => "unauthenticated",
            Err(TenancyError::Database(_)) => "database",
            Err(_) => "other",
        };
        assert_eq!(outcome, expected);
        assert_eq!(gate.calls.load(Ordering::SeqCst), 1);
    }
}

#[tokio::test]
async fn a_trusted_resolution_is_authorized_only_with_the_opt_in() {
    // A header that agrees with the host does not make the host's tenant need a gate.
    let unasked = gate(Some(Authorization::Deny));
    let chain = ResolverChain::builder()
        .resolver(header(READY), -1)
        .resolver(host(READY), 0)
        .authorizer(unasked.clone())
        .build()
        .unwrap();
    assert!(resolve(&chain).await.unwrap().is_some());
    assert_eq!(unasked.calls.load(Ordering::SeqCst), 0);

    let asked = gate(Some(Authorization::Deny));
    let chain = ResolverChain::builder()
        .resolver(host(READY), 0)
        .authorizer(asked.clone())
        .authorize_trusted_resolutions()
        .build()
        .unwrap();
    assert!(matches!(
        resolve(&chain).await,
        Err(TenancyError::Forbidden)
    ));
    assert_eq!(asked.calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn the_record_of_the_trusted_resolver_is_the_one_served() {
    let chain = ResolverChain::builder()
        .resolver(header(READY), -1)
        .resolver(host(TenantStatus::Suspended), 0)
        .authorizer(gate(Some(Authorization::Allow)))
        .build()
        .unwrap();

    let found = resolve(&chain).await.unwrap().unwrap();

    assert_eq!(found.source, "host");
    assert_eq!(found.tenant.status, TenantStatus::Suspended);
}

#[tokio::test]
async fn a_deleted_claim_is_none_without_asking_and_other_statuses_are_asked() {
    for status in TenantStatus::ALL {
        let gate = gate(Some(Authorization::Allow));
        let chain = ResolverChain::builder()
            .resolver(header(status), 0)
            .authorizer(gate.clone())
            .build()
            .unwrap();
        let found = resolve(&chain).await.unwrap();
        let deleted = status == TenantStatus::Deleted;
        assert_eq!(found.is_none(), deleted, "{status}");
        assert_eq!(gate.calls.load(Ordering::SeqCst), usize::from(!deleted));
    }
}

#[tokio::test]
async fn the_dev_opt_out_allows_claims_and_an_authorizer_still_wins_over_it() {
    let dev = || {
        ResolverChain::builder()
            .resolver(header(READY), 0)
            .allow_unauthorized_untrusted_resolvers_in_dev(&Environment::Local)
            .unwrap()
    };
    assert!(resolve(&dev().build().unwrap()).await.unwrap().is_some());

    let chain = dev()
        .authorizer(gate(Some(Authorization::Deny)))
        .build()
        .unwrap();
    assert!(matches!(
        resolve(&chain).await,
        Err(TenancyError::Forbidden)
    ));
}

#[test]
fn contradictory_builders_are_refused() {
    let opt_in = ResolverChain::builder()
        .resolver(host(READY), 0)
        .authorize_trusted_resolutions()
        .build();
    assert!(matches!(opt_in, Err(TenancyError::Config(_))), "{opt_in:?}");

    let first_match = ResolverChain::builder()
        .resolver(header(READY), 0)
        .authorizer(gate(Some(Authorization::Allow)))
        .mode(ChainMode::FirstMatch)
        .build();
    assert!(
        matches!(first_match, Err(TenancyError::Config(_))),
        "{first_match:?}"
    );

    let empty = ResolverChain::builder().build();
    assert!(matches!(empty, Err(TenancyError::Config(_))), "{empty:?}");
}
