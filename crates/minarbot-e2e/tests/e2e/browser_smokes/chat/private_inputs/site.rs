//! Full sign-in via an isolated Computer. The certificate is trusted only in
//! the temporary agent's home. The page reports a match without sending any
//! credentials in a URL, a receipt or a screenshot.
use super::*;
use std::{
    fs,
    path::Path,
    process::{Command, Stdio},
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, BufReader, Lines},
    process::{Child, ChildStderr},
    time::timeout,
};

const HOST: &str = "bookings.example.test";
const SITE: &str = "https://bookings.example.test";

fn prepare(dir: &Path, tool: &str, args: &[&str]) -> Result<()> {
    let result = Command::new(tool)
        .args(args)
        .current_dir(dir)
        .env("HOME", dir)
        .stdin(Stdio::null())
        .output()?;
    ensure!(
        result.status.success(),
        "Could not prepare the test site with {tool}"
    );
    Ok(())
}

struct Site {
    server: Child,
    lines: Lines<BufReader<ChildStderr>>,
    port: u16,
}

impl Site {
    async fn start(root: &TestRoot) -> Result<Self> {
        let dir = root.dir("certificates")?;
        prepare(
            &dir,
            "openssl",
            &[
                "req",
                "-x509",
                "-newkey",
                "rsa:2048",
                "-nodes",
                "-days",
                "1",
                "-subj",
                "/CN=Minarbot test CA",
                "-addext",
                "basicConstraints=critical,CA:TRUE",
                "-out",
                "ca.pem",
                "-keyout",
                "ca.key",
            ],
        )?;
        prepare(
            &dir,
            "openssl",
            &[
                "req",
                "-x509",
                "-newkey",
                "rsa:2048",
                "-nodes",
                "-days",
                "1",
                "-subj",
                &format!("/CN={HOST}"),
                "-addext",
                &format!("subjectAltName=DNS:{HOST}"),
                "-CA",
                "ca.pem",
                "-CAkey",
                "ca.key",
                "-out",
                "site.pem",
                "-keyout",
                "site.key",
            ],
        )?;
        let public = root.dir("public")?;
        let expected = ring::digest::digest(
            &ring::digest::SHA256,
            format!("{USERNAME}\n{PASSWORD}").as_bytes(),
        );
        let fingerprint = serde_json::to_string(expected.as_ref())?;
        fs::write(public.join("login.html"), r#"<!doctype html><title>Bookings</title>
            <p id="state">Empty form</p>
            <form autocomplete="off" oninput="document.querySelector('#state').textContent = 'Edited form'">
            <label>Booking account<input id="login" required></label>
            <label>Booking passphrase<input id="pass" type="password" required></label>
            <button>Confirm booking</button></form>
            <script>
            document.querySelector("form").onsubmit = async e => {
                e.preventDefault();
                try {
                    const pair = document.querySelector('#login').value + "\n" + document.querySelector('#pass').value;
                    const bytes = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(pair));
                    const actual = JSON.stringify([...new Uint8Array(bytes)]);
                    location.replace(actual === 'EXPECTED' ? '/verified.html' : '/rejected.html');
                } catch {
                    location.replace('/script-error.html');
                }
            };
            </script>"#.replace("EXPECTED",&fingerprint))?;
        fs::write(public.join("verified.html"), "Confirmed")?;
        fs::write(public.join("rejected.html"), "Incorrect details")?;
        fs::write(public.join("script-error.html"), "Validation failed")?;
        let mut server = tokio::process::Command::new("stdbuf")
            .args([
                "-oL",
                "-eL",
                "openssl",
                "s_server",
                "-WWW",
                "-accept",
                "127.0.0.1:0",
                "-cert",
                "../certificates/site.pem",
                "-key",
                "../certificates/site.key",
            ])
            .current_dir(public)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;
        let mut lines = BufReader::new(server.stdout.as_mut().ok_or("test server stdout")?).lines();
        let port = timeout(Duration::from_secs(10), async {
            while let Some(line) = lines.next_line().await? {
                if let Some(p) = line.strip_prefix("ACCEPT 127.0.0.1:") {
                    return Ok::<_, std::io::Error>(p.to_owned());
                }
            }
            Err(std::io::Error::other("Test server stopped"))
        })
        .await??
        .parse()?;
        let lines = BufReader::new(server.stderr.take().ok_or("test server requests")?).lines();
        Ok(Self {
            server,
            lines,
            port,
        })
    }

