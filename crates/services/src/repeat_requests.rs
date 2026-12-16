// SPDX-License-Identifier: Apache-2.0
//! Noticing that the person keeps asking for the same kind of thing, so
//! Ophio can offer once to put it on a schedule.
//!
//! When the person starts a chat's turn with their own message, or a task
//! they wrote, the computer compares their words with their own earlier
//! requests in that project over the last five weeks: the first message of
//! each chat and task they wrote, and the messages they sent in its chats
//! later. Only their words count, never an agent's, and nothing here calls
//! a model or leaves the computer. When the same kind of request comes on
//! at least three days in a regular rhythm (the same weekday, most
//! weekdays, or every day) and no schedule in the project covers it:
//!
//! - a chat's agent is told in one line of its turn (`note`), and may offer
//!   a schedule card whose instructions are the person's own message
//!   (`their_words` in `chat_schedules`);
//! - a task gets `Task.repeat_offer`, which its Receipt shows beside
//!   "Repeat this…".
//!
//! "The same kind" is deliberately strict: both requests share at least two
//! key words once small words, politeness and time words are left out, and
//! those shared words are most of each. A miss costs nothing; a wrong offer
//! is clutter. A pattern is raised once, then not again for a month
//! (`OFFERED`), and never while the person has turned offers off
//! (`AgentPreferences.repeat_offers`).

use std::collections::{BTreeMap, BTreeSet};

use chrono::{Datelike, Duration as Days, NaiveDate, NaiveDateTime, Timelike, Weekday};
use protocol::model::{Project, Run, Task, TaskKind};
use protocol::schedules::{MAX_PROMPT, RepeatOffer, Schedule, ScheduleTarget};
use protocol::time::Timestamp;
use protocol::{ProjectId, RunId, TaskId};
use serde::{Deserialize, Serialize};

use crate::schedule_timing::Zone;

/// The patterns raised in a project, by project id: each one's key words
/// and when, so the same one isn't raised again within `QUIET_DAYS`.
pub(crate) const OFFERED: &str = "repeat_offered";
/// What a chat's turn was told, by run id: the person's own message its
/// schedule card may use word for word, and the timing suggested.
pub(crate) const TOLD: &str = "repeat_told";

/// How far back requests are compared: five weeks, so the same weekday
/// four times before today.
const LOOK_BACK_DAYS: i64 = 35;
/// How long after raising a pattern it stays quiet, offered or not.
pub(crate) const QUIET_DAYS: i64 = 30;
/// Days with the request, today's among them, that make a rhythm.
const DAYS_NEEDED: usize = 3;
/// At most this many earlier requests are read; the newest come first.
const MAX_TASKS: usize = 400;
/// Earlier titles named to the agent, each cut to this many characters.
const MAX_TITLES: usize = 3;
const MAX_TITLE: usize = 60;

