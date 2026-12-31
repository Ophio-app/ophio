// SPDX-License-Identifier: Apache-2.0
use super::*;
use ports::sandbox::*;
use std::sync::Mutex;
#[derive(Debug, Default)]
struct Tracked(Mutex<Vec<&'static str>>, bool, History);

#[derive(Debug, Default, Clone, Copy)]
enum History {
    #[default]
    Saved,
    CopyFailed,
    AlreadyDiverged,
    DivergesOnFinish,
}
#[async_trait::async_trait]
impl Sandbox for Tracked {
    fn relay(&self) -> Option<RelayEndpoint> {
        self.1.then_some(RelayEndpoint {
            provider: RelayProvider::OpenAi,
            port: 18080,
        })
    }
    fn wrap(&self, request: WrapRequest<'_>) -> Result<Wrapped, HarnessError> {
        assert!(request.program.is_absolute());
        self.0.lock().unwrap().push("wrap");
        Ok(Wrapped {
            shared_skills: false,
            program: "/bin/sh".into(),
            clear_env: self.1,
            args: vec![
                "-c".into(),
                "test \"$OPHIO_TEST_WRAP\" = applied || exit 97; exec \"$@\"".into(),
                "wrapper".into(),
            ],
            env: vec![
                ("OPHIO_TEST_WRAP".into(), "applied".into()),
                ("PATH".into(), "/usr/bin:/bin".into()),
            ],
        })
    }
    fn wrap_fork(&self, request: WrapRequest<'_>, source: &str) -> Result<Wrapped, HarnessError> {
        assert_eq!(request.resume, None);
        assert_eq!(source, "outside-fixture");
        self.0.lock().unwrap().push("fork");
        self.wrap(request)
    }
    fn prepare(&self, _: &mut std::process::Command) -> std::io::Result<()> {
        self.0.lock().unwrap().push("prepare");
        Ok(())
    }
    async fn started(&self) -> Result<(), HarnessError> {
        self.0.lock().unwrap().push("started");
        Ok(())
    }
    fn session_started(&self, _: &str) -> Result<(), HarnessError> {
        self.0.lock().unwrap().push("session");
        Ok(())
    }
    async fn update(&self, _: Reach) -> Applied {
        Applied::Applied
    }
    fn session_history_diverged(&self) -> bool {
        match self.2 {
            History::AlreadyDiverged => true,
            History::DivergesOnFinish => self.0.lock().unwrap().contains(&"finished"),
            History::Saved | History::CopyFailed => false,
        }
    }
    async fn finished(&self) -> Result<(), HarnessError> {
        self.0.lock().unwrap().push("finished");
        if matches!(self.2, History::CopyFailed) {
            return Err(HarnessError::SpawnFailed(
                "History copy failed: disk full.".into(),
            ));
        }
        Ok(())
    }
}
#[tokio::test]
async fn sandbox_fork_seeds_the_source_separately_and_never_registers_it() {
    for confirmed in [true, false] {
        let (dir, adapter, mut spec) = fixture();
        let sandbox = Arc::new(Tracked::default());
        spec.sandbox = Some(sandbox.clone());
        spec.resume_session = None;
        spec.fork_from = Some("outside-fixture".into());
        spec.prompt.text = "complete".into();
        if !confirmed {
            std::fs::write(
                dir.path().join("fork-response.json"),
                r#"{"thread":{"id":"outside-fixture"}}"#,
            )
            .unwrap();
        }
        let mut run = adapter.start_run(spec).await.unwrap();
        loop {
            if let HarnessEvent::Exited { exit, .. } = event(&mut run.events).await {
                assert_eq!(matches!(exit, RunExit::Completed), confirmed, "{exit:?}");
                break;
            }
        }
        let calls = sandbox.0.lock().unwrap();
        assert_eq!(calls.first(), Some(&"fork"));
        assert_eq!(calls.contains(&"session"), confirmed);
        assert_eq!(calls.last(), Some(&"finished"));
    }
}

#[tokio::test]
async fn sandbox_wrap_and_lifecycle_surround_the_native_process() {
    let (_dir, adapter, mut spec) = fixture();
    let sandbox = Arc::new(Tracked::default());
    spec.sandbox = Some(sandbox.clone());
    spec.prompt.text = "wait".into();
    let mut run = adapter.start_run(spec).await.unwrap();
    loop {
        if matches!(event(&mut run.events).await, HarnessEvent::TurnStarted) {
            break;
        }
    }
    run.control.terminate().await.unwrap();
    loop {
        if matches!(event(&mut run.events).await, HarnessEvent::Exited { .. }) {
            break;
        }
    }
    let calls = sandbox.0.lock().unwrap();
    assert_eq!(&calls[..3], ["wrap", "prepare", "started"]);
    assert!(calls.contains(&"session"));
    assert_eq!(calls.last(), Some(&"finished"));
}

#[tokio::test]
async fn relay_uses_dummy_auth_without_account_credentials_or_subscription() {
    let (dir, adapter, mut spec) = fixture();
    std::fs::write(dir.path().join("api-auth"), "fixture").unwrap();
    spec.sandbox = Some(Arc::new(Tracked(Mutex::new(vec![]), true, History::Saved)));
    spec.bridge = None;
    spec.resume_session = None;
    spec.env = ports::RunEnv(vec![
        ("PRIVATE_ACCOUNT_TOKEN".into(), "fixture-private".into()),
        ("ANTHROPIC_AUTH_TOKEN".into(), "fixture-private".into()),
    ]);
    spec.prompt.text = "wait".into();
    let mut run = adapter.start_run(spec).await.unwrap();
    loop {
        match event(&mut run.events).await {
            HarnessEvent::SessionStarted { .. } => break,
            HarnessEvent::Exited { .. } => panic!("relay could not start without a subscription"),
            _ => {}
        }
    }
    assert!(dir.path().join("relay-checked").exists());
    let args: Vec<String> =
        serde_json::from_slice(&std::fs::read(dir.path().join("argv.json")).unwrap()).unwrap();
    assert!(
        args.iter()
            .any(|a| a == "model_providers.ophio_relay.base_url=\"http://127.0.0.1:18080/v1\"")
    );
    assert!(
        args.iter()
            .any(|a| a == "model_providers.ophio_relay.wire_api=\"responses\"")
    );
    assert!(
        args.iter()
            .any(|a| a == "model_providers.ophio_relay.supports_websockets=false")
    );
    let input = std::fs::read_to_string(dir.path().join("stdin.jsonl")).unwrap();
    let thread: Value = input
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap())
        .find(|v| v["method"] == "thread/start")
        .unwrap();
    assert_eq!(thread["params"]["modelProvider"], "ophio_relay");
    run.control.terminate().await.unwrap();
}

