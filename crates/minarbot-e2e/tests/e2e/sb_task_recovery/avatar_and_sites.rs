//! Avatar removal and site tools in direct and side conversations.

use super::support::{
    agent_body, channel_payload, insert_channel, insert_thread, lookup_data, result_content,
    side_payload, status_of,
};
use crate::sb_task_support::{field, stage, start};
use minarbot_testkit::prelude::*;
use minarbot_testkit::task_bridge::TaskFixture;

async fn avatar_removal(side: bool) -> Result<()> {
    let f = TaskFixture::new(&["set_avatar"], None).await?;
    let payload = if side {
        Some(side_payload(
            &insert_thread(&f, &f.owner.account_id)?,
            "Remove avatar",
        ))
    } else {
        None
    };
    let mut task = start(&f, &f.owner, payload).await?;
    let snapshot = f
        .task_op(
            "context",
            &task.id,
            json!({"requestId": new_id(), "ownership": task.ownership, "expectedTaskRevision": 2}),
            &task.token,
        )
        .await?
        .expect_ok()?;
    ensure!(
        snapshot.data()["snapshot"]["profile"]["avatarRevision"] == 0,
        "avatar revision: {}",
        snapshot.body
    );
    let removed = stage(
        &f,
        &mut task,
        &json!({"image": null, "revision": 0}),
        "set_avatar",
    )
    .await?
    .run(&f)
    .await?
    .expect_ok()?;
    ensure!(
        result_content(&removed) == json!({"revision": 1, "present": false}),
        "first removal: {}",
        removed.body
    );
    for revision in [
        json!(-1),
        json!(1.5),
        json!("1"),
        json!(9_007_199_254_740_991_i64),
    ] {
        ensure!(
            status_of(
                &f,
                &mut task,
                json!({"image": null, "revision": revision}),
                "set_avatar"
            )
            .await?
                == 400,
            "revision {revision}"
        );
    }
    for image in [None, Some(json!(12)), Some(json!({})), Some(json!("bad"))] {
        let mut args = json!({"revision": 1});
        if let Some(image) = image.clone() {
            args["image"] = image;
        }
        ensure!(
            status_of(&f, &mut task, args, "set_avatar").await? == 400,
            "image {image:?}"
        );
    }
    ensure!(
        status_of(
            &f,
            &mut task,
            json!({"image": new_id(), "revision": 1}),
            "set_avatar"
        )
        .await?
            == 422,
        "unknown image"
    );
    ensure!(
        status_of(
            &f,
            &mut task,
            json!({"image": null, "revision": 0}),
            "set_avatar"
        )
        .await?
            == 409,
        "stale revision"
    );
    f.db().execute(
        "UPDATE agent_avatars SET image=?,revision=2 WHERE agent=?",
        (b"saved image".to_vec(), f.agent.clone()),
    )?;
    let deletion = stage(
        &f,
        &mut task,
        &json!({"image": null, "revision": 2}),
        "set_avatar",
    )
    .await?;
    f.db().execute_batch("CREATE TRIGGER fail_avatar_result BEFORE INSERT ON task_results BEGIN SELECT RAISE(ABORT,'avatar result failed'); END")?;
    deletion.run(&f).await?.expect_code("storage_failed")?;
    ensure!(
        field(
            &f,
            "SELECT revision FROM agent_avatars WHERE agent=?",
            [&f.agent],
            "revision"
        )? == 2,
        "failed removal changed the revision"
    );
    ensure!(
        f.db()
            .blob("SELECT image FROM agent_avatars WHERE agent=?", [&f.agent])?
            == b"saved image",
        "failed removal deleted the image"
    );
    f.db().execute_batch("DROP TRIGGER fail_avatar_result")?;
    let saved = deletion.run(&f).await?.expect_ok()?;
    ensure!(
        result_content(&saved) == json!({"revision": 3, "present": false}),
        "removal: {}",
        saved.body
    );
    ensure!(
        field(
            &f,
            "SELECT image FROM agent_avatars WHERE agent=?",
            [&f.agent],
            "image"
        )?
        .is_null(),
        "image kept"
    );
    f.db().execute(
        "UPDATE agent_avatars SET image=?,revision=4 WHERE agent=?",
        (b"later image".to_vec(), f.agent.clone()),
    )?;
    ensure!(
        deletion.run(&f).await?.body == saved.body,
        "removal receipt"
    );
    ensure!(
        field(
            &f,
            "SELECT revision FROM agent_avatars WHERE agent=?",
            [&f.agent],
            "revision"
        )? == 4,
        "receipt replay removed again"
    );
    let stale = stage(
        &f,
        &mut task,
        &json!({"image": null, "revision": 4}),
        "set_avatar",
    )
    .await?;
    f.db().execute(
        "UPDATE agent_avatars SET revision=5 WHERE agent=?",
        [&f.agent],
    )?;
    stale.run(&f).await?.expect_code("context_stale")?;
    let revision = lookup_data(&f, &f.owner, &task.id).await?["revision"].clone();
    f.control(
        &f.owner,
        &task.id,
        json!({"requestId": new_id(), "expectedRevision": revision, "operation": "cancel"}),
    )
    .await?
    .expect_ok()?;
    ensure!(
        deletion.run(&f).await?.body == saved.body,
        "receipt after cancel"
    );
    f.db().execute(
        "INSERT INTO collaborator_agents VALUES (?,?,?,1,1)",
        [&f.project, &f.member.account_id, &f.agent],
    )?;
    f.db().execute(
        "INSERT INTO response_policies VALUES (?,?,?,1,1)",
        [&f.project, &f.member.account_id, &f.agent],
    )?;
    let mut member = start(&f, &f.member, None).await?;
    let member_delete = stage(
        &f,
        &mut member,
        &json!({"image": null, "revision": 5}),
        "set_avatar",
    )
    .await?;
    ensure!(
        result_content(&member_delete.run(&f).await?.expect_ok()?)
            == json!({"revision": 6, "present": false}),
        "member removal"
    );
    f.db().execute(
        "UPDATE collaborator_agents SET enabled=0,revision=2 WHERE project=? AND account=? AND agent=?",
        [&f.project, &f.member.account_id, &f.agent],
    )?;
    member_delete
        .run(&f)
        .await?
        .expect_code("execution_denied")?;
    let channel = insert_channel(&f)?;
    let mut room = start(&f, &f.owner, Some(channel_payload(&channel, "Room avatar"))).await?;
    let context = f
        .task_op(
            "context",
            &room.id,
            json!({"requestId": new_id(), "ownership": room.ownership, "expectedTaskRevision": 2}),
            &room.token,
        )
        .await?
        .expect_ok()?;
    ensure!(
        context.data()["snapshot"]["tools"] == json!([]),
        "channel tools: {}",
        context.body
    );
    stage(
        &f,
        &mut room,
        &json!({"image": null, "revision": 6}),
        "set_avatar",
    )
    .await?
    .run(&f)
    .await?
    .expect_code("execution_denied")?;
    Ok(())
}

