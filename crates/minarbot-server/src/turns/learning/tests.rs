use super::*;
use crate::db;

struct Scratch(std::path::PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn fixture_db() -> crate::db::Result<(Scratch, db::Database, String)> {
    let scratch = Scratch(
        std::env::temp_dir().join(format!("minarbot-learning-test-{}", uuid::Uuid::new_v4())),
    );
    std::fs::create_dir(&scratch.0)?;
    let path = scratch.0.join("minarbot.sqlite");
    let database = db::open(&path, false, 0)?;
    crate::files::init(&database.connection)?;
    crate::data::initialize(&database)?;
    crate::turns::initialize(&database.connection).map_err(|e| e.message)?;
    let agent = uuid::Uuid::new_v4().to_string();
    database.connection.execute(
        "INSERT INTO agents(id,name,model,instructions) VALUES(?,'Vulp','mock','Be helpful.')",
        [&agent],
    )?;
    Ok((scratch, database, agent))
}

fn insert_turn(
    db: &Connection,
    agent: &str,
    status: &str,
    reply: &str,
    error: Option<&str>,
) -> crate::db::Result<String> {
    let id = uuid::Uuid::new_v4().to_string();
    db.execute(
        "INSERT INTO turns(id,agent,text,reply,status,error,created) VALUES(?,?,'Task prompt',?,?,?,'2026-12-01T00:00:00.000Z')",
        params![id, agent, reply, status, error],
    )?;
    Ok(id)
}

#[test]
fn deterministic_scoring_reflects_signals_feedback_and_custom_weights() -> crate::db::Result<()> {
    let (_s, database, agent) = fixture_db()?;
    let db = &database.connection;

    // 1. Clean verified run with thumbs up -> near 100
    let good = insert_turn(
        db,
        &agent,
        "done",
        "## Summary\n- Fixed the bug cleanly and verified tests.",
        None,
    )?;
    db.execute(
        "INSERT INTO turn_verification(turn,nudged,review,kind,stamp) VALUES(?,0,'All checks passed','command','[]')",
        [&good],
    )?;
    db.execute(
        "INSERT INTO turn_feedback(turn,rating,note,updated) VALUES(?,1,'Great',1000)",
        [&good],
    )?;
    let good_score = scoring::score_turn(db, &good, 1000)
        .map_err(|e| e.message)?
        .ok_or("good score missing")?;
    assert_eq!(good_score["total"].as_i64(), Some(100));
    assert_eq!(good_score["outcome"].as_i64(), Some(100));
    assert_eq!(good_score["interventions"].as_i64(), Some(100));
    assert_eq!(good_score["efficiency"].as_i64(), Some(100));
    assert_eq!(good_score["quality"].as_i64(), Some(100));
    assert_eq!(
        good_score["breakdown"]["outcome"]["sources"]["feedback"].as_str(),
        Some("up")
    );

    // 2. Run with failed steps, user question, approval, and thumbs down -> low score
    let rough = insert_turn(db, &agent, "done", "Done.", None)?;
    db.execute(
        "INSERT INTO turn_step_diagnostics(turn,id,failed) VALUES(?,'s1',1),(?,'s2',1)",
        [&rough, &rough],
    )?;
    db.execute(
        "INSERT INTO questions(id,turn,call_id,call,prompt,choices,after_output,after_action) VALUES('q1',?,'c1','{}','Which?','[]',0,0)",
        [&rough],
    )?;
    db.execute(
        "INSERT INTO harness_approvals(id,turn,agent,runtime,workspace,kind,description,input,state) VALUES('a1',?,?,'codex','/tmp','exec','run','{}','approved')",
        [&rough, &agent],
    )?;
    db.execute(
        "INSERT INTO turn_feedback(turn,rating,note,updated) VALUES(?,-1,'Wrong file',2000)",
        [&rough],
    )?;
    let rough_score = scoring::score_turn(db, &rough, 2000)
        .map_err(|e| e.message)?
        .ok_or("rough score missing")?;
    assert!(rough_score["total"].as_i64().unwrap_or(100) < 65);
    assert_eq!(rough_score["outcome"].as_i64(), Some(50));
    assert_eq!(rough_score["interventions"].as_i64(), Some(65));
    assert_eq!(rough_score["efficiency"].as_i64(), Some(76));

    // 3. Editable weights validation & recomputation
    let bad = scoring::save_weights(
        db,
        &json!({"outcome":50,"interventions":50,"efficiency":10,"quality":0}),
    );
    assert!(bad.is_err());
    let updated = scoring::save_weights(
        db,
        &json!({"outcome":70,"interventions":10,"efficiency":10,"quality":10}),
    )
    .map_err(|e| e.message)?;
    assert_eq!(updated.outcome, 70);
    let rescored = scoring::score_turn(db, &rough, 3000)
        .map_err(|e| e.message)?
        .ok_or("rescored missing")?;
    assert_eq!(
        rescored["breakdown"]["weights"]["outcome"].as_i64(),
        Some(70)
    );
    Ok(())
}

#[test]
fn daily_learning_loop_proposes_never_auto_approves_and_supports_approve_and_revert(
) -> crate::db::Result<()> {
    let (_s, database, agent) = fixture_db()?;
    let db = &database.connection;
    let base_time = 1_700_000_000_000i64;

    // 2 runs is below MIN_PATTERN_RUNS (3) -> zero proposals
    for i in 0..2 {
        let t = insert_turn(db, &agent, "done", "Worked on it.", None)?;
        db.execute(
            "INSERT INTO turn_step_diagnostics(turn,id,failed) VALUES(?,'f1',1)",
            [&t],
        )?;
        scoring::score_turn(db, &t, base_time + i * 1000).map_err(|e| e.message)?;
    }
    let early = loop_runner::run_for_agent(db, &agent, base_time + 5_000).map_err(|e| e.message)?;
    assert_eq!(early["proposalsCreated"].as_i64(), Some(0));

    // Add a 3rd failing-step run -> daily/manual run proposes a new_skill, strictly pending!
    let t3 = insert_turn(db, &agent, "done", "Retried command.", None)?;
    db.execute(
        "INSERT INTO turn_step_diagnostics(turn,id,failed) VALUES(?,'f1',1)",
        [&t3],
    )?;
    scoring::score_turn(db, &t3, base_time + 10_000).map_err(|e| e.message)?;

    let run = loop_runner::run_for_agent(db, &agent, base_time + 20_000).map_err(|e| e.message)?;
    assert_eq!(run["proposalsCreated"].as_i64(), Some(1));

    // Confirm nothing was auto-applied to skills table!
    let skills_before: i64 = db.query_row("SELECT count(*) FROM skills", [], |r| r.get(0))?;
    assert_eq!(skills_before, 0);

    let proposal_id = run["proposalIds"][0]
        .as_str()
        .ok_or("missing proposal id")?
        .to_owned();

    // Human approves -> creates versioned skill & installs enabled on agent
    let approved = loop_runner::approve_proposal(db, &proposal_id, base_time + 30_000)
        .map_err(|e| e.message)?;
    assert_eq!(approved["status"].as_str(), Some("approved"));
    let skill_id = approved["appliedSkillId"]
        .as_str()
        .ok_or("missing appliedSkillId")?
        .to_owned();
    let installed_enabled: i64 = db.query_row(
        "SELECT enabled FROM agent_skills WHERE agent=? AND skill=?",
        [&agent, &skill_id],
        |r| r.get(0),
    )?;
    assert_eq!(installed_enabled, 1);

    // Simulate a worse run within the 7-day comparison window -> recommendRevert becomes true
    let worse = insert_turn(db, &agent, "failed", "", Some("Command crashed"))?;
    scoring::score_turn(db, &worse, base_time + 86_400_000).map_err(|e| e.message)?;

    let snap = agent_snapshot(db, &agent, base_time + 2 * 86_400_000).map_err(|e| e.message)?;
    let p_view = &snap["proposals"][0];
    assert_eq!(p_view["recommendRevert"].as_bool(), Some(true));
    assert!(p_view["delta"].as_i64().unwrap_or(0) < 0);

    // Human reverts -> removes the newly installed skill cleanly
    let reverted = loop_runner::revert_proposal(db, &proposal_id, base_time + 3 * 86_400_000)
        .map_err(|e| e.message)?;
    assert_eq!(reverted["status"].as_str(), Some("reverted"));
    let removed: i64 = db.query_row(
        "SELECT removed FROM agent_skills WHERE agent=? AND skill=?",
        [&agent, &skill_id],
        |r| r.get(0),
    )?;
    assert_eq!(removed, 1);
    Ok(())
}

/// The scheduler asks which agents are due a learning run on every pass, so
/// the answer must not cost more as an agent's history grows.
#[test]
fn finding_agents_due_a_learning_run_reads_a_few_turns_however_many_finished(
) -> crate::db::Result<()> {
    let (_s, database, agent) = fixture_db()?;
    let db = &database.connection;
    let steps = |db: &Connection| -> crate::db::Result<(usize, i32)> {
        let mut statement = db.prepare(loop_runner::DUE_AGENTS)?;
        let due = statement
            .query_map(params![0, loop_runner::MIN_PATTERN_RUNS as i64], |_| Ok(()))?
            .count();
        Ok((due, statement.get_status(rusqlite::StatementStatus::VmStep)))
    };
    for _ in 0..loop_runner::MIN_PATTERN_RUNS {
        insert_turn(db, &agent, "done", "Answer", None)?;
    }
    let (due, few) = steps(db)?;
    assert_eq!(due, 1);
    db.execute_batch(
        "WITH RECURSIVE n(i) AS(SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<2000)
         INSERT INTO turns(id,agent,text,reply,status,created)
           SELECT 'many-'||i,(SELECT id FROM agents LIMIT 1),'Ask','Answer','done','2026-12-01' FROM n;",
    )?;
    let (due, many) = steps(db)?;
    assert_eq!(due, 1);
    assert_eq!(many, few, "the check read more turns as the history grew");
    Ok(())
}
