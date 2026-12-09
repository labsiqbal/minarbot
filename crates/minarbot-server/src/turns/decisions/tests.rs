use super::*;
use crate::{db, harness::process::ProbeHome};
use axum::{extract::Request, response::IntoResponse};
use std::sync::{Arc, Mutex};

const AGENT: &str = "00112233-4455-4677-8899-aabbccddeeff";
const KEY: &str = "sk-or-fixture-decision-key";

/// A request the fake provider received: path, authorization and body.
type Seen = (String, Option<String>, Value);

/// The fake provider's next reply and every request it received.
#[derive(Clone, Default)]
struct Fake {
    reply: Arc<Mutex<(u16, Value)>>,
    seen: Arc<Mutex<Vec<Seen>>>,
}

impl Fake {
    async fn start(&self) -> db::Result<String> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        let fake = self.clone();
        let router = axum::Router::new().fallback(move |request: Request| {
            let fake = fake.clone();
            async move {
                let (parts, body) = request.into_parts();
                let body = axum::body::to_bytes(body, 1 << 20)
                    .await
                    .unwrap_or_default();
                let auth = crate::text_header(&parts.headers, "authorization").map(str::to_owned);
                if let Ok(mut seen) = fake.seen.lock() {
                    let body = serde_json::from_slice(&body).unwrap_or(Value::Null);
                    seen.push((parts.uri.path().to_owned(), auth, body));
                }
                let (status, reply) = fake.reply.lock().map(|r| r.clone()).unwrap_or_default();
                let status = axum::http::StatusCode::from_u16(status).unwrap_or_default();
                (status, axum::Json(reply)).into_response()
            }
        });
        tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        Ok(format!("http://{address}"))
    }

    fn answer(&self, answers: Value) {
        if let Ok(mut reply) = self.reply.lock() {
            *reply = (
                200,
                json!({"answers": answers, "usage": {"input_tokens": 40, "output_tokens": 0}}),
            );
        }
    }

    fn seen(&self) -> Vec<Seen> {
        self.seen
            .lock()
            .map(|seen| seen.clone())
            .unwrap_or_default()
    }
}

fn app(home: &ProbeHome, origin: &str) -> db::Result<AppState> {
    let config: crate::Config = serde_json::from_value(json!({
        "database": home.0.join("state.sqlite"), "fixedClock": 2000000, "testKeyring": {},
        "decisionOrigin": origin,
    }))?;
    let database = db::open(&config.database, false, config.now())?;
    crate::initialize_local(&database)?;
    database.connection.execute_batch(&format!(
        "INSERT INTO agents(id,name,model,instructions) VALUES('{AGENT}','Test','','');
         INSERT INTO threads(id,agent,name) VALUES('thread','{AGENT}','Test');
         INSERT INTO turns(id,agent,thread,text,status,created) VALUES('turn','{AGENT}','thread','Test','done','');"
    ))?;
    Ok(AppState {
        computer: Arc::new(crate::computer::Manager::new(&config)?),
        database: Arc::new(crate::db::Shared::new(database)),
        config: Arc::new(config),
        origin: "http://127.0.0.1:4931".into(),
        auth: None,
        events: crate::events::Hub::new(),
        turns: super::super::Runtime::default(),
        trial_pending: Arc::default(),
    })
}

async fn save(state: &AppState, body: Value) -> Result<Value> {
    route(state, "/api/settings/decisions", &Method::POST, &body).await
}

async fn status(state: &AppState) -> Result<Value> {
    route(state, "/api/settings/decisions", &Method::GET, &Value::Null).await
}

fn checked<T>(value: Result<T>) -> db::Result<T> {
    value.map_err(|failure| failure.message.into())
}

fn calls(state: &AppState) -> db::Result<Vec<Value>> {
    let guard = state.database.lock().map_err(|_| "poisoned")?;
    checked(all(
        &guard.connection,
        "SELECT phase,purpose,family,status,model,input_tokens FROM provider_calls ORDER BY seq",
        [],
    ))
}

