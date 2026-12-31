// SPDX-License-Identifier: Apache-2.0
//! What an agent says its turn came to. Every run that answers to the
//! person is asked to end its last message with an `ophio-outcome` block
//! (`ports::harness::conduct_instruction`): done, needs the person, or
//! unfinished, with its questions, what is left and any new work. Ophio
//! keeps it on the run's outcome, takes it out of the summary the person
//! reads, and offers what comes next from it. It is the agent's own word,
//! read only as data: it never verifies anything or starts anything by
//! itself.
use crate::github_after::fence_line;
use protocol::{
    PreviewId, ProjectId, RunId, TaskId,
    model::{
        ApprovalQuestion, CheckStatus, ChildLifetime, ChildState, NewWork, Project,
        QuestionOptions, ReportStatus, Run, RunOutcome, RunReport, RunState, ScheduledRunSummary,
        Shown, Task, TaskMode, TimelineBody, VerificationStatus,
    },
    work_cards::WorkNeeds,
};
use serde_json::Value;

pub(crate) const KIND: &str = "ophio-outcome";
/// What else agents report to Ophio in a block of its own: a review's
/// findings, triage or remarks. Ophio reads them from the run's messages
/// alone, so the summary goes without them as well. How to start the app
/// stays, since it is read from the summary when the messages lack it.
const OTHERS: [&str; 3] = ["ophio-findings", "ophio-triage", "ophio-review"];
/// At most this many questions, things left or pieces of new work.
pub(crate) const MAX_ITEMS: usize = 8;
pub(crate) const MAX_LINE: usize = 600;
pub(crate) const MAX_TITLE: usize = 120;
/// Instructions go on whole. Longer ones than this can't start: [`too_long`].
pub(crate) const MAX_BRIEF: usize = ports::bridge::MAX_BRIEF;
/// An answer is cut only past what a button can hold: what an agent adds to
/// one is often its condition.
const MAX_OPTION: usize = 240;
const MAX_SCHEDULED_ITEMS: usize = 5;
const MAX_SCHEDULED_LINE: usize = 280;
/// How far back the run's last message is looked for when its summary was
/// cut short of the block.
const LOOK_BACK: usize = 50;
/// How many times that far back a page with questions is looked for.
const PAGES_BACK: usize = 40;

/// Keeps the report a run ended with on its outcome, and takes the block out
/// of the summary. The summary is cut to a bound, so a long last message
/// may have lost the block there; the run's last message on the timeline
/// still has it.
///
/// An agent that works on after its turn's end keeps that turn's report on
/// its outcome meanwhile. A newer one takes its place, and otherwise it
/// stands. Its suggestions stay either way: see [`follow`].
pub(crate) fn keep(
    r: &store::Read<'_>,
    task_id: TaskId,
    run_id: RunId,
    outcome: &mut RunOutcome,
    scrub: &impl Fn(&str) -> String,
) -> store::Result<()> {
    let before: Option<RunReport> = r.get(BEFORE, run_id)?;
    if let (Some(now), Some(before)) = (&outcome.report, &before)
        && unscheduled(now) == unscheduled(before)
    {
        outcome.report = None;
    }
    find(r, task_id, run_id, outcome, scrub)?;
    let Some(report) = &mut outcome.report else {
        outcome.report = before;
        return Ok(());
    };
    place_all(r, task_id, report)?;
    if let Some(before) = before {
        let new = std::mem::replace(&mut report.new_work, before.new_work);
        follow(&mut report.new_work, new);
        report.scheduled = report.scheduled.take().or(before.scheduled);
    }
    Ok(())
}

/// The report of a run's last ended turn, while its agent may still work on.
const BEFORE: &str = "report_before";

/// Remembers `report` as what run `run_id` had said when its turn ended and
/// its agent worked on, or forgets it once the agent can't.
pub(crate) fn remember(
    tx: &mut store::Write<'_>,
    run_id: RunId,
    report: Option<&RunReport>,
) -> store::Result<()> {
    match report {
        Some(report) => tx.put(BEFORE, run_id, report),
        None => tx.delete(BEFORE, run_id),
    }
}

/// The person's message at `seq` on the timeline joins `run`, whose turn had
/// ended: it answers what that turn asked. What it suggested stays, in place.
pub(crate) fn answered(tx: &mut store::Write<'_>, run: &mut Run, seq: u64) -> store::Result<()> {
    let settle = |report: &mut RunReport| {
        report.status = ReportStatus::Done;
        report.questions.clear();
        report.question_options.clear();
        report.remaining.clear();
    };
    run.answered_by = Some(seq);
    if let Some(report) = run.outcome.as_mut().and_then(|o| o.report.as_mut()) {
        settle(report);
    }
    if let Some(mut before) = tx.read().get::<RunReport>(BEFORE, run.run_id)? {
        settle(&mut before);
        tx.put(BEFORE, run.run_id, &before)?;
    }
    Ok(())
}

