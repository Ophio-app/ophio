// SPDX-License-Identifier: Apache-2.0
//! Health facts come from the computer, saved observations and task state.
//! This never starts an agent, asks an update server, or reruns a check.

use std::{cmp::Reverse, collections::HashSet, path::Path};

use crate::hub::CompanionHub;
use protocol::{
    ApprovalId, ProjectId, RunId, TaskId,
    agent_updates::{AgentCopy, AgentUpdateMode},
    capability::{
        AccountReadiness, Availability, HarnessInfo, HarnessKind, IntegrationLevel, UsageLimit,
    },
    checks::{CheckJob, CheckJobPurpose, CheckJobState, CheckOutcome, ProjectChecks},
    health_facts::{HealthFact, HealthKind, HealthSeverity},
    model::{Approval, ApprovalState, AttentionKind, Project, TaskState},
    releases::{ReleaseCheckView, Version, newer_than},
    system::DiskStats,
    time::Timestamp,
};
use serde::Deserialize;

const DAY_MS: i64 = 24 * 60 * 60 * 1_000;
const GB: u64 = 1_000_000_000;

pub(super) async fn collect_health(hub: &CompanionHub, now: Timestamp) -> Vec<HealthFact> {
    let mut facts = Vec::new();
    let projects = hub
        .read(|r| r.list::<Project>("project"))
        .unwrap_or_else(|_| {
            tracing::warn!("Health check could not read registered projects");
            Vec::new()
        });
    let configured: HashSet<HarnessKind> =
        projects.iter().filter_map(|p| p.default_harness).collect();
    if let Ok(Some(harnesses)) = hub.read(|r| r.get::<Vec<HarnessInfo>>("meta", crate::CATALOG)) {
        for info in &harnesses {
            facts.extend(agent_readiness(info, configured.contains(&info.kind)));
            facts.extend(usage_fact(info.kind, info.usage_limit.as_ref(), now));
        }
    }
    if let Ok(view) = hub.agent_updates_view()
        && view.mode != AgentUpdateMode::Never
    {
        facts.extend(view.agents.iter().filter_map(agent_update));
    }
    if let Ok(view) = hub.release_check_view() {
        facts.extend(ophio_update(&view));
    }

    let registered = projects.iter().map(|p| p.project_id).collect();
    match hub.read(|r| task_facts(r, &registered, now)) {
        Ok(tasks) => facts.extend(tasks),
        Err(_) => tracing::warn!("Health check could not read task state"),
    }
    for project in &projects {
        match hub.read(|r| {
            let Some(checks) = r.project_checks(project.project_id)? else {
                return Ok(Vec::new());
            };
            if !checks.checks.iter().any(|check| check.enabled) {
                return Ok(Vec::new());
            }
            Ok(project_check_facts(
                project,
                &checks,
                r.project_check_jobs(project.project_id)?,
            ))
        }) {
            Ok(checks) => facts.extend(checks),
            Err(_) => tracing::warn!("Health check could not read a project's check results"),
        }
    }
    if let Some(sampler) = &hub.inner.system {
        let stats = sampler.stats(&*hub.inner.clock).await;
        facts.extend(disk_fact(
            "Ophio's data",
            None,
            &hub.inner.data,
            &stats.disks,
        ));
        for project in &projects {
            facts.extend(disk_fact(
                &format!("the project “{}”", label(&project.name)),
                Some(project.project_id),
                Path::new(&project.host_path),
                &stats.disks,
            ));
        }
    }

    match hub.read(|r| super::weekly_struggle::facts(r, &projects, now)) {
        Ok(weekly) => facts.extend(weekly),
        Err(_) => tracing::warn!("Health check could not read recent Receipt summaries"),
    }
    facts
}

fn fact(kind: HealthKind, severity: HealthSeverity, line: impl Into<String>) -> HealthFact {
    HealthFact {
        kind,
        severity,
        line: line.into(),
        project: None,
        task: None,
        weekly_struggle: None,
    }
}

