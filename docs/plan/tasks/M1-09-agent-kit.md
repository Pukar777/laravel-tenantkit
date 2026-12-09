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
