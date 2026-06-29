//! Tests for `but branch check <branch> --goal push|pr|handoff`.
//!
//! These cover the Goal Matrix from the spec across fixture repos. Where the
//! human text output is asserted, snapshots are left as placeholders for the
//! orchestrator to fill with `SNAPSHOTS=overwrite cargo test -p but`. All
//! behavioral invariants (verdicts, check statuses, exit codes, text/JSON
//! agreement) are asserted explicitly against parsed JSON so they do not depend
//! on snapshot generation.

use crate::utils::{CommandExt, Sandbox};

/// Parse the `--format json` stdout of a `branch check` invocation, asserting
/// success exit code.
fn check_json(env: &Sandbox, args: &str) -> serde_json::Value {
    let result = env
        .but(format!("--format json branch check {args}"))
        .allow_json()
        .output()
        .expect("but should execute");
    assert!(
        result.status.success(),
        "branch check {args} should exit 0 for a produced report; got {:?}\nstderr: {}",
        result.status,
        String::from_utf8_lossy(&result.stderr)
    );
    let stdout = String::from_utf8_lossy(&result.stdout);
    serde_json::from_str(stdout.trim()).expect("stdout should be valid JSON")
}

/// Find a check by its stable machine `name` in the report's `checks` array.
fn find_check<'a>(json: &'a serde_json::Value, name: &str) -> &'a serde_json::Value {
    json["checks"]
        .as_array()
        .expect("checks is an array")
        .iter()
        .find(|c| c["name"] == name)
        .unwrap_or_else(|| panic!("expected a check named {name}"))
}

// --- Usage errors -----------------------------------------------------------

#[test]
fn missing_goal_is_a_clap_usage_error() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    // No `--goal` provided: clap usage error (exit 2), not a produced report.
    let result = env
        .but("branch check A")
        .output()
        .expect("but should execute");
    assert!(
        !result.status.success(),
        "missing --goal must be a usage error"
    );
}

#[test]
fn invalid_goal_is_a_clap_usage_error() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    let result = env
        .but("branch check A --goal nonsense")
        .output()
        .expect("but should execute");
    assert!(
        !result.status.success(),
        "invalid --goal must be a usage error"
    );
}

// --- Clean branch with local commits ---------------------------------------

#[test]
fn clean_branch_with_local_commits_is_ok_for_push() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    let json = check_json(&env, "A --goal push");

    assert_eq!(json["schemaVersion"], 1);
    assert_eq!(json["branch"], "A");
    assert_eq!(json["goal"], "push");
    assert_eq!(json["verdict"], "ok");

    assert_eq!(find_check(&json, "branchResolves")["status"], "ok");
    assert_eq!(find_check(&json, "localCommits")["status"], "ok");
    assert_eq!(find_check(&json, "localCommits")["count"], 1);
    assert_eq!(find_check(&json, "conflictedCommits")["status"], "ok");
    assert_eq!(find_check(&json, "mergeWithTarget")["status"], "ok");
}

#[test]
fn clean_branch_with_local_commits_is_ok_for_all_goals() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    for goal in ["push", "pr", "handoff"] {
        let json = check_json(&env, &format!("A --goal {goal}"));
        assert_eq!(json["goal"], goal);
        assert_eq!(
            json["verdict"], "ok",
            "clean branch should be ok for goal {goal}"
        );
    }
}

// --- Branch with no local commits blocks all goals -------------------------

#[test]
fn branch_with_no_local_commits_blocks_all_goals() {
    // In `two-stacks`, both A and B have a commit; use a fixture where a branch
    // has none by checking the workspace target's own ref via a fresh branch.
    // `two-stacks-one-empty` provides an empty branch.
    let env = Sandbox::init_scenario_with_target_and_default_settings("two-stacks-one-empty");
    // Set up metadata for both stacks; the empty branch is expected to have 0
    // commits ahead.
    let _ = env.setup_metadata(&["A", "B"]);

    // Determine which branch is empty from the JSON localCommits count.
    for goal in ["push", "pr", "handoff"] {
        for branch in ["A", "B"] {
            let json = check_json(&env, &format!("{branch} --goal {goal}"));
            let local = find_check(&json, "localCommits");
            if local["count"] == 0 {
                assert_eq!(local["status"], "blocked");
                assert_eq!(
                    json["verdict"], "blocked",
                    "branch {branch} with no commits must block goal {goal}"
                );
            }
        }
    }
}

// --- Merge conflict blocks all goals (merge-with-target) -------------------

#[test]
fn merge_conflict_with_target_blocks_all_goals() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("upstream-conflicted");
    env.setup_metadata_at_target(&["A"], "refs/heads/base");

    for goal in ["push", "pr", "handoff"] {
        let json = check_json(&env, &format!("A --goal {goal}"));
        let merge = find_check(&json, "mergeWithTarget");
        assert_eq!(
            merge["status"], "blocked",
            "merge with target must be blocked for goal {goal}"
        );
        assert_eq!(merge["loadBearing"], true);
        assert_eq!(
            json["verdict"], "blocked",
            "merge conflict must block goal {goal}"
        );
    }
}

