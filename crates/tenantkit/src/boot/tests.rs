#![allow(clippy::unwrap_used, clippy::expect_used)]
use laravel::config::Config;
use laravel::config::cache::{DatabaseStore, StoreConfig};
use laravel::config::database::ConnectionConfig;
use laravel::config::queue::{ConnectionConfig as QueueConnection, DatabaseQueue};
use laravel::config::session::Driver as SessionDriver;
use laravel::db::{Driver, Migrations};
use laravel_database::db::migrations::MigrationsInternals as _;

use super::{BootInputs, BootWarning, run_boot_checks};
use crate::config::TenancyConfig;
use crate::error::BootCheckError;
use crate::migrations::central_migrations;

laravel::db::migrations!(fn tenant_set = "tests/fixtures/tenant_migrations");

const CENTRAL: &str = "main";
const PROJECTS: &str = "2026_01_01_000001_create_projects_table";
const STATUS: &str = "2026_01_02_000001_add_status_to_projects_table";

/// A configuration every check accepts: the central connection is the default, the queue is
/// `sync`, the cache is `memory` and the session is a cookie.
fn good_config() -> Config {
    let mut config = Config::default();
    config.database.default = CENTRAL.to_owned();
    config
        .database
        .connections
        .insert(CENTRAL.to_owned(), ConnectionConfig::new("sqlite::memory:"));
    config.queue.default = "sync".to_owned();
    config
}

fn good_tenancy() -> TenancyConfig {
    TenancyConfig {
        central_domains: vec!["app.test".to_owned()],
        ..TenancyConfig::default()
    }
}

/// What a test varies; the rest is a correct setup.
struct Case {
    config: Config,
    tenancy: TenancyConfig,
    app: Migrations,
    tenant: Migrations,
    driver: Driver,
    is_url: bool,
}

impl Case {
    fn new() -> Self {
        Self {
            config: good_config(),
            tenancy: good_tenancy(),
            app: central_migrations(),
            tenant: tenant_set(),
            driver: Driver::Sqlite,
            is_url: true,
        }
    }

    fn run(&self) -> Result<Vec<BootWarning>, BootCheckError> {
        run_boot_checks(&BootInputs {
            config: &self.config,
            tenancy: &self.tenancy,
            app_migrations: &self.app,
            tenant_migrations: &self.tenant,
            template_driver: self.driver,
            template_is_url: self.is_url,
            untrusted_resolvers: &[],
            authorizer: false,
            authorize_trusted: false,
            repository_fences_lookups: true,
        })
    }

    fn error(&self) -> BootCheckError {
        self.run().expect_err("the setup is unsafe")
    }
}

fn database_queue(connection: Option<&str>) -> DatabaseQueue {
    let queue = DatabaseQueue::new();
    match connection {
        Some(name) => queue.connection(name),
        None => queue,
    }
}

fn database_store(connection: Option<&str>) -> DatabaseStore {
    let store = DatabaseStore::new();
    match connection {
        Some(name) => store.connection(name),
        None => store,
    }
}

#[test]
fn a_correct_setup_passes_with_no_warnings() {
    assert_eq!(Case::new().run().unwrap(), Vec::new());
}

#[test]
fn a_missing_central_connection_fails_with_its_name() {
    let mut case = Case::new();
    case.tenancy.central_connection = Some("tenantkit_central".to_owned());

    let error = case.error();

    assert!(
        matches!(&error, BootCheckError::CentralConnectionMissing { name } if name == "tenantkit_central"),
        "{error:?}"
    );
    assert!(error.to_string().contains("tenantkit_central"));
}

#[test]
fn a_default_connection_that_is_not_central_fails() {
    let mut case = Case::new();
    case.config
        .database
        .connections
        .insert("other".to_owned(), ConnectionConfig::new("sqlite::memory:"));
    case.config.database.default = "other".to_owned();
    case.tenancy.central_connection = Some(CENTRAL.to_owned());

    let error = case.error();

    assert!(
        matches!(&error, BootCheckError::DefaultConnectionNotCentral { default, central }
            if default == "other" && central == CENTRAL),
        "{error:?}"
    );
}

