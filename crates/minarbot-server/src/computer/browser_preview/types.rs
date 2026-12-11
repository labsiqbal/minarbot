use serde_json::Value;

pub(super) const MAX_TABS_PER_SESSION: usize = 12;
pub(super) const VIEWPORT_W: u32 = 1280;
pub(super) const VIEWPORT_H: u32 = 800;
pub(super) const MIN_VIEWPORT_W: u32 = 320;
pub(super) const MAX_VIEWPORT_W: u32 = 2560;
pub(super) const MIN_VIEWPORT_H: u32 = 240;
pub(super) const MAX_VIEWPORT_H: u32 = 1600;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ViewportSize {
    pub(super) width: u32,
    pub(super) height: u32,
}

impl Default for ViewportSize {
    fn default() -> Self {
        Self {
            width: VIEWPORT_W,
            height: VIEWPORT_H,
        }
    }
}

impl ViewportSize {
    pub(super) fn from_cmd(cmd: &Value) -> Option<Self> {
        let w = cmd["width"].as_f64()?.round();
        let h = cmd["height"].as_f64()?.round();
        if !w.is_finite() || !h.is_finite() || w < 1.0 || h < 1.0 {
            return None;
        }
        Some(Self {
            width: (w as u32).clamp(MIN_VIEWPORT_W, MAX_VIEWPORT_W),
            height: (h as u32).clamp(MIN_VIEWPORT_H, MAX_VIEWPORT_H),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct TabEntry {
    pub(super) target_id: String,
    pub(super) session_id: String,
    pub(super) client_key: Option<u64>,
    pub(super) url: String,
    pub(super) title: String,
}

#[derive(Clone, Debug)]
pub(super) struct PendingCreate {
    pub(super) client_key: Option<u64>,
    pub(super) initial_url: Option<String>,
    pub(super) make_active: bool,
    pub(super) used_context: bool,
}

#[derive(Clone, Debug)]
pub(super) struct PendingAttach {
    pub(super) target_id: String,
    pub(super) client_key: Option<u64>,
    pub(super) initial_url: Option<String>,
    pub(super) make_active: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Out {
    Cdp {
        session: Option<String>,
        method: &'static str,
        params: Value,
        track: Track,
    },
    ConfigureAndStart {
        session_id: String,
        target_id: String,
        navigate: Option<String>,
        make_active: bool,
    },
    SwitchActive {
        prev_session: Option<String>,
        next_session: String,
        next_target: String,
    },
    ApplyViewport(ViewportSize),
    Ws(Value),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Track {
    None,
    Create,
    Attach,
    History,
    Screenshot,
}
