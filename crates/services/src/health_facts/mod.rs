// SPDX-License-Identifier: Apache-2.0
//! Read-only companion observations. The scanner does not call agents, fetch
//! upstream information, or remove data. On Linux, `actions` also checks for
//! empty staging folders that a previous removal left behind.

pub(crate) mod actions;
mod app_cleanup;
#[cfg(target_os = "linux")]
mod fs_safety;
#[cfg(all(test, target_os = "linux"))]
pub(crate) use fs_safety::test_process_fixture;
mod health;
mod project_cleanup;
#[cfg(target_os = "linux")]
mod remove_linux;
mod weekly_struggle;

use crate::{CompanionHub, internal};
use protocol::{
    ProtocolError,
    health_facts::{CleanupClass, CleanupKind, HealthFactsReport, HealthKind, HealthSeverity},
    model::Project,
};
use serde::Serialize;
use std::{
    collections::BTreeMap,
    path::PathBuf,
    time::{Duration, Instant, SystemTime},
};

const KEEP_FOR: Duration = Duration::from_secs(300);
const RETRY_AFTER: Duration = Duration::from_secs(30);
const MAX_HEALTH_FACTS: usize = 256;
const MAX_CLEANUP_CANDIDATES: usize = 128;
const MAX_TEXT_BYTES: usize = 4096;
// The control connection will not carry a JSON frame over 1 MiB. Leave room
// for the surrounding result and for serialization of escaped text.
const JSON_BUDGET_PER_SECTION: usize = 256 * 1024;

#[derive(Default)]
pub(crate) struct ReportCache(tokio::sync::Mutex<ReportState>);

#[derive(Default)]
struct ReportState {
    last: Option<(Instant, HealthFactsReport)>,
    scan: Option<tokio::task::JoinHandle<Result<(Instant, HealthFactsReport), ProtocolError>>>,
    failure: Option<(Instant, ProtocolError)>,
}

impl CompanionHub {
    /// The scheduler can call the same collector when it needs fresh facts.
    pub(crate) async fn collect_health_facts(&self) -> Result<HealthFactsReport, ProtocolError> {
        let now = self.inner.clock.now();
        let roots = self.read(|r| {
            Ok(r.list::<Project>("project")?
                .into_iter()
                .filter(|p| !p.home && !p.one_off)
                .map(|p| PathBuf::from(p.host_path))
                .collect())
        })?;
        let (health, clean_app, clean_projects) = tokio::join!(
            health::collect_health(self, now),
            app_cleanup::app_candidates(self, now),
            tokio::task::spawn_blocking(move || project_cleanup::report_scan(
                roots,
                SystemTime::now(),
            )),
        );
        let mut report = HealthFactsReport {
            checked_at: now,
            health,
            cleanup: clean_app?,
            filesystem_cleanup_supported: cfg!(target_os = "linux"),
            truncated: false,
        };
        let (clean_projects, _stage_builds) =
            clean_projects.map_err(|_| internal("Project cleanup scan stopped"))?;
        #[cfg(target_os = "linux")]
        actions::sweep_staging(self, _stage_builds).await?;
        report.cleanup.extend(clean_projects);
        bound_report(&mut report);
        Ok(report)
    }

    pub(crate) async fn health_facts_report(
        &self,
    ) -> Result<(Option<Box<HealthFactsReport>>, bool), ProtocolError> {
        let mut state = self.inner.health_facts.0.lock().await;
        if state.scan.as_ref().is_some_and(|scan| scan.is_finished()) {
            let scan = state.scan.take().expect("finished scan exists");
            match scan
                .await
                .unwrap_or_else(|_| Err(internal("Health check stopped")))
            {
                Ok(result) => state.last = Some(result),
                Err(err) => state.failure = Some((Instant::now(), err)),
            }
        }
        if let Some((finished, err)) = &state.failure
            && finished.elapsed() < RETRY_AFTER
        {
            return Err(err.clone());
        }
        state.failure = None;
        // A large computer can take longer to scan than a phone query can
        // wait. Reuse the last complete result while one scan runs in the
        // background, rather than block the connection's request queue.
        if state.scan.is_none()
            && state
                .last
                .as_ref()
                .is_none_or(|(checked, _)| checked.elapsed() >= KEEP_FOR)
        {
            let hub = self.clone();
            state.scan = Some(tokio::spawn(async move {
                let report = hub.collect_health_facts().await?;
                Ok((Instant::now(), report))
            }));
        }
        Ok((
            state
                .last
                .as_ref()
                .map(|(_, report)| Box::new(report.clone())),
            state.scan.is_some(),
        ))
    }
}

