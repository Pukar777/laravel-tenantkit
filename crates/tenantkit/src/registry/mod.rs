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
//!   released by `Drop`, which covers normal completion, panics and cancellation.
//!
//! The ledger's lock is a `std` mutex that is never held across an `.await`.

mod fingerprint;
mod ledger;
#[cfg(feature = "sqlite")]
mod sqlite_paths;
mod targets;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use laravel::config::database::ConnectionConfig;
use laravel::db::DatabaseManager;

pub use fingerprint::Fingerprint;
pub use targets::TemplateTargets;

use self::ledger::Ledger;
use crate::error::TenancyError;
use crate::id::TenantId;
use crate::naming;
use crate::tenant::Tenant;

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
pub trait ConnectionSink: Send + Sync + 'static {
    /// Registers a lazy connection, replacing any connection under `name`. Handles to a replaced
    /// connection keep working and its pools close once unused.
    fn add(&self, name: &str, config: ConnectionConfig);

    /// Unregisters `name`. With `close_now` the pools are closed immediately (`forget`);
    /// without it they close once nothing uses them (eviction).
    fn remove(&self, name: &str, close_now: bool);
}

impl ConnectionSink for DatabaseManager {
    fn add(&self, name: &str, config: ConnectionConfig) {
        self.add_connection(name, config);
    }

    fn remove(&self, name: &str, close_now: bool) {
        if close_now {
            self.disconnect(name);
        }
        self.remove_connection(name);
    }
}

/// A claim that keeps a tenant's pool registered while work is in flight on it. Dropping the
/// lease releases the claim.
pub struct Lease {
    name: String,
    in_flight: Arc<AtomicUsize>,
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
        self.in_flight.fetch_sub(1, Ordering::AcqRel);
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
    /// * Registered with a different fingerprint: re-registered with the new target (the old
    ///   pools close once unused) and leased (SEC-11).
    /// * Not registered: registered and leased.
    ///
    /// Afterwards the least recently used idle pools are evicted down to the capacity; the
    /// tenant just used is never evicted. If everything is in flight the registry stays above
    /// its capacity and logs a warning (a soft cap).
    ///
    /// # Errors
    ///
    /// The error of the [`TargetResolver`]; nothing is registered then.
    pub fn ensure(&self, tenant: &Tenant) -> Result<Lease, TenancyError> {
        let target = self.targets.target(tenant)?;
        let name = naming::connection_name(&tenant.id);
        let mut ledger = self.ledger();
        let in_flight = match ledger.get(&tenant.id) {
            Some(registered) if *registered == target.fingerprint => ledger.touch(&tenant.id),
            _ => None,
        };
        let in_flight = in_flight.unwrap_or_else(|| {
            self.sink.add(&name, target.config);
            ledger.insert(tenant.id.clone(), name.clone(), target.fingerprint)
        });
        // The lease is taken before the lock is released, so the entry cannot be evicted by
        // another thread between its registration and its use.
        in_flight.fetch_add(1, Ordering::AcqRel);
        let lease = Lease { name, in_flight };
        self.evict_overflow(&mut ledger, &tenant.id);
        Ok(lease)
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

    /// Unregisters the tenant's pool and closes it, even if it is leased. Work already in flight
    /// keeps its handles; the next [`ensure`](Self::ensure) registers a fresh pool.
    ///
    /// Call this before dropping or replacing a tenant's database so no pool can outlive it.
    pub fn forget(&self, id: &TenantId) {
        let mut ledger = self.ledger();
        if let Some(name) = ledger.remove(id) {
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

    use super::*;

    /// Records every sink call as `add:<name>`, `remove:<name>` or `close:<name>`.
    #[derive(Default)]
    struct Recorder {
        calls: Mutex<Vec<String>>,
    }

    impl Recorder {
        fn calls(&self) -> Vec<String> {
            self.calls.lock().unwrap().clone()
        }
    }

    impl ConnectionSink for Recorder {
        fn add(&self, name: &str, _config: ConnectionConfig) {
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
                config: ConnectionConfig::new("sqlite::memory:"),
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
    fn a_different_fingerprint_re_registers_and_keeps_the_leases() {
        let (registry, sink, targets) = setup(1, &["acme", "beta"]);
        let old = registry.ensure(&tenant("acme")).unwrap();
        targets.set("acme", "db:acme-moved");

        let new = registry.ensure(&tenant("acme")).unwrap();
        drop(new);

        assert_eq!(sink.calls(), ["add:tenant:acme", "add:tenant:acme"]);
        assert_eq!(registry.len(), 1);
        // The lease taken before the replacement is still counted on the replaced entry, so
        // acme survives the next miss (a soft overflow) ...
        registry.ensure(&tenant("beta")).unwrap();
        assert!(registry.contains(&id("acme")));
        assert_eq!(registry.len(), 2);
        // ... and goes once that lease is dropped.
        drop(old);
        registry.ensure(&tenant("beta")).unwrap();
        assert!(!registry.contains(&id("acme")));
        assert_eq!(registry.len(), 1);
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
