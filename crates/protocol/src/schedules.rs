// SPDX-License-Identifier: Apache-2.0
//! Scheduled tasks: work the computer starts by itself on a timetable, the
//! way cron does, each run an ordinary task with its usual Receipt.
//!
//! A schedule keeps what to do (the prompt, agent, model, effort, mode and
//! access every run gets, never more), where (one project, a chosen set of
//! projects, or the whole computer) and when (a 5-field cron line, read in
//! the computer's own time zone). The computer starts each run while it is
//! awake; a run it missed while asleep or off runs once when it is back,
//! never as a backlog. Only one run of a schedule goes at a time. A run that
//! goes fine says nothing; three failures in a row pause the schedule and
//! raise one item for the person.
//!
//! Ophio's ready-made schedules are templates: one made from a template
//! records which, and is the person's to change, pause or delete like any
//! other. Advertised as `schedules_v1`.
//!
//! A Chat's agent may suggest a schedule, or a change to one of its
//! project's schedules, as a card ([`ScheduleSuggestion`]); nothing is made
//! or changed until the person taps it, and a new one is saved only from the
//! editor. Advertised as `chat_schedules_v1`.
use crate::{
    AttentionId, ProjectId, RunId, ScheduleId, TaskId,
    access::ConversationAccess,
    capability::HarnessKind,
    model::{LaunchPolicy, TaskMode},
    time::Timestamp,
};
use serde::{Deserialize, Serialize};

/// The feature string a computer with schedules advertises.
pub const FEATURE: &str = "schedules_v1";
/// The feature string a computer advertises whose Chats' agents may suggest
/// schedules and changes to them.
pub const CHAT_FEATURE: &str = "chat_schedules_v1";
/// The computer and phone can group overnight schedule results.
pub const DIGEST_FEATURE: &str = "schedule_digest_v1";

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema, ts_rs::TS,
)]
#[ts(export)]
pub struct ScheduleDigestSettings {
    pub enabled: bool,
    /// Minutes from midnight in the computer's time zone.
    pub start_minute: u16,
    /// First minute outside the window, when the summary is due.
    pub end_minute: u16,
}

impl Default for ScheduleDigestSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            start_minute: 22 * 60,
            end_minute: 7 * 60,
        }
    }
}

impl ScheduleDigestSettings {
    pub fn valid(self) -> bool {
        self.start_minute < 24 * 60
            && self.end_minute < 24 * 60
            && self.start_minute != self.end_minute
    }
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema, ts_rs::TS,
)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum ScheduleDigestResult {
    NeedsYou,
    FoundSomething,
    NothingNew,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema, ts_rs::TS)]
#[ts(export)]
pub struct ScheduleDigestRun {
    pub task_id: TaskId,
    pub run_id: Option<RunId>,
    pub headline: String,
    pub result: ScheduleDigestResult,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema, ts_rs::TS)]
#[ts(export)]
pub struct ScheduleDigest {
    pub attention_id: AttentionId,
    pub due_at: Timestamp,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub daytime: bool,
    pub runs: Vec<ScheduleDigestRun>,
}

/// Keep even large windows within the phone's reply size limit.
pub const DIGEST_PAGE_SIZE: usize = 128;

impl ScheduleDigest {
    pub fn page(mut self, offset: u32) -> (Self, Option<u32>, u32) {
        use ScheduleDigestResult::*;
        self.runs.sort_by_key(|run| match run.result {
            NeedsYou => 0,
            FoundSomething => 1,
            Failed => 2,
            NothingNew => 3,
        });
        let total = u32::try_from(self.runs.len()).unwrap_or(u32::MAX);
        let offset = offset.min(total);
        let end = offset.saturating_add(DIGEST_PAGE_SIZE as u32).min(total);
        self.runs = self
            .runs
            .into_iter()
            .skip(offset as usize)
            .take((end - offset) as usize)
            .collect();
        (self, (end < total).then_some(end), total)
    }
}

