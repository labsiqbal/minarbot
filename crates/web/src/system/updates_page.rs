//! The Updates page in Settings. It loads with that page, not with the app,
//! though the update state it shows lives in the workspace.

use super::*;
use crate::lazy_view;

/// The update state the page shows and the actions it offers.
#[derive(Clone, Copy)]
pub(super) struct Page {
    pub run: RwSignal<Option<Run>>,
    pub storage_error: RwSignal<String>,
    pub legacy: RwSignal<Option<Local>>,
    pub going_back: RwSignal<Option<String>>,
    pub command_issue: RwSignal<String>,
    pub selected: RwSignal<Vec<String>>,
    pub state: Query<Status>,
    pub rows: Memo<Vec<Target>>,
    pub chosen: Memo<Vec<String>>,
    pub issue: Signal<String>,
    pub reconnecting: Signal<bool>,
    pub active: Signal<bool>,
    pub show: Callback<Select>,
    pub download: Callback<String, Option<Download>>,
}

pub(super) fn page(page: Page) -> impl IntoView {
    lazy_view::load("updates", move || updates_chunk(page))
}

#[leptos::wasm_split::wasm_split(settings_updates, wasm_split_path = leptos::wasm_split, fallible)]
fn updates_chunk(page: Page) -> lazy_view::ChunkView {
    Ok(view(page).into_any())
}

