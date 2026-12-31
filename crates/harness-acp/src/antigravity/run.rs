// SPDX-License-Identifier: Apache-2.0
//! One Antigravity run over ACP: setting the session up as the task asks,
//! its turns, and the person's answers to what agy asks.
//!
//! agy ends a turn (`session/prompt` replies) while a command it started
//! is still running, then answers about that command by itself when it
//! finishes. So a turn is held open until such commands have ended and agy
//! has finished its reply to them.
use super::{
    adapter,
    approval::{self, PendingApproval},
    catalog, limits, protect, results,
};
use crate::io;
use async_trait::async_trait;
use ports::*;
use protocol::{
    command::{ApprovalDecision, MessageDelivery},
    model::{ActivityStatus, DeliveryState, ProgressState, ProgressStep, TaskMode, UsageSummary},
    time::Timestamp,
};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::PathBuf,
    process::ExitStatus,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::{
    process::{Child, ChildStdin, ChildStdout},
    sync::{mpsc, oneshot, watch},
    time::Instant,
};

/// agy's mode that asks before running commands or changing files.
pub(crate) const WORK_MODE: &str = "default";
/// agy's mode that plans without acting.
pub(crate) const PLAN_MODE: &str = "plan";
const PROTOCOL_VERSION: u64 = 1;
/// After the end of input, how long agy has to exit by itself.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(3);
/// Stop ends the run within this, whether or not agy confirms it.
const STOP_TIMEOUT: Duration = Duration::from_secs(5);
const MODE_UNCONFIRMED: &str = "Antigravity didn’t confirm the permission mode Ophio asked for, so Ophio didn’t send your message.";
const MODE_CHANGED: &str =
    "Antigravity switched itself to another permission mode, so Ophio stopped the turn.";
const UNASKED_EFFECT: &str =
    "Antigravity changed a file or ran a command without asking, so Ophio stopped the turn.";
const DENIED_EFFECT: &str =
    "Antigravity changed a file or ran a command after Ophio said no, so Ophio stopped the turn.";
const HOSTED_SEARCH: &str = "Antigravity searched the web through Google, and this chat’s internet is off, so Ophio stopped it. Turn the chat’s internet on if you want it to search.";
const NO_DECLINE: &str = "Antigravity asked to reach the internet, which this chat has off, and gave Ophio no way to decline just that once, so Ophio stopped the turn.";
/// A limited chat's copy of the Google sign-in holds no renewal token, so
/// agy can't renew it itself: Ophio renews it before each turn.
pub(crate) const LIMITED_SIGN_IN_LAPSED: &str = "Antigravity’s Google sign-in for this limited chat ran out. Send the message again and Ophio will renew it first.";
const SETTINGS_CHANGED: &str = "Antigravity changed one of the files that decide what it may do without asking you, so Ophio stopped it. Check its MCP servers, hooks, plugins and permission settings, on this computer and in the project’s .agents folder, before you start it again.";
/// How long agy has to answer a request, other than a turn.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
/// Starting or loading a session starts agy's MCP servers too.
const SESSION_TIMEOUT: Duration = Duration::from_secs(60);
/// A held turn ends once agy has been quiet this long after its last
/// command ended, if it sends no reply of its own about it.
const QUIET: Duration = Duration::from_secs(30);
const MAX_DETAIL: usize = 16 * 1024;

pub(crate) struct Launch {
    pub child: Child,
    pub container: Arc<containment::Container>,
    pub spec: RunSpec,
    pub api_key: bool,
    pub instructions: Option<String>,
    pub initial: Vec<Value>,
    pub bridge: Option<(tempfile::NamedTempFile, Value)>,
    pub temporary: Option<tempfile::TempDir>,
    /// The agy folder the run was given, if not the person's own.
    pub gemini_dir: Option<std::path::PathBuf>,
    /// Held in by Ophio's sandbox, launched as "don't ask": a limited chat.
    /// What the chat's access allows, the sandbox enforces, so agy's
    /// approvals are allowed by Ophio without asking the person, as Claude
    /// Code and Codex run there without asking. Its questions still go to
    /// the person, a change to the files that decide what agy may do is
    /// still refused, and with the internet off, so is reaching it.
    ///
    /// agy's own "proceed in sandbox" setting isn't used: that is agy's own
    /// sandbox for its commands, which isn't known to work inside Ophio's.
    pub held: bool,
}

pub(crate) fn start(launch: Launch) -> Result<RunStarted, HarnessError> {
    let Launch {
        mut child,
        container,
        spec,
        api_key,
        instructions,
        initial,
        bridge,
        temporary,
        gemini_dir,
        held,
    } = launch;
    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| HarnessError::Protocol("missing native stdin".into()))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| HarnessError::Protocol("missing native stdout".into()))?;
    let (events_tx, events) = mpsc::channel(256);
    let (normal_tx, normal_rx) = mpsc::channel(32);
    let (urgent_tx, urgent_rx) = mpsc::channel(8);
    let (done_tx, done_rx) = watch::channel(false);
    let closed = Arc::new(AtomicBool::new(false));
    let control = Arc::new(Control {
        normal: normal_tx,
        urgent: urgent_tx,
        done: done_rx,
        cwd: spec.cwd.clone(),
        process_id: child.id(),
        closed: closed.clone(),
        person_next: AtomicBool::new(false),
        container: container.clone(),
    });
    let guard = containment::Guard::new(container);
    let (bridge_file, bridge_server) = match bridge {
        Some((file, server)) => (Some(file), Some(server)),
        None => (None, None),
    };
    let worker_events = events_tx.clone();
    let worker_done = done_tx.clone();
    spawn_run_task(events_tx, done_tx, async move {
        let mut receipt = results::Results::default();
        receipt.kept_in(spec.sandbox.clone());
        let protected = protect::Protected::new(&spec.cwd, gemini_dir.as_deref());
        let mut actor = Actor {
            protected,
            child,
            stdin: Some(stdin),
            frames: io::Frames::new(stdout),
            events: worker_events,
            spec,
            api_key,
            held,
            authenticated: false,
            instructions,
            initial: Some(initial),
            hears: false,
            bridge: bridge_server,
            sequence: 0,
            pending: HashMap::new(),
            approvals: HashMap::new(),
            declined: HashSet::new(),
            queue: VecDeque::new(),
            session: None,
            replaying: false,
            config: Value::Null,
            listed_modes: Vec::new(),
            current_mode: None,
            setup: Setup::default(),
            planned: false,
            turn: None,
            turn_exit: None,
            cancelled_before_start: false,
            safety_stop: None,
            results: receipt,
            message: None,
            messages: 0,
            last_update: Instant::now(),
            usage_limited: false,
            signed_out: false,
            lapsed: false,
            closed,
        };
        // Kept until the run ends, so the bridge's file is removed even if
        // it never started, and agy's own temporary files go with the run.
        let _bridge = bridge_file;
        let _temporary = temporary;
        // Declared after the agent's handle, so a dropped task kills the
        // container before that handle lets the agent be reaped.
        let guard = guard;
        let exit = match actor.run(normal_rx, urgent_rx).await {
            Ok(exit) => exit,
            Err(error) => {
                io::kill(&mut actor.child);
                actor.turn_exit.clone().unwrap_or_else(|| RunExit::Failed {
                    reason: match error {
                        HarnessError::AccountNotReady(why) | HarnessError::Unsupported(why) => why,
                        other => other.to_string(),
                    },
                })
            }
        };
        // A stream can close or fail before agy sends a reply boundary.
        let _ = actor.flush_message();
        let exit = if matches!(exit, RunExit::Completed) && !actor.queue.is_empty() {
            RunExit::Failed {
                reason: "Antigravity closed before your follow-up messages reached it; send them again to continue".into(),
            }
        } else {
            exit
        };
        let ended = guard.end().await;
        if let Err(error) = &ended {
            tracing::warn!("{error}");
            let _ = actor
                .events
                .send(HarnessEvent::Warning {
                    text: containment::STILL_RUNNING.into(),
                })
                .await;
        }
        let _ = worker_done.send(true);
        for (key, _) in actor.approvals.drain() {
            let _ = actor
                .events
                .send(HarnessEvent::ApprovalClosed {
                    native_request_id: key,
                    outcome: None,
                })
                .await;
        }
        if ended.is_err() {
            let _ = actor.events.send(HarnessEvent::CleanupPending).await;
            guard.confirm_end().await;
        }
        let _ = actor.child.start_kill();
        let _ = actor.child.wait().await;
        if let Some(sandbox) = &actor.spec.sandbox
            && let Err(error) = sandbox.finished().await
        {
            let _ = actor
                .events
                .send(HarnessEvent::Warning {
                    text: match error {
                        HarnessError::SpawnFailed(why) => why,
                        other => other.to_string(),
                    },
                })
                .await;
        }
        exit
    });
    Ok(RunStarted { control, events })
}

