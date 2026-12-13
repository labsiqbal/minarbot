use axum::{
    body::Bytes,
    extract::{DefaultBodyLimit, Path as RoutePath, State},
    http::{header, HeaderMap, StatusCode},
    response::{Html, IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs, io,
    net::TcpListener,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{mpsc, Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
type MediaSamples = BTreeMap<String, (&'static str, Vec<u8>)>;
const PAGE: &str = include_str!("../../../../desktop/tauri/media-probe/probe.html");
const SCRIPT: &str = include_str!("../../../../desktop/tauri/media-probe/probe.js");

struct Process(Child);

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn spawn(command: &mut Command) -> Result<Process> {
    Ok(Process(command.spawn().map_err(|error| {
        io::Error::other(format!("Could not start {command:?}: {error}"))
    })?))
}

fn output(command: &mut Command) -> Result<String> {
    let result = command.output()?;
    if !result.status.success() {
        return Err(format!(
            "{command:?} exited with {}\n{}",
            result.status,
            String::from_utf8_lossy(&result.stderr)
        )
        .into());
    }
    Ok(String::from_utf8(result.stdout)?.trim().to_owned())
}

struct Audio {
    home: PathBuf,
    runtime: PathBuf,
}

impl Audio {
    fn command(&self, program: &str) -> Command {
        let mut command = Command::new(program);
        command
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("LANG", "C.UTF-8")
            .env("GIO_USE_VFS", "local")
            .env(
                "DBUS_SESSION_BUS_ADDRESS",
                format!("unix:path={}/bus", self.runtime.display()),
            )
            .env(
                "DBUS_SYSTEM_BUS_ADDRESS",
                format!("unix:path={}/no-system-bus", self.runtime.display()),
            )
            .env("HOME", &self.home)
            .env("TMPDIR", &self.home)
            .env("XDG_CONFIG_HOME", self.home.join("config"))
            .env("XDG_DATA_HOME", self.home.join("data"))
            .env("XDG_CACHE_HOME", self.home.join("cache"))
            .env("XDG_STATE_HOME", self.home.join("state"))
            .env("XDG_RUNTIME_DIR", &self.runtime)
            .env("PIPEWIRE_REMOTE", "pipewire-0")
            .env("PIPEWIRE_RUNTIME_DIR", &self.runtime)
            .env("PULSE_RUNTIME_PATH", self.runtime.join("pulse"))
            .env(
                "PULSE_SERVER",
                format!("unix:{}/pulse/native", self.runtime.display()),
            );
        for name in ["DISPLAY", "XAUTHORITY"] {
            if let Some(value) = env::var_os(name) {
                command.env(name, value);
            }
        }
        command
    }

    fn start(&self, log: &Path) -> Result<Vec<Process>> {
        let mut children = Vec::new();
        for daemon in ["pipewire", "pipewire-pulse"] {
            let file = fs::File::create(log.join(format!("{daemon}.log")))?;
            children.push(spawn(self.command(daemon).stderr(file))?);
        }
        children.push(spawn(
            self.command("bwrap")
                .args([
                    "--die-with-parent",
                    "--ro-bind",
                    "/",
                    "/",
                    "--dev",
                    "/dev",
                    "--bind",
                ])
                .arg(&self.home)
                .arg(&self.home)
                .args(["--", "wireplumber"])
                .stderr(fs::File::create(log.join("wireplumber.log"))?),
        )?);
        wait_for(Duration::from_secs(8), || {
            output(self.command("pactl").arg("info")).ok()
        })
        .ok_or("Private PipeWire PulseAudio socket did not start")?;
        for sink in ["probe_input", "probe_output"] {
            output(self.command("pactl").args([
                "load-module",
                "module-null-sink",
                &format!("sink_name={sink}"),
            ]))?;
        }
        output(self.command("pactl").args([
            "load-module",
            "module-remap-source",
            "master=probe_input.monitor",
            "source_name=probe_mic",
        ]))?;
        wait_for(Duration::from_secs(8), || {
            output(
                self.command("pactl")
                    .args(["set-default-sink", "probe_output"]),
            )
            .ok()?;
            output(
                self.command("pactl")
                    .args(["set-default-source", "probe_mic"]),
            )
            .ok()
        })
        .ok_or("WirePlumber did not select the private microphone and sink")?;
        // A clocked tone distinguishes a captured microphone track from silence.
        children.push(spawn(
            self.command("paplay")
                .arg("--device=probe_input")
                .arg(self.home.join("fixtures/microphone.wav")),
        )?);
        children.reverse();
        Ok(children)
    }
}

fn ffmpeg(destination: &Path, inputs: &[&str], options: &[&str], seconds: &str) -> Result<()> {
    output(
        Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-nostdin",
                "-threads",
                "1",
                "-filter_threads",
                "1",
            ])
            .args(inputs)
            .args(options)
            .args(["-t", seconds])
            .arg(destination),
    )?;
    Ok(())
}

fn fixtures(directory: &Path) -> Result<MediaSamples> {
    fs::create_dir(directory)?;
    let tone = ["-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000"];
    ffmpeg(&directory.join("microphone.wav"), &tone, &[], "180")?;
    let mut samples = BTreeMap::new();
    for (name, extension, kind, codec) in [
        ("mp3", "mp3", "audio/mpeg", "libmp3lame"),
        ("wav", "wav", "audio/wav", "pcm_s16le"),
        ("ogg-vorbis", "ogg", "audio/ogg", "libvorbis"),
        ("ogg-opus", "ogg", "audio/ogg", "libopus"),
        ("m4a", "m4a", "audio/mp4", "aac"),
    ] {
        let file = directory.join(format!("{name}.{extension}"));
        ffmpeg(&file, &tone, &["-c:a", codec], "2")?;
        samples.insert(name.to_owned(), (kind, fs::read(file)?));
    }
    let video = ["-f", "lavfi", "-i", "testsrc2=size=128x96:rate=24"];
    let inputs = [video.as_slice(), tone.as_slice()].concat();
    for (name, extension, kind, video_codec, audio_codec) in [
        ("mp4", "mp4", "video/mp4", "libx264", "aac"),
        ("mov", "mov", "video/quicktime", "libx264", "aac"),
        ("mp4-hevc", "mp4", "video/mp4", "libx265", "aac"),
        ("webm-vp8", "webm", "video/webm", "libvpx", "libvorbis"),
        ("webm-vp9", "webm", "video/webm", "libvpx-vp9", "libopus"),
        ("webm-av1", "webm", "video/webm", "libaom-av1", "libopus"),
    ] {
        let file = directory.join(format!("{name}.{extension}"));
        let mut options = vec!["-c:v", video_codec, "-c:a", audio_codec, "-threads", "2"];
        if video_codec == "libx265" {
            options.extend(["-tag:v", "hvc1", "-x265-params", "pools=2:frame-threads=1"]);
        }
        if video_codec == "libaom-av1" {
            options.extend(["-cpu-used", "8"]);
        }
        ffmpeg(&file, &inputs, &options, "2")?;
        samples.insert(name.to_owned(), (kind, fs::read(file)?));
    }
    Ok(samples)
}

enum Event {
    Ready,
    Result(Value),
}

struct Server {
    events: mpsc::Sender<Event>,
    fixtures: MediaSamples,
    tutorial: Vec<u8>,
    audio: Audio,
    recording: Mutex<Option<Process>>,
}

fn media(headers: &HeaderMap, kind: &'static str, body: &[u8]) -> Response {
    let common = [
        (header::CONTENT_TYPE, kind),
        (header::ACCEPT_RANGES, "bytes"),
    ];
    let Some(range) = headers.get(header::RANGE) else {
        return (common, body.to_vec()).into_response();
    };
    let range = range.to_str().ok().and_then(|range| {
        let (start, end) = range.strip_prefix("bytes=")?.split_once('-')?;
        let start = start.parse::<usize>().ok()?;
        let end = if end.is_empty() {
            body.len().checked_sub(1)?
        } else {
            end.parse::<usize>().ok()?.min(body.len().checked_sub(1)?)
        };
        body.get(start..=end).map(|chunk| (start, end, chunk))
    });
    let Some((start, end, chunk)) = range else {
        return StatusCode::RANGE_NOT_SATISFIABLE.into_response();
    };
    (
        StatusCode::PARTIAL_CONTENT,
        common,
        [(
            header::CONTENT_RANGE,
            format!("bytes {start}-{end}/{}", body.len()),
        )],
        chunk.to_vec(),
    )
        .into_response()
}

fn peak(pcm: &[u8]) -> u16 {
    pcm.chunks_exact(2)
        .map(|sample| i16::from_le_bytes([sample[0], sample[1]]).unsigned_abs())
        .max()
        .unwrap_or(0)
}

fn start_monitor(state: &Server) -> Result<()> {
    let mut recording = state
        .recording
        .lock()
        .map_err(|_| "Recording lock poisoned")?;
    *recording = None;
    let file = fs::File::create(state.audio.home.join("monitor.pcm"))?;
    *recording = Some(spawn(
        state
            .audio
            .command("parec")
            .args([
                "--device=probe_output.monitor",
                "--latency-msec=50",
                "--raw",
                "--format=s16le",
                "--rate=48000",
                "--channels=1",
            ])
            .stdout(file),
    )?);
    Ok(())
}

fn stop_monitor(state: &Server) -> Result<u16> {
    let mut recording = state
        .recording
        .lock()
        .map_err(|_| "Recording lock poisoned")?;
    drop(recording.take());
    Ok(peak(&fs::read(state.audio.home.join("monitor.pcm"))?))
}

fn error_response(error: Box<dyn std::error::Error>) -> Response {
    (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()).into_response()
}

fn router(state: Server) -> Router {
    Router::new()
        .route("/", get(|| async { Html(PAGE) }))
        .route(
            "/probe.js",
            get(|| async { ([(header::CONTENT_TYPE, "text/javascript")], SCRIPT) }),
        )
        .route(
            "/api/environment",
            get(|| async { Json(json!({"id":"appimage-media-fixture"})) }),
        )
        .route(
            "/ready",
            post(|State(state): State<Arc<Server>>| async move {
                let _ = state.events.send(Event::Ready);
                StatusCode::NO_CONTENT
            }),
        )
        .route(
            "/result",
            post(
                |State(state): State<Arc<Server>>, Json(result): Json<Value>| async move {
                    let _ = state.events.send(Event::Result(result));
                    StatusCode::NO_CONTENT
                },
            ),
        )
        .route(
            "/tutorial.mp4",
            get(
                |State(state): State<Arc<Server>>, headers: HeaderMap| async move {
                    media(&headers, "video/mp4", &state.tutorial)
                },
            ),
        )
        .route(
            "/attachment/{name}",
            get(
                |State(state): State<Arc<Server>>,
                 RoutePath(name): RoutePath<String>,
                 headers: HeaderMap| async move {
                    state.fixtures.get(&name).map_or_else(
                        || StatusCode::NOT_FOUND.into_response(),
                        |(kind, data)| media(&headers, kind, data),
                    )
                },
            ),
        )
        .route(
            "/monitor/start",
            post(|State(state): State<Arc<Server>>| async move {
                start_monitor(&state)
                    .map_or_else(error_response, |()| StatusCode::NO_CONTENT.into_response())
            }),
        )
        .route(
            "/monitor/end",
            post(|State(state): State<Arc<Server>>| async move {
                stop_monitor(&state).map_or_else(error_response, |peak| Json(peak).into_response())
            }),
        )
        .route(
            "/api/voice/transcribe",
            post(|headers: HeaderMap, wav: Bytes| async move {
                let valid = headers
                    .get(header::CONTENT_TYPE)
                    .is_some_and(|mime| mime == "audio/wav")
                    && headers.contains_key("x-voice-version")
                    && wav.starts_with(b"RIFF")
                    && wav.get(8..16) == Some(b"WAVEfmt ")
                    && wav.get(20..28) == Some(&[1, 0, 1, 0, 128, 62, 0, 0])
                    && wav.get(34..40) == Some(b"\x10\x00data")
                    && wav
                        .get(44..)
                        .is_some_and(|pcm| pcm.len() >= 16_000 && peak(pcm) >= 128);
                if valid {
                    Json(json!({"text":"fixture microphone", "bytes":wav.len()})).into_response()
                } else {
                    (
                        StatusCode::UNPROCESSABLE_ENTITY,
                        "Expected non-silent 16 kHz mono PCM",
                    )
                        .into_response()
                }
            }),
        )
        .layer(DefaultBodyLimit::max(2 * 1024 * 1024))
        .with_state(Arc::new(state))
}

fn wait_for<T>(timeout: Duration, mut check: impl FnMut() -> Option<T>) -> Option<T> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(result) = check() {
            return Some(result);
        }
        if Instant::now() >= deadline {
            return None;
        }
        thread::sleep(Duration::from_millis(100));
    }
}

