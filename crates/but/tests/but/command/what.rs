//! Tests for `but what <id>`.
//!
//! `what` is a report command: `resolved`, `ambiguous`, and `unresolvable` are ALL
//! successful reports that exit `0`. Only repository/command errors exit `1`.
//!
//! Because these tests run without a live `cargo` build during authoring, the
//! human-text inline snapshots are left as `snapbox::str![[""]]` PLACEHOLDERS for the
//! orchestrator to fill via `SNAPSHOTS=overwrite`. The behavioral invariants (status,
//! flattening, kind, stable identifiers, suggested commands, exit codes) are asserted
//! explicitly against parsed JSON so they do not depend on the snapshots.

use anyhow::Context as _;
use snapbox::str;

use crate::{
    command::util::status_json,
    utils::{CommandExt, Sandbox},
};

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Run `but --format json what <input>` and return the parsed JSON plus the exit code.
fn what_json(env: &Sandbox, input: &str) -> anyhow::Result<(serde_json::Value, i32)> {
    let output = env
        .but(format!("--format json what {input}"))
        .allow_json()
        .output()?;
    let code = output
        .status
        .code()
        .context("process should have an exit code")?;
    let json: serde_json::Value = serde_json::from_slice(&output.stdout)
        .with_context(|| format!("`what {input}` should emit valid JSON"))?;
    Ok((json, code))
}

/// The CLI id of the (single) stack in `status` output.
fn stack_cli_id(status: &serde_json::Value) -> String {
    status["stacks"][0]["cliId"].as_str().unwrap().to_string()
}

/// The CLI id of the named branch in `status` output.
fn branch_cli_id(status: &serde_json::Value, branch_name: &str) -> String {
    crate::command::util::find_branch(status, branch_name).unwrap()["cliId"]
        .as_str()
        .unwrap()
        .to_string()
}

/// The CLI id of the newest commit on the named branch in `status` output.
fn newest_commit_cli_id(status: &serde_json::Value, branch_name: &str) -> String {
    crate::command::util::find_branch(status, branch_name).unwrap()["commits"][0]["cliId"]
        .as_str()
        .unwrap()
        .to_string()
}

/// Assert the shared invariants of a `resolved` report and return the JSON object.
fn assert_resolved(json: &serde_json::Value, input: &str, expected_kind: &str) {
    assert_eq!(json["schemaVersion"], 1, "schemaVersion must be 1");
    assert_eq!(json["status"], "resolved");
    assert_eq!(json["input"], input);
    assert_eq!(json["kind"], expected_kind, "kind must match the variant");
    // Resolved entity fields MUST be flattened to the root (NOT nested under `entity`).
    assert!(
        json.get("entity").is_none(),
        "resolved JSON must flatten entity fields to root, not nest under `entity`"
    );
    assert!(
        json.get("cliId").and_then(|v| v.as_str()).is_some(),
        "resolved JSON must carry a flattened `cliId`"
    );
    let commands = json["suggestedCommands"]
        .as_array()
        .expect("resolved JSON must carry a flattened `suggestedCommands` array");
    assert!(
        !commands.is_empty(),
        "every resolved entity must suggest at least one command"
    );
}

// ---------------------------------------------------------------------------
// CliId::Branch
// ---------------------------------------------------------------------------

