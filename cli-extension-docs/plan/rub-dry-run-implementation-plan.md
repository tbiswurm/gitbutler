# Implementation Plan: `but rub --dry-run`

Source spec: `cli-extension-ideas/plan/rub-dry-run-spec.md`

## Product Contract

Add preview mode to `but rub`.

The command should resolve source and target exactly as normal `rub` would, use
the existing `route_operation` logic, classify the operation, and print a plan
without mutating refs, worktree files, assignments, objects, or oplog entries.

History rewrite routes should pass `DryRun::Yes` to the lower-level APIs and
surface real `replaced_commits` mappings. Assignment-only routes should describe
the planned assignment and skip the mutating assignment APIs.

Default `but rub` behavior must remain unchanged when `--dry-run` is absent.

## Command Surface

Add a flag to the existing `Rub` command in `crates/but/src/args/mod.rs`:

```rust
Rub {
    source: String,
    target: String,
    #[clap(long = "dry-run")]
    dry_run: bool,
}
```

Pass the flag through `crates/but/src/lib.rs` to the rub command handler.

When `dry_run` is true, suppress mutation-style status-after output. A preview
is itself the command output.

## Primary Files

- `crates/but/src/args/mod.rs`
- `crates/but/src/lib.rs`
- `crates/but/src/command/legacy/rub/mod.rs`
- `crates/but/src/command/legacy/rub/amend.rs`
- `crates/but/src/command/legacy/rub/squash.rs`
- `crates/but/src/command/legacy/rub/assign.rs`
- optional new `crates/but/src/command/legacy/rub/plan.rs`
- optional new `crates/but/src/command/legacy/rub/json.rs`
- `crates/but/tests/but/command/rub.rs`

Lower-level dry-run APIs already exist under:

- `crates/but-api/src/commit/amend.rs`
- `crates/but-api/src/commit/uncommit.rs`
- `crates/but-api/src/commit/squash.rs`
- `crates/but-api/src/commit/move_commit.rs`
- `crates/but-api/src/commit/move_changes.rs`
- `crates/but-api/src/workspace_state.rs`

## Existing API Anchors

`crates/but/src/command/legacy/rub/mod.rs` already contains:

- `RubOperation`
- `route_operation`
- per-operation `execute` and `execute_inner` methods
- many call sites that currently pass `DryRun::No`

The main implementation should convert those call sites to accept an execution
mode, then use `DryRun::Yes` only for preview mode.

## Data Model

Introduce a preview/report model:

```rust
struct RubDryRunReport {
    schema_version: u8,
    dry_run: bool,
    operation: RubOperationName,
    operation_kind: RubOperationKind,
    source: RubEntity,
    target: RubEntity,
    rewrites_history: bool,
    replaced_commits: BTreeMap<String, String>,
    effect: String,
}

enum RubOperationKind {
    HistoryRewrite,
    Assignment,
}

struct RubEntity {
    cli_id: Option<String>,
    kind: String,
    commit_id: Option<String>,
    branch: Option<String>,
    stack_id: Option<String>,
    path: Option<String>,
    description: String,
}
```

JSON should be schema version 1 and use the spec fields:

- `schemaVersion`
- `dryRun`
- `operation`
- `operationKind`
- `source`
- `target`
- `rewritesHistory`
- `replacedCommits`

For assignment-only routes, consistently omit `replacedCommits`.

## Operation Classification

Add classification helpers on `RubOperation`:

- `operation_name()`
- `operation_kind()`
- `rewrites_history()`
- `source_entity()`
- `target_entity()`
- `effect_text()`

Use product names rather than internal enum names. Examples:

- `UncommittedToCommit` -> `amendCommit`
- `SquashCommits` -> `squash`
- `MoveCommitToBranch` -> `moveCommit`
- `CommitToUncommittedArea` -> `uncommit`
- `UncommittedToBranch` -> `assignHunks`
- `StackToStack` -> `reassignStack`

Keep the route classification tied to `route_operation`; do not build a second
route matrix for dry-run.

## History Rewrite Routes

Routes that should call lower-level APIs with `DryRun::Yes` include:

- amend selected uncommitted hunks into a commit
- amend stack-assigned hunks into a commit
- amend all uncommitted hunks into a commit
- uncommit commit(s) to uncommitted
- uncommit commit to stack
- squash commits
- move commit to branch
- branch-assigned hunks into commit
- committed file to branch
- committed file to commit
- committed file to uncommitted

Return and render the API result instead of discarding it. Use real projected
workspace data and `replaced_commits`; do not invent fake mappings.

Likely affected result types:

- `CommitCreateResult`
- `CommitMoveResult`
- `CommitSquashResult`
- `MoveChangesResult`
- `UncommitResult`

## Assignment-Only Routes

Assignment-only routes must not call:

- `but_api::diff::assign_hunk`
- helpers that reassign all hunks and persist assignment state
- transaction commit paths

Instead, build a plan from already resolved route payloads:

- selected hunk/file descriptions
- source branch/stack/unassigned area
- target branch/stack/unassigned area
- affected count and paths when known

Examples:

- `UnassignUncommitted`
- `UncommittedToBranch`
- `UncommittedToStack`
- `StackToUncommittedArea`
- `StackToStack`
- `StackToBranch`
- `UncommittedAreaToBranch`
- `UncommittedAreaToStack`
- `BranchToUncommittedArea`
- `BranchToStack`
- `BranchToBranch`

Note: helpers that build assignment plans may call `changes_in_worktree`, which
reconciles fallback assignments. A spike confirmed this reconciliation is benign
and identical to what `status` does on every run — oplog-free, git-snapshot-free,
confined to the SQLite `hunk_assignments` table, no auto-assignment to stacks,
content-stable between consecutive runs. So a dry-run may use it; what dry-run
must avoid is the *mutating* assignment writers (`assign_hunk` and friends, which
do create oplog entries). See the state-preservation assertions below for how to
test this precisely.

## Implementation Steps

1. Add `dry_run` to the `Rub` CLI args.
2. Thread dry-run mode through the top-level `rub` dispatch.
3. Ensure `status_after` output is skipped for dry-run.
4. Add `RubExecutionMode` or pass `DryRun` into operation execution methods.
5. Add classification helpers on `RubOperation`.
6. Add a shared dry-run renderer for human and JSON output.
7. Convert history rewrite operation methods to accept `DryRun` and return
   their API results to the print layer.
8. Add dry-run match arms for assignment-only operations that render plans
   without invoking assignment writers.
9. Preserve existing non-dry-run output and behavior.
10. Add state-preservation tests for refs, status, assignments, and worktree.
11. Add help and metrics polish on this branch.

## Multi-Source Semantics

The current top-level rub flow appears to execute some sources one-by-one even
though `route_operation` can represent grouped sources.

Before adding snapshots, decide one of:

1. Dry-run mirrors current execution exactly, producing one plan per executed
   source.
2. Both dry-run and normal rub are adjusted to use grouped routing for supported
   routes.

Do not make dry-run preview a grouped route if normal execution still performs
per-source mutations.

## Human Output

History rewrite example:

```text
Plan: squash commits

Source: c4  8f31a2b  Add login form
Target: c2  19ab003  Add auth API

Effect:
  Squash c4 into c2 and rewrite affected branch history.

Resulting commits:
  8f31a2b, 19ab003  ->  d4e8c10  (squashed)
  a77f0c1           ->  b2059ee  (rebased)
```

Assignment example:

```text
Plan: assign hunks

Source: h0  src/auth.ts
Target: feature/login

Effect:
  Assign the selected hunk to feature/login. No history will be rewritten.
```

## Test Matrix

Add tests to `crates/but/tests/but/command/rub.rs` or a new
`rub_dry_run.rs` registered from `crates/but/tests/but/command/mod.rs`.

Cover:

- amend dry-run with projected `replacedCommits`
- squash dry-run with projected `replacedCommits`
- move commit dry-run with projected `replacedCommits`
- uncommit dry-run with projected `replacedCommits`
- committed file move/uncommit dry-run
- assignment-only route dry-run
- invalid source/target route failure parity with normal `rub`
- multi-source route behavior
- text output
- JSON output
- `but rub --help` includes `--dry-run`

State-preservation assertions should verify:

- branch heads unchanged
- worktree unchanged
- **no oplog entry created** (this is the load-bearing assertion — the benign
  assignment reconciliation never touches the oplog, so a new oplog entry means a
  real mutation leaked through)
- assignment **content** unchanged — branch ref, path, and hunk header per hunk.
  Do not assert byte-level equality of the `hunk_assignments` table: a
  first-observation hunk is persisted with a fresh random row id by the same
  reconciliation `status` performs, so compare assignment content (ignoring row
  ids), or run a warm-up read first so the table is already reconciled.

For assignment-only routes, explicitly assert that the file/hunk remains in its
original assignment (same branch ref / stack) after dry-run.

## Validation Commands

```sh
cargo test -p but rub_dry_run
cargo test -p but rub
cargo test -p but help
cargo check -p but --all-targets
cargo fmt --check
```

Replace filters with actual test names once implemented.

## Risks And Open Questions

- Confirm `DryRun::Yes` in lower-level APIs does not write loose Git objects, not
  just refs and oplog entries.
- Assignment preview helpers may call `changes_in_worktree`; a spike confirmed its
  fallback reconciliation is benign (oplog-free, no stack auto-assignment, same as
  `status`). The real requirement is to skip the *mutating* assignment writers,
  not to avoid reconciliation. Test via "no oplog entry" + assignment-content
  equality (see the test matrix).
- Decide grouped-source semantics before stabilizing output snapshots.
- Avoid changing existing `rub` output when `--dry-run` is absent.
- Decide whether assignment-route JSON should omit `replacedCommits` or include
  an empty object. The spec prefers omission when no mapping exists.