#[derive(Debug)]
struct LocalCapability;
#[async_trait::async_trait]
impl Sandbox for LocalCapability {
    fn relay(&self) -> Option<RelayEndpoint> {
        Some(RelayEndpoint {
            provider: RelayProvider::OpenAi,
            port: 18080,
        })
    }
    fn wrap(&self, request: WrapRequest<'_>) -> Result<Wrapped, HarnessError> {
        let mut wrapped = Tracked(Mutex::new(vec![]), true, History::Saved).wrap(request)?;
        wrapped.env.push((
            crate::launch::RELAY_KEY_ENV.into(),
            "fixture-local-capability".into(),
        ));
        Ok(wrapped)
    }
    fn prepare(&self, command: &mut std::process::Command) -> std::io::Result<()> {
        let value = |name: &str| {
            command
                .get_envs()
                .find(|(key, _)| *key == name)
                .and_then(|(_, value)| value)
        };
        assert!(
            value(crate::launch::RELAY_KEY_ENV)
                == Some(std::ffi::OsStr::new("fixture-local-capability"))
        );
        assert!(value("PRIVATE_ACCOUNT_TOKEN").is_none());
        assert!(value("OPENAI_API_KEY").is_none());
        assert!(
            command
                .get_args()
                .all(|arg| !arg.to_string_lossy().contains("fixture-local-capability"))
        );
        Ok(())
    }
    async fn started(&self) -> Result<(), HarnessError> {
        Ok(())
    }
    async fn update(&self, _: Reach) -> Applied {
        Applied::Applied
    }
}

