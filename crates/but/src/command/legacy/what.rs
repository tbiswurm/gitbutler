//! `but what <id>` — explain what a CLI ID resolves to and what is safe to do next.
//!
//! This command is a *report* command. It builds the current workspace [`IdMap`],
//! parses the input *preserving all candidates* (so it can explain ambiguity rather
//! than collapse it), enriches each [`CliId`] into a structured [`EntityExplanation`],
//! and renders text, shell, and JSON from the *same* DTO so they cannot drift.
//!
//! All three statuses (`resolved`, `ambiguous`, `unresolvable`) are successful reports
//! and exit `0`. Only repository/command errors exit `1`.

use bstr::ByteSlice as _;
use but_core::ref_metadata::StackId;
use but_ctx::Context;
use serde::Serialize;

use anyhow::Result;

use crate::{
    CliId, IdMap,
    id::{StackWithId, UncommittedHunkOrFile},
    utils::{OutputChannel, shorten_object_id},
};

/// The JSON schema version emitted by `but what`.
const SCHEMA_VERSION: u8 = 1;

/// Entry point for the `what` command. Resolves `input` through the current workspace
/// ID map and renders the explanation.
pub fn what(ctx: &mut Context, out: &mut OutputChannel, input: &str) -> Result<()> {
    // Acquire a single read guard at the boundary. Building `IdMap::new_from_context`
    // is read-only/benign (the same reconciliation `status` does on every run), so a
    // read permission is sufficient and never double-acquired below.
    let explanations = {
        let guard = ctx.exclusive_worktree_access();
        let id_map = IdMap::new_from_context(ctx, None, guard.read_permission())?;
        let repo = ctx.repo.get()?;
        // `parse_using_repo` preserves *all* candidates for ambiguous inputs and never
        // writes; it is the non-purpose-specific parser the spec requires.
        let cli_ids = id_map.parse_using_repo(input, &repo)?;
        explain_all(&cli_ids, &id_map, &repo)
    };

    let report = WhatReport::from_explanations(input.to_owned(), explanations);
    render(out, &report)?;
    Ok(())
}

/// Enrich every matched [`CliId`] into an [`EntityExplanation`].
fn explain_all(
    cli_ids: &[CliId],
    id_map: &IdMap,
    repo: &gix::Repository,
) -> Vec<EntityExplanation> {
    cli_ids
        .iter()
        .map(|cli_id| explain(cli_id, id_map, repo))
        .collect()
}

/// Dispatch to the per-variant explanation helper.
fn explain(cli_id: &CliId, id_map: &IdMap, repo: &gix::Repository) -> EntityExplanation {
    match cli_id {
        CliId::UncommittedHunkOrFile(uncommitted) => {
            explain_uncommitted_hunk_or_file(cli_id, uncommitted)
        }
        CliId::PathPrefix {
            id,
            hunk_assignments,
        } => explain_path_prefix(id, hunk_assignments.len(), cli_id.stack_id()),
        CliId::CommittedFile {
            commit_id,
            path,
            id,
        } => explain_committed_file(id, &path.to_str_lossy(), *commit_id, id_map, repo),
        CliId::Branch { name, id, stack_id } => explain_branch(id, name, *stack_id),
        CliId::Commit { commit_id, id } => explain_commit(id, *commit_id, id_map, repo),
        CliId::Uncommitted { id } => explain_uncommitted_area(id),
        CliId::Stack { id, stack_id } => explain_stack(id, *stack_id, id_map),
    }
}

// ---------------------------------------------------------------------------
// Per-variant explanation helpers
// ---------------------------------------------------------------------------

