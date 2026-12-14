use serde::{
    de::{self, MapAccess, SeqAccess, Visitor},
    Deserialize, Deserializer,
};
use serde_json::{Map, Value};
use std::fmt;

#[derive(Clone, Debug)]
pub struct Failure {
    pub status: u16,
    pub code: &'static str,
    pub message: String,
    pub retryable: bool,
    pub details: Option<Value>,
}
impl Failure {
    pub fn new(status: u16, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            message: message.into(),
            retryable: false,
            details: None,
        }
    }
    pub fn storage() -> Self {
        let mut error = Self::new(
            500,
            "storage_failed",
            "Save failed. Repeat the same request.",
        );
        error.retryable = true;
        error
    }
}
/// What the owner reads when a statement failed for a reason that does not
/// pass by itself.
pub const STORAGE_FAILED: &str = "Save failed. Details are in the server log.";

impl From<rusqlite::Error> for Failure {
    /// Logs SQLite's message with the place that ran the statement (the `?`
    /// that converted the error). Every failed statement may be repeated:
    /// the work around it is undone, and automation tries its item again on
    /// its next pass. Only a busy or locked database passes by itself, so
    /// only then is the owner asked to repeat the request.
    #[track_caller]
    fn from(error: rusqlite::Error) -> Self {
        let at = std::panic::Location::caller();
        log(format!(
            "Minarbot: database error at {}:{}:{}: {error}",
            at.file(),
            at.line(),
            at.column()
        ));
        let mut failure = Self::storage();
        if !matches!(
            error.sqlite_error_code(),
            Some(rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked)
        ) {
            failure.message = STORAGE_FAILED.to_owned();
        }
        failure
    }
}

