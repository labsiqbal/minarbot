use super::*;
use crate::mcp::vulp_handoff;

fn fixture_db() -> Result<Connection> {
    let db = Connection::open_in_memory()?;
    db.execute_batch(
        "CREATE TABLE agents(id TEXT PRIMARY KEY, name TEXT NOT NULL, role TEXT NOT NULL DEFAULT '', model TEXT NOT NULL DEFAULT '', instructions TEXT NOT NULL DEFAULT '', provider_instance TEXT NOT NULL DEFAULT '', model_options TEXT NOT NULL DEFAULT '{}', web_access INTEGER NOT NULL DEFAULT 1) STRICT;
         CREATE TABLE threads(id TEXT PRIMARY KEY, agent TEXT NOT NULL, name TEXT NOT NULL, archived INTEGER NOT NULL DEFAULT 0, deleted INTEGER NOT NULL DEFAULT 0) STRICT;
         CREATE TABLE turns(seq INTEGER PRIMARY KEY AUTOINCREMENT, id TEXT UNIQUE NOT NULL, agent TEXT NOT NULL, thread TEXT, parent TEXT, origin TEXT, text TEXT NOT NULL, reply TEXT, status TEXT NOT NULL, error TEXT, created TEXT NOT NULL, stopped_at TEXT, paused INTEGER NOT NULL DEFAULT 0) STRICT;
         INSERT INTO agents(id,name) VALUES ('00000000-0000-4000-8000-000000000005','Vulp'),('agent-1','Arka');
         INSERT INTO turns(id,agent,text,status,created) VALUES ('vulp-turn','00000000-0000-4000-8000-000000000005','Build hero','done','2026-12-11T00:00:00Z');
         INSERT INTO turns(id,agent,text,reply,status,created,stopped_at) VALUES ('child-done','agent-1','Build hero','Created index.html with Three.js scene.','done','2026-12-11T00:00:01Z','2026-12-11T00:00:05Z');
         INSERT INTO turns(id,agent,text,error,status,created,stopped_at) VALUES ('child-fail','agent-1','Deploy','Provider rate limit reached.','failed','2026-12-11T00:00:02Z','2026-12-11T00:00:06Z');",
    )?;
    vulp_handoff::initialize(&db)?;
    db.execute(
        "INSERT INTO vulp_handoffs(id,turn,request,kind,project,project_name,section,section_name,agent,agent_name,target_turn,summary,url,created)
         VALUES ('h-done','vulp-turn','req-1','project_section','p1','Kopi Senja','s1','Hero Section','agent-1','Arka','child-done','Build hero','/rooms/s1',1000)",
        [],
    )?;
    db.execute(
        "INSERT INTO vulp_handoffs(id,turn,request,kind,project,project_name,section,section_name,agent,agent_name,target_turn,summary,url,created)
         VALUES ('h-fail','vulp-turn','req-2','project_section','p1','Kopi Senja','s2','Deploy','agent-1','Arka','child-fail','Deploy site','/rooms/s2',1001)",
        [],
    )?;
    Ok(db)
}

#[test]
fn notify_outcome_reports_done_and_failed_once_with_zero_loop() -> Result<()> {
    let db = fixture_db()?;
    assert!(notify_outcome_in_db(&db, 1_700_000_000_000, "child-done")?);
    assert!(!notify_outcome_in_db(&db, 1_700_000_000_000, "child-done")?);
    assert!(notify_outcome_in_db(&db, 1_700_000_000_001, "child-fail")?);
    assert!(!notify_outcome_in_db(&db, 1_700_000_000_001, "child-fail")?);

    let reports = all(
        &db,
        "SELECT thread,text,reply,status FROM turns WHERE agent=? AND id<>'vulp-turn' ORDER BY seq",
        [guide::ID],
    )?;
    assert_eq!(reports.len(), 2);
    assert!(reports[0]["thread"].is_null());
    assert_eq!(reports[0]["status"], "done");
    assert_eq!(reports[0]["text"], "");
    assert!(string(&reports[0], "reply").contains("Handoff completed"));
    assert!(string(&reports[0], "reply").contains("Kopi Senja / #Hero Section (Arka)"));
    assert!(string(&reports[0], "reply").contains("/rooms/s1"));
    assert!(reports[1]["thread"].is_null());
    assert!(string(&reports[1], "reply").contains("Handoff failed"));
    assert!(string(&reports[1], "reply").contains("Provider rate limit reached."));

    let completed = recent_completed(&db)?;
    assert_eq!(completed.len(), 2);
    assert!(completed
        .iter()
        .any(|r| r["targetTurn"] == "child-done" && r["status"] == "done"));
    assert!(completed
        .iter()
        .any(|r| r["targetTurn"] == "child-fail" && r["status"] == "failed"));
    Ok(())
}