/// `CliId::UncommittedHunkOrFile` — an uncommitted hunk or whole file in the worktree.
fn explain_uncommitted_hunk_or_file(
    cli_id: &CliId,
    uncommitted: &UncommittedHunkOrFile,
) -> EntityExplanation {
    let id = cli_id.to_short_string();
    let first = uncommitted.hunk_assignments.first();
    let path = first.path_bytes.to_str_lossy().to_string();
    let stack_id = first.stack_id;
    // Prefer the assigned branch's *name* (the spec shows "assigned to feature/login",
    // not a stack UUID). `branch_ref_bytes` is the source of truth for the target ref;
    // fall back to the stack id only when a hunk is assigned to a stack without a ref.
    let branch_name = first
        .branch_ref_bytes
        .as_ref()
        .map(|r| r.shorten().to_str_lossy().to_string());

    let cardinality = if uncommitted.is_entire_file {
        if uncommitted.hunk_assignments.len() == 1 {
            "an uncommitted file (single hunk)"
        } else {
            "an uncommitted file"
        }
    } else {
        "an uncommitted hunk"
    };

    let (description, location) = match (&branch_name, stack_id) {
        (Some(branch), _) => (
            format!("{id} is {cardinality} in {path}, assigned to {branch}."),
            Some(format!("{path}, assigned to {branch}")),
        ),
        (None, Some(stack_id)) => (
            format!("{id} is {cardinality} in {path}, assigned to stack {stack_id}."),
            Some(format!("{path}, assigned to stack {stack_id}")),
        ),
        (None, None) => (
            format!("{id} is {cardinality} in {path} in the unassigned area."),
            Some(format!("{path}, unassigned")),
        ),
    };

    let is_assigned = branch_name.is_some() || stack_id.is_some();
    // rub route matrix (single source): uncommitted -> {zz, commit, branch, stack}.
    let mut suggested = vec![format!("but diff {id}")];
    if is_assigned {
        // Assigned: committing to the owning branch / amending into a commit are valid.
        suggested.push(format!(
            "but commit <branch> -m \"<message>\" --changes {id}"
        ));
        suggested.push(format!("but amend <commit> --changes {id}"));
    }
    suggested.push(format!("but rub {id} <branch>"));
    suggested.push(format!("but rub {id} zz"));

    EntityExplanation {
        kind: EntityKind::UncommittedHunkOrFile,
        cli_id: id,
        commit_id: None,
        branch: branch_name,
        stack_id: stack_id.map(|s| s.to_string()),
        path: Some(path),
        conflicted: None,
        description,
        location,
        suggested_commands: suggested,
    }
}

/// `CliId::PathPrefix` — a path prefix standing in for several uncommitted hunks.
fn explain_path_prefix(
    id: &str,
    matched_count: usize,
    stack_id: Option<StackId>,
) -> EntityExplanation {
    let plural = if matched_count == 1 { "hunk" } else { "hunks" };
    let description =
        format!("{id} is a path prefix matching {matched_count} uncommitted {plural}.");
    let location = Some(format!("{matched_count} uncommitted {plural} under {id}"));

    // PathPrefix routes the same way as uncommitted hunks/files in the rub matrix.
    let suggested = vec![
        format!("but diff {id}"),
        format!("but rub {id} <branch>"),
        format!("but rub {id} zz"),
    ];

    EntityExplanation {
        kind: EntityKind::PathPrefix,
        cli_id: id.to_owned(),
        commit_id: None,
        branch: None,
        stack_id: stack_id.map(|s| s.to_string()),
        path: Some(id.to_owned()),
        conflicted: None,
        description,
        location,
        suggested_commands: suggested,
    }
}

