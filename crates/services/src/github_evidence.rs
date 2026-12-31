// SPDX-License-Identifier: Apache-2.0
//! A failed check can mean GitHub refused to start the job. A workflow can
//! write its own annotations, so trust this one only on a job with no runner
//! and no steps, identified by GitHub itself, never by a name or link alone.
use crate::github::{repo_key, timestamp};
use ports::github::{Github, Method};
use protocol::github::{CheckState, GithubPrView};
use serde_json::Value;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use tokio::sync::OnceCell;
use tokio::time::{Duration, Instant, timeout_at};

const GITHUB_ACTIONS: u64 = 15368;
pub(crate) const BILLING: &str = "The job was not started because recent account payments have failed or your spending limit needs to be increased. Please check the 'Billing & plans' section in your settings";

// At most eight extra GETs per pull request, with one shared time limit.
// Cached answers don't consume this allowance on the next poll.
const MAX_PROBES: usize = 4;
const READ_LIMIT: Duration = Duration::from_secs(4);
const MAX_CACHED: usize = 256;
const RETRY_AFTER: Duration = Duration::from_secs(60);
// GitHub usually refuses a job within ten seconds, but has taken twenty. This
// only limits which failures are looked up; it is no part of the proof.
const REFUSED_WITHIN_MS: i64 = 120_000;

/// One per hub. A rerun has a new job ID. Share even an in-flight lookup
/// between the watcher and the sheet, but never hold the cache lock for I/O.
#[derive(Debug, Default)]
pub(crate) struct EvidenceCache(Mutex<VecDeque<Arc<Lookup>>>);

#[derive(Debug)]
struct Lookup {
    repo: String,
    id: u64,
    at: Instant,
    // None inside the cell means the evidence couldn't be read. Back off
    // briefly rather than treating a missing answer as a lasting verdict.
    blocked: OnceCell<Option<bool>>,
}

impl EvidenceCache {
    fn lookup(&self, repo: &str, id: u64, can_probe: bool) -> Option<Arc<Lookup>> {
        let mut entries = self.0.lock().ok()?;
        entries.retain(|e| e.blocked.get() != Some(&None) || e.at.elapsed() < RETRY_AFTER);
        if let Some(entry) = entries.iter().find(|e| e.id == id && e.repo == repo) {
            return Some(Arc::clone(entry));
        }
        if !can_probe {
            return None;
        }
        if entries.len() >= MAX_CACHED {
            entries.pop_front();
        }
        let entry = Arc::new(Lookup {
            repo: repo.into(),
            id,
            at: Instant::now(),
            blocked: OnceCell::new(),
        });
        entries.push_back(Arc::clone(&entry));
        Some(entry)
    }
}

fn path_part(part: &str) -> bool {
    !matches!(part, "" | "." | "..")
        && part
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-._".contains(&b))
}

fn brief(start: &Value, end: &Value) -> bool {
    let start = timestamp(start).0;
    start > 0 && (0..=REFUSED_WITHIN_MS).contains(&(timestamp(end).0 - start))
}

fn candidate(node: &Value, repo: &str) -> Option<u64> {
    if node["__typename"] != "CheckRun"
        || node["status"] != "COMPLETED"
        || node["conclusion"] != "FAILURE"
        || node["checkSuite"]["app"]["databaseId"] != GITHUB_ACTIONS
        || !brief(&node["startedAt"], &node["completedAt"])
    {
        return None;
    }
    // CheckRun.databaseId is a GraphQL Int, too small for modern job IDs.
    // Take only the number from GitHub's own check path (or the built-in
    // Actions app's job path). Never request a URL returned by a check.
    let path = node["resourcePath"].as_str().or_else(|| {
        node["detailsUrl"]
            .as_str()?
            .strip_prefix("https://github.com")
    })?;
    let path = path.split('?').next()?.strip_prefix('/')?;
    let mut parts = path.splitn(3, '/');
    if repo_key(parts.next()?, parts.next()?) != repo {
        return None;
    }
    let rest = parts.next()?;
    let digits = if let Some(id) = rest.strip_prefix("runs/") {
        id
    } else {
        let (run, job) = rest.strip_prefix("actions/runs/")?.split_once("/job/")?;
        run.parse::<u64>().ok()?;
        job
    };
    digits.parse::<u64>().ok().filter(|n| *n != 0)
}

