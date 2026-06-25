//! `but branch check <branch> --goal push|pr|handoff`
//!
//! A read-only readiness report for a branch, evaluated against the thing the
//! user is trying to do next (publish, open a review, or hand work off).
//!
//! This command is intentionally report-only: it never fetches, calls a forge,
//! runs CI/hooks, prompts, or mutates anything. It composes state GitButler
//! already computes — branch resolution, local commits, conflicted commits,
//! dirty assignments, and merge cleanliness — into one verdict and a small set
//! of suggested next commands.
//!
//! Text, shell, and JSON output are all rendered from the single
//! [`BranchCheckReport`] struct so they cannot drift.

use bstr::ByteSlice;
use but_core::RepositoryExt;
use but_ctx::Context;
use serde::Serialize;

use crate::{
    CliResult, IdMap,
    args::atoms::{BranchArg, CliIdArg},
    args::branch::BranchCheckGoal,
    command::legacy::workspace_target,
    theme::{self, Paint},
    utils::OutputChannel,
};

/// The JSON schema version for the `branch check` report. Bump only on a
/// breaking change to the JSON contract.
const SCHEMA_VERSION: u8 = 1;

/// The status of an individual check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
enum CheckStatus {
    Ok,
    Warning,
    Blocked,
    Unknown,
}

impl CheckStatus {
    /// Human-readable label used in text output (left column).
    fn label(self) -> &'static str {
        match self {
            CheckStatus::Ok => "ok",
            CheckStatus::Warning => "warning",
            CheckStatus::Blocked => "blocked",
            CheckStatus::Unknown => "unknown",
        }
    }
}

/// The overall verdict for the branch against the goal.
///
/// This mirrors [`CheckStatus`] but is a distinct type because it is computed
/// from the load-bearing checks rather than describing a single check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
enum Verdict {
    Ok,
    Warning,
    Blocked,
    Unknown,
}

impl Verdict {
    fn label(self) -> &'static str {
        match self {
            Verdict::Ok => "ok",
            Verdict::Warning => "warning",
            Verdict::Blocked => "blocked",
            Verdict::Unknown => "unknown",
        }
    }
}

/// Stable machine names for each check. These are part of the JSON contract and
/// must not change even if human labels improve.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
enum CheckName {
    BranchResolves,
    LocalCommits,
    ConflictedCommits,
    MergeWithTarget,
    AssignedDirty,
    UnassignedDirty,
    RemoteFreshness,
}

/// One row of the report.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct BranchCheck {
    name: CheckName,
    status: CheckStatus,
    /// Whether this check participates in the overall verdict.
    load_bearing: bool,
    /// A count associated with the check (e.g. number of conflicted commits),
    /// when meaningful.
    #[serde(skip_serializing_if = "Option::is_none")]
    count: Option<usize>,
    /// CLI IDs (or file paths) relevant to the check, when available. Omitted
    /// from JSON when empty, matching the spec's example shape.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    ids: Vec<String>,
    /// A stable machine reason string, when applicable (e.g. `not_checked`).
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
    /// A human-readable description rendered in text output. Not part of the
    /// stable JSON contract but included for parity/debugging.
    #[serde(skip)]
    description: String,
}

/// The full structured report. Text, shell, and JSON are all derived from this.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct BranchCheckReport {
    schema_version: u8,
    branch: String,
    /// Serialized via [`serialize_goal`] so the JSON contract does not depend on
    /// the `BranchCheckGoal` enum's own serde derive (the orchestrator owns that
    /// type; we only require it to be `clap::ValueEnum + Copy`).
    #[serde(serialize_with = "serialize_goal")]
    goal: BranchCheckGoal,
    verdict: Verdict,
    checks: Vec<BranchCheck>,
    next_commands: Vec<String>,
}