/// The longest schedule name.
pub const MAX_NAME: usize = 120;
/// The longest prompt a schedule gives each run.
pub const MAX_PROMPT: usize = 20_000;
/// The longest cron line.
pub const MAX_CRON: usize = 120;
/// The most schedules on one computer.
pub const MAX_SCHEDULES: usize = 200;
/// The most projects a schedule for a chosen set names.
pub const MAX_PROJECTS: usize = 50;
/// The most past runs kept for each schedule, newest first.
pub const MAX_HISTORY: usize = 50;
/// Failed runs in a row after which a schedule pauses itself.
pub const PAUSE_AFTER_FAILURES: u32 = 3;

/// Which of Ophio's ready-made schedules this one was made from, and which
/// version of it. A later version never changes a schedule already made.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema, ts_rs::TS)]
#[ts(export)]
pub struct TemplateRef {
    pub template_id: String,
    pub version: u32,
}

/// Where a schedule's runs work.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema, ts_rs::TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[ts(export)]
pub enum ScheduleTarget {
    /// One project: each run is a task in it.
    Project { project_id: ProjectId },
    /// A chosen set of projects. Modelled, not yet run: saving one is
    /// refused until the computer can start it.
    Projects { project_ids: Vec<ProjectId> },
    /// The whole computer: each run is a task in Home, the person's home
    /// folder. Advertised with `schedule_templates_v1`; a computer without
    /// it refuses to save one.
    Computer,
}

impl ScheduleTarget {
    /// The project a run starts in, where there is exactly one.
    pub fn single_project(&self) -> Option<ProjectId> {
        match self {
            Self::Project { project_id } => Some(*project_id),
            Self::Projects { .. } | Self::Computer => None,
        }
    }
}

/// What each run of a schedule is given: exactly this, never more.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema, ts_rs::TS)]
#[ts(export)]
pub struct ScheduledWork {
    /// Each run's task title.
    pub title: String,
    pub prompt: String,
    pub harness: HarnessKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub effort: Option<String>,
    pub mode: TaskMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub launch_policy: Option<LaunchPolicy>,
    /// What an Ask run may read and reach. Omission is its own project,
    /// read-only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub access: Option<ConversationAccess>,
    /// Whether runs may use Ophio's agent browser. Omission is the task
    /// default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub browser: Option<bool>,
    /// Facts Ophio gathers itself as each run starts and adds to its
    /// instructions, marked as data. Set by the template it came from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub facts: Option<crate::schedule_templates::RunFacts>,
    /// Each run is linked to GitHub as new work on a branch of its own that
    /// stays on the computer: it uploads nothing, and its summary suggests a
    /// separate chat to open a draft pull request from the branch. Only for a
    /// Work schedule in one project, and only where the project has the
    /// GitHub workflow on; elsewhere the run leaves its branch on the computer
    /// without the suggestion. Set by the template it came from.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub pull_request: bool,
}

/// A schedule as the phone sends it to be made or changed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema, ts_rs::TS)]
#[ts(export)]
pub struct ScheduleDraft {
    /// None makes a new schedule; an id changes that one, at the revision
    /// in the command's `expected_revision`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub schedule_id: Option<ScheduleId>,
    pub name: String,
    pub target: ScheduleTarget,
    pub work: ScheduledWork,
    /// Five fields: minute, hour, day of month, month, day of week.
    pub cron: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub template: Option<TemplateRef>,
    /// The finished task "Repeat this…" was made from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub from_task: Option<TaskId>,
    /// The Chat card a new schedule was suggested on, whose instructions
    /// its agent wrote. Only for a new schedule; each card makes one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub suggested: Option<SuggestedIn>,
}

/// That the person has asked for the same kind of thing on several days in
/// a regular rhythm, as the computer noticed when a task they wrote
/// started. Its Receipt offers "Repeat this…" at this timing. Only the
/// person's own words are compared, on the computer; nothing leaves it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema, ts_rs::TS)]
#[ts(export)]
pub struct RepeatOffer {
    /// When they asked, one time for each day, oldest first, this task's
    /// own day last.
    pub asked: Vec<Timestamp>,
    /// The suggested timing: a 5-field cron line, and in words.
    pub cron: String,
    pub when: String,
    /// The rhythm in words, such as "on Mondays" or "on most weekdays".
    pub rhythm: String,
}

