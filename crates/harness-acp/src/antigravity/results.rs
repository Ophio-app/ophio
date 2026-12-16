// SPDX-License-Identifier: Apache-2.0
//! What a run changed and checked, from agy's tool calls. A tool call is
//! announced with `tool_call` and then updated piece by piece with
//! `tool_call_update`; each is followed here as one merged call.
use super::approval::{command_of, paths_of};
use ports::checks;
use protocol::model::{ChangedFile, CheckResult, CheckStatus, FileChange, Provenance, RunOutcome};
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::Path,
    sync::Arc,
};

const MAX_CALLS: usize = 1024;
const MAX_ITEMS: usize = 128;
const MAX_TEXT: usize = 16 * 1024;
const MAX_OUTCOME: usize = 128 * 1024;

/// A call's status as agy reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Status {
    Pending,
    Running,
    Completed,
    Failed,
}

pub(crate) fn status(call: &Value) -> Status {
    match call.get("status").and_then(Value::as_str) {
        Some("in_progress") => Status::Running,
        Some("completed") => Status::Completed,
        Some("failed") => Status::Failed,
        _ => Status::Pending,
    }
}

pub(crate) fn kind(call: &Value) -> &str {
    call.get("kind").and_then(Value::as_str).unwrap_or_default()
}

pub(crate) fn title(call: &Value) -> &str {
    call.get("title")
        .and_then(Value::as_str)
        .unwrap_or_default()
}

/// A step that starts or waits on agy's own helper agents: one whose title
/// is the helper tool's name, maybe after "Running " and followed by its
/// arguments. Not any step that mentions one: a search for "subagent", or a
/// file named after one, is an ordinary step.
pub(crate) fn is_helper(call: &Value) -> bool {
    let title = title(call);
    let title = title.strip_prefix("Running ").unwrap_or(title);
    let name = title
        .split(|c: char| c.is_whitespace() || matches!(c, '(' | ':'))
        .next()
        .unwrap_or_default();
    !call
        .pointer("/_meta/is_mcp_tool_call")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        && ["start_subagent", "invoke_subagent", "subagent"].contains(&name)
}

/// A tool agy goes on running after it ends its turn, then answers about
/// by itself when it finishes: a command that isn't a daemon, or a schedule.
pub(crate) fn outlives_turn(call: &Value) -> bool {
    let daemon = call
        .pointer("/rawInput/IsDaemon")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let title = title(call);
    (kind(call) == "execute" && !daemon)
        || title.starts_with("Run schedule")
        || title.starts_with("Running schedule")
}

fn exit_code(call: &Value) -> Option<i32> {
    let raw = call.get("rawOutput")?;
    ["exitCode", "exit_code", "ExitCode"]
        .iter()
        .find_map(|key| raw.get(*key).and_then(Value::as_i64))
        .and_then(|code| i32::try_from(code).ok())
}

pub(crate) fn output(call: &Value) -> String {
    let raw = &call["rawOutput"];
    if let Some(text) = ["combinedOutput", "combined_output", "output", "stdout"]
        .iter()
        .find_map(|key| raw.get(*key).and_then(Value::as_str))
    {
        return text.to_owned();
    }
    call.get("content")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|c| c.pointer("/content/text").and_then(Value::as_str))
        .collect::<Vec<_>>()
        .join("\n")
}

#[derive(Default)]
pub(crate) struct Results {
    calls: HashMap<String, Value>,
    finished: HashSet<String>,
    files: BTreeMap<String, ChangedFile>,
    checks: Vec<CheckResult>,
    changes_before: Vec<u32>,
    changes: u32,
    /// Commands under way: changes made when each started, and whether it
    /// may change files.
    started: HashMap<String, (u32, bool)>,
    lost: Option<String>,
    limited: bool,
    summary: Option<String>,
    sandbox: Option<Arc<dyn ports::sandbox::Sandbox>>,
}

impl Results {
    pub(crate) fn kept_in(&mut self, sandbox: Option<Arc<dyn ports::sandbox::Sandbox>>) {
        self.sandbox = sandbox;
    }

    /// The call this `tool_call` or `tool_call_update` belongs to, merged
    /// with what came before. None when it names no call.
    pub(crate) fn merge(&mut self, update: &Value) -> Option<Value> {
        let id = update.get("toolCallId").and_then(Value::as_str)?.to_owned();
        if !self.calls.contains_key(&id) && self.calls.len() >= MAX_CALLS {
            self.lose("Ophio stopped following the run's steps after 1,024.");
            return None;
        }
        let call = self
            .calls
            .entry(id.clone())
            .or_insert_with(|| Value::Object(Default::default()));
        if let (Some(into), Some(from)) = (call.as_object_mut(), update.as_object()) {
            for (key, value) in from {
                if key == "sessionUpdate" || value.is_null() {
                    continue;
                }
                into.insert(key.clone(), value.clone());
            }
        }
        let call = call.clone();
        self.observe(&id, &call);
        Some(call)
    }

