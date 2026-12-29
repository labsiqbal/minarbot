//! Fresh and upgraded startup schemas match the frozen 85373b3 snapshot plus
//! the Rust extensions. The hosted hub case is the unit test
//! `hub::schema_tests` in `minarbot-server`.

use minarbot_testkit::{
    canonical::Canonical,
    db::{Fixture, Inspector},
    prelude::*,
    TestRoot,
};

/// The notes of which turns changed, as a local server creates them (#239).
#[allow(dead_code)]
#[path = "../../../minarbot-server/src/data/changes/schema.rs"]
mod turn_changes;

const CANONICAL: &str =
    include_str!("../../../minarbot-testkit/fixtures/canonical-pre-collapse.sql");
const LOCAL: &str = include_str!("../../../minarbot-testkit/fixtures/local-pre-collapse.sql");
const PROVIDER_INSTANCES: &str =
    include_str!("../../../minarbot-server/src/data/provider-instances.sql");
const GOALS: &str = include_str!("../../../minarbot-server/src/turns/goals.sql");
const PUSH: &str = include_str!("../../../minarbot-server/src/push/schema.sql");
const FILES: &str = include_str!("../../../minarbot-server/src/files/schema.sql");
const LIBRARY_DOCS: &str =
    include_str!("../../../minarbot-server/src/turns/library_docs/schema.sql");
const DECISIONS: &str = include_str!("../../../minarbot-server/src/turns/decisions/schema.sql");
const MEMORY_SCHEMA: &str = include_str!("../../../minarbot-memory/src/schema.sql");
const MEMORY_RETAIN: &str = include_str!("../../../minarbot-memory/src/retain.sql");
const MEMORY_REFLECT: &str = include_str!("../../../minarbot-memory/src/reflect.sql");
const MEMORY_HISTORY_CANONICAL: &str =
    include_str!("../../../minarbot-server/src/data/memory-history-canonical.sql");
const MEMORY_IMPORT: &str = include_str!("../../../minarbot-server/src/data/memory-import.sql");
const MEMORY_WORKER: &str = include_str!("../../../minarbot-server/src/data/memory-worker.sql");

const RETAINED: &str = "SELECT a.*, c.request, t.reply, t.status, p.enabled, o.agent AS always_on
  FROM agents a JOIN agent_creations c ON c.id=a.id JOIN turns t ON t.agent=a.id
  JOIN agent_computers p ON p.agent=a.id JOIN computer_always_on o ON o.agent=a.id
  WHERE a.id='fixture-agent'";

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Canonical,
    Local,
}

/// Schema objects (whitespace-normalized SQL; `agents` SQL and the provider
/// instance table left out) and the application id.
fn snapshot(rows: Vec<Value>, application_id: Value) -> Value {
    let objects: Vec<Value> = rows
        .into_iter()
        .filter(|row| {
            row["name"] != "provider_instances" && row["name"] != "sqlite_autoindex_provider_instances_1"
        })
        .map(|row| {
            let sql = if row["name"] == "agents" {
                Value::Null
            } else {
                match row["sql"].as_str() {
                    Some(sql) => json!(sql.split_whitespace().collect::<Vec<_>>().join(" ")),
                    None => Value::Null,
                }
            };
            json!({"type": row["type"], "name": row["name"], "tbl_name": row["tbl_name"], "sql": sql})
        })
        .collect();
    json!({"objects": objects, "userVersion": 0, "applicationId": application_id})
}

const OBJECTS: &str = "SELECT type, name, tbl_name, sql FROM sqlite_schema ORDER BY type, name";

fn fixture_snapshot(db: &Fixture) -> Result<Value> {
    Ok(snapshot(
        db.rows(OBJECTS, [])?,
        json!(db.scalar::<i64>("PRAGMA application_id", [])?),
    ))
}

fn inspector_snapshot(db: &Inspector) -> Result<Value> {
    Ok(snapshot(
        db.rows(OBJECTS, [])?,
        json!(db.scalar::<i64>("PRAGMA application_id", [])?),
    ))
}

