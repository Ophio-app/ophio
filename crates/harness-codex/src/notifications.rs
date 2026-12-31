// SPDX-License-Identifier: Apache-2.0
use crate::{
    Actor,
    wire::{Id, Turn, Usage},
};
use ports::{ActivityEvidence, HarnessError, HarnessEvent, RunExit};
use protocol::model::{ActivityStatus, ChildState, ProgressState, ProgressStep, UsageSummary};
use serde_json::Value;

fn text(value: &Value, key: &str) -> String {
    value[key].as_str().unwrap_or_default().into()
}

/// Only the structured turn plan, not a plan-mode reply or its explanation.
fn plan_step(entry: &Value) -> Option<ProgressStep> {
    let state = match entry["status"].as_str()? {
        "pending" => ProgressState::Pending,
        "inProgress" => ProgressState::Working,
        "completed" => ProgressState::Done,
        _ => return None,
    };
    let text: String = entry["step"]
        .as_str()?
        .trim()
        .chars()
        .take(160)
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    (!text.trim().is_empty()).then_some(ProgressStep { text, state })
}

/// A Codex warning as the person reads it. The one about the code-mode
/// helper names its consequence and what to do.
fn plain_warning(message: &str) -> String {
    if message.contains("codex-code-mode-host") {
        "Codex can’t run commands in this task: codex-code-mode-host, the helper it runs them through, is missing beside Codex on the computer. Reinstall Codex, or choose a complete installation.".into()
    } else {
        format!("Codex warns: {message}")
    }
}
/// Codex couldn't start Ophio's tool server for this run.
fn tools_failed(error: &str) -> String {
    let error: String = error
        .chars()
        .filter(|c| !c.is_control())
        .take(300)
        .collect();
    let error = error.trim();
    let mut text = "Codex couldn’t load Ophio’s tools, so in this chat it can’t show you pictures or previews, use checklists or ask for more access. Updating Ophio usually fixes this.".to_owned();
    if !error.is_empty() {
        text.push_str(" Codex says: ");
        text.push_str(error);
    }
    text
}
/// Part of something still under way, which Codex sends again whole once
/// it is done: a delta, or progress.
fn streamed(method: &str) -> bool {
    method.ends_with("Delta") || method.ends_with("/delta") || method.ends_with("/progress")
}
impl Actor {
    pub(crate) fn notification(
        &mut self,
        method: &str,
        params: &Value,
    ) -> Result<bool, HarnessError> {
        // The app server also reports child threads. Their status is handled
        // through native collab items; never let them replace the parent turn.
        if let Some(thread) = params["threadId"].as_str()
            && self.thread.as_deref() != Some(thread)
        {
            self.child_notification(method, params)?;
            return Ok(false);
        }
        self.results.observe(method, params);
        if method == "item/completed" {
            self.emit(HarnessEvent::Results {
                outcome: self.results.outcome(),
            })?;
        }
        match method {
            "turn/started" => {
                let turn: Turn = serde_json::from_value(params["turn"].clone())
                    .map_err(|_| HarnessError::Protocol("invalid turn notification".into()))?;
                if self.computer.is_some() && self.finished_turns.contains(&turn.id) {
                    return Ok(false);
                }
                self.observe_turn(turn.id);
                self.turn_exit = None;
                self.usage_limited = false;
                self.signed_out = false;
                self.emit(HarnessEvent::TurnStarted)?;
            }
            "turn/completed" => {
                let turn: Turn = serde_json::from_value(params["turn"].clone())
                    .map_err(|_| HarnessError::Protocol("invalid turn notification".into()))?;
                if self.turn.as_deref().is_some_and(|id| id != turn.id) {
                    return Err(HarnessError::Protocol(
                        "completion belongs to another turn".into(),
                    ));
                }
                if self.finished_turns.contains(&turn.id) {
                    return Ok(false);
                }
                self.finished_turns.push_back(turn.id.clone());
                if self.finished_turns.len() > 64 {
                    self.finished_turns.pop_front();
                }
                self.turn = None;
                self.computer_turn.send_replace(None);
                self.file_changes.clear();
                if turn.status == "failed" {
                    self.usage_limit(&params["turn"]["error"])?;
                    self.sign_in(&params["turn"]["error"], false)?;
                }
                // Keep the in-flight start fenced until its response arrives.
                self.starting = self
                    .pending
                    .values()
                    .any(|(_, p)| matches!(p, crate::Pending::Turn(..)));
                self.turn_exit = Some(match turn.status.as_str() {
                    "completed" => RunExit::Completed,
                    "interrupted" => RunExit::Interrupted,
                    "failed" => RunExit::Failed {
                        reason: params["turn"]["error"]["message"]
                            .as_str()
                            .unwrap_or("Codex ended this turn with an error")
                            .to_owned(),
                    },
                    _ => RunExit::Unknown {
                        reason: "Codex ended this turn without saying whether it succeeded".into(),
                    },
                });
                for (_, approval) in self.approvals.drain() {
                    self.events
                        .try_send(HarnessEvent::ApprovalClosed {
                            native_request_id: approval.id.key(),
                            outcome: None,
                        })
                        .map_err(|_| {
                            HarnessError::Protocol("approval receiver unavailable".into())
                        })?;
                }
                self.emit(HarnessEvent::TurnCompleted {
                    usage: self.usage.clone(),
                })?;
                let unsuccessful = match self.turn_exit {
                    Some(RunExit::Failed { .. }) => Some("Codex ended this turn with an error"),
                    Some(RunExit::Unknown { .. }) => {
                        Some("Codex ended this turn without saying whether it succeeded")
                    }
                    _ => None,
                };
                if let Some(text) = unsuccessful {
                    self.emit(HarnessEvent::Warning { text: text.into() })?;
                }
                return Ok(true);
            }
            "turn/plan/updated" => {
                if let Some(steps) = self.turn_plan(params) {
                    self.emit(HarnessEvent::PlanUpdated { steps })?;
                }
            }
            "thread/tokenUsage/updated" => {
                let usage: Usage = serde_json::from_value(params["tokenUsage"]["last"].clone())
                    .map_err(|_| {
                        HarnessError::Protocol("invalid token usage notification".into())
                    })?;
                // A count the phone cannot represent is not reported.
                let count = |n: u64| Some(n).filter(|n| *n <= protocol::MAX_SAFE_INTEGER);
                self.usage = Some(UsageSummary {
                    input_tokens: count(usage.input_tokens),
                    output_tokens: count(usage.output_tokens),
                    duration_ms: None,
                    reported_cost: None,
                });
            }
            "item/agentMessage/delta" => self.emit(HarnessEvent::AgentTextDelta {
                message_key: text(params, "itemId"),
                text: text(params, "delta"),
            })?,
            "item/started" | "item/completed" => {
                let item = &params["item"];
                let kind = item["type"].as_str().unwrap_or_default();
                let completed = method == "item/completed";
                if self.computer.is_some()
                    && let Some(bridge) = &self.spec.bridge
                    && !crate::computer::allowed(item, &bridge.server_name)
                {
                    // Whatever let it through, the run ends here.
                    let reason = crate::computer::stopped(item);
                    self.turn_exit = Some(RunExit::Failed {
                        reason: reason.clone(),
                    });
                    return Err(HarnessError::Unsupported(reason));
                }
                self.track_item(item, completed);
                match kind {
                    "agentMessage" if completed => self.emit(HarnessEvent::AgentMessage {
                        message_key: text(item, "id"),
                        text: text(item, "text"),
                    })?,
                    "agentMessage" | "userMessage" | "reasoning" | "plan" => {}
                    // The item form of thread/compacted, not a tool step.
                    "contextCompaction" => {}
                    "collabAgentToolCall" => {
                        if let Some(agents) = item["agentsStates"].as_object() {
                            for (id, state) in agents {
                                let state = match state["status"].as_str() {
                                    Some("running") | Some("pendingInit") => ChildState::Active,
                                    Some("completed") => ChildState::Completed,
                                    Some("errored") => ChildState::Failed,
                                    Some("shutdown") => ChildState::Stopped,
                                    _ => ChildState::Unknown,
                                };
                                self.emit(HarnessEvent::Child {
                                    lifetime: None,
                                    native_ref: id.clone(),
                                    label: text(item, "tool"),
                                    state,
                                })?;
                            }
                        }
                        self.activity(item, kind, completed)?;
                    }
                    "subAgentActivity" => self.emit(HarnessEvent::Child {
                        lifetime: None,
                        native_ref: text(item, "agentThreadId"),
                        label: text(item, "agentPath"),
                        state: ChildState::Unknown,
                    })?,
                    "commandExecution" | "fileChange" | "mcpToolCall" | "dynamicToolCall"
                    | "webSearch" | "imageView" | "imageGeneration" | "functionCallOutput" => {
                        self.activity(item, kind, completed)?
                    }
                    other => {
                        if self.unknown.insert(format!("item {other}")) {
                            self.emit(HarnessEvent::Warning {
                                text: format!(
                                    "Codex reported a step this version does not read ({other})"
                                ),
                            })?;
                        }
                    }
                }
            }
            "serverRequest/resolved" => self.resolved(params)?,
            "error" => {
                self.sign_in(&params["error"], params["willRetry"] == true)?;
                if !self.usage_limit(&params["error"])? {
                    // Keep Codex's own words; they usually say what went wrong.
                    let said = params["error"]["message"]
                        .as_str()
                        .map(str::trim)
                        .filter(|m| !m.is_empty());
                    let again = params["willRetry"] == true;
                    self.emit(HarnessEvent::Warning {
                        text: match (said, again) {
                            (Some(m), true) => {
                                format!("Codex hit an error and is trying again: {m}")
                            }
                            (Some(m), false) => format!("Codex reported an error: {m}"),
                            (None, true) => "Codex hit an error and is trying again".into(),
                            (None, false) => "Codex reported an error".into(),
                        },
                    })?;
                }
            }
            "account/rateLimits/updated" => self.rate_limits.update(&params["rateLimits"]),
            "configWarning" => {
                if let Some(reason) = crate::readiness::sandbox_warning(params) {
                    *self
                        .readiness_warning
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(reason.clone());
                    self.emit(HarnessEvent::ReadinessWarning { reason })?;
                }
                let summary = text(params, "summary");
                if self.unknown.insert(format!("config {summary}")) {
                    self.emit(HarnessEvent::Warning {
                        text: format!("Codex reports a configuration problem: {summary}"),
                    })?;
                }
            }
            "warning" => {
                let message: String = text(params, "message")
                    .chars()
                    .filter(|c| !c.is_control())
                    .take(1000)
                    .collect();
                if !message.is_empty()
                    && !crate::modes::is_own_feature_warning(&message)
                    && self.unknown.insert(format!("warning {message}"))
                {
                    self.emit(HarnessEvent::Warning {
                        text: plain_warning(&message),
                    })?;
                }
            }
            "deprecationNotice" => {
                let notice: String = [text(params, "summary"), text(params, "details")]
                    .join(" ")
                    .chars()
                    .filter(|c| !c.is_control())
                    .take(1000)
                    .collect();
                let notice = notice.trim();
                if !notice.is_empty() && self.unknown.insert(format!("deprecation {notice}")) {
                    self.emit(HarnessEvent::Warning {
                        text: format!("Codex notes: {notice}"),
                    })?;
                }
            }
            // Codex leaves out a tool server that fails to start and carries
            // on. When that is Ophio's own, the agent can't show the person
            // anything or ask for more, so say so rather than fail quietly.
            "mcpServer/startupStatus/updated" => {
                if params["status"] == "failed"
                    && let Some(bridge) = &self.spec.bridge
                    && params["name"] == bridge.server_name.as_str()
                    && self.unknown.insert("ophio tools failed".into())
                {
                    self.emit(HarnessEvent::Warning {
                        text: tools_failed(&text(params, "error")),
                    })?;
                }
            }
            // Nothing in the app follows Codex's thread goals.
            "thread/goal/updated" | "thread/goal/cleared" => {}
            // A helper's thread, which may ask for approvals of its own.
            "thread/started" => {
                if let Some(id) = params["thread"]["id"].as_str() {
                    self.adopt_child(id);
                }
            }
            "skills/changed"
            | "thread/status/changed"
            | "thread/name/updated"
            | "thread/settings/updated"
            | "thread/compacted"
            | "remoteControl/status/changed"
            | "item/reasoning/summaryTextDelta"
            | "item/reasoning/textDelta"
            | "item/reasoning/summaryPartAdded"
            | "item/fileChange/patchUpdated"
            | "item/commandExecution/terminalInteraction"
            | "turn/diff/updated"
            | "hook/started"
            | "hook/completed"
            | "account/updated"
            | "thread/readState/changed"
            | "turn/moderationMetadata" => {}
            // A running step's output as it streams, such as a command's
            // (`item/commandExecution/outputDelta`, from Codex 0.16x). The
            // step's finished item carries all of it.
            other if streamed(other) => {}
            other => {
                // Newer app servers add notifications; say so once per kind
                // rather than on every occurrence.
                if self.unknown.insert(other.to_owned()) {
                    self.emit(HarnessEvent::Warning {
                        text: format!(
                            "Codex sent an update Ophio doesn't know yet ({other}). The task carries on; an Ophio update will read it."
                        ),
                    })?;
                }
            }
        }
        Ok(false)
    }
    /// A helper, a replay or a late update must not replace this turn's plan.
    fn turn_plan(&self, params: &Value) -> Option<Vec<ProgressStep>> {
        let turn = self.turn.as_ref()?;
        if params["threadId"].as_str()? != self.thread.as_deref()?
            || params["turnId"].as_str()? != turn
            || self.finished_turns.contains(turn)
        {
            return None;
        }
        let plan = params["plan"].as_array()?;
        let steps: Vec<_> = plan.iter().filter_map(plan_step).take(20).collect();
        // An empty plan is one it dropped; one Ophio can't read says nothing.
        (plan.is_empty() || !steps.is_empty()).then_some(steps)
    }

