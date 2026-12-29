pub(crate) mod browser;
mod browser_view;
pub(crate) mod cdp;
pub(crate) mod jobs;

use super::browser_actions;
use crate::sync::Mutex;
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::Deserialize;
use serde_json::json;
use std::{
    collections::BTreeMap,
    ffi::OsString,
    io::{self, BufRead, Read, Write},
    os::unix::{fs::DirBuilderExt, process::CommandExt},
    path::Path,
    process::Stdio,
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, BufReader},
    net::{TcpListener, UnixStream},
    process::{Child, Command},
    signal::unix::{signal, SignalKind},
    sync::{mpsc, oneshot},
    time::{interval, sleep, timeout, Instant},
};

type Result<T> = crate::db::Result<T>;
pub(super) const BINARY: &str = "/minarbot-server";
pub(super) const PROXY: &str = "/run/minarbot/proxy.sock";
pub(super) const BROWSER_CLASS: &str = "^(google-chrome(-stable)?|chromium(-browser)?)$";
const CONTAINER_PROXY: &str = "/run/minarbot-proxy/proxy.sock";
const HOME: &str = "/home/desktop";
/// Set by the image with development tools.
const DEV: &str = "MINARBOT_DEV_COMPUTER";
const PROXY_URL: &str = "http://127.0.0.1:3128";
const MAX_OUTPUT: u64 = 1024 * 1024;
// 128 project values of 16 KiB each, with up to six bytes per JSON-escaped byte.
const MAX_ENVIRONMENT_LINE: u64 = 13 * 1024 * 1024;
const START_TIMEOUT: Duration = Duration::from_secs(20);

fn detect_artcraft() -> Option<(&'static str, &'static str)> {
    if Path::new("/usr/bin/artcraft").is_file() {
        Some(("artcraft", "artcraft"))
    } else if Path::new("/usr/bin/artcraft-launcher").is_file() {
        Some(("artcraft-launcher", "ai.storyteller.artcraft-launcher"))
    } else {
        None
    }
}

fn seed_desktop() -> io::Result<()> {
    seed_desktop_in(Path::new(HOME), detect_artcraft())
}

fn seed_desktop_in(home: &Path, artcraft_exec: Option<(&str, &str)>) -> io::Result<()> {
    let base = home.join(".config/xfce4");
    let channels = base.join("xfconf/xfce-perchannel-xml");
    std::fs::create_dir_all(&channels)?;
    let launcher = base.join("panel/launcher-1");
    std::fs::create_dir_all(&launcher)?;
    let panel = channels.join("xfce4-panel.xml");
    if panel.exists() {
        let existing = std::fs::read_to_string(&panel)?;
        let missing_menu = !existing.contains("applicationsmenu");
        let missing_artcraft =
            artcraft_exec.is_some() && !existing.contains("minarbot-artcraft.desktop");
        if missing_menu || missing_artcraft {
            std::fs::remove_file(&panel)?;
        }
    }
    let launcher_items = if artcraft_exec.is_some() {
        r#"<value type="string" value="minarbot-terminal.desktop"/><value type="string" value="minarbot-artcraft.desktop"/>"#
    } else {
        r#"<value type="string" value="minarbot-terminal.desktop"/>"#
    };
    let panel_xml = format!(
        r#"<property name="configver" type="int" value="2"/><property name="panels" type="array"><value type="int" value="1"/><property name="panel-1" type="empty"><property name="position" type="string" value="p=6;x=0;y=0"/><property name="position-locked" type="bool" value="true"/><property name="length" type="uint" value="100"/><property name="size" type="uint" value="32"/><property name="plugin-ids" type="array"><value type="int" value="1"/><value type="int" value="5"/><value type="int" value="2"/><value type="int" value="3"/><value type="int" value="4"/></property></property></property><property name="plugins" type="empty"><property name="plugin-5" type="string" value="applicationsmenu"><property name="button-title" type="string" value="Apps"/><property name="show-button-title" type="bool" value="true"/><property name="show-generic-names" type="bool" value="false"/></property><property name="plugin-1" type="string" value="launcher"><property name="items" type="array">{launcher_items}</property></property><property name="plugin-2" type="string" value="tasklist"/><property name="plugin-3" type="string" value="separator"><property name="expand" type="bool" value="true"/><property name="style" type="uint" value="0"/></property><property name="plugin-4" type="string" value="clock"/></property>"#
    );
    for (name, xml) in [
        (
            "xfwm4",
            r#"<property name="general" type="empty"><property name="use_compositing" type="bool" value="false"/><property name="workspace_count" type="int" value="1"/></property>"#,
        ),
        (
            "xfce4-desktop",
            r#"<property name="backdrop" type="empty"><property name="screen0" type="empty"><property name="monitorVNC-0" type="empty"><property name="workspace0" type="empty"><property name="image-style" type="int" value="0"/><property name="color-style" type="int" value="0"/><property name="rgba1" type="array"><value type="double" value="0.11"/><value type="double" value="0.12"/><value type="double" value="0.16"/><value type="double" value="1"/></property></property></property></property></property><property name="desktop-icons" type="empty"><property name="style" type="int" value="0"/></property>"#,
        ),
        ("xfce4-panel", panel_xml.as_str()),
    ] {
        let file = channels.join(format!("{name}.xml"));
        if !file.exists() {
            std::fs::write(
                file,
                format!(
                    r#"<?xml version="1.0" encoding="UTF-8"?><channel name="{name}" version="1.0">{xml}</channel>"#
                ),
            )?;
        }
    }
    std::fs::write(
        launcher.join("minarbot-terminal.desktop"),
        "[Desktop Entry]\nType=Application\nName=Terminal\nIcon=utilities-terminal\nExec=xfce4-terminal --disable-server\nTerminal=false\n",
    )?;
    if let Some((exec, icon)) = artcraft_exec {
        let entry = format!(
            "[Desktop Entry]\nType=Application\nCategories=Graphics;\nName=ArtCraft\nComment=AI image and video studio\nExec={exec}\nIcon={icon}\nTerminal=false\n"
        );
        std::fs::write(launcher.join("minarbot-artcraft.desktop"), &entry)?;
        let apps = home.join(".local/share/applications");
        std::fs::create_dir_all(&apps)?;
        std::fs::write(apps.join("minarbot-artcraft.desktop"), entry)?;
    }
    Ok(())
}

