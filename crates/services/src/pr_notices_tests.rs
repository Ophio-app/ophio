// SPDX-License-Identifier: Apache-2.0
//! One pull request asks the person for one thing at a time, says so as soon
//! as it is known, and stops asking once it no longer applies.
use super::github_after_tests::{PASSED, checking_7, checks_of_7};
use super::*;
use crate::github_access::UNTRUSTED;
use crate::github_watch::{DECIDING, Deciding, deciding_key};
use crate::pr_notices::SIX_HOURS;
use protocol::notifications::AlertTopic;

/// Settings under which Øphio merges by itself, as far as it may.
fn through() -> GithubSettings {
    GithubSettings {
        mode: GithubMode::ThroughMerge,
        ..Default::default()
    }
}

/// `task` read something written outside the project.
fn read_outside(r: &Repo, task: TaskId) {
    (r.f.hub.write(|tx| tx.put(UNTRUSTED, task, &true))).unwrap();
}

/// What waits for the person now, on any task.
fn open(r: &Repo) -> Vec<AttentionItem> {
    let mut open: Vec<AttentionItem> = (r.f.hub.read(|x| x.unresolved_attention())).unwrap();
    open.retain(|a| a.kind != AttentionKind::Completed);
    open.sort_by_key(|a| a.created_at);
    open
}

/// The one thing that waits for the person now, by its title and words.
fn only(r: &Repo) -> (TaskId, String, String) {
    let open = open(r);
    let [item] = &open[..] else {
        panic!("{open:#?}")
    };
    (
        item.task_id.unwrap(),
        item.title.clone(),
        item.body.clone().unwrap(),
    )
}

fn stage(r: &Repo, task: TaskId) -> Option<PrStage> {
    r.get(task).github.unwrap().stage
}

async fn later(r: &Repo, by: Duration) {
    r.f.clock.advance(by);
    r.f.hub.watch_prs().await.unwrap();
}

const WATCHED: Duration = Duration::from_secs(11 * 60);

/// A notice as versions before this one raised about a check's report.
fn reported_before(r: &Repo, check: TaskId) -> AttentionId {
    let item = crate::github_watch::headline_item(
        check,
        AttentionKind::WaitingForYou,
        AlertTopic::Issues,
        "Review the agent's report",
        Some("It read something from outside the project.".into()),
        r.f.hub.inner.clock.now(),
    );
    let id = item.attention_id;
    (r.f.hub
        .write(|tx| crate::github_watch::raise_item(tx, item)))
    .unwrap();
    id
}

/// Started again on the same data.
async fn reopened(r: Repo) -> Repo {
    let Repo { f, gh, project_id } = r;
    let port = gh.clone();
    let f = f.reopened(move |b| b.github(port)).await;
    Repo { f, gh, project_id }
}

#[tokio::test]
async fn a_check_that_read_outside_content_says_so_at_once_and_merges_nothing() {
    for (said, tells) in [
        (PASSED, "nothing to fix"),
        (
            "```ophio-review\n[{\"title\": \"Lost\"}]\n```",
            "found a problem",
        ),
        ("I looked at it.", "merging finished."),
    ] {
        let (r, task, check, run) = checking_7(through()).await;
        read_outside(&r, check.task_id);
        r.ends(check.task_id, run, Some(said)).await;
        // One item, on the pull request, right away.
        let (on, title, body) = only(&r);
        assert_eq!((on, &*title), (task, "PR #7 needs you"), "{said}");
        assert!(body.contains(tells), "{body}");
        // Told by number alone: what it found may be a stranger's words.
        assert!(!body.contains("Lost"), "{body}");
        let github = r.get(task).github.unwrap();
        assert_eq!(
            (github.stage, github.checked_by),
            (Some(PrStage::Capped), None)
        );
        // Six hours on, nothing more is said, and nothing merged.
        later(&r, Duration::from_secs(7 * 3_600)).await;
        later(&r, WATCHED).await;
        assert_eq!(only(&r).2, body);
        assert!(r.gh.called("PUT /repos/octo/app/pulls/7/merge").is_none());
        assert!(
            (r.gh.called("POST /repos/octo/app/issues/7/comments")).is_none(),
            "{said}"
        );
        r.f.close().await;
    }
}

