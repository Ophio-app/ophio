// SPDX-License-Identifier: Apache-2.0
//! A finished run's failed calls, from its stored Activity rather than agent prose.

use protocol::{
    RunId,
    model::{ActivityCall, ActivityStatus, Run, RunFailure, RunStruggle, TimelineBody},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet, hash_map::Entry};

pub(crate) const WINDOW: &str = "run_activity_window";
const PAGE_SIZE: usize = 64;
const MAX_GROUPS: usize = 4;
const MAX_LABEL_BYTES: usize = 48;
const MAX_EXCERPT_BYTES: usize = 112;
const MAX_COMMAND_BYTES: usize = 32 * 1024;
const ENOUGH_FAILURES: u32 = 5;
const ENOUGH_REPEATS: u32 = 3;

#[derive(Serialize, Deserialize)]
struct Window {
    admitted_after: u64,
    stopped_through: Option<u64>,
    #[serde(default, skip_serializing_if = "HashSet::is_empty")]
    not_executed: HashSet<String>,
}

pub(crate) fn admit(tx: &store::Write<'_>, run_id: RunId) -> store::Result<()> {
    tx.put(
        WINDOW,
        run_id,
        &Window {
            admitted_after: tx.read().head()?,
            stopped_through: None,
            not_executed: HashSet::new(),
        },
    )
}

/// Where a run that hasn't finished begins in its task's timeline, and the
/// steps its agent said never ran.
pub(crate) struct Began {
    pub admitted_after: u64,
    pub not_executed: HashSet<String>,
}

pub(crate) fn window(r: &store::Read<'_>, run_id: RunId) -> store::Result<Option<Began>> {
    Ok(r.get::<Window>(WINDOW, run_id)?.map(|w| Began {
        admitted_after: w.admitted_after,
        not_executed: w.not_executed,
    }))
}

/// Some adapters only disclose their own permission denials at turn end.
pub(crate) fn mark_not_executed(
    tx: &store::Write<'_>,
    run_id: RunId,
    keys: Vec<String>,
) -> store::Result<()> {
    if let Some(mut window) = tx.read().get::<Window>(WINDOW, run_id)? {
        window.not_executed.extend(keys);
        tx.put(WINDOW, run_id, &window)?;
    }
    Ok(())
}

/// Keep the first Stop boundary. Failures before it still count; late
/// native replies caused by interruption don't move it.
pub(crate) fn mark_stopped(tx: &store::Write<'_>, run_id: RunId) -> store::Result<()> {
    if let Some(mut window) = tx.read().get::<Window>(WINDOW, run_id)?
        && window.stopped_through.is_none()
    {
        window.stopped_through = Some(tx.read().head()?);
        tx.put(WINDOW, run_id, &window)?;
    }
    tx.put("stopped", run_id, &true)
}

/// Store only the facts needed for counting; don't duplicate full command
/// inputs or tool output in the timeline. The native event has already been masked.
pub(crate) fn capture(evidence: ports::ActivityEvidence) -> Option<ActivityCall> {
    let mut call = ActivityCall {
        not_executed: evidence.not_executed,
        excerpt: evidence.output.as_deref().and_then(short_line),
        ..Default::default()
    };
    if let Some(command) = evidence.command.as_deref()
        && !command.trim().is_empty()
        && command.len() <= MAX_COMMAND_BYTES
    {
        let line = ports::checks::shell_line(command);
        call.check = line.check.is_some();
        // Masking can turn two different commands into the same text.
        // Don't call either an exact repeat when that happens.
        if !call.check && !line.script.contains(ports::accounts::MASK) {
            call.command_id = Some(format!("{:x}", Sha256::digest(line.script.as_bytes())));
            call.command_label = command_label(&line.script);
        }
    }
    (call != ActivityCall::default()).then_some(call)
}