fn add_memory_schema(db: &Fixture, mode: Mode, phase2: bool) -> Result<()> {
    db.execute_batch(MEMORY_SCHEMA)?;
    if phase2 {
        db.execute_batch(MEMORY_RETAIN)?;
        db.execute_batch(MEMORY_REFLECT)?;
    }
    if mode == Mode::Canonical {
        db.execute_batch(MEMORY_HISTORY_CANONICAL)?;
    } else if phase2 {
        db.execute_batch(include_str!(
            "../../../minarbot-server/src/data/memory-history-local.sql"
        ))?;
    } else {
        // The 0.16.4 fixture predates per-project conversation history.
        db.execute_batch(
            "CREATE VIEW memory_history_scope AS
              SELECT t.id, CASE WHEN t.channel IS NOT NULL THEN 'channels:'||t.channel
                                ELSE 'agents:'||coalesce(th.agent,t.agent) END AS bank
              FROM turns t LEFT JOIN threads th ON th.id=t.thread
              WHERE t.channel IS NOT NULL OR coalesce(th.agent,t.agent) IS NOT NULL",
        )?;
    }
    db.execute_batch(MEMORY_IMPORT)?;
    db.execute_batch("CREATE TABLE memory_imports(version INTEGER PRIMARY KEY) STRICT")?;
    if mode == Mode::Local && phase2 {
        db.execute_batch(
            "ALTER TABLE agents ADD COLUMN learn_from_conversations INTEGER NOT NULL DEFAULT 1 CHECK(learn_from_conversations IN(0,1)); \
             ALTER TABLE agents ADD COLUMN memory_model TEXT NOT NULL DEFAULT '';",
        )?;
        db.execute_batch(include_str!(
            "../../../minarbot-server/src/data/memory-learning-candidates.sql"
        ))?;
        db.execute_batch(MEMORY_WORKER)?;
    }
    Ok(())
}

fn config(mode: Mode) -> ServerConfig {
    match mode {
        Mode::Canonical => ServerConfig::new().option(
            "auth",
            json!({"secretKey": "sk_test_fixture", "publishableKey": "pk_test_fixture",
                "issuer": "https://fixture.clerk.accounts.dev", "origin": "https://minarbot.example",
                "development": true}),
        ),
        Mode::Local => ServerConfig::new(),
    }
}

async fn start_and_close(root: &TestRoot, mode: Mode) -> Result<()> {
    let mut app = root.start(config(mode)).await?;
    app.shutdown().await?;
    Ok(())
}

