#[cfg(feature = "workspace")]
use leptos::prelude::*;
#[cfg(feature = "workspace")]
use wasm_bindgen::JsCast;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HintTopic {
    Tour,
    Teams,
    Monitor,
    Settings,
    Routing,
}

/// A hint's video and poster come from the site, so a release carries
/// neither. The app's content security policy allows media and images from
/// this one origin.
#[cfg(test)]
const SITE_VIDEOS: &str = "https://minarbot.pages.dev/assets/tutorials/";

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
        video_url: Some("https://minarbot.pages.dev/assets/tutorials/teams.mp4"),
        poster_url: Some("https://minarbot.pages.dev/assets/tutorials/teams.jpg"),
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
        video_url: Some("https://minarbot.pages.dev/assets/tutorials/monitor.mp4"),
        poster_url: Some("https://minarbot.pages.dev/assets/tutorials/monitor.jpg"),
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
        video_url: Some("https://minarbot.pages.dev/assets/tutorials/settings.mp4"),
        poster_url: Some("https://minarbot.pages.dev/assets/tutorials/settings.jpg"),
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
        video_url: Some("https://minarbot.pages.dev/assets/tutorials/routing.mp4"),
        poster_url: Some("https://minarbot.pages.dev/assets/tutorials/routing.jpg"),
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
    video_url: Some("https://minarbot.pages.dev/assets/tutorials/tour.mp4"),
    poster_url: Some("https://minarbot.pages.dev/assets/tutorials/tour.jpg"),
    video_alt: "Two-minute tour covering onboarding, creating a project team, delegating into project sections, live monitoring, and configuring settings by chat in 21 numbered steps.",
};

pub fn meta(topic: HintTopic) -> HintMeta {
    CAPABILITY_HINTS
        .iter()
        .copied()
        .find(|item| item.topic == topic)
        .unwrap_or(TOUR_HINT)
}

#[cfg(any(feature = "workspace", test))]
const SESSION_MUTED_KEY: &str = "minarbot.video_hint.muted";

#[cfg(any(feature = "workspace", test))]
fn parse_session_muted(raw: Option<&str>) -> bool {
    matches!(raw, Some("true"))
}

#[cfg(any(feature = "workspace", test))]
fn parse_duration_secs(label: &str) -> f64 {
    let Some((mins, secs)) = label.split_once(':') else {
        return 0.0;
    };
    let (Ok(m), Ok(s)) = (mins.parse::<u32>(), secs.parse::<u32>()) else {
        return 0.0;
    };
    f64::from(m.saturating_mul(60).saturating_add(s))
}

#[cfg(any(feature = "workspace", test))]
fn format_time(secs: f64) -> String {
    if !secs.is_finite() || secs <= 0.0 {
        return "0:00".to_owned();
    }
    let total = secs.floor() as u64;
    let mins = total / 60;
    let rem = total % 60;
    format!("{mins}:{rem:02}")
}

#[cfg(feature = "workspace")]
fn load_session_muted() -> bool {
    let raw = window()
        .session_storage()
        .ok()
        .flatten()
        .and_then(|storage| storage.get_item(SESSION_MUTED_KEY).ok().flatten());
    parse_session_muted(raw.as_deref())
}

#[cfg(feature = "workspace")]
fn save_session_muted(muted: bool) {
    if let Ok(Some(storage)) = window().session_storage() {
        let _ = storage.set_item(SESSION_MUTED_KEY, if muted { "true" } else { "false" });
    }
}

#[cfg(feature = "workspace")]
fn is_abort_error(err: &wasm_bindgen::JsValue) -> bool {
    js_sys::Reflect::get(err, &wasm_bindgen::JsValue::from_str("name"))
        .ok()
        .and_then(|value| value.as_string())
        .is_some_and(|name| name == "AbortError")
}

/// Controls the onboarding video hint popup so playback starts synchronously
/// inside the user's click gesture (unmuted unless the user muted earlier in
/// this session).
#[cfg(feature = "workspace")]
#[derive(Clone, Copy)]
pub struct HintPopup {
    active: RwSignal<Option<HintTopic>>,
    video_ref: NodeRef<leptos::html::Video>,
    dialog_ref: NodeRef<leptos::html::Div>,
    generation: RwSignal<u64>,
    paused: RwSignal<bool>,
    muted: RwSignal<bool>,
    autoplay_muted_fallback: RwSignal<bool>,
    /// The video could not be loaded from the site.
    unavailable: RwSignal<bool>,
    current_time: RwSignal<f64>,
    duration: RwSignal<f64>,
}

