// SPDX-License-Identifier: Apache-2.0
//! Persist and deliver scheduled-run summaries after the host's quiet window.
use crate::{CompanionHub, schedule_timing::Zone};
use chrono::{DateTime, Days, LocalResult, NaiveDate, TimeZone, Utc};
use protocol::{
    AttentionId, Event,
    model::{Approval, ApprovalState, AttentionItem, AttentionKind, Run, RunState, Task},
    notifications::AlertType,
    schedules::{ScheduleDigest, ScheduleDigestResult, ScheduleDigestRun, ScheduleDigestSettings},
    time::Timestamp,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const SETTINGS_KIND: &str = "meta";
const SETTINGS_KEY: &str = "schedule_digest_settings";
const ENROLLMENTS: &str = "schedule_digest_runs";
/// The night (or daytime window) results are joining now, so a change of
/// hours or time zone mid-window keeps one group instead of starting another.
const OPEN_WINDOW_KEY: &str = "schedule_digest_open_window";
const DIGESTS: &str = "schedule_digest";
const MAX_DIGEST_HISTORY: usize = 128;
const MAX_OPEN_DIGESTS: usize = 32;
const ENROLLMENT_RETENTION_MS: i64 = 120 * 24 * 60 * 60 * 1000;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Enrollment {
    task_id: protocol::TaskId,
    run_id: protocol::RunId,
    project_id: Option<protocol::ProjectId>,
    headline: Option<String>,
    result: Option<ScheduleDigestResult>,
    due_at: Option<Timestamp>,
    attention_id: Option<AttentionId>,
    follow: bool,
    #[serde(default)]
    notable: bool,
    #[serde(default)]
    awaiting_request: bool,
    #[serde(default)]
    daytime: bool,
    /// The window this result was held for; rows saved before windows had an
    /// identity group by their delivery time instead.
    #[serde(default)]
    window_id: Option<uuid::Uuid>,
    /// The approvals that were still waiting when this result was held.
    #[serde(default)]
    approvals: Vec<protocol::ApprovalId>,
    /// The run's own report asked the person something.
    #[serde(default)]
    report_question: bool,
    /// The task stopped to wait for the person's checklist.
    #[serde(default)]
    checklist: bool,
    /// The checklist items it waited on then: a later wait on another item
    /// is a later run's, not this one's.
    #[serde(default)]
    checklist_items: Vec<String>,
    opened_at: Option<Timestamp>,
    flushed_at: Option<Timestamp>,
    digest_id: Option<AttentionId>,
    discarded: bool,
    deferred: bool,
}

impl Enrollment {
    fn pending(task_id: protocol::TaskId, run_id: protocol::RunId) -> Self {
        Self {
            task_id,
            run_id,
            project_id: None,
            headline: None,
            result: None,
            due_at: None,
            attention_id: None,
            follow: false,
            notable: false,
            awaiting_request: false,
            daytime: false,
            window_id: None,
            approvals: Vec::new(),
            report_question: false,
            checklist: false,
            checklist_items: Vec::new(),
            opened_at: None,
            flushed_at: None,
            digest_id: None,
            discarded: false,
            deferred: false,
        }
    }
}

/// One quiet window, saved when its first result is held. Its delivery time is
/// an instant: a time-zone change keeps it, and only a change of hours moves it.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Window {
    window_id: uuid::Uuid,
    due_at: Timestamp,
    daytime: bool,
}

/// The window a result held now joins: the open one while it is still
/// before its delivery time, else a new one if `now` is in a quiet interval.
fn join_window(
    tx: &mut store::Write<'_>,
    now: Timestamp,
    preferences: ScheduleDigestSettings,
    zone: Zone,
) -> store::Result<Option<Window>> {
    if let Some(open) = tx.read().get::<Window>(SETTINGS_KIND, OPEN_WINDOW_KEY)?
        && now < open.due_at
    {
        return Ok(Some(open));
    }
    let Some((_, due_at)) = quiet_interval(now, preferences, zone) else {
        return Ok(None);
    };
    let window = Window {
        window_id: uuid::Uuid::new_v4(),
        due_at,
        daytime: daytime_window(preferences),
    };
    tx.put(SETTINGS_KIND, OPEN_WINDOW_KEY, &window)?;
    Ok(Some(window))
}

/// New hours while a window is open move that whole window: to the end of
/// the new quiet interval if `now` is still inside it, otherwise to now.
fn retime_open_window(
    tx: &mut store::Write<'_>,
    preferences: ScheduleDigestSettings,
    now: Timestamp,
    zone: Zone,
) -> store::Result<()> {
    let Some(mut window) = tx.read().get::<Window>(SETTINGS_KIND, OPEN_WINDOW_KEY)? else {
        return Ok(());
    };
    if window.due_at <= now {
        return Ok(());
    }
    window.due_at = quiet_interval(now, preferences, zone).map_or(now, |(_, due)| due);
    window.daytime = daytime_window(preferences);
    tx.put(SETTINGS_KIND, OPEN_WINDOW_KEY, &window)?;
    for mut enrollment in tx.read().list::<Enrollment>(ENROLLMENTS)? {
        if active(&enrollment) && enrollment.window_id == Some(window.window_id) {
            enrollment.due_at = Some(window.due_at);
            enrollment.daytime = window.daytime;
            tx.put(ENROLLMENTS, enrollment.run_id, &enrollment)?;
        }
    }
    Ok(())
}

