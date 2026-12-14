//! Sign-in for provider instances from a browser that may
//! be on another machine. The CLI runs on this host; its sign-in link (and
//! Codex's one-time device code) are read from its output and returned, and
//! a pasted authorization code is written to its stdin.

use super::{error, Result};
use regex::Regex;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    process::Stdio,
    sync::{Arc, LazyLock},
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::{ChildStdin, Command},
    sync::{watch, Mutex},
    task::{JoinHandle, JoinSet},
};

/// How long a started sign-in may wait for the user.
const LIFETIME: Duration = Duration::from_secs(15 * 60);
/// How long the CLI gets to print its link.
const LINK_WAIT: Duration = Duration::from_secs(20);
/// How long the CLI gets to exchange a pasted code.
const CODE_WAIT: Duration = Duration::from_secs(30);
const GOOGLE_INTRO: &str = "Open this link in a browser to log in with Google:";
const GOOGLE_LINK: &str = "https://accounts.google.com/o/oauth2/auth?";
const GOOGLE_CANCELLED: &str = "login cancelled: no authorization code was entered";

static ANSI: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"\x1b\[[0-9;?]*[ -/]*[@-~]").ok());
static URL: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"https://\S+").ok());
static DEVICE_CODE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"\b[A-Z0-9]{4,}-[A-Z0-9]{4,}\b").ok());

#[derive(Clone, Default)]
struct Progress {
    lines: Vec<String>,
    exit: Option<i32>,
}

struct Session {
    google: bool,
    stdin: Option<ChildStdin>,
    progress: watch::Receiver<Progress>,
    task: JoinHandle<()>,
}

impl Drop for Session {
    fn drop(&mut self) {
        self.task.abort();
    }
}

static SESSIONS: LazyLock<Mutex<HashMap<String, Session>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn clean(line: &str) -> String {
    ANSI.as_ref()
        .map_or_else(
            || line.to_owned(),
            |ansi| ansi.replace_all(line, "").into_owned(),
        )
        .trim()
        .to_owned()
}

/// The sign-in link and, for Codex, the one-time code, once printed.
fn link(kind: &str, lines: &[String]) -> Option<(String, Option<String>)> {
    if kind == "antigravity" {
        let intro = lines.iter().position(|line| line == GOOGLE_INTRO)?;
        return lines[intro + 1..]
            .iter()
            .find(|line| line.starts_with(GOOGLE_LINK) && !line.chars().any(char::is_whitespace))
            .map(|url| (url.clone(), None));
    }
    let url = URL.as_ref()?;
    let position = lines.iter().position(|line| url.is_match(line))?;
    let found = url.find(&lines[position])?.as_str().to_owned();
    if kind != "codex" {
        return Some((found, None));
    }
    let code = DEVICE_CODE.as_ref().and_then(|pattern| {
        lines[position + 1..]
            .iter()
            .find_map(|line| pattern.find(line).map(|code| code.as_str().to_owned()))
    })?;
    Some((found, Some(code)))
}

/// The CLI's last message, for a failed sign-in.
fn failure(lines: &[String], google: bool) -> String {
    if google {
        // Antigravity may print the pasted value in an error.
        return if lines.iter().any(|line| line == GOOGLE_CANCELLED) {
            GOOGLE_CANCELLED.into()
        } else {
            "Google sign-in did not finish. Start it again.".into()
        };
    }
    lines
        .iter()
        .rev()
        // Claude's prompt has no newline, so its answer shares the line.
        .map(|line| {
            line.trim_start_matches("Paste code here if prompted >")
                .trim()
        })
        .find(|line| !line.is_empty())
        .map(|line| {
            line.trim_start_matches("Couldn't log in: ")
                .chars()
                .take(300)
                .collect()
        })
        .unwrap_or_else(|| "Sign-in did not finish. Start it again.".into())
}