#[test]
fn what_branch() -> anyhow::Result<()> {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    let status = status_json(&env)?;
    let branch_id = branch_cli_id(&status, "A");

    let (json, code) = what_json(&env, &branch_id)?;
    assert_eq!(code, 0, "resolved exits 0");
    assert_resolved(&json, &branch_id, "branch");
    assert_eq!(json["branch"], "A");
    // Cross-command coupling: keep the sanctioned `branch check` suggestions.
    let commands: Vec<&str> = json["suggestedCommands"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c.as_str().unwrap())
        .collect();
    assert!(
        commands
            .iter()
            .any(|c| c.contains("branch check") && c.contains("--goal push")),
        "branch suggestions must include `but branch check <id> --goal push`"
    );
    assert!(
        commands
            .iter()
            .any(|c| c.contains("branch check") && c.contains("--goal pr")),
        "branch suggestions must include `but branch check <id> --goal pr`"
    );

    // Human text — orchestrator fills via SNAPSHOTS=overwrite.
    env.but(format!("what {branch_id}"))
        .assert()
        .success()
        .stdout_eq(str![[r#"
g0 is the branch A in stack 00000000-0000-0000-0000-000000000000.

Useful commands:
  but branch show g0
  but branch check g0 --goal push
  but branch check g0 --goal pr
  but diff g0

"#]]);
    Ok(())
}

// ---------------------------------------------------------------------------
// CliId::Stack
// ---------------------------------------------------------------------------

#[test]
fn what_stack() -> anyhow::Result<()> {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    let status = status_json(&env)?;
    let stack_id = stack_cli_id(&status);

    let (json, code) = what_json(&env, &stack_id)?;
    assert_eq!(code, 0, "resolved exits 0");
    assert_resolved(&json, &stack_id, "stack");
    assert!(
        json["stackId"].as_str().is_some(),
        "stack entity must carry a stackId"
    );

    env.but(format!("what {stack_id}"))
        .assert()
        .success()
        .stdout_eq(str![[r#"
h0 is stack 00000000-0000-0000-0000-000000000000 (A).

Useful commands:
  but diff h0
  but rub h0 <branch>
  but rub h0 zz

"#]]);
    Ok(())
}

// ---------------------------------------------------------------------------
// CliId::Commit
// ---------------------------------------------------------------------------

#[test]
fn what_commit() -> anyhow::Result<()> {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    let status = status_json(&env)?;
    let commit_id = newest_commit_cli_id(&status, "A");

    let (json, code) = what_json(&env, &commit_id)?;
    assert_eq!(code, 0, "resolved exits 0");
    assert_resolved(&json, &commit_id, "commit");
    assert!(
        json["commitId"].as_str().is_some(),
        "commit entity must carry the full commitId"
    );
    // Conflict status should be present and false for a clean commit.
    assert_eq!(
        json["conflicted"], false,
        "clean commit should report conflicted=false"
    );
    let commands: Vec<&str> = json["suggestedCommands"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c.as_str().unwrap())
        .collect();
    assert!(
        commands
            .iter()
            .any(|c| *c == format!("but show {commit_id}")),
        "commit suggestions must include `but show <id>`"
    );
    assert!(
        commands
            .iter()
            .any(|c| *c == format!("but rub {commit_id} zz")),
        "commit suggestions must include `but rub <id> zz`"
    );

    env.but(format!("what {commit_id}"))
        .assert()
        .success()
        .stdout_eq(str![[r#"
94 is commit 9477ae7 on A. Not conflicted.

Useful commands:
  but show 94
  but reword 94
  but move 94 <target-commit>
  but rub 94 zz

"#]]);
    Ok(())
}

// ---------------------------------------------------------------------------
// CliId::Uncommitted (zz, the unassigned area)
// ---------------------------------------------------------------------------

#[test]
fn what_unassigned_area() -> anyhow::Result<()> {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    let (json, code) = what_json(&env, "zz")?;
    assert_eq!(code, 0, "resolved exits 0");
    assert_resolved(&json, "zz", "uncommitted");
    assert_eq!(json["cliId"], "zz");
    let commands: Vec<&str> = json["suggestedCommands"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c.as_str().unwrap())
        .collect();
    // zz must NOT suggest `rub zz zz` (no zz -> zz route exists in the rub matrix).
    assert!(
        !commands.iter().any(|c| c.contains("rub zz zz")),
        "unassigned area must not suggest the invalid `rub zz zz` route"
    );

    env.but("what zz").assert().success().stdout_eq(str![[r#"
zz is the unassigned work area.

Useful commands:
  but diff zz
  but rub zz <branch>
  but commit <branch> -m "<message>"

"#]]);
    Ok(())
}

// ---------------------------------------------------------------------------
// CliId::UncommittedHunkOrFile
// ---------------------------------------------------------------------------

#[test]
fn what_uncommitted_file_unassigned() -> anyhow::Result<()> {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    // An unassigned uncommitted file.
    env.file("new.txt", "hello\n");

    let status = status_json(&env)?;
    let file_id = status["uncommittedChanges"]
        .as_array()
        .unwrap()
        .iter()
        .find_map(|c| {
            (c["filePath"].as_str() == Some("new.txt"))
                .then(|| c["cliId"].as_str().unwrap().to_string())
        })
        .context("expected an uncommitted file id for new.txt")?;

    let (json, code) = what_json(&env, &file_id)?;
    assert_eq!(code, 0, "resolved exits 0");
    assert_resolved(&json, &file_id, "uncommittedHunkOrFile");
    assert_eq!(json["path"], "new.txt");
    let commands: Vec<&str> = json["suggestedCommands"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c.as_str().unwrap())
        .collect();
    assert!(
        commands.iter().any(|c| *c == format!("but diff {file_id}")),
        "uncommitted file must suggest `but diff <id>`"
    );

    env.but(format!("what {file_id}"))
        .assert()
        .success()
        .stdout_eq(str![[r#"
sy is an uncommitted file (single hunk) in new.txt in the unassigned area.

Useful commands:
  but diff sy
  but rub sy <branch>
  but rub sy zz

"#]]);
    Ok(())
}

#[test]
fn what_uncommitted_file_assigned() -> anyhow::Result<()> {
    let env = Sandbox::init_scenario_with_target_and_default_settings("two-stacks");
    env.setup_metadata(&["A", "B"]);

    // Assign an uncommitted file to stack A.
    env.file("a.txt", "arbitrary text\n");
    env.but("rub zz:a.txt A").assert().success();

    let status = crate::command::util::status_json_with_files(&env)?;
    let file_id = status["stacks"]
        .as_array()
        .unwrap()
        .iter()
        .find_map(|stack| {
            stack["assignedChanges"]
                .as_array()
                .unwrap()
                .iter()
                .find_map(|c| {
                    (c["filePath"].as_str() == Some("a.txt"))
                        .then(|| c["cliId"].as_str().unwrap().to_string())
                })
        })
        .context("expected an assigned uncommitted file id for a.txt")?;

    let (json, code) = what_json(&env, &file_id)?;
    assert_eq!(code, 0, "resolved exits 0");
    assert_resolved(&json, &file_id, "uncommittedHunkOrFile");
    assert_eq!(json["path"], "a.txt");
    assert!(
        json["stackId"].as_str().is_some(),
        "an assigned uncommitted file must report its owning stackId"
    );
    // The `branch` field must be the owning branch NAME (spec: "assigned to
    // feature/login"), never a stack UUID.
    assert_eq!(
        json["branch"], "A",
        "an assigned uncommitted file must report its owning branch name, not a stack UUID"
    );
    let commands: Vec<&str> = json["suggestedCommands"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c.as_str().unwrap())
        .collect();
    // Assigned files may be committed/amended; these suggestions are only valid when assigned.
    assert!(
        commands.iter().any(|c| c.contains("--changes")),
        "assigned uncommitted file should suggest a commit/amend with --changes"
    );

    env.but(format!("what {file_id}"))
        .assert()
        .success()
        .stdout_eq(str![[r#"
km is an uncommitted file (single hunk) in a.txt, assigned to A.

Useful commands:
  but diff km
  but commit <branch> -m "<message>" --changes km
  but amend <commit> --changes km
  but rub km <branch>
  but rub km zz

"#]]);
    Ok(())
}

// ---------------------------------------------------------------------------
// CliId::PathPrefix
// ---------------------------------------------------------------------------

#[test]
fn what_path_prefix() -> anyhow::Result<()> {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    // Two uncommitted files under the same directory prefix.
    env.file("src/one.txt", "one\n");
    env.file("src/two.txt", "two\n");

    // `src/` is a path-prefix ID (trailing slash).
    let (json, code) = what_json(&env, "src/")?;
    assert_eq!(code, 0, "resolved exits 0");
    assert_resolved(&json, "src/", "pathPrefix");
    let commands: Vec<&str> = json["suggestedCommands"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c.as_str().unwrap())
        .collect();
    assert!(
        commands.iter().any(|c| *c == "but diff src/"),
        "path prefix must suggest `but diff <id>`"
    );

    env.but("what src/").assert().success().stdout_eq(str![[r#"
src/ is a path prefix matching 2 uncommitted hunks.

Useful commands:
  but diff src/
  but rub src/ <branch>
  but rub src/ zz

"#]]);
    Ok(())
}

// ---------------------------------------------------------------------------
// CliId::CommittedFile
// ---------------------------------------------------------------------------

#[test]
fn what_committed_file() -> anyhow::Result<()> {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    // Commit a file so it becomes a committed-file ID (`<commit>:<file>` short form).
    env.file("tracked.txt", "content\n");
    env.but("commit A -m 'add tracked.txt'").assert().success();

    let status = crate::command::util::status_json_with_files(&env)?;
    let file_id = crate::command::util::branch_commit_id_for_file(&status, "A", "tracked.txt");
    // The committed-file id is the per-file id inside the commit; derive it from status.
    let committed_id = status["stacks"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|stack| stack["branches"].as_array().unwrap().iter())
        .filter(|b| b["name"].as_str() == Some("A"))
        .flat_map(|b| b["commits"].as_array().unwrap().iter())
        .flat_map(|commit| commit["changes"].as_array().into_iter().flatten())
        .find_map(|change| {
            (change["filePath"].as_str() == Some("tracked.txt"))
                .then(|| change["cliId"].as_str().unwrap().to_string())
        })
        .context("expected a committed-file cliId for tracked.txt")?;
    // Sanity: the file is indeed on a commit in A.
    assert!(
        file_id.is_some(),
        "tracked.txt should live on a commit in A"
    );

    let (json, code) = what_json(&env, &committed_id)?;
    assert_eq!(code, 0, "resolved exits 0");
    assert_resolved(&json, &committed_id, "committedFile");
    assert_eq!(json["path"], "tracked.txt");
    assert!(
        json["commitId"].as_str().is_some(),
        "committed file must carry its owning commitId"
    );
    let commands: Vec<&str> = json["suggestedCommands"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c.as_str().unwrap())
        .collect();
    // CommittedFile -> stack is NOT a valid rub route; it must not be suggested.
    assert!(
        !commands
            .iter()
            .any(|c| c.contains("rub") && c.contains("<stack>")),
        "committed file must not suggest a rub-to-stack route"
    );

    env.but(format!("what {committed_id}"))
        .assert()
        .success()
        .stdout_eq(str![[r#"
67:mq is the committed file tracked.txt in commit 678f94f on A.

Useful commands:
  but show 678f94f
  but diff 67:mq
  but rub 67:mq <branch>
  but rub 67:mq <target-commit>
  but rub 67:mq zz

"#]]);
    Ok(())
}

// ---------------------------------------------------------------------------
// Ambiguous
// ---------------------------------------------------------------------------

#[test]
fn what_ambiguous_same_prefix_commits() -> anyhow::Result<()> {
    // This fixture deliberately produces multiple commits with colliding SHA prefixes.
    let env = Sandbox::init_scenario_with_target_and_default_settings("commits-with-same-prefix");
    env.setup_metadata(&["A"]);

    // Discover a SHA prefix that two distinct workspace commits share, so the ambiguity
    // is deterministic regardless of the exact hashes the fixture produces.
    let status = status_json(&env)?;
    let commit_ids: Vec<String> = status["stacks"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|stack| stack["branches"].as_array().unwrap().iter())
        .flat_map(|branch| branch["commits"].as_array().unwrap().iter())
        .filter_map(|commit| commit["commitId"].as_str().map(str::to_string))
        .collect();
    let shared_prefix = shared_sha_prefix(&commit_ids)
        .context("fixture should contain two commits sharing a SHA prefix")?;

    let (json, code) = what_json(&env, &shared_prefix)?;
    assert_eq!(code, 0, "ambiguous is a successful report and exits 0");
    assert_eq!(json["schemaVersion"], 1);
    assert_eq!(json["status"], "ambiguous");
    assert_eq!(json["input"], shared_prefix);
    // Ambiguous emits a `candidates` array and NO flattened entity fields.
    let candidates = json["candidates"]
        .as_array()
        .context("ambiguous JSON must carry a `candidates` array")?;
    assert!(
        candidates.len() >= 2,
        "shared prefix `{shared_prefix}` should list at least two commit candidates, got {}",
        candidates.len()
    );
    assert!(
        json.get("cliId").is_none() && json.get("suggestedCommands").is_none(),
        "ambiguous JSON must not flatten entity fields or suggest commands"
    );
    for candidate in candidates {
        assert!(
            candidate["cliId"].as_str().is_some() && candidate["kind"].as_str().is_some(),
            "each candidate must carry a kind and cliId"
        );
    }

    env.but(format!("what {shared_prefix}"))
        .assert()
        .success()
        .stdout_eq(str![[r#"
5c is ambiguous.

Candidates:
  5c8 commit 5c88a8e on A
  5c7 commit 5c7c6d7 on A

"#]]);
    Ok(())
}

/// Find the shortest (>=2 char) hex prefix shared by two distinct commit SHAs, if any.
fn shared_sha_prefix(commit_ids: &[String]) -> Option<String> {
    for len in 2..=8 {
        let mut seen = std::collections::HashMap::<String, usize>::new();
        for id in commit_ids {
            if id.len() >= len {
                *seen.entry(id[..len].to_string()).or_default() += 1;
            }
        }
        if let Some((prefix, _)) = seen.into_iter().find(|(_, count)| *count >= 2) {
            return Some(prefix);
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Unresolvable
// ---------------------------------------------------------------------------

#[test]
fn what_unresolvable() -> anyhow::Result<()> {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    // A token that does not resolve to anything in the current ID map.
    let (json, code) = what_json(&env, "zqx9")?;
    assert_eq!(code, 0, "unresolvable is a successful report and exits 0");
    assert_eq!(json["schemaVersion"], 1);
    assert_eq!(json["status"], "unresolvable");
    assert_eq!(json["input"], "zqx9");
    assert!(
        json.get("cliId").is_none() && json.get("candidates").is_none(),
        "unresolvable JSON must emit neither entity fields nor candidates"
    );

    // Human text must point at `but status` (and must NOT claim the id is "stale").
    let output = env.but("what zqx9").output()?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(output.status.code(), Some(0));
    assert!(
        stdout.contains("but status"),
        "unresolvable output should suggest `but status`, got:\n{stdout}"
    );
    assert!(
        !stdout.to_lowercase().contains("stale"),
        "unresolvable output must not claim the id is stale"
    );

    env.but("what zqx9").assert().success().stdout_eq(str![[r#"
zqx9 does not resolve in the current workspace ID map.

Useful commands:
  but status

"#]]);
    Ok(())
}

// ---------------------------------------------------------------------------
// Text/JSON agreement
// ---------------------------------------------------------------------------

#[test]
fn what_text_and_json_agree_on_resolved_commit() -> anyhow::Result<()> {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    let status = status_json(&env)?;
    let commit_id = newest_commit_cli_id(&status, "A");

    let (json, _) = what_json(&env, &commit_id)?;
    let json_id = json["cliId"].as_str().unwrap();

    // The human text must mention the same CLI id and its suggested commands.
    let output = env.but(format!("what {commit_id}")).output()?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains(json_id),
        "human text should reference the resolved cliId {json_id}, got:\n{stdout}"
    );
    for command in json["suggestedCommands"].as_array().unwrap() {
        let command = command.as_str().unwrap();
        assert!(
            stdout.contains(command),
            "human text should list suggested command `{command}`, got:\n{stdout}"
        );
    }
    Ok(())
}