/// `CliId::CommittedFile` — a file as it exists in a particular commit.
fn explain_committed_file(
    id: &str,
    path: &str,
    commit_id: gix::ObjectId,
    id_map: &IdMap,
    repo: &gix::Repository,
) -> EntityExplanation {
    let path = path.to_string();
    let short_commit = shorten_object_id(repo, commit_id);
    let branch = locate_commit_branch(commit_id, id_map);

    let mut description = format!("{id} is the committed file {path} in commit {short_commit}");
    if let Some(branch) = &branch {
        description.push_str(&format!(" on {branch}"));
    }
    description.push('.');

    let location = match &branch {
        Some(b) => Some(format!("{path} in commit {short_commit} on {b}")),
        None => Some(format!("{path} in commit {short_commit}")),
    };

    // rub route matrix: CommittedFile -> {branch, commit, zz} (NOT stack).
    let suggested = vec![
        format!("but show {short_commit}"),
        format!("but diff {id}"),
        format!("but rub {id} <branch>"),
        format!("but rub {id} <target-commit>"),
        format!("but rub {id} zz"),
    ];

    EntityExplanation {
        kind: EntityKind::CommittedFile,
        cli_id: id.to_owned(),
        commit_id: Some(commit_id.to_string()),
        branch,
        // `branch` is the human handle for a committed file; omit the noisier stackId
        // to match the spec's resolved JSON shape field-for-field.
        stack_id: None,
        path: Some(path),
        conflicted: None,
        description,
        location,
        suggested_commands: suggested,
    }
}

/// `CliId::Branch` — a branch (managed if it has a stack ID, otherwise unmanaged).
fn explain_branch(id: &str, name: &str, stack_id: Option<StackId>) -> EntityExplanation {
    let managed = stack_id.is_some();
    let mut description = format!("{id} is the branch {name}");
    if let Some(stack_id) = stack_id {
        description.push_str(&format!(" in stack {stack_id}"));
    }
    description.push('.');

    let location = stack_id.map(|stack_id| format!("in stack {stack_id}"));

    // Cross-command coupling (sanctioned): `but branch check` is built in parallel and
    // lands together with `what`; keep these suggestions unguarded per spec/plan.
    let suggested = vec![
        format!("but branch show {id}"),
        format!("but branch check {id} --goal push"),
        format!("but branch check {id} --goal pr"),
        format!("but diff {id}"),
    ];

    EntityExplanation {
        kind: EntityKind::Branch,
        cli_id: id.to_owned(),
        commit_id: None,
        branch: Some(name.to_owned()),
        stack_id: stack_id.map(|s| s.to_string()),
        path: None,
        // Whether the branch is managed/unmanaged is encoded in `stack_id` presence.
        conflicted: None,
        description,
        location: location.or_else(|| (!managed).then(|| "(unmanaged)".to_string())),
        suggested_commands: suggested,
    }
}

/// `CliId::Commit` — a commit in the workspace.
fn explain_commit(
    id: &str,
    commit_id: gix::ObjectId,
    id_map: &IdMap,
    repo: &gix::Repository,
) -> EntityExplanation {
    let short_commit = shorten_object_id(repo, commit_id);
    let branch = locate_commit_branch(commit_id, id_map);
    // Conflict status is read cheaply by decoding the single commit (same as `but show`).
    let conflicted = commit_conflicted(commit_id, repo);

    let mut description = format!("{id} is commit {short_commit}");
    if let Some(branch) = &branch {
        description.push_str(&format!(" on {branch}"));
    }
    description.push('.');
    match conflicted {
        Some(true) => description.push_str(" Conflicted."),
        Some(false) => description.push_str(" Not conflicted."),
        None => {}
    }

    // For candidate disambiguation (e.g. same-prefix commits), lead with the short SHA.
    let location = Some(match &branch {
        Some(b) => format!("{short_commit} on {b}"),
        None => short_commit.clone(),
    });

    // rub route matrix: Commit -> {zz, commit (squash), branch, stack}.
    let suggested = vec![
        format!("but show {id}"),
        format!("but reword {id}"),
        format!("but move {id} <target-commit>"),
        format!("but rub {id} zz"),
    ];

    EntityExplanation {
        kind: EntityKind::Commit,
        cli_id: id.to_owned(),
        commit_id: Some(commit_id.to_string()),
        branch,
        // `branch` is the human handle for a commit; omit the noisier stackId to match
        // the spec's resolved JSON shape field-for-field.
        stack_id: None,
        path: None,
        conflicted,
        description,
        location,
        suggested_commands: suggested,
    }
}

