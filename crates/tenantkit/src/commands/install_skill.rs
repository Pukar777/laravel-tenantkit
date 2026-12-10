//! `tenants:install-skill`.
//!
//! Copies the agent skill bundled in this crate into the application, at
//! `<base path>/.agents/skills/tenantkit/`. It writes files into the user's repository, so it is
//! strict about where it writes:
//!
//! * it refuses every symbolic link in the install path (`.agents`, `.agents/skills`,
//!   `.agents/skills/tenantkit`, `scripts` and the two files), wherever the link points; only the
//!   base path itself may be a link, and it is resolved once;
//! * it never writes through an existing file: each file goes to a new temporary file in the same
//!   directory (`create_new`, which does not follow a link) and is then renamed over the target;
//! * it overwrites a differing file only with `--force`, and touches nothing else (not the
//!   application's `AGENTS.md`, not another skill);
//! * it prints paths relative to the base path only, and the kind of an I/O error, never the error.
//!
//! A local attacker who can swap a directory of the install path for a link between the last check
//! and the rename already has write access to the repository; that window is out of scope.

use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use laravel::config::Section;
use laravel::config::app::App;
use laravel::console::{Console, clap};

use super::FAILED;

/// The install directory, relative to the application base path.
const SKILL_DIR: &str = ".agents/skills/tenantkit";

/// Every directory of the install path, outermost first.
const DIRECTORIES: [&str; 4] = [
    ".agents",
    ".agents/skills",
    ".agents/skills/tenantkit",
    ".agents/skills/tenantkit/scripts",
];

/// An existing file longer than this is treated as different without being read.
const MAX_EXISTING_BYTES: u64 = 1024 * 1024;

/// The mode of the installed script on Unix.
#[cfg(unix)]
const SCRIPT_MODE: u32 = 0o755;

/// Suffix of the temporary file a write goes through.
const TEMP_SUFFIX: &str = ".tenantkit-tmp";

/// The first line the command prints after a successful run.
const SUGGESTION_HEADER: &str = "Suggested line for your AGENTS.md (this command did not edit it):";

/// The second one: the entry for the application's `AGENTS.md`.
const SUGGESTION: &str = "- `tenantkit` — Database-per-tenant multi-tenancy: tenant scope, provisioning, boot errors and tests. Read `.agents/skills/tenantkit/SKILL.md` first.";

/// A file of the bundled skill.
struct SkillFile {
    /// Path relative to [`SKILL_DIR`].
    name: &'static str,
    /// The bundled content, embedded so it works from the published crate.
    text: &'static str,
    /// Whether the installed file gets mode 0755 on Unix.
    executable: bool,
}

impl SkillFile {
    /// Path relative to the application base path, the only form that is ever printed.
    fn rel(&self) -> String {
        format!("{SKILL_DIR}/{}", self.name)
    }
}

const FILES: [SkillFile; 2] = [
    SkillFile {
        name: "SKILL.md",
        text: include_str!("../../agents/skills/tenantkit/SKILL.md"),
        executable: false,
    },
    SkillFile {
        name: "scripts/docs-path.sh",
        text: include_str!("../../agents/skills/tenantkit/scripts/docs-path.sh"),
        executable: true,
    },
];

/// Install the tenantkit agent skill into `.agents/skills/tenantkit/` of the application.
///
/// It is idempotent: identical files give "up to date" and exit status 0. A file that differs
/// from the bundled one is not touched without `--force`. The command does not edit the
/// application's `AGENTS.md`; it prints one line to add. It is registered by the tenantkit
/// provider, so it runs only in an application that boots; before that, copy
/// `agents/skills/tenantkit/` from the crate source by hand.
#[derive(clap::Parser)]
#[command(name = "tenants:install-skill")]
pub struct InstallSkillCommand {
    /// Replace files that differ from the bundled skill.
    #[arg(long)]
    force: bool,
}

#[laravel::console::command]
impl InstallSkillCommand {
    async fn handle(self, console: &mut Console, app: Section<App>) -> laravel::Result<u8> {
        Ok(run(console, &app.base_path, self.force))
    }
}

