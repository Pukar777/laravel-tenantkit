//! Small shared helpers.

/// A boxed, sendable future, used instead of `async-trait` so traits stay dyn-compatible.
pub type BoxFuture<'a, T> = std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send + 'a>>;

/// 64-bit FNV-1a hash of `bytes` (offset `0xcbf29ce484222325`, prime `0x100000001b3`).
///
/// The hash is stable across processes, platforms and releases, which `std`'s hashers are not.
/// It is used to derive PostgreSQL advisory-lock keys. It is not a security primitive.
#[must_use]
pub(crate) fn fnv1a64(bytes: &[u8]) -> u64 {
    const OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;
    bytes.iter().fold(OFFSET_BASIS, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(PRIME)
    })
}

/// `dir/file_name`, checked to be a direct child of `dir`: `file_name` must be one plain path
/// component and the joined path's parent must equal `dir`.
///
/// Tenant file names come from [`naming`](crate::naming) and contain no separator, so this is a
/// second line of defence: a tenant can never address a file outside its directory.
#[cfg(any(feature = "postgres", feature = "mysql", feature = "sqlite"))]
pub(crate) fn contained_path(
    dir: &std::path::Path,
    file_name: &str,
) -> Result<std::path::PathBuf, crate::error::TenancyError> {
    use std::path::Component;

    let mut components = std::path::Path::new(file_name).components();
    let single = matches!(
        (components.next(), components.next()),
        (Some(Component::Normal(_)), None)
    );
    let path = dir.join(file_name);
    if !single || path.parent() != Some(dir) {
        return Err(crate::error::TenancyError::Registry(
            "a tenant file path must be a direct child of the tenant directory".to_owned(),
        ));
    }
    Ok(path)
}

/// The name the framework gives a connection that is not registered under any name (one from
/// `DatabaseManager::connect`).
#[cfg(feature = "postgres")]
const ON_DEMAND_NAME: &str = "on-demand";

/// Whether a connection called `name` is an on-demand handle.
#[cfg(feature = "postgres")]
pub(crate) fn is_on_demand(name: &str) -> bool {
    name == ON_DEMAND_NAME
}

/// Checks that `admin` is an on-demand PostgreSQL handle and returns it opted out of ambient
/// transactions.
///
/// A handle for a registered connection (such as the central one) joins an ambient transaction
/// of that connection as a savepoint: `CREATE DATABASE` and `DROP DATABASE` would then run in a
/// transaction block and fail, and an advisory lock taken in such a transaction would outlive the
/// run. The queries a tenant migration makes on the central connection would also join the lock's
/// transaction. An on-demand handle has an identity of its own, which no ambient transaction
/// ever has; `outside_transaction()` is applied as well, so nothing joins one whatever the name.
///
/// The name `on-demand` is the framework's marker for an unregistered handle. A connection that
/// an application registers under that very name would pass the name check, but still gets the
/// `outside_transaction()` opt-out.
///
/// # Errors
///
/// [`TenancyError::Config`] for a handle that is registered under a name or is not PostgreSQL.
#[cfg(feature = "postgres")]
pub(crate) fn require_pg_admin(
    admin: laravel::db::Connection,
) -> Result<laravel::db::Connection, crate::error::TenancyError> {
    if !is_on_demand(admin.name()) {
        return Err(crate::error::TenancyError::Config(
            "the admin connection must be an on-demand handle (DatabaseManager::connect), not a \
             registered connection"
                .to_owned(),
        ));
    }
    if admin.driver() != laravel::db::Driver::Postgres {
        return Err(crate::error::TenancyError::Config(
            "the admin connection must be a PostgreSQL connection".to_owned(),
        ));
    }
    Ok(admin.outside_transaction())
}

