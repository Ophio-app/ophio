// SPDX-License-Identifier: Apache-2.0
//! How each schedule has been going, for the Scheduled task inspector: its
//! recent outcomes, how often it found nothing new, what its runs used,
//! and schedules that run close together in the same place. A schedule's
//! instructions, its runs' headlines and findings, and the notes on why a
//! run was refused are never read into it.
use super::{DAY_MS, days_between, label, project_labels};
use crate::schedule_templates::BUILT_INS;
use crate::schedule_timing::{self, Zone};
use protocol::capability::HarnessKind;
use protocol::model::{Project, TaskMode};
use protocol::schedule_templates::RunFacts;
use protocol::schedules::{Schedule, ScheduleOutcome, ScheduleRun, ScheduleTarget};
use protocol::time::Timestamp;
use protocol::{RunId, ScheduleId};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Times closer than this in the same place are said to overlap.
const CLOSE_MS: u64 = 30 * 60 * 1000;
/// A week includes a full weekly cycle without looking too far ahead.
const AHEAD_DAYS: i64 = 7;
const MAX_SCHEDULES: usize = 60;
/// Enough to cover an hourly schedule for the whole week, but bound the
/// work for schedules that can fire every minute.
const MAX_OCCURRENCES: usize = 256;
/// Keep the list useful in a short report, even with many busy schedules.
const MAX_OVERLAPS: usize = 40;

pub(super) const MEANINGS: &[&str] = &[
    "`schedules`: schedules on this computer, numbered by `n`. `name` is the person's own name for it. `template` is a built-in template's identifier or `own` for one of the person's own templates; it is absent if no template was used. `where` is `computer` (it runs in Home), `project`, with the project's name in `project`, or `several_projects`.",
    "`when` is its timing in Ophio's words. `mode` is ask (reads only), plan or work (changes files). `agent` is the coding tool its runs use. `reads_facts` names the facts Ophio gathers for each run; `pull_request` is true when each run commits on a branch of its own, kept on the computer, for a draft pull request the person opens.",
    "`paused` is true while it doesn't run; `paused_by_itself` is true when Ophio paused it after runs kept failing, rather than the person. `paused_days_ago` is how many whole days the schedule has been paused. It is absent when the pause date is unknown, for example if the schedule was paused before Ophio kept the date. `failures_in_a_row` counts failed runs since the last good one.",
    "`recent` counts its last runs that Ophio keeps, by outcome: `succeeded`, `failed`, `stopped` (the person stopped it), `unanswered` (nobody answered its question in time), `not_started` (the project stayed busy), `skipped` (the last run was still going, or Next up was paused), `refused` (Ophio couldn't start it, for example when the person who made it lost permission). `nothing_new` counts runs that reported nothing new, and `with_findings` runs that reported something.",
    "`tokens_median` and `minutes_median` are the middle values of what its finished runs used, when the coding tool reported them; `tokens_total` adds them up.",
    "`overlaps`: pairs of unpaused schedules shown here, by `n`, that run in the same place less than 30 minutes apart in the next 7 days (`close_times`), or that come from the same template in the same place, regardless of their times (`same_template`).",
    "`overlaps_truncated` is true when Ophio left out some times or pairs: it checks at most the first 256 times per schedule in the next 7 days and lists at most 40 pairs. There may be more overlaps.",
    "`truncated` is true when there were more schedules than fit.",
];

#[derive(Deserialize)]
struct RunRow {
    run_id: RunId,
    #[serde(default)]
    outcome: Option<OutcomeRow>,
}

#[derive(Deserialize)]
struct OutcomeRow {
    #[serde(default)]
    usage: Option<UsageRow>,
    #[serde(default)]
    report: Option<ReportRow>,
}

#[derive(Deserialize, Clone, Copy, Default)]
struct UsageRow {
    #[serde(default)]
    input_tokens: Option<u64>,
    #[serde(default)]
    output_tokens: Option<u64>,
    #[serde(default)]
    duration_ms: Option<u64>,
}

#[derive(Deserialize)]
struct ReportRow {
    #[serde(default)]
    scheduled: Option<SummaryRow>,
}

