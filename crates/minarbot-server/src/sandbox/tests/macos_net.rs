use super::*;
use std::time::Duration;

fn build_network_probe_policy(
    proxy_port: u16,
    minarbot_port: u16,
    scratch: &Path,
) -> SandboxPolicy {
    let scratch_str = scratch.to_string_lossy().into_owned();
    let mut policy = SandboxPolicy::new(NetworkPolicy::LocalTcpPorts {
        outbound: vec![proxy_port, minarbot_port],
        bind_inbound: vec![],
    })
    .read_system_macos()
    .read_subpath("/bin")
    .read_subpath("/usr/bin")
    .read_subpath("/usr/libexec")
    .read_subpath("/usr/share")
    .read_subpath("/Library/Developer/CommandLineTools")
    .read_subpath("/private/etc/ssl")
    .read_literal("/private/etc/hosts")
    .read_literal("/etc/hosts")
    .write_subpath(scratch)
    .cwd(scratch)
    .env("HOME", scratch_str.clone())
    .env("TMPDIR", scratch_str)
    .env("PATH", "/usr/bin:/bin")
    .env("LANG", "C.UTF-8");
    for (k, v) in crate::harness::sandbox::network::environment_for_proxy(proxy_port) {
        policy = policy.env(k, v);
    }
    policy
}

