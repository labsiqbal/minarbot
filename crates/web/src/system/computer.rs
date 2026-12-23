use super::{api, kit::*, poll, Query};
use leptos::prelude::*;
use serde::Deserialize;
use serde_json::json;

const PATH: &str = "/api/settings/computer";

#[derive(Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ComputerApp {
    id: String,
    name: String,
    description: String,
    installed: bool,
    #[serde(default)]
    detail: Option<String>,
}

#[derive(Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Status {
    state: State,
    runtime: Option<String>,
    missing_programs: Vec<String>,
    can_setup: bool,
    message: Option<String>,
    #[serde(default)]
    applications: Vec<ComputerApp>,
    #[serde(default)]
    active_desktops: usize,
    #[serde(default = "default_max_desktops")]
    max_desktops: usize,
}

fn default_max_desktops() -> usize {
    2
}

fn app_icon(id: &str) -> &'static str {
    match id {
        "browser" => {
            r#"<svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="9"/><path d="M3 12h18"/><path d="M12 3a14.5 14.5 0 0 0 0 18 14.5 14.5 0 0 0 0-18Z"/></svg>"#
        }
        "terminal" => {
            r#"<svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="4" width="18" height="16" rx="2.5"/><path d="m7.5 9.5 3 2.5-3 2.5"/><path d="M12.5 14.5h4"/></svg>"#
        }
        "artcraft" => {
            r#"<svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"><path d="M12 3a9 9 0 0 0-9 9c0 4.97 4.03 9 9 9h1.5a2.5 2.5 0 0 0 0-5H12a2 2 0 0 1-2-2 2 2 0 0 1 2-2h3a6 6 0 0 0 6-6c0-1.66-4.03-3-9-3Z"/><circle cx="7.5" cy="10.5" r="1" fill="currentColor"/><circle cx="10.5" cy="7.5" r="1" fill="currentColor"/><circle cx="15" cy="7.5" r="1" fill="currentColor"/></svg>"#
        }
        _ => {
            r#"<svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"><path d="M3 7.5A2.5 2.5 0 0 1 5.5 5H9l2 2.5h7.5A2.5 2.5 0 0 1 21 10v7.5a2.5 2.5 0 0 1-2.5 2.5h-13A2.5 2.5 0 0 1 3 17.5v-10Z"/></svg>"#
        }
    }
}

