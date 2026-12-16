// SPDX-License-Identifier: Apache-2.0
//! Conversations a coding agent had on the computer outside Øphio, such as
//! in a terminal or in the T3 Code desktop app, which the person can carry on
//! from the phone.
//!
//! Øphio never writes into another program's conversation. Carrying one on
//! makes a copy (the agent's own fork), so each program keeps the only writer
//! of its own conversations and neither loses the other's turns. Nothing about
//! the other program's approvals or permissions comes across: the copy runs
//! under the access the person gives it in Øphio.
use crate::{ProjectId, capability::HarnessKind, time::Timestamp};
use serde::{Deserialize, Serialize};

/// Which program held a conversation, as far as the computer can tell.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema, ts_rs::TS,
)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum OutsideSource {
    /// The T3 Code app, known from its own records or its client name.
    T3Code,
    /// The agent's own command in a terminal.
    Terminal,
    /// An editor extension, such as Codex in an editor.
    Editor,
    /// Another app that runs the agent for its person.
    OtherApp,
    Unknown,
}

/// What the other program is doing with a conversation now, when it says.
/// Only T3 Code's records say; a terminal session has no such record.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema, ts_rs::TS,
)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum OutsideStatus {
    Working,
    /// The other program waits for the person, such as for an approval.
    /// It is answered there, never from Øphio.
    WaitingForYou,
    Finished,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema, ts_rs::TS)]
#[ts(export)]
pub struct OutsideConversation {
    /// Only Claude Code and Codex conversations are offered.
    pub harness: HarnessKind,
    /// The agent's own conversation id.
    pub native_session: String,
    pub title: Option<String>,
    /// The folder the conversation worked in on the computer.
    pub cwd: String,
    /// The project whose folder is exactly `cwd`. Carrying on needs one,
    /// since the copy must work in the same folder.
    pub project_id: Option<ProjectId>,
    /// The project whose repository `cwd` is a separate working copy of,
    /// such as one of T3 Code's worktrees, when `project_id` is none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub repository_project_id: Option<ProjectId>,
    pub source: OutsideSource,
    pub branch: Option<String>,
    pub last_activity: Timestamp,
    /// Another program has the conversation open now. Carrying it on is
    /// still allowed, since Øphio works on a copy, but the copy will not
    /// see what that program adds afterwards.
    pub busy: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub status: Option<OutsideStatus>,
    /// A link that opens the conversation in its own app, such as a T3 Code
    /// thread link, when the computer knows one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub open_link: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema, ts_rs::TS)]
#[ts(export)]
pub struct OutsideConversations {
    pub checked_at: Option<Timestamp>,
    /// The latest activity first.
    pub conversations: Vec<OutsideConversation>,
    /// Folders another app on the computer works in, such as T3 Code's
    /// projects, that are not Øphio projects yet. Øphio never adds them by
    /// itself; the person can, with `AddProject`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<OutsideProject>>", optional)]
    pub other_projects: Vec<OutsideProject>,
    /// Why some or all of the list could not be read, in plain words.
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema, ts_rs::TS)]
#[ts(export)]
pub struct OutsideProject {
    pub host_path: String,
    pub name: String,
    pub source: OutsideSource,
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema, ts_rs::TS,
)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum OutsideRole {
    Person,
    Agent,
}

/// One message of an outside conversation's text, without tool calls.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema, ts_rs::TS)]
#[ts(export)]
pub struct OutsideMessage {
    pub role: OutsideRole,
    pub text: String,
    pub at: Option<Timestamp>,
}

/// The last messages of an outside conversation, to read before carrying it
/// on and above the copy's own turns afterwards.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema, ts_rs::TS)]
#[ts(export)]
pub struct OutsidePreview {
    pub conversation: OutsideConversation,
    /// Oldest first, at most the last few dozen.
    pub messages: Vec<OutsideMessage>,
    /// Earlier messages were left out.
    pub truncated: bool,
}

/// Which outside conversation a new chat carries on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema, ts_rs::TS)]
#[ts(export)]
pub struct ContinueOutside {
    pub harness: HarnessKind,
    pub native_session: String,
}

/// Where a chat carried on from, kept on the chat to label its earlier
/// messages.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema, ts_rs::TS)]
#[ts(export)]
pub struct ContinuedFrom {
    pub harness: HarnessKind,
    /// The original conversation, left untouched.
    pub native_session: String,
    pub source: OutsideSource,
    pub title: Option<String>,
    /// When the copy was made. Messages the original gained later are not
    /// part of this chat.
    pub at: Timestamp,
}
