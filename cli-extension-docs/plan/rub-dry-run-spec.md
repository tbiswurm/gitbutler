# Spec: `but rub --dry-run`

## Summary

A preview mode for GitButler's most powerful and least legible verb. `rub`
dispatches amend, squash, move, uncommit, and assignment operations based on the
types of its arguments. Several of those routes rewrite history. `--dry-run`
classifies the route and prints the blast radius before anything changes.

The product bar is not "another safety checkbox." It is "the CLI can explain
what it is about to do using the same router that will do it."

## Key Implementation Fact

The hard part already exists. Most history-rewrite APIs that `rub` dispatches to
accept `DryRun`, and `rub` currently passes `DryRun::No` at the call sites in
`crates/but/src/command/legacy/rub/`. The dry-run path in
`crates/but-api/src/workspace_state.rs` builds a projected `WorkspaceState` and
`replaced_commits` mapping without materializing the rebase.

The contributor's job is to add the flag, forward `DryRun::Yes` through the
routes that already support it, return the projected workspace data to the print
layer, and produce a descriptive plan for assignment-only routes that do not
have a rebase to simulate.

## Problem

`rub` is a great power-user verb and a poor teaching surface. One word can mean
many things depending on `(source, target)` types, and the user often discovers
the actual operation only after the workspace changes. That is especially risky
for agents, which are routinely asked to show a plan before rewriting history.

The CLI already has the routing knowledge. It should expose that knowledge
before mutation.

## Goals

- Answer "what will `but rub <source> <target>` do?" without doing it.
- Reuse the existing `route_operation` logic; classify, do not re-implement the
  matrix.
- Surface the resulting commit mapping for history rewrites.
- Provide stable JSON so agents do not infer intent from human prose.

## Non-goals

- Do not materialize the rebase or update branch heads in dry-run mode.
- Do not promise the later mutation will succeed under concurrent workspace
  change; the preview says what GitButler computed now.
- Do not create a second rub implementation or a separate "plan" command.
- Do not invent fake commit mappings for assignment-only routes.

## Behavior

Resolve `source` and `target` exactly as `but rub` would, route through the
existing `route_operation`, then either:

- run the underlying rewrite API with `DryRun::Yes` and print the projected
  `replaced_commits`, or
- print the assignment/reassignment plan without calling the mutating assignment
  API.

History rewrite:

```text
$ but rub c4 c2 --dry-run

Plan: squash commits

Source: c4  8f31a2b  Add login form
Target: c2  19ab003  Add auth API

Effect:
  Squash c4 into c2 and rewrite affected branch history.

Resulting commits:
  8f31a2b, 19ab003  ->  d4e8c10  (squashed)
  a77f0c1           ->  b2059ee  (rebased)
```

Assignment:

```text
$ but rub h0 feature/login --dry-run

Plan: assign hunks

Source: h0  src/auth.ts
Target: feature/login

Effect:
  Assign the selected hunk to feature/login. No history will be rewritten.
```

JSON (`-j`):

```json
{
  "schemaVersion": 1,
  "dryRun": true,
  "operation": "squash",
  "operationKind": "historyRewrite",
  "source": { "cliId": "c4", "kind": "commit", "commitId": "8f31a2b..." },
  "target": { "cliId": "c2", "kind": "commit", "commitId": "19ab003..." },
  "rewritesHistory": true,
  "replacedCommits": {
    "8f31a2b...": "d4e8c10...",
    "a77f0c1...": "b2059ee..."
  }
}
```

For assignment-only routes, `operationKind` should be `assignment`,
`rewritesHistory` should be `false`, and `replacedCommits` should be omitted or
empty consistently. Prefer omission if no mapping exists.

## Surface

Add `--dry-run` to the existing `Rub` command in `crates/but/src/args/mod.rs`.
Keep the default behavior unchanged when the flag is absent.

There is strong precedent: `absorb --dry-run` already previews a plan, and the
underlying commit APIs already understand `DryRun`. This is exposing existing
machinery, not designing new history simulation.

## Risks And Design Notes

- The current `rub` execute methods often discard API return values after
  printing a one-line success message. Dry-run needs those return values to flow
  up to a shared print layer.
- Some routes are assignment-only and use `but_hunk_assignment`; they should be
  previewed descriptively, not forced through a fake workspace simulation.
- The route classification names should match user intent, not internal struct
  names. `UncommittedToCommitOperation` is "amend commit" in product language.
- Tests should verify the workspace did not change, not merely that text was
  printed. "Did not change" means no oplog entry, branch heads/worktree unchanged,
  and assignment *content* preserved — not byte-level equality of the assignment
  table, since the benign reconciliation `status` already runs may re-mint a
  first-seen hunk's row id.

## Why This Is Worth Doing

`rub` is where confidence matters most. A dry run makes the signature verb safer
for humans and more usable for agents, while strengthening GitButler's broader
oplog safety story. It is also a focused implementation: one flag, one existing
router, one family of existing dry-run APIs.

## Acceptance

- Every supported `route_operation` outcome is classified correctly in dry-run
  text and JSON.
- Rewrite routes pass `DryRun::Yes`, surface real `replaced_commits`, and leave
  branch heads/worktree state unchanged.
- Assignment-only routes print a concrete plan and do not mutate assignments.
- Invalid source/target combinations fail exactly as normal `rub` would, plus
  dry-run context where helpful.
- Text and JSON agree on operation, source, target, rewrite status, and commit
  mappings.
