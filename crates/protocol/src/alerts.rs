// SPDX-License-Identifier: Apache-2.0
//! The alerts connection: what a phone's background watcher needs to raise
//! and clear notifications while the app's screen is closed, and nothing else.
//!
//! The watcher signs in on its own connection (`/v1/alerts`), sends
//! [`AlertClientFrame::Watch`], and receives [`AlertServerFrame::Open`]: every
//! alert still open for the device, oldest first. After that it receives each
//! new alert and each one answered anywhere. Every reconnect starts with a
//! fresh `Open`, so the open list is the resume point: an alert raised and
//! answered while the phone was unreachable is never shown, and one still
//! open arrives once, oldest first. The phone remembers which ones it has
//! already shown.
//!
//! The computer keeps the connection alive with WebSocket pings, so the phone
//! sets no timers of its own; it only answers.
//!
//! A device sees an alert only when it may see the attention item today.
//! Alerts carry no task text beyond the title, and no screen or terminal data;
//! a headline is the companion's own words, never an agent's. The one
//! exception is a question the agent asked the person: the owner asked to
//! read and answer it from the notification, so its words and choices come
//! along, cut to length. A secret question never does.
//!
//! The phone answers on its own short control connection with the same
//! `ResolveApproval` command the app sends, so the computer applies all its
//! usual checks; this connection stays receive-only.
use crate::{
    ApprovalId, AttentionId, ProjectId, TaskId, capability::HarnessKind, model::AttentionKind,
    time::Timestamp,
};
use serde::{Deserialize, Serialize};

/// The most alerts `Open` lists; older open ones are left out.
pub const MAX_OPEN_ALERTS: usize = 200;
/// Longest project name or task title an alert carries, in characters.
pub const MAX_ALERT_TEXT: usize = 200;
/// The most alerts `Watch` names as showing.
pub const MAX_SHOWING: usize = 256;
/// Longest question an alert carries, in characters.
pub const MAX_ALERT_QUESTION: usize = 1000;
/// The most choices an alert's question offers.
pub const MAX_ALERT_CHOICES: usize = 8;
/// Longest choice an alert's question offers, in characters. A longer one
/// leaves the choices off: the person answers in words or opens the app.
pub const MAX_ALERT_CHOICE: usize = 60;
/// The computer takes [`AlertClientFrame::Received`]: the phone says which
/// alerts reached it, so the computer knows within seconds when one didn't.
/// Named in [`AlertServerFrame::Open`]'s `features`.
pub const RECEIPTS_FEATURE: &str = "alert_receipts_v1";
/// The computer can push alerts to a push server the person chose while the
/// phone can't reach it, and takes [`AlertClientFrame::Push`] and
/// [`AlertClientFrame::PushOff`]. Named in [`AlertServerFrame::Open`]'s
/// `features`, whether or not pushing is on there: `push_key` says that.
pub const PUSH_FEATURE: &str = "alert_push_v1";
/// The computer offers this and the phone echoes it in `Watch` if it can
/// read Antigravity in both the alert and any nested agent update. A phone
/// that can't would discard the whole open list, including unrelated alerts.
pub const ANTIGRAVITY_FEATURE: &str = "alert_antigravity_v1";
/// Longest push address a phone may name, in bytes.
pub const MAX_PUSH_ENDPOINT: usize = 2048;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema, ts_rs::TS)]
#[serde(tag = "type", rename_all = "snake_case")]
#[ts(export)]
pub enum AlertClientFrame {
    /// Start watching. Sent once, first. `showing` names the alerts from this
    /// computer the phone still shows or keeps to show, at most
    /// [`MAX_SHOWING`]. The first open list names each no longer open, which
    /// it cannot otherwise say of those it leaves out when full. Older phones
    /// send none.
    Watch {
        #[serde(default)]
        showing: Vec<AttentionId>,
        /// The phone understands [`Alert::quiet`]. Older phones aren't sent
        /// quiet alerts at all.
        #[serde(default)]
        quiet: bool,
        /// The phone understands [`Alert::report`]. Older phones aren't sent
        /// report alerts at all.
        #[serde(default)]
        reports: bool,
        /// The phone understands [`Alert::sign_in`]. Older phones aren't
        /// sent sign-in alerts at all.
        #[serde(default)]
        sign_in: bool,
        /// The phone understands [`Alert::new_version`]. Older phones aren't
        /// sent new-version alerts at all.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        new_version: bool,
        /// The phone understands agent-update notices and their Settings target.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        agent_updates: bool,
        /// The phone chooses by [`Alert::alert_type`] and
        /// [`Alert::project_tier`] itself: alerts the person turned off on
        /// every phone aren't marked quiet for it, as the phone keeps that
        /// choice. Older phones send false.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        types: bool,
        /// Alerts handled on this phone while it couldn't say so, at most
        /// [`MAX_SHOWING`]: the computer records them as [`Handled`] does.
        ///
        /// [`Handled`]: AlertClientFrame::Handled
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        handled: Vec<AttentionId>,
        /// Optional alerts features the phone understands.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        features: Vec<String>,
    },
    /// The person handled these alerts' notifications on this phone:
    /// swiped them away, opened them, or saw the items on screen. Sent
    /// only to a computer whose open list said `handled`, at most
    /// [`MAX_SHOWING`] at once.
    Handled { attention_ids: Vec<AttentionId> },
    /// These alerts reached the phone, from `Open` or `Raised`, whether it
    /// showed them or not, at most [`MAX_SHOWING`] at once. A computer that
    /// hears nothing for one within seconds treats the phone as away and
    /// pushes it. Sent only to a computer whose open list names
    /// [`RECEIPTS_FEATURE`].
    Received { attention_ids: Vec<AttentionId> },
    /// Push alerts to this phone while it can't reach the computer. Sent
    /// only to a computer whose open list names [`PUSH_FEATURE`] and a
    /// `push_key`, after that list; the computer answers
    /// [`AlertServerFrame::Push`] or [`AlertServerFrame::PushStopped`].
    /// Replaces any earlier registration from this device.
    Push { push: PushRegistration },
    /// Stop pushing alerts to this phone and forget its registration.
    PushOff,
}

