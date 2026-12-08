//! The tenant migrator: runs the application's **tenant** migration set against one tenant's
//! database, under a per-tenant lock.
//!
//! The tenant set is compiled with `laravel::db::migrations!` and is never registered on the
//! application (`with_migrations`), so `laravel migrate` never applies it to the central
//! database. [`TenantMigrator`] hands it to the framework's `Migrator` directly, on the
//! tenant's own connection (spike S2). The framework takes no lock around a migration run, so
//! concurrent runs on one database collide; a [`MigrationLock`] serialises them.

use std::fs::{File, TryLockError};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use laravel::db::Migrations;
use laravel_database::db::migrations::Migrator;
use tokio::time::{Instant, sleep};

use crate::error::TenancyError;
use crate::naming;
use crate::tenancy::Tenancy;
use crate::tenant::Tenant;
use crate::util::{BoxFuture, contained_path};

#[cfg(feature = "postgres")]
const PG_POLL_INTERVAL: Duration = Duration::from_millis(50);
const SQLITE_POLL_INTERVAL: Duration = Duration::from_millis(25);

/// Serialises migration runs of one tenant.
pub trait MigrationLock: Send + Sync + 'static {
    /// Runs `work` while holding the tenant's lock and releases the lock on every path (success,
    /// error, panic, cancellation).
    ///
    /// # Errors
    ///
    /// [`TenancyError::Conflict`] when the lock is not acquired within the lock's timeout, the
    /// error of `work` otherwise, or a [`TenancyError::Migration`] when the lock itself fails.
    fn guard<'a>(
        &'a self,
        tenant: &'a Tenant,
        work: BoxFuture<'a, Result<usize, TenancyError>>,
    ) -> BoxFuture<'a, Result<usize, TenancyError>>;
}

/// The SQL that tries to take the transaction-scoped advisory lock.
#[cfg(feature = "postgres")]
const PG_TRY_LOCK_SQL: &str = "SELECT pg_try_advisory_xact_lock($1)";

/// A PostgreSQL advisory lock held by one transaction on the admin connection.
///
/// The transaction polls `pg_try_advisory_xact_lock(key)` every 50 ms until it has the lock or
/// the timeout passes, then runs the migration inside it. The commit releases the lock on every
/// path, including an error or a dropped future (the transaction rolls back). A session-level
/// lock is not used because a pooled connection cannot be trusted to still hold it (plan R3).
///
/// The admin connection is held for the whole migration run, and a central
/// `idle_in_transaction_session_timeout` shorter than the run aborts it (plan K6). Queries the
/// migration makes on the admin connection's own name would join this transaction; the tenant
/// migration runs on the tenant's connection and does not.
#[cfg(feature = "postgres")]
#[derive(Debug)]
pub struct PgAdvisoryLock {
    admin: laravel::db::AnyConnection,
    timeout: Duration,
}

#[cfg(feature = "postgres")]
impl PgAdvisoryLock {
    /// A lock on the `admin` connection that gives up with [`TenancyError::Conflict`] after
    /// `timeout`.
    ///
    /// `admin` must be an on-demand handle (`DatabaseManager::connect`, whose name is
    /// `on-demand`), never a registered connection such as the central one. The lock holds a
    /// transaction on `admin` for the whole migration; on a registered connection the queries a
    /// tenant migration makes on that connection would join the transaction, and a lock taken
    /// inside a caller's transaction would outlive the migration. The handle is also opted out
    /// of ambient transactions (`outside_transaction`), so nothing joins one whatever its name.
    /// A connection an application registers under the name `on-demand` itself would pass the
    /// name check, but still gets that opt-out.
    ///
    /// # Errors
    ///
    /// [`TenancyError::Config`] when `admin` is a registered connection or not PostgreSQL.
    pub fn new(
        admin: laravel::db::AnyConnection,
        timeout: Duration,
    ) -> Result<Self, TenancyError> {
        Ok(Self {
            admin: crate::util::require_pg_admin(admin)?,
            timeout,
        })
    }
}

#[cfg(feature = "postgres")]
async fn acquire_xact_lock(
    tx: &mut laravel::db::AnyTransaction<'_>,
    key: i64,
    timeout: Duration,
) -> laravel::Result<bool> {
    let deadline = Instant::now() + timeout;
    loop {
        let acquired = tx.query(PG_TRY_LOCK_SQL).bind(key).scalar::<bool>().await?;
        if acquired == Some(true) {
            return Ok(true);
        }
        if Instant::now() >= deadline {
            return Ok(false);
        }
        sleep(PG_POLL_INTERVAL).await;
    }
}

#[cfg(feature = "postgres")]
impl MigrationLock for PgAdvisoryLock {
    fn guard<'a>(
        &'a self,
        tenant: &'a Tenant,
        work: BoxFuture<'a, Result<usize, TenancyError>>,
    ) -> BoxFuture<'a, Result<usize, TenancyError>> {
        Box::pin(async move {
            let key = naming::advisory_lock_key(&tenant.id);
            let mut outcome: Option<Result<usize, TenancyError>> = None;
            let slot = &mut outcome;
            self.admin
                .transaction(async |tx| {
                    if acquire_xact_lock(tx, key, self.timeout).await? {
                        *slot = Some(work.await);
                    }
                    Ok(())
                })
                .await
                .map_err(|error| TenancyError::migration_from(&error))?;
            // `None` means the lock was not acquired in time.
            outcome.unwrap_or(Err(TenancyError::Conflict))
        })
    }
}