    /// What a helper's thread reports: only what its approvals need.
    fn child_notification(&mut self, method: &str, params: &Value) -> Result<(), HarnessError> {
        match method {
            "item/started" | "item/completed" => {
                self.track_item(&params["item"], method == "item/completed")
            }
            "serverRequest/resolved" => self.resolved(params)?,
            _ => {}
        }
        Ok(())
    }
    /// Keeps what a file change plans to change for its approval, and notes
    /// the threads of helpers an item started.
    fn track_item(&mut self, item: &Value, completed: bool) {
        match item["type"].as_str() {
            Some("fileChange") => {
                let id = text(item, "id");
                if completed {
                    self.file_changes.remove(&id);
                } else if self.file_changes.len() < 64 {
                    self.file_changes
                        .insert(id, crate::approval::planned_changes(item));
                }
            }
            Some("collabAgentToolCall") => {
                let receivers = item["receiverThreadIds"].as_array().into_iter().flatten();
                let states = item["agentsStates"]
                    .as_object()
                    .into_iter()
                    .flat_map(|states| states.keys());
                for id in receivers
                    .filter_map(Value::as_str)
                    .chain(states.map(String::as_str))
                {
                    self.adopt_child(id);
                }
            }
            Some("subAgentActivity") => {
                if let Some(id) = item["agentThreadId"].as_str() {
                    self.adopt_child(id);
                }
            }
            _ => {}
        }
    }
    /// Every thread on this run's own app-server is this run's or one of its
    /// helpers'.
    fn adopt_child(&mut self, id: &str) {
        if self.thread.as_deref() != Some(id) && self.children.len() < 64 {
            self.children.insert(id.to_owned());
        }
    }
    fn resolved(&mut self, params: &Value) -> Result<(), HarnessError> {
        let id: Id = serde_json::from_value(params["requestId"].clone())
            .map_err(|_| HarnessError::Protocol("invalid resolved request id".into()))?;
        if self.approvals.remove(&id.key()).is_some() {
            // The verified v2 notification carries no decision. Our own
            // responses already removed the request; only unsolicited
            // resolution/cleanup should be reported as closed elsewhere.
            self.emit(HarnessEvent::ApprovalClosed {
                native_request_id: id.key(),
                outcome: None,
            })?;
        }
        Ok(())
    }
    /// Report a refusal for usage once per turn, with the reset time of the
    /// exhausted rate-limit windows. Returns whether `error` was one.
    fn usage_limit(&mut self, error: &Value) -> Result<bool, HarnessError> {
        if !crate::limits::usage_limit_exceeded(error) {
            return Ok(false);
        }
        if !std::mem::replace(&mut self.usage_limited, true) {
            self.emit(HarnessEvent::UsageNotice {
                text: "Codex reports the usage limit is reached".into(),
            })?;
            self.emit(HarnessEvent::UsageLimited {
                resets_at: self.rate_limits.resets_at(),
            })?;
        }
        Ok(true)
    }
    /// Report a refusal for want of a sign-in once per turn.
    fn sign_in(&mut self, error: &Value, will_retry: bool) -> Result<(), HarnessError> {
        if crate::limits::sign_in_lost(error, will_retry)
            && !std::mem::replace(&mut self.signed_out, true)
        {
            self.emit(HarnessEvent::SignedOut {
                reason: "Codex's ChatGPT sign-in was refused".into(),
            })?;
        }
        Ok(())
    }
    fn activity(&self, item: &Value, kind: &str, completed: bool) -> Result<(), HarnessError> {
        self.emit(HarnessEvent::Activity {
            key: text(item, "id"),
            tool: item["tool"].as_str().unwrap_or(kind).into(),
            summary: step_summary(item, kind, completed),
            status: activity_status(item, kind, completed),
            detail: item["command"]
                .as_str()
                .map(
                    |command| match item["aggregatedOutput"].as_str().filter(|s| !s.is_empty()) {
                        Some(output) => format!("{command}\n{output}"),
                        None => command.to_owned(),
                    },
                )
                .or_else(|| {
                    if kind == "fileChange" || kind == "collabAgentToolCall" {
                        Some(item.to_string())
                    } else {
                        item.get("arguments").map(Value::to_string)
                    }
                }),
            evidence: activity_evidence(item, kind, completed),
        })
    }
}

