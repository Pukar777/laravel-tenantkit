//! The process-wide queue in front of a SQLite central database.
//!
//! One lock per central connection name, shared by every [`SqlTenantRepository`] built over that
//! name: tests and applications build several repositories, and a queue per instance would let
//! them starve each other exactly as no queue would.
//!
//! [`SqlTenantRepository`]: super::SqlTenantRepository

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use tokio::sync::RwLock;

/// The lock of one central connection: writers take it exclusively, readers share it.
pub(super) type CentralTurns = Arc<RwLock<()>>;

static TURNS: OnceLock<Mutex<HashMap<String, CentralTurns>>> = OnceLock::new();

/// The lock of the central connection called `connection`, created on first use.
///
/// The std mutex is held only to look the lock up, never across an await. A poisoned mutex is
/// still usable: its map is only ever inserted into, so a panic cannot leave it half-updated.
pub(super) fn central_turns(connection: &str) -> CentralTurns {
    let registry = TURNS.get_or_init(Mutex::default);
    let mut turns = registry.lock().unwrap_or_else(PoisonError::into_inner);
    Arc::clone(turns.entry(connection.to_owned()).or_default())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]
    use std::sync::Arc;

    use super::{TURNS, central_turns};

    #[test]
    fn one_name_gives_one_lock_and_another_name_another() {
        let first = central_turns("turns-test-shared");
        let again = central_turns("turns-test-shared");
        let other = central_turns("turns-test-other");

        assert!(Arc::ptr_eq(&first, &again));
        assert!(!Arc::ptr_eq(&first, &other));
    }

    #[test]
    fn a_poisoned_registry_still_hands_out_locks() {
        let poisoner = std::thread::spawn(|| {
            let _held = TURNS.get_or_init(Default::default).lock().unwrap();
            panic!("poison the registry");
        });
        assert!(poisoner.join().is_err());

        let first = central_turns("turns-test-poisoned");
        let again = central_turns("turns-test-poisoned");

        assert!(Arc::ptr_eq(&first, &again));
    }
}
