// SPDX-License-Identifier: Apache-2.0
//! Lifetimes for the helpers of one parent run. Only the service prepares a
//! launch spec, including its folder, native account, and containment. This
//! executor does not infer any of those from bridge input or start a task.
use crate::error;
use ports::{HarnessAdapter, HarnessError, HarnessEvent, RunSpec, RunStarted, harness::RunExit};
use protocol::{
    ErrorCode, ProtocolError, RunId,
    capability::HarnessKind,
    model::{LaunchPolicy, TaskMode},
    model_tools::HelperChoice,
};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::{oneshot, watch};

const CONCURRENCY: usize = 2;
// Start stopping the helper at ten minutes. The caller waits at most one
// STOP_LIMIT longer for cleanup; the bridge and native tool timers must leave
// room for both, plus preparing the launch and returning the reply.
const CALL_LIMIT: Duration = Duration::from_secs(10 * 60);
const STOP_LIMIT: Duration = Duration::from_secs(10);
const TERMINATE_LIMIT: Duration = Duration::from_secs(5);
const RETRY_DELAY: Duration = Duration::from_millis(250);
// Ingress counts characters; this is only a byte backstop for that prompt
// plus the instructions the service adds before launching the helper.
const MAX_PROMPT_BYTES: usize = 4 * ports::bridge::MAX_HELPER_PROMPT + 1024;
const MAX_REPLY_BYTES: usize = 16 * 1024;

type Reply = Result<String, ProtocolError>;

/// An immutable allowlist and all the owned child processes for one parent.
pub(crate) struct HelperRunSet {
    parent_id: RunId,
    choices: Vec<HelperChoice>,
    state: Arc<Mutex<State>>,
}

#[derive(Default)]
struct State {
    closed: bool,
    uncertain: bool,
    active: HashMap<RunId, Arc<Child>>,
}

#[derive(Default)]
struct Child {
    cancelled: watch::Sender<bool>,
    ended: watch::Sender<Option<bool>>,
}

impl Child {
    fn cancel(&self) {
        self.cancelled.send_replace(true);
    }
}

/// Dropping the bridge request must stop the process, not the worker that
/// watches and reaps it. Owned by the waiting request, never by the worker.
struct CancelOnDrop(Arc<Child>);
impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

impl HelperRunSet {
    pub(crate) fn new(parent_id: RunId, choices: Vec<HelperChoice>) -> Self {
        Self {
            parent_id,
            choices,
            state: Arc::new(Mutex::new(State::default())),
        }
    }

    /// `slot` is the allowlist position (zero-based), never a native model ID.
    /// Every field of `spec` is prepared by the host, not deserialized from the bridge.
    /// Hold the helper's temporary directory until the worker confirms teardown.
    pub(crate) async fn run(
        &self,
        adapter: Arc<dyn HarnessAdapter>,
        slot: usize,
        spec: RunSpec,
        launch_files: impl Send + 'static,
    ) -> Reply {
        self.validate(adapter.as_ref(), slot, &spec)?;
        let writable = spec.mode == TaskMode::Work;
        let id = spec.run_id;
        let child = Arc::new(Child::default());
        {
            let mut state = self.state.lock().unwrap();
            if state.closed {
                return Err(ended());
            }
            if state.uncertain {
                return Err(unknown());
            }
            if state.active.contains_key(&id) {
                return Err(error(
                    ErrorCode::Conflict,
                    "That helper is already running.",
                ));
            }
            if state.active.len() >= CONCURRENCY {
                return Err(error(
                    ErrorCode::LimitExceeded,
                    "Two helpers are already running for this turn. Wait for one to finish before asking another.",
                ));
            }
            state.active.insert(id, child.clone());
        }
        let _cancel_on_drop = CancelOnDrop(child.clone());
        let worker_child = child.clone();
        let state = self.state.clone();
        let (reply, result) = oneshot::channel();
        let deadline = tokio::time::Instant::now() + CALL_LIMIT;
        tokio::spawn(async move {
            let answer = execute(adapter, spec, &worker_child).await;
            // Its files may be settled as they go, which reads and may write
            // the person's sign-in under a lock: not on this thread.
            let _ = tokio::task::spawn_blocking(move || drop(launch_files)).await;
            let mut state = state.lock().unwrap();
            let uncertain = answer
                .as_ref()
                .is_err_and(|e| e.code == ErrorCode::OutcomeUnknown);
            state.uncertain |= uncertain;
            state.active.remove(&id);
            worker_child.ended.send_replace(Some(!uncertain));
            let answer = if state.closed || *worker_child.cancelled.borrow() {
                Err(ended())
            } else {
                answer
            };
            let _ = reply.send(answer);
        });
        match tokio::time::timeout_at(deadline, result).await {
            Ok(Ok(answer)) => answer,
            Ok(Err(_)) => Err(unknown()),
            Err(_) => {
                child.cancel();
                // Let a normal cleanup finish before the parent can act on a
                // timeout. If it takes longer, keep the worker and slot alive
                // and say that stopping has not been confirmed.
                let stopped = matches!(
                    tokio::time::timeout(STOP_LIMIT, wait_ended(&child)).await,
                    Ok(Ok(()))
                );
                Err(call_expired(stopped, writable))
            }
        }
    }

