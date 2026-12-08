use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.query("INSERT INTO table_that_does_not_exist (secret_column) VALUES ('secret-value')")
        .statement()
        .await?;
    Ok(())
}
