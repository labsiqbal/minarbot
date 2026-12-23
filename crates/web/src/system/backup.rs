use super::{api, kit::*, uuid, Query};
use leptos::prelude::*;
use serde::Deserialize;
use serde_json::{json, Value};
use wasm_bindgen::JsCast;

const PATH: &str = "/api/backup";
const MIN_PASSPHRASE: usize = 8;

#[derive(Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Summary {
    database_bytes: u64,
    agent_files: AgentFiles,
    leaves_out: Vec<String>,
    unreadable: Vec<Unreadable>,
    reenter: Vec<String>,
}

#[derive(Clone, PartialEq, Deserialize)]
struct AgentFiles {
    files: u64,
    bytes: u64,
    skipped: u64,
}

#[derive(Clone, PartialEq, Deserialize)]
struct Unreadable {
    #[serde(default)]
    file: Option<String>,
    protects: String,
}

#[derive(Deserialize)]
struct Prepared {
    download: String,
    name: String,
}

fn size(summary: &Summary) -> String {
    let files = &summary.agent_files;
    let mut text = format!(
        "{} in all: database {}, agent folders {} in {} files",
        super::machines::bytes(json!(summary.database_bytes + files.bytes)),
        super::machines::bytes(json!(summary.database_bytes)),
        super::machines::bytes(json!(files.bytes)),
        super::number(json!(files.files)),
    );
    if files.skipped > 0 {
        text.push_str(&format!(
            ", {} items that are not files skipped",
            super::number(json!(files.skipped))
        ));
    }
    text
}

/// Asks the server to prepare the backup, then lets the browser save it
/// straight to disk from the single-use link it answers with.
async fn download(ep: String, remote: Option<String>, passphrase: String) -> Result<(), String> {
    let prepared: Prepared = api::post(
        &ep,
        &json!({"id": uuid()?, "confirmed": true, "passphrase": passphrase}),
    )
    .await?;
    let anchor = document()
        .create_element("a")
        .map_err(|_| "Backup download failed.")?
        .dyn_into::<web_sys::HtmlAnchorElement>()
        .map_err(|_| "Backup download failed.")?;
    let href = crate::machine_scope::api_on(remote.as_deref(), &prepared.download);
    anchor.set_href(&href);
    anchor.set_download(&prepared.name);
    anchor.click();
    Ok(())
}

fn passphrase_input(
    id: &'static str,
    value: RwSignal<String>,
    shown: RwSignal<bool>,
    busy: RwSignal<bool>,
    submit: Callback<()>,
) -> impl IntoView {
    view! {
        <input class="k-input" id=id required minlength="8" maxlength="1024"
            type=move || if shown.get() { "text" } else { "password" }
            autocomplete="new-password" spellcheck="false" readonly=busy
            prop:value=value on:input=move |event| value.set(event_target_value(&event))
            on:keydown=move |event| if event.key() == "Enter" { submit.run(()) } />
    }
}

fn backup_dialog(
    open: RwSignal<bool>,
    notice: RwSignal<String>,
    ep: StoredValue<String>,
    remote: StoredValue<Option<String>>,
) -> impl IntoView {
    let passphrase = RwSignal::new(String::new());
    let again = RwSignal::new(String::new());
    let shown = RwSignal::new(false);
    let busy = RwSignal::new(false);
    let problem = RwSignal::new(String::new());
    // Also runs after the download request returns, so it only uses `try_`.
    let reset = move || {
        open.try_set(false);
        passphrase.try_set(String::new());
        again.try_set(String::new());
        shown.try_set(false);
        problem.try_set(String::new());
    };
    let close = move || {
        if !busy.get_untracked() {
            reset();
        }
    };
    let submit = Callback::new(move |()| {
        if busy.get_untracked() {
            return;
        }
        let chosen = passphrase.get_untracked();
        let error = if chosen.chars().count() < MIN_PASSPHRASE {
            format!("Use at least {MIN_PASSPHRASE} characters.")
        } else if again.with_untracked(|again| again != &chosen) {
            "The passphrases do not match.".into()
        } else {
            String::new()
        };
        problem.set(error);
        if !problem.with_untracked(String::is_empty) {
            return;
        }
        busy.set(true);
        leptos::task::spawn_local(async move {
            let result = download(ep.get_value(), remote.get_value(), chosen).await;
            busy.try_set(false);
            match result {
                Ok(()) => {
                    notice.try_set(
                        "Download started. Keep the file and its passphrase apart.".into(),
                    );
                    reset();
                }
                Err(message) => {
                    problem.try_set(message);
                }
            }
        });
    });
    view! {
        <Dialog id="backup-create" title=text("Create backup") open=open locked=busy on_close=close
          footer=content(move || view! {
            <Button label=text("Cancel") disabled=busy on_click=close />
            <Button label=text("Download backup") variant="primary" busy=busy on_click=move || submit.run(()) />
          })>
          <div class="k-stack">
            <Field id="backup-passphrase" label="Passphrase">
              <div class="k-inline">
                {passphrase_input("backup-passphrase", passphrase, shown, busy, submit)}
                <Button label=Signal::derive(move || if shown.get() { "Hide" } else { "Show" }.to_owned())
                  size="sm" on_click=move || shown.update(|shown| *shown = !*shown) />
              </div>
            </Field>
            <Field id="backup-passphrase-again" label="Confirm passphrase">
              {passphrase_input("backup-passphrase-again", again, shown, busy, submit)}
            </Field>
            <span class="k-field__hint">"Restoring saved keys and passwords needs this passphrase."</span>
            {error(problem)}
          </div>
        </Dialog>
    }
}

