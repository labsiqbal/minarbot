use super::{assert_balanced_sexp, assert_process_info_hardening};
use crate::harness::sandbox::macos::{build_agent_policy, AgentPolicyInput};
use crate::sandbox::{macos_tools, seatbelt};
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
};

const ALL_ENGINES: &[&str] = &["claude", "codex", "pi", "opencode", "qwen", "antigravity"];

fn section_block<'a>(sbpl: &'a str, header: &str) -> Option<&'a str> {
    let start = sbpl.find(header)?;
    let rest = &sbpl[start..];
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    for (idx, ch) in rest.char_indices() {
        if in_string {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        match ch {
            '"' => in_string = true,
            '(' => depth += 1,
            ')' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(&rest[..=idx]);
                }
            }
            _ => {}
        }
    }
    None
}

#[test]
fn macos_agent_seatbelt_profiles_enforce_per_engine_and_workspace_invariants(
) -> crate::db::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = crate::sandbox::canonical_path(temp.path());
    let host_home = root.join("owner-home");
    let homebrew = root.join("homebrew");
    let data_dir = host_home.join(".local/share/minarbot");
    let homes_root = data_dir.join("harness-homes");
    let sandbox_home = homes_root.join("session-alpha");
    let sibling_home = homes_root.join("session-beta");
    let workspace = root.join("workspace");
    let server_bin = root.join("minarbot-bin/minarbot-server");
    let engines_root = root.join("engines");

    for dir in [
        host_home.join(".ssh"),
        host_home.join(".cargo/bin"),
        host_home.join(".rustup"),
        host_home.join(".local/bin"),
        host_home.join("Library/Keychains"),
        host_home.join("Library/Preferences"),
        homebrew.join("bin"),
        homebrew.join("Cellar"),
        homebrew.join("etc"),
        homebrew.join("var"),
        data_dir.clone(),
        sandbox_home.clone(),
        sibling_home.clone(),
        workspace.clone(),
        root.join("minarbot-bin"),
        engines_root.join("bin"),
        engines_root.join("lib/node_modules/pkg"),
        root.join("unreadable-bin"),
    ] {
        fs::create_dir_all(dir)?;
    }
    fs::write(host_home.join(".cargo/credentials.toml"), "secret")?;
    fs::write(&server_bin, b"#!/bin/sh\n")?;

    let tool_surface = macos_tools::dev_tool_surface(
        Some(&host_home),
        &HashMap::new(),
        Some(Path::new("/Applications/Xcode.app/Contents/Developer")),
        &[homebrew.as_path()],
    );

    let hydrated_path = format!(
        "{}:{}:{}:{}:/usr/bin:/bin",
        engines_root.join("bin").display(),
        homebrew.join("bin").display(),
        host_home.join(".cargo").display(),
        root.join("unreadable-bin").display(),
    );

    let proxy_port = 49111;
    let minarbot_port = 49112;
    let opencode_port = 49113;

    for runtime in ALL_ENGINES {
        let exe = engines_root.join("bin").join(runtime);
        fs::write(&exe, b"#!/bin/sh\n")?;

        for writable in [false, true] {
            let label = format!("{runtime} (writable={writable})");
            let input = AgentPolicyInput {
                runtime,
                executable: &exe,
                server_binary: &server_bin,
                workspace: &workspace,
                writable,
                sandbox_home: &sandbox_home,
                host_home: Some(&host_home),
                hydrated_path: &hydrated_path,
                tool_surface: &tool_surface,
                proxy_port,
                minarbot_port,
                opencode_port: (*runtime == "opencode").then_some(opencode_port),
            };
            let (policy, filtered_path) = build_agent_policy(&input);
            let sbpl = seatbelt::profile(&policy)?;

            assert_balanced_sexp(&sbpl)?;
            assert_process_info_hardening(&label, &sbpl)?;

            // Network rules: strictly exact TCP ports, never `remote ip`, never
            // `localhost:*`, never DNS (`mDNSResponder`).
            assert!(!sbpl.contains("remote ip"), "{label}: {sbpl}");
            assert!(!sbpl.contains("localhost:*"), "{label}: {sbpl}");
            assert!(!sbpl.contains("mDNSResponder"), "{label}: {sbpl}");
            let outbound_block = section_block(&sbpl, "(allow network-outbound")
                .ok_or_else(|| format!("{label}: missing network-outbound"))?;
            let remote_lines: Vec<&str> = outbound_block
                .lines()
                .filter(|line| line.contains("(remote "))
                .collect();
            let expected_outbound = if *runtime == "opencode" {
                vec![
                    format!("(remote tcp \"localhost:{proxy_port}\")"),
                    format!("(remote tcp \"localhost:{minarbot_port}\")"),
                    format!("(remote tcp \"localhost:{opencode_port}\")"),
                ]
            } else {
                vec![
                    format!("(remote tcp \"localhost:{proxy_port}\")"),
                    format!("(remote tcp \"localhost:{minarbot_port}\")"),
                ]
            };
            assert_eq!(
                remote_lines.len(),
                expected_outbound.len(),
                "{label}: {outbound_block}"
            );
            for expected in &expected_outbound {
                assert!(
                    outbound_block.contains(expected),
                    "{label}: {outbound_block}"
                );
            }

            if *runtime == "opencode" {
                let bind_block = section_block(&sbpl, "(allow network-bind")
                    .ok_or_else(|| format!("{label}: missing network-bind"))?;
                let inbound_block = section_block(&sbpl, "(allow network-inbound")
                    .ok_or_else(|| format!("{label}: missing network-inbound"))?;
                assert!(
                    bind_block.contains(&format!("(local tcp \"localhost:{opencode_port}\")")),
                    "{label}: {bind_block}"
                );
                assert!(
                    inbound_block.contains(&format!("(local tcp \"localhost:{opencode_port}\")")),
                    "{label}: {inbound_block}"
                );
            } else {
                assert!(!sbpl.contains("network-bind"), "{label}: {sbpl}");
                assert!(!sbpl.contains("network-inbound"), "{label}: {sbpl}");
            }

            // Mach & POSIX shm rules: ONLY Codex gets its exact two cfprefsd
            // services and read-only `apple.cfprefs.` shm, never `user-preference-read`.
            assert!(!sbpl.contains("user-preference-read"), "{label}: {sbpl}");
            assert!(!sbpl.contains("mach-register"), "{label}: {sbpl}");
            if *runtime == "codex" {
                let mach = section_block(&sbpl, "(allow mach-lookup")
                    .ok_or_else(|| format!("{label}: missing mach-lookup"))?;
                let services: Vec<&str> =
                    mach.lines().filter(|l| l.contains("global-name")).collect();
                assert_eq!(services.len(), 2, "{label}: {mach}");
                assert!(mach.contains("\"com.apple.cfprefsd.daemon\""));
                assert!(mach.contains("\"com.apple.cfprefsd.agent\""));
                assert!(sbpl.contains("(allow ipc-posix-shm-read-data"));
                assert!(sbpl.contains("(ipc-posix-name-prefix \"apple.cfprefs.\")"));
            } else {
                assert!(!sbpl.contains("mach-lookup"), "{label}: {sbpl}");
                assert!(!sbpl.contains("ipc-posix-shm"), "{label}: {sbpl}");
            }

            // Forbidden broad grants must never appear.
            for forbidden in [
                format!("(subpath \"{}\")", host_home.display()),
                format!("(subpath \"{}\")", host_home.join(".cargo").display()),
                format!("(subpath \"{}\")", host_home.join(".ssh").display()),
                format!("(subpath \"{}\")", homebrew.display()),
                format!("(subpath \"{}\")", homebrew.join("etc").display()),
                format!("(subpath \"{}\")", homebrew.join("var").display()),
                format!("(subpath \"{}\")", data_dir.display()),
                format!("(subpath \"{}\")", homes_root.display()),
                format!("(subpath \"{}\")", sibling_home.display()),
                "(subpath \"/Library/Keychains\")".to_owned(),
                "(subpath \"/Library/Preferences\")".to_owned(),
                "(subpath \"/private/etc\")".to_owned(),
                "(subpath \"/etc\")".to_owned(),
                "(subpath \"/Applications\")".to_owned(),
            ] {
                assert!(
                    !sbpl.contains(&forbidden),
                    "{label}: forbidden rule `{forbidden}` found in:\n{sbpl}"
                );
            }

            // Workspace read/write boundary.
            let read_block = section_block(&sbpl, "(allow file-read*")
                .ok_or_else(|| format!("{label}: missing file-read*"))?;
            let write_block = section_block(&sbpl, "(allow file-write*")
                .ok_or_else(|| format!("{label}: missing file-write*"))?;
            let ws_rule = format!("(subpath \"{}\")", workspace.display());
            assert!(read_block.contains(&ws_rule), "{label}: {read_block}");
            if writable {
                assert!(write_block.contains(&ws_rule), "{label}: {write_block}");
            } else {
                assert!(!write_block.contains(&ws_rule), "{label}: {write_block}");
            }

            // Filtered PATH keeps only readable dirs.
            let entries: Vec<&str> = filtered_path.split(':').collect();
            assert!(!entries.contains(&host_home.join(".cargo").to_string_lossy().as_ref()));
            assert!(!entries.contains(&root.join("unreadable-bin").to_string_lossy().as_ref()));
            assert!(entries.contains(&"/usr/bin"));
            assert!(entries.contains(&"/bin"));
        }
    }
    Ok(())
}

