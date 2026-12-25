//! The store side of the lookup cache: its keys, the bound on every operation, and the fence
//! around a write.
//!
//! The keys are `tenantkit:lookup:v1:` followed by `token`, `hold`, `id:<tenant>`,
//! `domain:<host>` or `neg-count`. An entry counts only while the token it was filled under is
//! still the stored one, so a new token drops every entry at once. A token is written once: a
//! write that is answered late, after its caller gave up, cannot bring an old one back. (Only a
//! Redis Cluster client may send a command again; the lifetime of the entries bounds that.)

use std::future::Future;
use std::time::Duration;

use laravel::cache::Repository;
use laravel::context::Context;
use serde_json::Value;
use tokio::task::JoinHandle;

use crate::domain::DomainName;
use crate::id::TenantId;
use crate::util::scrub;

const PREFIX: &str = "tenantkit:lookup:v1:";

/// How long a token lives. Entries live far shorter, so its expiry only costs one refill.
const TOKEN_TTL: Duration = Duration::from_secs(24 * 60 * 60);

/// How long readers stay away from the cache after a write that removes access began. It covers
/// a write whose process died, or whose closing of the fence failed.
const WRITE_HOLD: Duration = Duration::from_secs(60);

/// The longest a caller waits for a single cache operation before it counts as failed.
const OPERATION_TIMEOUT: Duration = Duration::from_secs(2);

/// The longest an operation may go on after that, so that a store that never answers cannot pile
/// up tasks. Above the framework's Redis response timeout, 5 s by default.
const ABANDON_AFTER: Duration = Duration::from_secs(30);

/// How many misses may be stored in one negative lifetime, so that made-up hosts cannot fill
/// the store.
const NEGATIVE_ENTRIES_PER_WINDOW: i64 = 1000;

/// The entry key of a lookup by id. Only a parsed id gets into a key.
pub(crate) fn id_key(id: &TenantId) -> String {
    format!("{PREFIX}id:{}", id.as_str())
}

/// The entry key of a lookup by domain. Only a parsed domain gets into a key.
pub(crate) fn domain_key(domain: &DomainName) -> String {
    format!("{PREFIX}domain:{}", domain.as_str())
}

fn key(name: &str) -> String {
    format!("{PREFIX}{name}")
}

/// What one read saw: the token, whether a write is in progress, and the entry.
pub(crate) struct Snapshot {
    pub(crate) token: Option<String>,
    pub(crate) held: bool,
    pub(crate) entry: Option<String>,
}

/// The cache store of the lookup cache, with the lifetimes of its entries.
#[derive(Clone)]
pub(crate) struct LookupStore {
    cache: Repository,
    ttl: Duration,
    negative_ttl: Duration,
}

impl LookupStore {
    /// `negative_ttl` is cut to `ttl`, so that no answer outlives `ttl`.
    pub(crate) fn new(cache: Repository, ttl: Duration, negative_ttl: Duration) -> Self {
        Self {
            cache,
            ttl,
            negative_ttl: negative_ttl.min(ttl),
        }
    }

    /// One operation of the store, [`bounded`].
    async fn run<T, F>(&self, operation: impl FnOnce(Repository) -> F) -> laravel::Result<T>
    where
        T: Send + 'static,
        F: Future<Output = laravel::Result<T>> + Send + 'static,
    {
        bounded(operation(self.cache.clone())).await
    }

    pub(crate) fn ttl(&self) -> Duration {
        self.ttl
    }

    /// The lifetime of a cached miss, or `None` when misses are not cached.
    pub(crate) fn negative_ttl(&self) -> Option<Duration> {
        (!self.negative_ttl.is_zero()).then_some(self.negative_ttl)
    }

    /// The token, the hold and the entry, read together and **before** the database. `None`
    /// when the store did not answer: the caller then neither uses nor fills the cache.
    pub(crate) async fn read(&self, entry: &str) -> Option<Snapshot> {
        let keys = [key("token"), key("hold"), entry.to_owned()];
        let read = self.run(|cache| async move { cache.many::<Value>(&keys).await });
        match read.await {
            Ok(values) => {
                let mut values = values.into_iter();
                let text = |value: Option<Value>| match value {
                    Some(Value::String(text)) => Some(text),
                    _ => None,
                };
                Some(Snapshot {
                    token: text(values.next().flatten()),
                    held: values.next().flatten().is_some(),
                    entry: text(values.next().flatten()),
                })
            }
            Err(error) => {
                warn("the tenant lookup cache could not be read", &error);
                None
            }
        }
    }

    /// Stores a first token, unless another process has done it meanwhile.
    pub(crate) async fn add_token(&self) {
        let key = key("token");
        let added = self.run(|cache| async move { cache.add(&key, new_token(), TOKEN_TTL).await });
        if let Err(error) = added.await {
            warn("the tenant lookup cache could not be started", &error);
        }
    }

    pub(crate) async fn put_entry(&self, entry: &str, sealed: String, ttl: Duration) {
        let entry = entry.to_owned();
        let put = self.run(|cache| async move { cache.put(&entry, sealed, ttl).await });
        if let Err(error) = put.await {
            warn("the tenant lookup cache could not be filled", &error);
        }
    }

    /// Counts one more stored miss, and says whether it still may be stored.
    pub(crate) async fn negative_room(&self, window: Duration) -> bool {
        let key = key("neg-count");
        let counted =
            self.run(|cache| async move { cache.increment_or_add(&key, 1, window).await });
        match counted.await {
            Ok(count) => count <= NEGATIVE_ENTRIES_PER_WINDOW,
            Err(error) => {
                warn("the tenant lookup cache could not count a miss", &error);
                false
            }
        }
    }