fn agent_readiness(info: &HarnessInfo, configured: bool) -> Vec<HealthFact> {
    // A tool this owner hasn't set up is not a broken installation. Only
    // managed tools can start tasks, so omit terminal-only/unsupported entries.
    if info.integration != IntegrationLevel::Managed
        || (!info.installed.is_available() && !configured && info.native_version.is_none())
    {
        return Vec::new();
    }
    let name = info.kind.display_name();
    if !info.installed.is_available() {
        return vec![fact(
            HealthKind::AgentReadiness,
            readiness_severity(&info.installed),
            if matches!(info.installed, Availability::Unknown { .. }) {
                format!("Ophio could not confirm that {name} is installed.")
            } else {
                format!("Ophio could not use the {name} installation. Check its setup in Settings.")
            },
        )];
    }
    let (sign_in, line) = match &info.account {
        AccountReadiness::SignedIn { .. } => {
            (HealthSeverity::Fine, format!("{name} is signed in."))
        }
        AccountReadiness::SignedOut { .. } => (
            HealthSeverity::NeedsYou,
            format!("Sign in to {name} before starting work with it."),
        ),
        AccountReadiness::Unknown { .. } => (
            HealthSeverity::WorthALook,
            format!("Ophio could not confirm whether {name} is signed in."),
        ),
    };
    let mut facts = vec![fact(HealthKind::AgentSignIn, sign_in, line)];
    let start = &info.capabilities.start_run;
    // A missing sign-in can be the same setup problem the start check sees.
    if sign_in == HealthSeverity::NeedsYou
        && matches!(start, Availability::PermissionMissing { .. })
    {
        return facts;
    }
    let line = match start {
        Availability::Available => {
            format!("Ophio's readiness check says it can start tasks with {name}.")
        }
        Availability::Unknown { .. } => {
            format!("Ophio could not confirm that it can start tasks with {name}.")
        }
        _ => format!("Ophio cannot start tasks with {name}. Check its setup in Settings."),
    };
    facts.push(fact(
        HealthKind::AgentReadiness,
        readiness_severity(start),
        line,
    ));
    facts
}

fn readiness_severity(availability: &Availability) -> HealthSeverity {
    match availability {
        Availability::Available => HealthSeverity::Fine,
        Availability::PermissionMissing { .. } | Availability::Revoked => HealthSeverity::NeedsYou,
        _ => HealthSeverity::WorthALook,
    }
}

fn agent_update(agent: &AgentCopy) -> Option<HealthFact> {
    let name = agent.harness.display_name();
    let installed = agent.installed_version.as_deref()?;
    if let Some(latest) = agent.latest_version.as_deref()
        && let Some(version) = newer_than(latest, installed)
    {
        let next = if agent.update_supported {
            ""
        } else {
            " Update it on this computer."
        };
        return Some(fact(
            HealthKind::AgentUpdate,
            HealthSeverity::WorthALook,
            format!("{name} has an update to version {version}.{next}"),
        ));
    }
    // A pinned or unsupported installation stores a problem by design.
    if agent.update_supported && agent.problem.is_some() {
        return Some(fact(
            HealthKind::AgentUpdate,
            HealthSeverity::WorthALook,
            format!(
                "Ophio recorded a problem checking or updating {name}. See its update details in Settings."
            ),
        ));
    }
    // Absent, unparseable or pre-release information does not prove that the
    // installed tool is current. Do not print arbitrary version text either.
    let latest = Version::parse(agent.latest_version.as_deref()?)?;
    if agent.checked_at.is_none() || !latest.stable() || Version::parse(installed).is_none() {
        return None;
    }
    Some(fact(
        HealthKind::AgentUpdate,
        HealthSeverity::Fine,
        format!("The last update check found no newer stable version of {name}."),
    ))
}

