use base64::{
    engine::general_purpose::{STANDARD, STANDARD_NO_PAD},
    Engine,
};
use minarbot_testkit::Result;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::{
    io::{copy_bidirectional, AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream, UnixListener, UnixStream},
};

const ALIAS: &str = "fixture-alias";

fn option<'a>(args: &'a [String], flag: &str) -> Result<&'a str> {
    args.windows(2)
        .find(|pair| pair[0] == flag)
        .map(|pair| pair[1].as_str())
        .ok_or_else(|| format!("missing {flag}").into())
}

fn event(root: &Path, value: Value) -> Result<()> {
    writeln!(
        fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(root.join("ssh.jsonl"))?,
        "{value}"
    )?;
    Ok(())
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let root = PathBuf::from(std::env::var_os("MINARBOT_FAKE_SSH").ok_or("fixture directory")?);
    let destination = option(&args, "--")?;
    if destination != ALIAS {
        return Err("SSH did not preserve the configured alias".into());
    }
    event(&root, json!({"argv":args}))?;
    if args.iter().any(|arg| arg == "-O") {
        let mut socket = UnixStream::connect(option(&args, "-S")?).await?;
        socket
            .write_all(
                serde_json::to_string(
                    &json!({"local":option(&args,"-L")?,"return":option(&args,"-R")?}),
                )?
                .as_bytes(),
            )
            .await?;
        socket.shutdown().await?;
        let mut port = String::new();
        socket.read_to_string(&mut port).await?;
        println!("{port}");
        return Ok(());
    }
    if !args.iter().any(|arg| arg == "BatchMode=yes") || args.iter().any(|arg| arg == "-F") {
        return Err("alias SSH must use BatchMode and the system config".into());
    }
    let blob = fs::read(root.join("host-key"))?;
    let fingerprint = format!("SHA256:{}", STANDARD_NO_PAD.encode(Sha256::digest(&blob)));
    let stored = args
        .iter()
        .find_map(|arg| arg.strip_prefix("UserKnownHostsFile="))
        .map(Path::new);
    if args
        .iter()
        .any(|arg| arg == "StrictHostKeyChecking=accept-new")
    {
        if !args
            .iter()
            .any(|arg| arg == "PreferredAuthentications=none")
        {
            return Err("host-key collection enabled authentication".into());
        }
        fs::write(
            stored.ok_or("isolated known_hosts")?,
            format!("fixture.example ssh-ed25519 {}\n", STANDARD.encode(blob)),
        )?;
        std::process::exit(255);
    }
    if !args.iter().any(|arg| arg == "StrictHostKeyChecking=yes") {
        return Err("strict SSH host verification is required".into());
    }
    if root.join("changed-key").exists()
        || stored.is_some_and(|p| {
            fs::read_to_string(p).is_ok_and(|v| !v.contains(&STANDARD.encode(&blob)))
        })
    {
        eprintln!("WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED!");
        std::process::exit(255);
    }
    if root.join("unknown-key").exists() && stored.is_none() {
        eprintln!("debug1: Server host key: ssh-ed25519 {fingerprint}\nNo ED25519 host key is known for fixture.example and you have requested strict checking.\nHost key verification failed.");
        std::process::exit(255);
    }
    if args.iter().any(|arg| arg == "-v") {
        eprintln!("debug1: Server host key: ssh-ed25519 {fingerprint}");
    }
    if args.iter().any(|arg| arg == "-M") {
        return tunnel(&root, option(&args, "-S")?).await;
    }
    let remote = args.last().ok_or("remote command")?;
    if remote.contains("uname -s") {
        if let Ok(code) = fs::read_to_string(root.join("preflight-status")) {
            std::process::exit(code.trim().parse()?);
        }
    } else if remote.contains("--ssh-install") {
        let mut script = String::new();
        std::io::stdin().read_to_string(&mut script)?;
        if !script.contains("signed_archive")
            || !script.contains("ed25519_verify")
            || !script.contains("enable', '--now'")
        {
            return Err("missing signed release installer".into());
        }
        event(&root, json!({"event":"install"}))?;
        fs::write(root.join("staged"), "installed")?;
        if let Ok(code) = fs::read_to_string(root.join("install-status")) {
            std::process::exit(code.trim().parse()?);
        }
    } else if remote.contains("--ssh-rollback") {
        if root.join("staged").exists() {
            fs::remove_file(root.join("staged"))?;
        }
        event(&root, json!({"event":"rollback"}))?;
    } else if remote.contains("--ssh-finish") {
        fs::remove_file(root.join("staged"))?;
        event(&root, json!({"event":"committed"}))?;
    } else if remote.contains("hostname -I") {
        println!("192.168.1.2\n{{}}");
    } else if remote.contains("/api/machines") {
        let mut input = String::new();
        std::io::stdin().read_to_string(&mut input)?;
        let value: Value = serde_json::from_str(&input)?;
        let code = value["code"]
            .as_str()
            .ok_or("pairing code missing from stdin")?;
        if code.len() != 12 || args.iter().any(|arg| arg.contains(code)) {
            return Err("pairing credential on command line".into());
        }
        event(
            &root,
            json!({"event":"pairing-stdin","codeDigest":format!("{:x}",Sha256::digest(code))}),
        )?;
        // Deliberately echo the secret on both captured pipes to catch log forwarding.
        println!("{code}");
        eprintln!("{code}");
        let target = fs::read_to_string(root.join("remote-origin"))?;
        let output = reqwest::Client::builder()
            .no_proxy()
            .build()?
            .post(format!("{target}/api/machines"))
            .header("Origin", &target)
            .json(&value)
            .send()
            .await?;
        if !output.status().is_success() {
            event(
                &root,
                json!({"event":"pairing-failed","status":output.status().as_u16()}),
            )?;
            std::process::exit(22);
        }
    } else if remote != "LC_ALL=C true" {
        return Err("unexpected fake SSH command".into());
    }
    Ok(())
}

