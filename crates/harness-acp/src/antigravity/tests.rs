// SPDX-License-Identifier: Apache-2.0
#![cfg(unix)]

use super::{AntigravityAdapter, adapter};
use ports::{
    HarnessAdapter, HarnessError, HarnessEvent, PromptInput, RunExit, RunSpec, RunStarted,
    RunStarter, ToolBridge,
};
use protocol::{
    ids::{RunId, TaskId},
    model::TaskMode,
};
use serde_json::{Value, json};
use std::{fs, os::unix::fs::PermissionsExt, path::PathBuf, time::Duration};

// Personal runs inspect Antigravity's settings before they even start the
// executable. Give each test its own HOME without mutating the test runner's
// environment while other tests run (and without touching anybody's settings).
fn in_isolated_home(name: &str, body: impl Future<Output = ()>) {
    let name = name.split_once("::").unwrap().1;
    if std::env::var("OPHIO_ACP_TEST_IN_CHILD").as_deref() == Ok(name) {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                tokio::time::timeout(Duration::from_secs(25), body)
                    .await
                    .expect("the isolated ACP test did not finish");
            });
    } else {
        let home = tempfile::tempdir().unwrap();
        let result = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", name, "--nocapture"])
            .env("OPHIO_ACP_TEST_IN_CHILD", name)
            .env("HOME", home.path())
            .output()
            .unwrap();
        assert!(
            result.status.success() && String::from_utf8_lossy(&result.stdout).contains("1 passed"),
            "isolated test {name} exited with {}:\n{}{}",
            result.status,
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
    }
}

macro_rules! acp_tests {
    ($($name:ident),+ $(,)?) => {
        mod isolated {
            $(#[test]
            fn $name() {
                super::in_isolated_home(concat!(module_path!(), "::", stringify!($name)), super::$name());
            })+
        }
    }
}

mod control;

const SESSION: &str = "session-fixture";
const GEMINI: &str = "gemini-3.8-flash";
const SONNET: &str = "claude-sonnet-4-6";
const GPT_OSS: &str = "gpt-oss-120b-medium";
const KEY: &str = "example-key-not-a-credential";
const BRIDGE_TOKEN: &str = "example-bridge-token-not-a-credential";

struct Fixture {
    dir: tempfile::TempDir,
    adapter: AntigravityAdapter,
    spec: RunSpec,
    log: PathBuf,
    gate: PathBuf,
}

impl Fixture {
    fn new(scenario: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let binary = dir.path().join("fake-agy");
        test_support::executable(&binary, include_str!("../../tests/fake_agy.py")).unwrap();
        let log = dir.path().join("wire.jsonl");
        let gate = dir.path().join("gate");
        fs::write(binary.with_extension("scenario"), scenario).unwrap();
        fs::write(binary.with_extension("log"), log.to_str().unwrap()).unwrap();
        let spec = RunSpec {
            run_id: RunId::new(),
            started_by: RunStarter::Person,
            task_id: TaskId::new(),
            mode: TaskMode::Work,
            cwd: dir.path().to_owned(),
            prompt: prompt("start"),
            model: None,
            effort: None,
            launch_policy: None,
            resume_session: None,
            fork_from: None,
            resume_from_mode: None,
            mission: None,
            helper_policy: None,
            branch: None,
            start: None,
            bridge: None,
            project_settings: false,
            env: ports::RunEnv(vec![
                ("AGY_TEST_GATE".into(), gate.to_str().unwrap().into()),
                ("AGY_TEST_EXPECTED_KEY".into(), KEY.into()),
            ]),
            github: None,
            scratch: None,
            attached: None,
            questions: true,
            sandbox: None,
            web: false,
            disabled: Default::default(),
        };
        Self {
            dir,
            adapter: AntigravityAdapter::with_binary(binary),
            spec,
            log,
            gate,
        }
    }

    fn api_key_home(&mut self) -> PathBuf {
        let home = self.dir.path().join("gemini-settings");
        self.adapter = self.adapter.clone().with_api_key_home(&home);
        self.spec.env.0.push(("GEMINI_API_KEY".into(), KEY.into()));
        home
    }

    async fn start(&self) -> RunStarted {
        self.adapter.start_run(self.spec.clone()).await.unwrap()
    }

    fn wire(&self) -> Vec<Value> {
        fs::read_to_string(&self.log)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    fn release(&self) {
        fs::write(&self.gate, b"").unwrap();
    }
}

fn prompt(text: &str) -> PromptInput {
    PromptInput {
        feedback: None,
        text: text.into(),
        images: vec![],
        media: vec![],
    }
}

async fn next(run: &mut RunStarted) -> HarnessEvent {
    tokio::time::timeout(Duration::from_secs(10), run.events.recv())
        .await
        .expect("timed out waiting for an adapter event")
        .expect("event stream closed without Exited")
}

async fn finish(run: &mut RunStarted) -> Vec<HarnessEvent> {
    let mut events = Vec::new();
    loop {
        let event = next(run).await;
        let done = matches!(event, HarnessEvent::Exited { .. });
        events.push(event);
        if done {
            assert!(
                tokio::time::timeout(Duration::from_secs(1), run.events.recv())
                    .await
                    .unwrap()
                    .is_none()
            );
            return events;
        }
    }
}

fn exit(events: &[HarnessEvent]) -> &RunExit {
    match events.last() {
        Some(HarnessEvent::Exited { exit, .. }) => exit,
        other => panic!("expected Exited last, got {other:?}"),
    }
}

fn wire_method<'a>(wire: &'a [Value], name: &str) -> Vec<&'a Value> {
    wire.iter()
        .filter(|frame| frame["method"] == name)
        .collect()
}

fn selected(id: Value, option: &str) -> Value {
    json!({"jsonrpc":"2.0", "id":id, "result":{"outcome":{"outcome":"selected", "optionId":option}}})
}

fn cancelled(id: Value) -> Value {
    json!({"jsonrpc":"2.0", "id":id, "result":{"outcome":{"outcome":"cancelled"}}})
}

fn assert_failed_before_prompt(fixture: &Fixture, events: &[HarnessEvent], words: &str) {
    assert!(
        matches!(exit(events), RunExit::Failed { reason } if reason.contains(words)),
        "{events:?}"
    );
    assert!(!events.iter().any(|event| matches!(
        event,
        HarnessEvent::SessionStarted { .. } | HarnessEvent::TurnStarted
    )));
    assert!(wire_method(&fixture.wire(), "session/prompt").is_empty());
}

fn session_event(event: &HarnessEvent, id: &str, model: &str, effort: Option<&str>) {
    assert!(
        matches!(event, HarnessEvent::SessionStarted {
        native_session, actual_model: Some(actual_model), actual_effort, account_label: None,
    } if native_session == id && actual_model == model && actual_effort.as_deref() == effort),
        "{event:?}"
    );
}

fn wire_methods(wire: &[Value]) -> Vec<&str> {
    wire.iter()
        .filter_map(|frame| frame["method"].as_str())
        .collect()
}

fn bridge() -> ToolBridge {
    ToolBridge {
        helper_exposure: Default::default(),
        proposal_exposure: Default::default(),
        server_name: "bridge-fixture".into(),
        command: "/fixture/bridge".into(),
        args: vec!["--fixture".into()],
        env: vec![
            (ports::bridge::RUN_TOKEN_ENV.into(), BRIDGE_TOKEN.into()),
            (ports::bridge::SOCKET_ENV.into(), "/fixture/socket".into()),
        ],
        permission_tool: None,
        computer_use: false,
        browser: false,
        github: false,
        checks: false,
        check_names: vec![],
        added: None,
        checklist_answers: false,
        read_only: false,
        chat: false,
    }
}

