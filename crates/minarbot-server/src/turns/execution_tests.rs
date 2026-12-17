use super::*;

#[test]
fn base_guidance_names_only_enabled_tools() -> Result<()> {
    let text = base_instructions("provider", "fixture", "test-agent", &[])?;
    for phrase in [
        "Minarbot through the provider runtime, model fixture",
        "Only the user's own messages",
        "ordinary inline Markdown links",
        "One relevant check per deliverable",
        "Reuse check output already in context",
        "verify_result is optional",
        "Visual verification is unavailable this turn",
        "request broader permissions solely to verify",
    ] {
        assert!(text.contains(phrase), "{phrase}");
    }
    let visual = base_instructions(
        "claude",
        "fixture",
        "test-agent",
        &[json!({"function":{"name":"computer_screenshot"}})],
    )?;
    assert!(visual.contains("Computer screenshots are available"));
    assert!(!visual.contains("Visual verification is unavailable"));
    let active_tools = ["open_file_in_panel", "run_shell", "search_memory"];
    let active = base_instructions(
        "codex",
        "fixture",
        "test-agent",
        &active_tools.map(|name| json!({"function":{"name":name}})),
    )?;
    for name in active_tools {
        assert!(!text.contains(name), "{name}");
        assert!(active.contains(name), "{name}");
    }
    for name in [
        "create_text_file",
        "computer_",
        "delegate_task",
        "remember_memory",
        "read_routine",
        "workflow",
    ] {
        assert!(!text.contains(name), "{name}");
        assert!(!active.contains(name), "{name}");
    }
    Ok(())
}

#[test]
fn base_instructions_explain_minarbot_and_where_the_owner_manages_extensions() -> Result<()> {
    let text = base_instructions("claude", "fixture", "test-agent", &[])?;
    for phrase in [
        "Minarbot is the owner's self-hosted workspace for AI agents",
        "a project section shared with teammates, or a routine run",
        "Settings > Skills",
        "Settings > MCP connections",
        "Settings > Connected apps",
        "Never install or configure these in the provider's own config",
        "suggest asking Minarbot Guide",
        "SKILL.md has YAML frontmatter",
        "project sections included",
        "optional bearer token",
        "Local stdio servers need an HTTP bridge",
    ] {
        assert!(text.contains(phrase), "{phrase}");
    }
    assert!(!text.contains("Installed skill entries"));
    let skills = base_instructions(
        "claude",
        "fixture",
        "test-agent",
        &[json!({"function":{"name":"list_skills"}})],
    )?;
    assert!(skills.contains("Installed skill entries"));
    assert!(!text.contains("Call list_mcp_tools before call_mcp_tool"));
    let mcp = base_instructions(
        "claude",
        "fixture",
        "test-agent",
        &[json!({"function":{"name":"list_mcp_tools"}})],
    )?;
    assert!(mcp.contains("Call list_mcp_tools before call_mcp_tool"));
    Ok(())
}

#[test]
fn base_instructions_include_browser_unavailable_reason_when_missing() -> Result<()> {
    let note = "Browser checks (browser_* tools) are unavailable because no supported Chrome or Chromium browser is installed on this host.";
    let no_html = base_instructions_with_browser_note(
        "codex",
        "fixture",
        "test-agent",
        &[json!({"function":{"name":"web_fetch"}})],
        Some(note),
    )?;
    assert!(no_html.contains("Visual verification is unavailable this turn."));
    assert!(no_html.contains(note));

    let with_html = base_instructions_with_browser_note(
        "codex",
        "fixture",
        "test-agent",
        &[
            json!({"function":{"name":"web_fetch"}}),
            json!({"function":{"name":"html_preview"}}),
        ],
        Some(note),
    )?;
    assert!(with_html.contains("Use html_preview for visual checks of HTML replies."));
    assert!(with_html.contains(note));
    Ok(())
}