fn view(page: Page) -> impl IntoView {
    let Page {
        run,
        storage_error,
        legacy,
        going_back,
        command_issue,
        selected,
        state,
        rows,
        chosen,
        issue,
        reconnecting,
        active,
        download,
        ..
    } = page;
    view! { <div class="k-page bs-root updates-page set4-page">
        <Header title="Updates" actions=content(move || view! {
          <Show when=move || run.with(Option::is_some) || !storage_error.with(String::is_empty)>
            <Button label=Signal::derive(move || if storage_error.with(String::is_empty) { "Update progress".to_owned() } else { "Update recovery".into() })
              on_click=move || page.show.run(Select::All) />
          </Show>
        }) />
        <Show when=move || !issue.with(String::is_empty)><Alert tone="error">{issue}</Alert></Show>
        <Show when=move || reconnecting.get()><Alert title=text("Reconnecting") /></Show>
        <Show when=move || state.value.with(Option::is_some) fallback=move || skeleton(3, "Loading updates...")>
          {move || state.value.get().map(|status| {
            let offers = status.offers();
            let multiple = offers.len() > 1;
            let disabled = Signal::derive(move || active.get() || going_back.with(Option::is_some) || run.with(Option::is_some) || state.value.with(|value| value.as_ref().and_then(|value| value.last_attempt.as_ref()).is_some_and(|attempt| !terminal(&attempt.status))));
            let running = status.running_turns;
            let commit = if status.current.id == "development" { "Development".into() } else { status.current.commit.chars().take(8).collect::<String>() };
            let no_offer = offers.is_empty();
            let is_nightly_channel = status.channel == "nightly";
            let channel_label = if is_nightly_channel { "Nightly" } else { "Stable" };
            let channel_tone = if is_nightly_channel { "brand" } else { "neutral" };
            view! {
              {status.github_error.clone().map(|error| view! { <Alert tone="warn">{error}</Alert> })}
              <Section title="This device"><Card>
                <Row leading=icons().monitor title=text("Current version") meta=content(move || commit.into_view())
                  trailing=content(move || view! { {badge(channel_tone, channel_label)} {badge("neutral", status.current.version)} }) />
                {status.previous.filter(|_| status.launcher_available).map(|previous| view! {
                  <Row title=text("Previous version") trailing=content(move || view! { {badge("neutral", previous.version.clone())}
                    {status.can_return.then(|| updates_return::go_back(previous.version, disabled, command_issue, going_back))} }) />
                })}
                {status.launcher_available.then(|| offers.into_iter().map(|release| {
                  let selected_offer = release.clone();
                  let source = release.source.map_or("Local feed", Source::label);
                  let created = String::from(date(release.created).to_locale_date_string("default", &JsValue::UNDEFINED));
                  view! {
                    <Row leading=icons().download title=text(format!("Minarbot {}", release.version))
                      meta=content(move || format!("{source} · Published {created}").into_view())
                      trailing=content(|| view! { {badge("brand", "Update available")} }) />
                    <div class="updates-release"><p class="updates-notes">{release.notes}</p><div class="updates-actions">
                      <span class="k-field__hint">{format!("{running} running {}", if running == 1 { "turn" } else { "turns" })}</span>
                      <button type="button" class="k-btn k-btn--primary k-btn--md" disabled=disabled
                        aria-label=move || (multiple && legacy.with(Option::is_none)).then(|| format!("Update from {source}"))
                        on:click=move |_| page.show.run(Select::Local(selected_offer.clone()))>
                        {move || if legacy.with(Option::is_some) { "Retry update" } else { "Update now" }}
                      </button>
                    </div></div>
                  }
                }).collect_view())}
                {(status.launcher_available && no_offer).then(|| view! {
                  <Row title=text(if status.github_error.is_some() { "No updates available" } else { "Up to date" }) />
                })}
                {(!status.launcher_available).then(|| view! {
                  <Row title=text("In-app updates unavailable")
                    meta=content(|| "Managed outside minarbot-launcher (preview or source build).".into_view()) />
                })}
              </Card></Section>
              {status.last_return.filter(|last| last.after(status.last_attempt.as_ref().map(|a| a.started.as_str()))).map(|last| {
                let (tone, title, lines) = last.summary();
                view! { <Section title="Last update"><Alert tone=tone title=text(title)><span>{lines.join(" ")}</span></Alert></Section> }.into_any()
              }).or_else(|| status.last_attempt.map(|attempt| {
                let status = attempt.status.clone();
                let is_downloading = status == "downloading";
                let title = if is_downloading { attempt.download.label() } else { label(&status).to_owned() };
                let source = attempt.download.source.map_or_else(String::new, |source| format!(" · {}", source.label()));
                let reason = attempt.reason.map_or_else(String::new, |reason| format!(" - {reason}"));
                view! { <Section title="Last update"><Alert tone=if matches!(status.as_str(), "failed" | "rolled-back") { "warn" } else { "info" } title=text(title)>
                  <span>{format!("Version {}{source}{reason}", attempt.version)}</span>
                  {attempt.download.total_bytes.filter(|total| is_downloading && *total > 0).map(|total| view! {
                    <progress class="updates-download" aria-label="Download progress" max=total value=attempt.download.bytes_transferred.unwrap_or_default()></progress>
                  })}
                </Alert></Section> }.into_any()
              }))}
            }
          })}
          <Section title="Paired machines" actions=content(move || view! {
            <Show when=move || !chosen.with(Vec::is_empty)>
              <Button label=Signal::derive(move || format!("Update selected ({})", chosen.with(Vec::len)))
                disabled=Signal::derive(move || run.with(Option::is_some)) on_click=move || page.show.run(Select::Peers(chosen.get_untracked())) />
            </Show>
          })>
            {move || {
              let rows = rows.get().into_iter().filter(|row| !row.local).collect::<Vec<_>>();
              if rows.is_empty() { return empty("No paired machines", String::new()).into_any(); }
              view! { <Card>{rows.into_iter().map(|row| {
                let id = StoredValue::new(row.id);
                let name = row.name.clone();
                let can_update = row.skipped.is_none();
                let meta = row.skipped.unwrap_or_else(|| row.source.map_or_else(|| "Ready to update".into(), |source| format!("Ready to update · {}", source.label())));
                view! { <Row title=text(row.name)
                  meta=content(move || view! {
                    {move || id.with_value(|id| download.run(id.clone())).map_or_else(|| meta.clone(), |download|
                      download.source.map_or_else(|| download.label(), |source| format!("{} · {}", source.label(), download.label())))}
                    <span>{format!("{} running turns", row.running)}</span>
                  })
                  trailing=content(move || view! {
                    {badge("neutral", row.current)}
                    {can_update.then(|| view! { <label class="k-inline"><span>{format!("Also update {name}")}</span>
                      <button class="k-switch" type="button" role="switch" aria-label=format!("Also update {name}")
                        aria-checked=move || selected.with(|ids| id.with_value(|id| ids.contains(id))).to_string()
                        data-state=move || if selected.with(|ids| id.with_value(|id| ids.contains(id))) { "checked" } else { "unchecked" }
                        on:click=move |_| selected.update(|items| id.with_value(|id| {
                          if let Some(index) = items.iter().position(|item| item == id) { items.remove(index); } else { items.push(id.clone()); }
                        }))><span class="k-switch__thumb" data-state=move || if selected.with(|ids| id.with_value(|id| ids.contains(id))) { "checked" } else { "unchecked" }></span></button>
                    </label> })}
                  }) /> }
              }).collect_view()}</Card> }.into_any()
            }}
          </Section>
        </Show>
      </div>
    }
}