fn ophio_update(view: &ReleaseCheckView) -> Option<HealthFact> {
    if !view.enabled || view.checked_at.is_none() {
        return None;
    }
    let (severity, line) = match &view.newer {
        Some(release) => (
            HealthSeverity::WorthALook,
            format!(
                "Ophio version {} is available for this computer.",
                Version::parse(&release.version)?
            ),
        ),
        None if Version::parse(&view.installed).is_some() => (
            HealthSeverity::Fine,
            "The last update check found no newer version of Ophio.".to_string(),
        ),
        None => return None,
    };
    Some(fact(HealthKind::OphioUpdate, severity, line))
}

fn usage_fact(kind: HarnessKind, limit: Option<&UsageLimit>, now: Timestamp) -> Option<HealthFact> {
    let limit = limit?;
    if limit.resets_at.is_some_and(|at| at <= now) {
        return None;
    }
    Some(fact(
        HealthKind::UsageLimit,
        HealthSeverity::WorthALook,
        format!(
            "{} last reported that its account reached a usage limit.",
            kind.display_name()
        ),
    ))
}

fn disk_fact(
    name: &str,
    project: Option<ProjectId>,
    path: &Path,
    disks: &[DiskStats],
) -> Option<HealthFact> {
    let disk = matching_disk(path, disks)?;
    let available = disk.total - disk.used;
    let severity = disk_severity(available, disk.total);
    let space = if available < GB {
        "less than 1 gigabyte".to_string()
    } else {
        format!("{:.1} gigabytes", available as f64 / GB as f64)
    };
    let mut result = fact(
        HealthKind::DiskSpace,
        severity,
        format!("The drive for {name} has {space} free."),
    );
    result.project = project;
    Some(result)
}

fn disk_severity(available: u64, total: u64) -> HealthSeverity {
    if available < GB {
        HealthSeverity::NeedsYou
    } else if available < 5 * GB || (available < 10 * GB && available < total / 10) {
        HealthSeverity::WorthALook
    } else {
        HealthSeverity::Fine
    }
}

fn path_for_disk_match(path: &Path) -> std::borrow::Cow<'_, Path> {
    #[cfg(windows)]
    {
        // Registered paths may use the Windows verbatim prefix, but the
        // monitor reports ordinary drive roots. Drive letters ignore case.
        let path = path.to_string_lossy();
        let path = path.strip_prefix(r"\\?\").unwrap_or(&path).to_lowercase();
        std::borrow::Cow::Owned(std::path::PathBuf::from(path.replace('/', "\\")))
    }
    #[cfg(not(windows))]
    {
        std::borrow::Cow::Borrowed(path)
    }
}

fn matching_disk<'a>(path: &Path, disks: &'a [DiskStats]) -> Option<&'a DiskStats> {
    let path = path_for_disk_match(path);
    if !path.is_absolute() {
        return None;
    }
    // Match components: `/work2` is not on the `/work` mount. Prefer the
    // closest reported mount. The monitor omits volumes it couldn't read.
    let (disk, _) = disks
        .iter()
        .filter_map(|disk| {
            let mount = path_for_disk_match(Path::new(&disk.mount));
            (mount.is_absolute() && path.starts_with(&mount))
                .then(|| (disk, mount.components().count()))
        })
        .max_by_key(|(_, components)| *components)?;
    (disk.total > 0 && disk.used <= disk.total).then_some(disk)
}

// Read only needed fields from what can be a long task and attention history.
#[derive(Deserialize)]
struct TaskStatus {
    task_id: TaskId,
    project_id: ProjectId,
    title: String,
    state: TaskState,
    current_run: Option<RunId>,
    attention_count: u32,
}

#[derive(Deserialize)]
struct WaitStatus {
    kind: AttentionKind,
    approval_id: Option<ApprovalId>,
    created_at: Timestamp,
    resolved_at: Option<Timestamp>,
}