/// Stable machine name for a goal, used in both JSON and text/shell rendering.
fn goal_machine_name(goal: BranchCheckGoal) -> &'static str {
    match goal {
        BranchCheckGoal::Push => "push",
        BranchCheckGoal::Pr => "pr",
        BranchCheckGoal::Handoff => "handoff",
    }
}

fn serialize_goal<S>(goal: &BranchCheckGoal, serializer: S) -> Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    serializer.serialize_str(goal_machine_name(*goal))
}

/// Entry point for `but branch check`.
///
/// Acquires the worktree guard exactly once at the boundary and threads the
/// read permission down to every read-only helper, per repo rules (never
/// acquire a second guard while one is held).
pub fn check(
    ctx: &mut Context,
    out: &mut OutputChannel,
    branch_arg: CliIdArg,
    goal: BranchCheckGoal,
) -> CliResult<()> {
    let report = build_report(ctx, branch_arg, goal)?;

    if let Some(out) = out.for_json() {
        out.write_value(&report)?;
    } else if let Some(out) = out.for_shell() {
        render_shell(&report, out)?;
    } else if let Some(out) = out.for_human() {
        render_human(&report, out)?;
    }

    Ok(())
}

/// Collect every check, apply the goal matrix, and assemble the report.
///
/// A produced report (including `blocked`/`unknown`) is `Ok`; only repository
/// or command errors return `Err`.
fn build_report(
    ctx: &mut Context,
    branch_arg: CliIdArg,
    goal: BranchCheckGoal,
) -> CliResult<BranchCheckReport> {
    // Acquire the single worktree guard for the whole command.
    let guard = ctx.shared_worktree_access();
    let perm = guard.read_permission();

    let id_map = IdMap::new_from_context(ctx, None, perm)?;
    let repo = ctx.repo.get()?;

    // Resolve the branch. Prefer a workspace CLI-ID/branch resolution (which
    // handles ambiguity by erroring with candidates, never prompting), and fall
    // back to treating the raw input as a branch name like `branch show` does.
    // Ambiguous inputs surface as a clear `CliError::BadInput` from the resolver.
    let branch_arg = branch_arg
        .try_resolve_branch(&repo, &id_map)?
        .unwrap_or(BranchArg(branch_arg.0));
    let branch_name = branch_arg.0.clone();

    // The "branch resolves" check is load-bearing for all goals. If the branch
    // does not point at a real ref we still produce a `blocked` report naming
    // the input (rather than a bare command error), per the plan's conservative
    // resolution of the open question.
    let resolved = branch_arg.resolve_branch(&repo);
    let mut checks: Vec<BranchCheck> = Vec::new();

    let branch_head = match &resolved {
        Ok(resolved) => {
            checks.push(BranchCheck {
                name: CheckName::BranchResolves,
                status: CheckStatus::Ok,
                load_bearing: true,
                count: None,
                ids: Vec::new(),
                reason: None,
                description: format!("branch resolves to {branch_name}"),
            });
            Some(resolved.head)
        }
        Err(_) => {
            checks.push(BranchCheck {
                name: CheckName::BranchResolves,
                status: CheckStatus::Blocked,
                load_bearing: true,
                count: None,
                ids: Vec::new(),
                reason: Some("not_found".to_string()),
                description: format!("branch '{branch_name}' could not be resolved"),
            });
            None
        }
    };

    let mut next_commands: Vec<String> = Vec::new();

    if let Some(branch_head) = branch_head {
        // Find the segment in the IdMap that matches this branch, if applied.
        // This gives us local commits, conflicted commits, and their CLI IDs
        // without a second worktree guard.
        let segment_commits = segment_commits_for_branch(&id_map, &repo, &branch_name);

        // --- Local commits (load-bearing, all goals) ---
        let (commit_count, conflicted): (usize, Vec<String>) = match &segment_commits {
            Some(commits) => {
                let conflicted: Vec<String> = commits
                    .iter()
                    .filter(|c| c.has_conflicts)
                    .map(|c| c.short_id.clone())
                    .collect();
                (commits.len(), conflicted)
            }
            None => {
                // Branch isn't applied/in the workspace; fall back to counting
                // commits ahead of the resolved target by walking the graph.
                let count = commits_ahead_count(ctx, perm, &repo, branch_head)?;
                (count, Vec::new())
            }
        };

        if commit_count > 0 {
            checks.push(BranchCheck {
                name: CheckName::LocalCommits,
                status: CheckStatus::Ok,
                load_bearing: true,
                count: Some(commit_count),
                ids: Vec::new(),
                reason: None,
                description: format!(
                    "{commit_count} local commit{}",
                    if commit_count == 1 { "" } else { "s" }
                ),
            });
        } else {
            checks.push(BranchCheck {
                name: CheckName::LocalCommits,
                status: CheckStatus::Blocked,
                load_bearing: true,
                count: Some(0),
                ids: Vec::new(),
                reason: Some("no_local_commits".to_string()),
                description: "no local commits".to_string(),
            });
        }

        // --- Conflicted commits (load-bearing, all goals) ---
        if conflicted.is_empty() {
            checks.push(BranchCheck {
                name: CheckName::ConflictedCommits,
                status: CheckStatus::Ok,
                load_bearing: true,
                count: Some(0),
                ids: Vec::new(),
                reason: None,
                description: "no conflicted commits".to_string(),
            });
        } else {
            checks.push(BranchCheck {
                name: CheckName::ConflictedCommits,
                status: CheckStatus::Blocked,
                load_bearing: true,
                count: Some(conflicted.len()),
                ids: conflicted.clone(),
                reason: None,
                description: format!(
                    "{} conflicted commit{} ({})",
                    conflicted.len(),
                    if conflicted.len() == 1 { "" } else { "s" },
                    conflicted.join(", ")
                ),
            });
            // Suggest resolving the first conflicted commit.
            if let Some(first) = conflicted.first() {
                next_commands.push(format!("but resolve {first}"));
            }
        }

        // --- Merge with last-known base target (load-bearing block/unknown) ---
        let merge_check = compute_merge_check(ctx, perm, &repo, branch_head);
        checks.push(match merge_check {
            Ok(MergeOutcome::Clean { base_name }) => BranchCheck {
                name: CheckName::MergeWithTarget,
                status: CheckStatus::Ok,
                load_bearing: true,
                count: None,
                ids: Vec::new(),
                reason: None,
                description: format!("merges cleanly with last-known {base_name}"),
            },
            Ok(MergeOutcome::Conflicts {
                base_name,
                conflicting_files,
            }) => BranchCheck {
                name: CheckName::MergeWithTarget,
                status: CheckStatus::Blocked,
                load_bearing: true,
                count: Some(conflicting_files.len()),
                ids: conflicting_files.clone(),
                reason: None,
                description: format!(
                    "conflicts with last-known {base_name} ({} file{})",
                    conflicting_files.len(),
                    if conflicting_files.len() == 1 {
                        ""
                    } else {
                        "s"
                    }
                ),
            },
            Err(_) => BranchCheck {
                name: CheckName::MergeWithTarget,
                status: CheckStatus::Unknown,
                load_bearing: true,
                count: None,
                ids: Vec::new(),
                reason: Some("target_unknown".to_string()),
                description: "merge with base target could not be computed".to_string(),
            },
        });

        // --- Dirty assignment checks ---
        // Distinguish dirty changes assigned to THIS branch from unassigned
        // dirty changes, using `branch_ref_bytes` (the source of truth for
        // assignment targeting) and `stack_id`.
        let (assigned_paths, unassigned_paths) =
            classify_dirty_changes(ctx, perm, &resolved_full_ref(&branch_arg));

        // Assigned dirty on the branch: warn for push, block for pr/handoff.
        let assigned_status = match goal {
            BranchCheckGoal::Push => CheckStatus::Warning,
            BranchCheckGoal::Pr | BranchCheckGoal::Handoff => CheckStatus::Blocked,
        };
        if assigned_paths.is_empty() {
            checks.push(BranchCheck {
                name: CheckName::AssignedDirty,
                status: CheckStatus::Ok,
                load_bearing: true,
                count: Some(0),
                ids: Vec::new(),
                reason: None,
                description: "no assigned uncommitted changes".to_string(),
            });
        } else {
            checks.push(BranchCheck {
                name: CheckName::AssignedDirty,
                status: assigned_status,
                load_bearing: true,
                count: Some(assigned_paths.len()),
                ids: assigned_paths.clone(),
                reason: None,
                description: format!(
                    "{} assigned uncommitted file{}",
                    assigned_paths.len(),
                    if assigned_paths.len() == 1 { "" } else { "s" }
                ),
            });
            next_commands.push(format!(
                "but commit {branch_name} -m \"<message>\" --changes <ids>"
            ));
        }

        // Unassigned dirty: ignored (advisory ok) for push/pr, warn for handoff.
        let (unassigned_status, unassigned_load_bearing) = match goal {
            BranchCheckGoal::Push | BranchCheckGoal::Pr => (CheckStatus::Ok, false),
            BranchCheckGoal::Handoff => {
                if unassigned_paths.is_empty() {
                    (CheckStatus::Ok, true)
                } else {
                    (CheckStatus::Warning, true)
                }
            }
        };
        checks.push(BranchCheck {
            name: CheckName::UnassignedDirty,
            status: unassigned_status,
            load_bearing: unassigned_load_bearing,
            count: Some(unassigned_paths.len()),
            ids: unassigned_paths.clone(),
            reason: if matches!(goal, BranchCheckGoal::Push | BranchCheckGoal::Pr) {
                Some("ignored_for_goal".to_string())
            } else {
                None
            },
            description: if unassigned_paths.is_empty() {
                "no unassigned uncommitted changes".to_string()
            } else {
                format!(
                    "{} unassigned uncommitted file{}",
                    unassigned_paths.len(),
                    if unassigned_paths.len() == 1 { "" } else { "s" }
                )
            },
        });
        if matches!(goal, BranchCheckGoal::Handoff) && !unassigned_paths.is_empty() {
            next_commands.push(format!("but rub zz {branch_name}"));
        }
    }

    // --- Remote freshness: always advisory unknown / not_checked. ---
    // Never load-bearing, so it can never force the overall verdict.
    checks.push(BranchCheck {
        name: CheckName::RemoteFreshness,
        status: CheckStatus::Unknown,
        load_bearing: false,
        count: None,
        ids: Vec::new(),
        reason: Some("not_checked".to_string()),
        description: "remote freshness was not checked".to_string(),
    });

    let verdict = compute_verdict(&checks);

    Ok(BranchCheckReport {
        schema_version: SCHEMA_VERSION,
        branch: branch_name,
        goal,
        verdict,
        checks,
        next_commands,
    })
}