#[cfg(feature = "workspace")]
impl HintPopup {
    pub fn new() -> Self {
        Self {
            active: RwSignal::new(None),
            video_ref: NodeRef::new(),
            dialog_ref: NodeRef::new(),
            generation: RwSignal::new(0),
            paused: RwSignal::new(true),
            muted: RwSignal::new(false),
            autoplay_muted_fallback: RwSignal::new(false),
            unavailable: RwSignal::new(false),
            current_time: RwSignal::new(0.0),
            duration: RwSignal::new(0.0),
        }
    }

    pub fn open(self, topic: HintTopic) {
        let info = meta(topic);
        let seq = self.generation.get_untracked().wrapping_add(1);
        self.generation.set(seq);

        let want_muted = load_session_muted();
        self.muted.set(want_muted);
        self.autoplay_muted_fallback.set(false);
        self.unavailable.set(false);
        self.paused.set(false);
        self.current_time.set(0.0);
        self.duration.set(parse_duration_secs(info.duration));
        self.active.set(Some(topic));

        if let (Some(src), Some(video)) = (info.video_url, self.video_ref.get_untracked()) {
            let media: &web_sys::HtmlMediaElement = video.as_ref();
            if let Some(poster) = info.poster_url {
                let _ = video.set_attribute("poster", poster);
            } else {
                let _ = video.remove_attribute("poster");
            }
            media.set_src(src);
            media.set_muted(want_muted);
            media.set_current_time(0.0);
            self.start_playback(video, seq, want_muted);
        }
    }

    pub fn close(self) {
        self.generation.update(|g| *g = g.wrapping_add(1));
        self.active.set(None);
        self.paused.set(true);
        self.autoplay_muted_fallback.set(false);
        self.unavailable.set(false);
        self.current_time.set(0.0);
        if let Some(video) = self.video_ref.get_untracked() {
            let media: &web_sys::HtmlMediaElement = video.as_ref();
            let _ = media.pause();
            let _ = video.remove_attribute("src");
            let _ = video.remove_attribute("poster");
            media.load();
        }
    }

    fn start_playback(self, video: web_sys::HtmlVideoElement, seq: u64, want_muted: bool) {
        let media: &web_sys::HtmlMediaElement = video.as_ref();
        media.set_muted(want_muted);
        let Ok(promise) = media.play() else {
            self.paused.set(true);
            return;
        };
        wasm_bindgen_futures::spawn_local(async move {
            match wasm_bindgen_futures::JsFuture::from(promise).await {
                Ok(_) => {
                    if self.generation.try_get_untracked() == Some(seq) {
                        let media: &web_sys::HtmlMediaElement = video.as_ref();
                        self.paused.set(media.paused());
                        self.muted.set(media.muted());
                    }
                }
                Err(err) => {
                    if self.generation.try_get_untracked() != Some(seq)
                        || self.active.try_get_untracked().flatten().is_none()
                        || is_abort_error(&err)
                    {
                        return;
                    }
                    if !want_muted {
                        let media: &web_sys::HtmlMediaElement = video.as_ref();
                        media.set_muted(true);
                        self.muted.set(true);
                        self.autoplay_muted_fallback.set(true);
                        if let Ok(fallback) = media.play() {
                            let res = wasm_bindgen_futures::JsFuture::from(fallback).await;
                            if self.generation.try_get_untracked() == Some(seq) {
                                self.paused.set(res.is_err() || media.paused());
                            }
                        } else {
                            self.paused.set(true);
                        }
                    } else {
                        self.paused.set(true);
                    }
                }
            }
        });
    }

    fn toggle_play(self) {
        let Some(video) = self.video_ref.get_untracked() else {
            return;
        };
        let media: &web_sys::HtmlMediaElement = video.as_ref();
        if media.paused() {
            let seq = self.generation.get_untracked();
            let want_muted = media.muted();
            self.paused.set(false);
            self.start_playback(video, seq, want_muted);
        } else {
            let _ = media.pause();
            self.paused.set(true);
        }
    }