fn task_facts(
    r: &store::Read<'_>,
    registered: &HashSet<ProjectId>,
    now: Timestamp,
) -> store::Result<Vec<HealthFact>> {
    let mut facts = Vec::new();
    for task in r.list::<TaskStatus>("task")? {
        if !registered.contains(&task.project_id) || task.state == TaskState::Archived {
            continue;
        }
        if task.state == TaskState::ReconciliationRequired {
            facts.push(reconciliation(&task));
            continue;
        }
        if task.attention_count == 0 && task.state != TaskState::AwaitingDecision {
            continue;
        }
        let mut waiting_since = None;
        for wait in r.task_attention::<WaitStatus>(task.task_id)? {
            let since = match wait.kind {
                AttentionKind::WaitingForYou if wait.resolved_at.is_none() => Some(wait.created_at),
                AttentionKind::Approval | AttentionKind::Question
                    if wait.resolved_at.is_none() || task.state == TaskState::AwaitingDecision =>
                {
                    match wait.approval_id {
                        Some(id) => r.get::<Approval>("approval", id)?.and_then(|approval| {
                            let current = task.current_run == Some(approval.run_id);
                            (approval.task_id == task.task_id
                                && approval.state == ApprovalState::Pending
                                && approval.expires_at.is_none_or(|at| at > now)
                                && (wait.resolved_at.is_none() || current))
                                .then_some(approval.requested_at)
                        }),
                        None => None,
                    }
                }
                _ => None,
            };
            if let Some(since) = since {
                waiting_since = Some(waiting_since.map_or(since, |old: Timestamp| old.min(since)));
            }
        }
        facts.extend(waiting_fact(&task, waiting_since, now));
    }
    Ok(facts)
}

fn waiting_fact(task: &TaskStatus, since: Option<Timestamp>, now: Timestamp) -> Option<HealthFact> {
    // Ordinary waits already have their own alerts. The health report only
    // calls attention to ones that have lasted at least a day.
    if now.0.saturating_sub(since?.0) < DAY_MS {
        return None;
    }
    Some(task_fact(
        task,
        HealthKind::TaskWaiting,
        format!(
            "“{}” has been waiting for you for at least a day.",
            label(&task.title)
        ),
    ))
}

fn reconciliation(task: &TaskStatus) -> HealthFact {
    task_fact(
        task,
        HealthKind::TaskReconciliation,
        format!(
            "Ophio could not confirm the outcome of “{}”. Review its receipt before trying again.",
            label(&task.title)
        ),
    )
}

fn task_fact(task: &TaskStatus, kind: HealthKind, line: String) -> HealthFact {
    HealthFact {
        project: Some(task.project_id),
        task: Some(task.task_id),
        weekly_struggle: None,
        ..fact(kind, HealthSeverity::NeedsYou, line)
    }
}

fn project_check_facts(
    project: &Project,
    checks: &ProjectChecks,
    mut jobs: Vec<CheckJob>,
) -> Vec<HealthFact> {
    // Go newest first. A draft proof, skipped check or stopped process does
    // not replace the last actual result for an enabled, approved check.
    jobs.retain(|job| {
        job.state == CheckJobState::Finished
            && job.checks_version == checks.version
            && !matches!(job.purpose, CheckJobPurpose::DraftProof { .. })
    });
    jobs.sort_by_key(|job| Reverse((job.finished_at, job.created_at, job.id)));
    let mut seen = HashSet::new();
    let enabled: std::collections::HashMap<_, _> = checks
        .checks
        .iter()
        .filter(|check| check.enabled)
        .map(|check| (check.check_id, label(&check.name)))
        .collect();
    let name = label(&project.name);
    let mut facts = Vec::new();
    for job in jobs {
        for result in job.results {
            let (severity, status) = match result.outcome {
                CheckOutcome::Passed => (HealthSeverity::Fine, "passed"),
                CheckOutcome::Failed => (HealthSeverity::WorthALook, "failed"),
                CheckOutcome::TimedOut => (HealthSeverity::WorthALook, "timed out"),
                CheckOutcome::CouldNotRun { .. } => (HealthSeverity::WorthALook, "could not run"),
                CheckOutcome::SkippedPaths | CheckOutcome::Off | CheckOutcome::Stopped => continue,
            };
            if let Some(check) = enabled.get(&result.check_id)
                && seen.insert(result.check_id)
            {
                facts.push(HealthFact {
                    project: Some(project.project_id),
                    ..fact(
                        HealthKind::ProjectChecks,
                        severity,
                        format!(
                            "The last recorded result for “{check}” in “{name}” was: {status}."
                        ),
                    )
                });
            }
        }
        if seen.len() == enabled.len() {
            break;
        }
    }
    facts
}

