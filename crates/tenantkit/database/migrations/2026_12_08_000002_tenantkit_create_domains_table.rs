use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("domains", |table| {
            table.id();
            table.string("domain").length(253);
            table.string("tenant_id").length(40);
            table.timestamps();
            table.unique("domain").name("domains_domain_unique");
            table
                .foreign(["tenant_id"])
                .references("tenants", ["id"])
                .cascade_on_delete();
            table.index("tenant_id").name("domains_tenant_id_index");
        })
        .await
}