    /// Synchronously deny new requests, then signal every already-admitted child.
    pub(crate) fn close(&self) {
        let mut state = self.state.lock().unwrap();
        state.closed = true;
        for child in state.active.values() {
            child.cancel();
        }
    }

    /// When the parent ends, attempt to confirm every child's exit. A timeout
    /// does not abandon the workers and must not be reported as a confirmed stop.
    pub(crate) async fn stop_all(&self) -> Result<(), ProtocolError> {
        self.close();
        let children: Vec<_> = self
            .state
            .lock()
            .unwrap()
            .active
            .values()
            .cloned()
            .collect();
        tokio::time::timeout(STOP_LIMIT, async {
            for child in children {
                wait_ended(&child).await?;
            }
            Ok::<(), ProtocolError>(())
        })
        .await
        .map_err(|_| unknown())??;
        if self.state.lock().unwrap().uncertain {
            return Err(unknown());
        }
        Ok(())
    }

    fn validate(
        &self,
        adapter: &dyn HarnessAdapter,
        slot: usize,
        spec: &RunSpec,
    ) -> Result<(), ProtocolError> {
        let choice = self.choices.get(slot).ok_or_else(|| {
            error(
                ErrorCode::PermissionDenied,
                "That helper was not selected for this turn.",
            )
        })?;
        if !matches!(
            choice.harness,
            HarnessKind::ClaudeCode | HarnessKind::Codex | HarnessKind::Antigravity
        ) {
            return Err(error(
                ErrorCode::Unsupported,
                "This tool cannot enforce Ophio's read-only helper policy.",
            ));
        }
        if adapter.kind() != choice.harness
            || spec.model.as_ref() != Some(&choice.model)
            || spec.effort != choice.effort
        {
            return Err(error(
                ErrorCode::PermissionDenied,
                "That helper does not match the model and effort selected for this turn.",
            ));
        }
        let Some(sandbox) = spec.sandbox.as_ref().filter(|s| s.is_managed_helper()) else {
            return Err(error(
                ErrorCode::PermissionDenied,
                "The computer did not isolate the helper from personal tools and other folders.",
            ));
        };
        let expected = match (sandbox.managed_helper_writes(), choice.harness) {
            (false, _) => (TaskMode::Ask, None),
            (true, HarnessKind::ClaudeCode) => (TaskMode::Work, Some(LaunchPolicy::AcceptEdits)),
            (true, HarnessKind::Codex) => (TaskMode::Work, Some(LaunchPolicy::Sandboxed)),
            _ => {
                return Err(error(
                    ErrorCode::Unsupported,
                    "This tool cannot confine helper edits.",
                ));
            }
        };
        if spec.run_id == self.parent_id
            || !spec.cwd.is_absolute()
            || (spec.mode, spec.launch_policy) != expected
            || spec.resume_session.is_some()
            || spec.resume_from_mode.is_some()
            || spec.mission.is_some()
            || spec.branch.is_some()
            || spec.start.is_some()
            || spec.bridge.is_some()
            || spec.project_settings
            || spec.github.is_some()
            || spec.scratch.is_some()
            || spec.attached.is_some()
            || spec.questions
            || spec.web
            || !spec.prompt.images.is_empty()
            || !spec.helper_policy.as_ref().is_some_and(Vec::is_empty)
            || !(spec.env.0.is_empty()
                || matches!(spec.env.0.as_slice(), [(name, value)] if name == ports::TASK_ENV && value == &spec.task_id.to_string()))
        {
            return Err(error(
                ErrorCode::PermissionDenied,
                "The computer did not prepare a fresh helper with the required limits.",
            ));
        }
        if spec.prompt.text.len() > MAX_PROMPT_BYTES {
            return Err(error(
                ErrorCode::LimitExceeded,
                "The helper request is too long.",
            ));
        }
        if spec.prompt.text.trim().is_empty() {
            return Err(error(
                ErrorCode::InvalidRequest,
                "Tell the helper what to look into.",
            ));
        }
        Ok(())
    }
}

