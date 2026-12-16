// SPDX-License-Identifier: Apache-2.0
//! How runs went lately, for the Failure inspector: ended runs counted by
//! project, by agent and by the kind of tool call that failed. Tool names
//! come only from a fixed list; a run's failure excerpts, summary and
//! report are never read into it.
use super::{DAY_MS, FactsFor, project_labels};
use protocol::capability::HarnessKind;
use protocol::model::{Project, ReportStatus, RunState, RunStruggle};
use protocol::time::Timestamp;
use protocol::{ProjectId, TaskId};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};

/// How far back runs are counted.
const WINDOW_DAYS: i64 = 14;
const MAX_PROJECTS: usize = 30;
const MAX_TOOLS: usize = 8;
const MAX_REPEATED: usize = 30;

pub(super) const MEANINGS: &[&str] = &[
    "`window_days`: runs that ended in this many days are counted.",
    "`by_project`: one entry per project with runs that ended, most trouble first. `project` is the person's own name for it, or Home for whole-computer tasks.",
    "`runs_ended` counts every run that ended. `failed` ended with an error. `interrupted` stopped before finishing: the person stopped it, the computer restarted, or the agent's connection was lost. `unclear_end` means Ophio couldn't tell how it ended and the person has to settle it.",
    "`needs_you` finished saying it couldn't go on without the person; `unfinished` finished with work left it could have done itself.",
    "`struggling` counts runs where some tool calls failed, and `failed_calls` how many failed in all. `tools` names the kind of tool call that failed, from a fixed list (a command such as `cargo` or `npm`, `Read`, `Edit`, `Web search` and so on); anything else is `other tool`. `runs` there is how many runs had that failure.",
    "`scheduled_runs` and `scheduled_failed` count the runs a schedule started, and those of them that failed or were interrupted.",
    "`agents`: the coding tool, with how many runs it ended, how many failed or were interrupted, and how many struggled.",
    "`repeated`: a kind of tool call that failed in three or more runs of the same project, which points at one cause rather than bad luck.",
    "`repeated_truncated` is true when more than 30 groups of repeated failures qualified. The list shows only the 30 groups with the most affected runs.",
    "`truncated` is true when the project list or any project's tool list was cut short.",
];

#[derive(Deserialize)]
struct RunRow {
    task_id: TaskId,
    harness: HarnessKind,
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
    #[serde(default)]
    struggle: Option<RunStruggle>,
}

#[derive(Deserialize)]
struct ReportRow {
    status: ReportStatus,
}

#[derive(Deserialize)]
struct TaskRow {
    task_id: TaskId,
    project_id: ProjectId,
}

#[derive(Serialize, Default)]
struct ProjectRuns {
    project: String,
    runs_ended: u32,
    failed: u32,
    interrupted: u32,
    unclear_end: u32,
    needs_you: u32,
    unfinished: u32,
    struggling: u32,
    failed_calls: u32,
    scheduled_runs: u32,
    scheduled_failed: u32,
    tools: Vec<ToolCount>,
    agents: Vec<AgentCount>,
}

#[derive(Serialize, Clone)]
struct ToolCount {
    tool: &'static str,
    failed_calls: u32,
    runs: u32,
}

#[derive(Serialize)]
struct AgentCount {
    agent: HarnessKind,
    runs: u32,
    failed: u32,
    struggling: u32,
}

#[derive(Serialize)]
struct Repeated {
    project: String,
    tool: &'static str,
    runs: u32,
}