fn settings(enabled: bool, revision: i64, key: Option<Value>) -> Value {
    let mut body = json!({"id": "00000000-0000-4000-8000-000000000001", "revision": revision,
        "enabled": enabled, "memory": true, "routing": true, "ui": true, "provider": "auto", "model": ""});
    if let Some(key) = key {
        body["key"] = key;
    }
    body
}

#[tokio::test]
async fn settings_keep_the_key_in_vault_and_never_return_it() -> db::Result<()> {
    let home = ProbeHome::new()?;
    let state = app(&home, "http://127.0.0.1:9")?;
    let empty = checked(status(&state).await)?;
    assert_eq!(empty["enabled"], false);
    assert_eq!(empty["active"], Value::Null);
    let key = json!({"provider": "openrouter", "value": KEY});
    let saved = checked(save(&state, settings(true, 0, Some(key))).await)?;
    assert_eq!(
        saved["keys"],
        json!({"typesafe": false, "openrouter": true})
    );
    assert_eq!(saved["active"], "openrouter");
    assert_eq!(saved["revision"], 1);
    assert!(!saved.to_string().contains(KEY));
    // A stale revision is refused; an invalid model is rejected.
    let stale = save(&state, settings(false, 0, None)).await;
    assert_eq!(stale.err().map(|f| f.status), Some(409));
    let mut invalid = settings(false, 1, None);
    invalid["model"] = json!("jev latest");
    assert_eq!(
        save(&state, invalid).await.err().map(|f| f.status),
        Some(400)
    );
    Ok(())
}

#[tokio::test]
async fn memory_learning_is_skipped_only_when_the_model_is_sure() -> db::Result<()> {
    let home = ProbeHome::new()?;
    let fake = Fake::default();
    let state = app(&home, &fake.start().await?)?;
    let source = json!({"id": "turn", "agent": AGENT});
    // Off: learning runs and nothing is asked.
    assert!(worth_learning(&state, &source, "user", "hi").await);
    assert!(fake.seen().is_empty());
    let key = json!({"provider": "openrouter", "value": KEY});
    checked(save(&state, settings(true, 0, Some(key))).await)?;
    fake.answer(json!({"remember": {"type": "noul", "noul": 0.05}}));
    assert!(!worth_learning(&state, &source, "user", "thanks!").await);
    fake.answer(json!({"remember": {"type": "noul", "noul": 0.8}}));
    assert!(worth_learning(&state, &source, "user", "I moved to Bandung.").await);
    fake.answer(json!({"remember": {"type": "refusal"}}));
    assert!(worth_learning(&state, &source, "user", "refused").await);
    if let Ok(mut reply) = fake.reply.lock() {
        *reply = (500, json!({}));
    }
    assert!(worth_learning(&state, &source, "user", "down").await);
    let seen = fake.seen();
    let (path, auth, body) = &seen[0];
    assert_eq!(path, "/api/alpha/decisions");
    assert_eq!(auth.as_deref(), Some(format!("Bearer {KEY}").as_str()));
    assert_eq!(body["model"], "~typesafe/jev-latest");
    assert_eq!(body["state"]["message"], "thanks!");
    assert_eq!(body["questions"]["remember"]["type"], "noul");
    let calls = calls(&state)?;
    assert_eq!(calls.len(), 4);
    assert_eq!(calls[0]["phase"], "decision_memory");
    assert_eq!(calls[0]["family"], "openrouter");
    assert_eq!(calls[0]["input_tokens"], 40);
    assert_eq!(calls[3]["status"], "failed");
    Ok(())
}

