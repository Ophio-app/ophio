// SPDX-License-Identifier: Apache-2.0
//! Evidence for one narrowly defined Actions failure: GitHub never assigned a
//! hosted runner. A cancelled conclusion or a long queue isn't enough.
use crate::github::{repo_key, span};
use ports::github::{Github, GithubError, Method};
use protocol::github::{CheckState, GithubPrView};
use serde_json::Value;
use std::{
    collections::{HashSet, VecDeque},
    sync::Mutex,
};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use tokio::time::{Duration, Instant};

const GITHUB_ACTIONS: u64 = 15368;
// Actions has no documented acquisition reason code. These public reports
// show this exact GitHub annotation together with a cancelled job, runner 0
// and no steps: https://github.com/orgs/community/discussions/211885
// and https://github.com/orgs/community/discussions/212069.
const NOT_ACQUIRED: &str =
    "The job was not acquired by Runner of type hosted even after multiple attempts";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct UnacquiredJob {
    pub(crate) id: u64,
    pub(crate) run_id: u64,
    pub(crate) run_attempt: u64,
}

fn valid_repo((owner, name): (&str, &str)) -> bool {
    [owner, name].iter().all(|part| {
        !matches!(*part, "" | "." | "..")
            && part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-._".contains(&b))
    })
}

fn path_id(segment: &str) -> Option<u64> {
    if !segment.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    segment.parse::<u64>().ok().filter(|&id| id != 0)
}

fn check_identity(node: &Value, (owner, name): (&str, &str)) -> Option<(u64, Option<u64>)> {
    if node["__typename"] != "CheckRun"
        || node["status"] != "COMPLETED"
        || node["conclusion"] != "CANCELLED"
        || node["checkSuite"]["app"]["databaseId"] != GITHUB_ACTIONS
    {
        return None;
    }
    // GraphQL's databaseId is an Int smaller than modern Actions IDs. Parse
    // the check path instead, and never send a request to a returned URL.
    let path = node["resourcePath"].as_str().or_else(|| {
        node["detailsUrl"]
            .as_str()?
            .strip_prefix("https://github.com")
            .filter(|path| path.starts_with('/'))
    })?;
    let mut parts = path.split('?').next()?.strip_prefix('/')?.splitn(3, '/');
    if !parts.next()?.eq_ignore_ascii_case(owner) || !parts.next()?.eq_ignore_ascii_case(name) {
        return None;
    }
    let rest = parts.next()?;
    if let Some(check) = rest.strip_prefix("runs/") {
        return Some((path_id(check)?, None));
    }
    let (run, job) = rest.strip_prefix("actions/runs/")?.split_once("/job/")?;
    Some((path_id(job)?, Some(path_id(run)?)))
}

fn unassigned(job: &Value, job_id: u64, head_sha: &str, check_url: &str) -> bool {
    job["id"] == job_id
        && job["head_sha"] == head_sha
        && job["check_run_url"]
            .as_str()
            .is_some_and(|url| url.eq_ignore_ascii_case(check_url))
        && job["status"] == "completed"
        && job["conclusion"] == "cancelled"
        && job["runner_id"].as_u64() == Some(0)
        && job
            .get("runner_name")
            .is_some_and(|name| name.is_null() || name == "")
        && job["steps"].as_array().is_some_and(Vec::is_empty)
}

fn acquisition_annotation(annotations: &Value) -> bool {
    let Some(items) = annotations.as_array().filter(|items| items.len() < 100) else {
        return false;
    };
    items
        .iter()
        .any(|item| item["annotation_level"] == "failure" && item["message"] == NOT_ACQUIRED)
        && !items.iter().any(|item| {
            item["message"]
                .as_str()
                .is_some_and(|message| message.starts_with(crate::github_evidence::BILLING))
        })
}

