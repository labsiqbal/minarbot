use minarbot_testkit::Result;
use serde_json::{json, Value};
use std::{fs, path::PathBuf};

fn main() -> Result<()> {
    let root =
        PathBuf::from(std::env::var_os("MINARBOT_FAKE_TAILSCALE").ok_or("fixture directory")?);
    let args: Vec<String> = std::env::args().skip(1).collect();
    let config = root.join("serve.json");
    let name = "node.fixture.ts.net";
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        ["status", "--json"] => println!(
            "{}",
            json!({"BackendState":"Running","Self":{"DNSName":format!("{name}.")},"CurrentTailnet":{"MagicDNSEnabled":true},"CertDomains":[name]})
        ),
        ["serve", "status", "--json"] => println!(
            "{}",
            if config.exists() {
                fs::read_to_string(config)?
            } else {
                "{}".into()
            }
        ),
        ["serve", "--bg", https, target] => {
            if root.join("deny-serve").exists() {
                return Err("Access denied: serve config denied".into());
            }
            let port = port(https)?;
            let mut serve = read(&config)?;
            serve["TCP"][port] = json!({"HTTPS": true});
            serve["Web"][format!("{name}:{port}")] = json!({"Handlers": {"/": {"Proxy": target}}});
            fs::write(config, serve.to_string())?;
        }
        ["serve", https, "off"] => {
            let port = port(https)?;
            let mut serve = read(&config)?;
            for (section, key) in [("TCP", port.to_owned()), ("Web", format!("{name}:{port}"))] {
                if let Some(entries) = serve[section].as_object_mut() {
                    entries.remove(&key);
                }
            }
            let empty = |section: &str| serve[section].as_object().is_none_or(|v| v.is_empty());
            if empty("TCP") && empty("Web") {
                fs::remove_file(config)?;
            } else {
                fs::write(config, serve.to_string())?;
            }
        }
        _ => return Err("unexpected Tailscale arguments".into()),
    }
    Ok(())
}

/// The port of an `--https=<port>` argument.
fn port(argument: &str) -> Result<&str> {
    argument
        .strip_prefix("--https=")
        .filter(|port| port.parse::<u16>().is_ok())
        .ok_or_else(|| "unexpected Tailscale arguments".into())
}

/// The saved Serve configuration, or none.
fn read(config: &std::path::Path) -> Result<Value> {
    if config.exists() {
        Ok(serde_json::from_str(&fs::read_to_string(config)?)?)
    } else {
        Ok(json!({}))
    }
}
