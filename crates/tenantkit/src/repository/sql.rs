//! [`SqlTenantRepository`]: the repository on the central database.

mod domains;
mod provisioning;
mod turns;

use laravel::db::{self, Connection, Driver, Transaction};
use laravel::time::Timestamp;
use tokio::sync::{RwLockReadGuard, RwLockWriteGuard};

use self::turns::{CentralTurns, central_turns};
use super::TenantRepository;
use crate::domain::DomainName;
use crate::error::TenancyError;
use crate::id::TenantId;
use crate::provision::{ProvisioningState, ProvisioningStep};
use crate::status::{Strategy, TenantStatus};
use crate::tenant::{NewTenant, Tenant};
use crate::util::BoxFuture;

/// The central registry stored in the `tenants` and `domains` tables of one named connection.
///
/// The connection is resolved by name on every call and is never the default connection, so the
/// repository keeps working while a tenant scope has made another connection the default. Every
/// value is a bound parameter; no SQL is built from input.
///
/// # SQLite
///
/// SQLite lets one connection write at a time, and it starves the unlucky: a writer that finds
/// the file locked polls with a growing sleep until the busy timeout (5 s by default), while a
/// writer that has just committed asks again at once and wins over the sleepers. The framework
/// gives each SQLite connection its own worker thread and opens a writable database file in WAL
/// mode unless the connection sets a journal mode (`laravel-rust-database` 0.5.0,
/// `db/driver/sqlite.rs`, the module docs and the pragmas of the open function), so readers
/// normally run beside the writer. In a rollback-journal mode every commit also locks readers
/// out, and a read can then starve behind a run of back-to-back commits in the same way. Under
/// steady load that surfaces as "the database is locked" errors from creates, lookups and
/// request identification alike.
///
/// The repository therefore queues its own central access in this process before it reaches the
/// file: writes (`create`, `add_domain`, `remove_domain`, `transition` and the provisioning
/// writes) take the turn exclusively, first-come first-served, and every read (`find`, `find_by_domain`, `all`,
/// `domains_of`, `provisioning_state` and the existence checks inside the writes) takes it shared. Reads run together and wait only for writes inside
/// the queue (the one in progress and those queued ahead of them), not for SQLite's lock polling.
/// The queue is one per central connection name for the whole process, not per instance: every
/// repository over the same name, clones and separately built ones alike, shares it. Postgres and
/// MySQL lock rows and take no turn.
///
/// What is outside the queue still meets SQLite's own busy handling: the application's other
/// queries on the same file (sessions, cache, jobs), any other process, and a second connection
/// name that points at the same file. For that, put `?journal_mode=wal&busy_timeout=30000` in
/// the central connection's SQLite URL. WAL (already the default for a writable file) lets
/// readers and the writer run side by side and shortens every commit, and a generous busy
/// timeout covers the rest. Keep transactions on the file short.
///
/// On SQLite, do not call the repository, or anything that identifies a tenant, inside a central
/// transaction. Your transaction can hold SQLite's write lock while it waits for the queue's turn,
/// and the writer holding that turn can be waiting on your lock; this resolves only when
/// `busy_timeout` expires. A write that is cancelled mid-transaction frees its turn before the
/// rollback finishes, so the next writer may briefly meet SQLite's own busy handling, bounded by
/// `busy_timeout`.
#[derive(Debug, Clone)]
pub struct SqlTenantRepository {
    central: String,
    /// Held while a query runs on SQLite; unused on other drivers. Shared process-wide by every
    /// repository over the same connection name.
    central_turns: CentralTurns,
}

impl SqlTenantRepository {
    /// A repository on the connection called `central_connection`. The name is resolved on each
    /// call, so an unknown name is a [`TenancyError::Database`] at the first query.
    pub fn new(central_connection: impl Into<String>) -> Self {
        let central = central_connection.into();
        Self {
            central_turns: central_turns(&central),
            central,
        }
    }

