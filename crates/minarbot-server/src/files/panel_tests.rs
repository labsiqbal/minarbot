use super::*;
use rusqlite::trace::{TraceEvent, TraceEventCodes};
use std::sync::atomic::{AtomicUsize, Ordering};

type TestResult = std::result::Result<(), Box<dyn std::error::Error>>;

static STATEMENTS: AtomicUsize = AtomicUsize::new(0);

fn count(_: TraceEvent<'_>) {
    STATEMENTS.fetch_add(1, Ordering::Relaxed);
}

/// An agent's conversation whose turns made files themselves and through
/// replies they asked for, beside files the panel must not show.
fn conversation() -> rusqlite::Result<Connection> {
    let db = Connection::open_in_memory()?;
    db.execute_batch(
        "CREATE TABLE turns(seq INTEGER PRIMARY KEY,id TEXT UNIQUE,agent TEXT,channel TEXT,thread TEXT);
         CREATE INDEX turns_agent ON turns(agent,seq);
         CREATE TABLE threads(id TEXT PRIMARY KEY,deleted INTEGER);
         CREATE TABLE agent_requests(id TEXT PRIMARY KEY,turn TEXT,call_id TEXT,expects_reply INTEGER,UNIQUE(turn,call_id));
         CREATE TABLE agent_deliveries(request TEXT,turn TEXT PRIMARY KEY);
         CREATE INDEX agent_deliveries_request ON agent_deliveries(request);
         CREATE TABLE generated_files(turn TEXT,file TEXT,call_id TEXT,UNIQUE(turn,call_id));
         CREATE TABLE mcp_files(turn TEXT,file TEXT,PRIMARY KEY(turn,file));
         CREATE TABLE image_generations(turn TEXT,call TEXT,file TEXT,PRIMARY KEY(turn,call));
         INSERT INTO threads VALUES('kept',0),('deep',0),('gone',1);
         INSERT INTO turns(id,agent,channel,thread) VALUES
           ('own','a',NULL,NULL),('asks','a',NULL,NULL),('reply','b',NULL,'kept'),
           ('deeper','c',NULL,'deep'),('lost','b',NULL,'gone'),('told','b',NULL,'kept'),
           ('other','z',NULL,NULL);
         INSERT INTO agent_requests VALUES('r1','asks','c1',1),('r2','reply','c2',1),('r3','asks','c3',1),('r4','asks','c4',0);
         INSERT INTO agent_deliveries VALUES('r1','reply'),('r2','deeper'),('r3','lost'),('r4','told');
         INSERT INTO generated_files VALUES('own','own-file','g1'),('lost','lost-file','g2'),('other','other-file','g3');
         INSERT INTO mcp_files VALUES('reply','reply-file'),('told','told-file');
         INSERT INTO image_generations VALUES('deeper','i1','deeper-file'),('own','i2',NULL);",
    )?;
    Ok(db)
}

fn scope() -> Scope {
    Scope {
        kind: "agents".into(),
        id: "a".into(),
        agent: Some("a".into()),
        project: None,
        workspace: None,
    }
}

/// Statements one read of the conversation's outputs runs.
fn statements(db: &mut Connection) -> std::result::Result<usize, Box<dyn std::error::Error>> {
    db.trace_v2(TraceEventCodes::SQLITE_TRACE_STMT, Some(count))?;
    let before = STATEMENTS.load(Ordering::Relaxed);
    let read = outputs(db, &scope());
    let ran = STATEMENTS.load(Ordering::Relaxed) - before;
    db.trace_v2(TraceEventCodes::empty(), None::<fn(TraceEvent<'_>)>)?;
    read.map_err(|failure| failure.message)?;
    Ok(ran)
}

#[test]
fn the_panel_shows_files_from_the_conversation_and_the_replies_it_asked_for() -> TestResult {
    let db = conversation()?;
    let mut files = outputs(&db, &scope())
        .map_err(|failure| failure.message)?
        .into_iter()
        .collect::<Vec<_>>();
    files.sort();
    assert_eq!(files, ["deeper-file", "own-file", "reply-file"]);
    Ok(())
}

/// Opening a long conversation reads its panel while it holds the
/// database, so the read must not grow with the conversation.
#[test]
fn the_panel_reads_as_much_in_a_long_conversation_as_in_a_short_one() -> TestResult {
    let mut db = conversation()?;
    let short = statements(&mut db)?;
    db.execute_batch(
        "WITH RECURSIVE n(i) AS(SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<300)
         INSERT INTO turns(id,agent) SELECT 'long-'||i,'a' FROM n;",
    )?;
    let long = statements(&mut db)?;
    assert_eq!(long, short, "{short} statements in 2 turns, {long} in 302");
    Ok(())
}