fn host_plugin_dirs() -> Result<BTreeSet<PathBuf>> {
    let mut dirs = BTreeSet::new();
    for parent in [
        "/lib",
        "/lib64",
        "/usr/lib",
        "/usr/lib64",
        "/usr/local/lib",
        "/usr/local/lib64",
    ] {
        let Ok(entries) = fs::read_dir(parent) else {
            continue;
        };
        let candidates = entries
            .filter_map(std::result::Result::ok)
            .map(|entry| entry.path());
        for candidate in std::iter::once(PathBuf::from(parent)).chain(candidates) {
            let plugins = candidate.join("gstreamer-1.0");
            if plugins.is_dir() {
                dirs.insert(plugins.canonicalize()?);
            }
        }
    }
    if dirs.is_empty() {
        return Err("Could not identify a host GStreamer directory to mask.".into());
    }
    Ok(dirs)
}

fn webview_maps(appdir: &Path) -> Result<BTreeSet<String>> {
    let mut maps = BTreeSet::new();
    for entry in fs::read_dir("/proc")?.filter_map(std::result::Result::ok) {
        let dir = entry.path();
        let Ok(mappings) = fs::read_to_string(dir.join("maps")) else {
            continue;
        };
        if !mappings
            .lines()
            .any(|line| line.contains("libwebkit2gtk") && line.contains(&*appdir.to_string_lossy()))
        {
            continue;
        }
        let executable = fs::read_link(dir.join("exe"))?;
        if !executable.ends_with("WebKitWebProcess") {
            continue;
        }
        let mut masked_mounts = BTreeSet::new();
        for line in fs::read_to_string(dir.join("mountinfo"))?.lines() {
            if line.contains(" - tmpfs ") {
                if let Some(mount) = line.split_whitespace().nth(4) {
                    masked_mounts.insert(PathBuf::from(mount));
                }
            }
        }
        let mut evidence = format!(
            "PID {} ({})\n",
            entry.file_name().to_string_lossy(),
            executable.display()
        );
        let process_env = fs::read(dir.join("environ"))?;
        for entry in process_env
            .split(|byte| *byte == 0)
            .filter(|entry| entry.starts_with(b"GST_PLUGIN_") || entry.starts_with(b"GST_REGISTRY"))
        {
            evidence.push_str(&String::from_utf8_lossy(entry));
            evidence.push('\n');
        }
        for host in host_plugin_dirs()? {
            if !masked_mounts.contains(&host) {
                return Err(format!("Host plugins visible to webview: {}", host.display()).into());
            }
            evidence.push_str(&format!("Masked {} with tmpfs\n", host.display()));
        }
        for path in mappings
            .lines()
            .filter_map(|line| line.splitn(6, ' ').nth(5))
            .map(str::trim)
        {
            if path.contains("/gstreamer-1.0/")
                || path.contains("libwebkit2gtk")
                || path.contains("libgstreamer-1.0.so")
            {
                if !Path::new(path).starts_with(appdir) {
                    return Err(format!("Webview mapped a host library: {path}").into());
                }
                maps.insert(path.to_owned());
            }
        }
        maps.insert(evidence);
    }
    Ok(maps)
}

