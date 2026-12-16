// SPDX-License-Identifier: Apache-2.0
//! Per-session monotonic policy; no retry can repeat an utterance's action.
use crate::{
    Error, Snapshot,
    policy::{self, Decision},
    thresholds::*,
};
use jev::questions::VoiceAnswer;
use ports::Clock;
use protocol::voice::*;
use std::{collections::HashSet, sync::Arc, time::Instant};

pub struct Session {
    pub view: VoiceSessionView,
    /// Whether a command voice control can't do may be offered to an agent:
    /// the computer can run computer use and this device may start it.
    pub agents: bool,
    pub snapshot: Option<Snapshot>,
    pub pending: Option<VoiceAction>,
    pub answer: Option<VoiceAnswer>,
    pub utterance: String,
    /// The words of the command being interpreted or acted on: its answer,
    /// receipt and any hand-off use these, never the displayed transcript.
    pub text: String,
    pub revision: u64,
    pub changed: Instant,
    clock: Arc<dyn Clock>,
    consumed: HashSet<String>,
    last_action: Option<Instant>,
    last_activity: Instant,
    stalls: usize,
}
impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session")
            .field("phase", &self.view.phase)
            .finish_non_exhaustive()
    }
}
impl Session {
    pub fn new(view: VoiceSessionView, clock: Arc<dyn Clock>) -> Self {
        let now = clock.monotonic();
        Self {
            view,
            agents: false,
            snapshot: None,
            pending: None,
            answer: None,
            utterance: String::new(),
            text: String::new(),
            revision: 0,
            changed: now,
            clock,
            consumed: HashSet::new(),
            last_action: None,
            last_activity: now,
            stalls: 0,
        }
    }
    pub fn stop(&mut self, cause: VoiceStopCause) {
        if self.view.ended.is_none() {
            self.view.ended = Some(cause);
            self.view.phase = VoicePhase::Stopped;
            self.view.understood = match cause {
                VoiceStopCause::Stall=>"The controls did not change after three actions. Review the computer before continuing",
                VoiceStopCause::StepLimit=>"This voice session reached its receipt limit. Review before starting a new session",
                VoiceStopCause::Idle=>"No commands were given for 10 minutes",
                VoiceStopCause::Heartbeat=>"The computer stopped receiving this device’s heartbeat",
                VoiceStopCause::ScreenLock=>"The computer locked",
                VoiceStopCause::Revoked=>"This device’s control access was revoked",
                VoiceStopCause::CapabilityLost=>"Voice control availability changed. Check Settings",
                _=>"Voice control ended",
            }.into();
            self.pending = None;
            self.view.choices.clear();
            self.view.offer = None;
        }
    }
    pub fn stamp(&self) -> (String, u64, u64) {
        (self.utterance.clone(), self.revision, self.view.prompt_id)
    }
    pub fn idle(&self) -> bool {
        self.clock
            .monotonic()
            .saturating_duration_since(self.last_activity)
            >= IDLE
    }
    pub fn begin(
        &mut self,
        utterance: &str,
        revision: u64,
        text: String,
        snapshot: Snapshot,
    ) -> Result<(), Error> {
        if self.view.ended.is_some() || self.idle() {
            return Err(Error::Stopped);
        }
        if self.view.phase == VoicePhase::Acting {
            return Err(Error::Superseded);
        }
        if self.consumed.contains(utterance)
            || (self.utterance == utterance && revision <= self.revision)
        {
            return Err(Error::Superseded);
        }
        if self.view.steps.len() >= STEP_LIMIT
            || serde_json::to_vec(&self.view.steps).map_or(true, |bytes| bytes.len() >= 256 * 1024)
        {
            self.stop(VoiceStopCause::StepLimit);
            return Err(Error::Stopped);
        }
        if utterance != self.utterance && !self.utterance.is_empty() {
            self.consumed.insert(self.utterance.clone());
        }
        self.utterance = utterance.into();
        self.revision = revision;
        self.changed = self.clock.monotonic();
        self.last_activity = self.changed;
        self.view.transcript = text.clone();
        self.text = text;
        self.view.phase = VoicePhase::Assessing;
        self.view.understood = "Understanding…".into();
        self.snapshot = Some(snapshot);
        self.answer = None;
        self.pending = None;
        self.view.choices.clear();
        self.view.offer = None;
        Ok(())
    }
    pub fn assessed(&mut self, answer: VoiceAnswer, final_segment: bool) -> Decision {
        self.answer = Some(answer);
        self.record(
            VoiceOutcome::Assessed,
            "Interpretation received; no input sent".into(),
            None,
        );
        self.evaluate(final_segment)
    }
    pub fn evaluate(&mut self, final_segment: bool) -> Decision {
        let decision = match (&self.answer, &self.snapshot) {
            (Some(a), Some(s)) => policy::evaluate(
                &self.text,
                s,
                &a.answers,
                final_segment,
                self.clock
                    .monotonic()
                    .saturating_duration_since(self.changed),
            ),
            _ => Decision::Wait,
        };
        self.present(&decision);
        decision
    }
    pub fn present(&mut self, decision: &Decision) {
        self.view.choices.clear();
        self.view.offer = None;
        match decision {
            Decision::Ignore => {
                self.view.phase = VoicePhase::Ready;
                self.view.understood = "No command heard".into();
                self.record(VoiceOutcome::Ignored, "No command heard".into(), None);
            }
            Decision::Wait => {
                self.view.phase = VoicePhase::Waiting;
                self.view.understood = "Waiting for a complete, clear command".into();
            }
            Decision::Refuse(reason) => {
                self.view.phase = VoicePhase::Refused;
                self.view.understood = reason.clone();
                self.record(VoiceOutcome::Refused, reason.clone(), None);
            }
            Decision::Choose(choices, action) => {
                self.view.phase = VoicePhase::Disambiguation;
                self.view.choices = choices.clone();
                self.pending = Some(action.clone());
                self.view.prompt_id += 1;
                self.view.understood = "Say or tap 1–3".into();
            }
            Decision::Confirm(action) => {
                self.view.phase = VoicePhase::Confirm;
                self.pending = Some(action.clone());
                self.view.prompt_id += 1;
                self.view.understood = policy::describe(action);
            }
            Decision::Act(action) => {
                self.view.phase = VoicePhase::Ready;
                self.pending = Some(action.clone());
                self.view.understood = policy::describe(action);
            }
            Decision::Cancel => {
                self.view.phase = VoicePhase::Ready;
                self.pending = None;
                self.view.understood = "Command cancelled".into();
                self.record(VoiceOutcome::Cancelled, "Command cancelled".into(), None);
            }
            Decision::HandOff(reason) => {
                self.view.phase = VoicePhase::Refused;
                self.view.understood = reason.clone();
                self.record(VoiceOutcome::Refused, reason.clone(), None);
                // Nothing is sent: the phone starts an agent only on a tap.
                if self.agents {
                    self.view.offer = Some(VoiceAgentOffer {
                        instruction: self.text.clone(),
                    });
                }
            }
        }
    }
    pub fn choose(&mut self, prompt: u64, id: &str) -> Result<Decision, Error> {
        if self.view.ended.is_some()
            || self.view.phase != VoicePhase::Disambiguation
            || self.view.prompt_id != prompt
        {
            return Err(Error::StaleTarget);
        }
        let target = self
            .view
            .choices
            .iter()
            .find(|e| e.id == id)
            .cloned()
            .ok_or(Error::StaleTarget)?;
        let mut action = self.pending.clone().ok_or(Error::StaleTarget)?;
        let snapshot = self.snapshot.clone().ok_or(Error::StaleTarget)?;
        if action.kind == VoiceActionKind::Launch {
            // An app choice names an app from this command's own list.
            let id = target
                .id
                .strip_prefix(policy::APP_CHOICE)
                .ok_or(Error::StaleTarget)?;
            let app = snapshot
                .apps
                .as_ref()
                .ok()
                .and_then(|apps| apps.iter().find(|a| a.id == id))
                .ok_or(Error::StaleTarget)?;
            policy::select_app(&mut action, app, &snapshot, &self.text);
        } else {
            action.target = Some(target);
        }
        let decision = policy::check_action(
            action,
            &self.answer.as_ref().ok_or(Error::StaleTarget)?.answers,
            false,
            &snapshot,
        );
        self.present(&decision);
        Ok(decision)
    }
    pub fn confirm(&mut self, prompt: u64) -> Result<Decision, Error> {
        if self.view.ended.is_some()
            || self.view.phase != VoicePhase::Confirm
            || self.view.prompt_id != prompt
        {
            return Err(Error::StaleTarget);
        }
        let decision = policy::check_action(
            self.pending.clone().ok_or(Error::StaleTarget)?,
            &self.answer.as_ref().ok_or(Error::StaleTarget)?.answers,
            true,
            self.snapshot.as_ref().ok_or(Error::StaleTarget)?,
        );
        self.present(&decision);
        Ok(decision)
    }
    pub fn claim(&mut self, action: &VoiceAction, fresh: &Snapshot) -> Result<bool, Error> {
        if self.view.ended.is_some() || self.idle() {
            return Err(Error::Stopped);
        }
        if self.consumed.contains(&self.utterance) {
            return Err(Error::Superseded);
        }
        if self.last_action.is_some_and(|last| {
            self.clock.monotonic().saturating_duration_since(last) < ACTION_INTERVAL
        }) {
            self.view.phase = VoicePhase::Refused;
            self.view.understood = "Wait a moment, then give a new command".into();
            self.record(
                VoiceOutcome::Refused,
                self.view.understood.clone(),
                Some(action.clone()),
            );
            return Err(Error::Superseded);
        }
        if self
            .snapshot
            .as_ref()
            .is_none_or(|old| !fresh.still_matches(old, action))
        {
            self.view.phase = VoicePhase::Refused;
            self.view.understood = Error::StaleTarget.to_string();
            self.record(
                VoiceOutcome::StaleTarget,
                self.view.understood.clone(),
                Some(action.clone()),
            );
            self.snapshot = Some(fresh.clone());
            return Err(Error::StaleTarget);
        }
        self.consumed.insert(self.utterance.clone());
        self.last_action = Some(self.clock.monotonic());
        self.last_activity = self.clock.monotonic();
        self.view.phase = VoicePhase::Acting;
        // Record uncertainty before any effect. Crash recovery never retries a step.
        self.record(
            VoiceOutcome::Unknown,
            "The computer has not confirmed this action".into(),
            Some(action.clone()),
        );
        Ok(!self.view.dry_run)
    }
    pub fn complete(
        &mut self,
        action: &VoiceAction,
        outcome: Result<(), Error>,
        before: &Snapshot,
        fresh: Option<Snapshot>,
    ) {
        let (result, detail) = match outcome {
            Ok(()) if self.view.dry_run => (
                VoiceOutcome::DryRun,
                "Preview only. No input sent".to_owned(),
            ),
            Ok(()) => (
                VoiceOutcome::Applied,
                applied_detail(self.view.target, action, before, fresh.as_ref()),
            ),
            Err(e @ Error::OpenRefused(_)) => (VoiceOutcome::Refused, e.user_message()),
            Err(Error::StaleTarget) => (VoiceOutcome::StaleTarget, Error::StaleTarget.to_string()),
            Err(e @ (Error::OutcomeUnknown | Error::LaunchUnstopped)) => {
                (VoiceOutcome::Unknown, e.to_string())
            }
            Err(e) => (VoiceOutcome::Failed, e.user_message()),
        };
        if let Some(step) = self.view.steps.last_mut() {
            step.outcome = result;
            step.detail = detail.clone();
        }
        self.view.phase = match result {
            VoiceOutcome::Unknown => VoicePhase::OutcomeUnknown,
            VoiceOutcome::Refused | VoiceOutcome::Failed | VoiceOutcome::StaleTarget => {
                VoicePhase::Refused
            }
            _ => VoicePhase::Ready,
        };
        self.view.understood = match result {
            VoiceOutcome::Applied | VoiceOutcome::Refused => detail,
            _ => format!("{} · {detail}", policy::describe(action)),
        };
        self.pending = None;
        self.view.choices.clear();
        // Only an action aimed at a control can stall: opening an app, a key
        // or a scroll needn't change any control Øphio can read.
        if !self.view.dry_run
            && result == VoiceOutcome::Applied
            && action.target.is_some()
            && fresh.as_ref().map(|s| &s.elements) == self.snapshot.as_ref().map(|s| &s.elements)
        {
            self.stalls += 1;
        } else {
            self.stalls = 0;
        }
        if self.stalls >= STALL_LIMIT {
            self.stop(VoiceStopCause::Stall);
        }
        if self.view.ended.is_some() {
            self.view.phase = VoicePhase::Stopped;
        }
        if result == VoiceOutcome::Unknown {
            self.view.ended = Some(VoiceStopCause::Stop);
        }
        if let Some(s) = fresh {
            self.snapshot = Some(s);
        }
    }
    pub fn fail(&mut self, e: &Error) {
        self.view.phase = VoicePhase::Refused;
        self.view.understood = e.user_message();
        self.record(VoiceOutcome::Failed, e.user_message(), None);
    }
    fn record(&mut self, outcome: VoiceOutcome, detail: String, action: Option<VoiceAction>) {
        // 0.1.1 can't read a step that opened an app, and a journal event it
        // can't read stops a phone catching up after going back to it. The
        // step's words still say what was asked; nothing reads the action back.
        let action = action
            .filter(|a| a.kind != VoiceActionKind::Launch)
            .map(|mut a| {
                a.window_id = None;
                a
            });
        if self.view.steps.last().is_some_and(|step| {
            outcome != VoiceOutcome::Assessed
                && step.utterance_id == self.utterance
                && step.outcome == VoiceOutcome::Assessed
        }) {
            self.view.steps.pop();
        }
        self.view.steps.push(VoiceStep {
            utterance_id: self.utterance.clone(),
            transcript: self.text.clone(),
            at: self.clock.now(),
            answers: self.answer.as_ref().map(|a| a.answers.clone()),
            action,
            outcome,
            detail,
            jev_usage: self.answer.as_ref().map(|a| a.usage.clone()),
        });
    }
    pub fn superseded(&mut self, utterance: &str, text: String, answer: Option<VoiceAnswer>) {
        self.view.steps.push(VoiceStep {
            utterance_id: utterance.into(),
            transcript: text,
            at: self.clock.now(),
            answers: answer.as_ref().map(|a| a.answers.clone()),
            action: None,
            outcome: VoiceOutcome::Superseded,
            detail: "Replaced by a newer command; no input sent".into(),
            jev_usage: answer.map(|a| a.usage),
        });
    }
}