/// Why the command stops. The text is printed as is: relative paths and error kinds only.
#[derive(Debug)]
enum Refusal {
    /// The base path does not resolve to a directory.
    Base,
    /// A component of the install path is a symbolic link.
    Symlink(String),
    /// A directory of the install path is something else.
    NotADirectory(String),
    /// A file of the install path is something else.
    NotAFile(String),
    /// Files differ from the bundled ones and `--force` was not given.
    Differs(Vec<&'static str>),
    /// Reading an existing file failed.
    Read(String, io::ErrorKind),
    /// Creating or writing a file failed.
    Write(String, io::ErrorKind),
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Base => write!(f, "the application base path could not be resolved"),
            Self::Symlink(rel) => write!(f, "refusing to write: {rel} is a symbolic link"),
            Self::NotADirectory(rel) => write!(f, "refusing to write: {rel} is not a directory"),
            Self::NotAFile(rel) => write!(f, "refusing to write: {rel} is not a regular file"),
            Self::Differs(names) => write!(
                f,
                "the tenantkit skill in {SKILL_DIR} differs from the bundled one ({}); \
                 nothing was written. Run again with --force to replace it.",
                names.join(", ")
            ),
            Self::Read(rel, kind) => write!(f, "could not read {rel}: {kind}"),
            Self::Write(rel, kind) => write!(f, "could not write {rel}: {kind}"),
        }
    }
}

/// What is at a path, without following a link.
#[derive(Debug, PartialEq, Eq)]
enum Entry {
    Missing,
    Directory,
    File,
    Symlink,
    Other,
}

/// How an existing file compares with the bundled one.
#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Missing,
    Same,
    Differs,
}