/// User-provided labels are kept one line and short. A fact never embeds raw
/// check output, diagnostic messages, account labels or approval details.
fn label(text: &str) -> String {
    let plain = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = plain.chars().filter(|c| !c.is_control());
    let mut short: String = chars.by_ref().take(80).collect();
    if chars.next().is_some() {
        short.push('…');
    }
    short
}

#[cfg(test)]
mod tests {
    use super::*;
    use ports::HarnessAdapter;
    use protocol::{
        AttentionId, CheckDraftId, CheckId, CheckJobId,
        checks::{Check, CheckResult, CheckWhen, ChecksChangedBy},
        releases::NewerRelease,
    };
    use serde_json::json;

    #[tokio::test]
    async fn sign_in_does_not_share_account_details() {
        let mut info = crate::testing::FakeHarness::default().probe().await;
        info.account = AccountReadiness::SignedIn {
            account_label: Some("private account".into()),
            plan: Some("private plan".into()),
        };
        let signed_in = &agent_readiness(&info, true)[0];
        assert_eq!(signed_in.kind, HealthKind::AgentSignIn);
        assert_eq!(signed_in.severity, HealthSeverity::Fine);
        assert!(!signed_in.line.contains("private"));

        info.account = AccountReadiness::SignedOut {
            remedy: "private setup".into(),
        };
        info.capabilities.start_run = Availability::PermissionMissing {
            remedy: "sign in".into(),
        };
        let signed_out = agent_readiness(&info, true);
        assert_eq!(signed_out.len(), 1, "do not repeat the sign-in warning");
        assert_eq!(signed_out[0].kind, HealthKind::AgentSignIn);
        assert_eq!(signed_out[0].severity, HealthSeverity::NeedsYou);
        assert!(!signed_out[0].line.contains("private"));
        info.account = AccountReadiness::Unknown {
            reason: "private diagnostic".into(),
        };
        assert_eq!(
            agent_readiness(&info, true)[0].severity,
            HealthSeverity::WorthALook
        );
    }

    #[tokio::test]
    async fn readiness_flags_known_tools_not_optional_installations() {
        let mut info = crate::testing::FakeHarness::default().probe().await;
        assert_eq!(
            agent_readiness(&info, false)[1].severity,
            HealthSeverity::Fine
        );
        info.capabilities.start_run = Availability::Incompatible {
            reason: "private diagnostic".into(),
        };
        let start = &agent_readiness(&info, true)[1];
        assert_eq!(start.kind, HealthKind::AgentReadiness);
        assert_eq!(start.severity, HealthSeverity::WorthALook);
        assert!(!start.line.contains("private"));
        info.installed = Availability::PermissionMissing {
            remedy: "installed only if chosen".into(),
        };
        info.native_version = None;
        assert!(agent_readiness(&info, false).is_empty());
        assert_eq!(
            agent_readiness(&info, true)[0].severity,
            HealthSeverity::NeedsYou
        );
        info.integration = IntegrationLevel::TerminalOnly;
        assert!(agent_readiness(&info, true).is_empty());
    }

