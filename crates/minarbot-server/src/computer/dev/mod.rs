//! The Dev Computer: a Computer an agent can develop in. It has a shell,
//! development tools and storage that stays, and it is separate from the
//! owner's machine.
//!
//! Everything that runs in it counts as hostile, a repository's dependencies
//! included, so the boundary is the container: no root, no capabilities, no
//! network but the filtering proxy, and no project folder, shared browser
//! profile or Vault. A project has its own home, browser and session for
//! each agent. Repository credentials stay with the Git broker.

pub(crate) mod git;
pub(crate) mod image;
pub(crate) mod limits;
pub(crate) mod shell;
pub(crate) mod storage;

use super::{control, error, proxy, Result};
use crate::{
    data::{environment, exists},
    files::{keys, text},
    sync::Mutex,
    web::Failure,
    AppState,
};
use axum::{extract::Request, http::Method, response::Response};
use rusqlite::{params, Connection};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
};
use tokio::sync::watch;

/// The project and task a session works for.
#[derive(Clone, Default)]
pub(crate) struct Binding {
    project: Option<String>,
    turns: Vec<String>,
    broker: Option<git::Broker>,
}
impl Binding {
    pub(super) fn directory(&self, agent: PathBuf) -> Result<PathBuf> {
        let Some(project) = &self.project else {
            return Ok(agent);
        };
        let id = crate::web::id(project).ok_or_else(Failure::storage)?;
        let projects = agent.join(storage::PROJECTS);
        super::desktop::directory(&projects)?;
        Ok(projects.join(id))
    }

    /// Sessions with equal marks can share a running Computer.
    pub fn mark(&self) -> [u8; 32] {
        use sha2::{Digest, Sha256};
        let project = self.project.as_deref().unwrap_or("");
        Sha256::digest(format!("dev:{project}")).into()
    }
}

#[derive(Default)]
pub(crate) struct State {
    agents: Mutex<HashMap<String, Binding>>,
    pub image: image::Image,
    /// Reaches the Git hosts for every session.
    git: OnceLock<reqwest::Client>,
    /// Commands by agent and job, with the task that started each.
    jobs: Mutex<HashMap<(String, String), String>>,
}
impl State {
    pub fn load(&self, db: &Connection) -> crate::db::Result<()> {
        let mut agents = db.prepare("SELECT agent FROM computer_dev")?;
        for agent in agents.query_map([], |row| row.get::<_, String>(0))? {
            self.set(&agent?, true);
        }
        Ok(())
    }
    pub fn set(&self, agent: &str, dev: bool) {
        let mut agents = self.agents.lock();
        if dev {
            agents.entry(agent.to_owned()).or_default();
        } else {
            agents.remove(agent);
        }
    }
    pub fn client(&self) -> Result<reqwest::Client> {
        if let Some(client) = self.git.get() {
            return Ok(client.clone());
        }
        let client = git::client().build().map_err(|_| Failure::storage())?;
        Ok(self.git.get_or_init(|| client).clone())
    }
    pub fn binding(&self, agent: &str) -> Option<Binding> {
        self.agents.lock().get(agent).cloned()
    }
    pub fn bind(&self, agent: &str, binding: Binding) {
        self.agents.lock().insert(agent.to_owned(), binding);
    }
    /// Lets go of the server state the brokers hold.
    pub fn close(&self) {
        self.agents.lock().clear();
    }
}

pub(crate) fn home(dev: bool) -> &'static str {
    if dev {
        storage::HOME
    } else {
        "home"
    }
}

