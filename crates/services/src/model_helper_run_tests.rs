// SPDX-License-Identifier: Apache-2.0
use super::*;
use async_trait::async_trait;
use ports::{
    MessageRef, NativeApproval, PromptInput, RunControl,
    sandbox::{Applied, Reach, Sandbox, WrapRequest, Wrapped},
};
use protocol::{
    TaskId,
    capability::{HarnessInfo, HarnessKind},
    command::{ApprovalDecision, MessageDelivery},
    model::{ApprovalKind, ChildState, DeliveryState},
};
use tokio::{
    sync::{Semaphore, mpsc},
    task::JoinHandle,
};

#[derive(Debug)]
struct Control {
    stop_started: Semaphore,
    stop_gate: Semaphore,
    graceful: Semaphore,
    exit_on_terminate: Option<mpsc::Sender<HarnessEvent>>,
}

#[async_trait]
impl RunControl for Control {
    async fn send_message(
        &self,
        _: MessageRef,
        _: PromptInput,
        _: MessageDelivery,
    ) -> Result<DeliveryState, HarnessError> {
        panic!("the executor must not send follow-ups")
    }
    async fn interrupt(&self) -> Result<(), HarnessError> {
        panic!("interrupt alone does not prove that the child stopped")
    }
    fn close_admission(&self) {}
    async fn resolve_approval(&self, _: &str, _: &ApprovalDecision) -> Result<(), HarnessError> {
        panic!("the executor must not answer approval requests")
    }
    async fn shutdown(&self) -> Result<(), HarnessError> {
        self.graceful.add_permits(1);
        Ok(())
    }
    async fn terminate(&self) -> Result<(), HarnessError> {
        self.stop_started.add_permits(1);
        take(&self.stop_gate).await;
        if let Some(events) = &self.exit_on_terminate {
            let _ = events
                .send(HarnessEvent::Exited {
                    exit: RunExit::Interrupted,
                    outcome: None,
                })
                .await;
        }
        Ok(())
    }
}

#[derive(Debug)]
struct Adapter {
    kind: HarnessKind,
    entered: Semaphore,
    launch: Semaphore,
    events: Mutex<Option<mpsc::Receiver<HarnessEvent>>>,
    control: Arc<Control>,
}

#[async_trait]
impl HarnessAdapter for Adapter {
    fn kind(&self) -> HarnessKind {
        self.kind
    }
    async fn probe(&self) -> HarnessInfo {
        panic!("executor cannot choose routes")
    }
    async fn start_run(&self, _: RunSpec) -> Result<RunStarted, HarnessError> {
        self.entered.add_permits(1);
        take(&self.launch).await;
        Ok(RunStarted {
            control: self.control.clone(),
            events: self.events.lock().unwrap().take().unwrap(),
        })
    }
}

async fn take(s: &Semaphore) {
    s.acquire().await.unwrap().forget();
}

struct Fixture {
    adapter: Arc<Adapter>,
    events: mpsc::Sender<HarnessEvent>,
}

impl Fixture {
    fn new(start_immediately: bool, stop_immediately: bool) -> Self {
        Self::with_kind(HarnessKind::Codex, start_immediately, stop_immediately)
    }

    fn with_kind(kind: HarnessKind, start_immediately: bool, stop_immediately: bool) -> Self {
        let (sender, receiver) = mpsc::channel(16);
        Self {
            adapter: Arc::new(Adapter {
                kind,
                entered: Semaphore::new(0),
                launch: Semaphore::new(usize::from(start_immediately)),
                events: Mutex::new(Some(receiver)),
                control: Arc::new(Control {
                    stop_started: Semaphore::new(0),
                    stop_gate: Semaphore::new(usize::from(stop_immediately)),
                    graceful: Semaphore::new(0),
                    exit_on_terminate: stop_immediately.then(|| sender.clone()),
                }),
            }),
            events: sender,
        }
    }
    fn run(&self, set: &Arc<HelperRunSet>, spec: RunSpec) -> JoinHandle<Reply> {
        let set = set.clone();
        let adapter = self.adapter.clone();
        tokio::spawn(async move { set.run(adapter, 0, spec, ()).await })
    }
    async fn emit(&self, event: HarnessEvent) {
        self.events.send(event).await.unwrap();
    }
}