struct Program {
    name: &'static str,
    child: Child,
    critical: bool,
}

struct Supervisor {
    environment: BTreeMap<OsString, OsString>,
    programs: Vec<Program>,
    connection: Option<cdp::Connection>,
    browser: Option<browser::Browser>,
    /// The shell of the development mode; nothing starts it in the ordinary one.
    jobs: Option<jobs::Jobs>,
}

impl Supervisor {
    fn new() -> Result<Self> {
        let display = std::env::var("DISPLAY")?;
        let display = display.strip_prefix("unix/").unwrap_or(&display);
        if !display
            .strip_prefix(':')
            .and_then(|value| value.parse::<u16>().ok())
            .is_some_and(|value| (100..300).contains(&value))
        {
            return Err("Invalid desktop display.".into());
        }
        let mut environment = std::env::vars_os().collect::<BTreeMap<_, _>>();
        // Its own network namespace makes loopback reach only this Computer.
        let dev = environment.contains_key(std::ffi::OsStr::new(DEV));
        let direct = if dev { "localhost,127.0.0.1,::1" } else { "" };
        for (name, value) in [
            ("DISPLAY", display),
            ("http_proxy", PROXY_URL),
            ("https_proxy", PROXY_URL),
            ("HTTP_PROXY", PROXY_URL),
            ("HTTPS_PROXY", PROXY_URL),
            ("ALL_PROXY", PROXY_URL),
            ("no_proxy", direct),
            ("NO_PROXY", direct),
            ("XDG_CURRENT_DESKTOP", "XFCE"),
            ("XDG_SESSION_TYPE", "x11"),
            (
                "XDG_DATA_DIRS",
                "/home/desktop/.local/share:/usr/local/share:/usr/share",
            ),
            ("WEBKIT_DISABLE_DMABUF_RENDERER", "1"),
            ("LIBGL_ALWAYS_SOFTWARE", "1"),
        ] {
            environment.insert(name.into(), value.into());
        }
        Ok(Self {
            environment,
            programs: Vec::new(),
            connection: None,
            browser: None,
            jobs: dev.then(jobs::Jobs::default),
        })
    }