/// `CliId::Uncommitted` — the unassigned work area (`zz`).
fn explain_uncommitted_area(id: &str) -> EntityExplanation {
    let description = format!("{id} is the unassigned work area.");

    // rub route matrix: Uncommitted -> {commit, branch, stack} (no zz -> zz).
    let suggested = vec![
        format!("but diff {id}"),
        format!("but rub {id} <branch>"),
        "but commit <branch> -m \"<message>\"".to_string(),
    ];

    EntityExplanation {
        kind: EntityKind::Uncommitted,
        cli_id: id.to_owned(),
        commit_id: None,
        branch: None,
        stack_id: None,
        path: None,
        conflicted: None,
        description,
        location: Some("the unassigned work area".to_string()),
        suggested_commands: suggested,
    }
}

/// `CliId::Stack` — a stack in the workspace.
fn explain_stack(id: &str, stack_id: StackId, id_map: &IdMap) -> EntityExplanation {
    let branches = stack_branch_names(stack_id, id_map);
    let branch_summary = if branches.is_empty() {
        format!("stack {stack_id}")
    } else {
        format!("stack {stack_id} ({})", branches.join(", "))
    };
    let description = format!("{id} is {branch_summary}.");
    let location = Some(branch_summary);

    // rub route matrix: Stack -> {zz, stack, branch, commit}.
    let suggested = vec![
        format!("but diff {id}"),
        format!("but rub {id} <branch>"),
        format!("but rub {id} zz"),
    ];

    EntityExplanation {
        kind: EntityKind::Stack,
        cli_id: id.to_owned(),
        commit_id: None,
        // Surface the first/leading branch as the human-recognizable handle.
        branch: branches.first().cloned(),
        stack_id: Some(stack_id.to_string()),
        path: None,
        conflicted: None,
        description,
        location,
        suggested_commands: suggested,
    }
}

// ---------------------------------------------------------------------------
// Enrichment helpers (read-only lookups into the IdMap / repo)
// ---------------------------------------------------------------------------

/// Find the name of the branch (segment) that owns `commit_id`, if discoverable from the
/// ID map. The owning branch is the human-recognizable "where does it live" handle.
fn locate_commit_branch(commit_id: gix::ObjectId, id_map: &IdMap) -> Option<String> {
    for stack in id_map.stacks() {
        for segment in &stack.segments {
            let on_segment = segment
                .workspace_commits
                .iter()
                .any(|c| c.commit_id() == commit_id);
            if on_segment {
                return segment.branch_name().map(|b| b.to_str_lossy().to_string());
            }
        }
    }
    None
}

/// All branch (segment) names belonging to `stack_id`, ordered as stored.
fn stack_branch_names(stack_id: StackId, id_map: &IdMap) -> Vec<String> {
    id_map
        .stacks()
        .iter()
        .filter(|stack: &&StackWithId| stack.id == Some(stack_id))
        .flat_map(|stack| stack.segments.iter())
        .filter_map(|segment| segment.branch_name().map(|b| b.to_str_lossy().to_string()))
        .collect()
}

/// Read conflict status for a single commit cheaply by decoding it.
///
/// Returns `None` if the commit cannot be decoded (a missing answer beats a wrong one).
fn commit_conflicted(commit_id: gix::ObjectId, repo: &gix::Repository) -> Option<bool> {
    use gix::prelude::ObjectIdExt as _;
    but_core::Commit::from_id(commit_id.attach(repo))
        .map(|commit| commit.is_conflicted())
        .ok()
}

// ---------------------------------------------------------------------------
// Report DTOs
// ---------------------------------------------------------------------------

/// The kind of entity a CLI ID resolves to, as a stable, serializable identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
enum EntityKind {
    UncommittedHunkOrFile,
    PathPrefix,
    CommittedFile,
    Branch,
    Commit,
    Uncommitted,
    Stack,
}

/// The resolution status of the input.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
enum WhatStatus {
    Resolved,
    Ambiguous,
    Unresolvable,
}

