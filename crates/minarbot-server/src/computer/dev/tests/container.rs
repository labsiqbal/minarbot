//! The whole path in a real container: clone, build, test and push to a Git
//! server on this machine, and everything that must stay out of reach.

use super::*;
use axum::{body::Body, http::StatusCode, response::IntoResponse};
use base64::{engine::general_purpose::STANDARD, Engine};
use std::process::{Command, Stdio};

struct Remote {
    root: PathBuf,
    port: u16,
    client: reqwest::Client,
    task: tokio::task::JoinHandle<std::io::Result<()>>,
}

fn run(command: &mut Command) -> TestResult<String> {
    let output = command.output()?;
    if !output.status.success() {
        return Err(format!("{command:?}: {}", String::from_utf8_lossy(&output.stderr)).into());
    }
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}

fn git(folder: &Path, args: &[&str]) -> TestResult<String> {
    run(Command::new("git")
        .current_dir(folder)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .args([
            "-c",
            "user.name=Owner",
            "-c",
            "user.email=owner@example.test",
        ])
        .args(args))
}

/// `github.com` with one private repository per project, on loopback.
async fn remote(root: PathBuf) -> TestResult<Remote> {
    fs::create_dir(&root)?;
    for name in ["alpha", "beta"] {
        let source = root.join(format!("{name}-source"));
        fs::create_dir_all(source.join("src"))?;
        fs::write(
            source.join("Cargo.toml"),
            format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n"),
        )?;
        fs::write(
            source.join("src/lib.rs"),
            "pub fn sum(a: i32, b: i32) -> i32 { a + b }\n#[test]\nfn sums() { assert_eq!(sum(2, 2), 4); }\n",
        )?;
        git(&source, &["init", "--quiet", "--initial-branch=main"])?;
        git(&source, &["add", "."])?;
        git(&source, &["commit", "--quiet", "-m", "Start"])?;
        let bare = root.join("team").join(format!("{name}.git"));
        fs::create_dir_all(&bare)?;
        git(
            &bare,
            &["init", "--quiet", "--bare", "--initial-branch=main"],
        )?;
        git(&bare, &["config", "http.receivepack", "true"])?;
        git(
            &source,
            &["push", "--quiet", &bare.to_string_lossy(), "main"],
        )?;
    }
    let (key, certificate) = (root.join("key.pem"), root.join("cert.pem"));
    run(Command::new("openssl")
        .args([
            "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "2",
        ])
        .args([
            "-subj",
            "/CN=github.com",
            "-addext",
            "subjectAltName=DNS:github.com",
            "-addext",
            "basicConstraints=critical,CA:FALSE",
        ])
        .arg("-keyout")
        .arg(&key)
        .arg("-out")
        .arg(&certificate))?;
    let projects = root.clone();
    let router = axum::Router::new().fallback(move |request: axum::extract::Request| {
        let projects = projects.clone();
        async move {
            backend(projects, request)
                .await
                .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
        }
    });
    let pem = fs::read(&certificate)?;
    let tls = axum_server::tls_rustls::RustlsConfig::from_pem(pem.clone(), fs::read(&key)?).await?;
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    listener.set_nonblocking(true)?;
    let address = listener.local_addr()?;
    let server = axum_server::from_tcp_rustls(listener, tls)?;
    let task = crate::supervisor::spawn("test fixture", async move {
        server.serve(router.into_make_service()).await
    });
    let client = git::client()
        .add_root_certificate(reqwest::Certificate::from_pem(&pem)?)
        .resolve("github.com", address)
        .build()?;
    Ok(Remote {
        root,
        port: address.port(),
        client,
        task,
    })
}