    #[test]
    fn agent_update_uses_cached_versions_not_text_order() {
        let mut agent = AgentCopy {
            harness: HarnessKind::Codex,
            version: Some("1.99.0".into()), // Not the version tasks actually use.
            installed_version: Some("1.9.0".into()),
            latest_version: Some("1.10.0".into()),
            update_supported: false,
            managed: false,
            released_models: Vec::new(),
            checked_at: Some(Timestamp(1)),
            problem: None,
        };
        let newer = agent_update(&agent).unwrap();
        assert_eq!(newer.kind, HealthKind::AgentUpdate);
        assert_eq!(newer.severity, HealthSeverity::WorthALook);
        assert!(newer.line.contains("1.10.0"));
        agent.installed_version = agent.latest_version.clone();
        assert_eq!(agent_update(&agent).unwrap().severity, HealthSeverity::Fine);
        agent.latest_version = Some("1.11.0-beta.1".into());
        assert!(agent_update(&agent).is_none());
        agent.problem = Some("private update diagnostic".into());
        assert!(
            agent_update(&agent).is_none(),
            "a pinned updater is not a failure"
        );
        agent.update_supported = true;
        let problem = agent_update(&agent).unwrap();
        assert_eq!(problem.severity, HealthSeverity::WorthALook);
        assert!(!problem.line.contains("private"));
    }

    #[test]
    fn ophio_update_never_claims_current_without_an_answer() {
        let mut release = ReleaseCheckView {
            enabled: true,
            installed: "0.1.0".into(),
            checking: true,
            ..Default::default()
        };
        assert!(ophio_update(&release).is_none());
        release.checked_at = Some(Timestamp(1));
        assert_eq!(
            ophio_update(&release).unwrap().severity,
            HealthSeverity::Fine
        );
        release.newer = Some(NewerRelease {
            version: "0.2.0".into(),
            url: "private URL".into(),
        });
        let update = ophio_update(&release).unwrap();
        assert_eq!(update.kind, HealthKind::OphioUpdate);
        assert_eq!(update.severity, HealthSeverity::WorthALook);
        assert!(!update.line.contains("private"));
        release.enabled = false;
        assert!(ophio_update(&release).is_none());
    }

    #[test]
    fn active_usage_limit_does_not_claim_starting_is_blocked() {
        let mut limit = UsageLimit {
            reached_at: Timestamp(1),
            resets_at: Some(Timestamp(10)),
        };
        let f = usage_fact(HarnessKind::Codex, Some(&limit), Timestamp(9)).unwrap();
        assert_eq!(f.kind, HealthKind::UsageLimit);
        assert_eq!(f.severity, HealthSeverity::WorthALook);
        assert!(usage_fact(HarnessKind::Codex, Some(&limit), Timestamp(10)).is_none());
        assert!(usage_fact(HarnessKind::Codex, None, Timestamp(10)).is_none());
        limit.resets_at = None;
        assert!(usage_fact(HarnessKind::Codex, Some(&limit), Timestamp(100)).is_some());
    }

    #[cfg(not(windows))]
    #[test]
    fn disk_uses_the_deepest_mount_and_reports_only_the_target() {
        let disks = [
            DiskStats {
                mount: "/".into(),
                total: 100 * GB,
                used: 40 * GB,
            },
            DiskStats {
                mount: "/work".into(),
                total: 100 * GB,
                used: 100 * GB,
            },
            DiskStats {
                mount: "/work/other".into(),
                total: 100 * GB,
                used: 93 * GB,
            },
        ];
        let project = ProjectId::new();
        let f = disk_fact("project", Some(project), Path::new("/work/product"), &disks).unwrap();
        assert_eq!(f.kind, HealthKind::DiskSpace);
        assert_eq!(f.severity, HealthSeverity::NeedsYou);
        assert_eq!(f.project, Some(project));
        assert!(!f.line.contains("/work"));
        assert_eq!(
            disk_fact(
                "project",
                Some(project),
                Path::new("/work/other/product"),
                &disks
            )
            .unwrap()
            .severity,
            HealthSeverity::WorthALook
        );
        assert_eq!(
            disk_fact("Ophio's data", None, Path::new("/work2"), &disks)
                .unwrap()
                .severity,
            HealthSeverity::Fine
        );
        assert!(matching_disk(Path::new("relative/path"), &disks).is_none());
        assert!(matching_disk(Path::new("/work"), &[]).is_none());
    }