/// Where a computer pushes alerts to one phone: a Web Push address (RFC
/// 8030) the phone's push app gave it for this computer, and the keys alerts
/// are locked for (RFC 8291). The push server sees only sealed alerts of one
/// fixed size.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema, ts_rs::TS)]
#[serde(deny_unknown_fields)]
#[ts(export)]
pub struct PushRegistration {
    /// The push address, https, at most [`MAX_PUSH_ENDPOINT`] bytes.
    /// Anyone who has it can wake the phone, so it is kept like a secret.
    pub endpoint: String,
    /// The phone's P-256 public key for this computer, uncompressed and
    /// base64url: alerts are sealed for it.
    pub key: String,
    /// The 16-byte authentication secret for that key, base64url.
    pub auth: String,
}
impl std::fmt::Debug for PushRegistration {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PushRegistration(..)")
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema, ts_rs::TS)]
#[serde(tag = "type", rename_all = "snake_case")]
#[ts(export)]
pub enum AlertServerFrame {
    /// Every alert open for this device, oldest first, at most
    /// [`MAX_OPEN_ALERTS`] of the newest. Replaces any earlier list. The
    /// first after `Watch` also names, in `gone`, those the phone said it
    /// shows that are no longer open, so it settles both at once before
    /// raising any it kept.
    Open {
        alerts: Vec<Alert>,
        now: Timestamp,
        #[serde(default)]
        gone: Vec<AttentionId>,
        /// The computer takes [`AlertClientFrame::Handled`]. Older
        /// computers say nothing, and close a connection that sends it.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        handled: bool,
        /// Optional alerts features this computer takes, such as
        /// [`RECEIPTS_FEATURE`] and [`PUSH_FEATURE`]. Older computers name
        /// none, and close a connection that sends their frames.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        features: Vec<String>,
        /// With [`PUSH_FEATURE`]: the computer's VAPID public key (RFC
        /// 8292, uncompressed P-256, base64url), which the phone gives its
        /// push app when it asks for an address for this computer. Absent
        /// while pushing is off on this computer.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        push_key: Option<String>,
    },
    /// A new alert.
    Raised { alert: Box<Alert> },
    /// An alert answered, dismissed or closed anywhere.
    Resolved { attention_id: AttentionId },
    /// One of the person's devices handled this alert's notification: it
    /// goes from this one too, and isn't raised again. Sent only to a phone
    /// whose `Watch` said `types`.
    Handled { attention_id: AttentionId },
    /// The computer will push alerts to this phone while it can't reach the
    /// computer, signed with this Ed25519 public key (base64url), which the
    /// phone keeps to check each pushed alert. Answers
    /// [`AlertClientFrame::Push`].
    Push { signer: String },
    /// The computer can't push alerts to this phone, so it shouldn't count
    /// on them: it shows that alerts are paused while the computer is out of
    /// reach. Answers [`AlertClientFrame::Push`] instead of
    /// [`AlertServerFrame::Push`], or comes later when pushing stopped
    /// working. Sent only to a phone that sent `Push`.
    PushStopped { reason: PushStop },
}

