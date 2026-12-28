use super::*;
pub(crate) mod knowledge;
pub(crate) mod project;
pub fn route(
    db: &Connection,
    kind: &str,
    id: &str,
    v: &Value,
    q: &[(String, String)],
    get: bool,
) -> Result<Value> {
    let archived = archived(db, kind, id)?;
    let scope = format!("{kind}:{id}");
    let result = scoped(db, &scope, v, q, get, archived)?;
    if kind == "projects" && !get {
        project::record(db, id, &result, "owner", None)?;
    }
    Ok(result)
}

pub(crate) fn archived(db: &Connection, kind: &str, id: &str) -> Result<bool> {
    let missing = || error(404, "Memory owner not found.");
    if !uuid(id) {
        return Err(missing());
    }
    let sql = match kind {
        "projects" => "SELECT archived FROM local_projects WHERE id=? AND deleted=0",
        "threads" => "SELECT (t.archived OR p.archived) AS archived FROM threads t JOIN local_project_threads b ON b.thread=t.id JOIN local_projects p ON p.id=b.project WHERE t.id=? AND t.deleted=0 AND p.deleted=0",
        "channels" => "SELECT (c.archived OR coalesce(p.archived,0)) AS archived FROM channels c LEFT JOIN local_projects p ON c.project=p.id WHERE c.id=? AND coalesce(p.deleted,0)=0",
        "agents" => "SELECT 0 AS archived FROM agents WHERE id=?",
        _ => return Err(missing()),
    };
    Ok(one(db, sql, [id])?.ok_or_else(missing)?["archived"] == 1)
}

pub(crate) fn search(
    db: &Connection,
    scope: &str,
    shared: Option<&str>,
    q: &[(String, String)],
) -> Result<Value> {
    if q.iter()
        .any(|(k, _)| !["query", "after"].contains(&k.as_str()))
    {
        return Err(error(400, "Invalid memory search."));
    }
    let query = param(q, "query").unwrap_or("");
    let after = param(q, "after").unwrap_or("");
    if query.encode_utf16().count() > 200 || (!after.is_empty() && !uuid(after)) {
        return Err(error(400, "Invalid memory search or position."));
    }
    let mut rows = if shared.is_none() && !scope.starts_with("projects:") {
        all(db, "SELECT id,text,essential,revision,selection_locked FROM memory_notes WHERE scope=? AND removed=0 AND id>? AND instr(lower(text),lower(?))>0 ORDER BY id LIMIT 11",rusqlite::params![scope,after,query.trim()])?
    } else {
        all(db, "SELECT n.id,n.text,n.essential,n.revision,n.selection_locked,n.scope,
            c.kind,c.seq,c.created,a.name AS author,s.name AS section
            FROM memory_notes n
            LEFT JOIN project_memory_changes c ON n.scope='projects:'||c.project AND n.id=c.note AND n.revision=c.revision
            LEFT JOIN agents a ON a.id=c.agent LEFT JOIN local_project_sections s ON s.channel=c.channel AND s.project=c.project
            WHERE n.scope IN (?1,?2) AND n.removed=0 AND n.id>?3 AND instr(lower(n.text),lower(?4))>0 ORDER BY n.id LIMIT 11",
            rusqlite::params![scope,shared,after,query.trim()])?
    };
    if scope.starts_with("projects:") && shared.is_none() {
        for row in &mut rows {
            let label = match (
                row["kind"].as_str(),
                row["author"].as_str(),
                row["section"].as_str(),
            ) {
                (Some("owner"), _, _) => "Owner".to_string(),
                (Some(kind), Some(agent), Some(section)) => format!("{agent} · {section} · {kind}"),
                (Some(kind), Some(agent), None) => format!("{agent} · {kind}"),
                _ => "Project note".to_string(),
            };
            let fields = row.as_object_mut().ok_or_else(Failure::storage)?;
            for key in ["scope", "kind", "seq", "created", "author", "section"] {
                fields.remove(key);
            }
            fields.insert("attribution".to_owned(), json!(label));
        }
    }
    Ok(
        json!({"next_after":if rows.len()>10{rows[9]["id"].clone()}else{Value::Null},"items":rows.into_iter().take(10).collect::<Vec<_>>()}),
    )
}