    fn toggle_mute(self) {
        let Some(video) = self.video_ref.get_untracked() else {
            return;
        };
        let media: &web_sys::HtmlMediaElement = video.as_ref();
        let next_muted = !media.muted();
        let was_fallback = self.autoplay_muted_fallback.get_untracked();
        media.set_muted(next_muted);
        self.muted.set(next_muted);
        self.autoplay_muted_fallback.set(false);
        save_session_muted(next_muted);
        if !next_muted && was_fallback && media.paused() {
            let seq = self.generation.get_untracked();
            self.start_playback(video, seq, false);
        }
    }

    fn seek_to(self, secs: f64) {
        if !secs.is_finite() {
            return;
        }
        let dur = self.duration.get_untracked();
        let clamped = if dur > 0.0 {
            secs.clamp(0.0, dur)
        } else {
            secs.max(0.0)
        };
        self.current_time.set(clamped);
        if let Some(video) = self.video_ref.get_untracked() {
            let media: &web_sys::HtmlMediaElement = video.as_ref();
            media.set_current_time(clamped);
        }
    }

    pub fn modal(self) -> impl IntoView {
        let video_ref = self.video_ref;
        on_cleanup(move || {
            if let Some(video) = video_ref.get_untracked() {
                let media: &web_sys::HtmlMediaElement = video.as_ref();
                let _ = media.pause();
            }
        });

        Effect::new(move |_| {
            if self.active.get().is_some() {
                if let Some(dialog) = self.dialog_ref.get() {
                    let _ = dialog.focus();
                }
            }
        });

        let current_meta = move || meta(self.active.get().unwrap_or(HintTopic::Tour));

        let on_seek = move |ev: web_sys::Event| {
            let Some(target) = ev.target() else {
                return;
            };
            let Ok(input) = target.dyn_into::<web_sys::HtmlInputElement>() else {
                return;
            };
            if let Ok(secs) = input.value().parse::<f64>() {
                self.seek_to(secs);
            }
        };

        let on_keydown = move |ev: web_sys::KeyboardEvent| match ev.key().as_str() {
            "Escape" => {
                ev.prevent_default();
                self.close();
            }
            "k" | "K" => {
                ev.prevent_default();
                self.toggle_play();
            }
            "m" | "M" => {
                ev.prevent_default();
                self.toggle_mute();
            }
            _ => {}
        };

        view! {
            <div
                class="video-hint-backdrop"
                role="dialog"
                aria-modal="true"
                aria-labelledby="video-hint-title"
                hidden=move || self.active.get().is_none()
                on:click=move |_| self.close()
                on:keydown=on_keydown
            >
                <div
                    class="video-hint-modal"
                    node_ref=self.dialog_ref
                    tabindex="-1"
                    on:click=move |ev: web_sys::MouseEvent| ev.stop_propagation()
                >
                    <div class="video-hint-stage">
                        <span class="video-hint-badge">
                            {move || format!("Video demo · {}", current_meta().duration)}
                        </span>
                        <button
                            type="button"
                            class="k-icon-btn video-hint-close"
                            aria-label="Close preview"
                            on:click=move |_| self.close()
                        >
                            "✕"
                        </button>
                        <video
                            node_ref=self.video_ref
                            class="video-hint-player"
                            preload="metadata"
                            aria-label=move || current_meta().video_alt
                            playsinline
                            loop
                            hidden=move || current_meta().video_url.is_none() || self.unavailable.get()
                            on:click=move |_| self.toggle_play()
                            on:error=move |_| {
                                if self.active.get_untracked().is_some() {
                                    self.unavailable.set(true);
                                    self.paused.set(true);
                                }
                            }
                            on:play=move |_| self.paused.set(false)
                            on:pause=move |_| self.paused.set(true)
                            on:volumechange=move |_| {
                                if let Some(video) = self.video_ref.get_untracked() {
                                    let media: &web_sys::HtmlMediaElement = video.as_ref();
                                    let is_muted = media.muted();
                                    self.muted.set(is_muted);
                                    if !is_muted {
                                        self.autoplay_muted_fallback.set(false);
                                    }
                                }
                            }
                            on:loadedmetadata=move |_| {
                                if let Some(video) = self.video_ref.get_untracked() {
                                    let media: &web_sys::HtmlMediaElement = video.as_ref();
                                    let dur = media.duration();
                                    if dur.is_finite() && dur > 0.0 {
                                        self.duration.set(dur);
                                    }
                                }
                            }
                            on:durationchange=move |_| {
                                if let Some(video) = self.video_ref.get_untracked() {
                                    let media: &web_sys::HtmlMediaElement = video.as_ref();
                                    let dur = media.duration();
                                    if dur.is_finite() && dur > 0.0 {
                                        self.duration.set(dur);
                                    }
                                }
                            }
                            on:timeupdate=move |_| {
                                if let Some(video) = self.video_ref.get_untracked() {
                                    let media: &web_sys::HtmlMediaElement = video.as_ref();
                                    let now = media.current_time();
                                    if now.is_finite() {
                                        self.current_time.set(now);
                                    }
                                }
                            }
                        ></video>
                        <Show when=move || self.unavailable.get()>
                            <div class="video-hint-placeholder video-hint-unavailable" role="status">
                                <strong class="video-hint-placeholder__title">"Video unavailable"</strong>
                                <span class="video-hint-placeholder__sub">"It plays from minarbot.pages.dev."</span>
                            </div>
                        </Show>
                        <Show when=move || current_meta().video_url.is_none()>
                            <div class="video-hint-placeholder">
                                <span class="video-hint-play" aria-hidden="true">"▶"</span>
                                <strong class="video-hint-placeholder__title">"Short walkthrough clip slot"</strong>
                                <span class="video-hint-placeholder__sub">"Video demo coming soon — ready for .mp4 / .webm"</span>
                                <span class="video-hint-progress" aria-hidden="true"><i></i></span>
                            </div>
                        </Show>
                    </div>
                    <div
                        class="video-hint-controls"
                        role="group"
                        aria-label="Video playback controls"
                        hidden=move || current_meta().video_url.is_none() || self.unavailable.get()
                    >
                        <button
                            type="button"
                            class="k-icon-btn video-hint-ctrl"
                            aria-label=move || if self.paused.get() { "Play video" } else { "Pause video" }
                            aria-pressed=move || if self.paused.get() { "false" } else { "true" }
                            on:click=move |_| self.toggle_play()
                        >
                            {move || if self.paused.get() { play_icon().into_any() } else { pause_icon().into_any() }}
                        </button>
                        <input
                            type="range"
                            class="video-hint-seek"
                            min="0"
                            max=move || format!("{:.2}", self.duration.get().max(0.1))
                            step="0.1"
                            prop:value=move || format!("{:.2}", self.current_time.get())
                            aria-label="Seek video"
                            aria-valuemin="0"
                            aria-valuemax=move || format!("{:.0}", self.duration.get().max(0.0))
                            aria-valuenow=move || format!("{:.0}", self.current_time.get())
                            aria-valuetext=move || format!(
                                "{} of {}",
                                format_time(self.current_time.get()),
                                format_time(self.duration.get()),
                            )
                            style=("--seek-pct", move || {
                                let dur = self.duration.get();
                                let pct = if dur > 0.0 {
                                    (self.current_time.get() / dur * 100.0).clamp(0.0, 100.0)
                                } else {
                                    0.0
                                };
                                format!("{pct:.2}%")
                            })
                            on:input=on_seek
                        />
                        <span class="video-hint-time" aria-hidden="true">
                            {move || format!(
                                "{} / {}",
                                format_time(self.current_time.get()),
                                format_time(self.duration.get()),
                            )}
                        </span>
                        <button
                            type="button"
                            class="k-icon-btn video-hint-ctrl"
                            class:video-hint-ctrl--unmute-prompt=move || {
                                self.autoplay_muted_fallback.get() && self.muted.get()
                            }
                            aria-label=move || if self.muted.get() { "Unmute video" } else { "Mute video" }
                            aria-pressed=move || if self.muted.get() { "true" } else { "false" }
                            on:click=move |_| self.toggle_mute()
                        >
                            {move || if self.muted.get() { volume_off_icon().into_any() } else { volume_on_icon().into_any() }}
                            <Show when=move || self.autoplay_muted_fallback.get() && self.muted.get()>
                                <span class="video-hint-ctrl__label">"Unmute"</span>
                            </Show>
                        </button>
                    </div>
                    <div class="video-hint-body">
                        <h3 id="video-hint-title" class="video-hint-title">{move || current_meta().title}</h3>
                        <p class="video-hint-summary">{move || current_meta().summary}</p>
                        <div class="video-hint-example">
                            <span class="video-hint-example__label">"Example prompt"</span>
                            <code class="video-hint-example__text">{move || current_meta().example_prompt}</code>
                        </div>
                        <div class="video-hint-footer">
                            <button type="button" class="k-btn k-btn--secondary k-btn--sm" on:click=move |_| self.close()>"Got it"</button>
                        </div>
                    </div>
                </div>
            </div>
        }
    }
}