    #[cfg(windows)]
    #[test]
    fn disk_matches_canonical_windows_project_paths() {
        let disks = [DiskStats {
            mount: "C:\\".into(),
            total: 100 * GB,
            used: 99 * GB,
        }];
        assert_eq!(
            matching_disk(Path::new(r"\\?\c:\work\repo"), &disks),
            Some(&disks[0])
        );
        assert!(matching_disk(Path::new(r"D:\work\repo"), &disks).is_none());
    }

    #[test]
    fn task_waiting_uses_actual_open_waits_and_reconciliation_is_immediate() {
        let dir = tempfile::tempdir().unwrap();
        let mut db =
            store::Store::open(dir.path().join("facts.sqlite"), Default::default()).unwrap();
        let project = ProjectId::new();
        let no_project = ProjectId::new();
        let now = Timestamp(DAY_MS + 10);
        let run = RunId::new();
        let (old, recent, resolved, expired, pending, unsure, archived, unregistered) = (
            TaskId::new(),
            TaskId::new(),
            TaskId::new(),
            TaskId::new(),
            TaskId::new(),
            TaskId::new(),
            TaskId::new(),
            TaskId::new(),
        );
        db.write(now, |tx| {
            for (task, project, state, attention_count) in [
                (old, project, TaskState::Completed, 1),
                (recent, project, TaskState::Working, 1),
                (resolved, project, TaskState::Completed, 1),
                (expired, project, TaskState::AwaitingDecision, 1),
                (pending, project, TaskState::AwaitingDecision, 0),
                (unsure, project, TaskState::ReconciliationRequired, 0),
                (archived, project, TaskState::Archived, 1),
                (unregistered, no_project, TaskState::ReconciliationRequired, 0),
            ] {
                tx.put("task", task, &json!({
                    "task_id": task, "project_id": project, "state":state, "current_run":run,
                    "title":"Synthetic\n task", "attention_count": attention_count,
                }))?;
            }
            for (task, created_at, resolved_at) in [
                (old, 10, None), (recent, 11, None), (resolved, 9, Some(12)), (archived, 1, None),
            ] {
                tx.put("attention", AttentionId::new(), &json!({
                    "kind":"waiting_for_you", "task_id": task, "created_at":created_at,
                    "resolved_at":resolved_at,
                }))?;
            }
            for (task, expires_at, resolved_at) in [(expired, Some(now), None), (pending, None, Some(now))] {
                let id = ApprovalId::new();
                tx.put("attention", AttentionId::new(), &json!({
                    "kind":"question", "task_id": task, "approval_id":id, "created_at":1,
                    "resolved_at": resolved_at,
                }))?;
                tx.put("approval", id, &json!({
                    "approval_id":id,"run_id":run,"task_id":task,"project_id":project,"native_request_id":"7",
                    "kind":"question","title":"private question","detail":null,"raw_request":null,"scope":"once",
                    "revision":1,"state":"pending","requested_at":1,"expires_at":expires_at,
                    "resolved_by":null,"resolved_at":null,
                }))?;
            }
            Ok(())
        }).unwrap();
        let facts = db
            .read(|r| task_facts(r, &HashSet::from([project]), now))
            .unwrap();
        let task_ids = |kind| {
            facts
                .iter()
                .filter(|f| f.kind == kind)
                .filter_map(|f| f.task)
                .collect::<HashSet<_>>()
        };
        assert_eq!(
            task_ids(HealthKind::TaskWaiting),
            HashSet::from([old, pending])
        );
        assert_eq!(
            task_ids(HealthKind::TaskReconciliation),
            HashSet::from([unsure])
        );
        assert!(
            facts
                .iter()
                .all(|f| f.project == Some(project) && f.severity == HealthSeverity::NeedsYou)
        );
        assert!(
            facts
                .iter()
                .all(|f| !f.line.contains(['\n', '\r']) && !f.line.contains("private"))
        );
    }