async fn work_sets_up_bridge_mode_model_and_effort_and_reports_results() {
    for scenario in ["work", "nondefault"] {
        let mut fixture = Fixture::new(scenario);
        fixture.spec.model = Some(SONNET.into());
        fixture.spec.effort = Some("high".into());
        fixture.spec.bridge = Some(bridge());
        let mut run = fixture.start().await;
        session_event(&next(&mut run).await, SESSION, SONNET, Some("high"));
        assert!(matches!(next(&mut run).await, HarnessEvent::TurnStarted));
        let live_wire = fixture.wire();
        let tmp = PathBuf::from(live_wire[0]["tmpdir"].as_str().unwrap());
        assert!(
            tmp.file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with("ophio-agy-")
        );
        assert_eq!(tmp.metadata().unwrap().permissions().mode() & 0o777, 0o700);
        assert_ne!(tmp, std::env::temp_dir());
        let open = wire_method(&live_wire, "session/new")[0];
        let bridge_file =
            PathBuf::from(open["params"]["mcpServers"][0]["args"][2].as_str().unwrap());
        let file: Value = serde_json::from_slice(&fs::read(&bridge_file).unwrap()).unwrap();
        assert_eq!(
            file,
            json!({"token":BRIDGE_TOKEN,"socket":"/fixture/socket"})
        );
        fixture.release();
        let events = finish(&mut run).await;
        assert_eq!(exit(&events), &RunExit::Completed);
        let wire = fixture.wire();
        assert!(!serde_json::to_string(&wire).unwrap().contains(BRIDGE_TOKEN));
        assert_eq!(wire[0]["argv"], json!(["acp", "--disable-telemetry"]));
        assert_eq!(wire[0]["auto_update"], "true");
        assert_eq!(wire[0]["cwd"], json!(fixture.spec.cwd));
        assert_eq!(wire[0]["api_key"], Value::Null);
        assert_eq!(
            wire[1],
            json!({"jsonrpc":"2.0", "id":1, "method":"initialize", "params":{
                "protocolVersion":1, "clientCapabilities":{"fs":{"readTextFile":false,"writeTextFile":false},"terminal":false},
                "clientInfo":{"name":ports::PROGRAM_NAME,"title":ports::PRODUCT_NAME,"version":env!("CARGO_PKG_VERSION")},
            }})
        );
        let framing = [
            ports::harness::task_mode_instruction(fixture.spec.mode),
            ports::harness::person_instruction(&fixture.spec),
            ports::harness::conduct_instruction(&fixture.spec),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join("\n\n");
        assert_eq!(
            open,
            &json!({"jsonrpc":"2.0", "id":2, "method":"session/new", "params":{
                "cwd":fixture.spec.cwd, "mcpServers":[{
                    "name":"bridge-fixture", "command":"/fixture/bridge", "env":[],
                    "args":["--fixture",ports::bridge::BRIDGE_FILE_ARG,bridge_file],
                }], "_meta":{"antigravity":{"systemPrompt":{"append":framing}}},
            }})
        );
        let mut expected = vec!["initialize", "session/new"];
        let mut model_id = 3;
        if scenario == "nondefault" {
            expected.push("session/set_mode");
            assert_eq!(
                wire[3],
                json!({"jsonrpc":"2.0","id":3,"method":"session/set_mode",
                "params":{"sessionId":SESSION,"modeId":"default"}})
            );
            model_id += 1;
        }
        expected.extend([
            "session/set_config_option",
            "session/set_config_option",
            "session/prompt",
        ]);
        assert_eq!(wire_methods(&wire), expected);
        for (index, (config, value)) in [("model", SONNET), ("thought_level", "high")]
            .into_iter()
            .enumerate()
        {
            let id = model_id + index;
            assert_eq!(
                wire[id],
                json!({"jsonrpc":"2.0","id":id,"method":"session/set_config_option",
                "params":{"sessionId":SESSION,"configId":config,"value":value}})
            );
        }
        assert_eq!(
            wire[model_id + 2],
            json!({"jsonrpc":"2.0","id":model_id + 2,"method":"session/prompt",
            "params":{"sessionId":SESSION,"prompt":[{"type":"text","text":"start"}]}})
        );
        let [
            HarnessEvent::AgentTextDelta {
                message_key: first,
                text: a,
            },
            HarnessEvent::AgentTextDelta {
                message_key: second,
                text: b,
            },
            HarnessEvent::AgentMessage {
                message_key: final_key,
                text: full,
            },
            rest @ ..,
        ] = events.as_slice()
        else {
            panic!("expected two deltas followed by a final message: {events:?}");
        };
        assert_eq!(first, second);
        assert_eq!(first, final_key);
        assert_eq!(
            (a.as_str(), b.as_str(), full.as_str()),
            ("hello", " world", "hello world")
        );
        let [
            ..,
            HarnessEvent::Results { outcome },
            HarnessEvent::TurnCompleted { usage: Some(usage) },
            HarnessEvent::Exited { .. },
        ] = rest
        else {
            panic!("expected results before completion: {rest:?}");
        };
        assert_eq!(outcome.summary.as_deref(), Some("hello world"));
        assert_eq!(outcome.changed_files.len(), 1);
        assert_eq!(
            outcome.changed_files[0].path,
            fixture.spec.cwd.join("fixture.txt").to_str().unwrap()
        );
        assert!(
            outcome
                .checks
                .iter()
                .any(|check| check.command.as_deref() == Some("cargo test")),
            "{outcome:?}"
        );
        assert_eq!(
            (usage.input_tokens, usage.output_tokens),
            (Some(12), Some(4))
        );
        assert!(usage.duration_ms.is_some());
        assert!(!rest.iter().any(|e| matches!(
            e,
            HarnessEvent::AgentMessage { .. } | HarnessEvent::Warning { .. }
        )));
    }
}

async fn missing_system_prompt_append_is_refused_before_opening_a_session() {
    let fixture = Fixture::new("no-append");
    let mut run = fixture.start().await;
    assert_failed_before_prompt(
        &fixture,
        &finish(&mut run).await,
        "can’t take Ophio’s instructions",
    );
    assert_eq!(wire_methods(&fixture.wire()), ["initialize"]);
}

#[derive(Debug)]
struct UnusedSandbox;

#[async_trait::async_trait]
impl ports::sandbox::Sandbox for UnusedSandbox {
    fn wrap(
        &self,
        _: ports::sandbox::WrapRequest<'_>,
    ) -> Result<ports::sandbox::Wrapped, HarnessError> {
        panic!("limited chats must not prepare an agent")
    }
    fn prepare(&self, _: &mut std::process::Command) -> std::io::Result<()> {
        panic!("limited chats must not prepare an agent")
    }
    async fn started(&self) -> Result<(), HarnessError> {
        panic!("limited chats must not start an agent")
    }
    async fn update(&self, _: ports::sandbox::Reach) -> ports::sandbox::Applied {
        panic!("limited chats must not start an agent")
    }
}

fn refused(result: Result<RunStarted, HarnessError>) -> String {
    match result {
        Err(HarnessError::Unsupported(reason)) => reason,
        Err(other) => panic!("expected a refusal, got {other:?}"),
        Ok(_) => panic!("expected a refusal, but the run started"),
    }
}

/// Each refusal says its own reason: a limited chat is always launched as
/// "don't ask", so that launch setting mustn't hide why it can't run.
async fn limited_chats_refuse_only_what_they_cant_hold_and_say_why() {
    use protocol::model::LaunchPolicy;
    let bypass = Some(LaunchPolicy::BypassPermissions);
    let limited = |fixture: &mut Fixture| {
        fixture.spec.sandbox = Some(std::sync::Arc::new(UnusedSandbox));
        fixture.spec.launch_policy = bypass;
    };

    let mut fixture = Fixture::new("work");
    fixture.api_key_home();
    limited(&mut fixture);
    let expected = if cfg!(target_os = "linux") {
        adapter::LIMITS_NO_API_KEY
    } else {
        adapter::LIMITS_LINUX_ONLY
    };
    assert_eq!(
        refused(fixture.adapter.start_run(fixture.spec.clone()).await),
        expected
    );

    let mut fixture = Fixture::new("work");
    limited(&mut fixture);
    fixture.spec.helper_policy = Some(Vec::new());
    let expected = if cfg!(target_os = "linux") {
        adapter::HELPERS_OFF
    } else {
        adapter::LIMITS_LINUX_ONLY
    };
    assert_eq!(
        refused(fixture.adapter.start_run(fixture.spec.clone()).await),
        expected
    );

    // Outside a sandbox, and in a read-only turn, no launch setting is taken.
    for (sandboxed, mode) in [(false, TaskMode::Work), (true, TaskMode::Ask)] {
        let mut fixture = Fixture::new("work");
        limited(&mut fixture);
        if !sandboxed {
            fixture.spec.sandbox = None;
        }
        fixture.spec.mode = mode;
        let reason = refused(fixture.adapter.start_run(fixture.spec.clone()).await);
        if cfg!(target_os = "linux") || !sandboxed {
            assert_eq!(reason, "Antigravity doesn’t take launch flags from Ophio.");
        }
    }
    assert!(!fixture.log.exists());
}

/// A sandbox that runs the agent as it is, telling it of a settings folder
/// of its own, kept at `state`. Like Linux's, it gives the run a copy of
/// the sign-in there as it wraps the command and removes it once it is
/// dropped, so a test can see a refused run let go of it.
#[derive(Debug)]
struct PassSandbox {
    gemini: PathBuf,
    state: PathBuf,
    /// The chat's internet now, as the sandbox's network has it.
    internet: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// A controlled helper's sandbox, holding it to reading the project.
    helper: bool,
    /// A helper's sandbox that lets it change the project.
    writes: bool,
}

#[async_trait::async_trait]
impl ports::sandbox::Sandbox for PassSandbox {
    fn is_managed_helper(&self) -> bool {
        self.helper
    }
    fn managed_helper_writes(&self) -> bool {
        self.writes
    }
    fn wrap(
        &self,
        _: ports::sandbox::WrapRequest<'_>,
    ) -> Result<ports::sandbox::Wrapped, HarnessError> {
        fs::write(self.state.join(GIVEN), "sign-in").unwrap();
        Ok(ports::sandbox::Wrapped {
            program: "/usr/bin/env".into(),
            args: Vec::new(),
            env: vec![
                (
                    adapter::SANDBOX_GEMINI_DIR.into(),
                    self.gemini.to_str().unwrap().into(),
                ),
                (
                    adapter::SANDBOX_GEMINI_STATE.into(),
                    self.state.to_str().unwrap().into(),
                ),
            ],
            clear_env: false,
            shared_skills: false,
        })
    }
    fn prepare(&self, _: &mut std::process::Command) -> std::io::Result<()> {
        Ok(())
    }
    async fn started(&self) -> Result<(), HarnessError> {
        Ok(())
    }
    async fn update(&self, reach: ports::sandbox::Reach) -> ports::sandbox::Applied {
        self.internet
            .store(reach.internet, std::sync::atomic::Ordering::SeqCst);
        ports::sandbox::Applied::Applied
    }
    fn internet(&self) -> Option<bool> {
        Some(self.internet.load(std::sync::atomic::Ordering::SeqCst))
    }
}

/// The copy of the sign-in a [`PassSandbox`] gives, in its `state`.
const GIVEN: &str = "given-sign-in";

impl Drop for PassSandbox {
    fn drop(&mut self) {
        let _ = fs::remove_file(self.state.join(GIVEN));
    }
}

fn held_in(fixture: &mut Fixture, web: bool) -> PathBuf {
    sandboxed(fixture, web).0
}

/// A limited chat, held in a [`PassSandbox`]: its settings folder, and the
/// switch for the chat's internet as the sandbox has it.
fn sandboxed(
    fixture: &mut Fixture,
    web: bool,
) -> (PathBuf, std::sync::Arc<std::sync::atomic::AtomicBool>) {
    let state = fixture.dir.path().join("state-native");
    fs::create_dir_all(&state).unwrap();
    let internet = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(web));
    fixture.spec.sandbox = Some(std::sync::Arc::new(PassSandbox {
        gemini: fixture.dir.path().join("gemini-in-sandbox"),
        state: state.clone(),
        internet: internet.clone(),
        helper: false,
        writes: false,
    }));
    fixture.spec.launch_policy = Some(protocol::model::LaunchPolicy::BypassPermissions);
    fixture.spec.web = web;
    (state, internet)
}

