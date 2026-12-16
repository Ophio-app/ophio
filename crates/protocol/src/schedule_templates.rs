// SPDX-License-Identifier: Apache-2.0
//! Scheduled-task templates: ready-made schedules a person sets up with one
//! confirmation, and their own versions of them.
//!
//! A template is a Markdown file. Its frontmatter says what it is called, a
//! line about it, its suggested timing, where it runs (one project, or the
//! whole computer), the mode its runs get, whether it uses AI, its version,
//! and which facts Ophio gathers for each run. Its body is the instructions
//! each run is given, ending with the shape of the summary the run writes.
//!
//! Ophio's own templates ship with it, can't be changed and update with it.
//! A person customizes one by making their own copy in their templates
//! folder, which Library shows, or writes a new one there. Setting a
//! template up makes an ordinary schedule that records which template and
//! which version it came from; a later version never changes it.
//! Advertised as `schedule_templates_v1` (docs/scheduled-tasks.md).
use crate::{TaskId, launchers::CatalogFile, model::TaskMode};
use serde::{Deserialize, Serialize};

/// The feature string a computer with schedule templates advertises.
pub const FEATURE: &str = "schedule_templates_v1";
/// The largest template file read.
pub const MAX_TEMPLATE_BYTES: usize = 32 * 1024;
/// The most of a person's own templates read.
pub const MAX_OWN_TEMPLATES: usize = 100;
/// The longest template id: its file name without `.md`.
pub const MAX_TEMPLATE_ID: usize = 64;

/// Where a template's schedule runs.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema, ts_rs::TS,
)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum TemplateScope {
    /// One project the person chooses when setting it up.
    Project,
    /// The whole computer: each run is a task in Home.
    Computer,
}

/// Facts Ophio gathers itself for each run of a schedule, and gives the
/// run as data: categories and counts, never paths, names or file
/// contents.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema, ts_rs::TS,
)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum RunFacts {
    /// What the health check finds: sign-ins, updates, disk space, waiting
    /// and struggling tasks, project checks and usage limits.
    HealthCheck,
    /// What could be cleaned up: leftover folders, worktrees, branches and
    /// processes, and work that isn't saved anywhere else.
    CleanUp,
    /// How runs went lately: failed, stopped and struggling runs counted by
    /// project, tool and agent, with the kinds of tool call that failed.
    RunFailures,
    /// How each schedule has been going: its recent outcomes, how often it
    /// found nothing new, what its runs cost, and schedules that overlap.
    Schedules,
    /// The phones and chat links paired with this computer: their kind,
    /// permissions and how long since each was paired and last seen.
    Devices,
    /// What happened since the last morning: runs that ended, what waits
    /// for the person, scheduled results and Ophio's pull requests.
    Overnight,
    /// Visible work and upcoming items in one project.
    ProjectActivity,
}

impl RunFacts {
    /// Whether a schedule reading these facts needs the Manage permission,
    /// when it is saved and at every run: facts about the whole computer
    /// do. Every kind names its answer, so a new kind has to choose.
    pub fn needs_manage(self) -> bool {
        match self {
            RunFacts::HealthCheck
            | RunFacts::CleanUp
            | RunFacts::RunFailures
            | RunFacts::Schedules
            | RunFacts::Devices
            | RunFacts::Overnight => true,
            RunFacts::ProjectActivity => false,
        }
    }
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema, ts_rs::TS,
)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum TemplateSource {
    /// Ships with Ophio: read-only, and updated with it.
    BuiltIn,
    /// In the person's templates folder: theirs to change.
    Own,
}

/// One template, as the gallery and Library show it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema, ts_rs::TS)]
#[ts(export)]
pub struct ScheduleTemplate {
    /// The file's name without `.md`. A person's copy of a built-in
    /// template has the built-in's id.
    pub template_id: String,
    pub source: TemplateSource,
    pub name: String,
    /// What it does, in one line.
    pub line: String,
    /// The suggested timing, as a 5-field cron line.
    pub timing: String,
    /// The timing in words, when the line is valid.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub when: Option<String>,
    pub scope: TemplateScope,
    pub mode: TaskMode,
    /// False only when the file asks for runs kept off the internet, which
    /// a run gets only on a computer that can enforce it.
    pub internet: bool,
    /// Each run is a task for a coding tool, which counts towards its
    /// usage.
    pub uses_ai: bool,
    pub version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub facts: Option<RunFacts>,
    /// Each run works on a new branch of its own that stays on the computer,
    /// and, when the project has GitHub turned on, its summary suggests a
    /// separate chat to open a draft pull request from it. Only a Work
    /// template for one project asks for it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub pull_request: bool,
    /// The instructions each run is given, its summary's shape included.
    pub prompt: String,
    /// Where Library opens a person's own template to edit. Absent for a
    /// built-in one, and when the templates folder isn't in Library.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub file: Option<CatalogFile>,
    /// A built-in template the person has their own copy of: the gallery
    /// shows theirs.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub customized: bool,
    /// The person's copy of a built-in template: the built-in's newer
    /// version, while there is one they haven't chosen to keep theirs over.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub newer_version: Option<u32>,
    /// What stops it being set up, in a sentence: a file the person wrote
    /// with a mistake in it, say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub problem: Option<String>,
}

/// Every template on the computer: Ophio's first, then the person's.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema, ts_rs::TS)]
#[ts(export)]
pub struct ScheduleTemplatesView {
    pub templates: Vec<ScheduleTemplate>,
    /// The person's templates folder on the computer, when it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub folder: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema, ts_rs::TS)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
#[ts(export)]
pub enum TemplateAction {
    /// Make the person's own copy of a built-in template, to edit. A copy
    /// already there is theirs and is kept.
    Customize { template_id: String },
    /// Make a new template of the person's own. From a finished task, it
    /// starts with what that task was asked; otherwise with an example.
    Create {
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        from_task: Option<TaskId>,
    },
    /// For the person's copy of a built-in template with a newer version:
    /// keep theirs and stop offering this version, or move theirs to
    /// Library's recently deleted and copy the new version in its place.
    ChooseVersion {
        template_id: String,
        keep_mine: bool,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn actions_read_as_written() {
        let a: TemplateAction = serde_json::from_value(
            serde_json::json!({"action": "customize", "template_id": "health-check"}),
        )
        .unwrap();
        assert_eq!(
            a,
            TemplateAction::Customize {
                template_id: "health-check".into()
            }
        );
        let a: TemplateAction =
            serde_json::from_value(serde_json::json!({"action": "create", "name": "Mine"}))
                .unwrap();
        assert_eq!(
            a,
            TemplateAction::Create {
                name: "Mine".into(),
                from_task: None
            }
        );
        assert!(
            serde_json::from_value::<TemplateAction>(
                serde_json::json!({"action": "customize", "template_id": "x", "extra": 1})
            )
            .is_err()
        );
        assert_eq!(
            serde_json::to_value(RunFacts::CleanUp).unwrap(),
            serde_json::json!("clean_up")
        );
    }
}