/// Grouping was turned off: every result still held for a digest gets its
/// ordinary alert, once, under its own id (see
/// `protocol::alerts::Alert::schedule_digest_held`). Runs the person opened,
/// and alerts already handled or cleared, are not replayed.
fn release_held(tx: &mut store::Write<'_>) -> store::Result<()> {
    for mut enrollment in tx.read().list::<Enrollment>(ENROLLMENTS)? {
        if enrollment.discarded {
            continue;
        }
        let held = active(&enrollment) && enrollment.deferred && enrollment.opened_at.is_none();
        enrollment.discarded = true;
        tx.put(ENROLLMENTS, enrollment.run_id, &enrollment)?;
        if !held {
            continue;
        }
        let Some(attention_id) = enrollment.attention_id else {
            continue;
        };
        let Some(mut item) = tx.read().get::<AttentionItem>("attention", attention_id)? else {
            continue;
        };
        if item.resolved_at.is_some()
            || item.alert_handled_at.is_some()
            || item.quiet
            || item.run_id != Some(enrollment.run_id)
        {
            continue;
        }
        // The same item, no longer held: a phone that was told it was held
        // raises it now; one that wasn't (an older phone) raised it when it
        // came, and one that cleared it, or had it handled, keeps it cleared.
        item.schedule_digest_deferred = false;
        tx.put("attention", attention_id, &item)?;
        tx.emit(Event::AttentionUpserted { item })?;
    }
    tx.delete(SETTINGS_KIND, OPEN_WINDOW_KEY)?;
    Ok(())
}

fn active(enrollment: &Enrollment) -> bool {
    enrollment.due_at.is_some() && !enrollment.discarded && enrollment.flushed_at.is_none()
}

fn automatic_schedule_run(
    r: &store::Read<'_>,
    task_id: protocol::TaskId,
    run_id: protocol::RunId,
) -> store::Result<bool> {
    if !crate::schedules::prompt::is_launch(r, task_id, run_id)? {
        return Ok(false);
    }
    Ok(crate::schedules::started_by(r, task_id)?.is_some_and(|started| !started.manual))
}

/// The persisted preference, or the default overnight window on first use.
pub(crate) fn settings(r: &store::Read<'_>) -> store::Result<ScheduleDigestSettings> {
    Ok(r.get(SETTINGS_KIND, SETTINGS_KEY)?.unwrap_or_default())
}

/// Persist a preference. Turning the feature off gives every held result its
/// ordinary alert and discards the window, so enabling it later never creates
/// an overnight backlog. New hours move the open window as a whole.
pub(crate) fn set_settings(
    tx: &mut store::Write<'_>,
    new: ScheduleDigestSettings,
    now: Timestamp,
    zone: Zone,
) -> store::Result<()> {
    if !new.valid() {
        return Err(protocol::ProtocolError::new(
            protocol::ErrorCode::InvalidRequest,
            "Choose two different times within the day.",
        )
        .into());
    }
    let unchanged = settings(&tx.read())? == new;
    tx.put(SETTINGS_KIND, SETTINGS_KEY, &new)?;
    // A save that changes nothing, from a second phone say, leaves the
    // night where it is: after a time-zone move, moving it again would
    // shift it a second time.
    if unchanged {
        return Ok(());
    }
    if new.enabled {
        retime_open_window(tx, new, now, zone)
    } else {
        release_held(tx)
    }
}

/// A saved digest, if its Attention item still points to one.
pub(crate) fn digest(
    r: &store::Read<'_>,
    attention_id: AttentionId,
) -> store::Result<Option<ScheduleDigest>> {
    r.get(DIGESTS, attention_id)
}

/// Record that the person opened this scheduled run's Receipt. The placeholder
/// preserves that signal if the Receipt opens before capture is committed.
pub(crate) fn mark_opened(
    tx: &mut store::Write<'_>,
    task_id: protocol::TaskId,
    run_id: protocol::RunId,
    now: Timestamp,
) -> store::Result<()> {
    // While grouping is off there is nothing for the signal to leave out.
    if !settings(&tx.read())?.enabled || !automatic_schedule_run(&tx.read(), task_id, run_id)? {
        return Ok(());
    }
    let mut enrollment = tx
        .read()
        .get::<Enrollment>(ENROLLMENTS, run_id)?
        .unwrap_or_else(|| Enrollment::pending(task_id, run_id));
    if enrollment.task_id != task_id || enrollment.opened_at.is_some() {
        return Ok(());
    }
    enrollment.opened_at = Some(now);
    tx.put(ENROLLMENTS, run_id, &enrollment)
}