#[tokio::test]
async fn two_sandbox_networks_isolate_endpoints_block_udp_dns_and_close_on_drop(
) -> crate::db::Result<()> {
    let ws = tempfile::tempdir()?;
    let (state, _probe_home) = crate::turns::shell::dev_test_state(canonical_path(ws.path()))?;
    {
        let db = state.database.lock().map_err(|_| "db")?;
        crate::mcp::initialize(&db.connection).map_err(|e| e.message)?;
    }
    let net_root = tempfile::tempdir()?;

    let (_session_id, token_a) =
        crate::mcp::mint_session(&state, "kira", "t-dev").map_err(|e| e.message)?;
    let token_b = "turn-b-token-secret";
    let net_a = crate::harness::sandbox::network::Network::start(
        &state,
        net_root.path(),
        "t-dev",
        &token_a,
    )
    .map_err(|e| e.message)?;
    let net_b = crate::harness::sandbox::network::Network::start(
        &state,
        net_root.path(),
        "turn-b",
        token_b,
    )
    .map_err(|e| e.message)?;

    assert_ne!(net_a.proxy_port(), net_b.proxy_port());
    assert_ne!(net_a.minarbot_port(), net_b.minarbot_port());

    // Independent local listener on the host that neither sandbox may reach.
    let other_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let other_port = other_listener.local_addr()?.port();

    let scratch_a = tempfile::tempdir()?;
    let scratch_a_path = canonical_path(scratch_a.path());
    let policy_a =
        build_network_probe_policy(net_a.proxy_port(), net_a.minarbot_port(), &scratch_a_path);

    let probe = format!(
        r#"import errno, http.client, socket, time

def try_tcp(host, port):
    s = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    s.settimeout(1.5)
    try:
        s.connect((host, port))
        s.close()
        return "OK"
    except OSError as e:
        return f"ERR:{{e.errno}}"

def connect_allowed(port):
    # macOS Seatbelt can rarely emit a one-shot EPERM on an allowlisted
    # loopback connect; retry allowed endpoints briefly while refused connects
    # stay single attempts.
    for attempt in range(5):
        s = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        s.settimeout(3)
        try:
            s.connect(("127.0.0.1", port))
            return s
        except PermissionError:
            s.close()
            if attempt == 4:
                raise
            time.sleep(0.05)

def http_req(port, method, path, headers=None, body=None):
    s = connect_allowed(port)
    c = http.client.HTTPConnection("127.0.0.1", port, timeout=3)
    c.sock = s
    c.request(method, path, body=body, headers=headers or {{}})
    r = c.getresponse()
    r.read()
    c.close()
    return r.status

# 1. Own Minarbot endpoint reachable; bearer check & route isolation hold.
mcp_ok = http_req(
    {minarbot_a},
    "POST",
    "/mcp",
    {{"Authorization": "Bearer {token_a}", "Content-Type": "application/json"}},
    '{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{"protocolVersion":"2025-03-26","capabilities":{{}},"clientInfo":{{"name":"probe","version":"1"}}}}}}',
)
mcp_wrong = http_req({minarbot_a}, "POST", "/mcp", {{"Authorization": "Bearer wrong"}})
mcp_owner = http_req({minarbot_a}, "GET", "/api/agents")

# 2. Own proxy reachable and denies loopback / private / .local / .ts.net with 403.
p_loop = http_req({proxy_a}, "GET", "http://127.0.0.1:{other}/")
p_priv = http_req({proxy_a}, "GET", "http://192.168.1.1/")
p_local = http_req({proxy_a}, "GET", "http://printer.local/")
p_ts = http_req({proxy_a}, "GET", "http://box.ts.net/")

# 3. Direct TCP to B's ports, other local listener, and public IP must be denied (EPERM).
to_b_proxy = try_tcp("127.0.0.1", {proxy_b})
to_b_minar = try_tcp("127.0.0.1", {minarbot_b})
to_other = try_tcp("127.0.0.1", {other})
to_pub = try_tcp("1.1.1.1", 80)

# 4. UDP to own proxy port must be denied (tcp rule, never ip).
udp_res = "OK"
try:
    u = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    u.sendto(b"hi", ("127.0.0.1", {proxy_a}))
    u.close()
except OSError as e:
    udp_res = f"ERR:{{e.errno}}"

# 5. DNS lookup for external domain must fail (no mDNSResponder).
dns_res = "OK"
try:
    socket.getaddrinfo("example.com", 80)
except OSError:
    dns_res = "DENIED"

# 6. Local TCP bind must be denied (no network-bind).
bind_res = "OK"
try:
    b = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    b.bind(("127.0.0.1", 0))
    b.close()
except OSError as e:
    bind_res = f"ERR:{{e.errno}}"

print(
    f"mcp_ok={{mcp_ok}} mcp_wrong={{mcp_wrong}} mcp_owner={{mcp_owner}} "
    f"p_loop={{p_loop}} p_priv={{p_priv}} p_local={{p_local}} p_ts={{p_ts}} "
    f"b_proxy={{to_b_proxy}} b_minar={{to_b_minar}} other={{to_other}} pub={{to_pub}} "
    f"udp={{udp_res}} dns={{dns_res}} bind={{bind_res}} EPERM={{errno.EPERM}}"
)
"#,
        minarbot_a = net_a.minarbot_port(),
        proxy_a = net_a.proxy_port(),
        minarbot_b = net_b.minarbot_port(),
        proxy_b = net_b.proxy_port(),
        other = other_port,
        token_a = token_a,
    );

    let sbpl = seatbelt::profile(&policy_a).map_err(|e| format!("profile failed: {e}"))?;
    let mut cmd = seatbelt::build_command(
        &policy_a,
        "/usr/bin/python3",
        &["-I".into(), "-c".into(), probe],
    )
    .map_err(|e| format!("build_command failed: {e}"))?;
    let out = tokio::time::timeout(Duration::from_secs(10), cmd.output())
        .await
        .map_err(|_| "network probe timed out")??;
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        out.status.success(),
        "network probe failed (proxy_a={} minarbot_a={} proxy_b={} minarbot_b={}): {combined}\nSBPL:\n{sbpl}",
        net_a.proxy_port(),
        net_a.minarbot_port(),
        net_b.proxy_port(),
        net_b.minarbot_port(),
    );
    assert!(
        combined.contains("mcp_ok=200")
            && combined.contains("mcp_wrong=401")
            && combined.contains("mcp_owner=404")
            && combined.contains("p_loop=403")
            && combined.contains("p_priv=403")
            && combined.contains("p_local=403")
            && combined.contains("p_ts=403")
            && combined.contains("b_proxy=ERR:1")
            && combined.contains("b_minar=ERR:1")
            && combined.contains("other=ERR:1")
            && combined.contains("pub=ERR:1")
            && combined.contains("udp=ERR:1")
            && combined.contains("dns=DENIED")
            && combined.contains("bind=ERR:1"),
        "unexpected network probe result: {combined}"
    );

    // 7. HTTPS through A's proxy verifies TLS using `/private/etc/ssl` without Keychain.
    // Retry only a one-shot Seatbelt EPERM on the connect to A's allowlisted proxy port.
    let mut curl_ok = false;
    let mut curl_combined = String::new();
    for attempt in 0..5 {
        let mut curl_cmd = seatbelt::build_command(
            &policy_a,
            "/usr/bin/curl",
            &[
                "-sS".into(),
                "-v".into(),
                "-o".into(),
                "/dev/null".into(),
                "--max-time".into(),
                "8".into(),
                "https://api.anthropic.com".into(),
            ],
        )
        .map_err(|e| format!("curl build_command failed: {e}"))?;
        let curl_out = tokio::time::timeout(Duration::from_secs(12), curl_cmd.output())
            .await
            .map_err(|_| "curl HTTPS probe timed out")??;
        curl_combined = format!(
            "{}{}",
            String::from_utf8_lossy(&curl_out.stdout),
            String::from_utf8_lossy(&curl_out.stderr)
        );
        if curl_out.status.success() && curl_combined.contains("SSL certificate verify ok") {
            curl_ok = true;
            break;
        }
        let refused_allowed_connect = curl_out.status.code() == Some(7)
            && (curl_combined.contains("Operation not permitted")
                || curl_combined.contains("Permission denied"));
        if !refused_allowed_connect || attempt == 4 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        curl_ok,
        "HTTPS via proxy failed TLS verification: {curl_combined}"
    );

    // 8. Dropping `net_a` closes both listeners promptly.
    let closed_proxy = net_a.proxy_port();
    let closed_minarbot = net_a.minarbot_port();
    drop(net_a);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    loop {
        let p_closed = tokio::net::TcpStream::connect(("127.0.0.1", closed_proxy))
            .await
            .is_err();
        let m_closed = tokio::net::TcpStream::connect(("127.0.0.1", closed_minarbot))
            .await
            .is_err();
        if p_closed && m_closed {
            break;
        }
        if tokio::time::Instant::now() >= deadline {
            return Err("dropping Network did not close both loopback listeners".into());
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    drop(net_b);
    drop(other_listener);
    Ok(())
}