/// Where in a Chat a schedule was suggested: the chat, its turn, and the
/// suggestion's place in that turn's `RunReport.new_work`.
/// Kept on a schedule, so it reads fields a later release adds and still
/// loads after a rollback.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema, ts_rs::TS)]
#[ts(export)]
pub struct SuggestedIn {
    pub chat: TaskId,
    pub run: RunId,
    pub index: u32,
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema, ts_rs::TS,
)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum ScheduleOutcome {
    /// Its task is waiting in Next up or running.
    Running,
    /// Its run stopped for an approval or a question nobody has answered.
    Waiting,
    Succeeded,
    Failed,
    /// The person stopped it.
    Stopped,
    /// Nobody answered its approval or question in time, so Ophio stopped it.
    Unanswered,
    /// It waited in Next up too long to start, and was taken out.
    NotStarted,
    /// The previous run was still going, so this time was passed over.
    Skipped,
    /// Ophio didn't start it, and the note says why: the person who made
    /// the schedule may no longer start tasks, say.
    Refused,
}

impl ScheduleOutcome {
    /// Settled: nothing more comes of it.
    pub fn is_settled(self) -> bool {
        !matches!(self, Self::Running | Self::Waiting)
    }
    /// It counts towards pausing the schedule.
    pub fn is_failure(self) -> bool {
        matches!(
            self,
            Self::Failed | Self::Unanswered | Self::NotStarted | Self::Refused
        )
    }
}

/// One time a schedule came due, or was run by hand.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema, ts_rs::TS)]
#[ts(export)]
pub struct ScheduleRun {
    /// The time it was due, or when Run now was tapped.
    pub due_at: Timestamp,
    /// When the computer acted on it: later than `due_at` when it was asleep.
    pub fired_at: Timestamp,
    /// Started with Run now.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub manual: bool,
    /// The run's task, whose Receipt says what it did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub task_id: Option<TaskId>,
    /// The initial scheduled turn, even if the task was continued later.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub run_id: Option<RunId>,
    pub outcome: ScheduleOutcome,
    /// Why it was skipped, refused or stopped, in a sentence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub ended_at: Option<Timestamp>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema, ts_rs::TS)]
#[ts(export)]
pub struct Schedule {
    pub schedule_id: ScheduleId,
    #[schemars(range(max = crate::MAX_SAFE_INTEGER))]
    pub revision: u64,
    pub name: String,
    pub target: ScheduleTarget,
    pub work: ScheduledWork,
    pub cron: String,
    /// The cron line in words: "Every day at 8:00".
    pub when: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub template: Option<TemplateRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub from_task: Option<TaskId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub suggested: Option<SuggestedIn>,
    /// Suggested in a chat from the person's own message there
    /// (`ScheduleSuggestion::New.instructions_from_person`): its first
    /// instructions were theirs, not the agent's. Set by the computer.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub instructions_from_person: bool,
    pub paused: bool,
    /// Why it paused itself. None when the person paused it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub pause_reason: Option<String>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    /// None while paused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub next_run_at: Option<Timestamp>,
    pub failures_in_a_row: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub last_run: Option<ScheduleRun>,
}

/// Every schedule on the computer, and where they run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema, ts_rs::TS)]
#[ts(export)]
pub struct SchedulesView {
    /// Soonest next run first; paused ones last.
    pub schedules: Vec<Schedule>,
    /// The computer they run on, by the name the phone shows for it.
    pub computer: String,
    /// The computer's time zone, as an IANA name where it knows one.
    pub time_zone: String,
    /// Coding tools that can't run here without someone starting the turn,
    /// with the reason, so the editor leaves them out and says why.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<UnattendedRefusal>>", optional)]
    pub refused_tools: Vec<UnattendedRefusal>,
}

/// A coding tool a schedule can't use on this computer, and why.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema, ts_rs::TS)]
#[ts(export)]
pub struct UnattendedRefusal {
    pub harness: HarnessKind,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema, ts_rs::TS)]
#[ts(export)]
pub struct ScheduleDetail {
    pub schedule: Schedule,
    /// Newest first, at most [`MAX_HISTORY`].
    pub runs: Vec<ScheduleRun>,
}

/// A cron line read the way the computer will read it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema, ts_rs::TS)]
#[ts(export)]
pub struct CronPreview {
    /// The line in words, when it is valid.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub when: Option<String>,
    /// What is wrong with it, in a sentence, when it isn't.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub problem: Option<String>,
    /// The next few times it comes due.
    pub next: Vec<Timestamp>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema, ts_rs::TS)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
