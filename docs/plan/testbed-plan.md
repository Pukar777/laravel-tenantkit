# Testbed Plan: `tenantkit-testbed`

Date: 2026-12-08. Status: Draft.

A **separate project**: a realistic Laravel Rust SaaS app that uses `tenantkit` the way a real customer would. Its whole job is one command:

```bash
make test-all
```

That command starts everything in local Docker, runs every test layer against every supported strategy and database engine, writes a report, tears everything down, and exits `0` only if **everything passed**. It is the release gate for the package ([development plan §1](development-plan.md#1-guiding-rules)).

Later, the same `make` targets run unchanged on a remote CI server.

---

## 1. Why a separate project

- **Consumer view:** it catches integration bugs the package's own tests can't see, such as provider wiring, middleware order, real queue workers, real proxies and cookies.
- **Version modes:** it tests the package as a local path dependency during development, as a git revision before release, and from crates.io after release.
  - `PKG_SOURCE=path` uses `../laravel-tenancy/crates/tenantkit`
  - `PKG_SOURCE=git` uses a specific commit
  - `PKG_SOURCE=crates` uses a published version
- **Living example:** it doubles as the reference app for the docs.

---

## 2. The app: "TaskBoard" (a small but real SaaS)

| Feature | Exercises |
|---|---|
| Organizations (the tenants), sign-up creates a tenant | provisioning, lifecycle events, migrations |
| Users, login, sessions | session isolation (SEC-related), auth with authorizer |
| Projects and tasks (CRUD) | DB isolation: SEC-01/02/03 |
| File attachments | storage confinement: SEC-08 |
| Dashboard counts (cached) | cache isolation: SEC-07 |
| "Send digest" queued job and notification | queue context: SEC-06 |
| API with token and `X-Tenant` header | header resolver plus authorizer: SEC-09 |
| Admin console (central) | explicit cross-tenant ops: SEC-12 |
| Suspend an org | SEC-10 |
| Custom domain per org | domain resolver, `trust_hosts` |

**Test-only instrumentation** (compiled only with a `testbed-debug` feature, never in production builds):
- A response header `X-Debug-Tenant: <id>` and an endpoint `GET /_debug/context`.
- These let the black-box tests assert which tenant actually served a request.

**Seed data:** fixed tenants `acme`, `globex`, `umbrella`, `initech`, `hooli`, plus N generated tenants for load tests. Every record's content embeds its tenant id, so a leak is detectable from the data alone.

---

## 3. Docker environment

`docker/compose.yml` uses profiles so the 11 GB machine runs one engine at a time.

| Service | Image | Purpose | Profile |
|---|---|---|---|
| `postgres` | `postgres:17` | DB-per-tenant, schema, RLS | `pg` |
| `pgbouncer` | `edoburu/pgbouncer` (transaction mode) | Proves RLS settings don't leak through a pooler | `pg` |
| `mysql` | `mysql:8.4` | DB-per-tenant, tier-B shared | `mysql` |
| `mariadb` | `mariadb:11` | DB-per-tenant | `mariadb` |
| `redis` | `redis:7` (or `valkey/valkey:8`) | cache, queue, sessions, locks | always |
| `minio` | `minio/minio` | S3 disk isolation | always |
| `mailpit` | `axllent/mailpit` | outgoing mail assertions | always |
| `toxiproxy` | `ghcr.io/shopify/toxiproxy` | network faults to DB and Redis (failure tests) | `chaos` |
| `app` | built from `docker/app.Dockerfile` (cargo-chef layer cache) | HTTP server | always |
| `worker` | same image, `laravel queue:work` | real queue processing | always |
| `runner` | Rust and Playwright test image | runs the E2E suites inside the network | always |

- SQLite runs with no service, as a file in a volume.
- DB data lives on `tmpfs` for speed and a clean state on every run.
- No DNS setup is needed. The Rust runner sends `Host:` headers directly. Playwright uses `*.localhost`, which browsers resolve to 127.0.0.1.

---

## 4. Test matrix

Each cell is one full run of all suites. `make test-all` runs every cell.

| Cell id | Strategy | Engine | Isolation tier |
|---|---|---|---|
| `db-pg` | database per tenant | PostgreSQL | DB-enforced |
| `db-mysql` | database per tenant | MySQL | DB-enforced |
| `db-mariadb` | database per tenant | MariaDB | DB-enforced |
| `db-sqlite` | database per tenant | SQLite | DB-enforced |
| `schema-pg` | schema per tenant | PostgreSQL | DB-enforced |
| `rls-pg` | shared + RLS | PostgreSQL (direct **and** via PgBouncer) | DB-enforced |
| `shared-mysql` | shared, tier B | MySQL | App-enforced |
| `shared-sqlite` | shared, tier B | SQLite | App-enforced |
| `mixed-pg` | per-tenant override (some DB, some RLS) | PostgreSQL | mixed |

Cells are added as the matching milestone lands (M1: `db-pg`, `db-sqlite`; M2: + mysql and mariadb; M3: + rls and shared; M5: + schema and mixed).

---

## 5. Test suites

| Suite | Location | Tool | What it proves |
|---|---|---|---|
| Feature (in-process) | `app/tests/` | `#[laravel::test]` + nextest | Handlers, middleware and the provider wired correctly |
| E2E HTTP (black-box) | `e2e/tests/` | Rust: `reqwest` + `tokio` + nextest | Real server, real worker, real DBs: the SEC scenarios |
| Browser | `e2e/browser/` | Playwright | Login, cookies, sessions across tenant subdomains, Inertia pages |
| Concurrency | `e2e/load/` | `goose` (Rust) | Thousands of interleaved requests, every response's tenant checked, **zero mismatches allowed** |
| Chaos | `e2e/chaos/` | toxiproxy + runner | DB drops mid-request or mid-provision: no leaked context, retries converge |
| Soak (nightly, later) | `e2e/load/` | goose, 1h | Memory, file descriptors and pool counts stay flat |

### Security conformance mapping
Every SEC scenario has a test named `sec_xx_*`, and the report prints this table:

| SEC | Test file | Notes |
|---|---|---|
| 01 read | `e2e/tests/sec_01_read.rs` | ORM, query builder, **raw SQL** (tier A must block raw SQL) |
| 02 update | `sec_02_update.rs` | including bulk `update!` |
| 03 delete | `sec_03_delete.rs` | including bulk `delete` |
| 04 concurrency | `e2e/load/sec_04_concurrency.rs` | goose, 50 tenants × 1,000 requests |
| 05 failed requests | `sec_05_failure_cleanup.rs` | panic, early return, timeout, client disconnect |
| 06 queue | `sec_06_queue.rs` | interleaved jobs, suspended or deleted tenant mid-queue |
| 07 cache | `sec_07_cache.rs` | same keys across tenants, flush behaviour |
| 08 storage | `sec_08_storage.rs` + proptest | `..`, absolute, encoded and symlink paths |
| 09 headers | `sec_09_untrusted_header.rs` | `X-Tenant` without and with the wrong membership |
| 10 suspended | `sec_10_suspended.rs` | HTTP, jobs, commands |
| 11 connection reuse | `sec_11_connection_reuse.rs` | LRU eviction, tenant DB renamed or recreated |
| 12 cross-tenant ops | `sec_12_admin_ops.rs` | requires a capability, audit log written |

**Flaky equals failing.** No automatic retries. A flaky test is treated as a bug: either a race in the package or nondeterminism in the test.

---

## 6. Commands

```text
make up                 # start infra for MATRIX (default: db-pg)
make test MATRIX=rls-pg # run all suites for one cell
make test-all           # every cell in sequence → report → down; exit 0 only if all green
make test-sec           # only sec_* tests, all cells (fast security gate)
make report             # open reports/summary.html
make down / make clean  # stop / remove volumes and images
```

Outputs land in `reports/`: JUnit XML (nextest), the Playwright HTML report, goose metrics, and `summary.md` with the cell × suite and SEC tables.

---

## 7. Moving to a remote server later

- The `make` targets and compose files stay the same.
- **Phase 1:** GitHub Actions runs a matrix job per cell on every PR to either repo, plus a nightly `test-all`.
- **Phase 2:** a self-hosted runner (a VPS) for the soak and chaos tests and larger load.
- **Phase 3 (Track C):** the same harness grows into the platform's own acceptance suite.

---

## 8. Build order

1. M0: Laravel app skeleton, compose with `pg`, `make test-all` running zero tests and green.
2. M0: Spikes live in `app/src/spikes/` behind a feature flag and are deleted after they are answered.
3. M1: the TaskBoard domain, cells `db-pg` and `db-sqlite`, SEC-04/05/11.
4. Each later milestone adds its cells and SEC tests ([development plan §3](development-plan.md#3-milestones-track-a--t-together)).
