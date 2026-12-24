//! The bounded connection registry.
//!
//! A tenant's runtime connection is named `tenant:<id>` ([`naming::connection_name`]) and lives
//! in the framework's [`DatabaseManager`]. The [`ConnectionRegistry`] decides which of those
//! pools exist:
//!
//! * **Fingerprint-validated.** Every [`ensure`](ConnectionRegistry::ensure) recomputes the
//!   tenant's [`TenantTarget`] and compares its [`Fingerprint`] with the one the pool was
//!   registered with. A different target replaces the pool, so a pool is never reused for
//!   another database, file or credential, and never for another tenant (the name is derived
//!   from the id only).
//! * **Bounded, LRU.** At most `capacity` pools stay registered. Only pools with nothing in
//!   flight are evicted; when everything is in flight the cap is soft and a warning is logged.
//! * **Leased.** `ensure` returns a [`Lease`] taken in the same critical section as the
//!   registration, so an entry cannot be evicted between registration and use. The lease is
//!   released by `Drop`, which covers normal completion, panics and cancellation. It counts
//!   only for the registration it was taken on.
//! * **Never older.** Each tenant has a generation, bumped by every registration and by
//!   [`forget`](ConnectionRegistry::forget). A target that was resolved before the last bump is
//!   not registered; it is resolved again. So a slow `ensure` cannot bring back an old target.
//! * **Fenced.** A pool that is forgotten, evicted or replaced is retired: handles kept to it
//!   fail, and they cannot open a new login (see the guarantee and its limits under
//!   [`forget`](ConnectionRegistry::forget)).
//!
//! The ledger's lock is a `std` mutex that is never held across an `.await`.

mod fence;
mod fingerprint;
mod ledger;
#[cfg(feature = "sqlite")]
mod sqlite_paths;
mod targets;

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use laravel::config::database::ConnectionConfig;
use laravel::db::DatabaseManager;

pub use fingerprint::Fingerprint;
pub use targets::TemplateTargets;

use self::fence::Registration;
use self::ledger::Ledger;
use crate::error::TenancyError;
use crate::id::TenantId;
use crate::naming;
use crate::tenant::Tenant;

/// How often [`ConnectionRegistry::ensure`] resolves a target, when the tenant keeps being
/// registered or forgotten while it is resolved.
const MAX_RESOLVE_ATTEMPTS: usize = 8;

/// Where a tenant's connection points: the connection settings and the fingerprint that
/// identifies them.
pub struct TenantTarget {
    /// The settings of the tenant's connection. Never log this: it can hold credentials.
    pub config: ConnectionConfig,
    /// What `config` points at, compared before a pool is reused.
    pub fingerprint: Fingerprint,
}

/// Computes a tenant's current [`TenantTarget`]. Called on every
/// [`ensure`](ConnectionRegistry::ensure), outside the registry's lock.
///
/// The connection *name* is not part of the target: it is always
/// [`naming::connection_name`], so a resolver cannot route a tenant onto another tenant's name.
///
/// A resolver must never go back in time: a call that starts later never returns older data
/// than a call that started earlier. The registry relies on this to refuse stale targets.
pub trait TargetResolver: Send + Sync + 'static {
    /// The target for `tenant`.
    ///
    /// # Errors
    ///
    /// Any error stops the tenant from entering its scope. It must not contain a connection URL
    /// or a password.
    fn target(&self, tenant: &Tenant) -> Result<TenantTarget, TenancyError>;
}

/// Where the registry registers and removes pools: the framework's [`DatabaseManager`], or a
/// wrapper that counts calls in tests.
///
/// A sink must **retire** every connection it replaces or unregisters: a handle kept to it must
/// not answer another query (SEC-11). The [`DatabaseManager`] implementation closes the old
/// pools for good; a wrapper gets this by forwarding to it.
pub trait ConnectionSink: Send + Sync + 'static {
    /// Registers a lazy connection, replacing any connection under `name`. Handles to a replaced
    /// connection fail from then on.
    fn add(&self, name: &str, config: ConnectionConfig);

    /// Unregisters `name` and retires it, so handles to it fail. `close_now` is `true` for
    /// [`forget`](ConnectionRegistry::forget) and `false` for eviction.
    fn remove(&self, name: &str, close_now: bool);
}

