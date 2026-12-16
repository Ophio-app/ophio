// SPDX-License-Identifier: Apache-2.0
//! What happened since the last morning, for the Morning briefing: runs
//! that ended and how, what waits for the person, how each schedule's run
//! went, and the pull requests Ophio's tasks opened, as Ophio last read
//! them from GitHub. Counts by project; no task's title, no run's words and
//! nothing from an issue or pull request is read into it.
use super::schedules::used_by;
use super::{FactsFor, HOUR_MS, label, project_labels};
use crate::github::SETTINGS;
use protocol::github::{GithubMode, PrStage, PrState};
use protocol::model::{ApprovalState, Project, ReportStatus, RunState, TaskState};
use protocol::queue::QueueView;
use protocol::schedules::{Schedule, ScheduleOutcome, ScheduleRun, ScheduleTarget};
use protocol::time::Timestamp;
use protocol::{ProjectId, RunId, TaskId};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};

/// The most the window reaches back: a Monday morning sees the weekend.
const LONGEST_HOURS: i64 = 72;
/// The least: a second look on the same morning still sees the night.
const SHORTEST_HOURS: i64 = 12;
/// Without an earlier run.
const FIRST_HOURS: i64 = 24;
const MAX_PROJECTS: usize = 30;
const MAX_SCHEDULED: usize = 30;

pub(super) const MEANINGS: &[&str] = &[
    "`since` is where this look starts, in milliseconds since 1970, and `hours` how many hours that is: from when the last delivered briefing was queued, at least 12 and at most 72 hours back (24 hours if none was delivered).",
    "`projects`: each project where something happened or something waits, by the person's own name for it (Home is whole-computer work). Projects with nothing to say are only counted, in `quiet_projects`.",
    "`ended`: runs that ended since then. `completed` finished, `failed` ended with an error, `interrupted` stopped before finishing, `unclear_end` means Ophio couldn't tell and the person settles it. `needs_you` and `unfinished` are completed runs that said they need the person, or left work they could do.",
    "`running` counts runs still going now. `waiting_for_you`: `approvals` asked and not answered, `decisions` tasks stopped for the person's answer, `unclear_end` tasks whose end the person settles.",
    "`next_up`: `paused` is true when nothing starts there by itself; `waiting` counts tasks waiting in it.",
    "`github` is the project's GitHub workflow: `off`, `drafts` (the person marks pull requests ready and merges) or `through_merge` (Ophio merges green ones).",
    "`pull_requests` are those Ophio's own tasks opened or took over, as Ophio last read them: `open`, `ready_for_you` (green and waiting for the person), `checks_failing`, `conflicts`, `stuck` (the agent stopped trying and it needs the person), and `merged` or `closed` since then. Other pull requests and issues aren't in Ophio's records, so they aren't here.",
    "`scheduled`: each schedule's runs since then, by the person's own name for the schedule, with how it ended (`succeeded`, `failed`, `stopped`, `unanswered`, `not_started`, `skipped`, `refused`, or `running`), whether it reported nothing new, and how many findings it reported. What the findings say isn't here: the person reads them in the schedule's run.",
    "`truncated` is true when there was more than fits.",
];

#[derive(Deserialize)]
struct RunRow {
    task_id: TaskId,
    state: RunState,
    #[serde(default)]
    ended_at: Option<Timestamp>,
    #[serde(default)]
    outcome: Option<OutcomeRow>,
}

#[derive(Deserialize)]
struct OutcomeRow {
    #[serde(default)]
    report: Option<ReportRow>,
}

#[derive(Deserialize)]
struct ReportRow {
    status: ReportStatus,
}

#[derive(Deserialize)]
struct TaskRow {
    task_id: TaskId,
    project_id: ProjectId,
    state: TaskState,
    updated_at: Timestamp,
    #[serde(default)]
    github: Option<GithubRow>,
}

#[derive(Deserialize)]
struct GithubRow {
    #[serde(default)]
    pr: Option<PrRow>,
    #[serde(default)]
    stage: Option<PrStage>,
}

#[derive(Deserialize)]
struct PrRow {
    state: PrState,
    #[serde(default)]
    failed: u32,
    #[serde(default)]
    conflict: bool,
}

#[derive(Deserialize)]
struct ApprovalRow {
    project_id: ProjectId,
    state: ApprovalState,
}