fn set() -> Arc<HelperRunSet> {
    set_for(HarnessKind::Codex)
}

fn set_for(harness: HarnessKind) -> Arc<HelperRunSet> {
    Arc::new(HelperRunSet::new(
        RunId::new(),
        vec![HelperChoice {
            harness,
            model: "fixture-model".into(),
            effort: Some("medium".into()),
        }],
    ))
}

#[derive(Debug)]
struct FixtureSandbox {
    managed: bool,
    writes: bool,
}

#[async_trait]
impl Sandbox for FixtureSandbox {
    fn is_managed_helper(&self) -> bool {
        self.managed
    }
    fn managed_helper_writes(&self) -> bool {
        self.writes
    }
    fn wrap(&self, _: WrapRequest<'_>) -> Result<Wrapped, HarnessError> {
        unreachable!()
    }
    fn prepare(&self, _: &mut std::process::Command) -> std::io::Result<()> {
        unreachable!()
    }
    async fn started(&self) -> Result<(), HarnessError> {
        unreachable!()
    }
    async fn update(&self, _: Reach) -> Applied {
        unreachable!()
    }
}

fn spec() -> RunSpec {
    RunSpec {
        run_id: RunId::new(),
        started_by: ports::RunStarter::Agent,
        task_id: TaskId::new(),
        mode: TaskMode::Ask,
        cwd: std::env::temp_dir(),
        prompt: PromptInput {
            feedback: None,
            text: "Read the project's notes.".into(),
            images: Vec::new(),
            media: vec![],
        },
        model: Some("fixture-model".into()),
        effort: Some("medium".into()),
        launch_policy: None,
        resume_session: None,
        fork_from: None,
        resume_from_mode: None,
        mission: None,
        branch: None,
        start: None,
        bridge: None,
        project_settings: false,
        env: Default::default(),
        github: None,
        scratch: None,
        attached: None,
        questions: false,
        sandbox: Some(Arc::new(FixtureSandbox {
            managed: true,
            writes: false,
        })),
        web: false,
        disabled: Default::default(),
        helper_policy: Some(Vec::new()),
    }
}

#[tokio::test]
async fn matches_only_the_positive_list_and_rejects_widened_specs() {
    let fixture = Fixture::new(true, true);
    let set = set();
    let mut wrong_model = spec();
    wrong_model.model = Some("other-model".into());
    let mut wrong_effort = spec();
    wrong_effort.effort = None;
    let mut same_id = spec();
    same_id.run_id = set.parent_id;
    let mut write = spec();
    write.mode = TaskMode::Work;
    let mut helpers = spec();
    helpers.helper_policy = None;
    let mut resumed = spec();
    resumed.resume_session = Some("parent-session".into());
    let mut secrets = spec();
    secrets
        .env
        .0
        .push(("FIXTURE_SECRET".into(), "fixture-value".into()));
    let mut settings = spec();
    settings.project_settings = true;
    let mut no_sandbox = spec();
    no_sandbox.sandbox = None;
    let mut ordinary_sandbox = spec();
    ordinary_sandbox.sandbox = Some(Arc::new(FixtureSandbox {
        managed: false,
        writes: false,
    }));
    for (slot, spec) in [
        (1, spec()),
        (0, wrong_model),
        (0, wrong_effort),
        (0, same_id),
        (0, write),
        (0, helpers),
        (0, resumed),
        (0, secrets),
        (0, settings),
        (0, no_sandbox),
        (0, ordinary_sandbox),
    ] {
        let Err(refused) = set.run(fixture.adapter.clone(), slot, spec, ()).await else {
            panic!("launched forbidden helper")
        };
        assert_eq!(refused.code, ErrorCode::PermissionDenied);
    }
    let mut long = spec();
    long.prompt.text = "x".repeat(MAX_PROMPT_BYTES + 1);
    assert_eq!(
        set.run(fixture.adapter.clone(), 0, long, ())
            .await
            .unwrap_err()
            .code,
        ErrorCode::LimitExceeded
    );
    let wrong_tool = Fixture::with_kind(HarnessKind::ClaudeCode, true, true);
    assert_eq!(
        set.validate(wrong_tool.adapter.as_ref(), 0, &spec())
            .unwrap_err()
            .code,
        ErrorCode::PermissionDenied
    );
    assert_eq!(fixture.adapter.entered.available_permits(), 0);
}

