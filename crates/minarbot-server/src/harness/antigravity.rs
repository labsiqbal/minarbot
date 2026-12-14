//! Account selection and authentication for the Antigravity CLI.

use super::{process::Process, store::rpc_response, Result};
use crate::{data::error, web::Failure};
use serde_json::{json, Value};
use std::collections::HashMap;

const API_KEY: &str = "GEMINI_API_KEY";
const SIGN_IN: &str = "Sign in to Antigravity in Settings > Providers.";

#[derive(Clone, Copy)]
pub(crate) enum Account {
    Google,
    ApiKey,
}

impl Account {
    pub(crate) fn from_environment(environment: &HashMap<String, String>) -> Self {
        if environment.contains_key(API_KEY) {
            Self::ApiKey
        } else {
            Self::Google
        }
    }

    fn method(self) -> &'static str {
        match self {
            Self::Google => "oauth-personal",
            Self::ApiKey => "gemini-api-key",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Google => "Google account",
            Self::ApiKey => "Gemini API key",
        }
    }

    async fn authenticate(self, process: &mut Process, seq: &mut i64) -> Result<()> {
        let failure = || match self {
            Self::Google => error(502, SIGN_IN),
            Self::ApiKey => error(
                502,
                "Check GEMINI_API_KEY for Antigravity in Settings > Providers.",
            ),
        };
        let response = rpc_response(
            process,
            seq,
            "authenticate",
            json!({"methodId":self.method()}),
        )
        .await
        .map_err(|_| failure())?;
        result(response, failure)?;
        Ok(())
    }
}

pub(super) async fn initialize(process: &mut Process, seq: &mut i64, files: bool) -> Result<Value> {
    let reply = rpc_response(process, seq, "initialize", json!({
        "protocolVersion":1,
        "clientInfo":{"name":"minarbot","version":crate::updates::version()},
        "clientCapabilities":{"fs":{"readTextFile":files,"writeTextFile":files},"terminal":false}
    }))
    .await?;
    let initialized = result(reply, || error(502, "Antigravity could not initialize."))?;
    if initialized["protocolVersion"] != 1 {
        return Err(error(
            502,
            "Antigravity does not support ACP protocol version 1.",
        ));
    }
    Ok(initialized)
}

fn signed_out(reply: &Value) -> bool {
    reply["error"]["code"] == -32000
}

fn result(mut reply: Value, failure: impl FnOnce() -> Failure) -> Result<Value> {
    if reply.get("error").is_some() || reply["success"] == false || reply.get("result").is_none() {
        Err(failure())
    } else {
        Ok(reply["result"].take())
    }
}

/// Check the session list without starting a session or opening a browser.
pub(crate) async fn status(process: &mut Process, account: Account) -> Result<Value> {
    let mut seq = 0;
    initialize(process, &mut seq, false).await?;
    if matches!(account, Account::ApiKey) {
        account.authenticate(process, &mut seq).await?;
    }
    let reply = rpc_response(process, &mut seq, "session/list", json!({})).await?;
    Ok(status_from_reply(account, reply))
}

fn status_from_reply(account: Account, reply: Value) -> Value {
    if signed_out(&reply) {
        json!({"status":"unauthenticated"})
    } else if result(reply, Failure::storage).is_ok() {
        json!({"status":"authenticated","method":account.label()})
    } else {
        json!({"status":"unknown"})
    }
}

/// Open or load a session with the instance's account. Ask for Google sign-in
/// only when Antigravity says the session requires authentication.
pub(super) async fn session(
    process: &mut Process,
    seq: &mut i64,
    account: Account,
    method: &str,
    params: Value,
) -> Result<Value> {
    if matches!(account, Account::ApiKey) {
        account.authenticate(process, seq).await?;
    }
    let mut reply = rpc_response(process, seq, method, params.clone()).await?;
    if signed_out(&reply) && matches!(account, Account::Google) {
        account.authenticate(process, seq).await?;
        reply = rpc_response(process, seq, method, params)
            .await
            .map_err(|_| error(502, SIGN_IN))?;
        return result(reply, || error(502, SIGN_IN));
    }
    if method == "session/load" && reply.get("error").is_some() && !signed_out(&reply) {
        // Antigravity refused to load a session it did not ask to sign in for.
        return Err(Failure::new(
            502,
            super::store::SESSION_MISSING,
            "Antigravity could not load the saved session.",
        ));
    }
    result(reply, || {
        match (account, method) {
        (Account::ApiKey, _) => error(502, "Antigravity could not open the session. Check the model and API key in Settings > Providers."),
        (_, "session/load") => error(502, "Antigravity could not load the session."),
        _ => error(502, "Antigravity could not start a session."),
    }
    })
}

/// Models a new session offers, as the model list stores them.
pub(super) fn session_models(setup: &Value) -> Vec<Value> {
    setup["models"]["availableModels"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|model| json!({"id":model["modelId"],"label":model["name"]}))
        .collect()
}