    fn command(&self, name: &str) -> Command {
        let mut command = Command::new(name);
        command
            .env_clear()
            .envs(&self.environment)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        command.as_std_mut().process_group(0);
        command
    }

    fn launch(&mut self, name: &'static str, arguments: &[&str], critical: bool) -> Result<()> {
        let child = self.command(name).args(arguments).spawn()?;
        self.programs.push(Program {
            name,
            child,
            critical,
        });
        Ok(())
    }

    fn check(&mut self) -> Result<()> {
        for program in &mut self.programs {
            if program.critical && program.child.try_wait()?.is_some() {
                return Err(format!("Desktop {} stopped.", program.name).into());
            }
        }
        Ok(())
    }

    async fn tool<S: AsRef<std::ffi::OsStr>>(
        &self,
        name: &str,
        arguments: &[S],
        deadline: Duration,
    ) -> Result<Vec<u8>> {
        let mut command = self.command(name);
        command.args(arguments).stdout(Stdio::piped());
        let mut child = command.spawn()?;
        let stdout = child
            .stdout
            .take()
            .ok_or("Desktop tool output unavailable.")?;
        let result = timeout(deadline, async {
            let mut bytes = Vec::new();
            stdout.take(MAX_OUTPUT + 1).read_to_end(&mut bytes).await?;
            if bytes.len() as u64 > MAX_OUTPUT {
                return Err("Desktop tool output exceeded its limit.".into());
            }
            if !child.wait().await?.success() {
                return Err("Desktop tool failed.".into());
            }
            Ok(bytes)
        })
        .await;
        if result.as_ref().is_err() || result.as_ref().is_ok_and(|result| result.is_err()) {
            signal_group(&child, rustix::process::Signal::KILL);
        }
        result?
    }

    async fn wait_for(&mut self, arguments: &[&str], watch_chrome: bool) -> Result<()> {
        let deadline = Instant::now() + START_TIMEOUT;
        while Instant::now() < deadline {
            self.check()?;
            if watch_chrome
                && self.programs.last_mut().is_some_and(|program| {
                    program.child.try_wait().is_ok_and(|child| child.is_some())
                })
            {
                break;
            }
            if self
                .tool("xdotool", arguments, Duration::from_secs(2))
                .await
                .is_ok()
            {
                return Ok(());
            }
            sleep(Duration::from_millis(100)).await;
        }
        Err("Desktop did not become ready.".into())
    }

    async fn start_bus(&mut self) -> Result<()> {
        let mut child = self
            .command("dbus-daemon")
            .args(["--session", "--nofork", "--print-address=1"])
            .stdout(Stdio::piped())
            .spawn()?;
        let stdout = child
            .stdout
            .take()
            .ok_or("Private D-Bus output unavailable.")?;
        self.programs.push(Program {
            name: "dbus-daemon",
            child,
            critical: false,
        });
        let address = timeout(
            Duration::from_secs(5),
            BufReader::new(stdout).lines().next_line(),
        )
        .await??
        .filter(|text| !text.is_empty())
        .ok_or("Private D-Bus did not start.")?;
        self.environment
            .insert("DBUS_SESSION_BUS_ADDRESS".into(), address.into());
        Ok(())
    }

    fn launch_chrome(&mut self, binary: &str, no_sandbox: bool) -> Result<Diagnostics> {
        let mut command = self.command("sh");
        let connection = cdp::Connection::configure(&mut command, binary)?;
        command.args([
            "--user-data-dir=/home/desktop/chrome",
            "--profile-directory=Default",
            "--no-first-run",
            "--no-default-browser-check",
            "--hide-crash-restore-bubble",
            "--disable-sync",
            "--disable-extensions",
            "--disable-background-networking",
            "--disable-features=Signin,ChromeWhatsNewUI,MediaRouter",
            "--password-store=basic",
            "--window-size=1280,800",
            "--start-maximized",
            "--proxy-server=http://127.0.0.1:3128",
            "--disable-quic",
            "--force-webrtc-ip-handling-policy=disable_non_proxied_udp",
        ]);
        if self.jobs.is_none() {
            command.arg("--proxy-bypass-list=<-loopback>");
        }
        if no_sandbox {
            command.arg("--no-sandbox");
        }
        let mut child = command.arg("about:blank").stderr(Stdio::piped()).spawn()?;
        self.connection = Some(connection);
        let stderr = child
            .stderr
            .take()
            .ok_or("Chrome diagnostics unavailable.")?;
        self.programs.push(Program {
            name: "Chrome",
            child,
            critical: false,
        });
        Ok(capture_diagnostics(stderr))
    }

