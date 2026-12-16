// SPDX-License-Identifier: Apache-2.0
//! Schedules a chat's agent suggests (`ophio_propose` with `schedule`), and
//! the read-only view of its project's schedules it suggests them from
//! (`ophio_schedules`). Only a chat's turn has either: never a scheduled
//! run, an ordinary task, a chat working on GitHub, a channel or another
//! agent acting on its own.
//!
//! A suggestion changes nothing. The computer checks it (the timing, the
//! template, that the schedule is this project's and as the agent saw it)
//! and keeps it with the turn's other suggestions, so the person sees it as
//! a card. A new schedule opens in the editor for them to read and save;
//! a pause, resume, new time or stop is applied by their tap, through the
//! same schedule commands as Schedules, at the revision the agent saw.
//! Suggestions are never started as tasks (`NewWork.refused` says so to a
//! phone that doesn't know them).

use crate::proposals::{MAX, PROPOSED, PROPOSED_ALONE};
use crate::{CompanionHub, error};
use ports::bridge::ProposalExposure;
use protocol::model::{NewWork, Project, Run, Task, TaskMode};
use protocol::schedule_templates::{ScheduleTemplate, TemplateScope, TemplateSource};
use protocol::schedules::{
    MAX_NAME, MAX_PROMPT, Schedule, ScheduleSuggestion, ScheduleTarget, TemplateRef,
};
use protocol::{ErrorCode, ProtocolError, RunId, ScheduleId};
use serde::Deserialize;
use serde_json::{Value, json};

pub(crate) const NOT_AVAILABLE: &str =
    "Only a chat suggests schedules. Say what you would schedule in your reply instead.";

/// A chat's turn Ophio started itself (a wake-up, news of a task) doesn't
/// suggest schedules: only one the person started, answering them.
pub(crate) const NOT_ASKED: &str = "Only a turn the person started suggests schedules. If one would help, say so in your reply; they can ask for it.";

/// What a phone that doesn't know schedule suggestions says on the card,
/// and why such a card never starts as a task.
pub(crate) const UPDATE_PHONE: &str = "Update Øphio on your phone to set up schedules from a chat.";

/// The timings the editor offers by name, as the agent may name them.
const PRESETS: &[(&str, &str)] = &[
    ("daily", "0 8 * * *"),
    ("weekdays", "0 9 * * 1-5"),
    ("monday", "0 9 * * 1"),
    ("every_6_hours", "0 */6 * * *"),
];

/// The agent's `schedule` argument, read only for these keys.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Call {
    action: Action,
    #[serde(default)]
    schedule_id: Option<String>,
    #[serde(default)]
    template: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    instructions: Option<String>,
    #[serde(default)]
    mode: Option<String>,
    #[serde(default, rename = "where")]
    place: Option<String>,
    #[serde(default)]
    timing: Option<String>,
    /// Only when Ophio told this turn the person keeps asking for it
    /// (`repeat_requests`): the person's own message becomes the
    /// instructions, word for word, instead of any the agent writes.
    #[serde(default)]
    their_words: bool,
}

#[derive(Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Action {
    New,
    Pause,
    Resume,
    ChangeTime,
    Delete,
}

fn invalid(m: impl Into<String>) -> ProtocolError {
    error(ErrorCode::InvalidRequest, m)
}

/// A preset name or a cron line, checked: the line and its words.
fn timing(text: &str) -> Result<(String, String), ProtocolError> {
    let text = text.trim();
    let cron = PRESETS
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(text))
        .map_or(text, |(_, cron)| cron);
    let line = crate::schedule_timing::parse(cron)
        .map_err(|why| invalid(format!("That timing doesn't work: {why}")))?;
    Ok((line.text().to_owned(), line.words()))
}

fn mode(text: Option<&str>) -> Result<TaskMode, ProtocolError> {
    match text.map(|m| m.trim().to_lowercase()).as_deref() {
        None | Some("work") => Ok(TaskMode::Work),
        Some("plan") => Ok(TaskMode::Plan),
        Some("ask") => Ok(TaskMode::Ask),
        Some(_) => Err(invalid("mode is work, plan or ask.")),
    }
}