#[tokio::test]
async fn relay_preserves_only_the_wrapped_local_capability() {
    let (_dir, adapter, mut spec) = fixture();
    spec.sandbox = Some(Arc::new(LocalCapability));
    spec.bridge = None;
    spec.resume_session = None;
    spec.env = ports::RunEnv(vec![
        (
            crate::launch::RELAY_KEY_ENV.into(),
            "fixture-account-key".into(),
        ),
        ("PRIVATE_ACCOUNT_TOKEN".into(), "fixture-account-key".into()),
        ("OPENAI_API_KEY".into(), "fixture-account-key".into()),
    ]);
    spec.prompt.text = "wait".into();
    let mut run = adapter.start_run(spec).await.unwrap();
    loop {
        match event(&mut run.events).await {
            HarnessEvent::SessionStarted { .. } => break,
            HarnessEvent::Exited { .. } => panic!("authored relay fixture did not start"),
            _ => {}
        }
    }
    run.control.terminate().await.unwrap();
}

#[tokio::test]
async fn history_copy_warning_reports_the_error_without_claiming_start_failed() {
    for stopped in [false, true] {
        let (_dir, adapter, mut spec) = fixture();
        spec.sandbox = Some(Arc::new(Tracked(
            Mutex::new(vec![]),
            false,
            History::CopyFailed,
        )));
        spec.prompt.text = if stopped { "wait" } else { "complete" }.into();
        let mut run = adapter.start_run(spec).await.unwrap();
        let mut warnings = Vec::new();
        loop {
            match event(&mut run.events).await {
                HarnessEvent::TurnStarted if stopped => run.control.terminate().await.unwrap(),
                HarnessEvent::Warning { text } => warnings.push(text),
                HarnessEvent::Exited { exit, .. } => {
                    assert_eq!(
                        exit,
                        if stopped {
                            RunExit::Interrupted
                        } else {
                            RunExit::Completed
                        }
                    );
                    break;
                }
                _ => {}
            }
        }
        // This fixture also emits independent protocol/configuration warnings.
        assert_eq!(
            warnings.last().map(String::as_str),
            Some("History copy failed: disk full.")
        );
        assert_eq!(
            warnings
                .iter()
                .filter(|text| text.as_str() == "History copy failed: disk full.")
                .count(),
            1
        );
        assert!(
            !warnings
                .iter()
                .any(|text| text.starts_with("could not start agent:"))
        );
    }
}

#[tokio::test]
async fn history_divergence_warns_once_when_detected() {
    for (history, expected) in [
        (History::AlreadyDiverged, &[false][..]),
        (History::DivergesOnFinish, &[true][..]),
        (History::Saved, &[][..]),
    ] {
        let (_dir, adapter, mut spec) = fixture();
        spec.sandbox = Some(Arc::new(Tracked(Mutex::new(vec![]), false, history)));
        spec.prompt.text = "complete".into();
        let mut run = adapter.start_run(spec).await.unwrap();
        let mut started = false;
        let mut warnings = Vec::new();
        loop {
            match event(&mut run.events).await {
                HarnessEvent::TurnStarted => started = true,
                HarnessEvent::Warning { text } if text.contains("outside Øphio") => {
                    assert!(text.contains("Codex’s history"), "{text}");
                    assert!(text.contains("turns here stay in this chat"), "{text}");
                    warnings.push(started);
                }
                HarnessEvent::Exited { exit, .. } => {
                    assert_eq!(exit, RunExit::Completed);
                    break;
                }
                _ => {}
            }
        }
        assert!(started);
        assert_eq!(warnings, expected, "{history:?}");
    }
}

/// A sandbox that keeps the agent's settings in a folder of the
/// conversation's own, and says so of each file in it.
#[derive(Debug)]
struct Keeps(Tracked, PathBuf);
#[async_trait::async_trait]
impl Sandbox for Keeps {
    fn wrap(&self, request: WrapRequest<'_>) -> Result<Wrapped, HarnessError> {
        self.0.wrap(request)
    }
    fn prepare(&self, command: &mut std::process::Command) -> std::io::Result<()> {
        self.0.prepare(command)
    }
    async fn started(&self) -> Result<(), HarnessError> {
        self.0.started().await
    }
    async fn update(&self, reach: Reach) -> Applied {
        self.0.update(reach).await
    }
    fn own_settings_file(&self, path: &Path) -> bool {
        path.starts_with(&self.1)
    }
}