/// Where the message is that [`answered`] what run `run_id` asked before it.
fn answered_by(r: &store::Read<'_>, run_id: RunId) -> store::Result<Option<u64>> {
    Ok(r.get::<Run>("run", run_id)?.and_then(|run| run.answered_by))
}

/// How many of run `run_id`'s suggestions come from a turn that ended before.
pub(crate) fn earlier_work(r: &store::Read<'_>, run_id: RunId) -> store::Result<usize> {
    let before: Option<RunReport> = r.get(BEFORE, run_id)?;
    Ok(before.map_or(0, |before| before.new_work.len()))
}

/// A run being checked shows its report without the schedule's part.
fn unscheduled(report: &RunReport) -> RunReport {
    RunReport {
        scheduled: None,
        ..report.clone()
    }
}

/// Adds the suggestions `new` after those of `work`, which stay where they
/// are: a card, and the task it started, are known by their position
/// ([`protocol::work_cards::TaskOrigin::index`]). One `work` has already, by
/// title, isn't added again. Where each of `new` is now.
pub(crate) fn follow(work: &mut Vec<NewWork>, new: Vec<NewWork>) -> Vec<usize> {
    let key = |w: &NewWork| w.title.trim().to_lowercase();
    let earlier: Vec<String> = work.iter().map(key).collect();
    let mut places = Vec::with_capacity(new.len());
    for w in new {
        let known = earlier.iter().position(|title| *title == key(&w));
        places.push(known.unwrap_or(work.len()));
        if known.is_none() {
            let after = (w.after).and_then(|after| places.get(after as usize));
            let after = after.map(|place| *place as u32);
            work.push(NewWork { after, ..w });
        }
    }
    places
}

/// The report a run ended with, as [`keep`] looks for it.
fn find(
    r: &store::Read<'_>,
    task_id: TaskId,
    run_id: RunId,
    outcome: &mut RunOutcome,
    scrub: &impl Fn(&str) -> String,
) -> store::Result<()> {
    if let Some(summary) = &outcome.summary {
        let rest = split(summary, |info| OTHERS.iter().any(|kind| is(info, kind))).0;
        if rest != *summary {
            outcome.summary = Some(rest).filter(|s| !s.trim().is_empty());
        }
    }
    if outcome.report.is_some() {
        return Ok(());
    }
    // A turn that answers the person and ends without a word leaves the last
    // turn's words in the summary. What those asked is answered.
    let since = answered_by(r, run_id)?;
    let last = last_message(r, task_id, run_id, since)?;
    if let Some(summary) = &outcome.summary {
        let (rest, block) = take(summary);
        if let Some(block) = block {
            outcome.summary = Some(rest).filter(|s| !s.trim().is_empty());
            if since.is_none() || last.is_some() {
                outcome.report = read(&block, scrub);
            }
            if outcome.report.is_some() {
                return Ok(());
            }
        }
    }
    if let Some(text) = last
        && let (_, Some(block)) = take(&text)
    {
        outcome.report = read(&block, scrub);
    }
    Ok(())
}

/// The last thing run `run_id`'s agent said, near the end of the timeline, or
/// anywhere after `since`.
fn last_message(
    r: &store::Read<'_>,
    task_id: TaskId,
    run_id: RunId,
    since: Option<u64>,
) -> store::Result<Option<String>> {
    let mut before = None;
    for _ in 0..since.map_or(1, |_| PAGES_BACK) {
        let (items, more) = r.timeline(task_id, before, LOOK_BACK)?;
        before = items.first().map(|item| item.seq);
        for item in items.into_iter().rev() {
            if since.is_some_and(|since| item.seq <= since) {
                return Ok(None);
            }
            if item.run_id == Some(run_id)
                && let TimelineBody::AgentMessage { text, .. } = item.item
            {
                return Ok(Some(text));
            }
        }
        if !more {
            break;
        }
    }
    Ok(None)
}