#[tokio::test]
async fn rooms_go_to_the_picked_member_only_when_the_model_is_sure() -> db::Result<()> {
    let home = ProbeHome::new()?;
    let fake = Fake::default();
    let state = app(&home, &fake.start().await?)?;
    let key = json!({"provider": "openrouter", "value": KEY});
    checked(save(&state, settings(true, 0, Some(key))).await)?;
    let turn = json!({"id": "turn", "agent": AGENT});
    let channel = json!({"name": "Launch", "instructions": "Ship the site."});
    let roster = [
        json!({"id": "writer-id", "name": "Writer", "role": "Copy", "description": "Writes pages"}),
        json!({"id": "coder-id", "name": "Coder", "role": "Code", "description": "Builds the site"}),
    ];
    let pick = |probability: f64| {
        json!({"member": {"type": "choice", "choice": "member_2",
            "probabilities": {"member_1": 1.0 - probability, "member_2": probability}}})
    };
    fake.answer(pick(0.9));
    let chosen = pick_member(&state, &turn, &channel, &roster, "Fix the build", &[]).await;
    assert_eq!(chosen.as_deref(), Some("coder-id"));
    fake.answer(pick(0.55));
    assert_eq!(
        pick_member(&state, &turn, &channel, &roster, "Hmm", &[]).await,
        None
    );
    // One member needs no decision.
    assert_eq!(
        pick_member(&state, &turn, &channel, &roster[..1], "Hi", &[]).await,
        None
    );
    let seen = fake.seen();
    assert_eq!(seen.len(), 2);
    let criteria = &seen[0].2["questions"]["member"]["criteria"];
    assert!(criteria["member_2"]
        .as_str()
        .is_some_and(|text| text.starts_with("Coder. Role: Code")));
    assert_eq!(calls(&state)?[0]["phase"], "decision_routing");
    Ok(())
}

#[tokio::test]
async fn a_preferred_provider_is_used_when_its_key_is_saved() -> db::Result<()> {
    let home = ProbeHome::new()?;
    let state = app(&home, "http://127.0.0.1:9")?;
    let openrouter = json!({"provider": "openrouter", "value": KEY});
    checked(save(&state, settings(true, 0, Some(openrouter))).await)?;
    let mut typesafe = settings(
        true,
        1,
        Some(json!({"provider": "typesafe", "value": "ts-fixture-key-123"})),
    );
    typesafe["provider"] = json!("openrouter");
    let both = checked(save(&state, typesafe).await)?;
    assert_eq!(both["keys"], json!({"typesafe": true, "openrouter": true}));
    assert_eq!(both["active"], "openrouter");
    let mut auto = settings(true, 2, None);
    auto["provider"] = json!("auto");
    assert_eq!(checked(save(&state, auto).await)?["active"], "typesafe");
    Ok(())
}

#[tokio::test]
async fn the_reply_format_is_chosen_once_per_turn_and_only_when_sure() -> db::Result<()> {
    let home = ProbeHome::new()?;
    let fake = Fake::default();
    let state = app(&home, &fake.start().await?)?;
    let hint = |turn: &str| -> db::Result<String> {
        let guard = state.database.lock().map_err(|_| "poisoned")?;
        checked(reply_hint(&guard.connection, turn))
    };
    {
        let guard = state.database.lock().map_err(|_| "poisoned")?;
        guard.connection.execute_batch(&format!(
            "INSERT INTO turns(id,agent,thread,text,status,created) VALUES
               ('unsure','{AGENT}','thread','Hmm','done',''),('off','{AGENT}','thread','Plan','done','');"
        ))?;
    }
    // Off: nothing is asked and the message is unchanged.
    choose_reply(&state, "turn").await;
    assert!(fake.seen().is_empty());
    assert_eq!(hint("turn")?, "");
    let key = json!({"provider": "openrouter", "value": KEY});
    checked(save(&state, settings(true, 0, Some(key))).await)?;
    let pick = |choice: &str, probability: f64| {
        json!({"format": {"type": "choice", "choice": choice,
            "probabilities": {choice: probability}}})
    };
    fake.answer(pick("visual", 0.8));
    choose_reply(&state, "turn").await;
    assert!(hint("turn")?.contains("reads best as a visual"));
    // Asked once per turn, even when the turn runs again.
    fake.answer(pick("text", 0.9));
    choose_reply(&state, "turn").await;
    assert!(hint("turn")?.contains("reads best as a visual"));
    fake.answer(pick("interactive", 0.5));
    choose_reply(&state, "unsure").await;
    assert_eq!(hint("unsure")?, "");
    let seen = fake.seen();
    assert_eq!(seen.len(), 2);
    let question = &seen[0].2["questions"]["format"];
    assert_eq!(question["type"], "choice");
    let criteria = question["criteria"].as_object().map(|c| c.len());
    assert_eq!(criteria, Some(3));
    assert_eq!(seen[0].2["state"]["message"], "Test");
    assert_eq!(calls(&state)?[0]["phase"], "decision_ui");
    // The owner can turn this use off on its own.
    let mut off = settings(true, 1, None);
    off["ui"] = json!(false);
    assert_eq!(checked(save(&state, off).await)?["ui"], false);
    choose_reply(&state, "off").await;
    assert_eq!(fake.seen().len(), 2);
    Ok(())
}