/// A failed call's label as the facts may name it: one from a fixed list
/// of Ophio's and the coding tools' own names, or "other tool". A label
/// beyond the list can be written by a tool, so it is never passed on.
pub(super) fn tool(label: &str) -> &'static str {
    const KNOWN: &[&str] = &[
        "Command",
        "Bash",
        "cargo",
        "curl",
        "docker",
        "git",
        "make",
        "node",
        "python",
        "python3",
        "rg",
        "grep",
        "ssh",
        "npm",
        "pnpm",
        "yarn",
        "bun",
        "File change",
        "Read",
        "Write",
        "Edit",
        "Glob",
        "Grep",
        "Web search",
        "WebSearch",
        "WebFetch",
        "Image view",
        "Image generation",
        "Helper",
    ];
    // `npm run test` and the like are counted as their tool.
    let first = match label.split_once(' ') {
        Some((tool, _)) if ["npm", "pnpm", "yarn", "bun"].contains(&tool) => tool,
        _ => label,
    };
    KNOWN
        .iter()
        .find(|k| **k == first)
        .copied()
        .unwrap_or("other tool")
}

pub(super) fn read(
    r: &store::Read<'_>,
    about: FactsFor,
    now: Timestamp,
) -> store::Result<serde_json::Value> {
    let runs = r.list::<RunRow>("run")?;
    let owners: HashMap<TaskId, ProjectId> = r
        .list::<TaskRow>("task")?
        .into_iter()
        .map(|t| (t.task_id, t.project_id))
        .collect();
    let scheduled: HashSet<String> = r
        .entries::<serde_json::Value>(crate::schedules::SCHEDULED_TASK)?
        .into_iter()
        .map(|(id, _)| id)
        .collect();
    let projects = r.list::<Project>("project")?;
    Ok(build(runs, &owners, &scheduled, &projects, about, now))
}

