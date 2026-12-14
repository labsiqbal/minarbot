//! Takes what identifies the owner out of a recorded engine exchange before
//! it is checked in: home, checkout and data paths, the user and host names, e-mail
//! addresses, tokens and keys, account and installation ids, and what the
//! owner's own engine set-up adds (MCP server names, hook output, skills).
//! [`Scrubber::verify`] refuses a file in which any of them is left.

use crate::Result;
use serde_json::{Map, Value};
use std::{collections::BTreeMap, path::Path, sync::Mutex};

/// Values under these keys identify an account, an installation or a machine.
const PRIVATE_KEYS: [&str; 19] = [
    "accountId",
    "account_id",
    "userId",
    "user_id",
    "email",
    "organizationId",
    "organization_id",
    "installationId",
    "serverName",
    "balance",
    "planType",
    "chatgptAccountId",
    "apiKeySource",
    "userAgent",
    "stored_login_organization_uuid",
    "organization",
    "subscriptionType",
    "tier",
    // The owner's PATH names the tools installed in their home.
    "PATH",
];

/// Lists of the owner's own engine set-up.
const OWNER_LISTS: [&str; 8] = [
    "slash_commands",
    "commands",
    "availableCommands",
    "skills",
    "plugins",
    "agents",
    "output_style",
    "memory_paths",
];

pub(super) struct Scrubber {
    replacements: Vec<(String, String)>,
    servers: Mutex<BTreeMap<String, String>>,
    email: regex::Regex,
    token: regex::Regex,
}

impl Scrubber {
    pub(super) fn new(data: &Path) -> Result<Self> {
        let home = std::env::var("HOME").unwrap_or_default();
        let user = std::env::var("USER")
            .ok()
            .or_else(|| {
                Path::new(&home)
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
            })
            .unwrap_or_default();
        let host = std::fs::read_to_string("/etc/hostname")
            .unwrap_or_default()
            .trim()
            .to_owned();
        let mut replacements = vec![
            (
                data.to_string_lossy().into_owned(),
                "/tmp/minarbot-engine-smoke".to_owned(),
            ),
            (
                std::env::temp_dir()
                    .to_string_lossy()
                    .trim_end_matches('/')
                    .to_owned(),
                "/tmp".to_owned(),
            ),
            // The checkout path names the owner's folders; it comes before
            // the home it sits in.
            (
                std::env::current_dir()?.to_string_lossy().into_owned(),
                "/opt/minarbot".to_owned(),
            ),
            (home, "/home/owner".to_owned()),
        ];
        for name in [user, host] {
            if name.len() >= 3 {
                replacements.push((name.clone(), "owner".to_owned()));
                replacements.push((name.to_lowercase(), "owner".to_owned()));
                replacements.push((name.to_uppercase(), "OWNER".to_owned()));
            }
        }
        replacements.retain(|(from, _)| from.len() >= 3);
        Ok(Self {
            replacements,
            servers: Mutex::new(BTreeMap::new()),
            email: regex::Regex::new(r"[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}")?,
            token: regex::Regex::new(
                r"Bearer [A-Za-z0-9._~+/=-]{16,}|eyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+|sk-[A-Za-z0-9_-]{16,}|gh[pousr]_[A-Za-z0-9]{20,}|ya29\.[A-Za-z0-9_-]+",
            )?,
        })
    }

    /// The placeholder for one of the owner's MCP servers.
    fn server(&self, name: &str) -> String {
        if name == "minarbot" {
            return name.to_owned();
        }
        let Ok(mut servers) = self.servers.lock() else {
            return "server".to_owned();
        };
        let next = format!("server-{}", servers.len() + 1);
        servers.entry(name.to_owned()).or_insert(next).clone()
    }

    pub(super) fn text(&self, text: &str) -> String {
        let mut text = text.to_owned();
        for (from, to) in &self.replacements {
            text = text.replace(from.as_str(), to);
        }
        let text = self.email.replace_all(&text, "owner@example.com");
        let text = self.token.replace_all(&text, "[token]").into_owned();
        // Tool names carry the MCP server: mcp__<server>__<tool>.
        match text
            .strip_prefix("mcp__")
            .and_then(|rest| rest.split_once("__"))
        {
            Some((server, _)) if server != "minarbot" => {
                format!("mcp__{}__tool", self.server(server))
            }
            _ => text,
        }
    }

    pub(super) fn value(&self, value: Value) -> Value {
        self.walk(value, None)
    }

