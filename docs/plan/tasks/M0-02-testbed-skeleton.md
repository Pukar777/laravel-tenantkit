# M0-02: Testbed skeleton with Docker and `make test-all`

Milestone: M0. Executor: Sonnet medium. Reviewer: Sonnet high. Security-critical: no.
Repo: **new**, `/home/pukar777/projects/tenantkit-testbed` (create it; `git init -b main`; **do not commit**).

## Goal
A separate Laravel Rust app project that runs the app's tests against real services in local Docker with one command, `make test-all`, and exits 0 only if everything passes. This is the release gate for the package. In M0 it only needs to run the generated app's own tests on two matrix cells.

## Context
- Read `/home/pukar777/projects/laravel-tenancy/docs/plan/testbed-plan.md` (the full design) first, and `docs/plan/development-plan.md` §4.
- Tools: rustc 1.100.1, Laravel CLI 0.5.2, cargo-nextest, Docker 29 with Compose v5, Node 22. Run `source ~/.cargo/env; source ~/.config/laravel-cli/env.sh` in every shell.
- Laravel Rust docs: `https://laravel.com/rust/docs/0.x/<page>.md` (installation, database, testing, configuration, filesystem, redis, queues, deployment). Framework source: `~/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/laravel-rust-*-0.2.0/`. **Do not invent APIs, env vars or CLI flags. Confirm each one in the docs or source.**
- `laravel new <name> --rust` works non-interactively with `< /dev/null` and prints a JSON line. Defaults: PostgreSQL, Inertia/React, and `laravel-rust` features `database-postgres`, `redis`, `sqs`.
- Machine: 16 cores, about 11 GB RAM. Run matrix cells **one at a time**.

## Deliverables
1. Layout:
   ```text
   tenantkit-testbed/
   ├── app/            # created by: cd tenantkit-testbed && laravel new app --rust
   ├── e2e/README.md   # placeholder: black-box suites arrive in M1
   ├── docker/
   │   ├── compose.yml
   │   ├── app.Dockerfile
   │   └── testbed.env  # local-only test credentials (documented as such)
   ├── reports/        # gitignored, written by make
   ├── Makefile
   ├── README.md
   └── .gitignore
   ```
2. `app/Cargo.toml`: `laravel-rust` features `database-postgres`, `database-mysql`, `database-sqlite`, `redis`, `s3`. Drop `sqs` unless something needs it. **Verify the feature names.** The app must still build. Do not add the tenantkit dependency yet.
3. `docker/compose.yml` (Compose v5, project name `tenantkit-testbed`):
   - **Every port bound to `127.0.0.1` on non-default ports**: postgres `55432`, pgbouncer `56432`, mysql `53306`, mariadb `53307`, redis `56379`, minio API `59000` and console `59001`, mailpit SMTP `51025` and UI `58025`.
   - Services and profiles:
     - `postgres:17` and `pgbouncer` (transaction pool mode; pick a maintained image and say which) in profile `pg`
     - `mysql:8.4` in `mysql`
     - `mariadb:11` in `mariadb`
     - `redis:7`, `minio/minio` (create a bucket `testbed` on start) and `axllent/mailpit` with no profile (always on)
     - `app` and `worker` (built from `app.Dockerfile`) in profile `app`
   - Database data on `tmpfs`. A healthcheck on every service.
4. `docker/app.Dockerfile`: a multi-stage build using cargo-chef for dependency caching. Release binary on a slim runtime image, running as a non-root user. Frontend assets built in a Node stage if the app needs them at runtime (check the deployment docs). It must build successfully.
5. App test configuration: an `app/.env.testing`, or env vars set by the Makefile. Confirm the testing docs mechanism for `refresh_database` and `DATABASE_URL`. Point it at the Docker services for each cell:
   - `db-pg`: Postgres on `127.0.0.1:55432`
   - `db-sqlite`: a SQLite file under `app/storage/` (no DB service)
   - Redis, MinIO and Mailpit always.
6. `Makefile`:
   - `up MATRIX=<cell>` starts the right profile and **waits until healthy** (`docker compose up -d --wait`)
   - `down`, `clean` (`down -v --remove-orphans` plus `reports/`)
   - `test MATRIX=<cell>`: up, then `cargo nextest run` in `app/` with the cell's env, JUnit to `reports/<cell>/junit.xml`, then down. Exits non-zero on failure.
   - `test-all`: runs cells `db-pg` and `db-sqlite` in sequence, keeps going after a failure, writes `reports/summary.md` (a cell × result table with test counts), always runs `down`, and exits 0 only if **all** cells pass.
   - `build-app`: builds the app image
   - `report`: prints `reports/summary.md`
   - `nextest` config: `retries = 0` (flaky equals failing).
7. `README.md`: purpose, prerequisites, every make target, the port table, and a note that credentials are local-only test values.

## Out of scope
The tenantkit dependency, TaskBoard domain code, E2E, Playwright or goose suites, toxiproxy, CI workflows, git commits, and any change in `/home/pukar777/projects/laravel-tenancy`.

## Acceptance criteria (run these yourself and paste the results)
- `make test-all` exits 0 from a clean state, and `reports/summary.md` shows both cells passing with a test count above 0. (If the generated app ships no tests, add one minimal `#[laravel::test]` that hits `/up` and one that touches the database, following the testing docs.)
- Make one test fail on purpose, show that `make test-all` exits non-zero, then revert the change.
- `make build-app` succeeds.
- After `make clean`, `docker ps -a --filter name=tenantkit-testbed` shows nothing.
- `docker compose -f docker/compose.yml --profile pg --profile mysql --profile mariadb --profile app config` validates.

## Report
The tree you created, the image choices (pgbouncer especially), the exact commands with results, wall-clock time of `make test-all` and `make build-app`, any deviation from this brief, and framework surprises such as test DB naming and env handling.