#[derive(Deserialize)]
struct SummaryRow {
    #[serde(default)]
    findings: Vec<serde::de::IgnoredAny>,
    #[serde(default)]
    nothing_new: bool,
}

/// What the facts keep of one run: what it used, and whether it found
/// anything. Never its words.
#[derive(Clone, Copy, Default)]
pub(super) struct Used {
    usage: Option<UsageRow>,
    pub nothing_new: bool,
    pub findings: usize,
}

/// What each of `wanted`'s runs used and found, from the store.
pub(super) fn used_by(
    r: &store::Read<'_>,
    wanted: &std::collections::HashSet<RunId>,
) -> store::Result<HashMap<RunId, Used>> {
    let mut used = HashMap::new();
    if wanted.is_empty() {
        return Ok(used);
    }
    for run in r.list::<RunRow>("run")? {
        if !wanted.contains(&run.run_id) {
            continue;
        }
        let outcome = run.outcome;
        let summary = outcome
            .as_ref()
            .and_then(|o| o.report.as_ref())
            .and_then(|r| r.scheduled.as_ref());
        used.insert(
            run.run_id,
            Used {
                usage: outcome.as_ref().and_then(|o| o.usage),
                nothing_new: summary.is_some_and(|s| s.nothing_new),
                findings: summary.map_or(0, |s| s.findings.len()),
            },
        );
    }
    Ok(used)
}

#[derive(Serialize, Default)]
struct Recent {
    runs: u32,
    succeeded: u32,
    failed: u32,
    stopped: u32,
    unanswered: u32,
    not_started: u32,
    skipped: u32,
    refused: u32,
    still_going: u32,
    nothing_new: u32,
    with_findings: u32,
}

#[derive(Serialize)]
struct Entry {
    n: usize,
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    template: Option<&'static str>,
    #[serde(rename = "where")]
    place: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    project: Option<String>,
    when: String,
    mode: TaskMode,
    agent: HarnessKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    reads_facts: Option<RunFacts>,
    pull_request: bool,
    paused: bool,
    paused_by_itself: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    paused_days_ago: Option<u64>,
    failures_in_a_row: u32,
    recent: Recent,
    #[serde(skip_serializing_if = "Option::is_none")]
    tokens_median: Option<u64>,
    tokens_total: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    minutes_median: Option<u64>,
}

/// Where a running schedule runs, its template and its next times.
struct Place<'a> {
    n: usize,
    target: &'a ScheduleTarget,
    // Compare saved template ids here, without putting custom ids in the facts.
    template: Option<&'a str>,
    times: Vec<Timestamp>,
}

#[derive(Serialize)]
struct Overlap {
    schedules: [usize; 2],
    reason: &'static str,
}

pub(super) fn read(
    r: &store::Read<'_>,
    zone: Zone,
    now: Timestamp,
) -> store::Result<serde_json::Value> {
    let schedules = crate::schedules::every_schedule(r)?;
    let paused_since = crate::schedules::paused_since(r)?;
    let wanted: std::collections::HashSet<RunId> = schedules
        .iter()
        .flat_map(|(_, runs)| runs.iter().filter_map(|run| run.run_id))
        .collect();
    let used = used_by(r, &wanted)?;
    let projects = r.list::<Project>("project")?;
    Ok(build(
        &schedules,
        &used,
        &projects,
        &paused_since,
        zone,
        now,
    ))
}

fn median(mut values: Vec<u64>) -> Option<u64> {
    if values.is_empty() {
        return None;
    }
    values.sort_unstable();
    Some(values[values.len() / 2])
}

/// Keep only the first times inside the window, looking one further to
/// tell whether the cap actually left an occurrence out.
fn times_in_window(
    timing: &schedule_timing::Line,
    now: Timestamp,
    zone: Zone,
) -> (Vec<Timestamp>, bool) {
    let end = Timestamp(now.0.saturating_add(AHEAD_DAYS * DAY_MS));
    let mut times = Vec::new();
    let mut at = now;
    while let Some(next) = timing.next_after(at, zone).filter(|next| *next <= end) {
        if times.len() == MAX_OCCURRENCES {
            return (times, true);
        }
        times.push(next);
        at = next;
    }
    (times, false)
}