fn build(
    runs: Vec<RunRow>,
    owners: &HashMap<TaskId, ProjectId>,
    scheduled: &HashSet<String>,
    projects: &[Project],
    about: FactsFor,
    now: Timestamp,
) -> serde_json::Value {
    let labels = project_labels(projects);
    let first = Timestamp(now.0 - WINDOW_DAYS * DAY_MS);
    struct Acc {
        totals: ProjectRuns,
        tools: BTreeMap<&'static str, (u32, u32)>,
        agents: Vec<(HarnessKind, (u32, u32, u32))>,
    }
    let mut by: BTreeMap<ProjectId, Acc> = BTreeMap::new();
    for run in runs {
        let ended = matches!(
            run.state,
            RunState::Completed
                | RunState::Failed
                | RunState::Interrupted
                | RunState::ReconciliationRequired
        );
        if !ended || !run.ended_at.is_some_and(|at| (first..=now).contains(&at)) {
            continue;
        }
        let Some(project) = owners.get(&run.task_id) else {
            continue;
        };
        if about.project.is_some_and(|p| p != *project) {
            continue;
        }
        let Some(name) = labels.get(project) else {
            continue;
        };
        let acc = by.entry(*project).or_insert_with(|| Acc {
            totals: ProjectRuns {
                project: name.clone(),
                ..ProjectRuns::default()
            },
            tools: BTreeMap::new(),
            agents: Vec::new(),
        });
        let t = &mut acc.totals;
        t.runs_ended += 1;
        let failed = run.state == RunState::Failed;
        let interrupted = run.state == RunState::Interrupted;
        t.failed += u32::from(failed);
        t.interrupted += u32::from(interrupted);
        t.unclear_end += u32::from(run.state == RunState::ReconciliationRequired);
        let outcome = run.outcome.as_ref();
        match outcome.and_then(|o| o.report.as_ref()).map(|r| r.status) {
            Some(ReportStatus::NeedsYou) => t.needs_you += 1,
            Some(ReportStatus::Unfinished) => t.unfinished += 1,
            _ => {}
        }
        let struggle = outcome
            .and_then(|o| o.struggle.as_ref())
            .filter(|s| s.failed_calls > 0);
        if let Some(s) = struggle {
            t.struggling += 1;
            t.failed_calls = t.failed_calls.saturating_add(s.failed_calls);
            let mut seen = HashSet::new();
            let mut listed = 0u32;
            for f in &s.failures {
                let count = f.count.min(s.failed_calls.saturating_sub(listed));
                listed += count;
                let name = tool(&f.label);
                let entry = acc.tools.entry(name).or_default();
                entry.0 = entry.0.saturating_add(count);
                if seen.insert(name) {
                    entry.1 += 1;
                }
            }
        }
        if scheduled.contains(&run.task_id.to_string()) {
            t.scheduled_runs += 1;
            t.scheduled_failed += u32::from(failed || interrupted);
        }
        let agent = match acc.agents.iter().position(|(h, _)| *h == run.harness) {
            Some(i) => &mut acc.agents[i].1,
            None => {
                acc.agents.push((run.harness, (0, 0, 0)));
                &mut acc.agents.last_mut().expect("just pushed").1
            }
        };
        agent.0 += 1;
        agent.1 += u32::from(failed || interrupted);
        agent.2 += u32::from(struggle.is_some());
    }
    let mut truncated = false;
    let mut repeated = Vec::new();
    let mut list: Vec<ProjectRuns> = by
        .into_values()
        .map(|acc| {
            let mut t = acc.totals;
            let mut tools: Vec<ToolCount> = acc
                .tools
                .into_iter()
                .map(|(tool, (failed_calls, runs))| ToolCount {
                    tool,
                    failed_calls,
                    runs,
                })
                .collect();
            tools.sort_by(|a, b| {
                b.runs
                    .cmp(&a.runs)
                    .then(b.failed_calls.cmp(&a.failed_calls))
            });
            repeated.extend(tools.iter().filter(|c| c.runs >= 3).map(|c| Repeated {
                project: t.project.clone(),
                tool: c.tool,
                runs: c.runs,
            }));
            truncated |= tools.len() > MAX_TOOLS;
            tools.truncate(MAX_TOOLS);
            t.tools = tools;
            t.agents = acc
                .agents
                .into_iter()
                .map(|(agent, (runs, failed, struggling))| AgentCount {
                    agent,
                    runs,
                    failed,
                    struggling,
                })
                .collect();
            t
        })
        .collect();
    let trouble = |t: &ProjectRuns| t.failed + t.interrupted + t.unclear_end + t.struggling;
    list.sort_by(|a, b| {
        trouble(b)
            .cmp(&trouble(a))
            .then(b.runs_ended.cmp(&a.runs_ended))
    });
    truncated |= list.len() > MAX_PROJECTS;
    list.truncate(MAX_PROJECTS);
    repeated.sort_by_key(|r| std::cmp::Reverse(r.runs));
    let repeated_truncated = repeated.len() > MAX_REPEATED;
    repeated.truncate(MAX_REPEATED);
    serde_json::json!({
        "version": 1,
        "checked_at": now,
        "window_days": WINDOW_DAYS,
        "by_project": list,
        "repeated": repeated,
        "repeated_truncated": repeated_truncated,
        "truncated": truncated,
    })
}

#[cfg(test)]
mod tests {
    use super::super::tests::*;
    use super::*;
    use protocol::model::RunFailure;

    fn run(task: TaskId, state: RunState, at: i64, label: &str, excerpt: &str) -> RunRow {
        RunRow {
            task_id: task,
            harness: HarnessKind::ClaudeCode,
            state,
            ended_at: Some(Timestamp(at)),
            outcome: Some(OutcomeRow {
                report: Some(ReportRow {
                    status: ReportStatus::NeedsYou,
                }),
                struggle: Some(RunStruggle {
                    failed_calls: 3,
                    failures: vec![RunFailure {
                        label: label.into(),
                        count: 3,
                        excerpt: Some(excerpt.into()),
                    }],
                }),
            }),
        }
    }

