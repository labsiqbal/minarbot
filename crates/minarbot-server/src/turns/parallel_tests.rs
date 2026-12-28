//! The scheduler's choice when one agent has work in several conversations.

use super::super::test_support::{checked, Fixture};
use super::*;

type Outcome = crate::db::Result<()>;

/// `agent` in two sections of one project, a section of another project, a
/// thread and its direct chat.
fn fixture() -> crate::db::Result<Fixture> {
    let fixture = Fixture::open()?;
    with(&fixture, |db| {
        db.execute_batch(
            "DELETE FROM turns;
             INSERT INTO agents(id,name,model,instructions) VALUES('other','Other','model','');
             INSERT INTO local_projects(id,name,description,created,updated,channel) VALUES
                 ('one','One','',0,0,''),('two','Two','',0,0,'');
             INSERT INTO channels(id,name,instructions,project) VALUES
                 ('design','Design','','one'),('build','Build','','one'),('launch','Launch','','two');
             INSERT INTO threads(id,agent,name) VALUES('side','agent','Side');",
        )?;
        Ok(())
    })?;
    Ok(fixture)
}

fn with<T>(fixture: &Fixture, run: impl FnOnce(&Connection) -> Result<T>) -> crate::db::Result<T> {
    let guard = fixture.state.database.lock().map_err(|_| "Database lock")?;
    checked(run(&guard.connection))
}

fn add(
    db: &Connection,
    id: &str,
    agent: &str,
    thread: Option<&str>,
    channel: Option<&str>,
    status: &str,
) -> Result<()> {
    db.execute(
        "INSERT INTO turns(id,agent,thread,channel,text,status,created) VALUES(?,?,?,?,'Work',?,'2026-12-28')",
        params![id, agent, thread, channel, status],
    )?;
    Ok(())
}

fn limit(db: &Connection, limit: i64) -> Result<()> {
    db.execute("UPDATE agents SET thread_limit=?", [limit])?;
    Ok(())
}

#[test]
fn sections_of_one_agent_run_side_by_side_within_and_across_projects() -> Outcome {
    for (first, second) in [("design", "build"), ("design", "launch")] {
        with(&fixture()?, |db| {
            add(db, "first", "agent", None, Some(first), "queued")?;
            add(db, "second", "agent", None, Some(second), "queued")?;
            // Both in one pass, and the second while the first runs.
            assert_eq!(select(db, &[], 4)?, ["first", "second"]);
            db.execute("UPDATE turns SET status='running' WHERE id='first'", [])?;
            assert_eq!(select(db, &["first".into()], 4)?, ["second"]);
            Ok(())
        })?;
    }
    Ok(())
}

/// Without a limit every conversation gets its turn, however many there are,
/// and the server keeps no place back.
#[test]
fn an_agent_without_a_limit_runs_every_conversation() -> Outcome {
    with(&fixture()?, |db| {
        limit(db, NO_LIMIT)?;
        let mut expected = Vec::new();
        for index in 0..40 {
            let id = format!("section-{index:02}");
            db.execute(
                "INSERT INTO channels(id,name,instructions,project) VALUES(?1,?1,'','one')",
                [&id],
            )?;
            add(db, &id, "agent", None, Some(&id), "queued")?;
            expected.push(id);
        }
        assert_eq!(select(db, &[], usize::MAX)?, expected);
        db.execute("UPDATE turns SET status='running'", [])?;
        add(db, "side", "agent", Some("side"), None, "queued")?;
        assert_eq!(select(db, &expected, usize::MAX)?, ["side"]);
        let side = one(db, "SELECT * FROM turns WHERE id='side'", [])?.unwrap_or_default();
        assert_eq!(waits_for_limit(db, &side)?, None);
        // A conversation still runs one turn at a time.
        add(db, "again", "agent", None, Some("section-00"), "queued")?;
        assert_eq!(select(db, &expected, usize::MAX)?, ["side"]);
        Ok(())
    })
}

#[test]
fn a_server_without_configured_places_has_no_limit() -> Outcome {
    let mut fixture = Fixture::open()?;
    assert_eq!(capacity(&fixture.state), usize::MAX);
    let mut config = (*fixture.state.config).clone();
    config.data.concurrency = Some(json!(3));
    fixture.state.config = Arc::new(config);
    assert_eq!(capacity(&fixture.state), 3);
    Ok(())
}

