//! Chief of Staff permissions with "Shell uses this machine" on (full access in
//! Bypass, stricter profile choices honoured with approval cards) and rule-based declines across engines.

use minarbot_testkit::{
    fakes::{self, Fake},
    prelude::*,
};

const CHIEF_OF_STAFF: &str = "00000000-0000-4000-8000-000000000005";

fn status(row: &Value) -> &str {
    row["status"].as_str().unwrap_or("")
}

fn approvals(row: &Value) -> usize {
    row["harnessApprovals"].as_array().map_or(0, Vec::len)
}

async fn setup_chief_of_staff(runtime: &str) -> Result<(TestRoot, Server)> {
    let root = TestRoot::new()?;
    let bin = root.dir("bin")?;
    let fake = match runtime {
        "codex" => fakes::install(Fake::Codex, &bin, "codex")?,
        "claude" => fakes::install(Fake::Claude, &bin, "claude")?,
        other => return Err(format!("unsupported runtime: {other}").into()),
    };
    let app = root
        .start(ServerConfig::new().executable(runtime, &fake))
        .await?;
    let agents = app.get("/api/agents").await?;
    let guide = &agents["guide"];
    ensure!(
        guide["id"] == CHIEF_OF_STAFF,
        "Chief of Staff agent missing: {agents}"
    );
    let rev = guide["revision"].as_i64().unwrap_or(1);
    // The switch is off by default, so every command outside the sandbox asks
    // (`rg_host_shell`). Leave modelOptions unset so Chief of Staff runs with its default permission mode.
    app.post_expect(
        &format!("/api/agents/{CHIEF_OF_STAFF}/edit"),
        json!({
            "id": new_id(),
            "revision": rev,
            "name": guide["name"],
            "model": "fixture",
            "instructions": "",
            "hostShell": true,
            "providerInstance": runtime
        }),
        200,
    )
    .await?;
    Ok((root, app))
}

async fn set_chief_permission(app: &Server, runtime: &str, mode: &str) -> Result<()> {
    let agents = app.get("/api/agents").await?;
    let guide = &agents["guide"];
    let rev = guide["revision"].as_i64().ok_or("guide revision")?;
    app.post_expect(
        &format!("/api/agents/{CHIEF_OF_STAFF}/edit"),
        json!({
            "id": new_id(),
            "revision": rev,
            "name": guide["name"],
            "model": "fixture",
            "instructions": "",
            "providerInstance": runtime,
            "modelOptions": {"permissionMode": mode}
        }),
        200,
    )
    .await?;
    Ok(())
}

async fn send_guide_turn(app: &Server, text: &str) -> Result<String> {
    let id = new_id();
    app.post_expect(
        &format!("/api/agents/{CHIEF_OF_STAFF}/turns"),
        json!({"id": id, "text": text}),
        202,
    )
    .await?;
    Ok(id)
}

async fn decide_guide(
    app: &Server,
    turn_id: &str,
    card: &Value,
    decision: &str,
    expected_status: u16,
) -> Result<Value> {
    let approval_id = card["id"].as_str().ok_or("approval id")?;
    app.post_expect(
        &format!("/api/agents/{CHIEF_OF_STAFF}/turns/{turn_id}/harness-approvals/{approval_id}"),
        json!({"id": new_id(), "revision": card["revision"], "decision": decision}),
        expected_status,
    )
    .await
}