fn list(items: Signal<Vec<String>>) -> impl IntoView {
    view! { <ul class="k-stack">{move || items.get().into_iter().map(|item| view! { <li>{item}</li> }).collect_view()}</ul> }
}

fn notice_list(
    tone: &'static str,
    title: &'static str,
    items: Signal<Vec<String>>,
    action: &'static str,
    busy: RwSignal<bool>,
    run: Callback<()>,
) -> impl IntoView {
    view! {
        <div hidden=move || items.with(Vec::is_empty)>
          <Alert tone=tone title=text(title)
            actions=content(move || view! { <Button label=text(action) busy=busy on_click=move || run.run(()) /> })>
            {list(items)}
          </Alert>
        </div>
    }
}

fn restore_dialog(open: RwSignal<bool>) -> impl IntoView {
    view! {
        <Dialog id="backup-restore" title=text("Restore backup") open=open size="lg" on_close=move || open.set(false)
          footer=content(move || view! { <Button label=text("Close") on_click=move || open.set(false) /> })>
          <div class="k-stack set4-detail">
            <p>"Restore only trusted backups. Recovery uses a new, empty folder and does not overwrite the old workspace. Schedules, webhooks, and script access are disabled; unfinished work is held for review."</p>
            <p>"Run from the application directory on the server computer, and enter the backup's passphrase when asked:"</p>
            {code("Backup restore command".into(), "./bin/minarbot-server restore workspace minarbot-backup.tar --db /new-directory/minarbot.sqlite".into())}
            <p>"Without the passphrase, add --without-passphrase. Saved keys and passwords are then cleared and listed on this page to enter again."</p>
            <p>"The destination directory must already exist. To use the restored data, point MINARBOT_DATA_DIR to that directory when starting the application. Check the results and settings before enabling automation again."</p>
          </div>
        </Dialog>
    }
}

pub fn panel() -> impl IntoView {
    let remote = StoredValue::new(crate::settings::remote_id());
    let ep = crate::settings::endpoint(PATH);
    let creating = RwSignal::new(false);
    let restoring = RwSignal::new(false);
    let confirm = use_context::<Confirm>();
    let busy = RwSignal::new(false);
    let message = RwSignal::new(String::new());
    let notice = RwSignal::new(String::new());
    let query = Query::<Summary>::new(move || ep.get_value(), 60_000, busy);
    let summary = query.value;
    let update = move |path: &'static str, body: Value| {
        let path = remote.with_value(|m| crate::machine_scope::api_on(m.as_deref(), path));
        busy.set(true);
        message.set(String::new());
        leptos::task::spawn_local(async move {
            let result = api::command::<Summary>(&path, body).await;
            busy.try_set(false);
            match result {
                Ok(next) => {
                    summary.try_set(Some(next));
                }
                Err(error) => {
                    message.try_set(error);
                }
            }
        });
    };
    let clear = move || {
        ask(
            confirm,
            "Clear unreadable secrets?",
            "They are deleted so you can enter them again in Settings. This cannot be undone.",
            "Clear",
            true,
            move || {
                update("/api/backup/clear", json!({"confirmed": true}));
            },
        );
    };
    let unreadable = Signal::derive(move || {
        summary.with(|summary| {
            summary
                .iter()
                .flat_map(|s| &s.unreadable)
                .map(|missing| match &missing.file {
                    Some(file) => format!("{}: the key file {file} is missing", missing.protects),
                    None => format!(
                        "{}: the key is missing from this computer's keyring",
                        missing.protects
                    ),
                })
                .collect()
        })
    });
    let reenter = Signal::derive(move || {
        summary.with(|summary| summary.iter().flat_map(|s| s.reenter.clone()).collect())
    });
    let leaves_out = Signal::derive(move || {
        summary.with(|summary| summary.iter().flat_map(|s| s.leaves_out.clone()).collect())
    });
    view! {
      <div class="k-page bs-root set4-page">
        <Header title="Backup & restore" />
        {error(message)}
        {error(query.error)}
        <span class="k-field__hint" role="status" hidden=move || notice.with(String::is_empty)>{notice}</span>
        {notice_list("warn", "Some saved secrets cannot be read", unreadable, "Clear and enter again", busy, Callback::new(move |()| clear()))}
        {notice_list("info", "Enter these secrets again", reenter, "Dismiss", busy, Callback::new(move |()| update("/api/backup/dismiss", json!({}))))}
        <Section title="Backup">
          <Card><Row title=text("Workspace backup")
            meta=content(move || view! { {move || summary.with(|summary| summary.as_ref().map_or_else(|| "Measuring…".to_owned(), size))} })
            trailing=content(move || view! {
              <Button label=text("Create backup") variant="primary" on_click=move || creating.set(true) />
            }) /></Card>
          <Disclosure title="Not in a backup">{list(leaves_out)}</Disclosure>
        </Section>
        <Section title="Restore"><Card><Row title=text("Restore backup") trailing=content(move || view! {
          {badge("neutral", "Command line")}<Button label=text("Open") on_click=move || restoring.set(true) />
        }) /></Card></Section>
        {backup_dialog(creating, notice, ep, remote)}
        {restore_dialog(restoring)}
      </div>
    }
}