/// Why a computer can't push alerts to a phone.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema, ts_rs::TS,
)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum PushStop {
    /// The push server no longer knows the phone's address: the phone asks
    /// its push app for a new one, then offers that.
    Gone,
    /// The push server keeps refusing the computer's alerts.
    Refused,
    /// The computer couldn't reach the push server for as long as an alert
    /// is worth pushing. Offered again, the address is tried again.
    Unreachable,
    /// The computer won't send to this address: it isn't a public https
    /// address, or isn't on the computer owner's list of push servers.
    NotAllowed,
    /// Pushing is off on this computer.
    Off,
    /// A reason from a newer computer.
    #[serde(other)]
    Other,
}

/// One attention item as a notification needs it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema, ts_rs::TS)]
#[ts(export)]
pub struct Alert {
    pub attention_id: AttentionId,
    pub kind: AttentionKind,
    pub project_id: ProjectId,
    pub project: String,
    pub task_id: TaskId,
    pub task: String,
    /// The task's agent, for "Question from <agent>".
    pub harness: HarnessKind,
    pub created_at: Timestamp,
    /// The companion's own heading for an outcome that isn't the task's,
    /// such as "PR #12 merged" or "Found 4, filed #160 to #163", shown in
    /// place of the kind's usual heading. Older computers send none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub headline: Option<String>,
    /// The question the agent is waiting on, when it asked one the phone can
    /// answer from its notification. Older computers send none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub question: Option<AlertQuestion>,
    /// What the alert is about, for the person's notification settings.
    /// Older computers send none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub topic: Option<crate::notifications::AlertTopic>,
    /// The person turned alerts like this off, or the item alerts as part
    /// of something larger (`AttentionItem::quiet`): the phone counts it as
    /// raised and shows nothing, so turning them back on raises only new
    /// ones. Sent only to a phone whose `Watch` said `quiet`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub quiet: bool,
    /// The person wants one alert for the project: once a second would
    /// show, the phone folds them into one that counts them.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub bundle: bool,
    /// The problem report the alert is about. Its `project_id` and `task_id`
    /// are then the nil id and its `project` and `task` empty. Sent only to a
    /// phone whose `Watch` said `reports`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub report: Option<Box<crate::reports::ReportAlert>>,
    /// The agent on the computer that isn't signed in. Its `project_id` and
    /// `task_id` are then the nil id and its `project` and `task` empty.
    /// Sent only to a phone whose `Watch` said `sign_in`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub sign_in: Option<Box<SignInAlert>>,
    /// A newer Øphio out for the computer. Its `project_id` and `task_id`
    /// are then the nil id and its `project` and `task` empty. Sent only to
    /// a phone whose `Watch` said `new_version`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub new_version: Option<Box<NewVersionAlert>>,
    /// Agent release/model news; sent only when Watch advertises agent_updates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub agent_update: Option<Box<crate::agent_updates::AgentUpdateNotice>>,
    /// Only sent when Watch advertises `schedule_digest_v1`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub schedule_digest: Option<Box<ScheduleDigestAlert>>,
    /// Held for the morning schedule digest, and so sent quiet. Unlike
    /// another quiet alert, the phone doesn't count it as raised: if the
    /// computer lets it go before the digest (the person turned grouping
    /// off), it comes again under the same id, no longer held, and rises
    /// then. Only set for a phone whose `Watch` advertises
    /// `schedule_digest_v1`; any other phone was never told it was held.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub schedule_digest_held: bool,
    /// What the notification is about, in the types the person chooses
    /// by. Older computers send none; the phone then works it out. A type
    /// newer than this phone reads as none, so the rest of the list still
    /// arrives.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "newer_is_none"
    )]
    #[ts(optional)]
    pub alert_type: Option<crate::notifications::AlertType>,
    /// The project's own choice for this type, over the phone's: `Off`
    /// when the project is muted. One newer than this phone reads as none.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "newer_is_none"
    )]
    #[ts(optional)]
    pub project_tier: Option<crate::notifications::Tier>,
    /// The person asked to be told when this task is done, so its finish,
    /// failure or reply alerts whatever the phone's choice.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub follow: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema, ts_rs::TS)]
