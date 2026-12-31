// SPDX-License-Identifier: Apache-2.0
//! Notes an agent leaves in the trouble log: something got in its way, or the
//! person is getting frustrated with it.
use super::{MAX_LINE, storage};
use async_trait::async_trait;
use ports::bridge::{AddedCaller, AddedListing, AddedTool};
use protocol::{ProjectId, RunId, TaskId, capability::HarnessKind, time::Timestamp};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::sync::Mutex;

const MAX_WHAT: usize = 400;
const MAX_IDEA: usize = 200;
/// Enough for a turn that goes badly in several ways, too few to become a diary.
const PER_RUN: usize = 5;
const REMEMBERED: usize = 200;
const PATIENCE: Duration = Duration::from_secs(2);

// The tool's name and the record's kind, kept whole for packaging to find,
// as in `feature`.
fn name() -> &'static str {
    std::hint::black_box("note_trouble")
}
fn kind() -> &'static str {
    std::hint::black_box("agent_note")
}

/// The tool. One note is written at a time.
pub(crate) struct Notes {
    data: PathBuf,
    clock: Arc<dyn ports::Clock>,
    /// The latest notes saved, to count a run's and to recognize a repeat.
    saved: Arc<Mutex<VecDeque<(RunId, TaskId, String)>>>,
}

impl Notes {
    pub(crate) fn new(data: &Path, clock: Arc<dyn ports::Clock>) -> Self {
        Self {
            data: data.to_owned(),
            clock,
            saved: Arc::default(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum About {
    /// Something got in the agent's way.
    Blocked,
    /// The person is getting frustrated with the agent.
    Person,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Arguments {
    about: About,
    what: String,
    #[serde(default)]
    idea: Option<String>,
}

/// One line of the day's file. It has no device or session: it isn't a phone's.
#[derive(Serialize)]
pub(super) struct Note {
    v: u8,
    at: Timestamp,
    received_at: Timestamp,
    kind: &'static str,
    run_id: RunId,
    task_id: TaskId,
    project_id: ProjectId,
    harness: HarnessKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    model: Option<String>,
    chat: bool,
    about: About,
    what: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    idea: Option<String>,
}

/// One plain line: characters that could hide or reorder text are left out.
fn plain(text: &str) -> String {
    let visible: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .filter(|c| {
            !matches!(c, '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}'..='\u{200f}'
                | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}'
                | '\u{fff9}'..='\u{fffb}' | '\u{e0000}'..='\u{e007f}')
        })
        .collect();
    visible.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn read(arguments: Value) -> Result<Arguments, String> {
    let mut given: Arguments = serde_json::from_value(arguments).map_err(|_| {
        format!(
            "{} takes `about` (\"blocked\" or \"person\"), `what` and, if you have one, `idea`",
            name()
        )
    })?;
    given.what = plain(&given.what);
    given.idea = given.idea.map(|i| plain(&i)).filter(|i| !i.is_empty());
    if given.what.is_empty() {
        return Err("`what` needs a sentence saying what happened".into());
    }
    if given.what.chars().count() > MAX_WHAT {
        return Err(format!("Keep `what` to {MAX_WHAT} characters"));
    }
    if (given.idea.as_ref()).is_some_and(|i| i.chars().count() > MAX_IDEA) {
        return Err(format!("Keep `idea` to {MAX_IDEA} characters"));
    }
    Ok(given)
}

#[async_trait]
impl AddedTool for Notes {
    fn listing(&self) -> AddedListing {
        AddedListing {
            name: name().into(),
            description: "Leave one short note in Ophio's private trouble log, so what went wrong can be found and fixed later. It changes nothing in this turn, and nobody answers it.".into(),
            properties: json!({
                "about": {
                    "type": "string",
                    "enum": ["blocked", "person"],
                    "description": "blocked: something got in your way. person: the person is getting frustrated with you."
                },
                "what": {
                    "type": "string",
                    "maxLength": MAX_WHAT,
                    "description": "What happened, in one to three plain sentences: what you were doing, what went wrong and what it cost. Your own words, with no secrets, code, file contents or long quotes."
                },
                "idea": {
                    "type": "string",
                    "maxLength": MAX_IDEA,
                    "description": "What would have prevented it, if you know."
                }
            }),
            required: vec!["about".into(), "what".into()],
        }
    }

    fn instruction(&self) -> String {
        format!(
            "Ophio keeps a private log of what goes wrong here, so it can be fixed. Call {name} once when something gets in your way (a tool that fails or refuses without a clear reason, access you need and don't have, the same step failing again, instructions that conflict), and once when the person is getting frustrated with you (they repeat or correct themselves, or say so). Say what happened in your own words, then carry on with the work. You don't need to mention the note. If {name} isn't listed, search your tools for it on the computer MCP server.",
            name = name()
        )
    }

    async fn call(&self, caller: AddedCaller, arguments: Value) -> Result<String, String> {
        const LOST: &str = "The note couldn't be saved. Carry on without it.";
        let given = read(arguments)?;
        let Ok(mut saved) = tokio::time::timeout(PATIENCE, self.saved.clone().lock_owned()).await
        else {
            return Ok(LOST.into());
        };
        if saved
            .iter()
            .any(|(_, task, what)| *task == caller.task_id && *what == given.what)
        {
            return Ok("That is already noted. Carry on.".into());
        }
        if saved
            .iter()
            .filter(|(run, ..)| *run == caller.run_id)
            .count()
            >= PER_RUN
        {
            return Ok(format!(
                "Not saved: this turn already has {PER_RUN} notes. Carry on."
            ));
        }
        let now = self.clock.now();
        let note = Note {
            v: 1,
            at: now,
            received_at: now,
            kind: kind(),
            run_id: caller.run_id,
            task_id: caller.task_id,
            project_id: caller.project_id,
            harness: caller.harness,
            model: caller.model,
            chat: caller.chat,
            about: given.about,
            what: given.what,
            idea: given.idea,
        };
        // Each character can take several bytes.
        if serde_json::to_vec(&note).map_or(true, |line| line.len() > MAX_LINE) {
            return Err("The note is too long. Say it in fewer words".into());
        }
        let data = self.data.clone();
        // The lock goes with the write, so a disk that stops answering holds
        // one note and never a queue of them.
        let write = tokio::task::spawn_blocking(move || {
            let kept = storage::note(&data, now, &note)?;
            if kept {
                saved.push_back((note.run_id, note.task_id, note.what));
                if saved.len() > REMEMBERED {
                    saved.pop_front();
                }
            }
            Ok::<_, std::io::Error>(kept)
        });
        Ok(match tokio::time::timeout(PATIENCE, write).await {
            Ok(Ok(Ok(true))) => "Noted. Carry on.",
            Ok(Ok(Ok(false))) => "Not saved: today's log is full. Carry on.",
            Ok(Ok(Err(error))) => {
                tracing::warn!(%error, "an agent's note could not be saved");
                LOST
            }
            _ => LOST,
        }
        .into())
    }
}