/// Counts what a finished run asked beside a page it showed as what it needs
/// from the person. The agent is told to end its turn rather than wait for
/// those answers, so it may well call the turn done, and a question nobody
/// is told about is never answered. What it asks in its report as well comes
/// first, and is not asked twice. What the person's message has answered
/// since, in the same run, is no longer asked.
pub(crate) fn asked_on_page(
    r: &store::Read<'_>,
    task_id: TaskId,
    run_id: RunId,
    outcome: &mut RunOutcome,
) -> store::Result<()> {
    // Newest first: a page shown again asks what it was last shown with.
    let mut pages: Vec<(PreviewId, Vec<ApprovalQuestion>)> = Vec::new();
    let since = answered_by(r, run_id)?.unwrap_or(0);
    let mut before = None;
    for _ in 0..PAGES_BACK {
        let (items, more) = r.timeline(task_id, before, LOOK_BACK)?;
        before = items.first().map(|item| item.seq);
        let began = (items.iter()).any(|item| {
            item.seq <= since
                || matches!(item.item, TimelineBody::RunStarted { run_id: id } if id == run_id)
        });
        for item in items.into_iter().rev().filter(|item| item.seq > since) {
            if item.run_id == Some(run_id)
                && let TimelineBody::Shown {
                    shown:
                        Shown::Preview {
                            preview_id,
                            questions,
                            ..
                        },
                    from_task: None,
                } = item.item
                && !pages.iter().any(|(id, _)| *id == preview_id)
            {
                pages.push((preview_id, questions));
            }
        }
        if began || !more {
            break;
        }
    }
    let (mut questions, mut question_options) = match &outcome.report {
        Some(report) => (report.questions.clone(), report.question_options.clone()),
        None => Default::default(),
    };
    let said = questions.len();
    question_options.resize_with(said, QuestionOptions::default);
    for q in pages.into_iter().rev().flat_map(|(_, asked)| asked) {
        let mut text = clip(&q.question, MAX_LINE);
        if q.secret || text.is_empty() || questions.len() == MAX_ITEMS {
            continue;
        }
        if questions[said..].contains(&text)
            || questions[..said].iter().any(|own| may_repeat(own, &text))
        {
            continue;
        }
        let mut options: Vec<String> = (q.options.iter())
            .map(|o| plain(&o.label, MAX_OPTION))
            .filter(|label| !label.is_empty())
            .collect();
        // A tap answers with one of them, so a choice of several is written.
        if q.multi_select && !options.is_empty() {
            text = clip(
                &format!("{text} Any of these: {}.", options.join(", ")),
                MAX_LINE,
            );
        }
        if q.multi_select || !(2..=4).contains(&options.len()) {
            options.clear();
        }
        questions.push(text);
        question_options.push(QuestionOptions {
            options,
            pick: None,
        });
    }
    if questions.len() == said {
        return Ok(());
    }
    if question_options.iter().all(|q| q.options.is_empty()) {
        question_options.clear();
    }
    let report = outcome.report.get_or_insert_with(|| RunReport {
        status: ReportStatus::NeedsYou,
        questions: Vec::new(),
        question_options: Vec::new(),
        remaining: Vec::new(),
        new_work: Vec::new(),
        scheduled: None,
    });
    report.status = ReportStatus::NeedsYou;
    report.questions = questions;
    report.question_options = question_options;
    Ok(())
}

/// Whether a question from the report asks what one beside a page does, in
/// other words. Two about the same thing ("Approve the logo?" and "Animate the
/// logo?") are both asked: asking twice costs less than a question nobody sees.
fn may_repeat(report: &str, page: &str) -> bool {
    #[rustfmt::skip]
    const ASKING: [&str; 40] = [
        "a", "an", "and", "are", "at", "be", "can", "could", "do", "does", "for", "have", "i",
        "in", "is", "it", "like", "me", "my", "need", "of", "on", "or", "our", "page", "shall",
        "should", "that", "the", "there", "this", "to", "want", "we", "what", "which", "will",
        "would", "you", "your",
    ];
    let about = |text: &str| -> std::collections::BTreeSet<String> {
        text.to_lowercase()
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty() && !ASKING.contains(w))
            .map(str::to_owned)
            .collect()
    };
    if report == page {
        return true;
    }
    let (report, page) = (about(report), about(page));
    let both = report.intersection(&page).count();
    // All of the page's question is in the report's. The other way round it
    // may ask more, so more of it must be the same.
    both > 0
        && (report == page
            || (both == page.len() && both >= 2)
            || (both == report.len() && both >= 3))
}

/// A message without its `ophio-outcome` blocks, and the last one's body.
/// Only a block a line opens outside any other fence counts; one left open
/// runs to the end.
pub(crate) fn take(message: &str) -> (String, Option<String>) {
    split(message, |info| is(info, KIND))
}

/// Whether a fence's `info` opens a `kind` block.
fn is(info: &str, kind: &str) -> bool {
    info.strip_prefix(kind).is_some_and(|rest| {
        let rest = rest.trim();
        rest.is_empty() || rest.eq_ignore_ascii_case("json")
    })
}

