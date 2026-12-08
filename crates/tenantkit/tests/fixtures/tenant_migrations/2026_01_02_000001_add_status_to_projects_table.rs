use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .alter("projects", |table| {
            table.string("status").length(20).default("draft");
        })
        .await
}