    /// Waits for the exclusive turn to write when the central database is SQLite, whose single
    /// writer is otherwise taken by whoever polls at the right moment. Other databases lock
    /// rows and need no queue. Take it before the write, never inside it, and never twice.
    /// Never take a read turn while holding this one: the lock is not re-entrant, so it would
    /// deadlock.
    async fn write_turn(&self, driver: Driver) -> Option<RwLockWriteGuard<'_, ()>> {
        match driver {
            Driver::Sqlite => Some(self.central_turns.write().await),
            _ => None,
        }
    }

    /// Waits for a shared turn to read when the central database is SQLite: reads run together
    /// but not while a write is queued or running. Take it around one query, never while
    /// holding the write turn, and never twice.
    async fn read_turn(&self, driver: Driver) -> Option<RwLockReadGuard<'_, ()>> {
        match driver {
            Driver::Sqlite => Some(self.central_turns.read().await),
            _ => None,
        }
    }

    /// [`tenant_exists`] inside a read turn. Call it only when no turn is held.
    async fn tenant_registered(
        &self,
        central: &Connection,
        id: &str,
    ) -> Result<bool, TenancyError> {
        let _turn = self.read_turn(central.driver()).await;
        tenant_exists(central, id).await
    }

    /// [`domain_exists`] inside a read turn. Call it only when no turn is held.
    async fn domain_registered(
        &self,
        central: &Connection,
        domain: &str,
    ) -> Result<bool, TenancyError> {
        let _turn = self.read_turn(central.driver()).await;
        domain_exists(central, domain).await
    }

    fn connection(&self) -> Result<Connection, TenancyError> {
        // The framework's error is not echoed: it may describe the connection's configuration.
        db::connection(&self.central).map_err(|_| {
            TenancyError::Database(format!(
                "the central connection `{}` is not available; set DB_CONNECTION or TENANCY_CENTRAL_CONNECTION to a defined connection",
                self.central
            ))
        })
    }
}

/// A `tenants` row as stored.
#[derive(db::FromRow)]
struct TenantRow {
    id: String,
    status: String,
    strategy: String,
    #[db(json)]
    data: serde_json::Value,
    created_at: Option<Timestamp>,
}

impl TryFrom<TenantRow> for Tenant {
    type Error = TenancyError;

    fn try_from(row: TenantRow) -> Result<Self, TenancyError> {
        // The stored values are never echoed: these are 500s whose text must stay generic.
        let id = TenantId::parse(&row.id)
            .map_err(|_| TenancyError::Database("unexpected id in the tenants table".into()))?;
        let status = row
            .status
            .parse::<TenantStatus>()
            .map_err(|_| TenancyError::Database("unexpected status in the tenants table".into()))?;
        let strategy = row.strategy.parse::<Strategy>().map_err(|_| {
            TenancyError::Database("unexpected strategy in the tenants table".into())
        })?;
        let created_at = row.created_at.ok_or_else(|| {
            TenancyError::Database("missing created_at in the tenants table".into())
        })?;
        Ok(Self {
            id,
            status,
            strategy,
            data: row.data,
            created_at,
        })
    }
}

fn decode_domain(value: &str) -> Result<DomainName, TenancyError> {
    DomainName::parse(value)
        .map_err(|_| TenancyError::Database("unexpected domain in the domains table".into()))
}

async fn tenant_exists(central: &Connection, id: &str) -> Result<bool, TenancyError> {
    let found = db::query!(central, "SELECT 1 FROM tenants WHERE id = {id}")
        .select_one()
        .await?;
    Ok(found.is_some())
}

async fn domain_exists(central: &Connection, domain: &str) -> Result<bool, TenancyError> {
    let found = db::query!(central, "SELECT 1 FROM domains WHERE domain = {domain}")
        .select_one()
        .await?;
    Ok(found.is_some())
}

async fn insert_domain(
    tx: &mut Transaction<'_>,
    tenant_id: &str,
    domain: &str,
    now: Timestamp,
) -> laravel::Result<()> {
    db::query!(
        tx,
        "INSERT INTO domains (domain, tenant_id, created_at, updated_at) \
         VALUES ({domain}, {tenant_id}, {now}, {now})"
    )
    .insert()
    .await?;
    Ok(())
}

async fn insert_tenant(
    tx: &mut Transaction<'_>,
    new: &NewTenant,
    now: Timestamp,
) -> laravel::Result<()> {
    let (id, status, strategy) = (
        new.id.as_str(),
        TenantStatus::Pending.as_str(),
        new.strategy.as_str(),
    );
    let data = &new.data;
    db::query!(
        tx,
        "INSERT INTO tenants (id, status, strategy, data, created_at, updated_at) \
         VALUES ({id}, {status}, {strategy}, {data}, {now}, {now})"
    )
    .insert()
    .await?;
    Ok(())
}

