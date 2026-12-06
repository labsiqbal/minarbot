//! Read aloud: **Listen** on a reply speaks it with the local voice chosen
//! in Settings > General, one short utterance after another.

use super::*;
use crate::speech;
use leptos::leptos_dom::helpers::{set_timeout_with_handle, TimeoutHandle};
use std::{
    cell::{Cell, RefCell},
    rc::{Rc, Weak},
};
use wasm_bindgen::JsValue;
use web_sys::SpeechSynthesisUtterance;

/// How long an utterance may stay silent before Minarbot gives up on it.
const SILENCE: Duration = Duration::from_secs(30);

// Engines and the voices they list may throw, as stand-in engines do:
// these calls report that instead of aborting the client.
#[wasm_bindgen]
extern "C" {
    /// `window.speechSynthesis`.
    type Engine;
    #[wasm_bindgen(method, catch)]
    fn cancel(this: &Engine) -> Result<(), JsValue>;
    #[wasm_bindgen(method, catch)]
    fn speak(this: &Engine, utterance: &SpeechSynthesisUtterance) -> Result<(), JsValue>;
    #[wasm_bindgen(method, catch, js_name = getVoices)]
    fn voices(this: &Engine) -> Result<js_sys::Array, JsValue>;
}

/// The voice field `name` of a listed voice, as a string.
fn field(voice: &JsValue, name: &str) -> Result<String, JsValue> {
    Ok(js_sys::Reflect::get(voice, &name.into())?
        .as_string()
        .unwrap_or_default())
}

/// The engine's voices with their local flag and [`speech::voice_key`].
fn voices(engine: &Engine) -> Result<Vec<(JsValue, JsValue, String)>, JsValue> {
    engine
        .voices()?
        .iter()
        .map(|voice| {
            let local = js_sys::Reflect::get(&voice, &"localService".into())?;
            let key = speech::voice_key(
                &field(&voice, "voiceURI")?,
                &field(&voice, "name")?,
                &field(&voice, "lang")?,
            );
            Ok((voice, local, key))
        })
        .collect()
}

#[derive(Clone, Default, PartialEq)]
struct Snapshot {
    owner: String,
    playing: bool,
    error: String,
}

/// One answer being read: its utterances and the stop generation it
/// belongs to, so callbacks from a stopped reading do nothing.
struct Reading {
    generation: u64,
    owner: String,
    selected: String,
    chunks: Vec<String>,
    index: Cell<usize>,
}

type Handlers = (
    SpeechSynthesisUtterance,
    Closure<dyn Fn()>,
    Closure<dyn Fn()>,
);

type Listener = Box<dyn Fn(&Snapshot)>;

/// Speaks one answer at a time and reports who is playing and any error.
struct Player {
    engine: Engine,
    state: RefCell<Snapshot>,
    generation: Cell<u64>,
    timer: Cell<Option<TimeoutHandle>>,
    utterance: RefCell<Option<Handlers>>,
    listener: RefCell<Option<Listener>>,
}

impl Player {
    fn snapshot(&self) -> Snapshot {
        self.state.borrow().clone()
    }

    fn publish(&self, next: Snapshot) {
        *self.state.borrow_mut() = next.clone();
        if let Some(listener) = self.listener.borrow().as_ref() {
            listener(&next);
        }
    }

    /// Stops any reading, or only `owner`'s. `false` when the engine could
    /// not be stopped or `owner` is not the one playing.
    fn stop(&self, owner: Option<&str>) -> bool {
        if owner.is_some_and(|owner| self.state.borrow().owner != owner) {
            return false;
        }
        // Invalidate callbacks before cancel: some engines dispatch
        // cancellation synchronously.
        self.generation.set(self.generation.get() + 1);
        if let Some(timer) = self.timer.take() {
            timer.clear();
        }
        if self.engine.cancel().is_err() {
            let mut state = self.snapshot();
            state.error = "Voice could not be stopped. Try Stop again or close this tab.".into();
            self.publish(state);
            return false;
        }
        self.publish(Snapshot::default());
        true
    }

    fn fail(&self, reading: &Reading, message: &str) {
        if self.generation.get() != reading.generation || !self.stop(None) {
            return;
        }
        self.publish(Snapshot {
            owner: reading.owner.clone(),
            playing: false,
            error: message.into(),
        });
    }

