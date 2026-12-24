//! The orphan marker (orphan refusal, M2-04 D7): one row in a `tenantkit_meta` table of the tenant's own database,
//! holding the tenant id and the provisioning token of the `tenants` row.
//!
//! A database is this tenant record's only when that row says so. A database without it is
//! adopted only when the caller knows the name was free before this record created it **and**
//! the database is empty. Every doubt, a failed read included, is a refusal. Nothing here drops
//! or changes anything that was already there.

use laravel::db::{self, Connection, Driver, Transaction};

use crate::error::TenancyError;
use crate::id::TenantId;
use crate::registry::ConnectionRegistry;
use crate::tenant::Tenant;

/// The marker table. The name is reserved in every tenant database.
const TABLE: &str = "tenantkit_meta";

const READ_SQL: &str = "SELECT tenant_id, token FROM tenantkit_meta WHERE id = 1";

/// Every table, view, index and trigger of a SQLite database.
const SQLITE_OBJECTS_SQL: &str = "SELECT COUNT(*) FROM sqlite_master";

/// Everything a PostgreSQL database can hold rows in: every relation outside the system schemas,
/// and every large object, which outlives the table that pointed at it. `pg_toast` needs care: a
/// new database already holds the toast tables (`t`) and indexes (`i`) of its catalogs there, and
/// those of anybody's table are never there without that table, which is counted. Anything else in
/// `pg_toast` counts.
const PG_CONTENTS_SQL: &str = "SELECT \
     (SELECT COUNT(*) FROM pg_catalog.pg_class AS c \
      JOIN pg_catalog.pg_namespace AS n ON n.oid = c.relnamespace \
      WHERE n.nspname NOT IN ('pg_catalog', 'information_schema') \
      AND NOT (n.nspname = 'pg_toast' AND c.relkind IN ('t', 'i'))) \
     + (SELECT COUNT(*) FROM pg_catalog.pg_largeobject_metadata)";

/// What the tenant's database says about its owner.
#[derive(Debug, PartialEq, Eq)]
enum Marker {
    /// This tenant id and this token.
    Ours,
    /// Another tenant id or another token.
    Foreign,
    /// No marker table, or no row in it.
    Absent,
}

fn verdict(found: Option<(String, String)>, id: &TenantId, token: Option<&str>) -> Marker {
    match found {
        None => Marker::Absent,
        Some((tenant_id, marked)) if tenant_id == id.as_str() && token == Some(marked.as_str()) => {
            Marker::Ours
        }
        Some(_) => Marker::Foreign,
    }
}

/// Fails unless the existing database of `tenant` carries the marker of the record whose token is
/// `token` (a record without one owns no database). With `may_claim`, a database that has no
/// marker and is empty is marked first.
///
/// # Errors
///
/// [`TenancyError::OrphanUnmarked`], [`TenancyError::OrphanForeign`], or the error of the
/// connection or of a query.
pub(super) async fn prove(
    registry: &ConnectionRegistry,
    tenant: &Tenant,
    token: Option<&str>,
    may_claim: bool,
) -> Result<(), TenancyError> {
    let lease = registry.ensure(tenant)?;
    let connection = db::connection(lease.connection_name())?;
    match read(&connection, &tenant.id, token).await? {
        Marker::Ours => Ok(()),
        Marker::Foreign => Err(TenancyError::OrphanForeign),
        Marker::Absent => match token {
            Some(token) if may_claim => claim(&connection, &tenant.id, token).await,
            _ => Err(TenancyError::OrphanUnmarked),
        },
    }
}

/// Reads the marker in a transaction, so from the writer and never from a lagging replica.
async fn read(
    connection: &Connection,
    id: &TenantId,
    token: Option<&str>,
) -> Result<Marker, TenancyError> {
    let found = connection
        .transaction(async |tx| {
            if !tx.schema().has_table(TABLE).await? {
                return Ok(None);
            }
            tx.query(READ_SQL).select_one_as::<(String, String)>().await
        })
        .await?;
    Ok(verdict(found, id, token))
}

/// Marks an empty database. Whatever happens to the write, the marker that is there afterwards
/// decides: another run of the same record may have written it first.
async fn claim(connection: &Connection, id: &TenantId, token: &str) -> Result<(), TenancyError> {
    let written = connection
        .transaction(async |tx| write_if_empty(tx, id.as_str(), token).await)
        .await;
    match (read(connection, id, Some(token)).await?, written) {
        (Marker::Ours, _) => Ok(()),
        (Marker::Foreign, _) => Err(TenancyError::OrphanForeign),
        (Marker::Absent, Err(error)) => Err(error.into()),
        (Marker::Absent, Ok(())) => Err(TenancyError::OrphanUnmarked),
    }
}

/// Creates the marker table and its row, but only in a database with nothing in it. The check and
/// both writes are one transaction, so tenantkit never leaves the table without its row.
async fn write_if_empty(tx: &mut Transaction<'_>, id: &str, token: &str) -> laravel::Result<()> {
    if !is_empty(tx).await? {
        return Ok(());
    }
    tx.schema()
        .create(TABLE, |table| {
            table.integer("id").primary();
            table.string("tenant_id").length(40);
            table.string("token").length(64);
        })
        .await?;
    db::query!(
        tx,
        "INSERT INTO tenantkit_meta (id, tenant_id, token) VALUES (1, {id}, {token})"
    )
    .insert()
    .await?;
    Ok(())
}

/// Whether the database provably holds nothing. No answer counts as "not empty".
async fn is_empty(tx: &mut Transaction<'_>) -> laravel::Result<bool> {
    let sql = match tx.driver() {
        Driver::Sqlite => SQLITE_OBJECTS_SQL,
        Driver::Postgres => PG_CONTENTS_SQL,
        other => {
            return Err(laravel::Error::msg(format!(
                "tenantkit cannot check whether a {other} database is empty"
            )));
        }
    };
    let objects = tx.query(sql).scalar::<i64>().await?;
    Ok(objects == Some(0))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]
    use super::{Marker, verdict};
    use crate::id::TenantId;

    #[test]
    fn only_the_same_tenant_and_token_is_ours() {
        let acme = TenantId::parse("acme").unwrap();
        let row = |tenant: &str, token: &str| Some((tenant.to_owned(), token.to_owned()));
        let cases = [
            (row("acme", "t1"), Some("t1"), Marker::Ours),
            (row("acme", "t2"), Some("t1"), Marker::Foreign),
            (row("beta", "t1"), Some("t1"), Marker::Foreign),
            (row("acme", "T1"), Some("t1"), Marker::Foreign),
            // A record without a token owns no database, whatever the marker says.
            (row("acme", ""), None, Marker::Foreign),
            (None, Some("t1"), Marker::Absent),
            (None, None, Marker::Absent),
        ];
        for (found, token, expected) in cases {
            let shown = format!("{found:?} {token:?}");
            assert_eq!(verdict(found, &acme, token), expected, "{shown}");
        }
    }
}
