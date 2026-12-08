//! [`SqlTenantRepository`]: the repository on the central database.

use laravel::db::{self, AnyConnection, AnyTransaction};
use laravel::time::Timestamp;

use super::TenantRepository;
use crate::domain::DomainName;
use crate::error::TenancyError;
use crate::id::TenantId;
use crate::status::{Strategy, TenantStatus};
use crate::tenant::{NewTenant, Tenant};
use crate::util::BoxFuture;

/// The central registry stored in the `tenants` and `domains` tables of one named connection.
///
/// The connection is resolved by name on every call and is never the default connection, so the
/// repository keeps working while a tenant scope has made another connection the default. Every
/// value is a bound parameter; no SQL is built from input.
#[derive(Debug, Clone)]
pub struct SqlTenantRepository {
    central: String,
}

impl SqlTenantRepository {
    /// A repository on the connection called `central_connection`. The name is resolved on each
    /// call, so an unknown name is a [`TenancyError::Database`] at the first query.
    pub fn new(central_connection: impl Into<String>) -> Self {
        Self {
            central: central_connection.into(),
        }
    }

    fn connection(&self) -> Result<AnyConnection, TenancyError> {
        // The framework's error is not echoed: it may describe the connection's configuration.
        db::connection(&self.central).map_err(|_| {
            TenancyError::Database(format!(
                "the central connection `{}` is not available",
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

async fn tenant_exists(central: &AnyConnection, id: &str) -> Result<bool, TenancyError> {
    let found = db::query!(central, "SELECT 1 FROM tenants WHERE id = {id}")
        .select_one()
        .await?;
    Ok(found.is_some())
}

async fn domain_exists(central: &AnyConnection, domain: &str) -> Result<bool, TenancyError> {
    let found = db::query!(central, "SELECT 1 FROM domains WHERE domain = {domain}")
        .select_one()
        .await?;
    Ok(found.is_some())
}

async fn insert_domain(
    tx: &mut AnyTransaction<'_>,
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
    tx: &mut AnyTransaction<'_>,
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

impl SqlTenantRepository {
    async fn do_create(
        &self,
        new: &NewTenant,
        domains: &[DomainName],
    ) -> Result<Tenant, TenancyError> {
        let central = self.connection()?;
        let now = laravel::now().timestamp();
        let written = central
            .transaction(async |tx| {
                // The pre-checks run before the first write, so returning a verdict from here
                // leaves nothing behind; a failed insert rolls the whole transaction back.
                let id = new.id.as_str();
                if db::query!(tx, "SELECT 1 FROM tenants WHERE id = {id}")
                    .select_one()
                    .await?
                    .is_some()
                {
                    return Ok(Some(TenancyError::AlreadyExists));
                }
                for domain in domains {
                    let name = domain.as_str();
                    if db::query!(tx, "SELECT 1 FROM domains WHERE domain = {name}")
                        .select_one()
                        .await?
                        .is_some()
                    {
                        return Ok(Some(TenancyError::DomainTaken));
                    }
                }
                insert_tenant(tx, new, now).await?;
                for domain in domains {
                    insert_domain(tx, id, domain.as_str(), now).await?;
                }
                Ok(None)
            })
            .await;
        match written {
            Ok(None) => Ok(Tenant {
                id: new.id.clone(),
                status: TenantStatus::Pending,
                strategy: new.strategy,
                data: new.data.clone(),
                created_at: now,
            }),
            Ok(Some(verdict)) => Err(verdict),
            Err(error) if db::is_unique_violation(&error) => {
                // A concurrent writer won after our pre-checks: decide which constraint it was.
                if tenant_exists(&central, new.id.as_str()).await? {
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
        if !tenant_exists(&central, tenant_id).await? {
            return Err(TenancyError::TenantNotFound);
        }
        if domain_exists(&central, name).await? {
            return Err(TenancyError::DomainTaken);
        }
        let now = laravel::now().timestamp();
        let inserted = central
            .transaction(async |tx| insert_domain(tx, tenant_id, name, now).await)
            .await;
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
        let now = laravel::now().timestamp();
        let changed = db::query!(
            central,
            "UPDATE tenants SET status = {to}, updated_at = {now} \
             WHERE id = {id} AND status = {from}"
        )
        .update()
        .await?;
        Ok(changed == 1)
    }
}

impl TenantRepository for SqlTenantRepository {
    fn find<'a>(&'a self, id: &'a TenantId) -> BoxFuture<'a, Result<Option<Tenant>, TenancyError>> {
        Box::pin(async move {
            let central = self.connection()?;
            let id = id.as_str();
            let row = db::query!(
                central,
                "SELECT tenants.id, tenants.status, tenants.strategy, tenants.data, \
                 tenants.created_at FROM tenants WHERE tenants.id = {id}"
            )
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
            let domain = domain.as_str();
            let row = db::query!(
                central,
                "SELECT tenants.id, tenants.status, tenants.strategy, tenants.data, \
                 tenants.created_at FROM domains \
                 JOIN tenants ON tenants.id = domains.tenant_id \
                 WHERE domains.domain = {domain}"
            )
            .select_one_as::<TenantRow>()
            .await?;
            row.map(Tenant::try_from).transpose()
        })
    }

    fn all(&self) -> BoxFuture<'_, Result<Vec<Tenant>, TenancyError>> {
        Box::pin(async move {
            let central = self.connection()?;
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

    fn transition<'a>(
        &'a self,
        id: &'a TenantId,
        from: TenantStatus,
        to: TenantStatus,
    ) -> BoxFuture<'a, Result<bool, TenancyError>> {
        Box::pin(self.do_transition(id, from, to))
    }
}
