use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("tenants", |table| {
            table.string("id").length(40).primary();
            table.string("status").length(20);
            table.string("strategy").length(20);
            table.json("data").default("{}");
            table.timestamps();
            table.index("status").name("tenants_status_index");
        })
        .await
}