/// A message without the blocks whose fence `ours` matches, and the last
/// one's body.
fn split(message: &str, ours: impl Fn(&str) -> bool) -> (String, Option<String>) {
    let mut kept: Vec<&str> = Vec::new();
    let mut found = None;
    // The fence open now, and its lines when it is ours.
    let mut open: Option<(char, usize, Option<Vec<&str>>)> = None;
    for line in message.lines() {
        let fence = fence_line(line);
        open = match open.take() {
            Some((c, n, body)) => {
                let closes = matches!(fence, Some((close, m, info)) if close == c && m >= n && info.is_empty());
                match (closes, body) {
                    (true, Some(body)) => {
                        found = Some(body);
                        None
                    }
                    (true, None) => {
                        kept.push(line);
                        None
                    }
                    (false, Some(mut body)) => {
                        body.push(line);
                        Some((c, n, Some(body)))
                    }
                    (false, None) => {
                        kept.push(line);
                        Some((c, n, None))
                    }
                }
            }
            None => match fence {
                Some((c, n, info)) if c == '`' && ours(info) => Some((c, n, Some(Vec::new()))),
                Some((c, n, _)) => {
                    kept.push(line);
                    Some((c, n, None))
                }
                None => {
                    kept.push(line);
                    None
                }
            },
        };
    }
    if let Some((_, _, Some(body))) = open {
        found = Some(body);
    }
    let rest = kept.join("\n").trim_end().to_owned();
    (rest, found.map(|lines| lines.join("\n").trim().to_owned()))
}

/// The report a block holds, read leniently: a status in other words, a
/// question as `actions`, an item as an object with a title. `None` when it
/// isn't an object with a status Ophio knows.
pub(crate) fn read(block: &str, scrub: &impl Fn(&str) -> String) -> Option<RunReport> {
    let said: Value = serde_json::from_str(block).ok()?;
    let said = said.as_object()?;
    let status = said.get("status")?.as_str()?;
    let status = match status
        .trim()
        .to_lowercase()
        .replace([' ', '-'], "_")
        .as_str()
    {
        "done" | "complete" | "completed" | "finished" => ReportStatus::Done,
        "needs_you" | "needs_input" | "needs_person" | "blocked" | "waiting" => {
            ReportStatus::NeedsYou
        }
        "unfinished" | "incomplete" | "partial" | "in_progress" | "not_finished" => {
            ReportStatus::Unfinished
        }
        _ => return None,
    };
    let lines = |key: &str| {
        said.get(key)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|v| {
                let text = v.as_str().or_else(|| {
                    ["ask", "text", "title", "question"]
                        .into_iter()
                        .filter_map(|k| v.get(k)?.as_str())
                        .find(|s| !s.trim().is_empty())
                })?;
                let text = clip(&scrub(text), MAX_LINE);
                (!text.is_empty()).then_some((text, v))
            })
            .take(MAX_ITEMS)
    };
    let mut questions = Vec::new();
    let mut question_options = Vec::new();
    for (question, entry) in lines("questions").chain(lines("actions")) {
        if questions.len() == MAX_ITEMS {
            break;
        }
        if !questions.contains(&question) {
            questions.push(question);
            question_options.push(answers(entry, scrub));
        }
    }
    if question_options
        .iter()
        .all(|entry| entry.options.is_empty())
    {
        question_options.clear();
    }
    let mut new_work: Vec<NewWork> = (said.get("new_work").and_then(Value::as_array))
        .map(|list| list.iter().filter_map(|v| work(v, scrub)).collect())
        .unwrap_or_default();
    let mut remaining: Vec<String> = lines("remaining").map(|(line, _)| line).collect();
    remaining.extend(keep_most(&mut new_work, MAX_ITEMS));
    let mut report = RunReport {
        question_options,
        status,
        questions,
        remaining,
        new_work,
        scheduled: said.get("scheduled").and_then(read_scheduled),
    };
    let empty = |key| {
        said.get(key)
            .is_none_or(|v| v.as_array().is_some_and(Vec::is_empty))
    };
    validate_nothing_new(
        &mut report,
        ["questions", "actions", "remaining", "new_work"]
            .into_iter()
            .all(empty),
    );
    Some(report)
}