/// Walk both sorted lists once. If the earliest remaining times are too
/// far apart, the earlier one cannot match anything left in the other list.
fn close_times(mut a: &[Timestamp], mut b: &[Timestamp]) -> bool {
    while let (Some((x, rest_a)), Some((y, rest_b))) = (a.split_first(), b.split_first()) {
        if x.0.abs_diff(y.0) < CLOSE_MS {
            return true;
        }
        if x < y {
            a = rest_a;
        } else {
            b = rest_b;
        }
    }
    false
}

fn overlap_pairs(places: &[Place<'_>]) -> (Vec<Overlap>, bool) {
    let mut overlaps = Vec::new();
    for (i, a) in places.iter().enumerate() {
        for b in &places[i + 1..] {
            if a.target != b.target {
                continue;
            }
            let reason = if a.template.is_some() && a.template == b.template {
                "same_template"
            } else if close_times(&a.times, &b.times) {
                "close_times"
            } else {
                continue;
            };
            if overlaps.len() == MAX_OVERLAPS {
                return (overlaps, true);
            }
            overlaps.push(Overlap {
                schedules: [a.n, b.n],
                reason,
            });
        }
    }
    (overlaps, false)
}

fn build(
    schedules: &[(Schedule, Vec<ScheduleRun>)],
    used: &HashMap<RunId, Used>,
    projects: &[Project],
    paused_since: &HashMap<ScheduleId, Timestamp>,
    zone: Zone,
    now: Timestamp,
) -> serde_json::Value {
    let labels = project_labels(projects);
    let mut sorted: Vec<&(Schedule, Vec<ScheduleRun>)> = schedules.iter().collect();
    sorted.sort_by_key(|(s, _)| (s.created_at, s.schedule_id));
    let truncated = sorted.len() > MAX_SCHEDULES;
    sorted.truncate(MAX_SCHEDULES);
    let mut entries = Vec::new();
    // Where each runs, its template and its next times, for overlaps.
    let mut places = Vec::new();
    let mut times_truncated = false;
    for (i, (s, runs)) in sorted.iter().enumerate() {
        let n = i + 1;
        let mut recent = Recent::default();
        let mut tokens = Vec::new();
        let mut minutes = Vec::new();
        for run in runs.iter() {
            recent.runs += 1;
            match run.outcome {
                ScheduleOutcome::Succeeded => recent.succeeded += 1,
                ScheduleOutcome::Failed => recent.failed += 1,
                ScheduleOutcome::Stopped => recent.stopped += 1,
                ScheduleOutcome::Unanswered => recent.unanswered += 1,
                ScheduleOutcome::NotStarted => recent.not_started += 1,
                ScheduleOutcome::Skipped => recent.skipped += 1,
                ScheduleOutcome::Refused => recent.refused += 1,
                ScheduleOutcome::Running | ScheduleOutcome::Waiting => recent.still_going += 1,
            }
            let Some(u) = run.run_id.and_then(|id| used.get(&id)) else {
                continue;
            };
            recent.nothing_new += u32::from(u.nothing_new);
            recent.with_findings += u32::from(!u.nothing_new && u.findings > 0);
            if let Some(usage) = u.usage {
                if let (Some(a), Some(b)) = (usage.input_tokens, usage.output_tokens) {
                    tokens.push(a.saturating_add(b));
                }
                if let Some(ms) = usage.duration_ms {
                    minutes.push(ms.div_ceil(60_000));
                }
            }
        }
        let (place, project) = match &s.target {
            ScheduleTarget::Computer => ("computer", None),
            ScheduleTarget::Project { project_id } => (
                "project",
                Some(
                    labels
                        .get(project_id)
                        .cloned()
                        .unwrap_or_else(|| "a project no longer on this computer".into()),
                ),
            ),
            ScheduleTarget::Projects { .. } => ("several_projects", None),
        };
        let timing = schedule_timing::parse(&s.cron).ok();
        let template_id = s.template.as_ref().map(|t| t.template_id.as_str());
        let template = template_id.map(|saved| {
            BUILT_INS
                .iter()
                .find_map(|&(id, _)| (id == saved).then_some(id))
                .unwrap_or("own")
        });
        if !s.paused {
            let (times, omitted) = timing
                .as_ref()
                .map(|line| times_in_window(line, now, zone))
                .unwrap_or_default();
            times_truncated |= omitted;
            places.push(Place {
                n,
                target: &s.target,
                template: template_id,
                times,
            });
        }
        entries.push(Entry {
            n,
            name: label(&s.name).unwrap_or_else(|| "an unnamed schedule".into()),
            template,
            place,
            project,
            // Ophio's own words for the timing, read from the cron line.
            when: timing
                .map(|line| line.words())
                .unwrap_or_else(|| "a timing Ophio can't read".into()),
            mode: s.work.mode,
            agent: s.work.harness,
            reads_facts: s.work.facts,
            pull_request: s.work.pull_request,
            paused: s.paused,
            paused_by_itself: s.paused && s.pause_reason.is_some(),
            paused_days_ago: paused_since
                .get(&s.schedule_id)
                .map(|&since| days_between(since, now)),
            failures_in_a_row: s.failures_in_a_row,
            recent,
            tokens_total: tokens.iter().fold(0, |sum, &n| sum.saturating_add(n)),
            tokens_median: median(tokens),
            minutes_median: median(minutes),
        });
    }
    let (overlaps, pairs_truncated) = overlap_pairs(&places);
    serde_json::json!({
        "version": 1,
        "checked_at": now,
        "schedules": entries,
        "overlaps": overlaps,
        "overlaps_truncated": times_truncated || pairs_truncated,
        "truncated": truncated,
    })
}

#[cfg(test)]
mod tests {
    use super::super::tests::*;
    use super::*;
    use protocol::auth::Principal;
    use protocol::schedules::{ScheduledWork, TemplateRef};

    fn schedule(
        name: &str,
        target: ScheduleTarget,
        cron: &str,
        template: Option<&str>,
    ) -> Schedule {
        // Made one after another, so they're numbered in the order written.
        static MADE: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(1);
        let made = Timestamp(MADE.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
        Schedule {
            schedule_id: ScheduleId::new(),
            revision: 1,
            name: name.into(),
            target,
            work: ScheduledWork {
                title: TASK_TEXT.into(),
                prompt: format!("{TASK_TEXT} {PATH} {TOKEN}"),
                harness: HarnessKind::ClaudeCode,
                model: Some(KEY.into()),
                effort: None,
                mode: TaskMode::Ask,
                launch_policy: None,
                access: None,
                browser: None,
                facts: None,
                pull_request: false,
            },
            cron: cron.into(),
            when: TASK_TEXT.into(),
            template: template.map(|t| TemplateRef {
                template_id: t.into(),
                version: 1,
            }),
            from_task: None,
            paused: false,
            pause_reason: None,
            created_at: made,
            updated_at: Timestamp(0),
            next_run_at: None,
            failures_in_a_row: 0,
            last_run: None,
            suggested: None,
            instructions_from_person: false,
        }
    }

    fn ran(outcome: ScheduleOutcome, run_id: Option<RunId>) -> ScheduleRun {
        ScheduleRun {
            due_at: Timestamp(0),
            fired_at: Timestamp(0),
            manual: false,
            task_id: None,
            run_id,
            outcome,
            note: Some(format!("{TASK_TEXT} {PATH}")),
            ended_at: None,
        }
    }

    #[test]
    fn says_how_each_schedule_goes_and_which_overlap_without_their_words() {
        let now = Timestamp(1_800_000_000_000);
        let garden = project("Garden planner");
        let in_garden = ScheduleTarget::Project {
            project_id: garden.project_id,
        };
        let (quiet, busy) = (RunId::new(), RunId::new());
        let used = HashMap::from([
            (
                quiet,
                Used {
                    usage: Some(UsageRow {
                        input_tokens: Some(1000),
                        output_tokens: Some(500),
                        duration_ms: Some(90_000),
                    }),
                    nothing_new: true,
                    findings: 0,
                },
            ),
            (
                busy,
                Used {
                    usage: None,
                    nothing_new: false,
                    findings: 2,
                },
            ),
        ]);
        let mut paused = schedule(PATH, ScheduleTarget::Computer, "0 9 * * *", None);
        paused.paused = true;
        paused.pause_reason = Some(format!("{TASK_TEXT} {PATH}"));
        // Made last.
        paused.created_at = Timestamp(1_000_000);
        let schedules = vec![
            (
                schedule(
                    "Test reviewer",
                    in_garden.clone(),
                    "0 13 * * 3",
                    Some("test-reviewer"),
                ),
                vec![
                    ran(ScheduleOutcome::Succeeded, Some(quiet)),
                    ran(ScheduleOutcome::Succeeded, Some(busy)),
                    ran(ScheduleOutcome::Refused, None),
                ],
            ),
            (
                schedule(TOKEN, in_garden.clone(), "10 13 * * 3", None),
                vec![ran(ScheduleOutcome::Skipped, None)],
            ),
            (
                schedule(
                    "Another reviewer",
                    in_garden,
                    "0 8 * * 1",
                    Some("test-reviewer"),
                ),
                Vec::new(),
            ),
            (paused, Vec::new()),
        ];
        let out = build(
            &schedules,
            &used,
            &[garden],
            &HashMap::new(),
            Zone::Named(chrono_tz::UTC),
            now,
        );
        let text = out.to_string();
        assert_clean(&text);
        let list = out["schedules"].as_array().unwrap();
        assert_eq!(list.len(), 4);
        let first = &list[0];
        assert_eq!(first["name"], "Test reviewer");
        assert_eq!(first["project"], "Garden planner");
        assert_eq!(first["template"], "test-reviewer");
        assert_eq!(first["recent"]["runs"], 3);
        assert_eq!(first["recent"]["nothing_new"], 1);
        assert_eq!(first["recent"]["with_findings"], 1);
        assert_eq!(first["recent"]["refused"], 1);
        assert_eq!(first["tokens_total"], 1500);
        assert_eq!(first["minutes_median"], 2);
        assert_eq!(first["paused_by_itself"], false);
        assert_eq!(first["when"], "Every Wednesday at 13:00");
        assert_eq!(list[1]["name"], "an unnamed schedule");
        assert_eq!(list[3]["name"], "an unnamed schedule");
        assert_eq!(list[3]["paused_by_itself"], true);
        let overlaps = out["overlaps"].as_array().unwrap();
        assert!(
            overlaps.iter().any(
                |o| o["schedules"] == serde_json::json!([1, 2]) && o["reason"] == "close_times"
            )
        );
        assert!(
            overlaps
                .iter()
                .any(|o| o["schedules"] == serde_json::json!([1, 3])
                    && o["reason"] == "same_template")
        );
        assert!(
            !overlaps.iter().any(|o| o["schedules"][1] == 4),
            "paused ones don't overlap"
        );
    }

    #[test]
    fn custom_template_ids_stay_out_of_facts_even_when_they_overlap() {
        let instructions = "Please water the plants";
        let schedules = [Some(instructions), Some(PATH), Some(instructions), None]
            .into_iter()
            .enumerate()
            .map(|(i, template)| {
                let cron = format!("0 {i} * * *");
                (
                    schedule("Water plants", ScheduleTarget::Computer, &cron, template),
                    Vec::new(),
                )
            })
            .collect::<Vec<_>>();
        let out = build(
            &schedules,
            &HashMap::new(),
            &[],
            &HashMap::new(),
            Zone::Named(chrono_tz::UTC),
            Timestamp(0),
        );
        assert_clean(&out.to_string());
        assert!(!out.to_string().contains(instructions));
        for entry in &out["schedules"].as_array().unwrap()[..3] {
            assert_eq!(entry["template"], "own");
        }
        assert!(out["schedules"][3].get("template").is_none());
        // The shared marker does not make different templates overlap.
        assert_eq!(
            out["overlaps"],
            serde_json::json!([{"schedules": [1, 3], "reason": "same_template"}])
        );
    }

    #[test]
    fn overlaps_check_one_week_and_flag_omitted_occurrences() {
        // The epoch is Thursday, January 1 at midnight in UTC. The next
        // January 8 at midnight is in the window; January 9 is out of it.
        let schedules = [
            "0 3 * * 4",
            "0 0 8 1 *",
            "0 0 8 1 *",
            "0 10 9 1 *",
            "10 10 9 1 *",
            "* * * * *",
        ]
        .map(|cron| {
            (
                schedule("Check", ScheduleTarget::Computer, cron, None),
                Vec::new(),
            )
        });
        let now = Timestamp(0);
        let zone = Zone::Named(chrono_tz::UTC);
        let hourly = schedule_timing::parse("0 * * * *").unwrap();
        let (times, truncated) = times_in_window(&hourly, now, zone);
        assert_eq!(times.len(), 7 * 24);
        assert!(!truncated);
        let each_minute = schedule_timing::parse("* * * * *").unwrap();
        let (times, truncated) = times_in_window(&each_minute, now, zone);
        assert_eq!(times.len(), MAX_OCCURRENCES);
        assert!(truncated);
        let snapshot =
            |schedules: &[_]| build(schedules, &HashMap::new(), &[], &HashMap::new(), zone, now);
        let sparse = snapshot(&schedules[..5]);
        assert_eq!(sparse["overlaps_truncated"], false);
        assert_eq!(
            sparse["overlaps"],
            serde_json::json!([{"schedules": [2, 3], "reason": "close_times"}])
        );
        let busy = snapshot(&schedules);
        assert_eq!(busy["overlaps_truncated"], true);
        assert_eq!(
            busy["overlaps"],
            serde_json::json!([
                {"schedules": [1, 6], "reason": "close_times"},
                {"schedules": [2, 3], "reason": "close_times"}
            ])
        );
    }

    #[test]
    fn overlap_pairs_are_capped_and_the_snapshot_says_so() {
        let schedules = (0..10)
            .map(|_| {
                (
                    schedule("Check", ScheduleTarget::Computer, "0 12 * * *", None),
                    Vec::new(),
                )
            })
            .collect::<Vec<_>>();
        let out = build(
            &schedules,
            &HashMap::new(),
            &[],
            &HashMap::new(),
            Zone::Named(chrono_tz::UTC),
            Timestamp(0),
        );
        // Ten daily schedules at the same time have 45 pairs; none hit the
        // occurrence cap, so only the pair cap should set this flag.
        assert_eq!(out["overlaps"].as_array().unwrap().len(), MAX_OVERLAPS);
        assert_eq!(out["overlaps_truncated"], true);
        assert_eq!(out["truncated"], false);
    }

    #[test]
    fn pause_age_is_read_from_the_store_and_missing_when_unknown() {
        let dir = tempfile::tempdir().unwrap();
        let mut db =
            store::Store::open(dir.path().join("facts.sqlite"), Default::default()).unwrap();
        let now = Timestamp(50 * DAY_MS);
        db.write(now, |tx| {
            for (name, paused, pause_at) in [
                ("Paused with date", true, Some(now.0 - 3 * DAY_MS - 1000)),
                ("Paused without date", true, None),
                ("Still running", false, None),
            ] {
                let mut schedule = schedule(name, ScheduleTarget::Computer, "0 8 * * *", None);
                schedule.paused = paused;
                let mut kept = serde_json::json!({
                    "schedule": schedule,
                    "created_by": Principal::LocalOwner,
                    "through": now,
                });
                if let Some(at) = pause_at {
                    kept["paused_at"] = serde_json::json!(at);
                }
                tx.put("schedule", schedule.schedule_id, &kept)?;
            }
            Ok(())
        })
        .unwrap();
        let out = db
            .read(|r| read(r, Zone::Named(chrono_tz::UTC), now))
            .unwrap();
        let list = out["schedules"].as_array().unwrap();
        assert_eq!(list[0]["paused_days_ago"], 3);
        assert_eq!(list[1]["paused"], true);
        assert!(list[1].get("paused_days_ago").is_none());
        assert_eq!(list[2]["paused"], false);
        assert!(list[2].get("paused_days_ago").is_none());
    }
}