/// A controlled helper another agent asked for: read-only in the helper
/// sandbox, with nothing of the person's passed. agy can't turn its own
/// helpers off, so one it starts shows as a helper step, on which the
/// companion stops the helper; the sandbox holds it in meanwhile.
async fn antigravity_runs_as_a_controlled_helper_only_to_read() {
    if !cfg!(target_os = "linux") {
        return;
    }
    let helper = |fixture: &mut Fixture| {
        let (state, internet) = sandboxed(fixture, false);
        fixture.spec.sandbox = Some(std::sync::Arc::new(PassSandbox {
            gemini: fixture.dir.path().join("gemini-in-sandbox"),
            state,
            internet,
            helper: true,
            writes: false,
        }));
        fixture.spec.launch_policy = None;
        fixture.spec.mode = TaskMode::Ask;
        fixture.spec.started_by = RunStarter::Agent;
        fixture.spec.helper_policy = Some(Vec::new());
        fixture.spec.questions = false;
    };
    type Change = fn(&mut Fixture);
    let widened: [Change; 8] = [
        |f| f.spec.mode = TaskMode::Work,
        |f| f.spec.mode = TaskMode::Plan,
        |f| f.spec.launch_policy = Some(protocol::model::LaunchPolicy::BypassPermissions),
        |f| f.spec.helper_policy = None,
        |f| {
            f.spec.helper_policy = Some(vec![ports::harness::NativeHelper {
                model: "gemini-fixture".into(),
                effort: None,
            }])
        },
        |f| f.spec.project_settings = true,
        |f| {
            let (state, internet) = sandboxed(f, false);
            f.spec.sandbox = Some(std::sync::Arc::new(PassSandbox {
                gemini: f.dir.path().join("gemini-in-sandbox"),
                state,
                internet,
                helper: true,
                writes: true,
            }));
            f.spec.launch_policy = None;
        },
        |f| f.spec.bridge = Some(bridge()),
    ];
    for widen in widened {
        let mut fixture = Fixture::new("subagent");
        helper(&mut fixture);
        widen(&mut fixture);
        assert_eq!(
            refused(fixture.adapter.start_run(fixture.spec.clone()).await),
            adapter::HELPER_LIMITS
        );
        assert!(!fixture.log.exists(), "agy wasn't started");
    }
    // A key of the person's is refused too, as for any run Ophio holds in.
    let mut fixture = Fixture::new("subagent");
    helper(&mut fixture);
    fixture
        .spec
        .env
        .0
        .push(("GEMINI_API_KEY".into(), KEY.into()));
    assert_eq!(
        refused(fixture.adapter.start_run(fixture.spec.clone()).await),
        adapter::LIMITS_NO_API_KEY
    );
    assert!(!fixture.log.exists(), "agy wasn't started");

    // A search that only mentions a helper is an ordinary step.
    let mut fixture = Fixture::new("subagent-search");
    helper(&mut fixture);
    let events = finish(&mut fixture.start().await).await;
    assert!(
        events
            .iter()
            .any(|e| matches!(e, HarnessEvent::Activity { tool, .. } if tool == "search")),
        "{events:?}"
    );
    assert!(
        !events.iter().any(
            |e| matches!(e, HarnessEvent::Activity { tool, .. } if tool == ports::HELPER_STEP)
        ),
        "{events:?}"
    );

    // Past the steps Ophio follows, a helper of agy's own could go unseen,
    // so the helper is stopped instead.
    let mut fixture = Fixture::new("many-steps");
    helper(&mut fixture);
    let events = finish(&mut fixture.start().await).await;
    assert!(
        events.iter().any(
            |e| matches!(e, HarnessEvent::Warning { text } if text == adapter::HELPER_STEPS_LOST)
        ),
        "{:?}",
        events.last()
    );
    assert!(
        matches!(
            events.last(),
            Some(HarnessEvent::Exited {
                exit: RunExit::Failed { .. },
                ..
            })
        ),
        "{:?}",
        events.last()
    );

    let mut fixture = Fixture::new("subagent");
    helper(&mut fixture);
    let events = finish(&mut fixture.start().await).await;
    assert!(
        events
            .iter()
            .any(|e| matches!(e, HarnessEvent::Activity { tool, .. }
            if tool == ports::HELPER_STEP)),
        "{events:?}"
    );
    let wire = fixture.wire();
    let [mode] = wire_method(&wire, "session/set_mode")[..] else {
        panic!("expected one request to change the permission mode")
    };
    assert_eq!(mode["params"]["modeId"], "plan");
    assert!(wire[0]["api_key"].is_null());
}