impl Drop for HelperRunSet {
    fn drop(&mut self) {
        self.close();
    }
}

async fn wait_ended(child: &Child) -> Result<(), ProtocolError> {
    let mut ended = child.ended.subscribe();
    if *ended
        .wait_for(Option::is_some)
        .await
        .map_err(|_| unknown())?
        != Some(true)
    {
        return Err(unknown());
    }
    Ok(())
}

fn call_expired(stopped: bool, writable: bool) -> ProtocolError {
    let status = if stopped {
        "Ophio confirmed it stopped."
    } else {
        "Ophio has not confirmed that it stopped."
    };
    let edits = if writable {
        " It may have changed project files. Check for partial changes before continuing."
    } else {
        ""
    };
    error(
        ErrorCode::Expired,
        format!("The helper reached its ten-minute limit. {status}{edits}"),
    )
}

fn ended() -> ProtocolError {
    error(
        ErrorCode::Expired,
        "The helper was stopped or its parent turn ended.",
    )
}

fn unknown() -> ProtocolError {
    error(
        ErrorCode::OutcomeUnknown,
        "Ophio has not confirmed that the helper stopped.",
    )
}

async fn execute(adapter: Arc<dyn HarnessAdapter>, spec: RunSpec, child: &Child) -> Reply {
    let mut cancelled = child.cancelled.subscribe();
    if *cancelled.borrow() {
        return Err(ended());
    }
    // Do not drop start_run on cancellation. It may already have spawned
    // while waiting for containment setup. If it eventually returns a control,
    // this worker will stop the process without anyone waiting at the bridge.
    let mut started = adapter.start_run(spec).await.map_err(|e| match e {
        HarnessError::NotInstalled(_)
        | HarnessError::Unsupported(_)
        | HarnessError::Outdated { .. } => error(
            ErrorCode::Unsupported,
            "The selected tool could not enforce the helper's launch limits.",
        )
        .with_update(e.update()),
        HarnessError::AccountNotReady(_) => error(
            ErrorCode::AccountNotReady,
            "The selected helper's tool is not signed in.",
        ),
        // If starting failed after launch, the adapter may not have been
        // able to hand back a control. Do not certify termination from that.
        HarnessError::Io(_) | HarnessError::Protocol(_) => unknown(),
        _ => error(
            ErrorCode::NativeFailure,
            "The selected helper could not start.",
        ),
    })?;
    let control = started.control.clone();
    let mut turn_completed = false;
    let mut last_answer = None;
    let shutdown = control.shutdown();
    tokio::pin!(shutdown);
    let mut shutdown_finished = false;
    let failure = loop {
        tokio::select! {
            biased;
            _ = cancelled.wait_for(|v| *v) => break ended(),
            result = &mut shutdown, if turn_completed && !shutdown_finished => {
                if result.is_err() {
                    break unknown();
                }
                shutdown_finished = true;
            }
            event = started.events.recv() => match event {
                Some(HarnessEvent::AgentMessage { text, .. }) if !turn_completed => {
                    last_answer = Some(bounded_text(&text));
                }
                Some(HarnessEvent::TurnCompleted { .. }) => {
                    turn_completed = true;
                    control.close_admission();
                }
                Some(HarnessEvent::TurnStarted) if turn_completed => {
                    break error(ErrorCode::NativeFailure, "The helper started an unexpected second turn.");
                }
                Some(HarnessEvent::ApprovalRequested(_) | HarnessEvent::Child { .. }) => {
                    // These runs get neither a phone approval route nor permission
                    // to delegate. Never turn a child request into a parent grant.
                    break error(ErrorCode::PermissionDenied, "The helper requested work outside its allowed permissions.");
                }
                // A tool that can't turn its own helpers off (Antigravity)
                // shows one starting only as a step: the helper is stopped,
                // as it would be for asking to delegate.
                Some(HarnessEvent::Activity { tool, .. }) if tool == ports::HELPER_STEP => {
                    break error(ErrorCode::PermissionDenied, "The helper requested work outside its allowed permissions.");
                }
                Some(HarnessEvent::Exited { exit, outcome }) => return match exit {
                    RunExit::Completed if turn_completed && nothing_left(outcome.as_ref()) => {
                        last_answer.filter(|answer| !answer.is_empty()).ok_or_else(|| error(ErrorCode::NativeFailure, "The helper finished without a reply."))
                    }
                    RunExit::Completed | RunExit::Unknown { .. } => Err(unknown()),
                    RunExit::Interrupted => Err(ended()),
                    RunExit::Failed { .. } => Err(error(ErrorCode::NativeFailure, "The helper did not finish successfully.")),
                },
                Some(HarnessEvent::ParentEnded { .. } | HarnessEvent::CleanupPending) | None => break unknown(),
                // Stream fragments, tools, usage, raw errors, and results never
                // travel to the calling model or the parent's transcript.
                _ => {}
            }
        }
    };
    if !stop_started(&mut started).await {
        return Err(unknown());
    }
    // An unexpected end (left background work, a closed stream, a failed
    // shutdown) is no longer unknown once Ophio has stopped the helper.
    Err(if failure.code == ErrorCode::OutcomeUnknown {
        error(
            ErrorCode::NativeFailure,
            "The helper did not finish cleanly. Ophio stopped it.",
        )
    } else {
        failure
    })
}

