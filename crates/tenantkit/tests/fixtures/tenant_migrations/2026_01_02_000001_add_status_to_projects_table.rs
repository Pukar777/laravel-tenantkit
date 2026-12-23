use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .alter("projects", |table| {
            table.string("status").length(20).default("draft");
        })
        .await
}
