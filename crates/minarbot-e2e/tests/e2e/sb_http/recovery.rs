use super::*;

/// Fill the recipient's one shared slot in another room. A direct message
/// has its own lane and can no longer hold an assigned section turn in queue.
pub(super) async fn occupy_slot(
    app: &Server,
    model: &ControlModel,
    agent: &Value,
    path: &str,
) -> Result<Deferred> {
    let edit = format!("/api/agents/{}/edit", id(agent)?);
    app.post_expect(
        &edit,
        json!({
            "id": new_id(), "revision": agent["revision"], "threadLimit": 1,
            "name": agent["name"], "model": agent["model"],
            "instructions": agent["instructions"]
        }),
        200,
    )
    .await?;
    app.post_expect(path, json!({"id": new_id(), "text": "hang"}), 202)
        .await?;
    let held = model.deferred().await?;
    last_status(app, path, "running").await?;
    Ok(held)
}