/// Watch the entire run, including its cleanup. If the worker panics, its
/// containment guard still kills the agent, and the event stream still ends
/// with an exit rather than quietly disappearing.
fn spawn_run_task(
    events: mpsc::Sender<HarnessEvent>,
    done: watch::Sender<bool>,
    worker: impl Future<Output = RunExit> + Send + 'static,
) {
    let worker = tokio::spawn(worker);
    tokio::spawn(async move {
        let exit = worker.await.unwrap_or_else(|_| RunExit::Failed {
            reason: "Ophio hit an unexpected error while running Antigravity, so the run stopped."
                .into(),
        });
        let _ = done.send(true);
        let _ = events
            .send(HarnessEvent::Exited {
                exit,
                outcome: None,
            })
            .await;
    });
}

type Reply<T> = oneshot::Sender<Result<T, HarnessError>>;
enum Normal {
    /// The message, how to deliver it, and whether the person sent it.
    Send(
        MessageRef,
        Vec<Value>,
        MessageDelivery,
        bool,
        Reply<DeliveryState>,
    ),
    Approval(String, ApprovalDecision, Reply<()>),
}
enum Urgent {
    Interrupt(Reply<()>),
    Cancel(MessageRef, Reply<()>),
    Shutdown,
    Terminate(Reply<()>),
}

struct Control {
    normal: mpsc::Sender<Normal>,
    urgent: mpsc::Sender<Urgent>,
    done: watch::Receiver<bool>,
    cwd: PathBuf,
    process_id: Option<u32>,
    closed: Arc<AtomicBool>,
    /// The next message is the person's own; taken by that message.
    person_next: AtomicBool,
    container: Arc<containment::Container>,
}

impl Control {
    async fn interrupt_agent(&self) -> Result<(), HarnessError> {
        let (tx, rx) = oneshot::channel();
        self.urgent
            .send(Urgent::Interrupt(tx))
            .await
            .map_err(|_| HarnessError::NotActive)?;
        tokio::time::timeout(Duration::from_secs(10), rx)
            .await
            .map_err(|_| {
                HarnessError::Protocol("native interrupt acknowledgement timed out".into())
            })?
            .map_err(|_| HarnessError::NotActive)?
    }
}

#[async_trait]
impl RunControl for Control {
    fn process_id(&self) -> Option<u32> {
        self.process_id
    }
    fn containment(&self) -> Option<Containment> {
        Some(self.container.containment())
    }
    fn run_group(&self) -> Option<std::path::PathBuf> {
        self.container.group_dir().map(std::path::Path::to_path_buf)
    }
    async fn send_message(
        &self,
        message_ref: MessageRef,
        input: PromptInput,
        delivery: MessageDelivery,
    ) -> Result<DeliveryState, HarnessError> {
        // Taken first, so a refused message never leaves the mark for the next.
        let by_person = self.person_next.swap(false, Ordering::SeqCst);
        if self.closed.load(Ordering::SeqCst) {
            return Err(HarnessError::NotActive);
        }
        let input = adapter::prepare(&input, &self.cwd).await?;
        let (tx, rx) = oneshot::channel();
        self.normal
            .send(Normal::Send(message_ref, input, delivery, by_person, tx))
            .await
            .map_err(|_| HarnessError::NotActive)?;
        rx.await.map_err(|_| {
            HarnessError::Protocol("message delivery acknowledgement lost; outcome unknown".into())
        })?
    }
    async fn cancel_message(&self, message_ref: MessageRef) -> Result<(), HarnessError> {
        let (tx, rx) = oneshot::channel();
        self.urgent
            .send(Urgent::Cancel(message_ref, tx))
            .await
            .map_err(|_| HarnessError::MessageNotQueued)?;
        rx.await
            .map_err(|_| HarnessError::Protocol("Message withdrawal acknowledgement lost".into()))?
    }
    async fn interrupt(&self) -> Result<(), HarnessError> {
        let interrupted = self.interrupt_agent().await;
        if matches!(interrupted, Err(HarnessError::NotActive)) {
            self.container.retry_now();
        }
        interrupted
    }
    fn close_admission(&self) {
        self.closed.store(true, Ordering::SeqCst);
    }
    fn person_spoke(&self) {
        self.person_next.store(true, Ordering::SeqCst);
    }
    async fn resolve_approval(
        &self,
        id: &str,
        decision: &ApprovalDecision,
    ) -> Result<(), HarnessError> {
        let (tx, rx) = oneshot::channel();
        self.normal
            .send(Normal::Approval(id.into(), decision.clone(), tx))
            .await
            .map_err(|_| HarnessError::NotActive)?;
        rx.await.map_err(|_| HarnessError::NotActive)?
    }
    async fn terminate(&self) -> Result<(), HarnessError> {
        let mut done = self.done.clone();
        if !*done.borrow() {
            let (reply, ended) = oneshot::channel();
            if self.urgent.send(Urgent::Terminate(reply)).await.is_ok()
                && let Ok(result) = ended.await
            {
                result?;
            }
            while !*done.borrow() {
                done.changed().await.map_err(|_| HarnessError::NotActive)?;
            }
        }
        let ended = self.container.end().await;
        self.container.retry_now();
        ended
    }
    async fn shutdown(&self) -> Result<(), HarnessError> {
        if *self.done.borrow() {
            return Ok(());
        }
        let _ = self.urgent.send(Urgent::Shutdown).await;
        let mut done = self.done.clone();
        while !*done.borrow() {
            done.changed().await.map_err(|_| HarnessError::NotActive)?;
        }
        Ok(())
    }
}

enum Pending {
    Initialize,
    Authenticate,
    Session,
    Mode,
    Model(String),
    Effort(String),
    Prompt,
}

#[derive(Default)]
enum ModeSetup {
    #[default]
    Unset,
    /// A report may arrive before the reply, but both are required.
    Setting,
    WaitingForReport(Instant),
    Confirmed,
}

/// Which of the session's settings are already applied.
#[derive(Default)]
struct Setup {
    mode: ModeSetup,
    model: bool,
    effort: bool,
    done: bool,
}

struct Turn {
    started: Instant,
    /// A follow-up not yet confirmed as reaching agy.
    undelivered: Option<MessageRef>,
    /// File or command requests this read-only turn has already denied.
    denied_effects: HashMap<String, &'static str>,
    /// agy's reply to `session/prompt`: its stop reason and usage. Until
    /// then, and while commands it started still run, the turn goes on.
    ended: Option<(String, Option<UsageSummary>)>,
}

/// The model's reply, shown as it arrives.
struct Message {
    key: String,
    text: String,
}

