use serde_json::Value;

pub(super) const MAX_TABS_PER_SESSION: usize = 12;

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