    fn check(id: CheckId, enabled: bool) -> Check {
        Check {
            check_id: id,
            name: "Lint".into(),
            about: String::new(),
            run: "private command".into(),
            setup: None,
            paths: Vec::new(),
            when: CheckWhen::EveryTask,
            timeout_secs: 60,
            network: false,
            inputs: Vec::new(),
            enabled,
            typical_secs: None,
        }
    }

    fn project() -> Project {
        Project {
            project_id: ProjectId::new(),
            name: "Example".into(),
            host_path: "/private/path".into(),
            default_harness: None,
            default_model: None,
            default_effort: None,
            chat_access: None,
            auto_start: None,
            active_writer: None,
            vcs: None,
            created_at: Timestamp(0),
            stage: None,
            one_off: false,
            home: false,
        }
    }

    #[test]
    fn project_checks_use_latest_enabled_result_not_drafts_skips_or_stale_versions() {
        let project = project();
        let active = CheckId::new();
        let disabled = CheckId::new();
        let checks = ProjectChecks {
            project_id: project.project_id,
            version: 2,
            checks: vec![check(active, true), check(disabled, false)],
            input_fingerprints: Vec::new(),
            changed_at: Timestamp(0),
            changed_by: ChecksChangedBy::Person { device_id: None },
        };
        let job = |time, version, check_id, outcome| CheckJob {
            id: CheckJobId::new(),
            project_id: project.project_id,
            task_id: None,
            run_id: None,
            purpose: CheckJobPurpose::AfterRun,
            checks_version: version,
            checks: Vec::new(),
            state: CheckJobState::Finished,
            process: None,
            created_at: Timestamp(time),
            started_at: Some(Timestamp(time)),
            finished_at: Some(Timestamp(time)),
            sandbox: None,
            message: None,
            results: vec![CheckResult {
                check_id,
                name: "old label".into(),
                outcome,
                duration_secs: 1.0,
                exit_code: None,
                output: "private output".into(),
                inputs_changed: Vec::new(),
            }],
        };
        let proof = CheckJob {
            purpose: CheckJobPurpose::DraftProof {
                draft_id: CheckDraftId::new(),
            },
            ..job(9, 2, active, CheckOutcome::Passed)
        };
        let mut jobs = vec![
            job(1, 2, active, CheckOutcome::Passed),
            job(3, 2, active, CheckOutcome::Failed),
            job(4, 2, active, CheckOutcome::SkippedPaths),
            job(6, 1, active, CheckOutcome::Passed),
            job(7, 2, disabled, CheckOutcome::Failed),
            proof,
        ];
        let facts = project_check_facts(&project, &checks, jobs.clone());
        assert_eq!(facts.len(), 1);
        let result = &facts[0];
        assert_eq!(result.kind, HealthKind::ProjectChecks);
        assert_eq!(result.project, Some(project.project_id));
        assert_eq!(result.severity, HealthSeverity::WorthALook);
        assert!(
            result.line.contains("Lint")
                && result.line.contains("failed")
                && !result.line.contains("private")
        );
        jobs.push(job(8, 2, active, CheckOutcome::Passed));
        assert_eq!(
            project_check_facts(&project, &checks, jobs)[0].severity,
            HealthSeverity::Fine
        );
    }
}