struct Actor {
    child: Child,
    stdin: Option<ChildStdin>,
    frames: io::Frames<ChildStdout>,
    events: mpsc::Sender<HarnessEvent>,
    spec: RunSpec,
    api_key: bool,
    /// A limited chat: see [`Launch::held`].
    held: bool,
    authenticated: bool,
    instructions: Option<String>,
    initial: Option<Vec<Value>>,
    /// agy takes sound blocks, as it says when it starts.
    hears: bool,
    bridge: Option<Value>,
    sequence: i64,
    pending: HashMap<i64, (Instant, Pending)>,
    approvals: HashMap<String, PendingApproval>,
    /// What the person declined, asked again, is declined without a card
    /// until they next send a message.
    declined: HashSet<String>,
    /// Held messages, each with whether the person sent it.
    queue: VecDeque<(MessageRef, Vec<Value>, bool)>,
    session: Option<String>,
    /// `session/load` replays the session's history first; none is shown.
    replaying: bool,
    config: Value,
    listed_modes: Vec<String>,
    current_mode: Option<String>,
    setup: Setup,
    /// The task shows a plan of its steps.
    planned: bool,
    turn: Option<Turn>,
    turn_exit: Option<RunExit>,
    cancelled_before_start: bool,
    /// agy did not keep to the permissions Ophio asked for.
    safety_stop: Option<&'static str>,
    /// The settings files agy may not change in this run.
    protected: protect::Protected,
    results: results::Results,
    message: Option<Message>,
    messages: u64,
    last_update: Instant,
    usage_limited: bool,
    signed_out: bool,
    /// A limited chat's sign-in ran out during the turn: see
    /// [`LIMITED_SIGN_IN_LAPSED`]. The person is still signed in.
    lapsed: bool,
    closed: Arc<AtomicBool>,
}

fn bounded(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_owned();
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &text[..end])
}

fn plan_step(entry: &Value) -> Option<ProgressStep> {
    let state = match entry["status"].as_str()? {
        "pending" => ProgressState::Pending,
        "in_progress" => ProgressState::Working,
        "completed" => ProgressState::Done,
        _ => return None,
    };
    let text: String = entry["content"]
        .as_str()?
        .trim()
        .chars()
        .take(160)
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    (!text.trim().is_empty()).then_some(ProgressStep { text, state })
}

fn error_text(error: &Value) -> String {
    let message = error["message"].as_str().unwrap_or_default().trim();
    bounded(message, 500)
}

fn auth_required(error: &Value) -> bool {
    error["code"].as_i64() == Some(-32000)
        && error["message"]
            .as_str()
            .is_some_and(|m| m.trim().eq_ignore_ascii_case("Authentication required"))
}

fn read_only_effect(call: &Value) -> Option<&'static str> {
    match results::kind(call) {
        "edit" => Some("edit"),
        "delete" => Some("delete"),
        "move" => Some("move"),
        "execute" => Some("execute"),
        _ => None,
    }
}

