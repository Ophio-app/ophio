// SPDX-License-Identifier: Apache-2.0
use super::github_after_tests::{test_check, watched_pr};
use super::*;

pub(super) fn refused(r: &Repo) -> Value {
    json!([refused_job(r, 52_000_000_001)])
}

fn refused_job(r: &Repo, id: u64) -> Value {
    let mut job = test_check("FAILURE")[0].clone();
    job["resourcePath"] = json!(format!("/octo/app/actions/runs/27/job/{id}"));
    job["checkSuite"] = json!({"app":{"databaseId":15368}});
    job["startedAt"] = json!("2026-01-01T00:00:01Z");
    job["completedAt"] = json!("2026-01-01T00:00:03Z");
    r.gh.answer(
        &format!("GET /repos/octo/app/actions/jobs/{id}"),
        json!({
            "id":id, "steps":[],"runner_id":0,"status":"completed","conclusion":"failure",
            "started_at":job["startedAt"], "completed_at":job["completedAt"]
        }),
    );
    r.gh.answer(&format!("GET /repos/octo/app/check-runs/{id}/annotations"),json!([{
        "path":".github", "annotation_level":"failure",
        "message":"The job was not started because recent account payments have failed or your spending limit needs to be increased. Please check the 'Billing & plans' section in your settings"
    }]));
    job
}

async fn watching() -> (Repo, TaskId) {
    let r = repo(true).await;
    r.set(drafts()).await.unwrap();
    r.gh.answer("GET /repos/octo/app/pulls/7", pull(7, "octo/app", "me"));
    let (task, run) = r.start(GithubLink::Pr { number: 7 }, "Finish it").await;
    r.ends(task, run, None).await;
    (r, task)
}

#[tokio::test]
async fn billing_never_wakes_the_agent_or_spends_a_round_or_caps_the_task() {
    let (r, task) = watching().await;
    let before = r.get(task).current_run;
    r.gh.query(
        "viewer{login}",
        watched_pr("aaa", refused(&r), json!([]), "BLOCKED"),
    );
    for hours in [0, 7, 24] {
        r.f.clock.advance(Duration::from_secs(hours * 3600));
        r.f.hub.watch_prs().await.unwrap();
        let t = r.get(task);
        let github = t.github.unwrap();
        assert_eq!(github.rounds, 0, "GitHub did not start the job");
        assert_eq!(github.stage, Some(PrStage::Babysitting));
        assert_eq!(t.current_run, before);
        assert!(
            !r.attention(task)
                .iter()
                .any(|a| a.title == "PR #7 needs you")
        );
    }
    r.f.close().await;
}