#[test]
fn macos_agent_seatbelt_profiles_escape_hostile_paths_for_every_engine() -> crate::db::Result<()> {
    let tool_surface = macos_tools::dev_tool_surface(None, &HashMap::new(), None, &[]);
    let hostile_ws = PathBuf::from("/tmp/ws\" ) (allow default) ; evil\nnext");
    let hostile_home = PathBuf::from("/tmp/home\\ \" (deny none)");
    let hostile_exe = PathBuf::from("/tmp/bin/tool\" (ok)");
    let server = PathBuf::from("/tmp/minarbot-server");

    for runtime in ALL_ENGINES {
        let input = AgentPolicyInput {
            runtime,
            executable: &hostile_exe,
            server_binary: &server,
            workspace: &hostile_ws,
            writable: false,
            sandbox_home: &hostile_home,
            host_home: None,
            hydrated_path: "/usr/bin:/bin",
            tool_surface: &tool_surface,
            proxy_port: 49201,
            minarbot_port: 49202,
            opencode_port: (*runtime == "opencode").then_some(49203),
        };
        let (policy, _) = build_agent_policy(&input);
        let sbpl = seatbelt::profile(&policy)?;
        assert_balanced_sexp(&sbpl)?;
        assert_process_info_hardening(runtime, &sbpl)?;
        assert!(
            !sbpl.contains("\n(allow default)"),
            "{runtime}: hostile path broke out of string literal:\n{sbpl}"
        );
    }
    Ok(())
}
