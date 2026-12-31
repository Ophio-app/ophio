// SPDX-License-Identifier: Apache-2.0
use super::github_after_tests::{test_check, watched_pr};
use super::*;

const OLD: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const NEW: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const PUSHED: &str = "cccccccccccccccccccccccccccccccccccccccc";
const JOB: u64 = 52_000_000_002;

async fn task(r: &Repo, number: u64) -> TaskId {
    r.gh.answer(
        &format!("GET /repos/octo/app/pulls/{number}"),
        pull(number, "octo/app", "me"),
    );
    let (task, run) = r.start(GithubLink::Pr { number }, "Finish it").await;
    r.ends(task, run, None).await;
    task
}

fn held(r: &Repo, task: TaskId) -> Vec<AttentionItem> {
    r.attention(task)
        .into_iter()
        .filter(|a| a.topic == Some(protocol::notifications::AlertTopic::PrNeedsYou))
        .collect()
}

async fn poll(r: &Repo, data: Value) {
    r.gh.query("viewer{login}", data);
    r.f.clock.advance(Duration::from_secs(11 * 60));
    r.f.hub.watch_prs().await.unwrap();
}

fn stack(old: &str, state: &str) -> Value {
    let mut data = watched_pr(old, test_check("SUCCESS"), json!([]), "CLEAN");
    let mut newest = data["repository"]["pr7"].clone();
    newest["number"] = json!(8);
    newest["id"] = json!("PR_newer");
    newest["headRefOid"] = json!(NEW);
    newest["state"] = json!(state);
    newest["headRefName"] = json!("later-fix");
    data["repository"]["pr8"] = newest;
    data
}

fn compares(r: &Repo, old: &str, newer: &str, included: bool) -> String {
    let call = format!("GET /repos/octo/app/compare/{old}...{newer}?per_page=1");
    r.gh.answer(&call, json!({ "base_commit": {"sha":old}, "merge_base_commit":{"sha":old}, "status": if included { "ahead" } else { "diverged" } }));
    call
}

fn count_calls(r: &Repo, call: &str) -> usize {
    r.gh.calls
        .lock()
        .unwrap()
        .iter()
        .filter(|(asked, _)| asked == call)
        .count()
}

#[tokio::test]
async fn old_notices_fold_on_first_look_and_return_when_ancestry_or_the_open_pr_changes() {
    let r = repo(true).await;
    r.set(drafts()).await.unwrap();
    let older = task(&r, 7).await;
    let newer = task(&r, 8).await;
    r.f.hub
        .cap(older, 7, "The review found a missing safeguard.".into())
        .unwrap();
    r.f.hub
        .cap(newer, 8, "Read the latest result.".into())
        .unwrap();
    let old_id = held(&r, older).pop().unwrap().attention_id;
    let first_compare = compares(&r, OLD, NEW, true);
    poll(&r, stack(OLD, "OPEN")).await;
    assert!(
        held(&r, older).iter().all(|a| a.resolved_at.is_some()),
        "the old notice must be resolved in the store"
    );
    let newer_notice = held(&r, newer)
        .into_iter()
        .find(|a| a.resolved_at.is_none())
        .unwrap();
    let body = newer_notice.body.unwrap();
    assert!(body.contains("includes the commits from #7"), "{body}");
    assert!(
        body.contains("PR #7: The review found a missing safeguard."),
        "{body}"
    );
    poll(&r, stack(OLD, "OPEN")).await;
    assert_eq!(
        count_calls(&r, &first_compare),
        1,
        "commit pairs are compared once"
    );
    assert!(held(&r, older).iter().all(|a| a.resolved_at.is_some()));

    let second_compare = compares(&r, PUSHED, NEW, false);
    poll(&r, stack(PUSHED, "OPEN")).await;
    let restored = held(&r, older)
        .into_iter()
        .find(|a| a.resolved_at.is_none())
        .unwrap();
    assert_ne!(
        restored.attention_id, old_id,
        "resolved notices stay resolved"
    );
    assert_eq!(
        restored.body.as_deref(),
        Some("The review found a missing safeguard.")
    );
    assert_eq!(count_calls(&r, &second_compare), 1);

    poll(&r, stack(OLD, "OPEN")).await;
    assert!(held(&r, older).iter().all(|a| a.resolved_at.is_some()));
    poll(&r, stack(OLD, "CLOSED")).await;
    assert_eq!(
        held(&r, older)
            .iter()
            .filter(|a| a.resolved_at.is_none())
            .count(),
        1
    );
    assert!(held(&r, newer).iter().all(|a| a.resolved_at.is_some()));
    assert!(
        r.gh.calls
            .lock()
            .unwrap()
            .iter()
            .all(
                |(call, _)| !(call.starts_with("PUT ") && call.ends_with("/merge"))
                    && !call.starts_with("PUT /repos/octo/app/pulls/")
                    && !call.starts_with("PATCH /repos/octo/app/pulls/")
            )
    );
    r.f.close().await;
}