#[tokio::test]
async fn hidden_swarm_worker_turns_skip_reply_format_decisions() -> db::Result<()> {
    let home = ProbeHome::new()?;
    let fake = Fake::default();
    let state = app(&home, &fake.start().await?)?;
    let hint = |turn: &str| -> db::Result<String> {
        let guard = state.database.lock().map_err(|_| "poisoned")?;
        checked(reply_hint(&guard.connection, turn))
    };
    {
        let guard = state.database.lock().map_err(|_| "poisoned")?;
        crate::swarm::initialize(&guard.connection)?;
        guard.connection.execute_batch(&format!(
            "INSERT INTO threads(id,agent,name,archived) VALUES
               ('alpha-thread','{AGENT}','Swarm · alpha',1),
               ('beta-thread','{AGENT}','Swarm · beta',1);
             INSERT INTO turns(id,agent,thread,text,status,created) VALUES
               ('worker-turn','{AGENT}','alpha-thread','Audit module','running',''),
               ('wake-turn','{AGENT}','beta-thread','Board wake','running','');
             INSERT INTO swarm_runs(id,parent_turn,agent,thread,title,goal,created_at,updated_at)
               VALUES('swarm-1','turn','{AGENT}','thread','Swarm','Ship',1,1);
             INSERT INTO swarm_workers(id,swarm_id,name,brief,provider_instance,model,worker_turn,worker_thread,created_at,updated_at)
               VALUES
                 ('w1','swarm-1','alpha','Audit A','p1','m1','worker-turn','',1,1),
                 ('w2','swarm-1','beta','Audit B','p1','m1',NULL,'beta-thread',1,1);"
        ))?;
    }
    let key = json!({"provider": "openrouter", "value": KEY});
    checked(save(&state, settings(true, 0, Some(key))).await)?;
    fake.answer(json!({"format": {"type": "choice", "choice": "visual",
        "probabilities": {"visual": 0.95}}}));
    choose_reply(&state, "worker-turn").await;
    choose_reply(&state, "wake-turn").await;
    assert!(fake.seen().is_empty());
    assert_eq!(hint("worker-turn")?, "");
    assert_eq!(hint("wake-turn")?, "");
    // Regular user turns still ask the decision model.
    choose_reply(&state, "turn").await;
    assert_eq!(fake.seen().len(), 1);
    assert!(hint("turn")?.contains("reads best as a visual"));
    Ok(())
}

#[test]
fn settings_saved_before_reply_formats_gain_the_ui_switch_turned_on() -> db::Result<()> {
    let db = Connection::open_in_memory()?;
    db.execute_batch(
        "CREATE TABLE turns(id TEXT PRIMARY KEY);
         CREATE TABLE decision_settings(id INTEGER PRIMARY KEY CHECK(id=1),
           enabled INTEGER NOT NULL CHECK(enabled IN(0,1)), memory INTEGER NOT NULL CHECK(memory IN(0,1)),
           routing INTEGER NOT NULL CHECK(routing IN(0,1)),
           provider TEXT NOT NULL CHECK(provider IN('auto','typesafe','openrouter')),
           model TEXT NOT NULL, revision INTEGER NOT NULL CHECK(revision>0)) STRICT;
         INSERT INTO decision_settings VALUES(1,1,1,0,'auto','',3);",
    )?;
    checked(initialize(&db))?;
    checked(initialize(&db))?;
    let row = checked(one(
        &db,
        "SELECT ui,routing,revision FROM decision_settings",
        [],
    ))?;
    assert_eq!(row, Some(json!({"ui": 1, "routing": 0, "revision": 3})));
    Ok(())
}

