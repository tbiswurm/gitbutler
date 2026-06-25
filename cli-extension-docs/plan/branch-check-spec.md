# Spec: `but branch check <branch> --goal push|pr|handoff`

## Summary

A read-only preflight report for a branch, evaluated against the thing the user
is trying to do next. It composes state GitButler already computes — branch
resolution, local commits, conflict state, dirty assignments, and merge
cleanliness — into one answer at the moment where ambiguity is most expensive:
before publishing, opening a review, or handing work to another human or agent.

This should feel like a cockpit check, not an oracle. When GitButler cannot know
something without fetching, calling a forge, or running CI, the command says
`unknown` plainly.

## Problem

Today a power user or agent has to assemble readiness from several commands:
`but status -fv --upstream`, `but branch show <branch> --check -f`, `but pull
--check`, and `but push <branch> --dry-run`. That leaves the caller to decide
which warnings block the next step, whether dirty work belongs to the branch,
and whether "last-known upstream" is good enough.

That is product work masquerading as prompt work. GitButler should own the
judgment it can make locally, and label the rest honestly.

## Goals

- Answer "is this branch ready for this goal?" in one command.
- Make `unknown` a first-class outcome instead of pretending stale local state is
  truth.
- Give humans a concise next action and agents a stable JSON contract.
- Reuse existing status, ID, and merge-check machinery rather than inventing a
  second readiness model.

## Non-goals

- No forge calls, CI inspection, hook execution, or PR simulation.
- No network freshness check unless a future flag explicitly opts into it.
- No mutation, no automatic clean-up, and no policy gate. This is a report-only
  command; callers read the verdict from output, not from the process status.

## Product Contract

The command answers three related but distinct jobs:

- `push` — "Can I publish the committed branch history?"
- `pr` — "Would the reviewer see the complete branch work?"
- `handoff` — "Would someone else understand what is still loose in my
  workspace?"

Checks resolve to `ok`, `warning`, `blocked`, or `unknown`. Only load-bearing
checks affect the verdict. Advisory checks still appear in text and JSON so the
user can see what was deliberately not used to make the call.

Recommended verdict ordering for load-bearing checks:

```text
blocked > unknown > warning > ok
```

## Goal Matrix

| Check | `push` | `pr` | `handoff` |
| --- | --- | --- | --- |
| Branch resolves | block | block | block |
| Branch has local commits | block | block | block |
| Conflicted commits | block | block | block |
| Merge with last-known base target | block/unknown | block/unknown | block/unknown |
| Assigned dirty changes on the branch | warn | block | block |
| Unassigned dirty changes | ignore | ignore | warn |
| Remote freshness | advisory unknown | advisory unknown | advisory unknown |

Two deliberate opinions sit behind this matrix:

- A push can be valid even with assigned dirty changes, but the user deserves a
  warning because those changes will not publish.
- A PR or handoff should not look "ready" while branch-assigned work is still
  only in the working tree.

## Behavior

```text
$ but branch check feature/login --goal pr

Branch: feature/login
Goal:   pr
Verdict: blocked

Checks:
  ok       branch resolves to feature/login
  ok       3 local commits
  blocked  1 conflicted commit (c2)
  blocked  2 assigned uncommitted files
  ok       merges cleanly with last-known main
  unknown  remote freshness was not checked

Next:
  but resolve c2
  but commit feature/login -m "<message>" --changes <ids>
```

Text output should favor a small number of specific next commands over a long
diagnostic dump. The report can include details, but the default experience
should answer "what do I do next?" without making the user re-run status.

JSON output (`-j`) is versioned and intentionally dull:

```json
{
  "schemaVersion": 1,
  "branch": "feature/login",
  "goal": "pr",
  "verdict": "blocked",
  "checks": [
    {
      "name": "conflictedCommits",
      "status": "blocked",
      "loadBearing": true,
      "count": 1,
      "ids": ["c2"]
    },
    {
      "name": "remoteFreshness",
      "status": "unknown",
      "loadBearing": false,
      "reason": "not_checked"
    }
  ],
  "nextCommands": [
    "but resolve c2",
    "but commit feature/login -m \"<message>\" --changes <ids>"
  ]
}
```

Exit codes follow the CLI's existing report-command convention: `0` when the
report is produced successfully, regardless of verdict, and `1` on command error
such as an unreadable repository. The verdict is read from stdout or the
`verdict` field in JSON. Do not introduce `2`/`3` exit codes; nothing else in
`but` uses them, and `2` collides with clap's usage-error code.

## Surface

Add a `Check` variant under the existing `branch` subcommand
(`crates/but/src/args/branch.rs`), parallel to today's
`branch show --check`. Prefer shared helpers extracted from the current branch
show/status paths over a new readiness engine.

`--goal` is required; there is no safe default across push, pr, and handoff, and
a default would silently scope the verdict to the wrong job. An omitted or
invalid goal is a clap usage error.

The command should accept branch names and branch CLI IDs using the same
resolution rules as other branch commands. It should not prompt interactively;
ambiguous inputs are reported as errors with candidates where available.

## Workspace-State Note

`branch check` is a report command. Resolving the branch and reading dirty
assignments goes through the same hunk-assignment reconciliation `but status`
performs on every run. A spike confirmed this is oplog-free, git-snapshot-free,
confined to the local SQLite `hunk_assignments` table, never auto-assigns hunks to
a stack, and is content-stable/idempotent between consecutive runs (only a
cosmetic first-observation row id changes). No read-only `IdMap` variant is
required; use the normal construction and worktree-change paths. The verdict is
read from output, and nothing in git history or refs changes.

## Risks And Design Notes

- "Remote freshness" is easy to overstate. Unless this command fetches, it only
  knows local tracking state.
- The merge check must name the base it actually used. "main" and "upstream"
  are not interchangeable to users.
- Dirty assignment checks need to distinguish branch-assigned work from
  unrelated unassigned work; collapsing those would make `handoff` noisy and
  `pr` too strict.
- The JSON contract should use stable machine names even if text labels improve
  over time.

## Why This Should Ship First

This is the most outcome-oriented of the three proposed CLI extensions. It lands
at the publish/review/handoff boundary, where users and agents already pause and
ask for confidence. It is also read-only and testable with fixture repos, which
makes it a good first PR without making it feel like a toy.

## Acceptance

- Each goal applies the matrix above and produces the expected verdict on
  fixture repos.
- Unverified facts report `unknown`; they never silently become `ok`.
- Text and JSON agree on branch, goal, verdict, check status, and next commands.
- Ambiguous branch inputs fail clearly and do not prompt.
- Targeted tests cover `ok`, `warning`, `blocked`, and `unknown` verdicts.