#[test]
fn an_unpinned_database_queue_fails() {
    let mut case = Case::new();
    case.config
        .queue
        .add_connection("database", database_queue(None));
    case.config.queue.default = "database".to_owned();

    let error = case.error();

    assert!(
        matches!(&error, BootCheckError::QueueConnectionNotCentral { queue, found: None, central }
            if queue == "database" && central == CENTRAL),
        "{error:?}"
    );
}

#[test]
fn a_database_queue_pinned_elsewhere_fails() {
    let mut case = Case::new();
    case.config
        .queue
        .add_connection("database", database_queue(Some("elsewhere")));
    case.config.queue.default = "database".to_owned();

    let error = case.error();

    assert!(
        matches!(&error, BootCheckError::QueueConnectionNotCentral { found: Some(found), .. }
            if found == "elsewhere"),
        "{error:?}"
    );
}

#[test]
fn a_database_queue_pinned_to_central_passes() {
    let mut case = Case::new();
    case.config
        .queue
        .add_connection("database", database_queue(Some(CENTRAL)));
    case.config.queue.default = "database".to_owned();

    assert_eq!(case.run().unwrap(), Vec::new());
}

#[test]
fn a_sync_queue_needs_no_pin() {
    let mut case = Case::new();
    // The unpinned database queue exists in the configuration but is not the one in use.
    case.config
        .queue
        .add_connection("database", database_queue(None));
    case.config
        .queue
        .add_connection("sync", QueueConnection::Sync);
    case.config.queue.default = "sync".to_owned();

    assert_eq!(case.run().unwrap(), Vec::new());
}

#[test]
fn an_unpinned_database_cache_store_fails() {
    let mut case = Case::new();
    case.config
        .cache
        .add_store("database", database_store(None));
    case.config.cache.default = "database".to_owned();

    let error = case.error();

    assert!(
        matches!(&error, BootCheckError::CacheConnectionNotCentral { store, found: None, .. }
            if store == "database"),
        "{error:?}"
    );
}

#[test]
fn a_database_cache_store_pinned_to_central_passes() {
    let mut case = Case::new();
    case.config
        .cache
        .add_store("database", database_store(Some(CENTRAL)));
    case.config.cache.default = "database".to_owned();

    assert_eq!(case.run().unwrap(), Vec::new());
}

#[test]
fn an_unpinned_database_store_behind_a_failover_default_fails() {
    let mut case = Case::new();
    case.config
        .cache
        .add_store("database", database_store(None));
    case.config
        .cache
        .add_store("failover", StoreConfig::failover(["memory", "database"]));
    case.config.cache.default = "failover".to_owned();

    let error = case.error();

    assert!(
        matches!(&error, BootCheckError::CacheConnectionNotCentral { store, .. } if store == "database"),
        "{error:?}"
    );
}

/// `depth` failover stores in a chain, each falling back to the one before; the first falls
/// back to `last`. The default store is the last of the chain.
fn failover_chain(case: &mut Case, depth: usize, last: &str) {
    let mut previous = last.to_owned();
    for index in 0..depth {
        let name = format!("f{index}");
        case.config
            .cache
            .add_store(&name, StoreConfig::failover([previous.clone()]));
        previous = name;
    }
    case.config.cache.default = previous;
}

#[test]
fn a_database_store_behind_a_deep_failover_chain_fails() {
    // The framework follows a failover chain with no limit (laravel-rust-cache `cache.rs`), so
    // the check must not stop at any depth.
    for depth in [1, 8, 9, 10, 64, 500] {
        let mut case = Case::new();
        case.config
            .cache
            .add_store("database", database_store(None));
        failover_chain(&mut case, depth, "database");

        let error = case.error();

        assert!(
            matches!(&error, BootCheckError::CacheConnectionNotCentral { store, .. } if store == "database"),
            "depth {depth}: {error:?}"
        );
    }
}

#[test]
fn a_pinned_database_store_behind_a_deep_failover_chain_passes() {
    let mut case = Case::new();
    case.config
        .cache
        .add_store("database", database_store(Some(CENTRAL)));
    failover_chain(&mut case, 200, "database");

    assert_eq!(case.run().unwrap(), Vec::new());
}