async fn verify_chief_of_staff_permissions(runtime: &str) -> Result<()> {
    let (root, app) = setup_chief_of_staff(runtime).await?;
    let turns = format!("/api/agents/{CHIEF_OF_STAFF}/turns");

    // 1. Bypass, the default mode: reading a file, running a command that needs
    //    the network, and writing a file outside its own folder all succeed with
    //    ZERO approval cards.
    let default_prompts: &[&str] = if runtime == "claude" {
        &[
            "OUTSIDE_READ",
            "HOST_BASH_NETWORK",
            "NETWORK",
            "OUTSIDE_FILE",
        ]
    } else {
        &["OUTSIDE_READ", "NETWORK", "APPROVE", "OUTSIDE_FILE"]
    };
    for &prompt in default_prompts {
        let turn_id = send_guide_turn(&app, prompt).await?;
        let done = app
            .wait_row(&turns, &turn_id, |row| {
                status(row) == "done" || status(row) == "failed"
            })
            .await?;
        ensure!(
            status(&done) == "done" && approvals(&done) == 0,
            "{runtime} default {prompt} must finish with zero approval cards: {done}"
        );
        ensure!(
            done["reply"]
                .as_str()
                .is_some_and(|r| r.contains("finished")),
            "{runtime} default {prompt} reply: {done}"
        );
    }

    // 2. Stricter setting (`ask`): a write outside its folder raises one approval card
    //    and the owner's Allow and Decline decisions are both respected.
    set_chief_permission(&app, runtime, "ask").await?;

    let write_allow_turn = send_guide_turn(&app, "OUTSIDE_FILE").await?;
    let waiting_allow = app
        .wait_row(&turns, &write_allow_turn, |row| {
            approvals(row) > 0 || status(row) == "failed" || status(row) == "done"
        })
        .await?;
    ensure!(
        status(&waiting_allow) == "running" && approvals(&waiting_allow) == 1,
        "{runtime} ask OUTSIDE_FILE did not raise one card: {waiting_allow}"
    );
    let allow_card = waiting_allow["harnessApprovals"][0].clone();
    ensure!(
        allow_card["state"] == "approval" && allow_card["kind"] == "file",
        "{runtime} ask OUTSIDE_FILE card: {allow_card}"
    );
    decide_guide(&app, &write_allow_turn, &allow_card, "allow", 200).await?;
    let allowed = app
        .wait_row(&turns, &write_allow_turn, |row| status(row) == "done")
        .await?;
    ensure!(
        allowed["reply"]
            .as_str()
            .is_some_and(|r| r.contains("finished")),
        "{runtime} allowed write reply: {allowed}"
    );

    let write_deny_turn = send_guide_turn(&app, "OUTSIDE_FILE").await?;
    let waiting_deny = app
        .wait_row(&turns, &write_deny_turn, |row| {
            approvals(row) > 0 || status(row) == "failed" || status(row) == "done"
        })
        .await?;
    ensure!(
        status(&waiting_deny) == "running" && approvals(&waiting_deny) == 1,
        "{runtime} ask OUTSIDE_FILE deny did not raise one card: {waiting_deny}"
    );
    let deny_card = waiting_deny["harnessApprovals"][0].clone();
    decide_guide(&app, &write_deny_turn, &deny_card, "deny", 200).await?;
    let denied = app
        .wait_row(&turns, &write_deny_turn, |row| status(row) == "done")
        .await?;
    ensure!(
        denied["reply"]
            .as_str()
            .is_some_and(|r| r.contains("denied")),
        "{runtime} denied write reply: {denied}"
    );
    if runtime == "codex" {
        let step = denied["activity"]["harness"]
            .as_array()
            .and_then(|steps| steps.iter().find(|s| s["id"] == "shell"))
            .ok_or("missing codex shell step")?;
        ensure!(
            step["state"] == "declined",
            "owner decline should leave Codex step state=declined: {step}"
        );
    }

    // 3. With `ask`, Always allow works for literal command prefixes just like other agents.
    let cmd_turn = send_guide_turn(&app, "APPROVE").await?;
    let waiting_cmd = app
        .wait_row(&turns, &cmd_turn, |row| {
            approvals(row) > 0 || status(row) == "failed" || status(row) == "done"
        })
        .await?;
    ensure!(
        status(&waiting_cmd) == "running" && approvals(&waiting_cmd) == 1,
        "{runtime} ask APPROVE did not raise one card: {waiting_cmd}"
    );
    let cmd_card = waiting_cmd["harnessApprovals"][0].clone();
    ensure!(
        cmd_card["kind"] == "command" && cmd_card["prefix"] == "echo hello",
        "{runtime} ask APPROVE card should include prefix: {cmd_card}"
    );
    decide_guide(&app, &cmd_turn, &cmd_card, "always", 200).await?;
    let cmd_done = app
        .wait_row(&turns, &cmd_turn, |row| status(row) == "done")
        .await?;
    ensure!(
        cmd_done["reply"]
            .as_str()
            .is_some_and(|r| r.contains("finished")),
        "{runtime} always-allowed command reply: {cmd_done}"
    );

    let repeat_turn = send_guide_turn(&app, "APPROVE").await?;
    let repeat_done = app
        .wait_row(&turns, &repeat_turn, |row| {
            status(row) == "done" || status(row) == "failed"
        })
        .await?;
    ensure!(
        status(&repeat_done) == "done"
            && approvals(&repeat_done) == 0
            && repeat_done["reply"]
                .as_str()
                .is_some_and(|r| r.contains("finished")),
        "{runtime} saved prefix should skip second card: {repeat_done}"
    );

    // 4. Inspect fake engine log: owner decline was reported as owner decline, not rule block.
    let guide_workspace = root
        .path()
        .join("data")
        .join("agent-workspaces")
        .join(CHIEF_OF_STAFF);
    let log = fakes::native_log(&guide_workspace)?;
    if runtime == "codex" {
        ensure!(
            log.iter().any(|entry| entry["decision"] == "accept")
                && log.iter().any(|entry| entry["decision"] == "decline")
                && !log.iter().any(|entry| entry.get("steer").is_some()),
            "expected accept + owner decline without rule-block steer in Codex log: {log:?}"
        );
    } else {
        ensure!(
            log.iter().any(|entry| entry["decision"] == "allow")
                && log.iter().any(|entry| {
                    entry["decision"] == "deny"
                        && entry["reason"]
                            .as_str()
                            .is_some_and(|r| r.contains("Declined by the owner"))
                }),
            "expected allow + owner decline reason in Claude log: {log:?}"
        );
    }
    Ok(())
}

