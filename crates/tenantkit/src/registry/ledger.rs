//! The registry's bookkeeping: which tenants have a registered pool, what each one points at,
//! how recently it was used, how much work is in flight on it, and each tenant's generation.
//! Pure data, no I/O.
//!
//! A registration that leaves the ledger (forgotten, evicted or replaced) is revoked here, so
//! it is revoked before the caller tells the sink anything.

use std::collections::HashMap;
use std::sync::Arc;

use super::fence::Registration;
use super::fingerprint::Fingerprint;
use crate::id::TenantId;

struct Entry {
    name: String,
    fingerprint: Fingerprint,
    last_used: u64,
    /// Shared with every [`Lease`](super::Lease) taken on this entry, and with its login gate.
    registration: Arc<Registration>,
}

/// Registered tenant pools. Recency is a monotonically increasing tick, so no LRU crate is needed.
pub(super) struct Ledger {
    entries: HashMap<TenantId, Entry>,
    /// How often each tenant was registered or forgotten. Never removed, so a target resolved
    /// before either is recognised as possibly stale.
    generations: HashMap<TenantId, u64>,
    tick: u64,
}

impl Ledger {
    pub(super) fn new() -> Self {
        Self {
            entries: HashMap::new(),
            generations: HashMap::new(),
            tick: 0,
        }
    }

    pub(super) fn len(&self) -> usize {
        self.entries.len()
    }

    pub(super) fn contains(&self, id: &TenantId) -> bool {
        self.entries.contains_key(id)
    }

    /// The fingerprint the tenant's pool was registered with.
    pub(super) fn get(&self, id: &TenantId) -> Option<&Fingerprint> {
        self.entries.get(id).map(|entry| &entry.fingerprint)
    }

    fn next_tick(&mut self) -> u64 {
        self.tick += 1;
        self.tick
    }

    pub(super) fn generation(&self, id: &TenantId) -> u64 {
        self.generations.get(id).copied().unwrap_or(0)
    }

    fn bump_generation(&mut self, id: &TenantId) {
        *self.generations.entry(id.clone()).or_insert(0) += 1;
    }

    /// Marks the entry as just used and returns its registration.
    pub(super) fn touch(&mut self, id: &TenantId) -> Option<Arc<Registration>> {
        let tick = self.next_tick();
        let entry = self.entries.get_mut(id)?;
        entry.last_used = tick;
        Some(Arc::clone(&entry.registration))
    }

    /// Registers or replaces the entry under a new `registration`, bumps the generation, and
    /// returns the replaced registration, revoked. Its leases do not count for the new one.
    pub(super) fn insert(
        &mut self,
        id: TenantId,
        name: String,
        fingerprint: Fingerprint,
        registration: Arc<Registration>,
    ) -> Option<Arc<Registration>> {
        let last_used = self.next_tick();
        self.bump_generation(&id);
        let replaced = self.entries.insert(
            id,
            Entry {
                name,
                fingerprint,
                last_used,
                registration,
            },
        )?;
        replaced.registration.revoke();
        Some(replaced.registration)
    }

    /// Removes the entry, revokes its registration and returns its connection name. The
    /// generation is kept: eviction does not make a target stale.
    pub(super) fn remove(&mut self, id: &TenantId) -> Option<String> {
        let entry = self.entries.remove(id)?;
        entry.registration.revoke();
        Some(entry.name)
    }

    /// Like [`remove`](Self::remove), and bumps the generation even without an entry.
    pub(super) fn forget(&mut self, id: &TenantId) -> Option<String> {
        self.bump_generation(id);
        self.remove(id)
    }

    /// The entries to evict so that at most `capacity` remain: least recently used first, only
    /// entries with nothing in flight, never `protect`. May return fewer than needed.
    pub(super) fn evictable_overflow(&self, capacity: usize, protect: &TenantId) -> Vec<TenantId> {
        let excess = self.entries.len().saturating_sub(capacity);
        if excess == 0 {
            return Vec::new();
        }
        let mut candidates: Vec<(&TenantId, u64)> = self
            .entries
            .iter()
            .filter(|(id, entry)| *id != protect && entry.registration.in_flight() == 0)
            .map(|(id, entry)| (id, entry.last_used))
            .collect();
        candidates.sort_by_key(|&(_, last_used)| last_used);
        candidates
            .into_iter()
            .take(excess)
            .map(|(id, _)| id.clone())
            .collect()
    }

    #[cfg(test)]
    pub(super) fn in_flight(&self, id: &TenantId) -> Option<usize> {
        self.entries
            .get(id)
            .map(|entry| entry.registration.in_flight())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]
    use super::*;

    fn id(value: &str) -> TenantId {
        TenantId::parse(value).unwrap()
    }

    fn fp(descriptor: &str) -> Fingerprint {
        Fingerprint::new(descriptor, None)
    }

    /// A ledger with `ids` inserted in order (so the first is the oldest).
    fn ledger_with(ids: &[&str]) -> Ledger {
        let mut ledger = Ledger::new();
        for value in ids {
            insert(&mut ledger, value, fp(value));
        }
        ledger
    }

