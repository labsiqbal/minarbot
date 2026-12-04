use minarbot_testkit::Result;
use serde_json::json;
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
        ["serve", "--bg", "--https=443", target] => {
            fs::write(config, json!({"TCP":{"443":{"HTTPS":true}},"Web":{format!("{name}:443"): {"Handlers":{"/":{"Proxy":target}}}}}).to_string())?;
        }
        ["serve", "--https=443", "off"] => fs::remove_file(config)?,
        _ => return Err("unexpected Tailscale arguments".into()),
    }
    Ok(())
}