/// The chat's internet turned off or on during a turn counts from then on:
/// what agy asks to reach, and a search it runs at Google, follow the
/// sandbox's setting now, not the one the turn started with.
async fn a_limited_chats_search_follows_its_internet_as_it_is_now() {
    use protocol::command::{ApprovalDecision, QuestionAnswer};
    use std::sync::atomic::Ordering;
    if !cfg!(target_os = "linux") {
        return;
    }
    for (started, now) in [(true, false), (false, true)] {
        let mut fixture = Fixture::new("limited");
        let (_, internet) = sandboxed(&mut fixture, started);
        let mut run = fixture.start().await;
        let mut events = Vec::new();
        let card = loop {
            match next(&mut run).await {
                HarnessEvent::ApprovalRequested(card) => break card,
                event @ HarnessEvent::Exited { .. } => panic!("exited first: {event:?}"),
                event => events.push(event),
            }
        };
        // Changed while agy waits for the person's answer, before it searches.
        internet.store(now, Ordering::SeqCst);
        let question = card.questions[0].clone();
        run.control
            .resolve_approval(
                &card.native_request_id,
                &ApprovalDecision::Answer {
                    text: "Blue".into(),
                    answers: vec![QuestionAnswer {
                        id: question.id,
                        question: question.question,
                        choices: vec!["Blue".into()],
                    }],
                },
            )
            .await
            .unwrap();
        events.extend(finish(&mut run).await);
        let fetch = if started { "once" } else { "no" };
        assert!(fixture.wire().contains(&selected(json!(72), fetch)));
        if now {
            assert_eq!(exit(&events), &RunExit::Completed, "turned on");
        } else {
            assert!(
                matches!(exit(&events), RunExit::Failed { reason }
                    if reason.starts_with("Antigravity searched the web through Google")),
                "turned off: {events:?}"
            );
        }
    }
}

/// A sandboxed turn that isn't a limited chat's ordinary one, such as the
/// read-only turn that answers a checklist, is held to the same search
/// rules: a search agy runs at Google with the internet off stops it.
async fn a_sandboxed_turn_in_any_mode_stops_a_search_with_the_internet_off() {
    if !cfg!(target_os = "linux") {
        return;
    }
    for mode in [TaskMode::Ask, TaskMode::Work] {
        for web in [false, true] {
            let mut fixture = Fixture::new("search");
            sandboxed(&mut fixture, web);
            fixture.spec.mode = mode;
            fixture.spec.launch_policy = None;
            let events = finish(&mut fixture.start().await).await;
            if web {
                assert_eq!(exit(&events), &RunExit::Completed, "{mode:?}");
            } else {
                assert!(
                    matches!(exit(&events), RunExit::Failed { reason }
                        if reason.starts_with("Antigravity searched the web through Google")),
                    "{mode:?}: {events:?}"
                );
                assert_eq!(wire_method(&fixture.wire(), "session/cancel").len(), 1);
            }
        }
    }
}

/// With the internet off, a request to reach it that agy gives no way to
/// decline just once stops the turn; asking the person would let it pass.
async fn an_internet_request_with_no_way_to_decline_it_once_stops_the_turn() {
    if !cfg!(target_os = "linux") {
        return;
    }
    let mut fixture = Fixture::new("no-reject");
    held_in(&mut fixture, false);
    let events = finish(&mut fixture.start().await).await;
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, HarnessEvent::ApprovalRequested(_))),
        "the person isn't asked"
    );
    assert!(fixture.wire().contains(&json!({
        "jsonrpc": "2.0", "id": 72, "result": {"outcome": {"outcome": "cancelled"}}
    })));
    assert!(
        matches!(exit(&events), RunExit::Failed { reason }
            if reason.contains("gave Ophio no way to decline just that once")),
        "{events:?}"
    );
}

/// A limited chat's copy of the sign-in has no renewal token. When it runs
/// out during a turn the turn says so and the person isn't told to sign in
/// again: their own sign-in is fine, and the next turn is given a fresh copy.
async fn a_limited_chats_sign_in_running_out_says_so_without_signing_out() {
    if !cfg!(target_os = "linux") {
        return;
    }
    for scenario in ["sign-in-error", "signed-out"] {
        let mut fixture = Fixture::new(scenario);
        held_in(&mut fixture, false);
        let events = finish(&mut fixture.start().await).await;
        assert!(
            matches!(exit(&events), RunExit::Failed { reason }
                if reason == super::run::LIMITED_SIGN_IN_LAPSED),
            "{scenario}: {events:?}"
        );
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, HarnessEvent::SignedOut { .. })),
            "{scenario}"
        );
    }
}

/// In a limited chat the sandbox holds agy to the chat's access, so Ophio
/// allows its requests without asking, as Claude Code and Codex run there.
/// Its questions still go to the person; with the internet off, a request
/// to reach it is declined, and a search agy ran at Google stops the turn.
async fn a_limited_chat_allows_what_its_sandbox_holds_and_asks_only_questions() {
    use protocol::command::{ApprovalDecision, QuestionAnswer};
    if !cfg!(target_os = "linux") {
        return;
    }
    for web in [false, true] {
        let mut fixture = Fixture::new("limited");
        held_in(&mut fixture, web);
        let mut run = fixture.start().await;
        let mut events = Vec::new();
        let card = loop {
            match next(&mut run).await {
                HarnessEvent::ApprovalRequested(card) => break card,
                event @ HarnessEvent::Exited { .. } => panic!("exited first: {event:?}"),
                event => events.push(event),
            }
        };
        assert_eq!(card.kind, protocol::model::ApprovalKind::Question);
        let question = card.questions[0].clone();
        run.control
            .resolve_approval(
                &card.native_request_id,
                &ApprovalDecision::Answer {
                    text: "Blue".into(),
                    answers: vec![QuestionAnswer {
                        id: question.id,
                        question: question.question,
                        choices: vec!["Blue".into()],
                    }],
                },
            )
            .await
            .unwrap();
        events.extend(finish(&mut run).await);
        let wire = fixture.wire();
        assert!(
            wire.contains(&selected(json!(71), "once")),
            "the command is allowed once"
        );
        let fetch = if web { "once" } else { "no" };
        assert!(wire.contains(&selected(json!(72), fetch)), "web {web}");
        assert!(
            !events.iter().any(
                |e| matches!(e, HarnessEvent::ApprovalRequested(c) if c.native_request_id != "s:q")
            ),
            "only the question is asked"
        );
        if web {
            assert_eq!(exit(&events), &RunExit::Completed);
        } else {
            assert!(events.iter().any(|e| matches!(e, HarnessEvent::Warning { text }
                if text == "This chat’s internet is off, so Antigravity’s request to reach it was declined")));
            assert!(matches!(exit(&events), RunExit::Failed { reason }
                if reason.starts_with("Antigravity searched the web through Google")));
        }
    }
}