const DAY_MS: i64 = 24 * 60 * 60 * 1000;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct Told {
    /// The person's own message, as it becomes a schedule's instructions.
    pub(crate) words: String,
    pub(crate) cron: String,
    pub(crate) when: String,
    /// The line the turn was told, so a retried launch says the same.
    pub(crate) note: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Offered {
    terms: BTreeSet<String>,
    at: Timestamp,
}

/// What this run's turn was told, if anything.
pub(crate) fn told(r: &store::Read<'_>, run_id: RunId) -> store::Result<Option<Told>> {
    r.get(TOLD, run_id)
}

/// Words that say nothing about what kind of thing is asked for: function
/// words, politeness, time words (a rhythm is found from the dates, not the
/// wording), and the verbs people wrap any request in.
const STOP: &[&str] = &[
    "about",
    "above",
    "after",
    "again",
    "all",
    "also",
    "and",
    "any",
    "anything",
    "are",
    "around",
    "ask",
    "asked",
    "back",
    "been",
    "before",
    "being",
    "but",
    "can",
    "could",
    "did",
    "does",
    "doing",
    "done",
    "each",
    "either",
    "even",
    "ever",
    "every",
    "for",
    "from",
    "get",
    "give",
    "going",
    "got",
    "had",
    "has",
    "have",
    "having",
    "help",
    "her",
    "here",
    "him",
    "his",
    "how",
    "into",
    "its",
    "just",
    "know",
    "last",
    "let",
    "like",
    "look",
    "make",
    "may",
    "maybe",
    "me",
    "might",
    "mine",
    "more",
    "most",
    "much",
    "must",
    "need",
    "needs",
    "new",
    "next",
    "not",
    "now",
    "off",
    "okay",
    "once",
    "one",
    "only",
    "onto",
    "our",
    "ours",
    "out",
    "over",
    "please",
    "quick",
    "quickly",
    "really",
    "same",
    "see",
    "she",
    "should",
    "show",
    "some",
    "something",
    "still",
    "such",
    "sure",
    "take",
    "tell",
    "than",
    "thank",
    "thanks",
    "that",
    "the",
    "their",
    "them",
    "then",
    "there",
    "these",
    "they",
    "thing",
    "things",
    "this",
    "those",
    "through",
    "too",
    "try",
    "under",
    "until",
    "upon",
    "usual",
    "very",
    "want",
    "was",
    "way",
    "well",
    "were",
    "what",
    "when",
    "where",
    "whether",
    "which",
    "while",
    "who",
    "whom",
    "why",
    "will",
    "with",
    "would",
    "yes",
    "yet",
    "you",
    "your",
    "yours",
    "today",
    "tonight",
    "tomorrow",
    "yesterday",
    "morning",
    "afternoon",
    "evening",
    "night",
    "day",
    "days",
    "daily",
    "week",
    "weeks",
    "weekly",
    "weekday",
    "weekdays",
    "weekend",
    "month",
    "monthly",
    "time",
    "monday",
    "mondays",
    "tuesday",
    "tuesdays",
    "wednesday",
    "wednesdays",
    "thursday",
    "thursdays",
    "friday",
    "fridays",
    "saturday",
    "saturdays",
    "sunday",
    "sundays",
    "hey",
    "hello",
    "hi",
    "kindly",
    "lets",
    "let's",
    "it's",
    "i'm",
    "don't",
    "can't",
    "ophio",
    "øphio",
];

/// The key words of a request: lowercased, split at anything that isn't a
/// letter or digit, without words of under three letters, numbers or the
/// words in `STOP`, and lightly stemmed so "updates", "updated" and
/// "updating" are one word.
pub(crate) fn terms(text: &str) -> BTreeSet<String> {
    text.to_lowercase()
        .split(|c: char| !(c.is_alphanumeric() || c == '\''))
        .map(|w| w.trim_matches('\''))
        .filter(|w| w.chars().count() >= 3)
        .filter(|w| !w.chars().all(|c| c.is_ascii_digit()))
        .filter(|w| !STOP.contains(w))
        .map(stem)
        .filter(|w| !STOP.contains(&w.as_str()))
        .filter(|w| w.chars().count() >= 3)
        .collect()
}

fn stem(word: &str) -> String {
    let mut w = word.to_owned();
    let len = |w: &str| w.chars().count();
    if w.ends_with("ies") && len(&w) > 4 {
        w.truncate(w.len() - 3);
        w.push('y');
    } else if w.ends_with("sses") {
        w.truncate(w.len() - 2);
    } else if w.ends_with('s') && !w.ends_with("ss") && len(&w) > 3 {
        w.pop();
    }
    if w.ends_with("ing") && len(&w) > 5 {
        w.truncate(w.len() - 3);
    } else if w.ends_with("ed") && len(&w) > 4 {
        w.truncate(w.len() - 2);
    }
    if w.ends_with('e') && len(&w) > 3 {
        w.pop();
    }
    w
}

/// Whether two requests ask for the same kind of thing: at least two key
/// words in common, those shared words at least three quarters of the
/// shorter request's, and at least 60% of both together (Dice). Strict on
/// purpose: two requests that merely touch the same subject don't match.
pub(crate) fn same_kind(a: &BTreeSet<String>, b: &BTreeSet<String>) -> bool {
    let shared = a.intersection(b).count();
    let smaller = a.len().min(b.len());
    shared >= 2 && shared * 4 >= smaller * 3 && shared * 10 >= (a.len() + b.len()) * 3
}

/// Whether a schedule already does this: most of the request's key words
/// (three quarters, and at least two) are in the schedule's name and
/// instructions.
fn covered(request: &BTreeSet<String>, schedule: &BTreeSet<String>) -> bool {
    let shared = request.intersection(schedule).count();
    shared >= 2.min(request.len()) && shared * 4 >= request.len() * 3
}

#[derive(Deserialize)]
struct KeptSchedule {
    schedule: Schedule,
}

/// The key words of each of the project's schedules, paused ones too.
fn schedule_terms(r: &store::Read<'_>, project: ProjectId) -> store::Result<Vec<BTreeSet<String>>> {
    Ok(r.list::<KeptSchedule>(crate::schedules::SCHEDULES)?
        .into_iter()
        .map(|k| k.schedule)
        .filter(
            |s| matches!(s.target, ScheduleTarget::Project { project_id } if project_id == project),
        )
        .map(|s| terms(&format!("{}\n{}\n{}", s.name, s.work.title, s.work.prompt)))
        .collect())
}

/// One of the person's earlier requests.
struct Asked {
    at: Timestamp,
    title: String,
    terms: BTreeSet<String>,
}

/// The few fields of a turn's start this reads: what the person wrote.
#[derive(Deserialize)]
struct Intent {
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    side_turn: Option<bool>,
}

/// The person's own requests in a project since `since`, leaving out
/// `this_task`'s first message and the turn `this_run`.
fn earlier(
    r: &store::Read<'_>,
    project: ProjectId,
    since: Timestamp,
    now: Timestamp,
    this_task: Option<TaskId>,
    this_run: Option<RunId>,
) -> store::Result<Vec<Asked>> {
    let mut asked = Vec::new();
    for task in r.history_briefing_tasks(project, since, now, MAX_TASKS)? {
        let title = task.title.clone();
        // The first message, when the person wrote it: a chat they started
        // or a task they asked for. Never a scheduled run's, a suggestion's
        // or another agent's.
        if task.instructions_from_person && task.created_at.0 >= since.0 {
            let first = r.history_first_run(task.task_id)?.map(|run| run.run_id);
            let is_this = Some(task.task_id) == this_task || (first.is_some() && first == this_run);
            if !is_this
                && let Some((words, _)) =
                    r.get::<(String, serde_json::Value)>("prompt", task.task_id)?
            {
                asked.push(Asked {
                    at: task.created_at,
                    title: title.clone(),
                    terms: terms(&words),
                });
            }
        }
        // What they wrote in a chat later, turn by turn.
        if task.conversation {
            for run in r.history_runs(&task, false)? {
                if Some(run.run_id) == this_run
                    || run.admitted_at.0 < since.0
                    || !crate::proposals::is_person_turn(r, run.run_id)?
                {
                    continue;
                }
                let Some(intent) = r.get::<Intent>("run_intent", run.run_id)? else {
                    continue;
                };
                if intent.side_turn == Some(true) {
                    continue;
                }
                if let Some(words) = intent.text.filter(|t| !t.trim().is_empty()) {
                    asked.push(Asked {
                        at: run.admitted_at,
                        title: title.clone(),
                        terms: terms(&words),
                    });
                }
            }
        }
    }
    Ok(asked)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Rhythm {
    Daily,
    Weekdays,
    Weekly(Weekday),
}

impl Rhythm {
    /// As the agent is told it: "every Monday".
    fn pattern(self) -> String {
        match self {
            Self::Daily => "every day".into(),
            Self::Weekdays => "most weekdays".into(),
            Self::Weekly(day) => format!("every {}", day_name(day)),
        }
    }
    /// As the Receipt says it: "You've asked for this on Mondays".
    fn words(self) -> String {
        match self {
            Self::Daily => "every day".into(),
            Self::Weekdays => "on most weekdays".into(),
            Self::Weekly(day) => format!("on {}s", day_name(day)),
        }
    }
    fn days(self) -> &'static str {
        match self {
            Self::Daily => "*",
            Self::Weekdays => "1-5",
            Self::Weekly(day) => match day {
                Weekday::Sun => "0",
                Weekday::Mon => "1",
                Weekday::Tue => "2",
                Weekday::Wed => "3",
                Weekday::Thu => "4",
                Weekday::Fri => "5",
                Weekday::Sat => "6",
            },
        }
    }
}

fn day_name(day: Weekday) -> &'static str {
    match day {
        Weekday::Mon => "Monday",
        Weekday::Tue => "Tuesday",
        Weekday::Wed => "Wednesday",
        Weekday::Thu => "Thursday",
        Weekday::Fri => "Friday",
        Weekday::Sat => "Saturday",
        Weekday::Sun => "Sunday",
    }
}

