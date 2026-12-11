//! [`TemplateTargets`]: derives a tenant's connection target from the template connection.
//!
//! In 0.1 the target depends only on the tenant id and the template: the
//! database name (`tenant_<id>`) or the file (`<dir>/<id>.sqlite`). Nothing here can choose the
//! connection *name*; the registry always uses [`naming::connection_name`].

use std::fmt;
use std::path::Path;
#[cfg(feature = "sqlite")]
use std::path::PathBuf;

use laravel::config::database::{ConnectionConfig, Source};
use laravel::db::{AnyConnection, Driver};
use laravel::time::ExactDuration;
use url::Url;

use super::fingerprint::Fingerprint;
#[cfg(feature = "sqlite")]
use super::sqlite_paths;
use super::{TargetResolver, TenantTarget};
use crate::config::TenancyConfig;
use crate::error::TenancyError;
use crate::id::TenantId;
use crate::naming;
use crate::tenant::Tenant;

/// PostgreSQL's default port, for the fingerprint when the URL names none.
const PG_DEFAULT_PORT: u16 = 5432;

/// Query parameters that sqlx reads and that override the URL's own parts. `dbname` would
/// redirect a tenant to another database, so it is always removed; the others only change what
/// the fingerprint must describe.
const PG_DBNAME_PARAMETER: &str = "dbname";

/// Builds the connection target of each tenant from the template connection: a rewritten URL
/// for PostgreSQL, a per-tenant file for SQLite.
pub struct TemplateTargets {
    kind: Kind,
    max_connections: u32,
    idle_timeout: ExactDuration,
}

enum Kind {
    /// The template URL, which holds the password: never printed, and the names of the databases
    /// the template and the central connection point at, which no tenant may resolve to.
    Postgres {
        template_url: String,
        central_databases: Vec<String>,
    },
    /// The canonical tenant directory and the files of the template and of the central
    /// connection (none for an in-memory database), which no tenant may resolve to.
    #[cfg(feature = "sqlite")]
    Sqlite {
        directory: PathBuf,
        central_files: Vec<PathBuf>,
    },
}

/// The connection the application uses for its central data, when it is not the template.
/// A tenant must never resolve to its database or file either.
pub(crate) struct CentralSource<'a> {
    pub(crate) driver: Driver,
    pub(crate) source: &'a Source,
}

impl fmt::Debug for TemplateTargets {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let kind = match self.kind {
            Kind::Postgres { .. } => "postgres",
            #[cfg(feature = "sqlite")]
            Kind::Sqlite { .. } => "sqlite",
        };
        f.debug_struct("TemplateTargets")
            .field("kind", &kind)
            .finish_non_exhaustive()
    }
}

impl TemplateTargets {
    /// Targets derived from `template`, with the pool settings of `config`.
    ///
    /// `sqlite_dir` is the directory of the SQLite tenant files and `base_path` the application
    /// base path. A relative SQLite template file or `sqlite_dir` is resolved against
    /// `base_path`, as the framework resolves a relative database file, never against the
    /// working directory. The tenant directory is created, canonicalized, and only that
    /// canonical directory is used for tenant files.
    ///
    /// # Errors
    ///
    /// [`TenancyError::Config`] when a PostgreSQL template is not configured with a URL (typed
    /// native options expose no password, so no fingerprint can be built from them) or the URL
    /// is not a usable `postgres://` URL, or a SQLite URL is not valid;
    /// [`TenancyError::Registry`] when the tenant directory cannot be prepared or is the
    /// directory of the SQLite template's own file (a tenant could then resolve to the central
    /// database); [`TenancyError::Unsupported`] for MySQL and MariaDB.
    ///
    /// A tenant whose target would equal the template's own database or file is refused later,
    /// by [`target`](TargetResolver::target), with [`TenancyError::Registry`].
    pub fn new(
        template: &AnyConnection,
        config: &TenancyConfig,
        sqlite_dir: &Path,
        base_path: &Path,
    ) -> Result<Self, TenancyError> {
        Self::with_central(template, None, config, sqlite_dir, base_path)
    }

