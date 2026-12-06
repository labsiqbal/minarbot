use crate::{db, initialize_local};
use rusqlite::params;

#[test]
fn opens_legacy_chat_data_and_preserves_editable_automation() -> db::Result<()> {
    let directory =
        std::env::temp_dir().join(format!("minarbot-chat-upgrade-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&directory)?;
    let result = check_upgrade(&directory.join("state.sqlite"));
    std::fs::remove_dir_all(directory)?;
    result
}

fn check_upgrade(path: &std::path::Path) -> db::Result<()> {
    let removed_trigger = r#"{"entry":"out","maxSteps":1,"nodes":[{"id":"out","kind":"output"}],"trigger":{"kind":"discord","channel":"123"}}"#;
    let removed_output = r#"{"entry":"out","maxSteps":1,"nodes":[{"id":"out","kind":"output","discordChannel":"123"}]}"#;
    let kept_graph = r#"{"entry":"out","maxSteps":1,"nodes":[{"id":"out","kind":"output"}]}"#;
    let sidecar = minarbot_launcher::files::sidecar(path, ".discord-key");
    {
        let database = db::open(path, false, 0)?;
        initialize_local(&database)?;
        let connection = &database.connection;
        connection.execute_batch(
            "CREATE TABLE discord_events(message TEXT PRIMARY KEY);
             CREATE TABLE discord_jobs(id TEXT PRIMARY KEY,message TEXT REFERENCES discord_events(message));
             CREATE TABLE discord_choices(notice TEXT PRIMARY KEY,job TEXT REFERENCES discord_jobs(id));
             INSERT INTO discord_events VALUES('message');
             INSERT INTO discord_jobs VALUES('job','message');
             INSERT INTO discord_choices VALUES('choice','job');
             CREATE TABLE whatsapp_session(value TEXT);
             INSERT INTO whatsapp_session VALUES('saved credentials');
             CREATE TABLE slack_binding(id INTEGER);
             CREATE TABLE telegram_binding(id INTEGER);
             INSERT INTO agents(id,name,model,instructions) VALUES('agent','Saved owner','fixture','Keep data');
             INSERT INTO routines(id,agent,name,prompt,next_at,enabled,trigger,webhook_source)
                VALUES('retired','agent','Retired routine','Work',1,1,'webhook','slack'),
                      ('kept','agent','Kept routine','Work',1,1,'webhook','linear');
             INSERT INTO webhooks VALUES
                ('retired','native-retired','old signing secret','','[]',1),
                ('kept','native-kept','kept signing secret','','[]',1);
             INSERT INTO webhook_commands VALUES
                ('retired-command','{}','{\"route\":\"native-retired\"}'),
                ('kept-command','{}','{\"route\":\"native-kept\"}');
             INSERT INTO webhook_receipts VALUES
                ('retired','native-retired','event','digest',1,'{}'),
                ('kept','native-kept','event','digest',1,'{}');
             UPDATE agent_email_settings SET domain='example.test';
             INSERT INTO composio_settings VALUES(1,1,'composio secret');",
        )?;
        for (id, graph, status) in [
            ("trigger", removed_trigger, "ready"),
            ("output", removed_output, "waiting"),
            ("kept", kept_graph, "approval"),
        ] {
            connection.execute(
                "INSERT INTO workflows(id,agent,name,revision) VALUES(?,'agent',?,1)",
                [id; 2],
            )?;
            connection.execute("INSERT INTO workflow_versions VALUES(?,1,?)", [id, graph])?;
            connection.execute(
                "INSERT INTO workflow_schedules VALUES(?,1,1,NULL,'',1)",
                [id],
            )?;
            connection.execute(
                "INSERT INTO workflow_runs(id,workflow,version,agent,graph,input,last,cursor,status,created)
                 VALUES(?1,?1,1,'agent',?2,'','saved result','out',?3,'2026-12-06')",
                params![id,graph,status],
            )?;
        }
        connection.execute(
            "INSERT INTO workflow_steps(run,seq,node,status) VALUES('output',1,'out','waiting')",
            [],
        )?;
        std::fs::write(&sidecar, [1; 32])?;
    }

    for _ in 0..2 {
        let database = db::open(path, false, 0)?;
        initialize_local(&database)?;
        crate::connectors::remove_retired_keys(path);
        assert!(!sidecar.exists());
        let connection = &database.connection;
        let count = |sql| connection.query_row(sql, [], |row| row.get::<_, i64>(0));
        assert_eq!(count("SELECT count(*) FROM sqlite_schema WHERE name IN
            ('discord_events','discord_jobs','discord_choices','whatsapp_session','slack_binding','telegram_binding')")?,0);
        assert_eq!(count("SELECT count(*) FROM routines WHERE id='retired' AND enabled=0 AND webhook_source IS NULL AND revision=2")?,1);
        assert_eq!(count("SELECT count(*) FROM routines WHERE id='kept' AND enabled=1 AND webhook_source='linear' AND revision=1")?,1);
        assert_eq!(count("SELECT count(*) FROM webhooks WHERE routine='kept' AND secret='kept signing secret'")?,1);
        assert_eq!(
            count("SELECT count(*) FROM webhooks WHERE routine='retired'")?,
            0
        );
        assert_eq!(
            count("SELECT count(*) FROM webhook_receipts WHERE routine='retired'")?,
            0
        );
        assert_eq!(
            count("SELECT count(*) FROM webhook_commands WHERE id='retired-command'")?,
            0
        );
        assert_eq!(
            count("SELECT count(*) FROM agent_email_settings WHERE domain='example.test'")?,
            1
        );
        assert_eq!(
            count("SELECT count(*) FROM composio_settings WHERE ciphertext='composio secret'")?,
            1
        );
        for (id, original) in [("trigger", removed_trigger), ("output", removed_output)] {
            let graph = connection.query_row(
                "SELECT graph FROM workflow_versions WHERE workflow=? AND revision=1",
                [id],
                |row| row.get::<_, String>(0),
            )?;
            assert_eq!(graph, original);
            let result =
                super::workflows::validation::check_connection(&serde_json::from_str(&graph)?);
            assert_eq!(
                result.err().ok_or("Retired graph must be invalid")?.status,
                400
            );
        }
        assert_eq!(count("SELECT count(*) FROM workflow_runs WHERE id IN ('trigger','output') AND status='failed' AND revision=2 AND last='saved result'")?,2);
        assert_eq!(count("SELECT count(*) FROM workflow_schedules WHERE workflow IN ('trigger','output') AND enabled=0 AND revision=2")?,2);
        assert_eq!(
            count("SELECT count(*) FROM workflow_steps WHERE run='output' AND status='failed'")?,
            1
        );
        assert_eq!(count("SELECT count(*) FROM workflow_runs WHERE id='kept' AND status='approval' AND revision=1")?,1);
        assert_eq!(count("SELECT count(*) FROM workflow_schedules WHERE workflow='kept' AND enabled=1 AND revision=1")?,1);
        assert_eq!(count("SELECT count(*) FROM pragma_foreign_key_check")?, 0);
    }
    Ok(())
}
