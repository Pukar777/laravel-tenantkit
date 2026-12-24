use laravel::db::Transaction;

/// Additive, so a 0.1 database upgrades in place: existing rows get NULL, NULL, NULL and 0.
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .alter("tenants", |table| {
            table.string("provisioning_step").length(32).nullable();
            table.string("provisioning_token").length(64).nullable();
            table.text("provisioning_error").nullable();
            table.big_integer("attempts").default(0);
        })
        .await
}
