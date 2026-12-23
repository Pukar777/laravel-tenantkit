//! SQLite path handling for [`TemplateTargets`](super::TemplateTargets).
//!
//! Which file a tenant opens must be decided exactly as the framework and SQLite decide it, or
//! a tenant could be served the central database. The framework reads a `sqlite:` URL itself
//! (`laravel-rust-database` 0.5.0 `db/driver/options.rs`, `parse_sqlite_url`) and joins a
//! relative file name to the application base path (`DriverOptions::resolve`, same file).
//! SQLite's unix VFS then walks the path component by component: it follows each symbolic link
//! it meets and applies `..` to the path resolved so far, keeping a missing component as
//! written. [`sqlite_resolve`] reproduces that walk, and a tenant is compared with the central
//! file by its lexical path, its SQLite-resolved path and its inode. A path whose links cannot
//! be resolved is treated as the central file (fail closed).

use std::path::{Component, Path, PathBuf};

use laravel::config::database::Source;

use super::targets::percent_decode;
use crate::error::TenancyError;

/// The most symbolic links SQLite follows while resolving one path (`SQLITE_MAX_SYMLINK`).
const MAX_SYMLINKS: usize = 100;

/// The tenant directory and the files no tenant may resolve to, prepared by [`prepare`].
#[derive(Debug)]
pub(crate) struct SqliteLayout {
    /// The canonical (absolute, symlink-free) directory of the tenant files.
    pub(crate) directory: PathBuf,
    /// The absolute, **not** normalised paths of the files the framework opens for the template
    /// and for the central connection (base path joined, `..` and links kept for
    /// [`sqlite_resolve`]). In-memory databases have none, and the same file is listed once.
    pub(crate) central: Vec<PathBuf>,
}

/// The file `raw` names, as the framework resolves it: an absolute path stays, any other is
/// joined to `base`. The result is absolute and lexically normalised (`.` dropped, `..` pops a
/// component, `..` above the root stays at the root); the file system is not read, except for
/// the working directory when `base` is itself relative.
///
/// `None` means no file: an empty name or `:memory:`.
pub(crate) fn resolve_sqlite_path(base: &Path, raw: &Path) -> Option<PathBuf> {
    joined_sqlite_path(base, raw).map(|joined| normalize(&joined))
}

/// The absolute path the framework hands to SQLite for `raw`: base path joined, nothing
/// normalised. `None` for an empty name or `:memory:`.
fn joined_sqlite_path(base: &Path, raw: &Path) -> Option<PathBuf> {
    if raw.as_os_str().is_empty() || raw == Path::new(":memory:") {
        return None;
    }
    let joined = if raw.is_absolute() {
        raw.to_path_buf()
    } else {
        base.join(raw)
    };
    Some(std::path::absolute(&joined).unwrap_or(joined))
}

/// Resolves an absolute `path` the way SQLite's unix VFS does before it opens a file: one
/// component at a time, following every symbolic link it meets (a relative link target is
/// read from the directory that holds the link) and applying `..` to the path resolved so far.
/// A component that does not exist is kept as written. `None` when a link cannot be read or
/// links nest deeper than [`MAX_SYMLINKS`].
pub(crate) fn sqlite_resolve(path: &Path) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    let mut budget = MAX_SYMLINKS;
    walk(&mut out, path, &mut budget)?;
    Some(out)
}

fn walk(out: &mut PathBuf, path: &Path, budget: &mut usize) -> Option<()> {
    for component in path.components() {
        match component {
            // Pushing a root or prefix replaces the path built so far.
            Component::Prefix(_) | Component::RootDir => out.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(name) => {
                out.push(name);
                let is_link = std::fs::symlink_metadata(&*out)
                    .is_ok_and(|meta| meta.file_type().is_symlink());
                if is_link {
                    *budget = budget.checked_sub(1)?;
                    let target = std::fs::read_link(&*out).ok()?;
                    out.pop();
                    walk(out, &target, budget)?;
                }
            }
        }
    }
    Some(())
}

fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => match out.components().next_back() {
                Some(Component::Normal(_)) => {
                    out.pop();
                }
                Some(Component::RootDir | Component::Prefix(_)) => {}
                _ => out.push(".."),
            },
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn unusable_directory() -> TenancyError {
    TenancyError::Registry("the tenant directory could not be prepared; check TENANCY_SQLITE_DIRECTORY and the directory's permissions".to_owned())
}

