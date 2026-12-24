#![allow(clippy::unwrap_used, clippy::expect_used)]
use laravel::config::database::Endpoint;

use super::*;

/// What the gated `config` answers a login with.
async fn login_of(mut config: ConnectionConfig) -> laravel::Result<String> {
    gate(&mut config, &Arc::default()).unwrap();
    let provider = config.password_provider.expect("the gate is installed");
    provider.password(request()).await
}

async fn password_of(url: &str) -> String {
    login_of(ConnectionConfig::new(url)).await.unwrap()
}

fn request() -> PasswordRequest {
    PasswordRequest::new("db", 5432, "app")
}

#[tokio::test]
async fn the_gate_keeps_the_configured_password() {
    assert_eq!(
        password_of("postgres://u:p%40ss%3Aword@db/t").await,
        "p@ss:word"
    );
    assert_eq!(
        password_of("postgresql://u:first@db/t?password=second&password=th%26rd").await,
        "th&rd"
    );
    assert_eq!(password_of("postgres://u@db/t").await, "");
    assert_eq!(password_of("mysql://u:p%23w@db/t?password=no").await, "p#w");
    assert_eq!(password_of("mariadb://u:secret@db/t").await, "secret");

    let provided = ConnectionConfig::new("postgres://u:unused@db/t")
        .password_provider(|request| async move { Ok(format!("token-for-{}", request.username)) });
    assert_eq!(login_of(provided).await.unwrap(), "token-for-app");

    let mut replicas = ConnectionConfig::new("postgres://u:secret@db/t");
    replicas.read = Some(Endpoint::hosts(["replica:6432"]));
    assert_eq!(login_of(replicas).await.unwrap(), "secret");
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn the_gate_keeps_the_password_of_typed_postgres_options() {
    use laravel::config::database::PostgresOptions;

    let typed = ConnectionConfig::postgres(PostgresOptions::new().password("typed"));
    assert_eq!(login_of(typed).await.unwrap(), "typed");
    let none = ConnectionConfig::postgres(PostgresOptions::new());
    assert_eq!(login_of(none).await.unwrap(), "");
}

#[cfg(feature = "mysql")]
#[tokio::test]
async fn the_gate_keeps_the_password_of_typed_mysql_options() {
    use laravel::config::database::MySqlOptions;

    let typed = ConnectionConfig::mysql(MySqlOptions::new().password("typed"));
    assert_eq!(login_of(typed).await.unwrap(), "typed");
}

#[test]
fn the_gate_is_not_installed_on_sqlite() {
    let mut configs = vec![ConnectionConfig::new("sqlite::memory:")];
    #[cfg(feature = "sqlite")]
    configs.push(ConnectionConfig::sqlite(
        laravel::config::database::SqliteOptions::new(),
    ));
    for mut config in configs {
        gate(&mut config, &Arc::default()).unwrap();
        assert!(config.password_provider.is_none());
    }
}

#[tokio::test]
async fn a_revoked_gate_gives_no_password_and_does_not_ask_the_inner_provider() {
    let asked = Arc::new(AtomicUsize::new(0));
    let counter = asked.clone();
    let mut config =
        ConnectionConfig::new("postgres://u:secret@db/t").password_provider(move |_| {
            counter.fetch_add(1, Ordering::SeqCst);
            async { Ok("token".to_owned()) }
        });
    let registration = Arc::new(Registration::default());
    gate(&mut config, &registration).unwrap();
    let provider = config.password_provider.unwrap();
    assert_eq!(provider.password(request()).await.unwrap(), "token");

    registration.revoke();
    let error = provider.password(request()).await.unwrap_err();

    assert!(error.to_string().contains("retired"), "{error}");
    assert_eq!(asked.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_revocation_while_the_password_is_fetched_gives_no_password() {
    let registration = Arc::new(Registration::default());
    let during = registration.clone();
    let mut config = ConnectionConfig::new("postgres://u@db/t").password_provider(move |_| {
        let during = during.clone();
        async move {
            during.revoke();
            Ok("token".to_owned())
        }
    });
    gate(&mut config, &registration).unwrap();

    let outcome = config.password_provider.unwrap().password(request()).await;

    assert!(outcome.is_err());
}

#[test]
fn the_gate_refuses_a_url_endpoint() {
    let endpoint = || Some(Endpoint::new("postgres://other:s3cret@replica/t"));
    let mut read = ConnectionConfig::new("postgres://u:p@db/t");
    read.read = endpoint();
    let mut write = ConnectionConfig::new("mysql://u:p@db/t");
    write.write = endpoint();

    for mut config in [read, write] {
        let error = gate(&mut config, &Arc::default()).unwrap_err();
        assert!(matches!(error, TenancyError::Config(_)), "{error:?}");
        assert!(!error.to_string().contains("s3cret"), "{error}");
        assert!(config.password_provider.is_none());
    }
}

#[test]
fn the_gate_refuses_settings_it_cannot_read() {
    for url in [
        "Postgres://u:s3cret@db/t",
        "redis://:s3cret@db",
        "no-scheme",
        "postgres://u:s3cret@[bad/t",
    ] {
        let error = gate(&mut ConnectionConfig::new(url), &Arc::default()).unwrap_err();
        assert!(matches!(error, TenancyError::Config(_)), "{error:?}");
        assert!(!error.to_string().contains("s3cret"), "{error}");
    }
}

/// The registry against a real `DatabaseManager`, with a fake PostgreSQL server that counts
/// the sockets opened to it and closes each one. No server is needed.
#[cfg(feature = "postgres")]
mod postgres {
    use std::net::TcpListener;
    use std::path::Path;

    use laravel::config::database::Database;
    use laravel::db::DatabaseManager;

    use super::*;
    use crate::config::TenancyConfig;
    use crate::id::TenantId;
    use crate::registry::{ConnectionRegistry, TemplateTargets};
    use crate::tenant::Tenant;

    fn listen() -> (u16, Arc<AtomicUsize>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let accepts = Arc::new(AtomicUsize::new(0));
        let counter = accepts.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                counter.fetch_add(1, Ordering::SeqCst);
                drop(stream);
            }
        });
        (port, accepts)
    }

    /// A registry over a manager whose `central` connection is the template.
    fn registry_over(central: ConnectionConfig) -> (Arc<DatabaseManager>, ConnectionRegistry) {
        let manager = Arc::new(DatabaseManager::new(&Database::default(), "/"));
        manager.add_connection("central", central);
        let template = manager.connection("central").unwrap();
        let targets = TemplateTargets::new(
            &template,
            &TenancyConfig::default(),
            Path::new("unused"),
            Path::new("."),
        )
        .unwrap();
        let registry = ConnectionRegistry::new(manager.clone(), Arc::new(targets), 4);
        (manager, registry)
    }

    async fn select_one(connection: &Connection) -> laravel::Result<Option<i64>> {
        connection.query("SELECT 1").scalar::<i64>().await
    }

    #[tokio::test]
    async fn a_forgotten_postgres_handle_never_opens_a_socket_even_after_disconnect() {
        let (port, accepts) = listen();
        let url = format!("postgres://app:s3cret@127.0.0.1:{port}/central?sslmode=disable");
        let (manager, registry) = registry_over(ConnectionConfig::new(url));
        let _lease = registry.ensure(&Tenant::for_tests("acme")).unwrap();
        let handle = manager.connection("tenant:acme").unwrap();
        assert!(select_one(&handle).await.is_err(), "the fake server");
        assert_eq!(accepts.load(Ordering::SeqCst), 1, "the control login");

        registry.forget(&TenantId::parse("acme").unwrap());
        assert!(select_one(&handle).await.is_err());
        handle.disconnect();
        let error = select_one(&handle).await.unwrap_err();

        assert_eq!(accepts.load(Ordering::SeqCst), 1, "{error:#}");
        let text = format!("{error:#} {error:?}");
        assert!(text.contains("retired"), "{text}");
        assert!(!text.contains("s3cret"), "{text}");
        assert!(handle.begin().await.is_err());
        assert_eq!(accepts.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn the_gate_is_never_installed_on_the_template_connection() {
        let central = ConnectionConfig::new("postgres://app:secret@127.0.0.1:1/central")
            .password_provider(|_| async { Ok("from-the-template".to_owned()) });
        let (manager, registry) = registry_over(central);

        let _lease = registry.ensure(&Tenant::for_tests("acme")).unwrap();

        let tenant = manager.configuration("tenant:acme").unwrap();
        let tenant_login = tenant.password_provider.unwrap().password(request()).await;
        // As before the gate, the tenant does not inherit the template's provider.
        assert_eq!(tenant_login.unwrap(), "secret");
        registry.forget(&TenantId::parse("acme").unwrap());
        let central = manager.configuration("central").unwrap();
        let central_login = central.password_provider.unwrap().password(request()).await;
        assert_eq!(central_login.unwrap(), "from-the-template");
    }
}