/// Whether this is a per-run completion already enrolled for a modern digest.
/// The AttentionItem marker remains a durable fallback after old enrollment
/// rows are pruned; new or urgent runs have neither marker nor suppression.
pub(crate) fn deferred(r: &store::Read<'_>, item: &AttentionItem) -> store::Result<bool> {
    let Some(run_id) = item.run_id else {
        return Ok(false);
    };
    if !matches!(item.kind, AttentionKind::Completed | AttentionKind::Failure) {
        return Ok(false);
    }
    // The item's own marker is required too: one released when grouping
    // was turned off is an ordinary alert again.
    if let Some(enrollment) = r.get::<Enrollment>(ENROLLMENTS, run_id)? {
        return Ok(enrollment.deferred
            && item.schedule_digest_deferred
            && item.task_id == Some(enrollment.task_id));
    }
    Ok(item.schedule_digest_deferred)
}

/// Enroll only a settled first turn written after this code is installed and
/// only when it ends inside the configured quiet interval. Urgent and
/// explicitly followed runs can appear as context, but keep their own alert.
/// `attention` is the run's own completion notice, before it is saved: what
/// would have alerted on its own also makes the digest alert.
/// Returns whether the ordinary alert should be deferred for modern watchers.
pub(crate) fn capture(
    tx: &mut store::Write<'_>,
    task: &Task,
    run: &Run,
    state: RunState,
    now: Timestamp,
    zone: Zone,
    attention: Option<&AttentionItem>,
) -> store::Result<bool> {
    if !matches!(state, RunState::Completed | RunState::Failed)
        || !automatic_schedule_run(&tx.read(), task.task_id, run.run_id)?
    {
        return Ok(false);
    }
    let existing = tx.read().get::<Enrollment>(ENROLLMENTS, run.run_id)?;
    if existing.as_ref().is_some_and(|enrollment| {
        enrollment.task_id != task.task_id
            || enrollment.discarded
            || enrollment.flushed_at.is_some()
    }) {
        return Ok(false);
    }
    let preferences = settings(&tx.read())?;
    if !preferences.enabled || !preferences.valid() {
        return Ok(false);
    }
    let mut enrollment = existing.unwrap_or_else(|| Enrollment::pending(task.task_id, run.run_id));
    if enrollment.due_at.is_none() {
        let Some(window) = join_window(tx, now, preferences, zone)? else {
            return Ok(false);
        };
        enrollment.due_at = Some(window.due_at);
        enrollment.daytime = window.daytime;
        enrollment.window_id = Some(window.window_id);
    }

    let report = run
        .outcome
        .as_ref()
        .and_then(|outcome| outcome.report.as_ref());
    let report_question = report.is_some_and(|report| {
        report.status == protocol::model::ReportStatus::NeedsYou || !report.questions.is_empty()
    });
    for approval in tx.read().list::<Approval>("approval")? {
        if approval.task_id == task.task_id
            && approval.run_id == run.run_id
            && approval.state == ApprovalState::Pending
            && !enrollment.approvals.contains(&approval.approval_id)
        {
            enrollment.approvals.push(approval.approval_id);
        }
    }
    let live_approval = pending_approval(&tx.read(), &enrollment.approvals)?;
    // The completion notice says it is waiting for the person's checklist.
    let checklist_items =
        crate::checklist::waited_on_ids(&tx.read(), task.project_id, task.task_id)?;
    let checklist = !checklist_items.is_empty();
    let live_request = live_approval || report_question || checklist;
    let schedule_will_pause =
        state == RunState::Failed && crate::schedules::will_pause_after_failure(&tx.read(), task)?;
    let next_up_will_pause = state == RunState::Failed
        && run.mode.unwrap_or(task.mode) == protocol::model::TaskMode::Work
        && tx
            .read()
            .get::<protocol::queue::QueueView>("queue", task.project_id)?
            .is_some_and(|queue| !queue.paused);
    let urgent = live_request || schedule_will_pause || next_up_will_pause;
    // The ordinary completion notice would have alerted: a report that
    // proposes work, checks that failed, anything its body speaks of.
    let alerts_alone = attention.is_some_and(|item| !item.quiet);
    let mut result = if urgent {
        ScheduleDigestResult::NeedsYou
    } else {
        classify(run, state)
    };
    let mut line = headline(run, task, result);
    // Without a headline of its own that says what it found, the row reads
    // what the notice would have said.
    let own_headline = report
        .and_then(|report| report.scheduled.as_ref())
        .is_some_and(|scheduled| !scheduled.findings.is_empty() || !scheduled.actions.is_empty());
    if alerts_alone && (result == ScheduleDigestResult::NothingNew || !own_headline) {
        if result == ScheduleDigestResult::NothingNew {
            result = ScheduleDigestResult::FoundSomething;
        }
        if let Some(body) = attention.and_then(|item| item.body.as_deref()) {
            line = clean_line(body).unwrap_or(line);
        }
    }
    let deferred = !urgent && !task.notify_done;
    enrollment.project_id = Some(task.project_id);
    enrollment.headline = Some(line);
    enrollment.result = Some(result);
    enrollment.attention_id = attention.map(|item| item.attention_id);
    enrollment.follow = task.notify_done;
    enrollment.notable = notable(run, result) || alerts_alone;
    enrollment.awaiting_request = live_request;
    enrollment.report_question = report_question;
    enrollment.checklist = checklist;
    enrollment.checklist_items = checklist_items;
    enrollment.deferred = deferred;
    tx.put(ENROLLMENTS, run.run_id, &enrollment)?;
    Ok(deferred)
}

