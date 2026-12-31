// SPDX-License-Identifier: Apache-2.0
use super::*;
use ports::{HarnessAdapter, HarnessError, RunSpec, RunStarted};
use protocol::{
    capability::{HarnessInfo, HelperSupport, ModeSupport, ModelDetails, ModelOption},
    model_tools::{HelperChoice, ModelToolRule},
};
use tokio::sync::Semaphore;

/// What the helper sandbox gives the helper besides the person's sign-in.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
enum HelperCopy {
    /// The person's file only, as a mount.
    #[default]
    None,
    /// A copy of its own, as a Codex helper on Linux gets.
    Copy,
    /// A copy the agent left so it can't be read safely, as a link.
    Unsafe,
    /// Only the access token of a Google sign-in, and no file of the
    /// person's, as an Antigravity helper gets.
    Google,
    /// As `Google`, but the copy has gone by the time the answer is read.
    GoogleLost,
}

#[derive(Debug, Default)]
struct HelperBackend(HelperCopy);

impl Sandboxes for HelperBackend {
    fn availability(&self) -> Availability {
        Availability::Available
    }

    fn create(&self, _: SandboxSpec) -> Result<Arc<dyn Sandbox>, HarnessError> {
        Ok(Arc::new(Live::default()))
    }

    fn helper_availability(&self, _: HarnessKind) -> Availability {
        Availability::Available
    }

    fn create_helper(&self, spec: SandboxSpec) -> Result<Arc<dyn Sandbox>, HarnessError> {
        let google = matches!(self.0, HelperCopy::Google | HelperCopy::GoogleLost);
        if google {
            assert_eq!(spec.harness, HarnessKind::Antigravity);
            assert!(
                spec.reach.write.is_empty(),
                "an Antigravity helper only reads"
            );
            let mut given = tempfile::tempfile().unwrap();
            serde_json::to_writer(
                &mut given,
                &serde_json::json!({"token": {"access_token": "synthetic-google-token"}}),
            )
            .unwrap();
            return Ok(Arc::new(WritableHelper {
                login: None,
                copy: (self.0 == HelperCopy::Google).then_some(given),
                unsafe_copy: false,
            }));
        }
        assert_eq!(spec.reach.write, vec![spec.cwd]);
        let signed_in = || {
            let mut login = tempfile::tempfile().unwrap();
            serde_json::to_writer(
                &mut login,
                &serde_json::json!({"tokens": {"access_token": "synthetic-child-token"}}),
            )
            .unwrap();
            login
        };
        Ok(Arc::new(WritableHelper {
            login: Some(signed_in()),
            copy: (self.0 == HelperCopy::Copy).then(signed_in),
            unsafe_copy: self.0 == HelperCopy::Unsafe,
        }))
    }
}

#[derive(Debug)]
struct WritableHelper {
    login: Option<std::fs::File>,
    copy: Option<std::fs::File>,
    unsafe_copy: bool,
}

#[async_trait::async_trait]
impl Sandbox for WritableHelper {
    fn is_managed_helper(&self) -> bool {
        true
    }

    fn managed_helper_writes(&self) -> bool {
        self.login.is_some()
    }

    fn helper_login_file(&self) -> Option<std::fs::File> {
        self.login.as_ref().and_then(|login| login.try_clone().ok())
    }

    fn helper_renewed_login(&self) -> std::io::Result<Option<std::fs::File>> {
        if self.unsafe_copy {
            return Err(std::io::Error::other("a link where the sign-in was"));
        }
        self.copy.as_ref().map(std::fs::File::try_clone).transpose()
    }

    fn wrap(&self, _: WrapRequest<'_>) -> Result<Wrapped, HarnessError> {
        unreachable!("the test does not start a real process")
    }

    fn prepare(&self, _: &mut std::process::Command) -> std::io::Result<()> {
        unreachable!("the test does not start a real process")
    }

    async fn started(&self) -> Result<(), HarnessError> {
        unreachable!("the test does not start a real process")
    }

    async fn update(&self, _: Reach) -> Applied {
        unreachable!("the helper's access cannot be updated live")
    }
}

const PARENT_MODEL: &str = "fixture-parent";
const HELPER_MODEL: &str = "fixture-helper";