/// Frozen snapshot (85373b3 plus #87 provider columns) and the snapshot the
/// current server must produce.
fn expected(mode: Mode) -> Result<(Value, Value)> {
    let db = Fixture::open(":memory:")?;
    db.execute_batch(if mode == Mode::Canonical {
        CANONICAL
    } else {
        LOCAL
    })?;
    db.execute_batch(PROVIDER_INSTANCES)?;
    db.execute_batch(
        "ALTER TABLE agents ADD COLUMN provider_instance TEXT NOT NULL DEFAULT ''; \
         ALTER TABLE agents ADD COLUMN model_options TEXT NOT NULL DEFAULT '{}' CHECK(json_valid(model_options));",
    )?;
    let frozen = fixture_snapshot(&db)?;
    if mode == Mode::Local {
        db.execute_batch(GOALS)?;
        db.execute_batch(
            "CREATE TABLE craft_deep(project TEXT PRIMARY KEY REFERENCES local_projects(id) ON DELETE CASCADE) STRICT;
             CREATE TABLE install_token_targets(
               token BLOB PRIMARY KEY REFERENCES install_tokens(digest) ON DELETE CASCADE,
               origin TEXT NOT NULL
             ) STRICT;
             ALTER TABLE routines ADD COLUMN zone_follows INTEGER NOT NULL DEFAULT 0;
             CREATE TABLE time_zone_settings(id INTEGER PRIMARY KEY CHECK(id=1),zone TEXT);",
        )?;
        db.execute_batch(PUSH)?;
        db.execute_batch(include_str!(
            "../../../minarbot-server/src/media/voice/schema.sql"
        ))?;
    }
    db.execute_batch(
        "CREATE TABLE pairing_code_targets(id TEXT PRIMARY KEY REFERENCES pairing_codes(id) ON DELETE CASCADE,origin TEXT NOT NULL) STRICT;
         CREATE TABLE mcp_apps(id TEXT PRIMARY KEY,turn TEXT NOT NULL REFERENCES turns(id) ON DELETE CASCADE,connection TEXT NOT NULL REFERENCES mcp_connections(id) ON DELETE CASCADE,revision INTEGER NOT NULL,title TEXT NOT NULL,html TEXT NOT NULL,bootstrap TEXT NOT NULL) STRICT;
         CREATE INDEX mcp_apps_turn ON mcp_apps(turn);
         CREATE TABLE mcp_app_approvals(app TEXT PRIMARY KEY REFERENCES mcp_apps(id) ON DELETE CASCADE,id TEXT NOT NULL,digest TEXT NOT NULL,expires INTEGER NOT NULL) STRICT;",
    )?;
    db.execute_batch(FILES)?;
    db.execute_batch(
        "ALTER TABLE agents ADD COLUMN library_docs_access INTEGER NOT NULL DEFAULT 1 CHECK(library_docs_access IN(0,1))",
    )?;
    db.execute_batch(LIBRARY_DOCS)?;
    db.execute_batch(DECISIONS)?;
    // SSH routes and the Tailscale origin for machines (#94).
    db.execute_batch(
        "CREATE TABLE ssh_machine_routes ( id TEXT PRIMARY KEY, environment_id TEXT NOT NULL UNIQUE, data TEXT NOT NULL CHECK(json_valid(data)) ) STRICT;
         CREATE TABLE machine_tailscale ( singleton INTEGER PRIMARY KEY CHECK(singleton=1), origin TEXT NOT NULL, managed INTEGER NOT NULL ) STRICT;",
    )?;
    // Agent setup permission for paired machines (#144).
    db.execute_batch(
        "CREATE TABLE machine_agent_setup_policy( environment_id TEXT PRIMARY KEY REFERENCES paired_machines(environment_id) ON DELETE CASCADE, allowed INTEGER NOT NULL ) STRICT;",
    )?;
    // Prompt-cache token counts per provider call.
    db.execute_batch(
        "ALTER TABLE provider_calls ADD COLUMN cache_read_tokens INTEGER;
         ALTER TABLE provider_calls ADD COLUMN cache_write_tokens INTEGER;",
    )?;
    // Segment start and finish timestamps (#121).
    db.execute_batch(
        "ALTER TABLE provider_stream_segments ADD COLUMN started TEXT;
         ALTER TABLE provider_stream_segments ADD COLUMN finished TEXT;",
    )?;
    // Agent access a paired machine offers, as its last roster said.
    db.execute_batch(
        "CREATE TABLE computer_peer_access(token_id TEXT PRIMARY KEY,allowed INTEGER NOT NULL) STRICT;",
    )?;
    db.execute_batch(
        "CREATE TABLE computer_dev(agent TEXT PRIMARY KEY REFERENCES agents(id) ON DELETE CASCADE) STRICT;
         CREATE TABLE agent_host_shell(agent TEXT PRIMARY KEY REFERENCES agents(id) ON DELETE CASCADE,enabled INTEGER NOT NULL DEFAULT 0 CHECK(enabled IN(0,1))) STRICT;",
    )?;
    // What each saved harness session has already received (#25).
    db.execute_batch(
        "CREATE TABLE harness_session_context(session TEXT NOT NULL,key TEXT NOT NULL,PRIMARY KEY(session,key)) STRICT;",
    )?;
    // Per-agent isolation mode (#99).
    db.execute_batch(
        "CREATE TABLE agent_isolation(agent TEXT PRIMARY KEY REFERENCES agents(id) ON DELETE CASCADE,mode TEXT NOT NULL DEFAULT 'personal' CHECK(mode IN('personal','sandboxed'))) STRICT;",
    )?;
    // Dedicated background model routing (#101).
    db.execute_batch(
        "CREATE TABLE background_model_settings(id INTEGER PRIMARY KEY CHECK(id=1),enabled INTEGER NOT NULL DEFAULT 0 CHECK(enabled IN(0,1)),provider_instance TEXT NOT NULL DEFAULT '',model TEXT NOT NULL DEFAULT '',revision INTEGER NOT NULL DEFAULT 1 CHECK(revision>0)) STRICT;",
    )?;
    // Per-agent subagent swarm configuration and board runs (#127).
    db.execute_batch(
        "CREATE TABLE agent_swarm_configs( agent TEXT PRIMARY KEY REFERENCES agents(id) ON DELETE CASCADE, enabled INTEGER NOT NULL DEFAULT 0 CHECK(enabled IN(0,1)), provider_instance TEXT NOT NULL DEFAULT '', model TEXT NOT NULL DEFAULT '', model_options TEXT NOT NULL DEFAULT '{}' CHECK(json_valid(model_options)), max_parallel INTEGER NOT NULL DEFAULT 6 CHECK(max_parallel BETWEEN 1 AND 20) ) STRICT;
         CREATE TABLE swarm_runs( id TEXT PRIMARY KEY, parent_turn TEXT NOT NULL, agent TEXT NOT NULL, thread TEXT, channel TEXT, title TEXT NOT NULL, goal TEXT NOT NULL, workspace_root TEXT NOT NULL DEFAULT '', max_parallel INTEGER NOT NULL DEFAULT 6, state TEXT NOT NULL DEFAULT 'running', created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL ) STRICT;
         CREATE INDEX swarm_runs_parent_turn ON swarm_runs(parent_turn);
         CREATE INDEX swarm_runs_agent ON swarm_runs(agent);
         CREATE INDEX swarm_runs_thread ON swarm_runs(thread);
         CREATE INDEX swarm_runs_channel ON swarm_runs(channel);
         CREATE TABLE swarm_workers( id TEXT PRIMARY KEY, swarm_id TEXT NOT NULL REFERENCES swarm_runs(id) ON DELETE CASCADE, name TEXT NOT NULL, role TEXT NOT NULL DEFAULT '', brief TEXT NOT NULL, provider_instance TEXT NOT NULL, runtime TEXT NOT NULL DEFAULT '', model TEXT NOT NULL, effort TEXT NOT NULL DEFAULT '', model_options TEXT NOT NULL DEFAULT '{}', isolation TEXT NOT NULL DEFAULT 'shared', worktree_path TEXT NOT NULL DEFAULT '', branch_name TEXT NOT NULL DEFAULT '', read_only INTEGER NOT NULL DEFAULT 0, spawned_by TEXT NOT NULL DEFAULT 'coordinator', depth INTEGER NOT NULL DEFAULT 1, worker_thread TEXT NOT NULL DEFAULT '', wake_count INTEGER NOT NULL DEFAULT 0, state TEXT NOT NULL DEFAULT 'working', worker_turn TEXT, last_read_seq INTEGER NOT NULL DEFAULT 0, last_post_seq INTEGER NOT NULL DEFAULT 0, files_json TEXT NOT NULL DEFAULT '[]', error TEXT NOT NULL DEFAULT '', reported INTEGER NOT NULL DEFAULT 1, created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL, UNIQUE(swarm_id, name) ) STRICT;
         CREATE INDEX swarm_workers_swarm ON swarm_workers(swarm_id);
         CREATE INDEX swarm_workers_turn ON swarm_workers(worker_turn);
         CREATE INDEX swarm_workers_unreported ON swarm_workers(swarm_id) WHERE reported=0;
         CREATE INDEX swarm_workers_working ON swarm_workers(worker_turn) WHERE state='working';
         CREATE TABLE swarm_events( swarm_id TEXT NOT NULL REFERENCES swarm_runs(id) ON DELETE CASCADE, seq INTEGER NOT NULL, sender TEXT NOT NULL, kind TEXT NOT NULL DEFAULT 'post', text TEXT NOT NULL, mentions_json TEXT NOT NULL DEFAULT '[]', broadcast INTEGER NOT NULL DEFAULT 0, files_json TEXT NOT NULL DEFAULT '[]', created_at INTEGER NOT NULL, PRIMARY KEY(swarm_id, seq) ) STRICT;",
    )?;
    // Per-agent backup provider/model configuration and turn receipts (#4).
    db.execute_batch(
        "CREATE TABLE agent_fallback( agent TEXT PRIMARY KEY REFERENCES agents(id) ON DELETE CASCADE, provider_instance TEXT NOT NULL DEFAULT '', model TEXT NOT NULL DEFAULT '', model_options TEXT NOT NULL DEFAULT '{}' ) STRICT;
         CREATE TABLE agent_fallback_turns( turn TEXT PRIMARY KEY REFERENCES turns(id) ON DELETE CASCADE, provider_instance TEXT NOT NULL DEFAULT '', model TEXT NOT NULL DEFAULT '' ) STRICT;",
    )?;
    // Unified project capability scopes (#146).
    db.execute_batch(
        "CREATE TABLE project_capability_scopes(project TEXT PRIMARY KEY REFERENCES local_projects(id) ON DELETE CASCADE,mcp_scope TEXT NOT NULL DEFAULT 'project' CHECK(mcp_scope IN ('global','project','both')),skills_scope TEXT NOT NULL DEFAULT 'global' CHECK(skills_scope IN ('global','project','both')),revision INTEGER NOT NULL DEFAULT 1) STRICT;",
    )?;
    // What a turn says about side steps it skipped, and the files a
    // checkpoint left out (#215).
    db.execute_batch(
        "CREATE TABLE turn_notices(turn TEXT NOT NULL REFERENCES turns(id) ON DELETE CASCADE,kind TEXT NOT NULL,text TEXT NOT NULL,PRIMARY KEY(turn,kind)) STRICT;
         ALTER TABLE workspace_checkpoints ADD COLUMN left_out TEXT;
         ALTER TABLE harness_steps ADD COLUMN kind TEXT;",
    )?;
    if mode == Mode::Local {
        // Vulp visible handoff threads (#149, #151), persisted Apply outcomes (#273), remote review tracking (#277), and continue-after-apply follow-ups (#278).
        db.execute_batch(
            "ALTER TABLE guide_changes ADD COLUMN outcome TEXT;
             ALTER TABLE guide_changes ADD COLUMN reviewed_at INTEGER;
             ALTER TABLE guide_changes ADD COLUMN reviewed_by_machine TEXT;
             ALTER TABLE guide_changes ADD COLUMN reviewed_by_machine_name TEXT;
             ALTER TABLE guide_changes ADD COLUMN continue_after_apply INTEGER NOT NULL DEFAULT 0;
             ALTER TABLE guide_changes ADD COLUMN followup_reported INTEGER NOT NULL DEFAULT 0;
             ALTER TABLE guide_changes ADD COLUMN followup_turn TEXT;
             ALTER TABLE guide_changes ADD COLUMN followup_data TEXT;
             CREATE TABLE guide_turn_sources( turn TEXT PRIMARY KEY REFERENCES turns(id) ON DELETE CASCADE, machine TEXT NOT NULL, machine_name TEXT NOT NULL, token_id TEXT NOT NULL ) STRICT;
             CREATE TABLE vulp_handoffs( id TEXT PRIMARY KEY, turn TEXT NOT NULL REFERENCES turns(id) ON DELETE CASCADE, request TEXT NOT NULL, kind TEXT NOT NULL CHECK(kind IN ('project_section','project_thread','agent_thread')), project TEXT, project_name TEXT NOT NULL DEFAULT '', section TEXT, section_name TEXT NOT NULL DEFAULT '', thread TEXT, agent TEXT NOT NULL, agent_name TEXT NOT NULL DEFAULT '', target_turn TEXT NOT NULL, summary TEXT NOT NULL, url TEXT NOT NULL, created INTEGER NOT NULL, reported INTEGER NOT NULL DEFAULT 0, wake_on_complete INTEGER NOT NULL DEFAULT 0, seen TEXT NOT NULL DEFAULT '', UNIQUE(turn, request) ) STRICT;
             CREATE TABLE vulp_followups( handoff TEXT PRIMARY KEY REFERENCES vulp_handoffs(id) ON DELETE CASCADE, members TEXT NOT NULL, wake TEXT UNIQUE REFERENCES turns(id) ON DELETE CASCADE ) STRICT;",
        )?;
        // Agent self-learning, run scoring, feedback, and skill proposals (#1).
        db.execute_batch(
            "CREATE TABLE turn_feedback( turn TEXT PRIMARY KEY REFERENCES turns(id) ON DELETE CASCADE, rating INTEGER NOT NULL CHECK(rating IN (-1, 1)), note TEXT NOT NULL DEFAULT '', updated INTEGER NOT NULL ) STRICT;
             CREATE TABLE learning_weights( id INTEGER PRIMARY KEY CHECK(id=1), outcome INTEGER NOT NULL DEFAULT 40 CHECK(outcome BETWEEN 0 AND 100), interventions INTEGER NOT NULL DEFAULT 25 CHECK(interventions BETWEEN 0 AND 100), efficiency INTEGER NOT NULL DEFAULT 20 CHECK(efficiency BETWEEN 0 AND 100), quality INTEGER NOT NULL DEFAULT 15 CHECK(quality BETWEEN 0 AND 100), revision INTEGER NOT NULL DEFAULT 1, CHECK(outcome + interventions + efficiency + quality = 100) ) STRICT;
             CREATE TABLE run_scores( turn TEXT PRIMARY KEY REFERENCES turns(id) ON DELETE CASCADE, agent TEXT NOT NULL REFERENCES agents(id) ON DELETE CASCADE, total INTEGER NOT NULL CHECK(total BETWEEN 0 AND 100), outcome INTEGER NOT NULL CHECK(outcome BETWEEN 0 AND 100), interventions INTEGER NOT NULL CHECK(interventions BETWEEN 0 AND 100), efficiency INTEGER NOT NULL CHECK(efficiency BETWEEN 0 AND 100), quality INTEGER NOT NULL CHECK(quality BETWEEN 0 AND 100), breakdown_json TEXT NOT NULL, created INTEGER NOT NULL ) STRICT;
             CREATE INDEX run_scores_agent_created ON run_scores(agent, created DESC);
             CREATE TABLE skill_proposals( id TEXT PRIMARY KEY, agent TEXT NOT NULL REFERENCES agents(id) ON DELETE CASCADE, kind TEXT NOT NULL CHECK(kind IN ('new_skill','update_skill','instruction_diff')), skill_id TEXT, title TEXT NOT NULL, description TEXT NOT NULL, proposed_content TEXT NOT NULL, diff_preview TEXT NOT NULL, evidence_turns TEXT NOT NULL DEFAULT '[]', pattern_count INTEGER NOT NULL DEFAULT 1, source TEXT NOT NULL DEFAULT 'learning_loop' CHECK(source IN ('learning_loop','agent_tool')), status TEXT NOT NULL DEFAULT 'pending' CHECK(status IN ('pending','approved','rejected','reverted')), baseline_score INTEGER, applied_skill_id TEXT, applied_revision INTEGER, previous_instructions TEXT, created INTEGER NOT NULL, resolved_at INTEGER ) STRICT;
             CREATE INDEX skill_proposals_agent_status ON skill_proposals(agent, status, created DESC);
             CREATE TABLE skill_proposal_installations( proposal TEXT PRIMARY KEY REFERENCES skill_proposals(id) ON DELETE CASCADE, library_revision INTEGER NOT NULL, install_revision INTEGER NOT NULL, prior_version INTEGER, prior_enabled INTEGER, applied_install_revision INTEGER ) STRICT;
             CREATE TABLE learning_runs( agent TEXT PRIMARY KEY REFERENCES agents(id) ON DELETE CASCADE, last_run_at INTEGER NOT NULL, scored_count INTEGER NOT NULL DEFAULT 0, proposals_created INTEGER NOT NULL DEFAULT 0 ) STRICT;",
        )?;
        // What open work and conversation pages read turns by (#227).
        db.execute_batch(include_str!(
            "../../../minarbot-server/src/data/turn-indexes.sql"
        ))?;
        // A start replaces an earlier attention view with the one that
        // starts from the open requests (#227).
        db.execute_batch("DROP VIEW conversation_attention")?;
        db.execute_batch(include_str!(
            "../../../minarbot-server/src/data/attention-view.sql"
        ))?;
    }
    // Pairing redemptions count per caller (#245).
    db.execute_batch(
        "DROP TABLE pairing_rate_limit;
         CREATE TABLE pairing_redeem_attempts(caller TEXT NOT NULL,bucket INTEGER NOT NULL,attempts INTEGER NOT NULL,PRIMARY KEY(caller,bucket)) STRICT;",
    )?;
    add_memory_schema(&db, mode, true)?;
    if mode == Mode::Local {
        db.execute_batch(include_str!(
            "../../../minarbot-server/src/data/development/schema.sql"
        ))?;
        db.execute_batch(
            "ALTER TABLE project_development ADD COLUMN roles INTEGER NOT NULL DEFAULT 0;",
        )?;
        // Last, as a start makes them: triggers on the tables above.
        db.execute_batch(turn_changes::TURN_CHANGE_TABLES)?;
        // Every table a trigger is on exists once a server has started: a
        // table made later would go without its triggers until the next start.
        for (_, sql) in turn_changes::turn_change_objects() {
            db.execute_batch(&sql)?;
        }
    }
    Ok((frozen, fixture_snapshot(&db)?))
}