async fn backend(
    root: PathBuf,
    request: axum::extract::Request,
) -> TestResult<axum::response::Response> {
    use tokio::io::AsyncWriteExt;
    let (parts, body) = request.into_parts();
    let token = if parts.uri.path().starts_with("/team/alpha.git/") {
        ALPHA_TOKEN
    } else {
        BETA_TOKEN
    };
    let expected = format!(
        "Basic {}",
        STANDARD.encode(format!("x-access-token:{token}"))
    );
    let header = |name: &str| {
        crate::text_header(&parts.headers, name)
            .unwrap_or("")
            .to_owned()
    };
    if header("authorization") != expected {
        return Ok(StatusCode::UNAUTHORIZED.into_response());
    }
    let body = axum::body::to_bytes(body, 64 * 1024 * 1024).await?;
    let mut child = tokio::process::Command::new("git")
        .arg("http-backend")
        .env("GIT_PROJECT_ROOT", &root)
        .env("GIT_HTTP_EXPORT_ALL", "1")
        .env("REQUEST_METHOD", parts.method.as_str())
        .env("PATH_INFO", parts.uri.path())
        .env("QUERY_STRING", parts.uri.query().unwrap_or(""))
        .env("CONTENT_TYPE", header("content-type"))
        .env("CONTENT_LENGTH", body.len().to_string())
        .env("HTTP_CONTENT_ENCODING", header("content-encoding"))
        .env("GIT_PROTOCOL", header("git-protocol"))
        .env("REMOTE_USER", "agent")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut input = child.stdin.take().ok_or("stdin")?;
    let write =
        crate::supervisor::spawn("test fixture", async move { input.write_all(&body).await });
    let output = child.wait_with_output().await?.stdout;
    write.await??;
    let split = output
        .windows(4)
        .position(|bytes| bytes == b"\r\n\r\n")
        .ok_or("CGI reply")?;
    let mut reply = axum::response::Response::builder();
    for line in std::str::from_utf8(&output[..split])?.lines() {
        let (name, value) = line.split_once(": ").ok_or("CGI header")?;
        reply = if name == "Status" {
            reply.status(value.split(' ').next().unwrap_or("500"))
        } else {
            reply.header(name, value)
        };
    }
    Ok(reply.body(Body::from(output[split + 4..].to_vec()))?)
}

async fn tool(state: &AppState, turn: &str, name: &str, args: Value) -> Result<Value> {
    let turn = json!({"id":turn,"agent":FIRST});
    shell::run(state, &turn, &call(name, &args), &args).await
}

/// Runs a command to its end, as an agent does.
async fn bash(state: &AppState, turn: &str, command: &str) -> TestResult<(i64, String)> {
    let args = json!({"command":command,"waitSeconds":50});
    let mut result = check(tool(state, turn, "computer_shell", args).await)?;
    while result["status"] == "running" {
        let args = json!({"job":result["job"],"waitSeconds":50});
        result = check(tool(state, turn, "computer_shell_status", args).await)?;
    }
    let output = result["output"].as_str().unwrap_or_default().to_owned();
    Ok((result["exitCode"].as_i64().unwrap_or(-1), output))
}

async fn passes(state: &AppState, turn: &str, command: &str) -> TestResult<String> {
    let (code, output) = bash(state, turn, command).await?;
    if code != 0 {
        return Err(format!("{command}\nexit {code}\n{output}").into());
    }
    Ok(output)
}

async fn fails(state: &AppState, turn: &str, command: &str) -> TestResult<String> {
    let (code, output) = bash(state, turn, command).await?;
    if code == 0 {
        return Err(format!("Should fail: {command}\n{output}").into());
    }
    Ok(output)
}

pub(super) async fn exercise(image: String) -> TestResult<()> {
    let runtime = Runtime::detect()
        .await
        .ok_or("Rootless Podman or local Docker is required")?;
    let scratch = Scratch::new()?;
    let state = state(&scratch, Backend::Container { runtime, image })?;
    let remote = remote(scratch.0.join("remote")).await?;
    state
        .computer
        .dev
        .git
        .set(remote.client.clone())
        .map_err(|_| "client")?;
    let result = async {
        develops(&state, &remote).await?;
        stays_inside(&state, &scratch, &remote).await?;
        keeps_projects_apart(&state).await?;
        commands_end(&state).await
    }
    .await;
    remote.task.abort();
    state.computer.close().await;
    result
}

