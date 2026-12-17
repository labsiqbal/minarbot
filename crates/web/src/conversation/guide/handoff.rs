use super::*;

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct Handoff {
    pub(super) id: String,
    kind: String,
    project: Option<String>,
    project_name: String,
    section: Option<String>,
    section_name: String,
    thread: Option<String>,
    agent: String,
    agent_name: String,
    target_turn: String,
    target_status: String,
    summary: String,
    url: String,
}

fn status_badge(status: &str) -> (&'static str, bool) {
    let label = match status {
        "running" => "Working",
        "waiting" => "Needs you",
        "done" => "Done",
        "failed" => "Failed",
        "cancelled" => "Cancelled",
        _ => "Queued",
    };
    let warn = matches!(status, "waiting" | "failed");
    (label, warn)
}

pub(super) fn handoff_card(chat: Chat, row: RwSignal<Turn>, handoff: Handoff) -> impl IntoView {
    let key = StoredValue::new(handoff.id.clone());
    let initial_status = StoredValue::new(handoff.target_status.clone());
    let target_status = Memo::new(move |_| {
        row.with(|turn| {
            turn.guide
                .as_ref()
                .and_then(|guide| {
                    guide
                        .handoffs
                        .iter()
                        .find(|item| item.id == key.get_value())
                })
                .map(|item| item.target_status.clone())
        })
        .unwrap_or_else(|| initial_status.get_value())
    });
    let href = chat.page(&handoff.url);
    let can_open = !href.is_empty() && (chat.machine().is_none() || href != handoff.url);
    let kind_label = match handoff.kind.as_str() {
        "project_section" => "Project section",
        "project_thread" => "Project thread",
        _ => "Agent thread",
    };
    let target_title = match (
        handoff.project_name.is_empty(),
        handoff.section_name.is_empty(),
        handoff.agent_name.is_empty(),
    ) {
        (false, false, false) => format!(
            "{} / #{} → {}",
            handoff.project_name, handoff.section_name, handoff.agent_name
        ),
        (false, false, true) => format!("{} / #{}", handoff.project_name, handoff.section_name),
        (false, true, false) => format!("{} · {}", handoff.project_name, handoff.agent_name),
        (_, _, false) => handoff.agent_name.clone(),
        _ => kind_label.to_owned(),
    };
    let open_label = if handoff.project.is_some() {
        "Open in Project →"
    } else {
        "Open thread →"
    };
    view! {
        <article class="k-card vulp-handoff">
            <header class="vulp-handoff__head">
                <div class="vulp-handoff__title">
                    <span class="k-badge is-neutral">{kind_label}</span>
                    <strong>{target_title}</strong>
                </div>
                <span class="k-badge"
                    class:is-warn=move || status_badge(&target_status.get()).1
                    class:is-neutral=move || !status_badge(&target_status.get()).1>
                    {move || status_badge(&target_status.get()).0}
                </span>
            </header>
            {(!handoff.summary.is_empty()).then(|| view! {
                <p class="vulp-handoff__summary">{handoff.summary}</p>
            })}
            {can_open.then(|| view! {
                <footer class="vulp-handoff__foot">
                    <a class="k-link" href=href>{open_label}</a>
                </footer>
            })}
        </article>
    }
}

#[cfg(test)]
mod tests {
    use super::status_badge;

    #[test]
    fn handoff_status_badge_maps_every_lifecycle_state() {
        assert_eq!(status_badge("queued"), ("Queued", false));
        assert_eq!(status_badge("running"), ("Working", false));
        assert_eq!(status_badge("waiting"), ("Needs you", true));
        assert_eq!(status_badge("done"), ("Done", false));
        assert_eq!(status_badge("failed"), ("Failed", true));
        assert_eq!(status_badge("cancelled"), ("Cancelled", false));
    }
}