/// `snapshot` without the objects of `tables` (tables and their autoindexes).
fn without(snapshot: &Value, tables: &[&str]) -> Value {
    let mut snapshot = snapshot.clone();
    if let Some(objects) = snapshot["objects"].as_array_mut() {
        objects.retain(|object| !tables.iter().any(|table| object["tbl_name"] == *table));
    }
    snapshot
}

/// Legacy provider storage #87 removed: upgrades drop these tables (and the
/// `agents` columns `runtime`, `provider_account`, `backup_model`).
const DROPPED_BY_UPGRADE: &[&str] = &["provider_accounts", "engine_logins", "harness_models"];
/// Also never created by a fresh #87 server; upgrades keep their rows so old
/// turns still show their fallback model and account-change questions.
const NOT_CREATED: &[&str] = &[
    "provider_accounts",
    "engine_logins",
    "model_fallbacks",
    "provider_account_changes",
    // The built-in web search went; upgrades keep the table unused.
    "web_search_settings",
    "harness_models",
];

const RETIRED_CHAT_TABLES: &[&str] = &[
    "discord_bot",
    "discord_choices",
    "discord_events",
    "discord_jobs",
    "discord_outbox",
    "discord_routes",
    "whatsapp_chats",
    "whatsapp_inbox",
    "whatsapp_link",
    "whatsapp_outbox",
    "whatsapp_prompts",
    "whatsapp_session",
];

