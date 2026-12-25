//! [`FaultStore`]: an in-memory cache store that records what it is asked, and can fail or pause
//! a chosen operation. Registered as the driver `memory`, so the application's default store is
//! it. Expiry follows the application's clock, so `app.travel(..)` expires values: no sleeps.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use laravel::cache::Store;
use laravel::foundation::ApplicationBuilder;
use laravel::time::Timestamp;
use tokio::sync::Notify;

/// The end of each lookup key, after the application's cache prefix.
pub const TOKEN: &str = "tenantkit:lookup:v1:token";
pub const HOLD: &str = "tenantkit:lookup:v1:hold";
pub const ID: &str = "tenantkit:lookup:v1:id:";
pub const DOMAIN: &str = "tenantkit:lookup:v1:domain:";

/// One operation the store was asked for.
#[derive(Clone, Debug)]
pub struct Op {
    pub name: &'static str,
    pub key: String,
    pub ttl: Option<Duration>,
}

impl Op {
    /// Whether this writes a lookup entry (not the token, the hold or the counter).
    pub fn fills_an_entry(&self) -> bool {
        self.name == "put" && (self.key.contains(ID) || self.key.contains(DOMAIN))
    }
}

type Matcher = Box<dyn Fn(&Op) -> bool + Send>;

struct Pause {
    matches: Matcher,
    reached: Arc<Notify>,
    release: Arc<Notify>,
}

#[derive(Default)]
struct Inner {
    values: Mutex<HashMap<String, (String, Timestamp)>>,
    log: Mutex<Vec<Op>>,
    faults: Mutex<Vec<(Matcher, usize)>>,
    pauses: Mutex<Vec<Pause>>,
}

/// A paused operation: [`Paused::reached`] waits until it gets there, `release` lets it go on.
pub struct Paused {
    arrived: Arc<Notify>,
    pub release: Arc<Notify>,
}

impl Paused {
    /// Waits until the operation is paused; fails, rather than hangs, when it never comes.
    pub async fn reached(&self) {
        let limit = Duration::from_secs(20);
        tokio::time::timeout(limit, self.arrived.notified())
            .await
            .expect("the paused operation never happened");
    }
}

#[derive(Clone, Default)]
pub struct FaultStore(Arc<Inner>);

impl FaultStore {
    /// `builder` with this store as the application's `memory` driver.
    pub fn register(&self, builder: ApplicationBuilder) -> ApplicationBuilder {
        let store = self.clone();
        builder.with_services(move |app| {
            app.cache().extend("memory", move |_, _| {
                let store = store.clone();
                async move { Ok(store) }
            });
        })
    }

    /// Every matching operation fails from now on.
    pub fn fail(&self, matches: impl Fn(&Op) -> bool + Send + 'static) {
        self.fail_times(usize::MAX, matches);
    }

    /// The next `times` matching operations fail.
    pub fn fail_times(&self, times: usize, matches: impl Fn(&Op) -> bool + Send + 'static) {
        self.0
            .faults
            .lock()
            .unwrap()
            .push((Box::new(matches), times));
    }

    /// Ends every fault.
    pub fn heal(&self) {
        self.0.faults.lock().unwrap().clear();
    }

    /// The first operation that matches waits until it is released (or for ever).
    pub fn pause(&self, matches: impl Fn(&Op) -> bool + Send + 'static) -> Paused {
        let arrived = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        self.0.pauses.lock().unwrap().push(Pause {
            matches: Box::new(matches),
            reached: arrived.clone(),
            release: release.clone(),
        });
        Paused { arrived, release }
    }

    /// The operations so far that touched a lookup key.
    pub fn ops(&self) -> Vec<Op> {
        let log = self.0.log.lock().unwrap();
        log.iter()
            .filter(|op| op.key.contains("tenantkit:lookup:"))
            .cloned()
            .collect()
    }

    pub fn count(&self, matches: impl Fn(&Op) -> bool) -> usize {
        self.ops().iter().filter(|op| matches(op)).count()
    }

    /// The stored text of the one live key that contains `part`.
    pub fn raw(&self, part: &str) -> Option<String> {
        let values = self.0.values.lock().unwrap();
        let now = laravel::now().timestamp();
        values
            .iter()
            .find(|(key, (_, expires))| key.contains(part) && *expires > now)
            .map(|(_, (value, _))| value.clone())
    }

    /// Every stored key and value.
    pub fn dump(&self) -> Vec<(String, String)> {
        let values = self.0.values.lock().unwrap();
        values
            .iter()
            .map(|(key, (value, _))| (key.clone(), value.clone()))
            .collect()
    }