    /// Like [`new`](Self::new), for an application whose central connection is not the template
    /// (`TENANCY_TEMPLATE_CONNECTION`): `central` is then also a database no tenant may reach.
    /// Pass `None` when the template is the central connection.
    ///
    /// A central connection of another driver than the template cannot collide with a tenant
    /// and is ignored. For SQLite the tenant directory must not contain the central file and no
    /// tenant file may be it. For PostgreSQL no tenant database may have the name of the central
    /// one, on any host (fail closed: the host is not compared).
    ///
    /// # Errors
    ///
    /// The errors of [`new`](Self::new), also for the central connection.
    pub fn with_central(
        template: &AnyConnection,
        central: Option<&AnyConnection>,
        config: &TenancyConfig,
        sqlite_dir: &Path,
        base_path: &Path,
    ) -> Result<Self, TenancyError> {
        let central = central.map(|connection| CentralSource {
            driver: connection.driver(),
            source: &connection.configuration().source,
        });
        Self::from_sources(
            template.driver(),
            &template.configuration().source,
            central,
            config,
            sqlite_dir,
            base_path,
        )
    }

    /// The canonical directory of the SQLite tenant files, `None` for a PostgreSQL template.
    /// Build the SQLite provisioner and lock on this directory, so all three agree on it.
    #[must_use]
    pub fn sqlite_directory(&self) -> Option<&Path> {
        match &self.kind {
            Kind::Postgres { .. } => None,
            #[cfg(feature = "sqlite")]
            Kind::Sqlite { directory, .. } => Some(directory),
        }
    }

    // The template alone; the tests that do not care for a separate central connection use it.
    #[cfg_attr(not(test), allow(dead_code))]
    fn from_source(
        driver: Driver,
        source: &Source,
        config: &TenancyConfig,
        sqlite_dir: &Path,
        base_path: &Path,
    ) -> Result<Self, TenancyError> {
        Self::from_sources(driver, source, None, config, sqlite_dir, base_path)
    }

    pub(crate) fn from_sources(
        driver: Driver,
        source: &Source,
        central: Option<CentralSource<'_>>,
        config: &TenancyConfig,
        sqlite_dir: &Path,
        base_path: &Path,
    ) -> Result<Self, TenancyError> {
        // Only a central connection of the template's own driver can share its databases.
        let central = central.filter(|central| central.driver == driver);
        let kind = match driver {
            Driver::Postgres => postgres_kind(source, central.map(|central| central.source))?,
            Driver::Sqlite => sqlite_kind(
                source,
                central.map(|central| central.source),
                base_path,
                sqlite_dir,
            )?,
            Driver::MySql | Driver::MariaDb => {
                return Err(TenancyError::Unsupported(
                    "MySQL and MariaDB are not supported in tenantkit 0.1; use PostgreSQL or SQLite".to_owned(),
                ));
            }
        };
        Ok(Self {
            kind,
            max_connections: config.pool_max_connections,
            idle_timeout: config.pool_idle_timeout,
        })
    }

    fn apply_pool_settings(&self, config: &mut ConnectionConfig) {
        config.max_connections = self.max_connections;
        config.idle_timeout = Some(self.idle_timeout);
    }
}

fn postgres_kind(source: &Source, central: Option<&Source>) -> Result<Kind, TenancyError> {
    let Source::Url(url) = source else {
        return Err(TenancyError::Config(
            "the template connection must be configured with a URL (for example DATABASE_URL); see quickstart.md, step 4".to_owned(),
        ));
    };
    // Fail at construction, not at the first request, when the URL cannot serve as a template.
    pg_target_parts(url, "tenant_probe")?;
    let mut central_databases = vec![pg_template_database(url)?];
    if let Some(database) = central.map(pg_source_database).transpose()?.flatten()
        && !central_databases.contains(&database)
    {
        central_databases.push(database);
    }
    Ok(Kind::Postgres {
        template_url: url.clone(),
        central_databases,
    })
}

/// The database a PostgreSQL source points at, as sqlx resolves it. A source that is not
/// PostgreSQL has none.
fn pg_source_database(source: &Source) -> Result<Option<String>, TenancyError> {
    match source {
        Source::Url(url) => pg_template_database(url).map(Some),
        #[cfg(feature = "postgres")]
        Source::Postgres(options) => Ok(Some(
            options
                .get_database()
                .unwrap_or_else(|| options.get_username())
                .to_owned(),
        )),
        _ => Ok(None),
    }
}