#[test]
fn byte_backstop_allows_the_longest_unicode_prompt_with_added_instructions() {
    let fixture = Fixture::new(true, true);
    let set = set();
    let mut run = spec();
    run.prompt.text = format!(
        "Ophio's instructions for the helper.\n\n{}",
        "\u{10000}".repeat(ports::bridge::MAX_HELPER_PROMPT),
    );
    set.validate(fixture.adapter.as_ref(), 0, &run).unwrap();
}

#[test]
fn claude_writable_helper_requires_accept_edits() {
    let fixture = Fixture::with_kind(HarnessKind::ClaudeCode, true, true);
    let set = set_for(HarnessKind::ClaudeCode);
    let mut child = spec();
    child.sandbox = Some(Arc::new(FixtureSandbox {
        managed: true,
        writes: true,
    }));
    child.mode = TaskMode::Work;
    child.launch_policy = Some(LaunchPolicy::Sandboxed);
    assert_eq!(
        set.validate(fixture.adapter.as_ref(), 0, &child)
            .unwrap_err()
            .code,
        ErrorCode::PermissionDenied
    );
    child.launch_policy = Some(LaunchPolicy::AcceptEdits);
    set.validate(fixture.adapter.as_ref(), 0, &child).unwrap();
}

#[tokio::test]
async fn writable_sandbox_requires_matching_native_policy_and_still_refuses_approvals() {
    let fixture = Fixture::new(true, true);
    let set = set();
    let mut writable = spec();
    writable.sandbox = Some(Arc::new(FixtureSandbox {
        managed: true,
        writes: true,
    }));
    for policy in [
        None,
        Some(LaunchPolicy::AcceptEdits),
        Some(LaunchPolicy::BypassPermissions),
    ] {
        let mut candidate = writable.clone();
        candidate.mode = TaskMode::Work;
        candidate.launch_policy = policy;
        assert_eq!(
            set.validate(fixture.adapter.as_ref(), 0, &candidate)
                .unwrap_err()
                .code,
            ErrorCode::PermissionDenied
        );
    }
    assert_eq!(
        set.validate(fixture.adapter.as_ref(), 0, &writable)
            .unwrap_err()
            .code,
        ErrorCode::PermissionDenied
    );
    writable.mode = TaskMode::Work;
    writable.launch_policy = Some(LaunchPolicy::Sandboxed);
    let call = fixture.run(&set, writable);
    fixture
        .emit(HarnessEvent::ApprovalRequested(NativeApproval {
            native_request_id: "fixture-question".into(),
            kind: ApprovalKind::Question,
            title: "Fixture question".into(),
            headline: None,
            subject: Default::default(),
            detail: None,
            detail_lines: Vec::new(),
            questions: Vec::new(),
            raw_request: None,
            scope: String::new(),
            shortened: false,
            tool_call: None,
        }))
        .await;
    assert_eq!(
        call.await.unwrap().unwrap_err().code,
        ErrorCode::PermissionDenied
    );
    assert_eq!(fixture.adapter.control.stop_started.available_permits(), 1);
}