    /// Replaces the value of the key that contains `part`, keeping its expiry.
    pub fn overwrite(&self, part: &str, value: String) {
        let mut values = self.0.values.lock().unwrap();
        let (_, slot) = values
            .iter_mut()
            .find(|(key, _)| key.contains(part))
            .unwrap_or_else(|| panic!("no key with `{part}`"));
        slot.0 = value;
    }

    /// Keeps the key that contains `part` for another day, as a store that never expires it would.
    pub fn persist(&self, part: &str) {
        let expires = laravel::now().timestamp() + Duration::from_secs(24 * 60 * 60);
        let mut values = self.0.values.lock().unwrap();
        let (_, (_, slot)) = values
            .iter_mut()
            .find(|(key, _)| key.contains(part))
            .unwrap_or_else(|| panic!("no key with `{part}`"));
        *slot = expires;
    }

    /// Drops the `hold` key, as its TTL or an eviction would.
    pub fn forget_hold(&self) {
        let mut values = self.0.values.lock().unwrap();
        values.retain(|key, _| !key.contains(HOLD));
    }

    /// Records `op`, waits if it is paused, and fails if it is meant to.
    async fn enter(
        &self,
        name: &'static str,
        key: &str,
        ttl: Option<Duration>,
    ) -> laravel::Result<()> {
        let op = Op {
            name,
            key: key.to_owned(),
            ttl,
        };
        self.0.log.lock().unwrap().push(op.clone());
        let pause = {
            let mut pauses = self.0.pauses.lock().unwrap();
            let found = pauses.iter().position(|pause| (pause.matches)(&op));
            found.map(|index| pauses.remove(index))
        };
        if let Some(pause) = pause {
            pause.reached.notify_one();
            pause.release.notified().await;
        }
        let mut faults = self.0.faults.lock().unwrap();
        for (matches, left) in faults.iter_mut() {
            if *left > 0 && matches(&op) {
                *left = left.saturating_sub(1);
                // The key is in the text on purpose: it must not reach the log.
                return Err(laravel::Error::msg(format!("store failed on `{key}`")));
            }
        }
        Ok(())
    }

    fn live(&self, key: &str) -> Option<String> {
        let values = self.0.values.lock().unwrap();
        let (value, expires) = values.get(key)?;
        (*expires > laravel::now().timestamp()).then(|| value.clone())
    }

    fn store(&self, key: &str, value: String, ttl: Duration) {
        let expires = laravel::now().timestamp() + ttl;
        let mut values = self.0.values.lock().unwrap();
        values.insert(key.to_owned(), (value, expires));
    }
}

impl Store for FaultStore {
    async fn get(&self, key: &str) -> laravel::Result<Option<String>> {
        self.enter("get", key, None).await?;
        Ok(self.live(key))
    }

    async fn many(&self, keys: &[String]) -> laravel::Result<Vec<Option<String>>> {
        // One operation, as a Redis `MGET` is: the key is the last one, the entry's.
        let last = keys.last().map(String::as_str).unwrap_or_default();
        self.enter("many", last, None).await?;
        Ok(keys.iter().map(|key| self.live(key)).collect())
    }

    async fn put(&self, key: &str, value: String, ttl: Duration) -> laravel::Result<()> {
        self.enter("put", key, Some(ttl)).await?;
        self.store(key, value, ttl);
        Ok(())
    }

    async fn add(&self, key: &str, value: String, ttl: Duration) -> laravel::Result<bool> {
        self.enter("add", key, Some(ttl)).await?;
        if self.live(key).is_some() {
            return Ok(false);
        }
        self.store(key, value, ttl);
        Ok(true)
    }

    async fn increment(&self, key: &str, by: i64) -> laravel::Result<Option<i64>> {
        self.enter("increment", key, None).await?;
        let mut values = self.0.values.lock().unwrap();
        let now = laravel::now().timestamp();
        let Some((value, expires)) = values.get_mut(key) else {
            return Ok(None);
        };
        if *expires <= now {
            return Ok(None);
        }
        let next = value
            .parse::<i64>()
            .map_err(|_| laravel::Error::msg("not an integer"))?
            + by;
        *value = next.to_string();
        Ok(Some(next))
    }

    async fn forget(&self, key: &str) -> laravel::Result<bool> {
        self.enter("forget", key, None).await?;
        Ok(self.0.values.lock().unwrap().remove(key).is_some())
    }

    async fn flush(&self) -> laravel::Result<()> {
        self.0.values.lock().unwrap().clear();
        Ok(())
    }
}