#[derive(Deserialize)]
struct SettingsRow {
    mode: GithubMode,
}

#[derive(Serialize, Default, PartialEq)]
struct Ended {
    completed: u32,
    failed: u32,
    interrupted: u32,
    unclear_end: u32,
    needs_you: u32,
    unfinished: u32,
}

#[derive(Serialize, Default, PartialEq)]
struct Waiting {
    approvals: u32,
    decisions: u32,
    unclear_end: u32,
}

#[derive(Serialize, Default, PartialEq)]
struct NextUp {
    paused: bool,
    waiting: u32,
}

#[derive(Serialize, Default, PartialEq)]
struct Prs {
    open: u32,
    ready_for_you: u32,
    checks_failing: u32,
    conflicts: u32,
    stuck: u32,
    merged: u32,
    closed: u32,
}

#[derive(Serialize)]
struct Scheduled {
    schedule: String,
    outcome: ScheduleOutcome,
    nothing_new: bool,
    findings: usize,
}

#[derive(Serialize, Default)]
struct ProjectNight {
    project: String,
    ended: Ended,
    running: u32,
    waiting_for_you: Waiting,
    next_up: NextUp,
    github: GithubMode,
    pull_requests: Prs,
    scheduled: Vec<Scheduled>,
}

impl ProjectNight {
    fn quiet(&self) -> bool {
        self.ended == Ended::default()
            && self.running == 0
            && self.waiting_for_you == Waiting::default()
            && self.next_up.waiting == 0
            && self.pull_requests == Prs::default()
            && self.scheduled.is_empty()
    }
}

/// Where the look starts: from the last delivered briefing, within bounds.
fn since(about: FactsFor, now: Timestamp) -> Timestamp {
    let earliest = now.0 - LONGEST_HOURS * HOUR_MS;
    let latest = now.0 - SHORTEST_HOURS * HOUR_MS;
    Timestamp(match about.previous_run {
        Some(at) => at.0.clamp(earliest, latest),
        None => now.0 - FIRST_HOURS * HOUR_MS,
    })
}

struct Inputs {
    projects: Vec<Project>,
    runs: Vec<RunRow>,
    tasks: Vec<TaskRow>,
    approvals: Vec<ApprovalRow>,
    queues: Vec<QueueView>,
    settings: HashMap<String, GithubMode>,
    schedules: Vec<(Schedule, Vec<ScheduleRun>)>,
    used: HashMap<RunId, super::schedules::Used>,
}

pub(super) fn read(
    r: &store::Read<'_>,
    about: FactsFor,
    now: Timestamp,
) -> store::Result<serde_json::Value> {
    let schedules = crate::schedules::every_schedule(r)?;
    let wanted: HashSet<RunId> = schedules
        .iter()
        .flat_map(|(_, runs)| runs.iter().filter_map(|run| run.run_id))
        .collect();
    let inputs = Inputs {
        projects: r.list("project")?,
        runs: r.list("run")?,
        tasks: r.list("task")?,
        approvals: r.list("approval")?,
        queues: r.list("queue")?,
        settings: r
            .entries::<SettingsRow>(SETTINGS)?
            .into_iter()
            .map(|(id, s)| (id, s.mode))
            .collect(),
        used: used_by(r, &wanted)?,
        schedules,
    };
    Ok(build(inputs, about, now))
}

