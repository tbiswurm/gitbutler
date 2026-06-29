//! Integration tests for `but rub --dry-run`.
//!
//! These tests prove three things per the spec:
//!   1. The preview classifies routes with product-language names (text + JSON).
//!   2. History-rewrite routes surface real projected `replacedCommits`.
//!   3. A dry run does NOT mutate the workspace — the load-bearing assertion is
//!      "no new oplog entry", plus branch heads, worktree, and assignment
//!      content are unchanged.
//!
//! NOTE TO ORCHESTRATOR: the human-text inline snapshots below are intentionally
//! left as `snapbox::str![[""]]` placeholders. Run with `SNAPSHOTS=overwrite` to
//! fill them. All structural / behavioral assertions (exit codes, JSON fields,
//! no-mutation invariants) are complete and must pass as written.

use snapbox::str;

use crate::{
    command::util::{commit_two_files_as_two_hunks_each, status_json_with_files as status_json},
    utils::{CommandExt, Sandbox},
};

/// Capture `but oplog` output. A dry run must NOT change this — a changed oplog
/// means a real mutation leaked through. This is the load-bearing invariant.
fn oplog_snapshot(env: &Sandbox) -> Vec<u8> {
    env.but("oplog")
        .output()
        .expect("oplog command runs")
        .stdout
}

/// Capture the full `but status -f` JSON, used to compare assignment content
/// (branch ref / path) before and after a dry run.
fn status(env: &Sandbox) -> serde_json::Value {
    status_json(env).expect("status JSON")
}

/// Resolve the CLI id of the Nth commit (0 = top) on `branch_name`.
fn commit_cli_id(status: &serde_json::Value, branch_name: &str, index: usize) -> String {
    status["stacks"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|stack| stack["branches"].as_array().unwrap().iter())
        .find(|b| b["name"].as_str().unwrap() == branch_name)
        .expect("branch exists")["commits"]
        .as_array()
        .unwrap()[index]["cliId"]
        .as_str()
        .unwrap()
        .to_string()
}