fn window(pattern: &str) -> Option<String> {
    output(Command::new("xdotool").args(["search", "--onlyvisible", "--name", pattern]))
        .ok()?
        .lines()
        .next()
        .map(str::to_owned)
}

fn click(window: &str, x: &str, y: &str) -> Result<()> {
    output(Command::new("xdotool").args([
        "windowactivate",
        "--sync",
        window,
        "mousemove",
        "--window",
        window,
        x,
        y,
        "click",
        "1",
    ]))?;
    Ok(())
}

fn allow_microphone(window: &str) -> Result<()> {
    let geometry = output(Command::new("xdotool").args(["getwindowgeometry", "--shell", window]))?;
    let dimension = |name: &str| -> Result<i32> {
        let value = geometry
            .lines()
            .find_map(|line| line.strip_prefix(name))
            .ok_or("Missing dialog dimension")?;
        Ok(value.parse()?)
    };
    // Tauri's GTK dialog places Allow and Deny in equal-width columns.
    click(
        window,
        &(dimension("WIDTH=")? / 4).to_string(),
        &(dimension("HEIGHT=")? - 17).to_string(),
    )
}

fn run_probes(events: mpsc::Receiver<Event>, appdir: &Path, logs: &Path) -> Result<()> {
    if !matches!(events.recv_timeout(Duration::from_secs(30))?, Event::Ready) {
        return Err("Expected the server webview to load the probe page".into());
    }
    let main = wait_for(Duration::from_secs(10), || window("^Minarbot( Nightly)?$"))
        .ok_or("Minarbot window was not visible")?;
    let mut evidence = BTreeSet::new();
    let mut results = Vec::new();
    for _ in 0..5 {
        click(&main, "220", "220")?;
        let mut failure = None;
        let mut dialog_clicked = false;
        let event = wait_for(Duration::from_secs(115), || {
            let check = (|| {
                evidence.extend(webview_maps(appdir)?);
                if let Some(dialog) = window("Minarbot.* microphone$") {
                    if !dialog_clicked {
                        allow_microphone(&dialog)?;
                        println!("Clicked Allow in the native microphone prompt.");
                        dialog_clicked = true;
                    }
                } else {
                    dialog_clicked = false;
                }
                Ok(())
            })();
            if let Err(error) = check {
                failure = Some(error);
                return Some(None);
            }
            events.try_recv().ok().map(Some)
        });
        if let Some(error) = failure {
            return Err(error);
        }
        let Some(Some(Event::Result(result))) = event else {
            return Err("Webview probe did not report a result".into());
        };
        println!("{}", serde_json::to_string(&result)?);
        results.push(result);
    }
    fs::write(
        logs.join("results.json"),
        serde_json::to_vec_pretty(&results)?,
    )?;
    fs::write(
        logs.join("webview-maps.txt"),
        evidence.iter().cloned().collect::<Vec<_>>().join("\n"),
    )?;
    if !evidence
        .iter()
        .any(|line| line.ends_with("/libgstcoreelements.so"))
        || !evidence.iter().any(|line| line.contains("libwebkit2gtk"))
    {
        return Err("Did not see packaged WebKit and GStreamer plugins in /proc maps".into());
    }
    println!("Confirmed packaged WebKit and GStreamer in /proc maps. Host plugins masked.");
    Ok(())
}

