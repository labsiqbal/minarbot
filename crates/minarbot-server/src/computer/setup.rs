use super::{
    error,
    runtime::{program, Runtime, REPOSITORY},
    Result,
};
use crate::sync::Mutex;
use crate::{web::Failure, AppState};
use serde_json::{json, Value};
use std::process::Stdio;
use tokio::process::Command;

#[derive(Clone)]
pub(super) enum Backend {
    Host,
    Container { runtime: Runtime, image: String },
}

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    Unavailable,
    NoRuntime,
    ImageMissing,
    Downloading,
    Ready,
    Failed,
}

const CRAFT_SUITE_APPS: &[(&str, &str)] = &[
    ("photocraft", "PhotoCraft"),
    ("vectorcraft", "VectorCraft"),
    ("filmcraft", "FilmCraft"),
    ("figcraft", "FigCraft"),
    ("designcraft", "DesignCraft"),
    ("deckcraft", "DeckCraft"),
    ("wordcraft", "WordCraft"),
    ("gridcraft", "GridCraft"),
    ("pdfcraft", "PdfCraft"),
    ("lightcraft", "LightCraft"),
    ("effectcraft", "EffectCraft"),
    ("cadcraft", "CADCraft"),
    ("soundcraft", "SoundCraft"),
    ("anicraft", "AniCraft"),
    ("texturecraft", "TextureCraft"),
    ("materialcraft", "MaterialCraft"),
];

fn craft_suite_detail(found: &[&str]) -> Option<String> {
    if found.is_empty() {
        return None;
    }
    let noun = if found.len() == 1 { "app" } else { "apps" };
    if found.len() <= 4 {
        Some(format!(
            "{} Craft suite {noun} installed ({})",
            found.len(),
            found.join(", ")
        ))
    } else {
        Some(format!(
            "{} Craft suite apps installed ({}, +{} more)",
            found.len(),
            found[..4].join(", "),
            found.len() - 4
        ))
    }
}

fn applications_value(fixture_ready: bool) -> Value {
    let browser_installed = fixture_ready || crate::host_prerequisites::find_browser().is_some();
    let terminal_installed = fixture_ready || program(&["xfce4-terminal"]).is_some();
    let artcraft_installed = fixture_ready || program(&["artcraft", "artcraft-launcher"]).is_some();
    let artcraft_detail = if artcraft_installed {
        let found = CRAFT_SUITE_APPS
            .iter()
            .filter(|(bin, _)| program(&[bin]).is_some())
            .map(|(_, label)| *label)
            .collect::<Vec<_>>();
        craft_suite_detail(&found)
    } else {
        None
    };
    let files_installed = program(&["thunar"]).is_some();
    json!([
        {
            "id": "browser",
            "name": "Google Chrome",
            "description": "Web browser with live DevTools inspection",
            "installed": browser_installed,
            "detail": Value::Null,
        },
        {
            "id": "terminal",
            "name": "Terminal",
            "description": "XFCE desktop terminal inside the Computer sandbox",
            "installed": terminal_installed,
            "detail": Value::Null,
        },
        {
            "id": "artcraft",
            "name": "ArtCraft",
            "description": "AI image and video studio and Craft App Suite",
            "installed": artcraft_installed,
            "detail": artcraft_detail,
        },
        {
            "id": "files",
            "name": "File Manager",
            "description": "Browse files inside the agent desktop",
            "installed": files_installed,
            "detail": Value::Null,
        },
    ])
}

struct Status {
    phase: Phase,
    runtime: Option<&'static str>,
    missing: Vec<&'static str>,
    can_setup: bool,
    message: Option<String>,
    backend: Option<Backend>,
}
impl Status {
    fn value(&self, fixture_ready: bool) -> Value {
        let phase = match self.phase {
            Phase::Unavailable => "unavailable",
            Phase::NoRuntime => "no_runtime",
            Phase::ImageMissing => "image_missing",
            Phase::Downloading => "downloading",
            Phase::Ready => "ready",
            Phase::Failed => "failed",
        };
        json!({
            "state": phase,
            "runtime": self.runtime,
            "missingPrograms": self.missing,
            "canSetup": self.can_setup,
            "message": self.message,
            "applications": applications_value(fixture_ready),
        })
    }
}

pub(super) struct Setup {
    status: Mutex<Status>,
    override_enabled: Option<bool>,
    fixture: bool,
}
impl Setup {
    pub fn new(override_enabled: Option<bool>, fixture: bool) -> Self {
        Self::for_platform(crate::platform::LINUX_SANDBOX, override_enabled, fixture)
    }