/// An unusable list never costs the person the question itself. Mask
/// decoded strings too: JSON escapes can hide a key in the raw message.
fn answers(value: &Value, scrub: &impl Fn(&str) -> String) -> QuestionOptions {
    let Some(items) = value.get("options").and_then(Value::as_array) else {
        return QuestionOptions::default();
    };
    let preferred = value.get("pick").and_then(Value::as_str);
    let mut pick = None;
    let mut options = Vec::new();
    for raw in items.iter().filter_map(Value::as_str) {
        let text = plain(&scrub(raw), MAX_OPTION);
        if !text.is_empty() && !options.contains(&text) {
            // Compare before shortening: two long answers can start alike.
            if preferred.is_some_and(|p| p.split_whitespace().eq(raw.split_whitespace())) {
                pick = Some(options.len() as u32);
            }
            options.push(text);
            if options.len() == 4 {
                break;
            }
        }
    }
    if options.len() < 2 {
        return QuestionOptions::default();
    }
    QuestionOptions { options, pick }
}

fn read_scheduled(value: &Value) -> Option<ScheduledRunSummary> {
    let headline = plain(value.get("headline")?.as_str()?, MAX_TITLE);
    if headline.is_empty() {
        return None;
    }
    let lines = |key: &str| {
        value
            .get(key)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .take(MAX_SCHEDULED_ITEMS)
            .filter_map(Value::as_str)
            .map(|s| plain(s, MAX_SCHEDULED_LINE))
            .filter(|s| !s.is_empty())
            .collect()
    };
    // Be conservative when a quiet claim competes with any content, even a
    // malformed list we can't show to the person.
    let empty = |key: &str| {
        value
            .get(key)
            .is_none_or(|v| v.as_array().is_some_and(Vec::is_empty))
    };
    Some(ScheduledRunSummary {
        headline,
        findings: lines("findings"),
        actions: lines("actions"),
        nothing_new: value.get("nothing_new").and_then(Value::as_bool) == Some(true)
            && empty("findings")
            && empty("actions"),
        cleanup: None,
    })
}

fn validate_nothing_new(report: &mut RunReport, successful: bool) {
    if let Some(summary) = &mut report.scheduled {
        summary.nothing_new &= successful
            && report.status == ReportStatus::Done
            && report.questions.is_empty()
            && report.remaining.is_empty()
            && report.new_work.is_empty()
            && summary.findings.is_empty()
            && summary.actions.is_empty();
        // Don't show an untrusted copy of the empty-state label as a headline.
        if !summary.nothing_new
            && summary
                .headline
                .trim_end_matches(['.', '!', ' '])
                .eq_ignore_ascii_case("nothing new")
        {
            summary.headline = "Scheduled run summary".into();
        }
    }
}

/// Finish interpreting the scheduled report only after native completion and
/// bridge suggestions are known. The report never affects notifications.
pub(crate) fn finish_scheduled(
    run: &mut Run,
    scheduled: bool,
    actionable: bool,
    scrub: impl Fn(&str) -> String,
) {
    let successful = scheduled
        && !actionable
        && run.state == RunState::Completed
        && !run.cleanup_pending
        && doubts(run).is_empty()
        && run.outcome.as_ref().is_some_and(|outcome| {
            outcome.changed_files.is_empty()
                && !outcome.verification.as_ref().is_some_and(|verification| {
                    matches!(
                        verification.status,
                        VerificationStatus::Failed | VerificationStatus::Unknown
                    )
                })
        });
    let Some(report) = run.outcome.as_mut().and_then(|o| o.report.as_mut()) else {
        return;
    };
    if !scheduled {
        report.scheduled = None;
    } else if let Some(summary) = &mut report.scheduled {
        // JSON escaping might have hidden a secret from the raw-text masker.
        summary.headline = plain(&scrub(&summary.headline), MAX_TITLE);
        for list in [&mut summary.findings, &mut summary.actions] {
            list.truncate(MAX_SCHEDULED_ITEMS);
            for line in list.iter_mut() {
                *line = plain(&scrub(line), MAX_SCHEDULED_LINE);
            }
            list.retain(|line| !line.is_empty());
        }
        if summary.headline.is_empty() {
            report.scheduled = None;
        }
        validate_nothing_new(report, successful);
    }
}