#[test]
fn a_failover_cycle_ends_and_a_database_store_behind_it_still_fails() {
    let mut case = Case::new();
    case.config
        .cache
        .add_store("database", database_store(None));
    case.config
        .cache
        .add_store("a", StoreConfig::failover(["b"]));
    case.config
        .cache
        .add_store("b", StoreConfig::failover(["a", "database"]));
    case.config.cache.default = "a".to_owned();

    let error = case.error();

    assert!(
        matches!(&error, BootCheckError::CacheConnectionNotCentral { store, .. } if store == "database"),
        "{error:?}"
    );
}

#[test]
fn a_failover_cycle_without_a_database_store_passes() {
    let mut case = Case::new();
    case.config
        .cache
        .add_store("a", StoreConfig::failover(["b", "memory"]));
    case.config
        .cache
        .add_store("b", StoreConfig::failover(["a"]));
    case.config.cache.default = "a".to_owned();

    assert_eq!(case.run().unwrap(), Vec::new());
}

#[test]
fn a_cache_lock_connection_must_be_unset_or_central() {
    let locked = |connection: Option<&str>| {
        let mut case = Case::new();
        let store = match connection {
            Some(name) => database_store(Some(CENTRAL)).lock_connection(name),
            None => database_store(Some(CENTRAL)),
        };
        case.config.cache.add_store("database", store);
        case.config.cache.default = "database".to_owned();
        case
    };

    assert_eq!(locked(None).run().unwrap(), Vec::new());
    assert_eq!(locked(Some(CENTRAL)).run().unwrap(), Vec::new());
    let error = locked(Some("tenant_side")).error();
    assert!(
        matches!(&error, BootCheckError::CacheLockConnectionNotCentral { store, found, central }
            if store == "database" && found == "tenant_side" && central == CENTRAL),
        "{error:?}"
    );
}

#[test]
fn a_cache_lock_connection_behind_a_failover_chain_is_checked() {
    let mut case = Case::new();
    case.config.cache.add_store(
        "database",
        database_store(Some(CENTRAL)).lock_connection("tenant_side"),
    );
    failover_chain(&mut case, 20, "database");

    assert!(matches!(
        case.error(),
        BootCheckError::CacheLockConnectionNotCentral { .. }
    ));
}

#[test]
fn a_memory_cache_store_needs_no_pin() {
    let mut case = Case::new();
    case.config
        .cache
        .add_store("database", database_store(None));
    case.config.cache.default = "memory".to_owned();

    assert_eq!(case.run().unwrap(), Vec::new());
}

#[test]
fn an_unpinned_database_session_fails() {
    let mut case = Case::new();
    case.config.session.driver = SessionDriver::Database;
    case.config.session.connection = None;

    let error = case.error();

    assert!(
        matches!(&error, BootCheckError::SessionConnectionNotCentral { found: None, central }
            if central == CENTRAL),
        "{error:?}"
    );
}

#[test]
fn a_database_session_pinned_to_central_passes() {
    let mut case = Case::new();
    case.config.session.driver = SessionDriver::Database;
    case.config.session.connection = Some(CENTRAL.to_owned());

    assert_eq!(case.run().unwrap(), Vec::new());
}

#[test]
fn a_memory_session_needs_no_pin() {
    let mut case = Case::new();
    case.config.session.driver = SessionDriver::Memory;
    case.config.session.connection = None;

    assert_eq!(case.run().unwrap(), Vec::new());
}

#[test]
fn tenant_migrations_registered_on_the_app_are_reported_by_name() {
    let mut case = Case::new();
    case.app.add(tenant_set());

    let error = case.error();

    assert!(
        matches!(&error, BootCheckError::TenantMigrationsRegisteredOnApp { names }
            if names == &[PROJECTS, STATUS]),
        "{error:?}"
    );
    assert!(error.to_string().contains(PROJECTS));
}