impl ConnectionSink for DatabaseManager {
    fn add(&self, name: &str, config: ConnectionConfig) {
        let old = self.connection(name).ok();
        self.add_connection(name, config);
        if let Some(old) = old {
            fence::retire(&old);
        }
    }

    fn remove(&self, name: &str, _close_now: bool) {
        let old = self.connection(name).ok();
        self.remove_connection(name);
        if let Some(old) = old {
            fence::retire(&old);
        }
    }
}

/// A claim that keeps a tenant's pool registered while work is in flight on it. Dropping the
/// lease releases the claim.
pub struct Lease {
    name: String,
    registration: Arc<Registration>,
}

impl Lease {
    /// The name of the leased connection: `tenant:<id>`.
    #[must_use]
    pub fn connection_name(&self) -> &str {
        &self.name
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        self.registration.release();
    }
}

impl std::fmt::Debug for Lease {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Lease").field("name", &self.name).finish()
    }
}

/// The bounded, LRU, fingerprint-validated registry of tenant connections. See the
/// [module docs](self).
///
/// # Fails closed
///
/// A connection name is always derived from the tenant id (`tenant:<id>`), never chosen by a
/// caller, and a pool is reused only while its [`Fingerprint`] equals the one the tenant's target
/// has now. A target that cannot be built, or that would reach the central database or the
/// template's own database, is an error from [`ensure`](Self::ensure), and nothing is registered.
/// What the registry does **not** do: it does not check that the tenant's database exists, and it
/// never evicts a pool that has work in flight, so the number of open pools can exceed the
/// capacity under load (the cap is soft).
pub struct ConnectionRegistry {
    ledger: Mutex<Ledger>,
    sink: Arc<dyn ConnectionSink>,
    targets: Arc<dyn TargetResolver>,
    capacity: usize,
}

impl std::fmt::Debug for ConnectionRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConnectionRegistry")
            .field("len", &self.len())
            .field("capacity", &self.capacity)
            .finish_non_exhaustive()
    }
}

impl ConnectionRegistry {
    /// A registry that registers pools in `sink`, resolves targets with `targets` and keeps at
    /// most `capacity` pools (clamped to at least 1).
    #[must_use]
    pub fn new(
        sink: Arc<dyn ConnectionSink>,
        targets: Arc<dyn TargetResolver>,
        capacity: usize,
    ) -> Self {
        Self {
            ledger: Mutex::new(Ledger::new()),
            sink,
            targets,
            capacity: capacity.max(1),
        }
    }

    fn ledger(&self) -> MutexGuard<'_, Ledger> {
        self.ledger.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Validates or (re)registers `tenant`'s pool and takes a lease on it, atomically.
    ///
    /// * Registered with an equal fingerprint: touched and leased.
    /// * Registered with a different fingerprint: re-registered with the new target and leased.
    ///   The old pool is retired, and the leases on it do not count for the new one (SEC-11).
    /// * Not registered: registered and leased.
    ///
    /// The target is resolved outside the lock. If the tenant was registered or forgotten
    /// meanwhile and the target is not the registered one, it may be stale: it is dropped and
    /// resolved again, a limited number of times.
    ///
    /// Afterwards the least recently used idle pools are evicted down to the capacity; the
    /// tenant just used is never evicted. If everything is in flight the registry stays above
    /// its capacity and logs a warning (a soft cap).
    ///
    /// # Errors
    ///
    /// The error of the [`TargetResolver`]; [`TenancyError::Config`] when the target's
    /// connection settings cannot be fenced (settings this build cannot read, or a `read` or
    /// `write` endpoint given as a URL); [`TenancyError::Registry`] when the target kept
    /// changing. Nothing is registered then.
    pub fn ensure(&self, tenant: &Tenant) -> Result<Lease, TenancyError> {
        let name = naming::connection_name(&tenant.id);
        for _ in 0..MAX_RESOLVE_ATTEMPTS {
            // Read before the resolver is called: a later bump makes the target suspect.
            let seen = self.ledger().generation(&tenant.id);
            let target = self.targets.target(tenant)?;
            if let Some(lease) = self.try_lease(&tenant.id, &name, target, seen)? {
                return Ok(lease);
            }
        }
        Err(TenancyError::Registry(
            "the tenant's connection target kept changing while it was resolved".to_owned(),
        ))
    }