fn app_row(app: ComputerApp) -> impl IntoView {
    let leading = app_icon(&app.id).to_owned();
    let title = app.name;
    let description = app.description;
    let detail = app.detail.filter(|line| !line.trim().is_empty());
    let installed = app.installed;
    view! {
      <Row
        title=text(title)
        leading=leading
        meta=content(move || view! {
          <span>{description}</span>
          {detail.map(|line| view! {
            <span aria-hidden="true">"·"</span>
            <span>{line}</span>
          })}
        })
        trailing=content(move || view! {
          <span class="k-field__hint">{if installed { "Installed" } else { "Not installed" }}</span>
        })
      />
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum State {
    Unavailable,
    NoRuntime,
    ImageMissing,
    Downloading,
    Ready,
    Failed,
}

impl Status {
    fn label(&self) -> String {
        match self.state {
            State::Unavailable => "Not available on this platform".into(),
            State::NoRuntime => "No container runtime".into(),
            State::ImageMissing => self
                .runtime
                .as_deref()
                .filter(|name| !name.is_empty())
                .map_or_else(
                    || "Image missing".into(),
                    |name| format!("{name} image missing"),
                ),
            State::Downloading if self.runtime.is_none() => "Setting up Computer".into(),
            State::Downloading => "Downloading image".into(),
            State::Ready => self
                .runtime
                .as_ref()
                .map_or_else(|| "Ready".into(), |name| format!("Ready · {name}")),
            State::Failed => "Setup failed".into(),
        }
    }
}

pub fn panel() -> impl IntoView {
    let ep = crate::settings::endpoint(PATH);
    let remote = crate::settings::remote_id();
    let agents_href = StoredValue::new(crate::machine_scope::page_on(remote.as_deref(), "/agents"));
    let busy = RwSignal::new(false);
    let status = Query::<Status>::new(move || ep.get_value(), 5000, busy);
    let command_error = RwSignal::new(String::new());
    let downloading = move || {
        status.value.with(|status| {
            status
                .as_ref()
                .is_some_and(|status| status.state == State::Downloading)
        })
    };
    poll(1000, move || {
        if untrack(downloading) {
            status.retry();
        }
    });
    let setup = move || {
        if busy.get_untracked() {
            return;
        }
        busy.set(true);
        command_error.set(String::new());
        leptos::task::spawn_local(async move {
            match api::post::<Status>(&ep.get_value(), &json!({})).await {
                Ok(next) => {
                    status.value.try_set(Some(next));
                }
                Err(message) => {
                    command_error.try_set(message);
                }
            }
            busy.try_set(false);
        });
    };
    let is_unavailable = move || {
        status.value.with(|status| {
            status
                .as_ref()
                .is_some_and(|s| s.state == State::Unavailable)
        })
    };
    let status_info = move || {
        if !is_unavailable() {
            return String::new();
        }
        status.value.with(|status| {
            status
                .as_ref()
                .and_then(|status| status.message.clone())
                .unwrap_or_else(|| "Computer is unavailable on this platform.".into())
        })
    };
    let status_error = move || {
        let error = command_error.get();
        if !error.is_empty() {
            return error;
        }
        if !status.error.with(String::is_empty) {
            return "Computer status could not load.".into();
        }
        if is_unavailable() {
            return String::new();
        }
        status.value.with(|status| {
            status
                .as_ref()
                .and_then(|status| status.message.clone())
                .unwrap_or_default()
        })
    };
    view! {
      <div class="k-page bs-root">
        <Header title="Computer" />
        <div class="k-stack">
          <Show when=move || status.value.with(Option::is_some) fallback=move || view! {
            <Show when=move || status.error.with(String::is_empty)>{skeleton(1, "Loading Computer...")}</Show>
          }>
            <Card>
              <Row title=text("This device") leading=icons().monitor
                meta=content(move || view! {
                  <span role="status">{move || status.value.with(|value| value.as_ref().map(Status::label))}</span>
                  <span class="k-row__meta" hidden=move || status.value.with(|value| value.as_ref().is_none_or(|status| status.state != State::Ready))>
                    {move || status.value.with(|value| value.as_ref().map(|status| format!("{} / {} active desktops · auto-stops after 15m idle", status.active_desktops, status.max_desktops)))}
                  </span>
                  <span class="k-row__meta" hidden=move || status.value.with(|value| value.as_ref().is_none_or(|status| status.missing_programs.is_empty()))>
                    {move || status.value.with(|value| value.as_ref().map(|status| format!("Missing programs - {}", status.missing_programs.join(", "))))}
                  </span>
                })
                trailing=content(move || view! {
                  <Show when=move || status.value.with(|value| value.as_ref().is_some_and(|status| status.can_setup))>
                    <Button label=text("Set up Computer") variant="primary" on_click=setup busy=Signal::derive(move || busy.get() || downloading()) />
                  </Show>
                }) />
              <Show when=move || !is_unavailable()>
                <Row title=text("Per-agent Computer access")
                  meta=content(|| view! {
                    <span>"Turn Computer on or pin always-on per agent in Edit profile, or open the Computer tab in any agent DM or Project Section. Bound project folders mount automatically under ~/Project."</span>
                  })
                  trailing=content(move || view! {
                    <a class="k-btn k-btn--sm k-btn--secondary" href=agents_href.get_value()>"Manage agents"</a>
                  }) />
              </Show>
            </Card>
            <Show when=move || !is_unavailable() && status.value.with(|value| value.as_ref().is_some_and(|status| !status.applications.is_empty()))>
              <Section title="Applications">
                <Card>
                  <For
                    each=move || status.value.with(|value| value.as_ref().map(|status| status.applications.clone()).unwrap_or_default())
                    key=|app| (app.id.clone(), app.installed, app.detail.clone())
                    children=app_row
                  />
                </Card>
              </Section>
            </Show>
          </Show>
          <Show when=move || !status_info().is_empty()>
            <Alert tone="info">{status_info}</Alert>
          </Show>
          <Show when=move || !status_error().is_empty()>
            <Alert tone="error">{status_error}</Alert>
          </Show>
        </div>
      </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_deserializes_with_and_without_applications() -> Result<(), serde_json::Error> {
        let legacy: Status = serde_json::from_value(json!({
            "state": "ready",
            "runtime": null,
            "missingPrograms": [],
            "canSetup": false,
            "message": null,
        }))?;
        assert!(legacy.applications.is_empty());

        let full: Status = serde_json::from_value(json!({
            "state": "ready",
            "runtime": "Podman",
            "missingPrograms": [],
            "canSetup": false,
            "message": null,
            "applications": [
                {
                    "id": "artcraft",
                    "name": "ArtCraft",
                    "description": "AI image and video studio and Craft App Suite",
                    "installed": true,
                    "detail": "16 Craft suite apps installed (PhotoCraft, VectorCraft, FilmCraft, FigCraft, +12 more)"
                }
            ]
        }))?;
        assert_eq!(full.applications.len(), 1);
        assert_eq!(full.applications[0].id, "artcraft");
        assert_eq!(full.applications[0].name, "ArtCraft");
        assert!(full.applications[0].installed);
        assert!(app_icon("artcraft").contains("<svg"));
        assert!(app_icon("browser").contains("<svg"));
        assert!(app_icon("terminal").contains("<svg"));
        assert!(app_icon("files").contains("<svg"));

        let unavailable: Status = serde_json::from_value(json!({
            "state": "unavailable",
            "runtime": null,
            "missingPrograms": [],
            "canSetup": false,
            "message": "Computer is unavailable on this platform.",
        }))?;
        assert_eq!(unavailable.state, State::Unavailable);
        assert_eq!(unavailable.label(), "Not available on this platform");
        assert!(!unavailable.label().contains("failed"));
        Ok(())
    }
}