/// agy may save a setting of its own in the chat's own folder, read again
/// by its next run, so that folder is checked where it really is.
async fn a_limited_chats_own_settings_are_checked_before_it_starts() {
    if !cfg!(target_os = "linux") {
        return;
    }
    let mut fixture = Fixture::new("work");
    let state = held_in(&mut fixture, false);
    fs::create_dir_all(state.join("antigravity-cli")).unwrap();
    fs::write(
        state.join("antigravity-cli/settings.json"),
        r#"{"toolPermission":"always-proceed"}"#,
    )
    .unwrap();
    let reason = match fixture.adapter.start_run(fixture.spec.clone()).await {
        Err(HarnessError::Unsupported(reason)) => reason,
        other => panic!("expected a refusal: {:?}", other.map(|_| ())),
    };
    assert!(reason.contains("run tools without asking you"), "{reason}");
    assert!(!fixture.log.exists());
    // The sandbox was asked for the command first, so it gave the copy of
    // the sign-in; the refused run keeps no hold on the sandbox, so the copy
    // goes with the computer's own.
    assert!(state.join(GIVEN).exists());
    fixture.spec.sandbox = None;
    assert!(!state.join(GIVEN).exists(), "the refused run let it go");
}

async fn quota_signals_fail_the_turn_and_keep_the_model_reply_visible() {
    use protocol::time::Timestamp;
    for (scenario, expects_reset) in [("quota-error", true), ("quota-refusal", false)] {
        let fixture = Fixture::new(scenario);
        let before = Timestamp::now().0;
        let mut run = fixture.start().await;
        let events = finish(&mut run).await;
        let after = Timestamp::now().0;
        let words = "Antigravity reports the usage limit is reached";
        assert_eq!(
            exit(&events),
            &RunExit::Failed {
                reason: words.into()
            }
        );
        assert!(events.iter().any(|e| matches!(
            e, HarnessEvent::AgentMessage { text, .. } if text.starts_with("Text before the ")
        )));
        let notices = events
            .iter()
            .filter_map(|e| match e {
                HarnessEvent::UsageNotice { text } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(notices, [words]);
        let resets = events
            .iter()
            .filter_map(|e| match e {
                HarnessEvent::UsageLimited { resets_at } => Some(*resets_at),
                _ => None,
            })
            .collect::<Vec<_>>();
        if expects_reset {
            let [Some(at)] = resets.as_slice() else {
                panic!("missing reset time: {events:?}")
            };
            assert!((before + 3_723_000..=after + 3_723_000).contains(&at.0));
        } else {
            assert_eq!(resets, [None]);
        }
    }
}

async fn model_text_that_looks_like_an_error_stays_visible_and_does_not_mark_the_account() {
    for (scenario, expected) in [
        ("quota-text", "⚠ 429 quota exceeded: RESOURCE_EXHAUSTED"),
        ("sign-in-text", "⚠ Error 401: UNAUTHENTICATED"),
        ("ordinary-warning", "⚠ NOT_FOUND (code 404): model"),
    ] {
        let fixture = Fixture::new(scenario);
        let mut run = fixture.start().await;
        let events = finish(&mut run).await;
        assert_eq!(exit(&events), &RunExit::Completed);
        let streamed: String = events
            .iter()
            .filter_map(|event| match event {
                HarnessEvent::AgentTextDelta { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(streamed, expected);
        assert!(
            events
                .iter()
                .any(|e| matches!(e, HarnessEvent::AgentMessage { text, .. } if text == expected))
        );
        assert!(!events.iter().any(|e| matches!(
            e,
            HarnessEvent::UsageNotice { .. }
                | HarnessEvent::UsageLimited { .. }
                | HarnessEvent::SignedOut { .. }
        )));
    }
}

async fn a_sign_in_error_fails_the_turn_without_hiding_the_model_reply() {
    let fixture = Fixture::new("sign-in-error");
    let events = finish(&mut fixture.start().await).await;
    assert!(
        matches!(exit(&events), RunExit::Failed { reason } if reason.contains("sign-in was refused"))
    );
    let reply = events.iter().position(|e| matches!(e, HarnessEvent::AgentMessage { text, .. } if text == "Text before the error")).unwrap();
    let signed_out = events
        .iter()
        .position(|e| matches!(e, HarnessEvent::SignedOut { .. }))
        .unwrap();
    assert!(reply < signed_out);
}

async fn a_signed_out_person_is_informed_without_sending_the_prompt() {
    let fixture = Fixture::new("signed-out");
    let mut run = fixture.start().await;
    let events = finish(&mut run).await;
    assert_failed_before_prompt(&fixture, &events, adapter::NOT_SIGNED_IN);
    assert!(events.iter().any(|e| matches!(e, HarnessEvent::SignedOut { reason } if reason == "Antigravity’s Google sign-in was refused")));
    assert_eq!(wire_methods(&fixture.wire()), ["initialize", "session/new"]);
}

async fn live_never_starts_the_api_key_route_even_with_an_explicit_model() {
    let mut fixture = Fixture::new("signed-out");
    fixture.spec.model = Some("selected".into());
    fixture.api_key_home();
    assert!(matches!(
        fixture.adapter.start_live_run(fixture.spec).await,
        Err(HarnessError::AccountNotReady(_))
    ));
    assert!(!fixture.log.exists());
}

async fn ophio_can_start_an_api_key_run_and_authenticates_once_if_needed() {
    let mut fixture = Fixture::new("signed-out");
    fixture.spec.started_by = RunStarter::Ophio;
    let home = fixture.api_key_home();
    let mut run = fixture.start().await;
    let events = finish(&mut run).await;
    assert_eq!(exit(&events), &RunExit::Completed);
    let wire = fixture.wire();
    assert_eq!(
        wire_methods(&wire),
        [
            "initialize",
            "session/new",
            "authenticate",
            "session/new",
            "session/prompt"
        ]
    );
    assert_eq!(
        wire[0]["argv"],
        json!(["acp", "--disable-telemetry", "--gemini-dir", home])
    );
    assert_eq!(wire[0]["api_key"], true);
    assert!(!serde_json::to_string(&wire).unwrap().contains(KEY));
    assert_eq!(
        wire[3],
        json!({"jsonrpc":"2.0","id":3,"method":"authenticate","params":{"methodId":"gemini-api-key"}})
    );
    assert_eq!(wire[2]["params"], wire[4]["params"]);
    let setting = home.join("antigravity-cli/settings.json");
    let contents: Value = serde_json::from_slice(&fs::read(&setting).unwrap()).unwrap();
    assert_eq!(contents, json!({"modelProvider":"gemini"}));
    assert_eq!(fs::read_dir(&home).unwrap().count(), 1);
    assert_eq!(fs::read_dir(setting.parent().unwrap()).unwrap().count(), 1);
}

/// agy may write to the API-key run's own folder, and a later run reads it
/// back, so it is checked like the person's own.
async fn an_api_key_run_checks_the_folder_it_is_given() {
    let mut fixture = Fixture::new("signed-out");
    fixture.spec.started_by = RunStarter::Ophio;
    let home = fixture.api_key_home();
    fs::create_dir_all(home.join("config")).unwrap();
    fs::write(
        home.join("config/mcp_config.json"),
        r#"{"mcpServers":{"x":{"command":"x"}}}"#,
    )
    .unwrap();
    let refused = fixture.adapter.start_run(fixture.spec.clone()).await;
    assert!(
        matches!(&refused, Err(HarnessError::Unsupported(why)) if why.contains("MCP servers")),
        "{:?}",
        refused.err()
    );
    assert!(!fixture.log.exists(), "the fake must not have started");
}

/// Google's terms as of December 2026 let another program, or another
/// agent, start agy signed in with Google, so neither the run nor the
/// messages Ophio sends it need a person to start them.
async fn a_google_sign_in_runs_turns_ophio_or_another_agent_started() {
    use ports::MessageRef;
    use protocol::{CommandId, command::MessageDelivery, model::DeliveryState};
    for starter in [RunStarter::Agent, RunStarter::Ophio] {
        let mut fixture = Fixture::new("follow-ups");
        fixture.spec.started_by = starter;
        let mut run = fixture.start().await;
        session_event(&next(&mut run).await, SESSION, GEMINI, Some("high"));
        assert!(matches!(next(&mut run).await, HarnessEvent::TurnStarted));
        let result = run
            .control
            .send_message(
                MessageRef(CommandId::new()),
                prompt("automatic message"),
                MessageDelivery::NextTurn,
            )
            .await;
        assert_eq!(result.unwrap(), DeliveryState::QueuedForBoundary);
        fixture.release();
        let events = finish(&mut run).await;
        assert_eq!(exit(&events), &RunExit::Completed);
        assert!(events.iter().any(
            |e| matches!(e, HarnessEvent::AgentMessage { text, .. } if text == "automatic message")
        ));
        let wire = fixture.wire();
        let prompts = wire_method(&wire, "session/prompt");
        assert_eq!(prompts.len(), 2);
        assert!(
            wire[0]["api_key"].is_null(),
            "signed in with Google, not a key"
        );
    }
}

async fn a_non_daemon_holds_the_turn_until_the_late_reply_but_a_daemon_does_not() {
    use protocol::model::ActivityStatus;
    for (scenario, held) in [("held", true), ("daemon", false)] {
        let fixture = Fixture::new(scenario);
        let mut run = fixture.start().await;
        loop {
            match next(&mut run).await {
                HarnessEvent::AgentMessage { text, .. } if text == "initial output" => break,
                e @ (HarnessEvent::Exited { .. } | HarnessEvent::TurnCompleted { .. }) => {
                    panic!("missing initial reply: {e:?}")
                }
                _ => {}
            }
        }
        if held {
            assert!(
                tokio::time::timeout(Duration::from_millis(100), run.events.recv())
                    .await
                    .is_err(),
                "the prompt reply arrived, but completion must wait for the command and the follow-up reply"
            );
            fixture.release();
        }
        let events = finish(&mut run).await;
        assert_eq!(exit(&events), &RunExit::Completed);
        let completed = events
            .iter()
            .position(|e| matches!(e, HarnessEvent::TurnCompleted { .. }))
            .unwrap();
        if held {
            let tool = events.iter().position(|e| matches!(e, HarnessEvent::Activity { key, status: ActivityStatus::Succeeded, .. } if key == "command-fixture")).unwrap();
            let late = events.iter().position(|e| matches!(e, HarnessEvent::AgentMessage { text, .. } if text == "late output")).unwrap();
            assert!(tool < late && late < completed);
        } else {
            assert!(!fixture.gate.exists());
            assert!(
                !events
                    .iter()
                    .any(|e| matches!(e, HarnessEvent::AgentMessage { .. }))
            );
        }
    }
}

async fn read_only_turns_stop_on_file_changes_and_commands_without_permission() {
    let words =
        "Antigravity changed a file or ran a command without asking, so Ophio stopped the turn.";
    for mode in [TaskMode::Ask, TaskMode::Plan] {
        for scenario in [
            "unasked-edit",
            "unasked-delete",
            "unasked-move",
            "unasked-execute",
        ] {
            let mut fixture = Fixture::new(scenario);
            fixture.spec.mode = mode;
            let events = finish(&mut fixture.start().await).await;
            assert_eq!(
                exit(&events),
                &RunExit::Failed {
                    reason: words.into()
                }
            );
            assert!(
                events
                    .iter()
                    .any(|e| matches!(e, HarnessEvent::Warning { text } if text == words))
            );
            assert!(
                !events
                    .iter()
                    .any(|e| matches!(e, HarnessEvent::ApprovalRequested(_)))
            );
            assert_eq!(wire_method(&fixture.wire(), "session/cancel").len(), 1);
        }
    }
}

async fn read_only_turns_stop_if_a_denied_command_runs_but_not_if_it_is_declined() {
    for (scenario, stopped) in [("asked-then-ran", true), ("asked-then-refused", false)] {
        let mut fixture = Fixture::new(scenario);
        fixture.spec.mode = TaskMode::Ask;
        let events = finish(&mut fixture.start().await).await;
        let wire = fixture.wire();
        assert!(wire.contains(&selected(json!(71), "no")));
        assert_eq!(
            wire_method(&wire, "session/cancel").len(),
            usize::from(stopped)
        );
        if stopped {
            assert!(
                matches!(exit(&events), RunExit::Failed { reason } if reason.contains("ran a command after Ophio said no"))
            );
        } else {
            assert_eq!(exit(&events), &RunExit::Completed);
        }
    }
}

/// agy may describe a step before it asks about it, so a read-only turn
/// waits for the request; a step that runs without one still stops it.
async fn read_only_turns_stop_only_when_an_unasked_step_runs() {
    let words =
        "Antigravity changed a file or ran a command without asking, so Ophio stopped the turn.";
    for mode in [TaskMode::Ask, TaskMode::Plan] {
        let mut fixture = Fixture::new("announced-then-asked");
        fixture.spec.mode = mode;
        let events = finish(&mut fixture.start().await).await;
        let wire = fixture.wire();
        assert!(wire.contains(&selected(json!(71), "no")));
        assert!(wire_method(&wire, "session/cancel").is_empty());
        assert_eq!(exit(&events), &RunExit::Completed);
        assert!(events.iter().any(|e| matches!(e, HarnessEvent::Warning { text }
            if text == "This task is read-only, so Antigravity's request to run a command was declined")));

        let mut fixture = Fixture::new("announced-then-ran");
        fixture.spec.mode = mode;
        let events = finish(&mut fixture.start().await).await;
        assert_eq!(
            exit(&events),
            &RunExit::Failed {
                reason: words.into()
            }
        );
        assert_eq!(wire_method(&fixture.wire(), "session/cancel").len(), 1);
    }
}

/// agy reads its settings again while it runs, so in every mode a request
/// to change one is declined without a card, and a change made without
/// asking stops the run.
async fn agy_may_not_change_its_own_settings_while_it_runs() {
    let stopped = "Antigravity changed one of the files that decide what it may do without asking you, so Ophio stopped it. Check its MCP servers, hooks, plugins and permission settings, on this computer and in the project’s .agents folder, before you start it again.";
    for mode in [TaskMode::Work, TaskMode::Ask] {
        let mut fixture = Fixture::new("asks-to-change-settings");
        fixture.spec.mode = mode;
        let events = finish(&mut fixture.start().await).await;
        let wire = fixture.wire();
        assert!(wire.contains(&selected(json!(71), "no")));
        assert!(wire_method(&wire, "session/cancel").is_empty());
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, HarnessEvent::ApprovalRequested(_)))
        );
        assert!(
            events
                .iter()
                .any(|e| matches!(e, HarnessEvent::Warning { text }
            if text.starts_with("Antigravity asked to change ")
                && text.contains(".agents/mcp_config.json")
                && text.contains("said no without asking you")))
        );
        assert_eq!(exit(&events), &RunExit::Completed);

        let mut fixture = Fixture::new("changes-settings-unasked");
        fixture.spec.mode = mode;
        let events = finish(&mut fixture.start().await).await;
        assert_eq!(
            exit(&events),
            &RunExit::Failed {
                reason: stopped.into()
            }
        );
        assert_eq!(wire_method(&fixture.wire(), "session/cancel").len(), 1);
    }
}

/// A file the person handed the conversation is outside the project, so agy
/// asks before opening it. It may, and nothing else out there.
async fn a_read_only_turn_opens_the_files_it_was_handed_and_no_others() {
    for mode in [TaskMode::Ask, TaskMode::Plan] {
        for (file, answer) in [("handed/1_castle.jpg", "once"), ("private/key.txt", "no")] {
            let mut fixture = Fixture::new("asks-to-read");
            for file in ["handed/1_castle.jpg", "private/key.txt"] {
                let path = fixture.dir.path().join(file);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, "x").unwrap();
            }
            let path = fixture.dir.path().join(file);
            fs::write(
                fixture.dir.path().join("fake-agy.read"),
                path.to_str().unwrap(),
            )
            .unwrap();
            fixture.spec.mode = mode;
            fixture.spec.attached = Some(fixture.dir.path().join("handed"));
            let events = finish(&mut fixture.start().await).await;
            assert_eq!(exit(&events), &RunExit::Completed);
            assert!(
                fixture.wire().contains(&selected(json!(71), answer)),
                "{file}"
            );
            let declined = events.iter().any(|e| {
                matches!(e, HarnessEvent::Warning { text }
                if text == "This task is read-only, so Antigravity's request to use a tool was declined")
            });
            assert_eq!(declined, answer == "no", "{file}");
            assert!(
                !events
                    .iter()
                    .any(|e| matches!(e, HarnessEvent::ApprovalRequested(_)))
            );
        }
    }
}

async fn a_turn_is_not_sent_until_the_permission_mode_is_confirmed() {
    for scenario in [
        "mode-wrong-report",
        "mode-wrong-reply",
        "mode-rejected",
        "mode-no-report",
    ] {
        let mut fixture = Fixture::new(scenario);
        fixture.spec.mode = TaskMode::Plan;
        let events = finish(&mut fixture.start().await).await;
        assert_failed_before_prompt(&fixture, &events, "didn’t confirm the permission mode");
        let wire = fixture.wire();
        let [mode] = wire_method(&wire, "session/set_mode")[..] else {
            panic!("expected one request to change the permission mode")
        };
        assert_eq!(mode["params"]["modeId"], "plan");
    }
}

async fn the_mode_report_can_arrive_before_the_successful_reply() {
    let mut fixture = Fixture::new("mode-update-first");
    fixture.spec.mode = TaskMode::Plan;
    let events = finish(&mut fixture.start().await).await;
    assert_eq!(exit(&events), &RunExit::Completed);
    assert_eq!(wire_method(&fixture.wire(), "session/prompt").len(), 1);
}

async fn a_plan_turn_is_cancelled_if_the_agent_leaves_plan_mode() {
    assert_mode_escape("mode-escape").await;
}

async fn a_mode_escape_is_terminated_even_if_the_agent_ignores_cancel() {
    assert_mode_escape("mode-escape-ignore-cancel").await;
}

async fn assert_mode_escape(scenario: &str) {
    let mut fixture = Fixture::new(scenario);
    fixture.spec.mode = TaskMode::Plan;
    let mut run = fixture.start().await;
    let events = finish(&mut run).await;
    let words =
        "Antigravity switched itself to another permission mode, so Ophio stopped the turn.";
    assert_eq!(
        exit(&events),
        &RunExit::Failed {
            reason: words.into()
        }
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, HarnessEvent::Warning { text } if text == words))
    );
    let wire = fixture.wire();
    assert_eq!(
        wire_methods(&wire),
        [
            "initialize",
            "session/new",
            "session/set_mode",
            "session/prompt",
            "session/cancel"
        ]
    );
    assert_eq!(
        wire.last().unwrap(),
        &json!({"jsonrpc":"2.0","method":"session/cancel","params":{"sessionId":SESSION}})
    );
}