    fn play(self: &Rc<Self>, owner: &str, text: &str, selected: &str) {
        if !self.stop(None) {
            return;
        }
        let reading = Rc::new(Reading {
            generation: self.generation.get(),
            owner: owner.into(),
            selected: selected.into(),
            chunks: speech::chunks(text).unwrap_or_default(),
            index: Cell::new(0),
        });
        if reading.chunks.is_empty() {
            self.fail(&reading, "Answer is empty or too long to read.");
            return;
        }
        self.next(&reading);
    }

    fn next(self: &Rc<Self>, reading: &Rc<Reading>) {
        if self.generation.get() != reading.generation {
            return;
        }
        if let Some(timer) = self.timer.take() {
            timer.clear();
        }
        let index = reading.index.get();
        let Some(chunk) = reading.chunks.get(index) else {
            self.publish(Snapshot::default());
            return;
        };
        if let Err(message) = self.speak(reading, chunk) {
            self.fail(reading, message);
        }
    }

    fn speak(self: &Rc<Self>, reading: &Rc<Reading>, chunk: &str) -> Result<(), &'static str> {
        const UNAVAILABLE: &str = "Speech playback unavailable. Check device audio and try again.";
        let voice = voices(&self.engine)
            .map_err(|_| UNAVAILABLE)?
            .into_iter()
            .find(|(_, local, key)| *local == JsValue::TRUE && *key == reading.selected)
            .map(|(voice, _, _)| voice)
            .ok_or("Local voice unavailable. Pick a voice in Settings > Appearance.")?;
        let utterance = SpeechSynthesisUtterance::new_with_text(chunk).map_err(|_| UNAVAILABLE)?;
        reading.index.set(reading.index.get() + 1);
        let lang = js_sys::Reflect::get(&voice, &"lang".into()).map_err(|_| UNAVAILABLE)?;
        for (name, value) in [("voice", voice), ("lang", lang), ("rate", 1.into())] {
            js_sys::Reflect::set(&utterance, &name.into(), &value).map_err(|_| UNAVAILABLE)?;
        }
        let settled = Rc::new(Cell::new(false));
        let handler = |error: bool| {
            let (player, reading, settled) =
                (Rc::downgrade(self), reading.clone(), settled.clone());
            Closure::<dyn Fn()>::new(move || {
                let Some(player) = player.upgrade() else {
                    return;
                };
                if settled.replace(true) {
                    return;
                }
                if error {
                    player.fail(
                        &reading,
                        "Reading stopped. Check device audio and try again.",
                    );
                } else {
                    player.next(&reading);
                }
            })
        };
        let (end, error) = (handler(false), handler(true));
        utterance.set_onend(Some(end.as_ref().unchecked_ref()));
        utterance.set_onerror(Some(error.as_ref().unchecked_ref()));
        self.replace(Some((utterance.clone(), end, error)));
        let (player, silent) = (Rc::downgrade(self), reading.clone());
        self.timer.set(
            set_timeout_with_handle(
                move || {
                    if let Some(player) = player.upgrade() {
                        player.fail(
                            &silent,
                            "Voice did not respond. Check device audio and try again.",
                        );
                    }
                },
                SILENCE,
            )
            .ok(),
        );
        self.publish(Snapshot {
            owner: reading.owner.clone(),
            playing: true,
            error: String::new(),
        });
        self.engine.speak(&utterance).map_err(|_| UNAVAILABLE)
    }

    /// Keeps the handlers of the utterance being spoken alive. A replaced
    /// utterance loses its handlers first, so a late event from a stopped
    /// one never calls a dropped closure.
    fn replace(&self, next: Option<Handlers>) {
        let previous = self.utterance.replace(next);
        if let Some((utterance, _, _)) = &previous {
            utterance.set_onend(None);
            utterance.set_onerror(None);
        }
    }
}

/// The conversation's read aloud engine, shared by every **Listen** button.
pub(super) struct Playback {
    player: Rc<Player>,
    state: RwSignal<(bool, String, bool, String)>,
    preference: RefCell<Option<(bool, String)>>,
}

impl Playback {
    fn enabled(&self) -> bool {
        self.preference
            .borrow()
            .as_ref()
            .is_some_and(|value| value.0)
    }