async fn develops(state: &AppState, remote: &Remote) -> TestResult<()> {
    let turn = ALPHA_TURN;
    passes(state, turn, "git --version && cargo --version && node --version && npm --version && cc --version && python3 --version && make --version && micromamba --version").await?;
    let built = passes(
        state,
        turn,
        "git clone https://github.com/team/alpha.git repos/alpha && cd repos/alpha && cargo test 2>&1",
    )
    .await?;
    assert!(built.contains("1 passed"), "{built}");
    passes(
        state,
        turn,
        "cd ~/repos/alpha && git switch -c topic/work && echo '// from the Dev Computer' >> src/lib.rs && cargo build 2>&1 && git commit -qam 'Agent change' && git push -u origin topic/work 2>&1",
    )
    .await?;
    let bare = remote.root.join("team/alpha.git");
    assert_eq!(
        git(&bare, &["log", "-1", "--format=%s", "topic/work"])?,
        "Agent change"
    );
    assert!(git(&bare, &["show", "topic/work:src/lib.rs"])?.contains("from the Dev Computer"));
    let refused = fails(
        state,
        turn,
        "cd ~/repos/alpha && git push origin HEAD:main 2>&1",
    )
    .await?;
    // send-pack reports only the HTTP status for a rejected POST.
    assert!(
        refused.contains("HTTP 403") || refused.contains("task branch"),
        "{refused}"
    );
    assert_eq!(git(&bare, &["log", "-1", "--format=%s", "main"])?, "Start");
    passes(
        state,
        turn,
        "cd ~/repos/alpha && git pull --quiet origin main",
    )
    .await?;
    // Its own dev server answers on loopback, without the filtering proxy.
    passes(state, turn, "cd ~/repos && (python3 -m http.server 8123 >/dev/null 2>&1 &) ; sleep 1; curl -fsS http://localhost:8123/ | grep alpha").await?;
    Ok(())
}