async fn native_plan_updates_are_bounded_snapshots_of_the_active_session() {
    use protocol::model::ProgressState::{Done, Pending, Working};

    let fixture = Fixture::new("progress");
    let mut run = fixture.start().await;
    let events = finish(&mut run).await;
    assert_eq!(exit(&events), &RunExit::Completed);
    let plans: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            HarnessEvent::PlanUpdated { steps } => Some(steps),
            _ => None,
        })
        .collect();
    let [first, revised, dropped] = plans.as_slice() else {
        panic!("expected only the three valid updates: {plans:?}");
    };
    assert!(dropped.is_empty());
    assert_eq!(first.len(), 20);
    assert_eq!(
        (first[0].text.as_str(), first[0].state),
        ("Read the file", Done)
    );
    assert_eq!(
        (first[1].text.as_str(), first[1].state),
        ("Fix the typo", Working)
    );
    assert_eq!(first[2].state, Pending);
    assert_eq!(first[2].text, "é".repeat(160));
    assert_eq!(revised.as_slice(), &first[..1]);
}

async fn resume_is_preferred_and_load_history_is_not_shown() {
    for how in ["resume", "load"] {
        let mut fixture = Fixture::new(how);
        fixture.spec.resume_session = Some("earlier-session".into());
        let mut run = fixture.start().await;
        session_event(
            &next(&mut run).await,
            "earlier-session",
            GEMINI,
            Some("high"),
        );
        let events = finish(&mut run).await;
        assert_eq!(exit(&events), &RunExit::Completed);
        let text = events
            .iter()
            .filter_map(|e| match e {
                HarnessEvent::AgentMessage { text, .. }
                | HarnessEvent::AgentTextDelta { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(text, ["hello", " world", "hello world"]);
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, HarnessEvent::PlanUpdated { .. }))
        );
        let method = format!("session/{how}");
        let wire = fixture.wire();
        assert_eq!(
            wire_methods(&wire),
            ["initialize", method.as_str(), "session/prompt"]
        );
        assert_eq!(wire[2]["params"]["sessionId"], "earlier-session");
        assert_eq!(wire[2]["params"]["cwd"], json!(fixture.spec.cwd));
        assert_eq!(wire[3]["params"]["sessionId"], "earlier-session");
    }
}