    #[test]
    fn counts_runs_by_project_and_tool_and_never_passes_on_their_words() {
        let now = Timestamp(30 * DAY_MS);
        let named = project("Garden planner");
        let pathy = project(PATH);
        let (a, b, c) = (TaskId::new(), TaskId::new(), TaskId::new());
        let owners = HashMap::from([
            (a, named.project_id),
            (b, named.project_id),
            (c, pathy.project_id),
        ]);
        let scheduled = HashSet::from([a.to_string()]);
        let runs = vec![
            run(a, RunState::Failed, now.0 - DAY_MS, "cargo", TOKEN),
            run(
                a,
                RunState::Completed,
                now.0 - 2 * DAY_MS,
                "cargo",
                TASK_TEXT,
            ),
            run(b, RunState::Interrupted, now.0 - 3 * DAY_MS, "cargo", KEY),
            // A label a tool wrote is never passed on.
            run(c, RunState::Completed, now.0 - DAY_MS, TASK_TEXT, PATH),
            run(c, RunState::Completed, now.0, WINDOWS_PATH, PATH),
            // Too old, and still going: not counted.
            run(a, RunState::Failed, now.0 - 15 * DAY_MS, "git", ""),
            run(a, RunState::Working, now.0, "git", ""),
        ];
        let out = build(
            runs,
            &owners,
            &scheduled,
            &[named.clone(), pathy.clone()],
            FactsFor::default(),
            now,
        );
        let text = out.to_string();
        assert_clean(&text);
        let list = out["by_project"].as_array().unwrap();
        assert_eq!(list.len(), 2);
        let garden = &list[0];
        assert_eq!(garden["project"], "Garden planner");
        assert_eq!(garden["runs_ended"], 3);
        assert_eq!(garden["failed"], 1);
        assert_eq!(garden["interrupted"], 1);
        assert_eq!(garden["needs_you"], 3);
        assert_eq!(garden["struggling"], 3);
        assert_eq!(garden["failed_calls"], 9);
        assert_eq!(garden["scheduled_runs"], 2);
        assert_eq!(garden["scheduled_failed"], 1);
        assert_eq!(garden["tools"][0]["tool"], "cargo");
        assert_eq!(garden["tools"][0]["runs"], 3);
        assert_eq!(out["repeated"][0]["tool"], "cargo");
        assert_eq!(out["repeated_truncated"], false);
        assert_eq!(list[1]["project"], "an unnamed project");
        assert_eq!(list[1]["tools"][0]["tool"], "other tool");

        // A schedule for one project sees only that project.
        let only = build(
            Vec::new(),
            &owners,
            &scheduled,
            std::slice::from_ref(&named),
            FactsFor {
                project: Some(pathy.project_id),
                previous_run: None,
            },
            now,
        );
        assert_eq!(only["by_project"].as_array().unwrap().len(), 0);
    }

    #[test]
    fn repeated_failure_groups_report_their_own_truncation() {
        let now = Timestamp(30 * DAY_MS);
        let projects = (1..=4)
            .map(|n| project(&format!("Garden {n}")))
            .collect::<Vec<_>>();
        let mut owners = HashMap::new();
        let mut runs = Vec::new();
        let tools = [
            "cargo",
            "npm",
            "git",
            "Read",
            "Edit",
            "Glob",
            "Grep",
            "Web search",
        ];
        for project in &projects {
            let task = TaskId::new();
            owners.insert(task, project.project_id);
            for tool in tools {
                for _ in 0..3 {
                    runs.push(run(task, RunState::Failed, now.0, tool, ""));
                }
            }
        }
        let out = build(
            runs,
            &owners,
            &HashSet::new(),
            &projects,
            FactsFor::default(),
            now,
        );
        // 32 repeated groups, without exceeding the per-project tool cap
        // or the project cap. Only the repeated list was cut short.
        assert_eq!(out["repeated"].as_array().unwrap().len(), MAX_REPEATED);
        assert_eq!(out["repeated_truncated"], true);
        assert_eq!(out["truncated"], false);
    }

    #[test]
    fn tool_names_come_from_a_fixed_list() {
        assert_eq!(tool("npm run test"), "npm");
        assert_eq!(tool("cargo"), "cargo");
        assert_eq!(tool("Web search"), "Web search");
        assert_eq!(tool("cargo test --secret"), "other tool");
        assert_eq!(tool(PATH), "other tool");
        assert_eq!(tool(TOKEN), "other tool");
    }
}