    /// Leases the tenant's pool, registering `target` unless it is the registered one. `None`
    /// when it is not, and the tenant's generation is no longer `seen`.
    fn try_lease(
        &self,
        id: &TenantId,
        name: &str,
        target: TenantTarget,
        seen: u64,
    ) -> Result<Option<Lease>, TenancyError> {
        let mut ledger = self.ledger();
        let is_registered = ledger.get(id) == Some(&target.fingerprint);
        let registration = match is_registered.then(|| ledger.touch(id)).flatten() {
            Some(registration) => registration,
            None if ledger.generation(id) == seen => {
                self.register(&mut ledger, id, name, target)?
            }
            None => return Ok(None),
        };
        // The lease is taken before the lock is released, so the entry cannot be evicted by
        // another thread between its registration and its use.
        registration.claim();
        let lease = Lease {
            name: name.to_owned(),
            registration,
        };
        self.evict_overflow(&mut ledger, id);
        Ok(Some(lease))
    }

    /// Registers `target` under a new registration, which its login gate depends on.
    fn register(
        &self,
        ledger: &mut Ledger,
        id: &TenantId,
        name: &str,
        target: TenantTarget,
    ) -> Result<Arc<Registration>, TenancyError> {
        let registration = Arc::new(Registration::default());
        let mut config = target.config;
        fence::gate(&mut config, &registration)?;
        // The ledger revokes a replaced registration here, before the sink is told.
        ledger.insert(
            id.clone(),
            name.to_owned(),
            target.fingerprint,
            Arc::clone(&registration),
        );
        self.sink.add(name, config);
        Ok(registration)
    }

    /// Resolves `tenant`'s target without registering anything, so a target that is refused
    /// (for example one that would reach the central database) stops provisioning and
    /// destroying too, not only connecting.
    ///
    /// # Errors
    ///
    /// The error of the [`TargetResolver`].
    pub(crate) fn check_target(&self, tenant: &Tenant) -> Result<(), TenancyError> {
        self.targets.target(tenant).map(drop)
    }

    fn evict_overflow(&self, ledger: &mut Ledger, protect: &TenantId) {
        for victim in ledger.evictable_overflow(self.capacity, protect) {
            if let Some(name) = ledger.remove(&victim) {
                self.sink.remove(&name, false);
            }
        }
        if ledger.len() > self.capacity {
            tracing::warn!(
                len = ledger.len(),
                capacity = self.capacity,
                "tenant connection registry over capacity; every pool has work in flight"
            );
        }
    }

    /// Unregisters and retires the tenant's pool, even if it is leased. The next
    /// [`ensure`](Self::ensure) registers a fresh pool, and no target resolved before this call
    /// is registered after it.
    ///
    /// Call this before dropping or replacing a tenant's database, and after changing its
    /// credentials or the content of a TLS file.
    ///
    /// # What a kept handle can still do
    ///
    /// Eviction and replacement retire a pool in the same way as this method.
    ///
    /// * PostgreSQL, MySQL and MariaDB: after this returns, an old handle cannot take a pooled
    ///   connection or open a new one, also not after `disconnect()`.
    /// * SQLite has no login: the same holds unless application code itself calls
    ///   `disconnect()` on the old handle.
    /// * A connection already checked out (a running statement, a stream, an open transaction)
    ///   is not fenced: it finishes on the old target. To stop it, end its session on the
    ///   database server.
    ///
    /// The guarantee also needs application code to leave tenant connections to the registry:
    /// after `db::purge` on one, or its own `add_connection` under a tenant's name, handles taken
    /// before are no longer retired.
    ///
    /// It acts on this process only.
    pub fn forget(&self, id: &TenantId) {
        let mut ledger = self.ledger();
        if let Some(name) = ledger.forget(id) {
            self.sink.remove(&name, true);
        }
    }