fn add_model(info: &mut HarnessInfo, model: &str) {
    info.modes.push(ModeSupport {
        mode: TaskMode::Ask,
        availability: Availability::Available,
        enforcement: "fixture".into(),
        update: None,
    });
    info.models.push(ModelOption {
        input_modalities: Vec::new(),
        id: model.into(),
        label: "Fixture model".into(),
        suggested_for_computer_use: false,
        is_default: true,
        details: Some(ModelDetails {
            alias: false,
            efforts: vec![],
            default_effort: None,
        }),
    });
    info.helper_support = Some(HelperSupport {
        availability: Availability::Available,
        disable: Availability::Available,
        per_helper_effort: false,
        managed_target: Some(Availability::Available),
    });
}

#[derive(Debug)]
struct UnconfirmedHelper {
    starting: Semaphore,
    lose_contact: Semaphore,
}

#[async_trait::async_trait]
impl HarnessAdapter for UnconfirmedHelper {
    fn kind(&self) -> HarnessKind {
        HarnessKind::Codex
    }

    async fn probe(&self) -> HarnessInfo {
        let mut info = FakeHarness::of_kind(self.kind()).probe().await;
        add_model(&mut info, HELPER_MODEL);
        info
    }

    async fn start_run(&self, spec: RunSpec) -> Result<RunStarted, HarnessError> {
        assert_eq!(spec.mode, TaskMode::Work);
        self.starting.add_permits(1);
        self.lose_contact.acquire().await.unwrap().forget();
        // The adapter lost contact during launch and cannot tell whether the
        // helper already started. The real helper set must retain uncertainty.
        Err(HarnessError::Protocol(
            "fixture lost contact with helper".into(),
        ))
    }
}

async fn wait_for(sem: &Semaphore) {
    tokio::time::timeout(Duration::from_secs(5), sem.acquire())
        .await
        .expect("expected call was not reached")
        .unwrap()
        .forget();
}

