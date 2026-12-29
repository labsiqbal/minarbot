use super::computer::{valid_computer_command, ComputerControl, ComputerWait};
use crate::conversation::*;
use serde_json::json;

pub(super) fn secure_request(
    agent: String,
    wait: ComputerWait,
    controls: ComputerControl,
) -> impl IntoView {
    let dialog = NodeRef::<leptos::html::Dialog>::new();
    let input = NodeRef::<leptos::html::Input>::new();
    let trigger = NodeRef::<leptos::html::Button>::new();
    let busy = RwSignal::new(false);
    let error = RwSignal::new(String::new());
    let Some(entry) = wait.secret_entry else {
        return ().into_any();
    };
    let drawer = StoredValue::new_local(None::<web_sys::HtmlDialogElement>);
    let restore_drawer = move || {
        let Some(Some(drawer)) = drawer.try_update_value(Option::take) else {
            return;
        };
        if drawer.is_connected()
            && drawer.open()
            && drawer.matches(".is-overlay:not(:modal)").unwrap_or(false)
        {
            drawer.close();
            let _ = drawer.show_modal();
        }
    };
    on_cleanup(move || {
        if let Some(Some(dialog)) = dialog.try_get_untracked() {
            dialog.close();
        }
        restore_drawer();
    });
    let data = StoredValue::new((agent, wait.turn, wait.call_id));
    let endpoint = StoredValue::new(crate::machine_scope::api("/api/vault/respond"));
    let icon = use_context::<Icons>().unwrap_or_default().close;
    let origin = wait.secret_origin.unwrap_or_default();
    let clear = move || {
        if let Some(input) = input.get_untracked() {
            input.set_value("");
        }
        error.set(String::new());
    };
    let cancel = move || {
        if !busy.get_untracked() {
            clear();
            if let Some(dialog) = dialog.get_untracked() {
                dialog.close();
            }
        }
    };
    let send = move |event: web_sys::SubmitEvent| {
        event.prevent_default();
        if busy.get_untracked() || controls.locked() || controls.user() {
            return;
        }
        let Some(input) = input.get_untracked() else {
            return;
        };
        let value = input.value();
        if value.is_empty() || value.encode_utf16().count() > 4000 {
            return;
        }
        let (agent, turn, call) = data.get_value();
        let raw = json!({"agent":agent, "turn":turn, "call":call, "value":value}).to_string();
        input.set_value("");
        busy.set(true);
        error.set(String::new());
        leptos::task::spawn_local(async move {
            let response = post::<Value>(&endpoint.get_value(), &raw).await;
            if busy.is_disposed() {
                return;
            }
            busy.set(false);
            if response.is_ok() {
                cancel();
            } else {
                clear();
                error.set(
                    "Secure fill could not be confirmed. Check the request before trying again."
                        .into(),
                );
            }
        });
    };
    view! {
        <button type="button" class="k-btn k-btn--sm k-btn--primary" node_ref=trigger hidden=move || controls.user()
            disabled=move || controls.locked() || busy.get() on:click=move |_| {
                clear();
                let Some(dialog) = dialog.get_untracked() else { return; };
                if let Some(host) = dialog.closest(".conversation-panel-shell").ok().flatten()
                    .and_then(|host| host.dyn_into::<web_sys::HtmlDialogElement>().ok()) {
                    // Secure entry owns the top layer while the open sheet supplies its background.
                    if host.matches(":modal").unwrap_or(false) {
                        host.close();
                        host.show();
                    }
                    drawer.set_value(Some(host));
                }
                if dialog.show_modal().is_err() {
                    restore_drawer();
                }
            }>"Enter value"</button>
        <dialog class="k-dialog k-dialog--md conversation-kit-dialog secure-entry-dialog" aria-label="Enter a secure value" node_ref=dialog
            on:cancel=move |event: web_sys::Event| { event.prevent_default(); cancel(); }
            on:close=move |_| {
                clear();
                restore_drawer();
                if let Some(trigger) = trigger.get_untracked() {
                    let options = web_sys::FocusOptions::new();
                    options.set_prevent_scroll(true);
                    let _ = trigger.focus_with_options(&options);
                }
            }>
            <div class="k-dialog__head"><div><h2 class="k-dialog__title">"Enter a secure value"</h2>
                <p class="k-dialog__desc">{origin}</p></div>
                <button type="button" class="k-icon-btn" aria-label="Close" title="Close" disabled=busy on:click=move |_| cancel()><span class="appearance-icon" inner_html=icon></span></button>
            </div>
            <form autocomplete="off" on:submit=send>
                <div class="k-dialog__body k-stack">
                    <p class="message-error" role="alert" hidden=move || error.with(String::is_empty)>{error}</p>
                    <label class="k-field"><span class="k-field__label">{entry}</span>
                        <input class="k-input" type="password" name="value" node_ref=input autocomplete="new-password" required maxlength="4000" autofocus disabled=busy />
                    </label>
                </div>
                <div class="k-dialog__foot">
                    <button type="button" class="k-btn k-btn--md k-btn--secondary" disabled=busy on:click=move |_| cancel()>"Cancel"</button>
                    <button type="submit" class="k-btn k-btn--md k-btn--primary" disabled=busy aria-busy=move || busy.get().to_string()>"Save and fill"</button>
                </div>
            </form>
        </dialog>
    }.into_any()
}