#[ts(export)]
pub struct ScheduleDigestAlert {
    pub runs: u32,
    pub needs_you: u32,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub daytime: bool,
}

impl ScheduleDigestAlert {
    pub fn title(&self) -> &'static str {
        if self.daytime {
            "Schedule digest"
        } else {
            "Morning schedule digest"
        }
    }

    pub fn summary_line(&self) -> String {
        let Self {
            runs,
            needs_you,
            daytime,
        } = *self;
        let count = match (daytime, runs) {
            (true, 1) => "1 scheduled run".into(),
            (true, _) => format!("{runs} scheduled runs"),
            (false, _) => format!("{runs} ran overnight"),
        };
        match needs_you {
            0 => count,
            1 => format!("{count}, 1 needs you"),
            _ => format!("{count}, {needs_you} need you"),
        }
    }
}

/// An agent that isn't signed in on the computer, as its notification
/// names it: "Claude isn't signed in on Studio", with Sign in again.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema, ts_rs::TS)]
#[ts(export)]
pub struct SignInAlert {
    /// The account to sign in again, `claude` or `codex`.
    pub account_id: String,
    /// Its short name, such as "Claude".
    pub service: String,
}

/// A newer Øphio out for the computer, as its notification names it:
/// "Øphio 0.3.0 is available", which opens Settings › Versions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema, ts_rs::TS)]
#[ts(export)]
pub struct NewVersionAlert {
    /// The version, such as `0.3.0`.
    pub version: String,
}

/// An agent's question as a notification shows it, answered with
/// `ResolveApproval { approval_id, decision: Answer }`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema, ts_rs::TS)]
#[ts(export)]
pub struct AlertQuestion {
    pub approval_id: ApprovalId,
    /// The approval's revision, sent back as the command's expected one.
    pub revision: u32,
    /// The question, at most [`MAX_ALERT_QUESTION`] characters.
    pub text: String,
    /// The question exactly as asked, to answer by; none when it was asked in
    /// words only, so the answer is words only too.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub asked: Option<String>,
    /// Option labels to answer with, at most [`MAX_ALERT_CHOICES`] of
    /// [`MAX_ALERT_CHOICE`] characters, in the order offered. The person may
    /// always answer in their own words instead.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<String>>", optional)]
    pub choices: Vec<String>,
}