/// Starts `command` (the CLI's login command) for instance `id`, replacing
/// an earlier sign-in for it, and returns the link to open.
pub(crate) async fn start(id: &str, kind: &str, mut command: Command) -> Result<Value> {
    let mut sessions = SESSIONS.lock().await;
    sessions.remove(id);
    let google = kind == "antigravity";
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|_| error(502, "Provider sign-in could not start."))?;
    let stdin = child.stdin.take();
    let (sender, mut receiver) = watch::channel(Progress::default());
    let sender = Arc::new(sender);
    let mut readers = JoinSet::new();
    for stream in [
        child
            .stdout
            .take()
            .map(|out| Box::new(out) as Box<dyn tokio::io::AsyncRead + Send + Unpin>),
        child
            .stderr
            .take()
            .map(|err| Box::new(err) as Box<dyn tokio::io::AsyncRead + Send + Unpin>),
    ]
    .into_iter()
    .flatten()
    {
        let sender = sender.clone();
        readers.spawn(async move {
            let mut lines = BufReader::new(stream.take(128 * 1024)).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let line = clean(&line);
                if google
                    && !(line.starts_with(GOOGLE_LINK)
                        || line == GOOGLE_INTRO
                        || line == GOOGLE_CANCELLED)
                {
                    continue;
                }
                sender.send_modify(|progress| {
                    if progress.lines.len() < 200 {
                        progress.lines.push(line);
                    }
                });
            }
        });
    }
    let task = crate::supervisor::spawn("provider sign-in", async move {
        let status = tokio::time::timeout(LIFETIME, child.wait()).await;
        if status.is_err() {
            let _ = child.kill().await;
        }
        let _ = tokio::time::timeout(Duration::from_secs(1), async {
            while readers.join_next().await.is_some() {}
        })
        .await;
        let code = match status {
            Ok(Ok(status)) => status.code().unwrap_or(-1),
            _ => -1,
        };
        sender.send_modify(|progress| progress.exit = Some(code));
    });
    let session = Session {
        google,
        stdin,
        progress: receiver.clone(),
        task,
    };
    let result = tokio::time::timeout(LINK_WAIT, async {
        loop {
            let found = {
                let progress = receiver.borrow_and_update();
                (
                    link(kind, &progress.lines),
                    progress.exit,
                    progress.lines.clone(),
                )
            };
            match found {
                (Some(found), _, _) => return Ok(found),
                (None, Some(_), lines) => return Err(failure(&lines, google)),
                _ => {}
            }
            if receiver.changed().await.is_err() {
                return Err("Sign-in did not start.".to_owned());
            }
        }
    })
    .await;
    let (url, code) = match result {
        Ok(Ok(found)) => found,
        Ok(Err(message)) => return Err(error(502, message)),
        Err(_) => return Err(error(504, "The provider did not show a sign-in link.")),
    };
    sessions.insert(id.to_owned(), session);
    Ok(json!({"started":true,"url":url,"code":code,"needsCode":kind == "claude" || google}))
}