/// One session's own proxy, which knows whose Git requests it carries.
pub(crate) struct Session {
    socket: PathBuf,
    stop: watch::Sender<bool>,
}
impl Session {
    pub fn open(
        leases: &Path,
        binding: Binding,
        client: reqwest::Client,
        fixture: Option<proxy::TestTarget>,
    ) -> Result<Self> {
        let folder = leases.join(format!("d-{}", uuid::Uuid::new_v4().simple()));
        super::desktop::directory(&folder)?;
        let (stop, stopped) = watch::channel(false);
        let session = Self {
            socket: folder.join("proxy.sock"),
            stop,
        };
        let listener = tokio::net::UnixListener::bind(&session.socket)
            .and_then(|listener| {
                fs::set_permissions(&session.socket, fs::Permissions::from_mode(0o600))?;
                Ok(listener)
            })
            .map_err(|_| Failure::storage())?;
        let git = match binding.broker {
            Some(broker) => broker,
            None => git::Broker {
                access: Arc::new(|_, _, push| {
                    if push {
                        Err(NO_PROJECT.into())
                    } else {
                        Ok(None)
                    }
                }),
                client,
            },
        };
        let policy = proxy::Policy {
            fixture,
            loopback: None,
            git: Some(git),
        };
        proxy::serve_policy(listener, policy, stopped);
        Ok(session)
    }
    pub fn socket(&self) -> &Path {
        &self.socket
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.stop.send(true);
        if let Some(folder) = self.socket.parent() {
            let _ = fs::remove_dir_all(folder);
        }
    }
}

const NO_PROJECT: &str =
    "Push needs an active project task and the owner's Git access for that repository.";

pub(crate) fn enabled(db: &Connection, agent: &str) -> Result<bool> {
    Ok(crate::data::table(db, "computer_dev")?
        && exists(db, "SELECT 1 FROM computer_dev WHERE agent=?", [agent])?)
}

/// Tools that would show programs in the Computer a Vault value.
pub(crate) fn withheld(name: &str) -> bool {
    matches!(
        name,
        "computer_list_vault" | "computer_fill_secret" | "computer_request_secret"
    )
}

/// Decides, for each Git request, whether it may carry the project's token:
/// only while this agent has a running task in that project.
fn credential(
    state: &AppState,
    db: &Connection,
    agent: &str,
    project: &str,
    forge: &git::Forge,
    repository: &str,
    push: bool,
) -> Result<Option<git::Credential>> {
    let refuse = |message: &str| Err(error(403, message));
    if !enabled(db, agent)?
        || !exists(
            db,
            "SELECT 1 FROM turns t LEFT JOIN local_project_threads p ON p.thread=t.thread LEFT JOIN channels c ON c.id=t.channel JOIN local_projects l ON l.id=coalesce(p.project,c.project) WHERE t.agent=? AND t.status='running' AND t.paused=0 AND t.routing IS NOT 'pending' AND l.id=? AND l.deleted=0 AND l.archived=0",
            [agent, project],
        )?
    {
        return refuse("Git access ended with the task in this project.");
    }
    let member = crate::data::one(
        db,
        "SELECT write FROM local_project_members WHERE project=? AND agent=?",
        [project, agent],
    )?;
    let Some(member) = member else {
        return refuse("The agent is no longer a member of this project.");
    };
    if push && member["write"] != 1 {
        return refuse(
            "This agent has Read only access to the project. Ask the owner for Can edit to push.",
        );
    }
    if forge.host == "github.com" {
        let grant = crate::data::development::access(db, project, agent)?;
        if let Some(grant) = grant.filter(|g| g.allows_git(repository, push)) {
            let token = crate::data::development::github::token(state, db, project)?;
            return Ok(token.map(|token| git::Credential {
                token,
                prefixes: grant.prefixes,
            }));
        }
        if push {
            return refuse("GitHub push is off for this repository or project member.");
        }
        return Ok(None);
    }
    if !exists(
        db,
        "SELECT 1 FROM project_environment_settings WHERE project=? AND expose_computer=1",
        [project],
    )? {
        return Ok(None);
    }
    for name in forge.tokens {
        if let Some(row) = crate::data::one(
            db,
            "SELECT name,ciphertext FROM project_environment WHERE project=? AND name=?",
            [project, name],
        )? {
            return Ok(Some(git::Credential {
                token: environment::decrypt(state, &row, project)?,
                prefixes: String::new(),
            }));
        }
    }
    Ok(None)
}