fn weekend(day: NaiveDate) -> bool {
    matches!(day.weekday(), Weekday::Sat | Weekday::Sun)
}

/// The rhythm of the days `asked`, today's among them, if it has one:
/// three of the last five days with a weekend day among them; three of the
/// last five working days; or three of the last five of today's weekday.
pub(crate) fn rhythm(today: NaiveDate, asked: &BTreeSet<NaiveDate>) -> Option<Rhythm> {
    let count = |days: &[NaiveDate]| days.iter().filter(|d| asked.contains(d)).count();
    let last_days: Vec<NaiveDate> = (0..5).map(|n| today - Days::days(n)).collect();
    if count(&last_days) >= DAYS_NEEDED
        && last_days.iter().any(|d| weekend(*d) && asked.contains(d))
    {
        return Some(Rhythm::Daily);
    }
    if !weekend(today) {
        let working: Vec<NaiveDate> = (0..)
            .map(|n| today - Days::days(n))
            .filter(|d| !weekend(*d))
            .take(5)
            .collect();
        if count(&working) >= DAYS_NEEDED {
            return Some(Rhythm::Weekdays);
        }
    }
    let same_day: Vec<NaiveDate> = (0..5).map(|n| today - Days::days(7 * n)).collect();
    if count(&same_day) >= DAYS_NEEDED {
        return Some(Rhythm::Weekly(today.weekday()));
    }
    None
}