    /// Calls still under way that agy keeps running past its turn.
    pub(crate) fn outliving(&self) -> usize {
        self.calls
            .iter()
            .filter(|(id, call)| {
                // A call still waiting to start when the turn ended never
                // will; only one under way goes on.
                !self.finished.contains(*id)
                    && status(call) == Status::Running
                    && outlives_turn(call)
            })
            .count()
    }

    pub(crate) fn message(&mut self, text: &str) {
        if !text.is_empty() {
            self.limited |= text.len() > MAX_TEXT;
            self.summary = Some(bounded(text));
        }
    }

    fn observe(&mut self, id: &str, call: &Value) {
        if self.finished.contains(id) {
            return;
        }
        let state = status(call);
        if kind(call) == "execute" && state == Status::Running {
            let writes =
                command_of(&call["rawInput"]).is_none_or(|c| checks::shell_line(c).writes());
            self.started
                .entry(id.to_owned())
                .or_insert((self.changes, writes));
            return;
        }
        if !matches!(state, Status::Completed | Status::Failed) {
            return;
        }
        self.finished.insert(id.to_owned());
        match kind(call) {
            "edit" | "delete" | "move" if state == Status::Completed => self.changed(call),
            "execute" => self.ran(id, call, state),
            _ => {}
        }
    }

    fn changed(&mut self, call: &Value) {
        self.changes += 1;
        let diffs: Vec<&Value> = call
            .get("content")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|c| c.get("type").and_then(Value::as_str) == Some("diff"))
            .collect();
        let paths = paths_of(call);
        if paths.is_empty() {
            self.lose("Antigravity changed a file without saying which.");
        }
        for path in paths {
            if path.len() > 4096
                || (!self.files.contains_key(&path) && self.files.len() >= MAX_ITEMS)
            {
                self.limited = true;
                continue;
            }
            let diff = diffs
                .iter()
                .find(|d| d.get("path").and_then(Value::as_str) == Some(path.as_str()));
            let change = match kind(call) {
                "delete" => FileChange::Deleted,
                "move" => FileChange::Renamed,
                _ if diff.is_some_and(|d| d.get("oldText").is_none_or(Value::is_null))
                    && !self.files.contains_key(&path) =>
                {
                    FileChange::Added
                }
                _ => FileChange::Modified,
            };
            let previous = self.files.get(&path);
            let counts = diff.filter(|_| previous.is_none()).map(|d| {
                let old = d.get("oldText").and_then(Value::as_str).unwrap_or_default();
                let new = d.get("newText").and_then(Value::as_str).unwrap_or_default();
                line_counts(old, new)
            });
            let change = match previous.map(|p| p.change) {
                Some(FileChange::Added) if change == FileChange::Modified => FileChange::Added,
                _ => change,
            };
            self.files.insert(
                path.clone(),
                ChangedFile {
                    path,
                    change,
                    added: counts.map(|c| c.0),
                    removed: counts.map(|c| c.1),
                    diff: None,
                    provenance: Some(Provenance::Native),
                },
            );
        }
    }

    fn ran(&mut self, id: &str, call: &Value, state: Status) {
        let started = self.started.remove(id).map(|(at, _)| at);
        let Some(command) = command_of(&call["rawInput"]) else {
            self.lose("Antigravity reported a command without saying what it ran.");
            return;
        };
        let line = checks::shell_line(command);
        let at = line.check_at(started.unwrap_or(self.changes));
        self.changes += line.changes();
        if line.background_writes {
            self.lose("A command that may change files went on in the background.");
        }
        let Some(check) = line.check else {
            return;
        };
        if self.checks.len() >= MAX_ITEMS || line.script.len() > MAX_TEXT {
            self.limited = true;
            self.lose("Some checks were too many or too long to keep.");
            return;
        }
        let code = exit_code(call);
        let printed = output(call);
        let (status, detail) = match (code, state) {
            (Some(code), _) => check.result(code, &printed),
            (None, Status::Failed) => (
                CheckStatus::Unknown,
                "Antigravity reported it failed, without an exit status.".into(),
            ),
            _ => (
                CheckStatus::Unknown,
                "Antigravity reported no exit status.".into(),
            ),
        };
        self.checks.push(CheckResult {
            name: "Check command".into(),
            command: Some(line.script),
            status,
            detail: Some(detail),
            provenance: Provenance::Native,
            exit_code: code,
            output: checks::output_tail(&printed),
            after_last_change: None,
        });
        self.changes_before.push(at);
    }

    pub(crate) fn outcome(&self) -> RunOutcome {
        let mut unknowns = Vec::new();
        if self.limited {
            unknowns.push("Some native result evidence exceeded the receipt limit.".into());
        }
        let mut checks = self.checks.clone();
        let running = self.started.values().any(|(_, writes)| *writes);
        let verification = checks::verify(
            &mut checks,
            &self.changes_before,
            self.changes + u32::from(running),
            self.lost.as_deref(),
        );
        checks::fit_outcome(
            RunOutcome {
                summary: self.summary.clone(),
                changed_files: self
                    .files
                    .values()
                    .filter(|f| {
                        f.change == FileChange::Renamed
                            || self
                                .sandbox
                                .as_ref()
                                .is_none_or(|s| !s.own_settings_file(Path::new(&f.path)))
                    })
                    .cloned()
                    .collect(),
                checks,
                still_active: Vec::new(),
                unknowns,
                usage: None,
                report: None,
                verification: Some(verification),
                struggle: None,
            },
            MAX_OUTCOME,
        )
    }

    fn lose(&mut self, why: &str) {
        self.lost.get_or_insert_with(|| why.to_owned());
    }
}

