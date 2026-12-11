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
    pub poster_url: Option<&'static str>,
    pub video_alt: &'static str,
}

pub const CAPABILITY_HINTS: &[HintMeta] = &[
    HintMeta {
        topic: HintTopic::Teams,
        duration: "0:26",
        card_title: "Build projects & agent teams",
        card_sub: "Spin up specialist agents & visible project handoffs",
        title: "Build projects & specialist agent teams",
        summary: "Ask your Chief of Staff for a project and team, review the proposed setup card, and click Apply so the project and specialist agents appear automatically.",
        example_prompt: "\"I need a Landing Page project with a frontend agent and a QA reviewer.\"",
        video_url: Some("/videos/teams.mp4"),
        poster_url: Some("/videos/teams.jpg"),
        video_alt: "Walkthrough showing a prompt asking Vulp for a Landing Page project and team, reviewing the setup card, clicking Apply, and seeing the new project and agents appear.",
    },
    HintMeta {
        topic: HintTopic::Monitor,
        duration: "0:21",
        card_title: "Live System Monitor",
        card_sub: "Watch agents, swarms & desktops in real time",
        title: "Live System Monitor",
        summary: "Watch the live agent graph and activity counters in real time, click Frontend to inspect live tool runs, and follow the handoff as work moves to QA Reviewer.",
        example_prompt: "\"Show me which agents are active right now and whether any swarm is blocked.\"",
        video_url: Some("/videos/monitor.mp4"),
        poster_url: Some("/videos/monitor.jpg"),
        video_alt: "Walkthrough of the live System Monitor graph and counters, clicking Frontend to inspect active tools, and watching the flow move to QA Reviewer.",
    },
    HintMeta {
        topic: HintTopic::Settings,
        duration: "0:35",
        card_title: "Configure Minarbot by chat",
        card_sub: "Providers, MCP, skills & diagnostics without hunting menus",
        title: "Configure Minarbot via chat",
        summary: "Ask your Chief of Staff to check provider health and change settings like the background model, review the approval card, and click Apply to see the update in Settings.",
        example_prompt: "\"Check my provider health and Minarbot settings.\"",
        video_url: Some("/videos/settings.mp4"),
        poster_url: Some("/videos/settings.jpg"),
        video_alt: "Walkthrough asking Vulp to check provider health and switch the background model, reviewing and applying the settings card, and confirming the change in Settings.",
    },
    HintMeta {
        topic: HintTopic::Routing,
        duration: "0:36",
        card_title: "Smart intake & delegation",
        card_sub: "Routes tasks into project sections & reports back",
        title: "Smart intake & visible handoffs",
        summary: "Give your Chief of Staff a task to open a project section and hand off to Frontend, watch Frontend work in the open, and receive completed handoff reports back in chat.",
        example_prompt: "\"Get a hero section done in the Landing Page project and have the QA reviewer verify it. Report back when it's verified.\"",
        video_url: Some("/videos/routing.mp4"),
        poster_url: Some("/videos/routing.jpg"),
        video_alt: "Walkthrough giving Vulp a task, opening the project section where Frontend works in the open, and seeing completed handoff reports return to Vulp.",
    },
];

pub const TOUR_HINT: HintMeta = HintMeta {
    topic: HintTopic::Tour,
    duration: "2:08",
    card_title: "2-min tour",
    card_sub: "How Minarbot & your Chief of Staff work together",
    title: "How Minarbot & your Chief of Staff work",
    summary: "End-to-end walkthrough from onboarding (pick a provider and meet your Chief of Staff) through building a team, delegating into project sections, live monitoring, and chat-driven settings.",
    example_prompt: "\"Help me set up my first project and create a coding agent for it.\"",
    video_url: Some("/videos/tour.mp4"),
    poster_url: Some("/videos/tour.jpg"),
    video_alt: "Two-minute tour covering onboarding, creating a project team, delegating into project sections, live monitoring, and configuring settings by chat in 21 numbered steps.",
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
                                        <video
                                            class="video-hint-player"
                                            src=src
                                            poster=info.poster_url
                                            preload="metadata"
                                            aria-label=info.video_alt
                                            controls
                                            playsinline
                                            autoplay
                                            muted
                                            prop:muted=true
                                            loop>
                                        </video>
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