#[test]
fn the_tenant_set_check_uses_the_framework_by_name() {
    let mut case = Case::new();
    case.app.add(tenant_set());
    // The names the framework's own lookup gives for the set both sides hold.
    let tenant_names: Vec<&str> = case.tenant.by_name().into_keys().collect();
    assert_eq!(tenant_names, [PROJECTS, STATUS]);

    let error = case.error();

    let BootCheckError::TenantMigrationsRegisteredOnApp { names } = &error else {
        panic!("{error:?}");
    };
    assert_eq!(names, &tenant_names);
}

#[test]
fn disjoint_migration_sets_pass() {
    let case = Case::new();

    assert_eq!(case.run().unwrap(), Vec::new());
}

#[test]
fn a_typed_postgres_template_fails() {
    let mut case = Case::new();
    case.driver = Driver::Postgres;
    case.is_url = false;

    let error = case.error();

    assert!(
        matches!(&error, BootCheckError::TemplateConnectionUnusable { name, reason }
            if name == CENTRAL && reason.contains("URL")),
        "{error:?}"
    );
}

#[test]
fn a_postgres_url_template_passes() {
    let mut case = Case::new();
    case.driver = Driver::Postgres;
    case.is_url = true;

    assert_eq!(case.run().unwrap(), Vec::new());
}

#[test]
fn a_sqlite_template_needs_no_url() {
    let mut case = Case::new();
    case.driver = Driver::Sqlite;
    case.is_url = false;

    assert_eq!(case.run().unwrap(), Vec::new());
}

#[test]
fn a_mysql_template_is_unsupported_in_m1() {
    for driver in [Driver::MySql, Driver::MariaDb] {
        let mut case = Case::new();
        case.driver = driver;

        let error = case.error();

        assert!(
            matches!(&error, BootCheckError::TemplateConnectionUnusable { reason, .. }
                if reason.contains("not supported")),
            "{error:?}"
        );
    }
}

#[test]
fn the_template_connection_name_is_the_configured_one() {
    let mut case = Case::new();
    case.tenancy.template_connection = Some("admin".to_owned());
    case.driver = Driver::MySql;

    let error = case.error();

    assert!(
        matches!(&error, BootCheckError::TemplateConnectionUnusable { name, .. } if name == "admin"),
        "{error:?}"
    );
}

#[test]
fn checks_run_in_the_documented_order() {
    // Each step adds a violation that the previous step does not see, and removes the one before.
    let mut case = Case::new();
    case.tenancy.central_connection = Some("missing".to_owned());
    case.config.session.driver = SessionDriver::Database;
    case.app.add(tenant_set());
    case.driver = Driver::MySql;
    case.tenancy.central_domains.clear();
    assert!(matches!(
        case.error(),
        BootCheckError::CentralConnectionMissing { .. }
    ));

    case.tenancy.central_connection = Some(CENTRAL.to_owned());
    case.config
        .database
        .connections
        .insert("other".to_owned(), ConnectionConfig::new("sqlite::memory:"));
    case.config.database.default = "other".to_owned();
    assert!(matches!(
        case.error(),
        BootCheckError::DefaultConnectionNotCentral { .. }
    ));

    case.config.database.default = CENTRAL.to_owned();
    assert!(matches!(
        case.error(),
        BootCheckError::SessionConnectionNotCentral { .. }
    ));

    case.config.session.driver = SessionDriver::Memory;
    assert!(matches!(
        case.error(),
        BootCheckError::TenantMigrationsRegisteredOnApp { .. }
    ));

    case.app = central_migrations();
    assert!(matches!(
        case.error(),
        BootCheckError::TemplateConnectionUnusable { .. }
    ));

    case.driver = Driver::Sqlite;
    assert!(matches!(
        case.error(),
        BootCheckError::CentralDomainsMissing
    ));
}

#[test]
fn queue_cache_and_session_pins_are_checked_in_that_order() {
    let mut case = Case::new();
    case.config
        .queue
        .add_connection("database", database_queue(None));
    case.config.queue.default = "database".to_owned();
    case.config
        .cache
        .add_store("database", database_store(None));
    case.config.cache.default = "database".to_owned();
    case.config.session.driver = SessionDriver::Database;
    assert!(matches!(
        case.error(),
        BootCheckError::QueueConnectionNotCentral { .. }
    ));

    case.config.queue.default = "sync".to_owned();
    assert!(matches!(
        case.error(),
        BootCheckError::CacheConnectionNotCentral { .. }
    ));

    case.config.cache.default = "memory".to_owned();
    assert!(matches!(
        case.error(),
        BootCheckError::SessionConnectionNotCentral { .. }
    ));
}

