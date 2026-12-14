//! Sign-in commands of the native peers: `codex login --device-auth` and
//! `claude auth login`, and the exit status of a sign-in check.

use super::{DEVICE_CODE, SIGN_IN_CODE};
use std::{path::Path, process::ExitCode};

/// `codex login --device-auth`: prints the link and one-time code the way
/// Codex does (with colour codes), then signs the `CODEX_HOME` in as if the
/// user had entered the code.
pub(super) fn device_sign_in() -> ExitCode {
    let Some(home) = std::env::var_os("CODEX_HOME") else {
        eprintln!("CODEX_HOME is not set");
        return ExitCode::from(1);
    };
    println!("Follow these steps to sign in with ChatGPT using device code authorization:\n");
    println!("1. Open this link in your browser and sign in to your account");
    println!("   \x1b[94mhttps://auth.openai.com/codex/device\x1b[0m\n");
    println!("2. Enter this one-time code \x1b[90m(expires in 15 minutes)\x1b[0m");
    println!("   \x1b[94m{DEVICE_CODE}\x1b[0m");
    let home = Path::new(&home);
    status(
        std::fs::create_dir_all(home)
            .and_then(|()| std::fs::write(home.join("auth.json"), "{}"))
            .is_ok(),
    )
}

/// `claude auth login`: prints the link, reads the pasted code and signs the
/// `CLAUDE_CONFIG_DIR` in when it is [`SIGN_IN_CODE`].
pub(super) fn claude_sign_in() -> ExitCode {
    use std::io::Write;
    let Some(home) = std::env::var_os("CLAUDE_CONFIG_DIR") else {
        eprintln!("CLAUDE_CONFIG_DIR is not set");
        return ExitCode::from(1);
    };
    println!("Opening browser to sign in…");
    println!("If the browser didn't open, visit:");
    println!("https://claude.ai/oauth/authorize?code=true&state=fixture");
    print!("Paste code here if prompted > ");
    let _ = std::io::stdout().flush();
    let mut line = String::new();
    if std::io::stdin().read_line(&mut line).is_err() || line.trim() != SIGN_IN_CODE {
        println!("Couldn't log in: That code wasn't accepted.");
        return ExitCode::from(1);
    }
    let home = Path::new(&home);
    status(
        std::fs::create_dir_all(home)
            .and_then(|()| std::fs::write(home.join(".credentials.json"), "{}"))
            .is_ok(),
    )
}

pub(super) fn status(ok: bool) -> ExitCode {
    if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}