#[tokio::test]
async fn access_revocation_stops_the_parent_even_if_the_helper_stop_is_unconfirmed() {
    let helper = Arc::new(UnconfirmedHelper {
        starting: Semaphore::new(0),
        lose_contact: Semaphore::new(0),
    });
    let (f, task_id, run_id) = unrestricted_cross_tool_parent(helper.clone()).await;
    let project_id = f
        .hub
        .read(|r| Ok(r.require::<Task>("task", task_id)?.project_id))
        .unwrap();
    let hub = f.hub.clone();
    let call = tokio::spawn(async move {
        hub.run_model_helper(run_id, Some(1), Some("Check the project".into()))
            .await
    });
    wait_for(&helper.starting).await;
    let owner = Caller::local_owner();
    let access = ConversationAccess::default();
    let command = CommandEnvelope::new(Command::SetConversationAccess {
        task_id,
        access: access.clone(),
    });
    let id = command.command_id;
    let receipt = f.hub.submit(&owner, command).await;
    assert_eq!(receipt.status, ReceiptStatus::Accepted, "{receipt:?}");
    // Termination must start while the helper's outcome is still unknown.
    wait_for(&f.harness.controls.terminate_entered).await;
    assert!(f.hub.run_stopped(run_id).unwrap());
    helper.lose_contact.add_permits(1);
    assert_eq!(call.await.unwrap().unwrap_err().code, ErrorCode::Expired);
    settle(&f.hub, id).await;
    let effect = f.hub.read(|r| r.command(id)).unwrap().unwrap();
    assert_eq!(effect.stage, CommandStage::ReconciliationRequired);
    let err = effect.error.unwrap();
    assert_eq!(err.code, ErrorCode::OutcomeUnknown);
    assert!(
        err.message
            .contains("not confirmed that the helper stopped"),
        "{err}"
    );

    f.harness
        .emit(
            run_id,
            ports::HarnessEvent::Exited {
                exit: ports::RunExit::Interrupted,
                outcome: None,
            },
        )
        .await;
    let run = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let run: Run = f.hub.read(|r| r.require("run", run_id)).unwrap();
            if run.state == RunState::ReconciliationRequired {
                break run;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let (task, project): (Task, Project) = f
        .hub
        .read(|r| {
            Ok((
                r.require("task", task_id)?,
                r.require("project", project_id)?,
            ))
        })
        .unwrap();
    assert!(run.cleanup_pending);
    assert!(run.holds_writer);
    assert_eq!(project.active_writer, Some(run_id));
    assert_eq!(task.access, Some(access));
    assert_eq!(task.current_run, Some(run_id));
    assert_eq!(f.harness.specs.lock().unwrap().len(), 1);
    f.close().await;
}

async fn unrestricted_cross_tool_parent(
    helper: Arc<dyn HarnessAdapter>,
) -> (Fixture, TaskId, RunId) {
    unrestricted_cross_tool_parent_with(helper, HelperCopy::None).await
}

async fn unrestricted_cross_tool_parent_with(
    helper: Arc<dyn HarnessAdapter>,
    copy: HelperCopy,
) -> (Fixture, TaskId, RunId) {
    unrestricted_cross_tool_parent_on(helper, copy, None).await
}

/// As [`unrestricted_cross_tool_parent_with`], with an Accounts screen.
async fn unrestricted_cross_tool_parent_on(
    helper: Arc<dyn HarnessAdapter>,
    copy: HelperCopy,
    accounts: Option<Arc<dyn ports::accounts::Accounts>>,
) -> (Fixture, TaskId, RunId) {
    let f = Fixture::with(|b| {
        let b = b
            .harness(helper.clone())
            .sandboxes(Arc::new(HelperBackend(copy)));
        match accounts {
            Some(accounts) => b.accounts(accounts),
            None => b,
        }
    })
    .await;
    let project_id = f.project().await;
    f.hub
        .write(|tx| {
            let mut infos: Vec<HarnessInfo> = tx.read().require("meta", crate::CATALOG)?;
            let parent = infos
                .iter_mut()
                .find(|info| info.kind == HarnessKind::ClaudeCode)
                .unwrap();
            add_model(parent, PARENT_MODEL);
            tx.put("meta", crate::CATALOG, &infos)
        })
        .unwrap();
    f.harness
        .controls
        .confirm_terminate
        .store(true, Ordering::SeqCst);
    let owner = Caller::local_owner();
    let receipt = f
        .hub
        .submit(
            &owner,
            CommandEnvelope::new(Command::SetModelToolRule {
                rule: ModelToolRule {
                    harness: HarnessKind::ClaudeCode,
                    model: PARENT_MODEL.into(),
                    show_route: None,
                    helpers: Some(vec![HelperChoice {
                        harness: helper.kind(),
                        model: HELPER_MODEL.into(),
                        effort: None,
                    }]),
                },
            }),
        )
        .await;
    assert_eq!(receipt.status, ReceiptStatus::Accepted, "{receipt:?}");
    let receipt = f
        .hub
        .submit(
            &owner,
            create(
                project_id,
                ConversationAccess {
                    whole_write: true,
                    ..Default::default()
                },
            ),
        )
        .await;
    let Some(CommandResult::TaskCreated { task_id, .. }) = receipt.result else {
        panic!("{receipt:?}");
    };
    let parent = dispatched(&f, task_id).await;
    let run_id = parent.run_id;
    assert!(
        parent.sandbox.is_none(),
        "an unrestricted parent may use a different helper tool"
    );
    assert!(parent.helper_policy.is_some_and(|policy| policy.is_empty()));
    assert_eq!(run_started(&f, task_id).await, run_id);
    f.harness
        .emit(
            run_id,
            ports::HarnessEvent::SessionStarted {
                native_session: "parent-session".into(),
                actual_model: None,
                actual_effort: None,
                account_label: None,
            },
        )
        .await;
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let run: Run = f.hub.read(|r| r.require("run", run_id)).unwrap();
            if run.native_session.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let project: Project = f.hub.read(|r| r.require("project", project_id)).unwrap();
    assert_eq!(project.active_writer, Some(run_id));
    (f, task_id, run_id)
}

#[derive(Debug)]
struct RespondingHelper(FakeHarness);

#[async_trait::async_trait]
impl HarnessAdapter for RespondingHelper {
    fn kind(&self) -> HarnessKind {
        self.0.kind()
    }

    async fn probe(&self) -> HarnessInfo {
        let mut info = self.0.probe().await;
        add_model(&mut info, HELPER_MODEL);
        info
    }

    async fn start_run(&self, spec: RunSpec) -> Result<RunStarted, HarnessError> {
        use std::io::Seek;
        let id = spec.run_id;
        let mut login = spec.sandbox.as_ref().unwrap().helper_login_file().unwrap();
        login.set_len(0).unwrap();
        login.rewind().unwrap();
        serde_json::to_writer(
            &mut login,
            &serde_json::json!({"tokens":{"access_token":"synthetic-renewed-token"}}),
        )
        .unwrap();
        // Given a copy of its own, the helper saves a renewal there, as
        // Codex does by renaming a new file over it.
        let copy = spec.sandbox.as_ref().unwrap().helper_renewed_login();
        let copied = if let Ok(Some(mut copy)) = copy {
            copy.set_len(0).unwrap();
            copy.rewind().unwrap();
            serde_json::to_writer(
                &mut copy,
                &serde_json::json!({"tokens":{"refresh_token":"synthetic-copied-token"}}),
            )
            .unwrap();
            " Copied synthetic-copied-token."
        } else {
            ""
        };
        let started = self.0.start_run(spec).await?;
        self.0
            .emit(
                id,
                ports::HarnessEvent::AgentMessage {
                    message_key: "reply".into(),
                    text: format!(
                        "Project is ready. Old synthetic-child-token; new synthetic-renewed-token.{copied}"
                    ),
                },
            )
            .await;
        self.0
            .emit(id, ports::HarnessEvent::TurnCompleted { usage: None })
            .await;
        self.0
            .emit(
                id,
                ports::HarnessEvent::Exited {
                    exit: ports::RunExit::Completed,
                    outcome: None,
                },
            )
            .await;
        Ok(started)
    }
}

#[tokio::test]
async fn cross_tool_helper_masks_native_login_secrets_and_accepts_a_full_unicode_prompt() {
    let helper = Arc::new(RespondingHelper(FakeHarness::of_kind(HarnessKind::Codex)));
    let (f, _, run_id) = unrestricted_cross_tool_parent(helper.clone()).await;
    let prompt = "𐌀".repeat(ports::bridge::MAX_HELPER_PROMPT);
    let denied = f
        .hub
        .run_model_helper(run_id, Some(1), Some(format!("{prompt}字")))
        .await
        .unwrap_err();
    assert_eq!(denied.code, ErrorCode::InvalidRequest);
    assert!(helper.0.specs.lock().unwrap().is_empty());
    let answer = f
        .hub
        .run_model_helper(run_id, Some(1), Some(prompt.clone()))
        .await
        .unwrap();
    assert_eq!(
        answer,
        "Project is ready. Old [hidden by Ophio]; new [hidden by Ophio]."
    );
    assert!(
        helper.0.specs.lock().unwrap()[0]
            .prompt
            .text
            .ends_with(&prompt)
    );
    f.close().await;
}

/// A Codex helper on Linux saves a renewal in a copy of its own, which the
/// person's file opened at the start never sees: its tokens are hidden too,
/// and a copy that can't be read safely keeps the answer from being sent.
#[tokio::test]
async fn a_renewal_a_helper_saved_in_its_own_copy_is_hidden_too() {
    let helper = Arc::new(RespondingHelper(FakeHarness::of_kind(HarnessKind::Codex)));
    let (f, _, run_id) =
        unrestricted_cross_tool_parent_with(helper.clone(), HelperCopy::Copy).await;
    let answer = f
        .hub
        .run_model_helper(run_id, Some(1), Some("Is the project ready?".into()))
        .await
        .unwrap();
    assert_eq!(
        answer,
        "Project is ready. Old [hidden by Ophio]; new [hidden by Ophio]. Copied [hidden by Ophio]."
    );
    f.close().await;

    let helper = Arc::new(RespondingHelper(FakeHarness::of_kind(HarnessKind::Codex)));
    let (f, _, run_id) =
        unrestricted_cross_tool_parent_with(helper.clone(), HelperCopy::Unsafe).await;
    let refused = f
        .hub
        .run_model_helper(run_id, Some(1), Some("Is the project ready?".into()))
        .await
        .unwrap_err();
    assert_eq!(refused.code, ErrorCode::NativeFailure);
    assert!(
        refused.message.contains("Its answer was not sent"),
        "{refused:?}"
    );
    f.close().await;
}

/// Antigravity helps a Claude Code or Codex parent only to read. It is given
/// the access token of the Google sign-in, which is hidden from its answer;
/// it is stopped if it starts a helper of its own; and if what it was given
/// can't be read back, its answer isn't sent.
#[derive(Debug)]
struct GoogleHelper {
    fake: FakeHarness,
    starts_a_helper: bool,
}

#[async_trait::async_trait]
impl HarnessAdapter for GoogleHelper {
    fn kind(&self) -> HarnessKind {
        HarnessKind::Antigravity
    }

    async fn probe(&self) -> HarnessInfo {
        let mut info = self.fake.probe().await;
        add_model(&mut info, HELPER_MODEL);
        info
    }

    async fn start_run(&self, spec: RunSpec) -> Result<RunStarted, HarnessError> {
        assert_eq!(spec.mode, TaskMode::Ask);
        assert_eq!(spec.launch_policy, None);
        assert!(spec.helper_policy.as_ref().is_some_and(Vec::is_empty));
        assert!(spec.env.0.is_empty(), "no key or setting of the person's");
        let sandbox = spec.sandbox.as_ref().unwrap();
        assert!(sandbox.is_managed_helper() && !sandbox.managed_helper_writes());
        assert!(sandbox.helper_login_file().is_none());
        let id = spec.run_id;
        let started = self.fake.start_run(spec).await?;
        if self.starts_a_helper {
            self.fake
                .emit(
                    id,
                    ports::HarnessEvent::Activity {
                        key: "subagent".into(),
                        tool: ports::HELPER_STEP.into(),
                        summary: "invoke_subagent".into(),
                        status: protocol::model::ActivityStatus::Running,
                        detail: None,
                        evidence: None,
                    },
                )
                .await;
        }
        self.fake
            .emit(
                id,
                ports::HarnessEvent::AgentMessage {
                    message_key: "reply".into(),
                    text: "Project is ready. Token synthetic-google-token.".into(),
                },
            )
            .await;
        self.fake
            .emit(id, ports::HarnessEvent::TurnCompleted { usage: None })
            .await;
        self.fake
            .emit(
                id,
                ports::HarnessEvent::Exited {
                    exit: ports::RunExit::Completed,
                    outcome: None,
                },
            )
            .await;
        Ok(started)
    }
}

#[tokio::test]
async fn antigravity_helps_only_to_read_and_its_google_token_is_hidden() {
    let ask = Some("Is the project ready?".to_string());
    for (copy, starts_a_helper, expected) in [
        (
            HelperCopy::Google,
            false,
            Ok("Project is ready. Token [hidden by Ophio]."),
        ),
        (HelperCopy::Google, true, Err(ErrorCode::PermissionDenied)),
        (HelperCopy::GoogleLost, false, Err(ErrorCode::NativeFailure)),
    ] {
        let helper = Arc::new(GoogleHelper {
            fake: FakeHarness::of_kind(HarnessKind::Antigravity),
            starts_a_helper,
        });
        // Stopping a helper that started one of its own is confirmed.
        helper
            .fake
            .controls
            .confirm_terminate
            .store(true, Ordering::SeqCst);
        let (f, _, run_id) = unrestricted_cross_tool_parent_with(helper.clone(), copy).await;
        let answer = f.hub.run_model_helper(run_id, Some(1), ask.clone()).await;
        match expected {
            Ok(text) => assert_eq!(answer.unwrap(), text),
            Err(code) => assert_eq!(answer.unwrap_err().code, code, "{copy:?} {starts_a_helper}"),
        }
        assert_eq!(helper.fake.specs.lock().unwrap().len(), 1);
        f.close().await;
    }
}

/// An Accounts screen showing only Antigravity, as `state` and `method`.
#[derive(Debug)]
struct AntigravityAccount {
    state: protocol::accounts::AccountState,
    method: Option<protocol::accounts::AccountSignInMethod>,
    changed: tokio::sync::watch::Sender<u64>,
}

pub(in crate::tests) fn antigravity_account(
    state: protocol::accounts::AccountState,
    method: Option<protocol::accounts::AccountSignInMethod>,
) -> Arc<dyn ports::accounts::Accounts> {
    Arc::new(AntigravityAccount {
        state,
        method,
        changed: tokio::sync::watch::channel(0).0,
    })
}

#[async_trait::async_trait]
impl ports::accounts::Accounts for AntigravityAccount {
    async fn view(&self) -> protocol::accounts::AccountsView {
        protocol::accounts::AccountsView {
            accounts: vec![protocol::accounts::Account {
                account_id: ::accounts::antigravity::ANTIGRAVITY_ACCOUNT.into(),
                service: "Antigravity".into(),
                kind: protocol::accounts::AccountKind::Agent,
                builtin: true,
                identity: None,
                state: self.state.clone(),
                checked_at: None,
                variables: Vec::new(),
                manage_url: None,
                needs: None,
                browser_sign_in: true,
                phone_sign_in: false,
                note: None,
                api_key_sign_in: true,
                sign_in_method: self.method,
                plan: None,
                plan_id: None,
                used_by: Vec::new(),
            }],
            sign_in: None,
            history: Vec::new(),
            store: "Synthetic vault".into(),
            store_note: None,
            browser: None,
            password_manager_done: false,
        }
    }
    async fn act(
        &self,
        _: protocol::accounts::AccountAction,
        _: &str,
    ) -> Result<(), ports::accounts::AccountsError> {
        Ok(())
    }
    async fn for_run_without(
        &self,
        _: HarnessKind,
        _: TaskId,
        _: protocol::RunId,
        _: &[&str],
    ) -> Result<ports::accounts::RunAccounts, ports::accounts::AccountsError> {
        Ok(Default::default())
    }
    async fn renew(
        &self,
        _: protocol::RunId,
        _: &str,
    ) -> Result<String, ports::accounts::AccountsError> {
        Err(ports::accounts::AccountsError::NotReady("not given".into()))
    }
    fn secrets(&self) -> Arc<Vec<String>> {
        Arc::default()
    }
    fn run_ended(&self, _: protocol::RunId) {}
    fn changed(&self) -> tokio::sync::watch::Receiver<u64> {
        self.changed.subscribe()
    }
}

/// Antigravity paused in Accounts, or set to use a Gemini API key there,
/// isn't started as a helper; signed in with Google, it is.
#[tokio::test]
async fn antigravity_helpers_follow_the_accounts_screen() {
    use protocol::accounts::{AccountSignInMethod, AccountState};
    for (state, method, expected) in [
        (
            AccountState::Paused,
            Some(AccountSignInMethod::Google),
            Err(ErrorCode::TemporarilyUnavailable),
        ),
        (
            AccountState::Active,
            Some(AccountSignInMethod::GeminiApiKey),
            Err(ErrorCode::Unsupported),
        ),
        (
            AccountState::Active,
            Some(AccountSignInMethod::Google),
            Ok(()),
        ),
    ] {
        let helper = Arc::new(GoogleHelper {
            fake: FakeHarness::of_kind(HarnessKind::Antigravity),
            starts_a_helper: false,
        });
        let accounts = antigravity_account(state.clone(), method);
        let (f, _, run_id) =
            unrestricted_cross_tool_parent_on(helper.clone(), HelperCopy::Google, Some(accounts))
                .await;
        let answer = f
            .hub
            .run_model_helper(run_id, Some(1), Some("Is the project ready?".into()))
            .await;
        match expected {
            Ok(()) => {
                answer.unwrap();
                assert_eq!(helper.fake.specs.lock().unwrap().len(), 1);
            }
            Err(code) => {
                assert_eq!(answer.unwrap_err().code, code, "{state:?} {method:?}");
                assert!(
                    helper.fake.specs.lock().unwrap().is_empty(),
                    "agy wasn't started"
                );
            }
        }
        f.close().await;
    }
}