/// What to do, decided from the states of all files.
#[derive(Debug, PartialEq, Eq)]
enum Plan {
    UpToDate,
    Refuse(Vec<&'static str>),
    /// Write these files; `replaced` is true when one of them replaces an existing file.
    Write {
        names: Vec<&'static str>,
        replaced: bool,
    },
}

/// How a successful run ends.
#[derive(Clone, Copy)]
enum Outcome {
    Installed,
    Updated,
    UpToDate,
}

impl Outcome {
    fn message(self) -> String {
        match self {
            Self::Installed => format!("Installed the tenantkit skill in {SKILL_DIR}."),
            Self::Updated => format!("Updated the tenantkit skill in {SKILL_DIR}."),
            Self::UpToDate => format!("The tenantkit skill in {SKILL_DIR} is up to date."),
        }
    }
}

/// Runs the command and returns its exit status.
fn run(console: &mut Console, base_path: &Path, force: bool) -> u8 {
    match install(base_path, force) {
        Ok(outcome) => {
            console.success(outcome.message());
            console.line(SUGGESTION_HEADER);
            console.line(SUGGESTION);
            0
        }
        Err(refusal) => {
            console.error(refusal.to_string());
            FAILED
        }
    }
}

fn install(base_path: &Path, force: bool) -> Result<Outcome, Refusal> {
    let base = resolve_base(base_path)?;
    check_chain(&base)?;
    let states = inspect(&base)?;
    match decide(&states, force) {
        Plan::UpToDate => {
            repair_modes(&base, &states)?;
            Ok(Outcome::UpToDate)
        }
        Plan::Refuse(names) => Err(Refusal::Differs(names)),
        Plan::Write { names, replaced } => {
            repair_modes(&base, &states)?;
            for file in FILES.iter().filter(|file| names.contains(&file.name)) {
                write_file(&base, file)?;
            }
            Ok(if replaced {
                Outcome::Updated
            } else {
                Outcome::Installed
            })
        }
    }
}

/// The canonical base path, which must be a directory. A link in the base path is followed here,
/// once; everything below it is checked component by component.
fn resolve_base(path: &Path) -> Result<PathBuf, Refusal> {
    let base = fs::canonicalize(path).map_err(|_| Refusal::Base)?;
    if base.is_dir() {
        Ok(base)
    } else {
        Err(Refusal::Base)
    }
}

/// What `path` is, without following a link. A missing path is `Missing`; any other failure is
/// returned as its kind.
fn entry(path: &Path) -> Result<Entry, io::ErrorKind> {
    match fs::symlink_metadata(path) {
        Ok(meta) => Ok(classify(&meta)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Entry::Missing),
        Err(error) => Err(error.kind()),
    }
}

/// The kind of entry that metadata gathered without following a link describes.
fn classify(meta: &fs::Metadata) -> Entry {
    let kind = meta.file_type();
    if kind.is_symlink() {
        Entry::Symlink
    } else if kind.is_dir() {
        Entry::Directory
    } else if kind.is_file() {
        Entry::File
    } else {
        Entry::Other
    }
}

/// Refuses a symbolic link, or a file where a directory belongs, anywhere in the install path.
fn check_chain(base: &Path) -> Result<(), Refusal> {
    for rel in DIRECTORIES {
        match entry(&base.join(rel)).map_err(|kind| Refusal::Read(rel.to_owned(), kind))? {
            Entry::Missing | Entry::Directory => {}
            Entry::Symlink => return Err(Refusal::Symlink(rel.to_owned())),
            Entry::File | Entry::Other => return Err(Refusal::NotADirectory(rel.to_owned())),
        }
    }
    for file in &FILES {
        let rel = file.rel();
        match entry(&base.join(&rel)).map_err(|kind| Refusal::Read(rel.clone(), kind))? {
            Entry::Missing | Entry::File => {}
            Entry::Symlink => return Err(Refusal::Symlink(rel)),
            Entry::Directory | Entry::Other => return Err(Refusal::NotAFile(rel)),
        }
    }
    Ok(())
}

/// Compares every bundled file with what is installed.
fn inspect(base: &Path) -> Result<Vec<(&'static SkillFile, State)>, Refusal> {
    FILES
        .iter()
        .map(|file| Ok((file, state_of(base, file)?)))
        .collect()
}

fn state_of(base: &Path, file: &SkillFile) -> Result<State, Refusal> {
    let path = base.join(file.rel());
    let rel = file.rel();
    let read_failed = |kind: io::ErrorKind| Refusal::Read(file.rel(), kind);
    let meta = match fs::symlink_metadata(&path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(State::Missing),
        Err(error) => return Err(read_failed(error.kind())),
    };
    match classify(&meta) {
        Entry::File => {}
        Entry::Symlink => return Err(Refusal::Symlink(rel)),
        _ => return Err(Refusal::NotAFile(rel)),
    }
    if meta.len() > MAX_EXISTING_BYTES {
        return Ok(State::Differs);
    }
    let handle = File::open(&path).map_err(|e| read_failed(e.kind()))?;
    let opened = handle.metadata().map_err(|e| read_failed(e.kind()))?;
    if !same_file(&meta, &opened) {
        // Something else took the place of the file between the two lookups.
        return Err(Refusal::NotAFile(rel));
    }
    let mut existing = Vec::new();
    handle
        .take(MAX_EXISTING_BYTES + 1)
        .read_to_end(&mut existing)
        .map_err(|e| read_failed(e.kind()))?;
    Ok(
        if existing.len() as u64 <= MAX_EXISTING_BYTES && existing == file.text.as_bytes() {
            State::Same
        } else {
            State::Differs
        },
    )
}

/// Whether both metadata describe the same file (device and inode on Unix).
#[cfg(unix)]
fn same_file(left: &fs::Metadata, right: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;

    left.dev() == right.dev() && left.ino() == right.ino()
}

#[cfg(not(unix))]
fn same_file(_left: &fs::Metadata, _right: &fs::Metadata) -> bool {
    true
}

/// Chooses the plan from the file states.
fn decide(states: &[(&'static SkillFile, State)], force: bool) -> Plan {
    let differing: Vec<&'static str> = names_in(states, State::Differs);
    if differing.is_empty() && names_in(states, State::Missing).is_empty() {
        return Plan::UpToDate;
    }
    if !differing.is_empty() && !force {
        return Plan::Refuse(differing);
    }
    let replaced = !differing.is_empty();
    let names = states
        .iter()
        .filter(|(_, state)| *state != State::Same)
        .map(|(file, _)| file.name)
        .collect();
    Plan::Write { names, replaced }
}

fn names_in(states: &[(&'static SkillFile, State)], wanted: State) -> Vec<&'static str> {
    states
        .iter()
        .filter(|(_, state)| *state == wanted)
        .map(|(file, _)| file.name)
        .collect()
}

/// Writes `file` through a temporary file in its directory, then renames it over the target.
fn write_file(base: &Path, file: &SkillFile) -> Result<(), Refusal> {
    let rel = file.rel();
    let fail = |kind: io::ErrorKind| Refusal::Write(rel.clone(), kind);
    let target = base.join(&rel);
    let parent = target
        .parent()
        .ok_or_else(|| fail(io::ErrorKind::InvalidInput))?;
    fs::create_dir_all(parent).map_err(|e| fail(e.kind()))?;
    // The directories may have been created just now: look at the whole path once more.
    check_chain(base)?;
    let mut temp_name = target.as_os_str().to_owned();
    temp_name.push(TEMP_SUFFIX);
    let temp = PathBuf::from(temp_name);
    let result = write_temp(&temp, file).and_then(|()| fs::rename(&temp, &target));
    if let Err(error) = result {
        // Best effort: the error being reported is the write failure, not the cleanup.
        let _ = fs::remove_file(&temp);
        return Err(fail(error.kind()));
    }
    Ok(())
}

/// Creates `temp` (it must not exist, and a link in its place is not followed), fills it and, for
/// an executable file, sets its mode. A stale temporary file of an interrupted run is replaced.
fn write_temp(temp: &Path, file: &SkillFile) -> io::Result<()> {
    let mut handle = match create_new(temp) {
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            fs::remove_file(temp)?;
            create_new(temp)?
        }
        other => other?,
    };
    handle.write_all(file.text.as_bytes())?;
    mark_executable(&handle, file)?;
    handle.flush()
}

/// Sets mode 0755 on the open temporary file of an executable skill file (Unix only).
#[cfg(unix)]
fn mark_executable(handle: &File, file: &SkillFile) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;

    if file.executable {
        handle.set_permissions(fs::Permissions::from_mode(SCRIPT_MODE))?;
    }
    Ok(())
}

#[cfg(not(unix))]
fn mark_executable(_handle: &File, _file: &SkillFile) -> io::Result<()> {
    Ok(())
}

fn create_new(path: &Path) -> io::Result<File> {
    OpenOptions::new().write(true).create_new(true).open(path)
}

/// Gives an identical executable file mode 0755 when it lost it, by writing it again through
/// [`write_file`] (temporary file, mode on the open handle, rename). Nothing is changed by path,
/// so a link that appears in place of the file is never followed. Idempotent, Unix only.
#[cfg(unix)]
fn repair_modes(base: &Path, states: &[(&'static SkillFile, State)]) -> Result<(), Refusal> {
    use std::os::unix::fs::PermissionsExt;

    for (file, _) in states
        .iter()
        .filter(|(file, state)| file.executable && *state == State::Same)
    {
        let meta = fs::symlink_metadata(base.join(file.rel()))
            .map_err(|e| Refusal::Write(file.rel(), e.kind()))?;
        // A link or any other non-file is not repaired here: `write_file` refuses it.
        if !meta.file_type().is_file() || meta.permissions().mode() & 0o777 != SCRIPT_MODE {
            write_file(base, file)?;
        }
    }
    Ok(())
}

#[cfg(not(unix))]
fn repair_modes(_base: &Path, _states: &[(&'static SkillFile, State)]) -> Result<(), Refusal> {
    Ok(())
}
