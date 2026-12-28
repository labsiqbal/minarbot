//! Project-local development tools. Only the owner changes grants. Every
//! operation derives the project from the saved task, including after a retry.
use super::*;
use rusqlite::params;
use std::collections::HashSet;

pub(crate) mod github;

pub(crate) fn initialize(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch(include_str!("development/schema.sql"))
}

pub(crate) fn route(
    state: &AppState,
    db: &Connection,
    project: &str,
    headers: &HeaderMap,
    get: bool,
    body: &Value,
    forwarded: bool,
) -> Result<Value> {
    if state.auth.is_some()
        || forwarded
        || headers.contains_key("authorization")
        || headers.contains_key("origin") && !origin(state, headers)
    {
        return Err(error(
            403,
            "Only the local owner can manage project development.",
        ));
    }
    if !uuid(project)
        || !exists(
            db,
            "SELECT 1 FROM local_projects WHERE id=? AND deleted=0",
            [project],
        )?
    {
        return Err(error(404, "Project not found."));
    }
    if !get {
        let request = json!({"development":body,"project":project});
        let id = string(body, "id");
        if receipt(
            db,
            "local_project_commands",
            id,
            &request,
            "Request ID was already used.",
        )?
        .is_some()
        {
            return settings(state, db, project);
        }
        if exists(
            db,
            "SELECT 1 FROM local_projects WHERE id=? AND archived=1",
            [project],
        )? {
            return Err(error(409, "Project is archived."));
        } else {
            save(state, db, project, body)?;
        }
        save_receipt(
            db,
            "local_project_commands",
            id,
            &request,
            &json!({"saved":true}),
        )?;
    }
    settings(state, db, project)
}

fn settings(state: &AppState, db: &Connection, project: &str) -> Result<Value> {
    let row = one(
        db,
        "SELECT * FROM project_development WHERE project=?",
        [project],
    )?
    .unwrap_or_else(|| json!({"repo":"","base":"main","prefixes":"agents/","revision":0}));
    let people = all(
        db,
        "SELECT m.agent,a.name,m.write,coalesce(d.git,'off') AS git
        FROM local_project_members m JOIN agents a ON a.id=m.agent
        LEFT JOIN project_developers d ON d.project=m.project AND d.agent=m.agent
        WHERE m.project=? ORDER BY m.rowid",
        [project],
    )?;
    Ok(json!({
        "repo":row["repo"], "base":row["base"], "github":row["github"]==1,
        "tokenReady": github::token(state,db,project)?.is_some(),
        "sandbox":row["sandbox"]==1, "prefixes":row["prefixes"],
        "revision":row["revision"],"members":people
    }))
}

fn save(state: &AppState, db: &Connection, project: &str, v: &Value) -> Result<()> {
    let repo = string(v, "repo").trim().to_ascii_lowercase();
    let base = string(v, "base").trim();
    let github = v["github"] == true;
    let sandbox = github || v["sandbox"] == true;
    if !closed(
        v,
        &[
            "id", "repo", "base", "github", "sandbox", "prefixes", "revision", "members",
        ],
    ) || !v["repo"].is_string()
        || !v["github"].is_boolean()
        || !v["sandbox"].is_boolean()
        || !integer(&v["revision"], 0, 9_007_199_254_740_991)
    {
        return Err(error(400, "Invalid project development settings."));
    }
    if (!repo.is_empty() || github) && !github::repository(&repo) {
        return Err(error(400, "Enter a GitHub repository as owner/repository."));
    }
    let prefixes = github::prefixes(string(v, "prefixes"))?;
    if !github::branch(base) || github::work_branch(&prefixes, base) {
        return Err(error(
            400,
            "Choose a base branch outside the branches agents can push to.",
        ));
    }
    if github && github::token(state, db, project)?.is_none() {
        return Err(error(
            409,
            "Add one fine-grained GitHub token for this repository in Environment first.",
        ));
    }
    let members = v["members"]
        .as_array()
        .ok_or_else(|| error(400, "Choose project members."))?;
    let mut seen = HashSet::new();
    for member in members {
        let agent = string(member, "agent");
        let git = string(member, "git");
        if !closed(member, &["agent", "git"])
            || !seen.insert(agent)
            || !matches!(git, "off" | "read" | "write")
        {
            return Err(error(400, "Invalid project development access."));
        }
        if !project_scope::member(db, project, agent)? && git == "write" {
            return Err(error(
                403,
                "Only members with Can edit can push or open pull requests.",
            ));
        }
    }
    if github && !members.iter().any(|m| m["git"] != "off") {
        return Err(error(400, "Choose at least one member for GitHub access."));
    }
    let current = one(
        db,
        "SELECT revision FROM project_development WHERE project=?",
        [project],
    )?
    .map_or(json!(0), |row| row["revision"].clone());
    if v["revision"] != current {
        return Err(error(
            409,
            "Development settings changed. Reload and try again.",
        ));
    }
    // A Personal engine may already have a live tool connection. Never
    // grant it access that was intended for the next sandboxed launch.
    if sandbox
        && !exists(
            db,
            "SELECT 1 FROM project_development WHERE project=? AND sandbox=1",
            [project],
        )?
        && exists(
            db,
            "SELECT 1 FROM turns t WHERE t.status='running' AND (
            t.channel IN (SELECT id FROM channels WHERE project=?1) OR
            t.thread IN (SELECT thread FROM local_project_threads WHERE project=?1))",
            [project],
        )?
    {
        return Err(error(
            409,
            "Let active tasks in this project finish before turning on the project sandbox.",
        ));
    }
    db.execute(
        "INSERT INTO project_development(project,repo,base,github,sandbox,prefixes,revision)
        VALUES(?,?,?,?,?,?,1) ON CONFLICT(project) DO UPDATE SET repo=excluded.repo,
        base=excluded.base,github=excluded.github,sandbox=excluded.sandbox,
        prefixes=excluded.prefixes,revision=project_development.revision+1",
        params![project, repo, base, github, sandbox, prefixes],
    )?;
    db.execute("DELETE FROM project_developers WHERE project=?", [project])?;
    for member in members {
        db.execute(
            "INSERT INTO project_developers(project,agent,git) VALUES(?,?,?)",
            params![
                project,
                string(member, "agent"),
                if github { string(member, "git") } else { "off" }
            ],
        )?;
    }
    revoke(db, project)?;
    Ok(())
}