pub(super) fn blocked_read(r: &Repo) -> Value {
    let mut read = super::github_train_tests::read_at_def(Some("FAILURE"));
    read["repository"]["pullRequest"]["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["contexts"]
        ["nodes"] = refused(r);
    read
}

pub(super) fn notices(r: &Repo) -> Vec<AttentionItem> {
    r.f.hub
        .read(|x| {
            Ok(x.unresolved_attention()?
                .into_iter()
                .filter(crate::github_billing::notice)
                .collect())
        })
        .unwrap()
}

async fn tick(r: &Repo, checks: Value) {
    r.gh.query(
        "viewer{login}",
        watched_pr("bbb", checks, json!([]), "BLOCKED"),
    );
    r.f.clock.advance(Duration::from_secs(11 * 60));
    r.f.hub.watch_prs().await.unwrap();
}

#[tokio::test]
async fn billing_dismissal_lasts_until_checks_start_and_a_new_interruption_gets_a_new_notice() {
    let (r, task) = watching().await;
    tick(&r, refused(&r)).await;
    let first = notices(&r);
    assert_eq!(first.len(), 1);
    let id = first[0].attention_id;
    let body = first[0].body.as_deref().unwrap();
    assert!(body.contains("1 pull request is waiting") && body.contains("Re-run failed jobs"));
    let owner = Caller::local_owner();
    let alert = r.f.hub.alert_for(&owner, id, true).unwrap().unwrap();
    assert_eq!(
        alert.headline.as_deref(),
        Some("GitHub checks paused for octo")
    );
    assert_eq!(
        alert.alert_type,
        Some(protocol::notifications::AlertType::PrNeedsYou)
    );
    let receipt =
        r.f.hub
            .submit(
                &owner,
                CommandEnvelope::new(Command::AcknowledgeAttention { attention_id: id }),
            )
            .await;
    assert!(receipt.error.is_none(), "{receipt:?}");
    tick(&r, refused(&r)).await;
    assert!(notices(&r).is_empty());
    assert!(
        r.f.hub
            .read(|x| crate::github_billing::blocked(x, "OcTo"))
            .unwrap()
    );
    assert_eq!(r.calls_to("GET /repos/octo/app/check-runs/").len(), 1);
    let mut pending = test_check("SUCCESS");
    pending[0]["status"] = json!("IN_PROGRESS");
    tick(&r, pending.clone()).await;
    assert!(
        !r.f.hub
            .read(|x| crate::github_billing::blocked(x, "octo"))
            .unwrap()
    );
    assert!(!r.get(task).github.unwrap().pr.unwrap().billing_blocked);
    tick(&r, refused(&r)).await;
    assert_ne!(notices(&r)[0].attention_id, id);
    tick(&r, pending).await;
    assert!(notices(&r).is_empty());
    r.f.close().await;
}

#[tokio::test]
async fn the_same_owner_has_one_notice_across_folders_and_repositories_and_the_count_updates_in_place()
 {
    let (r, task_id) = watching().await;
    tick(&r, refused(&r)).await;
    let first = notices(&r)[0].clone();
    let original = r.get(task_id);
    let now = r.f.hub.inner.clock.now();
    r.f.hub
        .write(|tx| {
            let project: Project = tx.read().require("project", r.project_id)?;
            let repo: GithubRepo = tx.read().require(crate::github::REPO, r.project_id)?;
            let mut projects = vec![project.clone()];
            for (owner, name) in [("OCTO", "app"), ("Octo", "other"), ("another", "app")] {
                let mut folder = project.clone();
                let id = ProjectId::new();
                folder.project_id = id;
                projects.push(folder);
                let mut repo = repo.clone();
                repo.owner = owner.into();
                repo.name = name.into();
                tx.put(crate::github::REPO, id, &repo)?;
                tx.put(crate::github::SETTINGS, id, &drafts())?;
                let mut task = original.clone();
                task.project_id = id;
                task.task_id = TaskId::new();
                task.github.as_mut().unwrap().repo = Some(crate::github::repo_key(owner, name));
                tx.put("task", task.task_id, &task)?;
            }
            crate::github_billing::reconcile(tx, &projects, now)
        })
        .unwrap();
    let open = notices(&r);
    assert_eq!(open.len(), 2);
    let same = open
        .iter()
        .find(|n| n.attention_id == first.attention_id)
        .unwrap();
    assert!(
        same.body
            .as_deref()
            .unwrap()
            .contains("2 pull requests are waiting")
    );
    assert_eq!(same.created_at, first.created_at);
    assert!(open.iter().any(|n| n.title.ends_with("another")));
    r.f.close().await;
}

#[tokio::test]
async fn only_an_old_check_only_cap_is_withdrawn_and_a_real_rerun_failure_is_new() {
    for old in [true, false] {
        let (r, task) = watching().await;
        let before = r.get(task).current_run.unwrap();
        let why = if old {
            "Nothing has changed on it for six hours. Pull request #7 isn't green: failing: `test`."
        } else {
            "The review needs the person's decision."
        };
        r.f.hub.cap(task, 7, why.into()).unwrap();
        tick(&r, refused(&r)).await;
        let g = r.get(task).github.unwrap();
        assert_eq!(
            g.stage,
            Some(if old {
                PrStage::Babysitting
            } else {
                PrStage::Capped
            })
        );
        let cap = r
            .attention(task)
            .into_iter()
            .find(|n| n.title == "PR #7 needs you")
            .unwrap();
        assert_eq!(cap.resolved_at.is_some(), old);
        assert_eq!(r.get(task).current_run, Some(before));
        if old {
            tick(&r, test_check("FAILURE")).await;
            let run = r.next_run(task, before).await;
            assert!(r.spec(run).prompt.text.contains("The check `test` failed"));
            assert_eq!(r.get(task).github.unwrap().rounds, 1);
            assert!(notices(&r).is_empty());
        }
        r.f.close().await;
    }
}

#[tokio::test]
async fn a_real_failure_beside_a_refused_job_still_gets_its_own_round_and_its_own_timer() {
    let (r, task) = watching().await;
    let before = r.get(task).current_run.unwrap();
    let mut checks = refused(&r);
    let mut broken = test_check("FAILURE")[0].clone();
    broken["name"] = json!("format");
    checks.as_array_mut().unwrap().push(broken);
    tick(&r, checks.clone()).await;
    let run = r.next_run(task, before).await;
    let spec = r.spec(run);
    assert!(spec.prompt.text.contains("The check `format` failed"));
    assert!(!spec.prompt.text.contains("The check `test` failed"));
    assert!(
        spec.github
            .as_deref()
            .unwrap()
            .contains(crate::github_billing::ADVICE)
    );
    assert!(
        spec.bridge.is_none(),
        "untrusted names still withhold GitHub tools"
    );
    r.ends(task, run, None).await;
    r.f.clock.advance(Duration::from_secs(6 * 3600));
    tick(&r, checks).await;
    let g = r.get(task).github.unwrap();
    assert_eq!(g.rounds, 1);
    assert_eq!(g.stage, Some(PrStage::Capped));
    r.f.close().await;
}

#[tokio::test]
async fn project_agents_get_guidance_even_after_dismissal_without_gaining_tools() {
    let (r, _) = watching().await;
    tick(&r, refused(&r)).await;
    let owner = Caller::local_owner();
    let id = notices(&r)[0].attention_id;
    r.f.hub
        .submit(
            &owner,
            CommandEnvelope::new(Command::AcknowledgeAttention { attention_id: id }),
        )
        .await;
    let (task, _) =
        r.f.task(r.project_id, TaskPlacement::StartNow, &owner, false)
            .await;
    let run = run_started(&r.f, task).await;
    let spec = r.spec(run);
    assert!(spec.github.is_none());
    assert!(spec.prompt.text.contains(crate::github_billing::ADVICE));
    r.ends(task, run, None).await;
    r.gh.answer("GET /repos/octo/app/pulls/8", pull(8, "octo/app", "me"));
    let (_, run) = r.start(GithubLink::Pr { number: 8 }, "Work locally").await;
    let spec = r.spec(run);
    assert!(spec.github.unwrap().contains(crate::github_billing::ADVICE));
    assert!(
        spec.env
            .0
            .iter()
            .any(|(key, value)| key == ports::github::BILLING_ENV && value == "1")
    );
    r.f.close().await;
}

#[tokio::test]
async fn even_an_optional_refused_check_keeps_both_merge_routes_closed() {
    let r = repo(true).await;
    let mut read = blocked_read(&r);
    let checks = &mut read["repository"]["pullRequest"]["commits"]["nodes"][0]["commit"]["statusCheckRollup"]
        ["contexts"]["nodes"];
    checks[0]["isRequired"] = json!(false);
    checks
        .as_array_mut()
        .unwrap()
        .push(test_check("SUCCESS")[0].clone());
    r.gh.query("pullRequest(number:$number", read);
    let (_, view) = r.f.hub.read_pr_in("octo", "app", 7).await.unwrap();
    assert_eq!(
        (
            view.summary.passed,
            view.summary.failed,
            view.summary.pending
        ),
        (1, 0, 1)
    );
    assert!(!view.mergeable);
    assert!(
        crate::github_tools::not_green(&view, false)
            .unwrap()
            .contains("billing")
    );
    assert!(matches!(
        crate::github_train::verdict(&view),
        crate::github_train::Verdict::Billing
    ));
    r.f.close().await;
}

#[tokio::test]
async fn green_after_billing_continues_to_the_usual_review_without_the_person_or_a_fix_round() {
    let (r, task) = watching().await;
    tick(&r, refused(&r)).await;
    assert_eq!(notices(&r).len(), 1);
    r.gh.answer(
        "GET /repos/octo/app/pulls/7/files?per_page=100&page=1",
        json!([]),
    );
    r.gh.query(
        "viewer{login}",
        watched_pr("bbb", test_check("SUCCESS"), json!([]), "CLEAN"),
    );
    r.f.clock.advance(Duration::from_secs(24 * 3600));
    r.f.hub.watch_prs().await.unwrap();
    let g = r.get(task).github.unwrap();
    assert_eq!(g.stage, Some(PrStage::Checking));
    assert_eq!(g.rounds, 0);
    assert!(!g.pr.unwrap().billing_blocked);
    assert!(notices(&r).is_empty());
    assert!(r.calls_to("PUT ").is_empty());
    r.f.close().await;
}

#[tokio::test]
async fn only_the_watched_revision_shows_billing_in_the_list_without_another_github_lookup() {
    let (r, _) = watching().await;
    tick(&r, refused(&r)).await;
    for (head, blocked) in [("bbb", true), ("ccc", false)] {
        r.gh.query("pullRequests(states:OPEN",json!({"viewer":{"login":"me"}, "repository":{"pullRequests":{"nodes":[{
            "number":7,"headRefOid":head,"mergeStateStatus":"UNSTABLE","commits":{"nodes":[{"commit":{"statusCheckRollup":{"state":"FAILURE"}}}]}
        }]}}}));
        let list =
            r.f.hub
                .github_items(r.project_id, GithubItemKind::Prs, None)
                .await
                .unwrap();
        let item = &list.items[0];
        assert_eq!(item.billing_blocked, blocked);
        assert_eq!(
            item.checks,
            Some(if blocked {
                CheckState::Pending
            } else {
                CheckState::Failed
            })
        );
        if blocked {
            assert_eq!(item.merge, Some(MergeState::Blocked));
        }
    }
    assert_eq!(r.calls_to("GET /repos/octo/app/check-runs/").len(), 1);
    r.f.close().await;
}

#[tokio::test]
async fn a_large_batch_of_refused_jobs_waits_for_proof_without_waking_the_agent() {
    for ran in [false, true] {
        let (r, task) = watching().await;
        let before = r.get(task).current_run;
        let mut checks = Vec::new();
        for id in 1..=5 {
            let mut check = refused_job(&r, id);
            check["name"] = json!(format!("test {id}"));
            checks.push(check);
        }
        if ran {
            r.gh.answer(
                "GET /repos/octo/app/actions/jobs/5",
                json!({
                    "id":5, "status":"completed", "conclusion":"failure", "runner_id":42,
                    "steps":[{"name":"test"}]
                }),
            );
        }
        tick(&r, json!(checks)).await;
        assert_eq!(r.calls_to("GET /repos/octo/app/actions/jobs/").len(), 4);
        assert_eq!(
            r.get(task).github.unwrap().rounds,
            0,
            "The fifth job hasn't been checked yet"
        );
        assert_eq!(r.get(task).current_run, before);
        assert_eq!(notices(&r).len(), 1);
        tick(&r, json!(checks)).await;
        assert_eq!(r.calls_to("GET /repos/octo/app/actions/jobs/").len(), 5);
        let g = r.get(task).github.unwrap();
        assert_eq!(g.rounds, u32::from(ran));
        assert_eq!(g.pr.unwrap().failed, u32::from(ran));
        assert!(r.calls_to("PUT ").is_empty());
        if ran {
            let run = r.next_run(task, before.unwrap()).await;
            assert!(
                r.spec(run)
                    .prompt
                    .text
                    .contains("The check `test 5` failed")
            );
        }
        r.f.close().await;
    }
}