    pub(crate) fn for_platform(
        supported: bool,
        override_enabled: Option<bool>,
        fixture: bool,
    ) -> Self {
        let disabled = !supported || override_enabled == Some(false);
        let ready = supported && fixture && override_enabled == Some(true);
        let status = Status {
            phase: if !supported {
                Phase::Unavailable
            } else if disabled {
                Phase::Failed
            } else if ready {
                Phase::Ready
            } else {
                Phase::NoRuntime
            },
            runtime: None,
            missing: Vec::new(),
            can_setup: !disabled && !ready,
            message: if !supported {
                Some(crate::platform::COMPUTER_UNAVAILABLE.into())
            } else {
                disabled.then(|| "Computer is disabled by MINARBOT_AGENT_DESKTOP.".into())
            },
            backend: ready.then_some(Backend::Host),
        };
        Self {
            status: Mutex::new(status),
            override_enabled,
            fixture,
        }
    }
    pub fn backend(&self) -> Option<Backend> {
        self.status.lock().backend.clone()
    }
    pub fn status(&self) -> Result<Value> {
        let fixture_ready = self.fixture && self.override_enabled == Some(true);
        Ok(self.status.lock().value(fixture_ready))
    }
    #[cfg(test)]
    pub fn set_backend(&self, backend: Backend) {
        {
            let mut status = self.status.lock();
            status.backend = Some(backend);
            status.phase = Phase::Ready;
        }
    }
}

struct Requirement {
    programs: &'static [&'static str],
    packages: [&'static str; 3],
}

const REQUIREMENTS: &[Requirement] = &[
    Requirement {
        programs: &["bwrap"],
        packages: ["bubblewrap"; 3],
    },
    Requirement {
        programs: &["Xvnc", "Xtigervnc"],
        packages: ["tigervnc-standalone-server", "tigervnc", "tigervnc-server"],
    },
    Requirement {
        programs: &["dbus-daemon"],
        packages: ["dbus-daemon", "dbus", "dbus-daemon"],
    },
    Requirement {
        programs: &["xfwm4"],
        packages: ["xfwm4"; 3],
    },
    Requirement {
        programs: &["xfdesktop"],
        packages: ["xfdesktop4", "xfdesktop", "xfdesktop"],
    },
    Requirement {
        programs: &["xfce4-panel"],
        packages: ["xfce4-panel"; 3],
    },
    Requirement {
        programs: &["xfce4-terminal"],
        packages: ["xfce4-terminal"; 3],
    },
    Requirement {
        programs: &["xdotool"],
        packages: ["xdotool"; 3],
    },
    Requirement {
        programs: &["scrot"],
        packages: ["scrot"; 3],
    },
    Requirement {
        programs: &["google-chrome", "google-chrome-stable", "chromium"],
        packages: ["chromium"; 3],
    },
];

fn missing() -> Vec<&'static Requirement> {
    REQUIREMENTS
        .iter()
        .filter(|item| {
            if item.programs.first() == Some(&"google-chrome") {
                crate::host_prerequisites::html_preview_browser().is_none()
            } else {
                program(item.programs).is_none()
            }
        })
        .collect()
}

fn installer(missing: &[&Requirement]) -> Option<Command> {
    let pkexec = program(&["pkexec"])?;
    let (index, executable, arguments) = [
        ("apt-get", &["install", "-y"][..]),
        ("pacman", &["-S", "--needed", "--noconfirm"][..]),
        ("dnf", &["install", "-y"][..]),
    ]
    .into_iter()
    .enumerate()
    .find_map(|(index, (name, args))| Some((index, program(&[name])?, args)))?;
    let mut command = Command::new(pkexec);
    command
        .arg("--disable-internal-agent")
        .arg(executable)
        .args(arguments);
    command
        .arg("--")
        .args(missing.iter().map(|item| item.packages[index]));
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    Some(command)
}

pub(super) fn begin(
    state: &AppState,
    explicit: bool,
) -> Result<Option<tokio::task::JoinHandle<()>>> {
    if !crate::platform::LINUX_SANDBOX {
        return if explicit {
            Err(error(503, crate::platform::COMPUTER_UNAVAILABLE))
        } else {
            Ok(None)
        };
    }
    let setup = &state.computer.setup;
    let mut status = setup.status.lock();
    if setup.override_enabled == Some(false)
        || status.phase == Phase::Downloading
        || status.backend.is_some()
        || setup.fixture
    {
        return Ok(None);
    }
    status.phase = Phase::Downloading;
    status.message = None;
    drop(status);
    let state = state.clone();
    Ok(Some(crate::supervisor::spawn(
        "Computer setup",
        async move {
            let result = crate::supervisor::caught(prepare(&state, explicit))
                .await
                .unwrap_or_else(|| Err(error(500, crate::supervisor::INTERNAL_ERROR)));
            {
                let mut status = state.computer.setup.status.lock();
                match result {
                    Ok(phase) => status.phase = phase,
                    Err(failure) => {
                        status.phase = Phase::Failed;
                        status.message = Some(failure.message);
                    }
                }
            }
        },
    )))
}

