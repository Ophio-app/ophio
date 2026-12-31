// SPDX-License-Identifier: Apache-2.0
use super::*;
use crate::github::pr_view;
use ports::github::GithubError;
use serde_json::json;

const ON: (&str, &str) = ("octo", "app");
const JOB: u64 = 52_000_000_001;
const START: &str = "2026-03-01T20:29:59Z";
const END: &str = "2026-03-01T20:30:01Z";

fn run(id: u64) -> Value {
    json!({
        "__typename": "CheckRun", "name": "test", "isRequired": true,
        "status": "COMPLETED", "conclusion": "FAILURE", "resourcePath": format!("/octo/app/actions/runs/17/job/{id}"),
        "startedAt": START, "completedAt": END, "checkSuite": {"app": {"databaseId": 15368}},
        "detailsUrl": "https://github.com/other/project/actions/runs/4/job/1"
    })
}

fn pr(nodes: Value) -> Value {
    json!({
        "number": 7, "headRefOid": "abc", "mergeStateStatus": "UNSTABLE",
        "commits": {"nodes": [{"commit": {"statusCheckRollup": {"contexts": {"nodes": nodes}}}}]}
    })
}

fn view(pr: &Value) -> GithubPrView {
    pr_view(&json!({"pullRequest": pr})).unwrap()
}

#[derive(Debug)]
struct Fake {
    calls: Mutex<Vec<String>>,
    delay: Duration,
    job: Value,
    annotations: Value,
}

impl Default for Fake {
    fn default() -> Self {
        Self {
            calls: Mutex::default(),
            delay: Duration::ZERO,
            job: json!({
                "id": JOB, "status": "completed", "conclusion": "failure", "runner_id": 0,
                "steps": [], "started_at": START, "completed_at": END
            }),
            annotations: json!([{
                "path": ".github", "annotation_level": "failure",
                "message": "The job was not started because recent account payments have failed or your spending limit needs to be increased. Please check the 'Billing & plans' section in your settings"
            }]),
        }
    }
}

#[async_trait::async_trait]
impl Github for Fake {
    async fn graphql(&self, _: &str, _: Value) -> Result<Value, GithubError> {
        panic!("the pull request was already read")
    }