#[tokio::test]
async fn a_later_check_ends_only_what_a_check_held() {
    for rounds in [false, true] {
        let (r, task, check, run) = checking_7(drafts()).await;
        if rounds {
            r.f.hub.cap(task, 7, "Five rounds.".into()).unwrap();
        }
        read_outside(&r, check.task_id);
        r.ends(check.task_id, run, Some(PASSED)).await;
        assert_eq!(only(&r).0, task);
        // The person has it checked again, and nothing from outside is read.
        r.f.clock.advance(Duration::from_secs(60));
        let (again, again_run) = r.start(GithubLink::Check { number: 7 }, "Check it").await;
        r.ends(again, again_run, Some(PASSED)).await;
        if rounds {
            assert_eq!(only(&r).0, task);
            assert_eq!(stage(&r, task), Some(PrStage::Capped));
        } else {
            assert!(open(&r).is_empty(), "{:#?}", open(&r));
            assert_eq!(stage(&r, task), Some(PrStage::Babysitting));
        }
        r.f.close().await;
    }
}

#[tokio::test]
async fn a_later_check_that_read_outside_content_replaces_what_was_asked() {
    let (r, task, check, run) = checking_7(through()).await;
    read_outside(&r, check.task_id);
    r.ends(check.task_id, run, Some(PASSED)).await;
    r.f.clock.advance(Duration::from_secs(60));
    let (again, again_run) = r.start(GithubLink::Check { number: 7 }, "Check it").await;
    read_outside(&r, again);
    let two = "```ophio-review\n[{\"title\": \"One\"}, {\"title\": \"Two\"}]\n```";
    r.ends(again, again_run, Some(two)).await;
    let (on, _, body) = only(&r);
    assert_eq!(on, task);
    assert!(body.contains("found 2 problems"), "{body}");
    assert_eq!(stage(&r, task), Some(PrStage::Capped));
    r.f.close().await;
}

#[tokio::test]
async fn a_check_no_task_waits_for_keeps_its_own_notice_until_the_pull_request_closes() {
    let r = repo(true).await;
    r.set(drafts()).await.unwrap();
    r.gh.answer("GET /repos/octo/app/pulls/7", pull(7, "octo/app", "me"));
    let mut checks = Vec::new();
    for _ in 0..2 {
        r.f.clock.advance(Duration::from_secs(60));
        let (check, run) = r.start(GithubLink::Check { number: 7 }, "Check it").await;
        read_outside(&r, check);
        r.ends(check, run, Some(PASSED)).await;
        // A newer check's report replaces the one before.
        assert_eq!(only(&r).0, check);
        checks.push(check);
    }
    // Merged on GitHub: its report is no longer asked about.
    r.gh.query(
        "pr7:pullRequest(number:7){state}",
        json!({ "repository": { "pr7": { "state": "MERGED" } } }),
    );
    later(&r, WATCHED).await;
    assert!(open(&r).is_empty(), "{:#?}", open(&r));
    r.f.close().await;
}

#[tokio::test]
async fn a_new_task_on_the_pull_request_ends_what_the_earlier_one_asked() {
    let (r, task, _, _) = checking_7(drafts()).await;
    r.f.hub.cap(task, 7, "Five rounds.".into()).unwrap();
    assert_eq!(only(&r).0, task);
    r.f.clock.advance(Duration::from_secs(60));
    r.start(GithubLink::Pr { number: 7 }, "Finish it").await;
    assert!(open(&r).is_empty(), "{:#?}", open(&r));
    r.f.close().await;
}

