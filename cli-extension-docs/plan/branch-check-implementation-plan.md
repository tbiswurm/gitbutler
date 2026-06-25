# Implementation Plan: `but branch check <branch> --goal push|pr|handoff`

Source spec: `cli-extension-ideas/plan/branch-check-spec.md`

## Product Contract

Add a read-only readiness report that answers whether a branch is ready for one
of three goals:

- `push`: can the committed branch history be published?
- `pr`: would a reviewer see the complete branch work?
- `handoff`: would another human or agent understand what is still loose?

The command reports checks as `ok`, `warning`, `blocked`, or `unknown`.
Verdict ordering for load-bearing checks is:

```text
blocked > unknown > warning > ok
```

A produced report exits `0` regardless of verdict. Command or repository errors
exit `1`. Invalid CLI usage, such as omitting `--goal`, remains a clap usage
error.

No fetches, forge calls, CI checks, hooks, prompts, or mutations should occur.

## Command Surface

Add a `Check` variant under the existing branch subcommand in
`crates/but/src/args/branch.rs`:

```rust
Check {
    branch: CliIdArg,
    #[clap(long, value_enum)]
    goal: BranchCheckGoal,
}
```

Add:

- `BranchCheckGoal::{Push, Pr, Handoff}`
- dispatch from `crates/but/src/lib.rs`
- metrics entry for `branch check`
- this branch's own grouped help and skill docs

`--goal` is required. There is no safe default.

## Primary Files

- `crates/but/src/args/branch.rs`
- `crates/but/src/lib.rs`
- `crates/but/src/command/legacy/branch/mod.rs`
- new `crates/but/src/command/legacy/branch/check.rs`
- possible new `crates/but/src/command/legacy/branch/inspect.rs`
- `crates/but/src/command/legacy/branch/show.rs`
- `crates/but/src/command/legacy/workspace_target.rs`
- `crates/but/tests/but/command/branch/check.rs`
- `crates/but/tests/but/command/branch/mod.rs`

Shared registration files (this branch adds its own additive lines; reconcile at
merge time):

- `crates/but/src/args/metrics.rs`
- `crates/but/src/utils/metrics.rs`
- `crates/but/src/command/help.rs`
- `crates/but/skill/*`

## Data Model

Define serializable report types in the command module:

```rust
struct BranchCheckReport {
    schema_version: u8,
    branch: String,
    goal: BranchCheckGoal,
    verdict: Verdict,
    checks: Vec<BranchCheck>,
    next_commands: Vec<String>,
}

struct BranchCheck {
    name: CheckName,
    status: CheckStatus,
    load_bearing: bool,
    count: Option<usize>,
    ids: Vec<String>,
    reason: Option<String>,
    details: Option<serde_json::Value>,
}

enum CheckStatus {
    Ok,
    Warning,
    Blocked,
    Unknown,
}

enum Verdict {
    Ok,
    Warning,
    Blocked,
    Unknown,
}
```

Use stable JSON field names. Top-level:

- `schemaVersion`
- `branch`
- `goal`
- `verdict`
- `checks`
- `nextCommands`

Per-check object (inside `checks`):

- `name`
- `status`
- `loadBearing`
- `count`
- `ids`
- `reason`

Keep text and JSON rendering derived from the same report.

## Workspace-State Note

A spike confirmed that building `IdMap` and reading worktree assignments only
performs the same benign reconciliation `but status` runs on every invocation:
oplog-free, git-snapshot-free, confined to the SQLite `hunk_assignments` table, no
auto-assignment to stacks, content-stable between consecutive runs. No read-only
variant or prerequisite is needed; use the normal `IdMap::new_from_context` and
`changes_in_worktree_with_perm` paths.

## Data Collection

### Branch Resolution

Use the same resolution rules as existing branch commands:

1. Acquire the required worktree guard at the command boundary.
2. Build `IdMap` from context (`IdMap::new_from_context`).
3. Resolve `CliIdArg` to a branch using the existing branch argument helpers.
4. Report ambiguous branch inputs clearly without prompting.

Open question: if the branch does not resolve, the spec matrix says "branch
resolves" is a blocking check, but existing branch commands often treat this as
bad input. Prefer a produced `blocked` report if enough information exists to
name the input; otherwise return the existing command error.

### Local Commits

Reuse or extract logic from `crates/but/src/command/legacy/branch/show.rs`:

- `get_commits_ahead`
- commit summaries
- file summary helper if needed for details

The check is load-bearing for all goals:

- `ok` if the branch has local commits
- `blocked` if it has none

Open question: for stacked branches, decide whether "local commits" means only
the selected branch segment or all commits from selected branch head to target.
The existing `branch show` behavior walks from branch head to merge base, which
may include lower-stack commits.

### Conflicted Commits

Detect conflicted commits using existing status or commit metadata paths. Prefer
extracting a narrow read-only helper from current status/push logic if one
already computes conflicted commit IDs.

