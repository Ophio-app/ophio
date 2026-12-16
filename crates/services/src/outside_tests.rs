// SPDX-License-Identifier: Apache-2.0
use super::*;
use async_trait::async_trait;
use ports::harness::{
    AgentProcess, AgentSessionScan, AgentSessionSource, ChildStopResult, OutsideNative,
    OutsideNativeScan,
};
use ports::{HarnessError, HarnessEvent};
use protocol::access::ConversationAccess;
use protocol::outside::{ContinueOutside, OutsideMessage, OutsideRole, OutsideSource};

const SOURCE: &str = "8da4a1f4-e1a2-4b5b-a260-3c078a02071a";
const COPY: &str = "8da4a1f4-e1a2-4b5b-a260-3c078a02071b";

#[derive(Debug)]
struct Reader(Vec<OutsideNative>);
#[async_trait]
impl AgentSessionSource for Reader {
    async fn scan(&self) -> Result<AgentSessionScan, HarnessError> {
        unreachable!("outside history does not need the observed process-stop query")
    }
    async fn stop(&self, _: &AgentProcess) -> Result<ChildStopResult, HarnessError> {
        panic!("outside history never stops a process")
    }
    async fn outside_scan(&self, _: Timestamp) -> Result<OutsideNativeScan, HarnessError> {
        Ok(OutsideNativeScan {
            records: self.0.clone(),
            error: None,
        })
    }
    async fn outside_find(
        &self,
        harness: HarnessKind,
        id: &str,
    ) -> Result<Option<OutsideNative>, HarnessError> {
        Ok(self
            .0
            .iter()
            .find(|r| r.harness == harness && r.native_session == id)
            .cloned())
    }
    async fn outside_preview(
        &self,
        harness: HarnessKind,
        id: &str,
        before: Option<Timestamp>,
    ) -> Result<Option<(OutsideNative, Vec<OutsideMessage>, bool)>, HarnessError> {
        Ok(self.outside_find(harness, id).await?.map(|record| {
            let message = OutsideMessage {
                role: OutsideRole::Person,
                text: "A synthetic prompt".into(),
                at: Some(Timestamp(5)),
            };
            let visible = before.is_none_or(|before| before > Timestamp(5));
            (
                record,
                visible.then_some(message).into_iter().collect(),
                !visible,
            )
        }))
    }
}

fn record(id: &str, cwd: PathBuf, last_activity: Timestamp) -> OutsideNative {
    OutsideNative {
        harness: HarnessKind::ClaudeCode,
        native_session: id.into(),
        cwd,
        title: Some("An outside chat".into()),
        branch: Some("feature".into()),
        last_activity,
        source: OutsideSource::Terminal,
        busy: false,
    }
}

fn request(project: ProjectId, access: ConversationAccess) -> CommandEnvelope {
    let mut request = conversation_access::create(project, access);
    let Command::CreateTask {
        continue_outside, ..
    } = &mut request.body
    else {
        unreachable!();
    };
    *continue_outside = Some(ContinueOutside {
        harness: HarnessKind::ClaudeCode,
        native_session: SOURCE.into(),
    });
    request
}

