use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.query("INSERT INTO table_that_does_not_exist (secret_column) VALUES ('secret-value')")
        .statement()
        .await?;
    Ok(())
}