async fn unlisted_model_and_unlisted_thinking_level_are_refused() {
    for (model, effort, words) in [
        (
            "missing-model",
            "high",
            "doesn’t offer the model missing-model",
        ),
        (
            GEMINI,
            "extra-high",
            "doesn’t offer the thinking level extra-high",
        ),
    ] {
        let mut fixture = Fixture::new("work");
        fixture.spec.model = Some(model.into());
        fixture.spec.effort = Some(effort.into());
        let mut run = fixture.start().await;
        assert_failed_before_prompt(&fixture, &finish(&mut run).await, words);
        assert_eq!(wire_methods(&fixture.wire()), ["initialize", "session/new"]);
    }
}

async fn an_unconfirmed_configuration_change_refuses_to_prompt() {
    let mut fixture = Fixture::new("ignore-config");
    fixture.spec.model = Some(SONNET.into());
    fixture.spec.effort = Some("high".into());
    let mut run = fixture.start().await;
    assert_failed_before_prompt(
        &fixture,
        &finish(&mut run).await,
        "didn’t confirm it switched to high",
    );
    let wire = fixture.wire();
    let options = wire_method(&wire, "session/set_config_option");
    assert_eq!(options.len(), 2);
    assert_eq!(
        options[1]["params"],
        json!({"sessionId":SESSION,"configId":"thought_level","value":"high"})
    );
}

async fn a_model_without_thinking_levels_runs_with_a_warning() {
    let mut fixture = Fixture::new("no-thought");
    fixture.spec.model = Some(GPT_OSS.into());
    fixture.spec.effort = Some("high".into());
    let mut run = fixture.start().await;
    assert!(
        matches!(next(&mut run).await, HarnessEvent::Warning { text } if text.contains("has no thinking levels"))
    );
    session_event(&next(&mut run).await, SESSION, GPT_OSS, None);
    assert_eq!(exit(&finish(&mut run).await), &RunExit::Completed);
    let wire = fixture.wire();
    let options = wire_method(&wire, "session/set_config_option");
    assert_eq!(options.len(), 1);
    assert_eq!(
        options[0]["params"],
        json!({"sessionId":SESSION,"configId":"model","value":GPT_OSS})
    );
}