/// Read at most three endpoints for a completed Actions check on the current
/// PR head. The caller owns probe/time limits, permission and retry state.
/// Missing evidence or a failed lookup never authorizes a retry.
pub(crate) async fn unacquired_hosted_job(
    gh: &dyn Github,
    repo: (&str, &str),
    node: &Value,
    head_sha: &str,
) -> Option<UnacquiredJob> {
    if head_sha.is_empty() || !valid_repo(repo) {
        return None;
    }
    let (id, expected_run) = check_identity(node, repo)?;
    let (owner, name) = repo;
    let base = format!("/repos/{owner}/{name}");
    let job = gh
        .rest(Method::Get, &format!("{base}/actions/jobs/{id}"), None)
        .await
        .ok()?;
    let check_path = format!("{base}/check-runs/{id}");
    if !unassigned(
        &job,
        id,
        head_sha,
        &format!("https://api.github.com{check_path}"),
    ) {
        return None;
    }
    let run_id = job["run_id"].as_u64().filter(|&id| id != 0)?;
    let run_attempt = job["run_attempt"].as_u64().filter(|&n| n != 0)?;
    if expected_run.is_some_and(|expected| expected != run_id) {
        return None;
    }
    let annotations = gh
        .rest(
            Method::Get,
            &format!("{check_path}/annotations?per_page=100"),
            None,
        )
        .await
        .ok()?;
    // A workflow can emit its own annotations once it is running. Only look
    // for this message on the built-in Actions check of a job that never ran.
    if !acquisition_annotation(&annotations) {
        return None;
    }
    // Use the workflow run, not the historical attempt endpoint: it must
    // still be this attempt. A cancelled workflow is ambiguous (a person or
    // a newer run might have cancelled it), even with this job's annotation.
    let run = gh
        .rest(Method::Get, &format!("{base}/actions/runs/{run_id}"), None)
        .await
        .ok()?;
    (run["id"] == run_id
        && run["head_sha"] == head_sha
        && run["run_attempt"] == run_attempt
        && run["status"] == "completed"
        && run["conclusion"] == "failure")
        .then_some(UnacquiredJob {
            id,
            run_id,
            run_attempt,
        })
}

/// The rerun endpoint also restarts dependents. Such jobs cannot start being
/// created before their prerequisite finishes; skipped or cancelled jobs do
/// not prove independence. Require the entire first attempt to be readable.
fn safe_to_rerun(jobs: &Value, target_id: u64, head: &str, check_url: &str) -> Option<()> {
    let rows = jobs["jobs"].as_array()?;
    if jobs["total_count"].as_u64()? != rows.len() as u64 {
        return None;
    }
    let target = rows.iter().find(|row| row["id"] == target_id)?;
    if !unassigned(target, target_id, head, check_url) {
        return None;
    }
    let completed = OffsetDateTime::parse(target["completed_at"].as_str()?, &Rfc3339).ok()?;
    let mut ids = HashSet::with_capacity(rows.len());
    for row in rows {
        let id = row["id"].as_u64().filter(|&id| id != 0)?;
        if !ids.insert(id) {
            return None;
        }
        if id == target_id {
            continue;
        }
        if row["status"] != "completed"
            || !matches!(
                row["conclusion"].as_str(),
                Some(
                    "success"
                        | "failure"
                        | "neutral"
                        | "timed_out"
                        | "action_required"
                        | "stale"
                        | "startup_failure"
                )
            )
        {
            return None;
        }
        let created = OffsetDateTime::parse(row["created_at"].as_str()?, &Rfc3339).ok()?;
        if created >= completed {
            return None;
        }
    }
    Some(())
}

