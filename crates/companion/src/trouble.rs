// SPDX-License-Identifier: Apache-2.0
//! Signs of trouble, kept only by a personal build. A signed-in device sends
//! its own over an optional extension of its control connection, which isn't
//! a command, a journal event or a capability of the shared hub. Agents leave
//! theirs through a tool of their own ([`notes`]).
mod notes;
mod storage;

use axum::extract::ws::Message;
use protocol::{DeviceId, MAX_SAFE_INTEGER};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::sync::{Mutex, mpsc};
use tokio_util::sync::CancellationToken;

pub(crate) use notes::Notes;

// These are the actual wire tags inspected by packaging. Keep the compiler
// from replacing copies of their short strings with several integer stores.
pub(crate) fn feature() -> &'static str {
    std::hint::black_box("trouble_log_v1")
}
const BATCH: &str = "trouble_batch";
const MAX_BYTES: usize = 64 * 1024;
const MAX_LINES: usize = 64;
const MAX_LINE: usize = 2048;

/// One writer across all connections, with no waiting batches. Even if the
/// disk stops answering, control messages and heartbeats keep moving.
#[derive(Clone)]
pub(crate) struct Log(Arc<Mutex<PathBuf>>);

impl Log {
    pub(crate) fn new(data: &Path) -> Self {
        Self(Arc::new(Mutex::new(data.to_owned())))
    }

    /// Enforce retention even if the phone stops connecting.
    pub(crate) fn expire_daily(&self, clock: Arc<dyn ports::Clock>, stop: CancellationToken) {
        let data = self.0.clone();
        tokio::spawn(async move {
            let mut daily = tokio::time::interval(Duration::from_secs(24 * 60 * 60));
            loop {
                tokio::select! {
                    _ = stop.cancelled() => break,
                    _ = daily.tick() => {
                        let data = data.clone().lock_owned().await;
                        let now = clock.now();
                        let _ = tokio::task::spawn_blocking(move || storage::expire(&data, now)).await;
                    }
                }
            }
        });
    }

    /// False leaves ordinary control messages alone. A bad batch, busy disk
    /// or full reply queue costs only an acknowledgement, not the connection.
    pub(crate) fn receive(
        &self,
        text: &str,
        device: DeviceId,
        clock: &dyn ports::Clock,
        replies: &mpsc::Sender<Message>,
    ) -> bool {
        #[derive(Deserialize)]
        struct Header {
            r#type: String,
        }
        if !text.contains(BATCH)
            || !serde_json::from_str::<Header>(text).is_ok_and(|h| h.r#type == BATCH)
        {
            return false;
        }
        let Some((id, lines)) = parse(text) else {
            return true;
        };
        let Ok(data) = self.0.clone().try_lock_owned() else {
            return true;
        };
        let received_at = clock.now();
        let replies = replies.clone();
        tokio::task::spawn_blocking(move || {
            let result = storage::append(&data, device, received_at, lines);
            drop(data);
            if result.is_ok() {
                let saved =
                    serde_json::json!({"type":std::hint::black_box("trouble_saved"), "id":id});
                let _ = replies.try_send(Message::Text(saved.to_string().into()));
            }
        });
        true
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Batch<'a> {
    r#type: String,
    id: String,
    // Check the actual wire length, before whitespace or escapes disappear.
    #[serde(borrow)]
    lines: Vec<&'a RawValue>,
}

fn parse(text: &str) -> Option<(String, Vec<Line>)> {
    if text.len() > MAX_BYTES {
        return None;
    }
    let batch: Batch<'_> = serde_json::from_str(text).ok()?;
    if batch.r#type != BATCH || !uuid(&batch.id) || !(1..=MAX_LINES).contains(&batch.lines.len()) {
        return None;
    }
    let mut lines = Vec::with_capacity(batch.lines.len());
    for raw in batch.lines {
        if raw.get().len() > MAX_LINE {
            return None;
        }
        let line: Line = serde_json::from_str(raw.get()).ok()?;
        if !line.valid() {
            return None;
        }
        lines.push(line);
    }
    Some((batch.id, lines))
}

#[derive(Deserialize, Serialize)]
struct Line {
    v: u8,
    at: u64,
    app: String,
    session: String,
    seq: u64,
    route: String,
    // All remaining keys must belong to this one event. In particular the
    // phone can't supply a device identity or a receipt timestamp.
    #[serde(flatten)]
    event: Event,
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Event {
    App {
        state: String,
    },
    Screen {
        from: String,
        stayed_ms: u64,
        via: String,
    },
    Tap {
        control: String,
        role: String,
    },
    TapNothing {
        control: String,
        role: String,
        why: String,
    },
    TapRepeated {
        control: String,
        count: u64,
        within_ms: u64,
    },
    Shown {
        code: String,
        tone: String,
        text: String,
    },
    Request {
        name: String,
        ms: u64,
        ok: bool,
        error: String,
    },
    Wait {
        what: String,
        ms: u64,
    },
    Frozen {
        ms: u64,
    },
    Crash {
        message: String,
        r#where: String,
    },
    Connection {
        state: String,
        ms: u64,
    },
    DraftDropped {
        length: u64,
    },
    Dropped {
        count: u64,
    },
}

fn uuid(value: &str) -> bool {
    value.len() == 36 && uuid::Uuid::try_parse(value).is_ok()
}
fn route(value: &str) -> bool {
    value.strip_prefix('/').is_some_and(|name| {
        !name.is_empty()
            && name.len() <= 100
            && name
                .bytes()
                .all(|b| b.is_ascii_lowercase() || matches!(b, b'_' | b'-'))
    })
}
fn code(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 100
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b':'))
}
fn short(value: &str, max: usize) -> bool {
    value.chars().count() <= max && !value.chars().any(char::is_control)
}