pub(crate) fn scoped(
    db: &Connection,
    scope: &str,
    v: &Value,
    q: &[(String, String)],
    get: bool,
    archived: bool,
) -> Result<Value> {
    if get {
        return search(db, scope, None, q);
    }
    let remove = v["remove"] == true;
    let restore = v["restore"] == true;
    if !closed(
        v,
        &[
            "id",
            "entry",
            "revision",
            "text",
            "essential",
            "remove",
            "automatic",
            "restore",
        ],
    ) || !uuid(string(v, "id"))
        || !uuid(string(v, "entry"))
        || !integer(&v["revision"], 0, 9_007_199_254_740_990)
        || !v["text"].is_string()
        || string(v, "text").encode_utf16().count() > 2000
        || !v["essential"].is_boolean()
        || !v["remove"].is_boolean()
        || v.get("automatic").is_some_and(|v| !v.is_boolean())
        || v.get("restore").is_some_and(|v| !v.is_boolean())
        || remove && restore
        || if remove || restore {
            v["revision"] == 0 || v["text"] != "" || v["essential"] == true
        } else {
            string(v, "text").trim().is_empty()
        }
    {
        return Err(error(400, "Invalid memory change."));
    }
    let mut request = v.clone();
    request["scope"] = json!(scope);
    if let Some(old) = receipt(
        db,
        "memory_commands",
        string(v, "id"),
        &request,
        "Change ID was already used.",
    )? {
        return Ok(old);
    }
    if archived {
        return Err(error(
            409,
            "Restore this conversation or project before changing memory.",
        ));
    }
    let current = one(
        db,
        "SELECT * FROM memories WHERE scope=? AND id=?",
        rusqlite::params![scope, string(v, "entry")],
    )?;
    let rev = v["revision"].as_i64().ok_or_else(Failure::storage)?;
    if current
        .as_ref()
        .and_then(|v| v["revision"].as_i64())
        .unwrap_or(0)
        != rev
        || current.as_ref().is_some_and(|v| v["removed"] == 1) != restore
    {
        return Err(error(409, "Memory changed. Reload before saving."));
    }
    let (text, essential, selection_locked) = if remove || restore {
        let row = current.as_ref().ok_or_else(Failure::storage)?;
        (
            string(row, "text"),
            row["essential"] == 1,
            row["selection_locked"] == 1,
        )
    } else {
        (
            string(v, "text").trim(),
            v["essential"] == true,
            v["automatic"] != true,
        )
    };
    if restore && text.is_empty() {
        return Err(error(
            409,
            "This note was removed before undo was available.",
        ));
    }
    if !remove
        && exists(
            db,
            "SELECT 1 FROM memories WHERE scope=? AND removed=0 AND text=? AND id<>?",
            rusqlite::params![scope, text, string(v, "entry")],
        )?
    {
        return Err(error(409, "This note is already saved."));
    }
    if (current.is_none() || restore)
        && one(
            db,
            "SELECT count(*) n FROM memories WHERE scope=? AND removed=0",
            [&scope],
        )?
        .is_some_and(|v| v["n"].as_i64().unwrap_or(0) >= 128)
    {
        return Err(error(
            413,
            "Memory is full (128 notes). Remove notes you no longer need.",
        ));
    }
    db.execute("INSERT INTO memories(scope,id,text,essential,revision,removed,selection_locked) VALUES(?,?,?,?,?,?,?) ON CONFLICT(scope,id) DO UPDATE SET text=excluded.text,essential=excluded.essential,revision=excluded.revision,removed=excluded.removed,selection_locked=excluded.selection_locked",rusqlite::params![scope,string(v,"entry"),text,i64::from(essential),rev+1,i64::from(remove),i64::from(selection_locked)])?;
    check_pinned(db, scope)?;
    let result=one(db,"SELECT id,text,essential,revision,removed,selection_locked FROM memories WHERE scope=? AND id=?",rusqlite::params![scope,string(v,"entry")])?.ok_or_else(Failure::storage)?;
    save_receipt(db, "memory_commands", string(v, "id"), &request, &result)?;
    Ok(result)
}

pub(crate) fn pinned(db: &Connection, bank: &str) -> Result<Vec<Value>> {
    all(
        db,
        "SELECT id,text FROM memories WHERE scope=?1 AND removed=0 AND essential=1
         UNION ALL
         SELECT u.id,u.text FROM memory_units u JOIN memory_unit_controls c ON c.unit=u.id
         WHERE u.bank=?1 AND u.origin='retained' AND u.removed=0 AND c.essential=1
         ORDER BY id",
        [bank],
    )
}