/// Lines added and removed between two texts, by line, ignoring order.
fn line_counts(old: &str, new: &str) -> (u32, u32) {
    let mut left: HashMap<&str, i64> = HashMap::new();
    for line in old.lines() {
        *left.entry(line).or_default() += 1;
    }
    let mut added = 0u32;
    for line in new.lines() {
        match left.get_mut(line) {
            Some(count) if *count > 0 => *count -= 1,
            _ => added += 1,
        }
    }
    let removed = left.values().filter(|c| **c > 0).map(|c| *c as u32).sum();
    (added, removed)
}

fn bounded(text: &str) -> String {
    let mut end = text.len().min(MAX_TEXT);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::model::VerificationStatus;
    use serde_json::json;

    #[test]
    fn an_edit_then_a_passing_check_verifies_the_run() {
        let mut results = Results::default();
        results.merge(
            &json!({"toolCallId": "e", "kind": "edit", "status": "pending", "title": "Edit"}),
        );
        results.merge(&json!({"toolCallId": "e", "status": "completed",
            "content": [{"type": "diff", "path": "/w/a.rs", "oldText": "a\nb\n", "newText": "a\nc\nd\n"}]}));
        results.merge(
            &json!({"toolCallId": "t", "kind": "execute", "status": "in_progress",
            "rawInput": {"CommandLine": "cargo test"}}),
        );
        assert_eq!(results.outliving(), 1);
        results.merge(&json!({"toolCallId": "t", "status": "completed",
            "rawOutput": {"exitCode": 0, "combinedOutput": "ok"}}));
        assert_eq!(results.outliving(), 0);
        let outcome = results.outcome();
        assert_eq!(outcome.changed_files.len(), 1);
        assert_eq!(outcome.changed_files[0].added, Some(2));
        assert_eq!(outcome.changed_files[0].removed, Some(1));
        assert_eq!(outcome.checks.len(), 1);
        assert_eq!(outcome.checks[0].status, CheckStatus::Passed);
        assert_eq!(
            outcome.verification.unwrap().status,
            VerificationStatus::Verified
        );
    }

    #[test]
    fn a_failing_check_fails_and_a_daemon_does_not_hold_the_turn() {
        let mut results = Results::default();
        results.merge(
            &json!({"toolCallId": "d", "kind": "execute", "status": "in_progress",
            "rawInput": {"CommandLine": "npm run dev", "IsDaemon": true}}),
        );
        assert_eq!(results.outliving(), 0);
        results.merge(
            &json!({"toolCallId": "t", "kind": "execute", "status": "in_progress",
            "rawInput": {"CommandLine": "cargo test"}}),
        );
        results.merge(
            &json!({"toolCallId": "t", "status": "failed", "rawOutput": {"exit_code": 101}}),
        );
        let outcome = results.outcome();
        assert_eq!(outcome.checks[0].status, CheckStatus::Failed);
    }

    #[test]
    fn helper_steps_are_recognised_but_not_mcp_tools() {
        assert!(is_helper(&json!({"title": "Running start_subagent"})));
        assert!(!is_helper(
            &json!({"title": "invoke_subagent", "_meta": {"is_mcp_tool_call": true}})
        ));
        assert!(!is_helper(&json!({"title": "Read file"})));
        assert!(is_helper(&json!({"title": "invoke_subagent reviewer"})));
        assert!(is_helper(
            &json!({"title": "start_subagent(name: \"reviewer\")"})
        ));
        // A step that only mentions one is an ordinary step.
        for title in [
            "Search for \"subagent\" in crates",
            "Read docs/invoke_subagent.md",
            "Running grep -rn start_subagent .",
            "Running subagents.sh",
        ] {
            assert!(!is_helper(&json!({ "title": title })), "{title}");
        }
    }
}