/// The receipt of a run that wrote a note in the agent's settings folder,
/// moved another out of it and changed a project file, kept in `sandbox`.
async fn receipt_of_a_note(sandbox: Option<&str>) -> Vec<String> {
    let (dir, adapter, mut spec) = fixture();
    let settings = dir.path().join("settings");
    let note = settings.join("memories/note.md");
    let moved = settings.join("memories/moved.md");
    let source = dir.path().join("src/lib.rs");
    let item = |id: &str, path: &Path, kind: serde_json::Value| {
        serde_json::json!({"method": "item/completed", "params": {
            "threadId": "thread-fixture", "turnId": "turn-1",
            "item": {"id": id, "type": "fileChange", "status": "completed",
                     "changes": [{"path": path, "kind": kind, "diff": "+remember\n"}]}}})
        .to_string()
    };
    let lines = [
        item("a", &note, serde_json::json!({"type": "add"})),
        item(
            "b",
            &moved,
            serde_json::json!({"type": "update", "move_path": dir.path().join("src/moved.md")}),
        ),
        item(
            "c",
            &source,
            serde_json::json!({"type": "update", "move_path": null}),
        ),
    ];
    std::fs::write(dir.path().join("after-thread.jsonl"), lines.join("\n")).unwrap();
    spec.sandbox = match sandbox {
        Some("keeps") => Some(Arc::new(Keeps(Tracked::default(), settings))),
        Some(_) => Some(Arc::new(Tracked::default())),
        None => None,
    };
    spec.prompt.text = "complete".into();
    let mut run = adapter.start_run(spec).await.unwrap();
    let mut listed = Vec::new();
    loop {
        match event(&mut run.events).await {
            HarnessEvent::Results { outcome } => {
                listed = outcome.changed_files.into_iter().map(|f| f.path).collect();
            }
            HarnessEvent::Exited { outcome, .. } => {
                if let Some(outcome) = outcome {
                    listed = outcome.changed_files.into_iter().map(|f| f.path).collect();
                }
                break;
            }
            _ => {}
        }
    }
    let name = |path: &str| {
        path.strip_prefix(dir.path().to_str().unwrap())
            .unwrap()
            .to_owned()
    };
    listed.iter().map(|p| name(p)).collect()
}

#[tokio::test]
async fn a_limited_chats_own_settings_note_is_left_off_its_receipt() {
    // What moved out of the folder may have gone anywhere, so stays listed.
    assert_eq!(
        receipt_of_a_note(Some("keeps")).await,
        ["/settings/memories/moved.md", "/src/lib.rs"]
    );
}

#[tokio::test]
async fn a_settings_note_is_listed_unsandboxed_or_where_the_sandbox_cant_say() {
    let all = [
        "/settings/memories/moved.md",
        "/settings/memories/note.md",
        "/src/lib.rs",
    ];
    assert_eq!(receipt_of_a_note(None).await, all);
    assert_eq!(receipt_of_a_note(Some("unknown")).await, all);
}

/// Records what a run was given to read.
#[derive(Debug, Default)]
struct Seeing(Mutex<Vec<PathBuf>>);
#[async_trait::async_trait]
impl Sandbox for Seeing {
    fn wrap(&self, request: WrapRequest<'_>) -> Result<Wrapped, HarnessError> {
        self.0
            .lock()
            .unwrap()
            .extend(request.visible.iter().cloned());
        Ok(Wrapped {
            shared_skills: false,
            program: "/bin/sh".into(),
            clear_env: false,
            args: vec!["-c".into(), "exec \"$@\"".into(), "wrapper".into()],
            env: vec![("PATH".into(), "/usr/bin:/bin".into())],
        })
    }
    fn prepare(&self, _: &mut std::process::Command) -> std::io::Result<()> {
        Ok(())
    }
    async fn started(&self) -> Result<(), HarnessError> {
        Ok(())
    }
    async fn update(&self, _: Reach) -> Applied {
        Applied::Applied
    }
}