/// A lightweight view of a commit on the resolved branch's segment.
struct SegmentCommit {
    short_id: String,
    has_conflicts: bool,
}

/// Find the commits on the segment whose branch name matches `branch_name`,
/// using the `IdMap` so we also get each commit's CLI short ID. Returns `None`
/// if the branch is not applied / not present in the workspace projection.
fn segment_commits_for_branch(
    id_map: &IdMap,
    repo: &gix::Repository,
    branch_name: &str,
) -> Option<Vec<SegmentCommit>> {
    for stack in id_map.stacks() {
        for segment in &stack.segments {
            let matches = segment
                .branch_name()
                .is_some_and(|name| name.to_str_lossy() == branch_name);
            if matches {
                return Some(
                    segment
                        .workspace_commits
                        .iter()
                        .map(|c| SegmentCommit {
                            short_id: c.short_id.clone(),
                            // `StackCommitFlags::from(CommitFlags)` only keeps
                            // Integrated/InWorkspace/ShallowBoundary and drops the
                            // GitButler conflict bit, so the projected flags never
                            // report conflicts. Decode the commit to read its real
                            // conflicted state.
                            has_conflicts: c
                                .inner
                                .attach(repo)
                                .map(|commit| commit.is_conflicted())
                                .unwrap_or(false),
                        })
                        .collect(),
                );
            }
        }
    }
    None
}