#[tokio::test]
async fn canonical_avatar_removal_in_direct_preserves_cas_rollback_scope_and_exact_results(
) -> Result<()> {
    avatar_removal(false).await
}

#[tokio::test]
async fn canonical_avatar_removal_in_side_preserves_cas_rollback_scope_and_exact_results(
) -> Result<()> {
    avatar_removal(true).await
}

async fn sites(side: bool) -> Result<()> {
    let f = TaskFixture::new(&["list_sites", "delete_site"], None).await?;
    let other = new_id();
    f.human(
        minarbot_testkit::http::Method::POST,
        "/api/projects",
        Some(json!({"requestId": new_id(), "id": other, "name": "Other"})),
        &f.owner,
    )
    .await?;
    let peer = new_id();
    let mut body = agent_body(&peer, "Peer", &f);
    body["instructions"] = json!("Peer");
    f.human(
        minarbot_testkit::http::Method::POST,
        "/api/agents",
        Some(body),
        &f.owner,
    )
    .await?
    .expect_ok()?;
    let seed = |id: String,
                project: &str,
                account: &str,
                agent: &str,
                visibility: &str,
                mapped: bool,
                root: &str|
     -> Result<String> {
        let source = "<p>PRIVATE_SITE_SOURCE</p>";
        f.db().execute(
            "INSERT INTO local_sites(id,agent,name,source,html,revision,updated) VALUES (?,?,'Scoped site',?,?,1,'2026-11-18T11:06:40.000Z')",
            [&id, agent, source, source],
        )?;
        if mapped {
            f.db().execute(
                "INSERT INTO record_scopes VALUES ('local_sites',?,?,?,?, 'agent',?)",
                [
                    json!([id]).to_string(),
                    account.to_owned(),
                    project.to_owned(),
                    visibility.to_owned(),
                    root.to_owned(),
                ],
            )?;
        }
        Ok(id)
    };
    let (owner, member, agent) = (
        f.owner.account_id.clone(),
        f.member.account_id.clone(),
        f.agent.clone(),
    );
    let mut sites = Vec::new();
    for n in 0..12 {
        sites.push(seed(
            format!("00000000-0000-4000-8000-{n:012}"),
            &f.project,
            &owner,
            &agent,
            "owner",
            true,
            &agent,
        )?);
    }
    let private_site = seed(new_id(), &f.project, &member, &agent, "owner", true, &agent)?;
    let foreign = seed(new_id(), &other, &owner, &agent, "owner", true, &agent)?;
    let foreign_agent = seed(new_id(), &f.project, &owner, &peer, "owner", true, &peer)?;
    let unmapped = seed(new_id(), &f.project, &owner, &agent, "owner", false, &agent)?;
    let wrong_root = seed(new_id(), &f.project, &owner, &agent, "owner", true, &peer)?;
    let deleted = seed(new_id(), &f.project, &owner, &agent, "owner", true, &agent)?;
    f.db()
        .execute("UPDATE local_sites SET deleted=1 WHERE id=?", [&deleted])?;
    let payload = if side {
        Some(side_payload(&insert_thread(&f, &owner)?, "Sites"))
    } else {
        None
    };
    let mut task = start(&f, &f.owner, payload).await?;
    let first = result_content(
        &stage(&f, &mut task, &json!({}), "list_sites")
            .await?
            .run(&f)
            .await?
            .expect_ok()?,
    );
    let ids = |value: &Value| -> Vec<Value> {
        value["sites"]
            .as_array()
            .map(|rows| rows.iter().map(|row| row["id"].clone()).collect())
            .unwrap_or_default()
    };
    ensure!(
        ids(&first) == sites[..10].iter().map(|id| json!(id)).collect::<Vec<_>>(),
        "first page: {first}"
    );
    ensure!(first["next_after"] == sites[9].as_str(), "cursor: {first}");
    ensure!(
        !first.to_string().contains("PRIVATE_SITE_SOURCE"),
        "site source listed"
    );
    let after = first["next_after"].as_str().ok_or("cursor")?.to_uppercase();
    let last = result_content(
        &stage(&f, &mut task, &json!({"after": after}), "list_sites")
            .await?
            .run(&f)
            .await?
            .expect_ok()?,
    );
    ensure!(
        ids(&last) == sites[10..].iter().map(|id| json!(id)).collect::<Vec<_>>(),
        "last page: {last}"
    );
    ensure!(last["next_after"].is_null(), "last cursor: {last}");
    for after in [json!(0), json!([]), json!({}), json!("bad")] {
        ensure!(
            status_of(&f, &mut task, json!({"after": after}), "list_sites").await? == 400,
            "cursor {after}"
        );
    }
    for site in [
        &private_site,
        &foreign,
        &foreign_agent,
        &unmapped,
        &wrong_root,
    ] {
        ensure!(
            status_of(
                &f,
                &mut task,
                json!({"site": site, "revision": 1}),
                "delete_site"
            )
            .await?
                == 404,
            "site {site} visible"
        );
    }
    for revision in [json!(0), json!(1.5), json!(9_007_199_254_740_991_i64)] {
        ensure!(
            status_of(
                &f,
                &mut task,
                json!({"site": sites[0], "revision": revision}),
                "delete_site"
            )
            .await?
                == 400,
            "revision {revision}"
        );
    }
    ensure!(
        status_of(
            &f,
            &mut task,
            json!({"site": sites[0], "revision": 2}),
            "delete_site"
        )
        .await?
            == 409,
        "stale revision"
    );
    let deletion = stage(
        &f,
        &mut task,
        &json!({"site": sites[0], "revision": 1}),
        "delete_site",
    )
    .await?;
    f.db().execute_batch("CREATE TRIGGER fail_site_result BEFORE INSERT ON task_results BEGIN SELECT RAISE(ABORT,'site result failed'); END")?;
    deletion.run(&f).await?.expect_code("storage_failed")?;
    ensure!(
        field(
            &f,
            "SELECT revision FROM local_sites WHERE id=?",
            [&sites[0]],
            "revision"
        )? == 1,
        "failed deletion revision"
    );
    ensure!(
        field(
            &f,
            "SELECT deleted FROM local_sites WHERE id=?",
            [&sites[0]],
            "deleted"
        )? == 0,
        "failed deletion deleted"
    );
    f.db().execute_batch("DROP TRIGGER fail_site_result")?;
    let saved = deletion.run(&f).await?.expect_ok()?;
    ensure!(
        result_content(&saved)
            == json!({"id": sites[0], "name": "Scoped site", "revision": 2, "deleted": 1, "path": null}),
        "deletion: {}",
        saved.body
    );
    ensure!(
        deletion.run(&f).await?.body == saved.body,
        "deletion receipt"
    );
    ensure!(
        field(
            &f,
            "SELECT source FROM local_sites WHERE id=?",
            [&sites[0]],
            "source"
        )? == "",
        "source kept"
    );
    ensure!(
        status_of(
            &f,
            &mut task,
            json!({"site": sites[0], "revision": 2}),
            "delete_site"
        )
        .await?
            == 410,
        "deleted site"
    );
    let revision = lookup_data(&f, &f.owner, &task.id).await?["revision"].clone();
    f.control(
        &f.owner,
        &task.id,
        json!({"requestId": new_id(), "expectedRevision": revision, "operation": "cancel"}),
    )
    .await?
    .expect_ok()?;
    ensure!(
        deletion.run(&f).await?.body == saved.body,
        "receipt after cancel"
    );
    f.db().execute(
        "INSERT INTO collaborator_agents VALUES (?,?,?,1,1)",
        [&f.project, &member, &agent],
    )?;
    f.db().execute(
        "INSERT INTO response_policies VALUES (?,?,?,1,1)",
        [&f.project, &member, &agent],
    )?;
    let mut member_task = start(&f, &f.member, None).await?;
    let shared = seed(
        new_id(),
        &f.project,
        &owner,
        &agent,
        "project",
        true,
        &agent,
    )?;
    let own = result_content(
        &stage(
            &f,
            &mut member_task,
            &json!({"site": private_site, "revision": 1}),
            "delete_site",
        )
        .await?
        .run(&f)
        .await?
        .expect_ok()?,
    );
    ensure!(own["deleted"] == 1, "member private site: {own}");
    ensure!(
        status_of(
            &f,
            &mut member_task,
            json!({"site": sites[1], "revision": 1}),
            "delete_site"
        )
        .await?
            == 404,
        "member deleted owner site"
    );
    let project_site = result_content(
        &stage(
            &f,
            &mut member_task,
            &json!({"site": shared, "revision": 1}),
            "delete_site",
        )
        .await?
        .run(&f)
        .await?
        .expect_ok()?,
    );
    ensure!(project_site["deleted"] == 1, "project site: {project_site}");
    let channel = insert_channel(&f)?;
    for name in ["list_sites", "delete_site"] {
        let mut room = start(&f, &f.owner, Some(channel_payload(&channel, "Room sites"))).await?;
        let args = if name == "list_sites" {
            json!({})
        } else {
            json!({"site": sites[1], "revision": 1})
        };
        stage(&f, &mut room, &args, name)
            .await?
            .run(&f)
            .await?
            .expect_code("execution_denied")?;
    }
    Ok(())
}

#[tokio::test]
async fn canonical_sites_in_direct_page_scoped_metadata_and_retain_atomic_deletion() -> Result<()> {
    sites(false).await
}

#[tokio::test]
async fn canonical_sites_in_side_page_scoped_metadata_and_retain_atomic_deletion() -> Result<()> {
    sites(true).await
}