/// Whether text holds characters a person can't see on a card or in the
/// editor: controls other than newline and tab, and zero-width, direction
/// and tag characters, which can make text read other than it is.
pub(crate) fn hidden_characters(text: &str) -> bool {
    text.chars()
        .any(|c| (c.is_control() && c != '\n' && c != '\t') || crate::report_inbox::is_format(c))
}

/// `what` reads as a subject: "The name holds", "The instructions hold".
fn hidden_refusal(what: &str) -> ProtocolError {
    invalid(format!(
        "{what} characters the person can't see (control, zero-width, direction or tag characters). Write it again in plain text."
    ))
}

fn quoted(name: &str) -> String {
    format!("“{}”", name.trim())
}

impl CompanionHub {
    /// Whether this run is a chat's turn that may suggest schedules.
    fn chat_turn(&self, run_id: RunId, task: &Task) -> Result<(), ProtocolError> {
        let exposure = self.read(|r| {
            let run: Run = r.require("run", run_id)?;
            crate::proposals::exposure(r, &run, task, crate::checklist::answers(r, task.task_id)?)
        })?;
        if exposure != ProposalExposure::Chat {
            return Err(error(ErrorCode::PermissionDenied, NOT_AVAILABLE));
        }
        if !self.read(|r| crate::proposals::is_person_turn(r, run_id))? {
            return Err(error(ErrorCode::PermissionDenied, NOT_ASKED));
        }
        Ok(())
    }

    /// Every template there is, the person's own copy before Ophio's, as a
    /// phone sets one up.
    async fn templates_for_chat(&self) -> Result<Vec<ScheduleTemplate>, ProtocolError> {
        let own = match self.inner.launchers.ophio_templates.clone() {
            Some(folder) => {
                tokio::task::spawn_blocking(move || crate::schedule_templates::read_own(&folder))
                    .await
                    .map_err(|_| crate::internal("Reading templates stopped"))?
            }
            None => Vec::new(),
        };
        let mut all: Vec<ScheduleTemplate> = own
            .iter()
            .map(|(id, _, text)| crate::schedule_templates::parse(id, TemplateSource::Own, text))
            .collect();
        for (id, text) in crate::schedule_templates::BUILT_INS {
            if !all.iter().any(|t| t.template_id == *id) {
                all.push(crate::schedule_templates::parse(
                    id,
                    TemplateSource::BuiltIn,
                    text,
                ));
            }
        }
        Ok(all)
    }

    /// The schedules of this chat's project, as the agent may see them.
    async fn project_schedules(&self, task: &Task) -> Result<Vec<Schedule>, ProtocolError> {
        let view = self.schedules_view().await?;
        Ok(view
            .schedules
            .into_iter()
            .filter(|s| {
                matches!(&s.target, ScheduleTarget::Project { project_id } if *project_id == task.project_id)
            })
            .collect())
    }

    /// `ophio_schedules`: names, timing, paused and the last run's outcome
    /// of the project's schedules, and the templates there are. Never a
    /// schedule's instructions, what its runs said, or a note.
    pub(crate) async fn schedules_for_agent(
        &self,
        run_id: RunId,
        task: &Task,
    ) -> Result<String, ProtocolError> {
        self.chat_turn(run_id, task)?;
        let zone = self.schedule_zone().name();
        let schedules: Vec<Value> = self
            .project_schedules(task)
            .await?
            .iter()
            .map(|s| {
                json!({
                    "schedule_id": s.schedule_id,
                    "name": s.name,
                    "when": s.when,
                    "cron": s.cron,
                    "mode": s.work.mode,
                    "paused": s.paused,
                    "paused_by_itself": s.paused && s.pause_reason.is_some(),
                    "failures_in_a_row": s.failures_in_a_row,
                    "last_run": s.last_run.as_ref().map(|r| r.outcome),
                    "template": s.template.as_ref().map(|t| &t.template_id),
                })
            })
            .collect();
        let templates: Vec<Value> = self
            .templates_for_chat()
            .await?
            .iter()
            .filter(|t| t.problem.is_none())
            .map(|t| {
                json!({
                    "template_id": t.template_id,
                    "name": t.name,
                    "what": t.line,
                    "when": t.when,
                    "where": match t.scope { TemplateScope::Project => "project", TemplateScope::Computer => "computer" },
                    "mode": t.mode,
                    "own": t.source == TemplateSource::Own,
                })
            })
            .collect();
        Ok(json!({
            "time_zone": zone,
            "runs": "Schedules run on this computer while it is awake; a time missed while it slept runs once when it wakes.",
            "schedules": schedules,
            "templates": templates,
        })
        .to_string())
    }