pub fn run() -> Result<()> {
    let mut args = env::args_os().skip(1);
    let appimage = fs::canonicalize(
        args.next()
            .ok_or("Pass a fixture AppImage and new log directory.")?,
    )?;
    let logs = PathBuf::from(args.next().ok_or("Pass a new log directory.")?);
    if args.next().is_some() || env::var_os("DISPLAY").is_none() {
        return Err("Run under xvfb-run with a fixture AppImage and a new log directory.".into());
    }
    if window("^Minarbot( Nightly)?( microphone)?$").is_some() {
        return Err("Use a fresh Xvfb display for the probe.".into());
    }
    fs::create_dir(&logs)?;
    let logs = logs.canonicalize()?;
    // Keep everything writable by the AppImage in this disposable directory.
    let temporary = tempfile::Builder::new()
        .prefix("minarbot-media-")
        .tempdir_in("/tmp")?;
    let home = temporary.path().join("home");
    let config = home.join("config");
    let runtime = home.join("run");
    let listener = TcpListener::bind("127.0.0.1:0")?;
    listener.set_nonblocking(true)?;
    let port = listener.local_addr()?.port();
    let origin = format!("http://127.0.0.1:{port}/");
    for identifier in ["com.minarbot.desktop.tauri", "com.minarbot.desktop.nightly"] {
        let profile = config.join(identifier);
        fs::create_dir_all(&profile)?;
        fs::write(
            profile.join("settings.json"),
            serde_json::to_vec(&json!({
                "servers": [origin], "activeServer": origin, "managedLocal": false,
            }))?,
        )?;
    }
    let media_tmp = home.join("media-tmp");
    for dir in [
        &runtime,
        &home.join("data"),
        &home.join("cache"),
        &media_tmp,
    ] {
        fs::create_dir(dir)?;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    let samples = fixtures(&home.join("fixtures"))?;
    let audio = Audio {
        home: home.clone(),
        runtime,
    };
    let _bus = spawn(
        audio
            .command("dbus-daemon")
            .args([
                "--session",
                "--nofork",
                &format!("--address=unix:path={}/bus", audio.runtime.display()),
            ])
            .stdout(Stdio::null())
            .stderr(fs::File::create(logs.join("dbus.log"))?),
    )?;
    wait_for(Duration::from_secs(5), || {
        audio.runtime.join("bus").exists().then_some(())
    })
    .ok_or("Could not start the private D-Bus session")?;
    let _audio = audio.start(&logs)?;
    let _wm = spawn(
        audio
            .command("openbox")
            .stdout(Stdio::null())
            .stderr(fs::File::create(logs.join("window-manager.log"))?),
    )?;
    let extract_log = fs::File::create(logs.join("extract.log"))?;
    let status = audio
        .command(appimage.to_str().ok_or("Invalid AppImage path")?)
        .current_dir(temporary.path())
        .arg("--appimage-extract")
        .stdout(extract_log)
        .status()?;
    if !status.success() {
        return Err(format!("AppImage extraction failed: {status}").into());
    }
    let appdir = temporary.path().join("squashfs-root");
    let tutorial = fs::read("crates/web/public/videos/settings.mp4")?;
    let (send, events) = mpsc::channel();
    let mut command = audio.command("bwrap");
    command
        .args([
            "--die-with-parent",
            "--unshare-pid",
            "--ro-bind",
            "/",
            "/",
            "--dev",
            "/dev",
            "--tmpfs",
            "/dev/shm",
        ])
        .arg("--bind")
        .arg(temporary.path())
        .arg(temporary.path())
        .arg("--bind")
        .arg(media_tmp)
        .arg("/var/tmp");
    for dir in host_plugin_dirs()? {
        command.arg("--tmpfs").arg(dir);
    }
    command
        .env("MINARBOT_DESKTOP_FIXTURE_HOME", &home)
        .env("GST_REGISTRY_1_0", home.join("cache/fixture-registry.bin"))
        .env("GST_REGISTRY", home.join("cache/fixture-registry.bin"))
        .env(
            "GST_DEBUG",
            "2,GST_PLUGIN_LOADING:6,GST_ELEMENT_FACTORY:4,downloadbuffer:5",
        )
        .env("GST_DEBUG_NO_COLOR", "1")
        .arg("--")
        .arg(appdir.join("AppRun"))
        .stdout(fs::File::create(logs.join("desktop.log"))?)
        .stderr(fs::File::create(logs.join("gstreamer.log"))?);
    println!("Fixture launch HOME={} probe port={port}", home.display());
    let _desktop = spawn(&mut command)?;
    thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        runtime.block_on(async move {
            let listener = tokio::net::TcpListener::from_std(listener)?;
            axum::serve(
                listener,
                router(Server {
                    events: send,
                    fixtures: samples,
                    tutorial,
                    audio,
                    recording: Mutex::new(None),
                }),
            )
            .await
        })
    });
    run_probes(events, &appdir, &logs)
}
