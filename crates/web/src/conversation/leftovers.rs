//! A conversation's draft, attachments, unconfirmed message and pending
//! upload live in local storage and outlive the tab. Sending, emptying or
//! confirming removes them; a conversation deleted with a draft in it, here
//! or on another device, would keep it forever. So each is noted with the
//! time it was last saved, and a page load removes what nobody saved for
//! `KEPT_DAYS`. A device whose pairing ended loses the whole site's storage:
//! the server's pairing page sends `Clear-Site-Data` to a browser whose
//! device cookie it no longer admits.

use std::collections::{BTreeMap, HashSet};

use super::local;

thread_local! {
    static NOTED: std::cell::RefCell<HashSet<String>> = Default::default();
    static SWEPT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// When each kept key was last saved, in milliseconds since the epoch.
const INDEX: &str = "minarbot:saved-at";

/// How long saved data stays without being saved again.
const KEPT_DAYS: f64 = 90.0;

/// Saved data per conversation, from `state::storage_key`.
const NAMES: [&str; 7] = [
    "draft",
    "draft-check",
    "attachments",
    "pending",
    "goal-loop",
    "voice-request",
    "mcp-app-send",
];

/// Whether `key` holds saved data of one conversation.
fn conversation_data(key: &str) -> bool {
    if key.starts_with("minarbot:upload:") {
        return true;
    }
    key.strip_prefix("minarbot:installation:")
        .and_then(|rest| rest.split(':').nth(1))
        .is_some_and(|name| NAMES.contains(&name))
}

fn index(store: &web_sys::Storage) -> BTreeMap<String, f64> {
    store
        .get_item(INDEX)
        .ok()
        .flatten()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

fn write(store: &web_sys::Storage, index: &BTreeMap<String, f64>) {
    if let Ok(raw) = serde_json::to_string(index) {
        let _ = store.set_item(INDEX, &raw);
    }
}

/// Notes that `key` was saved now, once per page load.
pub(super) fn noted(key: &str) {
    if !conversation_data(key) || NOTED.with_borrow(|keys| keys.contains(key)) {
        return;
    }
    NOTED.with_borrow_mut(|keys| keys.insert(key.to_owned()));
    if let Some(store) = local() {
        let mut saved = index(&store);
        saved.insert(key.to_owned(), js_sys::Date::now());
        write(&store, &saved);
    }
}

/// The keys of `stored` to remove at `now`, and the index to keep: data
/// saved more than `KEPT_DAYS` ago goes, data that has no time yet starts
/// its time now, and times of removed data are dropped.
fn sweep(
    stored: &[String],
    mut saved: BTreeMap<String, f64>,
    now: f64,
) -> (Vec<String>, BTreeMap<String, f64>) {
    let oldest = now - KEPT_DAYS * 24.0 * 3600.0 * 1000.0;
    let present = stored
        .iter()
        .filter(|key| conversation_data(key))
        .collect::<HashSet<_>>();
    saved.retain(|key, _| present.contains(key));
    let mut old = Vec::new();
    for key in present {
        match saved.get(key) {
            Some(at) if *at < oldest => {
                saved.remove(key);
                old.push(key.clone());
            }
            Some(_) => {}
            None => {
                saved.insert(key.clone(), now);
            }
        }
    }
    old.sort();
    (old, saved)
}

/// Removes conversation data nobody saved for `KEPT_DAYS`, once per page
/// load.
pub(super) fn forget_old() {
    if SWEPT.replace(true) {
        return;
    }
    let Some(store) = local() else {
        return;
    };
    let stored = (0..store.length().unwrap_or_default())
        .filter_map(|index| store.key(index).ok().flatten())
        .collect::<Vec<_>>();
    let (old, saved) = sweep(&stored, index(&store), js_sys::Date::now());
    for key in old {
        let _ = store.remove_item(&key);
    }
    write(&store, &saved);
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: f64 = 24.0 * 3600.0 * 1000.0;

    #[test]
    fn conversation_data_nobody_saved_for_ninety_days_goes() -> Result<(), String> {
        let draft = "minarbot:installation:i1:draft:a1".to_owned();
        let pending = "minarbot:installation:i1:pending:m1:thread:t1".to_owned();
        let upload = "minarbot:upload:/api/threads/t1/files".to_owned();
        let fresh = "minarbot:installation:i1:attachments:channel:c1".to_owned();
        let other = "minarbot:theme".to_owned();
        let now = 200.0 * DAY;
        let saved = BTreeMap::from([
            (draft.clone(), now - 91.0 * DAY),
            (pending.clone(), now - 89.0 * DAY),
            (upload.clone(), now - 120.0 * DAY),
            ("minarbot:installation:i1:draft:gone".to_owned(), 0.0),
        ]);
        let stored = [
            draft.clone(),
            pending.clone(),
            upload.clone(),
            fresh.clone(),
            other,
        ];
        let (old, kept) = sweep(&stored, saved, now);
        if old != [draft, upload] {
            return Err(format!("removed {old:?}"));
        }
        let expected = BTreeMap::from([(fresh, now), (pending, now - 89.0 * DAY)]);
        if kept != expected {
            return Err(format!("kept {kept:?}"));
        }
        Ok(())
    }

    #[test]
    fn only_conversation_data_is_noted() {
        assert!(conversation_data("minarbot:installation:i:draft:a"));
        assert!(conversation_data(
            "minarbot:installation:i:pending:m:thread:t"
        ));
        assert!(conversation_data("minarbot:upload:/api/agents/a/files"));
        assert!(!conversation_data(
            "minarbot:installation:i:answer:x:draft:a"
        ));
        assert!(!conversation_data("minarbot:installation:i:focus:a"));
        assert!(!conversation_data("minarbot:saved-at"));
    }
}