#[test]
fn no_central_domains_is_a_warning_not_an_error() {
    // The app identifies tenants itself, so it needs no central domain.
    let mut case = Case::new();
    case.tenancy.central_domains.clear();
    case.tenancy.install_middleware = false;

    assert_eq!(case.run().unwrap(), vec![BootWarning::NoCentralDomains]);
}

#[test]
fn no_central_domains_with_the_middleware_installed_fails() {
    let mut case = Case::new();
    case.tenancy.central_domains.clear();
    case.tenancy.install_middleware = true;

    assert!(matches!(
        case.error(),
        BootCheckError::CentralDomainsMissing
    ));
    assert!(case.error().to_string().contains("TENANCY_CENTRAL_DOMAINS"));
}

#[test]
fn capacity_below_expected_warns_with_both_numbers() {
    let mut case = Case::new();
    case.tenancy.max_active_pools = Some(10);
    case.tenancy.expected_active_tenants = Some(50);

    assert_eq!(
        case.run().unwrap(),
        vec![BootWarning::CapacityBelowExpected {
            capacity: 10,
            expected: 50
        }]
    );
}

#[test]
fn capacity_at_or_above_expected_does_not_warn() {
    let mut case = Case::new();
    case.tenancy.max_active_pools = Some(50);
    case.tenancy.expected_active_tenants = Some(50);
    assert_eq!(case.run().unwrap(), Vec::new());

    case.tenancy.expected_active_tenants = None;
    case.tenancy.max_active_pools = Some(1);
    assert_eq!(case.run().unwrap(), Vec::new());
}

#[test]
fn warnings_come_in_a_fixed_order() {
    let mut case = Case::new();
    case.tenancy.central_domains.clear();
    case.tenancy.install_middleware = false;
    case.tenancy.max_active_pools = Some(2);
    case.tenancy.expected_active_tenants = Some(9);

    assert_eq!(
        case.run().unwrap(),
        vec![
            BootWarning::NoCentralDomains,
            BootWarning::CapacityBelowExpected {
                capacity: 2,
                expected: 9
            }
        ]
    );
}

/// One way to break an otherwise correct setup.
type Violation = fn(&mut Case);

/// A violation of each check; none of them repeats a connection URL.
const VIOLATIONS: [Violation; 9] = [
    |case| case.tenancy.central_connection = Some("missing".to_owned()),
    |case| {
        case.tenancy.central_connection = Some(CENTRAL.to_owned());
        case.config.database.default = "other".to_owned();
    },
    |case| {
        case.config
            .queue
            .add_connection("database", database_queue(None));
        case.config.queue.default = "database".to_owned();
    },
    |case| {
        case.config
            .cache
            .add_store("database", database_store(None));
        case.config.cache.default = "database".to_owned();
    },
    |case| case.config.session.driver = SessionDriver::Database,
    |case| {
        case.app.add(tenant_set());
    },
    |case| {
        case.driver = Driver::Postgres;
        case.is_url = false;
    },
    |case| case.driver = Driver::MySql,
    |case| case.tenancy.central_domains.clear(),
];

#[test]
fn error_texts_never_contain_a_url_or_a_password() {
    // The URL of every connection holds a secret; no failure may repeat it.
    let url = "postgres://admin:s3cret@db.internal:5432/app?password=s3cret";
    for violation in VIOLATIONS {
        let mut case = Case::new();
        for name in [CENTRAL, "other"] {
            case.config
                .database
                .connections
                .insert(name.to_owned(), ConnectionConfig::new(url));
        }
        violation(&mut case);

        let error = case.error();

        let text = format!("{error} {error:?}");
        for forbidden in ["s3cret", "admin", "db.internal", "postgres://"] {
            assert!(!text.contains(forbidden), "`{forbidden}` in `{text}`");
        }
    }
}