    async fn start(&mut self) -> Result<()> {
        seed_desktop()?;
        self.start_bus().await?;
        let display = self
            .environment
            .get(std::ffi::OsStr::new("DISPLAY"))
            .and_then(|value| value.to_str())
            .ok_or("Desktop display unavailable.")?
            .to_owned();
        let geometry =
            std::env::var("MINARBOT_DESKTOP_GEOMETRY").unwrap_or_else(|_| "1280x800".into());
        super::options::dimensions(&geometry)?;
        let xvnc =
            super::runtime::program(&["Xvnc", "Xtigervnc"]).ok_or("TigerVNC is unavailable.")?;
        self.launch(
            if xvnc.ends_with("Xvnc") {
                "Xvnc"
            } else {
                "Xtigervnc"
            },
            &[
                &display,
                "-geometry",
                &geometry,
                "-depth",
                "24",
                "-dpi",
                "96",
                "-rfbport",
                "-1",
                "-rfbunixpath",
                "/run/minarbot/vnc.sock",
                "-rfbunixmode",
                "0600",
                "-SecurityTypes",
                "None",
                "-AlwaysShared",
                "-AcceptSetDesktopSize",
                "-FrameRate",
                "30",
                "-MaxCutText",
                "262144",
                "-desktop",
                "Minarbot desktop",
                "-nolisten",
                "tcp",
            ],
            true,
        )?;
        self.wait_for(&["getdisplaygeometry"], false).await?;
        if super::runtime::program(&["xsetroot"]).is_some() {
            let _ = self
                .tool(
                    "xsetroot",
                    &["-cursor_name", "left_ptr"],
                    Duration::from_secs(2),
                )
                .await;
        }
        self.launch("xfwm4", &["--compositor=off", "--sm-client-disable"], true)?;
        sleep(Duration::from_millis(150)).await;
        self.launch(
            "xfdesktop",
            &["--sm-client-disable", "--disable-wm-check"],
            true,
        )?;
        self.launch(
            "xfce4-panel",
            &["--sm-client-disable", "--disable-wm-check"],
            true,
        )?;
        let chrome =
            super::runtime::program(&["google-chrome", "google-chrome-stable", "chromium"])
                .ok_or("Chrome or Chromium is unavailable.")?;
        let binary = chrome.to_str().ok_or("Invalid browser path.")?;
        let search = ["search", "--onlyvisible", "--class", BROWSER_CLASS];
        let root = rustix::process::geteuid().is_root();
        let diagnostics = self.launch_chrome(binary, root)?;
        if let Err(error) = self.wait_for(&search, true).await {
            self.check()?;
            if !sandbox_failure(&diagnostics.lock()) {
                return Err(error);
            }
            if let Some(previous) = self.programs.last_mut() {
                signal_group(&previous.child, rustix::process::Signal::KILL);
                let _ = previous.child.wait().await;
            }
            self.launch_chrome(binary, true)?;
            self.wait_for(&search, true).await?;
            writeln!(io::stdout(), "chrome-no-sandbox")?;
        }
        self.wait_for(
            &[
                "search",
                "--onlyvisible",
                "--class",
                BROWSER_CLASS,
                "windowactivate",
                "--sync",
            ],
            true,
        )
        .await?;
        if let Some(chrome) = self.programs.last_mut() {
            chrome.critical = true;
        }
        let connection = self
            .connection
            .take()
            .ok_or("Chrome DevTools pipe unavailable.")?;
        self.browser = Some(
            timeout(
                START_TIMEOUT,
                browser::Browser::start(
                    connection,
                    Path::new(HOME).join("chrome/minarbot-tabs.json"),
                ),
            )
            .await?
            .map_err(|_| "Chrome could not open its dedicated browser profile.")?,
        );
        Ok(())
    }

