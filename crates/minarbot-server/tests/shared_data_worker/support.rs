//! Drives the shared data worker the way the server does: one request as
//! JSON on standard input, one answer as JSON on standard output, and an
//! exit status the server checks before it reads the answer.

use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use std::{
    io::{ErrorKind, Read, Write},
    path::PathBuf,
    process::{Child, Command, ExitStatus, Stdio},
};

pub type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// The worker under test, started as the server starts it.
pub fn command() -> Command {
    let mut command = Command::new("python3");
    command
        .arg("-I")
        .arg(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../app/shared-data-worker.py"))
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("LANG", "C.UTF-8");
    command
}

/// Starts the worker with piped standard streams.
pub fn spawn() -> Result<Child> {
    Ok(command()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?)
}

/// What the worker gave back.
#[derive(Debug)]
pub enum Reply {
    /// Exit status 0 with a result, and the new database image when the
    /// request changed something.
    Answer {
        result: Value,
        image: Option<String>,
    },
    /// Exit status 0 with an error message for the caller.
    Error(String),
    /// Any other exit status: the server reports the worker's limits.
    Stopped(ExitStatus),
}

impl Reply {
    /// Whether the worker ended without an answer.
    pub fn stopped(&self) -> bool {
        matches!(self, Self::Stopped(status) if !status.success())
    }
}

/// Writes `input`, closes standard input and reads the reply.
pub fn exchange(mut child: Child, input: &[u8]) -> Result<Reply> {
    let mut stdin = child.stdin.take().ok_or("stdin")?;
    let mut stdout = child.stdout.take().ok_or("stdout")?;
    let input = input.to_vec();
    let writer = std::thread::spawn(move || match stdin.write_all(&input) {
        // The worker may stop reading before the end of an oversized request.
        Err(error) if error.kind() == ErrorKind::BrokenPipe => Ok(()),
        other => other,
    });
    let mut out = Vec::new();
    stdout.read_to_end(&mut out)?;
    let status = child.wait()?;
    writer.join().map_err(|_| "writer panicked")??;
    if !status.success() {
        return Ok(Reply::Stopped(status));
    }
    let answer: Value = serde_json::from_slice(&out)?;
    if let Some(message) = answer.get("error") {
        return Ok(Reply::Error(
            message.as_str().ok_or("error text")?.to_owned(),
        ));
    }
    Ok(Reply::Answer {
        result: answer.get("result").cloned().ok_or("result")?,
        image: match answer.get("image") {
            Some(Value::String(image)) => Some(image.clone()),
            Some(Value::Null) => None,
            other => return Err(format!("image: {other:?}").into()),
        },
    })
}

/// One request, built as the server builds it.
#[derive(Clone)]
pub struct Request(pub Value);

impl Request {
    fn new(mode: &str, owner: Value) -> Self {
        Self(
            json!({"mode": mode, "owner": owner, "readonly": false, "admin": false, "image": null}),
        )
    }

    /// An agent's query, as the `query_data` tool sends it.
    pub fn query(owner: &str, sql: &str) -> Self {
        let mut request = Self::new("query", json!(owner));
        request.0["sql"] = json!(sql);
        request
    }

    /// An agent's table listing, as `list_data_tables` sends it.
    pub fn list(owner: &str) -> Self {
        Self::new("list", json!(owner))
    }

    /// The owner's drop from the Data page: no agent, admin rights.
    pub fn drop(table: &str) -> Self {
        let mut request = Self::new("drop", Value::Null);
        request.0["table"] = json!(table);
        request.0["admin"] = json!(true);
        request
    }

    pub fn with(mut self, key: &str, value: Value) -> Self {
        self.0[key] = value;
        self
    }

    pub fn parameters(self, parameters: Value) -> Self {
        self.with("parameters", parameters)
    }

    pub fn image(self, image: Option<&str>) -> Self {
        self.with("image", image.map_or(Value::Null, |image| json!(image)))
    }

    pub fn send(&self) -> Result<Reply> {
        exchange(spawn()?, self.0.to_string().as_bytes())
    }
}

/// A shared database that follows the images the worker returns.
#[derive(Default)]
pub struct Shared {
    pub image: Option<String>,
}

impl Shared {
    pub fn new() -> Self {
        Self::default()
    }

    /// Starts from a database file built outside the worker.
    pub fn from_bytes(bytes: &[u8]) -> Self {
        Self {
            image: Some(STANDARD.encode(bytes)),
        }
    }

    /// Sends `request` against the current image and keeps the new one.
    pub fn send(&mut self, request: Request) -> Result<Reply> {
        let reply = request.image(self.image.as_deref()).send()?;
        if let Reply::Answer {
            image: Some(image), ..
        } = &reply
        {
            self.image = Some(image.clone());
        }
        Ok(reply)
    }

    /// Runs `request` and returns its result; anything else fails the test.
    pub fn ok(&mut self, request: Request) -> Result<Value> {
        match self.send(request.clone())? {
            Reply::Answer { result, .. } => Ok(result),
            other => Err(format!("{}: {other:?}", request.0).into()),
        }
    }

    /// Runs `request` and returns its error text, checking the image stayed.
    pub fn error(&mut self, request: Request) -> Result<String> {
        let before = self.image.clone();
        match self.send(request.clone())? {
            Reply::Error(message) => {
                assert_eq!(self.image, before, "an error changed the image");
                Ok(message)
            }
            other => Err(format!("{}: {other:?}", request.0).into()),
        }
    }

    /// An agent's query.
    pub fn query(&mut self, owner: &str, sql: &str) -> Result<Value> {
        self.ok(Request::query(owner, sql))
    }

    /// An agent's query that must fail; returns the error text.
    pub fn refused(&mut self, owner: &str, sql: &str) -> Result<String> {
        self.error(Request::query(owner, sql))
    }

    /// The rows of a query's result.
    pub fn rows(&mut self, owner: &str, sql: &str) -> Result<Value> {
        Ok(self.query(owner, sql)?["rows"].clone())
    }
}

/// Builds a database file with `sql` and returns its bytes.
pub fn database(setup: &[&str]) -> Result<Vec<u8>> {
    let path = std::env::temp_dir().join(format!("minarbot-worker-{}.db", uuid::Uuid::new_v4()));
    let bytes = (|| {
        let db = rusqlite::Connection::open(&path)?;
        for sql in setup {
            db.execute_batch(sql)?;
        }
        db.close().map_err(|(_, error)| error)?;
        Ok::<_, Box<dyn std::error::Error + Send + Sync>>(std::fs::read(&path)?)
    })();
    std::fs::remove_file(&path)?;
    bytes
}