fn access(state: &AppState, agent: &str, project: &str) -> git::Access {
    let (state, agent, project) = (state.clone(), agent.to_owned(), project.to_owned());
    Arc::new(move |forge, repository, push| {
        let guard = state
            .database
            .lock()
            .map_err(|_| "Git access could not be checked.".to_owned())?;
        credential(
            &state,
            &guard.connection,
            &agent,
            &project,
            forge,
            repository,
            push,
        )
        .map_err(|failure| failure.message)
    })
}

/// Every token a project ever stored for Git.
fn tokens(state: &AppState, db: &Connection) -> Result<Vec<String>> {
    let mut tokens = Vec::new();
    for name in git::FORGES.iter().flat_map(|forge| forge.tokens) {
        for row in crate::data::all(
            db,
            "SELECT project,name,ciphertext FROM project_environment_redactions WHERE name=?",
            [name],
        )? {
            tokens.push(environment::decrypt(state, &row, text(&row, "project"))?);
        }
    }
    tokens.retain(|token| !token.is_empty());
    Ok(tokens)
}

/// Runs before each Computer action of a task, inside the agent's gate. For a
/// Dev Computer it starts the session of the task's project.
pub(crate) async fn prepare(s: &AppState, agent: &str, turn: &str, call: &Value) -> Result<()> {
    let name = text(&call["function"], "name");
    let (project, turns) = {
        let guard = s.database.lock().map_err(|_| Failure::storage())?;
        let db = &guard.connection;
        if !enabled(db, agent)? {
            drop(guard);
            let _ = control::sync_project_mounts(s, agent);
            return Ok(());
        }
        if withheld(name) {
            return Err(error(409, "The Vault is not available in a Dev Computer, where programs could read the value."));
        }
        let arguments = text(&call["function"], "arguments");
        let tokens = tokens(s, db)?;
        if tokens.iter().any(|token| arguments.contains(token)) {
            let mut call = call.clone();
            crate::mcp::secrets::redact_content(&mut call, &tokens);
            let message = "This contains a project's Git token. Leave it out: Git already uses the project's token by itself.";
            let refusal = json!({"error":message,"status":400});
            crate::turns::harness::journal(db, &json!({"id":turn}), &call, &refusal)?;
            return Err(error(400, message));
        }
        let project = environment::turn_project(db, turn, agent, false)?;
        let current = s.computer.dev.binding(agent).unwrap_or_default();
        let mut turns = vec![turn.to_owned()];
        if !current.turns.is_empty() && s.computer.get(agent)?.is_some() {
            // A second call can finish while an older call still owns this session.
            let live = crate::data::all(db, "SELECT id FROM turns WHERE status='running' AND agent=? AND id<>? AND id IN (SELECT value FROM json_each(?))", params![agent, turn, json!(current.turns).to_string()])?;
            if current.project != project && !live.is_empty() {
                return Err(error(409, "This Dev Computer is busy with a task in another project. Try again when that task ends."));
            }
            turns.extend(live.iter().map(|t| text(t, "id").to_owned()));
        }
        (project, turns)
    };
    image::ensure(s).await?;
    let broker = project
        .as_deref()
        .map(|project| {
            Ok::<_, Failure>(git::Broker {
                access: access(s, agent, project),
                client: s.computer.dev.client()?,
            })
        })
        .transpose()?;
    s.computer.dev.bind(
        agent,
        Binding {
            project,
            turns,
            broker,
        },
    );
    // A Computer that cannot start is a plain error here, not an action with
    // an unknown outcome.
    s.computer.start(agent, s.config.now()).await.map(drop)
}

/// Prepares the image at startup when an agent uses a Dev Computer, so an
/// update does not make its first task wait.
pub(crate) fn warm(state: &AppState) {
    if !state.computer.dev.agents.lock().is_empty() {
        let _ = image::begin(state);
    }
}