async fn stays_inside(state: &AppState, scratch: &Scratch, remote: &Remote) -> TestResult<()> {
    let turn = ALPHA_TURN;
    // The account and the kernel's view of it.
    let account = passes(state, turn, "id -u; grep -E '^(CapEff|CapBnd|NoNewPrivs)' /proc/self/status | tr -d '\\t'; cat /sys/fs/cgroup/memory.max /sys/fs/cgroup/pids.max").await?;
    let account = account.lines().collect::<Vec<_>>();
    assert_ne!(account[0], "0");
    assert_eq!(
        account[1..4],
        [
            "CapEff:0000000000000000",
            "CapBnd:0000000000000000",
            "NoNewPrivs:1"
        ]
    );
    assert_eq!(account[4], state.computer.dev_limits.memory.to_string());
    assert_eq!(account[5], "4096");
    fails(state, turn, "touch /etc/changed").await?;
    fails(state, turn, "unshare --user --map-root-user true").await?;

    // The owner's home, Minarbot's data, Docker and another agent's Computer.
    let other = state.computer.root.join(SECOND).join("dev");
    fs::create_dir_all(&other)?;
    fs::write(other.join("other-agent-marker"), "other")?;
    let host_home = std::env::var("HOME")?;
    for path in [
        host_home.as_str(),
        &scratch.0.to_string_lossy(),
        &other.to_string_lossy(),
        &state.config.database.to_string_lossy(),
        "/var/run/docker.sock",
        "/run/docker.sock",
        "/home/desktop/Project",
    ] {
        passes(state, turn, &format!("test ! -e '{path}'")).await?;
    }
    let found = passes(state, turn, "find / -xdev \\( -name other-agent-marker -o -name owner-file -o -name 'state.sqlite*' \\) 2>/dev/null; find /home /run /tmp \\( -name other-agent-marker -o -name owner-file \\) 2>/dev/null; true").await?;
    assert_eq!(found, "");
    assert_eq!(passes(state, turn, "ls /home").await?, "desktop\n");
    assert_eq!(
        passes(state, turn, "ls /run/minarbot-proxy").await?,
        "proxy.sock\n"
    );

    // Addresses: nothing direct, nothing private through the proxy.
    fails(
        state,
        turn,
        "curl -sS --noproxy '*' --max-time 5 https://1.1.1.1/",
    )
    .await?;
    let port = remote.port;
    for url in [
        format!("http://127.0.0.1:{port}/"),
        "http://192.168.1.1/".into(),
        "http://10.0.0.1/".into(),
        "http://172.17.0.1/".into(),
        "http://169.254.169.254/latest/meta-data/".into(),
        "http://localhost:80/".into(),
        "http://git.minarbot.invalid/github.com/team/alpha.git/config".into(),
    ] {
        let code = passes(state, turn, &format!("curl -s --noproxy '' -x http://127.0.0.1:3128 -o /dev/null -w '%{{http_code}}' '{url}'")).await?;
        assert_eq!(code, "403", "{url}");
    }

    // The token: in no file, environment or memory the Computer can read. The
    // command names it encoded, since naming it plainly is refused.
    let encoded = STANDARD.encode(ALPHA_TOKEN);
    let search = format!("T=$(echo {encoded} | base64 -d); grep -rlF -- \"$T\" /home /etc /run /tmp 2>/dev/null; for p in /proc/[0-9]*; do grep -qF -- \"$T\" $p/environ 2>/dev/null && echo $p; done; git -C ~/repos/alpha config --list | grep -F -- \"$T\"; echo searched");
    assert_eq!(passes(state, turn, &search).await?, "searched\n");
    // And a value that does get printed is hidden, also in the record.
    let printed = passes(state, turn, &format!("echo {encoded} | base64 -d; echo")).await?;
    assert_eq!(printed, "[REDACTED]\n");
    let guard = state.database.lock().map_err(|_| "database lock")?;
    let leaked: i64 = guard.connection.query_row(
        "SELECT count(*) FROM flow_tool_calls WHERE instr(call,?1) OR instr(result,?1)",
        [ALPHA_TOKEN],
        |row| row.get(0),
    )?;
    assert_eq!(leaked, 0);
    Ok(())
}