#[tokio::test]
async fn ten_open_requests_fold_using_the_local_commits_and_creation_times() {
    let r = repo(true).await;
    r.set(drafts()).await.unwrap();
    let dir = r.f.project_dir();
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .args([
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
            ])
            .args(args)
            .current_dir(&dir)
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}");
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    let mut head = git(&["rev-parse", "refs/remotes/origin/main"]);
    let tree = git(&["rev-parse", "refs/remotes/origin/main^{tree}"]);
    let mut data = watched_pr(OLD, test_check("SUCCESS"), json!([]), "CLEAN");
    let pr = data["repository"]["pr7"].clone();
    let mut tasks = Vec::new();
    // The newest by creation time is not the highest pull request number.
    for (index, number) in (8..=16).chain([7]).enumerate() {
        let task = task(&r, number).await;
        r.f.hub
            .cap(task, number, "Read the result.".into())
            .unwrap();
        tasks.push((number, task));
        let date = format!("2026-01-{:02}T00:00:00Z", index + 1);
        head = git(&["commit-tree", &tree, "-p", &head, "-m", &date]);
        let mut view = pr.clone();
        view["id"] = json!(format!("PR_{number}"));
        view["number"] = json!(number);
        view["createdAt"] = json!(date);
        view["headRefOid"] = json!(head);
        data["repository"][format!("pr{number}")] = view;
    }
    poll(&r, data).await;
    for (number, task) in tasks {
        let item = held(&r, task).pop().unwrap();
        assert_eq!(item.resolved_at.is_none(), number == 7, "PR #{number}");
        if number == 7 {
            assert!(
                item.body
                    .unwrap()
                    .contains("#8, #9, #10, #11, #12, #13, #14, #15, #16")
            );
        }
    }
    assert!(
        !r.gh
            .calls
            .lock()
            .unwrap()
            .iter()
            .any(|(call, _)| call.contains("/compare/"))
    );
    r.f.close().await;
}

#[tokio::test]
async fn billing_still_withdraws_only_its_old_reason_inside_a_stack() {
    for number in [7, 8] {
        let r = repo(true).await;
        r.set(drafts()).await.unwrap();
        let older = task(&r, 7).await;
        let newer = task(&r, 8).await;
        for (n, task) in [(7, older), (8, newer)] {
            let reason = if n == number {
                format!(
                    "Nothing has changed on it for six hours. Pull request #{n} isn't green: failing: `test`."
                )
            } else {
                "The review found a missing safeguard.".into()
            };
            r.f.hub.cap(task, n, reason).unwrap();
        }
        compares(&r, OLD, NEW, true);
        poll(&r, stack(OLD, "OPEN")).await;
        assert!(held(&r, older).iter().all(|a| a.resolved_at.is_some()));
        assert!(held(&r, newer).iter().any(|a| a.resolved_at.is_none()));

        let mut data = stack(OLD, "OPEN");
        data["repository"][format!("pr{number}")]["commits"]["nodes"][0]["commit"]["statusCheckRollup"]
            ["contexts"]["nodes"] = super::github_billing_tests::refused(&r);
        poll(&r, data).await;
        let (billing, review) = if number == 7 {
            (older, newer)
        } else {
            (newer, older)
        };
        assert_eq!(
            r.get(billing).github.unwrap().stage,
            Some(PrStage::Babysitting),
            "the legacy billing hold on #{number} should clear"
        );
        assert!(held(&r, billing).iter().all(|a| a.resolved_at.is_some()));
        let item = held(&r, review)
            .into_iter()
            .find(|a| a.resolved_at.is_none())
            .unwrap();
        assert_eq!(
            item.body.as_deref(),
            Some("The review found a missing safeguard.")
        );
        r.f.close().await;
    }
}

const ATTEMPT_JOBS: &str = "GET /repos/octo/app/actions/runs/27/attempts/1/jobs?per_page=100";
const TARGET_COMPLETED: &str = "2026-01-02T00:00:00.000000002Z";

fn unassigned_job(id: u64, attempt: u64) -> Value {
    json!({
        "id": id, "run_id": 27, "run_attempt": attempt, "head_sha": OLD, "status": "completed",
        "conclusion": "cancelled", "runner_id": 0, "runner_name": "", "steps": [],
        "completed_at": TARGET_COMPLETED,
        "check_run_url":format!("https://api.github.com/repos/octo/app/check-runs/{id}")
    })
}

