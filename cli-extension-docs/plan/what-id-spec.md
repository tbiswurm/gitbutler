# Spec: `but what <id>`

## Summary

Explain a GitButler CLI ID: what it resolves to, where it lives, and which
commands are safe to try next. This turns the stateful short-ID model from
"magic you must memorize" into "a model the CLI can teach."

The command should be small, literal, and boring. Its job is explanation, not
documentation.

## Problem

CLI IDs are one of the best parts of `but` and one of the easiest to
misunderstand. The same short-looking token may point to a branch, stack, commit,
committed file, uncommitted file, hunk, path prefix, or the unassigned area
(`zz`). It may also stop resolving after a mutation rebuilds the ID map.

The first wall for newcomers and agents is not "how do I use every GitButler
command?" It is much simpler: "what is `c3`, and what can I safely do with it?"

## Goals

Answer exactly three questions:

1. What did this resolve to?
2. Where does it live?
3. What are a few valid next commands?

## Non-goals

- No long-form tutorial text per ID type.
- No new resolver; use `IdMap`/`CliId` and preserve the existing ID model.
- No interactive disambiguation prompt. This command explains ambiguity instead
  of trying to resolve it for the user.
- No exhaustive command catalog. Suggestions should be useful, not complete.

## Behavior

Resolve the input through the current ID map and report the typed entity with
enough context to make it recognizable. Suggested commands should come from the
same operations that the CLI actually supports, especially the `rub` route
matrix.

Hunk:

```text
$ but what h0

h0 is an uncommitted hunk in src/auth.ts, assigned to feature/login.

Useful commands:
  but diff h0
  but commit feature/login -m "<message>" --changes h0
  but amend c3 --changes h0
  but rub h0 zz
```

Commit:

```text
$ but what c3

c3 is commit 4c1a2b7 on feature/login. Not conflicted.

Useful commands:
  but show c3
  but reword c3
  but move c3 <target-commit>
  but rub c3 zz
```

Unassigned area:

```text
$ but what zz

zz is the unassigned work area.

Useful commands:
  but diff zz
  but rub zz <branch>
  but commit <branch> -m "<message>"
```

JSON (`-j`):

```json
{
  "schemaVersion": 1,
  "status": "resolved",
  "input": "c3",
  "kind": "commit",
  "cliId": "c3",
  "commitId": "4c1a2b7...",
  "branch": "feature/login",
  "conflicted": false,
  "suggestedCommands": ["but show c3", "but reword c3", "but rub c3 zz"]
}
```

## Failure Modes

These are product surfaces, not afterthoughts:

- **Ambiguous** — list matching candidates with kind and enough context to tell
  them apart. Do not pick one.
- **Unresolvable** — say the token does not resolve in the current workspace ID
  map and suggest `but status`. Do not claim it is "stale" unless the CLI can
  prove that.

Ambiguous JSON:

```json
{
  "schemaVersion": 1,
  "status": "ambiguous",
  "input": "foo",
  "candidates": [
    { "kind": "branch", "cliId": "b0", "branch": "foo", "stackId": "1" },
    { "kind": "branch", "cliId": "b1", "branch": "foo", "stackId": "2" }
  ]
}
```

Exit codes follow the CLI's existing report-command convention: `0` when the
command produces a result, and `1` on command or repository error. `resolved`,
`ambiguous`, and `unresolvable` are all successful reports; callers branch on
stdout or the JSON `status` field, not the process status. Do not introduce
`2`/`3` exit codes; nothing else in `but` uses them, and `2` collides with
clap's usage-error code.

## Surface

Add a new top-level `what` command module. Internally, prefer a small
`CliId` explanation helper that returns structured data; keep rendering separate
so JSON and text cannot drift.

The command should call the parser in a way that preserves all candidates for
ambiguous inputs. Existing argument helpers often collapse resolution for a
specific purpose; `what` should not use a purpose-specific resolver that hides
the ambiguity it is supposed to explain.

## Workspace-State Note

`what` is a report command. Building `IdMap` (via `IdMap::new_from_context`)
reconciles hunk assignments the same way `but status` does on every run. A spike
confirmed this reconciliation is oplog-free, git-snapshot-free, confined to the
local SQLite `hunk_assignments` table, never auto-assigns hunks to a stack (new
hunks stay `stack_id: None`), and is content-stable/idempotent between
consecutive runs. The only non-no-op is a cosmetic first-observation row id (and
emptying the table on a clean worktree) — identical to existing `status`
behavior. Use the normal `IdMap::new_from_context` path; no read-only variant is
required. Resolve via `parse_using_context` / `parse_using_repo`, which never
write and return all candidates as `Vec<CliId>` for ambiguous inputs.

## Risks And Design Notes

- The useful-command list must stay conservative. A wrong suggestion is worse
  than an omitted suggestion.
- CLI IDs are scoped to the current workspace state. Say that plainly when an ID
  cannot be found.
- `PathPrefix` and `CommittedFile` are easy to under-specify. They need their
  path, owning commit/assignment context, and a command that proves the ID is
  actionable.
- Keep suggestions to roughly three to five commands. This is a compass, not a
  manual page.

## Why This Should Ship

`what` pays down a real usability tax in the CLI. It makes every other command
less intimidating because users can interrogate the IDs they see in status
instead of guessing. It is lower priority than `branch check` because it is
introspective rather than outcome-oriented, but it will make the rest of the CLI
feel much more learnable.

## Acceptance

- Every `CliId` variant produces a correct entity description and at least one
  valid, type-appropriate command when one exists.
- Ambiguous inputs return candidate lists in text and JSON without prompting.
- Unresolvable inputs use the dedicated failure path and suggest `but status`.
- Text and JSON agree on status, kind, CLI ID, stable identifiers, and suggested
  commands.
- Tests cover each `CliId` variant plus ambiguous and unresolvable inputs.