    fn report(&self) {
        let state = self.player.snapshot();
        self.state
            .try_set((self.enabled(), state.owner, state.playing, state.error));
    }

    /// Reads `text` for `owner`, or stops it when `owner` is playing.
    pub(super) fn play(&self, owner: &str, text: &str) {
        let active = self.player.snapshot();
        if active.owner == owner && active.playing {
            self.player.stop(Some(owner));
            return;
        }
        let Some((true, selected)) = self.preference.borrow().clone() else {
            return;
        };
        let error = match voices(&self.player.engine) {
            Ok(voices)
                if voices
                    .iter()
                    .any(|(_, local, key)| local.is_truthy() && *key == selected) =>
            {
                return self.player.play(owner, text, &selected);
            }
            Ok(_) => "Pick a voice in Settings > General.",
            Err(_) => "Voice unavailable. Pick a voice in Settings > General.",
        };
        self.state
            .try_set((true, owner.into(), false, error.into()));
    }

    pub(super) fn stop(&self, owner: &str) {
        self.player.stop(Some(owner));
    }
}

#[derive(Clone, Copy)]
pub(super) struct Voice {
    pub(super) engine: StoredValue<Rc<Playback>, LocalStorage>,
    /// Read aloud on, the playing answer's id, whether it plays, and its
    /// error.
    pub(super) state: RwSignal<(bool, String, bool, String)>,
}

/// Provides [`Voice`] to the conversation's **Listen** buttons when the
/// browser can speak.
pub(super) fn playback() {
    let window = window();
    let speaks = ["speechSynthesis", "SpeechSynthesisUtterance"]
        .iter()
        .all(|name| js_sys::Reflect::has(&window, &(*name).into()).unwrap_or(false));
    let Some(engine) = speaks
        .then(|| js_sys::Reflect::get(&window, &"speechSynthesis".into()).ok())
        .flatten()
        .filter(|engine| !engine.is_null() && !engine.is_undefined())
        .map(JsCast::unchecked_into::<Engine>)
    else {
        return;
    };
    let state = RwSignal::new((false, String::new(), false, String::new()));
    let player = Rc::new(Player {
        engine,
        state: RefCell::default(),
        generation: Cell::new(0),
        timer: Cell::new(None),
        utterance: RefCell::new(None),
        listener: RefCell::new(None),
    });
    let playback = Rc::new(Playback {
        player: player.clone(),
        state,
        preference: RefCell::new(speech::preference()),
    });
    let weak: Weak<Playback> = Rc::downgrade(&playback);
    *player.listener.borrow_mut() = Some(Box::new(move |_| {
        if let Some(playback) = weak.upgrade() {
            playback.report();
        }
    }));
    // The switch or the voice changed: stop reading and show the new state.
    let sync = Rc::downgrade(&playback);
    let refresh = move || {
        let Some(playback) = sync.upgrade() else {
            return;
        };
        let next = speech::preference();
        if *playback.preference.borrow() == next {
            return;
        }
        *playback.preference.borrow_mut() = next;
        playback.player.stop(None);
        playback.report();
    };
    // Settings > General in this tab, open over the conversation.
    let saved = window_event_listener(leptos::ev::Custom::<web_sys::Event>::new(speech::SAVED), {
        let refresh = refresh.clone();
        move |_| refresh()
    });
    // Another tab.
    let storage = window_event_listener(leptos::ev::storage, move |event| {
        if event
            .key()
            .is_some_and(|key| key != speech::ENABLED && key != speech::VOICE)
        {
            return;
        }
        if let Ok(storage) = window.local_storage() {
            if event.storage_area() != storage {
                return;
            }
        }
        refresh();
    });
    let hide = Rc::downgrade(&player);
    let pagehide = window_event_listener(leptos::ev::pagehide, move |_| {
        if let Some(player) = hide.upgrade() {
            player.stop(None);
        }
    });
    playback.report();
    let engine = StoredValue::new_local(playback);
    provide_context(Voice { engine, state });
    on_cleanup(move || {
        saved.remove();
        storage.remove();
        pagehide.remove();
        engine.try_with_value(|playback| {
            let player = &playback.player;
            // Stop without reporting: a write here would rerun disposed views.
            player.listener.replace(None);
            player.stop(None);
            player.replace(None);
        });
    });
}