fn independent_jobs(id: u64, attempt: u64) -> Value {
    let mut jobs = vec![unassigned_job(id, attempt)];
    jobs.extend((1..=5).map(|offset| {
        json!({
            "id": id + offset, "status": "completed", "conclusion": "success",
            "created_at": "2026-01-02T00:00:00.000000001Z"
        })
    }));
    json!({"total_count": jobs.len(), "jobs": jobs})
}

fn no_runner(r: &Repo, id: u64, attempt: u64, may_write: bool) -> Value {
    let mut check = test_check("CANCELLED")[0].clone();
    check["name"] = json!("completed replay (macos-latest)");
    check["resourcePath"] = json!(format!("/octo/app/actions/runs/27/job/{id}"));
    check["checkSuite"] = json!({"app":{"databaseId":15368}});
    r.gh.answer(
        &format!("GET /repos/octo/app/actions/jobs/{id}"),
        unassigned_job(id, attempt),
    );
    r.gh.answer(&format!("GET /repos/octo/app/check-runs/{id}/annotations?per_page=100"), json!([{
        "annotation_level":"failure", "message":"The job was not acquired by Runner of type hosted even after multiple attempts"
    }]));
    r.gh.answer("GET /repos/octo/app/actions/runs/27", json!({
        "id":27, "head_sha":OLD, "run_attempt":attempt, "status":"completed", "conclusion":"failure"
    }));
    let mut pr = pull(7, "octo/app", "me");
    pr["head"]["sha"] = json!(OLD);
    r.gh.answer("GET /repos/octo/app/pulls/7", pr);
    r.gh.answer(ATTEMPT_JOBS, independent_jobs(id, attempt));
    let mut data = watched_pr(OLD, json!([check]), json!([]), "BLOCKED");
    data["repository"]["pr7"]["isCrossRepository"] = json!(false);
    data["repository"]["owner"]["login"] = json!("me");
    data["repository"]["isPrivate"] = json!(true);
    data["repository"]["viewerPermission"] = json!(if may_write { "WRITE" } else { "READ" });
    data
}

#[tokio::test]
async fn a_confirmed_runner_wait_corrects_an_existing_notice_without_write_permission() {
    let r = repo(true).await;
    r.set(drafts()).await.unwrap();
    let task = task(&r, 7).await;
    // The old watcher already held this same head for what it called a failure.
    r.f.hub
        .record_pr(r.project_id, ("octo", "app"), 7, |g| {
            g.pr.as_mut().unwrap().head = OLD.into();
        })
        .unwrap();
    r.f.hub.cap(task, 7, "The agent has had 5 rounds on it. Pull request #7 isn't green: failing: `completed replay (macos-latest)`.".into()).unwrap();
    let before = held(&r, task).pop().unwrap();
    poll(&r, no_runner(&r, JOB, 1, false)).await;
    let after = held(&r, task).pop().unwrap();
    assert_eq!(after.attention_id, before.attention_id);
    let body = after.body.unwrap();
    assert!(
        body.contains("GitHub had no machine free for `completed replay (macos-latest)`"),
        "{body}"
    );
    assert!(
        body.contains("The work was not tested by that check"),
        "{body}"
    );
    assert!(!body.contains("failing"), "{body}");
    assert_eq!(
        count_calls(
            &r,
            &format!("POST /repos/octo/app/actions/jobs/{JOB}/rerun")
        ),
        0
    );
    assert_eq!(
        r.get(task).github.unwrap().pr.unwrap().runner_unavailable,
        1
    );
    // A cap is read-only even if GitHub itself grants writes.
    poll(&r, no_runner(&r, JOB, 1, true)).await;
    assert_eq!(
        count_calls(
            &r,
            &format!("POST /repos/octo/app/actions/jobs/{JOB}/rerun")
        ),
        0
    );
    r.f.close().await;
}