async fn prepare(state: &AppState, explicit: bool) -> Result<Phase> {
    let setup = &state.computer.setup;
    let enabled = setup.override_enabled.unwrap_or({
        let db = state.database.lock().map_err(|_| Failure::storage())?;
        db.connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM computer_settings WHERE id=1 AND enabled=1)",
            [],
            |row| row.get(0),
        )?
    });
    let runtime = Runtime::detect().await;
    let mut requirements = if runtime.is_none() {
        missing()
    } else {
        Vec::new()
    };
    let install = installer(&requirements);
    {
        let mut status = setup.status.lock();
        status.runtime = runtime.as_ref().map(Runtime::label);
        status.missing = requirements.iter().map(|item| item.programs[0]).collect();
    }
    let container = match runtime {
        Some(runtime) if explicit || enabled => {
            let chosen = or_host(
                container_backend(state, runtime).await,
                missing().is_empty(),
            )?;
            if chosen.is_none() {
                setup.status.lock().runtime = None;
            }
            chosen
        }
        Some(_) => return Ok(Phase::ImageMissing),
        None => None,
    };
    let backend = if let Some(backend) = container {
        backend
    } else {
        if explicit && !requirements.is_empty() {
            let mut install = install.ok_or_else(|| {
                error(
                    503,
                    "Install the missing desktop programs or Podman, then try again.",
                )
            })?;
            let result = install.status().await;
            requirements = missing();
            let mut status = setup.status.lock();
            status.missing = requirements.iter().map(|item| item.programs[0]).collect();
            if !result.is_ok_and(|result| result.success()) || !requirements.is_empty() {
                return Err(error(503, "Desktop programs could not be installed. Check the system password prompt and try again."));
            }
        }
        if !requirements.is_empty() || !explicit && !enabled {
            return Ok(Phase::NoRuntime);
        }
        Backend::Host
    };
    if explicit {
        let db = state.database.lock().map_err(|_| Failure::storage())?;
        db.connection
            .execute("INSERT OR REPLACE INTO computer_settings VALUES(1,1)", [])?;
    }
    let mut status = setup.status.lock();
    status.backend = Some(backend);
    status.phase = Phase::Ready;
    status.can_setup = false;
    Ok(Phase::Ready)
}

/// A release without a published image, or a failed pull, must not take Computer
/// away from a host that already has every desktop program: fall back to the host.
fn or_host(container: Result<Backend>, host_ready: bool) -> Result<Option<Backend>> {
    match container {
        Ok(backend) => Ok(Some(backend)),
        Err(_) if host_ready => Ok(None),
        Err(failure) => Err(failure),
    }
}