/// A single explained entity. Rendered identically for text, shell, and JSON.
#[derive(Debug, Clone)]
struct EntityExplanation {
    kind: EntityKind,
    cli_id: String,
    commit_id: Option<String>,
    branch: Option<String>,
    stack_id: Option<String>,
    path: Option<String>,
    conflicted: Option<bool>,
    /// One-line human description, e.g. `c3 is commit 4c1a2b7 on feature/login. Not conflicted.`
    description: String,
    /// A short "where does it live" summary; used in candidate listings.
    location: Option<String>,
    suggested_commands: Vec<String>,
}

/// The structured report from which all renderers draw.
struct WhatReport {
    status: WhatStatus,
    input: String,
    /// `Some` only when `status == Resolved`.
    entity: Option<EntityExplanation>,
    /// Non-empty only when `status == Ambiguous`.
    candidates: Vec<EntityExplanation>,
}

impl WhatReport {
    /// Map the parsed candidate count onto a status and shape the report.
    fn from_explanations(input: String, mut explanations: Vec<EntityExplanation>) -> Self {
        match explanations.len() {
            0 => WhatReport {
                status: WhatStatus::Unresolvable,
                input,
                entity: None,
                candidates: Vec::new(),
            },
            1 => WhatReport {
                status: WhatStatus::Resolved,
                input,
                entity: Some(explanations.pop().expect("len == 1")),
                candidates: Vec::new(),
            },
            _ => WhatReport {
                status: WhatStatus::Ambiguous,
                input,
                entity: None,
                candidates: explanations,
            },
        }
    }
}

// ---------------------------------------------------------------------------
// JSON serialization
//
// CRITICAL: for `resolved`, the entity fields are FLATTENED to the root alongside
// `schemaVersion`/`status`/`input` (NOT nested under an `entity` key). `ambiguous`
// uses a `candidates` array; `unresolvable` emits neither.
// ---------------------------------------------------------------------------

/// JSON shape for the entity fields, flattened into the resolved root or each candidate.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct EntityJson {
    kind: EntityKind,
    cli_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    commit_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    branch: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    stack_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    conflicted: Option<bool>,
    suggested_commands: Vec<String>,
}

impl EntityJson {
    fn from_explanation(e: &EntityExplanation) -> Self {
        EntityJson {
            kind: e.kind,
            cli_id: e.cli_id.clone(),
            commit_id: e.commit_id.clone(),
            branch: e.branch.clone(),
            stack_id: e.stack_id.clone(),
            path: e.path.clone(),
            conflicted: e.conflicted,
            suggested_commands: e.suggested_commands.clone(),
        }
    }
}

/// A candidate in the `ambiguous` listing. Includes a `description` so callers can tell
/// candidates apart; suggested commands are omitted here (the user picks one first).
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct CandidateJson {
    kind: EntityKind,
    cli_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    commit_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    branch: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    stack_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    path: Option<String>,
}

impl CandidateJson {
    fn from_explanation(e: &EntityExplanation) -> Self {
        CandidateJson {
            kind: e.kind,
            cli_id: e.cli_id.clone(),
            commit_id: e.commit_id.clone(),
            branch: e.branch.clone(),
            stack_id: e.stack_id.clone(),
            path: e.path.clone(),
        }
    }
}

/// Resolved variant: entity fields flattened to the root.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ResolvedJson {
    schema_version: u8,
    status: WhatStatus,
    input: String,
    #[serde(flatten)]
    entity: EntityJson,
}

/// Ambiguous variant: a `candidates` array, no flattened entity.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AmbiguousJson {
    schema_version: u8,
    status: WhatStatus,
    input: String,
    candidates: Vec<CandidateJson>,
}

/// Unresolvable variant: neither entity fields nor candidates.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct UnresolvableJson {
    schema_version: u8,
    status: WhatStatus,
    input: String,
}

// ---------------------------------------------------------------------------
// Rendering — text, shell, and JSON all derive from `WhatReport`.
// ---------------------------------------------------------------------------

fn render(out: &mut OutputChannel, report: &WhatReport) -> Result<()> {
    if let Some(out) = out.for_json() {
        render_json(out, report)?;
    } else if let Some(out) = out.for_shell() {
        render_shell(out, report)?;
    } else if let Some(out) = out.for_human() {
        render_human(out, report)?;
    }
    Ok(())
}

