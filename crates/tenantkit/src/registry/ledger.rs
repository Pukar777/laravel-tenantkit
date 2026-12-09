//! The registry's bookkeeping: which tenants have a registered pool, what each one points at,
//! how recently it was used, and how much work is in flight on it. Pure data, no I/O.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::fingerprint::Fingerprint;
use crate::id::TenantId;

struct Entry {
    name: String,
    fingerprint: Fingerprint,
    last_used: u64,
    /// Shared with every [`Lease`](super::Lease) taken on this entry.
    in_flight: Arc<AtomicUsize>,
}

/// Registered tenant pools. Recency is a monotonically increasing tick, so no LRU crate is needed.
pub(super) struct Ledger {
    entries: HashMap<TenantId, Entry>,
    tick: u64,
}

impl Ledger {
    pub(super) fn new() -> Self {
        Self {
            entries: HashMap::new(),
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

    /// Marks the entry as just used and returns its in-flight counter.
    pub(super) fn touch(&mut self, id: &TenantId) -> Option<Arc<AtomicUsize>> {
        let tick = self.next_tick();
        let entry = self.entries.get_mut(id)?;
        entry.last_used = tick;
        Some(Arc::clone(&entry.in_flight))
    }

    /// Registers or replaces the entry. A replaced entry keeps its in-flight counter (leases on
    /// the old pool are still outstanding) and only gets the new name, fingerprint and tick.
    /// Returns the shared counter.
    pub(super) fn insert(
        &mut self,
        id: TenantId,
        name: String,
        fingerprint: Fingerprint,
    ) -> Arc<AtomicUsize> {
        let last_used = self.next_tick();
        let in_flight = self
            .entries
            .get(&id)
            .map_or_else(Arc::default, |entry| Arc::clone(&entry.in_flight));
        self.entries.insert(
            id,
            Entry {
                name,
                fingerprint,
                last_used,
                in_flight: Arc::clone(&in_flight),
            },
        );
        in_flight
    }

    /// Removes the entry and returns its connection name.
    pub(super) fn remove(&mut self, id: &TenantId) -> Option<String> {
        self.entries.remove(id).map(|entry| entry.name)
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
            .filter(|(id, entry)| *id != protect && entry.in_flight.load(Ordering::Acquire) == 0)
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
    fn in_flight(&self, id: &TenantId) -> Option<usize> {
        self.entries
            .get(id)
            .map(|entry| entry.in_flight.load(Ordering::Acquire))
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
            ledger.insert(id(value), format!("tenant:{value}"), fp(value));
        }
        ledger
    }

    fn hold(ledger: &mut Ledger, value: &str) -> Arc<AtomicUsize> {
        let counter = ledger.touch(&id(value)).unwrap();
        counter.fetch_add(1, Ordering::AcqRel);
        counter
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
    fn replace_keeps_a_single_entry_and_resets_nothing_else() {
        let mut ledger = ledger_with(&["aaa", "bbb"]);
        let before = hold(&mut ledger, "aaa");

        let after = ledger.insert(id("aaa"), "tenant:aaa".to_owned(), fp("moved"));

        assert_eq!(ledger.len(), 2);
        assert!(
            Arc::ptr_eq(&before, &after),
            "the in-flight counter is shared"
        );
        assert_eq!(ledger.in_flight(&id("aaa")), Some(1));
        assert_eq!(ledger.get(&id("aaa")), Some(&fp("moved")));
        // The replacement counts as a use: `bbb` is now the oldest.
        assert_eq!(ledger.evictable_overflow(1, &id("zzz")), [id("bbb")]);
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
        held.fetch_sub(1, Ordering::AcqRel);
        assert_eq!(
            ledger.evictable_overflow(1, &id("ccc")),
            [id("bbb"), id("aaa")]
        );
    }
}