#[ts(export)]
pub enum ScheduleAction {
    /// Make a schedule, or change one.
    Save {
        schedule: Box<ScheduleDraft>,
    },
    /// Pause or resume. Resuming never runs what came due while paused.
    SetPaused {
        schedule_id: ScheduleId,
        paused: bool,
    },
    Delete {
        schedule_id: ScheduleId,
    },
    /// Run it once now, as it would run when due.
    RunNow {
        schedule_id: ScheduleId,
    },
}

/// What a Chat's agent suggests doing with schedules, shown as a card. The
/// computer writes it from the agent's call, after checking the timing, the
/// template and the schedule it names; the agent writes none of it directly.
/// A change to an existing schedule carries the revision the agent saw, and
/// a tap applies it only at that revision. Kept with the turn's report, so
/// it reads fields a later release adds and still loads after a rollback.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema, ts_rs::TS)]
#[serde(tag = "action", rename_all = "snake_case")]
#[ts(export)]
pub enum ScheduleSuggestion {
    /// A new schedule, opened in the editor for the person to read and
    /// save. From a template, its instructions are the template's;
    /// otherwise they are the agent's `prompt`.
    New {
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        template: Option<TemplateRef>,
        /// Whether `template` is Ophio's or the person's own, which share
        /// ids: an own one is shown only to a phone that may read Library.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        template_source: Option<crate::schedule_templates::TemplateSource>,
        target: ScheduleTarget,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        prompt: Option<String>,
        /// `prompt` is the person's own message from the turn, which Ophio
        /// copied because it noticed they keep asking for this; the agent
        /// chose only the name and timing. An older phone ignores it and
        /// says the agent wrote the instructions.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        #[ts(as = "Option<bool>", optional)]
        instructions_from_person: bool,
        mode: TaskMode,
        /// False when its runs are kept off the internet.
        internet: bool,
        cron: String,
        when: String,
    },
    Pause {
        schedule_id: ScheduleId,
        name: String,
        #[schemars(range(max = crate::MAX_SAFE_INTEGER))]
        revision: u64,
        when: String,
    },
    Resume {
        schedule_id: ScheduleId,
        name: String,
        #[schemars(range(max = crate::MAX_SAFE_INTEGER))]
        revision: u64,
        when: String,
    },
    /// Run at another time: `cron` and `when` are the new timing, `was`
    /// the timing in words when the agent looked.
    ChangeTime {
        schedule_id: ScheduleId,
        name: String,
        #[schemars(range(max = crate::MAX_SAFE_INTEGER))]
        revision: u64,
        was: String,
        cron: String,
        when: String,
    },
    /// Stop it for good. The phone asks once more before deleting it.
    Delete {
        schedule_id: ScheduleId,
        name: String,
        #[schemars(range(max = crate::MAX_SAFE_INTEGER))]
        revision: u64,
        when: String,
    },
}

impl ScheduleSuggestion {
    /// The schedule it changes; None for a new one.
    pub fn schedule_id(&self) -> Option<ScheduleId> {
        match self {
            Self::New { .. } => None,
            Self::Pause { schedule_id, .. }
            | Self::Resume { schedule_id, .. }
            | Self::ChangeTime { schedule_id, .. }
            | Self::Delete { schedule_id, .. } => Some(*schedule_id),
        }
    }
}