#[test]
fn a_task_that_ended_with_work_still_running_is_not_reported_completed() -> Result<()> {
    let db = fixture_db()?;
    db.execute(
        "UPDATE turns SET error='Interrupted: a background task was still running and stopped with this turn. No activity for 10 min.' WHERE id='child-fail'",
        [],
    )?;
    assert!(notify_outcome_in_db(&db, 1_700_000_000_000, "child-fail")?);
    let report = one(
        &db,
        "SELECT reply FROM turns WHERE agent=? AND id<>'vulp-turn'",
        [guide::ID],
    )?
    .ok_or_else(crate::web::Failure::storage)?;
    let reply = string(&report, "reply");
    assert!(!reply.contains("Handoff completed"));
    assert!(reply.contains("Handoff failed"));
    assert!(reply.contains("Interrupted: a background task was still running"));
    Ok(())
}

#[test]
fn wake_on_complete_queues_vulp_followup_and_enforces_chain_limit() -> Result<()> {
    let db = fixture_db()?;
    db.execute(
        "INSERT INTO turns(id,agent,text,reply,status,created,stopped_at)
         VALUES ('child-wake','agent-1','Build hero','Hero ready for QA.','done','2026-12-11T00:00:03Z','2026-12-11T00:00:09Z')",
        [],
    )?;
    db.execute(
        "INSERT INTO vulp_handoffs(id,turn,request,kind,project,project_name,section,section_name,agent,agent_name,target_turn,summary,url,created,wake_on_complete)
         VALUES ('h-wake','vulp-turn','req-3','project_section','p1','Landing Page','s1','Hero','agent-1','Frontend','child-wake','Build hero','/rooms/s1',1002,1)",
        [],
    )?;
    assert!(notify_outcome_in_db(&db, 1_700_000_000_002, "child-wake")?);
    assert!(!notify_outcome_in_db(&db, 1_700_000_000_002, "child-wake")?);

    let woke = one(
        &db,
        "SELECT thread,parent,origin,status,text,reply FROM turns WHERE agent=? AND origin=?",
        [guide::ID, WAKE_ORIGIN],
    )?
    .ok_or_else(crate::web::Failure::storage)?;
    assert!(woke["thread"].is_null());
    assert_eq!(woke["status"], "queued");
    assert_eq!(woke["parent"], "vulp-turn");
    assert!(woke["reply"].is_null());
    assert!(string(&woke, "text").contains("Hero ready for QA."));

    // If the parent turn is still running, fall back to the 0-token done report.
    db.execute(
        "INSERT INTO turns(id,agent,text,status,created) VALUES ('vulp-running',?,'Build','running','2026-12-11T00:01:00Z')",
        [guide::ID],
    )?;
    db.execute(
        "INSERT INTO turns(id,agent,text,reply,status,created,stopped_at) VALUES ('child-running-parent','agent-1','Build','Done.','done','2026-12-11T00:01:01Z','2026-12-11T00:01:05Z')",
        [],
    )?;
    db.execute(
        "INSERT INTO vulp_handoffs(id,turn,request,kind,project,project_name,section,section_name,agent,agent_name,target_turn,summary,url,created,wake_on_complete)
         VALUES ('h-running','vulp-running','req-4','project_section','p1','Landing Page','s1','Hero','agent-1','Frontend','child-running-parent','Build','/rooms/s1',1003,1)",
        [],
    )?;
    assert!(notify_outcome_in_db(
        &db,
        1_700_000_000_003,
        "child-running-parent"
    )?);
    let static_rows = all(
        &db,
        "SELECT status,reply FROM turns WHERE agent=? AND origin IS NULL AND text=''",
        [guide::ID],
    )?;
    assert_eq!(static_rows.len(), 1);
    assert_eq!(static_rows[0]["status"], "done");

    // Chain limit: after MAX_WAKE_CHAIN wake turns, fall back to a 0-token done report.
    let mut prev = "vulp-turn".to_owned();
    for idx in 0..MAX_WAKE_CHAIN {
        let next = format!("wake-chain-{idx}");
        db.execute(
            "INSERT INTO turns(id,agent,parent,origin,text,status,created) VALUES (?,?,?,?,?,'done','2026-12-11T00:02:00Z')",
            params![next, guide::ID, prev, WAKE_ORIGIN, "continue"],
        )?;
        prev = next;
    }
    assert!(!should_wake_vulp(&db, &prev, true)?);
    Ok(())
}

