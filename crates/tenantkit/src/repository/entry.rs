//! One cached answer, encrypted with the application key. An entry that fails any check is a
//! miss: the database is asked instead.

use std::time::Duration;

use laravel::time::Timestamp;
use serde::{Deserialize, Serialize};

use crate::id::TenantId;
use crate::status::{Strategy, TenantStatus};
use crate::tenant::Tenant;

const VERSION: u8 = 1;

/// Which lookup an entry answers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Kind {
    Id,
    Domain,
}

/// The question an entry must answer to be used.
#[derive(Clone, Copy)]
pub(crate) struct Asked<'a> {
    pub(crate) kind: Kind,
    /// The parsed tenant id or domain.
    pub(crate) value: &'a str,
    /// The token read before the database.
    pub(crate) token: &'a str,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    v: u8,
    token: String,
    kind: Kind,
    value: String,
    /// Milliseconds since the Unix epoch.
    expires_at: i64,
    /// `None` for "there is no such tenant".
    tenant: Option<Stored>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Stored {
    // Each is parsed by the type's own `Deserialize`, which accepts what its parser accepts.
    id: TenantId,
    status: TenantStatus,
    strategy: Strategy,
    data: serde_json::Value,
    created_at: String,
}

impl From<&Tenant> for Stored {
    fn from(tenant: &Tenant) -> Self {
        Self {
            id: tenant.id.clone(),
            status: tenant.status,
            strategy: tenant.strategy,
            data: tenant.data.clone(),
            created_at: tenant.created_at.to_string(),
        }
    }
}

impl Stored {
    fn into_tenant(self) -> Option<Tenant> {
        Some(Tenant {
            id: self.id,
            status: self.status,
            strategy: self.strategy,
            data: self.data,
            created_at: self.created_at.parse::<Timestamp>().ok()?,
        })
    }
}

/// The stored form of `tenant` as the answer to `asked`, good for `ttl`.
pub(crate) fn seal(
    asked: Asked<'_>,
    tenant: Option<&Tenant>,
    ttl: Duration,
) -> laravel::Result<String> {
    let lifetime = i64::try_from(ttl.as_millis()).unwrap_or(i64::MAX);
    let envelope = Envelope {
        v: VERSION,
        token: asked.token.to_owned(),
        kind: asked.kind,
        value: asked.value.to_owned(),
        expires_at: now().as_millisecond().saturating_add(lifetime),
        tenant: tenant.map(Stored::from),
    };
    laravel::crypt::encrypt(&envelope)
}

/// The answer `sealed` holds for `asked`: `Some(None)` is a cached "no such tenant", `None` is
/// a miss. The log never names the value.
pub(crate) fn open(sealed: &str, asked: Asked<'_>) -> Option<Option<Tenant>> {
    let Ok(envelope) = laravel::crypt::decrypt::<Envelope>(sealed) else {
        tracing::warn!("a tenant lookup cache entry could not be decrypted or read; ignoring it");
        return None;
    };
    accept(envelope, asked, now())
}

fn now() -> Timestamp {
    laravel::now().timestamp()
}

/// Every check of a decrypted entry. An entry under an older token is the normal case after a
/// write; anything else that does not fit is worth a warning.
fn accept(envelope: Envelope, asked: Asked<'_>, now: Timestamp) -> Option<Option<Tenant>> {
    if envelope.token != asked.token || envelope.expires_at <= now.as_millisecond() {
        return None;
    }
    let fits =
        envelope.v == VERSION && envelope.kind == asked.kind && envelope.value == asked.value;
    let answer = fits.then(|| match envelope.tenant {
        None => Some(None),
        Some(stored) => stored
            .into_tenant()
            .filter(|tenant| asked.kind != Kind::Id || tenant.id.as_str() == asked.value)
            .map(Some),
    });
    let answer = answer.flatten();
    if answer.is_none() {
        tracing::warn!("a tenant lookup cache entry does not answer its key; ignoring it");
    }
    answer
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]
    use laravel::time::Timestamp;
    use serde_json::{Value, json};

    use super::{Asked, Envelope, Kind, Stored, accept};
    use crate::tenant::Tenant;

    const ASKED: Asked<'static> = Asked {
        kind: Kind::Id,
        value: "acme",
        token: "t1",
    };

    fn good() -> Value {
        json!({
            "v": 1, "token": "t1", "kind": "id", "value": "acme", "expires_at": 1000,
            "tenant": serde_json::to_value(Stored::from(&Tenant::for_tests("acme"))).unwrap(),
        })
    }

    fn accepted(change: impl FnOnce(&mut Value)) -> Option<Option<Tenant>> {
        let mut value = good();
        change(&mut value);
        let envelope: Envelope = serde_json::from_value(value).ok()?;
        accept(envelope, ASKED, Timestamp::from_millisecond(999).unwrap())
    }

    #[test]
    fn an_entry_that_answers_the_question_is_used() {
        let tenant = accepted(|_| {}).unwrap().unwrap();
        assert_eq!(tenant.id.as_str(), "acme");
        assert_eq!(
            accepted(|e| e["tenant"] = Value::Null).map(|t| t.is_none()),
            Some(true)
        );
    }

    #[test]
    fn an_entry_that_fails_any_check_is_a_miss() {
        let changes: [(&str, Value); 6] = [
            ("v", json!(2)),
            ("token", json!("t0")),
            ("kind", json!("domain")),
            ("value", json!("globex")),
            ("expires_at", json!(999)),
            ("extra", json!(true)),
        ];
        for (field, changed) in changes {
            assert!(accepted(|e| e[field] = changed).is_none(), "{field}");
        }
        for (field, changed) in [
            ("id", "globex"),
            ("id", "Not An Id"),
            ("status", "alive"),
            ("strategy", "shared"),
            ("created_at", "yesterday"),
            ("extra", "1"),
        ] {
            let found = accepted(|e| e["tenant"][field] = json!(changed));
            assert!(found.is_none(), "{field}={changed}");
        }
    }
}
