// Test drivers run outside the server process, which the lock and task
// rules in clippy.toml protect.
#![allow(clippy::disallowed_types, clippy::disallowed_methods)]
#[path = "support/loopback.rs"]
mod loopback;
#[path = "support/server.rs"]
mod server;

use axum::{
    http::{header, StatusCode},
    Router,
};
use loopback::Loopback;
use rustix::process::Signal;
use serde_json::{json, Value};
use server::{Result, Server, TestRoot, WAIT};
use std::{io::ErrorKind, net::SocketAddr, os::unix::fs::PermissionsExt, time::Duration};
use tokio::{
    net::TcpStream,
    time::{sleep, timeout},
};
use uuid::Uuid;

fn id() -> String {
    Uuid::new_v4().to_string()
}

struct TurnStream {
    response: reqwest::Response,
    pending: Vec<u8>,
}

impl TurnStream {
    async fn connect(app: &Server<'_>, path: &str) -> Result<Self> {
        let response = app
            .get(&format!("{path}/stream"))
            .header(header::ORIGIN, &app.origin)
            .send()
            .await?;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers()[header::CONTENT_TYPE],
            "text/event-stream"
        );
        assert_eq!(
            response.headers()[header::CACHE_CONTROL],
            "no-cache, no-transform"
        );
        assert_eq!(response.headers()["x-accel-buffering"], "no");
        Ok(Self {
            response,
            pending: Vec::new(),
        })
    }

    /// The next event, as its name (`message` when it has none) and data.
    /// `None` once the server closed the stream.
    async fn next(&mut self) -> Result<Option<(String, String)>> {
        loop {
            if let Some(end) = self.pending.windows(2).position(|line| line == b"\n\n") {
                let frame = String::from_utf8(self.pending.drain(..end + 2).collect())?;
                let mut name = "message";
                let mut data = None;
                for line in frame.lines() {
                    if let Some(value) = line.strip_prefix("event: ") {
                        name = value;
                    } else if let Some(value) = line.strip_prefix("data: ") {
                        data = Some(value);
                    }
                }
                // A frame without data is a keepalive comment.
                if let Some(data) = data {
                    return Ok(Some((name.to_owned(), data.to_owned())));
                }
            } else if let Some(chunk) = self.response.chunk().await? {
                self.pending.extend_from_slice(&chunk);
            } else if self.pending.is_empty() {
                return Ok(None);
            } else {
                return Err("SSE closed with an incomplete frame".into());
            }
        }
    }

    /// The data of the next event, which has to be a `name` event.
    async fn event(&mut self, name: &str) -> Result<String> {
        let (actual, data) = timeout(WAIT, self.next())
            .await??
            .ok_or_else(|| format!("SSE closed before {name}"))?;
        assert_eq!(actual, name, "{data}");
        Ok(data)
    }

    /// The cursor the stream opens with.
    async fn hello(&mut self) -> Result<String> {
        let hello = serde_json::from_str::<Value>(&self.event("hello").await?)?;
        let cursor = hello["cursor"].as_str().ok_or("hello without a cursor")?;
        assert!(!cursor.is_empty());
        Ok(cursor.to_owned())
    }

    /// Whether no event arrives for a moment.
    async fn rests(&mut self) -> bool {
        timeout(Duration::from_millis(80), self.next())
            .await
            .is_err()
    }
}

#[tokio::test]
async fn fixture_reaps_server_and_releases_private_root_and_ports() -> Result<()> {
    let root = TestRoot::new()?;
    let directory = root.path().to_owned();
    assert_eq!(directory.metadata()?.permissions().mode() & 0o777, 0o700);
    let failed = root
        .start(json!({"concurrency":0}))
        .await
        .err()
        .ok_or("invalid config started")?;
    assert!(failed.to_string().contains("Concurrency must be"));
    assert!(!root.database().exists());

    let provider = Loopback::start(Router::new()).await?;
    let address = provider.address;
    let app = root.start(json!({})).await?;
    assert!(root.database().is_file());
    let server_address = app
        .origin
        .strip_prefix("http://")
        .ok_or("invalid fixture origin")?;
    let server_address: SocketAddr = server_address.parse()?;
    drop(app);
    drop(root);
    drop(provider);
    assert!(!directory.exists());
    for address in [server_address, address] {
        timeout(WAIT, async {
            loop {
                match TcpStream::connect(address).await {
                    Err(error) if error.kind() == ErrorKind::ConnectionRefused => return Ok(()),
                    Err(error) => return Err(error),
                    Ok(_) => sleep(Duration::from_millis(20)).await,
                }
            }
        })
        .await??;
    }
    Ok(())
}