/// A bounded, single plain line, without terminal controls or directional
/// overrides. Text keeps its punctuation but cannot open a new prompt line.
pub(crate) fn plain(text: &str, max: usize) -> String {
    let prefix: String = text
        .chars()
        .take(max * 4)
        .filter(|&c| {
            (c.is_whitespace() || !c.is_control())
                && !matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
        .collect();
    clip(
        &prefix.split_whitespace().collect::<Vec<_>>().join(" "),
        max,
    )
}

/// Keeps the first `most` suggestions. What the person reads of the rest, if
/// any: they are named, and the agent can suggest them again.
pub(crate) fn keep_most(work: &mut Vec<NewWork>, most: usize) -> Option<String> {
    let rest = work.split_off(most.min(work.len()));
    let titles: Vec<&str> = rest.iter().map(|w| w.title.as_str()).collect();
    (!titles.is_empty()).then(|| {
        clip(
            &format!(
                "Suggest the tasks that didn’t fit, since a turn holds {MAX_ITEMS}: {}.",
                titles.join(", ")
            ),
            MAX_LINE,
        )
    })
}

/// How long the instructions of suggestion `v` are, when that is more than a
/// task takes.
pub(crate) fn too_long(v: &Value) -> Option<usize> {
    let brief = v
        .as_str()
        .or_else(|| v.get("brief").or_else(|| v.get("title"))?.as_str())?;
    let length = brief.trim().chars().count();
    (length > MAX_BRIEF).then_some(length)
}

/// `n` as a person reads it: 20,000.
pub(crate) fn thousands(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, d) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(d);
    }
    out
}

/// `v` as work to start, its words masked again now they are decoded: an
/// escape in the block can hide a key from the first pass.
pub(crate) fn work(v: &Value, scrub: &impl Fn(&str) -> String) -> Option<NewWork> {
    let (title, brief, mode, issue, needs) = match v {
        Value::String(s) => (s.as_str(), s.as_str(), None, None, None),
        Value::Object(o) => {
            let text = |k: &str| o.get(k).and_then(Value::as_str);
            let title = text("title").or_else(|| text("brief"))?;
            let issue = match o.get("issue") {
                Some(Value::Number(n)) => n.as_u64(),
                Some(Value::String(s)) => s.trim().trim_start_matches('#').parse().ok(),
                _ => None,
            };
            (
                title,
                text("brief").unwrap_or(title),
                text("mode").or_else(|| text("kind")),
                issue.filter(|n| (1..=protocol::MAX_SAFE_INTEGER).contains(n)),
                needs(o),
            )
        }
        _ => return None,
    };
    let title = clip(&scrub(title), MAX_TITLE);
    if title.is_empty() {
        return None;
    }
    let mode = match mode.map(|m| m.trim().to_lowercase()) {
        Some(m) if m == "plan" => TaskMode::Plan,
        Some(m) if m == "ask" => TaskMode::Ask,
        _ => TaskMode::Work,
    };
    // First, so no other reason hides it or takes it away when settled: a
    // task never starts on instructions that miss their end.
    let refused = too_long(v)
        .map(|length| {
            format!(
                "Its instructions are {} characters long, and a task takes {} at most. Ask the agent to shorten them or split the work.",
                thousands(length),
                thousands(MAX_BRIEF)
            )
        })
        .or_else(|| two_projects(v))
        .or_else(|| refusal(mode, issue, needs.as_ref()));
    Some(NewWork {
        title,
        brief: clip(&scrub(brief), MAX_BRIEF),
        mode,
        issue,
        needs,
        refused,
        after: None,
        all_issues: false,
        schedule: None,
    })
}

/// At most this many other projects one piece of work may name to read.
const MAX_READS: usize = 8;
const MAX_NAME: usize = 200;

/// What a piece of work says it needs beyond its own project, read from its
/// `needs` object or, as some agents write it, from the work itself. Only
/// these keys are read: anything else an agent writes, such as that it is
/// approved or what access it should get, is not.
fn needs(o: &serde_json::Map<String, Value>) -> Option<WorkNeeds> {
    let inner = o.get("needs").and_then(Value::as_object);
    let get = |k: &str| inner.and_then(|n| n.get(k)).or_else(|| o.get(k));
    let on = |k: &str| matches!(get(k), Some(Value::Bool(true)));
    let name = |v: &Value| {
        v.as_str()
            .map(|s| clip(s, MAX_NAME))
            .filter(|s| !s.is_empty())
    };
    let mut read: Vec<String> = Vec::new();
    match get("read") {
        Some(Value::Array(list)) => {
            for n in list.iter().filter_map(name) {
                // Only fold the case of names here: two POSIX folder paths
                // can differ only by case. Resolve path aliases on the card.
                let named = crate::work_card_binding::path_key(&n).is_none();
                if read.len() < MAX_READS
                    && !read.iter().any(|r| {
                        r == &n
                            || (named
                                && crate::work_card_binding::path_key(r).is_none()
                                && r.to_lowercase() == n.to_lowercase())
                    })
                {
                    read.push(n);
                }
            }
        }
        Some(v) => read.extend(name(v)),
        None => {}
    }
    let needs = WorkNeeds {
        read,
        // Where the task runs: `project`, as agents are asked to write it,
        // or `changes`, as they once were.
        changes: o
            .get("project")
            .and_then(name)
            .or_else(|| get("changes").and_then(name)),
        internet: on("internet"),
        local_network: on("local_network"),
        whole_computer: on("whole_computer"),
        desktop: on("desktop"),
    };
    (needs != WorkNeeds::default()).then_some(needs)
}

