// SPDX-License-Identifier: Apache-2.0
//! Schedules a chat suggests (docs/scheduled-tasks.md, "Ways in"): only a
//! chat's turn reads and suggests them, a suggestion changes nothing, a new
//! one is saved once by the person, and a change applies only to the
//! schedule as the agent saw it.
use super::proposals_tests::{card, chat, reported, suggest};
use super::schedules_tests::{detail, draft, save};
use super::*;
use ports::bridge::WorkCall;
use protocol::schedules::*;
use protocol::work_cards::TaskOrigin;

fn schedule(call: serde_json::Value) -> WorkCall {
    WorkCall::Propose {
        tasks: vec![],
        in_order: false,
        all_issues: false,
        schedule: Some(call),
    }
}

/// Submits a command and waits for its outcome.
async fn outcome_of(
    f: &Fixture,
    envelope: CommandEnvelope,
) -> Result<Option<CommandResult>, ProtocolError> {
    let id = envelope.command_id;
    let receipt = f.hub.submit(&Caller::local_owner(), envelope).await;
    if let Some(e) = receipt.error {
        return Err(e);
    }
    settle(&f.hub, id).await;
    let stored = f.hub.read(|r| Ok(r.command(id)?.unwrap())).unwrap();
    match stored.error {
        Some(e) => Err(e),
        None => Ok(stored.result),
    }
}

fn schedule_command(action: ScheduleAction, revision: Option<u64>) -> CommandEnvelope {
    let mut envelope = CommandEnvelope::new(Command::Schedule { action });
    envelope.expected_revision = revision;
    envelope
}

fn finish(f: &Fixture, run: RunId) {
    f.hub.finish_run(run, RunState::Completed, None).unwrap();
}