async fn tunnel(root: &Path, control: &str) -> Result<()> {
    let listener = UnixListener::bind(control)?;
    let (mut control, _) = listener.accept().await?;
    let mut input = String::new();
    control.read_to_string(&mut input).await?;
    let request: Value = serde_json::from_str(&input)?;
    let (local_path, remote_address) = request["local"]
        .as_str()
        .ok_or("missing local forward")?
        .split_once(':')
        .ok_or("invalid local forward")?;
    let reverse = request["return"].as_str().ok_or("missing return forward")?;
    let (reverse_address, reverse_path) =
        reverse.rsplit_once(':').ok_or("invalid return forward")?;
    let reverse = TcpListener::bind(reverse_address).await?;
    let local = UnixListener::bind(local_path)?;
    control
        .write_all(reverse.local_addr()?.port().to_string().as_bytes())
        .await?;
    drop(control);
    event(
        root,
        json!({"event":"tunnel","port":reverse.local_addr()?.port()}),
    )?;
    let stop = root.join("drop-tunnel");
    loop {
        tokio::select! {
            peer = local.accept() => {
                let (mut peer, _) = peer?;
                let target = remote_address.to_owned();
                tokio::spawn(async move {
                    if let Ok(mut target) = TcpStream::connect(target).await { let _ = copy_bidirectional(&mut peer, &mut target).await; }
                });
            }
            peer = reverse.accept() => {
                let (mut peer, _) = peer?;
                let target = reverse_path.to_owned();
                tokio::spawn(async move {
                    if let Ok(mut target) = UnixStream::connect(target).await { let _ = copy_bidirectional(&mut peer, &mut target).await; }
                });
            }
            () = tokio::time::sleep(Duration::from_millis(40)) => {
                if stop.is_file() { fs::remove_file(&stop)?; event(root, json!({"event":"tunnel-dropped"}))?; return Ok(()); }
            }
        }
    }
}