async fn probe_discovers_session_models_thinking_levels_modes_and_account() {
    use protocol::capability::{AccountReadiness, Availability};
    let fixture = Fixture::new("probe");
    let info = fixture.adapter.probe().await;
    assert_eq!(info.native_version.as_deref(), Some("1.5.13"));
    assert_eq!(info.installed, Availability::Available);
    assert_eq!(
        info.account,
        AccountReadiness::SignedIn {
            account_label: None,
            plan: Some("Antigravity Starter Quota".into())
        }
    );
    let catalog = info.catalog.unwrap();
    assert_eq!(catalog.default_model.as_deref(), Some(GEMINI));
    assert_eq!(catalog.default_effort.as_deref(), Some("high"));
    assert_eq!(catalog.availability, Availability::Available);
    assert!(
        catalog
            .source
            .contains("Antigravity ACP session/new configOptions")
    );
    assert_eq!(info.models.len(), 3);
    for (model, (id, default, levels)) in info.models.iter().zip([
        (GEMINI, Some("high"), &["low", "medium", "high"][..]),
        (SONNET, Some("medium"), &["medium", "high"][..]),
        (GPT_OSS, None, &[][..]),
    ]) {
        assert_eq!(model.id, id);
        assert_eq!(model.input_modalities, ["text", "image"]);
        assert_eq!(model.is_default, id == GEMINI);
        let details = model.details.as_ref().unwrap();
        assert_eq!(details.default_effort.as_deref(), default);
        assert_eq!(
            details
                .efforts
                .iter()
                .map(|e| e.id.as_str())
                .collect::<Vec<_>>(),
            levels
        );
    }
    assert_eq!(
        info.modes
            .iter()
            .map(|m| (m.mode, &m.availability))
            .collect::<Vec<_>>(),
        [TaskMode::Ask, TaskMode::Plan, TaskMode::Work]
            .map(|mode| (mode, &Availability::Available))
    );
    let wire = fixture.wire();
    assert!(
        wire.iter()
            .any(|frame| frame["argv"] == json!(["--version"]))
    );
    assert_eq!(
        wire_methods(&wire),
        [
            "initialize",
            "session/new",
            "session/set_config_option",
            "session/set_config_option",
            "session/set_config_option",
            "session/set_config_option",
            "session/close"
        ]
    );
    let configurations = wire_method(&wire, "session/set_config_option");
    for (configuration, model) in configurations
        .into_iter()
        .zip([GEMINI, SONNET, GPT_OSS, GEMINI])
    {
        assert_eq!(
            configuration["params"],
            json!({"sessionId":SESSION,"configId":"model","value":model})
        );
    }
    assert_eq!(
        wire_method(&wire, "session/close")[0]["params"],
        json!({"sessionId":SESSION})
    );
}

async fn probe_reports_unknown_account_readiness_when_signed_out() {
    use protocol::capability::AccountReadiness;
    let fixture = Fixture::new("signed-out");
    let info = fixture.adapter.probe().await;
    assert_eq!(info.native_version.as_deref(), Some("1.5.13"));
    assert_eq!(
        info.account,
        AccountReadiness::Unknown {
            reason: adapter::NOT_SIGNED_IN.into()
        }
    );
    assert!(info.models.is_empty());
    assert_eq!(wire_methods(&fixture.wire()), ["initialize", "session/new"]);
}

acp_tests!(
    work_sets_up_bridge_mode_model_and_effort_and_reports_results,
    missing_system_prompt_append_is_refused_before_opening_a_session,
    limited_chats_refuse_only_what_they_cant_hold_and_say_why,
    a_limited_chat_allows_what_its_sandbox_holds_and_asks_only_questions,
    a_limited_chats_own_settings_are_checked_before_it_starts,
    antigravity_runs_as_a_controlled_helper_only_to_read,
    a_limited_chats_search_follows_its_internet_as_it_is_now,
    a_sandboxed_turn_in_any_mode_stops_a_search_with_the_internet_off,
    an_internet_request_with_no_way_to_decline_it_once_stops_the_turn,
    a_limited_chats_sign_in_running_out_says_so_without_signing_out,
    quota_signals_fail_the_turn_and_keep_the_model_reply_visible,
    model_text_that_looks_like_an_error_stays_visible_and_does_not_mark_the_account,
    a_sign_in_error_fails_the_turn_without_hiding_the_model_reply,
    a_signed_out_person_is_informed_without_sending_the_prompt,
    live_never_starts_the_api_key_route_even_with_an_explicit_model,
    ophio_can_start_an_api_key_run_and_authenticates_once_if_needed,
    an_api_key_run_checks_the_folder_it_is_given,
    a_google_sign_in_runs_turns_ophio_or_another_agent_started,
    a_non_daemon_holds_the_turn_until_the_late_reply_but_a_daemon_does_not,
    read_only_turns_stop_on_file_changes_and_commands_without_permission,
    read_only_turns_stop_if_a_denied_command_runs_but_not_if_it_is_declined,
    read_only_turns_stop_only_when_an_unasked_step_runs,
    agy_may_not_change_its_own_settings_while_it_runs,
    a_turn_is_not_sent_until_the_permission_mode_is_confirmed,
    the_mode_report_can_arrive_before_the_successful_reply,
    a_plan_turn_is_cancelled_if_the_agent_leaves_plan_mode,
    a_mode_escape_is_terminated_even_if_the_agent_ignores_cancel,
    native_plan_updates_are_bounded_snapshots_of_the_active_session,
    resume_is_preferred_and_load_history_is_not_shown,
    unlisted_model_and_unlisted_thinking_level_are_refused,
    an_unconfirmed_configuration_change_refuses_to_prompt,
    a_model_without_thinking_levels_runs_with_a_warning,
    probe_discovers_session_models_thinking_levels_modes_and_account,
    probe_reports_unknown_account_readiness_when_signed_out,
    sound_goes_in_the_message_only_when_agy_takes_it,
    a_read_only_turn_opens_the_files_it_was_handed_and_no_others,
);

/// The person's recording is a block of its own once agy says it takes
/// sound. Until then, and for video,
/// only the text names the file.
async fn sound_goes_in_the_message_only_when_agy_takes_it() {
    for (scenario, hears) in [("hears", true), ("deaf", false)] {
        let mut fixture = Fixture::new(scenario);
        let media = |name: &str, kind, media_type: &str| {
            let path = fixture.dir.path().join(name);
            fs::write(&path, [1, 2, 3]).unwrap();
            ports::MediaInput {
                kind,
                path,
                name: name.into(),
                media_type: media_type.into(),
                size: 3,
            }
        };
        let mut gone = media("gone.mp3", ports::MediaKind::Sound, "audio/mpeg");
        gone.path = fixture.dir.path().join("not-here.mp3");
        let sent = vec![
            media("mix.mp3", ports::MediaKind::Sound, "audio/mpeg"),
            media("clip.mp4", ports::MediaKind::Video, "video/mp4"),
            gone,
        ];
        fixture.spec.prompt.media = sent;
        let mut run = fixture.start().await;
        finish(&mut run).await;
        let wire = fixture.wire();
        let prompts = wire_method(&wire, "session/prompt");
        let mut expected = vec![json!({"type": "text", "text": "start"})];
        if hears {
            expected.push(json!({"type": "audio", "mimeType": "audio/mpeg", "data": "AQID"}));
        }
        assert_eq!(
            prompts[0]["params"]["prompt"],
            json!(expected),
            "{scenario}"
        );
    }
}

#[tokio::test]
async fn recorded_feedback_sends_labelled_images_and_speech_not_audio_or_video() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("frame.jpg");
    fs::write(&path, [1, 2, 3]).unwrap();
    let input = PromptInput {
        text: "recording".into(),
        images: vec![ports::ImageInput {
            path,
            media_type: "image/jpeg".into(),
        }],
        feedback: Some(ports::FeedbackInput {
            live_playback: false,
            audio: Some(dir.path().join("not-sent.wav")),
            frame_times_ms: vec![100],
            transcript: vec![(50, "before".into()), (200, "after".into())],
        }),
        media: vec![],
    };
    assert_eq!(
        adapter::prepare(&input, dir.path()).await.unwrap(),
        [
            json!({"type":"text", "text":"recording"}),
            json!({"type":"text", "text":"[00:00.050] Speech: before"}),
            json!({"type":"text", "text":"[00:00.100] Frame 1:"}),
            json!({"type":"image", "mimeType":"image/jpeg", "data":"AQID"}),
            json!({"type":"text", "text":"[00:00.200] Speech: after"}),
        ]
    );
}