/// Sends a pasted authorization code to the running sign-in for `id` and
/// waits for the CLI to finish.
pub(crate) async fn submit(id: &str, code: &str) -> Result<()> {
    let code = code.trim();
    if code.is_empty() || code.len() > 4096 || code.chars().any(char::is_control) {
        return Err(error(400, "Paste the code from the sign-in page."));
    }
    let (mut receiver, google) = {
        let mut sessions = SESSIONS.lock().await;
        let session = sessions
            .get_mut(id)
            .ok_or_else(|| error(409, "This sign-in expired. Start it again."))?;
        let stdin = session
            .stdin
            .as_mut()
            .ok_or_else(|| error(409, "This sign-in expired. Start it again."))?;
        let written = async {
            stdin.write_all(code.as_bytes()).await?;
            stdin.write_all(b"\n").await?;
            stdin.flush().await
        };
        if !tokio::time::timeout(CODE_WAIT, written)
            .await
            .is_ok_and(|result| result.is_ok())
        {
            sessions.remove(id);
            return Err(error(409, "This sign-in expired. Start it again."));
        }
        session.stdin = None;
        (session.progress.clone(), session.google)
    };
    let finished = tokio::time::timeout(CODE_WAIT, async {
        loop {
            let progress = receiver.borrow_and_update().clone();
            if let Some(exit) = progress.exit {
                return (exit, progress.lines);
            }
            if receiver.changed().await.is_err() {
                return (-1, progress.lines);
            }
        }
    })
    .await;
    let mut sessions = SESSIONS.lock().await;
    if sessions
        .get(id)
        .is_some_and(|session| receiver.same_channel(&session.progress))
    {
        sessions.remove(id);
    }
    match finished {
        Ok((0, _)) => Ok(()),
        Ok((_, lines)) => Err(error(400, failure(&lines, google))),
        Err(_) => Err(error(504, "Sign-in did not finish. Start it again.")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(text: &str) -> Vec<String> {
        text.lines().map(clean).collect()
    }

    #[test]
    fn codex_link_has_the_device_code() -> std::result::Result<(), String> {
        let output = lines(
            "Welcome to Codex [v\x1b[90m0.170.0\x1b[0m]\n\
             1. Open this link in your browser and sign in to your account\n   \x1b[94mhttps://auth.openai.com/codex/device\x1b[0m\n\n\
             2. Enter this one-time code \x1b[90m(expires in 15 minutes)\x1b[0m\n   \x1b[94m5J47-9AEJ8\x1b[0m\n",
        );
        let found = link("codex", &output).ok_or("no link")?;
        if found
            != (
                "https://auth.openai.com/codex/device".into(),
                Some("5J47-9AEJ8".into()),
            )
        {
            return Err(format!("{found:?}"));
        }
        if link("codex", &output[..3]).is_some() {
            return Err("link without its code".into());
        }
        Ok(())
    }

    #[test]
    fn claude_link_and_failure() -> std::result::Result<(), String> {
        let output = lines(
            "Opening browser to sign in…\nIf the browser didn't open, visit:\nhttps://claude.ai/oauth/authorize?code=true&state=abc\nPaste code here if prompted > ",
        );
        let found = link("claude", &output).ok_or("no link")?;
        if found
            != (
                "https://claude.ai/oauth/authorize?code=true&state=abc".into(),
                None,
            )
        {
            return Err(format!("{found:?}"));
        }
        let failed =
            lines("Paste code here if prompted > Couldn't log in: That code wasn't accepted.\n");
        if failure(&failed, false) != "That code wasn't accepted." {
            return Err(failure(&failed, false));
        }
        Ok(())
    }

    #[test]
    fn antigravity_link_can_be_read_before_the_paste_prompt() -> std::result::Result<(), String> {
        // Recorded from agy 1.5.25 with the session-specific query values removed.
        let url = "https://accounts.google.com/o/oauth2/auth?access_type=offline&code_challenge_method=S256&redirect_uri=https%3A%2F%2Fantigravity.google%2Foauth-callback&response_type=code";
        let output = lines(&format!(
            "Open this link in a browser to log in with Google:\n\n  {url}\n\nThen paste the authorization code, or the full URL of the page you land on, and press Enter:"
        ));
        assert_eq!(link("antigravity", &output), Some((url.into(), None)));
        assert_eq!(link("antigravity", &output[..4]), Some((url.into(), None)));
        assert_eq!(link("antigravity", &output[..2]), None);
        let cancelled = lines("login cancelled: no authorization code was entered");
        assert_eq!(
            failure(&cancelled, true),
            "login cancelled: no authorization code was entered"
        );
        let rejected = lines(&format!(
            "could not exchange https://antigravity.google/oauth-callback?code=fixture\n{url}"
        ));
        assert_eq!(
            failure(&rejected, true),
            "Google sign-in did not finish. Start it again."
        );
        Ok(())
    }
}