/// Why a piece of work that names two different projects to run in, as
/// `project` and as `changes`, can't start: neither wins.
fn two_projects(v: &Value) -> Option<String> {
    let o = v.as_object()?;
    let text = |v: Option<&Value>| {
        v.and_then(Value::as_str)
            .map(|s| clip(s, MAX_NAME))
            .filter(|s| !s.is_empty())
    };
    let project = text(o.get("project"))?;
    let changes = text(
        o.get("needs")
            .and_then(Value::as_object)
            .and_then(|n| n.get("changes"))
            .or_else(|| o.get("changes")),
    )?;
    (project.to_lowercase() != changes.to_lowercase())
        .then(|| format!("It names two different projects to run in, {project} and {changes}."))
}

/// Checks where suggestion `w` of a run in project `own` runs, against
/// this computer's `projects`. Naming its own project is the same as naming
/// none. A project this computer doesn't have, or a name more than one
/// project answers to, can't start as written: it never falls back to the
/// run's own project.
pub(crate) fn place(w: &mut NewWork, own: ProjectId, projects: &[Project]) {
    // Made by Ophio, never with a project of the agent's.
    if w.schedule.is_some() || w.all_issues {
        return;
    }
    let Some(reference) = w.needs.as_ref().and_then(|n| n.changes.clone()) else {
        return;
    };
    let found = crate::work_card_binding::named(&reference, projects, Some(own));
    let why = match found.as_slice() {
        [id] if *id == own => {
            let before = refusal(w.mode, w.issue, w.needs.as_ref());
            if let Some(needs) = &mut w.needs {
                needs.changes = None;
            }
            if w.needs.as_ref() == Some(&WorkNeeds::default()) {
                w.needs = None;
            }
            // A reason that came only from naming a project goes with it.
            if w.refused == before {
                w.refused = refusal(w.mode, w.issue, w.needs.as_ref());
            }
            return;
        }
        [_] => return,
        [] => format!("It names a project this computer doesn’t have: {reference}."),
        _ => format!(
            "More than one project on this computer answers to {reference}, so it can’t tell where this would run."
        ),
    };
    w.refused.get_or_insert(why);
}

/// [`place`] for every suggestion of `report`, from a run of task `task_id`.
fn place_all(r: &store::Read<'_>, task_id: TaskId, report: &mut RunReport) -> store::Result<()> {
    let names = |w: &NewWork| w.needs.as_ref().is_some_and(|n| n.changes.is_some());
    if !report.new_work.iter().any(names) {
        return Ok(());
    }
    let Some(task) = r.get::<Task>("task", task_id)? else {
        return Ok(());
    };
    let projects = r.list::<Project>("project")?;
    for w in &mut report.new_work {
        place(w, task.project_id, &projects);
    }
    Ok(())
}

/// Why a piece of work can't start as the agent wrote it, in the person's
/// words: combinations no task can honestly be.
fn refusal(mode: TaskMode, issue: Option<u64>, needs: Option<&WorkNeeds>) -> Option<String> {
    if issue.is_some() && mode == TaskMode::Ask {
        return Some("An issue is fixed or planned, not only asked about.".to_owned());
    }
    let needs = needs?;
    // `changes` names the destination in every mode, not permission to write.
    let changes = needs.changes.is_some();
    let reason = if issue.is_some() && needs.desktop {
        "An issue is fixed in its own project, on its own branch."
    } else if needs.desktop && mode != TaskMode::Work {
        "Work on the desktop is a change, not a question or a plan."
    } else if needs.whole_computer && changes && mode == TaskMode::Work {
        "It asks to change another project and read the whole computer at once."
    } else if needs.desktop && changes {
        "Work on the desktop doesn’t change a project."
    } else {
        return None;
    };
    Some(reason.to_owned())
}

/// `text` trimmed and cut to `max` characters on a character boundary.
fn clip(text: &str, max: usize) -> String {
    let text = text.trim();
    match text.char_indices().nth(max) {
        Some((at, _)) => format!("{}…", text[..at].trim_end()),
        None => text.to_owned(),
    }
}