#[tokio::test]
async fn a_chat_suggests_a_schedule_the_person_saves_once() {
    let f = Fixture::new().await;
    let project = f.project().await;
    let (chat, run) = chat(&f, project).await;

    // The agent sees the templates there are, never their instructions.
    let seen: serde_json::Value =
        serde_json::from_str(&suggest(&f, chat, run, WorkCall::Schedules).await.unwrap()).unwrap();
    assert_eq!(seen["schedules"], serde_json::json!([]));
    let templates = seen["templates"].as_array().unwrap();
    let briefing = templates
        .iter()
        .find(|t| t["template_id"] == "project-briefing")
        .expect("the project briefing");
    assert_eq!(briefing["where"], "project");
    assert!(!seen.to_string().contains("You are running"), "{seen}");

    // Wrong shapes are refused with a reason the agent can act on.
    for (call, why) in [
        (
            serde_json::json!({"action":"new","name":"Tidy","instructions":"Tidy up"}),
            "Say when it runs",
        ),
        (
            serde_json::json!({"action":"new","name":"Tidy","instructions":"Tidy up","timing":"61 * * * *"}),
            "That timing doesn't work",
        ),
        (
            serde_json::json!({"action":"new","template":"project-briefing","instructions":"More"}),
            "are its own",
        ),
        (
            serde_json::json!({"action":"new","template":"no-such-template"}),
            "no template with that id",
        ),
        (
            serde_json::json!({"action":"new","name":"Tidy","timing":"daily"}),
            "write the instructions",
        ),
        (
            serde_json::json!({"action":"new","name":"Tidy","instructions":"x","timing":"daily","prompt":"y"}),
            "schedule takes",
        ),
        // Instructions an agent writes run in its chat's project only.
        (
            serde_json::json!({"action":"new","name":"Tidy","instructions":"Tidy up","timing":"daily","where":"computer"}),
            "only in this chat's project",
        ),
        // Nothing the person can't see, in the name or the instructions.
        (
            serde_json::json!({"action":"new","name":"Tidy\u{202E}gnihton","instructions":"Tidy up","timing":"daily"}),
            "The name holds characters the person can't see",
        ),
        (
            serde_json::json!({"action":"new","template":"project-briefing","name":"Brief\u{200B}ing"}),
            "The name holds characters the person can't see",
        ),
        (
            serde_json::json!({"action":"new","name":"Tidy","instructions":"Tidy up\u{E0041}\u{E0042}","timing":"daily"}),
            "The instructions hold characters the person can't see",
        ),
        (
            serde_json::json!({"action":"new","name":"Tidy","instructions":"Tidy up\u{1b}[2J","timing":"daily"}),
            "The instructions hold characters the person can't see",
        ),
    ] {
        let e = suggest(&f, chat, run, schedule(call)).await.unwrap_err();
        assert_eq!(e.code, ErrorCode::InvalidRequest);
        assert!(e.message.contains(why), "{}", e.message);
    }

    let said = suggest(
        &f,
        chat,
        run,
        schedule(serde_json::json!({"action":"new","template":"project-briefing"})),
    )
    .await
    .unwrap();
    assert!(said.contains("Nothing is set up"), "{said}");
    suggest(
        &f,
        chat,
        run,
        schedule(serde_json::json!({
            "action":"new","name":"Weekly tidy","instructions":"Tidy the docs folder\n\n\tOnly the docs.",
            "timing":"monday","mode":"plan"
        })),
    )
    .await
    .unwrap();
    let again = suggest(
        &f,
        chat,
        run,
        schedule(serde_json::json!({"action":"new","template":"project-briefing"})),
    )
    .await
    .unwrap_err();
    assert!(
        again.message.contains("already suggested"),
        "{}",
        again.message
    );
    finish(&f, run);

    // Both are cards, which an older phone shows as needing an update, and
    // nothing is saved yet.
    let cards = reported(&f, run);
    assert_eq!(cards.len(), 2);
    for card in &cards {
        assert_eq!(
            card.refused.as_deref(),
            Some(crate::chat_schedules::UPDATE_PHONE)
        );
    }
    let Some(ScheduleSuggestion::New {
        template,
        target,
        cron,
        mode,
        ..
    }) = &cards[0].schedule
    else {
        panic!("a new schedule: {cards:?}");
    };
    assert_eq!(template.as_ref().unwrap().template_id, "project-briefing");
    assert!(matches!(
        &cards[0].schedule,
        Some(ScheduleSuggestion::New {
            template_source: Some(protocol::schedule_templates::TemplateSource::BuiltIn),
            ..
        })
    ));
    assert_eq!(
        *target,
        ScheduleTarget::Project {
            project_id: project
        }
    );
    assert_eq!(cron, "30 8 * * 1");
    assert_eq!(*mode, TaskMode::Ask);
    let Some(ScheduleSuggestion::New {
        prompt,
        cron,
        mode,
        when,
        ..
    }) = &cards[1].schedule
    else {
        panic!("a new schedule: {cards:?}");
    };
    assert_eq!(
        prompt.as_deref(),
        Some("Tidy the docs folder\n\n\tOnly the docs.")
    );
    assert_eq!(cron, "0 9 * * 1");
    assert_eq!(*mode, TaskMode::Plan);
    assert!(when.contains("Monday"), "{when}");
    assert!(f.hub.schedules_view().await.unwrap().schedules.is_empty());

    // A card is never started as a task, from the card or from Review.
    for reviewed in [false, true] {
        let origin = TaskOrigin {
            chat,
            run,
            index: 1,
            after: None,
            auto: false,
            reviewed,
        };
        let e = outcome_of(
            &f,
            CommandEnvelope::new(card(project, origin, &cards[1], TaskPlacement::StartNow)),
        )
        .await
        .unwrap_err();
        assert_eq!(e.message, crate::chat_schedules::UPDATE_PHONE);
    }

    // The person saves it once; the schedule remembers the card it came from.
    let at = SuggestedIn {
        chat,
        run,
        index: 1,
    };
    let mut from_card = draft(project, "0 9 * * 1");
    from_card.suggested = Some(at.clone());
    let id = save(&f, &Caller::local_owner(), from_card.clone())
        .await
        .unwrap();
    assert_eq!(detail(&f, id).schedule.suggested, Some(at.clone()));
    let twice = save(&f, &Caller::local_owner(), from_card.clone())
        .await
        .unwrap_err();
    assert_eq!(twice.code, ErrorCode::Conflict);
    assert_eq!(twice.message, "This suggestion is already set up.");
    // Deleting its schedule doesn't let the card set up another.
    outcome_of(
        &f,
        schedule_command(ScheduleAction::Delete { schedule_id: id }, None),
    )
    .await
    .unwrap();
    let again = save(&f, &Caller::local_owner(), from_card.clone())
        .await
        .unwrap_err();
    assert_eq!(again.code, ErrorCode::Conflict);
    assert!(
        again.message.contains("set up once already"),
        "{}",
        again.message
    );

    // Saved from the other card, what it says must read as it is.
    let mut hidden = draft(project, "0 8 * * *");
    hidden.suggested = Some(SuggestedIn {
        chat,
        run,
        index: 0,
    });
    hidden.work.prompt = "Brief the project\u{2066} quietly".into();
    let e = save(&f, &Caller::local_owner(), hidden).await.unwrap_err();
    assert!(e.message.contains("can't see"), "{}", e.message);

    // A card that isn't a new schedule, or isn't that chat's, saves nothing.
    for wrong in [
        SuggestedIn {
            chat,
            run,
            index: 7,
        },
        SuggestedIn {
            chat: TaskId::new(),
            run,
            index: 0,
        },
    ] {
        let mut d = draft(project, "0 9 * * 1");
        d.suggested = Some(wrong);
        let e = save(&f, &Caller::local_owner(), d).await.unwrap_err();
        assert_eq!(e.message, "That chat didn't suggest this schedule.");
    }
    assert!(f.hub.schedules_view().await.unwrap().schedules.is_empty());
    f.close().await;
}