/// Removes secrets and SQL text from a driver or framework error text, so it can go into a
/// [`TenancyError`](crate::TenancyError) or a log line.
///
/// * Any SQL statement the framework or the driver appends is cut: everything from the first
///   `(Connection:`, `(SQL:` or `SQL:` marker (any case; `SQL:` after whitespace or a newline)
///   on is dropped, leaving the driver's own message.
/// * `scheme://userinfo@` becomes `scheme://***@`. Everything up to the **last** `@` of the
///   URL-like token is masked, so a password with an unescaped `/`, `?`, `#` or tab is masked
///   too.
/// * The value of a `password`, `passwd` or `pwd` parameter (any case, `=` with optional
///   spaces around it, or a JSON `"password": ".."` pair) becomes `***`. A quoted value is
///   masked through its closing quote, spaces included.
///
/// Over-masking is accepted; leaking a credential is not. A fully percent-encoded URL
/// (`postgres%3A%2F%2F..`) is not recognised.
pub(crate) fn scrub(text: &str) -> String {
    mask_password_parameters(&mask_userinfo(cut_sql(text)))
}

/// Parameter names whose value is a secret.
const SECRET_KEYS: [&str; 3] = ["password", "passwd", "pwd"];

fn cut_sql(text: &str) -> &str {
    let lowered = text.to_ascii_lowercase();
    let after_boundary = |at: usize| at == 0 || lowered.as_bytes()[at - 1].is_ascii_whitespace();
    let bare = lowered
        .match_indices("sql:")
        .map(|(at, _)| at)
        .filter(|at| after_boundary(*at));
    let opened = ["(connection:", "(sql:"]
        .iter()
        .flat_map(|marker| lowered.match_indices(marker).map(|(at, _)| at));
    let cut = bare.chain(opened).min().unwrap_or(text.len());
    text[..cut].trim_end()
}

/// Characters that end a URL-like token or an unquoted value in an error text. A tab does not:
/// a credential may hold one.
fn ends_token(c: char) -> bool {
    matches!(c, ' ' | '\n' | '\r' | '"' | '\'' | '`' | '<' | '>')
}

fn mask_userinfo(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(position) = rest.find("://") {
        let (head, tail) = rest.split_at(position + 3);
        out.push_str(head);
        let token_end = tail.find(ends_token).unwrap_or(tail.len());
        let (token, after) = tail.split_at(token_end);
        match token.rfind('@') {
            Some(at) => {
                out.push_str("***@");
                out.push_str(&token[at + 1..]);
            }
            None => out.push_str(token),
        }
        rest = after;
    }
    out.push_str(rest);
    out
}

fn mask_password_parameters(text: &str) -> String {
    let lowered = text.to_ascii_lowercase();
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0;
    while let Some(key_end) = next_secret_key(&lowered, cursor) {
        let Some((value_start, value_end)) = secret_value_span(&text[key_end..]) else {
            out.push_str(&text[cursor..key_end]);
            cursor = key_end;
            continue;
        };
        out.push_str(&text[cursor..key_end + value_start]);
        out.push_str("***");
        cursor = key_end + value_end;
    }
    out.push_str(&text[cursor..]);
    out
}

/// The end of the next secret key at or after `from`.
fn next_secret_key(lowered: &str, from: usize) -> Option<usize> {
    SECRET_KEYS
        .iter()
        .filter_map(|key| lowered[from..].find(key).map(|at| from + at + key.len()))
        .min()
}