/// Count commits ahead of the resolved workspace target for a branch that is
/// not present in the workspace projection (e.g. unapplied or remote-only).
fn commits_ahead_count(
    ctx: &Context,
    perm: &but_core::sync::RepoShared,
    repo: &gix::Repository,
    branch_head: gix::ObjectId,
) -> CliResult<usize> {
    use gix::prelude::ObjectIdExt as _;

    let (merge_base, _) =
        workspace_target::merge_base_with_target_with_perm(ctx, perm, branch_head)?;
    let traversal = branch_head
        .attach(repo)
        .ancestors()
        .with_hidden(Some(merge_base))
        .all()?;

    let mut count = 0usize;
    for info in traversal {
        let _ = info?;
        count += 1;
    }
    Ok(count)
}

/// The result of the non-persisting merge simulation against the last-known
/// base target.
enum MergeOutcome {
    Clean {
        base_name: String,
    },
    Conflicts {
        base_name: String,
        conflicting_files: Vec<String>,
    },
}

/// Simulate merging the branch into the last-known base target without
/// persisting. Names the base target actually used (never "main" unless that's
/// the resolved target). Returns `Err` when the base/merge can't be computed
/// locally, which the caller maps to `unknown`.
fn compute_merge_check(
    ctx: &Context,
    perm: &but_core::sync::RepoShared,
    repo: &gix::Repository,
    branch_head: gix::ObjectId,
) -> anyhow::Result<MergeOutcome> {
    let (merge_base, target) =
        workspace_target::merge_base_with_target_with_perm(ctx, perm, branch_head)?;

    let base_name = target
        .display_name()
        .unwrap_or_else(|| target.oid().to_hex_with_len(7).to_string());

    let merge_repo = ctx.clone_repo_for_merging_non_persisting()?;
    let merge_base_tree_id = repo.find_commit(merge_base)?.tree_id()?.detach();
    let target_tree_id = repo.find_commit(target.oid())?.tree_id()?.detach();
    let branch_tree_id = repo.find_commit(branch_head)?.tree_id()?.detach();

    let merges_cleanly =
        merge_repo.merges_cleanly(merge_base_tree_id, target_tree_id, branch_tree_id)?;

    if merges_cleanly {
        Ok(MergeOutcome::Clean { base_name })
    } else {
        let conflicting_files =
            merge_conflict_paths(repo, merge_base_tree_id, target_tree_id, branch_tree_id)?;
        Ok(MergeOutcome::Conflicts {
            base_name,
            conflicting_files,
        })
    }
}

