//! The SQLite provisioner: one file per tenant.

use std::path::{Path, PathBuf};

use laravel::db::Driver;

use super::{DropConfirmation, Provisioner, require_confirmation};
use crate::error::TenancyError;
use crate::naming;
use crate::tenant::Tenant;
use crate::util::{BoxFuture, contained_path};

/// Suffixes of the files SQLite keeps next to a database file.
const SIBLING_SUFFIXES: [&str; 3] = ["-wal", "-shm", "-journal"];

/// Creates and removes `<dir>/<id>.sqlite`.
///
/// The file is created owner-only (`0o600` on Unix) and never truncated. Every operation first
/// checks that the path is a direct child of the directory. File operations run on the blocking
/// thread pool.
///
/// `destroy` removes the database file and its `-wal`, `-shm` and `-journal` siblings. It leaves
/// `<id>.sqlite.lock`, the migration lock file of [`SqliteFileLock`](crate::SqliteFileLock),
/// behind: deleting a lock file another process may hold would let two processes lock
/// different files for one tenant. The empty file is reused when the tenant is created again.
///
/// `destroy` performs no check of its own that the tenant's database or file is not the central
/// one (a provisioner does not know the template). Call it through
/// [`Provisioning::destroy`](super::Provisioning::destroy), which refuses a tenant whose target
/// would reach the central database, never directly.
#[derive(Debug, Clone)]
pub struct SqliteProvisioner {
    dir: PathBuf,
}

impl SqliteProvisioner {
    /// A provisioner that keeps tenant files in `dir`.
    #[must_use]
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    fn path(&self, tenant: &Tenant) -> Result<PathBuf, TenancyError> {
        contained_path(&self.dir, &naming::sqlite_file_name(&tenant.id))
    }
}

/// Runs a blocking file operation on the blocking pool.
async fn blocking<T, F>(operation: F) -> Result<T, TenancyError>
where
    T: Send + 'static,
    F: FnOnce() -> std::io::Result<T> + Send + 'static,
{
    tokio::task::spawn_blocking(operation)
        .await
        .map_err(|error| TenancyError::provisioning_from(&error))?
        .map_err(|error| TenancyError::provisioning_from(&error))
}

fn create_file(dir: &Path, path: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let mut options = std::fs::OpenOptions::new();
    // `append` without `truncate`: an existing database is never emptied.
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path).map(drop)
}

fn remove_file_if_present(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

fn remove_database_files(path: &Path) -> std::io::Result<()> {
    remove_file_if_present(path)?;
    for suffix in SIBLING_SUFFIXES {
        let mut sibling = path.as_os_str().to_owned();
        sibling.push(suffix);
        remove_file_if_present(Path::new(&sibling))?;
    }
    Ok(())
}

impl Provisioner for SqliteProvisioner {
    fn driver(&self) -> Driver {
        Driver::Sqlite
    }

    fn create<'a>(&'a self, tenant: &'a Tenant) -> BoxFuture<'a, Result<(), TenancyError>> {
        Box::pin(async move {
            let path = self.path(tenant)?;
            let dir = self.dir.clone();
            blocking(move || create_file(&dir, &path)).await
        })
    }

    fn exists<'a>(&'a self, tenant: &'a Tenant) -> BoxFuture<'a, Result<bool, TenancyError>> {
        Box::pin(async move {
            let path = self.path(tenant)?;
            blocking(move || Ok(path.is_file())).await
        })
    }

    fn destroy<'a>(
        &'a self,
        tenant: &'a Tenant,
        confirm: &'a DropConfirmation,
    ) -> BoxFuture<'a, Result<(), TenancyError>> {
        Box::pin(async move {
            require_confirmation(confirm, &tenant.id)?;
            let path = self.path(tenant)?;
            blocking(move || remove_database_files(&path)).await
        })
    }
}