    async fn check_receipt(&mut self) -> Result<()> {
        timeout(Duration::from_secs(15), async {
            let mut visited = false;
            while let Some(line) = self.lines.next_line().await? {
                let Some((_, file)) = line.trim().split_once("FILE:") else {
                    continue;
                };
                match file {
                    "login.html" => {
                        visited = true;
                        eprintln!("Login page requested");
                    }
                    "verified.html" if visited => return Ok(()),
                    "rejected.html" => return Err("The test site rejected the login".into()),
                    "script-error.html" => {
                        return Err("The test page could not validate the login".into())
                    }
                    _ => {}
                }
            }
            Result::<()>::Err("No receipt".into())
        })
        .await
        .map_err(|_| "Timed out waiting for the site receipt")??;
        self.server.kill().await?;
        Ok(())
    }
}

fn trust_site(root: &TestRoot, agent: &str) -> Result<()> {
    let dir = root.dir("certificates")?;
    let home = root.dir(format!("data/agent-desktops/{agent}/home/.pki/nssdb"))?;
    let db = format!("sql:{}", home.display());
    prepare(&dir, "certutil", &["-N", "--empty-password", "-d", &db])?;
    prepare(
        &dir,
        "certutil",
        &[
            "-A",
            "-n",
            "Test site",
            "-t",
            "C,,",
            "-d",
            &db,
            "-i",
            "ca.pem",
        ],
    )
}