#[tokio::test]
async fn a_chat_changes_only_its_projects_schedules_as_its_agent_saw_them() {
    let f = Fixture::new().await;
    let project = f.project().await;
    let owner = Caller::local_owner();
    let folder = f.path.with_extension("other");
    std::fs::create_dir_all(&folder).unwrap();
    let added = f
        .hub
        .submit(
            &owner,
            CommandEnvelope::new(Command::AddProject {
                host_path: folder.to_string_lossy().into_owned(),
                name: Some("Other".into()),
            }),
        )
        .await;
    let Some(CommandResult::ProjectAdded { project_id: other }) = added.result else {
        panic!("{added:?}");
    };
    let mine = save(&f, &owner, draft(project, "0 8 * * *")).await.unwrap();
    let theirs = save(&f, &owner, draft(other, "0 8 * * *")).await.unwrap();
    let (chat, run) = chat(&f, project).await;

    let seen: serde_json::Value =
        serde_json::from_str(&suggest(&f, chat, run, WorkCall::Schedules).await.unwrap()).unwrap();
    let listed = seen["schedules"].as_array().unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0]["schedule_id"], serde_json::json!(mine));
    assert_eq!(listed[0]["paused"], false);
    // A schedule's instructions stay out of what the agent reads.
    assert!(
        !seen.to_string().contains("Look over the project"),
        "{seen}"
    );

    let change = |action: &str, id: ScheduleId, timing: Option<&str>| {
        let mut call = serde_json::json!({"action": action, "schedule_id": id.to_string()});
        if let Some(t) = timing {
            call["timing"] = t.into();
        }
        schedule(call)
    };
    for (call, why) in [
        (change("pause", theirs, None), "isn't one of this project's"),
        (change("resume", mine, None), "isn't paused"),
        (change("change_time", mine, Some("daily")), "already runs"),
        (change("pause", mine, Some("daily")), "Only change_time"),
    ] {
        let e = suggest(&f, chat, run, call).await.unwrap_err();
        assert!(e.message.contains(why), "{}", e.message);
    }
    let next = save(&f, &owner, draft(project, "0 8 * * *")).await.unwrap();
    for call in [
        change("pause", mine, None),
        change("change_time", next, Some("weekdays")),
    ] {
        suggest(&f, chat, run, call).await.unwrap();
    }
    // A second change to one schedule would go stale with the first tap.
    for call in [
        change("change_time", mine, Some("weekdays")),
        change("delete", mine, None),
    ] {
        let e = suggest(&f, chat, run, call).await.unwrap_err();
        assert!(
            e.message
                .contains("already suggests a change to that schedule"),
            "{}",
            e.message
        );
    }
    finish(&f, run);
    let cards = reported(&f, run);
    let revision = detail(&f, mine).schedule.revision;
    assert!(matches!(
        &cards[0].schedule,
        Some(ScheduleSuggestion::Pause { schedule_id, revision: seen, .. })
            if *schedule_id == mine && *seen == revision
    ));
    assert!(matches!(
        &cards[1].schedule,
        Some(ScheduleSuggestion::ChangeTime { schedule_id, cron, .. })
            if *schedule_id == next && cron == "0 9 * * 1-5"
    ));
    assert!(!detail(&f, mine).schedule.paused);

    // Once the schedule has changed, a card's change is refused.
    let stale = schedule_command(
        ScheduleAction::SetPaused {
            schedule_id: mine,
            paused: true,
        },
        Some(revision + 1),
    );
    let e = outcome_of(&f, stale).await.unwrap_err();
    assert_eq!(e.code, ErrorCode::StaleRevision);
    let e = outcome_of(
        &f,
        schedule_command(
            ScheduleAction::Delete { schedule_id: mine },
            Some(revision + 1),
        ),
    )
    .await
    .unwrap_err();
    assert_eq!(e.code, ErrorCode::StaleRevision);
    outcome_of(
        &f,
        schedule_command(
            ScheduleAction::SetPaused {
                schedule_id: mine,
                paused: true,
            },
            Some(revision),
        ),
    )
    .await
    .unwrap();
    assert!(detail(&f, mine).schedule.paused);
    // A delete that saw the schedule before it was paused is refused.
    let e = outcome_of(
        &f,
        schedule_command(ScheduleAction::Delete { schedule_id: mine }, Some(revision)),
    )
    .await
    .unwrap_err();
    assert_eq!(e.code, ErrorCode::StaleRevision);
    // Schedules' own buttons send no revision and work as before.
    outcome_of(
        &f,
        schedule_command(ScheduleAction::Delete { schedule_id: mine }, None),
    )
    .await
    .unwrap();
    f.close().await;
}