The check is load-bearing for all goals:

- `ok` if no conflicted commits
- `blocked` if any conflicted commits exist

Suggested next command:

```text
but resolve <commit-cli-id>
```

### Merge With Last-Known Base Target

Reuse the non-persisting merge simulation from `branch show --check`:

- `workspace_target::merge_base_with_target_with_perm`
- `ctx.clone_repo_for_merging_non_persisting()`
- merge tree comparison from `check_merge_conflicts`

Name the base target actually used. Do not call it "main" unless that is the
resolved target.

If merge information is available:

- `ok` when clean
- `blocked` when conflicts are found

If the base or merge check cannot be computed locally:

- `unknown`

The spec says this check is load-bearing as `block/unknown` for all goals.

### Assigned Dirty Changes

Gather worktree assignments with existing diff/assignment APIs. Likely sources:

- `but_api::diff::changes_in_worktree_with_perm` (its fallback reconciliation is
  benign; see the Workspace-State Note)
- status assignment helpers under `crates/but/src/command/legacy/status/`
- `HunkAssignment.stack_id`

Distinguish branch-assigned dirty changes from unrelated stack assignments and
from unassigned dirty changes.

Goal matrix:

- `push`: `warning`
- `pr`: `blocked`
- `handoff`: `blocked`

Suggested next command:

```text
but commit <branch> -m "<message>" --changes <ids>
```

### Unassigned Dirty Changes

Only unassigned dirty changes affect `handoff`.

Goal matrix:

- `push`: ignored/advisory `ok`
- `pr`: ignored/advisory `ok`
- `handoff`: `warning`

Suggested next command:

```text
but rub zz <branch>
```

or:

```text
but commit <branch> -m "<message>"
```

depending on available IDs.

### Remote Freshness

Do not fetch. Do not inspect forge or CI state. Always report remote freshness
as advisory `unknown` with reason `not_checked`.

Open question: the product contract says verdict ordering includes `unknown`,
but the remote freshness row is advisory. Advisory unknowns should appear in the
report without making every verdict `unknown`.

## Implementation Steps

1. Add `BranchCheckGoal` and `Check` args in `crates/but/src/args/branch.rs`.
2. Wire dispatch through `crates/but/src/lib.rs`.
3. Add `crates/but/src/command/legacy/branch/check.rs` and expose it from
   `branch/mod.rs`.
4. Extract read-only commit-ahead and merge-check helpers from
   `branch/show.rs` into a shared helper module.
5. Implement branch resolution with existing `CliIdArg` and `IdMap` behavior.
6. Implement independent check functions in deterministic order.
7. Apply the goal matrix and compute final verdict from load-bearing checks.
8. Generate conservative `nextCommands`.
9. Render human and JSON through `OutputChannel`.
10. Add targeted tests before broad help/skill updates.
11. Update metrics, grouped help, and skill docs on this branch.

## Test Matrix

Add tests under `crates/but/tests/but/command/branch/check.rs`.

Use existing fixtures where possible:

- `one-stack`
- `two-stacks`
- `one-stack-three-dependent-branches`
- `branch-integrate-conflicting`
- `upstream-conflicted`
- `remote-local-divergence`

Cover:

- missing `--goal` produces clap failure
- clean branch with local commits
- branch with no local commits blocks all goals
- conflicted commits block all goals
- merge conflict blocks all goals
- merge-base or target unknown reports `unknown`
- assigned dirty changes warn for `push`
- assigned dirty changes block for `pr`
- assigned dirty changes block for `handoff`
- unassigned dirty changes are ignored for `push`
- unassigned dirty changes are ignored for `pr`
- unassigned dirty changes warn for `handoff`
- remote freshness appears as advisory `unknown`
- JSON/text agreement on branch, goal, verdict, check names, statuses, and next
  commands
- produced blocked reports exit `0`
- unreadable repository or command error exits `1`

Use `env.but(...).assert().success()/failure()` and snapbox stdout/stderr
assertions as required by `crates/but/AGENTS.md`.

## Validation Commands

```sh
cargo test -p but branch_check
cargo test -p but branch::check
cargo test -p but branch::show
cargo test -p but help
cargo check -p but --all-targets
cargo fmt --check
```

Replace filters with actual test names once implemented.

## Risks And Open Questions

- Whether unresolved branches should produce a blocked report or a command
  error.
- Whether stacked branch local commits include lower-stack commits.
- Whether assignment counting should use only `stack_id`, or also branch ref
  bytes/name metadata.
- Whether private status context should be exposed for reuse or the checks
  should duplicate small read-only pieces.
- `IdMap::new_from_context` does reconcile fallback assignments, but a spike
  confirmed this is benign and identical to `status`; no read-only-safe path is
  needed (see the Workspace-State Note).
- Whether advisory `unknown` checks should affect verdict. The current plan says
  no.
