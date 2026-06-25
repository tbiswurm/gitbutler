//! Dry-run preview model and renderers for `but rub --dry-run`.
//!
//! A [`RubDryRunReport`] is the single source of truth for both the
//! human-readable preview and the machine-readable JSON. Building both outputs
//! from the same struct guarantees they cannot drift in operation name, source,
//! target, rewrite status, or commit mappings.
//!
//! History-rewrite routes populate `replaced_commits` from the real projected
//! `WorkspaceState::replaced_commits` returned by the `DryRun::Yes` APIs.
//! Assignment-only routes leave it empty (and the JSON omits the field).

use std::collections::BTreeMap;
use std::fmt::Write as _;

use serde::Serialize;

use crate::theme::{self, Paint};
use crate::utils::{OutputChannel, shorten_hex_object_id, split_short_id};

/// The schema version emitted in the JSON output. Bump on any breaking change.
const SCHEMA_VERSION: u8 = 1;

/// Whether a route rewrites commit history or only moves hunk assignments.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum RubOperationKind {
    /// The route rebases/rewrites commits (amend, squash, move, uncommit, ...).
    HistoryRewrite,
    /// The route only changes hunk assignments; no history is rewritten.
    Assignment,
}

/// A resolved source or target of a `rub` operation, described in
/// product-friendly terms for the preview.
///
/// `cli_id` is the user-facing short id (or branch/stack identifier) the user
/// typed. The remaining fields are populated as available for the entity kind;
/// `None` fields are omitted from JSON.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RubEntity {
    /// The short CLI id (or full identifier) the user referenced, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) cli_id: Option<String>,
    /// The product-language kind: `commit`, `branch`, `stack`, `hunk`,
    /// `committedFile`, or `uncommitted`.
    pub(crate) kind: String,
    /// The full commit object id, when this entity is or points at a commit.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) commit_id: Option<String>,
    /// The branch name, when this entity is a branch.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) branch: Option<String>,
    /// The stack id, when this entity is a stack.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) stack_id: Option<String>,
    /// The file path, when this entity is a file or committed file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) path: Option<String>,
    /// A short human-readable description of the entity (not serialized; used
    /// only for human rendering).
    #[serde(skip)]
    pub(crate) description: String,
}

/// A full preview of what `but rub <source> <target>` would do.
///
/// Renders to human text via [`Self::render_human`] and to JSON via its
/// [`Serialize`] impl; both derive from these same fields.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RubDryRunReport {
    /// JSON schema version. Always [`SCHEMA_VERSION`].
    pub(crate) schema_version: u8,
    /// Always `true` for a dry run.
    pub(crate) dry_run: bool,
    /// The product-language operation name, e.g. `squash`, `amendCommit`.
    pub(crate) operation: &'static str,
    /// Whether the route rewrites history or only reassigns hunks.
    pub(crate) operation_kind: RubOperationKind,
    /// The resolved source entity.
    pub(crate) source: RubEntity,
    /// The resolved target entity.
    pub(crate) target: RubEntity,
    /// `true` for history-rewrite routes, `false` for assignment-only routes.
    pub(crate) rewrites_history: bool,
    /// Real projected `old_id -> new_id` rewrites for history-rewrite routes.
    /// Omitted from JSON (and not rendered) when empty.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) replaced_commits: BTreeMap<String, String>,
    /// A one-line, human-only summary of the effect (not serialized).
    #[serde(skip)]
    pub(crate) effect: String,
}

impl RubDryRunReport {
    /// Construct a report for a history-rewrite route, using the real projected
    /// `replaced_commits` mapping from the `DryRun::Yes` API result.
    pub(crate) fn history_rewrite(
        operation: &'static str,
        source: RubEntity,
        target: RubEntity,
        effect: String,
        replaced_commits: BTreeMap<gix::ObjectId, gix::ObjectId>,
    ) -> Self {
        let replaced_commits = replaced_commits
            .into_iter()
            .map(|(old, new)| (old.to_string(), new.to_string()))
            .collect();
        RubDryRunReport {
            schema_version: SCHEMA_VERSION,
            dry_run: true,
            operation,
            operation_kind: RubOperationKind::HistoryRewrite,
            source,
            target,
            rewrites_history: true,
            replaced_commits,
            effect,
        }
    }

    /// Construct a report for an assignment-only route. No commit mapping is
    /// produced and `replacedCommits` is omitted from JSON.
    pub(crate) fn assignment(
        operation: &'static str,
        source: RubEntity,
        target: RubEntity,
        effect: String,
    ) -> Self {
        RubDryRunReport {
            schema_version: SCHEMA_VERSION,
            dry_run: true,
            operation,
            operation_kind: RubOperationKind::Assignment,
            source,
            target,
            rewrites_history: false,
            replaced_commits: BTreeMap::new(),
            effect,
        }
    }

