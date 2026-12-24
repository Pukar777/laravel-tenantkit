//! The provisioning columns of the `tenants` table. Every write is a compare-and-set: the claim
//! on the status and `attempts` that were read, every later write on the claim.
//!
//! Each runs in a transaction, which the framework does not retry after a lost connection (see
//! `do_transition`), and under the write turn on SQLite.

use laravel::db::{self, Transaction};

use super::{SqlTenantRepository, now_micros};
use crate::error::TenancyError;
use crate::id::TenantId;
use crate::provision::{ProvisioningState, ProvisioningStep};
use crate::status::TenantStatus;

#[derive(db::FromRow)]
struct StateRow {
    status: String,
    provisioning_step: Option<String>,
    provisioning_token: Option<String>,
    provisioning_error: Option<String>,
    attempts: i64,
}

impl TryFrom<StateRow> for ProvisioningState {
    type Error = TenancyError;

    fn try_from(row: StateRow) -> Result<Self, TenancyError> {
        // The stored values are never echoed: these are 500s whose text must stay generic.
        let status = row
            .status
            .parse::<TenantStatus>()
            .map_err(|_| TenancyError::Database("unexpected status in the tenants table".into()))?;
        let step = row
            .provisioning_step
            .map(|step| step.parse::<ProvisioningStep>())
            .transpose()
            .map_err(|_| {
                TenancyError::Database("unexpected provisioning step in the tenants table".into())
            })?;
        Ok(Self {
            status,
            step,
            token: row.provisioning_token,
            attempts: row.attempts,
            error: row.provisioning_error,
        })
    }
}

/// The claim's write and, when it changed the row, the state it left.
async fn write_claim(
    tx: &mut Transaction<'_>,
    id: &str,
    seen: &ProvisioningState,
    new_token: &str,
) -> laravel::Result<Option<StateRow>> {
    let (to, from) = (TenantStatus::Provisioning.as_str(), seen.status.as_str());
    let (attempts, now) = (seen.attempts, now_micros());
    let changed = db::query!(
        tx,
        "UPDATE tenants SET status = {to}, attempts = attempts + 1, \
         provisioning_token = COALESCE(provisioning_token, {new_token}), \
         provisioning_error = NULL, updated_at = {now} \
         WHERE id = {id} AND status = {from} AND attempts = {attempts}"
    )
    .update()
    .await?;
    if changed != 1 {
        return Ok(None);
    }
    db::query!(
        tx,
        "SELECT status, provisioning_step, provisioning_token, provisioning_error, attempts \
         FROM tenants WHERE id = {id}"
    )
    .select_one_as::<StateRow>()
    .await
}

impl SqlTenantRepository {
    pub(super) async fn do_provisioning_state(
        &self,
        id: &TenantId,
    ) -> Result<Option<ProvisioningState>, TenancyError> {
        let central = self.connection()?;
        let _turn = self.read_turn(central.driver()).await;
        let id = id.as_str();
        // From the writer: a claim compares against what is read here.
        let row = db::query!(
            central,
            "SELECT status, provisioning_step, provisioning_token, provisioning_error, attempts \
             FROM tenants WHERE id = {id}"
        )
        .use_write_connection()
        .select_one_as::<StateRow>()
        .await?;
        row.map(ProvisioningState::try_from).transpose()
    }

    pub(super) async fn do_claim(
        &self,
        id: &TenantId,
        seen: &ProvisioningState,
        new_token: &str,
    ) -> Result<Option<ProvisioningState>, TenancyError> {
        use TenantStatus::{Failed, Pending, Provisioning};

        if !matches!(seen.status, Pending | Failed | Provisioning) {
            return Err(TenancyError::InvalidTransition {
                from: seen.status,
                to: Provisioning,
            });
        }
        let central = self.connection()?;
        let turn = self.write_turn(central.driver()).await;
        let row = central
            .transaction(async |tx| write_claim(tx, id.as_str(), seen, new_token).await)
            .await;
        drop(turn);
        row?.map(ProvisioningState::try_from).transpose()
    }

    pub(super) async fn do_record_step(
        &self,
        id: &TenantId,
        claim: &ProvisioningState,
        step: ProvisioningStep,
    ) -> Result<bool, TenancyError> {
        let Some(token) = claim.token.as_deref() else {
            return Ok(false);
        };
        let central = self.connection()?;
        let (id, attempts, step) = (id.as_str(), claim.attempts, step.as_str());
        let (running, now) = (TenantStatus::Provisioning.as_str(), now_micros());
        let turn = self.write_turn(central.driver()).await;
        let changed = central
            .transaction(async |tx| {
                db::query!(
                    tx,
                    "UPDATE tenants SET provisioning_step = {step}, updated_at = {now} \
                     WHERE id = {id} AND status = {running} \
                     AND provisioning_token = {token} AND attempts = {attempts}"
                )
                .update()
                .await
            })
            .await;
        drop(turn);
        Ok(changed? == 1)
    }

    /// `ready` with the step and error cleared, or `failed` with the error and the step kept.
    pub(super) async fn do_finish(
        &self,
        id: &TenantId,
        claim: &ProvisioningState,
        outcome: Result<(), &str>,
    ) -> Result<bool, TenancyError> {
        let Some(token) = claim.token.as_deref() else {
            return Ok(false);
        };
        let central = self.connection()?;
        let (id, attempts) = (id.as_str(), claim.attempts);
        let (running, now) = (TenantStatus::Provisioning.as_str(), now_micros());
        let turn = self.write_turn(central.driver()).await;
        let changed = central
            .transaction(async |tx| match outcome {
                Ok(()) => {
                    let ready = TenantStatus::Ready.as_str();
                    db::query!(
                        tx,
                        "UPDATE tenants SET status = {ready}, provisioning_step = NULL, \
                         provisioning_error = NULL, updated_at = {now} \
                         WHERE id = {id} AND status = {running} \
                         AND provisioning_token = {token} AND attempts = {attempts}"
                    )
                    .update()
                    .await
                }
                Err(error) => {
                    let failed = TenantStatus::Failed.as_str();
                    db::query!(
                        tx,
                        "UPDATE tenants SET status = {failed}, provisioning_error = {error}, \
                         updated_at = {now} WHERE id = {id} AND status = {running} \
                         AND provisioning_token = {token} AND attempts = {attempts}"
                    )
                    .update()
                    .await
                }
            })
            .await;
        drop(turn);
        Ok(changed? == 1)
    }
}