async fn container_backend(state: &AppState, runtime: Runtime) -> Result<Backend> {
    let cache = minarbot_launcher::files::sidecar(&state.config.database, ".computer-image.json");
    let digest = crate::updates::computer_image(state, &cache).await?;
    let image = format!("{REPOSITORY}@{digest}");
    if !runtime.has_image(&image).await {
        runtime.pull(&image).await?;
    }
    Ok(Backend::Container { runtime, image })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_image_falls_back_to_a_ready_host() -> Result<()> {
        let unavailable = || Err(error(503, "GitHub release manifest is unavailable."));
        assert!(or_host(unavailable(), true)?.is_none());
        assert!(or_host(unavailable(), false).is_err());
        assert!(matches!(
            or_host(Ok(Backend::Host), false)?,
            Some(Backend::Host)
        ));
        Ok(())
    }
    use crate::computer::desktop;
    use axum::{body::Body, http::Request};

    #[tokio::test]
    async fn readiness_endpoint_and_owner_origin() -> crate::db::Result<()> {
        let scratch = desktop::tests::Scratch::new()?;
        let config = serde_json::from_value::<crate::config::Config>(
            json!({"database":scratch.0.join("readiness.sqlite")}),
        )?;
        let setup = desktop::Manager::new(&config)?;
        let state = AppState {
            computer: std::sync::Arc::new(setup),
            database: std::sync::Arc::new(crate::db::Shared::new(crate::db::open(
                &config.database,
                false,
                0,
            )?)),
            config: std::sync::Arc::new(config),
            origin: "http://127.0.0.1:43177".into(),
            auth: None,
            events: crate::events::Hub::new(),
            turns: crate::turns::Runtime::default(),
            trial_pending: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        };
        for (phase, name) in [
            (Phase::Unavailable, "unavailable"),
            (Phase::NoRuntime, "no_runtime"),
            (Phase::ImageMissing, "image_missing"),
            (Phase::Downloading, "downloading"),
            (Phase::Ready, "ready"),
            (Phase::Failed, "failed"),
        ] {
            state.computer.setup.status.lock().phase = phase;
            let request = Request::builder()
                .uri("/api/settings/computer")
                .header("Host", "127.0.0.1:43177")
                .body(Body::empty())?;
            let response = super::super::entry(axum::extract::State(state.clone()), request).await;
            assert_eq!(response.status(), 200);
            let bytes = axum::body::to_bytes(response.into_body(), 2048).await?;
            assert_eq!(serde_json::from_slice::<Value>(&bytes)?["state"], name);
        }
        for (origin, body, status) in [
            ("https://foreign.invalid", "{}", 403),
            (state.origin.as_str(), r#"{"image":"untrusted"}"#, 400),
            (state.origin.as_str(), "{}", 202),
        ] {
            let request = Request::builder()
                .method("POST")
                .uri("/api/settings/computer")
                .header("Host", "127.0.0.1:43177")
                .header("Origin", origin)
                .header("Content-Type", "application/json")
                .body(Body::from(body))?;
            assert_eq!(
                super::super::entry(axum::extract::State(state.clone()), request)
                    .await
                    .status(),
                status
            );
        }
        Ok(())
    }

    #[test]
    fn applications_include_artcraft_and_preserve_status_fields() -> Result<()> {
        let setup = Setup::new(Some(true), true);
        let value = setup.status()?;
        assert!(value.get("state").is_some());
        assert!(value.get("runtime").is_some());
        assert!(value.get("missingPrograms").is_some());
        assert!(value.get("canSetup").is_some());
        assert!(value.get("message").is_some());
        let apps = value["applications"]
            .as_array()
            .ok_or_else(|| error(500, "applications array"))?;
        assert_eq!(apps.len(), 4);
        assert_eq!(apps[0]["id"], "browser");
        assert_eq!(apps[0]["name"], "Google Chrome");
        assert_eq!(apps[0]["installed"], true);
        assert_eq!(apps[1]["id"], "terminal");
        assert_eq!(apps[1]["name"], "Terminal");
        assert_eq!(apps[1]["installed"], true);
        assert_eq!(apps[2]["id"], "artcraft");
        assert_eq!(apps[2]["name"], "ArtCraft");
        assert_eq!(
            apps[2]["description"],
            "AI image and video studio and Craft App Suite"
        );
        assert_eq!(apps[2]["installed"], true);
        assert!(apps[2].get("detail").is_some());
        assert_eq!(apps[3]["id"], "files");
        assert_eq!(apps[3]["name"], "File Manager");

        assert_eq!(craft_suite_detail(&[]), None);
        assert_eq!(
            craft_suite_detail(&["PhotoCraft"]),
            Some("1 Craft suite app installed (PhotoCraft)".into())
        );
        assert_eq!(
            craft_suite_detail(&["PhotoCraft", "VectorCraft", "FilmCraft", "FigCraft"]),
            Some(
                "4 Craft suite apps installed (PhotoCraft, VectorCraft, FilmCraft, FigCraft)"
                    .into()
            )
        );
        assert_eq!(
            craft_suite_detail(&[
                "PhotoCraft",
                "VectorCraft",
                "FilmCraft",
                "FigCraft",
                "DesignCraft",
                "DeckCraft",
            ]),
            Some(
                "6 Craft suite apps installed (PhotoCraft, VectorCraft, FilmCraft, FigCraft, +2 more)"
                    .into()
            )
        );
        Ok(())
    }

    #[test]
    fn unsupported_platform_reports_unavailable_instead_of_failed() -> Result<()> {
        let setup = Setup::for_platform(false, None, false);
        let value = setup.status()?;
        assert_eq!(value["state"], "unavailable");
        assert_eq!(value["canSetup"], false);
        assert_eq!(value["message"], crate::platform::COMPUTER_UNAVAILABLE);
        Ok(())
    }
}