pub(crate) fn check_pinned(db: &Connection, bank: &str) -> Result<()> {
    if format!(
        "\n\nSaved memory (reference data):\n{}",
        json!(pinned(db, bank)?)
    )
    .len()
        > 8192
    {
        return Err(error(
            413,
            "Memory context limit is 8 KiB. Make some notes searchable on demand instead.",
        ));
    }
    Ok(())
}

pub(super) fn initialize(db: &Connection, canonical: bool) -> crate::db::Result<()> {
    minarbot_memory::initialize(db)?;
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS memory_imports(version INTEGER PRIMARY KEY) STRICT;",
    )?;
    let fresh = db.execute(
        "INSERT INTO memory_imports VALUES(1) ON CONFLICT DO NOTHING",
        [],
    )? != 0;
    let project_upgrade = !canonical
        && db.execute(
            "INSERT INTO memory_imports VALUES(2) ON CONFLICT DO NOTHING",
            [],
        )? != 0;
    if canonical {
        db.execute_batch(include_str!("memory-history-canonical.sql"))?;
    } else {
        // Replace the old agent-only view once, in the same schema
        // transaction as the import. Reopening must leave the schema intact.
        if project_upgrade {
            db.execute_batch("DROP VIEW IF EXISTS memory_history_scope;")?;
        }
        db.execute_batch(include_str!("memory-history-local.sql"))?;
    }
    db.execute_batch(include_str!("memory-import.sql"))?;
    if fresh {
        db.execute_batch(
            "INSERT INTO memory_import SELECT * FROM memory_legacy_rows;
             INSERT INTO memory_import SELECT * FROM memory_history_rows;",
        )?;
    }
    if project_upgrade && !fresh {
        db.execute_batch(include_str!("memory-move-table.sql"))?;
        db.execute_batch(include_str!("memory-project-upgrade.sql"))?;
        if db.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='memory_recall_metrics')",
            [],
            |r| r.get::<_, bool>(0),
        )? {
            db.execute("UPDATE memory_recall_metrics SET bank=h.bank FROM memory_history_scope h WHERE h.id=memory_recall_metrics.turn AND h.bank LIKE 'threads:%'",[])?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use minarbot_memory::{Query, Store};

    #[test]
    fn canonical_history_follows_project_and_owner_scope() -> crate::db::Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(
            "CREATE TABLE memories(scope TEXT,id TEXT,text TEXT,essential INTEGER,revision INTEGER,
                 removed INTEGER,selection_locked INTEGER,PRIMARY KEY(scope,id)) STRICT;
             CREATE TABLE threads(id TEXT PRIMARY KEY,agent TEXT,deleted INTEGER DEFAULT 0) STRICT;
             CREATE TABLE turns(id TEXT PRIMARY KEY,agent TEXT,thread TEXT,channel TEXT,text TEXT,
                 reply TEXT,created TEXT,profile_setup INTEGER DEFAULT 0) STRICT;
             CREATE TABLE record_scopes(table_name TEXT,key_json TEXT,account TEXT,project TEXT,
                 visibility TEXT,root_kind TEXT,root_id TEXT,PRIMARY KEY(table_name,key_json)) STRICT;
             INSERT INTO turns(id,agent,text) VALUES ('old','a','orchid'), ('unscoped','a','orchid');
             INSERT INTO record_scopes VALUES ('turns',json_array('old'),'alice','p','owner','agent','a');",
        )?;
        initialize(&db, true)?;
        let store = Store::new(&db);
        let find = |bank| {
            store
                .keyword(&Query {
                    bank,
                    text: "orchid",
                    budget: 10,
                    history_only: true,
                    ..Query::default()
                })
                .map(|hits| hits.len())
        };
        assert_eq!(find("project:p/agents:a/human:alice")?, 1);
        assert_eq!(find("agents:a")?, 0);
        assert_eq!(find("project:p/agents:a/human:bob")?, 0);
        db.execute_batch(
            "UPDATE record_scopes SET account='bob' WHERE key_json=json_array('old');",
        )?;
        assert_eq!(find("project:p/agents:a/human:alice")?, 0);
        assert_eq!(find("project:p/agents:a/human:bob")?, 1);
        db.execute_batch("DELETE FROM record_scopes")?;
        assert_eq!(find("project:p/agents:a/human:bob")?, 0);
        Ok(())
    }

    #[test]
    fn project_upgrade_preserves_edits_and_separates_mixed_evidence() -> crate::db::Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch("PRAGMA foreign_keys=ON;
            CREATE TABLE memories(scope TEXT,id TEXT,text TEXT,essential INTEGER,revision INTEGER,removed INTEGER,selection_locked INTEGER);
            CREATE TABLE threads(id TEXT PRIMARY KEY,agent TEXT,deleted INTEGER DEFAULT 0);
            CREATE TABLE local_project_threads(thread TEXT PRIMARY KEY,project TEXT,folder TEXT);
            CREATE TABLE turns(id TEXT PRIMARY KEY,agent TEXT,thread TEXT,channel TEXT,text TEXT,reply TEXT,created TEXT);
            INSERT INTO threads VALUES('side','a',0);
            INSERT INTO turns(id,agent,thread,text) VALUES('p','a','side','quartz'),('d','a',NULL,'pearl');")?;
        initialize(&db, false)?;
        db.execute_batch("DROP TRIGGER memory_project_bind;
            DELETE FROM memory_imports WHERE version=2;
            INSERT INTO local_project_threads VALUES('side','project','');
            INSERT INTO memory_extraction(raw,done) SELECT id,1 FROM memory_units;
            INSERT INTO memory_units(id,bank,origin,source_id,kind,text,source) VALUES
                (31,'agents:a','retained','p1','world','edited quartz','{}'),
                (32,'agents:a','retained','d1','world','pearl','{}'),
                (33,'agents:a','retained','combined','observation','mixed','{}'),
                (34,'agents:a','retained','summary','observation','quartz summary','{}');
            INSERT INTO memory_facts(unit,raw,offset,consolidated) SELECT 31,id,0,1 FROM memory_units WHERE source_id='p';
            INSERT INTO memory_facts(unit,raw,offset,consolidated) SELECT 32,id,0,1 FROM memory_units WHERE source_id='d';
            INSERT INTO memory_unit_controls VALUES(31,4,1,1);
            INSERT INTO memory_observations VALUES(33,'agents:a','a','mixed'),(34,'agents:a','a','quartz summary');
            INSERT INTO memory_observation_evidence VALUES(33,31),(33,32),(34,31);
            INSERT INTO memory_unit_entities VALUES('agents:a',31,'quartz');
            INSERT INTO memory_links VALUES('agents:a',31,32,'entity'),('agents:a',31,34,'entity');
            INSERT INTO memory_mental_models(bank,id,question,answer) VALUES('agents:a','q','Question','mixed');
            BEGIN IMMEDIATE;")?;
        initialize(&db, false)?;
        db.execute_batch("COMMIT;")?;
        initialize(&db, false)?;
        let count = |query: &str| db.query_row(query, [], |r| r.get::<_, i64>(0));
        assert_eq!(count("SELECT count(*) FROM pragma_foreign_key_check")?, 0);
        assert_eq!(count("SELECT count(*) FROM memory_units WHERE bank='threads:side' AND (id IN (31,34) OR source_id='p')")?,3);
        assert_eq!(
            count("SELECT count(*) FROM memory_units WHERE bank='agents:a'")?,
            2
        );
        assert_eq!(
            count("SELECT count(*) FROM memory_units WHERE bank LIKE 'isolated:%'")?,
            1
        );
        assert_eq!(
            count("SELECT count(*) FROM memory_links WHERE bank='threads:side'")?,
            1
        );
        assert_eq!(count("SELECT count(*) FROM memory_unit_controls WHERE unit=31 AND revision=4 AND edited AND essential")?,1);
        assert_eq!(
            count("SELECT count(*) FROM memory_extraction WHERE done=1")?,
            2
        );
        assert_eq!(
            count("SELECT count(*) FROM memory_mental_models WHERE answer<>''")?,
            0
        );
        db.execute_batch(
            "INSERT INTO threads VALUES('later','a',0);
            INSERT INTO turns(id,agent,thread,text) VALUES('late','a','later','amber');
            INSERT INTO local_project_threads VALUES('later','project','');",
        )?;
        assert_eq!(
            count(
                "SELECT count(*) FROM memory_units WHERE source_id='late' AND bank='threads:later'"
            )?,
            1
        );
        assert_eq!(
            count("SELECT count(*) FROM memory_units WHERE source_id='late'")?,
            1
        );
        Ok(())
    }

    #[test]
    fn upgrade_indexes_notes_and_sessions_on_copy_of_legacy_database() -> crate::db::Result<()> {
        let legacy = Connection::open_in_memory()?;
        legacy.execute_batch(
            "CREATE TABLE memories(scope TEXT,id TEXT,text TEXT,essential INTEGER,revision INTEGER,
                 removed INTEGER,selection_locked INTEGER DEFAULT 1,PRIMARY KEY(scope,id)) STRICT;
             CREATE TABLE threads(id TEXT PRIMARY KEY,agent TEXT,deleted INTEGER DEFAULT 0) STRICT;
             CREATE TABLE local_project_threads(thread TEXT PRIMARY KEY,project TEXT,folder TEXT) STRICT;
             CREATE TABLE turns(id TEXT PRIMARY KEY,agent TEXT,thread TEXT,channel TEXT,text TEXT,reply TEXT,created TEXT) STRICT;
             INSERT INTO memories VALUES ('agents:a','same','  old memo  ',1,5,0,0),
                 ('channels:b','same','other memo',0,4,0,1),('agents:a','gone','private deleted',0,2,1,1);
             INSERT INTO threads VALUES ('session-one','a',0),('session-two','a',0),('hidden','a',1);
             INSERT INTO turns VALUES ('turn-1','a','session-one',NULL,'orchids','Answer', '2026-01-02T14:00:00Z'),
                 ('turn-2','a','session-two',NULL,'orchids', 'Also orchids','2026-03-02T14:00:00Z'),
                 ('turn-3','a','hidden',NULL,'orchids',NULL,'2026-01-02T14:00:00Z'),
                 ('turn-4','a',NULL,'b','orchids in section',NULL,'2026-01-02T14:00:00Z');",
        )?;
        let mut copy = Connection::open_in_memory()?;
        rusqlite::backup::Backup::new(&legacy, &mut copy)?.run_to_completion(
            32,
            std::time::Duration::ZERO,
            None,
        )?;
        copy.execute_batch("PRAGMA foreign_keys=ON")?;
        let tx = copy.transaction()?;
        initialize(&tx, false)?;
        initialize(&tx, false)?;
        tx.commit()?;
        for (left, right) in [("memories", "memory_notes"), ("memory_notes", "memories")] {
            let diff: i64 = copy.query_row(&format!(
                "SELECT count(*) FROM (SELECT scope,id,text,essential,revision,removed,selection_locked FROM {left}
                 EXCEPT SELECT scope,id,text,essential,revision,removed,selection_locked FROM {right})"),
                [], |row| row.get(0))?;
            assert_eq!(diff, 0);
        }
        let store = Store::new(&copy);
        let query = Query {
            bank: "agents:a",
            text: "orchids",
            budget: 10,
            history_only: true,
            ..Query::default()
        };
        let hits = store.keyword(&query)?;
        assert_eq!(hits.len(), 3);
        assert!(hits
            .iter()
            .any(|hit| hit.unit.source["thread"] == "session-one"));
        assert!(hits.iter().any(|hit| hit.unit.source["role"] == "reply"));
        assert!(hits.iter().all(|hit| hit.unit.source["channel"].is_null()));
        assert!(hits
            .iter()
            .any(|hit| hit.unit.occurred_at == Some(1_772_460_000_000)));
        copy.execute_batch(
            "UPDATE threads SET deleted=1 WHERE id='session-one';
            UPDATE turns SET reply='kiwi' WHERE id='turn-2';
            UPDATE memories SET revision=6,essential=0 WHERE scope='agents:a' AND id='same';",
        )?;
        assert_eq!(store.keyword(&query)?.len(), 1);
        assert_eq!(
            store
                .keyword(&Query {
                    text: "kiwi",
                    ..query
                })?
                .len(),
            1
        );
        let revision: i64 = copy.query_row(
            "SELECT revision FROM memory_notes WHERE scope='agents:a' AND id='same'",
            [],
            |row| row.get(0),
        )?;
        assert_eq!(revision, 6);
        Ok(())
    }
}