    /// `ophio_propose` with `schedule`: checks it, keeps it as a card, and
    /// says what the person will see. Changes nothing.
    pub(crate) async fn propose_schedule(
        &self,
        run_id: RunId,
        task: &Task,
        call: &Value,
    ) -> Result<String, ProtocolError> {
        self.chat_turn(run_id, task)?;
        let call: Call = serde_json::from_value(call.clone()).map_err(|e| {
            invalid(format!(
                "schedule takes action, schedule_id, template, name, instructions, their_words, mode and timing: {e}"
            ))
        })?;
        let suggestion = if call.action == Action::New {
            self.new_schedule(run_id, task, &call).await?
        } else {
            self.schedule_change(task, &call).await?
        };
        let (title, brief, mode, said) = match &suggestion {
            ScheduleSuggestion::New {
                name,
                prompt,
                mode,
                when,
                template,
                instructions_from_person,
                ..
            } => (
                name.clone(),
                prompt.clone().unwrap_or_else(|| {
                    format!("Set up the schedule {} from its template.", quoted(name))
                }),
                *mode,
                format!(
                    "Suggested the schedule {} ({when}){}. Nothing is set up: the person sees a card when your turn ends, reads it in their schedule editor and saves it themselves.",
                    quoted(name),
                    if template.is_some() {
                        ", from its template"
                    } else if *instructions_from_person {
                        ", with their own message as its instructions"
                    } else {
                        ""
                    }
                ),
            ),
            ScheduleSuggestion::Pause { name, .. } => (
                format!("Pause {}", quoted(name)),
                format!("Pause the schedule {}.", quoted(name)),
                TaskMode::Ask,
                format!(
                    "Suggested pausing {}. Nothing has changed: the person pauses it with a tap on the card when your turn ends.",
                    quoted(name)
                ),
            ),
            ScheduleSuggestion::Resume { name, .. } => (
                format!("Resume {}", quoted(name)),
                format!("Resume the schedule {}.", quoted(name)),
                TaskMode::Ask,
                format!(
                    "Suggested resuming {}. Nothing has changed: the person resumes it with a tap on the card when your turn ends. Times missed while it was paused don't run.",
                    quoted(name)
                ),
            ),
            ScheduleSuggestion::ChangeTime { name, when, .. } => (
                format!("Run {} at a new time", quoted(name)),
                format!("Change when the schedule {} runs to: {when}.", quoted(name)),
                TaskMode::Ask,
                format!(
                    "Suggested running {} {}. Nothing has changed: the person applies it with a tap on the card when your turn ends.",
                    quoted(name),
                    when.to_lowercase()
                ),
            ),
            ScheduleSuggestion::Delete { name, .. } => (
                format!("Stop {}", quoted(name)),
                format!("Delete the schedule {}.", quoted(name)),
                TaskMode::Ask,
                format!(
                    "Suggested stopping {} for good. Nothing has changed: the person deletes it from the card, and is asked once more first.",
                    quoted(name)
                ),
            ),
        };
        let work = NewWork {
            title,
            brief,
            mode,
            issue: None,
            needs: None,
            refused: Some(UPDATE_PHONE.into()),
            after: None,
            all_issues: false,
            schedule: Some(suggestion),
        };
        self.write(|tx| {
            let run: Run = tx.read().require("run", run_id)?;
            if run.state.is_terminal() {
                return Err(error(ErrorCode::Expired, "Run is no longer active").into());
            }
            let mut kept: Vec<NewWork> = tx.read().get(PROPOSED, run_id)?.unwrap_or_default();
            if kept.len() >= MAX {
                return Err(invalid(format!(
                    "One turn proposes at most {MAX} suggestions; {} are already proposed.",
                    kept.len()
                ))
                .into());
            }
            if kept
                .iter()
                .any(|k| k.schedule.is_some() && k.schedule == work.schedule)
            {
                return Err(invalid("You already suggested that this turn.").into());
            }
            // Each change binds to the schedule as the agent saw it, so a
            // second change to the same one would go stale with the first tap.
            let changes = work.schedule.as_ref().and_then(ScheduleSuggestion::schedule_id);
            if changes.is_some()
                && kept.iter().any(|k| {
                    k.schedule.as_ref().and_then(ScheduleSuggestion::schedule_id) == changes
                })
            {
                return Err(invalid(
                    "This turn already suggests a change to that schedule. Suggest one change for each schedule.",
                )
                .into());
            }
            let mut told: Vec<bool> = tx.read().get(PROPOSED_ALONE, run_id)?.unwrap_or_default();
            told.resize(kept.len(), false);
            told.push(false);
            tx.put(PROPOSED_ALONE, run_id, &told)?;
            kept.push(work);
            tx.put(PROPOSED, run_id, &kept)?;
            Ok(())
        })?;
        Ok(said)
    }