impl ScheduleAction {
    pub fn schedule_id(&self) -> Option<ScheduleId> {
        match self {
            Self::Save { schedule } => schedule.schedule_id,
            Self::SetPaused { schedule_id, .. }
            | Self::Delete { schedule_id }
            | Self::RunNow { schedule_id } => Some(*schedule_id),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn digest_page_keeps_urgent_runs_first_and_retains_every_run() {
        let quiet = ScheduleDigestRun {
            task_id: TaskId::new(),
            run_id: Some(RunId::new()),
            headline: "Nothing new".into(),
            result: ScheduleDigestResult::NothingNew,
        };
        let urgent = ScheduleDigestRun {
            result: ScheduleDigestResult::NeedsYou,
            ..quiet.clone()
        };
        let digest = ScheduleDigest {
            attention_id: AttentionId::new(),
            due_at: Timestamp(42),
            daytime: false,
            runs: vec![quiet.clone(); DIGEST_PAGE_SIZE]
                .into_iter()
                .chain([urgent.clone()])
                .collect(),
        };
        let (first, next, total) = digest.clone().page(0);
        assert_eq!(first.runs.len(), DIGEST_PAGE_SIZE);
        assert_eq!(first.runs[0], urgent);
        assert_eq!(total as usize, DIGEST_PAGE_SIZE + 1);
        let (last, next, remaining_total) = digest.page(next.unwrap());
        assert_eq!(last.runs, [quiet]);
        assert_eq!(remaining_total, total);
        assert_eq!(next, None);
    }

    #[test]
    fn targets_and_templates_read_as_written() {
        let project_id = ProjectId::new();
        let one: ScheduleTarget = serde_json::from_value(
            serde_json::json!({"kind": "project", "project_id": project_id}),
        )
        .unwrap();
        assert_eq!(one.single_project(), Some(project_id));
        let some: ScheduleTarget = serde_json::from_value(
            serde_json::json!({"kind": "projects", "project_ids": [project_id]}),
        )
        .unwrap();
        assert_eq!(some.single_project(), None);
        let all: ScheduleTarget =
            serde_json::from_value(serde_json::json!({"kind": "computer"})).unwrap();
        assert_eq!(all, ScheduleTarget::Computer);
        let draft: ScheduleDraft = serde_json::from_value(serde_json::json!({
            "name": "Health check",
            "target": {"kind": "computer"},
            "work": {"title": "Health check", "prompt": "Look", "harness": "claude_code", "mode": "ask"},
            "cron": "0 8 * * *",
            "template": {"template_id": "health_check", "version": 1},
        }))
        .unwrap();
        assert_eq!(
            draft.template,
            Some(TemplateRef {
                template_id: "health_check".into(),
                version: 1
            })
        );
        assert!(draft.schedule_id.is_none() && draft.from_task.is_none());
        assert!(draft.suggested.is_none());
    }

    #[test]
    fn a_chats_suggestions_read_as_written() {
        let schedule_id = ScheduleId::new();
        let pause: ScheduleSuggestion = serde_json::from_value(serde_json::json!({
            "action": "pause", "schedule_id": schedule_id, "name": "Tidy",
            "revision": 3, "when": "Every day at 8:00",
        }))
        .unwrap();
        assert_eq!(pause.schedule_id(), Some(schedule_id));
        let new = ScheduleSuggestion::New {
            name: "Tidy".into(),
            template: None,
            template_source: None,
            target: ScheduleTarget::Computer,
            prompt: Some("Tidy up".into()),
            instructions_from_person: false,
            mode: TaskMode::Work,
            internet: true,
            cron: "0 9 * * 1".into(),
            when: "Every Monday at 9:00".into(),
        };
        let text = serde_json::to_value(&new).unwrap();
        assert_eq!(text["action"], "new");
        assert_eq!(
            serde_json::from_value::<ScheduleSuggestion>(text).unwrap(),
            new
        );
        assert_eq!(new.schedule_id(), None);
        // Kept ones written by a later release still load after a rollback.
        let later: ScheduleSuggestion = serde_json::from_value(serde_json::json!({
            "action": "delete", "schedule_id": schedule_id, "name": "Tidy",
            "revision": 3, "when": "Daily", "later": true,
        }))
        .unwrap();
        assert_eq!(later.schedule_id(), Some(schedule_id));
        let at: SuggestedIn = serde_json::from_value(serde_json::json!({
            "chat": TaskId::new(), "run": RunId::new(), "index": 2, "later": "yes",
        }))
        .unwrap();
        assert_eq!(at.index, 2);
    }

    #[test]
    fn only_what_went_wrong_counts_towards_pausing() {
        use ScheduleOutcome::*;
        for o in [Failed, Unanswered, NotStarted, Refused] {
            assert!(o.is_failure() && o.is_settled(), "{o:?}");
        }
        for o in [Succeeded, Stopped, Skipped] {
            assert!(!o.is_failure() && o.is_settled(), "{o:?}");
        }
        for o in [Running, Waiting] {
            assert!(!o.is_failure() && !o.is_settled(), "{o:?}");
        }
    }
}