fn applied_detail(
    target: VoiceTarget,
    action: &VoiceAction,
    before: &Snapshot,
    after: Option<&Snapshot>,
) -> String {
    let app = before.focused_app_name().unwrap_or_else(|| match target {
        VoiceTarget::Browser => "the browser".into(),
        VoiceTarget::Desktop => "the app in front".into(),
    });
    let window_app = || {
        action
            .window_id
            .as_deref()
            .and_then(|id| before.window_by_id(id))
            .and_then(|w| before.app_name(&w.app))
    };
    match action.kind {
        VoiceActionKind::Type => format!("Sent text to {app}."),
        VoiceActionKind::Back if target == VoiceTarget::Browser => {
            "Asked the browser to go back.".into()
        }
        VoiceActionKind::Forward if target == VoiceTarget::Browser => {
            "Asked the browser to go forward.".into()
        }
        VoiceActionKind::SwitchTab if target == VoiceTarget::Browser => {
            "Asked the browser to switch tabs.".into()
        }
        VoiceActionKind::PressKey
        | VoiceActionKind::SwitchTab
        | VoiceActionKind::Back
        | VoiceActionKind::Forward => {
            format!("Sent the keys to {app}.")
        }
        // A desktop address goes through the computer's address opener,
        // which picks the browser; nothing here confirms which one opened it.
        VoiceActionKind::Navigate => match target {
            VoiceTarget::Browser => "Asked the browser to open the address.".into(),
            VoiceTarget::Desktop => "Asked the computer to open the address.".into(),
        },
        VoiceActionKind::Launch if action.window_id.is_some() => {
            let focused = after
                .and_then(Snapshot::focused_window)
                .is_some_and(|w| Some(w.window_id.as_str()) == action.window_id.as_deref());
            match (focused, window_app()) {
                (true, Some(name)) => format!("{name} is in front."),
                (true, None) => "The window is in front.".into(),
                (false, Some(name)) => format!("Asked the computer to switch to {name}."),
                (false, None) => "Asked the computer to switch to the window.".into(),
            }
        }
        VoiceActionKind::Launch => format!(
            "Asked the computer to open {}.",
            action.app.as_ref().map_or("the app", |a| a.name.as_str())
        ),
        VoiceActionKind::Click => "Sent the click.".into(),
        VoiceActionKind::Focus => "Asked the computer to focus the control.".into(),
        VoiceActionKind::Scroll => "Sent the scroll.".into(),
        VoiceActionKind::Cancel | VoiceActionKind::None => "No input sent.".into(),
    }
}