#[tokio::test]
async fn outside_handoff_forks_once_and_later_turns_resume_the_new_id() {
    let backend = Arc::new(FakeSandboxes::default());
    let f = Fixture::with(|b| b.sandboxes(backend)).await;
    let project = f.project().await;
    conversation_access::allow_ask(&f);
    let owner = Caller::local_owner();
    let access = ConversationAccess {
        read: vec![project],
        internet: false,
        ..Default::default()
    };
    let first_time = ports::Clock::now(&*f.clock);
    f.hub.set_session_observer(Arc::new(Reader(vec![record(
        SOURCE,
        f.project_dir(),
        first_time,
    )])));
    let created = f.hub.submit(&owner, request(project, access.clone())).await;
    let Some(CommandResult::TaskCreated { task_id, .. }) = created.result else {
        panic!("{created:?}")
    };
    let spec = conversation_access::dispatched(&f, task_id).await;
    assert_eq!(spec.fork_from.as_deref(), Some(SOURCE));
    assert_eq!(spec.resume_session, None);
    assert_eq!(spec.resume_from_mode, None);
    assert!(spec.sandbox.is_some());
    let saved: Run = f.hub.read(|r| r.require("run", spec.run_id)).unwrap();
    assert_eq!(saved.native_session, None);
    let before: Task = f.hub.read(|r| r.require("task", task_id)).unwrap();
    assert!(before.continued_from.is_none());
    f.clock.advance(Duration::from_secs(1));
    f.harness
        .emit(
            spec.run_id,
            HarnessEvent::SessionStarted {
                native_session: COPY.into(),
                actual_model: None,
                actual_effort: None,
                account_label: None,
            },
        )
        .await;
    tokio::time::timeout(WAIT, async {
        loop {
            let saved: Run = f.hub.read(|r| r.require("run", spec.run_id)).unwrap();
            if saved.native_session.as_deref() == Some(COPY) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    let task: Task = f.hub.read(|r| r.require("task", task_id)).unwrap();
    assert_eq!(task.access, Some(access));
    let continued_from = task.continued_from.unwrap();
    assert_eq!(continued_from.native_session, SOURCE);
    assert!(continued_from.at > first_time);
    f.hub
        .finish_run(spec.run_id, RunState::Completed, None)
        .unwrap();
    let task: Task = f.hub.read(|r| r.require("task", task_id)).unwrap();
    let mut next = CommandEnvelope::new(
        serde_json::from_value(serde_json::json!({
            "command": "resume_task", "task_id": task_id, "text": "A second turn"
        }))
        .unwrap(),
    );
    next.expected_revision = Some(task.revision);
    let later = f.hub.submit(&owner, next).await;
    assert_eq!(later.status, ReceiptStatus::Accepted, "{later:?}");
    let later_spec = tokio::time::timeout(WAIT, async {
        loop {
            if let Some(spec) = f
                .harness
                .specs
                .lock()
                .unwrap()
                .iter()
                .find(|s| s.task_id == task_id && s.run_id != spec.run_id)
                .cloned()
            {
                break spec;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(later_spec.resume_session.as_deref(), Some(COPY));
    assert_eq!(later_spec.fork_from, None);
    f.close().await;
}

#[tokio::test]
async fn outside_handoff_requires_a_chat_the_same_agent_and_the_exact_folder() {
    let f = Fixture::new().await;
    let project = f.project().await;
    let owner = Caller::local_owner();
    let mut not_chat = request(project, ConversationAccess::default());
    let Command::CreateTask { conversation, .. } = &mut not_chat.body else {
        unreachable!()
    };
    *conversation = None;
    let mut wrong_agent = request(project, ConversationAccess::default());
    let Command::CreateTask { harness, .. } = &mut wrong_agent.body else {
        unreachable!()
    };
    *harness = HarnessKind::Codex;
    f.hub.set_session_observer(Arc::new(Reader(vec![record(
        SOURCE,
        f.project_dir().join("nested"),
        ports::Clock::now(&*f.clock),
    )])));
    std::fs::create_dir(f.project_dir().join("nested")).unwrap();
    for (request, text) in [
        (not_chat, "new chat"),
        (wrong_agent, "same agent"),
        (
            request(project, ConversationAccess::default()),
            "exact folder",
        ),
    ] {
        let result = f.hub.submit(&owner, request).await;
        let why = result.error.unwrap();
        assert_eq!(why.code, ErrorCode::InvalidRequest);
        assert!(why.message.contains(text), "{why:?}");
    }
    assert!(f.harness.specs.lock().unwrap().is_empty());
    f.close().await;
}

#[tokio::test]
async fn outside_list_distinguishes_a_project_a_worktree_and_an_ophio_run() {
    let f = Fixture::new().await;
    let project = f.project().await;
    let common = f.project_dir().join(".git");
    let linked_metadata = common.join("worktrees/linked");
    let linked = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(&linked_metadata).unwrap();
    std::fs::write(
        linked.path().join(".git"),
        format!("gitdir: {}\n", linked_metadata.display()),
    )
    .unwrap();
    std::fs::write(linked_metadata.join("commondir"), "../..\n").unwrap();
    let now = ports::Clock::now(&*f.clock);
    let older = Timestamp(now.0 - 31 * 24 * 60 * 60 * 1000);
    f.hub
        .write(|tx| {
            let run: Run = serde_json::from_value(serde_json::json!({
                "run_id": RunId::new(), "task_id": TaskId::new(),
                "harness": "claude_code", "native_session": COPY,
                "state": "completed", "admitted_at": 1, "ended_at": 2,
                "children": [], "holds_writer": false
            }))?;
            tx.put("run", run.run_id, &run)
        })
        .unwrap();
    let linked_id = uuid::Uuid::new_v4().to_string();
    f.hub.set_session_observer(Arc::new(Reader(vec![
        record(&linked_id, linked.path().to_owned(), now),
        record(COPY, f.project_dir(), now),
        record(SOURCE, f.project_dir(), Timestamp(now.0 - 1)),
        record(&uuid::Uuid::new_v4().to_string(), f.project_dir(), older),
    ])));
    let owner = Caller::local_owner();
    let QueryData::OutsideConversations { view } = f
        .hub
        .query(
            &owner,
            Query::OutsideConversations {
                project_id: Some(project),
            },
        )
        .await
        .unwrap()
    else {
        panic!("wrong response")
    };
    assert_eq!(
        view.conversations
            .iter()
            .map(|r| r.native_session.as_str())
            .collect::<Vec<_>>(),
        [linked_id.as_str(), SOURCE]
    );
    assert_eq!(view.conversations[0].project_id, None);
    assert_eq!(view.conversations[0].repository_project_id, Some(project));
    assert_eq!(view.conversations[1].project_id, Some(project));
    assert_eq!(view.conversations[1].repository_project_id, None);
    let preview = |id: &str| Query::OutsideConversation {
        harness: HarnessKind::ClaudeCode,
        native_session: id.into(),
        before: Some(Timestamp(5)),
    };
    let QueryData::OutsideConversation { preview: view } =
        f.hub.query(&owner, preview(SOURCE)).await.unwrap()
    else {
        panic!("wrong response")
    };
    assert!(view.messages.is_empty() && view.truncated);
    assert_eq!(
        f.hub.query(&owner, preview(COPY)).await.unwrap_err().code,
        ErrorCode::NotFound
    );
    assert_eq!(
        f.hub
            .query(&owner, preview("../elsewhere"))
            .await
            .unwrap_err()
            .code,
        ErrorCode::InvalidRequest
    );
    f.close().await;
}
