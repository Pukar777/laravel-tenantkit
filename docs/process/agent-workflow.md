# Agent Workflow

Adopted 2026-12-08. This applies to all implementation work on `tenantkit` and `tenantkit-testbed`. It extends [PROJECT.md §13](../../PROJECT.md#13-agentic-development-instructions).

## Roles

| Role | Who | Responsibilities |
|---|---|---|
| **Orchestrator** | The main chat session | Decisions, ADRs, milestone breakdown, writing task briefs, integrating results, updating TASKS.md, reporting to the owner |
| **Planner** | Sonnet subagent, high effort | Only for multi-file features. Turns a brief into ordered steps and a tests-first spec. |
| **Executor** | Sonnet subagent, medium effort (**high for security-critical code**) | Implements one step: writes tests first, then code, then runs `make check` and the tests |
| **Reviewer** | Sonnet subagent, high effort (**Opus for security-critical code**) | Re-runs checks itself, reviews the diff against the brief and the SEC scenarios, and returns **PASS** or a numbered fix list |

Security-critical code means tenant context, resolvers and authorizers, RLS, storage path confinement, the connection registry, and session or queue tenant binding.

## Flow

```text
Orchestrator ── brief (docs/plan/tasks/<id>.md) ──▶ [Planner] ──▶ Executor ──▶ Reviewer
     ▲                                                               │  fix list (max 2 rounds)
     └──────────── PASS, or escalation after 2 failed rounds ◀───────┘
```

## Rules

1. **The brief is the hand-off.** Subagents remember nothing from the chat. Each brief states the goal, the files in scope, the framework APIs to use, the acceptance criteria, the tests to write, and anything out of scope.
2. **Do not invent APIs.** Laravel Rust is too new for any model's training data. Executors read the real source in `~/.cargo/registry/src/*/laravel-rust-*-0.2.0/` and the docs at `https://laravel.com/rust/docs/0.x/<page>.md`, and cite what they used.
3. **Objective gates.** A task is done only when the compiler, `make check` and the tests pass and the reviewer returns PASS. The reviewer must run these checks, not just read the diff.
4. **Max 2 fix rounds.** After that, the task goes back to the orchestrator for a decision.
5. **Parallel executors** working in the same repo use separate git worktrees.
6. **Trivial edits** (a one-line doc fix, a TASKS.md tick) may be done by the orchestrator directly, and the orchestrator says so.
7. **Reports** state what was built, the files changed, any dependencies added, the exact commands run and their results, and known limits. Never claim a test passed without running it.
8. **Commit after review.** When a step gets PASS, the orchestrator commits it (package and testbed repos as needed) as one plain conventional commit, e.g. `feat: add TenantId and core types (M1-01)`. The next reviewer then diffs against that commit. No attribution trailers. Nothing is pushed or published without the owner's go-ahead.