/// The items an earlier version left are put right as Øphio starts.
#[tokio::test]
async fn what_earlier_versions_left_waiting_is_settled_at_the_start() {
    let (r, task, check, run) = checking_7(drafts()).await;
    r.ends(check.task_id, run, Some(PASSED)).await;
    read_outside(&r, check.task_id);
    let report = reported_before(&r, check.task_id);
    // Six hours later, it was said not to have finished.
    r.f.clock.advance(Duration::from_secs(6 * 3_600));
    r.f.hub.cap(task, 7, SIX_HOURS.into()).unwrap();
    let held = open(&r)[0].attention_id;
    // As that version left it: both open.
    (r.f.hub.write(|tx| {
        let mut item: AttentionItem = tx.read().require("attention", report)?;
        item.resolved_at = None;
        tx.put("attention", report, &item)
    }))
    .unwrap();
    assert_eq!(open(&r).len(), 2);
    let r = reopened(r).await;
    let (on, title, body) = only(&r);
    assert_eq!((on, &*title), (task, "PR #7 needs you"));
    assert!(body.contains("found nothing to fix"), "{body}");
    // The same notice, so no phone is told again.
    assert_eq!(open(&r)[0].attention_id, held);
    assert_eq!(r.get(check.task_id).attention_count, 0);
    r.f.close().await;
}

#[tokio::test]
async fn one_still_waiting_for_a_finished_check_is_told_at_the_start() {
    let (r, task, check, run) = checking_7(drafts()).await;
    r.ends(check.task_id, run, Some(PASSED)).await;
    // As the version before left it: the check's report raised by itself,
    // and the pull request waiting for a check that had finished.
    read_outside(&r, check.task_id);
    reported_before(&r, check.task_id);
    let now = r.f.hub.inner.clock.now();
    let deciding = Deciding {
        check: check.task_id,
        run: Some(run),
        at: now,
        fixer: Some(task),
        repo: "octo/app".into(),
    };
    let key = deciding_key(r.project_id, "octo/app", 7);
    (r.f.hub.write(|tx| tx.put(DECIDING, &key, &deciding))).unwrap();
    r.alter(task, |g| {
        g.stage = Some(PrStage::Checking);
        g.checked_by = None;
    });
    let r = reopened(r).await;
    let (on, _, body) = only(&r);
    assert_eq!(on, task);
    assert!(body.contains("found nothing to fix"), "{body}");
    assert_eq!(stage(&r, task), Some(PrStage::Capped));
    r.f.close().await;
}

#[tokio::test]
async fn a_report_nothing_else_tells_stays_after_the_start() {
    let r = repo(true).await;
    r.set(drafts()).await.unwrap();
    r.gh.answer("GET /repos/octo/app/pulls/7", pull(7, "octo/app", "me"));
    let (check, run) = r.start(GithubLink::Check { number: 7 }, "Check it").await;
    read_outside(&r, check);
    r.ends(check, run, Some(PASSED)).await;
    let before = open(&r)[0].attention_id;
    let r = reopened(r).await;
    assert_eq!(open(&r)[0].attention_id, before);
    assert_eq!(checks_of_7(&r).len(), 1);
    r.f.close().await;
}

/// Whether the check, or the agent checking what it found, read a
/// stranger's words, neither moves the pull request on.
#[tokio::test]
async fn a_verifier_that_read_outside_content_lets_nothing_through() {
    const ONE: &str = "```ophio-review\n[{\"title\": \"Lost\"}]\n```";
    // Waiting for its first check, and held by an earlier one.
    for held in [false, true] {
        for late in [false, true] {
            let (r, task, check, run) = checking_7(through()).await;
            let mut of = (check.task_id, run);
            if held {
                read_outside(&r, of.0);
                r.ends(of.0, of.1, Some(PASSED)).await;
                r.f.clock.advance(Duration::from_secs(60));
                of = r.start(GithubLink::Check { number: 7 }, "Check it").await;
            }
            r.ends(of.0, of.1, Some(ONE)).await;
            let (verifier, _) = r.verifier(of.0).await;
            read_outside(&r, if late { of.0 } else { verifier });
            // Turned down, the finding would have let it through.
            r.judges(of.0, &["rejected"]).await;
            r.settled().await;
            let (on, _, body) = only(&r);
            assert_eq!(on, task, "{held} {late}");
            assert!(body.contains("outside the project"), "{body}");
            assert!(!body.contains("Lost"), "{body}");
            let github = r.get(task).github.unwrap();
            assert_eq!(
                (github.stage, github.checked_by),
                (Some(PrStage::Capped), None)
            );
            later(&r, WATCHED).await;
            assert!(r.gh.called("PUT /repos/octo/app/pulls/7/merge").is_none());
            r.f.close().await;
        }
    }
}