/// A lock on `<dir>/<id>.sqlite.lock` taken with `File::try_lock` (flock), polled every 25 ms.
///
/// The lock belongs to the open file, so two opens in one process conflict, and it is released
/// when the file is dropped: on completion, error, panic or cancellation. The lock file is left
/// behind (empty) so a concurrent opener never locks a different inode.
#[derive(Debug)]
pub struct SqliteFileLock {
    dir: PathBuf,
    timeout: Duration,
}

impl SqliteFileLock {
    /// A lock in `dir` that gives up with [`TenancyError::Conflict`] after `timeout`.
    #[must_use]
    pub fn new(dir: PathBuf, timeout: Duration) -> Self {
        Self { dir, timeout }
    }

    async fn acquire(&self, tenant: &Tenant) -> Result<File, TenancyError> {
        let file_name = format!("{}.lock", naming::sqlite_file_name(&tenant.id));
        let path = contained_path(&self.dir, &file_name)?;
        let dir = self.dir.clone();
        let file = tokio::task::spawn_blocking(move || open_lock_file(&dir, &path))
            .await
            .map_err(|error| TenancyError::migration_from(&error))?
            .map_err(|error| TenancyError::migration_from(&error))?;
        let deadline = Instant::now() + self.timeout;
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(file),
                Err(TryLockError::WouldBlock) => {
                    if Instant::now() >= deadline {
                        return Err(TenancyError::Conflict);
                    }
                    sleep(SQLITE_POLL_INTERVAL).await;
                }
                Err(TryLockError::Error(error)) => {
                    return Err(TenancyError::migration_from(&error));
                }
            }
        }
    }
}

/// Creates the directory and opens the lock file (created if missing, never truncated, owner
/// only on Unix).
fn open_lock_file(dir: &std::path::Path, path: &std::path::Path) -> std::io::Result<File> {
    std::fs::create_dir_all(dir)?;
    let mut options = std::fs::OpenOptions::new();
    options.create(true).truncate(false).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

impl MigrationLock for SqliteFileLock {
    fn guard<'a>(
        &'a self,
        tenant: &'a Tenant,
        work: BoxFuture<'a, Result<usize, TenancyError>>,
    ) -> BoxFuture<'a, Result<usize, TenancyError>> {
        Box::pin(async move {
            let held = self.acquire(tenant).await?;
            let result = work.await;
            drop(held);
            result
        })
    }
}

/// Runs the tenant migration set against a tenant.
pub struct TenantMigrator {
    migrations: Migrations,
    lock: Arc<dyn MigrationLock>,
    tenancy: Arc<Tenancy>,
}

impl std::fmt::Debug for TenantMigrator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TenantMigrator").finish_non_exhaustive()
    }
}

impl TenantMigrator {
    /// A migrator for the `migrations` set (compiled with `laravel::db::migrations!` and never
    /// registered on the application), serialised by `lock` and run inside `tenancy`'s scope.
    #[must_use]
    pub fn new(
        migrations: Migrations,
        lock: Arc<dyn MigrationLock>,
        tenancy: Arc<Tenancy>,
    ) -> Self {
        Self {
            migrations,
            lock,
            tenancy,
        }
    }

    /// Takes the tenant's lock, then runs the pending migrations inside
    /// [`Tenancy::run`], on the tenant's own connection. Returns how many migrations ran (zero
    /// when the tenant is up to date).
    ///
    /// The tenant's database must already exist: a tenant that was never provisioned fails
    /// closed. The framework creates the `migrations` table itself.
    ///
    /// # Errors
    ///
    /// [`TenancyError::Conflict`] when the lock times out, [`TenancyError::Migration`] when a
    /// migration or the connection fails (the text holds no URL, password or SQL), or the error
    /// of a bootstrapper that could not be entered.
    pub async fn migrate(&self, tenant: &Arc<Tenant>) -> Result<usize, TenancyError> {
        let work: BoxFuture<'_, Result<usize, TenancyError>> = Box::pin(self.run(tenant));
        self.lock.guard(tenant, work).await
    }

    async fn run(&self, tenant: &Arc<Tenant>) -> Result<usize, TenancyError> {
        let migrations = &self.migrations;
        let ran = self
            .tenancy
            .run(Arc::clone(tenant), async move {
                let connection = laravel::db::connection(&naming::connection_name(&tenant.id))?;
                Migrator {
                    connection,
                    migrations,
                }
                .migrate(|_| {})
                .await
            })
            .await?;
        ran.map_err(|error| TenancyError::migration_from(&error))
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]
    #[cfg(feature = "postgres")]
    use super::PG_TRY_LOCK_SQL;

    #[cfg(feature = "postgres")]
    #[test]
    fn the_pg_lock_is_transaction_scoped_and_binds_its_key() {
        assert_eq!(PG_TRY_LOCK_SQL, "SELECT pg_try_advisory_xact_lock($1)");
        assert!(!PG_TRY_LOCK_SQL.contains("pg_advisory_lock("));
        assert!(!PG_TRY_LOCK_SQL.contains("session"));
    }
}