#[cfg(feature = "workspace")]
fn play_icon() -> impl IntoView {
    view! {
        <svg width="16" height="16" viewBox="0 0 24 24" fill="currentColor" aria-hidden="true">
            <polygon points="6 4 20 12 6 20 6 4"></polygon>
        </svg>
    }
}

#[cfg(feature = "workspace")]
fn pause_icon() -> impl IntoView {
    view! {
        <svg width="16" height="16" viewBox="0 0 24 24" fill="currentColor" aria-hidden="true">
            <rect x="6" y="4" width="4" height="16" rx="1"></rect>
            <rect x="14" y="4" width="4" height="16" rx="1"></rect>
        </svg>
    }
}

#[cfg(feature = "workspace")]
fn volume_on_icon() -> impl IntoView {
    view! {
        <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
            <polygon points="11 5 6 9 2 9 2 15 6 15 11 19 11 5"></polygon>
            <path d="M15.54 8.46a5 5 0 0 1 0 7.07"></path>
            <path d="M19.07 4.93a10 10 0 0 1 0 14.14"></path>
        </svg>
    }
}

#[cfg(feature = "workspace")]
fn volume_off_icon() -> impl IntoView {
    view! {
        <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
            <polygon points="11 5 6 9 2 9 2 15 6 15 11 19 11 5"></polygon>
            <line x1="22" y1="9" x2="16" y2="15"></line>
            <line x1="16" y1="9" x2="22" y2="15"></line>
        </svg>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type Result = std::result::Result<(), String>;

    fn check<T: PartialEq + std::fmt::Debug>(got: T, want: T) -> Result {
        if got == want {
            Ok(())
        } else {
            Err(format!("got {got:?}, want {want:?}"))
        }
    }

    #[test]
    fn format_time_handles_bounds_and_minutes() -> Result {
        check(format_time(-1.0), "0:00".into())?;
        check(format_time(f64::NAN), "0:00".into())?;
        check(format_time(0.0), "0:00".into())?;
        check(format_time(8.9), "0:08".into())?;
        check(format_time(26.0), "0:26".into())?;
        check(format_time(128.3), "2:08".into())?;
        Ok(())
    }

    #[test]
    fn every_hint_takes_its_video_and_poster_from_the_site() -> Result {
        for hint in CAPABILITY_HINTS.iter().chain([&TOUR_HINT]) {
            let video = hint.video_url.ok_or("a hint without a video")?;
            let name = video
                .strip_prefix(SITE_VIDEOS)
                .and_then(|file| file.strip_suffix(".mp4"))
                .ok_or_else(|| format!("{video} is not one of the site's tutorials"))?;
            check(
                hint.poster_url,
                Some(format!("{SITE_VIDEOS}{name}.jpg").as_str()),
            )?;
        }
        Ok(())
    }

    #[test]
    fn parse_duration_matches_all_hint_metadata() -> Result {
        check(parse_duration_secs(TOUR_HINT.duration), 128.0)?;
        for hint in CAPABILITY_HINTS {
            let secs = parse_duration_secs(hint.duration);
            if secs <= 0.0 {
                return Err(format!("expected positive duration for {:?}", hint.topic));
            }
        }
        check(parse_duration_secs("invalid"), 0.0)?;
        Ok(())
    }

    #[test]
    fn session_muted_defaults_to_unmuted_unless_explicitly_saved_true() -> Result {
        check(parse_session_muted(None), false)?;
        check(parse_session_muted(Some("false")), false)?;
        check(parse_session_muted(Some("true")), true)?;
        check(parse_session_muted(Some("1")), false)?;
        Ok(())
    }
}