/// Extract the set of conflicting file paths from a non-persisting merge.
fn merge_conflict_paths(
    repo: &gix::Repository,
    base_tree: gix::ObjectId,
    ours_tree: gix::ObjectId,
    theirs_tree: gix::ObjectId,
) -> anyhow::Result<Vec<String>> {
    let (options, conflict_kind) = repo.merge_options_fail_fast()?;
    let merge_result = repo.merge_trees(
        base_tree,
        ours_tree,
        theirs_tree,
        repo.default_merge_labels(),
        options,
    )?;

    let mut paths = Vec::new();
    if merge_result.has_unresolved_conflicts(conflict_kind) {
        for conflict in merge_result.conflicts.iter() {
            if conflict.is_unresolved(conflict_kind) {
                let path = gix::path::from_bstr(conflict.ours.location())
                    .to_string_lossy()
                    .to_string();
                paths.push(path);
            }
        }
    }
    Ok(paths)
}

/// The resolved local full ref name for the branch (e.g. `refs/heads/<name>`),
/// used to match `branch_ref_bytes` on hunk assignments. Returns `None` for
/// inputs that don't normalize to a local branch ref (e.g. remote branches).
fn resolved_full_ref(branch_arg: &BranchArg) -> Option<gix::refs::FullName> {
    branch_arg.resolve_local_branch_name().ok()
}