fn build(inputs: Inputs, about: FactsFor, now: Timestamp) -> serde_json::Value {
    let from = since(about, now);
    let labels = project_labels(&inputs.projects);
    let home = inputs
        .projects
        .iter()
        .find(|p| p.home)
        .map(|p| p.project_id);
    let mut by: BTreeMap<ProjectId, ProjectNight> = inputs
        .projects
        .iter()
        .filter(|p| about.project.is_none_or(|only| only == p.project_id))
        .filter_map(|p| {
            Some((
                p.project_id,
                ProjectNight {
                    project: labels.get(&p.project_id)?.clone(),
                    github: inputs
                        .settings
                        .get(&p.project_id.to_string())
                        .copied()
                        .unwrap_or_default(),
                    ..ProjectNight::default()
                },
            ))
        })
        .collect();
    let owners: HashMap<TaskId, ProjectId> = inputs
        .tasks
        .iter()
        .map(|t| (t.task_id, t.project_id))
        .collect();
    for run in &inputs.runs {
        let Some(night) = owners.get(&run.task_id).and_then(|p| by.get_mut(p)) else {
            continue;
        };
        let e = &mut night.ended;
        let in_window = run.ended_at.is_some_and(|at| at >= from && at <= now);
        match run.state {
            RunState::Completed if in_window => {
                e.completed += 1;
                match run
                    .outcome
                    .as_ref()
                    .and_then(|o| o.report.as_ref())
                    .map(|r| r.status)
                {
                    Some(ReportStatus::NeedsYou) => e.needs_you += 1,
                    Some(ReportStatus::Unfinished) => e.unfinished += 1,
                    _ => {}
                }
            }
            RunState::Failed if in_window => e.failed += 1,
            RunState::Interrupted if in_window => e.interrupted += 1,
            RunState::ReconciliationRequired if in_window => e.unclear_end += 1,
            RunState::Completed
            | RunState::Failed
            | RunState::Interrupted
            | RunState::ReconciliationRequired => {}
            RunState::Admitted
            | RunState::Dispatching
            | RunState::Working
            | RunState::AwaitingApproval
            | RunState::AwaitingInput
            | RunState::Stopping => night.running += 1,
        }
    }
    for task in &inputs.tasks {
        let Some(night) = by.get_mut(&task.project_id) else {
            continue;
        };
        match task.state {
            TaskState::AwaitingDecision => night.waiting_for_you.decisions += 1,
            TaskState::ReconciliationRequired => night.waiting_for_you.unclear_end += 1,
            _ => {}
        }
        let Some(github) = &task.github else {
            continue;
        };
        let Some(pr) = &github.pr else {
            continue;
        };
        let p = &mut night.pull_requests;
        let recent = task.updated_at >= from;
        match pr.state {
            PrState::Open => {
                p.open += 1;
                p.checks_failing += u32::from(pr.failed > 0);
                p.conflicts += u32::from(pr.conflict);
                p.ready_for_you += u32::from(github.stage == Some(PrStage::Ready));
                p.stuck += u32::from(github.stage == Some(PrStage::Capped));
            }
            PrState::Merged if recent => p.merged += 1,
            PrState::Closed if recent => p.closed += 1,
            PrState::Merged | PrState::Closed => {}
        }
    }
    for a in &inputs.approvals {
        if a.state == ApprovalState::Pending
            && let Some(night) = by.get_mut(&a.project_id)
        {
            night.waiting_for_you.approvals += 1;
        }
    }
    for q in &inputs.queues {
        if let Some(night) = by.get_mut(&q.project_id) {
            night.next_up.paused = q.paused;
            night.next_up.waiting = q.items.iter().filter(|i| i.is_pending()).count() as u32;
        }
    }
    let mut truncated = false;
    for (s, runs) in &inputs.schedules {
        let place = match &s.target {
            ScheduleTarget::Project { project_id } => Some(*project_id),
            ScheduleTarget::Computer => home,
            ScheduleTarget::Projects { .. } => None,
        };
        let Some(night) = place.and_then(|p| by.get_mut(&p)) else {
            continue;
        };
        for run in runs
            .iter()
            .filter(|r| r.fired_at >= from && r.fired_at <= now)
        {
            if night.scheduled.len() >= MAX_SCHEDULED {
                truncated = true;
                break;
            }
            let used = run.run_id.and_then(|id| inputs.used.get(&id));
            night.scheduled.push(Scheduled {
                schedule: label(&s.name).unwrap_or_else(|| "an unnamed schedule".into()),
                outcome: run.outcome,
                nothing_new: used.is_some_and(|u| u.nothing_new),
                findings: used.map_or(0, |u| u.findings),
            });
        }
    }
    let (busy, quiet): (Vec<ProjectNight>, Vec<ProjectNight>) =
        by.into_values().partition(|n| !n.quiet());
    let mut busy = busy;
    let weight = |n: &ProjectNight| {
        n.waiting_for_you.approvals
            + n.waiting_for_you.decisions
            + n.ended.failed
            + n.pull_requests.ready_for_you
            + n.pull_requests.checks_failing
    };
    busy.sort_by_key(|p| std::cmp::Reverse(weight(p)));
    truncated |= busy.len() > MAX_PROJECTS;
    busy.truncate(MAX_PROJECTS);
    serde_json::json!({
        "version": 1,
        "checked_at": now,
        "since": from,
        "hours": (now.0 - from.0) / HOUR_MS,
        "where": if about.project.is_some() { "project" } else { "computer" },
        "projects": busy,
        "quiet_projects": quiet.len(),
        "truncated": truncated,
    })
}