    /// Replaces the token, which drops every entry.
    pub(crate) async fn rotate(&self) -> laravel::Result<()> {
        self.run(|cache| async move { cache.put(&key("token"), new_token(), TOKEN_TTL).await })
            .await
    }

    /// Opens the fence before a write that removes access: holds readers off, then drops every
    /// entry. A failure is logged and does **not** stop the write: a cache outage must never
    /// keep a tenant from being suspended.
    pub(crate) async fn open(&self) {
        let held = self
            .run(|cache| async move { cache.put(&key("hold"), 1, WRITE_HOLD).await })
            .await;
        let rotated = self.rotate().await;
        if let Err(error) = held.and(rotated) {
            log_lost_invalidation(&error);
        }
    }

    /// Closes the fence after a write: drops whatever was filled while it ran.
    pub(crate) async fn close(&self) {
        if let Err(error) = self.rotate().await {
            log_lost_invalidation(&error);
        }
    }
}

fn new_token() -> String {
    laravel::str::random(32)
}

/// Runs `operation` as a task of its own and waits for it at most [`OPERATION_TIMEOUT`]. The
/// task goes on after that, up to [`ABANDON_AFTER`]: the framework drops a Redis connection that
/// went silent only when its own response timeout is reached, so cancelling the call here would
/// keep that connection for every later one. A late write is harmless: a token is random and
/// written once, and an entry counts only under the stored token.
async fn bounded<T: Send + 'static>(
    operation: impl Future<Output = laravel::Result<T>> + Send + 'static,
) -> laravel::Result<T> {
    let running = spawn(async move {
        tokio::time::timeout(ABANDON_AFTER, operation)
            .await
            .unwrap_or_else(|_| Err(unanswered()))
    });
    match tokio::time::timeout(OPERATION_TIMEOUT, running).await {
        Ok(Ok(answer)) => answer,
        // A panic's message may quote a key or a value, so it is not repeated.
        Ok(Err(_)) => Err(laravel::Error::msg(
            "the cache operation panicked or was cancelled",
        )),
        Err(_) => Err(unanswered()),
    }
}

/// `laravel::task::spawn`, which carries the application context into the task, or a plain Tokio
/// task where the caller has no context: the framework's `spawn` panics there.
fn spawn<F>(task: F) -> JoinHandle<F::Output>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    match Context::current() {
        Some(_) => laravel::task::spawn(task),
        None => tokio::spawn(task),
    }
}

fn unanswered() -> laravel::Error {
    laravel::Error::msg("the cache did not answer in time")
}

/// Logs a cache failure that changes no answer.
pub(crate) fn warn(message: &'static str, error: &laravel::Error) {
    tracing::warn!(error = %redacted(&format!("{error:#}")), "{message}");
}

/// Logs a failure that leaves cached lookups behind for a while.
pub(crate) fn log_lost_invalidation(error: &laravel::Error) {
    tracing::error!(
        error = %redacted(&format!("{error:#}")),
        "the tenant lookup cache could not be invalidated; cached lookups may be stale for at most TENANCY_LOOKUP_CACHE_TTL"
    );
}

/// The text of a cache error without connection details and without lookup keys, which end in a
/// tenant id or a host.
fn redacted(text: &str) -> String {
    let scrubbed = scrub(text);
    let mut rest = scrubbed.as_str();
    let mut clean = String::with_capacity(rest.len());
    while let Some(at) = rest.find(PREFIX) {
        clean.push_str(&rest[..at]);
        clean.push_str("<lookup key>");
        let tail = &rest[at..];
        let end = tail
            .find(|c: char| c.is_whitespace() || "`'\")],".contains(c))
            .unwrap_or(tail.len());
        rest = &tail[end..];
    }
    clean.push_str(rest);
    clean
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use std::time::Duration;

    use tokio::sync::oneshot;
    use tokio::sync::oneshot::error::TryRecvError;

    use super::{bounded, redacted};

    /// No application context here, so this also covers the plain Tokio task.
    #[tokio::test(start_paused = true)]
    async fn an_operation_its_caller_gave_up_on_is_dropped_later() {
        let (held, mut dropped) = oneshot::channel::<()>();

        let answer = bounded(async move {
            let _held = held;
            std::future::pending::<laravel::Result<()>>().await
        })
        .await;

        assert!(answer.is_err());
        assert_eq!(
            dropped.try_recv(),
            Err(TryRecvError::Empty),
            "still running"
        );
        // 8 seconds in: longer than the framework's response timeout of 5, which must be reached
        // for a dead connection to be dropped.
        tokio::time::sleep(Duration::from_secs(6)).await;
        assert_eq!(
            dropped.try_recv(),
            Err(TryRecvError::Empty),
            "outlives the framework's own timeout"
        );
        // 31 seconds in: past the 30 it may take.
        tokio::time::sleep(Duration::from_secs(23)).await;
        assert_eq!(dropped.try_recv(), Err(TryRecvError::Closed), "given up");
    }

    #[tokio::test]
    async fn a_panicking_operation_is_an_error_that_does_not_quote_it() {
        let answer: laravel::Result<()> = bounded(async { panic!("secret-value") }).await;

        let text = format!("{:#}", answer.unwrap_err());
        assert!(!text.contains("secret-value"), "{text}");
    }

    #[test]
    fn lookup_keys_and_urls_never_reach_the_log() {
        let text = "the cached value of `app-tenantkit:lookup:v1:id:acme` is bad, \
                    tenantkit:lookup:v1:domain:shop.example.test at redis://user:pw@host:6379";
        let clean = redacted(text);
        for forbidden in ["acme", "shop.example", "tenantkit:lookup", "pw@", "user"] {
            assert!(!clean.contains(forbidden), "`{forbidden}` in {clean}");
        }
        assert!(clean.contains("<lookup key>` is bad"), "{clean}");
    }
}
