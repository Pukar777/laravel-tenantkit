//! Integration tests of `tenants:install-skill`, run through `app.command(..)`.
//!
//! The command writes files into the application's base path. `for_testing(CARGO_MANIFEST_DIR)`
//! would make that the crate directory, so every test points `APP_BASE_PATH` at a temporary
//! directory of its own and ends by checking the crate directory stayed clean.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::fs;
use std::path::{Path, PathBuf};

use laravel::Application;
use laravel::testing::{MakesConsoleRequests, TestCommandResult};
use tempfile::TempDir;

/// The install directory, relative to the application base path.
const REL: &str = ".agents/skills/tenantkit";

/// The line the command suggests for the application's `AGENTS.md`.
const SUGGESTED: &str = "- `tenantkit` — Database-per-tenant multi-tenancy: tenant scope, provisioning, boot errors and tests. Read `.agents/skills/tenantkit/SKILL.md` first.";

fn app_in(base: &Path) -> Application {
    common::app::builder()
        .with_env("APP_BASE_PATH", base.display().to_string())
        .create()
}

async fn install(base: &Path, args: &str) -> TestCommandResult {
    let command = format!("tenants:install-skill {args}");
    app_in(base).command(command.trim()).await
}

fn base() -> TempDir {
    tempfile::tempdir().expect("a temporary directory")
}

fn skill_dir(base: &Path) -> PathBuf {
    base.join(REL)
}

fn skill_file(base: &Path) -> PathBuf {
    skill_dir(base).join("SKILL.md")
}

fn script_file(base: &Path) -> PathBuf {
    skill_dir(base).join("scripts/docs-path.sh")
}

/// A bundled file, read from the crate directory on disk (not through `include_str!`).
fn bundled(relative: &str) -> Vec<u8> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("agents/skills/tenantkit")
        .join(relative);
    fs::read(&path).expect("a bundled skill file")
}

/// The crate directory is where `for_testing` puts the base path unless a test overrides it.
fn assert_crate_untouched() {
    let stray = Path::new(env!("CARGO_MANIFEST_DIR")).join(".agents");
    assert!(!stray.exists(), "the crate directory holds a stray .agents");
}

/// No stream of the command shows an absolute path of the temporary directory.
fn assert_no_path(result: &TestCommandResult, bases: &[&Path]) {
    let text = format!("{}\n{}", result.output(), result.error_output());
    for base in bases {
        let canonical = fs::canonicalize(base).unwrap();
        for forbidden in [base.display().to_string(), canonical.display().to_string()] {
            assert!(!text.contains(&forbidden), "`{forbidden}` in `{text}`");
        }
    }
    assert!(!text.contains("/tmp"), "an absolute path in `{text}`");
}

