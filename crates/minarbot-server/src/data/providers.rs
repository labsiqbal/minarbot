use super::*;
use serde::{de::IgnoredAny, Deserialize};
use std::time::Duration;

const DEFAULT_TURN_IDLE_TIMEOUT_MS: u64 = 10 * 60 * 1000;
const DEFAULT_TURN_MAX_MS: u64 = 60 * 60 * 1000;
const MIN_TURN_TIMEOUT_MS: u64 = 1;
const MAX_TURN_TIMEOUT_MS: u64 = 24 * 60 * 60 * 1000;

#[derive(Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Options {
    pub default_model: Option<String>,
    pub timeout: Option<u64>,
    pub turn_idle_timeout_ms: Option<u64>,
    #[serde(skip)]
    pub turn_max_ms: Option<u64>,
    pub concurrency: Option<Value>,
    pub project_root: Option<String>,
    /// Settings of the single provider account older releases read. Models
    /// are reached only through provider instances, so these keys are
    /// accepted and ignored: a config that still holds them keeps loading.
    #[serde(rename = "baseURL")]
    _base_url: Option<IgnoredAny>,
    _api_key: Option<IgnoredAny>,
    _provider: Option<IgnoredAny>,
    _accounts: Option<IgnoredAny>,
    _stream: Option<IgnoredAny>,
    _stream_termination: Option<IgnoredAny>,
    _max_tokens: Option<IgnoredAny>,
}

#[derive(Clone, PartialEq, Eq)]
pub struct Account {
    pub id: String,
    pub name: String,
    pub family: String,
    pub base: String,
    pub key: Option<String>,
    pub model: String,
    pub stream: bool,
    pub termination: String,
    pub max_tokens: u64,
    pub source: &'static str,
}

pub fn openai_address(base: &str) -> crate::db::Result<url::Url> {
    let url = url::Url::parse(base)
        .map_err(|_| "Invalid OpenAI-compatible Base URL. Use an absolute URL.")?;
    if !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || !matches!(url.scheme(), "https" | "http")
    {
        return Err("Invalid OpenAI-compatible Base URL.".into());
    }
    let Some(host) = url.host() else {
        return Err("Invalid OpenAI-compatible Base URL.".into());
    };
    let private_or_local = match host {
        url::Host::Ipv4(ip) => {
            if ip.is_link_local() {
                return Err("Link-local addresses are not permitted.".into());
            }
            let oct = ip.octets();
            ip.is_loopback() || ip.is_private() || (oct[0] == 100 && (64..=127).contains(&oct[1]))
        }
        url::Host::Ipv6(ip) => {
            if ip.is_unicast_link_local() {
                return Err("Link-local addresses are not permitted.".into());
            }
            ip.is_loopback() || ip.is_unique_local()
        }
        url::Host::Domain(domain) => {
            let d = domain.to_ascii_lowercase();
            if d == "metadata.google.internal" {
                return Err("Cloud metadata hosts are not permitted.".into());
            }
            d == "localhost"
                || d.ends_with(".localhost")
                || d.ends_with(".local")
                || d.ends_with(".ts.net")
        }
    };
    if url.scheme() == "http" && !private_or_local {
        return Err("Public OpenAI-compatible endpoints must use HTTPS.".into());
    }
    Ok(url)
}

#[cfg(test)]
pub fn address(base: &str) -> crate::db::Result<url::Url> {
    let url = url::Url::parse(base)
        .map_err(|_| "Invalid provider instance address. Use an absolute URL.")?;
    if !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || !(url.scheme() == "https"
            || url.scheme() == "http"
                && matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]")))
    {
        return Err("Invalid provider instance address.".into());
    }
    Ok(url)
}

fn timeout_environment(name: &str) -> crate::db::Result<Option<u64>> {
    match std::env::var(name) {
        Err(std::env::VarError::NotPresent) => Ok(None),
        raw => raw
            .ok()
            .and_then(|value| value.parse::<u64>().ok())
            .filter(|value| (MIN_TURN_TIMEOUT_MS..=MAX_TURN_TIMEOUT_MS).contains(value))
            .map(Some)
            .ok_or_else(|| format!("{name} must be a valid timeout in milliseconds").into()),
    }
}

impl Options {
    pub fn turn_idle_timeout(&self) -> Duration {
        Duration::from_millis(
            self.turn_idle_timeout_ms
                .unwrap_or(DEFAULT_TURN_IDLE_TIMEOUT_MS),
        )
    }