/// Creates the tenant directory, resolves it, and refuses a layout in which a tenant could be
/// served one of `sources`, the template's database or the central one (they are the same
/// connection unless the application sets a separate template).
///
/// # Errors
///
/// [`TenancyError::Config`] for a source that is not usable, and [`TenancyError::Registry`]
/// when a directory cannot be created or resolved, or the tenant directory is the directory of
/// one of the files (by its written or its resolved path). No text holds a path.
pub(crate) fn prepare(
    sources: &[&Source],
    base: &Path,
    directory: &Path,
) -> Result<SqliteLayout, TenancyError> {
    let resolved = resolve_sqlite_path(base, directory).ok_or_else(unusable_directory)?;
    std::fs::create_dir_all(&resolved).map_err(|_| unusable_directory())?;
    let directory = resolved.canonicalize().map_err(|_| unusable_directory())?;
    let mut central: Vec<PathBuf> = Vec::new();
    for source in sources {
        let Some(file) = template_file(source, base)? else {
            continue;
        };
        if file_directories(&file)?.contains(&directory) {
            return Err(TenancyError::Registry(
                "the tenant directory must not contain the template or central database file; move TENANCY_SQLITE_DIRECTORY or the SQLite database file"
                    .to_owned(),
            ));
        }
        if !central.contains(&file) {
            central.push(file);
        }
    }
    Ok(SqliteLayout { directory, central })
}

/// Every form of the directory that holds `file`: lexically normalised, as SQLite resolves it,
/// canonical when it exists, and the directory of the file a link points to. Nothing is
/// created. A path SQLite could not resolve is an error (fail closed).
fn file_directories(file: &Path) -> Result<Vec<PathBuf>, TenancyError> {
    let mut directories = Vec::new();
    if let Some(parent) = normalize(file).parent() {
        directories.push(parent.to_path_buf());
    }
    let walked = sqlite_resolve(file).ok_or_else(unusable_directory)?;
    if let Some(parent) = walked.parent() {
        directories.push(parent.to_path_buf());
        if let Ok(canonical) = parent.canonicalize() {
            directories.push(canonical);
        }
    }
    if let Some(parent) = file.canonicalize().ok().as_deref().and_then(Path::parent) {
        directories.push(parent.to_path_buf());
    }
    Ok(directories)
}

/// Whether `tenant_file` is the template's file: the same lexical path, the same path as SQLite
/// resolves it (links followed, `..` applied after each link) or, on Unix, the same inode (a
/// hard link). Evaluated on every call, so a template file or link created after construction
/// is still found. A path whose links cannot be resolved counts as central (fail closed).
pub(crate) fn is_central_file(central: &Path, tenant_file: &Path) -> bool {
    if normalize(tenant_file) == normalize(central) {
        return true;
    }
    match (sqlite_resolve(tenant_file), sqlite_resolve(central)) {
        (Some(tenant), Some(central_walked)) if tenant != central_walked => {
            same_inode(tenant_file, central)
        }
        _ => true,
    }
}

#[cfg(unix)]
fn same_inode(left: &Path, right: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;

    match (std::fs::metadata(left), std::fs::metadata(right)) {
        (Ok(left), Ok(right)) => left.dev() == right.dev() && left.ino() == right.ino(),
        _ => false,
    }
}

#[cfg(not(unix))]
fn same_inode(_left: &Path, _right: &Path) -> bool {
    false
}

/// The file the template points at, resolved with `base`; `None` for an in-memory database.
fn template_file(source: &Source, base: &Path) -> Result<Option<PathBuf>, TenancyError> {
    let parsed;
    let (filename, in_memory) = match source {
        Source::Sqlite(options) => (&options.filename, options.in_memory),
        Source::Url(url) => {
            parsed = url_options(url)?;
            (&parsed.filename, parsed.in_memory)
        }
        _ => {
            return Err(TenancyError::Config(
                "the template connection is not a SQLite connection".to_owned(),
            ));
        }
    };
    if in_memory {
        return Ok(None);
    }
    Ok(joined_sqlite_path(base, filename))
}

/// What a SQLite URL says about the file it opens.
#[derive(Debug)]
struct SqliteUrl {
    filename: PathBuf,
    in_memory: bool,
}

/// Reads a SQLite URL as `parse_sqlite_url` does (`laravel-rust-database` 0.5.0,
/// `db/driver/options.rs`), for the two things that decide the file: the path, percent-decoded,
/// and every `mode` parameter in order. The other parameters never change the file.
///
/// # Errors
///
/// [`TenancyError::Config`] without the `sqlite:` prefix or for an unknown `mode`. The text
/// never holds the URL.
fn url_options(url: &str) -> Result<SqliteUrl, TenancyError> {
    let invalid = || TenancyError::Config("the template connection URL is not valid".to_owned());
    let rest = url.strip_prefix("sqlite:").ok_or_else(invalid)?;
    let (path, query) = rest.split_once('?').unwrap_or((rest, ""));
    let path = path.strip_prefix("//").unwrap_or(path);
    let mut parsed = if path.is_empty() || path == ":memory:" {
        in_memory_database()
    } else {
        SqliteUrl {
            filename: PathBuf::from(percent_decode(path)),
            in_memory: false,
        }
    };
    for (key, value) in url::form_urlencoded::parse(query.as_bytes()) {
        if key != "mode" {
            continue;
        }
        match &*value {
            "ro" => parsed.in_memory = false,
            "rw" | "rwc" => {}
            "memory" => parsed = in_memory_database(),
            _ => return Err(invalid()),
        }
    }
    Ok(parsed)
}