/// A pattern found: the earlier requests that match, a day each, and the
/// timing to suggest.
pub(crate) struct Repeat {
    terms: BTreeSet<String>,
    /// One for each earlier day, oldest first: when, and the request's title.
    earlier: Vec<(NaiveDateTime, Timestamp, String)>,
    now: Timestamp,
    rhythm: Rhythm,
    cron: String,
    when: String,
}

impl Repeat {
    pub(crate) fn offer(&self) -> RepeatOffer {
        let mut asked: Vec<Timestamp> = self.earlier.iter().map(|(_, at, _)| *at).collect();
        asked.push(self.now);
        RepeatOffer {
            asked,
            cron: self.cron.clone(),
            when: self.when.clone(),
            rhythm: self.rhythm.words(),
        }
    }

    /// The one line a chat's turn is told.
    fn note(&self) -> String {
        let days: Vec<String> = self
            .earlier
            .iter()
            .map(|(local, _, _)| {
                format!(
                    "{} {} {}",
                    day_name(local.weekday()),
                    local.day(),
                    month(local.month())
                )
            })
            .collect();
        let mut titles: Vec<String> = Vec::new();
        for (_, _, title) in self.earlier.iter().rev() {
            let title = clean_title(title);
            if !title.is_empty() && !titles.contains(&title) && titles.len() < MAX_TITLES {
                titles.push(title);
            }
        }
        let titles = if titles.is_empty() {
            String::new()
        } else {
            format!(
                " ({})",
                titles
                    .iter()
                    .map(|t| format!("“{t}”"))
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        };
        format!(
            "Øphio noticed: the person asked for something like this on {}{titles}, and again now: {}. If a schedule would save them asking, offer it in one short line at the end of your reply and suggest it with ophio_propose's schedule (action new, their_words true so their own message is its instructions, a short name, timing \"{}\" for {}, unless they said otherwise). If not, don't mention it.",
            list(&days),
            self.rhythm.pattern(),
            self.cron,
            self.when,
        )
    }
}

fn month(n: u32) -> &'static str {
    [
        "January",
        "February",
        "March",
        "April",
        "May",
        "June",
        "July",
        "August",
        "September",
        "October",
        "November",
        "December",
    ]
    .get(n.saturating_sub(1) as usize)
    .copied()
    .unwrap_or("")
}