pub(in crate::conversation) fn computer_request(
    chat: Chat,
    agent: String,
    name: String,
    wait: ComputerWait,
) -> impl IntoView {
    if !protocol::id(&agent) || !protocol::id(&wait.turn) {
        return ().into_any();
    }
    let review = remote_review::access(chat);
    let blocked = Memo::new(move |_| review.with(remote_review::ReviewAccess::blocked));
    (move || {
        if !blocked.get() {
            let request = (agent.clone(), name.clone(), wait.clone());
            return crate::lazy_view::load("Computer request", move || {
                let (agent, name, wait) = request.clone();
                request_chunk(agent, name, wait)
            })
            .into_any();
        }
        let label = wait.label(&name, false);
        view! {
            <div class="bs-root computer-request"><div class="k-card">
                <p><strong>{label}</strong></p>
                <p class="k-field__hint">
                    {move || review.with(remote_review::ReviewAccess::computer_request_hint).unwrap_or_default()}
                </p>
            </div></div>
        }
        .into_any()
    })
    .into_any()
}

// Few chats ever show this card, so its controls load with the first one.
#[leptos::wasm_split::wasm_split(computer_request, wasm_split_path = leptos::wasm_split, fallible)]
fn request_chunk(agent: String, name: String, wait: ComputerWait) -> crate::lazy_view::ChunkView {
    Ok(answer(agent, &name, wait).into_any())
}

fn answer(agent: String, name: &str, wait: ComputerWait) -> impl IntoView {
    let controls = ComputerControl::new(&agent);
    let take = NodeRef::<leptos::html::Dialog>::new();
    let reset = NodeRef::<leptos::html::Dialog>::new();
    let turn = wait.turn.clone();
    let label = wait.label(name, false);
    let secret = wait.secret_entry.is_some();
    view! {
        <div class="bs-root computer-request"><div class="k-card">
            <p><strong>{label}</strong></p>
            <div class="k-inline">
                <button type="button" class="k-btn k-btn--sm k-btn--secondary" hidden=move || !controls.user()
                    disabled=move || controls.locked() on:click=move |_| controls.submit(Some(("hand-back", None)))>"Hand back to agent"</button>
                {if secret { secure_request(agent, wait, controls).into_any() } else { view! {
                    <button type="button" class="k-btn k-btn--sm k-btn--primary" hidden=move || controls.user()
                        disabled=move || controls.locked() on:click=move |_| controls::dialog_open(take)>"Take control"</button>
                }.into_any() }}
                <button type="button" class="k-btn k-btn--sm k-btn--secondary" hidden=move || controls.user()
                    disabled=move || controls.locked() on:click=move |_| controls.submit(Some(("dismiss", Some(&turn))))>"Dismiss"</button>
            </div>
        </div>
        <dialog class="k-dialog k-dialog--sm conversation-kit-dialog" node_ref=take aria-label="Take control?">
            <div class="k-dialog__head"><div><h2 class="k-dialog__title">"Take control?"</h2>
                <p class="k-dialog__desc">"Computer tools will pause until you hand control back. Closing this viewer keeps you in control."</p></div></div>
            <form method="dialog" class="k-dialog__foot">
                <button class="k-btn k-btn--md k-btn--secondary">"Cancel"</button>
                <button class="k-btn k-btn--md k-btn--primary" on:click=move |_| controls.submit(Some(("take", None)))>"Take control"</button>
            </form>
        </dialog>
        <div class="k-row-actions" hidden=move || controls.pending.with(Option::is_none)>
            <p role="status">"Control change not confirmed"</p>
            <button class="k-btn k-btn--sm k-btn--primary" type="button" disabled=controls.busy
                hidden=move || !controls.pending.with(|raw| raw.as_deref().is_some_and(valid_computer_command))
                on:click=move |_| controls.submit(None)>"Retry saved request"</button>
            <button class="k-btn k-btn--sm k-btn--secondary" type="button" disabled=controls.busy on:click=move |_| controls::dialog_open(reset)>"Load current control"</button>
        </div>
        <dialog class="conversation-dialog" aria-label="Load current control?" node_ref=reset>
            <p>"Accepted changes still apply. Check current control before taking another action."</p>
            <form method="dialog" class="k-row-actions">
                <button class="k-btn k-btn--sm k-btn--secondary">"Cancel"</button>
                <button class="k-btn k-btn--sm k-btn--primary" on:click=move |_| controls.reload()>"Load current control"</button>
            </form>
        </dialog>
        <p class="message-error" role="alert" hidden=move || controls.error.with(String::is_empty)>{controls.error}</p>
        </div>
    }
}