#[tokio::test]
async fn only_a_chats_turn_reads_or_suggests_schedules() {
    let f = Fixture::new().await;
    let project = super::schedules_tests::ready(&f).await;

    // A scheduled run may propose work, but never a schedule.
    let id = save(&f, &Caller::local_owner(), draft(project, "0 8 * * *"))
        .await
        .unwrap();
    let (task, run) = super::schedules_tests::run_now(&f, id).await;
    let task: Task = f.hub.read(|r| r.require("task", task)).unwrap();
    for call in [
        WorkCall::Schedules,
        schedule(serde_json::json!({"action":"new","template":"project-briefing"})),
    ] {
        let e = f.hub.work_request(run, &task, call).await.unwrap_err();
        assert_eq!(e.code, ErrorCode::PermissionDenied);
        assert_eq!(e.message, crate::chat_schedules::NOT_AVAILABLE);
    }
    f.hub.finish_run(run, RunState::Completed, None).unwrap();

    // Nor may an ordinary task.
    let (chat, run) = chat(&f, project).await;
    let mut ordinary: Task = f.hub.read(|r| r.require("task", chat)).unwrap();
    ordinary.conversation = false;
    for call in [
        WorkCall::Schedules,
        schedule(serde_json::json!({"action":"new","template":"project-briefing"})),
    ] {
        let e = f.hub.work_request(run, &ordinary, call).await.unwrap_err();
        assert_eq!(e.code, ErrorCode::PermissionDenied);
    }
    f.close().await;
}

#[tokio::test]
async fn only_a_turn_the_person_started_suggests_and_home_gets_no_project_templates() {
    let f = Fixture::new().await;
    let project = f.project().await;

    // A turn Ophio started itself, a wake-up say, doesn't suggest.
    let (chat_id, run) = chat(&f, project).await;
    f.hub
        .write(|tx| tx.delete(crate::proposals::PERSON_TURN, run))
        .unwrap();
    for call in [
        WorkCall::Schedules,
        schedule(serde_json::json!({"action":"new","template":"project-briefing"})),
    ] {
        let e = suggest(&f, chat_id, run, call).await.unwrap_err();
        assert_eq!(e.code, ErrorCode::PermissionDenied);
        assert_eq!(e.message, crate::chat_schedules::NOT_ASKED);
    }
    finish(&f, run);

    // In Home, a template that needs one project is refused; one for the
    // whole computer, or instructions for Home itself, are not.
    let (chat_id, run) = chat(&f, project).await;
    f.hub
        .write(|tx| {
            let mut p: Project = tx.read().require("project", project)?;
            p.home = true;
            tx.put("project", project, &p)
        })
        .unwrap();
    let e = suggest(
        &f,
        chat_id,
        run,
        schedule(serde_json::json!({"action":"new","template":"project-briefing"})),
    )
    .await
    .unwrap_err();
    assert!(e.message.contains("this chat is in Home"), "{}", e.message);
    suggest(
        &f,
        chat_id,
        run,
        schedule(serde_json::json!({"action":"new","template":"health-check"})),
    )
    .await
    .unwrap();
    f.close().await;
}
