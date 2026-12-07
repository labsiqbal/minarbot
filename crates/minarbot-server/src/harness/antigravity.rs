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
    result(reply, || {
        match (account, method) {
        (Account::ApiKey, _) => error(502, "Antigravity could not open the session. Check the model and API key in Settings > Providers."),
        (_, "session/load") => error(502, "Antigravity could not load the session."),
        _ => error(502, "Antigravity could not start a session."),
    }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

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
