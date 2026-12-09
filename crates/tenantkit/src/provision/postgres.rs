//! The PostgreSQL provisioner: one database per tenant, created through an admin connection.

use laravel::db::sqlx::AssertSqlSafe;
use laravel::db::{AnyConnection, Driver};
use laravel_database::db::identifier;

use super::{DropConfirmation, Provisioner, require_confirmation};
use crate::error::TenancyError;
use crate::naming;
use crate::tenant::Tenant;
use crate::util::{BoxFuture, require_pg_admin};

const EXISTS_SQL: &str = "SELECT 1 FROM pg_database WHERE datname = $1";

/// Creates and drops `tenant_<id>` databases through an admin connection (one that may create
/// and drop databases, normally the template connection).
///
/// The database name only ever comes from [`naming::database_name`], is checked with
/// `identifier::is_identifier_path` and is always quoted.
/// `destroy` uses `DROP DATABASE .. WITH (FORCE)`, which needs PostgreSQL 13 or newer.
///
/// `destroy` performs no check of its own that the tenant's database or file is not the central
/// one (a provisioner does not know the template). Call it through
/// [`Provisioning::destroy`](super::Provisioning::destroy), which refuses a tenant whose target
/// would reach the central database, never directly.
#[derive(Debug)]
pub struct PostgresProvisioner {
    admin: AnyConnection,
}

impl PostgresProvisioner {
    /// A provisioner that runs its statements on `admin`.
    ///
    /// `admin` must be an on-demand handle (`DatabaseManager::connect`, whose
    /// [`name`](AnyConnection::name) is `on-demand`), never a registered connection such as the
    /// central one: a registered handle joins a transaction that is open on its connection, where
    /// `CREATE DATABASE` and `DROP DATABASE` cannot run. The admin credentials therefore live in
    /// their own connection configuration. The handle is also opted out of ambient transactions
    /// (`outside_transaction`), so nothing joins one whatever its name. A connection an
    /// application registers under the name `on-demand` itself would pass the name check, but
    /// still gets that opt-out.
    ///
    /// # Errors
    ///
    /// [`TenancyError::Config`] when `admin` is a registered connection or not PostgreSQL.
    pub fn new(admin: AnyConnection) -> Result<Self, TenancyError> {
        Ok(Self {
            admin: require_pg_admin(admin)?,
        })
    }

    async fn database_exists(&self, name: &str) -> Result<bool, TenancyError> {
        let found = self
            .admin
            .query(EXISTS_SQL)
            .bind(name)
            .select_one()
            .await
            .map_err(|error| TenancyError::provisioning_from(&error))?;
        Ok(found.is_some())
    }

    async fn create_database(&self, tenant: &Tenant) -> Result<(), TenancyError> {
        let name = checked_database_name(tenant)?;
        if self.database_exists(&name).await? {
            return Ok(());
        }
        let created = self
            .admin
            .query(AssertSqlSafe(create_database_sql(&name)))
            .statement()
            .await;
        match created {
            Ok(_) => Ok(()),
            // Another process may have created it between the check and the statement.
            Err(error) => match self.database_exists(&name).await {
                Ok(true) => Ok(()),
                _ => Err(TenancyError::provisioning_from(&error)),
            },
        }
    }

    async fn drop_database(&self, tenant: &Tenant) -> Result<(), TenancyError> {
        let name = checked_database_name(tenant)?;
        self.admin
            .query(AssertSqlSafe(drop_database_sql(&name)))
            .statement()
            .await
            .map(drop)
            .map_err(|error| TenancyError::provisioning_from(&error))
    }
}

/// The tenant's database name, checked to be one plain identifier (no dot, no quote).
fn checked_database_name(tenant: &Tenant) -> Result<String, TenancyError> {
    let name = naming::database_name(&tenant.id);
    validate_database_name(&name)?;
    Ok(name)
}

fn validate_database_name(name: &str) -> Result<(), TenancyError> {
    if name.contains('.') || !identifier::is_identifier_path(name) {
        return Err(TenancyError::Provisioning(
            "the tenant database name is not a valid identifier".to_owned(),
        ));
    }
    Ok(())
}

/// `CREATE DATABASE "<name>"`. The caller validated `name`; it is quoted regardless.
fn create_database_sql(name: &str) -> String {
    format!(
        "CREATE DATABASE {}",
        identifier::quote(Driver::Postgres, name)
    )
}

/// `DROP DATABASE IF EXISTS "<name>" WITH (FORCE)` (PostgreSQL 13 or newer).
fn drop_database_sql(name: &str) -> String {
    format!(
        "DROP DATABASE IF EXISTS {} WITH (FORCE)",
        identifier::quote(Driver::Postgres, name)
    )
}

impl Provisioner for PostgresProvisioner {
    fn driver(&self) -> Driver {
        Driver::Postgres
    }

    fn create<'a>(&'a self, tenant: &'a Tenant) -> BoxFuture<'a, Result<(), TenancyError>> {
        Box::pin(self.create_database(tenant))
    }

    fn exists<'a>(&'a self, tenant: &'a Tenant) -> BoxFuture<'a, Result<bool, TenancyError>> {
        Box::pin(async move {
            let name = checked_database_name(tenant)?;
            self.database_exists(&name).await
        })
    }

    fn destroy<'a>(
        &'a self,
        tenant: &'a Tenant,
        confirm: &'a DropConfirmation,
    ) -> BoxFuture<'a, Result<(), TenancyError>> {
        Box::pin(async move {
            require_confirmation(confirm, &tenant.id)?;
            self.drop_database(tenant).await
        })
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]
    use super::{
        EXISTS_SQL, checked_database_name, create_database_sql, drop_database_sql,
        validate_database_name,
    };
    use crate::tenant::Tenant;

    #[test]
    fn create_sql_quotes_the_database_name() {
        assert_eq!(
            create_database_sql("tenant_acme"),
            "CREATE DATABASE \"tenant_acme\""
        );
        // Quoting doubles an embedded quote, so a name can never become SQL syntax.
        assert_eq!(create_database_sql("a\"b"), "CREATE DATABASE \"a\"\"b\"");
    }

    #[test]
    fn drop_sql_is_idempotent_and_forced() {
        assert_eq!(
            drop_database_sql("tenant_acme"),
            "DROP DATABASE IF EXISTS \"tenant_acme\" WITH (FORCE)"
        );
    }

    #[test]
    fn the_existence_check_binds_the_name() {
        assert_eq!(EXISTS_SQL, "SELECT 1 FROM pg_database WHERE datname = $1");
        assert!(!EXISTS_SQL.contains("tenant_"));
    }

    #[test]
    fn tenant_database_names_are_valid_identifiers() {
        for id in [
            "acme",
            "a_b",
            "abc_",
            "a00",
            &format!("a{}", "b".repeat(39)),
        ] {
            let tenant = Tenant::for_tests(id);
            let name = checked_database_name(&tenant).unwrap();
            assert_eq!(name, format!("tenant_{id}"));
        }
    }

    #[test]
    fn names_that_are_not_one_plain_identifier_are_rejected() {
        for bad in [
            "tenant_a.b",
            "a\"; DROP DATABASE x; --",
            "tenant acme",
            "1tenant",
            "",
            "tenant-acme",
            "tenant_a'b",
        ] {
            assert!(validate_database_name(bad).is_err(), "{bad:?}");
        }
        assert!(validate_database_name("tenant_acme").is_ok());
    }
}
