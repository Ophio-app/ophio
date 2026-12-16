// SPDX-License-Identifier: Apache-2.0
//! Group the Receipt's already-counted notable tool failures, not timelines.

use protocol::{
    ProjectId, TaskId,
    health_facts::{
        HealthFact, HealthKind, HealthSeverity, StruggleCause, StruggleGroup, WeeklyStruggle,
    },
    model::{Project, RunStruggle},
    time::Timestamp,
};
use serde::Deserialize;
use std::collections::{BTreeMap, HashMap};

const WEEK_MS: i64 = 7 * 24 * 60 * 60 * 1000;

#[derive(Deserialize)]
struct RunProjection {
    task_id: TaskId,
    ended_at: Option<Timestamp>,
    outcome: Option<OutcomeProjection>,
}

#[derive(Deserialize)]
struct OutcomeProjection {
    struggle: Option<RunStruggle>,
}

#[derive(Deserialize)]
struct TaskProjection {
    task_id: TaskId,
    project_id: ProjectId,
}

pub(super) fn facts(
    r: &store::Read<'_>,
    projects: &[Project],
    now: Timestamp,
) -> store::Result<Vec<HealthFact>> {
    let runs = r.list::<RunProjection>("run")?;
    let tasks = r.list::<TaskProjection>("task")?;
    let scopes: HashMap<_, _> = projects
        .iter()
        .map(|p| (p.project_id, p.name.as_str()))
        .collect();
    let owners = tasks
        .into_iter()
        .map(|t| (t.task_id, t.project_id))
        .collect();
    Ok(merge(runs, &owners, now)
        .into_iter()
        .filter_map(|(project, totals)| Some(project_fact(project, scopes.get(&project)?, totals)))
        .collect())
}

#[derive(Default)]
struct Totals {
    runs: u32,
    failed_calls: u32,
    causes: BTreeMap<StruggleCause, u32>,
}

impl Totals {
    fn add(&mut self, cause: StruggleCause, count: u32) {
        if count != 0 {
            let existing = self.causes.entry(cause).or_default();
            *existing = existing.saturating_add(count);
        }
    }
}

fn merge(
    runs: Vec<RunProjection>,
    owners: &HashMap<TaskId, ProjectId>,
    now: Timestamp,
) -> BTreeMap<ProjectId, Totals> {
    let first = Timestamp(now.0.saturating_sub(WEEK_MS));
    let mut totals = BTreeMap::<ProjectId, Totals>::new();
    for run in runs {
        if !run.ended_at.is_some_and(|at| (first..=now).contains(&at)) {
            continue;
        }
        let Some(project) = owners.get(&run.task_id) else {
            continue;
        };
        let Some(struggle) = run.outcome.and_then(|outcome| outcome.struggle) else {
            continue;
        };
        if struggle.failed_calls == 0 {
            continue;
        }
        let totals = totals.entry(*project).or_default();
        totals.runs = totals.runs.saturating_add(1);
        totals.failed_calls = totals.failed_calls.saturating_add(struggle.failed_calls);
        let mut unlisted = struggle.failed_calls;
        for group in struggle.failures {
            let count = group.count.min(unlisted);
            totals.add(cause(&group.label), count);
            unlisted -= count;
        }
        totals.add(StruggleCause::NotListedInReceipt, unlisted);
    }
    totals
}

fn project_fact(project: ProjectId, name: &str, totals: Totals) -> HealthFact {
    let name: String = name.chars().filter(|c| !c.is_control()).take(80).collect();
    let runs = if totals.runs == 1 { "run" } else { "runs" };
    HealthFact {
        project: Some(project),
        task: None,
        kind: HealthKind::StrugglingRuns,
        severity: HealthSeverity::WorthALook,
        line: format!(
            "Receipts for “{name}” recorded notable tool failures in {} {runs} this week ({} failed calls).",
            totals.runs, totals.failed_calls,
        ),
        weekly_struggle: Some(WeeklyStruggle {
            runs: totals.runs,
            failed_calls: totals.failed_calls,
            groups: totals
                .causes
                .into_iter()
                .map(|(cause, failed_calls)| StruggleGroup {
                    cause,
                    failed_calls,
                })
                .collect(),
        }),
    }
}

fn cause(label: &str) -> StruggleCause {
    // Receipt labels beyond this list can be tool-supplied. Map them to a
    // fixed bucket, and do not inspect or carry over any failure excerpt.
    match label {
        "Command" | "Bash" | "cargo" | "curl" | "docker" | "git" | "make" | "node" | "python"
        | "python3" | "rg" | "grep" | "ssh" => StruggleCause::Command,
        label
            if ["npm", "pnpm", "yarn", "bun"].iter().any(|tool| {
                label == *tool
                    || label
                        .strip_prefix(tool)
                        .is_some_and(|suffix| suffix.starts_with(' '))
            }) =>
        {
            StruggleCause::Command
        }
        "File change" | "Read" | "Write" | "Edit" | "Glob" | "Grep" => StruggleCause::FileTool,
        "Web search" | "WebSearch" | "WebFetch" => StruggleCause::Web,
        "Image view" | "Image generation" => StruggleCause::Image,
        "Helper" => StruggleCause::Helper,
        _ => StruggleCause::OtherTool,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::model::RunFailure;

    #[test]
    fn aggregates_only_the_weeks_stored_receipts_and_omits_arbitrary_text() {
        let task = TaskId::new();
        let another = TaskId::new();
        let project = ProjectId::new();
        let other_project = ProjectId::new();
        let now = Timestamp(2 * WEEK_MS);
        let owners = HashMap::from([(task, project), (another, other_project)]);
        let run = |task_id, at, n| RunProjection {
            task_id,
            ended_at: Some(Timestamp(at)),
            outcome: Some(OutcomeProjection {
                struggle: Some(RunStruggle {
                    failed_calls: n,
                    failures: vec![
                        RunFailure {
                            label: "cargo".into(),
                            count: 2,
                            excerpt: Some("private token".into()),
                        },
                        RunFailure {
                            label: "private tool".into(),
                            count: 1,
                            excerpt: None,
                        },
                    ],
                }),
            }),
        };
        let mut merged = merge(
            vec![
                run(task, now.0, 5),
                run(task, now.0 - WEEK_MS, 6),
                run(task, now.0 - WEEK_MS - 1, 90),
                run(task, now.0 + 1, 90),
                run(another, now.0, 7),
                run(TaskId::new(), now.0, 90),
                RunProjection {
                    task_id: task,
                    ended_at: Some(now),
                    outcome: None,
                },
            ],
            &owners,
            now,
        );
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[&other_project].failed_calls, 7);
        let fact = project_fact(project, "Fixture", merged.remove(&project).unwrap());
        let summary = fact.weekly_struggle.unwrap();
        assert_eq!((summary.runs, summary.failed_calls), (2, 11));
        assert_eq!(
            summary.groups,
            vec![
                StruggleGroup {
                    cause: StruggleCause::Command,
                    failed_calls: 4
                },
                StruggleGroup {
                    cause: StruggleCause::OtherTool,
                    failed_calls: 2
                },
                StruggleGroup {
                    cause: StruggleCause::NotListedInReceipt,
                    failed_calls: 5
                },
            ]
        );
        assert!(!serde_json::to_string(&summary).unwrap().contains("private"));
    }
}
