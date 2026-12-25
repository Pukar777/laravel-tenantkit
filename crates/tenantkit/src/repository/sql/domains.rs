//! Attaching and detaching a domain. A deleted tenant keeps the domains it has and gets no new
//! one; each statement checks that itself.

use laravel::db;

use super::{SqlTenantRepository, now_micros};
use crate::domain::DomainName;
use crate::error::TenancyError;
use crate::id::TenantId;
use crate::status::TenantStatus;

impl SqlTenantRepository {
    pub(super) async fn do_add_domain(
        &self,
        id: &TenantId,
        domain: &DomainName,
    ) -> Result<(), TenancyError> {
        let central = self.connection()?;
        let (tenant_id, name) = (id.as_str(), domain.as_str());
        if !self.tenant_registered(&central, tenant_id).await? {
            return Err(TenancyError::TenantNotFound);
        }
        if self.domain_registered(&central, name).await? {
            return Err(TenancyError::DomainTaken);
        }
        let now = now_micros();
        let deleted = TenantStatus::Deleted.as_str();
        let turn = self.write_turn(central.driver()).await;
        // Inserted from the tenant's own row, so that a tenant deleted since it was read gets
        // nothing.
        let inserted = central
            .transaction(async |tx| {
                db::query!(
                    tx,
                    "INSERT INTO domains (domain, tenant_id, created_at, updated_at) \
                     SELECT {name}, id, {now}, {now} FROM tenants \
                     WHERE id = {tenant_id} AND status <> {deleted}"
                )
                .insert()
                .await
            })
            .await;
        drop(turn);
        match inserted {
            // Tenant rows are never removed, so no row means the tenant is deleted.
            Ok(result) if result.rows_affected() == 0 => Err(TenancyError::DomainsFrozen),
            Ok(_) => Ok(()),
            Err(error) if db::is_unique_violation(&error) => Err(TenancyError::DomainTaken),
            Err(error) => Err(error.into()),
        }
    }

    pub(super) async fn do_remove_domain(
        &self,
        id: &TenantId,
        domain: &DomainName,
    ) -> Result<bool, TenancyError> {
        let central = self.connection()?;
        let (id, domain) = (id.as_str(), domain.as_str());
        let deleted = TenantStatus::Deleted.as_str();
        let turn = self.write_turn(central.driver()).await;
        // In a transaction, as `transition` is, so that a lost answer is not run again. A deleted
        // tenant keeps its domains; the statement checks that itself.
        let removed = central
            .transaction(async |tx| {
                db::query!(
                    tx,
                    "DELETE FROM domains WHERE domain = {domain} AND tenant_id = {id} \
                     AND EXISTS (SELECT 1 FROM tenants WHERE id = {id} AND status <> {deleted})"
                )
                .delete()
                .await
            })
            .await;
        drop(turn);
        Ok(removed? == 1)
    }
}