/// Check again immediately before spending a retry, even when the earlier
/// evidence was cached. Do not restart a superseded run or a closed PR.
pub(crate) async fn still_current(
    gh: &dyn Github,
    repo: (&str, &str),
    number: u64,
    head: &str,
    job: UnacquiredJob,
) -> bool {
    let (owner, name) = repo;
    let base = format!("/repos/{owner}/{name}");
    tokio::time::timeout(Duration::from_secs(4), async {
        let pr = gh
            .rest(Method::Get, &format!("{base}/pulls/{number}"), None)
            .await
            .ok()?;
        if pr["number"] != number
            || pr["state"] != "open"
            || pr["head"]["sha"] != head
            || !pr["head"]["repo"]["full_name"]
                .as_str()
                .is_some_and(|r| r.eq_ignore_ascii_case(&repo_key(owner, name)))
        {
            return None;
        }
        let run = gh
            .rest(
                Method::Get,
                &format!("{base}/actions/runs/{}", job.run_id),
                None,
            )
            .await
            .ok()?;
        if run["id"] != job.run_id
            || run["head_sha"] != head
            || run["run_attempt"] != job.run_attempt
            || run["status"] != "completed"
            || run["conclusion"] != "failure"
        {
            return None;
        }
        if job.run_attempt != 1 {
            return None;
        }
        let jobs = gh
            .rest(
                Method::Get,
                &format!(
                    "{base}/actions/runs/{}/attempts/1/jobs?per_page=100",
                    job.run_id
                ),
                None,
            )
            .await
            .ok()?;
        safe_to_rerun(
            &jobs,
            job.id,
            head,
            &format!("https://api.github.com{base}/check-runs/{}", job.id),
        )
    })
    .await
    .ok()
    .flatten()
    .is_some()
}

/// GitHub reruns this job **and any jobs that depend on it**. The caller must
/// authorize and record its single attempt before making this request.
/// https://docs.github.com/en/rest/actions/workflow-runs#re-run-a-job-from-a-workflow-run
pub(crate) async fn rerun_job(
    gh: &dyn Github,
    repo: (&str, &str),
    id: u64,
) -> Result<(), GithubError> {
    if id == 0 || !valid_repo(repo) {
        return Err(GithubError::Refused(
            "Invalid GitHub repository or job".into(),
        ));
    }
    let (owner, name) = repo;
    gh.rest(
        Method::Post,
        &format!("/repos/{owner}/{name}/actions/jobs/{id}/rerun"),
        None,
    )
    .await
    .map(|_| ())
}

const MAX_PROBES: usize = 3;
const MAX_CACHED: usize = 256;
const PROBE_LIMIT: Duration = Duration::from_secs(4);
const RECHECK: Duration = Duration::from_secs(60);

type Lookup = (String, u64, String, Instant, Option<UnacquiredJob>);
#[derive(Default)]
pub(crate) struct RunnerCache(Mutex<VecDeque<Lookup>>);