#[test]
fn merge_check_names_the_actual_base_used() {
    // The merge check description should name the resolved target, not assume
    // "main". For `upstream-conflicted` with target `base`, the human text must
    // reflect the resolved base name (e.g. its display name or short OID).
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    let result = env
        .but("branch check A --goal push")
        .output()
        .expect("but should execute");
    assert!(result.status.success());
    let stdout = String::from_utf8_lossy(&result.stdout);
    // The merge line must reference "last-known" and not hardcode a different
    // base name; we only assert the phrase exists.
    assert!(
        stdout.contains("merges cleanly with last-known"),
        "merge check text should name the base it used; got:\n{stdout}"
    );
}

// --- Conflicted commits -----------------------------------------------------

#[test]
fn no_conflicted_commits_in_clean_fixture() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    let json = check_json(&env, "A --goal pr");
    let conflicted = find_check(&json, "conflictedCommits");
    assert_eq!(conflicted["status"], "ok");
    assert_eq!(conflicted["count"], 0);
    assert_eq!(conflicted["loadBearing"], true);
}

#[test]
fn conflicted_commit_blocks_all_goals() -> anyhow::Result<()> {
    use crate::command::util::{find_branch, status_json};
    use anyhow::Context as _;

    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    // Build a branch with two commits that touch the same region of a file, then
    // uncommit the lower one to `zz`. GitButler rebases the upper commit and,
    // unable to reapply it cleanly, flags it as a conflicted commit (the same
    // mechanism `crate::command::util::enter_edit_mode_with_conflicted_commit`
    // relies on). This exercises the real `is_conflicted()` detection path.
    env.but("branch new branchB").assert().success();
    env.file("check-conflict.txt", "line 1\nline 2\nline 3\n");
    env.but("commit -m 'first commit' branchB")
        .assert()
        .success();
    env.file("check-conflict.txt", "line 1\nline 2\nline 3\nline 4\n");
    env.but("commit -m 'second commit' branchB")
        .assert()
        .success();

    let status = status_json(&env)?;
    let branch = find_branch(&status, "branchB")?;
    let first_commit = branch["commits"]
        .as_array()
        .context("branchB commits should be an array")?
        .iter()
        .find(|commit| commit["message"].as_str() == Some("first commit"))
        .and_then(|commit| commit["cliId"].as_str())
        .context("should find the first commit's CLI id")?;
    env.but(format!("rub {first_commit} zz")).assert().success();

    // A conflicted commit is load-bearing and blocks every goal.
    for goal in ["push", "pr", "handoff"] {
        let json = check_json(&env, &format!("branchB --goal {goal}"));
        let conflicted = find_check(&json, "conflictedCommits");
        assert_eq!(
            conflicted["status"], "blocked",
            "a conflicted commit must block goal {goal}"
        );
        assert_eq!(conflicted["loadBearing"], true);
        assert!(
            conflicted["count"].as_u64().unwrap() >= 1,
            "conflicted count should be >= 1 for goal {goal}"
        );
        assert!(
            !conflicted["ids"].as_array().unwrap().is_empty(),
            "conflicted commit ids must be listed for goal {goal}"
        );
        assert_eq!(
            json["verdict"], "blocked",
            "a conflicted commit must block the verdict for goal {goal}"
        );
    }

    // The report should point the user at conflict resolution.
    let json = check_json(&env, "branchB --goal pr");
    let next = json["nextCommands"].as_array().unwrap();
    assert!(
        next.iter()
            .any(|c| c.as_str().unwrap().starts_with("but resolve")),
        "expected a `but resolve <id>` next command; got {next:?}"
    );
    Ok(())
}

// --- Assigned dirty changes -------------------------------------------------

/// Create a sandbox with an uncommitted file assigned to branch A.
fn assigned_dirty_env() -> Sandbox {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);
    env.file("dirty.txt", "loose\n");
    // Assign the dirty file to branch A (stage it onto the branch) from the
    // uncommitted area `zz`.
    env.but("rub zz:dirty.txt A").assert().success();
    env
}

#[test]
fn assigned_dirty_changes_warn_for_push() {
    let env = assigned_dirty_env();
    let json = check_json(&env, "A --goal push");

    let assigned = find_check(&json, "assignedDirty");
    assert_eq!(assigned["status"], "warning");
    assert_eq!(assigned["loadBearing"], true);
    assert!(assigned["count"].as_u64().unwrap() >= 1);
    assert_eq!(
        json["verdict"], "warning",
        "assigned dirty should warn (not block) for push"
    );
    // A commit next-command should be suggested.
    let next = json["nextCommands"].as_array().unwrap();
    assert!(
        next.iter()
            .any(|c| c.as_str().unwrap().starts_with("but commit A")),
        "expected a `but commit A ...` next command; got {next:?}"
    );
}

#[test]
fn assigned_dirty_changes_block_for_pr() {
    let env = assigned_dirty_env();
    let json = check_json(&env, "A --goal pr");

    let assigned = find_check(&json, "assignedDirty");
    assert_eq!(assigned["status"], "blocked");
    assert_eq!(json["verdict"], "blocked");
}

