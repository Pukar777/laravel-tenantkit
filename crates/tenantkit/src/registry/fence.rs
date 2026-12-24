//! The fence on handles of unregistered pools (SEC-11).
//!
//! Code can keep a [`Connection`] handle after its pool left the registry, and a handle can open
//! new pools: the framework does so itself to retry after a lost connection, and `disconnect()`
//! does it on demand. So an unregistration does two things:
//!
//! * [`Registration::revoke`], after which the login gate ([`gate`]) gives no password, so no new
//!   PostgreSQL or MySQL connection can be opened for that registration;
//! * [`retire`], which closes the pools, so idle connections are not reused either.
//!
//! SQLite has no login, so only `retire` applies to it. Connections already checked out (a
//! running statement, a stream, an open transaction) are not fenced.

use std::future::Future;
use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::task::{Context, Waker};

use laravel::config::database::{
    ConnectionConfig, Host, PasswordProvider, PasswordRequest, Source,
};
use laravel::db::Connection;
use url::Url;

use super::targets::percent_decode;
use crate::error::TenancyError;

/// One registration of a tenant's pool: the leases on it and whether it was unregistered.
/// Never shared between two registrations.
#[derive(Debug, Default)]
pub(super) struct Registration {
    in_flight: AtomicUsize,
    revoked: AtomicBool,
}

impl Registration {
    pub(super) fn claim(&self) {
        self.in_flight.fetch_add(1, Ordering::AcqRel);
    }

    pub(super) fn release(&self) {
        self.in_flight.fetch_sub(1, Ordering::AcqRel);
    }

    pub(super) fn in_flight(&self) -> usize {
        self.in_flight.load(Ordering::Acquire)
    }

    /// Never undone: the gate of this registration gives no password from now on.
    pub(super) fn revoke(&self) {
        self.revoked.store(true, Ordering::SeqCst);
    }

    /// The error text names no host, user or database.
    fn check(&self) -> laravel::Result<()> {
        if self.revoked.load(Ordering::SeqCst) {
            return Err(laravel::Error::msg(
                "this tenant connection was retired: its registration no longer exists",
            ));
        }
        Ok(())
    }
}

/// Makes every new login of `config` depend on `registration`: a password provider that fails
/// once the registration is revoked, and until then returns exactly the password `config` would
/// have logged in with (its own provider's, else the configured one). SQLite has no login and is
/// left alone. Only ever applied to a tenant's config.
///
/// # Errors
///
/// [`TenancyError::Config`] when the password `config` would log in with cannot be known: settings
/// this build cannot read, or a `read` or `write` endpoint given as a URL (it carries its own
/// password, which the gate would replace). The text holds no URL.
pub(super) fn gate(
    config: &mut ConnectionConfig,
    registration: &Arc<Registration>,
) -> Result<(), TenancyError> {
    let Some(configured) = configured_password(&config.source)? else {
        return Ok(());
    };
    refuse_url_endpoints(config)?;
    let inner = config.password_provider.take();
    let registration = Arc::clone(registration);
    config.password_provider = Some(PasswordProvider::new(move |request| {
        login(
            Arc::clone(&registration),
            inner.clone(),
            configured.clone(),
            request,
        )
    }));
    Ok(())
}

async fn login(
    registration: Arc<Registration>,
    inner: Option<PasswordProvider>,
    configured: String,
    request: PasswordRequest,
) -> laravel::Result<String> {
    registration.check()?;
    let password = match inner {
        Some(provider) => provider.password(request).await?,
        None => configured,
    };
    // The registration can have been revoked while the provider was waiting.
    registration.check()?;
    Ok(password)
}

/// The password the framework would log in with (`""` when there is none), or `None` for a
/// source that does not log in (`laravel-rust-database` 0.5.0, `db/driver/options.rs`,
/// `parse_network_url`, `parse_postgres_url` and `parse_mysql_url`).
fn configured_password(source: &Source) -> Result<Option<String>, TenancyError> {
    match source {
        Source::Url(url) => url_password(url),
        #[cfg(feature = "sqlite")]
        Source::Sqlite(_) => Ok(None),
        #[cfg(feature = "postgres")]
        Source::Postgres(options) => Ok(Some(options.password.clone().unwrap_or_default())),
        #[cfg(feature = "mysql")]
        Source::MySql(options) | Source::MariaDb(options) => {
            Ok(Some(options.password.clone().unwrap_or_default()))
        }
        _ => Err(unreadable()),
    }
}

/// PostgreSQL lets the last `password` query parameter override the URL's own, percent-encoded
/// password. MySQL and MariaDB only read the latter.
fn url_password(url: &str) -> Result<Option<String>, TenancyError> {
    let reads_query = match url.split_once(':').map(|(scheme, _)| scheme) {
        Some("sqlite") => return Ok(None),
        Some("postgres" | "postgresql") => true,
        Some("mysql" | "mariadb") => false,
        _ => return Err(unreadable()),
    };
    let parsed = Url::parse(url).map_err(|_| unreadable())?;
    let parameter = parsed
        .query_pairs()
        .filter(|(key, _)| reads_query && key == "password")
        .last()
        .map(|(_, value)| value.into_owned());
    Ok(Some(parameter.unwrap_or_else(|| {
        percent_decode(parsed.password().unwrap_or(""))
    })))
}

fn unreadable() -> TenancyError {
    TenancyError::Config(
        "the tenant connection's settings cannot be read, so it cannot be fenced; use a postgres, mysql, mariadb or sqlite URL, or enable the matching tenantkit driver feature".to_owned(),
    )
}

fn refuse_url_endpoints(config: &ConnectionConfig) -> Result<(), TenancyError> {
    let has_url = [&config.write, &config.read]
        .into_iter()
        .flatten()
        .flat_map(|endpoint| &endpoint.hosts)
        .any(|host| matches!(host, Host::Url(_)));
    if has_url {
        return Err(TenancyError::Config(
            "the tenant connection has a read or write endpoint given as a URL; use host addresses (host or host:port) there".to_owned(),
        ));
    }
    Ok(())
}

/// Closes the pools of an unregistered handle for good: every later query through it, or through
/// a clone of it, fails. It does not wait for checked-out connections to come back.
pub(super) fn retire(connection: &Connection) {
    let mut close = pin!(connection.close());
    // `close` retires the pools before its first await, so one poll is enough. What it would
    // wait for afterwards is the drain, which nothing here depends on.
    let _ = close.as_mut().poll(&mut Context::from_waker(Waker::noop()));
}

#[cfg(test)]
mod tests;