fn bound_report(report: &mut HealthFactsReport) {
    // Never truncate a candidate's identity: a displayed path or ref must
    // always mean the location that was checked.
    let before = (report.health.len(), report.cleanup.len());
    report
        .health
        .retain(|fact| fact.line.len() <= MAX_TEXT_BYTES);
    report.cleanup.retain(|candidate| {
        [&candidate.location, &candidate.reason]
            .into_iter()
            .chain(candidate.evidence.branch.as_ref())
            .chain(candidate.evidence.saved_ref.as_ref())
            .chain(candidate.evidence.commit.as_ref())
            .all(|s| s.len() <= MAX_TEXT_BYTES)
    });
    report.health.sort_by_key(|f| std::cmp::Reverse(f.severity));
    // Show unsaved work before possible cleanup, regardless of observation order.
    report.cleanup.sort_by(|a, b| {
        (std::cmp::Reverse(a.class), a.kind, &a.location).cmp(&(
            std::cmp::Reverse(b.class),
            b.kind,
            &b.location,
        ))
    });
    bound_section(
        &mut report.health,
        MAX_HEALTH_FACTS,
        JSON_BUDGET_PER_SECTION,
    );
    let first_candidate = report
        .cleanup
        .partition_point(|c| c.class == CleanupClass::WarnOnly);
    let mut candidates = report.cleanup.split_off(first_candidate);
    // A computer can have hundreds of old branches. Keep those warnings
    // first, but not at the expense of every candidate for review.
    let reserved = candidates.len().min(MAX_CLEANUP_CANDIDATES / 4);
    let warning_budget = if reserved == 0 {
        JSON_BUDGET_PER_SECTION
    } else {
        JSON_BUDGET_PER_SECTION * 3 / 4
    };
    let used = bound_section(
        &mut report.cleanup,
        MAX_CLEANUP_CANDIDATES - reserved,
        warning_budget,
    );
    bound_section(
        &mut candidates,
        MAX_CLEANUP_CANDIDATES - report.cleanup.len(),
        JSON_BUDGET_PER_SECTION - used,
    );
    report.cleanup.extend(candidates);
    report.truncated = before != (report.health.len(), report.cleanup.len());
}

fn bound_section<T: Serialize>(entries: &mut Vec<T>, limit: usize, budget: usize) -> usize {
    entries.truncate(limit);
    let mut room = budget;
    entries.retain(|entry| {
        let Ok(json) = serde_json::to_vec(entry) else {
            return false;
        };
        if let Some(remaining) = room.checked_sub(json.len() + 1) {
            room = remaining;
            true
        } else {
            false
        }
    });
    budget - room
}

