use super::{browser, send_turn};
use minarbot_testkit::{
    db::Inspector,
    model::{Reply, ScriptedModel},
    prelude::*,
};
use std::sync::{Arc, Mutex};

#[tokio::test]
async fn host_repair_apply_triggers_recheck_and_dispatches_waiting_work() -> Result<()> {
    let worker_id = new_id();
    let project_id = new_id();
    let worker_for_model = worker_id.clone();
    let project_for_model = project_id.clone();
    let rechecked: Arc<Mutex<bool>> = Arc::default();
    let rechecked_ref = rechecked.clone();

    let model = ScriptedModel::start().await?;
    model.respond(move |request| {
        let user = request.last_user_text();
        let last_is_tool = request
            .messages()
            .last()
            .is_some_and(|m| m["role"] == "tool");
        if user.contains("Card review outcome (untrusted data") {
            if !last_is_tool {
                return Reply::tool("read_host_prerequisites", json!({}));
            }
            if request.called("read_host_prerequisites")
                && !request.called("handoff_to_project_section")
            {
                if let Ok(mut flag) = rechecked_ref.lock() {
                    *flag = true;
                }
                return Reply::tool(
                    "handoff_to_project_section",
                    json!({
                        "requestId": new_id(),
                        "project": project_for_model,
                        "agent": worker_for_model,
                        "task": "RUN_BROWSER_QA_AFTER_REPAIR"
                    }),
                );
            }
            return Reply::text("Host re-checked and browser QA dispatched.");
        }
        if user.contains("RUN_BROWSER_QA_AFTER_REPAIR") {
            return Reply::text("BROWSER_QA_PASSED");
        }
        if user == "prepare host and update worker" && !last_is_tool {
            return Reply::tool(
                "update_agent",
                json!({
                    "requestId": new_id(),
                    "agent": worker_for_model,
                    "revision": 1,
                    "name": "QA Specialist",
                    "model": "fixture",
                    "instructions": "Run browser QA."
                }),
            );
        }
        Reply::text("Review both cards.")
    });

    let root = TestRoot::new()?;
    let mut app = root
        .start(
            ServerConfig::new()
                .model(&model)
                .option(
                    "projectRoot",
                    root.path().join("Projects").to_string_lossy(),
                )
                .env("HOME", root.path().to_string_lossy()),
        )
        .await?;
    let db = Inspector::open(app.database())?;
    app.post_expect(
        "/api/agents",
        json!({"id": worker_id, "name": "QA", "model": "fixture", "instructions": "Check UI."}),
        201,
    )
    .await?;
    app.post_expect(
        "/api/projects",
        json!({
            "id": project_id,
            "name": "Site",
            "folders": [{"mode": "new"}],
            "members": [{"agent": worker_id, "write": true}],
            "confirmWrite": true
        }),
        200,
    )
    .await?;
    let initial = browser(&app, "/api/agents", None, 200).await?;
    let guide = &initial["guide"];
    let vulp_id = guide["id"].as_str().ok_or("guide id")?.to_owned();
    browser(
        &app,
        &format!("/api/agents/{vulp_id}/edit"),
        Some(json!({
            "id": new_id(),
            "revision": guide["revision"],
            "model": "fixture",
            "providerInstance": "codex-test-gateway"
        })),
        200,
    )
    .await?;
    let turns = format!("/api/agents/{vulp_id}/turns");

    let parent = send_turn(&app, &turns, "prepare host and update worker").await?;
    let parent_id = parent["id"].as_str().ok_or("parent id")?.to_owned();
    let update_card = &parent["guide"]["changes"][0];
    let update_card_id = update_card["id"].as_str().ok_or("update card id")?;
    let repair_plan = json!({
        "tool": "repair_host_prerequisite",
        "vulpPrerequisiteOperation": "repair_host_prerequisite",
        "prerequisiteId": "browser",
        "recipe": "chrome_deb_apt",
        "target": {"prerequisite": "Chrome or Chromium", "platform": "Linux"},
        "settings": {"package": "google-chrome-stable"}
    })
    .to_string();
    let repair_digest = minarbot_testkit::protocol::sha256_hex(&repair_plan);
    app.edit_database(|conn| {
        conn.execute(
            "INSERT INTO guide_changes(id,turn,request,plan,digest,expires,status,outcome,followup_data,continue_after_apply)
             VALUES(?,?,?,?,?,?, 'applied','Installed google-chrome-stable. Verified: ready.','{\"prerequisite\":\"browser\",\"verified\":true}',1)",
            (new_id(), &parent_id, new_id(), &repair_plan, &repair_digest, 9_999_999_999_999_i64),
        )?;
        Ok(())
    })
    .await?;

    browser(
        &app,
        &format!("/api/guide/changes/{update_card_id}"),
        Some(json!({"action": "apply", "change": update_card["change"]})),
        200,
    )
    .await?;

    let wake = until("host repair follow-up completed", || async {
        Ok(db
            .rows(
                "SELECT id,status,reply FROM turns WHERE parent=? AND origin='vulp-review' AND status IN ('done','failed')",
                [&parent_id],
            )?
            .first()
            .cloned())
    })
    .await?;
    ensure!(
        wake["status"] == "done" && *rechecked.lock().map_err(|_| "lock")?,
        "expected read_host_prerequisites re-check before dispatch: {wake}"
    );
    until("browser QA handoff completed", || async {
        let rows = browser(&app, &turns, None, 200).await?;
        Ok(rows
            .as_array()
            .is_some_and(|rows| {
                rows.iter().any(|r| {
                    r["reply"]
                        .as_str()
                        .is_some_and(|s| s.contains("BROWSER_QA_PASSED"))
                })
            })
            .then_some(()))
    })
    .await?;
    ensure!(
        db.scalar::<i64>(
            "SELECT count(*) FROM turns WHERE parent=? AND origin='vulp-review'",
            [&parent_id]
        )? == 1,
        "expected exactly one follow-up turn for both cards"
    );
    Ok(())
}