/// Where the secret value that follows a key starts and ends in `rest`, or `None` when no `=`
/// (or, for a quoted key, `:`) follows the key.
fn secret_value_span(rest: &str) -> Option<(usize, usize)> {
    let bytes = rest.as_bytes();
    let skip = |mut at: usize, set: fn(u8) -> bool| {
        while at < bytes.len() && set(bytes[at]) {
            at += 1;
        }
        at
    };
    let is_blank = |byte: u8| matches!(byte, b' ' | b'\t');
    let is_quote_or_escape = |byte: u8| matches!(byte, b'"' | b'\'' | b'`' | b'\\');
    let after_key = skip(0, is_quote_or_escape);
    let separator = skip(after_key, is_blank);
    match bytes.get(separator) {
        Some(b'=') => {}
        Some(b':') if after_key > 0 => {}
        _ => return None,
    }
    let start = skip(separator + 1, is_blank);
    let escaped =
        bytes.get(start) == Some(&b'\\') && matches!(bytes.get(start + 1), Some(b'"' | b'\''));
    let quote_at = if escaped { start + 1 } else { start };
    let end = match bytes.get(quote_at) {
        Some(&quote) if matches!(quote, b'"' | b'\'' | b'`') => {
            quoted_value_end(bytes, quote_at + 1, quote, escaped)
        }
        _ => rest[start..]
            .find(|c: char| c == '&' || ends_token(c))
            .map_or(rest.len(), |len| start + len),
    };
    Some((start, end))
}

