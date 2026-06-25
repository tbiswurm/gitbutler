# Implementation Plan: `but what <id>`

Source spec: `cli-extension-ideas/plan/what-id-spec.md`

## Product Contract

Add a top-level report command that explains a GitButler CLI ID:

1. What did this resolve to?
2. Where does it live?
3. What are a few valid next commands?

The command explains the current workspace ID map. It does not teach the whole
CLI, prompt interactively, or introduce a new resolver.

Statuses:

- `resolved`
- `ambiguous`
- `unresolvable`

All three statuses are successful reports and exit `0`. Repository or command
errors exit `1`. Clap usage errors remain clap usage errors.

## Command Surface

Add a top-level command in `crates/but/src/args/mod.rs`:

```rust
What {
    id: String,
}
```

Use a plain `String`, not `CliIdArg`. The command must preserve ambiguous
matches, while purpose-specific resolvers often collapse or reject ambiguity.

Wire:

- dispatch in `crates/but/src/lib.rs`
- module export in `crates/but/src/command/legacy/mod.rs`
- metrics entries
- this branch's own grouped help and bundled skill docs

## Primary Files

- `crates/but/src/args/mod.rs`
- `crates/but/src/lib.rs`
- new `crates/but/src/command/legacy/what.rs`
- `crates/but/src/command/legacy/mod.rs`
- `crates/but/src/id/mod.rs`
- `crates/but/src/args/metrics.rs`
- `crates/but/src/utils/metrics.rs`
- `crates/but/src/command/help.rs`
- `crates/but/tests/but/command/what.rs`
- `crates/but/tests/but/command/mod.rs`
- `crates/but/skill/*`

Prefer command-local explanation helpers at first. Only add helpers to
`id/mod.rs` if multiple commands need the same behavior.

## Existing API Anchors

Use:

- `IdMap::new_from_context`
- `IdMap::parse_using_context` or `IdMap::parse_using_repo`
- `IdMap::stacks`
- `CliId`
- `CliId::kind_for_humans`
- `CliId::to_short_string`
- `CliId::stack_id`

Do not use `CliIdArg` purpose-specific resolution for this command.

## Data Model

Define a structured report and render text/JSON from it:

```rust
struct WhatReport {
    schema_version: u8,
    status: WhatStatus,
    input: String,
    entity: Option<EntityExplanation>,
    candidates: Vec<EntityExplanation>,
}

enum WhatStatus {
    Resolved,
    Ambiguous,
    Unresolvable,
}

struct EntityExplanation {
    kind: EntityKind,
    cli_id: String,
    commit_id: Option<String>,
    branch: Option<String>,
    stack_id: Option<String>,
    path: Option<String>,
    conflicted: Option<bool>,
    description: String,
    location: Option<String>,
    suggested_commands: Vec<String>,
}
```

JSON should use schema version 1 and stable camelCase fields:

- `schemaVersion`
- `status`
- `input`
- `kind`
- `cliId`
- `commitId`
- `branch`
- `stackId`
- `path`
- `conflicted`
- `suggestedCommands`
- `candidates`

For the `resolved` status, the entity's fields (`kind`, `cliId`, `commitId`,
`branch`, `stackId`, `path`, `conflicted`, `suggestedCommands`) must be **flattened
to the root object** alongside `schemaVersion`/`status`/`input`, to match the
spec's resolved-JSON shape (`what-id-spec.md`). Do not nest them under an
`entity` key in the serialized output — use `#[serde(flatten)]` on the resolved
entity (or render the resolved and ambiguous cases through separate serializers).
The `ambiguous` status uses the `candidates` array; `unresolvable` emits neither.

## Workspace-State Note

A spike confirmed that building `IdMap` (via `IdMap::new_from_context`) only
performs the same benign hunk-assignment reconciliation `but status` runs on
every invocation: oplog-free, git-snapshot-free, confined to the SQLite
`hunk_assignments` table, no auto-assignment to stacks, content-stable between
consecutive runs. No read-only `IdMap` variant or prerequisite is needed; use the
normal construction path.

## Resolution Flow

1. Acquire a read guard at the command boundary.
2. Build the current workspace `IdMap` via `IdMap::new_from_context`.
3. Call `id_map.parse_using_context(&input, ctx)` or the equivalent repo helper.
4. Deduplicate is already handled by `IdMap::parse`.
5. Map the match count:
   - `0`: `unresolvable`
   - `1`: `resolved`
   - `>1`: `ambiguous`
6. Enrich every `CliId` into an `EntityExplanation`.
7. Render text or JSON through `OutputChannel`.

For unresolvable input, do not claim the ID is stale unless the CLI can prove
that. Say it does not resolve in the current workspace ID map and suggest:

```text
but status
```

## Entity Coverage

Every `CliId` variant must produce a correct description and at least one valid
command when one exists.

### `CliId::UncommittedHunkOrFile`

Include:

- CLI ID
- path
- whether it represents a hunk or whole file
- branch/stack assignment if present
- unassigned area if no assignment

Useful commands:

- `but diff <id>`
- `but commit <branch> -m "<message>" --changes <id>` when assigned
- `but amend <commit> --changes <id>` when a safe commit suggestion exists
- `but rub <id> zz`
- `but rub <id> <branch>`

### `CliId::PathPrefix`

Include:

- prefix
- matched path count
- assignment summary

Useful commands:

- `but diff <id>`
- `but rub <id> <branch>`

Open question: how much matched-path detail belongs in JSON without making the
schema noisy.

### `CliId::CommittedFile`

Include:

- path
- source commit ID
- owning branch/stack if discoverable from `IdMap::stacks`

Useful commands:

- `but show <commit-id>`
- `but diff <id>`
- `but rub <id> zz`
- `but rub <id> <target-commit>`

### `CliId::Branch`

Include:

- branch name
- stack ID if present
- whether it is managed or unmanaged if that is discoverable

Useful commands:

- `but branch show <id>`
- `but branch check <id> --goal push`
- `but branch check <id> --goal pr`
- `but diff <id>`

### `CliId::Commit`

Include:

- full commit ID
- short commit ID
- branch/stack location if discoverable
- conflict status if cheaply available

Useful commands:

- `but show <id>`
- `but reword <id>`
- `but move <id> <target-commit>`
- `but rub <id> zz`

### `CliId::Uncommitted`

Include:

- `zz` as the unassigned work area

Useful commands:

- `but diff zz`
- `but rub zz <branch>`
- `but commit <branch> -m "<message>"`

### `CliId::Stack`

Include:

- stack ID
- branch list
- assigned dirty summary if cheap

Useful commands:

- `but branch show <branch>`
- `but diff <id>`
- `but rub <id> zz`

## Suggested Commands

Suggestions should be conservative and valid. A missing suggestion is better
than a wrong one.

Keep suggestions to roughly three to five commands. Prefer commands already
available in the CLI and align rub suggestions with the actual rub route matrix.

`what` suggests `but branch check …` for branch IDs. Since the features are
independent branches with no merge order, those suggestions may reference a
command not yet merged. All three are intended to land together, so keep them; if
a release could ship `what` alone, guard the `branch check` suggestions behind the
final command set.

## Human Output

Resolved output should follow the spec shape:

```text
c3 is commit 4c1a2b7 on feature/login. Not conflicted.

Useful commands:
  but show c3
  but reword c3
  but move c3 <target-commit>
  but rub c3 zz
```

Ambiguous output should list candidates with kind and enough context to choose:

```text
foo is ambiguous.

Candidates:
  b0 branch foo in stack 1
  b1 branch foo in stack 2
```

Unresolvable output should be direct:

```text
xyz does not resolve in the current workspace ID map.

Useful commands:
  but status
```

## Implementation Steps

1. Add `What { id: String }` to `Subcommands`.
2. Add metrics name and minimal dispatch.
3. Add `command/legacy/what.rs`.
4. Build `IdMap` and call its parse method directly.
5. Define report DTOs and JSON serialization.
6. Implement one `explain_*` helper per `CliId` variant.
7. Add conservative suggested-command generation.
8. Add human and JSON renderers from the same DTO.
9. Add command tests for all variants, ambiguity, and unresolvable input.
10. Update grouped help and bundled skill docs on this branch.

## Test Matrix

Add tests in `crates/but/tests/but/command/what.rs`.

Use existing fixtures:

- `one-stack`
- `two-stacks`
- `one-stack-three-dependent-branches`
- `commits-with-same-prefix`

Create in-test setup for:

- uncommitted hunk/file IDs
- path prefix IDs
- committed file IDs
- ambiguous inputs

Cover:

- `CliId::Commit`
- `CliId::Branch`
- `CliId::Stack`
- `CliId::Uncommitted`
- `CliId::UncommittedHunkOrFile`
- `CliId::PathPrefix`
- `CliId::CommittedFile`
- ambiguous input in text and JSON
- unresolvable input in text and JSON
- `resolved`, `ambiguous`, and `unresolvable` all exit `0`
- command/repository errors exit `1`
- JSON/text agreement on status, kind, CLI ID, stable identifiers, and
  suggested commands
- no prompt is attempted

## Validation Commands

```sh
cargo test -p but what
cargo test -p but id
cargo test -p but help
cargo check -p but --all-targets
cargo fmt --check
```

Replace filters with actual test names once implemented.

## Risks And Open Questions

- Exact wording for `PathPrefix`, `Stack`, and `CommittedFile` locations.
- How much hunk/path context to expose in JSON v1.
- Whether conflict status for commits can be read cheaply without duplicating
  status logic.
- Whether some suggestions should wait for `branch check` to land.
- Read paths that reconcile fallback assignments were investigated and deemed
  benign (same as `status`); see the Workspace-State Note above.