fn list(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

fn clean_title(title: &str) -> String {
    let text: String = title
        .chars()
        .map(|c| {
            if c.is_control() || crate::report_inbox::is_format(c) {
                ' '
            } else {
                c
            }
        })
        .filter(|c| *c != '“' && *c != '”' && *c != '"')
        .collect();
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.chars().count() > MAX_TITLE {
        let cut: String = text.chars().take(MAX_TITLE - 1).collect();
        format!("{}…", cut.trim_end())
    } else {
        text
    }
}

/// Where a request is being made, to compare it with the person's others.
pub(crate) struct Request<'a> {
    pub(crate) project: ProjectId,
    pub(crate) words: &'a str,
    pub(crate) now: Timestamp,
    pub(crate) zone: Zone,
    /// The task this is the first message of, which isn't an earlier one.
    pub(crate) task: Option<TaskId>,
    /// The turn this is, likewise.
    pub(crate) run: Option<RunId>,
}

/// Whether `request` repeats the person's earlier ones in a rhythm, with no
/// schedule doing it and the pattern not raised in the last month. Reads
/// only; `raised` records it.
pub(crate) fn find(r: &store::Read<'_>, request: &Request<'_>) -> store::Result<Option<Repeat>> {
    if !crate::CompanionHub::agent_preferences(r)?.repeat_offers {
        return Ok(None);
    }
    // Home isn't a project a schedule written in a chat runs in.
    if r.get::<Project>("project", request.project)?
        .is_none_or(|p| p.home)
    {
        return Ok(None);
    }
    let words = request.words.trim();
    // A message that couldn't be a schedule's instructions as it stands.
    if words.is_empty()
        || words.chars().count() > MAX_PROMPT
        || crate::chat_schedules::hidden_characters(words)
    {
        return Ok(None);
    }
    let now_terms = terms(words);
    if now_terms.len() < 2 {
        return Ok(None);
    }
    let schedules = schedule_terms(r, request.project)?;
    if schedules.iter().any(|s| covered(&now_terms, s)) {
        return Ok(None);
    }
    let quiet_since = request.now.0 - QUIET_DAYS * DAY_MS;
    let offered: Vec<Offered> = r.get(OFFERED, request.project)?.unwrap_or_default();
    if offered
        .iter()
        .any(|o| o.at.0 >= quiet_since && same_kind(&o.terms, &now_terms))
    {
        return Ok(None);
    }
    let Some(now_local) = request.zone.local(request.now) else {
        return Ok(None);
    };
    let today = now_local.date();
    let since = Timestamp(request.now.0 - LOOK_BACK_DAYS * DAY_MS);
    // The earliest matching request of each earlier day.
    let mut days: BTreeMap<NaiveDate, (NaiveDateTime, Timestamp, String)> = BTreeMap::new();
    for asked in earlier(
        r,
        request.project,
        since,
        request.now,
        request.task,
        request.run,
    )? {
        if !same_kind(&asked.terms, &now_terms)
            || schedules.iter().any(|s| covered(&asked.terms, s))
        {
            continue;
        }
        let Some(local) = request.zone.local(asked.at) else {
            continue;
        };
        if local.date() >= today {
            continue;
        }
        let entry = days
            .entry(local.date())
            .or_insert((local, asked.at, asked.title.clone()));
        if asked.at.0 < entry.1.0 {
            *entry = (local, asked.at, asked.title);
        }
    }
    let mut dates: BTreeSet<NaiveDate> = days.keys().copied().collect();
    dates.insert(today);
    let Some(rhythm) = rhythm(today, &dates) else {
        return Ok(None);
    };
    // Only the days that make the rhythm: today's weekday for a weekly one.
    let earlier: Vec<(NaiveDateTime, Timestamp, String)> = days
        .into_values()
        .filter(|(local, _, _)| match rhythm {
            Rhythm::Daily => (today - local.date()).num_days() < 5,
            Rhythm::Weekdays => !weekend(local.date()) && (today - local.date()).num_days() < 7,
            Rhythm::Weekly(day) => {
                local.weekday() == day && (today - local.date()).num_days() <= 28
            }
        })
        .collect();
    // Ready an hour before they usually ask.
    let first_hour = earlier
        .iter()
        .map(|(local, _, _)| local.hour())
        .chain(std::iter::once(now_local.hour()))
        .min()
        .unwrap_or(9);
    let cron = format!("0 {} * * {}", first_hour.saturating_sub(1), rhythm.days());
    let when = match crate::schedule_timing::parse(&cron) {
        Ok(line) => line.words(),
        Err(_) => return Ok(None),
    };
    Ok(Some(Repeat {
        terms: now_terms,
        earlier,
        now: request.now,
        rhythm,
        cron,
        when,
    }))
}