impl AttentionKind {
    /// Whether a background watcher raises a notification for this kind. A
    /// connection problem is the app's own state, not a task's.
    pub fn alerts(self) -> bool {
        !matches!(self, AttentionKind::ConnectionIssue)
    }
}

/// A value only a newer computer would send, read as none rather than
/// refusing the whole frame it came in.
pub(crate) fn newer_is_none<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::de::DeserializeOwned,
{
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(value.and_then(|v| serde_json::from_value(v).ok()))
}

/// `text` cut to [`MAX_ALERT_TEXT`] characters.
pub fn alert_text(text: &str) -> String {
    cut(text, MAX_ALERT_TEXT)
}

/// `text` cut to `most` characters, marked when cut.
pub fn cut(text: &str, most: usize) -> String {
    match text.char_indices().nth(most) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_owned(),
    }
}

#[cfg(test)]
#[test]
fn digest_summary_counts_only_what_needs_the_person() {
    for (needs_you, line) in [
        (0, "3 ran overnight"),
        (1, "3 ran overnight, 1 needs you"),
        (2, "3 ran overnight, 2 need you"),
    ] {
        assert_eq!(
            ScheduleDigestAlert {
                runs: 3,
                needs_you,
                daytime: false
            }
            .summary_line(),
            line
        );
    }
    let daytime = ScheduleDigestAlert {
        runs: 3,
        needs_you: 1,
        daytime: true,
    };
    assert_eq!(daytime.title(), "Schedule digest");
    assert_eq!(daytime.summary_line(), "3 scheduled runs, 1 needs you");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_round_trip_with_their_wire_names() {
        // As older phones send it, naming none showing.
        let watch: AlertClientFrame = serde_json::from_str(r#"{"type":"watch"}"#).unwrap();
        assert_eq!(
            watch,
            AlertClientFrame::Watch {
                showing: vec![],
                quiet: false,
                reports: false,
                sign_in: false,
                new_version: false,
                agent_updates: false,
                types: false,
                handled: vec![],
                features: vec![],
            }
        );
        let id = AttentionId::new();
        let watch = AlertClientFrame::Watch {
            showing: vec![id],
            quiet: true,
            reports: false,
            sign_in: true,
            new_version: false,
            agent_updates: false,
            types: false,
            handled: vec![],
            features: vec![],
        };
        let text = serde_json::to_string(&watch).unwrap();
        assert_eq!(
            text,
            format!(
                r#"{{"type":"watch","showing":["{}"],"quiet":true,"reports":false,"sign_in":true}}"#,
                id.as_uuid()
            )
        );
        let handled = AlertClientFrame::Handled {
            attention_ids: vec![id],
        };
        let text = serde_json::to_string(&handled).unwrap();
        assert!(text.starts_with(r#"{"type":"handled","attention_ids":["#));
        let resolved = AlertServerFrame::Resolved {
            attention_id: AttentionId::new(),
        };
        let text = serde_json::to_string(&resolved).unwrap();
        assert!(text.starts_with(r#"{"type":"resolved""#));
        assert_eq!(
            serde_json::from_str::<AlertServerFrame>(&text).unwrap(),
            resolved
        );
    }

    #[test]
    fn receipt_and_push_frames_have_their_wire_names() {
        let id = AttentionId::new();
        let received = AlertClientFrame::Received {
            attention_ids: vec![id],
        };
        let text = serde_json::to_string(&received).unwrap();
        assert!(text.starts_with(r#"{"type":"received","attention_ids":["#));
        let push = AlertClientFrame::Push {
            push: PushRegistration {
                endpoint: "https://push.example.test/up1".into(),
                key: "k".into(),
                auth: "a".into(),
            },
        };
        let text = serde_json::to_string(&push).unwrap();
        assert!(text.starts_with(r#"{"type":"push","push":{"endpoint":"#));
        assert_eq!(
            serde_json::from_str::<AlertClientFrame>(&text).unwrap(),
            push
        );
        // The address, which wakes the phone, never reaches a log.
        assert!(!format!("{push:?}").contains("example"));
        let off = serde_json::to_string(&AlertClientFrame::PushOff).unwrap();
        assert_eq!(off, r#"{"type":"push_off"}"#);
        let reply = AlertServerFrame::Push { signer: "p".into() };
        assert_eq!(
            serde_json::to_string(&reply).unwrap(),
            r#"{"type":"push","signer":"p"}"#
        );
        let stopped = AlertServerFrame::PushStopped {
            reason: PushStop::NotAllowed,
        };
        assert_eq!(
            serde_json::to_string(&stopped).unwrap(),
            r#"{"type":"push_stopped","reason":"not_allowed"}"#
        );
        // A reason this phone doesn't know still stops the pushes.
        let newer = r#"{"type":"push_stopped","reason":"something_new"}"#;
        assert_eq!(
            serde_json::from_str::<AlertServerFrame>(newer).unwrap(),
            AlertServerFrame::PushStopped {
                reason: PushStop::Other
            }
        );
        // An older computer's list names no features; a newer one's does.
        let open = serde_json::json!({ "type": "open", "alerts": [], "now": 2 });
        let AlertServerFrame::Open { features, .. } = serde_json::from_value(open).unwrap() else {
            panic!("an open list")
        };
        assert!(features.is_empty());
        let open = AlertServerFrame::Open {
            alerts: vec![],
            now: Timestamp(2),
            gone: vec![],
            handled: true,
            features: vec![RECEIPTS_FEATURE.into(), PUSH_FEATURE.into()],
            push_key: Some("v".into()),
        };
        let text = serde_json::to_string(&open).unwrap();
        assert!(text.contains(r#""features":["alert_receipts_v1","alert_push_v1"]"#));
        assert!(text.contains(r#""push_key":"v""#));
    }

    #[test]
    fn a_type_from_a_newer_computer_keeps_the_list() {
        let alert = serde_json::json!({
            "attention_id": AttentionId::new(),
            "kind": "question",
            "project_id": ProjectId::new(),
            "project": "Site",
            "task_id": TaskId::new(),
            "task": "Fix it",
            "harness": "codex",
            "created_at": 1,
            "alert_type": "something_new",
            "project_tier": "louder_still",
        });
        let open = serde_json::json!({ "type": "open", "alerts": [alert], "now": 2 });
        let AlertServerFrame::Open { alerts, .. } = serde_json::from_value(open).unwrap() else {
            panic!("an open list")
        };
        assert_eq!(alerts.len(), 1);
        assert_eq!(alerts[0].alert_type, None);
        assert_eq!(alerts[0].project_tier, None);
    }

    #[test]
    fn boxed_agent_notice_preserves_the_alert_wire_shape() {
        let wire = serde_json::json!({
            "type": "raised",
            "alert": {
                "attention_id": AttentionId::new(),
                "kind": "completed",
                "project_id": ProjectId::new(),
                "project": "",
                "task_id": TaskId::new(),
                "task": "",
                "harness": "codex",
                "created_at": 1,
                "agent_update": {
                    "harness": "codex",
                    "kind": "behind",
                    "version": "2.0.0",
                    "models": [],
                },
            },
        });
        let frame: AlertServerFrame = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(serde_json::to_value(frame).unwrap(), wire);
    }

    #[test]
    fn long_text_is_cut_on_a_character() {
        assert_eq!(alert_text("short"), "short");
        let long = "é".repeat(MAX_ALERT_TEXT + 5);
        let cut = alert_text(&long);
        assert_eq!(cut.chars().count(), MAX_ALERT_TEXT + 1);
        assert!(cut.ends_with('…'));
    }
}