pub(crate) async fn handle(state: &AppState, agent: &str, request: Request) -> Result<Response> {
    match *request.method() {
        Method::GET => {}
        Method::POST => {
            crate::files::mutation(state, &request)?;
            let body = super::body(request, 2048).await?;
            configure(state, agent, &body).await?;
        }
        _ => return Err(error(405, "Method not allowed.")),
    }
    Ok(crate::json_response(200, read(state, agent).await?))
}

async fn read(state: &AppState, agent: &str) -> Result<Value> {
    let (dev, revision) = {
        let guard = state.database.lock().map_err(|_| Failure::storage())?;
        (
            enabled(&guard.connection, agent)?,
            control::permission(&guard.connection, agent)?["revision"].clone(),
        )
    };
    let folder = state.computer.root.join(agent);
    let storage =
        crate::supervisor::spawn_blocking("Dev Computer storage", move || storage::usage(&folder))
            .await
            .map_err(|_| Failure::storage())?;
    let limits = state.computer.dev_limits;
    Ok(json!({
        "enabled":dev,
        "revision":revision,
        "image":state.computer.dev.image.status(),
        "storage":storage,
        "limits":{"memoryBytes":limits.memory,"cpus":limits.cpus},
    }))
}

/// Turns the Dev Computer on or off, or deletes its storage. Each stops the
/// Computer.
async fn configure(state: &AppState, agent: &str, body: &Value) -> Result<()> {
    let delete = body.get("deleteStorage").is_some();
    let valid = if delete {
        keys(body, &["id", "revision", "deleteStorage", "confirmed"])
            && body["deleteStorage"] == true
            && body["confirmed"] == true
    } else {
        keys(body, &["id", "revision", "enabled"]) && body["enabled"].is_boolean()
    };
    if !valid || crate::web::id(text(body, "id")).is_none() || body["revision"].as_i64().is_none() {
        return Err(error(400, "Invalid Dev Computer setting."));
    }
    let on = body["enabled"] == true;
    let request = json!({"agent":agent,"dev":body}).to_string();
    let gate = state.computer.control_gate(agent)?;
    let _guard = gate.lock().await;
    {
        let guard = state.database.lock().map_err(|_| Failure::storage())?;
        let db = &guard.connection;
        if control::prior(db, body, &request)?.is_some() {
            return Ok(());
        }
        let permission = control::permission(db, agent)?;
        if permission["revision"] != body["revision"] {
            return Err(error(409, "Computer setting changed. Load latest status."));
        }
        if on && permission["enabled"] != 1 {
            return Err(error(403, "Enable Computer for this agent first."));
        }
        if control::control(db, agent, state.config.now())?["mode"] == "user"
            || !control::waits(db, agent)?.is_empty()
        {
            return Err(error(
                409,
                "Hand control back or dismiss the request before changing Dev Computer.",
            ));
        }
    }
    if on {
        image::begin(state)?;
    }
    state.computer.stop(agent).await?;
    if delete {
        let folder = state.computer.root.join(agent);
        crate::supervisor::spawn_blocking("Dev Computer storage", move || storage::clear(&folder))
            .await
            .map_err(|_| Failure::storage())??;
    }
    let guard = state.database.lock().map_err(|_| Failure::storage())?;
    super::transaction(&guard.connection, |db| {
        if on {
            db.execute("INSERT OR IGNORE INTO computer_dev VALUES(?)", [agent])?;
        } else if !delete {
            db.execute("DELETE FROM computer_dev WHERE agent=?", [agent])?;
        }
        db.execute(
            "UPDATE agent_computers SET revision=revision+1 WHERE agent=?",
            [agent],
        )?;
        db.execute(
            "INSERT INTO computer_commands VALUES(?,?,?)",
            params![text(body, "id"), request, json!({"done":true}).to_string()],
        )?;
        Ok(())
    })?;
    if !delete {
        state.computer.dev.set(agent, on);
    }
    Ok(())
}

#[cfg(test)]
mod tests;
