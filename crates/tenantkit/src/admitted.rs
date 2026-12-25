//! The mark the host gate leaves on a request it let through.
//!
//! Only this crate can name or build it, so a request that carries it did pass the gate.
//! Identification refuses a request without it, or with another host than it names; the host
//! resolvers may reuse the tenant it holds, for a moment.

// Without a driver there is no gate, so nothing makes or reads the mark.
#![cfg_attr(
    not(any(feature = "postgres", feature = "mysql", feature = "sqlite")),
    allow(dead_code)
)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use laravel::http::Request;

use crate::domain::DomainName;
use crate::tenant::Tenant;

/// How long the tenant the gate found is reused instead of looked up again. A request can sit in
/// middleware between the gate and identification, and a status must not go stale with it.
const MAX_AGE: Duration = Duration::from_secs(1);

/// A host that passed the gate.
#[derive(Clone)]
pub(crate) struct Admitted {
    host: DomainName,
    /// The tenant the host belongs to; `None` for a central or a shared host.
    tenant: Option<Arc<Tenant>>,
    /// When the registry was asked.
    at: Instant,
}

impl Admitted {
    pub(crate) fn new(host: DomainName, tenant: Option<Tenant>, at: Instant) -> Self {
        Self {
            host,
            tenant: tenant.map(Arc::new),
            at,
        }
    }

    /// The mark of `request`, if the gate let it through.
    pub(crate) fn of(request: &Request) -> Option<&Self> {
        request.extension::<Self>()
    }

    /// The host that was admitted.
    pub(crate) fn host(&self) -> &DomainName {
        &self.host
    }

    /// The tenant the gate found for `host`, while that answer is still fresh.
    pub(crate) fn answer(request: &Request, host: &DomainName) -> Option<Tenant> {
        let mark = Self::of(request)?;
        if mark.host != *host || mark.at.elapsed() >= MAX_AGE {
            return None;
        }
        mark.tenant.as_deref().cloned()
    }
}
