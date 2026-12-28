use super::*;
use crate::data::tests::{setup_seeded_board, TestEnv};
use rusqlite::{
    hooks::{AuthAction, AuthContext, Authorization},
    trace::{TraceEvent, TraceEventCodes},
};
use std::{cell::RefCell, collections::BTreeSet, sync::Arc};

type TestResult = crate::db::Result<()>;

thread_local! {
    static STATEMENTS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

fn record(event: TraceEvent<'_>) {
    if let TraceEvent::Stmt(_, sql) = event {
        STATEMENTS.with_borrow_mut(|statements| statements.push(sql.to_owned()));
    }
}

/// Runs `work` and returns its result with the statements it ran.
fn counted<T>(
    db: &mut Connection,
    work: impl FnOnce(&Connection) -> T,
) -> crate::db::Result<(T, Vec<String>)> {
    STATEMENTS.with_borrow_mut(Vec::clear);
    db.trace_v2(TraceEventCodes::SQLITE_TRACE_STMT, Some(record))?;
    let result = work(db);
    db.trace_v2(TraceEventCodes::empty(), None::<fn(TraceEvent<'_>)>)?;
    Ok((result, STATEMENTS.with_borrow_mut(std::mem::take)))
}

fn page(
    env: &TestEnv,
    db: &Connection,
    kind: &str,
    id: &str,
    after: &str,
) -> crate::db::Result<Value> {
    crate::data::history::read(
        &env.1,
        db,
        kind,
        id,
        &[("after".to_owned(), after.to_owned())],
    )
    .map_err(|failure| failure.message.into())
}

fn ids(page: &Value, key: &str) -> Vec<String> {
    page[key]
        .as_array()
        .into_iter()
        .flatten()
        .map(|turn| {
            turn.as_str()
                .unwrap_or_else(|| string(turn, "id"))
                .to_owned()
        })
        .collect()
}

fn cursor(page: &Value) -> String {
    string(page, "cursor").to_owned()
}

/// A conversation of `count` finished turns of Kira's, oldest first.
fn history(db: &Connection, count: usize) -> crate::db::Result<Vec<String>> {
    let mut turns = Vec::new();
    for n in 0..count {
        let id = format!("long-{n:03}");
        db.execute(
            "INSERT INTO turns(id,agent,thread,text,reply,status,created) VALUES(?,'kira','th-rout','Ask','Answer','done','2026-12-10T10:00Z')",
            [&id],
        )?;
        turns.push(id);
    }
    Ok(turns)
}

#[test]
fn a_current_cursor_reads_no_turns() -> TestResult {
    let env = setup_seeded_board()?;
    let mut guard = env.1.database.lock()?;
    history(&guard.connection, 40)?;
    let whole = page(&env, &guard.connection, "threads", "th-rout", "")?;
    assert_eq!(whole["full"], true);
    assert_eq!(ids(&whole, "turns").len(), 41);
    let (again, statements) = counted(&mut guard.connection, |db| {
        page(&env, db, "threads", "th-rout", &cursor(&whole))
    })?;
    let again = again?;
    assert_eq!(again["full"], false);
    assert_eq!(ids(&again, "turns"), Vec::<String>::new());
    assert_eq!(again["cursor"], whole["cursor"]);
    assert!(
        statements.iter().all(|sql| !sql.contains("FROM turns")),
        "{statements:#?}"
    );
    assert!(statements.len() <= 6, "{statements:#?}");
    Ok(())
}

#[test]
fn only_the_changed_turns_are_read() -> TestResult {
    let env = setup_seeded_board()?;
    let mut guard = env.1.database.lock()?;
    let turns = history(&guard.connection, 40)?;
    let (whole, full) = counted(&mut guard.connection, |db| {
        page(&env, db, "threads", "th-rout", "")
    })?;
    let whole = whole?;
    let db = &guard.connection;
    db.execute("UPDATE turns SET reply='Edited' WHERE id=?", [&turns[7]])?;
    db.execute(
        "INSERT INTO turns(id,agent,thread,text,status,created) VALUES('long-new','kira','th-rout','More','queued','2026-12-10T11:00Z')",
        [],
    )?;
    // Another conversation's change is not this one's.
    db.execute("UPDATE turns SET reply='Other' WHERE id='t-direct'", [])?;
    let (delta, changed) = counted(&mut guard.connection, |db| {
        page(&env, db, "threads", "th-rout", &cursor(&whole))
    })?;
    let delta = delta?;
    let db = &guard.connection;
    assert_eq!(delta["full"], false);
    assert_eq!(
        ids(&delta, "turns"),
        [turns[7].clone(), "long-new".to_owned()]
    );
    assert_eq!(delta["turns"][0]["reply"], "Edited");
    assert_eq!(ids(&delta, "removed"), Vec::<String>::new());
    assert!(
        changed.len() * 10 < full.len(),
        "{} statements for 2 changed turns, {} for the page",
        changed.len(),
        full.len()
    );
    let after = page(&env, db, "threads", "th-rout", &cursor(&delta))?;
    assert_eq!(ids(&after, "turns"), Vec::<String>::new());
    Ok(())
}

#[test]
fn deleted_moved_and_aged_out_turns_leave_the_page() -> TestResult {
    let env = setup_seeded_board()?;
    let guard = env.1.database.lock()?;
    let db = &guard.connection;
    let turns = history(db, 120)?;
    let whole = page(&env, db, "threads", "th-rout", "")?;
    assert_eq!(ids(&whole, "turns").len(), 100);
    db.execute("DELETE FROM turns WHERE id=?", [&turns[119]])?;
    db.execute("UPDATE turns SET thread='th-ask' WHERE id=?", [&turns[118]])?;
    // An old turn changes below the page: a page that holds it drops it.
    db.execute("UPDATE turns SET reply='Old' WHERE id=?", [&turns[0]])?;
    let delta = page(&env, db, "threads", "th-rout", &cursor(&whole))?;
    assert_eq!(delta["full"], false);
    assert_eq!(ids(&delta, "turns"), Vec::<String>::new());
    let mut removed = ids(&delta, "removed");
    removed.sort();
    assert_eq!(
        removed,
        [turns[0].clone(), turns[118].clone(), turns[119].clone()]
    );
    let moved = page(&env, db, "threads", "th-ask", "")?;
    assert!(ids(&moved, "turns").contains(&turns[118]));
    Ok(())
}

#[test]
fn a_change_many_pages_show_or_a_foreign_cursor_reads_the_page_whole() -> TestResult {
    let env = setup_seeded_board()?;
    let guard = env.1.database.lock()?;
    let db = &guard.connection;
    let whole = page(&env, db, "threads", "th-rout", "")?;
    db.execute("UPDATE agents SET name='Kira B' WHERE id='kira'", [])?;
    assert_eq!(
        page(&env, db, "threads", "th-rout", &cursor(&whole))?["full"],
        true
    );
    let current = cursor(&page(&env, db, "threads", "th-rout", "")?);
    // Unrelated agent columns are not shown on turns.
    db.execute("UPDATE agents SET instructions='Other' WHERE id='kira'", [])?;
    assert_eq!(
        page(&env, db, "threads", "th-rout", &current)?["full"],
        false
    );
    let revision = current.split_once('.').map(|(_, r)| r).unwrap_or_default();
    for foreign in [
        format!("0000000000000000.{revision}"),
        format!("{}.999999", current.split('.').next().unwrap_or_default()),
        "garbage".to_owned(),
    ] {
        assert_eq!(
            page(&env, db, "threads", "th-rout", &foreign)?["full"],
            true,
            "{foreign}"
        );
    }
    Ok(())
}

#[test]
fn a_task_and_a_room_discussion_show_on_the_turns_that_hold_them() -> TestResult {
    let env = setup_seeded_board()?;
    let guard = env.1.database.lock()?;
    let db = &guard.connection;
    db.execute_batch(
        "INSERT INTO agent_requests(id,turn,call_id,expects_reply) VALUES('req','t-direct','call',1);
         INSERT INTO agent_deliveries(request,turn) VALUES('req','t-sw-worker');
         INSERT INTO turns(id,agent,channel,text,status,created) VALUES('t-reply','kira','ch-gen','Reply','queued','2026-12-10T10:00Z');
         INSERT INTO room_turns(turn,root,round) VALUES('t-reply','t-silent',2);",
    )?;
    let agent = page(&env, db, "agents", "kira", "")?;
    let room = page(&env, db, "channels", "ch-gen", "")?;
    // The delegated task runs in a worker thread; the asking turn shows it.
    db.execute(
        "UPDATE turns SET status='running' WHERE id='t-sw-worker'",
        [],
    )?;
    assert_eq!(
        ids(&page(&env, db, "agents", "kira", &cursor(&agent))?, "turns"),
        ["t-direct"]
    );
    // A new message in the discussion shows on its root and its other turns.
    db.execute(
        "INSERT INTO room_messages(root,turn,kind,agent,text) VALUES('t-silent','t-reply','reply','kira','Hi')",
        [],
    )?;
    let mut changed = ids(
        &page(&env, db, "channels", "ch-gen", &cursor(&room))?,
        "turns",
    );
    changed.sort();
    assert_eq!(changed, ["t-reply", "t-silent"]);
    Ok(())
}

/// Column values that satisfy the types and checks of a table, with the
/// columns that name a turn set to `turn`.
fn sample_row(db: &Connection, table: &str, turn: &str, call: i64) -> crate::db::Result<()> {
    let columns =
        all(db, &format!("PRAGMA table_info({table})"), []).map_err(|failure| failure.message)?;
    // A lone INTEGER key is the rowid: SQLite fills it in.
    let keys = columns
        .iter()
        .filter(|column| column["pk"].as_i64() > Some(0))
        .count();
    let mut names = Vec::new();
    let mut values = Vec::new();
    for column in &columns {
        let name = string(column, "name");
        let kind = string(column, "type").to_ascii_uppercase();
        let value = match name {
            "turn" | "consumer" | "message" | "source_turn" | "target_turn" | "creator_turn"
            | "delivery" | "root" | "parent_turn" => json!(turn),
            "swarm_id" => json!("swarm"),
            "call" if table == "provider_stream_segments" => json!(call),
            _ if keys == 1 && column["pk"].as_i64() > Some(0) && kind == "INTEGER" => continue,
            _ if column["notnull"] != 1 && !column["dflt_value"].is_null() => continue,
            _ if ["INT", "REAL", "FLOA", "DOUB", "NUM"]
                .iter()
                .any(|number| kind.contains(number)) =>
            {
                json!(0)
            }
            _ if kind == "BLOB" => Value::Null,
            _ => json!(format!("{table}-{name}")),
        };
        names.push(name.to_owned());
        values.push(value);
    }
    let marks = vec!["?"; values.len()].join(",");
    db.execute(
        &format!("INSERT INTO {table}({}) VALUES({marks})", names.join(",")),
        rusqlite::params_from_iter(values.iter().map(|value| match value {
            Value::Number(n) => rusqlite::types::Value::Integer(n.as_i64().unwrap_or(0)),
            Value::Null => rusqlite::types::Value::Blob(Vec::new()),
            other => rusqlite::types::Value::Text(other.as_str().unwrap_or_default().to_owned()),
        })),
    )?;
    Ok(())
}

fn noted(db: &Connection, turn: &str) -> crate::db::Result<i64> {
    Ok(db.query_row(
        "SELECT coalesce(max(revision),0) FROM turn_changes WHERE turn=? AND removed=0",
        [turn],
        |row| row.get(0),
    )?)
}

fn newest(db: &Connection) -> crate::db::Result<i64> {
    Ok(db.query_row(
        "SELECT coalesce(max(revision),0) FROM turn_changes",
        [],
        |row| row.get(0),
    )?)
}

#[test]
fn a_write_to_any_table_a_page_reads_notes_the_turn_it_shows_on() -> TestResult {
    let env = setup_seeded_board()?;
    let guard = env.1.database.lock()?;
    let db = &guard.connection;
    // Every table a running server has, as `initialize_local` makes them.
    crate::turns::initialize(db).map_err(|e| e.message)?;
    crate::connectors::initialize(db).map_err(|e| e.message)?;
    crate::automation::initialize(db).map_err(|e| e.message)?;
    crate::harness::initialize(db).map_err(|e| e.message)?;
    crate::mcp::initialize(db).map_err(|e| e.message)?;
    crate::mcp::guide::initialize(db).map_err(|e| e.message)?;
    crate::computer::initialize(db)?;
    crate::updates::initialize(db)?;
    crate::push::initialize(db).map_err(|e| e.message)?;
    crate::swarm::initialize(db)?;
    crate::turns::memory_worker::initialize(db)?;
    initialize(db)?;
    let missing: Vec<_> = turn_change_tables()
        .into_iter()
        .filter(|table| !crate::data::table(db, table).unwrap_or(false))
        .collect();
    assert!(missing.is_empty(), "no such tables: {missing:?}");
    // The sample rows name things that do not exist.
    db.execute_batch(
        "PRAGMA foreign_keys=OFF; PRAGMA ignore_check_constraints=ON;
         INSERT INTO provider_calls(seq,turn,agent,model,origin,purpose,status,created) VALUES(900,'t-direct','kira','','','completion','pending','');
         INSERT INTO swarm_runs(id,parent_turn,agent,title,goal,created_at,updated_at) VALUES('swarm','t-direct','kira','','',0,0)",
    )?;
    let tables = turn_change_tables();
    let resets = [
        "agents",
        "files",
        "threads",
        "channels",
        "channel_members",
        "local_project_threads",
        "local_projects",
    ];
    for table in tables
        .iter()
        .filter(|table| !resets.contains(table) && **table != "turns")
    {
        for (operation, sql) in [
            ("insert", None),
            (
                "update",
                Some(format!(
                    "UPDATE {table} SET rowid=rowid WHERE rowid=(SELECT max(rowid) FROM {table})"
                )),
            ),
            (
                "delete",
                Some(format!(
                    "DELETE FROM {table} WHERE rowid=(SELECT max(rowid) FROM {table})"
                )),
            ),
        ] {
            let before = newest(db)?;
            match &sql {
                None => sample_row(db, table, "t-direct", 900)?,
                Some(sql) => {
                    // Tables without a rowid are changed by their whole key.
                    if db.execute(sql, []).is_err() {
                        let key = if operation == "update" {
                            format!("UPDATE {table} SET turn=turn")
                        } else {
                            format!("DELETE FROM {table}")
                        };
                        db.execute(&key, [])?;
                    }
                }
            }
            if table == &"provider_stream_segments" && operation == "update" {
                // Only a change to what the activity shows counts.
                assert_eq!(noted(db, "t-direct")?, before, "text alone noted");
                db.execute("UPDATE provider_stream_segments SET state='done'", [])?;
            }
            assert!(
                noted(db, "t-direct")? > before,
                "{operation} on {table} did not note its turn"
            );
        }
    }
    sample_row(db, "files", "t-direct", 900)?;
    for (table, sql) in [
        (
            "agents",
            Some("UPDATE agents SET role='Lead' WHERE id='kira'"),
        ),
        (
            "files",
            Some("UPDATE files SET deleted=1 WHERE rowid=(SELECT max(rowid) FROM files)"),
        ),
        (
            "threads",
            Some("UPDATE threads SET deleted=1 WHERE id='th-worker'"),
        ),
        (
            "channels",
            Some("UPDATE channels SET lead='kira' WHERE id='ch-gen'"),
        ),
        ("channel_members", None),
        ("local_projects", None),
        ("local_project_threads", None),
    ] {
        let before = newest(db)?;
        match sql {
            Some(sql) => db.execute_batch(sql)?,
            None => sample_row(db, table, "t-direct", 900)?,
        }
        let reset: i64 = db.query_row(
            "SELECT revision FROM turn_changes WHERE conversation='*'",
            [],
            |row| row.get(0),
        )?;
        assert!(reset > before, "{table} did not reset open pages");
    }
    Ok(())
}

/// The tables a page of `kind`/`id` reads.
fn tables_read(env: &TestEnv, kind: &str, id: &str) -> crate::db::Result<BTreeSet<String>> {
    let read = Arc::new(crate::sync::Mutex::new(BTreeSet::new()));
    let mut guard = env.1.database.lock()?;
    guard.connection.flush_prepared_statement_cache();
    let into = read.clone();
    guard
        .connection
        .authorizer(Some(move |context: AuthContext<'_>| {
            if let AuthAction::Read { table_name, .. } = context.action {
                into.lock().insert(table_name.to_owned());
            }
            Authorization::Allow
        }))?;
    let result = page(env, &guard.connection, kind, id, "");
    guard
        .connection
        .authorizer(None::<fn(AuthContext<'_>) -> Authorization>)?;
    guard.connection.flush_prepared_statement_cache();
    result?;
    let read = read.lock().clone();
    Ok(read)
}

#[test]
fn every_table_a_page_reads_notes_its_changes() -> TestResult {
    let env = setup_seeded_board()?;
    {
        let guard = env.1.database.lock()?;
        let db = &guard.connection;
        db.execute_batch(
            "INSERT INTO provider_calls(seq,turn,agent,model,origin,purpose,phase,status,created) VALUES(900,'t-work','kira','m','','completion','answer','pending','');
             INSERT INTO provider_streams VALUES(900,'Draft');
             INSERT INTO provider_stream_segments(call,ordinal,id,kind,text,state,final,revision) VALUES(900,0,'text-0','text','Draft','',0,1);
             INSERT INTO agent_requests(id,turn,call_id,expects_reply) VALUES('req','t-direct','call',1);
             INSERT INTO agent_deliveries(request,turn) VALUES('req','t-sw-worker');
             INSERT INTO workspace_checkpoints(turn,agent,directory,ref,state,created) VALUES('t-direct','kira','/tmp','ref','done',0);",
        )?;
    }
    let tracked = turn_change_tables();
    // Read by a page, yet no change to them changes a turn it shows.
    let unchanging = [
        // The schema and the change notes themselves.
        "sqlite_schema",
        "sqlite_master",
        "pragma_table_info",
        "turn_changes",
        "turn_change_epoch",
        // Streaming text, which open pages get over the conversation stream.
        "provider_streams",
        // A view: the tables under it are read, and checked, too.
        "conversation_attention",
        // Read only to check that the conversation exists.
        "agent_fallback",
        "agent_swarm_configs",
        "agent_isolation",
        "agent_host_shell",
        "agent_visibility",
        "provider_instances",
        // No longer written; older databases keep it.
        "model_fallbacks",
    ];
    let mut untracked = BTreeSet::new();
    for (kind, id) in [
        ("agents", "kira"),
        ("channels", "ch-gen"),
        ("threads", "th-ask"),
    ] {
        for table in tables_read(&env, kind, id)? {
            if !tracked.contains(&table.as_str()) && !unchanging.contains(&table.as_str()) {
                untracked.insert(table);
            }
        }
    }
    assert!(
        untracked.is_empty(),
        "a page reads tables whose changes no trigger notes: {untracked:?}"
    );
    Ok(())
}

#[test]
fn a_second_start_changes_no_schema_and_an_earlier_trigger_is_replaced() -> TestResult {
    let env = setup_seeded_board()?;
    let guard = env.1.database.lock()?;
    let db = &guard.connection;
    let version = |db: &Connection| -> crate::db::Result<i64> {
        Ok(db.query_row("PRAGMA schema_version", [], |row| row.get(0))?)
    };
    let started = version(db)?;
    initialize(db)?;
    assert_eq!(version(db)?, started, "a second start changed the schema");
    db.execute_batch(
        "DROP TRIGGER turn_changes_questions_insert;
         CREATE TRIGGER turn_changes_questions_insert AFTER INSERT ON questions BEGIN SELECT 1; END;
         CREATE TRIGGER turn_changes_retired AFTER INSERT ON questions BEGIN SELECT 1; END;",
    )?;
    initialize(db)?;
    let stored: String = db.query_row(
        "SELECT sql FROM sqlite_schema WHERE name='turn_changes_questions_insert'",
        [],
        |row| row.get(0),
    )?;
    assert!(stored.contains("turn_touch"), "{stored}");
    assert!(!exists(
        db,
        "SELECT 1 FROM sqlite_schema WHERE name='turn_changes_retired'",
        []
    )
    .map_err(|failure| failure.message)?);
    Ok(())
}

#[test]
fn handoff_target_turn_status_and_pause_changes_touch_dispatching_turn() -> TestResult {
    let env = setup_seeded_board()?;
    let guard = env.1.database.lock()?;
    let db = &guard.connection;
    crate::mcp::guide::initialize(db).map_err(|e| e.message)?;
    initialize(db)?;
    db.execute_batch(
        "INSERT INTO threads(id,agent,name,deleted) VALUES('th-guide','00000000-0000-4000-8000-000000000005','Topic',0);
         INSERT INTO turns(id,agent,thread,text,reply,status,created) VALUES
           ('t-guide-direct','00000000-0000-4000-8000-000000000005',NULL,'Do it','Sent','done','2026-12-10T10:00Z'),
           ('t-guide-thread','00000000-0000-4000-8000-000000000005','th-guide','Do it in thread','Sent','done','2026-12-10T10:01Z'),
           ('t-target-1','kira',NULL,'Work 1',NULL,'queued','2026-12-10T10:00Z'),
           ('t-target-2','kira',NULL,'Work 2',NULL,'queued','2026-12-10T10:01Z');
         INSERT INTO vulp_handoffs(id,turn,request,kind,agent,agent_name,target_turn,summary,url,created) VALUES
           ('h1','t-guide-direct','req-1','agent_thread','kira','Kira','t-target-1','Work 1','/agents/kira',1),
           ('h2','t-guide-thread','req-2','agent_thread','kira','Kira','t-target-2','Work 2','/agents/kira',2);",
    )?;
    let direct_page = page(
        &env,
        db,
        "agents",
        "00000000-0000-4000-8000-000000000005",
        "",
    )?;
    let mut direct_cursor = cursor(&direct_page);
    let thread_page = page(&env, db, "threads", "th-guide", "")?;
    let mut thread_cursor = cursor(&thread_page);

    for (sql, expected_status) in [
        (
            "UPDATE turns SET status='running' WHERE id='t-target-1'",
            "running",
        ),
        ("UPDATE turns SET paused=1 WHERE id='t-target-1'", "waiting"),
        ("UPDATE turns SET paused=0 WHERE id='t-target-1'", "running"),
        (
            "UPDATE turns SET status='done' WHERE id='t-target-1'",
            "done",
        ),
    ] {
        db.execute(sql, [])?;
        let delta = page(
            &env,
            db,
            "agents",
            "00000000-0000-4000-8000-000000000005",
            &direct_cursor,
        )?;
        assert_eq!(ids(&delta, "turns"), ["t-guide-direct"]);
        assert_eq!(
            delta["turns"][0]["guide"]["handoffs"][0]["targetStatus"],
            expected_status
        );
        direct_cursor = cursor(&delta);
    }

    for (sql, expected_status) in [
        (
            "UPDATE turns SET status='running' WHERE id='t-target-2'",
            "running",
        ),
        (
            "UPDATE turns SET status='failed' WHERE id='t-target-2'",
            "failed",
        ),
        (
            "UPDATE turns SET status='cancelled' WHERE id='t-target-2'",
            "cancelled",
        ),
    ] {
        db.execute(sql, [])?;
        let delta = page(&env, db, "threads", "th-guide", &thread_cursor)?;
        assert_eq!(ids(&delta, "turns"), ["t-guide-thread"]);
        assert_eq!(
            delta["turns"][0]["guide"]["handoffs"][0]["targetStatus"],
            expected_status
        );
        thread_cursor = cursor(&delta);
    }
    Ok(())
}
