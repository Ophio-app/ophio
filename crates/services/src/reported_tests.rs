// SPDX-License-Identifier: Apache-2.0
//! An agent ends its turn with what it came to, and Øphio keeps that on the
//! run, out of the summary the person reads, and in the notification.
use super::*;
use crate::reported::{headline, take};

fn ended(run: &Run) -> Option<String> {
    crate::reported::ended(run, &str::to_owned)
}

fn read(block: &str) -> Option<RunReport> {
    crate::reported::read(block, &str::to_owned)
}

fn run(f: &Fixture, id: RunId) -> Run {
    f.hub.read(|r| r.require("run", id)).unwrap()
}

async fn until(what: &str, mut done: impl FnMut() -> bool) {
    let mut more = waiting();
    while !done() {
        assert!(more(), "{what}");
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
}

fn outcome(summary: &str) -> RunOutcome {
    RunOutcome {
        summary: Some(summary.into()),
        changed_files: vec![],
        checks: vec![],
        still_active: vec![],
        unknowns: vec![],
        usage: None,
        report: None,
        verification: None,
        struggle: None,
    }
}

/// A Work run that says `last` and ends with `summary`.
async fn ends_saying(f: &Fixture, last: &str, summary: &str) -> (TaskId, RunId) {
    let project = f.project().await;
    let (task_id, _) = f
        .task(
            project,
            TaskPlacement::StartNow,
            &Caller::local_owner(),
            false,
        )
        .await;
    let run_id = run_started(f, task_id).await;
    f.harness
        .emit(
            run_id,
            ports::HarnessEvent::AgentMessage {
                message_key: "last".into(),
                text: last.into(),
            },
        )
        .await;
    f.harness
        .emit(
            run_id,
            ports::HarnessEvent::Exited {
                exit: ports::RunExit::Completed,
                outcome: Some(outcome(summary)),
            },
        )
        .await;
    until("the run ended", || run(f, run_id).state.is_terminal()).await;
    (task_id, run_id)
}

fn completed_body(f: &Fixture, run_id: RunId) -> Option<String> {
    f.hub
        .read(|r| r.list::<AttentionItem>("attention"))
        .unwrap()
        .into_iter()
        .find(|a| a.run_id == Some(run_id) && a.kind == AttentionKind::Completed)
        .expect("its end was raised")
        .body
}

const ASKS: &str = "Fixed the export.\n\n```ophio-outcome\n{\"status\":\"needs_you\",\"questions\":[\"Should the old export stay?\"]}\n```";

#[tokio::test]
async fn a_run_s_report_is_kept_and_taken_out_of_what_the_person_reads() {
    let f = Fixture::new().await;
    let (_, run_id) = ends_saying(&f, ASKS, ASKS).await;
    let outcome = run(&f, run_id).outcome.unwrap();
    assert_eq!(outcome.summary.as_deref(), Some("Fixed the export."));
    let report = outcome.report.unwrap();
    assert_eq!(report.status, ReportStatus::NeedsYou);
    assert_eq!(report.questions, ["Should the old export stay?"]);
    assert_eq!(
        completed_body(&f, run_id).as_deref(),
        Some("It needs you: Should the old export stay?")
    );
    f.close().await;
}

/// The agent is told to end its turn once it asks beside a page, so it may
/// call the turn done. The person is told all the same.
#[tokio::test]
async fn a_question_asked_beside_a_page_needs_the_person_though_the_turn_is_called_done() {
    use super::shown::{bound, person};
    let ask = |question: &str, options: &[&str], multi_select: bool| ApprovalQuestion {
        id: None,
        header: None,
        question: question.into(),
        options: (options.iter())
            .map(|label| ApprovalQuestionOption {
                label: (*label).into(),
                description: None,
            })
            .collect(),
        multi_select,
        secret: false,
    };
    let page = |port: u16, questions: Vec<ApprovalQuestion>| ports::bridge::PersonCall::Preview {
        url: format!("http://127.0.0.1:{port}/"),
        label: None,
        note: None,
        start: None,
        questions,
    };
    let ends = async |f: &Fixture, run_id: RunId, said: &str| {
        f.harness
            .emit(
                run_id,
                ports::HarnessEvent::Exited {
                    exit: ports::RunExit::Completed,
                    outcome: Some(outcome(said)),
                },
            )
            .await;
        until("the run ended", || run(f, run_id).state.is_terminal()).await;
        run(f, run_id).outcome.unwrap().report.unwrap()
    };

    let f = Fixture::new().await;
    let (_, run_id, binding) = bound(&f).await;
    let first = vec![ask("An older question?", &["Yes", "No"], false)];
    let again = vec![
        ask(
            "Where should the Pay button sit?",
            &["Top", "Bottom"],
            false,
        ),
        ask("Which cards stay?", &["Visa", "Amex"], true),
    ];
    // Shown again, the page asks what it was last shown with.
    for call in [page(5173, first), page(5173, again), page(8080, vec![])] {
        person(&f, &binding, call).await.unwrap();
    }
    let done =
        "Built the page.\n\n```ophio-outcome\n{\"status\":\"done\",\"remaining\":[\"Tidy\"]}\n```";
    let report = ends(&f, run_id, done).await;
    assert_eq!(report.status, ReportStatus::NeedsYou);
    assert_eq!(
        report.questions,
        [
            "Where should the Pay button sit?",
            "Which cards stay? Any of these: Visa, Amex."
        ]
    );
    assert_eq!(report.question_options[0].options, ["Top", "Bottom"]);
    assert!(report.question_options[1].options.is_empty());
    assert_eq!(report.remaining, ["Tidy"]);
    assert_eq!(
        completed_body(&f, run_id).as_deref(),
        Some("It needs you: Where should the Pay button sit? (and 1 more)")
    );
    f.close().await;

    // What its report asks comes first and is asked once; what only the page
    // asks is still told.
    let f = Fixture::new().await;
    let (_, run_id, binding) = bound(&f).await;
    let asked = vec![
        ask("Does the old export need to stay?", &["Yes", "No"], false),
        ask("Which color is the button?", &["Blue", "Green"], false),
        // Another question, though it is about the same thing.
        ask("Animate the old export?", &["Yes", "No"], false),
    ];
    person(&f, &binding, page(5173, asked)).await.unwrap();
    let report = ends(&f, run_id, ASKS).await;
    assert_eq!(
        report.questions,
        [
            "Should the old export stay?",
            "Which color is the button?",
            "Animate the old export?"
        ]
    );
    assert!(report.question_options[0].options.is_empty());
    assert_eq!(report.question_options[1].options, ["Blue", "Green"]);
    f.close().await;
}

#[tokio::test]
async fn a_turn_called_done_with_a_failed_check_or_work_left_is_finished_needing_a_look() {
    let f = Fixture::new().await;
    let said =
        "Fixed the export.\n\n```ophio-outcome\n{\"status\":\"done\",\"new_work\":[\"Tidy\"]}\n```";
    let (_, run_id) = ends_saying(&f, said, said).await;
    let done = run(&f, run_id);
    assert_eq!(
        ended(&done).as_deref(),
        Some("Done. It suggests new work: Tidy")
    );
    let mut failed = done.clone();
    let outcome = failed.outcome.as_mut().unwrap();
    outcome.checks.push(CheckResult {
        name: "unit tests".into(),
        command: Some("cargo test".into()),
        status: CheckStatus::Failed,
        detail: None,
        provenance: Provenance::Observed,
        exit_code: Some(101),
        output: None,
        after_last_change: None,
    });
    outcome.unknowns.push("Whether the deploy took".into());
    assert_eq!(
        ended(&failed).as_deref(),
        Some(
            "Finished, needs a look: 1 check failed, something it did couldn’t be confirmed. It suggests new work: Tidy"
        )
    );
    let mut helping = done.clone();
    helping.children.push(
        serde_json::from_value(serde_json::json!({
            "child_id": ChildId::new(), "native_ref": null, "label": "Check the layout",
            "state": "active", "started_at": 1, "ended_at": null, "provenance": "native",
        }))
        .unwrap(),
    );
    let outcome = helping.outcome.as_mut().unwrap();
    outcome.still_active.push("The layout review".into());
    outcome.report = None;
    assert_eq!(
        ended(&helping).as_deref(),
        Some(
            "Finished, needs a look: 1 helper is still running, something it started is still running."
        )
    );
    // What it needs from the person still leads.
    let mut asks = failed.clone();
    asks.outcome.as_mut().unwrap().report =
        Some(read(r#"{"status":"needs_you","questions":["A?"]}"#).unwrap());
    assert_eq!(ended(&asks).as_deref(), Some("It needs you: A?"));
    f.close().await;
}

#[tokio::test]
async fn a_summary_cut_short_of_the_report_finds_it_in_the_last_message() {
    let f = Fixture::new().await;
    let (_, run_id) = ends_saying(&f, ASKS, "Fixed the export.").await;
    let outcome = run(&f, run_id).outcome.unwrap();
    assert_eq!(outcome.summary.as_deref(), Some("Fixed the export."));
    assert_eq!(outcome.report.unwrap().status, ReportStatus::NeedsYou);
    f.close().await;
}

#[tokio::test]
async fn what_a_review_reports_to_ophio_is_taken_out_of_the_summary_too() {
    let f = Fixture::new().await;
    let said = "Nothing worth filing.\n\n```ophio-findings\n[]\n```\n\n```ophio-outcome\n{\"status\":\"done\"}\n```";
    let (task, run_id) = ends_saying(&f, said, said).await;
    let outcome = run(&f, run_id).outcome.unwrap();
    assert_eq!(outcome.summary.as_deref(), Some("Nothing worth filing."));
    assert_eq!(outcome.report.unwrap().status, ReportStatus::Done);
    // Ophio still reads the findings from what it said.
    let told = f
        .hub
        .read(|r| crate::asking::last_message(r, task, run_id))
        .unwrap()
        .unwrap();
    assert!(told.contains("```ophio-findings\n[]\n```"), "{told}");
    f.close().await;
}

#[tokio::test]
async fn a_run_that_says_nothing_of_its_outcome_keeps_its_summary() {
    let f = Fixture::new().await;
    let (_, run_id) = ends_saying(&f, "All done.", "All done.").await;
    let outcome = run(&f, run_id).outcome.unwrap();
    assert_eq!(outcome.summary.as_deref(), Some("All done."));
    assert!(outcome.report.is_none());
    assert_eq!(completed_body(&f, run_id).as_deref(), Some("All done."));
    f.close().await;
}

#[test]
fn only_a_block_of_its_own_is_taken() {
    let (rest, block) = take("Done.\n\n```ophio-outcome json\n{\"status\":\"done\"}\n```\n");
    assert_eq!(rest, "Done.");
    assert_eq!(block.as_deref(), Some("{\"status\":\"done\"}"));
    // One quoted inside another block is part of that block.
    let quoted = "Use this:\n````md\n```ophio-outcome\n{}\n```\n````";
    assert_eq!(take(quoted), (quoted.to_owned(), None));
    // A mention in passing isn't a block.
    let mention = "It ends with ```ophio-outcome blocks.";
    assert_eq!(take(mention), (mention.to_owned(), None));
    // The last one counts; one left open runs to the end.
    let (rest, block) = take(
        "A\n```ophio-outcome\n{\"status\":\"done\"}\n```\nB\n```ophio-outcome\n{\"status\":\"unfinished\"}",
    );
    assert_eq!(rest, "A\nB");
    assert_eq!(block.as_deref(), Some("{\"status\":\"unfinished\"}"));
}

#[test]
fn a_report_is_read_leniently_and_kept_small() {
    let report = read(
        r##"{"status": "Needs You", "questions": ["Which branch?", {"text": "Sign in to GitHub"}],
            "actions": ["Sign in to GitHub", "Approve the deploy"], "remaining": ["  "],
            "new_work": ["Tidy the README", {"title": "Plan the export", "mode": "plan", "issue": "#12"},
                         {"brief": "Find out why"}, {"title": " "}, 5]}"##,
    )
    .unwrap();
    assert_eq!(report.status, ReportStatus::NeedsYou);
    assert_eq!(
        report.questions,
        ["Which branch?", "Sign in to GitHub", "Approve the deploy"]
    );
    assert!(report.remaining.is_empty());
    let work: Vec<_> = (report.new_work.iter())
        .map(|w| (w.title.as_str(), w.brief.as_str(), w.mode, w.issue))
        .collect();
    assert_eq!(
        work,
        [
            ("Tidy the README", "Tidy the README", TaskMode::Work, None),
            (
                "Plan the export",
                "Plan the export",
                TaskMode::Plan,
                Some(12)
            ),
            ("Find out why", "Find out why", TaskMode::Work, None),
        ]
    );
    for status in ["completed", "finished", "done"] {
        let block = format!("{{\"status\":\"{status}\"}}");
        assert_eq!(read(&block).unwrap().status, ReportStatus::Done);
    }
    assert_eq!(
        read(r#"{"status":"in progress"}"#).unwrap().status,
        ReportStatus::Unfinished
    );
    assert!(read(r#"{"status":"great"}"#).is_none());
    assert!(read(r#"["done"]"#).is_none());
    assert!(read("not json").is_none());
    let many: Vec<String> = (0..20).map(|i| format!("\"q{i}\"")).collect();
    let long = "x".repeat(2000);
    let report = read(&format!(
        "{{\"status\":\"unfinished\",\"remaining\":[{}],\"questions\":[\"{long}\"]}}",
        many.join(",")
    ))
    .unwrap();
    assert_eq!(report.remaining.len(), 8);
    assert!(report.questions[0].chars().count() <= 601);
}

#[test]
fn the_notification_says_what_the_person_is_needed_for() {
    let report = |block: &str| read(block).unwrap();
    assert_eq!(
        headline(&report(r#"{"status":"needs_you","questions":["A?","B?"]}"#)).as_deref(),
        Some("It needs you: A? (and 1 more)")
    );
    assert_eq!(
        headline(&report(
            r#"{"status":"unfinished","remaining":["The tests"]}"#
        ))
        .as_deref(),
        Some("Not finished. Left: The tests")
    );
    assert_eq!(
        headline(&report(r#"{"status":"done","new_work":["Tidy","Plan"]}"#)).as_deref(),
        Some("Done. It suggests 2 new tasks.")
    );
    assert_eq!(headline(&report(r#"{"status":"done"}"#)), None);
}

fn changed(path: &str) -> ChangedFile {
    ChangedFile {
        path: path.into(),
        change: FileChange::Modified,
        added: None,
        removed: None,
        diff: None,
        provenance: Some(Provenance::Native),
    }
}

/// Continues `task_id` with a run that ends with `outcome`.
async fn next_run_ends(f: &Fixture, task_id: TaskId, outcome: RunOutcome) -> RunId {
    let revision = f
        .hub
        .read(|r| r.require::<Task>("task", task_id))
        .unwrap()
        .revision;
    let receipt = f
        .hub
        .submit(
            &Caller::local_owner(),
            edit(
                Command::ResumeTask {
                    observed_reply: None,
                    harness: None,
                    task_id,
                    text: Some("It still breaks on an empty file.".into()),
                    bundle: None,
                    mode: None,
                    carried_plan: None,
                    read_only: false,
                    model: None,
                    effort: None,
                },
                revision,
            ),
        )
        .await;
    assert_eq!(receipt.status, ReceiptStatus::Accepted, "{receipt:?}");
    let run_id = run_started(f, task_id).await;
    f.harness
        .emit(
            run_id,
            ports::HarnessEvent::Exited {
                exit: ports::RunExit::Completed,
                outcome: Some(outcome),
            },
        )
        .await;
    until("the next run ended", || run(f, run_id).state.is_terminal()).await;
    run_id
}

#[tokio::test]
async fn a_run_called_done_whose_next_run_changed_files_needed_a_follow_up() {
    let f = Fixture::new().await;
    let done = "Fixed the export.\n\n```ophio-outcome\n{\"status\":\"done\"}\n```";
    let (task_id, first) = ends_saying(&f, done, done).await;
    assert_eq!(run(&f, first).follow_up, None);
    let mut fixed = outcome("Fixed it again.");
    fixed.changed_files.push(changed("src/export.rs"));
    let second = next_run_ends(&f, task_id, fixed).await;
    let follow_up = run(&f, first).follow_up.expect("it needed a follow-up");
    assert_eq!(follow_up.run_id, second);
    assert_eq!(follow_up.reason, FollowUpReason::ChangedFiles);
    // The second run's own record is untouched until a third run says otherwise.
    assert_eq!(run(&f, second).follow_up, None);
    // A third run that only looks changes nothing about the second.
    let third = next_run_ends(&f, task_id, outcome("Looked again.")).await;
    assert_eq!(run(&f, second).follow_up, None);
    assert_eq!(run(&f, third).follow_up, None);
    f.close().await;
}

#[tokio::test]
async fn a_check_failing_before_the_next_run_changed_anything_marks_the_done_run() {
    let f = Fixture::new().await;
    let (task_id, first) = ends_saying(&f, "Done.", "Done.").await;
    let mut retested = outcome("The tests fail.");
    retested.verification = Some(RunVerification {
        status: VerificationStatus::Failed,
        passed: 0,
        failed: 1,
        unknown: 0,
        failed_not_rerun: 0,
        failed_before_changes: true,
        incomplete: None,
    });
    next_run_ends(&f, task_id, retested).await;
    assert_eq!(
        run(&f, first).follow_up.map(|f| f.reason),
        Some(FollowUpReason::CheckFailed)
    );
    f.close().await;
}

#[tokio::test]
async fn a_run_that_left_work_expects_the_next_one_to_change_files() {
    let f = Fixture::new().await;
    let said = "Half done.\n\n```ophio-outcome\n{\"status\":\"unfinished\",\"remaining\":[\"Import\"]}\n```";
    let (task_id, first) = ends_saying(&f, said, said).await;
    let mut carried_on = outcome("Did the import.");
    carried_on.changed_files.push(changed("src/import.rs"));
    next_run_ends(&f, task_id, carried_on).await;
    assert_eq!(run(&f, first).follow_up, None);
    f.close().await;
}

#[tokio::test]
async fn a_gap_in_the_record_is_no_doubt_about_the_work() {
    let f = Fixture::new().await;
    let (_, run_id) = ends_saying(&f, "Fixed.", "Fixed.").await;
    let mut done = run(&f, run_id);
    let unknowns = |run: &mut Run, notes: &[&str]| {
        run.outcome.as_mut().unwrap().unknowns = notes.iter().map(|n| (*n).into()).collect();
    };
    use ports::checks::{GAP_LONG_RESULT, GAP_NO_RESULT, GAP_RECEIPT_FULL};
    unknowns(
        &mut done,
        &[GAP_NO_RESULT, GAP_LONG_RESULT, GAP_RECEIPT_FULL],
    );
    assert!(crate::reported::doubts(&done).is_empty());
    unknowns(&mut done, &[GAP_NO_RESULT, "Whether the deploy took"]);
    assert_eq!(
        crate::reported::doubts(&done),
        ["something it did couldn’t be confirmed"]
    );
    f.close().await;
}

#[tokio::test]
async fn only_checks_that_failed_after_the_last_change_are_doubts() {
    let f = Fixture::new().await;
    let (_, run_id) = ends_saying(&f, "Fixed.", "Fixed.").await;
    let mut fixed = run(&f, run_id);
    let outcome = fixed.outcome.as_mut().unwrap();
    outcome.checks.push(CheckResult {
        name: "Check command".into(),
        command: Some("cargo test".into()),
        status: CheckStatus::Failed,
        detail: Some("Exit status 101".into()),
        provenance: Provenance::Native,
        exit_code: Some(101),
        output: None,
        after_last_change: Some(false),
    });
    // Recorded before verification was kept: every failure counts.
    assert_eq!(crate::reported::doubts(&fixed), ["1 check failed"]);
    fixed.outcome.as_mut().unwrap().verification = Some(RunVerification {
        status: VerificationStatus::Verified,
        passed: 1,
        failed: 0,
        unknown: 0,
        failed_not_rerun: 0,
        failed_before_changes: true,
        incomplete: None,
    });
    assert!(crate::reported::doubts(&fixed).is_empty());
    // A failure never run again is still one.
    let v = fixed
        .outcome
        .as_mut()
        .unwrap()
        .verification
        .as_mut()
        .unwrap();
    v.status = VerificationStatus::NotChecked;
    v.passed = 0;
    v.failed_not_rerun = 1;
    assert_eq!(
        crate::reported::doubts(&fixed),
        ["1 check failed and wasn’t run again"]
    );
    assert_eq!(
        ended(&fixed).as_deref(),
        Some("Finished, needs a look: 1 check failed and wasn’t run again.")
    );
    f.close().await;
}

#[tokio::test]
async fn a_next_run_that_was_stopped_says_nothing_of_the_one_before() {
    let f = Fixture::new().await;
    let (task_id, first) = ends_saying(&f, "Done.", "Done.").await;
    let revision = f
        .hub
        .read(|r| r.require::<Task>("task", task_id))
        .unwrap()
        .revision;
    let receipt = f
        .hub
        .submit(
            &Caller::local_owner(),
            edit(
                Command::ResumeTask {
                    observed_reply: None,
                    harness: None,
                    task_id,
                    text: Some("Run the tests.".into()),
                    bundle: None,
                    mode: None,
                    carried_plan: None,
                    read_only: false,
                    model: None,
                    effort: None,
                },
                revision,
            ),
        )
        .await;
    assert_eq!(receipt.status, ReceiptStatus::Accepted, "{receipt:?}");
    let second = run_started(&f, task_id).await;
    let mut stopped = outcome("Stopped.");
    stopped.changed_files.push(changed("src/export.rs"));
    stopped.verification = Some(RunVerification {
        status: VerificationStatus::Failed,
        passed: 0,
        failed: 1,
        unknown: 0,
        failed_not_rerun: 0,
        failed_before_changes: true,
        incomplete: None,
    });
    f.harness
        .emit(
            second,
            ports::HarnessEvent::Exited {
                exit: ports::RunExit::Interrupted,
                outcome: Some(stopped),
            },
        )
        .await;
    until("the stopped run ended", || {
        run(&f, second).state.is_terminal()
    })
    .await;
    assert_eq!(run(&f, second).state, RunState::Interrupted);
    assert_eq!(run(&f, first).follow_up, None);
    f.close().await;
}

/// What a suggestion needs is read only from the keys that describe the
/// work; anything an agent writes to approve itself or set its own access is
/// ignored.
#[test]
fn a_suggestion_says_what_it_needs_and_nothing_else() {
    use protocol::work_cards::WorkNeeds;
    let report = read(
        r##"{"status": "done", "new_work": [
            {"title": "Find", "mode": "ask", "needs": {"read": ["Garden", "garden", " ", 4], "internet": true}},
            {"title": "Flat", "mode": "ask", "read": "Garden", "local_network": true, "internet": "yes"},
            {"title": "Approved", "approved": true, "access": {"whole_write": true}, "auto_start": true, "launch_policy": "bypass"},
            {"title": "Plain"},
            {"title": "Wide", "mode": "ask", "needs": {"read": ["a","b","c","d","e","f","g","h","i","j"], "whole_computer": true}}
        ]}"##,
    )
    .unwrap();
    let needs: Vec<_> = report.new_work.iter().map(|w| w.needs.clone()).collect();
    assert_eq!(
        needs[0],
        Some(WorkNeeds {
            read: vec!["Garden".into()],
            internet: true,
            ..Default::default()
        })
    );
    // Only `true` turns something on.
    assert_eq!(
        needs[1],
        Some(WorkNeeds {
            read: vec!["Garden".into()],
            local_network: true,
            ..Default::default()
        })
    );
    assert_eq!(
        needs[2], None,
        "an agent can't approve or widen its own work"
    );
    assert_eq!(needs[3], None);
    let wide = needs[4].clone().unwrap();
    assert_eq!(wide.read.len(), 8);
    assert!(wide.whole_computer);
    assert!(report.new_work.iter().all(|w| w.refused.is_none()));
}

#[test]
fn a_plan_can_name_its_project() {
    assert_plan_project(
        r#"{"title": "Plan the work", "mode": "plan", "needs": {"changes": "Garden"}}"#,
        "Garden",
        None,
    );
}

#[test]
fn an_issue_planned_first_can_name_its_project() {
    assert_plan_project(
        r#"{"title": "Plan a fix", "mode": "plan", "issue": 12, "needs": {"changes": "/work/Garden"}}"#,
        "/work/Garden",
        Some(12),
    );
}

fn assert_plan_project(work: &str, project: &str, issue: Option<u64>) {
    let report = read(&format!(r#"{{"status": "done", "new_work": [{work}]}}"#)).unwrap();
    let plan = &report.new_work[0];
    assert_eq!(plan.mode, TaskMode::Plan);
    assert_eq!(plan.issue, issue);
    assert_eq!(
        plan.needs.as_ref().unwrap().changes.as_deref(),
        Some(project)
    );
    assert_eq!(plan.refused, None);
}

/// Combinations no task can honestly be are refused with the reason, so the
/// card can say why and offer Review instead.
#[test]
fn a_suggestion_no_task_can_be_is_refused_with_its_reason() {
    let cases = [
        (
            r#"{"title": "x", "mode": "ask", "issue": 12}"#,
            Some("An issue is fixed or planned, not only asked about."),
        ),
        (
            r#"{"title": "x", "issue": 12, "needs": {"changes": "Garden"}}"#,
            None,
        ),
        (
            r#"{"title": "x", "issue": 12, "needs": {"desktop": true}}"#,
            Some("An issue is fixed in its own project, on its own branch."),
        ),
        (
            r#"{"title": "x", "mode": "plan", "needs": {"changes": "Garden"}}"#,
            None,
        ),
        (
            r#"{"title": "x", "mode": "plan", "needs": {"changes": "Garden", "desktop": true}}"#,
            Some("Work on the desktop is a change, not a question or a plan."),
        ),
        (
            r#"{"title": "x", "mode": "plan", "issue": 12, "needs": {"changes": "Garden", "desktop": true}}"#,
            Some("An issue is fixed in its own project, on its own branch."),
        ),
        (
            r#"{"title": "x", "mode": "ask", "needs": {"desktop": true}}"#,
            Some("Work on the desktop is a change, not a question or a plan."),
        ),
        (
            r#"{"title": "x", "needs": {"changes": "Garden", "whole_computer": true}}"#,
            Some("It asks to change another project and read the whole computer at once."),
        ),
        (
            r#"{"title": "x", "needs": {"changes": "Garden", "desktop": true}}"#,
            Some("Work on the desktop doesn’t change a project."),
        ),
        (r#"{"title": "x", "mode": "plan", "issue": 12}"#, None),
        (
            r#"{"title": "x", "mode": "ask", "needs": {"changes": "/work/Garden"}}"#,
            None,
        ),
        (r#"{"title": "x", "needs": {"changes": "Garden"}}"#, None),
        (r#"{"title": "x", "needs": {"desktop": true}}"#, None),
        (
            r#"{"title": "x", "mode": "ask", "needs": {"whole_computer": true, "internet": true}}"#,
            None,
        ),
    ];
    for (work, reason) in cases {
        let report = read(&format!(r#"{{"status": "done", "new_work": [{work}]}}"#)).unwrap();
        assert_eq!(report.new_work[0].refused.as_deref(), reason, "{work}");
    }
}

#[test]
fn long_instructions_arrive_whole_and_ones_past_the_limit_cannot_start_cut() {
    let last = "Last of all, delete the old table.";
    let whole = format!(
        "{}\n{last}",
        "Move the export to the new table.\n".repeat(400)
    );
    assert!((10_000..crate::reported::MAX_BRIEF).contains(&whole.chars().count()));
    let said = |brief: &str| {
        let block =
            serde_json::json!({"status": "done", "new_work": [{"title": "Move", "brief": brief}]});
        read(&block.to_string()).unwrap().new_work.remove(0)
    };
    let kept = said(&whole);
    assert_eq!(kept.brief, whole);
    assert_eq!(kept.refused, None);

    // Exactly the limit is whole. One more can't be, and says so.
    let most = "é".repeat(crate::reported::MAX_BRIEF);
    assert_eq!(
        (said(&most).brief, said(&most).refused),
        (most.clone(), None)
    );
    let refused = said(&format!("{most}é")).refused.unwrap();
    assert!(
        refused.contains("20,001") && refused.contains("20,000"),
        "{refused}"
    );
}

#[test]
fn suggestions_past_the_most_a_turn_keeps_are_named() {
    let list: Vec<_> = (1..=10)
        .map(|n| serde_json::json!({"title": format!("Part {n}"), "brief": "Do it."}))
        .collect();
    let block =
        serde_json::json!({"status": "done", "remaining": ["Look at the logs"], "new_work": list});
    let report = read(&block.to_string()).unwrap();
    assert_eq!(report.new_work.len(), 8);
    assert_eq!(
        report.remaining,
        [
            "Look at the logs",
            "Suggest the tasks that didn’t fit, since a turn holds 8: Part 9, Part 10."
        ]
    );
}

#[test]
fn scheduled_actions_are_not_questions_and_the_summary_is_bounded_plain_text() {
    let long = "é".repeat(2_000);
    let block = serde_json::json!({
        "status": "needs_you",
        "questions": ["Is this expected?"],
        "actions": ["The old alias still means a request to the person."],
        "scheduled": {
            "headline": "  One\nnew\u{202e} finding  ",
            "findings": ["\u{0000}  ", long, "2", "3", "4", "5", "6"],
            "actions": ["Compared\r\nrevisions"],
            "nothing_new": true,
        },
    });
    let report = read(&block.to_string()).unwrap();
    assert_eq!(
        report.questions,
        [
            "Is this expected?",
            "The old alias still means a request to the person."
        ]
    );
    let summary = report.scheduled.unwrap();
    assert_eq!(summary.headline, "One new finding");
    assert_eq!(summary.findings.len(), 4);
    assert!(summary.findings[0].starts_with('é'));
    assert!(summary.findings[0].chars().count() < 300);
    assert_eq!(summary.actions, ["Compared revisions"]);
    assert!(!summary.nothing_new);
}

#[test]
fn only_an_explicit_successful_report_without_actionable_content_can_say_nothing_new() {
    let valid = serde_json::json!({
        "status": "done",
        "scheduled": {"headline": "Nothing new", "nothing_new": true},
    });
    assert!(
        read(&valid.to_string())
            .unwrap()
            .scheduled
            .unwrap()
            .nothing_new
    );
    for (field, value) in [
        ("status", serde_json::json!("unfinished")),
        ("status", serde_json::json!("needs_you")),
        ("questions", serde_json::json!(["Approve this?"])),
        ("actions", serde_json::json!(["Send the file"])),
        ("remaining", serde_json::json!(["Fix the test"])),
        ("new_work", serde_json::json!(["Fix the test"])),
        (
            "new_work",
            serde_json::json!({"title": "Invalid; do not silently ignore"}),
        ),
    ] {
        let mut block = valid.clone();
        block[field] = value;
        let summary = read(&block.to_string()).unwrap().scheduled.unwrap();
        assert!(!summary.nothing_new, "{block}");
        assert_ne!(summary.headline, "Nothing new", "{block}");
    }
    for (field, value) in [
        ("nothing_new", serde_json::json!("true")),
        ("findings", serde_json::json!(["A changed fact"])),
        ("actions", serde_json::json!(["Made a change"])),
    ] {
        let mut block = valid.clone();
        block["scheduled"][field] = value;
        assert!(
            !read(&block.to_string())
                .unwrap()
                .scheduled
                .unwrap()
                .nothing_new,
            "{block}"
        );
    }
    assert!(
        read(r#"{"status":"done","scheduled":{"headline":"\u0000"}}"#)
            .unwrap()
            .scheduled
            .is_none()
    );
    assert!(read(r#"{"status":"done"}"#).unwrap().scheduled.is_none());
}

#[tokio::test]
async fn an_ordinary_task_cannot_publish_a_scheduled_summary() {
    let f = Fixture::new().await;
    let said = "All clear.\n\n```ophio-outcome\n{\"status\":\"done\",\"scheduled\":{\"headline\":\"Nothing new\",\"nothing_new\":true}}\n```";
    let (_, run_id) = ends_saying(&f, said, said).await;
    let outcome = run(&f, run_id).outcome.unwrap();
    assert_eq!(outcome.summary.as_deref(), Some("All clear."));
    assert!(outcome.report.unwrap().scheduled.is_none());
    f.close().await;
}

fn registered(name: &str, host_path: &str) -> Project {
    Project {
        project_id: ProjectId::new(),
        name: name.into(),
        host_path: host_path.into(),
        default_harness: None,
        default_model: None,
        default_effort: None,
        chat_access: None,
        auto_start: None,
        active_writer: None,
        vcs: None,
        stage: None,
        created_at: time::Timestamp::now(),
        one_off: false,
        home: false,
    }
}

/// A suggestion may name the project it runs in, in any mode. Read from the
/// turn's report, the name is checked against this computer's projects: one
/// it doesn't have, or one more than a project answers to, can't start as
/// written and says why. It never falls back to the chat's own project.
#[test]
fn a_suggestion_runs_in_the_project_it_names_and_only_one_this_computer_has() {
    let own = registered("sample-library", "/work/sample-library");
    let mut one_off = registered("scratch", "/work/scratch");
    one_off.one_off = true;
    let projects = vec![
        own.clone(),
        registered("example-viewer", "/work/example-viewer"),
        registered("Notes", "/work/notes-a"),
        registered("notes", "/work/notes-b"),
        one_off,
    ];
    const UNKNOWN: &str = "It names a project this computer doesn’t have: ";
    let cases: [(&str, Option<&str>, Option<String>); 13] = [
        (r#""mode": "plan""#, None, None),
        (r#""mode": "plan", "project": "example-viewer""#, Some("example-viewer"), None),
        (r#""mode": "plan", "project": "Example-Viewer""#, Some("Example-Viewer"), None),
        (r#""mode": "ask", "project": "/work/example-viewer/""#, Some("/work/example-viewer/"), None),
        // As agents were once asked to write it.
        (r#""needs": {"changes": "example-viewer"}"#, Some("example-viewer"), None),
        (r#""project": "example-viewer", "needs": {"changes": "EXAMPLE-VIEWER"}"#, Some("example-viewer"), None),
        (
            r#""project": "example-viewer", "needs": {"changes": "sample-library"}"#,
            Some("example-viewer"),
            Some("It names two different projects to run in, example-viewer and sample-library.".into()),
        ),
        (r#""mode": "plan", "project": "example-vewer""#, Some("example-vewer"), Some(format!("{UNKNOWN}example-vewer."))),
        (r#""project": "/work/example-viewer/src""#, Some("/work/example-viewer/src"), Some(format!("{UNKNOWN}/work/example-viewer/src."))),
        (
            r#""project": "notes""#,
            Some("notes"),
            Some("More than one project on this computer answers to notes, so it can’t tell where this would run.".into()),
        ),
        // A one-off folder is never another chat's destination.
        (r#""project": "scratch""#, Some("scratch"), Some(format!("{UNKNOWN}scratch."))),
        // Naming its own project is naming none.
        (r#""project": "Sample-Library""#, None, None),
        // Nor is it "another project" when it reads the whole computer.
        (r#""project": "/work/sample-library", "needs": {"whole_computer": true}"#, None, None),
    ];
    for (fields, changes, refused) in cases {
        let block = format!(
            r#"{{"status": "done", "new_work": [{{"title": "Show progress while a file loads", {fields}}}]}}"#
        );
        let mut w = read(&block).unwrap().new_work.remove(0);
        crate::reported::place(&mut w, own.project_id, &projects);
        assert_eq!(
            w.needs.as_ref().and_then(|n| n.changes.as_deref()),
            changes,
            "{fields}"
        );
        assert_eq!(w.refused, refused, "{fields}");
    }
    // Naming its own project and nothing else leaves it needing nothing.
    let mut own_only =
        read(r#"{"status": "done", "new_work": [{"title": "x", "project": "sample-library"}]}"#)
            .unwrap()
            .new_work
            .remove(0);
    crate::reported::place(&mut own_only, own.project_id, &projects);
    assert_eq!(own_only.needs, None);
    // A chat in a one-off folder may name its own.
    let scratch = projects[4].project_id;
    let mut here =
        read(r#"{"status": "done", "new_work": [{"title": "x", "project": "/work/scratch"}]}"#)
            .unwrap()
            .new_work
            .remove(0);
    crate::reported::place(&mut here, scratch, &projects);
    assert_eq!((here.needs, here.refused), (None, None));
    // Fixing every issue and schedules are Ophio's own, in the chat's project.
    for all_issues in [true, false] {
        let mut w =
            read(r#"{"status": "done", "new_work": [{"title": "x", "project": "nowhere"}]}"#)
                .unwrap()
                .new_work
                .remove(0);
        w.all_issues = all_issues;
        if !all_issues {
            w.schedule = Some(protocol::schedules::ScheduleSuggestion::Pause {
                schedule_id: protocol::ScheduleId::new(),
                name: "Briefing".into(),
                revision: 1,
                when: "Mondays".into(),
            });
        }
        crate::reported::place(&mut w, own.project_id, &projects);
        assert_eq!(w.refused, None);
    }
}

/// The report a turn ends with names the project each suggestion runs in
/// as this computer knows it, before any phone draws its card.
#[tokio::test]
async fn a_turns_report_checks_each_suggestions_project_when_it_is_kept() {
    let f = Fixture::new().await;
    let folder = format!("{}-example-viewer", f.project_dir().to_string_lossy());
    std::fs::create_dir_all(&folder).unwrap();
    let added = f
        .hub
        .submit(
            &Caller::local_owner(),
            CommandEnvelope::new(Command::AddProject {
                host_path: folder,
                name: Some("example-viewer".into()),
            }),
        )
        .await;
    assert!(added.error.is_none(), "{added:?}");
    let said = "Planned it.\n\n```ophio-outcome\n{\"status\":\"done\",\"new_work\":[\
        {\"title\":\"Example viewer: show progress while a file is loading\",\"brief\":\"Plan it.\",\"mode\":\"plan\",\"project\":\"example-viewer\",\"needs\":{\"read\":[\"Test\"]}},\
        {\"title\":\"Lost\",\"mode\":\"plan\",\"project\":\"example-vewer\"},\
        {\"title\":\"Here\",\"project\":\"Test\"}]}\n```";
    let (_, run_id) = ends_saying(&f, said, said).await;
    let work = run(&f, run_id).outcome.unwrap().report.unwrap().new_work;
    let changes = |i: usize| work[i].needs.as_ref().and_then(|n| n.changes.clone());
    assert_eq!(changes(0).as_deref(), Some("example-viewer"));
    assert_eq!(work[0].refused, None);
    assert_eq!(
        work[1].refused.as_deref(),
        Some("It names a project this computer doesn’t have: example-vewer.")
    );
    assert_eq!((changes(2), &work[2].refused), (None, &None));
    f.close().await;
}
#[test]
fn suggested_answers_stay_with_their_question_and_bad_choices_lose_only_the_choices() {
    let report = read(&serde_json::json!({
        "status":"needs_you", "questions": [
            "First?", null, {"ask":" ", "options":["A", "B"]},
            {"ask":" Keep it? ", "options":["  Keep it", "Keep it ", false, "Remove it", "  "], "pick":" Remove it "},
            {"ask":"Which one?", "options":["One", "Two", "Three", "Four", "Five"], "pick":"Five"},
            {"ask":"Anything else?", "options":["Same", "Same"], "pick":"Same"},
            {"ask":"Where?", "options":true},
            {"ask":"How long?", "options":["é".repeat(300), "Short\n answer"], "pick":"Short answer"}
        ], "actions": ["First?", "Sign in"]
    }).to_string()).unwrap();
    assert_eq!(
        report.questions,
        [
            "First?",
            "Keep it?",
            "Which one?",
            "Anything else?",
            "Where?",
            "How long?",
            "Sign in"
        ]
    );
    let choices = report.question_options;
    assert_eq!(choices.len(), report.questions.len());
    for i in [0, 3, 4, 6] {
        assert!(choices[i].options.is_empty());
        assert!(choices[i].pick.is_none());
    }
    assert_eq!(choices[1].options, ["Keep it", "Remove it"]);
    assert_eq!(choices[1].pick, Some(1));
    assert_eq!(choices[2].options, ["One", "Two", "Three", "Four"]);
    assert_eq!(choices[2].pick, None);
    assert_eq!(choices[5].options[0].chars().count(), 241);
    assert_eq!(choices[5].options[1], "Short answer");
    assert_eq!(choices[5].pick, Some(1));
    let plain =
        read(r#"{"status":"needs_you","questions":["One?",{"ask":"Two?","options":["A"]}]}"#)
            .unwrap();
    assert_eq!(plain.questions, ["One?", "Two?"]);
    assert!(plain.question_options.is_empty());
}

#[test]
fn options_mask_decoded_words_and_a_pick_must_match_more_than_its_prefix() {
    let report = crate::reported::read(
        r#"{"status":"needs_you","questions":[{"ask":"Show?","options":["Use h\u0069dden", "No"],"pick":"No"}]}"#,
        &|text| text.replace("hidden", "[removed]"),
    ).unwrap();
    assert_eq!(report.question_options[0].options, ["Use [removed]", "No"]);
    let report = crate::reported::read(
        r#"{"status":"done","new_work":[{"title":"Use h\u0069dden","brief":"Say h\u0069dden."},"Just h\u0069dden"]}"#,
        &|text| text.replace("hidden", "[removed]"),
    )
    .unwrap();
    let words = |w: &protocol::model::NewWork| (w.title.clone(), w.brief.clone());
    assert_eq!(
        report.new_work.iter().map(words).collect::<Vec<_>>(),
        [
            ("Use [removed]".to_owned(), "Say [removed].".to_owned()),
            ("Just [removed]".to_owned(), "Just [removed]".to_owned())
        ]
    );
    let prefix = "a".repeat(250);
    let report = read(&serde_json::json!({
        "status":"needs_you", "questions":[{"ask":"Which?", "options":[format!("{prefix} one"),"Other"], "pick":format!("{prefix} two")}]
    }).to_string()).unwrap();
    assert_eq!(report.question_options[0].pick, None);
}

#[tokio::test]
async fn a_simple_completion_notice_has_at_most_two_plain_sentences() {
    let f = Fixture::new().await;
    let said = "**Done.** The [export](https://example.test) works. I checked twice.\n```ophio-outcome\n{\"status\":\"done\"}\n```";
    let (_, id) = ends_saying(&f, said, said).await;
    assert_eq!(
        completed_body(&f, id).as_deref(),
        Some("Done. The export works.")
    );
    let mut done = run(&f, id);
    assert_eq!(ended(&done), completed_body(&f, id));
    done.outcome.as_mut().unwrap().summary = Some("é".repeat(170));
    assert_eq!(ended(&done).unwrap().chars().count(), 160);
    done.outcome.as_mut().unwrap().summary = None;
    assert_eq!(ended(&done), None);
    f.close().await;
}

#[tokio::test]
async fn a_notice_masks_words_reassembled_from_markdown() {
    let f = Fixture::with(|b| b.accounts(Arc::new(super::accounts_tests::FakeAccounts::default())))
        .await;
    let said = "I checked gh&#112;_synthetic0123456789 today.";
    let (_, id) = ends_saying(&f, said, said).await;
    let body = completed_body(&f, id).unwrap();
    assert!(!body.contains("synthetic0123456789"));
    assert!(body.contains(ports::accounts::MASK));
    f.close().await;
}