/// Classify worktree dirty changes into (assigned-to-this-branch, unassigned).
///
/// - "assigned to this branch": the assignment's `branch_ref_bytes` matches the
///   branch's full ref (the source of truth for assignment targeting).
/// - "unassigned": the assignment has neither a `branch_ref_bytes` nor a
///   `stack_id`.
///
/// Assignments belonging to *other* stacks/branches are intentionally excluded
/// from both buckets. Each bucket is a deduplicated, sorted list of file paths.
fn classify_dirty_changes(
    ctx: &Context,
    perm: &but_core::sync::RepoShared,
    branch_full_ref: &Option<gix::refs::FullName>,
) -> (Vec<String>, Vec<String>) {
    use std::collections::BTreeSet;

    let worktree = match but_api::diff::changes_in_worktree_with_perm(ctx, perm) {
        Ok(worktree) => worktree,
        // A failure to read assignments is not a command error here; treat as no
        // dirty changes so the rest of the report still renders.
        Err(_) => return (Vec::new(), Vec::new()),
    };

    let mut assigned: BTreeSet<String> = BTreeSet::new();
    let mut unassigned: BTreeSet<String> = BTreeSet::new();

    for assignment in &worktree.assignments {
        let is_for_this_branch = match (branch_full_ref, &assignment.branch_ref_bytes) {
            (Some(want), Some(have)) => want == have,
            _ => false,
        };
        let is_unassigned = assignment.branch_ref_bytes.is_none() && assignment.stack_id.is_none();

        if is_for_this_branch {
            assigned.insert(assignment.path.clone());
        } else if is_unassigned {
            unassigned.insert(assignment.path.clone());
        }
    }

    (
        assigned.into_iter().collect(),
        unassigned.into_iter().collect(),
    )
}

/// Compute the overall verdict from the load-bearing checks using the ordering
/// `blocked > unknown > warning > ok`. Advisory (non-load-bearing) checks are
/// ignored.
fn compute_verdict(checks: &[BranchCheck]) -> Verdict {
    let mut verdict = Verdict::Ok;
    for check in checks.iter().filter(|c| c.load_bearing) {
        let candidate = match check.status {
            CheckStatus::Ok => Verdict::Ok,
            CheckStatus::Warning => Verdict::Warning,
            CheckStatus::Blocked => Verdict::Blocked,
            CheckStatus::Unknown => Verdict::Unknown,
        };
        if verdict_rank(candidate) > verdict_rank(verdict) {
            verdict = candidate;
        }
    }
    verdict
}

/// Rank for verdict ordering: `blocked > unknown > warning > ok`.
fn verdict_rank(verdict: Verdict) -> u8 {
    match verdict {
        Verdict::Ok => 0,
        Verdict::Warning => 1,
        Verdict::Unknown => 2,
        Verdict::Blocked => 3,
    }
}

/// Render the human-readable report. Favors a small number of specific next
/// commands over a diagnostic dump.
fn render_human(report: &BranchCheckReport, out: &mut dyn std::fmt::Write) -> anyhow::Result<()> {
    use std::fmt::Write;

    let t = theme::get();
    let mut buf = String::new();

    writeln!(
        buf,
        "{} {}",
        t.important.paint("Branch:"),
        t.local_branch.paint(&report.branch)
    )?;
    writeln!(
        buf,
        "{}   {}",
        t.important.paint("Goal:"),
        goal_machine_name(report.goal)
    )?;
    writeln!(
        buf,
        "{} {}",
        t.important.paint("Verdict:"),
        paint_verdict(report.verdict, report.verdict.label())
    )?;
    writeln!(buf)?;

    writeln!(buf, "{}", t.important.paint("Checks:"))?;
    for check in &report.checks {
        // `ColoredString` aligns on visible width, ignoring escape codes, so the
        // `{:<8}` padding lines up regardless of color.
        writeln!(
            buf,
            "  {:<8} {}",
            paint_status(check.status, check.status.label()),
            check.description
        )?;
    }

    if !report.next_commands.is_empty() {
        writeln!(buf)?;
        writeln!(buf, "{}", t.important.paint("Next:"))?;
        for cmd in &report.next_commands {
            writeln!(buf, "  {}", t.hint.paint(cmd))?;
        }
    }

    out.write_str(&buf)?;
    Ok(())
}

