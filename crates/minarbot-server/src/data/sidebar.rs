use super::*;
use regex::Regex;

const SUMMARY_SQL: &str = r#"WITH attention_counts AS (
        SELECT agent,count(*) AS needs_you FROM (
            SELECT DISTINCT agent,channel,CASE WHEN channel IS NULL THEN thread END FROM conversation_attention
        ) GROUP BY agent
    )
    SELECT a.id AS agent,substr(t.reply,1,8192) AS reply,substr(t.text,1,8192) AS text,t.created,
      t.thread AS latest_thread,
      CASE WHEN EXISTS(SELECT 1 FROM turns WHERE agent=a.id AND channel IS NULL AND status='running' AND NOT EXISTS(SELECT 1 FROM swarm_workers sw WHERE sw.worker_turn=turns.id)) THEN 'running'
        WHEN EXISTS(SELECT 1 FROM turns WHERE agent=a.id AND channel IS NULL AND status='queued' AND paused=0 AND NOT EXISTS(SELECT 1 FROM swarm_workers sw WHERE sw.worker_turn=turns.id)) THEN 'queued'
        ELSE 'idle' END AS status,
      coalesce(n.needs_you,0) AS needs_you
    FROM agents a LEFT JOIN attention_counts n ON n.agent=a.id
    LEFT JOIN turns t ON t.seq=(SELECT seq FROM turns WHERE agent=a.id AND channel IS NULL AND NOT EXISTS(SELECT 1 FROM swarm_workers sw WHERE sw.worker_turn=turns.id) ORDER BY seq DESC LIMIT 1)
    WHERE a.id=?1 OR a.rowid IN (SELECT rowid FROM agents WHERE id<>?1 ORDER BY rowid LIMIT 500)
    ORDER BY a.id=?1,a.rowid"#;