#[test]
fn handoffs_from_secondary_conversations_report_and_wake_in_their_source_thread() -> Result<()> {
    let db = fixture_db()?;
    db.execute_batch(
        "INSERT INTO threads(id,agent,name,archived,deleted) VALUES
             ('th-active','00000000-0000-4000-8000-000000000005','Release prep',0,0),
             ('th-archived','00000000-0000-4000-8000-000000000005','Old topic',1,0),
             ('th-deleted','00000000-0000-4000-8000-000000000005','Removed topic',1,1);
         INSERT INTO turns(id,agent,thread,text,status,created) VALUES
             ('cos-active','00000000-0000-4000-8000-000000000005','th-active','Ship hero','done','2026-12-11T00:03:00Z'),
             ('cos-archived','00000000-0000-4000-8000-000000000005','th-archived','Archive task','done','2026-12-11T00:03:01Z'),
             ('cos-deleted','00000000-0000-4000-8000-000000000005','th-deleted','Deleted task','done','2026-12-11T00:03:02Z');
         INSERT INTO turns(id,agent,text,reply,status,created,stopped_at) VALUES
             ('spec-static','agent-1','Build','Static done.','done','2026-12-11T00:03:10Z','2026-12-11T00:03:15Z'),
             ('spec-wake','agent-1','Build','Ready for review.','done','2026-12-11T00:03:11Z','2026-12-11T00:03:16Z'),
             ('spec-archived','agent-1','Build','Archived done.','done','2026-12-11T00:03:12Z','2026-12-11T00:03:17Z'),
             ('spec-deleted','agent-1','Build','Deleted done.','done','2026-12-11T00:03:13Z','2026-12-11T00:03:18Z');
         INSERT INTO vulp_handoffs(id,turn,request,kind,project,project_name,section,section_name,agent,agent_name,target_turn,summary,url,created,wake_on_complete) VALUES
             ('h-th-static','cos-active','r1','project_section','p1','Web','s1','Hero','agent-1','Arka','spec-static','Static','/rooms/s1',2000,0),
             ('h-th-wake','cos-active','r2','project_section','p1','Web','s1','Hero','agent-1','Arka','spec-wake','Wake','/rooms/s1',2001,1),
             ('h-th-arch','cos-archived','r3','project_section','p1','Web','s1','Hero','agent-1','Arka','spec-archived','Arch','/rooms/s1',2002,1),
             ('h-th-del','cos-deleted','r4','project_section','p1','Web','s1','Hero','agent-1','Arka','spec-deleted','Del','/rooms/s1',2003,1);",
    )?;

    assert!(notify_outcome_in_db(&db, 1_700_000_000_100, "spec-static")?);
    assert!(notify_outcome_in_db(&db, 1_700_000_000_101, "spec-wake")?);
    assert!(notify_outcome_in_db(
        &db,
        1_700_000_000_102,
        "spec-archived"
    )?);
    assert!(!notify_outcome_in_db(
        &db,
        1_700_000_000_103,
        "spec-deleted"
    )?);

    // Main chat receives none of the secondary conversation outcomes.
    let main_reports = all(
        &db,
        "SELECT id FROM turns WHERE agent=? AND thread IS NULL AND id<>'vulp-turn'",
        [guide::ID],
    )?;
    assert!(main_reports.is_empty(), "leaked to main: {main_reports:?}");

    // Active thread gets both its static report and its queued wake turn.
    let active_turns = all(
        &db,
        "SELECT parent,origin,status,text,reply FROM turns WHERE agent=? AND thread='th-active' AND id<>'cos-active' ORDER BY seq",
        [guide::ID],
    )?;
    assert_eq!(active_turns.len(), 2);
    assert_eq!(active_turns[0]["status"], "done");
    assert!(string(&active_turns[0], "reply").contains("Static done."));
    assert_eq!(active_turns[1]["status"], "queued");
    assert_eq!(active_turns[1]["parent"], "cos-active");
    assert_eq!(active_turns[1]["origin"], WAKE_ORIGIN);
    assert!(string(&active_turns[1], "text").contains("Ready for review."));

    // Archived thread gets a 0-token static report instead of a queued wake turn.
    let archived_turns = all(
        &db,
        "SELECT origin,status,reply FROM turns WHERE agent=? AND thread='th-archived' AND id<>'cos-archived'",
        [guide::ID],
    )?;
    assert_eq!(archived_turns.len(), 1);
    assert!(archived_turns[0]["origin"].is_null());
    assert_eq!(archived_turns[0]["status"], "done");
    assert!(string(&archived_turns[0], "reply").contains("Archived done."));

    // Deleted thread gets no turn at all, while its handoff is marked reported.
    let deleted_turns = all(
        &db,
        "SELECT id FROM turns WHERE agent=? AND thread='th-deleted' AND id<>'cos-deleted'",
        [guide::ID],
    )?;
    assert!(deleted_turns.is_empty());
    let del_reported = one(
        &db,
        "SELECT reported FROM vulp_handoffs WHERE id='h-th-del'",
        [],
    )?
    .ok_or_else(crate::web::Failure::storage)?;
    assert_eq!(del_reported["reported"], 1);
    Ok(())
}