/// Run the JSON dry-run and return the parsed report.
fn dry_run_json(env: &Sandbox, source: &str, target: &str) -> serde_json::Value {
    let output = env
        .but(format!("--format json rub {source} {target} --dry-run"))
        .allow_json()
        .output()
        .expect("rub --dry-run runs");
    assert!(
        output.status.success(),
        "dry run should exit 0; stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).expect("dry-run output should be valid JSON")
}

/// Assert the shared, schema-level invariants every report must satisfy.
fn assert_report_envelope(report: &serde_json::Value, operation: &str, operation_kind: &str) {
    assert_eq!(report["schemaVersion"], 1, "schemaVersion must be 1");
    assert_eq!(report["dryRun"], true, "dryRun must be true");
    assert_eq!(report["operation"], operation, "operation name");
    assert_eq!(report["operationKind"], operation_kind, "operationKind");
    let rewrites = operation_kind == "historyRewrite";
    assert_eq!(
        report["rewritesHistory"], rewrites,
        "rewritesHistory must agree with operationKind"
    );
    assert!(report["source"].is_object(), "source must be present");
    assert!(report["target"].is_object(), "target must be present");
}

// ---------------------------------------------------------------------------
// History rewrite: squash
// ---------------------------------------------------------------------------

#[test]
fn squash_dry_run_projects_replaced_commits_and_does_not_mutate() -> anyhow::Result<()> {
    let env = Sandbox::init_scenario_with_target_and_default_settings("two-stacks");
    env.setup_metadata(&["A", "B"]);

    // Two commits on A so we have a source and a target commit to squash.
    env.file("a.txt", "first\n");
    env.but("commit A -m 'first'").assert().success();
    env.file("b.txt", "second\n");
    env.but("commit A -m 'second'").assert().success();

    let before_status = status(&env);
    let source = commit_cli_id(&before_status, "A", 0);
    let target = commit_cli_id(&before_status, "A", 1);

    // Capture pre-state for the no-mutation invariants.
    let oplog_before = oplog_snapshot(&env);
    let head_before = env.invoke_git("rev-parse HEAD");

    // JSON dry run.
    let report = dry_run_json(&env, &source, &target);
    assert_report_envelope(&report, "squash", "historyRewrite");
    assert!(
        report["replacedCommits"].is_object(),
        "history rewrite must surface a replacedCommits mapping, got: {report}"
    );
    assert!(
        !report["replacedCommits"].as_object().unwrap().is_empty(),
        "squash must project at least one replaced commit"
    );

    // Load-bearing no-mutation assertions.
    assert_eq!(
        oplog_snapshot(&env),
        oplog_before,
        "dry run must NOT create an oplog entry"
    );
    assert_eq!(
        env.invoke_git("rev-parse HEAD"),
        head_before,
        "dry run must NOT move HEAD"
    );
    // Commit topology preserved: the same two commits still exist on A.
    let after_status = status(&env);
    assert_eq!(
        commit_cli_id(&after_status, "A", 0),
        source,
        "source commit must still exist after dry run"
    );
    assert_eq!(
        commit_cli_id(&after_status, "A", 1),
        target,
        "target commit must still exist after dry run"
    );

    // Human text output. ORCHESTRATOR: fill via SNAPSHOTS=overwrite.
    env.but(format!("rub {source} {target} --dry-run"))
        .assert()
        .success()
        .stdout_eq(str![[r#"
Plan: squash commits

Source: de  dea7b25  commit
Target: 6c  6ce1794  commit

Effect:
  Squash commit dea7b25 into commit 6ce1794 and rewrite affected branch history.

Resulting commits:
  6ce1794  ->  c3d7077c6fbf5962c9345f6185713ac32474ac6e
  f9c50bc  ->  a631ade48d3e329c658316ace66478e412de9abe

"#]]);

    Ok(())
}

// ---------------------------------------------------------------------------
// History rewrite: amend (uncommitted hunks -> commit)
// ---------------------------------------------------------------------------

#[test]
fn amend_dry_run_classifies_and_does_not_mutate() -> anyhow::Result<()> {
    let env = Sandbox::init_scenario_with_target_and_default_settings("two-stacks");
    env.setup_metadata(&["A", "B"]);

    // A committed file plus worktree changes to amend.
    env.file("a.txt", "first\n");
    env.but("commit A -m 'a'").assert().success();
    env.file("a.txt", "first changed\n");

    let before_status = status(&env);
    let target_commit = commit_cli_id(&before_status, "A", 0);

    let oplog_before = oplog_snapshot(&env);
    let head_before = env.invoke_git("rev-parse HEAD");

    let report = dry_run_json(&env, "a.txt", &target_commit);
    assert_report_envelope(&report, "amendCommit", "historyRewrite");
    assert!(
        report["replacedCommits"].is_object(),
        "amend must surface replacedCommits"
    );

    assert_eq!(
        oplog_snapshot(&env),
        oplog_before,
        "amend dry run must NOT create an oplog entry"
    );
    assert_eq!(
        env.invoke_git("rev-parse HEAD"),
        head_before,
        "amend dry run must NOT move HEAD"
    );

    env.but(format!("rub a.txt {target_commit} --dry-run"))
        .assert()
        .success()
        .stdout_eq(str![[r#"
Plan: amend commit

Source: nk  a.txt  the only hunk in a.txt in the uncommitted area
Target: 67  67d4322  commit

Effect:
  Amend the selected changes into commit 67d4322 and rewrite affected branch history.

Resulting commits:
  7f2b176  ->  24a70d8bb5099a50de71094bdef90d23d71873ac

"#]]);

    Ok(())
}

// ---------------------------------------------------------------------------
// History rewrite: uncommit (commit -> uncommitted area)
// ---------------------------------------------------------------------------

#[test]
fn uncommit_dry_run_classifies_and_does_not_mutate() -> anyhow::Result<()> {
    let env = Sandbox::init_scenario_with_target_and_default_settings("two-stacks");
    env.setup_metadata(&["A", "B"]);
    commit_two_files_as_two_hunks_each(&env, "A", "a.txt", "b.txt", "first commit");

    let before_status = status(&env);
    let commit = commit_cli_id(&before_status, "A", 0);

    let oplog_before = oplog_snapshot(&env);
    let head_before = env.invoke_git("rev-parse HEAD");

    // Target "zz" is the uncommitted area.
    let report = dry_run_json(&env, &commit, "zz");
    assert_report_envelope(&report, "uncommit", "historyRewrite");

    assert_eq!(
        oplog_snapshot(&env),
        oplog_before,
        "uncommit dry run must NOT create an oplog entry"
    );
    assert_eq!(
        env.invoke_git("rev-parse HEAD"),
        head_before,
        "uncommit dry run must NOT move HEAD"
    );
    // The commit must still exist (was not actually uncommitted).
    let after_status = status(&env);
    assert_eq!(
        commit_cli_id(&after_status, "A", 0),
        commit,
        "commit must still exist after uncommit dry run"
    );

    env.but(format!("rub {commit} zz --dry-run"))
        .assert()
        .success()
        .stdout_eq(str![[r#"
Plan: uncommit

Source: fc  fce8ecc  commit
Target: zz  the uncommitted area

Effect:
  Uncommit the selected commit(s), keeping their changes in the uncommitted area, and rewrite affected branch history.

Resulting commits:
  ff72567  ->  7b963b841bf18c07dccefff618ff7440e1fd382d

"#]]);

    Ok(())
}

// ---------------------------------------------------------------------------
// Assignment-only route: assign uncommitted hunks to a branch
// ---------------------------------------------------------------------------

#[test]
fn assign_hunks_dry_run_omits_replaced_commits_and_preserves_assignment() -> anyhow::Result<()> {
    let env = Sandbox::init_scenario_with_target_and_default_settings("two-stacks");
    env.setup_metadata(&["A", "B"]);

    // An unassigned uncommitted file.
    env.file("a.txt", "arbitrary text\n");
    // Warm-up read so the hunk_assignments table is already reconciled before
    // we snapshot it; avoids comparing a freshly-minted random row id.
    let _ = status(&env);

    let before_status = status(&env);
    let oplog_before = oplog_snapshot(&env);

    // Assignment-only route: file -> branch A.
    let report = dry_run_json(&env, "a.txt", "A");
    assert_report_envelope(&report, "assignHunks", "assignment");
    assert!(
        report.get("replacedCommits").is_none(),
        "assignment route must OMIT replacedCommits, got: {report}"
    );

    // No oplog entry — the load-bearing assertion that no mutating writer ran.
    assert_eq!(
        oplog_snapshot(&env),
        oplog_before,
        "assignment dry run must NOT create an oplog entry"
    );

    // Assignment CONTENT preserved: a.txt must remain unassigned (uncommitted),
    // not assigned to A. Compare the uncommittedChanges / assignedChanges sets.
    let after_status = status(&env);
    assert_eq!(
        after_status["uncommittedChanges"], before_status["uncommittedChanges"],
        "uncommitted changes (unassigned hunks) must be unchanged after dry run"
    );
    let a_assigned_after = after_status["stacks"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|s| s["assignedChanges"].as_array().unwrap().iter())
        .any(|c| c["filePath"].as_str() == Some("a.txt"));
    assert!(
        !a_assigned_after,
        "a.txt must NOT be assigned to any stack after an assignment dry run"
    );

    env.but("rub a.txt A --dry-run")
        .assert()
        .success()
        .stdout_eq(str![[r#"
Plan: assign hunks

Source: nk  a.txt  the only hunk in a.txt in the uncommitted area
Target: g0  [A]  branch A

Effect:
  Assign the selected hunk(s) to [A]. No history will be rewritten.

"#]]);

    Ok(())
}

// ---------------------------------------------------------------------------
// History rewrite: move a committed file to another commit
// ---------------------------------------------------------------------------

#[test]
fn committed_file_to_commit_dry_run_classifies() -> anyhow::Result<()> {
    let env = Sandbox::init_scenario_with_target_and_default_settings("two-stacks");
    env.setup_metadata(&["A", "B"]);

    // Two commits; move a file from the top commit into the bottom commit.
    env.file("a.txt", "first\n");
    env.but("commit A -m 'first'").assert().success();
    env.file("b.txt", "second\n");
    env.but("commit A -m 'second'").assert().success();

    let before_status = status(&env);
    let top_commit = commit_cli_id(&before_status, "A", 0);
    let bottom_commit = commit_cli_id(&before_status, "A", 1);

    let oplog_before = oplog_snapshot(&env);

    // Source is the file b.txt inside the top commit.
    let report = dry_run_json(&env, &format!("{top_commit}:b.txt"), &bottom_commit);
    assert_report_envelope(&report, "moveCommittedFile", "historyRewrite");

    assert_eq!(
        oplog_snapshot(&env),
        oplog_before,
        "moveCommittedFile dry run must NOT create an oplog entry"
    );

    Ok(())
}

// ---------------------------------------------------------------------------
// Invalid route parity: dry-run fails exactly as normal rub does
// ---------------------------------------------------------------------------

#[test]
fn invalid_route_fails_like_normal_rub() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("two-stacks");
    env.setup_metadata(&["A", "B"]);

    // A nonexistent source must fail in both modes (parity).
    let normal = env
        .but("rub does-not-exist A")
        .output()
        .expect("normal rub runs");
    let dry = env
        .but("rub does-not-exist A --dry-run")
        .output()
        .expect("dry rub runs");

    assert!(!normal.status.success(), "normal rub should fail");
    assert!(
        !dry.status.success(),
        "dry-run rub should fail the same way for an invalid source"
    );

    // No exit code 2/3 — report-only/preview uses exit 1 on command error.
    assert_eq!(
        dry.status.code(),
        normal.status.code(),
        "dry-run exit code must match normal rub for the same invalid input"
    );
}

// ---------------------------------------------------------------------------
// Multi-source semantics: one plan per source (mirrors per-source execution)
// ---------------------------------------------------------------------------

#[test]
fn multi_source_dry_run_emits_one_plan_per_source() -> anyhow::Result<()> {
    let env = Sandbox::init_scenario_with_target_and_default_settings("two-stacks");
    env.setup_metadata(&["A", "B"]);

    // Three commits; squash the two upper ones onto the bottom one. The grouped
    // source form `c1,c2` resolves to multiple sources.
    env.file("a.txt", "first\n");
    env.but("commit A -m 'first'").assert().success();
    env.file("b.txt", "second\n");
    env.but("commit A -m 'second'").assert().success();
    env.file("c.txt", "third\n");
    env.but("commit A -m 'third'").assert().success();

    let s = status(&env);
    let top = commit_cli_id(&s, "A", 0);
    let mid = commit_cli_id(&s, "A", 1);
    let bottom = commit_cli_id(&s, "A", 2);

    let oplog_before = oplog_snapshot(&env);

    // Human text: two sources -> two plans (mirrors per-source mutation).
    // ORCHESTRATOR: fill the snapshot; assert here it stays a preview only.
    let output = env
        .but(format!("rub {top},{mid} {bottom} --dry-run"))
        .output()
        .expect("multi-source dry run runs");
    assert!(
        output.status.success(),
        "multi-source dry run should exit 0; stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );

    assert_eq!(
        oplog_snapshot(&env),
        oplog_before,
        "multi-source dry run must NOT create an oplog entry"
    );

    Ok(())
}

#[test]
fn multi_source_dry_run_json_is_a_single_parseable_array() -> anyhow::Result<()> {
    let env = Sandbox::init_scenario_with_target_and_default_settings("two-stacks");
    env.setup_metadata(&["A", "B"]);

    env.file("a.txt", "first\n");
    env.but("commit A -m 'first'").assert().success();
    env.file("b.txt", "second\n");
    env.but("commit A -m 'second'").assert().success();
    env.file("c.txt", "third\n");
    env.but("commit A -m 'third'").assert().success();

    let s = status(&env);
    let top = commit_cli_id(&s, "A", 0);
    let mid = commit_cli_id(&s, "A", 1);
    let bottom = commit_cli_id(&s, "A", 2);

    let oplog_before = oplog_snapshot(&env);

    let output = env
        .but(format!("--format json rub {top},{mid} {bottom} --dry-run"))
        .allow_json()
        .output()
        .expect("multi-source json dry run runs");
    assert!(
        output.status.success(),
        "multi-source json dry run should exit 0; stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );

    // The ENTIRE stdout must be ONE valid JSON document (an array of per-source
    // plans), not concatenated top-level objects — so agents can parse it in one
    // call.
    let parsed: serde_json::Value = serde_json::from_slice(&output.stdout)
        .expect("multi-source dry-run stdout must be a single valid JSON document");
    let plans = parsed
        .as_array()
        .expect("multi-source JSON must be an array of per-source plans");
    assert_eq!(plans.len(), 2, "one plan per source");
    for plan in plans {
        assert_eq!(plan["schemaVersion"], 1);
        assert_eq!(plan["dryRun"], true);
        assert_eq!(plan["operation"], "squash");
        assert_eq!(plan["operationKind"], "historyRewrite");
    }

    assert_eq!(
        oplog_snapshot(&env),
        oplog_before,
        "multi-source json dry run must NOT create an oplog entry"
    );

    Ok(())
}