fn in_memory_database() -> SqliteUrl {
    SqliteUrl {
        filename: PathBuf::from(":memory:"),
        in_memory: true,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]
    use super::*;

    fn resolve(base: &str, raw: &str) -> Option<PathBuf> {
        resolve_sqlite_path(Path::new(base), Path::new(raw))
    }

    #[test]
    fn in_memory_and_empty_names_mean_no_file() {
        assert_eq!(resolve("/app", ":memory:"), None);
        assert_eq!(resolve("/app", ""), None);
    }

    #[test]
    fn an_absolute_path_stays_and_a_relative_one_joins_the_base() {
        assert_eq!(
            resolve("/app", "/data/a.sqlite"),
            Some("/data/a.sqlite".into())
        );
        assert_eq!(
            resolve("/app", "db/a.sqlite"),
            Some("/app/db/a.sqlite".into())
        );
        assert_eq!(resolve("/app/", "a.sqlite"), Some("/app/a.sqlite".into()));
        // The base is ignored for an absolute path, whatever it is.
        assert_eq!(
            resolve("/other", "/data/a.sqlite"),
            Some("/data/a.sqlite".into())
        );
    }

    #[test]
    fn dot_and_dot_dot_are_resolved_lexically() {
        assert_eq!(
            resolve("/app", "./db/./a.sqlite"),
            Some("/app/db/a.sqlite".into())
        );
        assert_eq!(
            resolve("/app", "db/../a.sqlite"),
            Some("/app/a.sqlite".into())
        );
        // The component before `..` need not exist: SQLite does not look at it.
        assert_eq!(
            resolve("/app", "missing/../db/a.sqlite"),
            Some("/app/db/a.sqlite".into())
        );
        assert_eq!(
            resolve("/app/x", "../../a.sqlite"),
            Some("/a.sqlite".into())
        );
        assert_eq!(
            resolve("/app", "/data/x/../../../a.sqlite"),
            Some("/a.sqlite".into())
        );
    }

    #[test]
    fn dot_dot_above_the_root_stays_at_the_root() {
        assert_eq!(resolve("/", "../../a.sqlite"), Some("/a.sqlite".into()));
        assert_eq!(resolve("/app", "/../../a.sqlite"), Some("/a.sqlite".into()));
        assert_eq!(
            resolve("/app", "../../../../a.sqlite"),
            Some("/a.sqlite".into())
        );
    }

    #[test]
    fn a_relative_base_is_made_absolute_against_the_working_directory() {
        let resolved = resolve(".", "db/a.sqlite").unwrap();
        assert!(resolved.is_absolute(), "{resolved:?}");
        assert!(resolved.ends_with("db/a.sqlite"));
        assert!(!resolved.components().any(|part| part == Component::CurDir));
    }

    #[cfg(unix)]
    #[test]
    fn a_link_followed_by_dot_dot_is_resolved_like_sqlite_does() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        std::fs::create_dir_all(root.join("x/y")).unwrap();
        std::fs::create_dir_all(root.join("x/db")).unwrap();
        std::os::unix::fs::symlink(root.join("x/y"), root.join("link")).unwrap();
        let raw = root.join("link/../db/app.sqlite");
        // The kernel and SQLite follow `link` first, then apply `..`.
        assert_eq!(sqlite_resolve(&raw), Some(root.join("x/db/app.sqlite")));
        // A purely lexical normalisation would be wrong here.
        assert_eq!(normalize(&raw), root.join("db/app.sqlite"));
    }

    #[cfg(unix)]
    #[test]
    fn a_central_file_behind_a_link_and_dot_dot_is_refused_and_nothing_is_created() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        std::fs::create_dir_all(root.join("x/y")).unwrap();
        std::fs::create_dir_all(root.join("x/db")).unwrap();
        std::os::unix::fs::symlink(root.join("x/y"), root.join("link")).unwrap();
        std::fs::write(root.join("x/db/app.sqlite"), b"").unwrap();
        let source = Source::Url(format!(
            "sqlite:{}",
            root.join("link/../db/app.sqlite").display()
        ));

        let refused = prepare(&[&source], &root, &root.join("x/db")).unwrap_err();
        assert!(matches!(refused, TenancyError::Registry(_)), "{refused:?}");
        // No stray directory at the lexical parent.
        assert!(!root.join("db").exists());

        // With a separate tenant directory the layout is accepted, and the tenant file that is
        // really the central file is still recognised.
        let layout = prepare(&[&source], &root, &root.join("tenants")).unwrap();
        let central = layout.central.into_iter().next().unwrap();
        assert!(is_central_file(&central, &root.join("x/db/app.sqlite")));
        assert!(!is_central_file(&central, &root.join("tenants/app.sqlite")));
    }

    #[cfg(unix)]
    #[test]
    fn a_link_loop_fails_closed() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        std::os::unix::fs::symlink(root.join("b"), root.join("a")).unwrap();
        std::os::unix::fs::symlink(root.join("a"), root.join("b")).unwrap();
        assert_eq!(sqlite_resolve(&root.join("a/app.sqlite")), None);
        assert!(is_central_file(
            &root.join("a/app.sqlite"),
            &root.join("other.sqlite")
        ));
    }

    #[test]
    fn memory_mode_and_empty_paths_mean_no_file() {
        for url in [
            "sqlite:",
            "sqlite://",
            "sqlite::memory:",
            "sqlite://:memory:",
            "sqlite:?mode=rwc",
            "sqlite:a.sqlite?mode=memory",
            "sqlite:a.sqlite?mode=ro&mode=memory",
            "sqlite:a.sqlite?mode=memory&mode=ro",
            "sqlite::memory:?mode=ro",
        ] {
            let source = Source::Url(url.to_owned());
            assert_eq!(
                template_file(&source, Path::new("/app")).unwrap(),
                None,
                "{url}"
            );
        }
        // `mode=ro` after a path keeps the file, and only one `sqlite:` prefix is removed.
        for (url, file) in [
            ("sqlite:a.sqlite?mode=ro", "/app/a.sqlite"),
            ("sqlite:sqlite:a.sqlite", "/app/sqlite:a.sqlite"),
        ] {
            let source = Source::Url(url.to_owned());
            assert_eq!(
                template_file(&source, Path::new("/app")).unwrap(),
                Some(file.into()),
                "{url}"
            );
        }
        let refused = url_options("a.sqlite").unwrap_err();
        assert!(matches!(refused, TenancyError::Config(_)), "{refused:?}");
    }

    #[test]
    fn unknown_query_parameters_do_not_change_the_file() {
        for query in [
            "immutable=1",
            "vfs=unix-none",
            "filename=/etc/other.sqlite",
            "path=other.sqlite&database=other",
            "cache=private&foreign_keys=off&statement_cache_capacity=1",
            "",
        ] {
            let parsed = url_options(&format!("sqlite:a.sqlite?{query}")).unwrap();
            assert_eq!(parsed.filename, Path::new("a.sqlite"), "{query}");
            assert!(!parsed.in_memory, "{query}");
        }
    }

    #[test]
    fn a_url_path_is_percent_decoded_lossily() {
        for (url, file) in [
            ("sqlite:a%20b.sqlite", "a b.sqlite"),
            ("sqlite:%61.sqlite", "a.sqlite"),
            ("sqlite:db%2Fa.sqlite", "db/a.sqlite"),
            ("sqlite:a%3Fmode=memory", "a?mode=memory"),
            // Escapes that are not two hex digits stay as they are; `+` is not a space.
            ("sqlite:a%zz+b%2.sqlite%", "a%zz+b%2.sqlite%"),
            ("sqlite:a%+1.sqlite", "a%+1.sqlite"),
            // Bytes that are not UTF-8 become the replacement character.
            ("sqlite:a%ff.sqlite", "a\u{fffd}.sqlite"),
        ] {
            let parsed = url_options(url).unwrap();
            assert_eq!(parsed.filename, Path::new(file), "{url}");
            assert!(!parsed.in_memory, "{url}");
        }
    }

    #[test]
    fn framework_pragma_options_are_removed_before_parsing() {
        for url in [
            "sqlite:a.sqlite?journal_mode=wal",
            "sqlite:a.sqlite?synchronous=normal&busy_timeout=5000",
            "sqlite://a.sqlite?mode=rwc&journal_mode=wal&cache=shared",
        ] {
            let options = url_options(url).unwrap();
            assert_eq!(options.filename, Path::new("a.sqlite"), "{url}");
        }
        // A URL without them is parsed as it is, and a bad one fails without echoing itself.
        assert!(url_options("sqlite:b.sqlite?mode=rwc").is_ok());
        let error = url_options("sqlite:a.sqlite?mode=bogus&journal_mode=wal").unwrap_err();
        assert!(matches!(error, TenancyError::Config(_)), "{error:?}");
        assert!(!format!("{error}").contains("a.sqlite"));
    }
}