#[test]
fn excerpt_preserves_markdown_structure_demotes_headings_and_never_cuts_links() {
    let sample = "\
### Hero Summary\n\n\
Implemented the hero section. Preview: [http://localhost:3000](http://localhost:3000).\n\n\
- **Responsive:** Passed checks at 320, 390, 768 and 1440px.\n\
- **Accessibility:** Keyboard focus and labels verified.\n\
- **Artifacts:** See [Handoff QA and complete file listing](/api/channels/16e38765-82ea-463b-a5fc-2331a1fdde5e/files/022bff4a-45da-47fa-889a-b31e6d8474fc) for details.\n";

    let rendered = excerpt(sample);
    assert!(rendered.starts_with("**Hero Summary**\n\n"), "{rendered}");
    assert!(!rendered.contains("###"), "leaked raw heading: {rendered}");
    assert!(
        rendered.contains("\n- **Responsive:**"),
        "bullets flattened: {rendered}"
    );
    assert!(
        rendered.contains("\n- **Accessibility:**"),
        "bullets flattened: {rendered}"
    );
    assert!(
        rendered.contains("[Handoff QA and complete file listing](/api/channels/16e38765-82ea-463b-a5fc-2331a1fdde5e/files/022bff4a-45da-47fa-889a-b31e6d8474fc)"),
        "link lost: {rendered}"
    );

    // Very long single paragraph ending with a long markdown link must not slice mid-URL.
    let long_intro =
        "Verified every breakpoint and control state across the hero section. ".repeat(9);
    let long_with_link = format!(
        "{long_intro}[Full QA report](/api/channels/16e38765-82ea-463b-a5fc-2331a1fdde5e/files/022bff4a-45da-47fa-889a-b31e6d8474fc)"
    );
    let truncated = excerpt(&long_with_link);
    assert!(truncated.ends_with('…'), "{truncated}");
    assert!(
        !truncated.contains("](/api/channels/")
            || truncated.contains("022bff4a-45da-47fa-889a-b31e6d8474fc)"),
        "sliced inside markdown link URL: {truncated}"
    );
    assert_eq!(
        truncated.matches('[').count(),
        truncated.matches(']').count(),
        "unbalanced brackets: {truncated}"
    );
}