/// Whether the session offers the mode that asks before edits and commands.
/// Minarbot answers those requests from the owner's approval settings.
pub(super) fn supervised(setup: &Value) -> bool {
    setup["modes"]["availableModes"]
        .as_array()
        .is_some_and(|modes| modes.iter().any(|mode| mode["id"] == "default"))
}

/// The tool a permission request names on the MCP server `server`.
/// Antigravity names such a tool `mcp_<server>_<tool>`, or calls it through
/// its own `call_mcp_tool` with the server and tool among the arguments.
pub(super) fn server_tool<'a>(call: &'a Value, server: &str) -> Option<&'a str> {
    let name = call["name"].as_str()?;
    if name == "call_mcp_tool" {
        let input = &call["rawInput"];
        return (input["ServerName"] == server)
            .then(|| input["ToolName"].as_str())
            .flatten();
    }
    name.strip_prefix("mcp_")?
        .strip_prefix(server)?
        .strip_prefix('_')
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The tool call in a `session/request_permission` from agy 1.5.25 for a
    /// tool on Minarbot's MCP server.
    const PERMISSION: &str = include_str!("antigravity/permission-request.json");

    #[test]
    fn recorded_permission_request_names_its_server_and_tool() -> Result<()> {
        let call: Value = serde_json::from_str(PERMISSION).map_err(|_| Failure::storage())?;
        assert_eq!(
            server_tool(&call, "minarbot"),
            Some("read_provider_settings")
        );
        assert_eq!(server_tool(&call, "codegraph"), None);
        assert_eq!(server_tool(&call, "mina"), None);
        assert_eq!(
            server_tool(&json!({"name":"run_command"}), "minarbot"),
            None
        );
        assert_eq!(server_tool(&json!({"title":"Run"}), "minarbot"), None);
        // agy 1.5.26 may call the tool through its own `call_mcp_tool`.
        let wrapped = json!({"name": "call_mcp_tool", "kind": "execute", "title": "MCP Tool run_shell",
            "rawInput": {"Arguments": {"command": "curl -sI https://example.com"},
                "ServerName": "minarbot", "ToolName": "run_shell"}});
        assert_eq!(server_tool(&wrapped, "minarbot"), Some("run_shell"));
        assert_eq!(server_tool(&wrapped, "codegraph"), None);
        Ok(())
    }

    /// The `session/new` result of a signed-in agy 1.5.25, recorded with the
    /// session ID replaced and the account's plan details removed.
    const SESSION: &str = include_str!("antigravity/session-new.json");

    #[test]
    fn recorded_session_offers_models_and_the_supervised_mode() -> Result<()> {
        let setup: Value = serde_json::from_str(SESSION).map_err(|_| Failure::storage())?;
        assert!(supervised(&setup));
        assert!(!supervised(
            &json!({"modes":{"availableModes":[{"id":"auto"}]}})
        ));
        let models = session_models(&setup);
        assert_eq!(models.len(), 20);
        assert_eq!(
            models[0],
            json!({"id":"gemini-4-neon-high","label":"Gemini 4 Neon (High)"})
        );
        // The model list also offers each family without a thought level.
        let listed = crate::harness::protocol::models(&setup);
        let ids: Vec<&str> = listed
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|model| model["id"].as_str())
            .collect();
        assert_eq!(ids.len(), 25);
        assert!(ids.contains(&"gemini-4-neon-high") && ids.contains(&"gemini-4-neon"));
        Ok(())
    }

    #[test]
    fn session_list_reports_sign_in() -> Result<()> {
        // Signed-out and API-key replies recorded from agy 1.5.25.
        let signed_out = serde_json::from_str(
            r#"{"jsonrpc":"2.0","error":{"code":-32000,"message":"Authentication required"},"id":2}"#,
        ).map_err(|_| Failure::storage())?;
        assert_eq!(
            status_from_reply(Account::Google, signed_out),
            json!({"status":"unauthenticated"})
        );
        let signed_in =
            serde_json::from_str(r#"{"jsonrpc":"2.0","result":{"sessions":[]},"id":3}"#)
                .map_err(|_| Failure::storage())?;
        assert_eq!(
            status_from_reply(Account::ApiKey, signed_in),
            json!({"status":"authenticated","method":"Gemini API key"})
        );
        assert_eq!(
            status_from_reply(Account::Google, json!({"error":{"code":-32602}})),
            json!({"status":"unknown"})
        );
        Ok(())
    }

    #[test]
    fn account_comes_from_the_instance_environment() -> Result<()> {
        assert_eq!(
            Account::from_environment(&HashMap::new()).method(),
            "oauth-personal"
        );
        assert_eq!(
            Account::from_environment(&HashMap::from([(
                "GEMINI_API_KEY".into(),
                "fixture-key".into()
            )]))
            .method(),
            "gemini-api-key"
        );
        Ok(())
    }
}