fn write_file(path: &Path, bytes: &[u8]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

#[tokio::test]
async fn install_skill_writes_the_skill_into_the_app_base_path() {
    let base = base();

    let result = install(base.path(), "").await;

    result
        .assert_successful()
        .assert_error_output_contains("Installed the tenantkit skill in .agents/skills/tenantkit.")
        .assert_output_contains("Suggested line for your AGENTS.md (this command did not edit it):")
        .assert_output_contains(SUGGESTED);
    assert!(skill_file(base.path()).is_file());
    assert!(script_file(base.path()).is_file());
    assert_no_path(&result, &[base.path()]);
    assert_crate_untouched();
}

#[tokio::test]
async fn install_skill_twice_reports_up_to_date() {
    let base = base();
    install(base.path(), "").await.assert_successful();
    let before = (
        fs::metadata(skill_file(base.path()))
            .unwrap()
            .modified()
            .unwrap(),
        fs::metadata(script_file(base.path()))
            .unwrap()
            .modified()
            .unwrap(),
    );

    let result = install(base.path(), "").await;

    result
        .assert_successful()
        .assert_error_output_contains(
            "The tenantkit skill in .agents/skills/tenantkit is up to date.",
        )
        .assert_output_contains(SUGGESTED);
    let after = (
        fs::metadata(skill_file(base.path()))
            .unwrap()
            .modified()
            .unwrap(),
        fs::metadata(script_file(base.path()))
            .unwrap()
            .modified()
            .unwrap(),
    );
    assert_eq!(before, after, "an up to date run rewrites nothing");
    assert_no_path(&result, &[base.path()]);
    assert_crate_untouched();
}

#[tokio::test]
async fn install_skill_refuses_to_overwrite_a_modified_file_without_force() {
    let base = base();
    install(base.path(), "").await.assert_successful();
    fs::write(skill_file(base.path()), b"my own edits\n").unwrap();

    let result = install(base.path(), "").await;

    result
        .assert_failed()
        .assert_exit_code(1)
        .assert_error_output_contains("differs from the bundled one (SKILL.md)")
        .assert_error_output_contains("nothing was written")
        .assert_error_output_contains("--force");
    assert_eq!(
        fs::read(skill_file(base.path())).unwrap(),
        b"my own edits\n"
    );
    assert_no_path(&result, &[base.path()]);
    assert_crate_untouched();
}

#[tokio::test]
async fn install_skill_force_overwrites_a_modified_file() {
    let base = base();
    install(base.path(), "").await.assert_successful();
    fs::write(skill_file(base.path()), b"my own edits\n").unwrap();

    let result = install(base.path(), "--force").await;

    result
        .assert_successful()
        .assert_error_output_contains("Updated the tenantkit skill in .agents/skills/tenantkit.");
    assert_eq!(
        fs::read(skill_file(base.path())).unwrap(),
        bundled("SKILL.md")
    );
    assert_no_path(&result, &[base.path()]);
    assert_crate_untouched();
}

#[cfg(unix)]
#[tokio::test]
async fn install_skill_refuses_a_symlink_that_leaves_the_base_path() {
    use std::os::unix::fs::symlink;

    // Each case links one component of the chain to a directory outside the base path.
    for (parents, link) in [
        ("", ".agents"),
        (".agents", ".agents/skills"),
        (".agents/skills", ".agents/skills/tenantkit"),
    ] {
        let base = base();
        let outside = tempfile::tempdir().unwrap();
        if !parents.is_empty() {
            fs::create_dir_all(base.path().join(parents)).unwrap();
        }
        symlink(outside.path(), base.path().join(link)).unwrap();

        let result = install(base.path(), "").await;
        let forced = install(base.path(), "--force").await;

        for result in [&result, &forced] {
            result
                .assert_failed()
                .assert_exit_code(1)
                .assert_error_output_contains(&format!(
                    "refusing to write: {link} is a symbolic link"
                ));
            assert_no_path(result, &[base.path(), outside.path()]);
        }
        let leaked = fs::read_dir(outside.path()).unwrap().count();
        assert_eq!(leaked, 0, "{link}: the link target must stay empty");
    }
    assert_crate_untouched();
}

#[cfg(unix)]
#[tokio::test]
async fn install_skill_refuses_a_symlinked_skill_file() {
    use std::os::unix::fs::symlink;

    let base = base();
    let target = base.path().join("elsewhere.txt");
    fs::write(&target, b"not the skill\n").unwrap();
    fs::create_dir_all(skill_dir(base.path())).unwrap();
    symlink(&target, skill_file(base.path())).unwrap();

    for args in ["", "--force"] {
        let result = install(base.path(), args).await;

        result
            .assert_failed()
            .assert_exit_code(1)
            .assert_error_output_contains(&format!(
                "refusing to write: {REL}/SKILL.md is a symbolic link"
            ));
        assert_no_path(&result, &[base.path()]);
        assert_eq!(fs::read(&target).unwrap(), b"not the skill\n");
        assert!(
            fs::symlink_metadata(skill_file(base.path()))
                .unwrap()
                .file_type()
                .is_symlink(),
            "the link is left in place"
        );
    }
    assert_crate_untouched();
}

#[tokio::test]
async fn install_skill_refuses_when_a_path_component_is_a_file() {
    let base = base();
    fs::write(base.path().join(".agents"), b"i am a file\n").unwrap();

    let result = install(base.path(), "--force").await;

    result
        .assert_failed()
        .assert_exit_code(1)
        .assert_error_output_contains("refusing to write: .agents is not a directory");
    assert_eq!(
        fs::read(base.path().join(".agents")).unwrap(),
        b"i am a file\n"
    );
    assert_no_path(&result, &[base.path()]);
    assert_crate_untouched();
}

#[cfg(unix)]
#[tokio::test]
async fn install_skill_marks_the_script_executable() {
    use std::os::unix::fs::PermissionsExt;

    let base = base();

    install(base.path(), "").await.assert_successful();

    let mode = fs::metadata(script_file(base.path()))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o755);
    assert_crate_untouched();
}

