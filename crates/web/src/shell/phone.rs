use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum PhonePage {
    /// Not the phone layout.
    None,
    /// The Projects & devices sidebar view on a phone.
    List,
    /// A page the bottom tabs lead to: Agents board, Automations or Settings.
    Tab,
    /// A chat or project detail page.
    Detail,
}

impl PhonePage {
    pub(super) fn name(self) -> Option<&'static str> {
        match self {
            Self::None => None,
            Self::List => Some("list"),
            Self::Tab => Some("tab"),
            Self::Detail => Some("detail"),
        }
    }
}

/// The bottom tabs of the phone layout: Projects, Agents, Automations and Settings.
/// Settings draws them too, since its dialog covers the shell.
pub(crate) fn phone_tabs() -> impl IntoView {
    use crate::router::RouteKind;
    let icons = use_context::<Icons>().unwrap_or_default();
    let phone_projects = use_context::<PhoneProjects>().map(|p| p.0);
    let selected_device = use_context::<SelectedDevice>().map(|d| d.0);
    let router = crate::router::get();
    let projects_open = move || phone_projects.is_some_and(|sig| sig.get());
    let current = move |active: fn(&RouteKind) -> bool| {
        if projects_open() {
            return None;
        }
        router
            .and_then(crate::router::Router::kind)
            .is_some_and(|kind| active(&kind))
            .then_some("page")
    };
    let projects_active = move || {
        let on_settings = router
            .and_then(crate::router::Router::kind)
            .is_some_and(|kind| matches!(kind, RouteKind::Settings(_)));
        if on_settings {
            return None;
        }
        let on_home = router
            .and_then(crate::router::Router::kind)
            .is_some_and(|kind| {
                matches!(
                    kind,
                    RouteKind::AgentList | RouteKind::Root | RouteKind::Project(..)
                )
            });
        (projects_open() || on_home).then_some("page")
    };
    let agents_href = move || match selected_device.map(|sig| sig.get()) {
        Some(DeviceFilter::Remote(machine)) => format!("/machines/{machine}/agents"),
        _ => "/agents".to_owned(),
    };
    let machines = use_context::<ReadSignal<Option<Result<Machines, String>>>>();
    let settings_href = move || {
        let location = router.map_or_else(crate::router::current, crate::router::Router::url);
        if matches!(RouteKind::parse(&location), Some(RouteKind::Settings(_))) {
            settings::target_url(
                "/settings",
                &crate::router::settings_return(&location),
                &settings::target(&location),
            )
        } else {
            settings::workspace_url("/settings", &location, machines)
        }
    };
    let tab = |name: &'static str, icon: String| {
        view! {
            <span class="appearance-icon" aria-hidden="true" inner_html=icon></span>
            <span class="phone-tabs__label">{name}</span>
        }
    };
    let agents: fn(&RouteKind) -> bool = |kind| {
        matches!(
            kind,
            RouteKind::AgentsBoard(_) | RouteKind::Conversation | RouteKind::Inbox(_)
        )
    };
    let automation: fn(&RouteKind) -> bool = |kind| matches!(kind, RouteKind::Automation);
    let settings_page: fn(&RouteKind) -> bool = |kind| matches!(kind, RouteKind::Settings(_));
    let close_projects = move |_| {
        if let Some(sig) = phone_projects {
            sig.set(false);
        }
    };
    view! {
        <nav class="phone-tabs" aria-label="Main">
            <a class="phone-tabs__tab" href="/" aria-current=projects_active on:click=close_projects>
                {tab("Projects", icons.folder)}
            </a>
            <a class="phone-tabs__tab" href=agents_href aria-current=move || current(agents) on:click=close_projects>
                {tab("Agents", icons.message)}
            </a>
            <a class="phone-tabs__tab" href="/routines" aria-current=move || current(automation) on:click=close_projects>
                {tab("Automations", icons.routines)}
            </a>
            <a class="phone-tabs__tab" href=settings_href aria-current=move || current(settings_page) on:click=close_projects>
                {tab("Settings", icons.settings)}
            </a>
        </nav>
    }
}