#[tokio::test]
async fn a_limited_chat_is_shown_its_attached_files_and_told_where_they_are() {
    let (dir, adapter, mut spec) = fixture();
    let attached = dir.path().join("data/attached/conversation");
    std::fs::create_dir_all(&attached).unwrap();
    let sandbox = Arc::new(Seeing::default());
    spec.sandbox = Some(sandbox.clone());
    spec.attached = Some(attached.clone());
    let note = format!(
        "\n\nThe person attached these files to this message.\n- \"report.pdf\" (application/pdf, 3 bytes): \"{}\"",
        attached.join("report.pdf").display()
    );
    spec.prompt.text = format!("wait{note}");
    let mut run = adapter.start_run(spec).await.unwrap();
    loop {
        match event(&mut run.events).await {
            HarnessEvent::TurnStarted => break,
            HarnessEvent::Exited { .. } => panic!("the run did not start"),
            _ => {}
        }
    }
    assert!(
        sandbox.0.lock().unwrap().contains(&attached),
        "{:?}",
        sandbox.0.lock().unwrap()
    );
    // The agent is told which files came and where each is.
    let input = std::fs::read_to_string(dir.path().join("stdin.jsonl")).unwrap();
    let quoted = serde_json::to_string(&note).unwrap();
    assert!(input.contains(&quoted[1..quoted.len() - 1]), "{input}");
    run.control.terminate().await.unwrap();
}

#[test]
fn sandboxed_codex_disables_analytics_and_update_checks_only_for_that_run() {
    let (_dir, _adapter, mut spec) = fixture();
    for mode in [TaskMode::Work, TaskMode::Ask, TaskMode::Plan] {
        for sandboxed in [false, true] {
            spec.mode = mode;
            spec.sandbox = sandboxed.then(|| Arc::new(Tracked::default()) as Arc<dyn Sandbox>);
            let args = arguments(&spec, None, false, None, &[], false).unwrap();
            for value in [
                "analytics.enabled=false",
                "check_for_update_on_startup=false",
            ] {
                assert_eq!(args.windows(2).any(|p| p == ["-c", value]), sandboxed);
            }
        }
    }
}

#[derive(Debug)]
struct Managed;

#[async_trait::async_trait]
impl Sandbox for Managed {
    fn is_managed_helper(&self) -> bool {
        true
    }
    fn wrap(&self, request: WrapRequest<'_>) -> Result<Wrapped, HarnessError> {
        let mut wrapped = Tracked::default().wrap(request)?;
        wrapped.clear_env = true;
        Ok(wrapped)
    }
    fn prepare(&self, _: &mut std::process::Command) -> std::io::Result<()> {
        Ok(())
    }
    async fn started(&self) -> Result<(), HarnessError> {
        Ok(())
    }
    async fn update(&self, _: Reach) -> Applied {
        unreachable!("managed test runs do not change their sandbox")
    }
}

fn managed_fixture(writable: bool) -> (tempfile::TempDir, CodexAdapter, RunSpec) {
    let (dir, adapter, mut spec) = fixture();
    std::fs::write(dir.path().join("version"), "codex-cli 0.171.0").unwrap();
    spec.sandbox = Some(Arc::new(Managed));
    spec.helper_policy = Some(Vec::new());
    spec.bridge = None;
    spec.resume_session = None;
    spec.prompt.text = "complete".into();
    // The proper helper environment never loads the person's server list.
    std::fs::write(dir.path().join("mcp-list-fails"), "").unwrap();
    if writable {
        spec.launch_policy = Some(protocol::model::LaunchPolicy::Sandboxed);
    } else {
        spec.mode = TaskMode::Ask;
    }
    (dir, adapter, spec)
}

async fn managed_result(run: &mut RunStarted) -> RunExit {
    loop {
        match event(&mut run.events).await {
            HarnessEvent::Exited { exit, .. } => return exit,
            HarnessEvent::ApprovalRequested(_) => panic!("helper should never ask the person"),
            _ => {}
        }
    }
}