impl Actor {
    /// Whether the sandbox's network may reach the internet now. A change
    /// made during the turn counts: it is the sandbox's, not the run's
    /// starting setting.
    fn internet(&self) -> bool {
        self.spec
            .sandbox
            .as_ref()
            .and_then(|sandbox| sandbox.internet())
            .unwrap_or(self.spec.web)
    }
    /// A search agy runs at Google, or a fetch, with the sandbox's internet
    /// off: in any mode, since a hosted search doesn't pass the sandbox's
    /// network.
    fn offline(&self, call: &Value) -> bool {
        self.spec.sandbox.is_some()
            && !self.internet()
            && (results::kind(call) == "fetch" || is_hosted_search(call))
    }
    /// A Google sign-in run in Ophio's sandbox, given a copy of the sign-in
    /// without its renewal token.
    fn limited_google(&self) -> bool {
        self.spec.sandbox.is_some() && !self.api_key
    }
    fn emit(&self, event: HarnessEvent) -> Result<(), HarnessError> {
        if let HarnessEvent::SessionStarted { native_session, .. } = &event
            && let Some(sandbox) = &self.spec.sandbox
        {
            sandbox.session_started(native_session)?;
        }
        self.events.try_send(event).map_err(|_| {
            HarnessError::Protocol("event receiver stalled or closed; run stopped".into())
        })
    }
    fn withdraw_queue(&mut self) -> Result<(), HarnessError> {
        for (message_ref, _, _) in std::mem::take(&mut self.queue) {
            self.emit(HarnessEvent::MessageDelivery {
                message_ref,
                state: DeliveryState::Cancelled,
            })?;
        }
        Ok(())
    }
    async fn write(&mut self, value: &Value) -> Result<(), HarnessError> {
        io::write(self.stdin.as_mut().ok_or(HarnessError::NotActive)?, value).await
    }
    async fn request(
        &mut self,
        method: &str,
        params: Value,
        pending: Pending,
    ) -> Result<(), HarnessError> {
        if self.pending.len() >= 128 {
            return Err(HarnessError::Protocol(
                "too many pending native requests".into(),
            ));
        }
        self.sequence += 1;
        let id = self.sequence;
        self.write(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))
            .await?;
        self.pending.insert(id, (Instant::now(), pending));
        Ok(())
    }
    async fn answer(&mut self, id: &Value, result: Value) -> Result<(), HarnessError> {
        self.write(&json!({"jsonrpc": "2.0", "id": id, "result": result}))
            .await
    }
    fn target_mode(&self) -> &'static str {
        if self.spec.mode == TaskMode::Work {
            WORK_MODE
        } else {
            PLAN_MODE
        }
    }
    fn session_params(&self) -> Value {
        let mut params = json!({
            "cwd": self.spec.cwd,
            "mcpServers": self.bridge.iter().collect::<Vec<_>>(),
        });
        if let Some(text) = &self.instructions {
            params["_meta"] = json!({"antigravity": {"systemPrompt": {"append": text}}});
        }
        params
    }

    async fn initialized(&mut self, result: &Value) -> Result<(), HarnessError> {
        if result["protocolVersion"].as_u64() != Some(PROTOCOL_VERSION) {
            return Err(HarnessError::Unsupported(
                "This Antigravity version speaks another version of the agent protocol. Update Antigravity, or Øphio.".into(),
            ));
        }
        let capabilities = &result["agentCapabilities"];
        self.hears = catalog::Takes::of(capabilities).audio;
        if self.instructions.is_some()
            && capabilities
                .pointer("/_meta/antigravity/systemPrompt/append")
                .and_then(Value::as_bool)
                != Some(true)
        {
            return Err(HarnessError::Unsupported(
                "This Antigravity version can’t take Ophio’s instructions for the task, so it didn’t start. Update Antigravity.".into(),
            ));
        }
        if self.spec.resume_session.is_some() {
            let resume = capabilities
                .pointer("/sessionCapabilities/resume")
                .is_some_and(|r| !r.is_null());
            let load = capabilities["loadSession"].as_bool() == Some(true);
            if !resume && !load {
                return Err(HarnessError::Unsupported(
                    "This Antigravity version can’t continue an earlier conversation.".into(),
                ));
            }
            self.replaying = !resume;
            let mut params = self.session_params();
            params["sessionId"] = json!(self.spec.resume_session);
            let method = if resume {
                "session/resume"
            } else {
                "session/load"
            };
            return self.request(method, params, Pending::Session).await;
        }
        self.request("session/new", self.session_params(), Pending::Session)
            .await
    }

    async fn session_ready(&mut self, result: Value) -> Result<(), HarnessError> {
        self.replaying = false;
        let session = match &self.spec.resume_session {
            Some(id) => id.clone(),
            None => result["sessionId"]
                .as_str()
                .filter(|id| !id.is_empty() && id.len() <= 256)
                .ok_or_else(|| HarnessError::Protocol("Antigravity started no session".into()))?
                .to_owned(),
        };
        self.session = Some(session);
        self.listed_modes = catalog::modes(&result);
        self.current_mode = result
            .pointer("/modes/currentModeId")
            .and_then(Value::as_str)
            .map(str::to_owned);
        if let Some(options) = result.get("configOptions").filter(|o| o.is_array()) {
            self.config = options.clone();
        }
        self.advance().await
    }

    /// Applies the next of the task's settings, or starts the first turn.
    async fn advance(&mut self) -> Result<(), HarnessError> {
        let session = self.session.clone().ok_or(HarnessError::NotActive)?;
        let target = self.target_mode();
        if matches!(self.setup.mode, ModeSetup::Unset) {
            if !self.listed_modes.is_empty() && !self.listed_modes.iter().any(|m| m == target) {
                return Err(HarnessError::Unsupported(
                    "Antigravity doesn’t offer the permission mode this task needs, so Ophio didn’t send your message.".into(),
                ));
            }
            if self.current_mode.as_deref() != Some(target) {
                // Anything reported before the request is no longer confirmation.
                self.current_mode = None;
                self.setup.mode = ModeSetup::Setting;
                return self
                    .request(
                        "session/set_mode",
                        json!({"sessionId": session, "modeId": target}),
                        Pending::Mode,
                    )
                    .await;
            }
            self.setup.mode = ModeSetup::Confirmed;
        }
        if !matches!(self.setup.mode, ModeSetup::Confirmed)
            || self.current_mode.as_deref() != Some(target)
        {
            return Err(HarnessError::Unsupported(MODE_UNCONFIRMED.into()));
        }
        if !self.setup.model {
            self.setup.model = true;
            if let Some(model) = self.spec.model.clone() {
                let option = catalog::option(Some(&self.config), catalog::MODEL);
                let current = option.and_then(catalog::current);
                if current != Some(model.as_str()) {
                    if let Some(option) = option
                        && !catalog::values(option).iter().any(|c| c.id == model)
                    {
                        return Err(HarnessError::Unsupported(format!(
                            "Antigravity doesn’t offer the model {model} on this account now. Choose another of its models."
                        )));
                    }
                    let id = option
                        .and_then(catalog::option_id)
                        .unwrap_or(catalog::MODEL)
                        .to_owned();
                    return self
                        .request(
                            "session/set_config_option",
                            json!({"sessionId": session, "configId": id, "value": model}),
                            Pending::Model(model),
                        )
                        .await;
                }
            }
        }
        if !self.setup.effort {
            self.setup.effort = true;
            if let Some(effort) = self.spec.effort.clone() {
                match catalog::option(Some(&self.config), catalog::THOUGHT) {
                    None => self.emit(HarnessEvent::Warning {
                        text: "This Antigravity model has no thinking levels, so the chosen level wasn’t used".into(),
                    })?,
                    Some(option) if catalog::current(option) != Some(effort.as_str()) => {
                        if !catalog::values(option).iter().any(|c| c.id == effort) {
                            return Err(HarnessError::Unsupported(format!(
                                "Antigravity doesn’t offer the thinking level {effort} for this model. Choose another."
                            )));
                        }
                        let id = catalog::option_id(option)
                            .unwrap_or(catalog::THOUGHT)
                            .to_owned();
                        return self
                            .request(
                                "session/set_config_option",
                                json!({"sessionId": session, "configId": id, "value": effort}),
                                Pending::Effort(effort),
                            )
                            .await;
                    }
                    Some(_) => {}
                }
            }
        }
        if self.setup.done {
            return Ok(());
        }
        self.setup.done = true;
        let current = |id| {
            catalog::option(Some(&self.config), id)
                .and_then(catalog::current)
                .map(str::to_owned)
        };
        self.emit(HarnessEvent::SessionStarted {
            native_session: session,
            actual_model: current(catalog::MODEL).or_else(|| self.spec.model.clone()),
            actual_effort: current(catalog::THOUGHT),
            account_label: None,
        })?;
        let input = self
            .initial
            .take()
            .ok_or_else(|| HarnessError::Protocol("initial input already dispatched".into()))?;
        if self.cancelled_before_start {
            self.turn_exit = Some(RunExit::Interrupted);
            Ok(())
        } else {
            self.start_turn(None, input).await
        }
    }

    /// Checks agy took a setting: its reply lists the options as they are now.
    fn confirm(&mut self, result: &Value, id: &str, value: &str) -> Result<(), HarnessError> {
        if let Some(options) = result.get("configOptions").filter(|o| o.is_array()) {
            self.config = options.clone();
        }
        let now = catalog::option(Some(&self.config), id).and_then(catalog::current);
        if now != Some(value) {
            return Err(HarnessError::Unsupported(format!(
                "Antigravity didn’t confirm it switched to {value}, so nothing was sent."
            )));
        }
        Ok(())
    }

    async fn start_turn(
        &mut self,
        message_ref: Option<MessageRef>,
        mut prompt: Vec<Value>,
    ) -> Result<(), HarnessError> {
        if !self.hears {
            prompt.retain(|block| block["type"] != adapter::SOUND_BLOCK);
        }
        self.turn_exit = None;
        self.usage_limited = false;
        self.signed_out = false;
        self.turn = Some(Turn {
            started: Instant::now(),
            undelivered: message_ref,
            denied_effects: HashMap::new(),
            ended: None,
        });
        let result = self
            .request(
                "session/prompt",
                json!({"sessionId": self.session, "prompt": prompt}),
                Pending::Prompt,
            )
            .await;
        if let Some(message_ref) = message_ref {
            self.emit(HarnessEvent::MessageDelivery {
                message_ref,
                state: if result.is_ok() {
                    DeliveryState::HostAccepted
                } else {
                    DeliveryState::Unknown
                },
            })?;
        }
        result?;
        self.emit(HarnessEvent::TurnStarted)
    }

    /// The turn's message reached agy: it acted on it, or ended its turn.
    fn delivered(&mut self) -> Result<(), HarnessError> {
        if let Some(message_ref) = self.turn.as_mut().and_then(|t| t.undelivered.take()) {
            self.emit(HarnessEvent::MessageDelivery {
                message_ref,
                state: DeliveryState::NativeDelivered,
            })?;
        }
        Ok(())
    }

    async fn interrupt(&mut self, reply: Option<Reply<()>>) -> Result<(), HarnessError> {
        let reply_ok = |reply: Option<Reply<()>>| {
            if let Some(reply) = reply {
                let _ = reply.send(Ok(()));
            }
        };
        if self.turn.is_none() {
            if self.initial.is_some() {
                // Still setting the session up: no turn will start.
                self.cancelled_before_start = true;
                reply_ok(reply);
            } else if let Some(reply) = reply {
                let _ = reply.send(Err(HarnessError::NotActive));
            }
            return Ok(());
        }
        self.write(&json!({"jsonrpc": "2.0", "method": "session/cancel", "params": {"sessionId": self.session}}))
            .await?;
        // ACP: a client that cancels answers what agy is waiting on as
        // cancelled.
        for (key, approval) in std::mem::take(&mut self.approvals) {
            self.answer(&approval.id, approval::cancelled()).await?;
            self.emit(HarnessEvent::ApprovalClosed {
                native_request_id: key,
                outcome: None,
            })?;
        }
        if let Some(turn) = &mut self.turn
            && turn.ended.is_some()
        {
            // agy had ended its turn already; what it left running is
            // cancelled with it, and the container ends the rest.
            turn.ended = Some(("cancelled".into(), turn.ended.take().and_then(|e| e.1)));
            self.finish_turn()?;
        }
        reply_ok(reply);
        Ok(())
    }

    fn usage_limit(&mut self, resets_at: Option<Timestamp>) -> Result<(), HarnessError> {
        if !std::mem::replace(&mut self.usage_limited, true) {
            self.emit(HarnessEvent::UsageNotice {
                text: "Antigravity reports the usage limit is reached".into(),
            })?;
            self.emit(HarnessEvent::UsageLimited { resets_at })?;
        }
        Ok(())
    }

    fn sign_in_refused(&mut self) -> Result<(), HarnessError> {
        if self.limited_google() {
            // Only the copy ran out; the person's own sign-in is fine.
            self.lapsed = true;
            return Ok(());
        }
        if !std::mem::replace(&mut self.signed_out, true) {
            self.emit(HarnessEvent::SignedOut {
                reason: if self.api_key {
                    "Antigravity’s Gemini API key was refused".into()
                } else {
                    "Antigravity’s Google sign-in was refused".into()
                },
            })?;
        }
        Ok(())
    }

    /// Ends the reply being written.
    fn flush_message(&mut self) -> Result<(), HarnessError> {
        let Some(message) = self.message.take() else {
            return Ok(());
        };
        if message.text.trim().is_empty() {
            return Ok(());
        }
        self.results.message(&message.text);
        self.emit(HarnessEvent::AgentMessage {
            message_key: message.key,
            text: message.text,
        })
    }

    fn message_chunk(&mut self, text: &str) -> Result<(), HarnessError> {
        if text.is_empty() {
            return Ok(());
        }
        if self.message.is_none() {
            self.messages += 1;
            self.message = Some(Message {
                key: format!("agy-{}", self.messages),
                text: String::new(),
            });
        }
        let message = self.message.as_mut().expect("just set");
        if message.text.len() + text.len() > io::MAX_MESSAGE {
            return Ok(());
        }
        message.text.push_str(text);
        let key = message.key.clone();
        self.emit(HarnessEvent::AgentTextDelta {
            message_key: key,
            text: text.to_owned(),
        })
    }

    fn activity(&self, call: &Value) -> Result<(), HarnessError> {
        let Some(key) = call
            .get("toolCallId")
            .and_then(Value::as_str)
            .filter(|key| !key.is_empty() && key.len() <= 4096)
        else {
            return Ok(());
        };
        let status = match results::status(call) {
            results::Status::Running | results::Status::Pending => ActivityStatus::Running,
            results::Status::Completed => ActivityStatus::Succeeded,
            results::Status::Failed => ActivityStatus::Failed,
        };
        let tool = if results::is_helper(call) {
            HELPER_STEP.to_owned()
        } else {
            match results::kind(call) {
                "" | "other" => "Tool".to_owned(),
                kind => kind.to_owned(),
            }
        };
        let title = results::title(call);
        let command = approval::command_of(&call["rawInput"]);
        let output = results::output(call);
        let shell = command.filter(|_| results::kind(call) == "execute");
        let failed_output = status == ActivityStatus::Failed && !output.is_empty();
        let evidence = (shell.is_some() || failed_output).then(|| ports::ActivityEvidence {
            command: shell.map(str::to_owned),
            output: failed_output.then(|| output.clone()),
            not_executed: false,
        });
        let detail = match (command, output.is_empty()) {
            (Some(command), false) => Some(format!("{command}\n{output}")),
            (Some(command), true) => Some(command.to_owned()),
            (None, false) => Some(output),
            (None, true) => None,
        };
        self.emit(HarnessEvent::Activity {
            // Approvals and later updates refer to this exact ID. Truncating
            // it can lose a denial or merge two separate calls in the receipt.
            key: key.to_owned(),
            tool,
            summary: bounded(if title.is_empty() { "Step" } else { title }, 500),
            status,
            detail: detail.map(|d| bounded(&d, MAX_DETAIL)),
            evidence,
        })
    }

    /// The turn is over: agy replied to it and nothing it left runs on.
    fn finish_turn(&mut self) -> Result<(), HarnessError> {
        self.flush_message()?;
        self.delivered()?;
        let Some(turn) = self.turn.take() else {
            return Ok(());
        };
        let (stop, usage) = turn.ended.unwrap_or_default();
        let usage = usage.map(|mut u| {
            u.duration_ms = u64::try_from(turn.started.elapsed().as_millis()).ok();
            u
        });
        if stop == "refusal" && !self.signed_out && !self.lapsed {
            // agy 1.5's stop reason when the quota is used up.
            self.usage_limit(None)?;
        }
        let exit = if let Some(reason) = self.safety_stop {
            RunExit::Failed {
                reason: reason.into(),
            }
        } else if self.usage_limited {
            RunExit::Failed {
                reason: "Antigravity reports the usage limit is reached".into(),
            }
        } else if self.lapsed {
            RunExit::Failed {
                reason: LIMITED_SIGN_IN_LAPSED.into(),
            }
        } else if self.signed_out {
            RunExit::Failed {
                reason: "Antigravity’s sign-in was refused. Sign in again in Accounts.".into(),
            }
        } else {
            match stop.as_str() {
                "end_turn" => RunExit::Completed,
                "cancelled" => RunExit::Interrupted,
                "max_tokens" | "max_turn_requests" => {
                    self.emit(HarnessEvent::Warning {
                        text: "Antigravity stopped this turn at its own length limit".into(),
                    })?;
                    RunExit::Completed
                }
                "" => RunExit::Failed {
                    reason: "Antigravity ended this turn with an error".into(),
                },
                _ => RunExit::Unknown {
                    reason: "Antigravity ended this turn without saying whether it succeeded"
                        .into(),
                },
            }
        };
        for (key, _) in std::mem::take(&mut self.approvals) {
            self.emit(HarnessEvent::ApprovalClosed {
                native_request_id: key,
                outcome: None,
            })?;
        }
        self.emit(HarnessEvent::Results {
            outcome: self.results.outcome(),
        })?;
        self.emit(HarnessEvent::TurnCompleted { usage })?;
        if self.safety_stop.is_none()
            && let RunExit::Failed { reason } | RunExit::Unknown { reason } = &exit
        {
            self.emit(HarnessEvent::Warning {
                text: reason.clone(),
            })?;
        }
        self.turn_exit = Some(exit);
        Ok(())
    }

    /// Ends a held turn once nothing agy left running is still going.
    fn settle(&mut self, reply_ended: bool) -> Result<(), HarnessError> {
        let held = self.turn.as_ref().is_some_and(|t| t.ended.is_some());
        if held && self.results.outliving() == 0 && reply_ended {
            self.finish_turn()?;
        }
        Ok(())
    }

    async fn response(
        &mut self,
        id: &Value,
        result: Option<Value>,
        error: Option<Value>,
    ) -> Result<(), HarnessError> {
        let Some((requested_at, pending)) = id.as_i64().and_then(|id| self.pending.remove(&id))
        else {
            return self.emit(HarnessEvent::Warning {
                text: "Antigravity answered a request this app did not make, so the answer was ignored".into(),
            });
        };
        if let Some(error) = error {
            if matches!(pending, Pending::Mode) {
                return Err(HarnessError::Unsupported(MODE_UNCONFIRMED.into()));
            }
            if matches!(pending, Pending::Prompt) {
                self.flush_message()?;
            }
            if auth_required(&error) {
                if self.api_key && !self.authenticated && matches!(pending, Pending::Session) {
                    // An API key is read from the run's environment once agy
                    // is asked to use it.
                    self.authenticated = true;
                    return self
                        .request(
                            "authenticate",
                            json!({"methodId": "gemini-api-key"}),
                            Pending::Authenticate,
                        )
                        .await;
                }
                if self.limited_google() {
                    return Err(HarnessError::AccountNotReady(LIMITED_SIGN_IN_LAPSED.into()));
                }
                self.sign_in_refused()?;
                return Err(HarnessError::AccountNotReady(if self.api_key {
                    "Antigravity didn’t accept the Gemini API key. Check it in Accounts.".into()
                } else {
                    super::adapter::NOT_SIGNED_IN.into()
                }));
            }
            let why = error_text(&error);
            return match pending {
                Pending::Prompt => {
                    if let Some(turn) = &mut self.turn
                        && let Some(message_ref) = turn.undelivered.take()
                    {
                        self.emit(HarnessEvent::MessageDelivery {
                            message_ref,
                            state: DeliveryState::Failed,
                        })?;
                    }
                    match limits::read_error(&error, Timestamp::now()) {
                        limits::Refusal::UsageLimited { resets_at } => {
                            self.usage_limit(resets_at)?
                        }
                        limits::Refusal::SignedOut => self.sign_in_refused()?,
                        limits::Refusal::Other => self.emit(HarnessEvent::Warning {
                            text: if why.is_empty() {
                                "Antigravity refused the message".into()
                            } else {
                                format!("Antigravity refused the message: {why}")
                            },
                        })?,
                    }
                    if let Some(turn) = &mut self.turn {
                        turn.ended = Some((String::new(), None));
                    }
                    self.finish_turn()
                }
                Pending::Authenticate => Err(HarnessError::AccountNotReady(
                    "Antigravity didn’t accept the Gemini API key. Check it in Accounts.".into(),
                )),
                _ => Err(HarnessError::Protocol(if why.is_empty() {
                    "Antigravity refused to set up the session".into()
                } else {
                    format!("Antigravity refused to set up the session: {why}")
                })),
            };
        }
        let has_result = result.is_some();
        let result = result.unwrap_or(Value::Null);
        match pending {
            Pending::Initialize => self.initialized(&result).await,
            Pending::Authenticate => {
                let method = if self.spec.resume_session.is_none() {
                    "session/new"
                } else if self.replaying {
                    "session/load"
                } else {
                    "session/resume"
                };
                let mut params = self.session_params();
                if let Some(id) = &self.spec.resume_session {
                    params["sessionId"] = json!(id);
                }
                self.request(method, params, Pending::Session).await
            }
            Pending::Session => self.session_ready(result).await,
            Pending::Mode => {
                // An empty result is the acknowledgment, not evidence of the mode.
                // If the reply also includes a mode, it must not contradict Ophio.
                let accepted = has_result
                    && (result.is_null() || result.is_object())
                    && result
                        .get("currentModeId")
                        .is_none_or(|mode| mode.as_str() == Some(self.target_mode()));
                if !accepted {
                    return Err(HarnessError::Unsupported(MODE_UNCONFIRMED.into()));
                }
                if self.current_mode.as_deref() == Some(self.target_mode()) {
                    self.setup.mode = ModeSetup::Confirmed;
                    return self.advance().await;
                }
                self.setup.mode = ModeSetup::WaitingForReport(requested_at);
                Ok(())
            }
            Pending::Model(model) => {
                self.confirm(&result, catalog::MODEL, &model)?;
                self.advance().await
            }
            Pending::Effort(effort) => {
                self.confirm(&result, catalog::THOUGHT, &effort)?;
                self.advance().await
            }
            Pending::Prompt => {
                self.flush_message()?;
                self.delivered()?;
                let stop = result["stopReason"].as_str().unwrap_or_default().to_owned();
                let count = |key: &str| {
                    result["usage"][key]
                        .as_u64()
                        .filter(|n| *n <= protocol::MAX_SAFE_INTEGER)
                };
                let usage = result
                    .get("usage")
                    .filter(|u| u.is_object())
                    .map(|_| UsageSummary {
                        input_tokens: count("inputTokens"),
                        output_tokens: count("outputTokens"),
                        duration_ms: None,
                        reported_cost: None,
                    });
                let Some(turn) = &mut self.turn else {
                    return Ok(());
                };
                turn.ended = Some((stop.clone(), usage));
                if stop != "end_turn" || self.results.outliving() == 0 {
                    self.finish_turn()?;
                }
                Ok(())
            }
        }
    }

    async fn agent_request(
        &mut self,
        id: Value,
        method: &str,
        params: Value,
    ) -> Result<(), HarnessError> {
        if method != "session/request_permission" {
            self.write(&json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": "not offered by this client"}}))
                .await?;
            return self.emit(HarnessEvent::Warning {
                text:
                    "Antigravity asked for something this app does not provide, so it was declined"
                        .into(),
            });
        }
        if params["sessionId"].as_str() != self.session.as_deref()
            || self.turn.is_none()
            || self.safety_stop.is_some()
        {
            // Nobody is there to answer it; it gets nothing.
            return self.answer(&id, approval::cancelled()).await;
        }
        if self.approvals.len() >= 128 {
            return Err(HarnessError::Protocol(
                "too many pending native approvals".into(),
            ));
        }
        let mut params = params;
        // What agy asks about is the step it already described.
        if let Some(call) = self.results.merge(&params["toolCall"]) {
            params["toolCall"] = call;
        }
        let approval = PendingApproval { id, params };
        let key = approval.key();
        if self.approvals.contains_key(&key) {
            return Err(HarnessError::Protocol(
                "duplicate pending approval id".into(),
            ));
        }
        if !approval.is_question() {
            if protect::may_change(approval.call())
                && let Some(path) = self.protected.named_by(approval.call())
            {
                let result = approval.response(&ApprovalDecision::Deny { reason: None })?;
                self.answer(&approval.id, result).await?;
                if let Some(turn) = &mut self.turn
                    && turn.denied_effects.len() < 1024
                    && let Some(id) = approval.call_id()
                {
                    turn.denied_effects.insert(
                        id.to_owned(),
                        read_only_effect(approval.call()).unwrap_or("edit"),
                    );
                }
                return self.emit(HarnessEvent::Warning {
                    text: format!(
                        "Antigravity asked to change {path}, one of the files that decide what it may do without asking you, so Ophio said no without asking you. Change it yourself if you mean to."
                    ),
                });
            }
            if self.offline(approval.call()) {
                // The chat's internet is off now, whatever it was when the
                // turn started, and in any mode.
                if !approval.declines_once() {
                    // Asking the person could let it through, and a cancelled
                    // answer isn't known to be taken as a no: the turn ends.
                    self.answer(&approval.id, approval::cancelled()).await?;
                    return self.stop_for_safety(NO_DECLINE).await;
                }
                let result = approval.response(&ApprovalDecision::Deny { reason: None })?;
                self.answer(&approval.id, result).await?;
                return self.emit(HarnessEvent::Warning {
                    text: "This chat’s internet is off, so Antigravity’s request to reach it was declined".into(),
                });
            }
            if self.spec.mode != TaskMode::Work
                && let Some(attached) = &self.spec.attached
                && protect::opens_attached(approval.call(), &self.spec.cwd, attached)
                && let Ok(result) = approval.response(&ApprovalDecision::Allow)
            {
                // The person handed it these files to look at.
                return self.answer(&approval.id, result).await;
            }
            let asked = match results::kind(approval.call()) {
                "execute" => Some("to run a command"),
                "edit" | "delete" | "move" => Some("to change files"),
                "fetch" => Some("to reach the internet"),
                _ => Some("to use a tool"),
            };
            if self.spec.mode != TaskMode::Work {
                let result = approval.response(&ApprovalDecision::Deny { reason: None })?;
                self.answer(&approval.id, result).await?;
                if let Some(turn) = &mut self.turn
                    && turn.denied_effects.len() < 1024
                    && let Some(kind) = read_only_effect(approval.call())
                    && let Some(id) = approval.call_id()
                {
                    turn.denied_effects.insert(id.to_owned(), kind);
                }
                return self.emit(HarnessEvent::Warning {
                    text: format!(
                        "This task is read-only, so Antigravity's request {} was declined",
                        asked.unwrap_or_default()
                    ),
                });
            }
            if self.declined.contains(&approval.declined_key()) {
                let result = approval.response(&ApprovalDecision::Deny { reason: None })?;
                self.answer(&approval.id, result).await?;
                return self.emit(HarnessEvent::Warning {
                    text: "Antigravity asked again for something you declined in this turn, so it was declined again without asking you".into(),
                });
            }
            // The sandbox holds the run to the chat's access; reaching the
            // internet with it off was refused above. A request agy offers
            // no "just this once" to allow goes to the person.
            if self.held
                && let Ok(result) = approval.response(&ApprovalDecision::Allow)
            {
                return self.answer(&approval.id, result).await;
            }
        }
        self.emit(HarnessEvent::ApprovalRequested(approval.event()))?;
        self.approvals.insert(key, approval);
        Ok(())
    }

    fn stop_reason(&self, call: &Value) -> Option<&'static str> {
        // A step agy has only announced ("pending") may still be asked
        // about, and one that failed did nothing: only one that is running
        // or has finished has had its effect.
        if !matches!(
            results::status(call),
            results::Status::Running | results::Status::Completed
        ) {
            return None;
        }
        // In any mode: agy reads these again while it runs. Only a step
        // that changes files counts, since agy may run a command that
        // reads one without asking.
        if matches!(results::kind(call), "edit" | "delete" | "move")
            && self.protected.named_by(call).is_some()
        {
            return Some(SETTINGS_CHANGED);
        }
        // A search agy runs at Google doesn't pass the sandbox's network,
        // so with the chat's internet off now it ends the turn, in any mode.
        if self.spec.sandbox.is_some() && !self.internet() && is_hosted_search(call) {
            return Some(HOSTED_SEARCH);
        }
        if self.spec.mode == TaskMode::Work {
            return None;
        }
        let denied = call["toolCallId"]
            .as_str()
            .and_then(|id| self.turn.as_ref()?.denied_effects.get(id).copied());
        if denied.is_some() {
            // An update may omit a kind already given in the denied request.
            return Some(DENIED_EFFECT);
        }
        read_only_effect(call).map(|_| UNASKED_EFFECT)
    }

    async fn session_update(&mut self, params: &Value) -> Result<(), HarnessError> {
        if self.replaying
            || self.session.is_none()
            || params["sessionId"].as_str() != self.session.as_deref()
        {
            return Ok(());
        }
        let update = &params["update"];
        let kind = update["sessionUpdate"].as_str().unwrap_or_default();
        if self.turn.is_none() {
            // Between turns agy has nothing of the task's to say; its own
            // command lists and titles are not shown.
            if kind == "current_mode_update" {
                self.mode_update(update).await?;
            }
            return Ok(());
        }
        self.last_update = Instant::now();
        if kind != "user_message_chunk" {
            self.delivered()?;
        }
        if kind != "agent_message_chunk" && kind != "usage_update" {
            self.flush_message()?;
        }
        match kind {
            "agent_message_chunk" => {
                if update.pointer("/content/type").and_then(Value::as_str) == Some("text")
                    && let Some(text) = update.pointer("/content/text").and_then(Value::as_str)
                {
                    self.message_chunk(text)?;
                }
            }
            "plan" => {
                if let Some(entries) = update["entries"].as_array() {
                    let steps: Vec<_> = entries.iter().filter_map(plan_step).take(20).collect();
                    // An empty plan drops the one before it, if there was one.
                    if !steps.is_empty() || (entries.is_empty() && self.planned) {
                        self.planned = !steps.is_empty();
                        self.emit(HarnessEvent::PlanUpdated { steps })?;
                    }
                }
            }
            "tool_call" | "tool_call_update" => {
                let call = self.results.merge(update);
                // Even if the receipt has reached its step limit, check new updates.
                if let Some(reason) = self.stop_reason(call.as_ref().unwrap_or(update)) {
                    return self.stop_for_safety(reason).await;
                }
                // A controlled helper is stopped when it starts a helper of
                // its own, which only a followed step shows: past the limit,
                // one could go unseen, so the helper stops instead.
                if call.is_none()
                    && update.get("toolCallId").is_some()
                    && self
                        .spec
                        .sandbox
                        .as_ref()
                        .is_some_and(|sandbox| sandbox.is_managed_helper())
                {
                    return self
                        .stop_for_safety(super::adapter::HELPER_STEPS_LOST)
                        .await;
                }
                if let Some(call) = call {
                    self.activity(&call)?;
                    if matches!(
                        results::status(&call),
                        results::Status::Completed | results::Status::Failed
                    ) {
                        self.emit(HarnessEvent::Results {
                            outcome: self.results.outcome(),
                        })?;
                    }
                }
            }
            "current_mode_update" => self.mode_update(update).await?,
            "config_option_update" => {
                if let Some(options) = update.get("configOptions").filter(|o| o.is_array()) {
                    self.config = options.clone();
                }
            }
            // Each of agy's model replies ends with one.
            "usage_update" => {
                self.flush_message()?;
                self.settle(true)?;
            }
            // Thinking and agy's own lists aren't shown, as Codex's
            // reasoning isn't.
            _ => {}
        }
        Ok(())
    }

    /// agy is held to the mode the task asked for: a switch of its own
    /// (its plan tool can leave plan mode) cancels the turn.
    async fn mode_update(&mut self, update: &Value) -> Result<(), HarnessError> {
        self.current_mode = update["currentModeId"].as_str().map(str::to_owned);
        if self.current_mode.as_deref() != Some(self.target_mode()) {
            if !self.setup.done {
                return Err(HarnessError::Unsupported(MODE_UNCONFIRMED.into()));
            }
            return self.stop_for_safety(MODE_CHANGED).await;
        }
        if matches!(self.setup.mode, ModeSetup::WaitingForReport(_)) {
            self.setup.mode = ModeSetup::Confirmed;
            return self.advance().await;
        }
        Ok(())
    }

    async fn stop_for_safety(&mut self, reason: &'static str) -> Result<(), HarnessError> {
        if self.safety_stop.is_some() {
            return Ok(());
        }
        self.safety_stop = Some(reason);
        self.turn_exit = Some(RunExit::Failed {
            reason: reason.into(),
        });
        self.emit(HarnessEvent::Warning {
            text: reason.into(),
        })?;
        self.withdraw_queue()?;
        if self.turn.is_some() {
            self.interrupt(None).await?;
        }
        Ok(())
    }

    async fn run(
        &mut self,
        mut normal: mpsc::Receiver<Normal>,
        mut urgent: mpsc::Receiver<Urgent>,
    ) -> Result<RunExit, HarnessError> {
        self.request(
            "initialize",
            json!({
                "protocolVersion": PROTOCOL_VERSION,
                "clientCapabilities": {"fs": {"readTextFile": false, "writeTextFile": false}, "terminal": false},
                "clientInfo": {"name": ports::PROGRAM_NAME, "title": ports::PRODUCT_NAME, "version": env!("CARGO_PKG_VERSION")},
            }),
            Pending::Initialize,
        )
        .await?;
        let mut status: Option<ExitStatus> = None;
        let mut leader = io::Leader::new(&self.child)?;
        let mut eof = false;
        let mut shutting = false;
        let mut stopping = false;
        let stop_deadline = tokio::time::sleep(Duration::from_secs(86400));
        tokio::pin!(stop_deadline);
        let deadline = tokio::time::sleep(Duration::from_secs(86400));
        tokio::pin!(deadline);
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        loop {
            if eof && status.is_some() {
                break;
            }
            // A permission violation must stop even if agy never confirms cancellation.
            if self.safety_stop.is_some() && self.turn.is_some() && !stopping {
                stopping = true;
                stop_deadline.as_mut().reset(Instant::now() + STOP_TIMEOUT);
            }
            if self.turn_exit.is_some() && self.turn.is_none() && !shutting && status.is_none() {
                stopping = false;
                if self.closed.load(Ordering::SeqCst) || self.safety_stop.is_some() {
                    self.withdraw_queue()?;
                }
                if let Some((message_ref, input, by_person)) = self.queue.pop_front() {
                    if by_person {
                        self.declined.clear();
                    }
                    self.start_turn(Some(message_ref), input).await?;
                } else {
                    shutting = true;
                    self.stdin.take();
                    deadline.as_mut().reset(Instant::now() + SHUTDOWN_GRACE);
                }
            }
            if shutting || status.is_some() || eof {
                normal.close();
                while let Some(message) = normal.recv().await {
                    match message {
                        Normal::Send(_, _, _, _, reply) => {
                            let _ = reply.send(Err(HarnessError::NotActive));
                        }
                        Normal::Approval(_, _, reply) => {
                            let _ = reply.send(Err(HarnessError::NotActive));
                        }
                    }
                }
            }
            tokio::select! {
                biased;
                _ = &mut stop_deadline, if stopping => {
                    io::kill(&mut self.child);
                    return Ok(self.turn_exit.clone().unwrap_or(RunExit::Interrupted));
                },
                _ = &mut deadline, if shutting || status.is_some() || eof => {
                    io::kill(&mut self.child);
                    return Ok(self.turn_exit.clone().unwrap_or_else(|| if stopping {
                        RunExit::Interrupted
                    } else {
                        RunExit::Unknown { reason: "Antigravity did not finish its turn before it closed".into() }
                    }));
                },
                message = urgent.recv(), if !shutting => match message {
                    Some(Urgent::Interrupt(reply)) => {
                        self.withdraw_queue()?;
                        if !stopping {
                            stopping = true;
                            stop_deadline.as_mut().reset(Instant::now() + STOP_TIMEOUT);
                        }
                        self.interrupt(Some(reply)).await?;
                    }
                    Some(Urgent::Cancel(message_ref, reply)) => {
                        if let Some(index) = self.queue.iter().position(|(id, _, _)| *id == message_ref) {
                            self.queue.remove(index);
                            self.emit(HarnessEvent::MessageDelivery { message_ref, state: DeliveryState::Cancelled })?;
                            let _ = reply.send(Ok(()));
                        } else {
                            let _ = reply.send(Err(HarnessError::MessageNotQueued));
                        }
                    }
                    Some(Urgent::Terminate(reply)) => {
                        self.withdraw_queue()?;
                        match io::kill_owned(&mut self.child, &mut leader).await {
                            Ok(()) => {
                                let _ = reply.send(Ok(()));
                                return Ok(RunExit::Interrupted);
                            }
                            Err(error) => {
                                let _ = reply.send(Err(error));
                            }
                        }
                    }
                    Some(Urgent::Shutdown) | None => {
                        shutting = true;
                        self.queue.clear();
                        self.stdin.take();
                        deadline.as_mut().reset(Instant::now() + SHUTDOWN_GRACE);
                    }
                },
                _ = tick.tick(), if !shutting => {
                    if matches!(self.setup.mode, ModeSetup::WaitingForReport(at) if at.elapsed() > REQUEST_TIMEOUT) {
                        return Err(HarnessError::Unsupported(MODE_UNCONFIRMED.into()));
                    }
                    let late = self.pending.values().find(|(at, pending)| match pending {
                        Pending::Prompt => false,
                        Pending::Session | Pending::Authenticate => at.elapsed() > SESSION_TIMEOUT,
                        _ => at.elapsed() > REQUEST_TIMEOUT,
                    });
                    if let Some((_, pending)) = late {
                        if matches!(pending, Pending::Mode) {
                            return Err(HarnessError::Unsupported(MODE_UNCONFIRMED.into()));
                        }
                        return Err(HarnessError::Protocol("Antigravity didn’t answer in time; outcome unknown".into()));
                    }
                    if self.last_update.elapsed() >= QUIET {
                        self.settle(true)?;
                    }
                },
                result = leader.exited(&mut self.child), if status.is_none() => {
                    status = Some(result?);
                    self.stdin.take();
                    if !shutting && !eof {
                        deadline.as_mut().reset(Instant::now() + SHUTDOWN_GRACE);
                    }
                },
                frame = self.frames.next(), if !eof => match frame? {
                    None => {
                        if matches!(self.setup.mode, ModeSetup::Setting | ModeSetup::WaitingForReport(_)) {
                            return Err(HarnessError::Unsupported(MODE_UNCONFIRMED.into()));
                        }
                        eof = true;
                        if !shutting && status.is_none() {
                            deadline.as_mut().reset(Instant::now() + SHUTDOWN_GRACE);
                        }
                    }
                    Some(bytes) => {
                        let Ok(message) = serde_json::from_slice::<Value>(&bytes) else {
                            self.emit(HarnessEvent::Warning { text: "Antigravity sent something this app could not read, so it was ignored".into() })?;
                            continue;
                        };
                        let method = message.get("method").and_then(Value::as_str).map(str::to_owned);
                        let id = message.get("id").filter(|id| !id.is_null()).cloned();
                        let params = message.get("params").cloned().unwrap_or(Value::Null);
                        match (method, id) {
                            (Some(method), Some(id)) => self.agent_request(id, &method, params).await?,
                            (Some(method), None) if method == "session/update" => self.session_update(&params).await?,
                            (Some(_), None) => {}
                            (None, Some(id)) => {
                                let result = message.get("result").cloned();
                                let error = message.get("error").filter(|e| !e.is_null()).cloned();
                                self.response(&id, result, error).await?
                            }
                            (None, None) => self.emit(HarnessEvent::Warning { text: "Antigravity sent an update this app does not recognize, so it is not shown".into() })?,
                        }
                    }
                },
                Some(message) = normal.recv(), if !shutting && status.is_none() => match message {
                    Normal::Approval(id, decision, reply) => {
                        let Some(approval) = self.approvals.get(&id) else {
                            let _ = reply.send(Err(HarnessError::Protocol("approval is no longer pending".into())));
                            continue;
                        };
                        if self.spec.mode != TaskMode::Work && !approval.read_only_decision(&decision) {
                            let _ = reply.send(Err(HarnessError::Unsupported("This task only reads, so Antigravity can’t be allowed this. Switch the task to Work to allow it.".into())));
                            continue;
                        }
                        let result = match approval.response(&decision) {
                            Ok(value) => value,
                            Err(error) => {
                                let _ = reply.send(Err(error));
                                continue;
                            }
                        };
                        if ports::harness::declined_by_person(&decision) && !approval.is_question() && self.declined.len() < 64 {
                            self.declined.insert(approval.declined_key());
                        }
                        let native_id = approval.id.clone();
                        self.answer(&native_id, result).await?;
                        self.approvals.remove(&id);
                        let _ = reply.send(Ok(()));
                    }
                    Normal::Send(message_ref, input, delivery, by_person, reply) => {
                        if !self.setup.done || stopping || self.closed.load(Ordering::SeqCst) {
                            let _ = reply.send(Err(HarnessError::NotActive));
                            continue;
                        }
                        if self.turn.is_none() {
                            // What they declined may be asked for again once
                            // their own message starts a turn, not before.
                            if by_person {
                                self.declined.clear();
                            }
                            match self.start_turn(Some(message_ref), input).await {
                                Ok(()) => { let _ = reply.send(Ok(DeliveryState::HostAccepted)); }
                                Err(error) => {
                                    let _ = reply.send(Err(HarnessError::Protocol("message delivery failed; outcome unknown".into())));
                                    return Err(error);
                                }
                            }
                        } else {
                            if self.queue.len() >= 32 {
                                let _ = reply.send(Err(HarnessError::Protocol("follow-up queue is full".into())));
                                continue;
                            }
                            if delivery == MessageDelivery::InterruptAndSend {
                                self.interrupt(None).await?;
                                self.queue.push_front((message_ref, input, by_person));
                            } else {
                                self.queue.push_back((message_ref, input, by_person));
                            }
                            let _ = reply.send(Ok(DeliveryState::QueuedForBoundary));
                        }
                    }
                },
            }
        }
        let status = status
            .ok_or_else(|| HarnessError::Protocol("native exit status unavailable".into()))?;
        Ok(self.turn_exit.clone().unwrap_or_else(|| {
            if stopping {
                RunExit::Interrupted
            } else if !status.success() {
                RunExit::Failed {
                    reason: format!("Antigravity exited with {status}"),
                }
            } else {
                RunExit::Unknown {
                    reason: "Antigravity exited without a completed turn".into(),
                }
            }
        }))
    }
}