    async fn action(&mut self, request: &Request) -> Result<Vec<u8>> {
        let deadline = Duration::from_secs(10);
        match request.operation.as_str() {
            "browser" => {
                let [packet] = request.args.as_slice() else {
                    return Err("Invalid browser helper command.".into());
                };
                let request: browser_actions::Request = serde_json::from_str(packet)?;
                let read_only = request.action.read_only();
                let browser = self
                    .browser
                    .as_mut()
                    .ok_or("Chrome DevTools is unavailable.")?;
                let result = timeout(deadline, browser.run(request))
                    .await
                    .unwrap_or(Err(cdp::Error::Transport));
                let response = match result {
                    Ok(response) => response,
                    Err(cdp::Error::Rejected(message)) => browser_actions::Reply {
                        result: json!({"status":"error","error":message}),
                        image: None,
                    },
                    Err(_) if read_only => browser_actions::Reply {
                        result: json!({"status":"error","error":"Chrome could not finish the read. Try a fresh snapshot or use Computer pixels."}),
                        image: None,
                    },
                    Err(_) => return Err("Chrome input outcome may be uncertain.".into()),
                };
                Ok(serde_json::to_vec(&response)?)
            }
            "input" => self.tool("xdotool", &request.args, deadline).await,
            "secret-target" | "secret-fill" => {
                let [origin, target, fields @ ..] = request.args.as_slice() else {
                    return Err("Invalid secure input.".into());
                };
                let browser = self.browser.as_mut().ok_or("Browser is unavailable.")?;
                let matched = timeout(deadline, async {
                    match (request.operation.as_str(), fields) {
                        ("secret-target", []) => browser.focused(origin, target, None).await,
                        ("secret-fill", [value]) => {
                            browser.focused(origin, target, Some(value)).await
                        }
                        ("secret-fill", [value, reference, epoch]) if target.is_empty() => {
                            let epoch = epoch.parse().map_err(|_| cdp::Error::Command)?;
                            browser.secure_type(origin, reference, value, epoch).await
                        }
                        _ => Err(cdp::Error::Command),
                    }
                })
                .await?
                .map_err(|_| "Secure browser input outcome may be uncertain.")?;
                Ok(vec![u8::from(matched)])
            }
            "capture" => {
                let file = format!("/tmp/minarbot-{}.png", request.id);
                let result = async {
                    self.tool("scrot", &["-z", &file], deadline).await?;
                    let bytes = tokio::fs::File::open(&file).await?;
                    let mut image = Vec::new();
                    bytes
                        .take(16 * 1024 * 1024 + 1)
                        .read_to_end(&mut image)
                        .await?;
                    if image.len() > 16 * 1024 * 1024 {
                        return Err("Desktop capture exceeds its limit.".into());
                    }
                    Ok(image)
                }
                .await;
                let _ = tokio::fs::remove_file(&file).await;
                result
            }
            operation => self.shell(operation, &request.args),
        }
    }

    fn shell(&mut self, operation: &str, args: &[String]) -> Result<Vec<u8>> {
        let command = self.command("bash");
        let jobs = self
            .jobs
            .as_mut()
            .ok_or("Unknown desktop helper command.")?;
        let reply = match (operation, args) {
            ("shell-start", [start]) => jobs
                .start(command, &serde_json::from_str(start)?)
                .map(|job| json!({"job":job})),
            ("shell-status", [id]) => jobs.report(id.parse()?, false).map(|report| json!(report)),
            ("shell-output", [id]) => jobs.report(id.parse()?, true).map(|report| json!(report)),
            ("shell-stop", [id]) => jobs.stop(id.parse()?).map(|report| json!(report)),
            ("shell-active", []) => Ok(json!({"active":jobs.active()})),
            _ => return Err("Unknown desktop helper command.".into()),
        };
        let reply = reply.unwrap_or_else(|error| json!({"error":error.to_string()}));
        Ok(serde_json::to_vec(&reply)?)
    }

    async fn stop(&mut self) {
        if let Some(browser) = &mut self.browser {
            // Keep X11 and D-Bus available while Chrome flushes its profile.
            if let Some(chrome) = self
                .programs
                .last_mut()
                .filter(|program| program.name == "Chrome")
            {
                let _ = timeout(Duration::from_millis(1500), async {
                    browser.close().await;
                    chrome.child.wait().await
                })
                .await;
            }
        }
        for program in self.programs.iter().rev() {
            signal_group(&program.child, rustix::process::Signal::TERM);
        }
        sleep(Duration::from_secs(1)).await;
        for program in self.programs.iter().rev() {
            signal_group(&program.child, rustix::process::Signal::KILL);
        }
    }
}