#[cfg(feature = "sqlite")]
fn sqlite_kind(
    source: &Source,
    central: Option<&Source>,
    base_path: &Path,
    directory: &Path,
) -> Result<Kind, TenancyError> {
    let sources: Vec<&Source> = std::iter::once(source).chain(central).collect();
    let layout = sqlite_paths::prepare(&sources, base_path, directory)?;
    Ok(Kind::Sqlite {
        directory: layout.directory,
        central_files: layout.central,
    })
}

#[cfg(not(feature = "sqlite"))]
fn sqlite_kind(
    _source: &Source,
    _central: Option<&Source>,
    _base_path: &Path,
    _directory: &Path,
) -> Result<Kind, TenancyError> {
    Err(TenancyError::Unsupported(
        "SQLite support is not compiled in; enable the tenantkit `sqlite` feature".to_owned(),
    ))
}

/// What a rewritten PostgreSQL URL is made of.
struct PgParts {
    url: String,
    descriptor: String,
    /// `user:password`, hashed into the fingerprint.
    credentials: String,
}

/// The template URL with its database replaced by `database`: user, password, host, port and
/// query (for example `sslmode`) are kept, except a `dbname` parameter, which is removed because
/// sqlx lets it override the path.
///
/// # Errors
///
/// [`TenancyError::Config`] when `template_url` is not a `postgres://` or `postgresql://` URL.
/// The text never contains the input.
// The pure function the unit tests exercise; production code goes through `pg_target_parts`.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn pg_tenant_url(template_url: &str, database: &str) -> Result<String, TenancyError> {
    pg_target_parts(template_url, database).map(|parts| parts.url)
}

fn pg_target_parts(template_url: &str, database: &str) -> Result<PgParts, TenancyError> {
    let mut url = parse_pg_url(template_url)?;
    let overrides = PgOverrides::read(&url);
    url.set_path(&format!("/{database}"));
    strip_dbname(&mut url);
    let host = overrides
        .host
        .unwrap_or_else(|| url.host_str().unwrap_or("").to_owned());
    let port = overrides
        .port
        .or_else(|| url.port())
        .unwrap_or(PG_DEFAULT_PORT);
    let user = overrides.user.unwrap_or_else(|| url.username().to_owned());
    let password = overrides
        .password
        .unwrap_or_else(|| url.password().unwrap_or("").to_owned());
    Ok(PgParts {
        descriptor: format!("pg:{database}@{host}:{port}"),
        credentials: credentials_key(&user, &password),
        url: url.into(),
    })
}

/// Parses and checks a PostgreSQL URL. No error carries the input: the URL holds the password.
fn parse_pg_url(template_url: &str) -> Result<Url, TenancyError> {
    let url = Url::parse(template_url)
        .map_err(|_| TenancyError::Config("the template connection URL is not valid".to_owned()))?;
    if !matches!(url.scheme(), "postgres" | "postgresql") {
        return Err(TenancyError::Config(
            "the template connection URL must use the postgres or postgresql scheme".to_owned(),
        ));
    }
    // `set_path` does nothing on such a URL, so every tenant would keep the template's database.
    if url.cannot_be_a_base() {
        return Err(TenancyError::Config(
            "the template connection URL must have the form postgres://host/database".to_owned(),
        ));
    }
    Ok(url)
}

/// The credentials as one unambiguous string for the fingerprint hash: each field is prefixed
/// with its length, so `("a", "b:c")` and `("a:b", "c")` differ.
fn credentials_key(user: &str, password: &str) -> String {
    format!("{}:{user}{}:{password}", user.len(), password.len())
}

/// The database the template URL points at, as sqlx resolves it: the last `dbname` parameter,
/// else the path, else the user name.
fn pg_template_database(template_url: &str) -> Result<String, TenancyError> {
    let url = parse_pg_url(template_url)?;
    let overrides = PgOverrides::read(&url);
    if let Some(database) = overrides.dbname {
        return Ok(database);
    }
    let path = percent_decode(url.path().trim_start_matches('/'));
    if !path.is_empty() {
        return Ok(path);
    }
    Ok(overrides
        .user
        .unwrap_or_else(|| percent_decode(url.username())))
}