/// Records that `repeat` was raised in its project, so it stays quiet for
/// `QUIET_DAYS`, and forgets the ones raised before that.
pub(crate) fn raised(
    tx: &mut store::Write<'_>,
    project: ProjectId,
    repeat: &Repeat,
) -> store::Result<()> {
    let quiet_since = repeat.now.0 - QUIET_DAYS * DAY_MS;
    let mut offered: Vec<Offered> = tx.read().get(OFFERED, project)?.unwrap_or_default();
    offered.retain(|o| o.at.0 >= quiet_since);
    offered.push(Offered {
        terms: repeat.terms.clone(),
        at: repeat.now,
    });
    tx.put(OFFERED, project, &offered)
}

impl crate::CompanionHub {
    /// The line a chat's turn the person started is told when they keep
    /// asking for this, recorded so its schedule card may use their words
    /// and the pattern stays quiet. Only for a chat that may suggest
    /// schedules: the person's own turn, not a side question, with Ophio's
    /// tools.
    pub(crate) fn repeat_note(
        &self,
        run: &Run,
        task: &Task,
        words: &str,
        side: bool,
        tools: bool,
    ) -> Result<Option<String>, protocol::ProtocolError> {
        if !task.conversation || side || !tools {
            return Ok(None);
        }
        let zone = self.schedule_zone();
        let now = self.inner.clock.now();
        self.write(|tx| {
            let r = tx.read();
            if let Some(told) = told(&r, run.run_id)? {
                return Ok(Some(told.note));
            }
            if !crate::proposals::is_person_turn(&r, run.run_id)?
                || crate::proposals::exposure(
                    &r,
                    run,
                    task,
                    crate::checklist::answers(&r, task.task_id)?,
                )? != ports::bridge::ProposalExposure::Chat
            {
                return Ok(None);
            }
            let first = r.history_first_run(task.task_id)?.map(|f| f.run_id) == Some(run.run_id);
            let request = Request {
                project: task.project_id,
                words,
                now,
                zone,
                task: first.then_some(task.task_id),
                run: Some(run.run_id),
            };
            let Some(repeat) = find(&r, &request)? else {
                return Ok(None);
            };
            let note = repeat.note();
            tx.put(
                TOLD,
                run.run_id,
                &Told {
                    words: words.trim().to_owned(),
                    cron: repeat.cron.clone(),
                    when: repeat.when.clone(),
                    note: note.clone(),
                },
            )?;
            raised(tx, task.project_id, &repeat)?;
            Ok(Some(note))
        })
    }

    /// `Task.repeat_offer` for a task the person just wrote, recorded so
    /// the pattern stays quiet. Only an ordinary task, which "Repeat this…"
    /// can put on a schedule.
    pub(crate) fn task_repeat_offer(
        &self,
        tx: &mut store::Write<'_>,
        task: &Task,
        words: &str,
    ) -> store::Result<Option<RepeatOffer>> {
        if task.conversation
            || !task.instructions_from_person
            || task.kind != TaskKind::Coding
            || task.github.is_some()
        {
            return Ok(None);
        }
        let request = Request {
            project: task.project_id,
            words,
            now: self.inner.clock.now(),
            zone: self.schedule_zone(),
            task: Some(task.task_id),
            run: task.current_run,
        };
        let Some(repeat) = find(&tx.read(), &request)? else {
            return Ok(None);
        };
        raised(tx, task.project_id, &repeat)?;
        Ok(Some(repeat.offer()))
    }
}