    fn insert(
        ledger: &mut Ledger,
        value: &str,
        fingerprint: Fingerprint,
    ) -> Option<Arc<Registration>> {
        ledger.insert(
            id(value),
            format!("tenant:{value}"),
            fingerprint,
            Arc::default(),
        )
    }

    fn hold(ledger: &mut Ledger, value: &str) -> Arc<Registration> {
        let registration = ledger.touch(&id(value)).unwrap();
        registration.claim();
        registration
    }

    #[test]
    fn evicts_least_recently_used_first() {
        let ledger = ledger_with(&["aaa", "bbb", "ccc", "ddd"]);
        let victims = ledger.evictable_overflow(2, &id("ddd"));
        assert_eq!(victims, [id("aaa"), id("bbb")]);
    }

    #[test]
    fn touch_refreshes_recency() {
        let mut ledger = ledger_with(&["aaa", "bbb", "ccc"]);
        ledger.touch(&id("aaa")).unwrap();
        let victims = ledger.evictable_overflow(1, &id("aaa"));
        assert_eq!(victims, [id("bbb"), id("ccc")]);
    }

    #[test]
    fn never_evicts_in_flight_entries() {
        let mut ledger = ledger_with(&["aaa", "bbb", "ccc", "ddd"]);
        let _held = hold(&mut ledger, "aaa");
        // `touch` made aaa the newest; the victims skip it anyway.
        let victims = ledger.evictable_overflow(1, &id("ddd"));
        assert_eq!(victims, [id("bbb"), id("ccc")]);
    }

    #[test]
    fn returns_nothing_when_at_or_under_capacity() {
        let ledger = ledger_with(&["aaa", "bbb"]);
        assert!(ledger.evictable_overflow(2, &id("bbb")).is_empty());
        assert!(ledger.evictable_overflow(5, &id("bbb")).is_empty());
        assert!(Ledger::new().evictable_overflow(1, &id("bbb")).is_empty());
    }

    #[test]
    fn never_evicts_the_protected_entry() {
        let ledger = ledger_with(&["aaa", "bbb"]);
        // `aaa` is the oldest, but it is the protected one.
        let victims = ledger.evictable_overflow(1, &id("aaa"));
        assert_eq!(victims, [id("bbb")]);
        // Capacity 0 still keeps the protected entry.
        let victims = ledger.evictable_overflow(0, &id("aaa"));
        assert_eq!(victims, [id("bbb")]);
    }

    #[test]
    fn replace_keeps_a_single_entry_and_starts_a_new_registration() {
        let mut ledger = ledger_with(&["aaa", "bbb"]);
        let before = hold(&mut ledger, "aaa");

        let replaced = insert(&mut ledger, "aaa", fp("moved")).unwrap();

        assert_eq!(ledger.len(), 2);
        assert!(Arc::ptr_eq(&before, &replaced));
        let after = ledger.touch(&id("aaa")).unwrap();
        assert!(!Arc::ptr_eq(&before, &after), "a counter is never shared");
        assert_eq!(ledger.in_flight(&id("aaa")), Some(0));
        assert_eq!(before.in_flight(), 1);
        assert_eq!(ledger.get(&id("aaa")), Some(&fp("moved")));
        // The replacement counts as a use: `bbb` is now the oldest.
        assert_eq!(ledger.evictable_overflow(1, &id("zzz")), [id("bbb")]);
    }

    #[test]
    fn the_generation_counts_registrations_and_forgets_but_not_evictions() {
        let mut ledger = ledger_with(&["aaa"]);
        assert_eq!(ledger.generation(&id("aaa")), 1);
        ledger.remove(&id("aaa")).unwrap();
        assert_eq!(ledger.generation(&id("aaa")), 1);
        assert_eq!(ledger.forget(&id("aaa")), None);
        assert_eq!(ledger.generation(&id("aaa")), 2);
        assert_eq!(ledger.generation(&id("bbb")), 0);
    }

    #[test]
    fn remove_returns_the_name() {
        let mut ledger = ledger_with(&["aaa", "bbb"]);
        assert_eq!(ledger.remove(&id("aaa")).as_deref(), Some("tenant:aaa"));
        assert_eq!(ledger.remove(&id("aaa")), None);
        assert!(!ledger.contains(&id("aaa")));
        assert!(ledger.contains(&id("bbb")));
        assert_eq!(ledger.len(), 1);
    }

    #[test]
    fn all_in_flight_returns_no_victims() {
        let mut ledger = ledger_with(&["aaa", "bbb", "ccc"]);
        let _held: Vec<_> = ["aaa", "bbb", "ccc"]
            .iter()
            .map(|value| hold(&mut ledger, value))
            .collect();
        assert!(ledger.evictable_overflow(1, &id("ccc")).is_empty());
    }

    #[test]
    fn a_released_entry_becomes_evictable_again() {
        let mut ledger = ledger_with(&["aaa", "bbb", "ccc"]);
        let held = hold(&mut ledger, "aaa");
        assert_eq!(ledger.evictable_overflow(1, &id("ccc")), [id("bbb")]);
        held.release();
        assert_eq!(
            ledger.evictable_overflow(1, &id("ccc")),
            [id("bbb"), id("aaa")]
        );
    }
}