#[tokio::test]
async fn returns_only_the_bounded_final_plain_answer_after_observed_exit() {
    let fixture = Fixture::new(true, true);
    let set = set();
    let run = fixture.run(&set, spec());
    fixture
        .emit(HarnessEvent::Warning {
            text: "private fixture warning".into(),
        })
        .await;
    fixture
        .emit(HarnessEvent::AgentTextDelta {
            message_key: "a".into(),
            text: "incomplete answer".into(),
        })
        .await;
    fixture
        .emit(HarnessEvent::AgentMessage {
            message_key: "a".into(),
            text: "earlier answer".into(),
        })
        .await;
    fixture
        .emit(HarnessEvent::AgentMessage {
            message_key: "b".into(),
            text: format!("\0answer\x1b {}", "λ".repeat(MAX_REPLY_BYTES)),
        })
        .await;
    fixture
        .emit(HarnessEvent::TurnCompleted { usage: None })
        .await;
    take(&fixture.adapter.control.graceful).await;
    assert!(!run.is_finished(), "turn completion is not process exit");
    fixture
        .emit(HarnessEvent::Exited {
            exit: RunExit::Completed,
            outcome: None,
        })
        .await;
    let text = run.await.unwrap().unwrap();
    assert!(text.starts_with("answer λ"));
    assert!(text.len() <= MAX_REPLY_BYTES);
    assert!(MAX_REPLY_BYTES - text.len() < 'λ'.len_utf8());
    // The agent that asked is told there was more, not left with half of it.
    assert!(text.ends_with(CUT_REPLY));
    assert!(!text.chars().any(|c| c.is_control() && c != '\n'));
}

#[tokio::test]
async fn rejects_extra_work_instead_of_returning_output_or_relaying_it() {
    let fixture = Fixture::new(true, true);
    let set = set();
    let run = fixture.run(&set, spec());
    fixture
        .emit(HarnessEvent::AgentMessage {
            message_key: "a".into(),
            text: "not returned".into(),
        })
        .await;
    fixture
        .emit(HarnessEvent::Child {
            lifetime: None,
            native_ref: "nested".into(),
            label: "private label".into(),
            state: ChildState::Active,
        })
        .await;
    let refusal = run.await.unwrap().unwrap_err();
    assert_eq!(refusal.code, ErrorCode::PermissionDenied);
    assert!(!refusal.message.contains("private label"));
    assert_eq!(fixture.adapter.control.stop_started.available_permits(), 1);
}

#[tokio::test]
async fn antigravity_helps_only_to_read_and_is_stopped_when_it_starts_a_helper() {
    let fixture = Fixture::with_kind(HarnessKind::Antigravity, true, true);
    let set = set_for(HarnessKind::Antigravity);
    set.validate(fixture.adapter.as_ref(), 0, &spec()).unwrap();
    let mut writable = spec();
    writable.sandbox = Some(Arc::new(FixtureSandbox {
        managed: true,
        writes: true,
    }));
    writable.mode = TaskMode::Work;
    writable.launch_policy = Some(LaunchPolicy::Sandboxed);
    assert_eq!(
        set.validate(fixture.adapter.as_ref(), 0, &writable)
            .unwrap_err()
            .code,
        ErrorCode::Unsupported
    );
    // Antigravity can't turn its own helpers off; one starting is a step.
    let run = fixture.run(&set, spec());
    fixture
        .emit(HarnessEvent::AgentMessage {
            message_key: "a".into(),
            text: "not returned".into(),
        })
        .await;
    fixture
        .emit(HarnessEvent::Activity {
            key: "subagent-fixture".into(),
            tool: ports::HELPER_STEP.into(),
            summary: "private helper label".into(),
            status: protocol::model::ActivityStatus::Running,
            detail: None,
            evidence: None,
        })
        .await;
    let refusal = run.await.unwrap().unwrap_err();
    assert_eq!(refusal.code, ErrorCode::PermissionDenied);
    assert!(!refusal.message.contains("private helper label"));
    assert_eq!(fixture.adapter.control.stop_started.available_permits(), 1);
}

