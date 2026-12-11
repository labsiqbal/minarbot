#[cfg(feature = "workspace")]
use leptos::prelude::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HintTopic {
    Tour,
    Teams,
    Monitor,
    Settings,
    Routing,
}

#[derive(Clone, Copy)]
pub struct HintMeta {
    pub topic: HintTopic,
    pub duration: &'static str,
    pub card_title: &'static str,
    pub card_sub: &'static str,
    pub title: &'static str,
    pub summary: &'static str,
    pub example_prompt: &'static str,
    pub video_url: Option<&'static str>,
}

pub const CAPABILITY_HINTS: &[HintMeta] = &[
    HintMeta {
        topic: HintTopic::Teams,
        duration: "0:25",
        card_title: "Build projects & agent teams",
        card_sub: "Spin up specialist agents & visible project handoffs",
        title: "Build projects & specialist agent teams",
        summary: "Skip manual setup forms. Ask your Chief of Staff to create projects, bind folders, and configure specialist agents with the right model and permissions.",
        example_prompt: "\"Create a Landing Page project with a frontend agent and a QA reviewer.\"",
        video_url: None,
    },
    HintMeta {
        topic: HintTopic::Monitor,
        duration: "0:20",
        card_title: "Live System Monitor",
        card_sub: "Watch agents, swarms & desktops in real time",
        title: "Live System Monitor",
        summary: "Your Chief of Staff includes a live System Monitor panel showing active agents, running swarms, agent desktops, and provider health at a glance.",
        example_prompt: "\"Show me which agents are active right now and whether any swarm is blocked.\"",
        video_url: None,
    },
    HintMeta {
        topic: HintTopic::Settings,
        duration: "0:20",
        card_title: "Configure Minarbot by chat",
        card_sub: "Providers, MCP, skills & diagnostics without hunting menus",
        title: "Configure Minarbot via chat",
        summary: "Ask your Chief of Staff to inspect provider errors, tune Decision Model or settings, or prepare diagnostic reports — always confirming before applying changes.",
        example_prompt: "\"Check why my provider failed earlier and help me fix its configuration.\"",
        video_url: None,
    },
    HintMeta {
        topic: HintTopic::Routing,
        duration: "0:25",
        card_title: "Smart intake & delegation",
        card_sub: "Routes tasks into project sections & reports back",
        title: "Smart intake & visible handoffs",
        summary: "Tasks delegated from your Chief of Staff automatically open a dedicated section inside the target project so progress stays transparent and results report back.",
        example_prompt: "\"Redesign the hero section in our Website project and report back when verified.\"",
        video_url: None,
    },
];

pub const TOUR_HINT: HintMeta = HintMeta {
    topic: HintTopic::Tour,
    duration: "0:60",
    card_title: "60s Overview",
    card_sub: "How Minarbot & your Chief of Staff work together",
    title: "How Minarbot & your Chief of Staff work",
    summary: "One front door for your work: chat with your Chief of Staff, delegate work transparently into project sections, and monitor every agent from one live view.",
    example_prompt: "\"Help me set up my first project and create a coding agent for it.\"",
    video_url: None,
};

pub fn meta(topic: HintTopic) -> HintMeta {
    CAPABILITY_HINTS
        .iter()
        .copied()
        .find(|item| item.topic == topic)
        .unwrap_or(TOUR_HINT)
}

#[cfg(feature = "workspace")]
pub fn modal(active: RwSignal<Option<HintTopic>>) -> impl IntoView {
    let close = move || active.set(None);
    view! {
        <Show when=move || active.get().is_some()>
            {move || active.get().map(|topic| {
                let info = meta(topic);
                view! {
                    <div class="video-hint-backdrop" role="dialog" aria-modal="true" aria-labelledby="video-hint-title"
                        on:click=move |_| close()
                        on:keydown=move |ev: web_sys::KeyboardEvent| {
                            if ev.key() == "Escape" {
                                ev.prevent_default();
                                close();
                            }
                        }>
                        <div class="video-hint-modal" on:click=move |ev: web_sys::MouseEvent| ev.stop_propagation()>
                            <div class="video-hint-stage">
                                <span class="video-hint-badge">{format!("Video demo · {}", info.duration)}</span>
                                <button type="button" class="k-icon-btn video-hint-close" aria-label="Close preview"
                                    on:click=move |_| close()>"✕"</button>
                                {match info.video_url {
                                    Some(src) => view! {
                                        <video class="video-hint-player" src=src controls playsinline autoplay muted loop></video>
                                    }.into_any(),
                                    None => view! {
                                        <div class="video-hint-placeholder">
                                            <span class="video-hint-play" aria-hidden="true">"▶"</span>
                                            <strong class="video-hint-placeholder__title">"Short walkthrough clip slot"</strong>
                                            <span class="video-hint-placeholder__sub">"Video demo coming soon — ready for .mp4 / .webm"</span>
                                            <span class="video-hint-progress" aria-hidden="true"><i></i></span>
                                        </div>
                                    }.into_any(),
                                }}
                            </div>
                            <div class="video-hint-body">
                                <h3 id="video-hint-title" class="video-hint-title">{info.title}</h3>
                                <p class="video-hint-summary">{info.summary}</p>
                                <div class="video-hint-example">
                                    <span class="video-hint-example__label">"Example prompt"</span>
                                    <code class="video-hint-example__text">{info.example_prompt}</code>
                                </div>
                                <div class="video-hint-footer">
                                    <button type="button" class="k-btn k-btn--secondary k-btn--sm" on:click=move |_| close()>"Got it"</button>
                                </div>
                            </div>
                        </div>
                    </div>
                }
            })}
        </Show>
    }
}