/// What a run leaves in doubt, whatever the agent called its turn: checks
/// that failed, helpers or work still running, what stayed unknown about the
/// work itself. The phone's receipt and task rows say the same (`runDoubts`
/// in the client).
pub(crate) fn doubts(run: &Run) -> Vec<String> {
    let outcome = run.outcome.as_ref();
    let s = |n: usize| if n == 1 { "" } else { "s" };
    let are = |n: usize| if n == 1 { " is" } else { "s are" };
    // Of a run whose checks are read for verification, a check that failed
    // and was run again counts by its rerun: an earlier failure it fixed is
    // no doubt, and one never run again still is.
    let (failed, not_rerun) = outcome.map_or((0, 0), |o| match &o.verification {
        Some(v) => (v.failed as usize, v.failed_not_rerun as usize),
        None => (
            o.checks
                .iter()
                .filter(|c| c.status == CheckStatus::Failed)
                .count(),
            0,
        ),
    });
    // A command left in the background, such as a preview's server, is no
    // helper.
    let active = |command: bool| {
        run.children
            .iter()
            .filter(|c| c.state == ChildState::Active)
            .filter(|c| (c.lifetime == Some(ChildLifetime::SeparateProcess)) == command)
            .count()
    };
    let (helpers, commands) = (active(false), active(true));
    let unknown = run.children.iter().any(|c| c.state == ChildState::Unknown)
        || outcome.is_some_and(|o| {
            o.unknowns
                .iter()
                .any(|note| !ports::checks::is_record_gap(note))
        });
    let rest = outcome.is_some_and(|o| !o.still_active.is_empty());
    [
        (failed > 0).then(|| format!("{failed} check{} failed", s(failed))),
        (not_rerun > 0).then(|| {
            format!(
                "{not_rerun} check{} failed and {} run again",
                s(not_rerun),
                if not_rerun == 1 {
                    "wasn’t"
                } else {
                    "weren’t"
                }
            )
        }),
        (helpers > 0).then(|| format!("{helpers} helper{} still running", are(helpers))),
        (commands > 0).then(|| {
            format!(
                "{commands} background command{} still running",
                are(commands)
            )
        }),
        rest.then(|| "something it started is still running".to_owned()),
        unknown.then(|| "something it did couldn’t be confirmed".to_owned()),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// The result only fills an otherwise empty notice. Questions, unfinished
/// work, failed checks and new work all come first.
pub(crate) fn ended(run: &Run, scrub: &impl Fn(&str) -> String) -> Option<String> {
    important(run).or_else(|| result(run, scrub))
}

/// What a simple success accomplished, not a reason to raise an alert.
pub(crate) fn result(run: &Run, scrub: &impl Fn(&str) -> String) -> Option<String> {
    if run.state != RunState::Completed {
        return None;
    }
    let summary = run.outcome.as_ref()?.summary.as_deref()?;
    crate::progress::excerpt(summary, 160, 2, scrub)
}

/// When the turn needs the person or stopped short, say so. Even a turn
/// called done needs a look when it left doubts or suggests more work.
pub(crate) fn important(run: &Run) -> Option<String> {
    let report = run.outcome.as_ref().and_then(|o| o.report.as_ref());
    let doubts = doubts(run);
    match report {
        Some(report) if report.status != ReportStatus::Done => headline(report),
        _ if doubts.is_empty() => report.and_then(headline),
        _ => Some(format!(
            "Finished, needs a look: {}.{}",
            doubts.join(", "),
            report
                .and_then(suggests)
                .map(|it| format!(" {it}"))
                .unwrap_or_default()
        )),
    }
}

/// The new work a report suggests, in a sentence.
fn suggests(report: &RunReport) -> Option<String> {
    match report.new_work.len() {
        0 => None,
        1 => Some(format!(
            "It suggests new work: {}",
            report.new_work[0].title
        )),
        n => Some(format!("It suggests {n} new tasks.")),
    }
}

/// What the person reads in the notification for a run that ended with a
/// report: what it needs from them, that it stopped short, or the work it
/// suggests. None when it is simply done.
pub(crate) fn headline(report: &RunReport) -> Option<String> {
    let more = |n: usize| match n {
        0 => String::new(),
        n => format!(" (and {n} more)"),
    };
    match report.status {
        ReportStatus::NeedsYou => Some(match report.questions.split_first() {
            Some((first, rest)) => format!("It needs you: {first}{}", more(rest.len())),
            None => "It needs your answer or action to go on.".into(),
        }),
        ReportStatus::Unfinished => Some(match report.remaining.split_first() {
            Some((first, rest)) => format!("Not finished. Left: {first}{}", more(rest.len())),
            None => "Not finished: it stopped with work left.".into(),
        }),
        ReportStatus::Done => suggests(report).map(|it| format!("Done. {it}")),
    }
}