fn diff(actual: &Value, expected: &Value) -> String {
    let names = |value: &Value| -> Vec<String> {
        value["objects"]
            .as_array()
            .map(|rows| rows.iter().map(Value::to_string).collect())
            .unwrap_or_default()
    };
    let (left, right) = (names(actual), names(expected));
    let extra: Vec<&String> = left.iter().filter(|row| !right.contains(row)).collect();
    let missing: Vec<&String> = right.iter().filter(|row| !left.contains(row)).collect();
    format!(
        "unexpected {extra:?}; missing {missing:?}; application ids {} vs {}",
        actual["applicationId"], expected["applicationId"]
    )
}

async fn fresh_startup_extends_the_schema_and_reopens_its_data_unchanged(mode: Mode) -> Result<()> {
    let (frozen, full) = expected(mode)?;
    let current = without(&without(&full, NOT_CREATED), RETIRED_CHAT_TABLES);
    let upgraded_current = without(&without(&full, DROPPED_BY_UPGRADE), RETIRED_CHAT_TABLES);
    let fresh = TestRoot::new()?;
    start_and_close(&fresh, mode).await?;
    {
        let db = Inspector::open(fresh.database())?;
        let actual = inspector_snapshot(&db)?;
        ensure!(
            actual == current,
            "fresh schema: {}",
            diff(&actual, &current)
        );
        if mode == Mode::Canonical {
            ensure!(
                db.scalar::<i64>("SELECT max(version) FROM schema_migrations", [])? == 7,
                "migration version"
            );
            ensure!(
                db.scalar::<String>("SELECT serving_state FROM authority_state", [])? == "active",
                "serving state"
            );
        }
    }

    // Seed the frozen 85373b3 schema fixture directly.
    let (old, _canonical) = match mode {
        Mode::Canonical => {
            let canonical = Canonical::new()?;
            (canonical.root.clone(), Some(canonical))
        }
        Mode::Local => {
            let root = TestRoot::new()?;
            root.dir("data")?;
            Fixture::open(root.database())?.execute_batch(LOCAL)?;
            (root, None)
        }
    };
    let existing = Fixture::open(old.database())?;
    let seeded = fixture_snapshot(&existing)?;
    ensure!(
        seeded == frozen,
        "frozen fixture: {}",
        diff(&seeded, &frozen)
    );
    existing.execute_batch(
        "INSERT INTO agents(id,name,model,instructions) VALUES('fixture-agent','Saved agent','fixture','Keep data');
         INSERT INTO agent_creations VALUES('fixture-agent','{}');
         INSERT INTO turns(id,agent,text,reply,status,created) VALUES('fixture-turn','fixture-agent','Question','Saved answer','done','2026-11-22');
         INSERT INTO agent_computers VALUES('fixture-agent',1,2);
         INSERT INTO computer_always_on VALUES('fixture-agent');",
    )?;
    let saved = existing.row(RETAINED, [])?;
    ensure!(saved["reply"] == "Saved answer", "seeded row: {saved}");
    let before: i64 = existing.scalar("PRAGMA schema_version", [])?;
    start_and_close(&old, mode).await?;
    let upgraded = fixture_snapshot(&existing)?;
    ensure!(
        upgraded == upgraded_current,
        "upgraded schema: {}",
        diff(&upgraded, &upgraded_current)
    );
    let after: i64 = existing.scalar("PRAGMA schema_version", [])?;
    ensure!(after != before, "upgrade did not change the schema version");
    start_and_close(&old, mode).await?;
    let reopened = fixture_snapshot(&existing)?;
    ensure!(
        reopened == upgraded_current,
        "reopened schema: {}",
        diff(&reopened, &upgraded_current)
    );
    ensure!(
        existing.scalar::<i64>("PRAGMA schema_version", [])? == after,
        "second start changed the schema"
    );
    let mut retained = existing.row(RETAINED, [])?;
    if let Some(fields) = retained.as_object_mut() {
        fields.remove("provider_instance");
        fields.remove("model_options");
    }
    let mut expected_row = saved.clone();
    if let Some(fields) = expected_row.as_object_mut() {
        for column in ["runtime", "provider_account", "backup_model"] {
            fields.remove(column);
        }
        fields.insert("library_docs_access".into(), json!(1));
        if mode == Mode::Local {
            fields.insert("learn_from_conversations".into(), json!(1));
            fields.insert("memory_model".into(), json!(""));
            // The former default of 2 parallel chats became no limit.
            fields.insert("thread_limit".into(), json!(0));
        }
    }
    ensure!(
        retained == expected_row,
        "retained row: {retained} expected {expected_row}"
    );
    if mode == Mode::Canonical {
        ensure!(
            existing.scalar::<i64>("SELECT max(version) FROM schema_migrations", [])? == 7,
            "upgraded migration version"
        );
    }
    Ok(())
}