fn signal_group(child: &Child, signal: rustix::process::Signal) {
    if let Some(pid) = child
        .id()
        .and_then(|pid| rustix::process::Pid::from_raw(pid as i32))
    {
        let _ = rustix::process::kill_process_group(pid, signal);
    }
}

#[derive(Deserialize)]
struct Request {
    id: u64,
    operation: String,
    args: Vec<String>,
}

pub(crate) async fn forward(listener: TcpListener, path: &'static str) {
    while let Ok((mut client, _)) = listener.accept().await {
        crate::supervisor::spawn("desktop supervisor", async move {
            if let Ok(mut upstream) = UnixStream::connect(path).await {
                let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
            }
        });
    }
}

pub(crate) async fn run() -> Result<()> {
    let path = match std::env::args().nth(2).as_deref() {
        Some(PROXY) => PROXY,
        Some(CONTAINER_PROXY) => CONTAINER_PROXY,
        _ => return Err("Invalid desktop proxy path.".into()),
    };
    if std::env::current_exe()?.as_os_str() != BINARY || std::env::args_os().len() != 3 {
        return Err("The desktop supervisor requires its sandbox and filtering proxy.".into());
    }
    let listener = TcpListener::bind(("127.0.0.1", 3128)).await?;
    let proxy = crate::supervisor::spawn("desktop supervisor", forward(listener, path));
    let mut supervisor = Supervisor::new()?;
    let mut term = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    let (send, mut requests) = mpsc::channel(1);
    let (finished, mut eof) = oneshot::channel();
    let (configure, environment) = oneshot::channel();
    crate::supervisor::thread("desktop supervisor", move || {
        let mut stdin = io::stdin().lock();
        let mut line = Vec::new();
        if path == CONTAINER_PROXY {
            // Keep project secrets out of OCI configuration, CLI arguments, and runtime logs.
            let read =
                Read::take(&mut stdin, MAX_ENVIRONMENT_LINE + 1).read_until(b'\n', &mut line);
            if !read.is_ok_and(|size| (1..=MAX_ENVIRONMENT_LINE).contains(&(size as u64)))
                || line.last() != Some(&b'\n')
            {
                return;
            }
            let Ok(values) = serde_json::from_slice::<BTreeMap<String, String>>(&line) else {
                return;
            };
            if configure.send(values).is_err() {
                return;
            }
        }
        loop {
            line.clear();
            let read = Read::take(&mut stdin, 65_537).read_until(b'\n', &mut line);
            if !read.is_ok_and(|size| (1..=65_536).contains(&size)) {
                break;
            }
            if let Ok(request) = serde_json::from_slice::<Request>(&line) {
                if send.blocking_send(request).is_err() {
                    break;
                }
            }
        }
        let _ = finished.send(());
    })?;
    let ready = tokio::select! {
        result = async {
            if path == CONTAINER_PROXY {
                let runtime_dir = "/tmp/minarbot-runtime";
                std::fs::DirBuilder::new().mode(0o700).create(runtime_dir)?;
                supervisor.environment.insert("XDG_RUNTIME_DIR".into(), runtime_dir.into());
                for (key, value) in environment.await? {
                    supervisor.environment.entry(key.into()).or_insert(value.into());
                }
            }
            supervisor.start().await
        } => Some(result),
        _ = term.recv() => None,
        _ = interrupt.recv() => None,
        _ = &mut eof => None,
    };
    let result = match ready {
        Some(Ok(())) => async {
            writeln!(io::stdout(), "ready")?;
            let mut monitor = interval(Duration::from_millis(100));
            let mut checkpoint = interval(Duration::from_secs(2));
            checkpoint.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                let request = tokio::select! {
                    request = requests.recv() => request,
                    _ = monitor.tick() => { supervisor.check()?; continue; }
                    _ = checkpoint.tick() => {
                        if let Some(browser) = &mut supervisor.browser {
                            let _ = timeout(Duration::from_millis(500), browser.checkpoint()).await;
                        }
                        continue;
                    }
                    _ = term.recv() => None,
                    _ = interrupt.recv() => None,
                    _ = &mut eof => None,
                };
                let Some(request) = request else {
                    break;
                };
                let result = tokio::select! {
                    result = supervisor.action(&request) => result,
                    _ = term.recv() => break,
                    _ = interrupt.recv() => break,
                    _ = &mut eof => break,
                };
                let message = match result {
                    Ok(data) => json!({"id":request.id,"data":STANDARD.encode(data)}),
                    Err(_) => json!({"id":request.id,"error":true}),
                };
                writeln!(io::stdout(), "{message}")?;
            }
            Ok(())
        }
        .await,
        Some(Err(error)) => {
            let _ = writeln!(io::stdout(), "failed");
            Err(error)
        }
        None => Ok(()),
    };
    proxy.abort();
    supervisor.stop().await;
    result
}