fn render_json(out: &mut OutputChannel, report: &WhatReport) -> Result<()> {
    match report.status {
        WhatStatus::Resolved => {
            let entity = report.entity.as_ref().expect("resolved has entity");
            out.write_value(ResolvedJson {
                schema_version: SCHEMA_VERSION,
                status: report.status,
                input: report.input.clone(),
                entity: EntityJson::from_explanation(entity),
            })?;
        }
        WhatStatus::Ambiguous => {
            out.write_value(AmbiguousJson {
                schema_version: SCHEMA_VERSION,
                status: report.status,
                input: report.input.clone(),
                candidates: report
                    .candidates
                    .iter()
                    .map(CandidateJson::from_explanation)
                    .collect(),
            })?;
        }
        WhatStatus::Unresolvable => {
            out.write_value(UnresolvableJson {
                schema_version: SCHEMA_VERSION,
                status: report.status,
                input: report.input.clone(),
            })?;
        }
    }
    Ok(())
}

fn render_human(out: &mut dyn crate::utils::WriteWithUtils, report: &WhatReport) -> Result<()> {
    match report.status {
        WhatStatus::Resolved => {
            let entity = report.entity.as_ref().expect("resolved has entity");
            writeln!(out, "{}", entity.description)?;
            if !entity.suggested_commands.is_empty() {
                writeln!(out)?;
                writeln!(out, "Useful commands:")?;
                for cmd in &entity.suggested_commands {
                    writeln!(out, "  {cmd}")?;
                }
            }
        }
        WhatStatus::Ambiguous => {
            writeln!(out, "{} is ambiguous.", report.input)?;
            writeln!(out)?;
            writeln!(out, "Candidates:")?;
            for candidate in &report.candidates {
                writeln!(out, "  {}", candidate_line(candidate))?;
            }
        }
        WhatStatus::Unresolvable => {
            writeln!(
                out,
                "{} does not resolve in the current workspace ID map.",
                report.input
            )?;
            writeln!(out)?;
            writeln!(out, "Useful commands:")?;
            writeln!(out, "  but status")?;
        }
    }
    Ok(())
}

/// Shell rendering mirrors human text exactly (the report is the single source of truth).
fn render_shell(out: &mut dyn crate::utils::WriteWithUtils, report: &WhatReport) -> Result<()> {
    match report.status {
        WhatStatus::Resolved => {
            let entity = report.entity.as_ref().expect("resolved has entity");
            writeln!(out, "{}", entity.description)?;
            for cmd in &entity.suggested_commands {
                writeln!(out, "{cmd}")?;
            }
        }
        WhatStatus::Ambiguous => {
            writeln!(out, "{} is ambiguous.", report.input)?;
            for candidate in &report.candidates {
                writeln!(out, "{}", candidate_line(candidate))?;
            }
        }
        WhatStatus::Unresolvable => {
            writeln!(
                out,
                "{} does not resolve in the current workspace ID map.",
                report.input
            )?;
            writeln!(out, "but status")?;
        }
    }
    Ok(())
}

/// One candidate line: `b0 branch foo in stack 1`.
fn candidate_line(candidate: &EntityExplanation) -> String {
    let kind = kind_word(candidate.kind);
    match &candidate.location {
        Some(location) => format!("{} {kind} {location}", candidate.cli_id),
        None => format!("{} {kind}", candidate.cli_id),
    }
}

/// A single, lower-case noun for a candidate line.
fn kind_word(kind: EntityKind) -> &'static str {
    match kind {
        EntityKind::UncommittedHunkOrFile => "uncommitted",
        EntityKind::PathPrefix => "path-prefix",
        EntityKind::CommittedFile => "committed-file",
        EntityKind::Branch => "branch",
        EntityKind::Commit => "commit",
        EntityKind::Uncommitted => "unassigned-area",
        EntityKind::Stack => "stack",
    }
}