/// A web search agy runs at Google, by its tool's name or the title agy
/// gives the step ("Searching the web for …", "Searched the web for …").
/// It never passes the sandbox's network, so its proxy can't hold it.
fn is_hosted_search(call: &Value) -> bool {
    let title = results::title(call).to_lowercase();
    !call
        .pointer("/_meta/is_mcp_tool_call")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        && (title.contains("search_web")
            || title.contains("searching the web")
            || title.contains("searched the web")
            || title.contains("searched web"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_panicking_run_still_sends_an_exit_and_unblocks_its_control() {
        let (events_tx, mut events) = mpsc::channel(1);
        let (done_tx, mut done) = watch::channel(false);
        let worker_events = events_tx.clone();
        spawn_run_task(events_tx, done_tx, async move {
            worker_events.send(HarnessEvent::TurnStarted).await.unwrap();
            panic!("test panic in the run task");
        });
        assert!(matches!(
            events.recv().await,
            Some(HarnessEvent::TurnStarted)
        ));
        assert!(matches!(
            events.recv().await,
            Some(HarnessEvent::Exited { exit: RunExit::Failed { reason }, .. })
                if reason.contains("Ophio hit an unexpected error")
        ));
        assert!(*done.borrow_and_update());
        assert!(events.recv().await.is_none());
    }
}
