use super::*;
use std::sync::Arc;

pub(super) struct TestEnv(std::path::PathBuf, pub(super) AppState);
impl Drop for TestEnv {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub(super) fn setup_seeded_board() -> crate::db::Result<TestEnv> {
    let dir = std::env::temp_dir().join(format!("minarbot-board-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir)?;
    let cfg: crate::config::Config = serde_json::from_value(
        json!({"database": dir.join("board.sqlite"), "scriptToken": "bsi_secret_token_999"}),
    )?;
    let database = crate::db::open(&cfg.database, false, 0)?;
    {
        let db = &database.connection;
        crate::files::init(db)?;
        crate::data::initialize(&database)?;
        crate::turns::initialize(db).map_err(|e| e.message)?;
        crate::connectors::initialize(db).map_err(|e| e.message)?;
        crate::computer::initialize(db)?;
        crate::harness::initialize(db).map_err(|e| e.message)?;
        super::attention::initialize(db)?;
        super::changes::initialize(db)?;
        db.execute_batch(
            "INSERT INTO provider_instances(id,kind,display_name,enabled) VALUES ('pi-claude','claude','Claude Code',1);
             INSERT INTO agents(id,name,role,model,instructions,provider_instance) VALUES
               ('00000000-0000-4000-8000-000000000005','Guide','Helper','sonnet','Guide','pi-claude'),
               ('kira','Kira','Frontend Builder','sonnet','Build UI','pi-claude'),
               ('nadia','Nadia','Lead','opus','Lead','pi-claude'),
               ('sora','Sora','QA','haiku','Verify','pi-claude');
             INSERT INTO agent_isolation(agent,mode) VALUES ('sora','sandboxed');
             INSERT INTO channels(id,name,instructions) VALUES ('ch-gen','general','Room');
             INSERT INTO threads(id,agent,name,deleted) VALUES ('th-ask','nadia','Design review',0),('th-worker','kira','Worker',0),('th-del','kira','Del',1),('th-rout','kira','Check',0);
             INSERT INTO routines(id,agent,name,prompt,next_at,enabled) VALUES ('r1','kira','Check','Run',1000,1);
             INSERT INTO turns(id,agent,thread,channel,text,reply,status,created,started_at,stopped_at,paused) VALUES
               ('t-old','kira',NULL,NULL,'Fourth','ok','done','2026-12-09T10:00Z','2026-12-09T10:00Z','2026-12-09T10:01Z',0),
               ('t-rout','kira','th-rout',NULL,'Audit sk-secret1234567890abcdef token','ok','done','2026-12-09T11:00Z','2026-12-09T11:00Z','2026-12-09T11:02Z',0),
               ('t-room','kira',NULL,'ch-gen','Build bento CSS grid','done','done','2026-12-09T12:00Z','2026-12-09T12:00Z','2026-12-09T12:05Z',0),
               ('t-silent','kira',NULL,'ch-gen','Chatter','[SILENT]','done','2026-12-09T12:10Z','2026-12-09T12:10Z','2026-12-09T12:10Z',0),
               ('t-del','kira','th-del',NULL,'Deleted task','ok','done','2026-12-09T12:20Z','2026-12-09T12:20Z','2026-12-09T12:21Z',0),
               ('t-direct','kira',NULL,NULL,'Use bsi_secret_token_999 safely','ok','done','2026-12-09T13:00Z','2026-12-09T13:00Z','2026-12-09T13:01Z',0),
               ('t-sw-worker','kira','th-worker',NULL,'Subagent slice','ok','done','2026-12-09T14:00Z','2026-12-09T14:00Z','2026-12-09T14:01Z',0),
               ('t-work','kira',NULL,'ch-gen','Polish layout','running','running','2026-12-09T15:00Z','2026-12-09T15:00Z',NULL,0),
               ('t-ask','nadia','th-ask',NULL,'Pick palette',NULL,'queued','2026-12-09T15:01Z',NULL,NULL,1),
               ('t-nadia-bg','nadia',NULL,NULL,'Bg',NULL,'running','2026-12-09T15:02Z',NULL,NULL,0),
               ('t-sw-sora','sora',NULL,NULL,'Hidden worker',NULL,'running','2026-12-09T15:03Z',NULL,NULL,0);
             INSERT INTO routine_runs(routine,scheduled_at,turn,missed) VALUES ('r1',1000,'t-rout',0);
             INSERT INTO room_discussions(root,members,mentioned) VALUES ('t-silent','[\"kira\"]',0);
             INSERT INTO room_turns(turn,root,round,silent) VALUES ('t-silent','t-silent',1,'silent');
             INSERT INTO harness_steps(turn,id,name,state) VALUES ('t-work','s1','Read','done'),('t-work','s2','Edit','running');
             INSERT INTO turn_step_diagnostics(turn,id,arguments) VALUES ('t-work','s1','{\"file_path\":\"src/index.html\"}'),('t-work','s2','{\"file_path\":\"src/layout.css\"}');
             INSERT INTO questions(id,turn,call_id,call,prompt,choices,after_output,after_action) VALUES ('q1','t-ask','c1','{}','Approve Bearer super-secret-jwt-value?','[]',0,0);
             INSERT INTO swarm_runs(id,parent_turn,agent,title,goal,created_at,updated_at) VALUES ('sw1','t-work','kira','Swarm','Goal',1,2);
             INSERT INTO swarm_workers(id,swarm_id,name,brief,provider_instance,model,worker_thread,worker_turn,state,created_at,updated_at) VALUES
               ('w1','sw1','a','A','pi-claude','haiku','th-worker','t-sw-worker','done',1,2),('w2','sw1','b','B','pi-claude','haiku','','t-sw-sora','working',1,2);",
        )?;
    }
    let computer = Arc::new(crate::computer::Manager::new(&cfg).map_err(|e| e.to_string())?);
    Ok(TestEnv(
        dir,
        AppState {
            database: Arc::new(crate::db::Shared::new(database)),
            config: Arc::new(cfg),
            origin: "http://127.0.0.1".into(),
            auth: None,
            events: crate::events::Hub::new(),
            computer,
            turns: crate::turns::Runtime::default(),
            trial_pending: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        },
    ))
}

#[test]
fn commit_failure_rolls_back_and_releases_transaction() -> Result<()> {
    let db = Connection::open_in_memory()?;
    db.execute_batch(
        "PRAGMA foreign_keys=ON;
         CREATE TABLE parents(id INTEGER PRIMARY KEY);
         CREATE TABLE children(parent INTEGER REFERENCES parents(id) DEFERRABLE INITIALLY DEFERRED)",
    )?;
    assert!(transaction(&db, || {
        db.execute("INSERT INTO children VALUES(1)", [])?;
        Ok(())
    })
    .is_err());
    assert!(db.is_autocommit());
    assert!(!exists(&db, "SELECT 1 FROM children", [])?);
    transaction(&db, || {
        db.execute("INSERT INTO parents VALUES(1)", [])?;
        Ok(())
    })?;
    Ok(())
}

/// The files module serves the conversation panel, so a panel path never
/// reaches the data module's handlers.
#[test]
fn the_data_module_claims_no_conversation_panel_path() {
    let id = "00000000-0000-4000-8000-000000000000";
    for kind in ["agents", "threads", "channels"] {
        for path in crate::files::PANEL_ROUTES {
            let path = format!("/api/{kind}/{id}{path}")
                .replace("{file}", id)
                .replace("{site}", id);
            assert!(!handles(&path), "data claims {path}");
        }
    }
}