/// Render a terse shell-friendly report: one `name status` pair per line, plus
/// a `verdict` line. Designed to be grep/awk-friendly and stable.
fn render_shell(report: &BranchCheckReport, out: &mut dyn std::fmt::Write) -> anyhow::Result<()> {
    use std::fmt::Write;

    let mut buf = String::new();
    writeln!(buf, "branch\t{}", report.branch)?;
    writeln!(buf, "goal\t{}", goal_machine_name(report.goal))?;
    writeln!(buf, "verdict\t{}", report.verdict.label())?;
    for check in &report.checks {
        let name = serde_json::to_value(check.name)
            .ok()
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_default();
        writeln!(buf, "check\t{name}\t{}", check.status.label())?;
    }
    for cmd in &report.next_commands {
        writeln!(buf, "next\t{cmd}")?;
    }
    out.write_str(&buf)?;
    Ok(())
}

fn paint_status(status: CheckStatus, text: &str) -> colored::ColoredString {
    let t = theme::get();
    match status {
        CheckStatus::Ok => t.success.paint(text),
        CheckStatus::Warning => t.attention.paint(text),
        CheckStatus::Blocked => t.error.paint(text),
        CheckStatus::Unknown => t.hint.paint(text),
    }
}

fn paint_verdict(verdict: Verdict, text: &str) -> colored::ColoredString {
    let t = theme::get();
    match verdict {
        Verdict::Ok => t.success.paint(text),
        Verdict::Warning => t.attention.paint(text),
        Verdict::Blocked => t.error.paint(text),
        Verdict::Unknown => t.hint.paint(text),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(status: CheckStatus, load_bearing: bool) -> BranchCheck {
        BranchCheck {
            name: CheckName::LocalCommits,
            status,
            load_bearing,
            count: None,
            ids: Vec::new(),
            reason: None,
            description: String::new(),
        }
    }

    #[test]
    fn verdict_ordering_is_blocked_unknown_warning_ok() {
        // blocked beats everything
        let checks = vec![
            check(CheckStatus::Warning, true),
            check(CheckStatus::Unknown, true),
            check(CheckStatus::Blocked, true),
            check(CheckStatus::Ok, true),
        ];
        assert_eq!(compute_verdict(&checks), Verdict::Blocked);

        // unknown beats warning and ok
        let checks = vec![
            check(CheckStatus::Warning, true),
            check(CheckStatus::Unknown, true),
            check(CheckStatus::Ok, true),
        ];
        assert_eq!(compute_verdict(&checks), Verdict::Unknown);

        // warning beats ok
        let checks = vec![
            check(CheckStatus::Warning, true),
            check(CheckStatus::Ok, true),
        ];
        assert_eq!(compute_verdict(&checks), Verdict::Warning);

        // all ok
        let checks = vec![check(CheckStatus::Ok, true)];
        assert_eq!(compute_verdict(&checks), Verdict::Ok);
    }

    #[test]
    fn advisory_unknown_never_forces_verdict() {
        // A non-load-bearing unknown (like remote freshness) must not change an
        // otherwise-ok verdict.
        let checks = vec![
            check(CheckStatus::Ok, true),
            check(CheckStatus::Unknown, false),
        ];
        assert_eq!(compute_verdict(&checks), Verdict::Ok);
    }
}
