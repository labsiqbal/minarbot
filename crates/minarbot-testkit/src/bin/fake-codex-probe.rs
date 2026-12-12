//! Record the environment the service passes to its version and sign-in probes.
use std::{env, fs, process::ExitCode};

fn main() -> Result<ExitCode, Box<dyn std::error::Error>> {
    let path = env::current_exe()?;
    if !path.ends_with("bin/codex") {
        return Err("Install the fixture under bin/codex".into());
    }
    let root = path.ancestors().nth(2).ok_or("missing fixture root")?;
    let status = env::args().skip(1).eq(["login", "status"]);
    let file = if status { "status-env" } else { "harness-env" };
    let mut listing = String::new();
    for (key, value) in env::vars() {
        listing.push_str(&key);
        listing.push('=');
        if matches!(
            key.as_str(),
            "HOME" | "LANG" | "PATH" | "TMPDIR" | "CODEX_HOME"
        ) {
            listing.push_str(&value);
        }
        listing.push('\n');
    }
    fs::write(root.join(file), listing)?;
    if status {
        return Ok(ExitCode::FAILURE);
    }
    println!("codex fixture 1.0");
    Ok(ExitCode::SUCCESS)
}