/// Membership updates replace the whole roster. Drop stale access after the
/// replacement, so rejoining a project never restores a former grant.
pub(crate) fn revoke(db: &Connection, project: &str) -> Result<()> {
    db.execute(
        "DELETE FROM project_developers WHERE project=?1 AND agent NOT IN
        (SELECT agent FROM local_project_members WHERE project=?1)",
        [project],
    )?;
    db.execute(
        "UPDATE project_developers SET git='read'
        WHERE project=?1 AND git='write' AND agent NOT IN
        (SELECT agent FROM local_project_members WHERE project=?1 AND write=1)",
        [project],
    )?;
    Ok(())
}

#[derive(Clone)]
pub(crate) struct Access {
    project: String,
    repo: String,
    base: String,
    read: bool,
    write: bool,
    pub(crate) prefixes: String,
}

pub(crate) fn access(db: &Connection, project: &str, agent: &str) -> Result<Option<Access>> {
    let Some(row) = one(
        db,
        "SELECT p.*, d.git, m.write FROM project_development p
        JOIN project_developers d ON d.project=p.project
        JOIN local_project_members m ON m.project=d.project AND m.agent=d.agent
        JOIN local_projects l ON l.id=p.project AND l.archived=0 AND l.deleted=0
        WHERE p.project=? AND d.agent=?",
        [project, agent],
    )?
    else {
        return Ok(None);
    };
    let read = row["github"] == 1 && matches!(string(&row, "git"), "read" | "write");
    Ok(Some(Access {
        project: project.into(),
        repo: string(&row, "repo").into(),
        base: string(&row, "base").into(),
        read,
        write: read && row["git"] == "write" && row["write"] == 1,
        prefixes: string(&row, "prefixes").into(),
    }))
}

fn task(state: &AppState, db: &Connection, turn: &Value) -> Result<Option<Access>> {
    if state.auth.is_some() || turn["agent"] == crate::mcp::guide::ID {
        return Ok(None);
    }
    let id = string(turn, "id");
    let agent = string(turn, "agent");
    if !exists(
        db,
        "SELECT 1 FROM turns t WHERE t.id=? AND t.agent=? AND t.status='running' AND t.paused=0
        AND t.id<>t.agent AND t.routing IS NOT 'pending'
        AND NOT EXISTS(SELECT 1 FROM hub_link_turns h WHERE h.turn_id=t.id)",
        [id, agent],
    )? || crate::automation::model(db, id)?.is_some()
    {
        return Ok(None);
    }
    let Some(project) = project_scope::project(db, id, agent)? else {
        return Ok(None);
    };
    access(db, &project, agent)
}

impl Access {
    pub(crate) fn allows_git(&self, repository: &str, push: bool) -> bool {
        self.repo == repository && self.read && (!push || self.write)
    }

    fn allows(&self, name: &str) -> bool {
        match name {
            "github_read_pr" => self.read,
            "github_open_pr" => self.write,
            _ => false,
        }
    }
}
pub(crate) fn is_tool(name: &str) -> bool {
    matches!(name, "github_read_pr" | "github_open_pr")
}

pub(crate) fn offer(
    state: &AppState,
    db: &Connection,
    turn: &Value,
    specs: &mut Vec<Value>,
) -> Result<()> {
    let Some(grant) = task(state, db, turn)? else {
        return Ok(());
    };
    let definitions: Vec<Value> = serde_json::from_str(include_str!("development/tools.json"))
        .map_err(|_| Failure::storage())?;
    for mut spec in definitions {
        let name = string(&spec["function"], "name");
        if !grant.allows(name) {
            continue;
        }
        let scope = format!("Repository {}. Base branch {}. Task branches must start with one of these prefixes: {}.", grant.repo, grant.base, grant.prefixes);
        let description = string(&spec["function"], "description");
        spec["function"]["description"] = json!(format!("{scope} {description}"));
        specs.push(spec);
    }
    Ok(())
}

pub(crate) async fn run(state: &AppState, turn: &Value, name: &str, args: &Value) -> Result<Value> {
    let (grant, token) = {
        let lock = state.database.lock().map_err(|_| Failure::storage())?;
        let db = &lock.connection;
        let grant = task(state, db, turn)?
            .filter(|g| g.allows(name))
            .ok_or_else(|| error(403, "This task cannot use that project service."))?;
        if name == "github_open_pr" {
            let text = format!("{}\n{}", string(args, "title"), string(args, "body"));
            if crate::turns::diagnostics::text(
                &text,
                &crate::turns::diagnostics::secrets(state, db)?,
            ) != text
            {
                return Err(error(400, "Remove credentials from the pull request."));
            }
        }
        let token = github::token(state, db, &grant.project)?
            .ok_or_else(|| error(403, "GitHub access is off for this project."))?;
        (grant, token)
    };
    github::request(&grant, &token, name, args).await
}
