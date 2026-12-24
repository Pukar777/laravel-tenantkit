//! The package's central migrations (`tenants` and `domains`).

laravel::db::migrations!(fn central_migrations_impl = "database/migrations");

/// The migrations of the central tables `tenants` and `domains`.
///
/// Registered by the provider with `app.migrations().add(..)`. Never pass the **tenant**
/// migration set to `with_migrations`: tenant migrations run per tenant, not on the central
/// database.
#[must_use]
pub fn central_migrations() -> laravel::db::Migrations {
    central_migrations_impl()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use laravel_database::db::migrations::MigrationsInternals as _;

    use super::central_migrations;

    const TENANTS: &str = "2026_12_08_000001_tenantkit_create_tenants_table";
    const DOMAINS: &str = "2026_12_08_000002_tenantkit_create_domains_table";
    const PROVISIONING: &str = "2026_12_24_000001_tenantkit_add_provisioning_state_to_tenants";

    #[test]
    fn central_migrations_has_exactly_the_three_named_migrations() {
        let migrations = central_migrations();

        let names: Vec<&str> = migrations.by_name().keys().copied().collect();

        assert_eq!(names, [TENANTS, DOMAINS, PROVISIONING]);
    }

    #[test]
    fn central_migrations_are_named_and_take_a_transaction() {
        let migrations = central_migrations();
        let by_name = migrations.by_name();

        for name in [TENANTS, DOMAINS, PROVISIONING] {
            let migration = by_name.get(name).expect("registered by name");
            // The step is private; the derived `Debug` names its variant
            // (laravel-rust-database 0.5.0, `db/migrations.rs`, `Migration` and `Step`).
            let shown = format!("{migration:?}");
            assert!(shown.contains("step: Transaction("), "{shown}");
        }
    }

    #[test]
    fn tenants_migration_sorts_before_domains_migration() {
        // The `domains` table has a foreign key to `tenants`; migrations run in name order.
        assert!(TENANTS < DOMAINS);
        let migrations = central_migrations();
        let names: Vec<&str> = migrations.by_name().keys().copied().collect();
        assert_eq!(names.first().copied(), Some(TENANTS));
    }
}