/// The last 16 KiB Chrome wrote to stderr.
pub(crate) type Diagnostics = Arc<Mutex<Vec<u8>>>;

/// Keeps the last 16 KiB Chrome wrote to stderr.
pub(crate) fn capture_diagnostics(
    mut stderr: impl tokio::io::AsyncRead + Unpin + Send + 'static,
) -> Diagnostics {
    let diagnostics = Diagnostics::default();
    let captured = diagnostics.clone();
    crate::supervisor::spawn("desktop supervisor", async move {
        let mut chunk = [0u8; 4096];
        while let Ok(size) = stderr.read(&mut chunk).await {
            if size == 0 {
                break;
            }
            let mut bytes = captured.lock();
            bytes.extend_from_slice(&chunk[..size]);
            let excess = bytes.len().saturating_sub(16_384);
            bytes.drain(..excess);
        }
    });
    diagnostics
}

/// Whether Chrome reported that its sandbox cannot start on this host, where
/// it keeps running without ever opening a page.
pub(crate) fn sandbox_failure(diagnostics: &[u8]) -> bool {
    let message = String::from_utf8_lossy(diagnostics).to_ascii_lowercase();
    message.contains("failed to move to new namespace")
        || message.contains("no usable sandbox")
        || message.lines().any(|line| {
            line.contains("zygote_host_impl_linux") && line.contains("operation not permitted")
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chrome_sandbox_failures_are_recognised_in_its_diagnostics() {
        assert!(sandbox_failure(
            b"[1:1:FATAL:zygote_host_impl_linux.cc(128)] No usable sandbox!"
        ));
        assert!(sandbox_failure(
            b"[1:1:FATAL:credentials.cc(131)] Check failed: . : Failed to move to new namespace"
        ));
        assert!(!sandbox_failure(
            b"[1:1:ERROR:bus.cc(407)] Failed to connect to the bus"
        ));
    }

    #[test]
    fn seed_desktop_writes_artcraft_launchers_and_refreshes_existing_panel() -> Result<()> {
        let scratch = crate::computer::desktop::tests::Scratch::new()?;
        let home = scratch.0.join("home");
        std::fs::create_dir_all(&home)?;

        // Seed once without ArtCraft to simulate an existing agent desktop.
        seed_desktop_in(&home, None)?;
        let panel = home.join(".config/xfce4/xfconf/xfce-perchannel-xml/xfce4-panel.xml");
        assert!(!std::fs::read_to_string(&panel)?.contains("minarbot-artcraft.desktop"));

        // Re-seed with ArtCraft available: panel XML refreshes and both desktop files exist.
        seed_desktop_in(&home, Some(("artcraft", "artcraft")))?;
        let panel_xml = std::fs::read_to_string(&panel)?;
        assert!(panel_xml.contains("minarbot-terminal.desktop"));
        assert!(panel_xml.contains("minarbot-artcraft.desktop"));

        let launcher_entry = std::fs::read_to_string(
            home.join(".config/xfce4/panel/launcher-1/minarbot-artcraft.desktop"),
        )?;
        let app_entry = std::fs::read_to_string(
            home.join(".local/share/applications/minarbot-artcraft.desktop"),
        )?;
        assert_eq!(launcher_entry, app_entry);
        assert!(launcher_entry.contains("Name=ArtCraft\n"));
        assert!(launcher_entry.contains("Categories=Graphics;\n"));
        assert!(launcher_entry.contains("Exec=artcraft\n"));
        assert!(launcher_entry.contains("Icon=artcraft\n"));
        Ok(())
    }
}