#[cfg(unix)]
#[tokio::test]
async fn install_skill_repairs_the_executable_bit_of_an_identical_script() {
    use std::os::unix::fs::PermissionsExt;

    let base = base();
    install(base.path(), "").await.assert_successful();
    let script = script_file(base.path());
    fs::set_permissions(&script, fs::Permissions::from_mode(0o644)).unwrap();

    let result = install(base.path(), "").await;

    result
        .assert_successful()
        .assert_error_output_contains("is up to date.");
    let mode = fs::metadata(&script).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o755);
    assert_crate_untouched();
}

#[tokio::test]
async fn install_skill_fills_in_a_missing_file_next_to_an_identical_one() {
    let base = base();
    install(base.path(), "").await.assert_successful();
    fs::remove_file(script_file(base.path())).unwrap();
    let skill_modified = fs::metadata(skill_file(base.path()))
        .unwrap()
        .modified()
        .unwrap();

    let result = install(base.path(), "").await;

    result
        .assert_successful()
        .assert_error_output_contains("Installed the tenantkit skill in .agents/skills/tenantkit.");
    assert_eq!(
        fs::read(script_file(base.path())).unwrap(),
        bundled("scripts/docs-path.sh")
    );
    let after = fs::metadata(skill_file(base.path()))
        .unwrap()
        .modified()
        .unwrap();
    assert_eq!(
        skill_modified, after,
        "the identical SKILL.md is not rewritten"
    );
    assert_crate_untouched();
}

#[tokio::test]
async fn install_skill_touches_nothing_else() {
    let base = base();
    write_file(&base.path().join("AGENTS.md"), b"# My app\n");
    write_file(
        &base.path().join(".agents/skills/other/SKILL.md"),
        b"another skill\n",
    );

    let result = install(base.path(), "").await;

    result.assert_successful().assert_output_contains(SUGGESTED);
    assert_eq!(
        fs::read(base.path().join("AGENTS.md")).unwrap(),
        b"# My app\n"
    );
    assert_eq!(
        fs::read(base.path().join(".agents/skills/other/SKILL.md")).unwrap(),
        b"another skill\n"
    );
    let mut top: Vec<String> = fs::read_dir(base.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    top.sort();
    assert_eq!(top, [".agents", "AGENTS.md"]);
    let mut skills: Vec<String> = fs::read_dir(base.path().join(".agents/skills"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    skills.sort();
    assert_eq!(skills, ["other", "tenantkit"]);
    assert_crate_untouched();
}

#[tokio::test]
async fn installed_skill_matches_the_bundled_source_byte_for_byte() {
    let base = base();

    install(base.path(), "").await.assert_successful();

    assert_eq!(
        fs::read(skill_file(base.path())).unwrap(),
        bundled("SKILL.md")
    );
    assert_eq!(
        fs::read(script_file(base.path())).unwrap(),
        bundled("scripts/docs-path.sh")
    );
    assert_crate_untouched();
}