#[tokio::test]
async fn caps_children_and_stops_all_when_the_parent_stops() {
    let set = set();
    let a = Fixture::new(true, true);
    let b = Fixture::new(true, true);
    let c = Fixture::new(true, true);
    let first = a.run(&set, spec());
    let second = b.run(&set, spec());
    take(&a.adapter.entered).await;
    take(&b.adapter.entered).await;
    assert_eq!(
        set.run(c.adapter.clone(), 0, spec(), ())
            .await
            .unwrap_err()
            .code,
        ErrorCode::LimitExceeded
    );
    assert_eq!(c.adapter.entered.available_permits(), 0);
    set.stop_all().await.unwrap();
    assert_eq!(first.await.unwrap().unwrap_err().code, ErrorCode::Expired);
    assert_eq!(second.await.unwrap().unwrap_err().code, ErrorCode::Expired);
    assert_eq!(
        set.run(a.adapter.clone(), 0, spec(), ())
            .await
            .unwrap_err()
            .code,
        ErrorCode::Expired
    );
}

#[tokio::test]
async fn dropped_bridge_call_keeps_cleanup_ownership_across_startup() {
    let set = set();
    let fixture = Fixture::new(false, false);
    let s = spec();
    let id = s.run_id;
    let files = tempfile::tempdir().unwrap();
    let files_path = files.path().to_owned();
    let call = {
        let set = set.clone();
        let adapter = fixture.adapter.clone();
        tokio::spawn(async move { set.run(adapter, 0, s, files).await })
    };
    take(&fixture.adapter.entered).await;
    call.abort();
    assert!(call.await.unwrap_err().is_cancelled());
    assert!(set.state.lock().unwrap().active.contains_key(&id));
    assert!(files_path.is_dir());
    fixture.adapter.launch.add_permits(1);
    take(&fixture.adapter.control.stop_started).await;
    assert!(set.state.lock().unwrap().active.contains_key(&id));
    fixture.adapter.control.stop_gate.add_permits(1);
    assert!(files_path.is_dir());
    fixture
        .emit(HarnessEvent::Exited {
            exit: RunExit::Interrupted,
            outcome: None,
        })
        .await;
    set.stop_all().await.unwrap();
    assert!(!files_path.exists());
    assert!(!set.state.lock().unwrap().active.contains_key(&id));
}

#[tokio::test]
async fn an_unknown_exit_is_not_forgotten_when_the_child_leaves_the_active_set() {
    let set = set();
    let fixture = Fixture::new(true, true);
    let call = fixture.run(&set, spec());
    fixture
        .emit(HarnessEvent::Exited {
            exit: RunExit::Unknown {
                reason: "private fixture reason".into(),
            },
            outcome: None,
        })
        .await;
    let refusal = call.await.unwrap().unwrap_err();
    assert_eq!(refusal.code, ErrorCode::OutcomeUnknown);
    assert!(!refusal.message.contains("private fixture reason"));
    assert!(set.state.lock().unwrap().active.is_empty());
    assert_eq!(
        set.run(Fixture::new(true, true).adapter, 0, spec(), ())
            .await
            .unwrap_err()
            .code,
        ErrorCode::OutcomeUnknown
    );
    assert_eq!(
        set.stop_all().await.unwrap_err().code,
        ErrorCode::OutcomeUnknown
    );
}

#[tokio::test(start_paused = true)]
async fn a_helper_can_finish_just_before_ten_minutes() {
    let set = set();
    let fixture = Fixture::new(true, false);
    let call = fixture.run(&set, spec());
    take(&fixture.adapter.entered).await;
    tokio::time::advance(Duration::from_secs(599)).await;
    fixture
        .emit(HarnessEvent::AgentMessage {
            message_key: "a".into(),
            text: "finished near the deadline".into(),
        })
        .await;
    fixture
        .emit(HarnessEvent::TurnCompleted { usage: None })
        .await;
    fixture
        .emit(HarnessEvent::Exited {
            exit: RunExit::Completed,
            outcome: None,
        })
        .await;
    assert_eq!(call.await.unwrap().unwrap(), "finished near the deadline");
    assert_eq!(fixture.adapter.control.stop_started.available_permits(), 0);
}