/// An exit outcome that leaves nothing the helper started still running.
fn nothing_left(outcome: Option<&protocol::model::RunOutcome>) -> bool {
    outcome.is_none_or(|o| o.still_active.is_empty() && o.unknowns.is_empty())
}

/// Keep the slot occupied and the event channel drained until the native
/// process actually ends. A bounded attempt can fail without losing ownership.
/// Whether the stop was confirmed: forced termination confirms it, and so
/// does an exit that leaves nothing running; an unknown exit does not.
async fn stop_started(started: &mut RunStarted) -> bool {
    started.control.close_admission();
    let mut disconnected = false;
    loop {
        let terminate = tokio::time::timeout(TERMINATE_LIMIT, started.control.terminate());
        tokio::pin!(terminate);
        loop {
            tokio::select! {
                biased;
                result = &mut terminate => {
                    if matches!(result, Ok(Ok(()))) {
                        // Force termination confirms the owned processes ended.
                        // While the event stream is still open, wait for the
                        // adapter's final sandbox cleanup before dropping its files.
                        if !disconnected {
                            loop {
                                match started.events.recv().await {
                                    Some(HarnessEvent::Exited { .. }) | None => break,
                                    _ => {}
                                }
                            }
                        }
                        return true;
                    }
                    break;
                }
                event = started.events.recv(), if !disconnected => match event {
                    Some(HarnessEvent::Exited { exit, outcome }) => {
                        return !matches!(exit, RunExit::Unknown { .. })
                            && nothing_left(outcome.as_ref());
                    }
                    None => disconnected = true,
                    _ => {}
                }
            }
        }
        tokio::time::sleep(RETRY_DELAY).await;
    }
}

/// What the asking agent reads at the end of a reply too long to pass on
/// whole, so it never takes half an answer for all of it.
const CUT_REPLY: &str = "\n\n[Ophio left out the rest of this reply. Ask for a shorter one, or for the part missing here.]";

fn bounded_text(text: &str) -> String {
    let mut plain = String::new();
    // Where the reply is cut if it turns out not to fit.
    let mut room = 0;
    for c in text
        .chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
    {
        if plain.len() + c.len_utf8() > MAX_REPLY_BYTES {
            plain.truncate(room);
            return format!("{}{CUT_REPLY}", plain.trim());
        }
        plain.push(c);
        if plain.len() + CUT_REPLY.len() <= MAX_REPLY_BYTES {
            room = plain.len();
        }
    }
    plain.trim().to_owned()
}

#[cfg(test)]
#[path = "model_helper_run_tests.rs"]
mod tests;
