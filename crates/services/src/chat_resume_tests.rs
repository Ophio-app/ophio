// SPDX-License-Identifier: Apache-2.0
//! A message sent while helpers of a chat's last reply still run goes to the
//! same agent at once, if it can take one, and the helpers go on.
use super::*;

async fn until(what: &str, done: impl Fn() -> bool) {
    tokio::time::timeout(Duration::from_secs(10), async {
        while !done() {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{what}"));
}

impl Fixture {
    /// Its agent takes messages after its reply; the reply has ended with a
    /// helper running.
    async fn resumable() -> (Self, RunId) {
        let f = Self::with_writing(true).await;
        f.claude.controls.resumable.store(true, Ordering::SeqCst);
        let run = f.reply_ends_with_a_helper_running().await;
        (f, run)
    }
    fn resumed(&self) -> u64 {
        self.claude.controls.resumed.load(Ordering::SeqCst)
    }
    async fn accepted(&self, text: &str) -> CommandId {
        let (envelope, receipt) = self.send(text, None).await;
        assert_eq!(receipt.status, ReceiptStatus::Accepted, "{receipt:?}");
        envelope.command_id
    }
    /// The agent says it is taking message `id`, as the adapter does.
    async fn takes(&self, run: RunId, id: CommandId) {
        let event = HarnessEvent::TurnResumed {
            message_ref: MessageRef(id),
        };
        self.hub.harness_event(run, event).await.unwrap();
    }
    async fn reply_ends(&self, run: RunId) {
        let exit = ports::RunExit::Completed;
        let event = HarnessEvent::ParentEnded { exit };
        self.hub.harness_event(run, event).await.unwrap();
    }
    async fn process_ends(&self, run: RunId) {
        let event = HarnessEvent::Exited {
            exit: ports::RunExit::Completed,
            outcome: None,
        };
        self.hub.harness_event(run, event).await.unwrap();
    }
    /// What became of the messages sent after the chat's first.
    fn deliveries(&self) -> Vec<DeliveryState> {
        let items: Vec<TimelineItem> = self
            .hub
            .read(|r| r.list(&format!("timeline:{}", self.task_id)))
            .unwrap();
        let first = (items.iter())
            .find(|i| matches!(i.item, TimelineBody::UserMessage { .. }))
            .map(|i| i.seq);
        (items.into_iter())
            .filter_map(|i| match i.item {
                TimelineBody::Delivery {
                    state, message_seq, ..
                } if Some(message_seq) != first => Some(state),
                _ => None,
            })
            .collect()
    }
    fn open_alerts(&self) -> usize {
        self.hub
            .read(|r| r.task_attention::<AttentionItem>(self.task_id))
            .unwrap()
            .iter()
            .filter(|a| a.kind == AttentionKind::Completed && a.resolved_at.is_none())
            .count()
    }
    /// Enough time for a hand-over that shouldn't happen to have happened.
    async fn settles(&self) {
        self.hub.advance_queues().await.unwrap();
        tokio::time::sleep(Duration::from_millis(60)).await;
    }
    async fn stop(&self) {
        let mut stop = CommandEnvelope::new(Command::StopTask {
            task_id: self.task_id,
            force: false,
        });
        stop.expected_revision = Some(self.task().revision);
        let receipt = self.hub.submit(&Caller::local_owner(), stop).await;
        assert_eq!(receipt.status, ReceiptStatus::Accepted, "{receipt:?}");
    }
    async fn reopened(self) -> Self {
        self.hub.shutdown().await.unwrap();
        crate::testing::drop_hub_and_wait(self.hub, Duration::from_secs(10)).await;
        let hub = Self::build(&self.path, self.claude.clone(), self.codex.clone()).await;
        Self { hub, ..self }
    }
}

#[tokio::test]
async fn a_message_reaches_the_agent_at_once_and_its_helpers_go_on() {
    let (f, run) = Fixture::resumable().await;
    assert_eq!(f.open_alerts(), 1);
    let id = f.accepted("stop after this round").await;
    until("the message went to the agent", || f.resumed() == 1).await;
    let controls = &f.claude.controls;
    assert!(controls.texts.lock().unwrap()[0].contains("stop after this round"));
    assert_eq!(controls.message_refs.lock().unwrap()[0], MessageRef(id));

    f.takes(run, id).await;
    // The same run works again: nothing was started, stopped or left waiting.
    let (task, now) = (f.task(), f.run());
    assert_eq!(
        (task.state, task.current_run),
        (TaskState::Working, Some(run))
    );
    assert_eq!((now.state, now.ended_at), (RunState::Working, None));
    assert_eq!(now.children[0].state, ChildState::Active);
    assert_eq!(f.claude.starts.load(Ordering::SeqCst), 1);
    assert_eq!(controls.terminates.load(Ordering::SeqCst), 0);
    assert!(f.queued().is_empty());
    assert_eq!(f.deliveries(), [DeliveryState::HostAccepted]);
    // The earlier reply is no longer the news.
    assert_eq!(f.open_alerts(), 0);

    // The new reply ends too, with the helper still at it, and says so once.
    f.reply_ends(run).await;
    assert_eq!(f.task().state, TaskState::Completed);
    assert!(still_finishing(&f.run()));
    assert_eq!(f.run().children[0].state, ChildState::Active);
    assert_eq!(f.open_alerts(), 1);
    f.process_ends(run).await;
    f.settles().await;
    assert_eq!(f.task().current_run, Some(run));
    assert!(!still_finishing(&f.run()));
    assert_eq!(f.resumed(), 1);
    f.close().await;
}

#[tokio::test]
async fn messages_reach_the_agent_one_at_a_time_and_in_order() {
    let (f, run) = Fixture::resumable().await;
    let first = f.accepted("first").await;
    until("the first went", || f.resumed() == 1).await;
    let second = f.accepted("second").await;
    f.settles().await;
    assert_eq!(f.resumed(), 1, "the second waits for the first's reply");
    f.takes(run, first).await;
    f.settles().await;
    assert_eq!(f.resumed(), 1);
    f.reply_ends(run).await;
    until("the second went", || f.resumed() == 2).await;
    f.takes(run, second).await;
    assert_eq!(f.task().state, TaskState::Working);
    let refs = f.claude.controls.message_refs.lock().unwrap().clone();
    assert_eq!(refs, [MessageRef(first), MessageRef(second)]);
    f.reply_ends(run).await;
    f.process_ends(run).await;
    f.close().await;
}

/// What a process was started with can't be changed by a message to it.
#[tokio::test]
async fn a_message_for_another_model_or_agent_waits_for_the_helpers() {
    for (harness, model, effort) in [
        (None, Some("another-model"), None),
        (None, None, Some("another-effort")),
        (Some(HarnessKind::Codex), None, None),
    ] {
        let (f, run) = Fixture::resumable().await;
        let envelope = CommandEnvelope::new(Command::SendMessage {
            task_id: f.task_id,
            text: "with another".into(),
            bundle: None,
            delivery: MessageDelivery::NextTurn,
            harness,
            model: model.map(Into::into),
            effort: effort.map(Into::into),
        });
        let receipt = f.hub.submit(&Caller::local_owner(), envelope).await;
        // A choice the catalog doesn't have is refused; one it has waits.
        if receipt.status == ReceiptStatus::Accepted {
            until("the message was kept", || f.queued().len() == 1).await;
            f.settles().await;
            assert_eq!(f.queued().len(), 1);
            assert!(!f.queued()[0].handed);
        } else {
            assert_ne!(harness, Some(HarnessKind::Codex), "{receipt:?}");
        }
        assert_eq!(f.resumed(), 0);
        assert_eq!(f.task().current_run, Some(run));
        f.close().await;
    }
}

#[tokio::test]
async fn a_message_after_the_chat_changed_how_it_works_waits_for_the_helpers() {
    let (f, run) = Fixture::resumable().await;
    f.hub
        .write(|tx| {
            let mut task: Task = tx.read().require("task", f.task_id)?;
            task.model = Some("another-model".into());
            tx.put("task", f.task_id, &task)
        })
        .unwrap();
    f.accepted("on the new model").await;
    f.settles().await;
    assert_eq!((f.resumed(), f.queued().len()), (0, 1));
    f.process_ends(run).await;
    until("a new turn started", || f.task().current_run != Some(run)).await;
    let spec = f.spec().await;
    assert_eq!(spec.model.as_deref(), Some("another-model"));
    assert!(spec.prompt.text.contains("on the new model"));
    f.close().await;
}

#[tokio::test]
async fn a_message_the_agent_does_not_take_waits_and_then_starts_a_turn() {
    let (f, run) = Fixture::resumable().await;
    f.claude
        .controls
        .refuse_resume
        .store(true, Ordering::SeqCst);
    f.accepted("later then").await;
    until("it was offered and is waiting again", || {
        f.resumed() == 1 && !f.queued()[0].handed
    })
    .await;
    assert_eq!(f.task().state, TaskState::Completed);
    assert!(f.deliveries().is_empty());
    f.process_ends(run).await;
    until("a new turn started", || f.task().current_run != Some(run)).await;
    assert!(f.spec().await.prompt.text.contains("later then"));
    assert!(f.queued().is_empty());
    f.close().await;
}

/// A write that broke off may have reached the agent: it is never sent again.
#[tokio::test]
async fn a_message_that_may_have_arrived_is_unknown_and_never_sent_twice() {
    let (f, run) = Fixture::resumable().await;
    f.claude.controls.break_resume.store(true, Ordering::SeqCst);
    f.accepted("perhaps").await;
    until("it was written", || f.resumed() == 1).await;
    f.settles().await;
    assert_eq!(f.resumed(), 1);
    assert!(f.queued()[0].handed);
    let next = f.accepted("the one after").await;
    f.process_ends(run).await;
    until("the one after started a turn", || {
        f.task().current_run != Some(run)
    })
    .await;
    let spec = f.spec().await;
    assert!(spec.prompt.text.contains("the one after"));
    assert!(!spec.prompt.text.contains("perhaps"));
    assert_eq!(f.deliveries()[0], DeliveryState::Unknown);
    assert!(f.queued().iter().all(|m| m.command_id != next));
    f.close().await;
}

#[tokio::test]
async fn stop_before_the_agent_has_a_message_withdraws_it_and_ends_the_helpers() {
    let (f, run) = Fixture::resumable().await;
    // Not to be handed over yet: its agent is still taking no messages.
    f.claude.controls.resumable.store(false, Ordering::SeqCst);
    f.accepted("never").await;
    f.stop().await;
    assert!(f.queued().is_empty());
    f.claude.controls.resumable.store(true, Ordering::SeqCst);
    f.settles().await;
    assert_eq!(f.resumed(), 0);
    assert_eq!(f.deliveries(), [DeliveryState::Cancelled]);
    let controls = &f.claude.controls;
    until("the agent was stopped", || {
        controls.interrupts.load(Ordering::SeqCst) + controls.terminates.load(Ordering::SeqCst) > 0
    })
    .await;
    assert_eq!(f.task().current_run, Some(run));
    f.close().await;
}

/// The message is on its way as Stop comes: it isn't called withdrawn, and
/// the agent taking it doesn't bring the stopped chat back to work.
#[tokio::test]
async fn stop_while_a_message_is_on_its_way_leaves_the_chat_stopped() {
    let (f, run) = Fixture::resumable().await;
    f.claude.controls.hold_resume.store(true, Ordering::SeqCst);
    let id = f.accepted("too late").await;
    until("it is on its way", || f.resumed() == 1).await;
    f.stop().await;
    assert!(f.queued().is_empty());
    assert_eq!(f.deliveries(), [DeliveryState::Unknown]);
    f.claude.controls.message_gate.add_permits(1);
    f.takes(run, id).await;
    assert_eq!(f.task().state, TaskState::Completed);
    assert_eq!(f.deliveries(), [DeliveryState::Unknown]);
    f.close().await;
}

#[tokio::test]
async fn stop_during_the_resumed_reply_ends_it_with_its_helpers() {
    let (f, run) = Fixture::resumable().await;
    let id = f.accepted("go on").await;
    until("it went", || f.resumed() == 1).await;
    f.takes(run, id).await;
    f.stop().await;
    let controls = &f.claude.controls;
    until("the agent was stopped", || {
        controls.interrupts.load(Ordering::SeqCst) + controls.terminates.load(Ordering::SeqCst) > 0
    })
    .await;
    f.close().await;
}

/// Who may send counts as it is when the message goes, not when it was sent.
#[tokio::test]
async fn a_sender_who_lost_access_does_not_reach_the_running_agent() {
    use protocol::auth::{ChannelIdentity, ChannelKind, Grants, Principal};
    let (f, run) = Fixture::resumable().await;
    let identity_id = ChannelIdentityId::new();
    let mut channel = ChannelIdentity {
        id: identity_id,
        channel: ChannelKind::Telegram,
        external_user: "synthetic".into(),
        external_chat: "synthetic".into(),
        display_name: "Synthetic sender".into(),
        linked_at: protocol::time::Timestamp(1),
        revoked_at: None,
        grants: Grants::owner(),
        project_id: None,
    };
    f.hub
        .write(|tx| tx.put("channel", identity_id, &channel))
        .unwrap();
    let caller = Caller {
        principal: Principal::Channel { identity_id },
        grants: Grants::owner(),
    };
    f.claude.controls.resumable.store(false, Ordering::SeqCst);
    let envelope = CommandEnvelope::new(Command::SendMessage {
        task_id: f.task_id,
        text: "revoked-before-delivery".into(),
        bundle: None,
        delivery: MessageDelivery::NextTurn,
        harness: None,
        model: None,
        effort: None,
    });
    let id = envelope.command_id;
    let receipt = f.hub.submit(&caller, envelope).await;
    assert_eq!(receipt.status, ReceiptStatus::Accepted, "{receipt:?}");
    f.settles().await;
    channel.revoked_at = Some(protocol::time::Timestamp(2));
    f.hub
        .write(|tx| tx.put("channel", identity_id, &channel))
        .unwrap();
    f.claude.controls.resumable.store(true, Ordering::SeqCst);
    // The hand-over itself checks, not only the look over the queue.
    f.hub.hand_to_running(id).await.unwrap();
    assert_eq!(f.resumed(), 0);
    f.settles().await;
    assert_eq!(f.resumed(), 0);
    assert!(f.queued().is_empty());
    assert_eq!(f.task().current_run, Some(run));
    f.close().await;
}

/// Ophio stopped while a message was on its way to the agent.
#[tokio::test]
async fn a_restart_while_a_message_is_on_its_way_leaves_it_unknown() {
    let (f, run) = Fixture::resumable().await;
    f.claude.controls.break_resume.store(true, Ordering::SeqCst);
    f.accepted("cut off").await;
    until("it was written", || f.resumed() == 1).await;
    let f = f.reopened().await;
    f.settles().await;
    assert!(f.queued().is_empty());
    assert_eq!(f.deliveries().last(), Some(&DeliveryState::Unknown));
    assert_eq!(f.resumed(), 1);
    assert_eq!(f.task().current_run, Some(run));
    assert_eq!(f.claude.starts.load(Ordering::SeqCst), 1);
    f.close().await;
}

/// One message is only ever given to the run it was sent after.
#[tokio::test]
async fn an_agent_whose_process_ended_is_never_given_a_message() {
    let (f, run) = Fixture::resumable().await;
    f.claude.controls.resumable.store(false, Ordering::SeqCst);
    let id = f.accepted("for the next turn").await;
    f.process_ends(run).await;
    f.claude.controls.resumable.store(true, Ordering::SeqCst);
    f.hub.hand_to_running(id).await.unwrap();
    assert_eq!(f.resumed(), 0);
    until("a new turn has it", || f.task().current_run != Some(run)).await;
    f.close().await;
}

/// One already waiting when this version of Ophio starts has nothing beside
/// it that says whether it was given to an agent: it was not.
#[test]
fn a_message_held_by_an_earlier_version_reads_as_not_given_to_an_agent() {
    let message = QueuedTurn {
        command_id: CommandId::new(),
        task_id: TaskId::new(),
        run_id: RunId::new(),
        seq: 4,
        principal: protocol::auth::Principal::LocalOwner,
        started_by: RunStarter::Person,
        conversation: true,
        text: "From before".into(),
        bundle: None,
        mode: TaskMode::Ask,
        choice: AgentChoice {
            harness: HarnessKind::ClaudeCode,
            model: None,
            effort: None,
        },
        handed: false,
    };
    let stored = serde_json::to_value(&message).unwrap();
    assert!(stored.get("handed").is_none(), "{stored}");
    assert!(!serde_json::from_value::<QueuedTurn>(stored).unwrap().handed);
}

/// What the agent says its turn came to, at the end of a message.
fn block(report: serde_json::Value) -> String {
    format!("Looked at it.\n\n```ophio-outcome\n{report}\n```")
}

impl Fixture {
    /// Its agent takes messages after its reply, which hasn't ended; a helper
    /// runs.
    async fn replying() -> (Self, RunId) {
        let f = Self::with_writing(true).await;
        f.claude.controls.resumable.store(true, Ordering::SeqCst);
        let run = f.run().run_id;
        let event = HarnessEvent::Child {
            lifetime: Some(ChildLifetime::InProcess),
            native_ref: "helper".into(),
            label: "Helper".into(),
            state: ChildState::Active,
        };
        f.hub.harness_event(run, event).await.unwrap();
        (f, run)
    }
    /// The agent's turn ends with `said`, or having said nothing: then the
    /// words of the turn before are still its summary.
    async fn turn_says(&self, run: RunId, said: Option<&str>, summary: &str) {
        if let Some(text) = said {
            let event = HarnessEvent::AgentMessage {
                message_key: uuid::Uuid::new_v4().to_string(),
                text: text.into(),
            };
            self.hub.harness_event(run, event).await.unwrap();
        }
        let outcome = RunOutcome {
            summary: Some(summary.into()),
            changed_files: vec![],
            checks: vec![],
            still_active: vec![],
            unknowns: vec![],
            usage: None,
            report: None,
            verification: None,
            struggle: None,
        };
        let event = HarnessEvent::Results { outcome };
        self.hub.harness_event(run, event).await.unwrap();
        self.reply_ends(run).await;
    }
    fn report(&self) -> RunReport {
        self.run().outcome.unwrap().report.unwrap()
    }
    /// Shows a page with one question beside it.
    fn shows_a_page(&self, run: RunId, question: &str) {
        let shown = Shown::Preview {
            preview_id: PreviewId::new(),
            label: "Page".into(),
            url: "http://localhost:5500/".into(),
            note: None,
            questions: vec![ApprovalQuestion {
                id: None,
                header: None,
                question: question.into(),
                options: vec![],
                multi_select: false,
                secret: false,
            }],
        };
        self.hub
            .write(|tx| {
                crate::shown::append(tx, protocol::time::Timestamp(1), run, self.task_id, shown)
            })
            .unwrap();
    }
    /// A message of the person's, or of another agent, joins the agent.
    async fn joins(&self, run: RunId, by: RunStarter) {
        let before = self.resumed();
        let controls = &self.claude.controls;
        controls.resumable.store(false, Ordering::SeqCst);
        let id = self.accepted("Go with the second").await;
        self.hub
            .write(|tx| {
                let mut message: QueuedTurn = tx.read().require(QUEUED, id)?;
                message.started_by = by;
                tx.put(QUEUED, id, &message)
            })
            .unwrap();
        controls.resumable.store(true, Ordering::SeqCst);
        self.hub.advance_queues().await.unwrap();
        until("the message went", || self.resumed() == before + 1).await;
        self.takes(run, id).await;
        assert_eq!(self.task().state, TaskState::Working);
    }
}

/// The person's message answers what the reply before it asked. That is gone
/// from the moment the agent has it, whatever the agent says or doesn't say
/// next, and what it suggested stays.
#[tokio::test]
async fn a_message_that_joins_the_agent_answers_what_it_asked() {
    let asks = block(serde_json::json!({
        "status": "needs_you",
        "questions": ["Keep the old page?"],
        "remaining": ["Tidy"],
        "new_work": ["Write the guide"],
    }));
    let asks_again = block(serde_json::json!({
        "status": "needs_you", "questions": ["Which color?"],
    }));
    for said in [None, Some("Done, thanks."), Some(asks_again.as_str())] {
        let (f, run) = Fixture::replying().await;
        f.shows_a_page(run, "Which header reads better?");
        f.turn_says(run, Some(&asks), &asks).await;
        let first = f.report();
        assert_eq!(first.status, ReportStatus::NeedsYou);
        assert_eq!(
            first.questions,
            ["Keep the old page?", "Which header reads better?"]
        );

        f.joins(run, RunStarter::Person).await;
        let answered = f.report();
        assert_eq!(answered.status, ReportStatus::Done);
        assert!(answered.questions.is_empty());
        assert!(answered.question_options.is_empty());
        assert!(answered.remaining.is_empty());
        assert_eq!(answered.new_work, first.new_work);
        let joined = f.run().answered_by.unwrap();
        let items: Vec<TimelineItem> = f
            .hub
            .read(|r| r.list(&format!("timeline:{}", f.task_id)))
            .unwrap();
        assert!(items.iter().any(|item| item.seq == joined
            && matches!(&item.item, TimelineBody::UserMessage { text, .. } if text == "Go with the second")));

        f.turn_says(run, said, said.unwrap_or(&asks)).await;
        let expected: &[&str] = match said {
            Some(said) if said == asks_again => &["Which color?"],
            _ => &[],
        };
        assert_eq!(f.report().questions, expected, "{said:?}");
        assert_eq!(f.report().new_work, first.new_work);
        assert_eq!(
            f.report().status == ReportStatus::NeedsYou,
            !expected.is_empty()
        );
        f.process_ends(run).await;
        assert_eq!(f.report().questions, expected, "{said:?}");
        assert_eq!(f.run().answered_by, Some(joined));
        f.close().await;
    }
}

/// Questions beside a page are the run's until the person writes: one shown
/// after that is asked, and one from before isn't asked again.
#[tokio::test]
async fn only_a_page_shown_since_the_person_s_message_still_asks() {
    let (f, run) = Fixture::replying().await;
    f.shows_a_page(run, "Which header reads better?");
    f.turn_says(run, Some("Have a look."), "Have a look.").await;
    assert_eq!(f.report().questions, ["Which header reads better?"]);
    f.joins(run, RunStarter::Person).await;
    f.shows_a_page(run, "Is the footer right?");
    f.turn_says(run, Some("Have a look now."), "Have a look now.")
        .await;
    assert_eq!(f.report().questions, ["Is the footer right?"]);
    assert_eq!(f.report().status, ReportStatus::NeedsYou);
    f.joins(run, RunStarter::Person).await;
    f.turn_says(run, Some("Good."), "Good.").await;
    assert!(f.report().questions.is_empty());
    f.process_ends(run).await;
    assert!(f.report().questions.is_empty());
    f.close().await;
}

/// Another agent's reply answers nothing the person was asked, and brings
/// back nothing they answered.
#[tokio::test]
async fn another_agent_s_reply_leaves_the_person_s_questions_alone() {
    let (f, run) = Fixture::replying().await;
    let asks = block(serde_json::json!({
        "status": "needs_you", "questions": ["Keep the old page?"],
    }));
    f.shows_a_page(run, "Which header reads better?");
    f.turn_says(run, Some(&asks), &asks).await;
    let first = f.report();
    f.joins(run, RunStarter::Agent).await;
    assert_eq!((f.report(), f.run().answered_by), (first.clone(), None));
    f.turn_says(
        run,
        Some("The other agent agrees."),
        "The other agent agrees.",
    )
    .await;
    assert_eq!(f.report(), first);

    f.joins(run, RunStarter::Person).await;
    let joined = f.run().answered_by;
    assert!(joined.is_some());
    f.turn_says(run, Some("Kept."), "Kept.").await;
    f.joins(run, RunStarter::Agent).await;
    assert_eq!(f.run().answered_by, joined);
    f.turn_says(run, None, "Kept.").await;
    assert!(f.report().questions.is_empty());
    f.process_ends(run).await;
    assert!(f.report().questions.is_empty());
    f.close().await;
}