#[tokio::test]
async fn a_runner_wait_retries_one_of_six_independent_jobs_but_not_again() {
    let r = repo(true).await;
    r.set(drafts()).await.unwrap();
    let task = task(&r, 7).await;
    let first = format!("POST /repos/octo/app/actions/jobs/{JOB}/rerun");
    r.gh.answer(&first, Value::Null);
    poll(&r, no_runner(&r, JOB, 1, true)).await;
    assert_eq!(count_calls(&r, &first), 1);
    assert!(held(&r, task).is_empty());
    let failed_retry = no_runner(&r, JOB + 1, 2, true);
    poll(&r, failed_retry.clone()).await;
    poll(&r, failed_retry).await;
    assert_eq!(count_calls(&r, &first), 1);
    assert_eq!(
        count_calls(
            &r,
            &format!("POST /repos/octo/app/actions/jobs/{}/rerun", JOB + 1)
        ),
        0
    );
    let notice = held(&r, task)
        .into_iter()
        .find(|a| a.resolved_at.is_none())
        .unwrap();
    assert!(notice.body.unwrap().contains("The work was not tested"));
    assert_eq!(
        r.get(task).github.unwrap().rounds,
        0,
        "there was no failed result for the agent to fix"
    );
    r.f.close().await;
}

#[tokio::test]
async fn a_merge_to_the_same_base_settles_a_check_wait_but_not_a_review_finding() {
    for (reason, returns) in [
        (
            "Nothing has changed on it for six hours. Pull request #7 isn't green: still running: `test`.",
            false,
        ),
        ("The review found a missing safeguard.", true),
    ] {
        let r = repo(true).await;
        r.set(drafts()).await.unwrap();
        let older = task(&r, 7).await;
        let newer = task(&r, 8).await;
        r.f.hub.cap(older, 7, reason.into()).unwrap();
        r.f.hub
            .cap(newer, 8, "Read the latest result.".into())
            .unwrap();
        compares(&r, OLD, NEW, true);
        poll(&r, stack(OLD, "OPEN")).await;
        poll(&r, stack(OLD, "MERGED")).await;
        // The newer PR is no longer watched after the first merged result.
        poll(&r, stack(OLD, "MERGED")).await;
        assert_eq!(
            held(&r, older).iter().any(|a| a.resolved_at.is_none()),
            returns,
            "{reason}"
        );
        assert!(held(&r, newer).iter().all(|a| a.resolved_at.is_some()));
        r.f.close().await;
    }
}

#[tokio::test]
async fn a_new_sensitive_head_cannot_retry_before_its_approval_is_known() {
    let r = repo(true).await;
    r.set(drafts()).await.unwrap();
    let task = task(&r, 7).await;
    assert!(r.get(task).github.unwrap().approval.is_none());
    let data = no_runner(&r, JOB, 1, true);
    r.gh.answer(
        "GET /repos/octo/app/pulls/7/files?per_page=100&page=1",
        json!([{"filename":"src/permissions.rs"}]),
    );
    let retry = format!("POST /repos/octo/app/actions/jobs/{JOB}/rerun");
    r.gh.answer(&retry, Value::Null);
    poll(&r, data).await;
    assert!(r.get(task).github.unwrap().approval.is_some());
    assert_eq!(count_calls(&r, &retry), 0);
    r.f.close().await;
}

#[tokio::test]
async fn a_runner_wait_does_not_retry_without_proof_the_other_jobs_are_independent() {
    for (case, field, value) in [
        (
            "dependent",
            "created_at",
            json!("2026-01-02T00:00:00.000000003Z"),
        ),
        ("skipped", "conclusion", json!("skipped")),
        ("cancelled", "conclusion", json!("cancelled")),
        ("not completed", "status", json!("in_progress")),
        ("equal timestamps", "created_at", json!(TARGET_COMPLETED)),
        (
            "unreadable timestamp",
            "created_at",
            json!("not a timestamp"),
        ),
        ("missing timestamp", "created_at", Value::Null),
        ("truncated list", "total_count", json!(7)),
        ("missing count", "total_count", Value::Null),
        ("target was assigned", "runner_id", json!(17)),
        ("missing target timestamp", "completed_at", Value::Null),
    ] {
        let r = repo(true).await;
        r.set(drafts()).await.unwrap();
        let task = task(&r, 7).await;
        let data = no_runner(&r, JOB, 1, true);
        let mut jobs = independent_jobs(JOB, 1);
        match field {
            "total_count" => jobs[field] = value,
            "runner_id" | "completed_at" => jobs["jobs"][0][field] = value,
            _ => jobs["jobs"][1][field] = value,
        }
        r.gh.answer(ATTEMPT_JOBS, jobs);
        poll(&r, data).await;
        assert_eq!(count_calls(&r, ATTEMPT_JOBS), 1, "{case}");
        assert_eq!(
            count_calls(
                &r,
                &format!("POST /repos/octo/app/actions/jobs/{JOB}/rerun")
            ),
            0,
            "{case}"
        );
        let notice = held(&r, task).pop().unwrap();
        assert!(
            notice.body.unwrap().contains("The work was not tested"),
            "{case}"
        );
        r.f.close().await;
    }
}