/// Run `run_id`'s result now needs the person to check it, which no digest
/// holds: a row still waiting for one is dropped, and its alert is raised on
/// its own. A digest already delivered keeps what it said.
pub(crate) fn withdraw(tx: &mut store::Write<'_>, run_id: protocol::RunId) -> store::Result<()> {
    if let Some(mut enrollment) = tx.read().get::<Enrollment>(ENROLLMENTS, run_id)?
        && !enrollment.discarded
        && enrollment.flushed_at.is_none()
    {
        enrollment.discarded = true;
        tx.put(ENROLLMENTS, run_id, &enrollment)?;
    }
    Ok(())
}

/// Capture a scheduled run's still-open approval or question while its turn is
/// waiting for delivery. Its own Attention item remains immediate; this row
/// contributes context only if another eligible run warrants a digest.
pub(crate) fn capture_request(
    tx: &mut store::Write<'_>,
    task: &Task,
    approval: &Approval,
    attention_id: AttentionId,
    zone: Zone,
) -> store::Result<bool> {
    let (run_id, approval_id, now) = (approval.run_id, approval.approval_id, approval.requested_at);
    let title = approval.title.as_str();
    if !automatic_schedule_run(&tx.read(), task.task_id, run_id)? {
        return Ok(false);
    }
    let preferences = settings(&tx.read())?;
    if !preferences.enabled || !preferences.valid() {
        return Ok(false);
    }
    let existing = tx.read().get::<Enrollment>(ENROLLMENTS, run_id)?;
    if existing.as_ref().is_some_and(|enrollment| {
        enrollment.task_id != task.task_id
            || enrollment.discarded
            || enrollment.flushed_at.is_some()
    }) {
        return Ok(false);
    }
    let mut enrollment = existing.unwrap_or_else(|| Enrollment::pending(task.task_id, run_id));
    if enrollment.due_at.is_none() {
        let Some(window) = join_window(tx, now, preferences, zone)? else {
            return Ok(false);
        };
        enrollment.due_at = Some(window.due_at);
        enrollment.daytime = window.daytime;
        enrollment.window_id = Some(window.window_id);
    }
    enrollment.project_id = Some(task.project_id);
    enrollment.headline = clean_line(title).or_else(|| clean_line(&task.title));
    enrollment.result = Some(ScheduleDigestResult::NeedsYou);
    enrollment.attention_id = Some(attention_id);
    enrollment.follow = task.notify_done;
    enrollment.notable = false;
    enrollment.awaiting_request = true;
    if !enrollment.approvals.contains(&approval_id) {
        enrollment.approvals.push(approval_id);
    }
    enrollment.deferred = false;
    tx.put(ENROLLMENTS, run_id, &enrollment)?;
    Ok(true)
}

fn clean_line(text: &str) -> Option<String> {
    let line: String = text
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(240)
        .collect();
    (!line.is_empty()).then_some(line)
}

