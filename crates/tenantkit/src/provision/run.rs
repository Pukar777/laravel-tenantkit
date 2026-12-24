//! One claimed provisioning run: the steps from the database to `ready`.
//!
//! Every step is recorded in the `tenants` row before it runs, and every record is fenced by the
//! run's claim. A run that another one superseded stops at its next record with
//! [`TenancyError::Conflict`] and writes nothing more.

use std::sync::Arc;

use super::{Provisioning, ProvisioningState, ProvisioningStep, marker};
use crate::error::TenancyError;
use crate::events::{TenantProvisioned, TenantProvisioningFailed, emit};
use crate::status::TenantStatus;
use crate::tenant::Tenant;
use crate::util::scrub;

/// The most characters of a failure's text that are stored and put in the event.
const MAX_ERROR_CHARS: usize = 2000;

/// A claimed run: whose it is, what the row holds and how far it got.
struct Run {
    tenant: Arc<Tenant>,
    claim: ProvisioningState,
    /// The step the row holds.
    recorded: Option<ProvisioningStep>,
    /// The step being run.
    step: ProvisioningStep,
}

impl Provisioning {
    /// Runs the steps for a tenant this run has just claimed.
    pub(super) async fn run_claimed(
        &self,
        tenant: Tenant,
        claim: ProvisioningState,
    ) -> Result<Tenant, TenancyError> {
        let mut ready = Tenant {
            status: TenantStatus::Provisioning,
            ..tenant
        };
        let mut run = Run {
            tenant: Arc::new(ready.clone()),
            recorded: claim.step,
            step: claim.step.unwrap_or(ProvisioningStep::CreateDatabase),
            claim,
        };
        match self.steps(&mut run).await {
            Ok(()) => {
                ready.status = TenantStatus::Ready;
                emit(TenantProvisioned {
                    id: ready.id.clone(),
                })
                .await;
                Ok(ready)
            }
            Err(error) => {
                self.record_failure(&run, &error).await;
                Err(error)
            }
        }
    }

    async fn steps(&self, run: &mut Run) -> Result<(), TenancyError> {
        // A tenant whose target is refused (it would reach the central database) gets no storage.
        self.registry.check_target(&run.tenant)?;
        self.create_database(run).await?;
        // There is no per-tenant database user to create yet.
        self.enter(run, ProvisioningStep::CreateUser).await?;
        self.enter(run, ProvisioningStep::Migrate).await?;
        self.migrator.migrate(&run.tenant).await?;
        self.seed(run).await?;
        self.mark_ready(run).await
    }

    /// Makes sure the tenant's database exists and is this record's.
    async fn create_database(&self, run: &mut Run) -> Result<(), TenancyError> {
        self.enter(run, ProvisioningStep::CreateDatabase).await?;
        if !self.provisioner.exists(&run.tenant).await? {
            // The name is free. Recording that before creating is what lets a later run adopt
            // the empty database if this one dies before the marker is written. The record may
            // move back: whatever an earlier run had done is gone with the database.
            run.step = ProvisioningStep::CreatingDatabase;
            self.record(run, ProvisioningStep::CreatingDatabase).await?;
            self.provisioner.create(&run.tenant).await?;
        }
        let may_claim = run.recorded == Some(ProvisioningStep::CreatingDatabase);
        if may_claim {
            // Only the run that still owns the tenant may adopt a database.
            self.record(run, ProvisioningStep::CreatingDatabase).await?;
        }
        let token = run.claim.token.as_deref();
        marker::prove(&self.registry, &run.tenant, token, may_claim).await
    }

    /// Seeds, unless an earlier run got past it: the row says `mark_ready` and the database is
    /// still there (the record moves back when it is not).
    async fn seed(&self, run: &mut Run) -> Result<(), TenancyError> {
        let seeded = run.recorded == Some(ProvisioningStep::MarkReady);
        self.enter(run, ProvisioningStep::Seed).await?;
        match &self.seeding {
            Some(seeding) if !seeded => seeding.run(Arc::clone(&run.tenant)).await,
            _ => Ok(()),
        }
    }

    async fn mark_ready(&self, run: &mut Run) -> Result<(), TenancyError> {
        self.enter(run, ProvisioningStep::MarkReady).await?;
        // A migration or the seeder may have removed or rewritten the marker.
        let token = run.claim.token.as_deref();
        marker::prove(&self.registry, &run.tenant, token, false).await?;
        if self
            .repo
            .finish_provisioning(&run.tenant.id, &run.claim, Ok(()))
            .await?
        {
            Ok(())
        } else {
            Err(TenancyError::Conflict)
        }
    }

    /// Starts `step`. The record never moves back here, so resuming from a later step keeps it.
    async fn enter(&self, run: &mut Run, step: ProvisioningStep) -> Result<(), TenancyError> {
        run.step = step;
        let column = run.recorded.map_or(step, |recorded| recorded.max(step));
        self.record(run, column).await
    }

    /// Writes the step, and fails with `Conflict` when the run does not own the tenant any more.
    async fn record(&self, run: &mut Run, step: ProvisioningStep) -> Result<(), TenancyError> {
        if !self
            .repo
            .record_step(&run.tenant.id, &run.claim, step)
            .await?
        {
            return Err(TenancyError::Conflict);
        }
        run.recorded = Some(step);
        Ok(())
    }

    /// Logs the failure and marks the tenant `failed`, unless another run owns it by now. A
    /// failing write is logged, never hidden by replacing the original error.
    async fn record_failure(&self, run: &Run, error: &TenancyError) {
        let id = &run.tenant.id;
        let text = stored_text(error);
        tracing::error!(tenant = %id, error = %text, "tenant provisioning failed");
        let written = self
            .repo
            .finish_provisioning(id, &run.claim, Err(&text))
            .await;
        match written {
            Ok(true) => {
                self.registry.forget(id);
                emit(TenantProvisioningFailed {
                    id: id.clone(),
                    step: run.step,
                    error: text,
                })
                .await;
            }
            // Another run owns the tenant: its row and its pool are left alone.
            Ok(false) => tracing::error!(
                tenant = %id,
                "tenant status changed while provisioning; it was not marked failed"
            ),
            Err(write_error) => {
                self.registry.forget(id);
                tracing::error!(
                    tenant = %id,
                    error = %scrub(&write_error.to_string()),
                    "could not mark the tenant failed"
                );
            }
        }
    }
}

/// The text of a failure as it is stored: scrubbed, at most [`MAX_ERROR_CHARS`] characters and
/// without the NUL byte PostgreSQL cannot store.
fn stored_text(error: &TenancyError) -> String {
    scrub(&error.to_string())
        .chars()
        .filter(|c| *c != '\0')
        .take(MAX_ERROR_CHARS)
        .collect()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]
    use super::{MAX_ERROR_CHARS, stored_text};
    use crate::error::TenancyError;

    #[test]
    fn a_stored_error_is_scrubbed_cut_on_a_character_and_free_of_nul() {
        let raw = "postgres://u:pw@db/x\0 (SQL: SELECT 1)".to_owned();
        let text = stored_text(&TenancyError::Provisioning(raw));
        assert_eq!(text.trim_end(), "provisioning failed: postgres://***@db/x");
        assert!(!text.contains('\0'));

        let long = TenancyError::Provisioning("é".repeat(MAX_ERROR_CHARS));
        assert_eq!(stored_text(&long).chars().count(), MAX_ERROR_CHARS);
    }
}