    async fn rest(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> Result<Value, GithubError> {
        assert_eq!(method, Method::Get);
        assert!(body.is_none());
        self.calls.lock().unwrap().push(path.into());
        tokio::time::sleep(self.delay).await;
        let answer = if path.ends_with("/annotations") {
            &self.annotations
        } else {
            &self.job
        };
        if answer.is_null() {
            return Err(GithubError::NotSignedIn);
        }
        Ok(answer.clone())
    }
}

#[tokio::test]
async fn only_the_job_github_did_not_start_moves_from_failed_to_pending() {
    let gh = Fake::default();
    let mut blocked = run(JOB);
    blocked["resourcePath"] = json!(format!("/octo/app/runs/{JOB}?check_suite_focus=true"));
    let pr = pr(json!([
        null,
        {"__typename": "StatusContext", "context": "test", "state": "ERROR"},
        blocked,
        run(JOB + 1),
        {"__typename": "CheckRun", "name": "build", "status": "COMPLETED", "conclusion": "SUCCESS"},
        {"__typename": "CheckRun", "name": "docs", "status": "QUEUED"}
    ]));
    let mut got = view(&pr);
    assert_eq!(got.summary.failed, 3);
    assert!(got.mergeable);
    let mut expected = got.checks.clone();
    expected[1].billing_blocked = true;
    expected[1].state = CheckState::Pending;
    classify(&gh, ON, &pr, &mut got, &EvidenceCache::default()).await;
    assert_eq!(got.checks, expected);
    let s = &got.summary;
    assert_eq!((s.passed, s.failed, s.pending), (1, 2, 2));
    assert!(s.billing_blocked && !got.mergeable);
    assert!(got.blocked.unwrap().contains("billing"));
    assert_eq!(
        *gh.calls.lock().unwrap(),
        [
            "/repos/octo/app/actions/jobs/52000000001",
            "/repos/octo/app/check-runs/52000000001/annotations",
            "/repos/octo/app/actions/jobs/52000000002",
        ]
    );
}

#[tokio::test]
async fn a_refusal_github_took_its_time_over_is_still_a_refusal() {
    for end in [
        "2026-03-01T20:30:01Z",
        "2026-03-01T20:30:12Z",
        "2026-03-01T20:30:19Z",
        "2026-03-01T20:31:59Z",
    ] {
        let mut gh = Fake::default();
        gh.job["completed_at"] = json!(end);
        let mut slow = run(JOB);
        slow["completedAt"] = json!(end);
        let pr = pr(json!([slow]));
        let mut got = view(&pr);
        assert_eq!(got.summary.failed, 1, "{end}");
        classify(&gh, ON, &pr, &mut got, &EvidenceCache::default()).await;
        let s = &got.summary;
        assert_eq!((s.failed, s.pending), (0, 1), "{end}");
        assert!(s.billing_blocked, "{end}");
    }
}

#[tokio::test]
async fn links_and_check_names_never_identify_an_actions_job() {
    let gh = Fake::default();
    let mut nodes = Vec::new();
    for (path, value) in [
        ("/checkSuite/app/databaseId", json!(42)),
        ("/resourcePath", json!("/octo/else/runs/1")),
        ("/resourcePath", json!("/octo/app/runs/1/annotations")),
        ("/startedAt", json!(null)),
        ("/completedAt", json!("2026-03-01T20:34:00Z")),
        ("/conclusion", json!("CANCELLED")),
    ] {
        let mut node = run(JOB);
        node["detailsUrl"] = json!(format!(
            "https://github.com/octo/app/actions/runs/1/job/{JOB}"
        ));
        *node.pointer_mut(path).unwrap() = value;
        nodes.push(node);
    }
    let pr = pr(json!(nodes));
    let mut got = view(&pr);
    classify(&gh, ON, &pr, &mut got, &EvidenceCache::default()).await;
    assert_eq!(got, view(&pr));
    assert!(gh.calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_real_runner_or_incomplete_job_proof_never_even_reads_annotations() {
    let pr = pr(json!([run(JOB)]));
    for (key, value) in [
        ("id", json!(JOB + 1)),
        ("runner_id", json!(10)),
        ("runner_id", Value::Null),
        ("steps", json!([{"name": "forged annotation"}])),
        ("steps", Value::Null),
        ("started_at", json!("2026-03-01T20:30:02Z")),
        ("completed_at", json!("2026-03-01T20:34:00Z")),
        ("started_at", json!("bad date")),
        ("status", json!("queued")),
        ("conclusion", json!("cancelled")),
    ] {
        let mut gh = Fake::default();
        gh.job[key] = value;
        let mut got = view(&pr);
        classify(&gh, ON, &pr, &mut got, &EvidenceCache::default()).await;
        assert_eq!(got, view(&pr), "{key}");
        assert_eq!(gh.calls.lock().unwrap().len(), 1, "{key}");
    }
}

#[tokio::test]
async fn annotation_must_be_the_single_exact_github_failure() {
    let pr = pr(json!([run(JOB)]));
    let example = Fake::default();
    let good = &example.annotations[0];
    for annotations in [
        json!([]),
        json!([good, good]),
        json!([{"path":"src/test.rs", "annotation_level":"failure", "message":good["message"]}]),
        json!([{"path":".github", "annotation_level":"warning", "message":good["message"]}]),
        json!([{"path":".github", "annotation_level":"failure", "message":format!("{}!", good["message"].as_str().unwrap())}]),
    ] {
        let gh = Fake {
            annotations,
            ..Fake::default()
        };
        let mut got = view(&pr);
        classify(&gh, ON, &pr, &mut got, &EvidenceCache::default()).await;
        assert_eq!(got, view(&pr));
        assert_eq!(gh.calls.lock().unwrap().len(), 2);
    }
}

#[tokio::test]
async fn concurrent_readers_share_evidence_only_for_the_same_hub_repo_and_job() {
    let pr = pr(json!([run(JOB)]));
    let cache = EvidenceCache::default();
    let gh = Fake::default();
    let (mut a, mut b) = (view(&pr), view(&pr));
    tokio::join!(
        classify(&gh, ON, &pr, &mut a, &cache),
        classify(&gh, ("Octo", "App"), &pr, &mut b, &cache)
    );
    assert!(a.summary.billing_blocked && b.summary.billing_blocked);
    assert_eq!(gh.calls.lock().unwrap().len(), 2);
    let other = Fake {
        job: Value::Null,
        ..Fake::default()
    };
    for (on, hub) in [(("octo", "else"), &cache), (ON, &EvidenceCache::default())] {
        let mut pr = pr.clone();
        pr["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["contexts"]["nodes"][0]["resourcePath"] =
            json!(format!("/{}/{}/runs/{JOB}", on.0, on.1));
        let mut got = view(&pr);
        classify(&other, on, &pr, &mut got, hub).await;
        assert_eq!(got, view(&pr));
    }
    assert_eq!(other.calls.lock().unwrap().len(), 2);
}

#[tokio::test(start_paused = true)]
async fn unreadable_annotations_do_not_hide_failures_or_stick_after_recovery() {
    let cache = EvidenceCache::default();
    let pr = pr(json!([run(JOB)]));
    let mut got = view(&pr);
    let gh = Fake {
        annotations: Value::Null,
        ..Fake::default()
    };
    for _ in 0..2 {
        classify(&gh, ON, &pr, &mut got, &cache).await;
        assert_eq!(got, view(&pr));
    }
    assert_eq!(gh.calls.lock().unwrap().len(), 2);
    tokio::time::advance(RETRY_AFTER).await;
    classify(&Fake::default(), ON, &pr, &mut got, &cache).await;
    assert!(got.summary.billing_blocked);
}

#[tokio::test]
async fn repository_parts_cannot_change_the_api_path() {
    let gh = Fake::default();
    let pr = pr(json!([run(JOB)]));
    for on in [
        ("..", "app"),
        ("octo", "app/../else"),
        ("octo", "app?ref=x"),
    ] {
        let mut got = view(&pr);
        classify(&gh, on, &pr, &mut got, &EvidenceCache::default()).await;
        assert_eq!(got, view(&pr));
    }
    assert!(gh.calls.lock().unwrap().is_empty());
}

#[tokio::test(start_paused = true)]
async fn both_reads_and_all_jobs_share_one_deadline() {
    let delay = Duration::from_secs(3);
    let gh = Fake {
        delay,
        ..Fake::default()
    };
    let pr = pr(json!([run(JOB), run(JOB + 1)]));
    let mut got = view(&pr);
    let started = Instant::now();
    classify(&gh, ON, &pr, &mut got, &EvidenceCache::default()).await;
    assert!(started.elapsed() < delay * 2);
    assert_eq!(got, view(&pr));
    assert_eq!(gh.calls.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn big_rollups_cannot_force_a_probe_for_every_job_in_one_read() {
    let gh = Fake::default();
    let cache = EvidenceCache::default();
    let pr = pr(json!((1..=100).map(run).collect::<Vec<_>>()));
    let mut got = view(&pr);
    for pass in 1..=2 {
        classify(&gh, ON, &pr, &mut got, &cache).await;
        assert_eq!(got, view(&pr));
        assert_eq!(gh.calls.lock().unwrap().len(), pass * MAX_PROBES);
    }
}
