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

/// The bottom tabs of the phone layout: Agents, Projects, Automations and Settings.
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
    let agents_href = move || match selected_device.map(|sig| sig.get()) {
        Some(DeviceFilter::Remote(machine)) => format!("/machines/{machine}/agents"),
        _ => "/".to_owned(),
    };
    let settings_href = move || {
        let from = router.map_or_else(crate::router::current, |router| {
            router.with_url(|url| match RouteKind::parse(url) {
                Some(RouteKind::Settings(_)) => crate::router::settings_return(url),
                _ => url.clone(),
            })
        });
        settings::section_url("/settings", &from)
    };
    let tab = |name: &'static str, icon: String| {
        view! {
            <span class="appearance-icon" aria-hidden="true" inner_html=icon></span>
            <span class="phone-tabs__label">{name}</span>
        }
    };
    let agents: fn(&RouteKind) -> bool = |kind| {
        !matches!(
            kind,
            RouteKind::Automation | RouteKind::Settings(_) | RouteKind::Project(..)
        )
    };
    let automation: fn(&RouteKind) -> bool = |kind| matches!(kind, RouteKind::Automation);
    let settings_page: fn(&RouteKind) -> bool = |kind| matches!(kind, RouteKind::Settings(_));
    view! {
        <nav class="phone-tabs" aria-label="Main">
            <a class="phone-tabs__tab" href=agents_href aria-current=move || current(agents)
                on:click=move |_| { if let Some(sig) = phone_projects { sig.set(false); } }>
                {tab("Agents", icons.message)}
            </a>
            <button type="button" class="phone-tabs__tab"
                aria-current=move || projects_open().then_some("page")
                on:click=move |_| {
                    if let Some(router) = router {
                        if matches!(router.kind(), Some(RouteKind::Settings(_))) {
                            let target = router.with_url(|url| crate::router::settings_return(url));
                            router.navigate(&target);
                        }
                    }
                    if let Some(sig) = phone_projects {
                        sig.set(true);
                    }
                }>
                {tab("Projects", icons.folder)}
            </button>
            <a class="phone-tabs__tab" href="/routines" aria-current=move || current(automation)
                on:click=move |_| { if let Some(sig) = phone_projects { sig.set(false); } }>
                {tab("Automations", icons.routines)}
            </a>
            <a class="phone-tabs__tab" href=settings_href aria-current=move || current(settings_page)
                on:click=move |_| { if let Some(sig) = phone_projects { sig.set(false); } }>
                {tab("Settings", icons.settings)}
            </a>
        </nav>
    }
}