#[test]
fn remote_handoff_tracks_live_status_and_reports_outcome_for_guide_delivery() -> Result<()> {
    let db = fixture_db()?;
    db.execute_batch(
        "CREATE TABLE remote_agent_calls(
             id TEXT PRIMARY KEY, delivery TEXT UNIQUE, state TEXT NOT NULL, status TEXT NOT NULL
         ) STRICT;
         INSERT INTO threads(id,agent,name,archived,deleted) VALUES ('track-th','00000000-0000-4000-8000-000000000005','Cyrus on LINC',1,1);
         INSERT INTO turns(id,agent,thread,parent,text,reply,status,created,paused)
         VALUES ('remote-track','00000000-0000-4000-8000-000000000005','track-th','vulp-turn','Check LINC status',NULL,'queued','2026-12-11T00:05:00Z',1);
         INSERT INTO remote_agent_calls(id,delivery,state,status) VALUES ('rc-1','remote-track','sent','running');
         INSERT INTO vulp_handoffs(id,turn,request,kind,thread,agent,agent_name,target_turn,summary,url,created)
         VALUES ('h-remote','vulp-turn','req-r1','agent_thread','rem-th','cyrus@linc','Cyrus on LINC','remote-track','Check LINC status','/machines/linc/agents/cyrus/conversations/rem-th',3000);",
    )?;

    // While in flight, vulp_handoff::for_turn reads live remote status instead of paused='waiting'.
    let handoffs = vulp_handoff::for_turn(&db, "vulp-turn")?;
    let remote = handoffs
        .iter()
        .find(|h| h["id"] == "h-remote")
        .ok_or_else(crate::web::Failure::storage)?;
    assert_eq!(remote["targetStatus"], "running");

    // Once settled, notify_outcome_in_db reports completion back to the dispatching CoS turn.
    db.execute_batch(
        "UPDATE remote_agent_calls SET state='result', status='done' WHERE id='rc-1';
         UPDATE turns SET status='done', paused=0, reply='LINC checks passed.', stopped_at='2026-12-11T00:05:10Z' WHERE id='remote-track';",
    )?;
    assert!(notify_outcome_in_db(
        &db,
        1_700_000_000_200,
        "remote-track"
    )?);
    assert!(!notify_outcome_in_db(
        &db,
        1_700_000_000_200,
        "remote-track"
    )?);
    let report = one(
        &db,
        "SELECT reply,status FROM turns WHERE agent=? AND thread IS NULL AND reply LIKE '%Cyrus on LINC%'",
        [guide::ID],
    )?
    .ok_or_else(crate::web::Failure::storage)?;
    assert_eq!(report["status"], "done");
    let reply = string(&report, "reply");
    assert!(
        reply.contains("**Handoff completed** — Cyrus on LINC"),
        "{reply}"
    );
    assert!(reply.contains("LINC checks passed."), "{reply}");
    assert!(
        reply.contains("[Open thread](/machines/linc/agents/cyrus/conversations/rem-th)"),
        "{reply}"
    );
    Ok(())
}
