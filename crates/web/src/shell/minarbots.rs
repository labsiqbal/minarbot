//! The sidebar's Minarbot menu: the Minarbots this one can reach on its
//! tailnet (Stable, Nightly and Preview on each machine), to open another.

use super::*;
use crate::connection_ui::Icon;

#[derive(Clone, Debug, Deserialize, PartialEq)]
struct Installation {
    name: String,
    label: String,
    origin: String,
    current: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
struct Installations {
    installations: Vec<Installation>,
}

/// The phone app recognises this fragment and connects to the link's server
/// itself; a browser just opens the link.
const SWITCH: &str = "#minarbot-switch";

/// The phone app's own page for another server address. Only Android's app
/// exposes `MinarbotBars`, and its bundled pages live at this origin.
const PHONE_CONNECT: &str = "http://tauri.localhost/index.html";

fn in_phone_app() -> bool {
    js_sys::Reflect::has(&window(), &"MinarbotBars".into()).unwrap_or(false)
}

pub(super) fn minarbot_menu(
    is_nightly: impl Fn() -> bool + Send + Sync + Copy + 'static,
) -> impl IntoView {
    let menu = NodeRef::<leptos::html::Details>::new();
    let found = RwSignal::new(None::<Result<Vec<Installation>, String>>);
    let load = move || {
        found.set(None);
        leptos::task::spawn_local(async move {
            let result = api::read::<Installations>("/api/machines/minarbots")
                .await
                .map(|found| found.installations);
            found.set(Some(result));
        });
    };
    let toggled = move |_| {
        if menu.get_untracked().is_some_and(|menu| menu.open()) {
            load();
        }
    };
    let phone = in_phone_app();
    view! {
        <details class="sidebar-minarbots" node_ref=menu on:toggle=toggled>
            <summary class="sidebar-minarbots__trigger" aria-label="Switch Minarbot" title="Switch Minarbot">
                <span class="sidebar__bots-label">"Minarbot"</span>
                <span class="k-badge" hidden=move || !is_nightly()>"NIGHTLY"</span>
                <Icon name="chevron-down" />
            </summary>
            <div class="k-pop k-menu sidebar-minarbots__menu">
                {move || match found.get() {
                    None => view! { <p class="sidebar-minarbots__note" role="status">"Looking for Minarbots…"</p> }.into_any(),
                    Some(Err(message)) => view! { <p class="sidebar-minarbots__note" role="alert">{message}</p> }.into_any(),
                    Some(Ok(list)) => list.into_iter().map(|install| {
                        let Installation { name, label, origin, current } = install;
                        let href = format!("{}/{SWITCH}", origin.trim_end_matches('/'));
                        view! {
                            <a class="k-menu__item sidebar-minarbots__item" href=href aria-current=current.then_some("page")>
                                <span class="sidebar-minarbots__name">{name}</span>
                                <span class="sidebar-minarbots__label">{label}</span>
                                {current.then(|| view! { <Icon name="check" /> })}
                            </a>
                        }
                    }).collect_view().into_any(),
                }}
                {phone.then(|| view! {
                    <a class="k-menu__item" href=PHONE_CONNECT><Icon name="server" />"Other server…"</a>
                })}
            </div>
        </details>
    }
}
