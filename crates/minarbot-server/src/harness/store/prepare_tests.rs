use super::{codegraph_eligible, render, unseen};
use crate::harness::store::sessions::key;
use serde_json::{json, Value};
use std::collections::HashSet;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A turn as `turns::execution` builds it: the base instructions and the
/// conversation's lasting context, the summary, an earlier turn, the roster,
/// what belongs to this message alone, the request and the call it parked on.
fn turn(conventions: &str) -> Vec<Value> {
    vec![
        json!({"role":"system","content":format!("BASE\n\n{conventions}"),"instructions_bytes":4,"tools":["run_shell"]}),
        json!({"role":"system","content":"Earlier conversation summary","key":"summary:20"}),
        json!({"role":"user","content":"Earlier request","key":"turn:a"}),
        json!({"role":"assistant","content":"Earlier answer","key":"turn:a"}),
        json!({"role":"system","content":"Teammates: Kim (idle)"}),
        json!({"role":"system","content":"Relevant memory: the gate code is 4417","each_turn":true}),
        json!({"role":"user","content":"Ask me which one","key":"turn:now"}),
        json!({"role":"assistant","content":null,"key":"call:now:c1","tool_calls":[
            {"id":"c1","type":"function","function":{"name":"ask_user","arguments":"{\"question\":\"Which?\"}"}}]}),
        json!({"role":"tool","tool_call_id":"c1","name":"ask_user","content":"{\"answer\":\"A\"}","key":"call:now:c1"}),
    ]
}

/// What a session holds after it answered `messages` up to `through`.
fn held(messages: &[Value], through: usize) -> HashSet<String> {
    messages[..through].iter().filter_map(key).collect()
}

fn contents(messages: &[Value]) -> Vec<String> {
    messages.iter().map(render).collect()
}

#[test]
fn a_new_session_gets_the_whole_conversation_without_the_base_instructions() -> TestResult {
    let messages = turn("Project conventions: tabs");
    let sent = unseen(&messages, &HashSet::new());
    assert_eq!(sent.len(), messages.len());
    assert_eq!(
        sent[0],
        json!({"role":"system","content":"Project conventions: tabs"})
    );
    for field in ["key", "tools", "each_turn", "instructions_bytes"] {
        assert!(
            sent.iter().all(|message| message.get(field).is_none()),
            "{field}"
        );
    }
    Ok(())
}

#[test]
fn a_resumed_session_gets_only_what_it_has_not_seen() -> TestResult {
    let messages = turn("Project conventions: tabs");
    // The session took the request, then the turn parked on its question.
    let sent = unseen(&messages, &held(&messages, 7));
    assert_eq!(
        contents(&sent),
        [
            "system: Relevant memory: the gate code is 4417",
            "assistant called tool ask_user with arguments: {\"question\":\"Which?\"}",
            "tool ask_user answered: {\"answer\":\"A\"}",
        ]
    );

    // The next message: the session also holds the call it answered.
    let sent = unseen(&messages, &held(&messages, messages.len()));
    assert_eq!(
        contents(&sent),
        ["system: Relevant memory: the gate code is 4417"]
    );
    Ok(())
}

#[test]
fn changed_context_goes_again() -> TestResult {
    let before = turn("Project conventions: tabs");
    let after = turn("Project conventions: spaces");
    let sent = unseen(&after, &held(&before, before.len()));
    assert_eq!(
        contents(&sent),
        [
            "system: Project conventions: spaces",
            "system: Relevant memory: the gate code is 4417",
        ]
    );
    // Base instructions alone leave no message to send.
    let bare = [json!({"role":"system","content":"BASE","instructions_bytes":4})];
    assert!(unseen(&bare, &HashSet::new()).is_empty());
    Ok(())
}

#[test]
fn content_in_parts_goes_as_its_text() -> TestResult {
    let parts = json!({"role": "user", "content": [
        {"type": "text", "text": "Describe this"}, {"type": "text", "text": "[image]"}]});
    assert_eq!(render(&parts), "user: Describe this\n[image]");
    assert_eq!(
        render(&json!({"role": "user", "content": "Hi"})),
        "user: Hi"
    );
    Ok(())
}

#[test]
fn macos_sandboxed_turns_omit_codegraph_from_eligibility_and_engine_configs() -> TestResult {
    for runtime in ["claude", "codex", "antigravity", "opencode", "qwen"] {
        assert!(
            !codegraph_eligible("answer", runtime, true, true),
            "{runtime}"
        );
        assert!(
            codegraph_eligible("answer", runtime, true, false),
            "{runtime}"
        );
        assert!(
            codegraph_eligible("answer", runtime, false, true),
            "{runtime}"
        );
        assert!(
            !codegraph_eligible("judge", runtime, false, false),
            "{runtime}"
        );
    }
    assert!(!codegraph_eligible("answer", "pi", false, false));

    let mut claude = json!({"mcpServers": {"minarbot": {"type": "stdio"}}});
    crate::mcp::codegraph::Server::configure(None, "claude", &mut claude);
    assert!(claude["mcpServers"].get("codegraph").is_none());

    let mut codex =
        json!({"config": {"mcp_servers": {"minarbot": {"url": "http://127.0.0.1/mcp"}}}});
    crate::mcp::codegraph::Server::configure(None, "codex", &mut codex);
    assert!(codex["config"]["mcp_servers"].get("codegraph").is_none());

    for runtime in ["antigravity", "opencode", "qwen"] {
        let mut acp = json!({"mcpServers": [{"name": "minarbot"}]});
        crate::mcp::codegraph::Server::configure(None, runtime, &mut acp);
        let servers = acp["mcpServers"].as_array().ok_or("mcpServers array")?;
        assert!(
            servers.iter().all(|s| s["name"] != "codegraph"),
            "{runtime}: {acp}"
        );
    }
    Ok(())
}
