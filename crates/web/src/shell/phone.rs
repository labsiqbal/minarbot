use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum PhonePage {
    /// Not the phone layout.
    None,
    /// The agent list at `/`.
    List,
    /// A page the bottom tabs lead to: Automations or Settings.
    Tab,
    /// A chat or project, opened from the list.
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

/// The bottom tabs of the phone layout: Agents, Automations and Settings.
/// Settings draws them too, since its dialog covers the shell.
pub(crate) fn phone_tabs() -> impl IntoView {
    use crate::router::RouteKind;
    // Only closures over the router, which lives as long as the document: the
    // route change that closes Settings also updates the tabs inside it.
    let icons = use_context::<Icons>().unwrap_or_default();
    let router = crate::router::get();
    let current = move |active: fn(&RouteKind) -> bool| {
        router
            .and_then(crate::router::Router::kind)
            .is_some_and(|kind| active(&kind))
            .then_some("page")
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
    let agents: fn(&RouteKind) -> bool =
        |kind| !matches!(kind, RouteKind::Automation | RouteKind::Settings(_));
    let automation: fn(&RouteKind) -> bool = |kind| matches!(kind, RouteKind::Automation);
    let settings_page: fn(&RouteKind) -> bool = |kind| matches!(kind, RouteKind::Settings(_));
    view! {
        <nav class="phone-tabs" aria-label="Main">
            <a class="phone-tabs__tab" href="/" aria-current=move || current(agents)>
                {tab("Agents", icons.message)}
            </a>
            <a class="phone-tabs__tab" href="/routines" aria-current=move || current(automation)>
                {tab("Automations", icons.routines)}
            </a>
            <a class="phone-tabs__tab" href=settings_href aria-current=move || current(settings_page)>
                {tab("Settings", icons.settings)}
            </a>
        </nav>
    }
}