/// JSON for a later agent template, not the admin query result. Build it from
/// an allowlist of typed counts. Never pass through labels, paths, task IDs,
/// account names, messages, branch names, commit IDs, or evidence text.
pub fn agent_snapshot(report: &HealthFactsReport) -> serde_json::Value {
    #[derive(Serialize)]
    struct HealthCount {
        kind: HealthKind,
        severity: HealthSeverity,
        count: usize,
        affected_project_count: usize,
    }
    #[derive(Serialize)]
    struct CleanupCount {
        kind: CleanupKind,
        class: CleanupClass,
        count: usize,
        estimated_bytes: Option<u64>,
        oldest_idle_seconds: u64,
    }
    let mut health = BTreeMap::new();
    for f in &report.health {
        let (count, projects) = health
            .entry((f.kind, f.severity))
            .or_insert_with(|| (0, std::collections::BTreeSet::new()));
        *count += 1;
        projects.extend(f.project);
    }
    let weekly_struggle: Vec<_> = report
        .health
        .iter()
        .filter_map(|fact| fact.weekly_struggle.as_ref())
        .collect();
    let health: Vec<_> = health
        .into_iter()
        .map(|((kind, severity), (count, projects))| HealthCount {
            kind,
            severity,
            count,
            affected_project_count: projects.len(),
        })
        .collect();
    let mut cleanup = BTreeMap::new();
    for c in &report.cleanup {
        let summary = cleanup.entry((c.kind, c.class)).or_insert(CleanupCount {
            kind: c.kind,
            class: c.class,
            count: 0,
            estimated_bytes: None,
            oldest_idle_seconds: 0,
        });
        summary.count += 1;
        if let Some(bytes) = c.bytes {
            summary.estimated_bytes = Some(
                summary
                    .estimated_bytes
                    .unwrap_or(0)
                    .saturating_add(bytes)
                    .min(protocol::MAX_SAFE_INTEGER),
            );
        }
        summary.oldest_idle_seconds = summary
            .oldest_idle_seconds
            .max(c.idle_seconds)
            .min(protocol::MAX_SAFE_INTEGER);
    }
    let cleanup: Vec<_> = cleanup.into_values().collect();
    serde_json::json!({
        "version": 1,
        "checked_at": report.checked_at,
        "health": health,
        "weekly_struggle_by_anonymous_project": weekly_struggle,
        "cleanup": cleanup,
        "filesystem_cleanup_supported": report.filesystem_cleanup_supported,
        "truncated": report.truncated,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::{
        ProjectId, TaskId,
        health_facts::{CleanupCandidate, CleanupEvidence, HealthFact},
        time::Timestamp,
    };

    #[test]
    fn many_warnings_do_not_hide_every_candidate_for_review() {
        let candidate = CleanupCandidate {
            kind: CleanupKind::GitWorktree,
            class: CleanupClass::ProjectApproval,
            location: "/project/worktree".into(),
            bytes: None,
            idle_seconds: 500_000,
            reason: "Fixture".into(),
            evidence: CleanupEvidence::default(),
        };
        let warning = CleanupCandidate {
            kind: CleanupKind::UnpushedWork,
            class: CleanupClass::WarnOnly,
            ..candidate.clone()
        };
        let mut report = HealthFactsReport {
            checked_at: Timestamp(123),
            health: vec![],
            cleanup: vec![warning; MAX_CLEANUP_CANDIDATES + 1],
            filesystem_cleanup_supported: true,
            truncated: false,
        };
        report.cleanup.push(candidate.clone());
        bound_report(&mut report);
        assert!(report.truncated);
        assert_eq!(report.cleanup.len(), MAX_CLEANUP_CANDIDATES);
        assert_eq!(report.cleanup.last(), Some(&candidate));
    }

    #[test]
    fn the_agent_snapshot_only_serializes_typed_categories_and_counts() {
        let id = TaskId::new();
        let project = ProjectId::new();
        let fact = HealthFact {
            kind: HealthKind::AgentSignIn,
            severity: HealthSeverity::NeedsYou,
            line: "secret-in-health-line; contents-of-a-private-file".into(),
            project: Some(project),
            task: Some(id),
            weekly_struggle: None,
        };
        let report = HealthFactsReport {
            checked_at: Timestamp(123),
            health: vec![fact.clone(), fact],
            cleanup: vec![CleanupCandidate {
                kind: CleanupKind::CredentialCopy,
                class: CleanupClass::OphioLeftover,
                location: "/private/path-with-account-name".into(),
                bytes: Some(1024),
                idle_seconds: 500_000,
                reason: "secret-in-cleanup-reason".into(),
                evidence: CleanupEvidence {
                    commit: Some("private-commit-id".into()),
                    branch: Some("private-branch-name".into()),
                    saved_ref: Some("private-ref-name".into()),
                    task: Some(id),
                    ..CleanupEvidence::default()
                },
            }],
            filesystem_cleanup_supported: true,
            truncated: false,
        };
        let snapshot = agent_snapshot(&report);
        assert_eq!(
            snapshot,
            serde_json::json!({
                "version": 1,
                "checked_at": 123,
                "weekly_struggle_by_anonymous_project": [],
            "health": [{"kind": "agent_sign_in", "severity": "needs_you", "count": 2, "affected_project_count": 1}],
                "cleanup": [{"kind": "credential_copy", "class": "ophio_leftover", "count": 1, "estimated_bytes": 1024, "oldest_idle_seconds": 500_000}],
                "filesystem_cleanup_supported": true,
                "truncated": false,
            })
        );
        let json = snapshot.to_string();
        for value in ["secret", "private", &id.to_string(), &project.to_string()] {
            assert!(!json.contains(value));
        }
    }
}
