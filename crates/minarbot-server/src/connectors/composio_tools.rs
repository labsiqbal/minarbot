//! The connected-app tools a turn is offered. Loading them never stops the
//! turn: an agent with no app turned on never reads the Composio key or
//! calls Composio, a failure leaves the turn without the tools it could not
//! load and says why, and one tool with unexpected metadata is left out on
//! its own.

use super::composio::{
    connections, current, encode, grants, hash, identity, lock, page, request, tool_name,
    turn_project,
};
use crate::{
    data::{exists, string},
    turns::notice,
    AppState,
};
use serde_json::{json, Value};

/// The most tools one turn is offered.
const MAX_TOOLS: usize = 32;
/// The most bytes the offered tools may take together.
const MAX_CATALOG_BYTES: usize = 256 * 1024;

/// The tools `turn` may call. When some could not be loaded, the turn shows
/// why and runs with the rest.
pub async fn tools(state: &AppState, turn: &Value) -> super::Result<Vec<Value>> {
    let mut tools = Vec::new();
    if let Err(failure) = load(state, turn, &mut tools).await {
        let text = if tools.is_empty() {
            format!("Connected apps unavailable: {}", failure.message)
        } else {
            format!("Some connected app tools unavailable: {}", failure.message)
        };
        let guard = lock(state)?;
        notice::show(
            &guard.connection,
            string(turn, "id"),
            notice::CONNECTED_APPS,
            &text,
            "failed",
        )?;
    }
    Ok(tools)
}

pub fn specs(tools: &[Value]) -> Vec<Value> {
    tools.iter().map(|t|json!({"type":"function","function":{"name":tool_name(string(t,"slug")),"description":format!("{}: {} Connected app action.",string(t,"toolkit"),if string(t,"description").is_empty(){string(t,"name")}else{string(t,"description")}),"parameters":t["parameters"]}})).collect()
}

async fn load(state: &AppState, turn: &Value, result: &mut Vec<Value>) -> super::Result<()> {
    let agent = string(turn, "agent");
    let project = turn_project(&lock(state)?.connection, string(turn, "id"))?;
    scoped(state, agent, &project, result).await?;
    let include = !project.is_empty()
        && exists(
            &lock(state)?.connection,
            "SELECT 1 FROM local_projects WHERE id=? AND allow_installation_apps=1",
            [&project],
        )?;
    if include {
        let mut installation = Vec::new();
        let loaded = scoped(state, agent, "", &mut installation).await;
        for mut tool in installation {
            if result.iter().any(|t| t["slug"] == tool["slug"]) {
                continue;
            }
            tool["fingerprint"] = json!(hash(
                &json!({"fingerprint":tool["fingerprint"],"project":project})
            ));
            tool["project"] = json!(project);
            tool["sourceProject"] = json!("");
            if !add(result, tool) {
                break;
            }
        }
        loaded?;
    }
    Ok(())
}

/// Adds the tools of the apps `agent` has turned on in `project` (the
/// installation when empty) to `result`, keeping those already added when a
/// later request fails.
async fn scoped(
    state: &AppState,
    agent: &str,
    project: &str,
    result: &mut Vec<Value>,
) -> super::Result<()> {
    let granted = grants(&lock(state)?.connection, agent, project)?;
    let enabled: Vec<&Value> = granted
        .as_array()
        .into_iter()
        .flatten()
        .filter(|r| r["enabled"] == true)
        .collect();
    if enabled.is_empty() {
        return Ok(());
    }
    if current(state).await?.0.is_empty() {
        return Ok(());
    }
    let user = identity(&lock(state)?.connection, project)?;
    let accounts = connections(state, project).await?;
    for grant in enabled {
        let toolkit = string(grant, "toolkit");
        let Some(account) = accounts
            .iter()
            .filter(|r| r["toolkit"] == toolkit && r["status"] == "ACTIVE")
            .min_by_key(|r| string(r, "id"))
        else {
            continue;
        };
        let response = request(
            state,
            &format!(
                "/tools?toolkit_slug={}&limit=32&toolkit_versions=latest",
                encode(toolkit)
            ),
            reqwest::Method::GET,
            None,
        )
        .await?;
        for row in page(&response, MAX_TOOLS)? {
            if row["toolkit"]["slug"] != toolkit || row["is_deprecated"] == true {
                continue;
            }
            let Some(mut tool) = tool(row, toolkit, &account["id"], &user) else {
                eprintln!("Connected apps: left out a {toolkit} tool with unexpected metadata.");
                continue;
            };
            if !project.is_empty() {
                tool["project"] = json!(project);
                tool["sourceProject"] = json!(project);
            }
            tool["fingerprint"] = json!(hash(&tool));
            if result.iter().any(|t| t["slug"] == tool["slug"]) {
                continue;
            }
            if !add(result, tool) {
                return Ok(());
            }
        }
    }
    Ok(())
}

/// The tool Composio describes in `row`, or `None` when its metadata is not
/// what Minarbot can offer.
fn tool(row: &Value, toolkit: &str, account: &Value, user: &str) -> Option<Value> {
    let slug = string(row, "slug");
    let version = string(row, "version");
    let valid = !slug.is_empty()
        && slug.len() <= 160
        && slug.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        && !version.is_empty()
        && version.len() <= 100
        && version != "latest"
        && version
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
        && row["input_parameters"].is_object()
        && row["input_parameters"]["type"] == "object"
        && row["input_parameters"].to_string().len() <= 64000;
    if !valid {
        return None;
    }
    let tags = row["tags"].as_array().cloned().unwrap_or_default();
    let read = tags.contains(&json!("readOnlyHint"))
        && !tags.iter().any(|t| {
            ["createHint", "updateHint", "destructiveHint"]
                .iter()
                .any(|s| t == s)
        });
    Some(
        json!({"slug":slug,"name":row.get("name").unwrap_or(&row["slug"]),"toolkit":toolkit,"version":version,"parameters":row["input_parameters"],"description":string(row,"description").chars().take(2000).collect::<String>(),"account":account,"readOnly":read,"installation":user}),
    )
}

/// Adds `tool` while the catalog has room. Returns whether more may follow.
fn add(result: &mut Vec<Value>, tool: Value) -> bool {
    if result.len() >= MAX_TOOLS {
        return false;
    }
    result.push(tool);
    if json!(result).to_string().len() > MAX_CATALOG_BYTES {
        result.pop();
        return false;
    }
    result.len() < MAX_TOOLS
}