    /// Whether the tenant currently has a registered pool.
    #[must_use]
    pub fn contains(&self, id: &TenantId) -> bool {
        self.ledger().contains(id)
    }

    /// The number of registered pools.
    #[must_use]
    pub fn len(&self) -> usize {
        self.ledger().len()
    }

    /// Whether no pool is registered.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The configured capacity (at least 1).
    #[must_use]
    pub const fn capacity(&self) -> usize {
        self.capacity
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]
    use std::collections::BTreeMap;
    use std::future::Future;
    use std::pin::pin;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Barrier, OnceLock, Weak};
    use std::task::{Context, Poll, Waker};

    use laravel::config::database::{PasswordRequest, Source};

    use super::*;

    /// Records every sink call as `add:<name>`, `remove:<name>` or `close:<name>`.
    #[derive(Default)]
    struct Recorder {
        calls: Mutex<Vec<String>>,
        /// The URL of every added connection.
        urls: Mutex<Vec<String>>,
    }

    impl Recorder {
        fn calls(&self) -> Vec<String> {
            self.calls.lock().unwrap().clone()
        }

        fn urls(&self) -> Vec<String> {
            self.urls.lock().unwrap().clone()
        }
    }

    impl ConnectionSink for Recorder {
        fn add(&self, name: &str, config: ConnectionConfig) {
            if let Source::Url(url) = config.source {
                self.urls.lock().unwrap().push(url);
            }
            self.calls.lock().unwrap().push(format!("add:{name}"));
        }

        fn remove(&self, name: &str, close_now: bool) {
            let kind = if close_now { "close" } else { "remove" };
            self.calls.lock().unwrap().push(format!("{kind}:{name}"));
        }
    }

    /// Descriptors per tenant id, changeable by tests; a missing id is an error.
    #[derive(Default)]
    struct Fixed {
        descriptors: Mutex<BTreeMap<String, String>>,
    }

    impl Fixed {
        fn set(&self, id: &str, descriptor: &str) {
            self.descriptors
                .lock()
                .unwrap()
                .insert(id.to_owned(), descriptor.to_owned());
        }
    }

    impl TargetResolver for Fixed {
        fn target(&self, tenant: &Tenant) -> Result<TenantTarget, TenancyError> {
            let descriptors = self.descriptors.lock().unwrap();
            let descriptor = descriptors
                .get(tenant.id.as_str())
                .cloned()
                .ok_or(TenancyError::Registry("no target".to_owned()))?;
            Ok(TenantTarget {
                config: ConnectionConfig::new(format!("sqlite:{descriptor}")),
                fingerprint: Fingerprint::new(descriptor, None),
            })
        }
    }

    fn setup(capacity: usize, ids: &[&str]) -> (ConnectionRegistry, Arc<Recorder>, Arc<Fixed>) {
        let sink = Arc::new(Recorder::default());
        let targets = Arc::new(Fixed::default());
        for id in ids {
            targets.set(id, &format!("db:{id}"));
        }
        let registry = ConnectionRegistry::new(sink.clone(), targets.clone(), capacity);
        (registry, sink, targets)
    }

    fn tenant(id: &str) -> Tenant {
        Tenant::for_tests(id)
    }

    fn id(value: &str) -> TenantId {
        TenantId::parse(value).unwrap()
    }

    #[test]
    fn the_registry_and_its_lease_can_cross_threads() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<ConnectionRegistry>();
        assert_send_sync::<Lease>();
        assert_send_sync::<Fingerprint>();
    }

    #[test]
    fn capacity_is_clamped_to_at_least_one() {
        let (registry, _, _) = setup(0, &[]);
        assert_eq!(registry.capacity(), 1);
        assert!(registry.is_empty());
    }

    #[test]
    fn a_miss_registers_and_a_hit_with_an_equal_fingerprint_does_not() {
        let (registry, sink, _) = setup(4, &["acme"]);
        let first = registry.ensure(&tenant("acme")).unwrap();
        let second = registry.ensure(&tenant("acme")).unwrap();
        assert_eq!(first.connection_name(), "tenant:acme");
        assert_eq!(second.connection_name(), "tenant:acme");
        assert_eq!(sink.calls(), ["add:tenant:acme"]);
        assert_eq!(registry.len(), 1);
    }

    #[test]
    fn a_different_fingerprint_re_registers_and_the_old_lease_no_longer_pins() {
        let (registry, sink, targets) = setup(1, &["acme", "beta"]);
        let old = registry.ensure(&tenant("acme")).unwrap();
        targets.set("acme", "db:acme-moved");

        let new = registry.ensure(&tenant("acme")).unwrap();
        drop(new);

        assert_eq!(sink.calls(), ["add:tenant:acme", "add:tenant:acme"]);
        assert_eq!(registry.len(), 1);
        // The lease taken before the replacement is not counted on the new registration, so
        // the next miss evicts acme.
        registry.ensure(&tenant("beta")).unwrap();
        assert!(!registry.contains(&id("acme")));
        assert_eq!(registry.len(), 1);
        drop(old);
    }

    #[test]
    fn a_lease_taken_before_forget_does_not_pin_the_new_registration() {
        let (registry, _, _) = setup(1, &["acme", "beta"]);
        let held = registry.ensure(&tenant("acme")).unwrap();
        registry.forget(&id("acme"));
        drop(registry.ensure(&tenant("acme")).unwrap());

        registry.ensure(&tenant("beta")).unwrap();

        assert!(!registry.contains(&id("acme")));
        assert_eq!(registry.len(), 1);
        drop(held);
    }

    #[test]
    fn a_lease_taken_before_forget_releases_its_own_counter() {
        let (registry, _, _) = setup(4, &["acme"]);
        let in_flight = || registry.ledger().in_flight(&id("acme"));
        let old = registry.ensure(&tenant("acme")).unwrap();
        registry.forget(&id("acme"));
        let new = registry.ensure(&tenant("acme")).unwrap();
        assert_eq!(in_flight(), Some(1));

        drop(old);
        assert_eq!(in_flight(), Some(1));
        drop(new);
        assert_eq!(in_flight(), Some(0));
    }

    #[test]
    fn forget_bumps_the_generation() {
        let (registry, _, _) = setup(4, &["acme"]);
        let generation = || registry.ledger().generation(&id("acme"));
        assert_eq!(generation(), 0);

        registry.forget(&id("acme"));
        assert_eq!(generation(), 1, "without an entry");

        registry.ensure(&tenant("acme")).unwrap();
        let registered = generation();
        registry.forget(&id("acme"));
        assert_eq!(generation(), registered + 1, "with an entry");
    }

    #[test]
    fn eviction_ignores_leases_of_a_replaced_registration() {
        let (registry, sink, targets) = setup(1, &["acme", "beta"]);
        let replaced = registry.ensure(&tenant("acme")).unwrap();
        targets.set("acme", "db:acme-moved");
        drop(registry.ensure(&tenant("acme")).unwrap());

        registry.ensure(&tenant("beta")).unwrap();

        assert!(!registry.contains(&id("acme")));
        assert_eq!(sink.calls().last().unwrap(), "remove:tenant:acme");
        drop(replaced);
    }

    /// Like `Fixed`, but the first call reads the descriptor and then waits, so that what it
    /// returns is old by the time it returns.
    struct Stalled {
        inner: Arc<Fixed>,
        first: AtomicBool,
        read: Barrier,
        resume: Barrier,
    }

    impl TargetResolver for Stalled {
        fn target(&self, tenant: &Tenant) -> Result<TenantTarget, TenancyError> {
            let target = self.inner.target(tenant);
            if self.first.swap(false, Ordering::SeqCst) {
                self.read.wait();
                self.resume.wait();
            }
            target
        }
    }

    /// Runs an `ensure` of acme that is stalled in the resolver while `meanwhile` runs, and
    /// returns every URL that was added.
    fn ensure_around(meanwhile: impl FnOnce(&ConnectionRegistry, &Fixed)) -> Vec<String> {
        let sink = Arc::new(Recorder::default());
        let stalled = Arc::new(Stalled {
            inner: Arc::default(),
            first: AtomicBool::new(true),
            read: Barrier::new(2),
            resume: Barrier::new(2),
        });
        stalled.inner.set("acme", "old");
        let registry = ConnectionRegistry::new(sink.clone(), stalled.clone(), 4);
        std::thread::scope(|scope| {
            let older = scope.spawn(|| registry.ensure(&tenant("acme")));
            stalled.read.wait();
            meanwhile(&registry, &stalled.inner);
            stalled.resume.wait();
            older.join().unwrap().unwrap();
        });
        sink.urls()
    }

    #[test]
    fn an_older_target_never_overwrites_a_newer_registration() {
        let urls = ensure_around(|registry, targets| {
            targets.set("acme", "new");
            registry.ensure(&tenant("acme")).unwrap();
        });
        assert_eq!(urls, ["sqlite:new"]);
    }

    #[test]
    fn a_forget_during_resolve_discards_that_target() {
        let urls = ensure_around(|registry, targets| {
            targets.set("acme", "new");
            registry.forget(&id("acme"));
        });
        assert_eq!(urls, ["sqlite:new"]);
    }

    /// Forgets the tenant during every resolve.
    #[derive(Default)]
    struct Unsettled {
        inner: Fixed,
        registry: OnceLock<Weak<ConnectionRegistry>>,
        calls: AtomicUsize,
    }

    impl TargetResolver for Unsettled {
        fn target(&self, tenant: &Tenant) -> Result<TenantTarget, TenancyError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let registry = self.registry.get().and_then(Weak::upgrade).unwrap();
            registry.forget(&tenant.id);
            self.inner.target(tenant)
        }
    }

    #[test]
    fn a_target_that_never_settles_is_an_error() {
        let sink = Arc::new(Recorder::default());
        let targets = Arc::new(Unsettled::default());
        targets.inner.set("acme", "db:acme");
        let registry = Arc::new(ConnectionRegistry::new(sink.clone(), targets.clone(), 4));
        targets.registry.set(Arc::downgrade(&registry)).unwrap();

        let error = registry.ensure(&tenant("acme")).unwrap_err();

        assert!(matches!(error, TenancyError::Registry(_)), "{error:?}");
        assert_eq!(targets.calls.load(Ordering::SeqCst), MAX_RESOLVE_ATTEMPTS);
        assert!(registry.is_empty());
        assert!(sink.calls().is_empty());
    }

    /// A PostgreSQL target whose database is named after the current version.
    #[derive(Default)]
    struct Versioned(AtomicUsize);

    impl TargetResolver for Versioned {
        fn target(&self, tenant: &Tenant) -> Result<TenantTarget, TenancyError> {
            let database = format!("{}_{}", tenant.id, self.0.load(Ordering::SeqCst));
            Ok(TenantTarget {
                config: ConnectionConfig::new(format!("postgres://app:secret@db/{database}")),
                fingerprint: Fingerprint::new(database, None),
            })
        }
    }

    /// Records, each time a connection is replaced or removed, whether its login gate already
    /// refused at that moment.
    #[derive(Default)]
    struct GateWatcher {
        live: Mutex<BTreeMap<String, ConnectionConfig>>,
        refused: Mutex<Vec<bool>>,
    }

    impl GateWatcher {
        fn check(&self, unregistered: Option<ConnectionConfig>) {
            if let Some(config) = unregistered {
                let refused = !gives_a_password(&config);
                self.refused.lock().unwrap().push(refused);
            }
        }
    }

    impl ConnectionSink for GateWatcher {
        fn add(&self, name: &str, config: ConnectionConfig) {
            assert!(gives_a_password(&config), "a new registration can log in");
            let old = self.live.lock().unwrap().insert(name.to_owned(), config);
            self.check(old);
        }

        fn remove(&self, name: &str, _close_now: bool) {
            let old = self.live.lock().unwrap().remove(name);
            self.check(old);
        }
    }

    /// Asks the gate for a password; without an inner provider it answers at once.
    fn gives_a_password(config: &ConnectionConfig) -> bool {
        let provider = config.password_provider.as_ref().unwrap();
        let mut password = pin!(provider.password(PasswordRequest::new("db", 5432, "app")));
        let polled = password
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()));
        matches!(polled, Poll::Ready(Ok(_)))
    }

    #[test]
    fn a_registration_is_revoked_before_the_sink_is_told() {
        let sink = Arc::new(GateWatcher::default());
        let targets = Arc::new(Versioned::default());
        let registry = ConnectionRegistry::new(sink.clone(), targets.clone(), 1);
        drop(registry.ensure(&tenant("acme")).unwrap());

        targets.0.store(1, Ordering::SeqCst);
        drop(registry.ensure(&tenant("acme")).unwrap()); // replaces
        registry.forget(&id("acme"));
        drop(registry.ensure(&tenant("acme")).unwrap());
        drop(registry.ensure(&tenant("beta")).unwrap()); // evicts

        assert_eq!(*sink.refused.lock().unwrap(), [true, true, true]);
    }

    #[test]
    fn the_lease_drop_makes_an_entry_evictable() {
        let (registry, sink, _) = setup(1, &["acme", "beta"]);
        let lease = registry.ensure(&tenant("acme")).unwrap();
        // acme is in flight: beta is protected as the newest, acme cannot go: soft cap.
        let beta = registry.ensure(&tenant("beta")).unwrap();
        assert_eq!(registry.len(), 2);
        assert!(registry.contains(&id("acme")));
        drop(lease);
        drop(beta);
        registry.ensure(&tenant("beta")).unwrap();
        assert!(!registry.contains(&id("acme")));
        assert!(registry.contains(&id("beta")));
        assert_eq!(registry.len(), 1);
        assert!(sink.calls().contains(&"remove:tenant:acme".to_owned()));
    }

    #[test]
    fn eviction_is_least_recently_used_and_never_the_tenant_just_used() {
        let (registry, sink, _) = setup(2, &["aaa", "bbb", "ccc"]);
        registry.ensure(&tenant("aaa")).unwrap();
        registry.ensure(&tenant("bbb")).unwrap();
        registry.ensure(&tenant("aaa")).unwrap();
        registry.ensure(&tenant("ccc")).unwrap();
        assert!(registry.contains(&id("aaa")));
        assert!(!registry.contains(&id("bbb")));
        assert!(registry.contains(&id("ccc")));
        assert_eq!(sink.calls().last().unwrap(), "remove:tenant:bbb");
    }

    #[test]
    fn forget_removes_a_leased_entry_closes_it_and_the_next_ensure_re_adds() {
        let (registry, sink, _) = setup(4, &["acme"]);
        let lease = registry.ensure(&tenant("acme")).unwrap();
        registry.forget(&id("acme"));
        assert!(!registry.contains(&id("acme")));
        registry.forget(&id("acme"));
        drop(lease);
        registry.ensure(&tenant("acme")).unwrap();
        assert_eq!(
            sink.calls(),
            ["add:tenant:acme", "close:tenant:acme", "add:tenant:acme"]
        );
    }

    #[test]
    fn a_target_error_registers_nothing() {
        let (registry, sink, _) = setup(4, &[]);
        let error = registry.ensure(&tenant("acme")).unwrap_err();
        assert!(matches!(error, TenancyError::Registry(_)));
        assert!(registry.is_empty());
        assert!(sink.calls().is_empty());
    }

    #[test]
    fn a_poisoned_ledger_lock_is_recovered() {
        let (registry, _, _) = setup(4, &["acme"]);
        let registry = Arc::new(registry);
        let poisoner = Arc::clone(&registry);
        let _ = std::thread::spawn(move || {
            let _guard = poisoner.ledger();
            panic!("poison the lock");
        })
        .join();
        assert!(registry.ensure(&tenant("acme")).is_ok());
        assert_eq!(registry.len(), 1);
    }
}