/// Read back to admission, ignoring interleaved turns of the same task. This
/// reads one page at a time and holds only call identities and short details.
pub(crate) fn finish(
    tx: &store::Write<'_>,
    run: &Run,
    scrub: &impl Fn(&str) -> String,
) -> store::Result<Option<RunStruggle>> {
    let r = tx.read();
    let id = run.run_id;
    let Some(window) = r.get::<Window>(WINDOW, id)? else {
        // Older receipts aren't rewritten and older in-flight runs may not
        // have all the evidence needed to describe their failures.
        return Ok(None);
    };
    tx.delete(WINDOW, id)?;
    let mut before = window.stopped_through.map(|seq| seq + 1);
    let mut keyed: HashMap<String, Option<Failure>> = HashMap::new();
    let mut groups = HashMap::new();
    'timeline: loop {
        let (page, more) = r.timeline(run.task_id, before, PAGE_SIZE)?;
        before = page.first().map(|item| item.seq);
        for item in page.into_iter().rev() {
            if item.seq <= window.admitted_after {
                break 'timeline;
            }
            if item.run_id != Some(id) {
                continue;
            }
            let TimelineBody::Activity {
                tool,
                status,
                key,
                not_run,
                call,
                ..
            } = item.item
            else {
                continue;
            };
            if key
                .as_ref()
                .is_some_and(|key| window.not_executed.contains(key))
            {
                continue;
            }
            let excluded =
                not_run.is_some() || call.as_ref().is_some_and(|f| f.check || f.not_executed);
            let failed = status == ActivityStatus::Failed && !excluded;
            let failure = || Failure {
                seq: item.seq,
                excerpt: call.as_ref().and_then(|f| f.excerpt.clone()),
                tool: tool.clone(),
                command: call.as_ref().and_then(command_identity),
            };
            if let Some(key) = key.filter(|k| !k.is_empty()) {
                match keyed.entry(key) {
                    Entry::Vacant(entry) => {
                        entry.insert(failed.then(failure));
                    }
                    Entry::Occupied(mut entry) => {
                        if excluded {
                            entry.insert(None);
                        } else if let Some(failure) = entry.get_mut() {
                            // A preceding start can supply the identity missing
                            // from a terminal update (in particular Claude's).
                            if failure.command.is_none() {
                                failure.command = call.as_ref().and_then(command_identity);
                            }
                            if failure.tool == "Tool" {
                                failure.tool = tool;
                            }
                        }
                    }
                }
            } else if failed {
                keep(&mut groups, failure(), scrub);
            }
        }
        if !more {
            break;
        }
    }
    for failure in keyed.into_values().flatten() {
        keep(&mut groups, failure, scrub);
    }
    let failed_calls = groups.values().map(|group| group.row.count).sum();
    if failed_calls < ENOUGH_FAILURES && groups.values().all(|g| g.row.count < ENOUGH_REPEATS) {
        return Ok(None);
    }
    let mut groups: Vec<_> = groups.into_values().collect();
    groups.sort_by(|a, b| {
        b.row
            .count
            .cmp(&a.row.count)
            .then_with(|| b.latest.cmp(&a.latest))
    });
    groups.truncate(MAX_GROUPS);
    Ok(Some(RunStruggle {
        failed_calls,
        failures: groups.into_iter().map(|g| g.row).collect(),
    }))
}

fn command_identity(call: &ActivityCall) -> Option<(String, Option<String>)> {
    Some((call.command_id.clone()?, call.command_label.clone()))
}

struct Failure {
    seq: u64,
    tool: String,
    command: Option<(String, Option<String>)>,
    excerpt: Option<String>,
}

#[derive(Eq, PartialEq, Hash)]
enum Identity {
    Command(String),
    Tool(String),
    Unidentified(u64),
}

struct Group {
    row: RunFailure,
    latest: u64,
    excerpt_seq: u64,
}

fn keep(groups: &mut HashMap<Identity, Group>, failure: Failure, scrub: &impl Fn(&str) -> String) {
    let (identity, label) = if let Some((id, label)) = failure.command {
        (
            Identity::Command(id),
            label.unwrap_or_else(|| "Command".into()),
        )
    } else if matches!(
        failure.tool.as_str(),
        "Bash" | "commandExecution" | "execute" | "Tool" | ""
    ) {
        // Three different shell commands are not three repeats of one command.
        (
            Identity::Unidentified(failure.seq),
            tool_label(&failure.tool).into(),
        )
    } else {
        let label = tool_label(&failure.tool).to_owned();
        (Identity::Tool(failure.tool), label)
    };
    let group = groups.entry(identity).or_insert_with(|| Group {
        row: RunFailure {
            label: scrub(&label),
            count: 0,
            excerpt: None,
        },
        latest: 0,
        excerpt_seq: 0,
    });
    group.latest = group.latest.max(failure.seq);
    group.row.count += 1;
    if let Some(excerpt) = failure.excerpt
        && failure.seq > group.excerpt_seq
    {
        group.row.excerpt = short_line(&scrub(&excerpt));
        group.excerpt_seq = failure.seq;
    }
}

fn tool_label(tool: &str) -> &str {
    match tool {
        "Bash" | "commandExecution" | "execute" => "Command",
        "fileChange" => "File change",
        "webSearch" => "Web search",
        "imageView" => "Image view",
        "imageGeneration" => "Image generation",
        "collabAgentToolCall" | "Agent" | "Task" | ports::HELPER_STEP => "Helper",
        tool if !tool.is_empty()
            && tool.len() <= MAX_LABEL_BYTES
            && tool
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b' ' | b'_' | b'-' | b'.')) =>
        {
            tool
        }
        _ => "Tool",
    }
}

/// Use a familiar command name where possible, never a full shell line with
/// filenames, environment variables or arguments that may include secrets.
fn command_label(script: &str) -> Option<String> {
    let mut words = script.split_ascii_whitespace();
    match words.next()? {
        exe @ ("npm" | "pnpm" | "yarn" | "bun") => match (words.next(), words.next()) {
            (
                Some("run"),
                Some(action @ ("dev" | "start" | "build" | "check" | "lint" | "test")),
            ) => Some(format!("{exe} run {action}")),
            (Some(action @ ("run" | "dev" | "start" | "install")), _) => {
                Some(format!("{exe} {action}"))
            }
            _ => Some(exe.into()),
        },
        exe @ ("cargo" | "curl" | "docker" | "git" | "make" | "node" | "python" | "python3"
        | "rg" | "grep" | "ssh") => Some(exe.into()),
        _ => None,
    }
}

fn short_line(text: &str) -> Option<String> {
    let line = text.lines().map(str::trim).find(|line| !line.is_empty())?;
    if line.chars().any(char::is_control) || !protocol::reports::safe_code_text(line) {
        return None;
    }
    Some(crate::native_text::fit(line.to_owned(), MAX_EXCERPT_BYTES))
}