/// The end of a quoted value whose body starts at `body`. A doubled quote and a backslash
/// escape do not close it; a JSON-escaped value (`\"..\"`) closes at the escaped quote. An
/// unterminated value runs to the end of the text.
fn quoted_value_end(bytes: &[u8], body: usize, quote: u8, escaped: bool) -> usize {
    let mut at = body;
    while at < bytes.len() {
        let byte = bytes[at];
        if escaped {
            if byte == b'\\' && bytes.get(at + 1) == Some(&quote) {
                return at + 2;
            }
            at += 1;
        } else if byte == b'\\' {
            at += 2;
        } else if byte == quote {
            if bytes.get(at + 1) != Some(&quote) {
                return at + 1;
            }
            at += 2;
        } else {
            at += 1;
        }
    }
    bytes.len()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]
    #[cfg(any(feature = "postgres", feature = "mysql", feature = "sqlite"))]
    use super::contained_path;
    use super::{fnv1a64, scrub};

    #[cfg(any(feature = "postgres", feature = "mysql", feature = "sqlite"))]
    #[test]
    fn contained_path_accepts_a_plain_file_name_and_rejects_everything_else() {
        let dir = std::path::Path::new("/srv/tenants");
        assert_eq!(
            contained_path(dir, "acme.sqlite").unwrap(),
            dir.join("acme.sqlite")
        );
        for bad in ["", ".", "..", "../x", "a/b", "/etc/passwd", "a/../b"] {
            assert!(contained_path(dir, bad).is_err(), "{bad:?}");
        }
        // A trailing separator on the directory does not matter.
        let with_slash = std::path::Path::new("/srv/tenants/");
        assert!(contained_path(with_slash, "acme.sqlite").is_ok());
    }

    #[cfg(feature = "postgres")]
    #[test]
    fn pg_admin_must_be_an_on_demand_handle() {
        use super::is_on_demand;

        // The framework names every unregistered handle `on-demand`.
        assert!(is_on_demand("on-demand"));
        for registered in [
            "sqlite",
            "pgsql",
            "central",
            "tenant:acme",
            "",
            "on-demand ",
        ] {
            assert!(!is_on_demand(registered), "{registered:?}");
        }
    }

    #[test]
    fn scrub_removes_userinfo_password() {
        let text = "couldn't parse postgres://admin:Sup3rS3cret@db.internal:5432/app: bad";
        let scrubbed = scrub(text);
        assert!(!scrubbed.contains("Sup3rS3cret"), "{scrubbed}");
        assert!(!scrubbed.contains("admin"), "{scrubbed}");
        assert_eq!(
            scrubbed,
            "couldn't parse postgres://***@db.internal:5432/app: bad"
        );
        // A password holding an unescaped `@`, `/` or `?` is masked as well.
        for password in ["p@ss", "p/ss", "p?ss#x"] {
            let scrubbed = scrub(&format!("failed postgres://u:{password}@h/db"));
            assert!(!scrubbed.contains("ss"), "{scrubbed}");
        }
        // Quotes and backticks end the token.
        assert_eq!(
            scrub("bad `mysql://u:pw@h/db` and \"sqlite://f\""),
            "bad `mysql://***@h/db` and \"sqlite://f\""
        );
        // Two URLs in one text.
        let two = scrub("a://x:1@h1 then b://y:2@h2");
        assert_eq!(two, "a://***@h1 then b://***@h2");
    }

    #[test]
    fn scrub_removes_password_query_parameter() {
        let scrubbed = scrub("bad url postgres://h/db?sslmode=require&password=Sup3rS3cret&x=1");
        assert!(!scrubbed.contains("Sup3rS3cret"), "{scrubbed}");
        assert_eq!(
            scrubbed,
            "bad url postgres://h/db?sslmode=require&password=***&x=1"
        );
        assert_eq!(scrub("Password=Hunter2"), "Password=***");
        assert_eq!(scrub("x password=a,b) y"), "x password=*** y");
        assert_eq!(
            scrub("password=one password=two"),
            "password=*** password=***"
        );
    }

    #[test]
    fn scrub_masks_quoted_and_spaced_password_values() {
        assert_eq!(scrub("password='a b' x"), "password=*** x");
        assert_eq!(scrub("password=\"x y\" z"), "password=*** z");
        assert_eq!(scrub("password=`x y` z"), "password=*** z");
        assert_eq!(scrub("password='it''s ok' tail"), "password=*** tail");
        assert_eq!(scrub("password='a\\'b' tail"), "password=*** tail");
        assert_eq!(scrub("password = hunter2 x"), "password = *** x");
        assert_eq!(scrub("PASSWORD\t=\t'a b'"), "PASSWORD\t=\t***");
        assert_eq!(
            scrub("host=h password = 'a b' user=u"),
            "host=h password = *** user=u"
        );
        // An unterminated quote masks to the end of the text.
        assert_eq!(scrub("password='a b c"), "password=***");
    }

    #[test]
    fn scrub_masks_pwd_and_passwd_parameters() {
        assert_eq!(scrub("pwd=secret x"), "pwd=*** x");
        assert_eq!(scrub("PWD = 'a b'"), "PWD = ***");
        assert_eq!(scrub("passwd=secret"), "passwd=***");
        assert_eq!(scrub("a=1&Pwd=s3&b=2"), "a=1&Pwd=***&b=2");
    }

    #[test]
    fn scrub_masks_json_style_password_pairs() {
        assert_eq!(
            scrub("{\"password\":\"hunter2\",\"a\":1}"),
            "{\"password\":***,\"a\":1}"
        );
        assert_eq!(scrub("{\"password\": \"a b\"}"), "{\"password\": ***}");
        assert_eq!(
            scrub("{\\\"password\\\":\\\"hunter2\\\",\\\"a\\\":1}"),
            "{\\\"password\\\":***,\\\"a\\\":1}"
        );
    }

    #[test]
    fn scrub_masks_userinfo_that_holds_a_tab() {
        let scrubbed = scrub("failed postgres://u:pa\tss@h/db rest");
        assert_eq!(scrubbed, "failed postgres://***@h/db rest");
        assert!(!scrubbed.contains("pa"));
        assert_eq!(scrub("x postgres://u:p\t@h y"), "x postgres://***@h y");
    }

    #[test]
    fn scrub_cuts_sql_markers_in_any_case_and_after_a_newline() {
        assert_eq!(scrub("boom (sql: SELECT secret FROM t)"), "boom");
        assert_eq!(scrub("boom (SQL: SELECT 1)"), "boom");
        assert_eq!(scrub("boom sql: select secret"), "boom");
        assert_eq!(scrub("boom\nSQL: SELECT secret FROM t"), "boom");
        assert_eq!(scrub("boom\r\n\tsql: SELECT secret"), "boom");
        assert_eq!(scrub("boom (connection: a, driver: b) tail"), "boom");
        assert_eq!(scrub("sql: SELECT secret"), "");
        // Text that merely contains the letters is kept.
        assert_eq!(scrub("mysql: server gone away"), "mysql: server gone away");
    }

    #[test]
    fn scrub_leaves_plain_text_unchanged() {
        for text in [
            "",
            "no such table: nope",
            "couldn't connect to database `on-demand` at `127.0.0.1:1`: Connection refused",
            "see https://docs.rs/laravel-rust for details",
            "UNIQUE constraint failed: tenants.id",
            "the password is wrong",
        ] {
            assert_eq!(scrub(text), text);
        }
    }

    #[test]
    fn scrub_removes_appended_sql_text() {
        let framework = "UNIQUE constraint failed: t.a (Connection: sqlite, Driver: SQLite, \
                         SQL: INSERT INTO t VALUES ('x'))";
        assert_eq!(scrub(framework), "UNIQUE constraint failed: t.a");
        assert_eq!(scrub("boom (SQL: SELECT 1 FROM t WHERE a = 'k')"), "boom");
        assert_eq!(scrub("boom SQL: DROP DATABASE \"x\""), "boom");
        let both = scrub("e postgres://u:pw@h/db (Connection: c, Driver: d, SQL: SELECT 1)");
        assert_eq!(both, "e postgres://***@h/db");
    }

    #[test]
    fn scrub_removes_credentials_from_database_error_display() {
        use laravel::db::DatabaseError;

        // What a driver could at worst put into an error: its own message with the URL in it.
        // The texts are copied from the drivers:
        // tokio-postgres-0.7.19/src/error/mod.rs:399 `invalid configuration`,
        // tokio-postgres-0.7.19/src/error/mod.rs:402 `error connecting to server`,
        // mysql_async-0.37.1/src/error/mod.rs:47 `URL error: `{}'`.
        let pg = "postgres://app_user:Sup3rS3cret@db.internal:5432/app";
        let mysql = "mysql://app_user:Sup3rS3cret@db.internal:3306/app";
        let errors = [
            DatabaseError::Io(std::io::Error::other(format!(
                "error connecting to server: {pg}"
            ))),
            DatabaseError::Protocol(format!("invalid configuration: {pg}")),
            DatabaseError::Tls(format!("error connecting to server: {pg}?sslmode=require")),
            DatabaseError::Protocol(format!("URL error: `{mysql}'")),
            DatabaseError::Io(std::io::Error::other(format!("URL error: `{mysql}'"))),
        ];
        for error in errors {
            let error = laravel::Error::from(error);
            for text in [
                error.to_string(),
                format!("{error:#}"),
                format!("{error:?}"),
            ] {
                let scrubbed = scrub(&text);
                assert!(!scrubbed.contains("Sup3rS3cret"), "{scrubbed}");
                assert!(!scrubbed.contains("app_user"), "{scrubbed}");
            }
            assert!(scrub(&error.to_string()).contains("://***@db.internal"));
        }
    }

    #[test]
    fn scrub_keeps_the_sqlstate_code_visible() {
        for text in [
            "ERROR 1062 (23000): Duplicate entry 'acme' for key 'tenants.PRIMARY'",
            "duplicate key value violates unique constraint \"tenants_pkey\" (SQLSTATE 23505)",
        ] {
            assert_eq!(scrub(text), text);
            let framework = format!("{text} (Connection: c, Driver: d, SQL: SELECT 1)");
            assert_eq!(scrub(&framework), text);
        }
    }

    #[test]
    fn fnv1a64_known_vectors() {
        assert_eq!(fnv1a64(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fnv1a64(b"a"), 0xaf63_dc4c_8601_ec8c);
        assert_eq!(fnv1a64(b"foobar"), 0x8594_4171_f739_67e8);
    }
}