    /// Render the human/shell preview text. Hashes are shortened against `repo`.
    fn render_human(&self, repo: &gix::Repository) -> String {
        let t = theme::get();
        let mut s = String::new();

        let _ = writeln!(s, "Plan: {}", plan_label(self.operation));
        let _ = writeln!(s);
        let _ = writeln!(s, "Source: {}", self.source.render_human(repo));
        let _ = writeln!(s, "Target: {}", self.target.render_human(repo));
        let _ = writeln!(s);
        let _ = writeln!(s, "Effect:");
        let _ = writeln!(s, "  {}", self.effect);

        if self.rewrites_history {
            let _ = writeln!(s);
            let _ = writeln!(s, "Resulting commits:");
            if self.replaced_commits.is_empty() {
                let _ = writeln!(s, "  (no commits affected)");
            } else {
                for (old, new) in &self.replaced_commits {
                    let old_short = shorten_hex_object_id(repo, old);
                    let new_short = shorten_hex_object_id(repo, new);
                    let _ = writeln!(
                        s,
                        "  {}  ->  {}",
                        t.commit_id.paint(&old_short),
                        t.commit_id.paint(&new_short),
                    );
                }
            }
        }

        s
    }
}

/// Render a batch of dry-run reports as a SINGLE document.
///
/// JSON: a single object for one source (matching the spec's single-source
/// shape), or a JSON array for multiple sources — never concatenated top-level
/// objects, so an agent can parse the whole stdout with one `serde_json` call.
/// Human/shell: each plan in source order, separated by a blank line.
pub(crate) fn render_reports(
    out: &mut OutputChannel,
    repo: &gix::Repository,
    reports: &[RubDryRunReport],
) -> anyhow::Result<()> {
    if out.for_json().is_some() {
        // Serialize from the same structs so human/JSON cannot drift.
        if let Some(json_out) = out.for_json() {
            match reports {
                [only] => json_out.write_value(only)?,
                many => json_out.write_value(many)?,
            }
        }
    } else if out.for_human_or_shell().is_some() {
        let mut text = String::new();
        for (i, report) in reports.iter().enumerate() {
            if i > 0 {
                text.push('\n');
            }
            text.push_str(&report.render_human(repo));
        }
        if let Some(human) = out.for_human_or_shell() {
            human.write_str(&text)?;
        }
    }
    Ok(())
}

impl RubEntity {
    /// A short, uncolored label for embedding inside `effect` sentences, e.g.
    /// `[feature/login]`, `commit a1b2c3`, or `the uncommitted area`.
    pub(crate) fn short_label(&self) -> String {
        if let Some(branch) = &self.branch {
            format!("[{branch}]")
        } else if let Some(commit_id) = &self.commit_id {
            let short: String = commit_id.chars().take(7).collect();
            format!("commit {short}")
        } else if let Some(path) = &self.path {
            path.clone()
        } else if !self.description.is_empty() {
            self.description.clone()
        } else {
            self.kind.clone()
        }
    }

    /// Render an entity for the `Source:`/`Target:` lines, shortening any
    /// commit hash against `repo`.
    fn render_human(&self, repo: &gix::Repository) -> String {
        let t = theme::get();
        let mut parts: Vec<String> = Vec::new();
        if let Some(cli_id) = &self.cli_id {
            let (lead, rest) = split_short_id(cli_id, 2);
            parts.push(format!("{}{}", t.cli_id.paint(lead), t.cli_id.paint(rest)));
        }
        if let Some(commit_id) = &self.commit_id {
            let short = shorten_hex_object_id(repo, commit_id);
            parts.push(t.commit_id.paint(&short).to_string());
        }
        if let Some(branch) = &self.branch {
            parts.push(t.local_branch.paint(format!("[{branch}]")).to_string());
        }
        if let Some(path) = &self.path {
            parts.push(path.clone());
        }
        if !self.description.is_empty() {
            parts.push(self.description.clone());
        }
        if parts.is_empty() {
            self.kind.clone()
        } else {
            parts.join("  ")
        }
    }
}

/// Map a product-language operation name to a friendly `Plan:` label.
fn plan_label(operation: &str) -> &str {
    match operation {
        "squash" => "squash commits",
        "amendCommit" => "amend commit",
        "moveCommit" => "move commit",
        "uncommit" => "uncommit",
        "moveCommittedFile" => "move committed file",
        "assignHunks" => "assign hunks",
        "unassignHunks" => "unassign hunks",
        "reassignStack" => "reassign stack",
        other => other,
    }
}