/// The current time cut to whole microseconds, the precision the databases store, so a value
/// returned after an insert equals the value read back.
fn now_micros() -> Timestamp {
    let now = laravel::now().timestamp();
    Timestamp::from_microsecond(now.as_microsecond()).unwrap_or(now)
}

/// Inserts the tenant and then its domains. The first statement is a write on purpose: a
/// transaction that starts with a read and then upgrades to a write fails at once with
/// `SQLITE_BUSY` under concurrency, while a first write waits for the busy timeout.
async fn write_tenant(
    tx: &mut Transaction<'_>,
    new: &NewTenant,
    domains: &[DomainName],
    now: Timestamp,
) -> laravel::Result<()> {
    insert_tenant(tx, new, now).await?;
    for domain in domains {
        insert_domain(tx, new.id.as_str(), domain.as_str(), now).await?;
    }
    Ok(())
}

impl SqlTenantRepository {
    async fn do_create(
        &self,
        new: &NewTenant,
        domains: &[DomainName],
    ) -> Result<Tenant, TenancyError> {
        let central = self.connection()?;
        let now = now_micros();
        let turn = self.write_turn(central.driver()).await;
        let written = central
            .transaction(async |tx| write_tenant(tx, new, domains, now).await)
            .await;
        drop(turn);
        match written {
            Ok(()) => Ok(Tenant {
                id: new.id.clone(),
                status: TenantStatus::Pending,
                strategy: new.strategy,
                data: new.data.clone(),
                created_at: now,
            }),
            Err(error) if db::is_unique_violation(&error) => {
                // The transaction rolled back, so nothing of ours is stored: if the id exists
                // somebody else owns it, otherwise a domain was the clash.
                if self.tenant_registered(&central, new.id.as_str()).await? {
                    Err(TenancyError::AlreadyExists)
                } else {
                    Err(TenancyError::DomainTaken)
                }
            }
            Err(error) => Err(error.into()),
        }
    }

    async fn do_add_domain(&self, id: &TenantId, domain: &DomainName) -> Result<(), TenancyError> {
        let central = self.connection()?;
        let (tenant_id, name) = (id.as_str(), domain.as_str());
        if !self.tenant_registered(&central, tenant_id).await? {
            return Err(TenancyError::TenantNotFound);
        }
        if self.domain_registered(&central, name).await? {
            return Err(TenancyError::DomainTaken);
        }
        let now = now_micros();
        let turn = self.write_turn(central.driver()).await;
        let inserted = central
            .transaction(async |tx| insert_domain(tx, tenant_id, name, now).await)
            .await;
        drop(turn);
        match inserted {
            Ok(()) => Ok(()),
            Err(error) if db::is_unique_violation(&error) => Err(TenancyError::DomainTaken),
            Err(error) if db::is_foreign_key_violation(&error) => Err(TenancyError::TenantNotFound),
            Err(error) => Err(error.into()),
        }
    }

    async fn do_transition(
        &self,
        id: &TenantId,
        from: TenantStatus,
        to: TenantStatus,
    ) -> Result<bool, TenancyError> {
        if !from.can_transition_to(to) {
            return Err(TenancyError::InvalidTransition { from, to });
        }
        let central = self.connection()?;
        let (id, from, to) = (id.as_str(), from.as_str(), to.as_str());
        let now = now_micros();
        let turn = self.write_turn(central.driver()).await;
        // In a transaction on purpose: the framework runs a query on a pooled connection again
        // after a lost connection, and a second run of a change that had committed matches no
        // row, which would be reported as a conflict. A transaction's queries and its commit are
        // not retried (laravel-rust-database 0.5.0, `db/transaction.rs`).
        let changed = central
            .transaction(async |tx| {
                db::query!(
                    tx,
                    "UPDATE tenants SET status = {to}, updated_at = {now} \
                     WHERE id = {id} AND status = {from}"
                )
                .update()
                .await
            })
            .await;
        drop(turn);
        Ok(changed? == 1)
    }
}