fn native_frames(dir: &Path) -> Vec<Value> {
    std::fs::read_to_string(dir.join("stdin.jsonl"))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

#[tokio::test]
async fn managed_helper_has_no_approval_or_external_tools_and_checks_writable_nesting() {
    for writable in [false, true] {
        let (dir, adapter, spec) = managed_fixture(writable);
        let mut run = adapter.start_run(spec.clone()).await.unwrap();
        assert_eq!(managed_result(&mut run).await, RunExit::Completed);
        let args: Vec<String> =
            serde_json::from_slice(&std::fs::read(dir.path().join("argv.json")).unwrap()).unwrap();
        for flag in [
            "approval_policy=\"never\"",
            "features.hooks=false",
            "features.plugins=false",
            "features.apps=false",
            "features.browser_use=false",
            "project_doc_max_bytes=0",
        ] {
            assert!(args.iter().any(|arg| arg == flag), "{flag}");
        }
        assert!(
            args.iter()
                .any(|arg| arg.starts_with("projects={")
                    && arg.contains("trust_level=\"untrusted\""))
        );
        assert!(
            !args
                .iter()
                .any(|arg| arg == "features.default_mode_request_user_input=true")
        );
        let frames = native_frames(dir.path());
        let find = |method| frames.iter().position(|f| f["method"] == method);
        let thread = find("thread/start").unwrap();
        let check = find("experimentalFeature/list").unwrap();
        let turn = find("turn/start").unwrap();
        assert!(thread < check && check < turn);
        let native = &frames[thread]["params"];
        assert_eq!(native["approvalPolicy"], "never");
        assert_eq!(native["ephemeral"], true);
        assert_eq!(
            native["sandbox"],
            if writable {
                "workspace-write"
            } else {
                "read-only"
            }
        );
        assert_eq!(native["model"], "requested-model");
        assert_eq!(native["config"]["model_reasoning_effort"], "high");
        let turn_config = &frames[turn]["params"];
        assert_eq!(turn_config["approvalPolicy"], "never");
        assert_eq!(turn_config["sandboxPolicy"]["networkAccess"], false);
        if writable {
            let preflight = find("command/exec").unwrap();
            assert!(check < preflight && preflight < turn);
            assert_eq!(
                frames[preflight]["params"]["sandboxPolicy"],
                turn_config["sandboxPolicy"]
            );
            assert_eq!(
                turn_config["sandboxPolicy"]["writableRoots"],
                json!([spec.cwd])
            );
            assert_eq!(turn_config["sandboxPolicy"]["excludeSlashTmp"], true);
        } else {
            assert!(find("command/exec").is_none());
            assert_eq!(turn_config["sandboxPolicy"]["type"], "readOnly");
        }
    }
}

#[tokio::test]
async fn managed_helper_refuses_unknown_model_effort_scope_or_nested_sandbox() {
    for overrides in [
        json!({"model":"different"}),
        json!({"reasoningEffort":"low"}),
        json!({"cwd":"/somewhere/else"}),
        json!({"approvalPolicy":"on-request"}),
        json!({"instructionSources":["/somewhere/instructions.md"]}),
        json!({"sandbox":{"type":"workspaceWrite","networkAccess":false,"writableRoots":["/somewhere/else"]}}),
        json!(null), // Fail the harmless command in the otherwise confirmed sandbox.
    ] {
        let (dir, adapter, spec) = managed_fixture(true);
        let expected = if overrides.is_null() {
            std::fs::write(dir.path().join("managed-preflight-failed"), "").unwrap();
            "couldn’t start its command sandbox"
        } else {
            std::fs::write(
                dir.path().join("managed-thread-response.json"),
                overrides.to_string(),
            )
            .unwrap();
            "didn’t confirm the helper’s selected model"
        };
        let mut run = adapter.start_run(spec).await.unwrap();
        assert!(
            matches!(managed_result(&mut run).await, RunExit::Failed { reason } if reason.contains(expected))
        );
        assert!(
            !native_frames(dir.path())
                .iter()
                .any(|frame| frame["method"] == "turn/start")
        );
    }
}

#[tokio::test]
async fn a_managed_child_never_uses_bypass_or_inherits_the_parent_thread() {
    let (dir, adapter, mut spec) = managed_fixture(true);
    spec.launch_policy = Some(protocol::model::LaunchPolicy::BypassPermissions);
    assert!(matches!(
        adapter.start_run(spec.clone()).await,
        Err(HarnessError::Unsupported(_))
    ));
    spec.launch_policy = Some(protocol::model::LaunchPolicy::Sandboxed);
    spec.resume_session = Some("parent-session".into());
    assert!(matches!(
        adapter.start_run(spec).await,
        Err(HarnessError::Unsupported(_))
    ));
    assert!(!dir.path().join("argv.json").exists());
}