    pub fn turn_max_timeout(&self) -> Duration {
        Duration::from_millis(self.turn_max_ms.unwrap_or(DEFAULT_TURN_MAX_MS))
    }

    pub fn environment() -> crate::db::Result<Self> {
        Ok(Self {
            default_model: std::env::var("MINARBOT_MODEL").ok(),
            timeout: std::env::var("MINARBOT_TIMEOUT")
                .ok()
                .and_then(|value| value.parse().ok()),
            concurrency: None,
            project_root: std::env::var("MINARBOT_PROJECT_ROOT").ok(),
            turn_idle_timeout_ms: timeout_environment("MINARBOT_TURN_IDLE_TIMEOUT_MS")?,
            turn_max_ms: timeout_environment("MINARBOT_TURN_MAX_MS")?,
            ..Self::default()
        })
    }

    pub fn validate(&self) -> crate::db::Result<()> {
        if self
            .concurrency
            .as_ref()
            .is_some_and(|value| !integer(value, 1, 32))
        {
            return Err("Concurrency must be an integer from 1 to 32".into());
        }
        if self
            .turn_idle_timeout_ms
            .is_some_and(|value| !(MIN_TURN_TIMEOUT_MS..=MAX_TURN_TIMEOUT_MS).contains(&value))
        {
            return Err("Turn idle timeout must be a valid timeout in milliseconds".into());
        }
        Ok(())
    }
}

pub(crate) fn valid_model_id(id: &str) -> bool {
    !id.is_empty()
        && id.trim() == id
        && id.encode_utf16().count() <= 160
        && !id.chars().any(|c| c < ' ' || c == '\u{7f}')
}

pub(crate) fn accounts_at(db: &Connection) -> Result<Vec<Account>> {
    Ok(all(
        db,
        "SELECT id,display_name,kind FROM provider_instances WHERE enabled=1 ORDER BY rowid",
        [],
    )?
    .into_iter()
    .map(|row| Account {
        id: string(&row, "id").to_owned(),
        name: string(&row, "display_name").to_owned(),
        family: string(&row, "kind").to_owned(),
        base: format!("instance://{}", string(&row, "id")),
        key: None,
        model: String::new(),
        stream: false,
        termination: "marker".into(),
        max_tokens: 4096,
        source: "instance",
    })
    .collect())
}

pub(crate) fn validate_metadata(value: &Value) -> Result<()> {
    if value.as_array().is_some_and(|values| values.len() <= 64) {
        Ok(())
    } else {
        Err(error(400, "Invalid provider instance metadata."))
    }
}

pub fn usage(db: &Connection, q: &[(String, String)]) -> Result<Value> {
    let cursor = param(q, "before");
    let before = cursor
        .map(str::parse::<i64>)
        .transpose()
        .ok()
        .flatten()
        .unwrap_or(9_007_199_254_740_991);
    if q.iter().any(|(key, _)| key != "before")
        || cursor.is_some_and(|value| value.is_empty() || value.starts_with('0'))
    {
        return Err(error(400, "Invalid usage position."));
    }
    let calls = all(
        db,
        "SELECT provider_calls.*,agents.name AS agent_name FROM provider_calls JOIN agents ON agents.id=provider_calls.agent WHERE seq<? ORDER BY seq DESC LIMIT 51",
        [before],
    )?;
    let summary = one(
        db,
        "SELECT count(*) AS calls,count(*) FILTER(WHERE status='pending') AS pending,count(*) FILTER(WHERE status='failed') AS failed,count(*) FILTER(WHERE status='interrupted') AS interrupted,CAST(sum(input_tokens) AS TEXT) AS input_tokens,CAST(sum(output_tokens) AS TEXT) AS output_tokens,CAST(sum(total_tokens) AS TEXT) AS total_tokens,CAST(sum(cache_read_tokens) AS TEXT) AS cache_read_tokens,CAST(sum(cache_write_tokens) AS TEXT) AS cache_write_tokens,count(*) FILTER(WHERE input_tokens IS NULL) AS unknown_input,count(*) FILTER(WHERE output_tokens IS NULL) AS unknown_output,count(*) FILTER(WHERE total_tokens IS NULL) AS unknown_total FROM provider_calls",
        [],
    )?
    .ok_or_else(Failure::storage)?;
    let transcription = if table(db, "transcriptions")? {
        one(db,"SELECT count(*) AS calls,count(*) FILTER(WHERE status='pending') AS pending,count(*) FILTER(WHERE status='uncertain') AS uncertain,count(*) FILTER(WHERE status='cancelled') AS cancelled,count(*) FILTER(WHERE usage IS NULL OR usage='null') AS unknown,CAST(sum(json_extract(usage,'$.input_tokens')) AS TEXT) AS input_tokens,CAST(sum(json_extract(usage,'$.output_tokens')) AS TEXT) AS output_tokens,CAST(sum(json_extract(usage,'$.total_tokens')) AS TEXT) AS total_tokens,sum(json_extract(usage,'$.seconds')) AS seconds FROM transcriptions",[])? .unwrap_or(json!({"calls":0,"pending":0,"uncertain":0,"cancelled":0,"unknown":0,"input_tokens":null,"output_tokens":null,"total_tokens":null,"seconds":null}))
    } else {
        json!({"calls":0,"pending":0,"uncertain":0,"cancelled":0,"unknown":0,"input_tokens":null,"output_tokens":null,"total_tokens":null,"seconds":null})
    };
    Ok(json!({
        "summary": summary,
        "next_before": if calls.len() > 50 { calls[49]["seq"].clone() } else { Value::Null },
        "calls": calls.into_iter().take(50).collect::<Vec<_>>(),
        "transcription": transcription
    }))
}