impl Line {
    fn valid(&self) -> bool {
        self.v == 1
            && self.at <= MAX_SAFE_INTEGER
            && !self.app.is_empty()
            && short(&self.app, 100)
            && uuid(&self.session)
            && (1..=MAX_SAFE_INTEGER).contains(&self.seq)
            && route(&self.route)
            && self.event.valid()
    }
}
impl Event {
    fn valid(&self) -> bool {
        match self {
            Self::App { state } => matches!(state.as_str(), "opened" | "hidden" | "visible"),
            Self::Screen {
                from,
                stayed_ms,
                via,
            } => {
                route(from)
                    && *stayed_ms <= MAX_SAFE_INTEGER
                    && matches!(via.as_str(), "tap" | "back" | "link" | "other")
            }
            Self::Tap { control, role } => short(control, 80) && short(role, 32),
            Self::TapNothing { control, role, why } => {
                short(control, 80)
                    && short(role, 32)
                    && matches!(why.as_str(), "disabled" | "no_change")
            }
            Self::TapRepeated {
                control,
                count,
                within_ms,
            } => {
                short(control, 80)
                    && (3..=MAX_SAFE_INTEGER).contains(count)
                    && *within_ms <= MAX_SAFE_INTEGER
            }
            Self::Shown {
                code: id,
                tone,
                text,
            } => code(id) && matches!(tone.as_str(), "error" | "info") && short(text, 240),
            Self::Request {
                name,
                ms,
                ok,
                error,
            } => {
                code(name)
                    && *ms <= MAX_SAFE_INTEGER
                    && if *ok { error.is_empty() } else { code(error) }
            }
            Self::Wait { what, ms } => {
                matches!(what.as_str(), "loading" | "busy" | "progress") && *ms <= MAX_SAFE_INTEGER
            }
            Self::Frozen { ms } => *ms <= MAX_SAFE_INTEGER,
            Self::Crash { message, r#where } => {
                short(message, 240)
                    && short(r#where, 200)
                    && !r#where.contains(['/', '\\', '?', '#'])
            }
            Self::Connection { state, ms } => {
                matches!(
                    state.as_str(),
                    "direct" | "relay" | "reconnecting" | "offline" | "unpaired"
                ) && *ms <= MAX_SAFE_INTEGER
            }
            Self::DraftDropped { length } => *length <= MAX_SAFE_INTEGER,
            Self::Dropped { count } => (1..=MAX_SAFE_INTEGER).contains(count),
        }
    }
}

#[cfg(test)]
mod tests;
