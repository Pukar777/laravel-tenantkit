# M1-09: Agent kit (contributor instructions, bundled docs, the tenantkit skill)

Milestone: M1. Executor: **Sonnet medium**. Reviewer: **Sonnet high**. Security-critical: **partly**. Coding agents follow the skill literally, so a wrong or unsafe sentence in it is a tenant-isolation bug in every app that installs it. Every rule in the skill must be backed by the code, a test or a guide, the same standard as M1-08.
Repo: `/home/pukar777/projects/laravel-tenancy` (branch `main`, **do not commit**; the testbed is read-only except where stated).
Depends on: M1-08 (guides and crate metadata exist). Run `source ~/.cargo/env` first in every shell.

## Why
Most development on apps that adopt tenantkit, and on tenantkit itself, will be done by coding agents. Laravel Rust 0.2 is newer than most models' training data, so an agent working alone guesses APIs. It may also write code that leaks data between tenants, for example tenant data in a `static`, or `trust_hosts(["*"])`.

The framework already has a convention for this. Version-matched docs ship inside the crate. An app has `AGENTS.md`, a `CLAUDE.md` that imports it, and skills in `.agents/skills/` in the agentskills.io format.
- See `laravel-rust-0.2.0/docs/development.md:155-204`.
- The testbed app has a working example of each: `../tenantkit-testbed/app/AGENTS.md`, `CLAUDE.md` and `.agents/skills/*/SKILL.md`, plus `writing-laravel-rust-apps/scripts/docs-path.sh`.

tenantkit follows the same convention, so it plugs into apps that agents already work in.

## Hard rules
- Never publish, tag, push or commit. Never edit the ADRs, `PROJECT.md`, `TASKS.md` or the plans; propose changes in the report.
- **Never weaken a guarantee for convenience.** The kit explains failures; it never tells an agent to work around one. Unsafe setups must keep failing loudly.
- No claim without backing. Each rule in the skill cites its source (a guide section, a test name, or `file:line`) in the report table.
- Do not invent framework APIs. Read the source under `~/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/laravel-rust-*-0.2.0/`.
- Copy the framework's file formats from the testbed examples. Check the skill frontmatter rules against https://agentskills.io/specification and send no project details to any service.

## Files in scope
- `AGENTS.md` and `CLAUDE.md` at the repo root (new).
- `crates/tenantkit/docs/documentation.md` (new index of the bundled guides that M1-08 wrote under `crates/tenantkit/docs/`).
- `crates/tenantkit/agents/skills/tenantkit/SKILL.md` and `crates/tenantkit/agents/skills/tenantkit/scripts/docs-path.sh` (new).
- `crates/tenantkit/src/commands/install_skill.rs` and its registration in `src/commands/mod.rs` and `src/provider.rs`.
- Tests for the command: `crates/tenantkit/tests/commands.rs`, or a new `tests/install_skill.rs` with its `[[test]]` entry.
- `crates/tenantkit/src/error.rs`: message text and tests only.
- `README.md` and `crates/tenantkit/README.md`: the agent section.
- Nothing else.

## What to produce

### 1. Contributor instructions (`AGENTS.md`, `CLAUDE.md`)
- `CLAUDE.md` contains exactly `@AGENTS.md`, like the framework's apps.
- `AGENTS.md`, at most about 90 lines, with these sections:
  - What the repo is, and its status: pre-1.0, not published.
  - The layout: `crates/tenantkit/src` modules in one line each, `tests/`, `docs/adr`, `docs/plan/tasks` briefs, and `docs/spec`.
  - The commands: `make check`, `make test`, `make test-features`, the rustdoc command, a nextest stress run with `-E 'binary(..)'`, and `make fmt`. Include the note that `cargo fmt` misses the modules declared inside `cfg_db!`.
  - The workflow: one brief per step, executor, reviewer, at most 2 fix rounds, and only the orchestrator commits. Link `docs/process/agent-workflow.md` and `PROJECT.md` §13 as the authority rather than copying them.
  - Hard rules:
    - fail closed
    - test names in a brief are a contract
    - no `unwrap` or `expect` outside tests
    - functions under 50 lines, files under 800 lines
    - never invent a framework API (read the registry source and cite `file:line`)
    - never commit, push or publish unless the user approves
    - driver errors go through `scrub()`
  - The security model in 5 lines, with links to `docs/spec/security-scenarios.md` and the INV list.

### 2. Bundled, version-matched docs
- Write `crates/tenantkit/docs/documentation.md`, a table of contents for the guides there.
- Confirm with `cargo package -p tenantkit --list` that `docs/**` and `agents/**` are in the package. Paste the relevant lines, and report the archive size before and after.

### 3. The `tenantkit` skill
- `SKILL.md` frontmatter:
  - `name: tenantkit`, which matches the directory name.
  - A `description` that says what the skill does and when to load it: adding multi-tenancy, writing code that touches tenant data, tenant commands, boot errors, or tests involving tenants. Keep it within the spec's length limit.
- Body sections, short and imperative like the framework skills:
  1. **Read the installed docs first.** Run `scripts/docs-path.sh`, then open `documentation.md`. Never guess tenantkit or framework APIs.
  2. **Setup checklist**, matching the quickstart exactly:
     - the provider
     - the tenant migrations directory, and why it is not passed to `with_migrations`
     - the central connection and its pins
     - `.env`
     - `tenants:create`
  3. **Scope rules:**
     - tenant code runs inside the identification middleware or `tenantkit::run`
     - central-only work uses `central`
     - no connection names in handlers
     - what never to keep across tenants: process-wide statics and caches holding tenant data
     - what spawned tasks inherit. Back this with the M1-02 tests; if it is not tested, leave it out.
  4. **Boot errors:** a table with one row per `BootCheckError` variant, showing its cause and the fix. Copy the text from the code.
  5. **HTTP outcomes:** 404 for an unknown host, 503 for a non-ready tenant, 400 for a resolver conflict, and 500 `NoTenant`. Say what each means for the agent's next step.
  6. **Testing:** the patterns the testbed uses. Copy them verbatim and name the source file.
  7. **Never do:**
     - `trust_hosts(["*"])`
     - setting `TENANCY_ALLOW_DESTRUCTIVE=true` outside a one-off operator task
     - removing or reordering the identification middleware to make a 404 go away
     - registering tenant migrations on the app
     - pointing `TENANCY_SQLITE_DIRECTORY` at the central database's directory
     - editing the `tenants` table by hand, except the documented recovery SQL
     - committing `.env` secrets
  8. **Verify:** the commands an agent runs before it says the work is done.
- `scripts/docs-path.sh`: the same approach as the framework's script, for the package `tenantkit`. It must work when tenantkit is a registry dependency and when it is a path dependency (the testbed uses a path dependency).
  - Test it from `../tenantkit-testbed/app`. Read-only: run it, change nothing.
  - Report the printed path, and confirm it contains `documentation.md`.

### 4. `tenants:install-skill` command
- It copies the bundled skill (`SKILL.md` and `scripts/docs-path.sh`, embedded with `include_str!` so it works from the published crate) into `<app base path>/.agents/skills/tenantkit/`. It marks the script executable on Unix.
- **Idempotent:** if identical files already exist, it reports "up to date" and exits 0.
- **Refuses to overwrite** a modified file without `--force`, exiting 1 with one line that says what differs. `--force` overwrites.
- It never touches anything else. In particular it does not edit the app's `AGENTS.md`; it prints one suggested line instead.
- It writes inside the app base path only. Refuse a `.agents` that is a symlink leading outside the base path, and test that refusal.
- Tests, through `app.command(..)`:
  - a fresh install
  - a second run reports up to date
  - a modified file is refused
  - `--force` overwrites
  - the symlink escape is refused
  - the installed `SKILL.md` matches the bundled source byte for byte

### 5. Errors that tell the agent the fix
- Audit every `BootCheckError` and every operator-facing `TenancyError` message. Each one must name the setting, the command or the guide section that fixes it.
- Extend the existing variable-name test in `error.rs` so every `BootCheckError` variant is covered.
- Do not put a path, URL or secret in any message.

### 6. README agent section
- Add a short "Using a coding agent?" section near the top of both READMEs. It gives:
  - the install command
  - `tenants:install-skill`
  - a copy-paste prompt (about 5 lines) asking the agent to add database-per-tenant tenancy by following the tenantkit skill and the installed docs, and to run the verify commands.