#[tokio::test]
async fn fresh_canonical_startup_extends_the_85373b3_schema_and_reopens_its_data_unchanged(
) -> Result<()> {
    fresh_startup_extends_the_schema_and_reopens_its_data_unchanged(Mode::Canonical).await
}

#[tokio::test]
async fn fresh_local_startup_extends_the_85373b3_schema_and_reopens_its_data_unchanged(
) -> Result<()> {
    fresh_startup_extends_the_schema_and_reopens_its_data_unchanged(Mode::Local).await
}

#[tokio::test]
async fn local_0_16_4_memory_import_does_not_backfill_learning_jobs() -> Result<()> {
    // Seed the 0.16.4 schema from the frozen fixture.
    let root = TestRoot::new()?;
    root.dir("data")?;
    let original = Fixture::open(root.database())?;
    original.execute_batch(LOCAL)?;
    original.execute_batch(
        "INSERT INTO agents(id,name,model,instructions) VALUES('learning-agent','Learning agent','agent-model','');
         INSERT INTO turns(id,agent,text,reply,status,created) VALUES('historical-turn','learning-agent','Old question','Old answer','done','2026-11-22');",
    )?;
    add_memory_schema(&original, Mode::Local, false)?;
    original.execute_batch(
        "INSERT INTO memory_imports VALUES(1); INSERT INTO memory_import SELECT * FROM memory_history_rows;",
    )?;
    ensure!(
        original.scalar::<i64>("SELECT count(*) FROM memory_units", [])? == 2,
        "imported units"
    );
    drop(original);
    start_and_close(&root, Mode::Local).await?;
    let reopened = Fixture::open(root.database())?;
    ensure!(
        reopened.scalar::<i64>("SELECT count(*) FROM memory_learning_turns", [])? == 0,
        "history backfilled learning turns"
    );
    ensure!(
        reopened.scalar::<i64>("SELECT count(*) FROM memory_extraction", [])? == 0,
        "history backfilled extraction"
    );
    reopened.execute_batch(
        "UPDATE turns SET reply='Edited answer' WHERE id='historical-turn';
         INSERT INTO turns(id,agent,text,status,created) VALUES('new-turn','learning-agent','New question','queued','2026-11-22');
         UPDATE turns SET status='done',reply='New answer' WHERE id='new-turn';",
    )?;
    ensure!(
        reopened.scalar::<i64>("SELECT count(*) FROM memory_learning_turns", [])? == 1,
        "new turn not queued for learning"
    );
    let queued: Vec<Value> = reopened
        .rows(
            "SELECT source_id,origin FROM memory_extraction JOIN memory_units ON raw=id ORDER BY origin",
            [],
        )?
        .into_iter()
        .map(|row| json!([row["source_id"], row["origin"]]))
        .collect();
    ensure!(
        queued == [json!(["new-turn", "prompt"]), json!(["new-turn", "reply"])],
        "queued extraction: {queued:?}"
    );
    ensure!(
        reopened.scalar::<i64>(
            "SELECT count(*) FROM memory_units JOIN memory_fts ON memory_fts.rowid=id \
             WHERE source_id='historical-turn' AND memory_fts MATCH 'question'",
            [],
        )? == 1,
        "historical text not searchable"
    );
    reopened.execute_batch(
        "INSERT INTO agents(id,name,model,instructions,learn_from_conversations) VALUES('paused-agent','Paused agent','agent-model','',0);
         INSERT INTO turns(id,agent,text,reply,status,created) VALUES('paused-turn','paused-agent','No learn','No learn','queued','2026-11-22');
         UPDATE turns SET status='done' WHERE id='paused-turn';",
    )?;
    ensure!(
        reopened.scalar::<i64>(
            "SELECT count(*) FROM memory_learning_turns WHERE agent='paused-agent'",
            [],
        )? == 0,
        "paused agent queued for learning"
    );
    ensure!(
        reopened.scalar::<i64>(
            "SELECT count(*) FROM memory_units WHERE source_id='paused-turn'",
            []
        )? == 2,
        "paused agent turn not stored as memory units"
    );
    Ok(())
}