    async fn new_schedule(
        &self,
        run_id: RunId,
        task: &Task,
        call: &Call,
    ) -> Result<ScheduleSuggestion, ProtocolError> {
        if call.schedule_id.is_some() {
            return Err(invalid("A new schedule has no schedule_id."));
        }
        // The person's own message, as Ophio told this turn about it.
        let told = if call.their_words {
            if call.template.is_some() || call.instructions.is_some() {
                return Err(invalid(
                    "their_words uses the person's own message as the instructions. Leave out template and instructions.",
                ));
            }
            Some(
                self.read(|r| crate::repeat_requests::told(r, run_id))?
                    .ok_or_else(|| {
                        invalid(
                            "their_words is only for a request Øphio said the person keeps making this turn. Write the instructions instead.",
                        )
                    })?,
            )
        } else {
            None
        };
        let name = |fallback: Option<&str>| -> Result<String, ProtocolError> {
            let name = call.name.as_deref().or(fallback).unwrap_or("").trim();
            if name.is_empty() {
                return Err(invalid("Give the new schedule a name."));
            }
            if name.chars().count() > MAX_NAME {
                return Err(invalid(format!(
                    "A schedule's name is up to {MAX_NAME} characters."
                )));
            }
            if hidden_characters(name) {
                return Err(hidden_refusal("The name holds"));
            }
            Ok(name.to_owned())
        };
        let project = ScheduleTarget::Project {
            project_id: task.project_id,
        };
        let home = self
            .read(|r| r.get::<Project>("project", task.project_id))?
            .is_some_and(|p| p.home);
        if let Some(id) = &call.template {
            if call.instructions.is_some() || call.mode.is_some() || call.place.is_some() {
                return Err(invalid(
                    "A template's instructions, mode and place are its own. Leave out instructions and mode, or suggest a schedule without a template.",
                ));
            }
            let templates = self.templates_for_chat().await?;
            let t = templates
                .iter()
                .find(|t| t.template_id == id.trim())
                .ok_or_else(|| {
                    invalid("There is no template with that id. Look again with ophio_schedules.")
                })?;
            if let Some(problem) = &t.problem {
                return Err(invalid(format!("That template can't be set up: {problem}")));
            }
            if home && t.scope == TemplateScope::Project {
                return Err(invalid(
                    "That template runs in one project, and this chat is in Home, which isn't one. Suggest it from a chat in the project.",
                ));
            }
            let (cron, when) = timing(call.timing.as_deref().unwrap_or(&t.timing))?;
            return Ok(ScheduleSuggestion::New {
                name: name(Some(&t.name))?,
                template: Some(TemplateRef {
                    template_id: t.template_id.clone(),
                    version: t.version,
                }),
                template_source: Some(t.source),
                target: match t.scope {
                    TemplateScope::Computer => ScheduleTarget::Computer,
                    TemplateScope::Project => project,
                },
                prompt: None,
                instructions_from_person: false,
                mode: t.mode,
                internet: t.internet,
                cron,
                when,
            });
        }
        let prompt = match &told {
            Some(told) => told.words.trim(),
            None => call.instructions.as_deref().unwrap_or("").trim(),
        };
        if prompt.is_empty() {
            return Err(invalid(
                "Name a template, or write the instructions each run gets.",
            ));
        }
        if prompt.chars().count() > MAX_PROMPT {
            return Err(invalid(format!(
                "Instructions are up to {MAX_PROMPT} characters."
            )));
        }
        if hidden_characters(prompt) {
            return Err(hidden_refusal("The instructions hold"));
        }
        let timing_text = call
            .timing
            .as_deref()
            .or(told.as_ref().map(|t| t.cron.as_str()))
            .ok_or_else(|| {
                invalid("Say when it runs: a timing such as weekdays, or a cron line.")
            })?;
        let (cron, when) = timing(timing_text)?;
        // Instructions an agent wrote run only in its chat's project; the
        // whole computer is a template's, as in the editor.
        match call.place.as_deref().map(str::trim) {
            None | Some("project") => {}
            Some("computer") => {
                return Err(invalid(
                    "Instructions you write run only in this chat's project. For the whole computer, suggest one of the templates that runs there.",
                ));
            }
            Some(_) => return Err(invalid("where is project.")),
        }
        Ok(ScheduleSuggestion::New {
            name: name(None)?,
            template: None,
            template_source: None,
            target: project,
            prompt: Some(prompt.to_owned()),
            instructions_from_person: told.is_some(),
            mode: mode(call.mode.as_deref())?,
            internet: true,
            cron,
            when,
        })
    }