#[test]
fn one_section_runs_the_agents_turns_one_at_a_time_in_order() -> Outcome {
    with(&fixture()?, |db| {
        add(db, "first", "agent", None, Some("design"), "queued")?;
        add(db, "second", "agent", None, Some("design"), "queued")?;
        assert_eq!(select(db, &[], 4)?, ["first"]);
        db.execute("UPDATE turns SET status='running' WHERE id='first'", [])?;
        assert!(select(db, &["first".into()], 4)?.is_empty());
        // Waiting behind its own conversation is not waiting for the limit.
        limit(db, 1)?;
        let second = one(db, "SELECT * FROM turns WHERE id='second'", [])?.unwrap_or_default();
        assert_eq!(waits_for_limit(db, &second)?, None);
        db.execute("UPDATE turns SET status='done' WHERE id='first'", [])?;
        assert_eq!(select(db, &[], 4)?, ["second"]);
        Ok(())
    })
}

#[test]
fn sections_and_threads_share_the_limit_and_the_direct_chat_stays_free() -> Outcome {
    for (allowed, expected) in [
        (1, vec!["design", "direct"]),
        (2, vec!["design", "side", "direct"]),
        (3, vec!["design", "side", "build", "direct"]),
    ] {
        with(&fixture()?, |db| {
            limit(db, allowed)?;
            add(db, "design", "agent", None, Some("design"), "queued")?;
            add(db, "side", "agent", Some("side"), None, "queued")?;
            add(db, "build", "agent", None, Some("build"), "queued")?;
            add(db, "direct", "agent", None, None, "queued")?;
            assert_eq!(select(db, &[], 8)?, expected, "limit {allowed}");
            Ok(())
        })?;
    }
    // The direct chat fills none of the limit's places.
    with(&fixture()?, |db| {
        limit(db, 1)?;
        add(db, "direct", "agent", None, None, "running")?;
        add(db, "design", "agent", None, Some("design"), "queued")?;
        assert_eq!(select(db, &["direct".into()], 4)?, ["design"]);
        Ok(())
    })
}

#[test]
fn a_turn_held_back_by_the_limit_says_so() -> Outcome {
    with(&fixture()?, |db| {
        add(db, "design", "agent", None, Some("design"), "running")?;
        add(db, "build", "agent", None, Some("build"), "queued")?;
        add(db, "direct", "agent", None, None, "queued")?;
        let read = |id: &str| -> Result<Value> {
            Ok(one(db, "SELECT * FROM turns WHERE id=?", [id])?.unwrap_or_default())
        };
        assert_eq!(waits_for_limit(db, &read("build")?)?, None);
        limit(db, 1)?;
        assert_eq!(waits_for_limit(db, &read("build")?)?, Some(1));
        assert_eq!(waits_for_limit(db, &read("direct")?)?, None);
        assert_eq!(waits_for_limit(db, &read("design")?)?, None);
        Ok(())
    })
}

#[test]
fn the_last_configured_place_goes_to_an_agent_with_nothing_running() -> Outcome {
    with(&fixture()?, |db| {
        limit(db, 8)?;
        add(db, "design", "agent", None, Some("design"), "queued")?;
        add(db, "build", "agent", None, Some("build"), "queued")?;
        add(db, "launch", "agent", None, Some("launch"), "queued")?;
        add(db, "other", "other", None, None, "queued")?;
        assert_eq!(select(db, &[], 3)?, ["design", "build", "other"]);
        Ok(())
    })
}

#[test]
fn an_edit_held_in_one_section_holds_back_only_that_section() -> Outcome {
    with(&fixture()?, |db| {
        add(db, "held", "agent", None, Some("design"), "queued")?;
        add(db, "after", "agent", None, Some("design"), "queued")?;
        add(db, "build", "agent", None, Some("build"), "queued")?;
        db.execute(
            "INSERT INTO queue_edits(editor,turn,state,original,expires_at) VALUES('editor','held','held','{}',unixepoch('subsec')*1000+30000)",
            [],
        )?;
        assert_eq!(select(db, &[], 4)?, ["build"]);
        Ok(())
    })
}