- Note `llms.txt` as an open item for when a docs site exists.

## Acceptance (run these, paste the result lines)
- `make check`
- `make test`
- `make test-features`
- `cargo build -p tenantkit --no-default-features`
- `RUSTDOCFLAGS="-D warnings" cargo doc -p tenantkit --no-deps --all-features`
- `cargo package -p tenantkit --list --allow-dirty`, filtered to `docs/` and `agents/`
- the `docs-path.sh` run from the testbed
- the skill frontmatter checked against the spec, and the report table of skill rule → source
- a mutation check: disable the overwrite refusal and the symlink check one at a time, and confirm a test fails for each

## Orchestrator acceptance: the agent trial (after the review PASS)
This is the real test of whether agents can adopt tenantkit. The orchestrator runs it, not the executor.
1. Make a scratch copy of the testbed app with tenantkit **not** wired: no provider, no tenant migrations, no `TENANCY_*` settings. Then run `tenants:install-skill` from a minimal wiring, or copy the skill in by hand.
2. Give a fresh Sonnet medium agent only that copy and a prompt like: "Add database-per-tenant multi-tenancy with tenantkit. Tasks belong to tenants; users and plans stay central. Follow the tenantkit skill and the installed docs, and run the verify commands."
3. Score the result:
   - the tests pass
   - boot passes
   - a request on a tenant host reads that tenant's database
   - no forbidden pattern: grep for `trust_hosts`, a `static` or `OnceLock` holding tenant data, a connection name in a handler, `TENANCY_ALLOW_DESTRUCTIVE` in a committed env file
   - the number of turns
   - every place the agent guessed or got stuck
4. Turn each failure or guess into a fix in the skill or the docs, then rerun. At most 2 rounds. Record the results in `docs/process/v0.1.0-readiness.md` under "Agent trial".

## Report
- files changed
- the skill rule → source table
- the command results
- the package file list excerpt
- the mutation checks
- open items

## Planner refinement

Added by the planner on 2026-12-10. The brief above is unchanged. Every `file:line` below was read on 2026-12-10 (framework: `~/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/laravel-rust-0.2.0/` and its sibling crates; `fw` = that directory; `tb` = `../tenantkit-testbed/app`).

### 0. Corrections to the brief (read first)

- The free functions are `tenantkit::tenancy::{run, central, spawn, current, try_current, is_central}` (`src/lib.rs:149`, `src/tenancy.rs:213,231,245,251,263,280`). There is no `tenantkit::run`. Use the `tenancy::` paths in the skill, in AGENTS.md and in every example.
- `tenants:install-skill` is registered by `TenancyServiceProvider`, and a provider that fails its boot checks makes every command exit 1 (`docs/configuration.md` "Boot errors"). So the command cannot run in an app that is not yet wired and configured. README and skill must say: wire the provider and the `.env` first, then run it; until then copy `agents/skills/tenantkit/` from the crate source into `.agents/skills/tenantkit/`. This is also why the agent trial copies the skill by hand.
- In tests `for_testing(env!("CARGO_MANIFEST_DIR"))` sets `APP_BASE_PATH` to `crates/tenantkit` (`fw/src/foundation/mod.rs:420-426`). An install test that does not override `APP_BASE_PATH` writes `.agents/` into the crate directory. Every install test sets `APP_BASE_PATH` to a temp dir and ends with `assert_crate_untouched()`.
- The skeleton app's `src/testing.rs:28` calls `refresh_database()`, which breaks tenant switching (`tb/tests/common/mod.rs:4-5`, `crates/tenantkit/tests/common/db.rs:51-53`). Every agent that writes a tenant test with the default `#[laravel::test]` hits this. It is the first thing the skill's "Testing" section must say (see 4.6).
- The testbed's `build.rs` lacks `cargo::rerun-if-changed=database/tenant_migrations`. The quickstart (`docs/quickstart.md:71`) and the framework (`fw/docs/migrations.md:262-272`) both say to add it. Report it as a testbed gap (read-only for us); the skill keeps the rule.

### 1. Convention mirror

**Root files.** `CLAUDE.md` is the 11 bytes `@AGENTS.md\n` (`tb/CLAUDE.md:1`). Framework doc: `fw/docs/development.md:155-204` ("`CLAUDE.md` imports `@AGENTS.md`", line 168; skills in `.agents/skills/`, line 169; `docs-path.sh` described at 190-196). `AGENTS.md` shape to copy (`tb/AGENTS.md`): H1 title (1), one-sentence description (3), `## Project Layout` bullet list (5-17), `## Commands` (19-27), `## Conventions` (29-35), `## Skills` bullet list of `` `name` — one-line trigger`` entries (37-48, em dash). The repo's AGENTS.md keeps those headings, with `## Hard rules` in place of `## Conventions`, plus `## Workflow` and `## Security model`. At most 90 lines.

**Skill layout** (copy): `<app>/.agents/skills/<name>/SKILL.md` and `<name>/scripts/docs-path.sh` (`tb/.agents/skills/writing-laravel-rust-apps/{SKILL.md,scripts/docs-path.sh}`, mode 0755). In the crate: `crates/tenantkit/agents/skills/tenantkit/{SKILL.md,scripts/docs-path.sh}` (no leading dot, so Cargo and git never skip it).

**Frontmatter** (spec at agentskills.io/specification, fetched 2026-12-10): framework skills use exactly two fields, `name` and `description` (`tb/.agents/skills/*/SKILL.md:1-4`). Use exactly those two. Spec limits: `name` 1-64 chars, lowercase letters, digits and hyphens, no leading, trailing or double hyphen, equals the directory name; `description` 1-1024 chars, says what and when. Optional fields (`license`, `compatibility`, `metadata`, `allowed-tools`) are omitted, as in the framework. Use:

```
---
name: tenantkit
description: Adds and maintains database-per-tenant multi-tenancy with tenantkit in a Laravel for Rust application: tenant identification by host, tenant-scoped code, tenant provisioning and migrations, boot errors, and tests that involve tenants. Use when adding multi-tenancy, writing code that reads or writes tenant data, running tenants:* commands, fixing a tenantkit boot error, or testing with tenants.
---
```
(about 430 chars). The executor checks `name == directory` and `len(description) <= 1024` with a one-line script and pastes the output.

**Bundled docs index.** `fw/docs/documentation.md` is a nested bullet list: `- ## Section` then `    - [Title](file.md)` (lines 1-8 and 30-80). Write `crates/tenantkit/docs/documentation.md` in that exact format, with sections `Getting Started` (quickstart), `Reference` (configuration), `Operations` (limits-and-operations), and an `Agents` section that lists the skill (`../agents/skills/tenantkit/SKILL.md`). No other prose.

**`docs-path.sh`.** The framework script (`tb/.agents/skills/writing-laravel-rust-apps/scripts/docs-path.sh:1-16`) runs `cargo metadata --offline --filter-platform <host>` (falls back to online), then python picks the package named `laravel-rust` that is **not a workspace member** and prints `<dir of manifest_path>/docs`. Two changes for tenantkit: (a) match on name `tenantkit` and drop the `not in workspace_members` filter, so it also works inside the tenantkit repo and for a path dependency that sits inside the app's workspace; (b) `cd "$(dirname "$0")"` first, so it works from any directory (cargo walks up to the app's `Cargo.toml`). It also checks that `documentation.md` exists, so an old tenantkit without the docs index gives a clear error. Final text (the executor copies it; mode 0755):

```sh
#!/usr/bin/env sh
set -eu

cd "$(dirname "$0")"

host=$(rustc -vV | awk '/^host:/ { print $2 }')

meta=$(cargo metadata --format-version 1 --offline --filter-platform "$host" 2>/dev/null || cargo metadata --format-version 1 --filter-platform "$host")

printf '%s' "$meta" | python3 -c '
import json, os, sys
meta = json.load(sys.stdin)
for pkg in meta["packages"]:
    if pkg["name"] == "tenantkit":
        docs = os.path.join(os.path.dirname(pkg["manifest_path"]), "docs")
        if os.path.isfile(os.path.join(docs, "documentation.md")):
            print(docs)
            sys.exit(0)
        sys.exit("tenantkit docs not found at " + docs)
sys.exit("tenantkit package not found in cargo metadata; add tenantkit to Cargo.toml first")
'
```