#[tokio::test(start_paused = true)]
async fn writable_timeout_waits_for_exit_and_warns_about_partial_edits() {
    let set = set();
    let fixture = Fixture::new(true, false);
    let mut writable = spec();
    writable.sandbox = Some(Arc::new(FixtureSandbox {
        managed: true,
        writes: true,
    }));
    writable.mode = TaskMode::Work;
    writable.launch_policy = Some(LaunchPolicy::Sandboxed);
    let call = fixture.run(&set, writable);
    take(&fixture.adapter.entered).await;
    tokio::time::advance(Duration::from_secs(600)).await;
    take(&fixture.adapter.control.stop_started).await;
    assert!(!call.is_finished());
    fixture
        .emit(HarnessEvent::Exited {
            exit: RunExit::Interrupted,
            outcome: None,
        })
        .await;
    let timeout = call.await.unwrap().unwrap_err();
    assert_eq!(timeout.code, ErrorCode::Expired);
    assert!(timeout.message.contains("Ophio confirmed it stopped"));
    assert!(timeout.message.contains("may have changed project files"));
    assert!(timeout.message.contains("Check for partial changes"));
    assert!(set.state.lock().unwrap().active.is_empty());
}

#[tokio::test(start_paused = true)]
async fn timeouts_do_not_report_an_unconfirmed_stop_or_drop_the_cleanup_worker() {
    let set = set();
    let fixture = Fixture::new(true, false);
    let s = spec();
    let id = s.run_id;
    let call = fixture.run(&set, s);
    take(&fixture.adapter.entered).await;
    tokio::time::advance(Duration::from_secs(600)).await;
    take(&fixture.adapter.control.stop_started).await;
    assert!(!call.is_finished());
    let timeout = tokio::time::timeout(Duration::from_secs(11), call)
        .await
        .expect("return after a bounded wait even when the helper has not stopped")
        .unwrap()
        .unwrap_err();
    assert_eq!(timeout.code, ErrorCode::Expired);
    assert!(timeout.message.contains("has not confirmed"));
    assert!(!timeout.message.contains("changed project files"));
    assert_eq!(
        set.stop_all().await.unwrap_err().code,
        ErrorCode::OutcomeUnknown
    );
    assert!(set.state.lock().unwrap().active.contains_key(&id));
    fixture
        .emit(HarnessEvent::Exited {
            exit: RunExit::Interrupted,
            outcome: None,
        })
        .await;
    set.stop_all().await.unwrap();
    assert!(!set.state.lock().unwrap().active.contains_key(&id));
}

/// A helper that leaves background work is stopped by Ophio; that stop is
/// confirmed, so it neither blocks the next helper nor the parent's end.
#[tokio::test]
async fn an_unexpected_end_that_ophio_stopped_is_not_left_unknown() {
    let set = set();
    let fixture = Fixture::new(true, true);
    let call = fixture.run(&set, spec());
    fixture
        .emit(HarnessEvent::ParentEnded {
            exit: RunExit::Completed,
        })
        .await;
    let refusal = call.await.unwrap().unwrap_err();
    assert_eq!(refusal.code, ErrorCode::NativeFailure, "{refusal:?}");
    assert!(refusal.message.contains("Ophio stopped it"));
    assert_eq!(fixture.adapter.control.stop_started.available_permits(), 1);
    assert!(!set.state.lock().unwrap().uncertain);
    set.stop_all().await.unwrap();
}

/// An exit whose result is unknown, while Ophio was stopping the helper at
/// its time limit, does not confirm that it stopped.
#[tokio::test(start_paused = true)]
async fn an_unknown_exit_while_stopping_is_not_a_confirmed_stop() {
    let set = set();
    let fixture = Fixture::new(true, false);
    let call = fixture.run(&set, spec());
    take(&fixture.adapter.entered).await;
    tokio::time::advance(Duration::from_secs(600)).await;
    take(&fixture.adapter.control.stop_started).await;
    fixture
        .emit(HarnessEvent::Exited {
            exit: RunExit::Unknown {
                reason: "lost track".into(),
            },
            outcome: None,
        })
        .await;
    let timeout = call.await.unwrap().unwrap_err();
    assert_eq!(timeout.code, ErrorCode::Expired);
    assert!(timeout.message.contains("has not confirmed"), "{timeout:?}");
    assert_eq!(
        set.stop_all().await.unwrap_err().code,
        ErrorCode::OutcomeUnknown
    );
}
