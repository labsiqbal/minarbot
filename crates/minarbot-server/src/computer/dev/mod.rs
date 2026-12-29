//! A Computer's development mode: a shell, development tools and storage that
//! stays, separate from the owner's machine. The task decides the mode: a
//! project with a repository gets this one, any other work the ordinary one.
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

/// The project a session develops, with its Git access.
#[derive(Clone)]
pub(crate) struct Binding {
    project: String,
    broker: git::Broker,
}
impl Binding {
    pub(super) fn directory(&self, agent: PathBuf) -> Result<PathBuf> {
        let id = crate::web::id(&self.project).ok_or_else(Failure::storage)?;
        let projects = agent.join(storage::PROJECTS);
        super::desktop::directory(&projects)?;
        Ok(projects.join(id))
    }

    /// Sessions with equal marks can share a running Computer.
    pub fn mark(&self) -> [u8; 32] {
        use sha2::{Digest, Sha256};
        Sha256::digest(format!("dev:{}", self.project)).into()
    }
}

/// What an agent's Computer is used for. Without a session it is an ordinary
/// Computer.
#[derive(Clone, Default)]
struct Use {
    session: Option<Binding>,
    turns: Vec<String>,
}

#[derive(Default)]
pub(crate) struct State {
    agents: Mutex<HashMap<String, Use>>,
    pub image: image::Image,
    /// Reaches the Git hosts for every session.
    git: OnceLock<reqwest::Client>,
    /// Commands by agent and job, with the task that started each.
    jobs: Mutex<HashMap<(String, String), String>>,
}
impl State {
    pub fn client(&self) -> Result<reqwest::Client> {
        if let Some(client) = self.git.get() {
            return Ok(client.clone());
        }
        let client = git::client().build().map_err(|_| Failure::storage())?;
        Ok(self.git.get_or_init(|| client).clone())
    }
    pub fn binding(&self, agent: &str) -> Option<Binding> {
        self.agents.lock().get(agent)?.session.clone()
    }
    fn current(&self, agent: &str) -> Use {
        self.agents.lock().get(agent).cloned().unwrap_or_default()
    }
    fn bind(&self, agent: &str, current: Use) {
        self.agents.lock().insert(agent.to_owned(), current);
    }
    /// A stopped Computer starts in the ordinary mode until a task needs the
    /// other one.
    pub fn release(&self, agent: &str) {
        self.agents.lock().remove(agent);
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
        let policy = proxy::Policy {
            fixture,
            loopback: None,
            git: Some(binding.broker),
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

/// Development needs a container; the desktop programs of this machine only
/// offer the ordinary mode.
fn available(state: &AppState) -> bool {
    matches!(
        state.computer.setup.backend(),
        Some(super::setup::Backend::Container { .. })
    )
}

/// Whether `agent` develops in `project`, or in any project when that is
/// `None`: the owner chose a repository for it, or shares a GitLab login with
/// its Computers. An agent set up for development before projects decided it
/// keeps that in every project.
fn develops(db: &Connection, agent: &str, project: Option<&str>) -> Result<bool> {
    for table in ["computer_dev", "project_development"] {
        if !crate::data::table(db, table)? {
            return Ok(false);
        }
    }
    let logins = git::FORGES
        .iter()
        .filter(|forge| forge.host != "github.com")
        .flat_map(|forge| forge.tokens)
        .collect::<Vec<_>>();
    exists(
        db,
        "SELECT 1 FROM local_project_members m
         JOIN local_projects l ON l.id=m.project AND l.deleted=0 AND l.archived=0
         WHERE m.agent=?1 AND (?2 IS NULL OR m.project=?2) AND (
            EXISTS(SELECT 1 FROM project_development d WHERE d.project=m.project AND d.repo<>'')
            OR EXISTS(SELECT 1 FROM computer_dev c WHERE c.agent=m.agent)
            OR EXISTS(SELECT 1 FROM project_environment_settings e
                JOIN project_environment v ON v.project=e.project
                WHERE e.project=m.project AND e.expose_computer=1
                AND v.name IN (SELECT value FROM json_each(?3))))",
        params![agent, project, json!(logins).to_string()],
    )
}

/// The project `turn` develops in its Computer, if any.
pub(crate) fn project(
    state: &AppState,
    db: &Connection,
    turn: &str,
    agent: &str,
) -> Result<Option<String>> {
    if !available(state) {
        return Ok(None);
    }
    let Some(project) = environment::turn_project(db, turn, agent, false)? else {
        return Ok(None);
    };
    Ok(develops(db, agent, Some(&project))?.then_some(project))
}

/// Whether a project gives the agent a Computer the owner never decided on.
pub(super) fn automatic(state: &AppState, db: &Connection, agent: &str) -> Result<bool> {
    Ok(available(state) && develops(db, agent, None)?)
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
    if !develops(db, agent, Some(project))?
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

/// Runs before each Computer action of a task, inside the agent's gate. It
/// puts the Computer in the mode of the task, and starts a development session.
pub(crate) async fn prepare(s: &AppState, agent: &str, turn: &str, call: &Value) -> Result<()> {
    let name = text(&call["function"], "name");
    let (project, turns, switch) = {
        let guard = s.database.lock().map_err(|_| Failure::storage())?;
        let db = &guard.connection;
        let project = project(s, db, turn, agent)?;
        if project.is_some() {
            if withheld(name) {
                return Err(error(409, "The Vault is not available while developing, because programs in the Computer could read the value."));
            }
            refuse_tokens(s, db, turn, call)?;
        }
        let current = s.computer.dev.current(agent);
        let mut turns = vec![turn.to_owned()];
        let mut switch = false;
        if s.computer.get(agent)?.is_some() {
            // A second call can finish while an older call still owns this session.
            let live = crate::data::all(db, "SELECT id FROM turns WHERE status='running' AND agent=? AND id<>? AND id IN (SELECT value FROM json_each(?))", params![agent, turn, json!(current.turns).to_string()])?;
            switch = current.session.map(|session| session.project) != project;
            if switch
                && (!live.is_empty()
                    || control::control(db, agent, s.config.now())?["mode"] == "user"
                    || !control::waits(db, agent)?.is_empty())
            {
                return Err(error(
                    409,
                    "This Computer is busy with other work. Try again when that ends.",
                ));
            }
            turns.extend(live.iter().map(|t| text(t, "id").to_owned()));
        }
        (project, turns, switch)
    };
    if project.is_some() {
        image::ensure(s).await?;
    }
    // The two modes share neither storage nor sign-ins, so one always ends
    // before the other is used.
    if switch {
        s.computer.stop(agent).await?;
    }
    let develop = project.is_some();
    let session = project
        .map(|project| {
            Ok::<_, Failure>(Binding {
                broker: git::Broker {
                    access: access(s, agent, &project),
                    client: s.computer.dev.client()?,
                },
                project,
            })
        })
        .transpose()?;
    s.computer.dev.bind(agent, Use { session, turns });
    if !develop {
        let _ = control::sync_project_mounts(s, agent);
        return Ok(());
    }
    // A Computer that cannot start is a plain error here, not an action with
    // an unknown outcome.
    match s.computer.start(agent, s.config.now()).await {
        // An idle stop can end between choosing the mode and starting.
        Ok(desktop) if !desktop.develops() => Err(error(409, "Computer was stopping. Try again.")),
        Ok(_) => Ok(()),
        Err(failure) => {
            if s.computer.get(agent)?.is_none() {
                s.computer.dev.release(agent);
            }
            Err(failure)
        }
    }
}

/// A stored Git token stays out of commands, files and the saved call.
fn refuse_tokens(s: &AppState, db: &Connection, turn: &str, call: &Value) -> Result<()> {
    let arguments = text(&call["function"], "arguments");
    let tokens = tokens(s, db)?;
    if !tokens.iter().any(|token| arguments.contains(token)) {
        return Ok(());
    }
    let mut call = call.clone();
    crate::mcp::secrets::redact_content(&mut call, &tokens);
    let message = "This contains a project's Git token. Leave it out: Git already uses the project's token by itself.";
    let refusal = json!({"error":message,"status":400});
    crate::turns::harness::journal(db, &json!({"id":turn}), &call, &refusal)?;
    Err(error(400, message))
}

/// Prepares the image as soon as an agent can need it, so neither an update
/// nor a new repository makes the first task wait.
pub(crate) fn warm(state: &AppState, db: &Connection) -> Result<()> {
    if !available(state) {
        return Ok(());
    }
    for row in crate::data::all(db, "SELECT DISTINCT agent FROM local_project_members", [])? {
        let agent = text(&row, "agent");
        if develops(db, agent, None)? && control::permission(state, db, agent)?["enabled"] == 1 {
            return image::begin(state);
        }
    }
    Ok(())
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
    let revision = {
        let guard = state.database.lock().map_err(|_| Failure::storage())?;
        control::permission(state, &guard.connection, agent)?["revision"].clone()
    };
    let folder = state.computer.root.join(agent);
    let storage =
        crate::supervisor::spawn_blocking("Computer storage", move || storage::usage(&folder))
            .await
            .map_err(|_| Failure::storage())?;
    let limits = state.computer.dev_limits;
    Ok(json!({
        "revision":revision,
        "image":state.computer.dev.image.status(),
        "storage":storage,
        "limits":{"memoryBytes":limits.memory,"cpus":limits.cpus},
    }))
}

/// Stops the Computer and deletes what it kept from every project.
async fn configure(state: &AppState, agent: &str, body: &Value) -> Result<()> {
    if !keys(body, &["id", "revision", "deleteStorage", "confirmed"])
        || body["deleteStorage"] != true
        || body["confirmed"] != true
        || crate::web::id(text(body, "id")).is_none()
        || body["revision"].as_i64().is_none()
    {
        return Err(error(400, "Invalid Computer storage request."));
    }
    let request = json!({"agent":agent,"dev":body}).to_string();
    let gate = state.computer.control_gate(agent)?;
    let _guard = gate.lock().await;
    {
        let guard = state.database.lock().map_err(|_| Failure::storage())?;
        let db = &guard.connection;
        if control::prior(db, body, &request)?.is_some() {
            return Ok(());
        }
        if control::permission(state, db, agent)?["revision"] != body["revision"] {
            return Err(error(409, "Computer setting changed. Load latest status."));
        }
        if control::control(db, agent, state.config.now())?["mode"] == "user"
            || !control::waits(db, agent)?.is_empty()
        {
            return Err(error(
                409,
                "Hand control back or dismiss the request before deleting Computer storage.",
            ));
        }
    }
    state.computer.stop(agent).await?;
    let folder = state.computer.root.join(agent);
    crate::supervisor::spawn_blocking("Computer storage", move || storage::clear(&folder))
        .await
        .map_err(|_| Failure::storage())??;
    let guard = state.database.lock().map_err(|_| Failure::storage())?;
    super::transaction(&guard.connection, |db| {
        db.execute(
            "UPDATE agent_computers SET revision=revision+1 WHERE agent=?",
            [agent],
        )?;
        db.execute(
            "INSERT INTO computer_commands VALUES(?,?,?)",
            params![text(body, "id"), request, json!({"done":true}).to_string()],
        )?;
        Ok(())
    })
}

#[cfg(test)]
mod tests;