#[cfg(test)]
mod tests {
    use super::super::DAY_MS;
    use super::super::tests::*;
    use super::*;

    #[test]
    fn the_window_runs_from_the_last_run_within_bounds() {
        let now = Timestamp(100 * DAY_MS);
        let at = |h: i64| FactsFor {
            project: None,
            previous_run: Some(Timestamp(now.0 - h * HOUR_MS)),
        };
        assert_eq!(since(at(20), now).0, now.0 - 20 * HOUR_MS);
        assert_eq!(since(at(1), now).0, now.0 - 12 * HOUR_MS);
        assert_eq!(since(at(200), now).0, now.0 - 72 * HOUR_MS);
        assert_eq!(since(FactsFor::default(), now).0, now.0 - 24 * HOUR_MS);
    }

    #[test]
    fn counts_the_night_by_project_and_never_passes_on_its_words() {
        let now = Timestamp(100 * DAY_MS);
        let garden = project("Garden planner");
        let quiet = project("Quiet one");
        let task = |state: &str, github: serde_json::Value| -> TaskRow {
            serde_json::from_value(serde_json::json!({
                "task_id": TaskId::new(),
                "project_id": garden.project_id,
                "state": state,
                "title": TASK_TEXT,
                "updated_at": now.0 - HOUR_MS,
                "github": github,
            }))
            .unwrap()
        };
        let tasks = vec![
            task(
                "completed",
                serde_json::json!({
                    "link": {"kind": "new_pr"},
                    "pr": {"number": 7, "url": format!("https://github.com/{TOKEN}"), "state": "open", "draft": true, "head": KEY, "passed": 1, "failed": 2, "pending": 0, "unresolved": 0, "conflict": true},
                    "stage": "ready",
                }),
            ),
            task("awaiting_decision", serde_json::Value::Null),
        ];
        let run = |task_id: TaskId, state: &str, at: i64| -> RunRow {
            serde_json::from_value(serde_json::json!({
                "task_id": task_id,
                "state": state,
                "ended_at": at,
                "outcome": {"summary": TASK_TEXT, "report": {"status": "needs_you", "questions": [TASK_TEXT]}},
            }))
            .unwrap()
        };
        let runs = vec![
            run(tasks[0].task_id, "completed", now.0 - HOUR_MS),
            run(tasks[0].task_id, "failed", now.0 - 2 * HOUR_MS),
            // Before the window.
            run(tasks[0].task_id, "failed", now.0 - 30 * HOUR_MS),
            run(tasks[1].task_id, "working", now.0),
        ];
        let out = build(
            Inputs {
                projects: vec![garden.clone(), quiet],
                runs,
                tasks,
                approvals: Vec::new(),
                queues: Vec::new(),
                settings: HashMap::from([(garden.project_id.to_string(), GithubMode::Drafts)]),
                schedules: Vec::new(),
                used: HashMap::new(),
            },
            FactsFor::default(),
            now,
        );
        let text = out.to_string();
        assert_clean(&text);
        assert_eq!(out["hours"], 24);
        assert_eq!(out["quiet_projects"], 1);
        let night = &out["projects"][0];
        assert_eq!(night["project"], "Garden planner");
        assert_eq!(night["ended"]["completed"], 1);
        assert_eq!(night["ended"]["needs_you"], 1);
        assert_eq!(night["ended"]["failed"], 1);
        assert_eq!(night["running"], 1);
        assert_eq!(night["waiting_for_you"]["decisions"], 1);
        assert_eq!(night["github"], "drafts");
        assert_eq!(night["pull_requests"]["open"], 1);
        assert_eq!(night["pull_requests"]["ready_for_you"], 1);
        assert_eq!(night["pull_requests"]["checks_failing"], 1);
        assert_eq!(night["pull_requests"]["conflicts"], 1);
    }
}