pub fn read(db: &Connection, q: &[(String, String)]) -> Result<Value> {
    if !q.is_empty() {
        return Err(error(400, "Invalid sidebar parameters."));
    }
    let row = one(db, "SELECT revision,sections FROM sidebar WHERE id=1", [])?
        .ok_or_else(Failure::storage)?;
    Ok(json!({"revision":row["revision"],"sections":json(&row["sections"])?}))
}
pub fn save(db: &Connection, v: &Value, q: &[(String, String)]) -> Result<Value> {
    if !q.is_empty()
        || !closed(v, &["id", "revision", "sections"])
        || !integer(&v["revision"], 0, 9_007_199_254_740_991)
    {
        return Err(error(400, "Invalid sidebar request."));
    }
    let sections = v["sections"]
        .as_array()
        .filter(|v| v.len() <= 100)
        .ok_or_else(|| error(400, "Sidebar limit is 100 sections."))?;
    let mut ids = std::collections::HashSet::new();
    let mut agents = std::collections::HashSet::new();
    let mut normalized = Vec::new();
    for section in sections {
        let name = section["name"].as_str().unwrap_or("");
        let id = string(section, "id");
        let valid_id = id.len() == 36
            && id.bytes().enumerate().all(|(i, b)| {
                if [8, 13, 18, 23].contains(&i) {
                    b == b'-'
                } else {
                    b.is_ascii_digit() || (b'a'..=b'f').contains(&b)
                }
            });
        if !closed(section, &["id", "name", "agents"])
            || !valid_id
            || !ids.insert(id)
            || name.trim().is_empty()
            || name.encode_utf16().count() > 80
            || name.chars().any(|c| c < ' ' || c == '\u{7f}')
            || section["agents"].as_array().is_none_or(|a| a.len() > 1000)
        {
            return Err(error(400, "Invalid sidebar section."));
        }
        for a in section["agents"].as_array().ok_or_else(Failure::storage)? {
            let id = a.as_str().unwrap_or("");
            if !uuid(id) || id != id.to_ascii_lowercase() || !agents.insert(id) {
                return Err(error(400, "Agent can only belong to one section."));
            }
        }
        normalized.push(json!({"id":id,"name":name.trim(),"agents":section["agents"]}));
    }
    let request = json!({"revision":v["revision"],"sections":normalized});
    if let Some(old) = receipt(
        db,
        "sidebar_commands",
        string(v, "id"),
        &request,
        "ID was already used for a different change.",
    )? {
        return Ok(old);
    }
    if read(db, &[])?["revision"] != v["revision"] {
        return Err(error(409, "Sidebar changed. Reload before saving."));
    }
    for id in agents {
        if !exists(db, "SELECT 1 FROM agents WHERE id=?", [id])? {
            return Err(error(404, "Sidebar agent not found."));
        }
    }
    let revision = v["revision"].as_i64().ok_or_else(Failure::storage)? + 1;
    let result = json!({"revision":revision,"sections":normalized});
    db.execute(
        "UPDATE sidebar SET revision=?,sections=? WHERE id=1",
        rusqlite::params![revision, json!(normalized).to_string()],
    )?;
    save_receipt(db, "sidebar_commands", string(v, "id"), &request, &result)?;
    Ok(result)
}
pub fn summary(
    state: &AppState,
    db: &Connection,
    q: &[(String, String)],
    h: &HeaderMap,
) -> Result<Value> {
    if !q.is_empty() {
        return Err(error(400, "Invalid sidebar summary parameters."));
    }
    if h.contains_key("origin") && !origin(state, h) {
        return Err(error(403, "Origin is not allowed."));
    }
    let mut secrets = providers::accounts_at(db)?
        .into_iter()
        .filter_map(|a| a.key)
        .collect::<Vec<_>>();
    secrets.extend(crate::data::provider_instances::redaction_values(
        state, db,
    )?);
    if let Some(token) = &state.config.remaining_data.script_token {
        secrets.push(token.clone());
    }
    let pattern=Regex::new(r#"(?i)\b(?:sk-[A-Za-z0-9_-]{16,}|Bearer\s+[A-Za-z0-9._~+/-]+=*|(?:api[_-]?key|token|secret|password)["']?\s*[:=]\s*["']?[^\s,"'}]+)"#).map_err(|_|Failure::storage())?;
    let redact = |v: &str| {
        let mut text = v.to_owned();
        for key in &secrets {
            if !key.is_empty() {
                text = text.replace(key, "[redacted]");
            }
        }
        let text = pattern.replace_all(&text, "[redacted]");
        text.split_whitespace().collect::<Vec<_>>().join(" ")
    };
    let local = all(db, SUMMARY_SQL, [crate::mcp::guide::ID])?;
    let mut summaries = Vec::with_capacity(local.len());
    for r in local {
        let latest_thread =
            latest_navigable_thread(db, string(&r, "agent"), r["latest_thread"].as_str())?;
        summaries.push(json!({
            "agent": r["agent"],
            "preview": redact(if string(&r, "reply").is_empty() { string(&r, "text") } else { string(&r, "reply") }),
            "time": r["created"],
            "status": r["status"],
            "needs_you": r["needs_you"],
            "latestThread": latest_thread
        }));
    }
    if table(db, "paired_machines")? {
        for r in all(db,"SELECT machine,agent,substr(reply,1,8192) AS reply,substr(text,1,8192) AS text,created,status FROM remote_agent_calls AS calls WHERE delivery IS NULL AND EXISTS(SELECT 1 FROM paired_machines WHERE environment_id=calls.machine AND state='paired') AND id=(SELECT id FROM remote_agent_calls AS latest WHERE latest.delivery IS NULL AND latest.machine=calls.machine AND latest.agent=calls.agent ORDER BY created DESC,id DESC LIMIT 1) ORDER BY machine,agent LIMIT 500",[])?{summaries.push(json!({"agent":format!("{}@{}",string(&r,"agent"),string(&r,"machine")),"preview":redact(if string(&r,"reply").is_empty(){string(&r,"text")}else{string(&r,"reply")}),"time":iso(db,r["created"].as_i64().unwrap_or(0))?,"status":r["status"],"needs_you":0,"latestThread":Value::Null}));}
    }
    Ok(json!({"summaries":summaries}))
}

fn latest_navigable_thread(db: &Connection, agent: &str, latest: Option<&str>) -> Result<Value> {
    match latest {
        None => Ok(Value::Null),
        Some(tid) if navigable_thread(db, tid)? => Ok(json!(tid)),
        Some(_) => {
            for row in all(
                db,
                "SELECT thread FROM turns WHERE agent=? AND channel IS NULL ORDER BY seq DESC LIMIT 50",
                [agent],
            )? {
                match row["thread"].as_str() {
                    None => return Ok(Value::Null),
                    Some(tid) if navigable_thread(db, tid)? => return Ok(json!(tid)),
                    Some(_) => continue,
                }
            }
            Ok(Value::Null)
        }
    }
}

fn navigable_thread(db: &Connection, id: &str) -> Result<bool> {
    if !exists(db, "SELECT 1 FROM threads WHERE id=? AND deleted=0", [id])? {
        return Ok(false);
    }
    if table(db, "local_projects")?
        && table(db, "local_project_threads")?
        && exists(
            db,
            "SELECT 1 FROM local_project_threads lpt JOIN local_projects lp ON lp.id=lpt.project WHERE lpt.thread=? AND lp.deleted=1 LIMIT 1",
            [id],
        )?
    {
        return Ok(false);
    }
    if crate::swarm::is_worker_thread(db, id)? {
        return Ok(false);
    }
    Ok(conversations::thread_automation(db, id)?.is_none())
}

/// Adds to each waiting section or thread who asks, for what and where, the
/// longest waiting first. A paired machine's list has no other source for it.
pub(super) fn name_requests(db: &Connection, column: &str, rows: &mut [Value]) -> Result<()> {
    let query = format!("SELECT agent,focus,kind FROM conversation_attention WHERE {column}=? ORDER BY seq,kind,request");
    for row in rows.iter_mut().filter(|row| row["needs_you"] == 1) {
        row["requests"] = json!(all(db, &query, [string(row, "id")])?);
    }
    Ok(())
}

pub(crate) fn attention(db: &Connection) -> Result<Value> {
    // Each request names its section or conversation and its project, so the
    // client lists it without reading every conversation. A project that is
    // archived or deleted no longer asks for anything.
    let pending = all(db, "SELECT a.agent,a.thread,a.channel,a.turn,a.focus,a.kind,a.request,coalesce(s.name,c.name,th.name) AS title,p.name AS projectName
        FROM conversation_attention a LEFT JOIN channels c ON c.id=a.channel LEFT JOIN local_project_sections s ON s.channel=a.channel
        LEFT JOIN threads th ON a.channel IS NULL AND th.id=a.thread LEFT JOIN local_project_threads pt ON a.channel IS NULL AND pt.thread=a.thread
        LEFT JOIN local_projects p ON p.id=coalesce(s.project,pt.project)
        WHERE coalesce(p.archived,0)=0 AND coalesce(p.deleted,0)=0
        ORDER BY a.seq,a.kind,a.request", [])?;
    // ponytail: short reconnect window. Use a durable cursor if offline delivery is needed.
    let finished = all(db, "SELECT coalesce(th.agent,t.agent) AS agent,t.thread,t.channel,t.id AS turn,coalesce(r.root,t.id) AS focus,t.status
        FROM turns t LEFT JOIN threads th ON th.id=t.thread LEFT JOIN channels c ON c.id=t.channel
        LEFT JOIN room_turns r ON r.turn=t.id
        WHERE t.attention_finished_at>=unixepoch()-120 AND t.status IN('done','failed')
          AND coalesce(th.deleted,0)=0 AND coalesce(th.archived,0)=0 AND coalesce(c.archived,0)=0
          AND NOT EXISTS(SELECT 1 FROM swarm_workers sw WHERE sw.worker_turn=t.id)
        ORDER BY t.attention_finished_at DESC,t.seq DESC LIMIT 100", [])?;
    Ok(json!({"pending":pending,"finished":finished}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn needs_you_counts_conversations_and_clears_resolved_requests() -> crate::db::Result<()> {
        let directory =
            std::env::temp_dir().join(format!("minarbot-sidebar-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&directory)?;
        struct Cleanup(std::path::PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(directory.clone());
        let database = crate::db::open(&directory.join("app.sqlite"), false, 0)?;
        let db = &database.connection;
        crate::files::init(db)?;
        crate::data::initialize(&database)?;
        crate::turns::initialize(db).map_err(|e| e.message)?;
        crate::connectors::initialize(db).map_err(|e| e.message)?;
        crate::computer::initialize(db)?;
        crate::data::attention::initialize(db)?;
        db.execute_batch(
            "INSERT INTO agents(id,name,model,instructions) VALUES ('a','Agent A','model',''),('b','Agent B','model','');
             INSERT INTO threads(id,agent,name) VALUES ('thread','a','Side chat');
             INSERT INTO turns(id,agent,thread,text,status,created,paused) VALUES
                  ('approve','a',NULL,'Approve','running','2026-01-01',0),
                  ('ask','a','thread','Ask','queued','2026-01-01',1),
                  ('other','b',NULL,'Other','queued','2026-01-01',0);
             INSERT INTO harness_approvals(id,turn,agent,runtime,workspace,kind,description,input,state)
                  VALUES ('ap','approve','a','api','/tmp','command','Approve','{}','approval');
             INSERT INTO questions(id,turn,call_id,call,prompt,choices,after_output,after_action)
                  VALUES ('q1','ask','call-1','{}','Question','[]',0,0),
                         ('q2','ask','call-2','{}','Question','[]',0,0);
             INSERT INTO computer_waits VALUES('ask','a','desktop','Take over','waiting',1);",
        )?;
        let counts = || {
            all(db, SUMMARY_SQL, [crate::mcp::guide::ID])
                .map(|rows| {
                    rows.into_iter()
                        .map(|row| row["needs_you"].clone())
                        .collect::<Vec<_>>()
                })
                .map_err(|e| e.message)
        };
        let threads = || conversations::threads(db, "a", &json!({}), true).map_err(|e| e.message);
        let snapshot = || attention(db).map_err(|e| e.message);
        assert_eq!(counts()?, [json!(2), json!(0)]);
        assert_eq!(threads()?[0]["needs_you"], 1);
        assert_eq!(snapshot()?["pending"].as_array().map(Vec::len), Some(4));
        db.execute_batch(
            "UPDATE questions SET answer='Blue'; UPDATE computer_waits SET state='returned';",
        )?;
        assert_eq!(counts()?, [json!(1), json!(0)]);
        assert_eq!(threads()?[0]["needs_you"], 0);
        db.execute_batch("UPDATE harness_approvals SET state='decided'; UPDATE turns SET status='done' WHERE id='approve';")?;
        assert_eq!(counts()?, [json!(0), json!(0)]);
        assert_eq!(snapshot()?["finished"][0]["turn"], "approve");
        Ok(())
    }

    #[test]
    fn requests_name_their_project_and_count_each_conversation_once() -> crate::db::Result<()> {
        let directory =
            std::env::temp_dir().join(format!("minarbot-sidebar-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&directory)?;
        let database = crate::db::open(&directory.join("app.sqlite"), false, 0)?;
        let db = &database.connection;
        crate::files::init(db)?;
        crate::data::initialize(&database)?;
        crate::turns::initialize(db).map_err(|e| e.message)?;
        crate::connectors::initialize(db).map_err(|e| e.message)?;
        crate::computer::initialize(db)?;
        crate::data::attention::initialize(db)?;
        db.execute_batch(
            "INSERT INTO agents(id,name,model,instructions) VALUES ('a','Agent A','model','');
             INSERT INTO local_projects(id,name,description,created,updated,channel) VALUES
                  ('p1','Minarbot','',0,0,'room'),('p2','Shelved','',0,0,'other');
             INSERT INTO channels(id,name,instructions,lead,project) VALUES
                  ('room','Fix jitter','','a','p1'),('other','general','','a','p2');
             INSERT INTO local_project_sections(project,channel,name,position) VALUES
                  ('p1','room','Fix jitter',0),('p2','other','general',0);
             INSERT INTO threads(id,agent,name) VALUES ('waits','a','Release notes'),('side','a','Side chat');
             INSERT INTO local_project_threads VALUES ('waits','p1','');
             WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<100)
                  INSERT INTO threads(id,agent,name) SELECT 'later-'||i,'a','Later' FROM n;
             INSERT INTO local_project_threads SELECT id,'p1','' FROM threads WHERE id LIKE 'later-%';
             INSERT INTO turns(id,agent,thread,channel,text,status,created,paused) VALUES
                  ('t1','a',NULL,'room','Ask','queued','2026-01-01',1),
                  ('t2','a','waits',NULL,'Ask','queued','2026-01-01',1),
                  ('t3','a',NULL,'other','Ask','queued','2026-01-01',1),
                  ('t4','a','side',NULL,'Ask','queued','2026-01-01',1);
             INSERT INTO questions(id,turn,call_id,call,prompt,choices,after_output,after_action)
                  SELECT 'q-'||id,id,'call-1','{}','Question','[]',0,0 FROM turns;
             INSERT INTO questions(id,turn,call_id,call,prompt,choices,after_output,after_action)
                  VALUES ('q-again','t1','call-2','{}','Question','[]',0,0);",
        )?;
        let listed = || {
            attention(db).map_err(|e| e.message).map(|snapshot| {
                let rows = snapshot["pending"].as_array().cloned().unwrap_or_default();
                rows.iter()
                    .map(|row| json!([row["projectName"], row["title"], row["request"]]))
                    .collect::<Vec<_>>()
            })
        };
        // The project's own rows, which the sidebar adds up.
        let waiting = || {
            projects::read(db, "p1").map_err(|e| e.message).map(|p| {
                ["sections", "threads"].map(|kind| {
                    let rows = p[kind].as_array().cloned().unwrap_or_default();
                    rows.iter().filter(|row| row["needs_you"] == 1).count()
                })
            })
        };
        let first = json!(["Minarbot", "Fix jitter", "q-again"]);
        let second = json!(["Minarbot", "Fix jitter", "q-t1"]);
        let thread = json!(["Minarbot", "Release notes", "q-t2"]);
        let shelved = json!(["Shelved", "general", "q-t3"]);
        let direct = json!([null, "Side chat", "q-t4"]);
        assert_eq!(
            listed()?,
            [first, second, thread.clone(), shelved, direct.clone()]
        );
        // "Release notes" is older than the hundred conversations a project lists.
        assert_eq!(waiting()?, [1, 1]);
        // It joins the newest hundred and takes no other conversation's place.
        let project = projects::read(db, "p1").map_err(|e| e.message)?;
        assert_eq!(project["threads"].as_array().map(Vec::len), Some(101));
        let question = |turn| json!({"agent": "a", "focus": turn, "kind": "question"});
        assert_eq!(
            project["sections"][0]["requests"],
            json!([question("t1"), question("t1")])
        );
        assert_eq!(project["threads"][100]["requests"], json!([question("t2")]));
        assert_eq!(project["threads"][0].get("requests"), None);
        db.execute_batch(
            "UPDATE local_projects SET archived=1 WHERE id='p2';
             UPDATE questions SET answer='Blue' WHERE turn='t1';",
        )?;
        assert_eq!(listed()?, [thread, direct.clone()]);
        assert_eq!(waiting()?, [0, 1]);
        db.execute_batch("UPDATE questions SET answer='Blue' WHERE turn='t2'")?;
        assert_eq!(listed()?, [direct]);
        assert_eq!(waiting()?, [0, 0]);
        std::fs::remove_dir_all(&directory)?;
        Ok(())
    }

    #[test]
    fn latest_navigable_thread_prefers_project_and_skips_automation_steps() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(
            "CREATE TABLE threads(id TEXT PRIMARY KEY,agent TEXT,name TEXT,deleted INTEGER DEFAULT 0);
             CREATE TABLE turns(seq INTEGER PRIMARY KEY,id TEXT,agent TEXT,thread TEXT,channel TEXT);
             CREATE TABLE local_projects(id TEXT PRIMARY KEY,name TEXT,deleted INTEGER DEFAULT 0);
             CREATE TABLE local_project_threads(thread TEXT PRIMARY KEY,project TEXT,folder TEXT);
             CREATE TABLE workflow_steps(run TEXT,seq INTEGER,turn TEXT);
             CREATE TABLE routine_runs(routine TEXT,turn TEXT);
             CREATE TABLE flow_steps(root_turn TEXT,agent TEXT,turn TEXT);
             INSERT INTO local_projects VALUES('p1','Vela',0);
             INSERT INTO threads VALUES('t-proj','a','Vela',0),('t-wf','a','Workflow',0);
             INSERT INTO local_project_threads VALUES('t-proj','p1','/tmp/vela');
             INSERT INTO turns VALUES(1,'u1','a','t-proj',NULL),(2,'u2','a','t-wf',NULL);
             INSERT INTO workflow_steps VALUES('r1',1,'u2');",
        )?;
        assert_eq!(latest_navigable_thread(&db, "a", None)?, Value::Null);
        assert_eq!(
            latest_navigable_thread(&db, "a", Some("t-proj"))?,
            json!("t-proj")
        );
        assert_eq!(
            latest_navigable_thread(&db, "a", Some("t-wf"))?,
            json!("t-proj")
        );
        Ok(())
    }
}