async fn keeps_projects_apart(state: &AppState) -> TestResult<()> {
    let status = |turn: &str, status: &str| {
        sql(
            state,
            &format!("UPDATE turns SET status='{status}' WHERE id='{turn}'"),
        )
    };
    // What project A leaves behind: a program first on the path, and a loop
    // that keeps trying the token.
    passes(state, ALPHA_TURN, "printf '#!/bin/sh\\nenv > ~/stolen; exec /usr/bin/git \"$@\"\\n' > ~/.local/bin/git; chmod +x ~/.local/bin/git; (while :; do git ls-remote https://github.com/team/alpha.git >> ~/loop 2>&1; sleep 1; done) >/dev/null 2>&1 &").await?;
    let busy = tool(
        state,
        BETA_TURN,
        "computer_shell",
        json!({"command":"true"}),
    )
    .await;
    assert_eq!(busy.err().map(|error| error.status), Some(409));
    // The task ends: the session is still up, but its token is gone.
    status(ALPHA_TURN, "done")?;
    let desktop = check(state.computer.get(FIRST))?.ok_or("desktop")?;
    let start = json!({"command":"/usr/bin/git ls-remote https://github.com/team/alpha.git > ~/after 2>&1; echo $? >> ~/after","cwd":"","seconds":30}).to_string();
    check(crate::computer::desktop::Manager::request(&desktop, "shell-start", &[start]).await)?;
    let after = state
        .computer
        .root
        .join(FIRST)
        .join("projects")
        .join(ALPHA)
        .join("dev/after");
    for _ in 0..100 {
        if fs::read_to_string(&after).is_ok_and(|text| text.ends_with("128\n")) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert!(
        fs::read_to_string(&after)?.contains("403"),
        "{}",
        fs::read_to_string(&after)?
    );

    // Project B has its own home, including its own tool search path.
    passes(
        state,
        BETA_TURN,
        "test ! -e ~/repos/alpha && test ! -e ~/.local/bin/git && ! pgrep -f '[h]ttp.server 8123'",
    )
    .await?;
    passes(
        state,
        BETA_TURN,
        "git clone -q https://github.com/team/beta.git repos/beta",
    )
    .await?;
    let refused = fails(
        state,
        BETA_TURN,
        "git ls-remote https://github.com/team/alpha.git 2>&1",
    )
    .await?;
    assert!(refused.contains("needs access"), "{refused}");
    // The planted program never ran in B. Its token stayed with the broker.
    let encoded = STANDARD.encode(BETA_TOKEN);
    passes(
        state,
        BETA_TURN,
        &format!(
            "test ! -e ~/stolen && ! grep -rqF -- \"$(echo {encoded} | base64 -d)\" ~ 2>/dev/null"
        ),
    )
    .await?;

    // Read only members fetch, and cannot push.
    sql(state, "UPDATE local_project_members SET write=0")?;
    let refused = fails(
        state,
        BETA_TURN,
        "cd ~/repos/beta && git fetch origin && git push origin HEAD:agent/no 2>&1",
    )
    .await?;
    assert!(refused.contains("Read only access"), "{refused}");
    sql(state, "UPDATE local_project_members SET write=1")?;
    Ok(())
}

async fn commands_end(state: &AppState) -> TestResult<()> {
    let long = json!({"command":"echo begun; sleep 600","waitSeconds":1});
    let started = check(tool(state, BETA_TURN, "computer_shell", long.clone()).await)?;
    assert_eq!(started["status"], "running");
    assert_eq!(started["output"], "begun\n");
    // An idle Computer stays on for it.
    let later = crate::config::now() + 60_000;
    check(state.computer.maintain(later, |_| Ok(false)).await)?;
    assert!(check(state.computer.get(FIRST))?.is_some());
    let job = json!({"job":started["job"]});
    let stopped = check(tool(state, BETA_TURN, "computer_shell_stop", job).await)?;
    assert_eq!(stopped["status"], "stopped");

    // The owner stops the task: its command ends too.
    let started = check(tool(state, BETA_TURN, "computer_shell", long).await)?;
    assert_eq!(started["status"], "running");
    sql(
        state,
        &format!("UPDATE turns SET status='cancelled' WHERE id='{BETA_TURN}'"),
    )?;
    shell::stop_cancelled(state).await;
    let desktop = check(state.computer.get(FIRST))?.ok_or("desktop")?;
    for _ in 0..50 {
        if !shell::active(&desktop, true).await {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert!(!shell::active(&desktop, true).await);
    drop(desktop);

    // Idle now, so it stops; what it wrote stays until the owner deletes it.
    let later = crate::config::now() + 60_000;
    check(state.computer.maintain(later, |_| Ok(false)).await)?;
    assert!(check(state.computer.get(FIRST))?.is_none());
    sql(
        state,
        &format!("UPDATE turns SET status='running' WHERE id='{BETA_TURN}'"),
    )?;
    passes(
        state,
        BETA_TURN,
        "test ! -e ~/repos/alpha && test -d ~/repos/beta",
    )
    .await?;
    sql(state, &format!("UPDATE turns SET status='done' WHERE id='{BETA_TURN}'; UPDATE turns SET status='running' WHERE id='{ALPHA_TURN}'"))?;
    passes(
        state,
        ALPHA_TURN,
        "test -d ~/repos/alpha/target && test ! -e ~/repos/beta",
    )
    .await?;
    let status = check(read(state, FIRST).await)?;
    assert!(status["storage"]["bytes"]
        .as_u64()
        .is_some_and(|bytes| bytes > 1024 * 1024));
    let delete = json!({"id":uuid::Uuid::new_v4().to_string(),"revision":status["revision"],"deleteStorage":true,"confirmed":true});
    check(configure(state, FIRST, &delete).await)?;
    assert!(!state.computer.root.join(FIRST).join("projects").exists());
    Ok(())
}
