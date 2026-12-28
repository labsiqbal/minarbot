//! Harness calls for a turn: the private home, owner approvals, launching the
//! harness, its runtime protocols and the streamed reply.

mod acp;
mod acp_home;
pub(crate) mod approval;
mod background;
mod background_home;
mod claude;
mod codex;
mod execute;
mod home;
mod images;
mod launch;
mod openai;
mod pi;
mod prepare;
mod rpc;
mod run;
mod sessions;
mod stall;
mod steer;
mod usage;

#[cfg(test)]
mod image_tests;
#[cfg(test)]
mod recorded_tests;
#[cfg(test)]
mod tests;

pub(super) use acp::acp_args;
pub(crate) use acp_home::prepare_probe as prepare_acp_probe;
pub(super) use acp_home::{sanitize_opencode_config, sanitize_qwen_settings};
pub use approval::{approve, approve_machine, approve_sandbox_command, inside, ApprovalOutcome};
pub(super) use background_home::prepare_probe as prepare_codex_probe;
pub use home::Home;
pub(super) use rpc::{response as rpc_response, rpc};
pub use run::{run_with_override, FallbackOverride};
pub(crate) use sessions::SESSION_MISSING;
pub use steer::steers;