    fn walk(&self, value: Value, key: Option<&str>) -> Value {
        match value {
            // Minarbot's own MCP server name is not the owner's.
            Value::String(text) if text == "minarbot" => Value::String(text),
            Value::String(_) | Value::Object(_)
                if key.is_some_and(|key| PRIVATE_KEYS.contains(&key)) =>
            {
                Value::String("[redacted]".into())
            }
            Value::String(text) => Value::String(self.text(&text)),
            Value::Array(items) if key.is_some_and(|key| OWNER_LISTS.contains(&key)) => {
                Value::Array(
                    items
                        .into_iter()
                        .take(1)
                        .map(|_| Value::String("[owner set-up]".into()))
                        .collect(),
                )
            }
            Value::Array(items) => {
                Value::Array(items.into_iter().map(|item| self.walk(item, key)).collect())
            }
            Value::Object(map) => Value::Object(self.object(map)),
            other => other,
        }
    }

    fn object(&self, map: Map<String, Value>) -> Map<String, Value> {
        // Codex reports the owner's MCP servers and hooks by name and output;
        // Claude Code lists its MCP servers in its first message.
        let server_entry = map.contains_key("status")
            && map.get("name").is_some_and(Value::is_string)
            && (map.contains_key("durationMs") || map.len() <= 3);
        let hook_output = map
            .get("kind")
            .is_some_and(|kind| kind == "context" || kind == "feedback")
            && map.contains_key("text");
        map.into_iter()
            .map(|(key, value)| {
                let value = match (key.as_str(), value) {
                    ("name", Value::String(name)) if server_entry => {
                        Value::String(self.server(&name))
                    }
                    ("text", Value::String(_)) if hook_output => {
                        Value::String("[hook output]".into())
                    }
                    (key, value) => self.walk(value, Some(key)),
                };
                (key, value)
            })
            .collect()
    }

    /// Fails when `text` still holds anything that identifies the owner.
    pub(super) fn verify(&self, text: &str, path: &Path) -> Result<()> {
        let leaked = self
            .replacements
            .iter()
            .map(|(from, _)| from.as_str())
            .filter(|from| from.len() >= 3 && *from != "/tmp")
            .find(|from| text.contains(from))
            .map(str::to_owned)
            .or_else(|| self.token.find(text).map(|found| found.as_str().to_owned()))
            .or_else(|| {
                self.email
                    .find_iter(text)
                    .find(|found| found.as_str() != "owner@example.com")
                    .map(|found| found.as_str().to_owned())
            });
        match leaked {
            Some(leak) => Err(format!(
                "{} still contains private text ({} characters); not written.",
                path.display(),
                leak.len()
            )
            .into()),
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Scrubber;
    use serde_json::json;
    use std::path::Path;

    #[test]
    fn takes_out_accounts_keys_and_the_owners_set_up() -> crate::Result<()> {
        let scrubber = Scrubber::new(Path::new("/tmp/minarbot-engine-smoke-data"))?;
        let recorded = json!({
            "account": {"email": "someone@corp.dev", "organization": "Corp", "subscriptionType": "Max"},
            "stored_login_organization_uuid": "496e5060-0000-4000-8000-000000000000",
            "tier": {"name": "Ultra", "id": "ultra-tier"},
            "config": {"shell_environment_policy.set": {"PATH": "/opt/tools/bin:/usr/bin"}},
            "commands": [{"name": "compact"}, {"name": "owner-skill", "description": "Writes copy"}],
            "availableCommands": [{"name": "owner-skill"}],
            "mcpServers": [{"name": "minarbot", "headers": [{"name": "Authorization", "value": "Bearer gCeSsd2HAvfvR_u2B_57iplr"}]}],
            "elicitation": {"serverName": "minarbot"},
            "remoteControl": {"serverName": "owner-laptop"},
            "tools": ["Bash", "mcp__notes__search", "mcp__minarbot__run_shell"],
        });
        let text = scrubber.value(recorded).to_string();
        for private in [
            "someone@corp.dev",
            "Corp",
            "Max",
            "496e5060",
            "Ultra",
            "/opt/tools",
            "owner-skill",
            "Writes copy",
            "gCeSsd2HAvfvR",
            "notes",
            "owner-laptop",
        ] {
            if text.contains(private) {
                return Err(format!("{private:?} is left in {text}").into());
            }
        }
        for kept in [
            "mcp__minarbot__run_shell",
            "mcp__server-1__tool",
            "[owner set-up]",
            "Authorization",
            r#""serverName":"minarbot""#,
        ] {
            if !text.contains(kept) {
                return Err(format!("{kept:?} is missing from {text}").into());
            }
        }
        scrubber.verify(&text, Path::new("scrubbed.jsonl"))
    }
}