fn pending_approval(
    r: &store::Read<'_>,
    approvals: &[protocol::ApprovalId],
) -> store::Result<bool> {
    for approval_id in approvals {
        if r.get::<Approval>("approval", approval_id)?
            .is_some_and(|approval| approval.state == ApprovalState::Pending)
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether what made this result need the person is still waiting for them.
/// Each request is checked on its own: an answered approval says nothing of
/// a question the run's report asked, or of its checklist.
fn request_still_open(r: &store::Read<'_>, enrollment: &Enrollment) -> store::Result<bool> {
    if !enrollment.awaiting_request {
        return Ok(true);
    }
    if pending_approval(r, &enrollment.approvals)? {
        return Ok(true);
    }
    let task = r.get::<Task>("task", enrollment.task_id)?;
    if enrollment.checklist
        && let Some(task) = &task
    {
        let waiting = crate::checklist::waited_on_ids(r, task.project_id, task.task_id)?;
        // Rows saved before the items were kept count any wait.
        let still = if enrollment.checklist_items.is_empty() {
            !waiting.is_empty()
        } else {
            (enrollment.checklist_items.iter()).any(|id| waiting.contains(id))
        };
        if still {
            return Ok(true);
        }
    }
    // A report's question has no approval of its own: it waits while its
    // notice is open and the task has not gone on to another turn.
    if enrollment.report_question
        && task.is_some_and(|task| {
            task.current_run == Some(enrollment.run_id)
                && task.state != protocol::model::TaskState::Archived
        })
    {
        let Some(attention_id) = enrollment.attention_id else {
            return Ok(true);
        };
        return Ok(r
            .get::<AttentionItem>("attention", attention_id)?
            .is_some_and(|item| item.resolved_at.is_none()));
    }
    Ok(false)
}

fn classify(run: &Run, state: RunState) -> ScheduleDigestResult {
    if state == RunState::Failed {
        return ScheduleDigestResult::Failed;
    }
    let Some(outcome) = run.outcome.as_ref() else {
        return ScheduleDigestResult::FoundSomething;
    };
    let Some(report) = outcome.report.as_ref() else {
        return ScheduleDigestResult::FoundSomething;
    };
    if report.status == protocol::model::ReportStatus::NeedsYou || !report.questions.is_empty() {
        return ScheduleDigestResult::NeedsYou;
    }
    if report.status == protocol::model::ReportStatus::Unfinished {
        return ScheduleDigestResult::Failed;
    }
    if let Some(scheduled) = &report.scheduled
        && scheduled.nothing_new
        && scheduled.findings.is_empty()
        && scheduled.actions.is_empty()
        && report.remaining.is_empty()
        && report.new_work.is_empty()
    {
        return ScheduleDigestResult::NothingNew;
    }
    ScheduleDigestResult::FoundSomething
}

fn notable(run: &Run, result: ScheduleDigestResult) -> bool {
    notable_report(
        run.outcome
            .as_ref()
            .and_then(|outcome| outcome.report.as_ref()),
        result,
    )
}

fn notable_report(
    report: Option<&protocol::model::RunReport>,
    result: ScheduleDigestResult,
) -> bool {
    if result == ScheduleDigestResult::Failed {
        return true;
    }
    if result != ScheduleDigestResult::FoundSomething {
        return false;
    }
    let Some(report) = report else {
        return false;
    };
    report.scheduled.as_ref().is_some_and(|scheduled| {
        !scheduled.findings.is_empty()
            || !scheduled.actions.is_empty()
            || !report.remaining.is_empty()
            || !report.new_work.is_empty()
    })
}

fn unread_notable(enrollment: &Enrollment, item: &AttentionItem) -> bool {
    enrollment.notable
        && !enrollment.follow
        && matches!(
            enrollment.result,
            Some(ScheduleDigestResult::FoundSomething | ScheduleDigestResult::Failed)
        )
        && item.run_id == Some(enrollment.run_id)
        && item.task_id == Some(enrollment.task_id)
        && matches!(item.kind, AttentionKind::Completed | AttentionKind::Failure)
        && item.resolved_at.is_none()
        && item.alert_handled_at.is_none()
}

fn headline(run: &Run, task: &Task, result: ScheduleDigestResult) -> String {
    let text = run
        .outcome
        .as_ref()
        .and_then(|outcome| outcome.report.as_ref())
        .and_then(|report| report.scheduled.as_ref())
        .map(|scheduled| scheduled.headline.as_str())
        .or_else(|| {
            run.outcome
                .as_ref()
                .and_then(|outcome| outcome.summary.as_deref())
        })
        .unwrap_or(match result {
            ScheduleDigestResult::Failed => "The scheduled run failed",
            ScheduleDigestResult::NeedsYou => "The scheduled run needs you",
            ScheduleDigestResult::FoundSomething => "The scheduled run found something",
            ScheduleDigestResult::NothingNew => "Nothing new",
        });
    clean_line(text).unwrap_or_else(|| task.title.chars().take(240).collect())
}

fn daytime_window(settings: ScheduleDigestSettings) -> bool {
    settings.end_minute >= 12 * 60
}

fn quiet_interval(
    now: Timestamp,
    settings: ScheduleDigestSettings,
    zone: Zone,
) -> Option<(Timestamp, Timestamp)> {
    match zone {
        Zone::Local => quiet_interval_in(now, settings, &chrono::Local),
        #[cfg(test)]
        Zone::Named(tz) => quiet_interval_in(now, settings, &tz),
    }
}

fn quiet_interval_in<Tz: TimeZone>(
    now: Timestamp,
    settings: ScheduleDigestSettings,
    zone: &Tz,
) -> Option<(Timestamp, Timestamp)> {
    if !settings.valid() {
        return None;
    }
    let current = Utc
        .timestamp_millis_opt(now.0)
        .single()?
        .with_timezone(zone);
    let today = current.date_naive();
    // Check UTC-normalized intervals rather than comparing wall-clock minutes:
    // during a fall-back overlap, the second copy of 01:10 can be after the
    // first occurrence of a 01:30 start.
    let start_days = if settings.start_minute < settings.end_minute {
        vec![today]
    } else {
        vec![today, today.checked_sub_days(Days::new(1))?]
    };
    for start_day in start_days {
        let end_day = if settings.start_minute < settings.end_minute {
            start_day
        } else {
            start_day.checked_add_days(Days::new(1))?
        };
        let start = resolve_boundary(start_day, settings.start_minute, zone)?;
        let end = resolve_boundary(end_day, settings.end_minute, zone)?;
        let start = Timestamp(start.timestamp_millis());
        let end = Timestamp(end.timestamp_millis());
        if start <= now && now < end {
            return Some((start, end));
        }
    }
    None
}

fn resolve_boundary<Tz: TimeZone>(day: NaiveDate, minute: u16, zone: &Tz) -> Option<DateTime<Tz>> {
    let naive = day.and_hms_opt(u32::from(minute / 60), u32::from(minute % 60), 0)?;
    // A spring-forward gap moves to the first valid minute; an autumn overlap
    // uses its first occurrence, so a window ends only once.
    for offset in 0..=(26 * 60) {
        let candidate = naive.checked_add_signed(chrono::Duration::minutes(offset))?;
        match zone.from_local_datetime(&candidate) {
            LocalResult::Single(at) => return Some(at),
            LocalResult::Ambiguous(first, second) => {
                return Some(if first.timestamp_millis() <= second.timestamp_millis() {
                    first
                } else {
                    second
                });
            }
            LocalResult::None => {}
        }
    }
    None
}

/// Earliest pending flush, for the scheduler's next wake.
pub(crate) fn next_due(r: &store::Read<'_>) -> store::Result<Option<Timestamp>> {
    if !settings(r)?.enabled {
        return Ok(None);
    }
    Ok(r.list::<Enrollment>(ENROLLMENTS)?
        .into_iter()
        .filter(active)
        .filter_map(|enrollment| enrollment.due_at)
        .min())
}

/// Flush due windows at most once. A digest appears only when an unread,
/// unmuted notable Receipt warrants an alert; quiet results may join it but
/// never create one by themselves.
pub(crate) fn process_due(tx: &mut store::Write<'_>, now: Timestamp) -> store::Result<()> {
    // Old rows go whether or not grouping is on.
    prune_old_enrollments(tx, now)?;
    if !settings(&tx.read())?.enabled {
        return Ok(());
    }
    // One group per window. Every row of a window shares its delivery time;
    // rows saved before windows had an identity group by that time alone.
    let mut groups: BTreeMap<(i64, Option<uuid::Uuid>), Vec<Enrollment>> = BTreeMap::new();
    for enrollment in tx.read().list::<Enrollment>(ENROLLMENTS)? {
        if active(&enrollment)
            && let Some(due) = enrollment.due_at.filter(|due| *due <= now)
        {
            groups
                .entry((due.0, enrollment.window_id))
                .or_default()
                .push(enrollment);
        }
    }
    if groups.is_empty() {
        return Ok(());
    }
    let notification_settings = CompanionHub::notification_settings(&tx.read())?;
    for ((due, _), group) in groups {
        let daytime = group.iter().any(|enrollment| enrollment.daytime);
        let mut runs = Vec::new();
        for enrollment in group
            .iter()
            .filter(|enrollment| enrollment.opened_at.is_none())
        {
            if enrollment.result == Some(ScheduleDigestResult::NeedsYou)
                && !request_still_open(&tx.read(), enrollment)?
            {
                continue;
            }
            if let (Some(result), Some(headline)) = (enrollment.result, enrollment.headline.clone())
            {
                runs.push(ScheduleDigestRun {
                    task_id: enrollment.task_id,
                    run_id: Some(enrollment.run_id),
                    headline,
                    result,
                });
            }
        }
        let mut has_unread_notable = false;
        for enrollment in group
            .iter()
            .filter(|enrollment| enrollment.opened_at.is_none())
        {
            let Some(attention_id) = enrollment.attention_id else {
                continue;
            };
            let Some(item) = tx.read().get::<AttentionItem>("attention", attention_id)? else {
                continue;
            };
            if !unread_notable(enrollment, &item) {
                continue;
            }
            let Some(project_id) = enrollment.project_id else {
                continue;
            };
            // The type its own notice had: a run that finished with an
            // unfinished report is listed as failed but alerted as finished.
            let alert_type = if item.kind == AttentionKind::Failure {
                AlertType::Failed
            } else {
                AlertType::Finished
            };
            if !crate::alerts::held_back(
                &notification_settings,
                project_id,
                Some(alert_type),
                enrollment.follow,
            ) {
                has_unread_notable = true;
                break;
            }
        }
        let digest_id = if has_unread_notable && !runs.is_empty() {
            prune_digest_history(tx, now)?;
            let attention_id = AttentionId::new();
            let total = runs.len();
            let needs_you = runs
                .iter()
                .filter(|run| run.result == ScheduleDigestResult::NeedsYou)
                .count();
            let alert = protocol::alerts::ScheduleDigestAlert {
                runs: u32::try_from(total).unwrap_or(u32::MAX),
                needs_you: u32::try_from(needs_you).unwrap_or(u32::MAX),
                daytime,
            };
            let item = AttentionItem {
                child_id: None,
                attention_id,
                kind: AttentionKind::Completed,
                title: alert.title().into(),
                body: Some(alert.summary_line()),
                task_id: None,
                run_id: None,
                approval_id: None,
                created_at: now,
                resolved_at: None,
                priority: 5,
                topic: None,
                quiet: false,
                report_id: None,
                account_id: None,
                alert: None,
                alert_handled_at: None,
                agent_update: None,
                new_version: None,
                schedule_digest: true,
                schedule_digest_deferred: false,
            };
            tx.put(
                DIGESTS,
                attention_id,
                &ScheduleDigest {
                    attention_id,
                    due_at: Timestamp(due),
                    daytime,
                    runs,
                },
            )?;
            tx.put("attention", attention_id, &item)?;
            tx.emit(Event::AttentionUpserted { item })?;
            Some(attention_id)
        } else {
            None
        };
        for mut enrollment in group {
            enrollment.flushed_at = Some(now);
            enrollment.digest_id = digest_id;
            tx.put(ENROLLMENTS, enrollment.run_id, &enrollment)?;
        }
    }
    Ok(())
}

fn prune_digest_history(tx: &mut store::Write<'_>, now: Timestamp) -> store::Result<()> {
    let mut digests = tx.read().list::<ScheduleDigest>(DIGESTS)?;
    digests.sort_by_key(|digest| digest.due_at);
    let remove = digests
        .len()
        .saturating_add(1)
        .saturating_sub(MAX_DIGEST_HISTORY);
    for digest in digests.into_iter().take(remove) {
        tx.delete(DIGESTS, digest.attention_id)?;
        if let Some(mut item) = tx
            .read()
            .get::<AttentionItem>("attention", digest.attention_id)?
            && item.resolved_at.is_none()
        {
            item.resolved_at = Some(now);
            tx.put("attention", item.attention_id, &item)?;
            tx.emit(Event::AttentionResolved {
                attention_id: item.attention_id,
            })?;
        }
        for enrollment in tx.read().list::<Enrollment>(ENROLLMENTS)? {
            if enrollment.digest_id == Some(digest.attention_id) {
                tx.delete(ENROLLMENTS, enrollment.run_id)?;
            }
        }
    }

    let mut open: Vec<AttentionItem> = tx
        .read()
        .list::<AttentionItem>("attention")?
        .into_iter()
        .filter(|item| item.schedule_digest && item.resolved_at.is_none())
        .collect();
    open.sort_by_key(|item| (item.created_at, item.attention_id));
    let resolve = open
        .len()
        .saturating_add(1)
        .saturating_sub(MAX_OPEN_DIGESTS);
    for mut item in open.into_iter().take(resolve) {
        item.resolved_at = Some(now);
        tx.put("attention", item.attention_id, &item)?;
        tx.emit(Event::AttentionResolved {
            attention_id: item.attention_id,
        })?;
    }
    Ok(())
}

fn prune_old_enrollments(tx: &mut store::Write<'_>, now: Timestamp) -> store::Result<()> {
    let cutoff = Timestamp(now.0.saturating_sub(ENROLLMENT_RETENTION_MS));
    for enrollment in tx.read().list::<Enrollment>(ENROLLMENTS)? {
        if enrollment.discarded
            || enrollment
                .flushed_at
                .is_some_and(|flushed| flushed <= cutoff)
            || (enrollment.due_at.is_none()
                && enrollment.opened_at.is_some_and(|opened| opened <= cutoff))
        {
            tx.delete(ENROLLMENTS, enrollment.run_id)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono_tz::America::New_York;

    fn ts(value: &str) -> Timestamp {
        Timestamp(
            DateTime::parse_from_rfc3339(value)
                .unwrap()
                .timestamp_millis(),
        )
    }

    fn settings(start_minute: u16, end_minute: u16) -> ScheduleDigestSettings {
        ScheduleDigestSettings {
            enabled: true,
            start_minute,
            end_minute,
        }
    }

    fn completed_attention(
        task_id: protocol::TaskId,
        run_id: protocol::RunId,
        quiet: bool,
    ) -> AttentionItem {
        AttentionItem {
            child_id: None,
            attention_id: AttentionId::new(),
            kind: AttentionKind::Completed,
            title: "Daily check".into(),
            body: None,
            task_id: Some(task_id),
            run_id: Some(run_id),
            approval_id: None,
            created_at: Timestamp(1),
            resolved_at: None,
            priority: 5,
            topic: None,
            quiet,
            report_id: None,
            account_id: None,
            alert: None,
            alert_handled_at: None,
            agent_update: None,
            new_version: None,
            schedule_digest: false,
            schedule_digest_deferred: false,
        }
    }

    fn report(
        scheduled: Option<protocol::model::ScheduledRunSummary>,
    ) -> protocol::model::RunReport {
        protocol::model::RunReport {
            question_options: Vec::new(),
            status: protocol::model::ReportStatus::Done,
            questions: Vec::new(),
            remaining: Vec::new(),
            new_work: Vec::new(),
            scheduled,
        }
    }

    #[test]
    fn explicit_scheduled_findings_can_trigger_from_a_quiet_legacy_attention() {
        let task_id = protocol::TaskId::new();
        let run_id = protocol::RunId::new();
        let report = report(Some(protocol::model::ScheduledRunSummary {
            headline: "Found a change".into(),
            findings: vec!["A new issue needs review".into()],
            actions: Vec::new(),
            nothing_new: false,
            cleanup: None,
        }));
        let mut enrollment = Enrollment::pending(task_id, run_id);
        enrollment.result = Some(ScheduleDigestResult::FoundSomething);
        enrollment.notable = notable_report(Some(&report), ScheduleDigestResult::FoundSomething);
        let attention = completed_attention(task_id, run_id, true);
        assert!(attention.quiet, "the legacy per-run item stays quiet");
        assert!(unread_notable(&enrollment, &attention));
    }

    #[test]
    fn missing_summary_and_nothing_new_do_not_trigger_a_digest() {
        let no_summary = report(None);
        assert!(!notable_report(
            Some(&no_summary),
            ScheduleDigestResult::FoundSomething,
        ));
        let nothing_new = report(Some(protocol::model::ScheduledRunSummary {
            headline: "Nothing new".into(),
            findings: Vec::new(),
            actions: Vec::new(),
            nothing_new: true,
            cleanup: None,
        }));
        assert!(!notable_report(
            Some(&nothing_new),
            ScheduleDigestResult::NothingNew,
        ));
    }

    #[test]
    fn overnight_window_crosses_midnight_and_ends_at_host_wall_time() {
        let window = quiet_interval(
            ts("2026-11-21T23:00:00-05:00"),
            ScheduleDigestSettings::default(),
            Zone::Named(New_York),
        )
        .unwrap();
        assert_eq!(window.1, ts("2026-11-22T07:00:00-05:00"));
        assert!(
            quiet_interval(
                ts("2026-11-22T07:00:00-05:00"),
                ScheduleDigestSettings::default(),
                Zone::Named(New_York),
            )
            .is_none()
        );
    }

    #[test]
    fn spring_forward_gap_uses_first_valid_end_minute() {
        let window = quiet_interval(
            ts("2026-03-08T01:45:00-05:00"),
            settings(22 * 60, 2 * 60 + 30),
            Zone::Named(New_York),
        )
        .unwrap();
        assert_eq!(window.1, ts("2026-03-08T03:00:00-04:00"));
    }

    #[test]
    fn fall_back_overlap_ends_on_first_copy_of_wall_time() {
        let first = quiet_interval(
            ts("2026-11-01T01:15:00-04:00"),
            settings(22 * 60, 90),
            Zone::Named(New_York),
        )
        .unwrap();
        assert_eq!(first.1, ts("2026-11-01T01:30:00-04:00"));
        assert!(
            quiet_interval(
                ts("2026-11-01T01:15:00-05:00"),
                settings(22 * 60, 90),
                Zone::Named(New_York),
            )
            .is_none()
        );
    }

    #[test]
    fn fall_back_repeated_start_checks_the_normalized_interval() {
        let prefs = settings(90, 7 * 60);
        assert!(
            quiet_interval(
                ts("2026-11-01T01:15:00-04:00"),
                prefs,
                Zone::Named(New_York),
            )
            .is_none()
        );
        let second_copy = quiet_interval(
            ts("2026-11-01T01:10:00-05:00"),
            prefs,
            Zone::Named(New_York),
        )
        .unwrap();
        assert_eq!(second_copy.0, ts("2026-11-01T01:30:00-04:00"));
        assert_eq!(second_copy.1, ts("2026-11-01T07:00:00-05:00"));
    }

    #[test]
    fn daytime_window_is_supported_and_equal_boundaries_are_rejected() {
        let window = quiet_interval(
            ts("2026-06-01T12:00:00-04:00"),
            settings(9 * 60, 17 * 60),
            Zone::Named(New_York),
        )
        .unwrap();
        assert_eq!(window.1, ts("2026-06-01T17:00:00-04:00"));
        assert!(daytime_window(settings(9 * 60, 17 * 60)));
        assert!(daytime_window(settings(22 * 60, 14 * 60)));
        assert!(!daytime_window(ScheduleDigestSettings::default()));
        assert!(
            quiet_interval(
                ts("2026-06-01T12:00:00-04:00"),
                settings(9 * 60, 9 * 60),
                Zone::Named(New_York),
            )
            .is_none()
        );
    }
}