impl TenantRepository for SqlTenantRepository {
    fn find<'a>(&'a self, id: &'a TenantId) -> BoxFuture<'a, Result<Option<Tenant>, TenancyError>> {
        Box::pin(async move {
            let central = self.connection()?;
            let _turn = self.read_turn(central.driver()).await;
            let id = id.as_str();
            let row = db::query!(
                central,
                "SELECT tenants.id, tenants.status, tenants.strategy, tenants.data, \
                 tenants.created_at FROM tenants WHERE tenants.id = {id}"
            )
            // The status decides access: never a lagging replica.
            .use_write_connection()
            .select_one_as::<TenantRow>()
            .await?;
            row.map(Tenant::try_from).transpose()
        })
    }

    fn find_by_domain<'a>(
        &'a self,
        domain: &'a DomainName,
    ) -> BoxFuture<'a, Result<Option<Tenant>, TenancyError>> {
        Box::pin(async move {
            let central = self.connection()?;
            let _turn = self.read_turn(central.driver()).await;
            let domain = domain.as_str();
            let row = db::query!(
                central,
                "SELECT tenants.id, tenants.status, tenants.strategy, tenants.data, \
                 tenants.created_at FROM domains \
                 JOIN tenants ON tenants.id = domains.tenant_id \
                 WHERE domains.domain = {domain}"
            )
            .use_write_connection()
            .select_one_as::<TenantRow>()
            .await?;
            row.map(Tenant::try_from).transpose()
        })
    }

    fn all(&self) -> BoxFuture<'_, Result<Vec<Tenant>, TenancyError>> {
        Box::pin(async move {
            let central = self.connection()?;
            let _turn = self.read_turn(central.driver()).await;
            let rows = db::query!(
                central,
                "SELECT tenants.id, tenants.status, tenants.strategy, tenants.data, \
                 tenants.created_at FROM tenants ORDER BY tenants.id"
            )
            .select_as::<TenantRow>()
            .await?;
            rows.into_iter().map(Tenant::try_from).collect()
        })
    }

    fn domains_of<'a>(
        &'a self,
        id: &'a TenantId,
    ) -> BoxFuture<'a, Result<Vec<DomainName>, TenancyError>> {
        Box::pin(async move {
            let central = self.connection()?;
            let _turn = self.read_turn(central.driver()).await;
            let id = id.as_str();
            let names = db::query!(
                central,
                "SELECT domain FROM domains WHERE tenant_id = {id} ORDER BY domain"
            )
            .select_as::<String>()
            .await?;
            names.iter().map(|name| decode_domain(name)).collect()
        })
    }

    fn create<'a>(
        &'a self,
        tenant: &'a NewTenant,
        domains: &'a [DomainName],
    ) -> BoxFuture<'a, Result<Tenant, TenancyError>> {
        Box::pin(self.do_create(tenant, domains))
    }

    fn add_domain<'a>(
        &'a self,
        id: &'a TenantId,
        domain: &'a DomainName,
    ) -> BoxFuture<'a, Result<(), TenancyError>> {
        Box::pin(self.do_add_domain(id, domain))
    }

    fn remove_domain<'a>(
        &'a self,
        id: &'a TenantId,
        domain: &'a DomainName,
    ) -> BoxFuture<'a, Result<bool, TenancyError>> {
        Box::pin(self.do_remove_domain(id, domain))
    }

    fn transition<'a>(
        &'a self,
        id: &'a TenantId,
        from: TenantStatus,
        to: TenantStatus,
    ) -> BoxFuture<'a, Result<bool, TenancyError>> {
        Box::pin(self.do_transition(id, from, to))
    }

    fn provisioning_state<'a>(
        &'a self,
        id: &'a TenantId,
    ) -> BoxFuture<'a, Result<Option<ProvisioningState>, TenancyError>> {
        Box::pin(self.do_provisioning_state(id))
    }

    fn claim_provisioning<'a>(
        &'a self,
        id: &'a TenantId,
        seen: &'a ProvisioningState,
        new_token: &'a str,
    ) -> BoxFuture<'a, Result<Option<ProvisioningState>, TenancyError>> {
        Box::pin(self.do_claim(id, seen, new_token))
    }

    fn record_step<'a>(
        &'a self,
        id: &'a TenantId,
        claim: &'a ProvisioningState,
        step: ProvisioningStep,
    ) -> BoxFuture<'a, Result<bool, TenancyError>> {
        Box::pin(self.do_record_step(id, claim, step))
    }

    fn finish_provisioning<'a>(
        &'a self,
        id: &'a TenantId,
        claim: &'a ProvisioningState,
        outcome: Result<(), &'a str>,
    ) -> BoxFuture<'a, Result<bool, TenancyError>> {
        Box::pin(self.do_finish(id, claim, outcome))
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]
    use std::pin::pin;
    use std::sync::Arc;
    use std::time::Duration;

    use laravel::Application;
    use laravel::container::Registrar;
    use laravel::db::Driver;
    use laravel::foundation::ServiceProvider;
    use laravel::testing::prelude::*;
    use tokio::time::timeout;

    use super::SqlTenantRepository;
    use crate::domain::DomainName;
    use crate::error::TenancyError;
    use crate::id::TenantId;
    use crate::migrations::central_migrations;
    use crate::repository::TenantRepository;
    use crate::tenant::NewTenant;

    const BRIEF: Duration = Duration::from_millis(150);
    const GENEROUS: Duration = Duration::from_secs(5);

    #[tokio::test]
    async fn repositories_over_one_connection_name_share_the_queue() {
        let first = SqlTenantRepository::new("queue-test-shared");
        let second = SqlTenantRepository::new("queue-test-shared");
        assert!(Arc::ptr_eq(&first.central_turns, &second.central_turns));

        let write = first.write_turn(Driver::Sqlite).await;
        assert!(write.is_some());

        let read = timeout(BRIEF, second.read_turn(Driver::Sqlite)).await;
        let another_write = timeout(BRIEF, second.write_turn(Driver::Sqlite)).await;
        assert!(read.is_err(), "a read ran during another instance's write");
        assert!(
            another_write.is_err(),
            "a write ran during another instance's write"
        );

        drop(write);
        let read = timeout(GENEROUS, second.read_turn(Driver::Sqlite)).await;
        assert!(read.is_ok_and(|turn| turn.is_some()));
    }

    #[tokio::test]
    async fn a_write_waits_for_readers_of_another_instance_and_readers_share() {
        let first = SqlTenantRepository::new("queue-test-readers");
        let second = SqlTenantRepository::new("queue-test-readers");

        let one = first.read_turn(Driver::Sqlite).await;
        let two = timeout(BRIEF, second.read_turn(Driver::Sqlite)).await;
        assert!(two.is_ok(), "readers must not exclude each other");
        let write = timeout(BRIEF, second.write_turn(Driver::Sqlite)).await;
        assert!(write.is_err(), "a write ran during a read");
        drop(one);
        drop(two);

        let write = timeout(GENEROUS, second.write_turn(Driver::Sqlite)).await;
        assert!(write.is_ok_and(|turn| turn.is_some()));
    }

    #[tokio::test]
    async fn another_connection_name_has_its_own_queue() {
        let held = SqlTenantRepository::new("queue-test-held");
        let free = SqlTenantRepository::new("queue-test-free");
        let _write = held.write_turn(Driver::Sqlite).await;

        let read = timeout(BRIEF, free.read_turn(Driver::Sqlite)).await;

        assert!(read.is_ok_and(|turn| turn.is_some()));
    }

    #[tokio::test]
    async fn other_databases_take_no_turn() {
        let repo = SqlTenantRepository::new("queue-test-postgres");
        let _write = repo.write_turn(Driver::Sqlite).await;

        for driver in [Driver::Postgres, Driver::MySql, Driver::MariaDb] {
            let read = timeout(BRIEF, repo.read_turn(driver)).await;
            let write = timeout(BRIEF, repo.write_turn(driver)).await;
            assert!(read.is_ok_and(|turn| turn.is_none()), "{driver}");
            assert!(write.is_ok_and(|turn| turn.is_none()), "{driver}");
        }
    }

    struct CentralMigrations;

    impl ServiceProvider for CentralMigrations {
        fn register(&self, app: &mut Registrar) {
            app.migrations().add(central_migrations());
        }
    }

    fn tenant_id() -> TenantId {
        TenantId::parse("acme").unwrap()
    }

    fn domain() -> DomainName {
        DomainName::parse("acme.example.test").unwrap()
    }

    /// An application whose central connection is called `name` and is a fresh SQLite file in
    /// `directory`, with the central migrations run.
    async fn central_app(name: &str, directory: &tempfile::TempDir) -> Application {
        let file = directory.path().join("central.sqlite");
        let app = Application::configure()
            .for_testing(env!("CARGO_MANIFEST_DIR"))
            .with_env("DB_CONNECTION", name)
            .with_env(
                "DATABASE_URL",
                format!("sqlite://{}?mode=rwc", file.display()),
            )
            .with_providers(|providers| {
                providers.add(CentralMigrations);
            })
            .create();
        app.command("migrate --force --no-interaction")
            .await
            .assert_successful();
        app
    }

    /// Holds the write turn on one repository over the connection `name` and runs `read` on
    /// another: it must still be waiting after `BRIEF`, and finish once the write is released.
    async fn read_waits_for_a_write<R>(name: &str, read: R)
    where
        R: AsyncFn(&SqlTenantRepository) -> Result<(), TenancyError>,
    {
        let directory = tempfile::tempdir().unwrap();
        let app = central_app(name, &directory).await;
        app.scope(async || {
            let first = SqlTenantRepository::new(name);
            let second = SqlTenantRepository::new(name);
            let created = first
                .create(&NewTenant::new(tenant_id()), &[domain()])
                .await;
            assert!(created.is_ok(), "{created:?}");

            let write = first.write_turn(Driver::Sqlite).await;
            assert!(write.is_some());
            let mut pending = pin!(read(&second));

            let early = timeout(BRIEF, &mut pending).await;
            assert!(
                early.is_err(),
                "the read ran during another instance's write"
            );

            drop(write);
            let finished = timeout(GENEROUS, pending).await;
            assert!(
                matches!(finished, Ok(Ok(()))),
                "the read did not finish after the write: {finished:?}"
            );
        })
        .await;
    }

    #[tokio::test]
    async fn find_waits_for_a_write() {
        read_waits_for_a_write("queue-read-find", async |repo| {
            repo.find(&tenant_id()).await.map(drop)
        })
        .await;
    }

    #[tokio::test]
    async fn find_by_domain_waits_for_a_write() {
        read_waits_for_a_write("queue-read-find-by-domain", async |repo| {
            repo.find_by_domain(&domain()).await.map(drop)
        })
        .await;
    }

    #[tokio::test]
    async fn all_waits_for_a_write() {
        read_waits_for_a_write("queue-read-all", async |repo| repo.all().await.map(drop)).await;
    }

    #[tokio::test]
    async fn domains_of_waits_for_a_write() {
        read_waits_for_a_write("queue-read-domains-of", async |repo| {
            repo.domains_of(&tenant_id()).await.map(drop)
        })
        .await;
    }

    #[tokio::test]
    async fn the_tenant_existence_check_waits_for_a_write() {
        read_waits_for_a_write("queue-read-tenant-registered", async |repo| {
            let central = repo.connection()?;
            repo.tenant_registered(&central, "acme").await.map(drop)
        })
        .await;
    }

    #[tokio::test]
    async fn the_domain_existence_check_waits_for_a_write() {
        read_waits_for_a_write("queue-read-domain-registered", async |repo| {
            let central = repo.connection()?;
            repo.domain_registered(&central, "acme.example.test")
                .await
                .map(drop)
        })
        .await;
    }

    /// `add_domain` stops at its first failed check without reaching the write turn, so each
    /// outcome below can only wait on a read turn.
    fn expecting(
        wanted: TenancyError,
        outcome: Result<(), TenancyError>,
    ) -> Result<(), TenancyError> {
        match outcome {
            Err(error) if error.to_string() == wanted.to_string() => Ok(()),
            other => Err(TenancyError::Database(format!(
                "unexpected outcome: {other:?}"
            ))),
        }
    }

    #[tokio::test]
    async fn add_domain_for_an_unknown_tenant_waits_for_a_write() {
        read_waits_for_a_write("queue-read-add-domain-unknown", async |repo| {
            let ghost = TenantId::parse("ghost").unwrap();
            expecting(
                TenancyError::TenantNotFound,
                repo.add_domain(&ghost, &domain()).await,
            )
        })
        .await;
    }

    #[tokio::test]
    async fn add_domain_for_a_taken_domain_waits_for_a_write() {
        read_waits_for_a_write("queue-read-add-domain-taken", async |repo| {
            expecting(
                TenancyError::DomainTaken,
                repo.add_domain(&tenant_id(), &domain()).await,
            )
        })
        .await;
    }
}