#[tokio::test]
async fn a_conversation_stream_opens_with_its_saved_reply_and_wakes_only_for_what_its_page_shows(
) -> Result<()> {
    use rusqlite::{params, Connection};

    let root = TestRoot::new()?;
    let app = root.start(json!({})).await?;
    assert!(app.terminate(Signal::TERM).await?.success());
    let agent = id();
    let other = id();
    let turn = id();
    let call = {
        let db = Connection::open(root.database())?;
        for (agent, name) in [(&agent, "Fixture"), (&other, "Other")] {
            db.execute(
                "INSERT INTO agents(id,name,model,instructions) VALUES(?,?,'fixture','Help')",
                params![agent, name],
            )?;
        }
        let created = "2026-01-02T03:04:05.000Z";
        db.execute(
            "INSERT INTO turns(id,agent,text,status,created) VALUES(?,?,'Fixture','interrupted',?)",
            params![turn, agent, created],
        )?;
        db.execute("INSERT INTO provider_calls(turn,agent,model,origin,purpose,status,created) VALUES(?,?,'fixture','test','completion','received',?)", params![turn, agent, created])?;
        let call = db.last_insert_rowid();
        db.execute(
            "INSERT INTO provider_streams VALUES(?,'Saved answer')",
            [call],
        )?;
        db.execute("INSERT INTO provider_stream_segments(call,ordinal,id,kind,text,state,final,revision) VALUES(?,0,'text-0','text','Saved answer','',1,3)", [call])?;
        call
    };
    let app = root.start(json!({})).await?;
    let db = Connection::open(root.database())?;
    db.execute("UPDATE turns SET status='running' WHERE id=?", [&turn])?;
    let path = format!("/api/agents/{agent}/turns");
    let stream_path = format!("{path}/stream");
    for (request, status) in [
        (app.get(&format!("{stream_path}?q=x")), 400),
        (
            app.get(&stream_path)
                .header(header::ORIGIN, "https://foreign.example"),
            403,
        ),
        (app.get(&stream_path).bearer_auth("fixture"), 403),
        (app.get(&format!("/api/agents/{}/turns/stream", id())), 404),
    ] {
        assert_eq!(request.send().await?.status(), status);
    }
    // A stream opens with the conversation's cursor, then the reply of its
    // running turn as last saved.
    let mut stream = TurnStream::connect(&app, &path).await?;
    let opened = stream.hello().await?;
    let saved = serde_json::from_str::<Value>(&stream.event("message").await?)?;
    assert_eq!(
        saved,
        json!({"id":turn,"partial":{"seq":call,"text":"Saved answer","model":"fixture","status":"received","segment":"text-0","revision":3,"final":true}})
    );
    let mut isolated = TurnStream::connect(&app, &format!("/api/agents/{other}/turns")).await?;
    isolated.hello().await?;
    assert!(isolated.rests().await, "another conversation's reply");

    // Commits that change nothing a turn shows leave open conversations at
    // rest, as does reply text saved while it streams.
    let file = id();
    let files = format!("/api/agents/{agent}/files/{file}");
    let quiet = [
        app.post(&format!("/api/agents/{agent}/visibility"))
            .json(&json!({"id":id(),"revision":0,"hidden":false})),
        app.post(&files)
            .header(header::CONTENT_TYPE, "application/octet-stream")
            .header("X-File-Name", "fixture.txt")
            .body("file change"),
        app.post(&format!("/api/agents/{agent}/sites"))
            .json(&json!({"id":id(),"name":"Fixture","source":"<p>Fixture</p>"})),
        app.post("/api/skills").json(
            &json!({"id":id(),"revision":0,"name":"Fixture","description":"Fixture","content":"Fixture"}),
        ),
    ];
    db.execute(
        "UPDATE provider_streams SET text='Latest answer' WHERE call=?",
        [call],
    )?;
    db.execute(
        "UPDATE provider_stream_segments SET text='Latest answer',revision=4 WHERE call=?",
        [call],
    )?;
    for request in quiet {
        let response = request.send().await?;
        let url = response.url().clone();
        assert_eq!(response.status(), 200, "{url}");
        assert!(stream.rests().await, "{url}");
        assert!(isolated.rests().await, "{url}");
    }

    // A deleted file shows on the turns of any conversation: every open
    // one hears of the commit and reads its page again.
    let deleted = app
        .client
        .delete(format!("{}{files}", app.origin))
        .header(header::ORIGIN, &app.origin)
        .send()
        .await?;
    assert_eq!(deleted.status(), 200);
    let changed = stream.event("changed").await?;
    assert_ne!(changed, opened);
    isolated.event("changed").await?;
    let page = app
        .get(&format!("{path}?after={opened}"))
        .send()
        .await?
        .json::<Value>()
        .await?;
    assert_eq!(page["cursor"], changed.as_str());
    assert_eq!(page["full"], true, "{page}");

    // A page that connects later starts from where the database stands.
    let mut repaired = TurnStream::connect(&app, &path).await?;
    assert_eq!(repaired.hello().await?, changed);
    let saved = serde_json::from_str::<Value>(&repaired.event("message").await?)?;
    assert_eq!(saved["partial"]["text"], "Latest answer");
    assert_eq!(saved["partial"]["revision"], 4);
    assert!(stream.rests().await && isolated.rests().await && repaired.rests().await);

    // Stopping interrupts the running turn, which its conversation may
    // still hear of before every stream closes.
    assert!(app.terminate(Signal::TERM).await?.success());
    for stream in [&mut stream, &mut repaired] {
        while let Some((name, cursor)) = stream.next().await? {
            assert_eq!(name, "changed", "{cursor}");
            assert_ne!(cursor, changed);
        }
    }
    assert_eq!(isolated.next().await?, None);
    Ok(())
}