/// Decodes `%XX` escapes (invalid escapes are kept as they are).
fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        let decoded = (bytes[index] == b'%')
            .then(|| bytes.get(index + 1..index + 3))
            .flatten()
            .and_then(|pair| std::str::from_utf8(pair).ok())
            .and_then(|pair| u8::from_str_radix(pair, 16).ok());
        match decoded {
            Some(byte) => {
                out.push(byte);
                index += 3;
            }
            None => {
                out.push(bytes[index]);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The query parameters that override the URL's own parts (sqlx honours the last one).
#[derive(Default)]
struct PgOverrides {
    dbname: Option<String>,
    host: Option<String>,
    port: Option<u16>,
    user: Option<String>,
    password: Option<String>,
}

impl PgOverrides {
    fn read(url: &Url) -> Self {
        let mut found = Self::default();
        for (key, value) in url.query_pairs() {
            match &*key {
                // An empty `dbname` is skipped. Accepted M1 limit: SQLx forwards an empty value
                // and the server then uses the user name, so `?dbname=x&dbname=` with a user
                // named like a tenant database is not modelled.
                PG_DBNAME_PARAMETER if !value.is_empty() => {
                    found.dbname = Some(value.into_owned());
                }
                "host" => found.host = Some(value.into_owned()),
                "port" => found.port = value.parse().ok().or(found.port),
                "user" => found.user = Some(value.into_owned()),
                "password" => found.password = Some(value.into_owned()),
                _ => {}
            }
        }
        found
    }
}

/// Removes every `dbname` query parameter. The query is only re-encoded when one was present.
fn strip_dbname(url: &mut Url) {
    let pairs: Vec<(String, String)> = url
        .query_pairs()
        .map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect();
    let kept: Vec<&(String, String)> = pairs
        .iter()
        .filter(|(key, _)| key != PG_DBNAME_PARAMETER)
        .collect();
    if kept.len() == pairs.len() {
        return;
    }
    url.set_query(None);
    if !kept.is_empty() {
        url.query_pairs_mut().extend_pairs(kept);
    }
}

impl TargetResolver for TemplateTargets {
    fn target(&self, tenant: &Tenant) -> Result<TenantTarget, TenancyError> {
        let mut target = match &self.kind {
            Kind::Postgres {
                template_url,
                central_databases,
            } => postgres_target(template_url, central_databases, &tenant.id)?,
            #[cfg(feature = "sqlite")]
            Kind::Sqlite {
                directory,
                central_files,
            } => sqlite_target(directory, central_files, &tenant.id)?,
        };
        self.apply_pool_settings(&mut target.config);
        Ok(target)
    }
}

/// The refusal for a tenant that would reach the template's or the central database. The text
/// names no database, file or URL.
fn central_collision() -> TenancyError {
    TenancyError::Registry("the tenant resolves to the central database; use a different tenant id (see configuration.md, TENANCY_TEMPLATE_CONNECTION)".to_owned())
}

fn postgres_target(
    template_url: &str,
    central_databases: &[String],
    id: &TenantId,
) -> Result<TenantTarget, TenancyError> {
    let database = naming::database_name(id);
    if central_databases.contains(&database) {
        return Err(central_collision());
    }
    let parts = pg_target_parts(template_url, &database)?;
    Ok(TenantTarget {
        config: ConnectionConfig::new(parts.url),
        fingerprint: Fingerprint::new(parts.descriptor, Some(&parts.credentials)),
    })
}

/// A typed SQLite target that never creates the file: provisioning does, so a tenant that was
/// never provisioned fails closed instead of silently getting an empty database. The path is
/// built from the canonical tenant directory, never from raw input.
#[cfg(feature = "sqlite")]
fn sqlite_target(
    directory: &Path,
    central_files: &[PathBuf],
    id: &TenantId,
) -> Result<TenantTarget, TenancyError> {
    use laravel::db::sqlx::sqlite::SqliteConnectOptions;

    let path = crate::util::contained_path(directory, &naming::sqlite_file_name(id))?;
    if central_files
        .iter()
        .any(|central| sqlite_paths::is_central_file(central, &path))
    {
        return Err(central_collision());
    }
    let options = SqliteConnectOptions::new()
        .filename(&path)
        .create_if_missing(false);
    Ok(TenantTarget {
        config: ConnectionConfig::sqlite(options),
        fingerprint: Fingerprint::new(format!("sqlite:{}", path.display()), None),
    })
}

#[cfg(test)]
mod tests;