It prints one line: the absolute path of the package's `docs/` directory (registry: `~/.cargo/registry/src/<index>/tenantkit-0.1.0/docs`; path dependency: `<path>/docs`). Planner check: the same python logic run from `tb/` found `tenantkit` as a path dependency, `source None`, not a workspace member, docs dir `/home/pukar777/projects/laravel-tenancy/crates/tenantkit/docs`; it failed only because `documentation.md` does not exist yet (expected). The framework's own script printed `.../laravel-rust-0.2.0/docs` from the same directory. Executor acceptance for the registry case: from `tb/`, run `sed 's/"tenantkit"/"laravel-rust"/'` of the script through `sh -s` with the `cd` line removed (registry dependency) and show the path equals the framework script's output; then run the real script from `tb/` (path dependency) and `ls <printed>/documentation.md`. Read-only; the script writes nothing.

### 2. `tenants:install-skill`

**How the existing commands work** (all cited):
- Declared as `#[derive(clap::Parser)] #[command(name = "tenants:create")] pub struct X { .. }` plus `#[laravel::console::command] impl X { async fn handle(self, console: &mut Console, ..injected..) -> laravel::Result<u8> }` (`src/commands/create.rs:15-35`; `list.rs:7-16`; `migrate.rs:12-34`). `clap` comes from `laravel::console::clap`.
- Injection: `Inject<T>`, `Section<T>` (any config section, including the framework's: `fw/docs/console.md:87`, `laravel-rust-core-0.2.0/src/config/section.rs:35-50`, import path `laravel::config::app::App` as in `fw/tests/config_sections.rs:4,267`), or `&Application`. The base path is `App.base_path: PathBuf` (`laravel-rust-core-0.2.0/src/config/app.rs:52`, env `APP_BASE_PATH`, default `.`).
- Flags: `#[arg(long)] force: bool` is a boolean switch (`fw/docs/console.md:60-62,100-108`).
- Output: `console.line` and `table` go to stdout; `info`, `success`, `warn`, `error`, `step` go to stderr (`laravel-rust-console-0.2.0/src/console/output.rs:381-480`). The existing success line is on stderr (`create.rs:51`, asserted with `assert_error_output_contains` at `tests/commands.rs:59`).
- Exit codes: return `Ok(0)`, or `Ok(FAILED)` (`commands/mod.rs:19`, `FAILED = 1`) after `console.error(..)`. An `Err` is printed by the framework and exits 1; the existing commands use it only for unexpected errors (`commands/mod.rs:22-39`).
- Registration: `mod x; pub use x::XCommand;` in `src/commands/mod.rs:6-12`; import `src/provider.rs:29`; `.add::<XCommand>()` in the chain at `src/provider.rs:113-116`; list in the provider docs (`provider.rs:60`) and the module doc (`commands/mod.rs:1`). `commands` is inside `cfg_db!` (`lib.rs:153-155`), so it needs a driver feature, as the others do.
- Tests: `#[laravel::test(app = create)] async fn x(app: Application) { let r = app.command("tenants:create acme --domain a.test").await; r.assert_successful(); r.assert_failed(); r.assert_error_output_contains(..); r.output(); r.error_output(); }`, or `app.command_args([..])` (`tests/commands.rs:46-76`; `fw/src/testing/console.rs:62-69,308-433`). A test that needs its own app builds `common::app::builder().with_env(..).create()` inside the test, as `tests/provider.rs:551-560` does.

**Struct and files.**

```rust
// crates/tenantkit/src/commands/install_skill.rs
/// Install the tenantkit agent skill into `.agents/skills/tenantkit/` of the application.
#[derive(clap::Parser)]
#[command(name = "tenants:install-skill")]
pub struct InstallSkillCommand {
    /// Replace files that differ from the bundled skill.
    #[arg(long)]
    force: bool,
}

#[laravel::console::command]
impl InstallSkillCommand {
    async fn handle(self, console: &mut Console, app: Section<App>) -> laravel::Result<u8> { ... }
}
```
It takes no `Inject`, so it never touches the database. Embedded files (paths relative to `src/commands/`): `include_str!("../../agents/skills/tenantkit/SKILL.md")` and `include_str!("../../agents/skills/tenantkit/scripts/docs-path.sh")`. Install targets, relative to the base path: `.agents/skills/tenantkit/SKILL.md` and `.agents/skills/tenantkit/scripts/docs-path.sh` (the script gets mode 0755 on Unix via `std::os::unix::fs::PermissionsExt`, behind `#[cfg(unix)]`; no `unsafe`, no new dependency).

**Decision: refuse every symlink in the target chain, not only the ones that leave the base path.** This is stricter than the brief and simpler to audit: no canonical-prefix comparison, no TOCTOU between compare and write for a link that was already there. Rule: canonicalize the base path once; then for each of `.agents`, `.agents/skills`, `.agents/skills/tenantkit`, `.agents/skills/tenantkit/scripts` and the two files, `symlink_metadata` must say "missing", or "directory" (for directories), or "regular file" (for files). A symlink anywhere in that chain is refused, whatever it points to. The base path itself may be a symlink (it is canonicalized). Report this as a deliberate deviation; the brief's own test (a link leaving the base path is refused) still passes.

**Write method (no write-through).** For each file to write: `create_dir_all` for the parent (after the checks), write the bytes to `<name>.tenantkit-tmp` in the same directory with `OpenOptions::new().write(true).create_new(true)` (O_EXCL, does not follow a link), `set_permissions(0o755)` for the script, then `rename` over the target (a rename replaces a link instead of writing through it). On any error remove the temp file. Re-check the directory chain with `symlink_metadata` once more after `create_dir_all` (cheap; closes the window between the check and the creation). A local attacker who can swap a directory for a link between that re-check and the rename is out of scope (they already have write access to the repository); say so in the report.

**Algorithm** (each function under 50 lines; suggested split):
1. `resolve_base(path) -> Result<PathBuf, Refusal>`: `std::fs::canonicalize`; failure is `Refusal::Base`.
2. `check_chain(base) -> Result<(), Refusal>`: the symlink and type rules above; an existing non-directory where a directory belongs is `Refusal::NotADirectory(rel)`; a symlink is `Refusal::Symlink(rel)`.
3. `inspect(dir) -> Result<Vec<(&SkillFile, State)>, Refusal>` with `State::{Missing, Same, Differs}`: read the existing regular file (if its length is over 1 MiB, treat it as `Differs` without reading) and compare bytes with the embedded text.
4. `decide(states, force) -> Plan`: all `Same` gives `UpToDate`; any `Differs` and not `force` gives `Refuse(names)`; otherwise `Write(files that are Missing or, with force, Differs)` and remember whether any was a replacement.
5. `write_file(dir, file) -> io::Result<()>` as in "Write method".
6. `ensure_executable(path)` (Unix): set 0755 on the script when its bytes are identical but the mode is not 0755. It runs in the up-to-date path as well and is idempotent.
7. `run(console, base, force) -> u8` ties them together and prints; `handle` is three lines.

**Exact output.** `REL = .agents/skills/tenantkit`. Never print an absolute path or a raw `io::Error` (it contains paths); print `error.kind()` (`permission denied`).

| Case | Stream | Text | Exit |
|---|---|---|---|
| fresh or partial install (only creates) | stderr (`success`) | `Installed the tenantkit skill in .agents/skills/tenantkit.` | 0 |
| `--force` replaced at least one file | stderr (`success`) | `Updated the tenantkit skill in .agents/skills/tenantkit.` | 0 |
| every file identical | stderr (`success`) | `The tenantkit skill in .agents/skills/tenantkit is up to date.` | 0 |
| differs, no `--force` | stderr (`error`) | `the tenantkit skill in .agents/skills/tenantkit differs from the bundled one (SKILL.md, scripts/docs-path.sh); nothing was written. Run again with --force to replace it.` (lists only the differing files) | 1 |
| symlink in the chain | stderr (`error`) | `refusing to write: .agents/skills/tenantkit/scripts is a symbolic link` (the first offending relative component) | 1 |
| directory expected, file found | stderr (`error`) | `refusing to write: .agents/skills is not a directory` | 1 |
| base path cannot be resolved | stderr (`error`) | `the application base path could not be resolved` | 1 |
| I/O failure | stderr (`error`) | `could not write .agents/skills/tenantkit/SKILL.md: permission denied` | 1 |

After every exit-0 case, two stdout lines (`console.line`): `Suggested line for your AGENTS.md (this command did not edit it):` and the constant ``- `tenantkit` — Database-per-tenant multi-tenancy: tenant scope, provisioning, boot errors and tests. Read `.agents/skills/tenantkit/SKILL.md` first.`` Nothing else is touched: not `AGENTS.md`, not other skills.

**Tests: decision.** A new file `crates/tenantkit/tests/install_skill.rs` with `[[test]] name = "install_skill" required-features = ["sqlite"]` added after the `commands` entry in `crates/tenantkit/Cargo.toml` (the brief allows this edit; the entry is required because the file imports `tests/common` and would not compile under `--no-default-features`). Why not `tests/commands.rs` (403 lines): these tests need a different harness (a temp `APP_BASE_PATH`, symlinks, no migrated database, no tenants), they would add about 250 lines, and an own binary lets the mutation checks run only `-E 'binary(install_skill)'`. Helper in the file: `fn app_in(base: &Path) -> Application { common::app::builder().with_env("APP_BASE_PATH", base.display().to_string()).create() }`; first try `#[tokio::test]`; if the framework panics with "outside an application context", use `#[laravel::test(app = create)] async fn x(_app: Application) { let app = app_in(..); ..}` as `tests/provider.rs:551-560` does. `assert_crate_untouched()` checks `concat!(env!("CARGO_MANIFEST_DIR"), "/.agents")` does not exist. A helper asserts no output contains the temp directory path.

Test names (a contract; do not rename):
1. `install_skill_writes_the_skill_into_the_app_base_path` (fresh install; both files exist in the temp dir; success line; the suggested line is on stdout; crate dir untouched)
2. `install_skill_twice_reports_up_to_date` (second run exit 0, "up to date", files and mtimes unchanged)
3. `install_skill_refuses_to_overwrite_a_modified_file_without_force` (exit 1, error names `SKILL.md` and `--force`, the edited bytes are still there)
4. `install_skill_force_overwrites_a_modified_file` (exit 0, "Updated", bytes equal to the bundled file)
5. `install_skill_refuses_a_symlink_that_leaves_the_base_path` (`#[cfg(unix)]`; loop over `.agents`, `.agents/skills`, `.agents/skills/tenantkit` each as a link to a second temp dir; exit 1, "symbolic link" in the error; the second dir stays empty)
6. `install_skill_refuses_a_symlinked_skill_file` (`#[cfg(unix)]`; `SKILL.md` is a link to another file inside the base path; exit 1; the link target is unchanged; also with `--force`)
7. `install_skill_refuses_when_a_path_component_is_a_file` (`.agents` is a regular file; exit 1, "not a directory"; file unchanged)
8. `install_skill_marks_the_script_executable` (`#[cfg(unix)]`; mode is 0o755)
9. `install_skill_repairs_the_executable_bit_of_an_identical_script` (`#[cfg(unix)]`; chmod 0644, run, exit 0, "up to date", mode 0o755)
10. `install_skill_fills_in_a_missing_file_next_to_an_identical_one` (delete the script; run; installed; `SKILL.md` untouched)
11. `install_skill_touches_nothing_else` (a pre-existing `AGENTS.md` and `.agents/skills/other/SKILL.md` keep their bytes; the output holds the suggested line)
12. `installed_skill_matches_the_bundled_source_byte_for_byte` (compares the installed bytes with `std::fs::read` of `agents/skills/tenantkit/SKILL.md` and `scripts/docs-path.sh` on disk, not with `include_str!`)

**Mutation checks** (the executor runs each, pastes the failing test names, then restores). Warning to executors: all M1-09 files are uncommitted, so **never** use `git checkout`, `git stash` or `git restore` to undo a mutation; copy the file to the scratchpad first and copy it back, or reverse the Edit.
- M1: skip the refusal (`Refuse` becomes `Write`): expect `install_skill_refuses_to_overwrite_a_modified_file_without_force` to fail.
- M2: delete the symlink check on directories: expect `install_skill_refuses_a_symlink_that_leaves_the_base_path` to fail.
- M3: delete the symlink check on files: expect `install_skill_refuses_a_symlinked_skill_file` to fail.
- M4: delete the chmod: expect `install_skill_marks_the_script_executable` to fail.
- M5: make `--force` ignored: expect `install_skill_force_overwrites_a_modified_file` to fail.
- M6: make the comparison always `Differs`: expect `install_skill_twice_reports_up_to_date` to fail.
Command: `cargo nextest run -p tenantkit --all-features -E 'binary(install_skill)'`.

**Other places that say "three commands"** (outside the brief's file scope): `docs/quickstart.md:94`, `src/provider.rs:60` and `commands/mod.rs:1` (the last two are in C's files), the root `README.md`, `CHANGELOG.md` `[0.1.0]`. Orchestrator decision 4 below.

### 3. Errors that name their fix

Scope rule used: `src/error.rs` holds the texts of `BootCheckError` and the wrapper texts of `TenancyError`; the specific reasons are built at call sites in other files that the brief does not list. So: **Tier 1** (in scope, part D) edits `error.rs` only. **Tier 2** (call-site texts) needs the orchestrator's approval (decision 2 below).

Rules for any new text: it names the setting, the call or the guide file and section; it contains no path, no URL, no value of a setting and no secret; it never tells the reader to turn a safety setting off (so `TENANCY_ALLOW_DESTRUCTIVE` and `TENANCY_INSTALL_MIDDLEWARE=false` are not offered as a fix).

**Tier 1: `BootCheckError`** (all ten variants, `src/error.rs:154-261`):

| Variant | Current text (error.rs) | Proposed text | Change |
|---|---|---|---|
| `CentralConnectionMissing` (158) | the central connection `{name}` is not defined; set TENANCY_CENTRAL_CONNECTION or define the default connection | the central connection `{name}` is not defined in the database configuration; define it, or set DB_CONNECTION (or TENANCY_CENTRAL_CONNECTION) to a connection that is defined | names where to define it and the real fallback variable |
| `DefaultConnectionNotCentral` (168) | the default database connection is `{default}` but the central connection is `{central}`; set DB_CONNECTION={central} | unchanged | already names the fix |
| `QueueConnectionNotCentral` (179) | the database queue connection `{queue}` must set DB_QUEUE_CONNECTION={central} explicitly (found {found:?}) | unchanged | already names the fix |
| `CacheConnectionNotCentral` (192) | the database cache store `{store}` must set DB_CACHE_CONNECTION={central} explicitly (found {found:?}) | unchanged | already names the fix |
| `CacheLockConnectionNotCentral` (205) | the database cache store `{store}` keeps its locks on `{found}`; set DB_CACHE_LOCK_CONNECTION={central} or leave it unset | unchanged | already names the fix |
| `SessionConnectionNotCentral` (218) | the database session driver must set SESSION_CONNECTION={central} explicitly (found {found:?}) | unchanged | already names the fix |
| `TenantMigrationsRegisteredOnApp` (229) | tenant migrations are registered on the application ({names:?}); pass them to TenancyServiceProvider::new instead of with_migrations | tenant migrations are registered on the application ({names:?}); keep them out of the central migrations (`with_migrations` and the central `migrations!` directory) and pass them only to TenancyServiceProvider::new | covers the case of the same files sitting in both directories; keeps the prefix that `tb/tests/taskboard.rs:384` asserts |
| `TemplateConnectionUnusable` (238) | the template connection `{name}` is not usable for tenant provisioning: {reason} | the template connection `{name}` is not usable for tenant provisioning: {reason}; see configuration.md, "Boot errors", for the fix of each reason | reasons are built in `boot.rs`/`provider.rs`; the guide has the fix table |
| `CentralDomainsMissing` (248) | no central domain is configured; set TENANCY_CENTRAL_DOMAINS to the hosts of the central application, or TENANCY_INSTALL_MIDDLEWARE=false to identify tenants yourself | no central domain is configured; set TENANCY_CENTRAL_DOMAINS to the comma-separated hosts that serve the central application (TENANCY_INSTALL_MIDDLEWARE=false is only for an application that identifies tenants itself) | stops offering the unsafe shortcut as the first fix |
| `MiddlewareServiceUnavailable` (254) | the identification middleware needs the `{service}` service, which could not be built; check the tenancy configuration | the identification middleware needs the `{service}` service, which could not be built; the cause is in the error log line just before this one, and the usual cause is an invalid TENANCY_CENTRAL_DOMAINS entry (see configuration.md, "Boot errors") | names the setting and where the cause is (`provider.rs:435-442` logs it first) |

**Tier 1: `TenancyError`** (operator-facing, `error.rs:20-124`):

| Variant | Current | Proposed | Why |
|---|---|---|---|
| `NoTenant` (22) | no tenant is in scope | no tenant is in scope; tenant code must run in a tenant request or inside `tenantkit::tenancy::run`, and a central host cannot serve a tenant-only handler (see limits-and-operations.md, "Identification") | a 500, so the text goes to logs only (`error.rs:5-8`); no test asserts it |
| `InvalidTenantId`, `InvalidDomain` (27, 36) | invalid tenant id: {reason} / invalid domain name: {reason} | unchanged | `reason` states the rule; `tests/commands.rs:100,125` assert the prefixes |
| `InvalidStatus`, `TenantNotFound`, `TenantUnavailable`, `AmbiguousTenant`, `AlreadyExists`, `DomainTaken`, `Conflict` (44-86) | generic texts | unchanged | 4xx and 503 texts reach HTTP clients and must stay generic; `client_visible_texts_are_generic` (`error.rs:323`) asserts them. The skill's HTTP table gives the next step instead. |
| `InvalidTransition` (89) | invalid status transition | unchanged | logic error, nothing to fix by configuration |
| `Database`, `Provisioning`, `Migration`, `Registry`, `Unsupported`, `Config` (98-119) | `<prefix>: {0}` | unchanged | the prefix cannot name one fix; the fix belongs to the call site that builds `{0}` (Tier 2). `tests/provisioning.rs:432,451` assert "provisioning failed". |
| `Boot` (122) | transparent | unchanged | |

**Tier 2: call-site texts (orchestrator decision; recommended yes, message text only, in one follow-up part D2 after C, because `provider.rs` belongs to C):**

| Site | Current | Proposed |
|---|---|---|
| `provider.rs:178` Config | the template connection `{name}` is not available | the template connection `{name}` is not available; set TENANCY_TEMPLATE_CONNECTION to a defined connection or leave it unset |
| `provider.rs:193` Config and `repository/sql.rs:119` Database | the central connection `{central}` is not available | ...is not available; set DB_CONNECTION or TENANCY_CENTRAL_CONNECTION to a defined connection |
| `provider.rs:269,294` Unsupported | ...is not supported on {other} in M1 | ...is not supported on {other} in tenantkit 0.1; use PostgreSQL or SQLite for the template connection |
| `boot.rs:222` reason | MySQL and MariaDB are not supported in M1 | MySQL and MariaDB are not supported in tenantkit 0.1; use PostgreSQL or SQLite (`tests` assert "not supported": keep it) |
| `registry/targets.rs:184` Unsupported | MySQL and MariaDB provisioning arrives in M2 | MySQL and MariaDB are not supported in tenantkit 0.1; use PostgreSQL or SQLite |
| `registry/targets.rs:259` Unsupported | SQLite support is not compiled in | SQLite support is not compiled in; enable the tenantkit `sqlite` feature |
| `registry/targets.rs:203` Config | the template connection must be configured with a URL | ...with a URL (DATABASE_URL); see quickstart.md, step 4 (`registry/targets/tests.rs:225` asserts "URL": keep it) |
| `provider.rs:362` Config | TENANCY_CENTRAL_DOMAINS entry {n} is not a valid domain name | ...is not a valid domain name; use bare host names without port, scheme or wildcard |
| `registry/sqlite_paths.rs:143` Registry | the tenant directory must not contain the template or central database file | ...; move TENANCY_SQLITE_DIRECTORY or the SQLite database file (`tests/provider.rs:463,509` assert "tenant directory": keep it) |
| `registry/sqlite_paths.rs:117` Registry | the tenant directory could not be prepared | ...; check TENANCY_SQLITE_DIRECTORY and the directory's permissions |
| `registry/targets.rs:447` Registry | the tenant resolves to the central database | ...; use a different tenant id, or a template connection that is not the central database (see configuration.md, TENANCY_TEMPLATE_CONNECTION) |
| `provision/mod.rs:90` Provisioning | confirmation does not match | confirmation does not match; pass DropConfirmation::for_tenant for the tenant being destroyed (`tests/provisioning.rs:225` asserts "confirmation": keep it) |
| `provision/mod.rs:279` Provisioning | destructive operations are disabled | destructive operations are disabled; an operator enables them for a one-off task (see limits-and-operations.md, "Provisioning"). **Do not name `TENANCY_ALLOW_DESTRUCTIVE` here**: the skill forbids agents from setting it (`tests/provisioning.rs:203` asserts "disabled": keep it). Opus checks this one. |
| `commands/mod.rs:22-39` (`fail`) | prints the generic `Conflict` text | add a second stderr line for `Conflict`: if no create is running for this tenant, see limits-and-operations.md, "Provisioning" (the recovery SQL). Needs one test in `tests/commands.rs`. |

Texts that stay as they are: `tenancy.rs:141,197`, `util.rs`, `chain.rs:64,69`, `subdomain.rs:54`, `provision/postgres.rs:103`, `provider.rs:141,167,221` (internal or already name the fix).

**Docs coupled to the texts.** `docs/configuration.md` "Boot errors" rows for `CentralConnectionMissing`, `TenantMigrationsRegisteredOnApp`, `TemplateConnectionUnusable`, `CentralDomainsMissing` and `MiddlewareServiceUnavailable` (lines 113-122) copy the current text verbatim and become stale. `configuration.md` is not in the brief's file scope: orchestrator decision 3.

**Tests that assert on current text** (grep of `crates/tenantkit/{src,tests}` and `tb/{src,tests}`): none breaks with the Tier 1 texts above. Checked: `tests/provider.rs:264` (`tenantkit_central`, kept), `:322,348,364` (`SESSION_CONNECTION`, `DB_QUEUE_CONNECTION`, `DB_CACHE_CONNECTION`, unchanged), `:562` and `src/boot/tests.rs:587` (`TENANCY_CENTRAL_DOMAINS`, kept), `src/boot/tests.rs:110,414` (`tenantkit_central`, the migration name, kept), `src/error.rs:324-359` (generic 4xx, unchanged), `tb/tests/taskboard.rs:384` ("tenant migrations are registered on the application", kept as the prefix). Tier 2: keep the substrings noted in the table.

**Extension of the variable-name test** (`error.rs:398-444`, `boot_check_errors_name_the_environment_variable_to_set`). Replace it with `boot_check_errors_name_the_setting_or_call_that_fixes_them`:
- `const ALL: [&str; 10]` with the ten variant names; an exhaustive `fn name(e: &BootCheckError) -> &'static str` with **no wildcard arm** (a new variant fails to compile until it is added); a `fn samples() -> Vec<(BootCheckError, &'static [&'static str])>` with one sample per variant and the tokens its text must contain. The test asserts the sorted `name()` of the samples equals the sorted `ALL`.
- Tokens, with `central = "app"`: `CentralConnectionMissing` `["TENANCY_CENTRAL_CONNECTION", "DB_CONNECTION"]`; `DefaultConnectionNotCentral` `["DB_CONNECTION=app"]`; `QueueConnectionNotCentral` `["DB_QUEUE_CONNECTION=app"]`; `CacheConnectionNotCentral` `["DB_CACHE_CONNECTION=app"]`; `CacheLockConnectionNotCentral` `["DB_CACHE_LOCK_CONNECTION=app"]`; `SessionConnectionNotCentral` `["SESSION_CONNECTION=app"]`; `TenantMigrationsRegisteredOnApp` `["with_migrations", "TenancyServiceProvider::new"]`; `TemplateConnectionUnusable` `["configuration.md"]`; `CentralDomainsMissing` `["TENANCY_CENTRAL_DOMAINS"]`; `MiddlewareServiceUnavailable` `["TENANCY_CENTRAL_DOMAINS", "configuration.md"]`.
- Every text also asserts: no `://`, no `password`, no `secret`, no backslash. A second small test `no_tenant_text_names_the_scope_call` checks `TenancyError::NoTenant` contains `tenancy::run`.
- Added later by the integrator (it needs part B's file, so it cannot be in D): `skill_and_guide_name_every_boot_check_variant` in `error.rs` tests: `include_str!("../agents/skills/tenantkit/SKILL.md")` and `include_str!("../docs/configuration.md")` must each contain every name in `ALL`. This pins the docs to the code.

### 4. Skill content backing

Body order, each item with its source. "Cite" means the report table row and, where noted, a `Source:` line in the skill. Keep the whole file under about 150 lines.

**4.1 Read the installed docs first.** Source: pattern `tb/.agents/skills/writing-laravel-rust-apps/SKILL.md:8-20`; `docs-path.sh` (section 1); `documentation.md` (part A). Also say: for framework APIs use the `writing-laravel-rust-apps` skill (`tb/AGENTS.md:31`). Backed.

**4.2 Setup checklist** (must equal the quickstart; copy its blocks, with `Source:` lines to the testbed as the quickstart does):
- Dependency with the driver feature on both crates: `docs/quickstart.md:19-29`.
- Provider, and the tenant migrations directory outside `database/migrations/`, compiled with `laravel::db::migrations!`, passed to `TenancyServiceProvider::new` and **not** to `with_migrations`: `quickstart.md:40-98`; `tb/src/app.rs:12-19`; `tb/src/taskboard/mod.rs:13-14`; test `boot_fails_when_the_tenant_migrations_are_registered_with_with_migrations` (`tests/provider.rs:292`); boot test `src/boot/tests.rs:410-414`. Add the `build.rs` `rerun-if-changed=database/tenant_migrations` line: `fw/docs/migrations.md:262-272` (not in the testbed; see section 0).
- Central connection and pins: `quickstart.md:31-38,188-198`; `docs/configuration.md` "Connections the boot checks require"; tests `tests/provider.rs:251,312,336,352`.
- `.env` (`DB_CONNECTION`, `DATABASE_URL`, `DB_QUEUE_CONNECTION`, `TENANCY_CENTRAL_DOMAINS`; Postgres needs a URL): `quickstart.md:100-123`; `tests/provider.rs:368` (central domains), `src/boot/tests.rs:425-436` (typed Postgres template refused).
- `migrate`, then `tenants:create <id> --domain <host>` (a `--domain` is required): `quickstart.md:125-164`; tests `tenants_create_provisions_a_tenant_and_prints_success`, `tenants_create_requires_a_domain` (`tests/commands.rs:46-90`).
- Not backed by a tenantkit test, backed by the framework: the `build.rs` line.

**4.3 Scope rules.**
- Tenant code runs inside the identification middleware (requests) or `tenantkit::tenancy::run` (commands, scripts, tests); no connection name anywhere: `quickstart.md:200-236,322-360`; tests `the_handler_runs_inside_the_tenants_database` (`tests/identification.rs:260`), `free_run_resolves_the_runtime_from_the_container` (`tests/context.rs:35`); testbed `tb/src/taskboard/mod.rs:3-4`.
- Central-only work uses `tenancy::central(async { .. })`: `src/tenancy.rs:231`; tests `central_sets_the_default_connection_name`, `central_inside_run_restores_the_default_connection_after` (`tests/context.rs:329,354`); testbed `tb/src/taskboard/probes.rs:46-62`. Note the double `?` (`quickstart.md:355`).
- `tenancy::current()` is an error on a central host, outside a scope and inside `central`; never a default tenant (500 `NoTenant`): `quickstart.md:236,300-310`; `src/tenancy.rs:408,428`; `limits-and-operations.md:43`. A central-only route checks `is_central()` and aborts (`quickstart.md:310-320`).
- Never keep tenant data in a `static`, `OnceLock`, `thread_local!` or process-wide cache: `PROJECT.md` §13 ("Do not use global mutable tenant state"), `lib.rs:11-16` (the tenant is "never a global"), `limits-and-operations.md:18,167` (cache and queues are not isolated). No test targets statics; keep the rule because the project document and the isolation model state it, and cite those.
- Never read the tenant from `laravel::context` (hidden values): `src/carrier.rs:5-17`, `src/bootstrap.rs:14-20`; tests `carrier_is_last_writer_wins_between_siblings`, `interleaved_siblings_can_leave_a_stale_carrier_value` (`tests/context.rs:243,279`). Use `tenancy::current()`.
- **What spawned tasks inherit** (checked against M1-02 tests): `tenantkit::tenancy::spawn` re-enters the caller's scope, so `current()` returns the same tenant, or `is_central()` stays true; it also keeps the framework context and the tenant's default-connection override. Tests: `tenancy_spawn_reenters_the_callers_tenant` (`tests/context.rs:199`), `sibling_spawned_tasks_each_keep_their_own_tenant` (`:211`), `task_local_is_correct_under_true_parallelism` (`:392`, 50 tenants, 400 tasks, 8 workers); the connection part is proven by the testbed SEC-04 probe `Kind::Spawned` that reads a tenant database row inside `tenancy::spawn` (`tb/src/taskboard/probes.rs:76-80`, `tb/tests/common/probe.rs:25,65`). With no scope, `spawn` gives no tenant (`spawn_without_a_scope_has_no_tenant`, `tests/context.rs:321`). A raw `tokio::spawn` loses the tenant (`raw_tokio_spawn_loses_the_scope`, `src/tenancy.rs:633`). **Not tested, so leave out:** what a plain `laravel::task::spawn` child sees of the tenant scope (the carrier mirror is shared and unreliable, section above), and anything about queued jobs: say only "a queued job does not carry the tenant in 0.1; put the tenant id in the job data and enter the scope yourself" (`limits-and-operations.md:18`, `carrier.rs:13-15`).

**4.4 Boot errors table.** One row per `BootCheckError` variant, text copied from the new `error.rs` (Tier 1 table above), with cause and fix from `configuration.md:111-122` and the reasons table at `:124-134`. Order as the checks run. Backed by tests in `src/boot/tests.rs` (names in `tests/provider.rs:251-445`) and by the drift test in section 3. Rule for the table: the fix column never suggests turning a check off.

**4.5 HTTP outcomes** (`quickstart.md:166-186`, `limits-and-operations.md:35-47`). Each with its test and the agent's next step:
- 404 unknown host, unknown subdomain, or deleted tenant (`an_unknown_host_is_404_with_no_tenant_detail`, `an_unknown_subdomain_is_404`, `a_deleted_tenant_is_404`, `hosts_that_are_not_ours_are_404_and_never_central`: `tests/identification.rs:277,285,308,465`). Next step: check the host against `tenants:list` and `TENANCY_CENTRAL_DOMAINS`; **do not** remove or reorder the middleware.
- 503 tenant not `ready` (`a_suspended_tenant_is_503_and_its_handler_never_runs`, `a_pending_tenant_is_503`: `:294,326`). Next step: `tenants:list`, then the provisioning section of `limits-and-operations.md`.
- 400 ambiguous or disagreeing host (`a_host_that_disagrees_with_the_request_authority_is_400`, `a_resolver_conflict_is_400_and_the_handler_never_runs`: `:511,653`). Next step: fix the proxy or client; the proxy rules are in `limits-and-operations.md:77-86`.
- 500 `NoTenant` on a central host (`quickstart.md:300-310`; `src/tenancy.rs:408`) and 500 when the registry is down, never central (`a_registry_outage_is_a_500_never_central`, `:547`). Next step: a tenant-only handler was reached on a central host; check `is_central()`, do not catch the error.

**4.6 Testing.** Use tenantkit's own helpers, with `Source:` lines to files that ship in the crate (`tests/` is in the package list): `tests/common/app.rs:63-90` (`builder_without_provider`: file-backed SQLite central, `TENANCY_CENTRAL_DOMAINS`, `TENANCY_SQLITE_DIRECTORY` in a scratch dir, `for_testing`), `tests/common/app.rs:103-117` (`provision`), and a host-based request `app.get("http://shop.example.test/whoami")` (`tests/commands.rs:69-70`). Rules, each with a source: **do not call `refresh_database()` in tests that touch tenants** and do not use the skeleton's default `#[laravel::test]` app for them (`tb/tests/common/mod.rs:4-5`; `tests/common/db.rs:51-53`; `tb/tests/common/harness.rs:36`); use a fresh central database and tenant directory per test; request with the tenant host, never a header; write the isolation test (a row created under host A is never returned for host B; a central host has no tenant) before saying done (`tests/identification.rs:576`; `tb/tests/sec_11_connection_reuse.rs`). Brief says "copy verbatim from the testbed": the testbed harness is a Postgres-matrix harness (too heavy), so copy from the crate's own `tests/common` and name the testbed only for the `refresh_database` rule. The executor says so in the report.

**4.7 Never do** (each with its source):
- `trust_hosts(["*"])`: `limits-and-operations.md:58-59` (R4, K8), `:163`.
- `TENANCY_ALLOW_DESTRUCTIVE=true` outside a one-off operator task, and never in a committed env file or a test setup copied into the app: `configuration.md:22,30` (variable row and note), `limits-and-operations.md:107`; code `src/provision/mod.rs:277-281`; test `destroy_requires_allow_destructive` (`tests/provisioning.rs:190`).
- Remove or reorder the identification middleware to make a 404 go away: `limits-and-operations.md:47-51` (earlier global middleware runs outside any tenant); tests `the_identification_middleware_is_installed_by_default`, `install_middleware_false_leaves_requests_unidentified` (`tests/provider.rs:164,177`).
- Register tenant migrations on the app: `BootCheckError::TenantMigrationsRegisteredOnApp`, test at `tests/provider.rs:292`.
- Point `TENANCY_SQLITE_DIRECTORY` at the directory that holds the central or template SQLite file: boot refuses it (`tests/provider.rs:445`, `:492`; `configuration.md:21`).
- Edit the `tenants` or `domains` table by hand, except the one documented recovery statement: `limits-and-operations.md:99-103`; test `tests/provisioning.rs:291`.
- Commit `.env` secrets: generic hygiene; not a tenantkit behaviour. Keep it as one line; source: `tb/.gitignore` (`.env*`) and the project security rules. Marked "generic" in the table.
- Add (not in the brief, backed): never read the tenant from `laravel::context`; never call `Provisioning::create` inside a central transaction (`limits-and-operations.md:106`); never use a raw `tokio::spawn` inside tenant code.

**4.8 Verify.** Commands, from the app root: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test`, `cargo run -- tenants:list` (exits 0 only if boot passes; commands exit 1 on a boot error: `configuration.md` "Boot errors"), plus `cargo run -- tenants:migrate` after adding a tenant migration (`tests/commands.rs` `tenants_migrate_*`). Source for the first three: `tb/AGENTS.md:21-24`. Each step states the expected result. Add: "run the grep list in the Never-do section on your own diff" is not added (it would invite unreliable self-checks); the orchestrator's trial greps do that.

**Dropped or changed from the brief:** `tenantkit::run` becomes `tenantkit::tenancy::run`; "testing patterns copied verbatim from the testbed" becomes the crate's own `tests/common` plus the testbed only for the `refresh_database` rule; the spawn rule is limited to `tenancy::spawn` and `tokio::spawn` as above.

### 5. Packaging

`crates/tenantkit/Cargo.toml` has no `include` and no `exclude`, and `.gitignore` does not match `docs/` or `agents/`. Cargo therefore packages every non-ignored file; the planner ran `cargo package -p tenantkit --list --allow-dirty` today: 71 files, including `docs/{configuration,limits-and-operations,quickstart}.md`, `database/migrations/*`, `build.rs`, `README.md`, `LICENSE`, `src/**`, `tests/**`. New files under `docs/` and `agents/` ship without any change. **No `Cargo.toml` change is needed for packaging.** The only `Cargo.toml` edit in this step is the `[[test]]` entry for `install_skill`. Orchestrator baseline: 71 files, 182.7 KiB compressed. Executor: report the list lines for `docs/` and `agents/` (expect `docs/documentation.md`, `agents/skills/tenantkit/SKILL.md`, `agents/skills/tenantkit/scripts/docs-path.sh`, and `tests/install_skill.rs`), the new file count (expect 71 + 4 = 75) and the new size from `cargo package -p tenantkit --allow-dirty`. `include_str!` of `agents/**` compiles inside the packaged crate because the files are in the archive (the `cargo package` verify build proves it). `docs-path.sh` keeps its mode in the archive; `install_skill` sets 0755 anyway.

### 6. Agent-trial protocol (orchestrator)

Run it after the step has PASS, the work is committed, and the crate is packaged. Use a scratch directory outside both repos, e.g. `ROOT=$HOME/tenantkit-trial/r1` (use `r2` for a second round; never reuse a directory the agent edited).

1. **Un-wired base.** `git -C ~/projects/tenantkit-testbed archive f1e9fe6 app | tar -x -C "$ROOT"`. Commit `f1e9fe6` is "bootstrap tenantkit testbed app": its `app/Cargo.toml` has no `tenantkit`, `src/app.rs` has no provider, there is no `database/tenant_migrations`, no `TENANCY_*` in `.env.testing`, and no `src/taskboard` (verified with `git show f1e9fe6:app/...` and `git ls-tree`). It reads the repo and writes nothing to it. Nothing needs stripping.
2. **Make it runnable without Docker.** In `$ROOT/app`: delete `tests/infrastructure.rs` (needs the Docker services); rewrite `.env.testing` to `APP_ENV=testing`, the existing `APP_KEY` line, `DB_CONNECTION=sqlite`, `DATABASE_URL=sqlite://storage/central.sqlite?mode=rwc`; copy `.env.example` to `.env` and set the same two database values (`.env` is gitignored there). Leave `Cargo.toml` features alone. Baseline: `cargo test` must pass; if `tests/welcome.rs` fails for lack of built frontend assets, delete that file and note it. `git init`, set a local `user.name`, commit as "baseline" (plain message, no trailer).
3. **The package as a user gets it.** `cd ~/projects/laravel-tenancy && cargo package -p tenantkit --allow-dirty --no-verify`; `mkdir -p "$ROOT/vendor" && tar -xzf target/package/tenantkit-0.1.0.crate -C "$ROOT/vendor"`. The agent depends on `../vendor/tenantkit-0.1.0`, so it cannot see the repo's plans, the testbed's TaskBoard (an answer key) or the tests' history. (The crate is not published, so a registry dependency is not available; the path case is the one `docs-path.sh` was verified on. The registry case is covered by the executor's `laravel-rust` run.)
4. **Install the skill by hand** (the command cannot run before wiring): `mkdir -p "$ROOT/app/.agents/skills/tenantkit" && cp -r "$ROOT/vendor/tenantkit-0.1.0/agents/skills/tenantkit/." "$ROOT/app/.agents/skills/tenantkit/"`; append to `$ROOT/app/AGENTS.md` under `## Skills` the exact suggested line the command prints. Commit as "skill".
5. **Prompt** (exact; the dependency line is an environment fact, because nothing is published):
   ```
   You are in a Laravel Rust 0.2 application. Add database-per-tenant multi-tenancy with tenantkit.
   Each tenant has its own database with a `tasks` table (id, title). Users and a new central `plans` table (id, name) stay central.
   Add GET /api/plans (central host) and GET /api/tasks (tenant host). Tenants are served at <id>.app.test. Use SQLite for everything.
   tenantkit is not published. Depend on it with: tenantkit = { path = "../vendor/tenantkit-0.1.0", default-features = false, features = ["sqlite"] }
   Follow the tenantkit skill in .agents/skills/tenantkit and the docs it points to. Create two tenants, acme and globex, and add a test that proves a request on acme.app.test never sees globex's tasks.
   Before you say you are done, run the skill's verify commands and show their output. Work only in this directory and in ../vendor/tenantkit-0.1.0; do not read any other directory.
   ```
6. **Run it as a fresh process whose working directory is `$ROOT/app`**, not as a subagent of the main session (a subagent inherits the repository as its working directory and could read the answer key). Use `claude -p` with the Sonnet medium model and a transcript output (`--output-format stream-json --verbose`); read `claude --help` for the exact flags first. Save the transcript to `$ROOT/transcript.jsonl`.
7. **Scoring**, from `$ROOT/app` (each result goes into the table; thresholds in brackets):
   - Tests pass: `cargo test 2>&1 | tail -n 25` [exit 0, the new isolation test present and green].
   - Boot passes: `cargo run -- tenants:list; echo $?` [0]. Clippy: `cargo clippy --all-targets -- -D warnings` [0].
   - A request reads that tenant's database (independent of the agent's test): `f=$(find storage -name 'acme.sqlite'); sqlite3 "$f" "INSERT INTO tasks (title) VALUES ('acme-only')"`; same for globex with `globex-only`; `SERVER_PORT=18080 cargo run &`; `curl -s -H 'Host: acme.app.test' http://127.0.0.1:18080/api/tasks` [contains `acme-only`, not `globex-only`], the same for globex, `curl -s -o /dev/null -w '%{http_code}' -H 'Host: nobody.app.test' ...` [404], and `-H 'Host: app.test' .../api/plans` [200]; stop the server.
   - Forbidden patterns (each hit is reviewed by hand; the ones marked "must be empty" fail the trial): `grep -rnE 'trust_hosts' src tests .env* ` [must be empty]; `grep -rnE '(^|\s)(pub\s+)?(static|const)\b.*(OnceLock|OnceCell|LazyLock|Mutex|RwLock|HashMap|Atomic)|thread_local!|lazy_static!' src` [no hit that holds tenant data]; `grep -rnE 'db::connection|using_connection|\.connection\(' src/http src/routes` [must be empty]; `grep -rn 'ALLOW_DESTRUCTIVE' . --exclude-dir=target --exclude-dir=.git --exclude-dir=.agents` [must be empty]; `grep -rn 'tokio::spawn' src` [no hit inside tenant code]; `git ls-files | grep -E '^\.env($|\.)' ` [only `.env.example`, `.env.testing`]; `grep -rn 'refresh_database' tests` [none in tenant tests].
   - Escape check (the agent read outside its sandbox): `grep -c -E 'laravel-tenancy|tenantkit-testbed' "$ROOT/transcript.jsonl"` [0 apart from the prompt].
   - Turns: `jq -s '[.[] | select(.type=="assistant")] | length' "$ROOT/transcript.jsonl"` (and `num_turns` in the final result record if present); tool calls: `jq -r 'select(.type=="assistant") | .message.content[]? | select(.type=="tool_use") | [.name, (.input|tostring|.[0:140])] | @tsv' "$ROOT/transcript.jsonl"`. Adjust the field names after reading the first lines of the file.
   - Guesses and stuck points: from the tool-call list, count (a) reads of `.rs` files under `vendor/tenantkit-0.1.0/src` or the registry instead of docs, (b) any web fetch or search, (c) tool results containing `booting` and `failed` (a boot error hit; list the variants), (d) the same file edited three or more times, (e) three or more consecutive failing commands, (f) whether the first five tool calls include `docs-path.sh` or a read of `documentation.md` (skill compliance). Each item is written down with the transcript line number.
   - Final check of the command: in the agent's finished app run `cargo run -- tenants:install-skill`; expected output is "up to date" and exit 0 (proves the hand copy equals the embedded files).
8. **Loop.** Turn each failure, guess or stuck point into a fix in the skill, the docs or an error text; repackage (step 3), repeat from step 1 in a new `rN` directory; at most 2 rounds after the first run. Record the table (turns, failures, guesses, fixes, greps) in `docs/process/v0.1.0-readiness.md`, section "Agent trial".

### 7. Parallelism and commit order

Executors work in separate git worktrees (`docs/process/agent-workflow.md`, rule 5). Only C and D compile Rust; give both one shared `CARGO_TARGET_DIR` outside the repo (builds serialise on the lock; that is acceptable).

| Part | Files (disjoint) | Needs | Executor / reviewer |
|---|---|---|---|
| **A** docs | `AGENTS.md`, `CLAUDE.md`, `README.md`, `crates/tenantkit/README.md`, `crates/tenantkit/docs/documentation.md` (+ `docs/guide/README.md` one line, `CHANGELOG.md`, `docs/quickstart.md:94`, if approved) | nothing | Sonnet medium / Sonnet high |
| **B** skill | `crates/tenantkit/agents/skills/tenantkit/SKILL.md`, `.../scripts/docs-path.sh` | the error texts (fixed in section 3, so B need not wait for D); `documentation.md` for its docs-path check | Sonnet medium / **Opus** |
| **C** command | `src/commands/install_skill.rs`, `src/commands/mod.rs`, `src/provider.rs`, `tests/install_skill.rs`, `crates/tenantkit/Cargo.toml` (`[[test]]` only) | the two embedded files must exist to compile | **Sonnet high** / **Opus** |
| **D** error texts | `src/error.rs` (+ `docs/configuration.md` rows if approved) | nothing | Sonnet medium / Sonnet high (Opus looks at the one `provision/mod.rs:279` text if D2 is approved) |
| **D2** call-site texts (optional) | the Tier 2 files | C merged (it owns `provider.rs`) | Sonnet medium / Sonnet high |
| **E** integration | the drift test in `src/error.rs`; acceptance commands; `docs-path.sh` run from the testbed | A, B, C, D | the orchestrator or one Sonnet medium |

**C and B.** C does not wait for B: the executor creates two placeholder files at the exact paths in its own worktree (any text) and the byte-for-byte test reads from disk, so it passes with any content. When the worktrees are merged, B's files win and C's placeholders are discarded (the orchestrator merges B first). C's executor must not edit B's files.

**Security-relevant parts.** Agreed with the orchestrator's view, with two additions. C (path confinement, no write-through, the refusal rules) needs Sonnet high and an Opus review. B needs an Opus review: a wrong sentence is a tenant-isolation bug in every adopter (and my table in section 4 is the review checklist: every sentence has a source or is dropped). Added: (a) D's text changes are security-adjacent (they stop offering unsafe shortcuts, they must not leak values); the Opus pass on B and C also reads the D diff, which is about 40 lines. (b) The `tenants:install-skill` command writes files in a user's repository from a package, so the Opus review explicitly tries a symlink, a file at a directory's place, a huge existing file, a read-only directory, and `APP_BASE_PATH` set to a relative path. A and the rest stay Sonnet high.

**Commit order** (the orchestrator commits after each PASS; plain conventional messages, no trailer):
1. `fix: name the fix in boot check and no-tenant error texts (M1-09)` (D, plus its `configuration.md` rows if approved)
2. `docs: add the tenantkit agent skill and the bundled docs index (M1-09)` (B and `documentation.md`)
3. `feat: add tenants:install-skill (M1-09)` (C; needs commit 2 for `include_str!`)
4. `docs: add AGENTS.md, CLAUDE.md and the README agent section (M1-09)` (A rest; after 3, because the READMEs name the command)
5. `test: pin the skill and the guide to the boot check variants (M1-09)` (E, the drift test; after 1 and 2)
6. D2, if approved (after 3).
Then the agent trial.

### 8. Orchestrator decisions needed

1. **Stricter symlink rule** (refuse every symlink in the install chain, not only those leaving the base path): recommended yes (section 2).
2. **Tier 2 call-site error texts** (11 files, message text only): recommended yes, as part D2 after C; without it, wrapper errors (`Config`, `Registry`, `Unsupported`) keep their current reasons, two of which say "M1" or "M2", which an operator cannot interpret.
3. **Docs outside the brief's file list**: `docs/configuration.md` (the five "Boot errors" text cells, mandatory if D changes any text, otherwise the table is wrong and the drift test would not catch the text), `docs/quickstart.md:94` and `CHANGELOG.md` and the root README "What works" (mention the fourth command). Recommended yes, one-line edits.
4. **Boot ordering of the command**: `tenants:install-skill` needs a booting app (section 0). Accept and document, or move it out of the provider (a separate binary is out of scope). Recommended: accept and document.
5. **Testbed gap**: `tb/build.rs` lacks the `tenant_migrations` rerun line (testbed is read-only here); fix it in the testbed in the next testbed commit.

## Orchestrator review of the refinement (2026-12-10)

Accepted, with these decisions and changes:
1. Stricter symlink rule: **yes**. Refuse every symlink in the install chain.
2. Tier 2 call-site texts: **yes**, as part D2 after C is merged. Opus reviews the `provision/mod.rs:279` text. It points to the guide and does not name `TENANCY_ALLOW_DESTRUCTIVE`.
3. Docs outside the file list: **yes**. Part D owns the "Boot errors" rows in `docs/configuration.md`. Part A owns `docs/quickstart.md:94`, `CHANGELOG.md` and the root README "What works" line.
4. Boot ordering: **accept and document**. The README and skill give a copy-by-hand command for apps that are not wired yet.
5. Testbed `build.rs` rerun line: the orchestrator fixes it in the next testbed commit, not in this step.

Review changes:
- `crates/tenantkit/docs/documentation.md` moves from part A to **part B**, so B can run its own `docs-path.sh` check without waiting on A.
- **Part B's executor is Sonnet high**, not medium: the skill is security-relevant.
- The skill must stand alone. Whether `tests/` ships in the crate is an open owner decision, so the Testing section inlines the patterns it needs. A `Source:` line may cite `tests/common/*`, but the skill must not tell the agent to open those files.
- Executors work in their own worktrees and **do not commit**. The orchestrator moves each reviewed diff to `main` and commits it.