/// Keep the ordinary failure unless GitHub has proved the job never ran.
/// Treat a confirmed untested check as blocking but not failed, even when
/// optional. Older clients understand Pending and won't mistake it for green.
pub(crate) async fn classify(
    gh: &dyn Github,
    on: (&str, &str),
    pr: &Value,
    view: &mut GithubPrView,
    cache: &RunnerCache,
) -> Vec<UnacquiredJob> {
    let mut jobs = Vec::new();
    if view.summary.failed == 0 || !valid_repo(on) {
        return jobs;
    }
    let Some(nodes) =
        pr["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["contexts"]["nodes"].as_array()
    else {
        return jobs;
    };
    let nodes = nodes
        .iter()
        .filter(|n| matches!(n["__typename"].as_str(), Some("CheckRun" | "StatusContext")));
    let repo = repo_key(on.0, on.1);
    let head = &view.summary.head;
    let deadline = Instant::now() + PROBE_LIMIT;
    let mut left = MAX_PROBES;
    for (node, check) in nodes.zip(&mut view.checks) {
        if check.state != CheckState::Failed || node["name"] != check.name {
            continue;
        }
        let Some((id, _)) = check_identity(node, on) else {
            continue;
        };
        let cached = cache.0.lock().ok().and_then(|mut entries| {
            entries.retain(|(_, _, _, at, _)| at.elapsed() < RECHECK);
            entries
                .iter()
                .find(|(r, i, h, _, _)| *i == id && r == &repo && h == head)
                .map(|e| e.4)
        });
        let job = match cached {
            Some(job) => job,
            None if left > 0 && Instant::now() < deadline => {
                left -= 1;
                let job =
                    tokio::time::timeout_at(deadline, unacquired_hosted_job(gh, on, node, head))
                        .await
                        .ok()
                        .flatten();
                if let Ok(mut entries) = cache.0.lock() {
                    if entries.len() >= MAX_CACHED {
                        entries.pop_front();
                    }
                    entries.push_back((repo.clone(), id, head.clone(), Instant::now(), job));
                }
                job
            }
            _ => None,
        };
        if let Some(job) = job {
            jobs.push(job);
            check.runner_unavailable = true;
            check.state = CheckState::Pending;
            view.summary.failed -= 1;
            view.summary.pending += 1;
            view.summary.runner_unavailable += 1;
            view.mergeable = false;
            view.blocked.get_or_insert_with(|| {
                format!(
                    "GitHub had no machine free for `{}`. The work was not tested by that check.",
                    span(&check.name, 100)
                )
            });
        }
    }
    jobs
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::Mutex;

    const REPO: (&str, &str) = ("octo", "app");
    const SHA: &str = "0123456789abcdef0123456789abcdef01234567";
    const JOB: u64 = 52_000_000_001;
    const RUN: u64 = 17;

    fn node() -> Value {
        json!({
            "__typename": "CheckRun", "status": "COMPLETED", "conclusion": "CANCELLED",
            "checkSuite": {"app": {"databaseId": GITHUB_ACTIONS}},
            "resourcePath": format!("/octo/app/runs/{JOB}?check_suite_focus=true"),
        })
    }

    #[derive(Debug)]
    struct Fake {
        job: Value,
        annotations: Value,
        run: Value,
        calls: Mutex<Vec<(Method, String)>>,
    }

    impl Default for Fake {
        fn default() -> Self {
            Self {
                job: json!({
                    "id": JOB, "run_id": RUN, "run_attempt": 2, "head_sha": SHA,
                    "check_run_url": format!("https://api.github.com/repos/octo/app/check-runs/{JOB}"),
                    "status": "completed", "conclusion": "cancelled", "runner_id": 0,
                    "runner_name": "", "steps": []
                }),
                annotations: json!([
                    {"annotation_level": "warning", "message": "Runner capacity is limited."},
                    {"annotation_level": "failure", "message": NOT_ACQUIRED},
                ]),
                run: json!({
                    "id": RUN, "head_sha": SHA, "run_attempt": 2, "status": "completed",
                    "conclusion": "failure",
                }),
                calls: Mutex::default(),
            }
        }
    }

    #[async_trait::async_trait]
    impl Github for Fake {
        async fn graphql(&self, _: &str, _: Value) -> Result<Value, GithubError> {
            panic!("the caller already fetched the check")
        }

        async fn rest(
            &self,
            method: Method,
            path: &str,
            body: Option<Value>,
        ) -> Result<Value, GithubError> {
            assert!(body.is_none());
            self.calls.lock().unwrap().push((method, path.into()));
            match method {
                Method::Get if path == format!("/repos/octo/app/actions/jobs/{JOB}") => {
                    Ok(self.job.clone())
                }
                Method::Get
                    if path
                        == format!("/repos/octo/app/check-runs/{JOB}/annotations?per_page=100") =>
                {
                    Ok(self.annotations.clone())
                }
                Method::Get if path == format!("/repos/octo/app/actions/runs/{RUN}") => {
                    Ok(self.run.clone())
                }
                Method::Post if path == format!("/repos/octo/app/actions/jobs/{JOB}/rerun") => {
                    Ok(Value::Null)
                }
                _ => panic!("unexpected request: {method:?} {path}"),
            }
        }
    }

    #[tokio::test]
    async fn matches_an_unassigned_job_on_the_current_failed_attempt() {
        let gh = Fake::default();
        let got = unacquired_hosted_job(&gh, REPO, &node(), SHA).await;
        assert_eq!(
            got,
            Some(UnacquiredJob {
                id: JOB,
                run_id: RUN,
                run_attempt: 2
            })
        );
        assert_eq!(gh.calls.lock().unwrap().len(), 3);
        assert!(
            gh.calls
                .lock()
                .unwrap()
                .iter()
                .all(|(method, _)| *method == Method::Get)
        );
    }

    #[tokio::test]
    async fn cancellation_timeout_and_billing_without_the_acquisition_marker_do_not_match() {
        for annotations in [
            json!([]),
            json!([{"annotation_level": "failure", "message": "The operation was canceled."}]),
            json!([{"annotation_level": "failure", "message": "The job exceeded its maximum execution time."}]),
            json!([{"annotation_level": "failure", "message": "The job was not acquired by Runner of type self-hosted even after multiple attempts"}]),
            json!([{"annotation_level": "notice", "message": NOT_ACQUIRED}]),
            json!([
                {"annotation_level": "failure", "message": NOT_ACQUIRED},
                {"annotation_level": "failure", "message": crate::github_evidence::BILLING},
            ]),
        ] {
            let gh = Fake {
                annotations,
                ..Fake::default()
            };
            assert!(
                unacquired_hosted_job(&gh, REPO, &node(), SHA)
                    .await
                    .is_none()
            );
            assert_eq!(gh.calls.lock().unwrap().len(), 2);
        }
    }

    #[tokio::test]
    async fn does_not_reopen_a_cancelled_or_newer_workflow_attempt() {
        for (key, value) in [
            ("run_attempt", json!(3)),
            ("status", json!("in_progress")),
            ("conclusion", json!("cancelled")),
            ("head_sha", json!("different")),
        ] {
            let mut gh = Fake::default();
            gh.run[key] = value;
            assert!(
                unacquired_hosted_job(&gh, REPO, &node(), SHA)
                    .await
                    .is_none()
            );
        }
    }

    #[tokio::test]
    async fn refuses_started_jobs_other_checks_and_untrusted_paths() {
        for (key, value) in [
            ("runner_id", json!(44)),
            ("runner_name", json!("runner")),
            ("steps", json!([{"name": "Set up job"}])),
            ("conclusion", json!("timed_out")),
            (
                "check_run_url",
                json!("https://api.github.com/repos/octo/other/check-runs/7"),
            ),
            ("head_sha", json!("different")),
        ] {
            let mut gh = Fake::default();
            gh.job[key] = value;
            assert!(
                unacquired_hosted_job(&gh, REPO, &node(), SHA)
                    .await
                    .is_none()
            );
            assert_eq!(gh.calls.lock().unwrap().len(), 1);
        }
        let gh = Fake::default();
        let mut other = node();
        other["checkSuite"]["app"]["databaseId"] = json!(42);
        assert!(
            unacquired_hosted_job(&gh, REPO, &other, SHA)
                .await
                .is_none()
        );
        let mut other = node();
        other["resourcePath"] = json!(null);
        other["detailsUrl"] = json!(format!("https://github.com.invalid/octo/app/runs/{JOB}"));
        assert!(
            unacquired_hosted_job(&gh, REPO, &other, SHA)
                .await
                .is_none()
        );
        assert!(
            unacquired_hosted_job(&gh, ("../octo", "app"), &node(), SHA)
                .await
                .is_none()
        );
        assert!(gh.calls.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn sends_only_the_specific_job_rerun_request() {
        let gh = Fake::default();
        assert!(rerun_job(&gh, REPO, 0).await.is_err());
        assert!(rerun_job(&gh, REPO, JOB).await.is_ok());
        assert_eq!(
            *gh.calls.lock().unwrap(),
            [(
                Method::Post,
                format!("/repos/octo/app/actions/jobs/{JOB}/rerun")
            )]
        );
    }
}
