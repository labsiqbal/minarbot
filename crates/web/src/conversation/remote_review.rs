//! Shared owner-review capability resolution for remote conversations.
//!
//! Used by Chief of Staff proposal cards, private-value cards, Computer
//! prompts, and any future owner-decision cards so UI gating and read-only
//! hints stay consistent across paired machines.

use super::Chat;
use crate::shell::{Machine, Machines};
use leptos::prelude::*;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum BlockReason {
    Checking,
    Unavailable,
    Unpaired,
    SharedOnly { name: String },
    AccessOff { name: String },
    Unauthorized { name: String },
    Offline { name: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum ReviewAccess {
    Local,
    RemoteOwner { id: String, name: String },
    Blocked(BlockReason),
}

impl ReviewAccess {
    pub(super) fn resolve(
        remote_id: Option<&str>,
        machines: Option<Result<&[Machine], ()>>,
    ) -> Self {
        let Some(id) = remote_id else {
            return Self::Local;
        };
        let Some(list) = machines else {
            return Self::Blocked(BlockReason::Checking);
        };
        let Ok(list) = list else {
            return Self::Blocked(BlockReason::Unavailable);
        };
        let Some(machine) = list.iter().find(|machine| machine.id == id) else {
            return Self::Blocked(BlockReason::Unpaired);
        };
        let name = machine.name.clone();
        if !machine.same_owner {
            return Self::Blocked(BlockReason::SharedOnly { name });
        }
        if !machine.agent_access {
            return Self::Blocked(BlockReason::AccessOff { name });
        }
        if machine.status == "unauthorized" {
            return Self::Blocked(BlockReason::Unauthorized { name });
        }
        if machine.status != "online" {
            return Self::Blocked(BlockReason::Offline { name });
        }
        Self::RemoteOwner {
            id: machine.id.clone(),
            name,
        }
    }

    pub(super) fn is_local(&self) -> bool {
        matches!(self, Self::Local)
    }

    pub(super) fn remote_owner_id(&self) -> Option<&str> {
        match self {
            Self::RemoteOwner { id, .. } => Some(id.as_str()),
            _ => None,
        }
    }

    pub(super) fn machine_name(&self) -> Option<&str> {
        match self {
            Self::RemoteOwner { name, .. }
            | Self::Blocked(
                BlockReason::SharedOnly { name }
                | BlockReason::AccessOff { name }
                | BlockReason::Unauthorized { name }
                | BlockReason::Offline { name },
            ) => Some(name.as_str()),
            _ => None,
        }
    }

    pub(super) fn can_review_guide_change(&self, tool: &str) -> bool {
        match self {
            Self::Local => true,
            Self::RemoteOwner { .. } => tool != "add_guide_machine",
            Self::Blocked(_) => false,
        }
    }

    pub(super) fn guide_change_hint(&self, tool: &str) -> Option<String> {
        match self {
            Self::Local => None,
            Self::RemoteOwner { name, .. } if tool == "add_guide_machine" => Some(format!(
                "Adding a new machine issues a pairing token and stays on {name}. Review this change on {name}."
            )),
            Self::RemoteOwner { .. } => None,
            Self::Blocked(reason) => Some(match reason {
                BlockReason::Checking => "Checking machine access…".to_owned(),
                BlockReason::Unavailable => {
                    "Could not check machine access. Review this change on the machine running the Chief of Staff.".to_owned()
                }
                BlockReason::Unpaired => {
                    "This machine is no longer paired. Review this change on the machine running the Chief of Staff.".to_owned()
                }
                BlockReason::SharedOnly { name } => format!(
                    "This machine is paired without an owner code. Pair with an owner code in Settings → Machines, or review this change on {name}."
                ),
                BlockReason::AccessOff { name } => format!(
                    "Agent access is turned off on {name}. Turn it on in Settings → Machines on {name}, or review this change on {name}."
                ),
                BlockReason::Unauthorized { name } => format!(
                    "Pairing with {name} was revoked or changed. Pair again with an owner code, or review this change on {name}."
                ),
                BlockReason::Offline { name } => format!(
                    "{name} is offline. Wait for it to reconnect, or review this change on {name}."
                ),
            }),
        }
    }

    pub(super) fn private_input_target(&self) -> Result<String, String> {
        match self {
            Self::Local => Ok("this device".to_owned()),
            Self::RemoteOwner { name, .. } => Ok(name.clone()),
            Self::Blocked(reason) => Err(match reason {
                BlockReason::Checking => "Checking machine access…".to_owned(),
                BlockReason::Unavailable => "Could not check machine access.".to_owned(),
                BlockReason::Unpaired => {
                    "This machine is no longer paired. Answer this private request on the agent’s own machine.".to_owned()
                }
                BlockReason::SharedOnly { name } => format!(
                    "This machine is paired without an owner code. Pair with an owner code in Settings → Machines, or answer this private request on {name}."
                ),
                BlockReason::AccessOff { name } => format!(
                    "Agent access is turned off on {name}. Turn it on in Settings → Machines on {name}, or answer this private request on {name}."
                ),
                BlockReason::Unauthorized { name } => format!(
                    "Pairing with {name} was revoked or changed. Pair again with an owner code, or answer this private request on {name}."
                ),
                BlockReason::Offline { name } => format!(
                    "{name} is offline. Wait for it to reconnect, or answer this private request on {name}."
                ),
            }),
        }
    }

    pub(super) fn computer_request_hint(&self) -> Option<String> {
        if self.is_local() {
            return None;
        }
        let target = self.machine_name().unwrap_or("the agent’s machine");
        Some(format!(
            "Computer desktop control runs on {target} only. Open Minarbot on {target} to take control or answer this Computer request."
        ))
    }
}

pub(super) fn access(chat: Chat) -> Memo<ReviewAccess> {
    let machines = use_context::<ReadSignal<Option<Result<Machines, String>>>>();
    let remote = chat.machine();
    Memo::new(move |_| {
        let Some(id) = remote.as_deref() else {
            return ReviewAccess::Local;
        };
        let Some(signal) = machines else {
            return ReviewAccess::Blocked(BlockReason::Checking);
        };
        signal.with(|state| {
            let slice = state.as_ref().map(|result| {
                result
                    .as_ref()
                    .map(|list| list.machines.as_slice())
                    .map_err(|_| ())
            });
            ReviewAccess::resolve(Some(id), slice)
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn machine(same_owner: bool, agent_access: bool, status: &str) -> Result<Machine, String> {
        serde_json::from_value(serde_json::json!({
            "id": "m1",
            "name": "Workshop",
            "status": status,
            "agents": [],
            "agentAccess": agent_access,
            "sameOwner": same_owner,
        }))
        .map_err(|err| err.to_string())
    }

    #[test]
    fn resolves_owner_paired_and_blocked_states_with_machine_named_hints() -> Result<(), String> {
        let local = ReviewAccess::resolve(None, None);
        assert!(local.can_review_guide_change("create_agent"));
        assert!(local.can_review_guide_change("add_guide_machine"));
        assert_eq!(local.guide_change_hint("create_agent"), None);
        assert_eq!(local.computer_request_hint(), None);

        let owner_list = [machine(true, true, "online")?];
        let owner = ReviewAccess::resolve(Some("m1"), Some(Ok(&owner_list)));
        assert!(owner.can_review_guide_change("create_agent"));
        assert!(owner.can_review_guide_change("repair_host_prerequisite"));
        assert!(!owner.can_review_guide_change("add_guide_machine"));
        assert_eq!(owner.guide_change_hint("create_agent"), None);
        let add_hint = owner
            .guide_change_hint("add_guide_machine")
            .ok_or("expected add_guide_machine hint")?;
        assert!(add_hint.contains("Workshop"));
        assert_eq!(owner.private_input_target().as_deref(), Ok("Workshop"));
        let comp_hint = owner
            .computer_request_hint()
            .ok_or("expected remote computer hint")?;
        assert!(comp_hint.contains("Workshop"));

        let shared_list = [machine(false, true, "online")?];
        let shared = ReviewAccess::resolve(Some("m1"), Some(Ok(&shared_list)));
        assert!(!shared.can_review_guide_change("create_agent"));
        let shared_hint = shared
            .guide_change_hint("create_agent")
            .ok_or("expected shared hint")?;
        assert!(shared_hint.contains("Workshop"));
        assert!(shared_hint.contains("owner code"));
        let shared_priv = shared
            .private_input_target()
            .err()
            .ok_or("expected shared private block")?;
        assert!(shared_priv.contains("Workshop"));
        assert!(shared_priv.contains("owner code"));

        let off_list = [machine(true, false, "online")?];
        let off = ReviewAccess::resolve(Some("m1"), Some(Ok(&off_list)));
        assert!(!off.can_review_guide_change("create_agent"));
        assert!(off
            .guide_change_hint("create_agent")
            .is_some_and(|h| h.contains("Workshop") && h.contains("Agent access is turned off")));

        let revoked_list = [machine(true, true, "unauthorized")?];
        let revoked = ReviewAccess::resolve(Some("m1"), Some(Ok(&revoked_list)));
        assert!(!revoked.can_review_guide_change("create_agent"));
        assert!(revoked
            .guide_change_hint("create_agent")
            .is_some_and(|h| h.contains("Workshop") && h.contains("revoked")));

        let offline_list = [machine(true, true, "offline")?];
        let offline = ReviewAccess::resolve(Some("m1"), Some(Ok(&offline_list)));
        assert!(!offline.can_review_guide_change("create_agent"));
        assert!(offline
            .guide_change_hint("create_agent")
            .is_some_and(|h| h.contains("Workshop") && h.contains("offline")));

        Ok(())
    }
}
