//! The versioned target resolver and the readers of
//! `concurrent_rotation_and_ensure_never_serve_the_old_target`.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;

use laravel::config::database::{ConnectionConfig, SqliteOptions};
use laravel::db::{self, AssertSqlSafe};
use tenantkit::{Fingerprint, TargetResolver, TenancyError, Tenant, TenantTarget};

use crate::common::harness::Harness;
use crate::common::tenant;

pub const ROTATIONS: u64 = 1_000;
pub const READERS: usize = 4;
/// One resolve in this many is held back until a newer lease exists.
const STRAGGLER_EVERY: u64 = 4;
/// How long a reader holds its lease before it queries by name.
const LEASE_TO_QUERY: Duration = Duration::from_micros(300);

/// One file for every version. A connection learns its version from its initialization SQL, so
/// a read tells which registration served it.
///
/// A stale registration lasts only until the next `ensure` replaces it. It is visible only if
/// it lands between another reader's lease and that reader's query, so this resolver and
/// [`served_version`] force that order: some resolves return late, after a reader that began
/// after a newer version has its lease, and that reader waits before it queries.
pub struct VersionedTargets {
    pub file: PathBuf,
    pub source: AtomicU64,
    /// The newest version that was published when a reader now holding a lease began.
    pub leased: AtomicU64,
    pub resolves: AtomicU64,
    pub overtaken: AtomicUsize,
}

impl VersionedTargets {
    /// Blocks until a lease newer than `version` exists, or gives up.
    fn wait_to_be_overtaken(&self, version: u64) {
        for _ in 0..100 {
            if self.leased.load(Ordering::SeqCst) > version {
                self.overtaken.fetch_add(1, Ordering::SeqCst);
                return;
            }
            std::thread::sleep(Duration::from_micros(50));
        }
    }
}

impl TargetResolver for VersionedTargets {
    fn target(&self, _tenant: &Tenant) -> Result<TenantTarget, TenancyError> {
        let version = self.source.load(Ordering::SeqCst);
        let call = self.resolves.fetch_add(1, Ordering::SeqCst);
        if call.is_multiple_of(STRAGGLER_EVERY) {
            self.wait_to_be_overtaken(version);
        }
        let options = SqliteOptions::new()
            .filename(&self.file)
            .create_if_missing(false);
        let init = format!("CREATE TEMP TABLE target_version AS SELECT {version} AS v");
        Ok(TenantTarget {
            config: ConnectionConfig::sqlite(options).initialize(AssertSqlSafe(init)),
            fingerprint: Fingerprint::new(format!("v{version}"), None),
        })
    }
}

/// The version of the registration that serves the tenant, `None` when the read failed.
/// `floor` is the version the caller must be served at least.
pub async fn served_version(
    harness: &Harness,
    targets: &VersionedTargets,
    floor: u64,
) -> Option<u64> {
    let read = harness
        .tenancy
        .run(tenant("acme"), async {
            targets.leased.fetch_max(floor, Ordering::SeqCst);
            std::thread::sleep(LEASE_TO_QUERY);
            db::query!("SELECT v FROM target_version")
                .scalar::<i64>()
                .await
        })
        .await
        .ok()?
        .ok()??;
    u64::try_from(read).ok()
}

/// What the rotator and the readers share.
pub struct Rotation {
    pub harness: Harness,
    pub targets: Arc<VersionedTargets>,
    pub published: AtomicU64,
    pub highest_served: AtomicU64,
    pub successes: AtomicUsize,
}

/// Reads until the last rotation. A read is never older than what was published, or served to
/// anyone, before it began.
pub async fn read_while_rotating(shared: Arc<Rotation>) {
    while shared.published.load(Ordering::SeqCst) < ROTATIONS {
        let published = shared.published.load(Ordering::SeqCst);
        let floor = published.max(shared.highest_served.load(Ordering::SeqCst));
        if let Some(served) = served_version(&shared.harness, &shared.targets, floor).await {
            assert!(served >= floor, "served {served} after {floor}");
            shared.highest_served.fetch_max(served, Ordering::SeqCst);
            shared.successes.fetch_add(1, Ordering::SeqCst);
        }
        tokio::task::yield_now().await;
    }
}