    async fn schedule_change(
        &self,
        task: &Task,
        call: &Call,
    ) -> Result<ScheduleSuggestion, ProtocolError> {
        if call.template.is_some()
            || call.name.is_some()
            || call.instructions.is_some()
            || call.mode.is_some()
            || call.place.is_some()
        {
            return Err(invalid(
                "A change names only schedule_id, and timing for change_time. To change anything else, the person edits the schedule.",
            ));
        }
        let id: ScheduleId = call
            .schedule_id
            .as_deref()
            .and_then(|id| id.trim().parse().ok())
            .ok_or_else(|| {
                invalid("Name the schedule to change by its schedule_id from ophio_schedules.")
            })?;
        let s = self
            .project_schedules(task)
            .await?
            .into_iter()
            .find(|s| s.schedule_id == id)
            .ok_or_else(|| {
                invalid(
                    "That isn't one of this project's schedules. Look again with ophio_schedules.",
                )
            })?;
        if call.action != Action::ChangeTime && call.timing.is_some() {
            return Err(invalid("Only change_time takes a timing."));
        }
        let (schedule_id, name, revision, when) =
            (s.schedule_id, s.name.clone(), s.revision, s.when.clone());
        Ok(match call.action {
            Action::Pause if s.paused => {
                return Err(invalid(format!("{} is already paused.", quoted(&name))));
            }
            Action::Pause => ScheduleSuggestion::Pause {
                schedule_id,
                name,
                revision,
                when,
            },
            Action::Resume if !s.paused => {
                return Err(invalid(format!("{} isn't paused.", quoted(&name))));
            }
            Action::Resume => ScheduleSuggestion::Resume {
                schedule_id,
                name,
                revision,
                when,
            },
            Action::ChangeTime => {
                let (cron, new_when) = timing(
                    call.timing
                        .as_deref()
                        .ok_or_else(|| invalid("Say the new timing."))?,
                )?;
                if cron == s.cron {
                    return Err(invalid(format!(
                        "{} already runs {}.",
                        quoted(&name),
                        when.to_lowercase()
                    )));
                }
                ScheduleSuggestion::ChangeTime {
                    schedule_id,
                    name,
                    revision,
                    was: when,
                    cron,
                    when: new_when,
                }
            }
            Action::Delete => ScheduleSuggestion::Delete {
                schedule_id,
                name,
                revision,
                when,
            },
            Action::New => return Err(invalid("A new schedule has no schedule_id.")),
        })
    }
}

/// That a new schedule saved as suggested in a chat names a new-schedule
/// card that chat's turn really has, and whether that card's instructions
/// were the person's own words.
pub(crate) fn check_suggested(
    r: &store::Read<'_>,
    at: &protocol::schedules::SuggestedIn,
) -> store::Result<bool> {
    let card = r
        .get::<Run>("run", at.run)?
        .filter(|run| run.task_id == at.chat)
        .and_then(|run| run.outcome)
        .and_then(|o| o.report)
        .and_then(|report| report.new_work.into_iter().nth(at.index as usize));
    match card.and_then(|w| w.schedule) {
        Some(ScheduleSuggestion::New {
            instructions_from_person,
            ..
        }) => Ok(instructions_from_person),
        _ => Err(invalid("That chat didn't suggest this schedule.").into()),
    }
}