#[tokio::test]
async fn queued_project_room_routing_assigns_picked_member_and_defers_git_checkpoint(
) -> db::Result<()> {
    let home = ProbeHome::new()?;
    let fake = Fake::default();
    let state = app(&home, &fake.start().await?)?;
    let key = json!({"provider": "openrouter", "value": KEY});
    checked(save(&state, settings(true, 0, Some(key))).await)?;

    let repo = home.0.join("project-repo");
    std::fs::create_dir_all(&repo)?;
    std::fs::write(repo.join("README.md"), "# Launch\n")?;
    for args in [
        &["init"][..],
        &["config", "user.name", "Test"],
        &["config", "user.email", "test@minarbot.local"],
        &["add", "README.md"],
        &["commit", "-m", "Initial"],
    ] {
        let status = std::process::Command::new("git")
            .args(args)
            .current_dir(&repo)
            .status()?;
        assert!(status.success(), "git {args:?}");
    }
    let folder = repo.canonicalize()?.to_string_lossy().into_owned();
    let coder = "22222222-3333-4444-8555-666666666666";
    let turn_id = "11111111-2222-4333-8444-555555555555";
    {
        let guard = state.database.lock().map_err(|_| "poisoned")?;
        guard.connection.execute_batch(&format!(
            "INSERT INTO agents(id,name,role,model,instructions)
               VALUES('{coder}','Coder','Code','','Builds the site');
             INSERT INTO local_projects(id,name,description,channel,created,updated)
               VALUES('proj','Launch','','room',1,1);
             INSERT INTO channels(id,name,instructions,lead,project)
               VALUES('room','Launch','Ship the site.','{AGENT}','proj');
             INSERT INTO local_project_folders(project,directory)
               VALUES('proj','{folder}');
             INSERT INTO local_project_members(project,agent,write)
               VALUES('proj','{AGENT}',1),('proj','{coder}',1);
             INSERT INTO channel_members(channel,agent)
               VALUES('room','{AGENT}'),('room','{coder}');
             INSERT INTO turns(id,agent,channel,text,status,routing,created)
               VALUES('{turn_id}','{AGENT}','room','Fix the build','queued','pending','2026-12-09');"
        ))?;
    }

    fake.answer(json!({"member": {"type": "choice", "choice": "member_2",
        "probabilities": {"member_1": 0.08, "member_2": 0.92}}}));

    // Pass 1: pending room routing executes while status is still 'queued',
    // assigns the picked member, and must not capture a checkpoint ref yet.
    checked(super::super::execution::run(&state, turn_id).await)?;

    let (assigned, checkpoints_after_route, binding) = {
        let guard = state.database.lock().map_err(|_| "poisoned")?;
        let row = checked(one(
            &guard.connection,
            "SELECT agent,status,routing,error FROM turns WHERE id=?",
            [turn_id],
        ))?
        .ok_or("missing routed turn")?;
        let count: i64 = guard.connection.query_row(
            "SELECT count(*) FROM workspace_checkpoints WHERE turn=?",
            [turn_id],
            |r| r.get(0),
        )?;
        let full = checked(one(
            &guard.connection,
            "SELECT * FROM turns WHERE id=?",
            [turn_id],
        ))?
        .ok_or("missing turn")?;
        let binding = checked(super::super::tools::workspace(
            &state,
            &guard.connection,
            &full,
        ))?
        .ok_or("missing workspace binding")?;
        (row, count, binding)
    };
    assert_eq!(
        assigned,
        json!({"agent": coder, "status": "queued", "routing": "assigned", "error": null})
    );
    assert_eq!(checkpoints_after_route, 0);

    // Pass 2: once assigned to the chosen member, git::writes::capture succeeds cleanly.
    let captured = checked(crate::files::git::writes::capture(&state, &binding, turn_id).await)?;
    assert!(captured.is_some());
    Ok(())
}