fn activity_evidence(item: &Value, kind: &str, completed: bool) -> Option<ActivityEvidence> {
    let not_executed = completed && item["status"] == "declined";
    let (command, output) = if kind == "commandExecution" {
        (
            item["command"].as_str().map(str::to_owned),
            item["aggregatedOutput"]
                .as_str()
                .filter(|output| completed && !output.is_empty())
                .map(str::to_owned),
        )
    } else {
        (None, None)
    };
    (command.is_some() || output.is_some() || not_executed).then_some(ActivityEvidence {
        command,
        output,
        not_executed,
    })
}

fn activity_status(item: &Value, kind: &str, completed: bool) -> ActivityStatus {
    match item["status"].as_str() {
        Some("failed" | "declined") => ActivityStatus::Failed,
        // A completed command can still have exited unsuccessfully.
        _ if completed
            && kind == "commandExecution"
            && item["exitCode"].as_i64().is_some_and(|code| code != 0) =>
        {
            ActivityStatus::Failed
        }
        Some("completed") => ActivityStatus::Succeeded,
        Some("inProgress") => ActivityStatus::Running,
        _ if !completed => ActivityStatus::Running,
        _ => ActivityStatus::Unknown,
    }
}

/// What a step is called where the person reads it, as Claude Code's are:
/// its name while it runs, and "… finished" once it has. Codex's own names for
/// its kinds of step, such as `commandExecution`, mean nothing to the person;
/// a tool keeps the name it was given.
/// What the step does, the same words while it runs and when it is over. One
/// with nothing to say but its kind says when it finished.
fn step_summary(item: &Value, kind: &str, completed: bool) -> String {
    use ports::step_words::{command_words, file_words, step_words};
    match kind {
        "commandExecution" => {
            if let Some(command) = item["command"].as_str() {
                return command_words(command);
            }
        }
        "fileChange" => {
            if let Some(changes) = item["changes"].as_array().filter(|c| !c.is_empty()) {
                return file_words(changes.iter().filter_map(|c| c["path"].as_str()));
            }
        }
        "webSearch" => return step_words("WebSearch", item).unwrap_or_default(),
        _ => {}
    }
    let name = match kind {
        "commandExecution" => "Command",
        "fileChange" => "File change",
        "webSearch" => "Web search",
        "imageView" => "Image view",
        "imageGeneration" => "Image generation",
        "functionCallOutput" => "Tool result",
        "collabAgentToolCall" => ports::HELPER_STEP,
        _ => item["tool"]
            .as_str()
            .filter(|tool| !tool.is_empty())
            .unwrap_or("Step"),
    };
    if completed {
        format!("{name} finished")
    } else {
        name.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn activity_evidence_keeps_command_output_and_native_decline_separate() {
        let command = "cd app\ncargo test";
        let output = "cargo clippy\nSome tests failed";
        let item = json!({"command": command, "aggregatedOutput": output, "status": "failed"});
        let evidence = activity_evidence(&item, "commandExecution", true).unwrap();
        assert_eq!(evidence.command.as_deref(), Some(command));
        assert_eq!(evidence.output.as_deref(), Some(output));
        assert!(!evidence.not_executed);
        assert!(activity_evidence(&item, "fileChange", true).is_none());
        let declined = json!({"status": "declined"});
        assert!(
            activity_evidence(&declined, "fileChange", true)
                .unwrap()
                .not_executed
        );
        assert!(activity_evidence(&declined, "fileChange", false).is_none());
    }

    #[test]
    fn a_finished_command_with_a_nonzero_exit_is_a_failed_step() {
        let status = |item, completed| activity_status(&item, "commandExecution", completed);
        for code in [1, -1] {
            assert_eq!(
                status(json!({"status": "completed", "exitCode": code}), true),
                ActivityStatus::Failed
            );
        }
        assert_eq!(status(json!({"exitCode": 7}), true), ActivityStatus::Failed);
        assert_eq!(
            status(json!({"status": "completed", "exitCode": 0}), true),
            ActivityStatus::Succeeded
        );
        assert_eq!(
            status(json!({"status": "inProgress", "exitCode": null}), false),
            ActivityStatus::Running
        );
        // Keep the terminal status that allows the service to annotate an
        // explicit denial using the matching approval, with no exit needed.
        assert_eq!(
            status(json!({"status": "declined", "exitCode": null}), true),
            ActivityStatus::Failed
        );
    }
}
