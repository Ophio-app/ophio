// SPDX-License-Identifier: Apache-2.0
//! How the person likes agents to work with them, in every task on the
//! computer.
use crate::{capability::HarnessKind, model::LaunchPolicy};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema, ts_rs::TS)]
#[ts(export)]
pub struct AgentPreferences {
    /// Agents may ask them questions. Off, agents make the best choice they
    /// can, say what they chose, and ask only when they truly can't choose.
    pub questions: bool,
    /// The launch flags work starts with when nobody chose them, such as
    /// work an agent starts: at most one for each agent. The person's phone
    /// sets them from its launch defaults. An agent without one starts
    /// without flags, as before. Advertised as `launch_defaults_v1`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<LaunchDefault>>", optional)]
    pub launch_defaults: Vec<LaunchDefault>,
    /// Øphio may point out to a chat's agent that the person keeps asking
    /// for the same kind of thing, so it can offer to schedule it, and a
    /// finished task's Receipt may say so. On unless the person turns it
    /// off; absent from older computers, which never offer. Advertised as
    /// [`REPEAT_OFFERS_FEATURE`].
    #[serde(default = "on")]
    #[ts(as = "Option<bool>", optional)]
    pub repeat_offers: bool,
    /// When work a chat started finishes, the chat's agent reports back in
    /// the chat, read-only, with what each task came to, and the chat shows
    /// its pictures and what it waits on. Off, the chat gets only its one
    /// line per task, as before. On unless the person turns it off; absent
    /// from older computers, which never report. Advertised as
    /// [`CHAT_REPORTS_FEATURE`].
    #[serde(default = "on")]
    #[ts(as = "Option<bool>", optional)]
    pub chat_reports: bool,
    #[schemars(range(max = crate::MAX_SAFE_INTEGER))]
    pub revision: u64,
}

/// The feature string a computer advertises that notices repeated requests
/// and takes `SetRepeatOffers`.
pub const REPEAT_OFFERS_FEATURE: &str = "repeat_offers_v1";

/// The feature string a computer advertises that reports back in a chat
/// on the work it started and takes `SetChatReports`.
pub const CHAT_REPORTS_FEATURE: &str = "chat_reports_v1";

fn on() -> bool {
    true
}

/// The launch flags an agent starts with by default.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema, ts_rs::TS,
)]
#[ts(export)]
pub struct LaunchDefault {
    pub harness: HarnessKind,
    pub policy: LaunchPolicy,
}

impl Default for AgentPreferences {
    fn default() -> Self {
        Self {
            questions: true,
            launch_defaults: Vec::new(),
            repeat_offers: true,
            chat_reports: true,
            revision: 0,
        }
    }
}