fn sign_in(model: &ScriptedModel, approved_site: &'static str) {
    model.respond(move |r| {
        let results: Vec<Value> = r
            .tool_results()
            .iter()
            .filter_map(|m| serde_json::from_str(m["content"].as_str()?).ok())
            .collect();
        let call = |tool, args| Reply::tool_call(&new_id(), tool, args);
        let Some(request) = results.first() else {
            return call(
                "request_secret",
                json!({"kind":"login","origin":approved_site,"reason":"Confirm your booking."}),
            );
        };
        if request["status"] != "provided" || !request["secretRef"].is_string() {
            return Reply::text("No sign-in details supplied.");
        }
        if results.len() == 1 {
            return call(
                "browser_navigate",
                json!({"url":format!("{SITE}/login.html")}),
            );
        }
        if approved_site != SITE && results.len() == 4 {
            let refusal = &results[3];
            if refusal["status"] == "not_filled"
                && refusal.get("placeholder").is_none()
                && refusal["message"]
                    .as_str()
                    .is_some_and(|m| m.contains("one-time"))
            {
                return call("browser_snapshot", json!({}));
            }
            return Reply::text("Site protection failed.");
        }
        if approved_site != SITE && results.len() == 5 {
            let tree = results[4]["tree"].as_str().unwrap_or_default();
            return Reply::text(
                if tree.contains("Empty form") && !tree.contains("Edited form") {
                    "The form on the other site stayed empty."
                } else {
                    "Checking the other site failed."
                },
            );
        }
        if let Some(result) = results.last().filter(|v| v["status"] != "done") {
            eprintln!(
                "Tool step {} did not finish. Field refused={}, error={}",
                results.len(),
                result["status"] == "not_filled",
                result["error"].is_string()
            );
            return Reply::text(format!("Step {} failed.", results.len()));
        }
        if results.len() == 2 {
            return call("browser_snapshot", json!({}));
        }
        let find = |label: &str| {
            results[2]["tree"]
                .as_str()?
                .lines()
                .filter(|line| line.contains(label))
                .find_map(|line| line.split_once("[ref=")?.1.strip_suffix(']'))
        };
        let (field, label) = match results.len() {
            3 => ("username", "Booking account"),
            4 => ("password", "Booking passphrase"),
            5 => ("", "Confirm booking"),
            _ => return Reply::text("Booking submitted."),
        };
        let Some(target) = find(label) else {
            let tree = results[2]["tree"].as_str().unwrap_or_default();
            eprintln!(
                "Login form present={}, certificate error={}, field present={}, references={}",
                tree.contains("Bookings"),
                tree.contains("ERR_CERT") || tree.contains("Privacy error"),
                tree.contains(label),
                tree.matches("[ref=").count()
            );
            return Reply::text(format!("Missing field {label}."));
        };
        if field.is_empty() {
            call("browser_click", json!({"ref":target}))
        } else {
            call(
                "computer_fill_secret",
                json!({"entry":request["secretRef"],"which":field,"ref":target}),
            )
        }
    });
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires XFCE, Xvnc, Chrome, unprivileged bwrap, OpenSSL 3, stdbuf and certutil"]
async fn use_once_signs_in_to_an_isolated_site_on_the_agents_desktop() -> Result<()> {
    exercise_login(SITE, "private-site").await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires XFCE, Xvnc, Chrome, unprivileged bwrap, OpenSSL 3, stdbuf and certutil"]
async fn a_one_time_login_stays_off_a_different_site() -> Result<()> {
    exercise_login("https://accounts.example.test", "private-other-site").await
}

async fn exercise_login(approved_site: &'static str, name: &'static str) -> Result<()> {
    let root = TestRoot::new()?;
    let mut site = Site::start(&root).await?;
    let model = catalog_model().await?;
    sign_in(&model, approved_site);
    let app = root
        .start(
            ServerConfig::new()
                .real_clock()
                .option(
                    "dist",
                    browser::client_dist()?.to_string_lossy().into_owned(),
                )
                .option(
                    "desktop",
                    json!({"enabled":true,"leaseDir":root.dir("leases")?,
            "testOnlyProxyTarget":{"hostname":HOST,"port":site.port,"httpsPort":site.port}}),
                ),
        )
        .await?;
    seed_instance(&app, &root, &model).await?;
    let profile = minarbot_testkit::providers::AgentSpec::new("Smoke Agent")
        .field("model", MODELS[0])
        .instance("smoke-codex")
        .create(&app)
        .await?;
    let agent = profile["id"].as_str().ok_or("agent")?;
    trust_site(&root, agent)?;
    browser::smoke(name, async |page: &Browser| {
        page.goto(&app.url(&format!("/agents/{agent}"))).await?;
        page.click("button", "Edit profile").await?;
        page.click("tab", "Advanced").await?;
        page.click("switch", "Computer").await?;
        page.find("switch", "Shared browser profile").await?;
        page.key("Escape").await?;
        page.gone("tab", "Advanced").await?;
        page.fill("textbox", "Message Smoke Agent", "Confirm my booking.")
            .await?;
        page.key("Enter").await?;
        page.find("region", "Private request").await?;
        page.wait_text(approved_site).await?;
        fill_private(page).await?;
        page.click("button", "Use once").await?;
        page.wait_text("Provided for this task").await?;
        let expected = if approved_site == SITE {
            "Booking submitted."
        } else {
            "The form on the other site stayed empty."
        };
        until("confirmation from the booking agent", || async {
            let text = page.text().await?;
            ensure!(
                !text.contains("failed.") && !text.contains("Missing field"),
                "The agent could not complete the test site form"
            );
            Ok(text.contains(expected).then_some(()))
        })
        .await?;
        if approved_site == SITE {
            site.check_receipt().await?;
        } else {
            site.server.kill().await?;
        }
        no_private_values(page, &model).await?;
        ensure!(
            app.get("/api/vault").await? == json!([]),
            "one-time login persisted"
        );
        Ok(())
    })
    .await
}