async fn verify_rule_based_decline(runtime: &str) -> Result<()> {
    let root = TestRoot::new()?;
    let bin = root.dir("bin")?;
    let fake = match runtime {
        "codex" => fakes::install(Fake::Codex, &bin, "codex")?,
        "claude" => fakes::install(Fake::Claude, &bin, "claude")?,
        other => return Err(format!("unsupported runtime: {other}").into()),
    };
    let project_dir = root.dir("readonly-project")?.canonicalize()?;
    let app = root
        .start(
            ServerConfig::new()
                .executable(runtime, &fake)
                .option(
                    "projectRoot",
                    root.path().join("Projects").to_string_lossy(),
                )
                .env("HOME", root.path().to_string_lossy()),
        )
        .await?;

    let agent_id = new_id();
    app.post_expect(
        "/api/agents",
        json!({
            "id": agent_id,
            "name": "Auditor",
            "model": "fixture",
            "instructions": "Inspect.",
            "providerInstance": runtime,
            "modelOptions": {"permissionMode": "ask"}
        }),
        201,
    )
    .await?;

    // Create a local project where Auditor has read-only access (write: false).
    let project = app
        .post_expect(
            "/api/projects",
            json!({
                "id": new_id(),
                "name": "AuditProj",
                "description": "Read-only audit",
                "folders": [{"mode": "existing", "path": project_dir.to_string_lossy()}],
                "members": [{"agent": agent_id, "write": false}]
            }),
            200,
        )
        .await?;
    let project_id = project["id"].as_str().ok_or("project id")?;
    let side = app
        .post_expect(
            &format!("/api/projects/{project_id}/thread"),
            json!({
                "id": new_id(),
                "revision": project["revision"],
                "agent": agent_id,
                "name": "Audit chat",
                "folder": project_dir.to_string_lossy()
            }),
            200,
        )
        .await?;
    let thread_id = side["threads"][0]["id"]
        .as_str()
        .ok_or_else(|| format!("thread id missing: {side}"))?;
    let turns = format!("/api/threads/{thread_id}/turns");

    let turn_id = new_id();
    app.post_expect(&turns, json!({"id": turn_id, "text": "APPROVE"}), 202)
        .await?;
    let done = app
        .wait_row(&turns, &turn_id, |row| {
            status(row) == "done" || status(row) == "failed"
        })
        .await?;
    ensure!(
        status(&done) == "done",
        "{runtime} rule-blocked turn failed: {done}"
    );
    ensure!(
        approvals(&done) == 0,
        "{runtime} rule-blocked turn should not create an approval card: {done}"
    );
    let step = done["activity"]["harness"]
        .as_array()
        .and_then(|steps| steps.iter().find(|s| s["id"] == "shell"))
        .ok_or_else(|| format!("{runtime} missing shell step: {done}"))?;
    ensure!(
        step["state"] == "blocked",
        "{runtime} rule-blocked step must have state=blocked (not declined): {step}"
    );

    let inspected = app
        .get_expect(&format!("/api/turns/{turn_id}/inspect"), 200)
        .await?;
    let inspected_step = inspected["harness"]
        .as_array()
        .and_then(|steps| steps.iter().find(|s| s["id"] == "shell"))
        .ok_or_else(|| format!("{runtime} missing inspected step: {inspected}"))?;
    ensure!(
        inspected_step["state"] == "blocked"
            && inspected_step["result"]
                .as_str()
                .is_some_and(|r| r.contains("blockedByRule") && r.contains("read-only")),
        "{runtime} inspected step must record rule block reason: {inspected_step}"
    );

    let log = fakes::native_log(&project_dir)?;
    if runtime == "codex" {
        ensure!(
            log.iter().any(|entry| {
                entry["taken"] == true
                    && entry["steer"].as_str().is_some_and(|text| {
                        text.contains("Minarbot rule blocked")
                            && text.contains("owner was not asked")
                            && text.contains("read-only")
                    })
            }),
            "Codex must receive turn/steer explaining Minarbot rule block: {log:?}"
        );
    } else {
        ensure!(
            log.iter().any(|entry| {
                entry["decision"] == "deny"
                    && entry["reason"].as_str().is_some_and(|text| {
                        text.contains("Blocked by Minarbot rule")
                            && text.contains("owner was not asked")
                            && text.contains("read-only")
                    })
            }),
            "Claude must receive permissionDecisionReason explaining Minarbot rule block: {log:?}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn chief_of_staff_default_full_access_and_stricter_profile_on_codex() -> Result<()> {
    verify_chief_of_staff_permissions("codex").await
}

#[tokio::test]
async fn chief_of_staff_default_full_access_and_stricter_profile_on_claude() -> Result<()> {
    verify_chief_of_staff_permissions("claude").await
}

#[tokio::test]
async fn rule_based_declines_report_rule_not_owner_on_codex() -> Result<()> {
    verify_rule_based_decline("codex").await
}

#[tokio::test]
async fn rule_based_declines_report_rule_not_owner_on_claude() -> Result<()> {
    verify_rule_based_decline("claude").await
}
