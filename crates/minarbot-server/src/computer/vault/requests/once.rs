//! Each running turn owns its own set. Dropping the active turn drops its
//! remaining fields, including on interruption. The timer holds only a weak
//! handle, so a long task cannot retain a forgotten credential indefinitely.
use super::*;
use crate::sync::Mutex;
use std::{
    collections::{BTreeMap, HashMap},
    sync::Arc,
    time::{Duration, Instant},
};

const TTL: Duration = Duration::from_secs(15 * 60);

pub(crate) fn is_reference(entry: &str) -> bool {
    entry.strip_prefix("once:").is_some_and(data::uuid)
}

pub(super) struct Fields(BTreeMap<&'static str, String>);

impl Fields {
    pub(super) fn login(username: String, password: String) -> Self {
        Self(BTreeMap::from([
            ("username", username),
            ("password", password),
        ]))
    }
    pub(super) fn single(value: String) -> Self {
        Self(BTreeMap::from([("value", value)]))
    }
    pub(super) fn iter(&self) -> impl Iterator<Item = (&'static str, &str)> {
        self.0.iter().map(|(k, v)| (*k, v.as_str()))
    }
}

pub(super) struct Item {
    agent: String,
    origin: String,
    command: Option<String>,
    expires: Instant,
    fields: Fields,
}

impl Item {
    pub(super) fn new(agent: &str, origin: &str, command: Option<&str>, fields: Fields) -> Self {
        Self {
            agent: agent.into(),
            origin: origin.into(),
            command: command.map(str::to_owned),
            expires: Instant::now() + TTL,
            fields,
        }
    }

    fn permits(&self, agent: &str, command: Option<&str>) -> bool {
        self.expires > Instant::now() && self.agent == agent && self.command.as_deref() == command
    }
}

#[derive(Default, Clone)]
pub(crate) struct Inputs(Arc<Mutex<HashMap<String, Item>>>);

fn expired() -> Failure {
    error(
        403,
        "This private input is unavailable or has expired. Ask the owner again.",
    )
}

impl Inputs {
    pub(super) fn install(&self, reference: String, item: Item) {
        let weak = Arc::downgrade(&self.0);
        let expiry = item.expires;
        self.0.lock().insert(reference.clone(), item);
        crate::supervisor::spawn("vault input expiry", async move {
            tokio::time::sleep_until(expiry.into()).await;
            if let Some(items) = weak.upgrade() {
                items.lock().remove(&reference);
            }
        });
    }

    pub(crate) fn field(
        &self,
        agent: &str,
        reference: &str,
        field: &str,
    ) -> Result<(String, String)> {
        let mut items = self.0.lock();
        let item = items
            .get_mut(reference)
            .filter(|x| x.permits(agent, None))
            .ok_or_else(expired)?;
        let result = (
            item.origin.clone(),
            item.fields.0.remove(field).ok_or_else(expired)?,
        );
        if item.fields.0.is_empty() {
            items.remove(reference);
        }
        Ok(result)
    }

    /// The caller passes only the fixed wrapper and public command to exec.
    /// Field values arrive over stdin and become mode-0600 files inside
    /// `$TMPDIR/private/` (mode 0700), which resolves to `/tmp/private/` inside
    /// Linux's private tmpfs and to the per-call scratch directory on macOS.
    /// Neither the host workspace nor argv stages them.
    pub(crate) fn shell(
        &self,
        agent: &str,
        reference: &str,
        command: &str,
    ) -> Result<(String, Vec<u8>)> {
        let mut items = self.0.lock();
        if !items
            .get(reference)
            .is_some_and(|item| item.permits(agent, Some(command)))
        {
            return Err(expired());
        }
        let item = items.remove(reference).ok_or_else(expired)?;
        let mut wrapper = String::from(
            "set -e\numask 077\npriv=\"${TMPDIR:-/tmp}/private\"\nmkdir -m 0700 \"$priv\"\n",
        );
        let mut input = Vec::new();
        // Labels are fixed by Fields. Validation rules out line breaks.
        for (field, value) in item.fields.iter() {
            wrapper.push_str(&format!(
                "IFS= read -r secret\nprintf '%s' \"$secret\" > \"$priv/{field}\"\nunset secret\n"
            ));
            input.extend_from_slice(value.as_bytes());
            input.push(b'\n');
        }
        wrapper.push_str("exec /bin/sh -c \"$1\" >/dev/null 2>&1");
        Ok((wrapper, input))
    }

    #[cfg(all(test, target_os = "macos"))]
    pub(crate) fn install_single_for_command(
        &self,
        reference: String,
        agent: &str,
        command: &str,
        value: String,
    ) {
        self.install(
            reference,
            Item::new(agent, "", Some(command), Fields::single(value)),
        );
    }

    /// Consumes a single-use `"secret"` value bound to one exact command (for
    /// example a fixed server-chosen host-repair sudo command).
    pub(crate) fn take_command_secret(
        &self,
        agent: &str,
        reference: &str,
        command: &str,
    ) -> Result<String> {
        let mut items = self.0.lock();
        if !items
            .get(reference)
            .is_some_and(|item| item.permits(agent, Some(command)))
        {
            return Err(expired());
        }
        let mut item = items.remove(reference).ok_or_else(expired)?;
        item.fields.0.remove("value").ok_or_else(expired)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn each_field_is_bound_to_one_agent_and_one_controlled_use() -> Result<()> {
        let inputs = Inputs::default();
        let id = "once:test";
        let item = Item::new(
            "agent",
            "https://example.org",
            None,
            Fields::login("name".into(), "hidden".into()),
        );
        inputs.install(id.into(), item);
        assert!(Inputs::default().field("agent", id, "password").is_err());
        assert!(inputs.field("other", id, "password").is_err());
        assert!(inputs.shell("agent", id, "ls").is_err());
        assert_eq!(
            inputs.field("agent", id, "username")?,
            ("https://example.org".into(), "name".into())
        );
        assert!(inputs.field("agent", id, "username").is_err());
        assert_eq!(inputs.field("agent", id, "password")?.1, "hidden");
        assert!(inputs.field("agent", id, "password").is_err());
        Ok(())
    }

    #[tokio::test]
    async fn command_and_expiry_cannot_be_bypassed() -> Result<()> {
        let inputs = Inputs::default();
        let item = || {
            Item::new(
                "a",
                "",
                Some("test -s /tmp/private/value"),
                Fields::single("dummy $ ( ' \\ ".into()),
            )
        };
        let mut expired = item();
        expired.expires = Instant::now();
        inputs.install("old".into(), expired);
        let command = "test -s /tmp/private/value";
        assert!(inputs.shell("a", "old", command).is_err());
        inputs.install("current".into(), item());
        assert!(inputs.field("a", "current", "value").is_err());
        assert!(inputs.shell("a", "current", "ls").is_err());
        let (wrapper, raw) = inputs.shell("a", "current", command)?;
        assert!(!wrapper.contains("dummy"));
        assert!(wrapper.contains("${TMPDIR:-/tmp}/private"));
        assert!(wrapper.contains("umask 077"));
        assert!(wrapper.contains("mkdir -m 0700"));
        assert_eq!(raw, b"dummy $ ( ' \\ \n");
        assert!(inputs.shell("a", "current", command).is_err());

        let cmd = "sudo sh -c 'DEBIAN_FRONTEND=noninteractive apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y bubblewrap'";
        inputs.install(
            "sudo-ref".into(),
            Item::new("guide", "", Some(cmd), Fields::single("pw-once".into())),
        );
        assert!(inputs
            .take_command_secret("other", "sudo-ref", cmd)
            .is_err());
        assert!(inputs
            .take_command_secret("guide", "sudo-ref", "sudo rm -rf /")
            .is_err());
        assert_eq!(
            inputs.take_command_secret("guide", "sudo-ref", cmd)?,
            "pw-once"
        );
        assert!(inputs
            .take_command_secret("guide", "sudo-ref", cmd)
            .is_err());
        Ok(())
    }
}
