// SPDX-License-Identifier: Apache-2.0
//! Getting a phone from "opened" to "useful" in as few round trips and bytes
//! as the link allows. The companion advertises all of it as [`FEATURE`]:
//!
//! - `Query::Resume` sends only what changed since the phone last looked.
//! - `Query::TimelineBrief` and `Subscribe::brief` leave out the long output of
//!   steps, which `Query::TimelineDetails` reads when someone opens one.
//! - `Hello::deflate` lets large frames arrive compressed.
//! - [`HELLO_HEADER`] carries `hello` with the WebSocket request, and
//!   [`CHALLENGE_HEADER`] its answer, one round trip sooner than frames.
//!
//! None of it is needed to talk to a companion or a phone without it: a header
//! or field the other side doesn't know is ignored, and the queries are only
//! sent to a companion that advertises them.

use serde::{Deserialize, Serialize};

use crate::ids::{RunId, TaskId};
use crate::model::{Snapshot, TimelineBody, TimelineItem};

pub const FEATURE: &str = "fast_load_v1";

/// The longest step `detail` a brief timeline carries.
pub const BRIEF_DETAIL_BYTES: usize = 512;

/// The most steps one `Query::TimelineDetails` may name.
pub const MAX_DETAILS: usize = 200;

/// `Query::TimelineMessages`: a conversation without its steps. On its own
/// feature, as it is newer than the rest.
pub const MESSAGES_FEATURE: &str = "timeline_messages_v1";

/// The first byte of a binary control message holding a compressed
/// `ServerFrame`: the rest is its JSON as one raw DEFLATE stream. Each message
/// is compressed on its own, so nothing about one can be learnt from the size
/// of another. A client refuses one that expands past the control frame limit.
pub const DEFLATE_TAG: u8 = 1;

/// Frames shorter than this are sent as they are.
pub const DEFLATE_MIN_BYTES: usize = 1024;

/// On the WebSocket request: the `Hello` the client would send as its first
/// frame, as base64url (no padding) JSON.
pub const HELLO_HEADER: &str = "x-ophio-hello";

/// On the WebSocket answer: the `Challenge` to that `Hello`, encoded alike.
/// Without it the client sends `Hello` as a frame.
pub const CHALLENGE_HEADER: &str = "x-ophio-challenge";

/// A snapshot that leaves out what the client already holds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema, ts_rs::TS)]
#[ts(export)]
pub struct Resumed {
    /// As `Query::Snapshot` answers, but `tasks` and `runs` hold only those
    /// that are not in `same_tasks` and `same_runs`.
    pub snapshot: Snapshot,
    /// Tasks the snapshot covers that have not changed since the client's
    /// position. A client missing one loads a whole snapshot instead.
    pub same_tasks: Vec<TaskId>,
    /// Runs likewise.
    pub same_runs: Vec<RunId>,
}

/// Leaves out of a step what a brief timeline does. A proposed plan is read
/// without opening its step, so it always stays.
pub fn shorten(item: &mut TimelineItem) {
    if let TimelineBody::Activity {
        tool,
        detail,
        detail_bytes,
        ..
    } = &mut item.item
        && tool != "ExitPlanMode"
        && let Some(long) = detail.take_if(|text| text.len() > BRIEF_DETAIL_BYTES)
    {
        *detail_bytes = Some(u32::try_from(long.len()).unwrap_or(u32::MAX));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ActivityStatus;

    fn step(tool: &str, detail: Option<String>) -> TimelineItem {
        TimelineItem {
            seq: 7,
            at: crate::time::Timestamp(0),
            run_id: None,
            item: TimelineBody::Activity {
                tool: tool.into(),
                summary: "Ran a command".into(),
                status: ActivityStatus::Succeeded,
                detail,
                detail_bytes: None,
                key: None,
                not_run: None,
                call: None,
            },
        }
    }

    fn shortened(tool: &str, detail: Option<String>) -> (Option<String>, Option<u32>) {
        let mut item = step(tool, detail);
        shorten(&mut item);
        match item.item {
            TimelineBody::Activity {
                detail,
                detail_bytes,
                ..
            } => (detail, detail_bytes),
            _ => unreachable!(),
        }
    }

    #[test]
    fn only_long_output_is_left_out() {
        let short = "x".repeat(BRIEF_DETAIL_BYTES);
        let long = "x".repeat(BRIEF_DETAIL_BYTES + 1);
        assert_eq!(shortened("Bash", None), (None, None));
        assert_eq!(shortened("Bash", Some(short.clone())), (Some(short), None));
        assert_eq!(shortened("Bash", Some(long.clone())), (None, Some(513)));
        // A plan is shown without opening its step.
        assert_eq!(
            shortened("ExitPlanMode", Some(long.clone())),
            (Some(long), None)
        );
    }

    #[test]
    fn an_ordinary_step_says_nothing_new_on_the_wire() {
        let json = serde_json::to_string(&step("Bash", Some("ls".into()))).unwrap();
        assert!(!json.contains("detail_bytes"), "{json}");
    }
}