fn log(line: String) {
    // Writing to stderr must not panic. Tests keep the line to read it.
    #[cfg(not(test))]
    {
        use std::io::Write;
        let _ = writeln!(std::io::stderr(), "{line}");
    }
    #[cfg(test)]
    {
        eprintln!("{line}");
        tests::LOGGED.lock().push(line);
    }
}
struct Unique(Value);
impl<'de> Deserialize<'de> for Unique {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Json;
        impl<'de> Visitor<'de> for Json {
            type Value = Value;
            fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
                formatter.write_str("JSON value")
            }
            fn visit_bool<E: de::Error>(self, value: bool) -> Result<Value, E> {
                Ok(value.into())
            }
            fn visit_i64<E: de::Error>(self, value: i64) -> Result<Value, E> {
                Ok(value.into())
            }
            fn visit_u64<E: de::Error>(self, value: u64) -> Result<Value, E> {
                Ok(value.into())
            }
            fn visit_f64<E: de::Error>(self, value: f64) -> Result<Value, E> {
                serde_json::Number::from_f64(value)
                    .map(Value::Number)
                    .ok_or_else(|| E::custom("Invalid JSON number"))
            }
            fn visit_str<E: de::Error>(self, value: &str) -> Result<Value, E> {
                Ok(value.into())
            }
            fn visit_string<E: de::Error>(self, value: String) -> Result<Value, E> {
                Ok(value.into())
            }
            fn visit_unit<E: de::Error>(self) -> Result<Value, E> {
                Ok(Value::Null)
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut sequence: A) -> Result<Value, A::Error> {
                let mut result = Vec::new();
                while let Some(Unique(value)) = sequence.next_element()? {
                    result.push(value);
                }
                Ok(Value::Array(result))
            }
            fn visit_map<A: MapAccess<'de>>(self, mut object: A) -> Result<Value, A::Error> {
                let mut result = Map::new();
                while let Some((key, Unique(value))) = object.next_entry::<String, Unique>()? {
                    if result.contains_key(&key) {
                        return Err(de::Error::custom(format!("Duplicate JSON key: {key}.")));
                    }
                    result.insert(key, value);
                }
                Ok(Value::Object(result))
            }
        }
        deserializer.deserialize_any(Json).map(Unique)
    }
}
pub fn parse_json(bytes: &[u8]) -> Result<Value, Failure> {
    let raw = std::str::from_utf8(bytes)
        .map_err(|_| Failure::new(400, "invalid_json", "Body must be UTF-8."))?;
    let Unique(value) = serde_json::from_str(raw).map_err(|error| {
        let text = error.to_string();
        if text.starts_with("Duplicate JSON key:") {
            Failure::new(
                400,
                "duplicate_key",
                text.split(" at line ")
                    .next()
                    .unwrap_or("Duplicate JSON key."),
            )
        } else {
            Failure::new(400, "invalid_json", "Invalid JSON.")
        }
    })?;
    fn depth(value: &Value, level: usize) -> bool {
        level <= 64
            && match value {
                Value::Array(values) => values.iter().all(|value| depth(value, level + 1)),
                Value::Object(values) => values.values().all(|value| depth(value, level + 1)),
                _ => true,
            }
    }
    if !depth(&value, 0) {
        return Err(Failure::new(
            400,
            "invalid_json",
            "JSON is nested too deeply.",
        ));
    }
    Ok(value)
}
pub fn id(value: &str) -> Option<String> {
    if value.len() != 36
        || !value.bytes().enumerate().all(|(index, byte)| {
            if [8, 13, 18, 23].contains(&index) {
                byte == b'-'
            } else {
                byte.is_ascii_hexdigit()
            }
        })
    {
        return None;
    }
    uuid::Uuid::parse_str(value)
        .ok()
        .filter(|id| id.get_version_num() == 4 && id.get_variant() == uuid::Variant::RFC4122)
        .map(|id| id.to_string())
}
#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) static LOGGED: crate::sync::Mutex<Vec<String>> = crate::sync::Mutex::new(Vec::new());

    /// The logged database errors that mention `marker`.
    pub(crate) fn logged(marker: &str) -> Vec<String> {
        LOGGED
            .lock()
            .iter()
            .filter(|line| line.contains(marker))
            .cloned()
            .collect()
    }

    fn run(db: &rusqlite::Connection, sql: &str) -> Result<(), Failure> {
        db.execute_batch(sql)?;
        Ok(())
    }

    #[test]
    fn a_failed_statement_is_logged_where_it_ran_and_only_a_busy_one_asks_to_repeat(
    ) -> crate::db::Result<()> {
        let db = rusqlite::Connection::open_in_memory()?;
        let failure = run(&db, "SELECT * FROM web_rs_missing_table")
            .err()
            .ok_or("the statement must fail")?;
        // Automation undoes the item and tries it again on its next pass.
        assert!(failure.retryable);
        assert_eq!(
            (failure.status, failure.code, failure.message.as_str()),
            (500, "storage_failed", STORAGE_FAILED)
        );
        let lines = logged("web_rs_missing_table");
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(
            lines[0].contains("no such table: web_rs_missing_table")
                && lines[0].contains("src/web.rs:"),
            "{lines:?}"
        );

        let directory =
            std::env::temp_dir().join(format!("minarbot-busy-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&directory)?;
        let path = directory.join("busy.sqlite");
        let holder = rusqlite::Connection::open(&path)?;
        holder.execute_batch("CREATE TABLE web_rs_busy(id INTEGER); BEGIN EXCLUSIVE")?;
        let waiter = rusqlite::Connection::open(&path)?;
        waiter.busy_timeout(std::time::Duration::ZERO)?;
        let busy = run(&waiter, "INSERT INTO web_rs_busy VALUES(1)")
            .err()
            .ok_or("the locked database must refuse the write")?;
        assert!(busy.retryable);
        assert_eq!(busy.message, Failure::storage().message);
        holder.execute_batch("ROLLBACK")?;
        drop((holder, waiter));
        std::fs::remove_dir_all(directory)?;
        Ok(())
    }

    #[test]
    fn json_and_ids_reject_ambiguous_input() {
        assert_eq!(
            parse_json(br#"{"requestId":1,"requestId":2}"#)
                .err()
                .map(|error| error.code),
            Some("duplicate_key")
        );
        assert_eq!(
            parse_json(br#"{"outer":{"name":1,"\u006eame":2}}"#)
                .err()
                .map(|error| error.message),
            Some("Duplicate JSON key: name.".into())
        );
        assert!(parse_json(&[0xff]).is_err());
        assert!(parse_json(b"{} {} ").is_err());
        assert!(id("00000000000040008000000000000001").is_none());
    }
}