pub(crate) fn format_timeout(timeout: Duration) -> String {
    let millis = timeout.as_millis();
    if millis > 0 && millis.is_multiple_of(60_000) {
        format!("{} min", millis / 60_000)
    } else if millis.is_multiple_of(1000) {
        format!("{} s", millis / 1000)
    } else {
        format!("{millis} ms")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn openai_address_allows_https_and_private_http_but_blocks_link_local() {
        for ok_url in [
            "http://127.0.0.1:8000/v1",
            "http://localhost:11434/v1",
            "http://192.168.1.25:8000/v1",
            "http://100.101.102.103:8000/v1",
            "http://nuc.tailcf7779.ts.net:8000/v1",
            "https://openrouter.ai/api/v1",
        ] {
            assert!(openai_address(ok_url).is_ok(), "{ok_url}");
        }
        for bad_url in [
            "http://openrouter.ai/api/v1",
            "http://169.254.169.254/latest/meta-data",
            "https://169.254.169.254/v1",
            "https://user:pass@openrouter.ai/api/v1",
            "https://openrouter.ai/api/v1?key=secret",
        ] {
            assert!(openai_address(bad_url).is_err(), "{bad_url}");
        }
    }

    #[test]
    fn provider_address_rejects_credentials_and_public_http() {
        assert!(address("http://127.0.0.1:4317/v1").is_ok());
        for value in [
            "http://example.test/v1",
            "https://user:password@example.test/v1",
            "https://example.test/v1?token=secret",
        ] {
            assert!(address(value).is_err(), "{value}");
        }
    }

    #[test]
    fn usage_includes_transcription_receipts() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(
            "CREATE TABLE agents(id TEXT PRIMARY KEY,name TEXT NOT NULL);
             CREATE TABLE provider_calls(seq INTEGER PRIMARY KEY,agent TEXT,status TEXT,input_tokens INTEGER,output_tokens INTEGER,total_tokens INTEGER,cache_read_tokens INTEGER,cache_write_tokens INTEGER);
             CREATE TABLE transcriptions(status TEXT,usage TEXT);",
        )?;
        db.execute("INSERT INTO agents VALUES('agent','Agent')", [])?;
        db.execute(
            "INSERT INTO provider_calls VALUES(1,'agent','received',2,3,5,1,0)",
            [],
        )?;
        db.execute(
            "INSERT INTO transcriptions VALUES('done','{\"input_tokens\":7,\"output_tokens\":11,\"total_tokens\":18,\"seconds\":2.5}')",
            [],
        )?;

        let result = usage(&db, &[])?;
        assert_eq!(result["summary"]["calls"], 1);
        assert_eq!(result["summary"]["cache_read_tokens"], "1");
        assert_eq!(result["summary"]["cache_write_tokens"], "0");
        assert_eq!(result["transcription"]["calls"], 1);
        assert_eq!(result["transcription"]["input_tokens"], "7");
        assert_eq!(result["transcription"]["total_tokens"], "18");
        assert_eq!(result["transcription"]["seconds"], 2.5);
        Ok(())
    }
}
