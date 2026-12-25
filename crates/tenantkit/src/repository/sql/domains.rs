//! Detaching a domain.

use laravel::db;

use super::SqlTenantRepository;
use crate::domain::DomainName;
use crate::error::TenancyError;
use crate::id::TenantId;
use crate::status::TenantStatus;

impl SqlTenantRepository {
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