async fn probe(gh: &dyn Github, (owner, name): (&str, &str), id: u64) -> Option<bool> {
    let path = format!("/repos/{owner}/{name}/actions/jobs/{id}");
    let job = gh.rest(Method::Get, &path, None).await.ok()?;
    if job["id"] != id || job["status"] != "completed" {
        return None;
    }
    if job["conclusion"] != "failure"
        || job["runner_id"].as_u64() != Some(0)
        || !job["steps"].as_array().is_some_and(Vec::is_empty)
        || !brief(&job["started_at"], &job["completed_at"])
    {
        return Some(false);
    }
    let path = format!("/repos/{owner}/{name}/check-runs/{id}/annotations");
    let annotations = gh.rest(Method::Get, &path, None).await.ok()?;
    match annotations.as_array()?.as_slice() {
        [] => None, // GitHub may not have published the annotation yet.
        [one] => Some(
            one["path"] == ".github"
                && one["annotation_level"] == "failure"
                && one["message"] == BILLING,
        ),
        _ => Some(false),
    }
}

/// `pr` is the pullRequest that `pr_view` just parsed. Keep the two in the
/// same order, including legacy statuses and skipping unknown node kinds as
/// that parser does: different checks may have identical names and links.
pub(crate) async fn classify(
    gh: &dyn Github,
    on: (&str, &str),
    pr: &Value,
    view: &mut GithubPrView,
    cache: &EvidenceCache,
) {
    if view.summary.failed == 0 || !path_part(on.0) || !path_part(on.1) {
        return;
    }
    let nodes = &pr["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["contexts"]["nodes"];
    let Some(nodes) = nodes.as_array() else {
        return;
    };
    let checks = nodes
        .iter()
        .filter(|n| matches!(n["__typename"].as_str(), Some("CheckRun" | "StatusContext")));
    let repo = repo_key(on.0, on.1);
    let deadline = Instant::now() + READ_LIMIT;
    let mut remaining = MAX_PROBES;
    let mut deferred = Vec::new();
    for (node, check) in checks.zip(&mut view.checks) {
        if check.state != CheckState::Failed || node["name"] != check.name {
            continue;
        }
        let Some(id) = candidate(node, &repo) else {
            continue;
        };
        let can_probe = remaining > 0 && Instant::now() < deadline;
        let Some(entry) = cache.lookup(&repo, id, can_probe) else {
            if !can_probe {
                deferred.push(check);
            }
            continue;
        };
        let blocked = match entry.blocked.get() {
            Some(answer) => *answer,
            None if can_probe => {
                remaining -= 1;
                // The deadline also covers waiting on a concurrent reader.
                let lookup = entry.blocked.get_or_init(|| probe(gh, on, id));
                let Ok(answer) = timeout_at(deadline, lookup).await else {
                    let _ = entry.blocked.set(None);
                    continue;
                };
                *answer
            }
            None => {
                deferred.push(check);
                continue;
            }
        };
        if blocked == Some(true) {
            // Older clients must see neither a passed check nor a code failure.
            check.billing_blocked = true;
            check.state = CheckState::Pending;
            view.summary.billing_blocked = true;
            view.summary.failed -= 1;
            view.summary.pending += 1;
            view.mergeable = false;
            view.blocked.get_or_insert_with(|| "A billing issue kept GitHub from starting a check. Review Billing & plans on GitHub.".into());
        }
    }
    // After a verified refusal, other short Actions failures beyond this
    // poll's budget still need their own proof. Keep them pending (not
    // marked as billing) until the next poll, when cached jobs cost nothing.
    // A real failure or an unsuccessful probe remains a failure as usual.
    if view.summary.billing_blocked {
        for check in deferred {
            check.state = CheckState::Pending;
            view.summary.failed -= 1;
            view.summary.pending += 1;
        }
    }
}

#[cfg(test)]
#[path = "github_evidence_tests.rs"]
mod tests;