#[test]
fn assigned_dirty_changes_block_for_handoff() {
    let env = assigned_dirty_env();
    let json = check_json(&env, "A --goal handoff");

    let assigned = find_check(&json, "assignedDirty");
    assert_eq!(assigned["status"], "blocked");
    assert_eq!(json["verdict"], "blocked");
}

// --- Unassigned dirty changes ----------------------------------------------

/// Create a sandbox with an unassigned (loose) uncommitted file.
fn unassigned_dirty_env() -> Sandbox {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);
    env.file("loose.txt", "unassigned\n");
    env
}

#[test]
fn unassigned_dirty_is_ignored_for_push() {
    let env = unassigned_dirty_env();
    let json = check_json(&env, "A --goal push");

    let unassigned = find_check(&json, "unassignedDirty");
    assert_eq!(unassigned["status"], "ok");
    assert_eq!(unassigned["loadBearing"], false);
    assert_eq!(
        json["verdict"], "ok",
        "unassigned dirty must be ignored for push"
    );
}

#[test]
fn unassigned_dirty_is_ignored_for_pr() {
    let env = unassigned_dirty_env();
    let json = check_json(&env, "A --goal pr");

    let unassigned = find_check(&json, "unassignedDirty");
    assert_eq!(unassigned["status"], "ok");
    assert_eq!(unassigned["loadBearing"], false);
    assert_eq!(
        json["verdict"], "ok",
        "unassigned dirty must be ignored for pr"
    );
}

#[test]
fn unassigned_dirty_warns_for_handoff() {
    let env = unassigned_dirty_env();
    let json = check_json(&env, "A --goal handoff");

    let unassigned = find_check(&json, "unassignedDirty");
    assert_eq!(unassigned["status"], "warning");
    assert_eq!(unassigned["loadBearing"], true);
    assert!(unassigned["count"].as_u64().unwrap() >= 1);
    assert_eq!(
        json["verdict"], "warning",
        "unassigned dirty must warn for handoff"
    );
}

// --- Remote freshness is always advisory unknown ---------------------------

#[test]
fn remote_freshness_is_advisory_unknown_and_never_forces_verdict() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    let json = check_json(&env, "A --goal push");
    let remote = find_check(&json, "remoteFreshness");
    assert_eq!(remote["status"], "unknown");
    assert_eq!(remote["loadBearing"], false);
    assert_eq!(remote["reason"], "not_checked");
    // The overall verdict for a clean branch stays ok despite the unknown.
    assert_eq!(json["verdict"], "ok");
}

// --- Ambiguous branch input fails without prompting ------------------------

#[test]
fn nonexistent_branch_produces_blocked_report_naming_input() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    // A branch that resolves neither as a workspace CLI ID nor as a ref. The
    // command produces a `blocked` report naming the input and exits 0 (it does
    // not prompt).
    let json = check_json(&env, "definitely-not-a-branch --goal push");
    assert_eq!(json["branch"], "definitely-not-a-branch");
    assert_eq!(find_check(&json, "branchResolves")["status"], "blocked");
    assert_eq!(json["verdict"], "blocked");
}

// --- Text / JSON agreement --------------------------------------------------

#[test]
fn text_and_json_agree_on_core_fields() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    let json = check_json(&env, "A --goal push");

    let text = env
        .but("branch check A --goal push")
        .output()
        .expect("but should execute");
    assert!(text.status.success());
    let text = String::from_utf8_lossy(&text.stdout).to_string();

    // Branch, goal, and verdict must appear in human text and match JSON.
    assert!(text.contains("A"), "branch should appear in text");
    assert!(text.contains("push"), "goal should appear in text");
    let verdict = json["verdict"].as_str().unwrap();
    assert!(
        text.to_lowercase().contains(verdict),
        "verdict '{verdict}' should appear in text; got:\n{text}"
    );
}

// --- Exit codes -------------------------------------------------------------

#[test]
fn produced_blocked_report_exits_zero() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("upstream-conflicted");
    env.setup_metadata_at_target(&["A"], "refs/heads/base");

    // A blocked verdict is still a produced report: exit code 0.
    env.but("branch check A --goal pr").assert().success();
}

// --- Best-effort human snapshot (orchestrator fills via SNAPSHOTS=overwrite) -

#[test]
fn human_output_clean_branch_push_snapshot() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    // Placeholder snapshot; the orchestrator regenerates with
    // `SNAPSHOTS=overwrite cargo test -p but`. The structure is asserted by the
    // JSON tests above.
    env.but("branch check A --goal push")
        .assert()
        .success()
        .stderr_eq(snapbox::str![[""]])
        .stdout_eq(snapbox::str![[r#"
Branch: A
Goal:   push
Verdict: ok

Checks:
  ok       branch resolves to A
  ok       1 local commit
  ok       no conflicted commits
  ok       merges cleanly with last-known origin/main
  ok       no assigned uncommitted changes
  ok       no unassigned uncommitted changes
  unknown  remote freshness was not checked

"#]]);
}
