// SPDX-License-Identifier: Apache-2.0
use crate::runs::{RunTrigger, queue_completion::AgentChoice};
use crate::{
    CompanionHub, api::Caller, error, health_facts::actions::ensure_location_idle, unsupported,
};
use ports::RunStarter;
use protocol::{auth::*, capability::HarnessKind, command::*, model::*, queue::*, *};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy)]
pub(crate) struct CheckingContinuation {
    pub run_id: RunId,
    pub command_id: CommandId,
}

/// This claim is never persisted: cancellation, refusal, or a lost caller
/// releases it, while the durable check writer still protects live processes.
struct CheckingContinuationGuard {
    hub: CompanionHub,
    project_id: ProjectId,
    command_id: CommandId,
}
impl Drop for CheckingContinuationGuard {
    fn drop(&mut self) {
        let removed = {
            let mut claims = self
                .hub
                .inner
                .checking_continuations
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if claims
                .get(&self.project_id)
                .is_some_and(|claim| claim.command_id == self.command_id)
            {
                claims.remove(&self.project_id);
                true
            } else {
                false
            }
        };
        if removed {
            self.hub.wake_checks();
            self.hub.progress_queues();
        }
    }
}

#[derive(Default)]
struct Prepared {
    /// A correction must follow neither a replacement run nor a new native
    /// turn within this run while its command waits to be dispatched.
    computer_turn: Option<(RunId, ports::harness::ComputerTurn)>,
    /// An exact Live pin belongs to this run, not the task's saved model.
    live_model: Option<String>,
    /// A continuation stopped its own checks before admission. Only that
    /// unchanged task revision may bypass the revision that Stop advanced.
    checking_resume: Option<(RunId, u64)>,
    /// A checks request reuses ordinary task admission, with the original command id.
    checks_task: Option<(Command, Box<Prepared>)>,
    checks_request: Option<String>,
    /// A separate Chat prepared with the normal task checks and the original command id.
    scheduled_reply_task: Option<(Command, Box<Prepared>)>,
    outside: Option<(String, crate::outside::PendingOutside)>,
    project_path: Option<PathBuf>,
    vcs: Option<VcsInfo>,
    download: Option<crate::transfers::DownloadPrepared>,
    /// What a new task starts from, read again from the computer.
    start: Option<crate::launchers::Resolved>,
    /// The new folder of a task started on its own.
    one_off: Option<PathBuf>,
    /// The folder of a one-off being deleted, still there.
    delete_folder: Option<PathBuf>,
    /// What a task linked to GitHub starts with, read from GitHub.
    github: Option<crate::github::PreparedLink>,
    /// Where a checklist file went.
    delivered: Option<String>,
    /// What disabling an item in Ophio keeps of it.
    disable: Option<crate::disabled::Stored>,
    /// The project's review rules, for a review task.
    review_rules: Option<crate::review_rules::LoadedRules>,
    /// The task looking into a report, made or found already.
    report_task: Option<TaskId>,
}

/// Trusted host context, separate from the command sent over the wire.
#[derive(Default)]
pub(crate) struct AdmissionContext<'a> {
    pub(crate) started_by: RunStarter,
    pub(crate) followup: Option<&'a crate::followups::Followup>,
    pub(crate) issue_run: Option<crate::github_run::Admission>,
    pub(crate) scheduled: Option<ScheduleId>,
    pub(crate) ask_helper_for: Option<crate::asking::AskLink>,
}

impl CompanionHub {
    pub(crate) fn validate_agent_choice(
        &self,
        r: &store::Read<'_>,
        task: &Task,
        choice: &AgentChoice,
    ) -> store::Result<()> {
        if !self
            .inner
            .harnesses
            .iter()
            .any(|h| h.kind() == choice.harness)
        {
            return Err(unsupported("Selected harness").into());
        }
        if task
            .launch_policy
            .is_some_and(|p| !p.supports(choice.harness))
        {
            return Err(unsupported("Launch flags for this task and agent").into());
        }
        let catalog: Vec<protocol::capability::HarnessInfo> =
            r.get("meta", crate::CATALOG)?.unwrap_or_default();
        let info = catalog
            .iter()
            .find(|h| h.kind == choice.harness)
            .ok_or_else(|| unsupported("Selected harness readiness"))?;
        domain::availability(&info.capabilities.start_run)?;
        domain::task_mode(info, task.mode)?;
        if let protocol::capability::AccountReadiness::SignedOut { remedy } = &info.account {
            self.check_sign_ins_soon();
            return Err(error(
                ErrorCode::AccountNotReady,
                signed_out_message(
                    info.kind,
                    &info.display_name,
                    remedy,
                    self.inner.accounts.is_some(),
                ),
            )
            .into());
        }
        if let Some(model) = &choice.model {
            valid_label(model)?;
            domain::availability(&info.capabilities.model_selection)?;
        }
        if let Some(effort) = &choice.effort {
            valid_label(effort)?;
            domain::availability(&info.capabilities.effort_selection)?;
        }
        domain::model_choice(info, choice.model.as_deref(), choice.effort.as_deref())?;
        Ok(())
    }

    fn message_choice(
        &self,
        r: &store::Read<'_>,
        task: &Task,
        delivery: MessageDelivery,
        harness: Option<HarnessKind>,
        model: &Option<String>,
        effort: &Option<String>,
    ) -> store::Result<AgentChoice> {
        chat_harness_change(task, harness, false)?;
        let selected = harness.is_some() || model.is_some() || effort.is_some();
        if selected && !task.conversation {
            return Err(error(
                ErrorCode::InvalidRequest,
                "Only a chat can choose an agent or model for its next message",
            )
            .into());
        }
        let choice = AgentChoice::selected(task, harness, model, effort);
        if selected
            && choice != AgentChoice::of(task)
            && task
                .current_run
                .map(|id| r.get::<TaskState>(crate::runs::SIDE_TURN, id))
                .transpose()?
                .flatten()
                .is_some()
        {
            return Err(error(
                ErrorCode::InvalidRequest,
                "A read-only question keeps its agent and model",
            )
            .into());
        }
        if selected && delivery != MessageDelivery::NextTurn {
            return Err(error(
                ErrorCode::InvalidRequest,
                "Choose an agent or model for the next turn, not while steering the current reply",
            )
            .into());
        }
        if selected {
            self.validate_agent_choice(r, task, &choice)?;
        }
        Ok(choice)
    }

    pub(crate) async fn admit(&self, caller: &Caller, envelope: CommandEnvelope) -> CommandReceipt {
        self.admit_as(caller, envelope, RunStarter::Ophio).await
    }

    pub(crate) async fn admit_as(
        &self,
        caller: &Caller,
        envelope: CommandEnvelope,
        started_by: RunStarter,
    ) -> CommandReceipt {
        self.admit_with_context(
            caller,
            envelope,
            self.inner.clock.now(),
            None,
            AdmissionContext {
                started_by,
                ..Default::default()
            },
        )
        .await
    }

    /// Recheck a queued delivery as part of admitting its automatic turn.
    pub(crate) async fn admit_with_followup(
        &self,
        caller: &Caller,
        envelope: CommandEnvelope,
        received: protocol::time::Timestamp,
        refusal: Option<ProtocolError>,
        followup: Option<&crate::followups::Followup>,
    ) -> CommandReceipt {
        self.admit_with_context(
            caller,
            envelope,
            received,
            refusal,
            AdmissionContext {
                followup,
                ..Default::default()
            },
        )
        .await
    }

    /// Recheck a queued delivery or keep Run all membership in the same
    /// transaction that admits its turn.
    pub(crate) async fn admit_with_context(
        &self,
        caller: &Caller,
        envelope: CommandEnvelope,
        received: protocol::time::Timestamp,
        refusal: Option<ProtocolError>,
        context: AdmissionContext<'_>,
    ) -> CommandReceipt {
        let AdmissionContext {
            mut started_by,
            followup,
            issue_run,
            scheduled,
            ask_helper_for,
        } = context;
        if caller.principal == Principal::System && started_by == RunStarter::Person {
            started_by = RunStarter::Ophio;
        }
        // Every device is shown the names the computer made of the files,
        // never what the sending phone called them.
        let mut envelope = envelope;
        if let Command::CreateTask {
            bundle: Some(bundle),
            ..
        }
        | Command::LiveTurn {
            bundle: Some(bundle),
            ..
        }
        | Command::SendMessage {
            bundle: Some(bundle),
            ..
        }
        | Command::ResumeTask {
            bundle: Some(bundle),
            ..
        }
        | Command::QueueContinuation {
            bundle: Some(bundle),
            ..
        } = &mut envelope.body
        {
            crate::attached::clean_names(bundle);
        }
        let id = envelope.command_id;
        // Set on this computer's clock as the command arrives, whatever the
        // sender's clock says, when the sender gives a time to live.
        let deadline = envelope.deadline(received);
        let reject = |e| CommandReceipt {
            command_id: id,
            status: ReceiptStatus::Rejected,
            seq: None,
            result: None,
            error: Some(e),
        };
        if *self.inner.shutdown.borrow() {
            return reject(error(
                ErrorCode::TemporarilyUnavailable,
                "Øphio is shutting down on the computer",
            ));
        }
        // Check identity before returning a deduplicated receipt: command ids
        // are not bearer capabilities and may not reveal another caller's work.
        let caller = match self.authorize(caller, |g| domain::grants::command(g, &envelope.body)) {
            Ok(c) => c,
            Err(e) => return reject(e),
        };
        // Transport backpressure can also record a rejection without
        // attempting admission. Leave that path and its dedupe unchanged.
        if refusal.is_none()
            && matches!(envelope.body, Command::LiveTurn { .. })
            && (started_by != RunStarter::Person || !self.is_from_person(id))
        {
            return reject(error(
                ErrorCode::PermissionDenied,
                "Only a person using Ophio can send a Live question.",
            ));
        }
        if refusal.is_none()
            && matches!(envelope.body, Command::CreateProject { .. })
            && (started_by != RunStarter::Person
                || !matches!(
                    caller.principal,
                    Principal::Device { .. } | Principal::LocalOwner
                ))
        {
            return reject(error(
                ErrorCode::PermissionDenied,
                "Only a person using Ophio can create a project folder.",
            ));
        }
        if refusal.is_none()
            && matches!(envelope.body, Command::ReplyToScheduledRun { .. })
            && (started_by != RunStarter::Person
                || !matches!(
                    caller.principal,
                    Principal::Device { .. } | Principal::LocalOwner
                ))
        {
            return reject(error(
                ErrorCode::PermissionDenied,
                "Only a person using Ophio can reply to a scheduled run.",
            ));
        }
        if refusal.is_none()
            && matches!(envelope.body, Command::ApproveCleanup { .. })
            && (started_by != RunStarter::Person
                || !matches!(
                    caller.principal,
                    Principal::Device { .. } | Principal::LocalOwner
                ))
        {
            return reject(error(
                ErrorCode::PermissionDenied,
                "Only a person using Ophio can approve Clean-up removals.",
            ));
        }
        if refusal.is_none()
            && matches!(envelope.body, Command::AnswerStarPrompt { .. })
            && (started_by != RunStarter::Person || !crate::star_prompt::person(caller.principal))
        {
            return reject(error(
                ErrorCode::PermissionDenied,
                "Only a person using Ophio can answer the star prompt.",
            ));
        }
        if refusal.is_none()
            && matches!(
                envelope.body,
                Command::Github {
                    action: protocol::github::GithubAction::StarOphio,
                }
            )
            && (started_by != RunStarter::Person || !crate::star_prompt::person(caller.principal))
        {
            return reject(error(
                ErrorCode::PermissionDenied,
                "Only a person using Ophio can star Ophio on GitHub.",
            ));
        }
        match self.duplicate(&caller, &envelope) {
            Ok(Some(r)) => return r,
            Err(e) => return reject(e),
            Ok(None) => {}
        }
        if let Some(error) = refusal {
            return self.record_rejection(&caller, envelope, error);
        }
        if deadline.is_some_and(|t| t <= self.inner.clock.now()) {
            return self.record_rejection(
                &caller,
                envelope,
                error(
                    ErrorCode::Expired,
                    "This took too long to reach the computer, so it wasn’t done. Try again",
                ),
            );
        }
        let mut prepared = match self.prepare(&caller, &envelope, started_by).await {
            Ok(p) => p,
            Err(e) => {
                let resume = matches!(envelope.body, Command::ResumeTask { .. });
                let receipt = self.record_rejection(&caller, envelope, e);
                if resume {
                    self.progress_queues();
                }
                return receipt;
            }
        };
        let mut _checking_reservation = None;
        // Continuing a checking task means stopping its checks first, never
        // starting another writer while the old check processes still exist.
        if let Command::ResumeTask { task_id, .. } = &envelope.body {
            // A retry of the request still stopping the checks is not
            // another request: recording it as refused would take its
            // command id before the request it repeats is admitted.
            let mut retried = false;
            let checking = self.read(|r| {
                let task: Task = r.require("task", task_id)?;
                if task.checking.is_some() {
                    domain::revision(envelope.expected_revision, task.revision)?;
                    let run_id = task.current_run.ok_or_else(|| error(ErrorCode::Conflict, "This checking task has no run to continue."))?;
                    let mut claims = self.inner.checking_continuations.lock().map_err(crate::internal)?;
                    if let Some(claim) = claims.get(&task.project_id) {
                        retried = claim.command_id == id;
                        return Err(error(ErrorCode::Conflict, "This checking task is already being continued. Wait for that request to finish.").into());
                    }
                    claims.insert(task.project_id, CheckingContinuation { run_id, command_id: id });
                    return Ok(Some((run_id, CheckingContinuationGuard { hub: self.clone(), project_id: task.project_id, command_id: id })));
                }
                Ok(None)
            });
            match checking {
                Ok(Some((stopped_run, guard))) => {
                    _checking_reservation = Some(guard);
                    if let Err(e) = self.stop_task_checks(*task_id).await {
                        return self.record_rejection(&caller, envelope, e);
                    }
                    match self.read(|r| r.require::<Task>("task", task_id)) {
                        Ok(task) if task.current_run == Some(stopped_run) => {
                            prepared.checking_resume = Some((stopped_run, task.revision));
                        }
                        Ok(_) => return self.record_rejection(&caller, envelope, error(ErrorCode::Conflict, "This task started another run while its checks were stopping. Open it again before continuing.")),
                        Err(e) => return self.record_rejection(&caller, envelope, e),
                    }
                }
                Ok(None) => {}
                Err(e) if retried => return reject(e),
                Err(e) => return self.record_rejection(&caller, envelope, e),
            }
        }
        if let Command::ReconcileTask { task_id, .. } = &envelope.body {
            let valid = self.read(|r| {
                let task: Task = r.require("task", task_id)?;
                domain::revision(envelope.expected_revision, task.revision)?;
                Ok(task.checking.is_some() && task.state == TaskState::ReconciliationRequired)
            });
            match valid {
                Ok(true) => {
                    if let Err(e) = self.reconcile_check_jobs(*task_id).await {
                        return self.record_rejection(&caller, envelope, e);
                    }
                }
                Ok(false) => {}
                Err(e) => return self.record_rejection(&caller, envelope, e),
            }
        }
        if let Command::ChecksStopJob {
            job_id,
            confirmed_stopped: true,
        } = &envelope.body
            && let Err(e) = self.prepare_check_job_resolution(*job_id).await
        {
            return self.record_rejection(&caller, envelope, e);
        }
        // A one-off's folder is made before admission; one no task came to
        // use, because admission failed or another copy of the command won,
        // is removed again.
        let one_off = prepared.one_off.clone();
        let mut kept = false;
        let mut retired_video = None;
        let now = self.inner.clock.now();
        let result = self.write(|tx| {
            let caller = Self::current_caller(&tx.read(), &caller)?;
            if !domain::grants::command(&caller.grants, &envelope.body) {
                return Err(error(ErrorCode::PermissionDenied, "Grant was revoked").into());
            }
            if let Some(existing) = tx.read().command(id)? {
                return Ok((dedupe(&tx.read(), existing, &caller, &envelope)?, false));
            }
            if deadline.is_some_and(|expires| now >= expires) {
                return Err(error(
                    ErrorCode::Expired,
                    "This took too long to reach the computer, so it wasn’t done. Try again",
                )
                .into());
            }
            if let Some(schedule) = scheduled {
                crate::schedules::require_firing(
                    &tx.read(),
                    schedule,
                    id,
                    &caller,
                    self.inner.clock.now(),
                    self.schedule_zone(),
                )?;
            }
            if let Some(f) = followup {
                f.require_current(&tx.read())?;
                if f.kind.waits() && matches!(envelope.body, Command::ResumeTask { .. }) {
                    let task: Task = tx.read().require("task", f.task_id)?;
                    let goal = f.kind == crate::followups::FollowupKind::Goal;
                    if goal && !crate::goal::active(&task) {
                        return Err(error(ErrorCode::Expired, "The goal has ended").into());
                    }
                    if crate::followups::waiting_for(&tx.read(), &task, f)?
                        || (goal && crate::goal::check_waits(&tx.read(), &task)?)
                    {
                        // A writer or queued turn may have arrived after the
                        // guard's read. Even a read-only wake waits its turn.
                        return Err(error(
                            ErrorCode::Conflict,
                            "The wake is waiting for its next safe turn",
                        )
                        .into());
                    }
                    crate::wake_retry::sent(tx, &task, f)?;
                }
            }
            let (immediate, pending) = self.apply(tx, &caller, &envelope, prepared, started_by)?;
            if matches!(envelope.body, Command::RetryFeedbackVideo { .. }) {
                retired_video = tx.emitted().iter().find_map(|e| match &e.event {
                    Event::TransferUpserted { transfer }
                        if transfer.state == transfer::TransferState::Cancelled =>
                    {
                        Some(transfer.transfer_id)
                    }
                    _ => None,
                });
            }
            if let Some(admission) = &issue_run {
                let Some(CommandResult::TaskCreated { task_id, .. }) = immediate.as_ref() else {
                    return Err(error(ErrorCode::Internal, "Run all did not create a task").into());
                };
                admission.keep(tx, *task_id)?;
            }
            if let Some(link) = &ask_helper_for {
                let Some(CommandResult::TaskCreated { task_id, .. }) = immediate.as_ref() else {
                    return Err(error(ErrorCode::Internal, "Ask did not create a task").into());
                };
                // The helper may launch as soon as this transaction commits,
                // so who asked it is saved in the same transaction.
                crate::asking::inherit_schedule_hold(tx, link.caller, *task_id)?;
                link.keep(tx, *task_id, self.inner.clock.now())?;
            }
            kept = true;
            let seq = tx.emit(Event::CommandProgress {
                result: None,
                error: None,
                command_id: id,
                stage: CommandStage::HostAccepted,
                detail: None,
            })?;
            let receipt = CommandReceipt {
                command_id: id,
                status: ReceiptStatus::Accepted,
                seq: Some(seq),
                result: immediate,
                error: None,
            };
            tx.command(&store::StoredCommand {
                result: None,
                error: None,
                envelope: retained_envelope(&tx.read(), &envelope)?,
                principal: caller.principal,
                receipt: receipt.clone(),
                stage: if pending {
                    CommandStage::HostAccepted
                } else {
                    CommandStage::Observed
                },
                pending,
            })?;
            if !pending {
                tx.emit(Event::CommandProgress {
                    command_id: id,
                    stage: CommandStage::Observed,
                    result: receipt.result.clone(),
                    error: None,
                    detail: None,
                })?;
            }
            Ok((receipt, pending))
        });
        let result = match result {
            Err(e) if kept => self.admitted_after_all(id).await.ok_or(e),
            result => result,
        };
        if let Some(folder) = one_off
            && (result.is_err() || !kept)
        {
            let _ = std::fs::remove_dir(folder);
        }
        match result {
            Ok((receipt, pending)) => {
                if let Some(id) = retired_video {
                    self.remove_retired_stage(id).await;
                }
                if kept && matches!(envelope.body, Command::SubmitReport { .. }) {
                    self.clear_carried_crashes();
                }
                if kept
                    && matches!(envelope.body, Command::WithdrawReport { .. })
                    && let Ok(mut db) = self.inner.db.lock()
                    && let Err(e) = db.forget_report_bytes()
                {
                    tracing::error!(error = %e, "Report storage cleanup failed");
                }
                if kept
                    && matches!(
                        envelope.body,
                        Command::SetReportVerdict { .. } | Command::LookIntoReport { .. }
                    )
                {
                    self.inner.reports.inbox_wake.notify_one();
                }
                // The copies follow the setting in the background.
                if kept {
                    match envelope.body {
                        Command::SetAgentUpdates { .. } | Command::SetAgentUpdateMode { .. } => {
                            self.update_agents()
                        }
                        Command::CheckAgentUpdates {} => {
                            self.request_agent_updates(crate::agent_updates::Request::Check)
                        }
                        Command::UpdateAgent { harness } => self
                            .request_agent_updates(crate::agent_updates::Request::Update(harness)),
                        _ => {}
                    }
                }
                // Turned on, the check asks soon.
                if kept && matches!(envelope.body, Command::SetReleaseCheck { .. }) {
                    self.release_check_changed();
                }
                // A project's agent files are looked for when next listed.
                if kept
                    && matches!(
                        envelope.body,
                        Command::AddProject { .. }
                            | Command::RemoveProject { .. }
                            | Command::DeleteOneOff { .. }
                            | Command::PromoteOneOff { .. }
                    )
                {
                    self.forget_agent_files();
                }
                // What the person did on a checklist goes to its agent now.
                if kept
                    && matches!(
                        envelope.body,
                        Command::ChecklistTick { .. }
                            | Command::ChecklistAnswer { .. }
                            | Command::ChecklistAsk { .. }
                    )
                {
                    self.wake_guard();
                }
                // A local review's verifier starts, or what it wrote is
                // looked at, once the person has said how its run ended.
                if kept && let Command::ReconcileTask { task_id, .. } = &envelope.body {
                    self.reconciled_locally(*task_id);
                    // A goal goes on from the person's word on how its turn
                    // ended: a check, or on hold if it didn't finish.
                    let run = self
                        .read(|r| Ok(r.get::<Task>("task", task_id)?.and_then(|t| t.current_run)));
                    if let Ok(Some(run)) = run
                        && let Err(e) = self.goal_turn_reconciled(run)
                    {
                        tracing::warn!(code = ?e.code, "acting on a checked goal turn's end failed");
                    }
                }
                if kept
                    && let Command::ChecksStopJob {
                        job_id,
                        confirmed_stopped: true,
                    } = &envelope.body
                    && matches!(receipt.result.as_ref(), Some(CommandResult::CheckJob { job }) if job.state == protocol::checks::CheckJobState::Finished)
                    && let Err(e) = self.check_job_ended(*job_id)
                {
                    tracing::error!(code = ?e.code, "Finishing a person-resolved check job will be retried during recovery");
                }
                // What waited behind the task taken out, or moved, may start now.
                if kept
                    && matches!(
                        envelope.body,
                        Command::ArchiveTask { .. }
                            | Command::QueueRemove { .. }
                            | Command::QueueMove { .. }
                            | Command::QueueSetDependencies { .. }
                            | Command::RemoveProject { .. }
                            | Command::DeleteOneOff { .. }
                    )
                {
                    self.progress_queues();
                }
                if pending {
                    let hub = self.clone();
                    let caller = caller.clone();
                    let receipt = receipt.clone();
                    self.spawn(async move {
                        hub.execute(caller, envelope, deadline, receipt).await;
                    });
                }
                receipt
            }
            Err(e) => {
                // A scheduled firing can retry this exact command after the
                // cleanup claim ends, without persisting a rejection that
                // would replace its eventual admission on replay.
                if scheduled.is_some() && crate::health_facts::actions::location_busy(&e) {
                    return reject(e);
                }
                // An Allow whose card no longer says what it would do: the
                // card is withdrawn rather than left there unusable.
                if e.message == crate::more_access::ACCESS_CHANGED
                    && let Command::ResolveApproval { approval_id, .. } = &envelope.body
                {
                    self.withdraw_if_changed(*approval_id).await;
                }
                let resume = matches!(envelope.body, Command::ResumeTask { .. });
                let receipt = self.record_rejection(&caller, envelope, e);
                if resume {
                    self.progress_queues();
                }
                receipt
            }
        }
    }
    fn duplicate(
        &self,
        caller: &Caller,
        envelope: &CommandEnvelope,
    ) -> Result<Option<CommandReceipt>, ProtocolError> {
        let found = self.read(|r| {
            r.command(envelope.command_id)?
                .map(|c| dedupe(r, c, caller, envelope).map_err(store::Error::from))
                .transpose()
        })?;
        // The first copy may still be waiting for the disk.
        if found.is_some() {
            self.all_kept()?;
        }
        Ok(found)
    }
    /// A command whose write failed at its last step, the disk. Everyone sees
    /// it admitted, so it is, but it starts and its sender hears of it only
    /// once it is kept. `None` says it was never recorded.
    async fn admitted_after_all(&self, id: CommandId) -> Option<(CommandReceipt, bool)> {
        let command = self.read(|r| r.command(id)).ok().flatten()?;
        let mut shutdown = self.inner.shutdown.subscribe();
        while self.all_kept().is_err() {
            tokio::select! {
                // The next start marks it for review.
                _ = shutdown.wait_for(|stopping| *stopping) => return None,
                () = tokio::time::sleep(std::time::Duration::from_secs(1)) => {}
            }
        }
        Some((command.receipt, command.pending))
    }
    fn record_rejection(
        &self,
        caller: &Caller,
        envelope: CommandEnvelope,
        e: ProtocolError,
    ) -> CommandReceipt {
        let receipt = CommandReceipt {
            command_id: envelope.command_id,
            status: ReceiptStatus::Rejected,
            seq: None,
            result: None,
            error: Some(e),
        };
        self.write(|tx| {
            if let Some(existing) = tx.read().command(envelope.command_id)? {
                return Ok(dedupe(&tx.read(), existing, caller, &envelope)?);
            }
            tx.command(&store::StoredCommand {
                result: None,
                error: None,
                envelope: retained_envelope(&tx.read(), &envelope)?,
                principal: caller.principal,
                receipt: receipt.clone(),
                stage: CommandStage::Failed,
                pending: false,
            })?;
            Ok(receipt.clone())
        })
        .unwrap_or(receipt)
    }
    async fn prepare(
        &self,
        caller: &Caller,
        envelope: &CommandEnvelope,
        started_by: RunStarter,
    ) -> Result<Prepared, ProtocolError> {
        let mut result = Prepared::default();
        if matches!(
            envelope.body,
            Command::SetDeviceGrants { expected: None, .. }
        ) {
            return Err(error(
                ErrorCode::IncompatibleVersion,
                "Update the app before changing device permissions; this request is missing the current permissions",
            )
            .with_update(Some(protocol::UpdateNeeded::App)));
        }
        // Counted, never copied: a command can carry a password.
        let mut size = Counted(0);
        serde_json::to_writer(&mut size, envelope).map_err(crate::internal)?;
        if size.0 > 4 * 1024 * 1024 {
            return Err(error(ErrorCode::LimitExceeded, "Command is too large"));
        }
        if let Command::CreateTask {
            project_id,
            harness,
            kind,
            conversation,
            continue_outside: Some(outside),
            origin,
            from_chat,
            place,
            start,
            branch,
            github,
            mission,
            target_id,
            review,
            ..
        } = &envelope.body
        {
            // A handoff is a new, ordinary chat: no alternate working folder,
            // start template, suggested work, or inherited task settings.
            crate::outside::validate_session(outside.harness, &outside.native_session)?;
            if !matches!(harness, HarnessKind::ClaudeCode | HarnessKind::Codex) {
                return Err(error(
                    ErrorCode::Unsupported,
                    "Only Claude Code and Codex can continue an outside conversation. Antigravity and other agents aren’t supported.",
                ));
            }
            if *harness != outside.harness {
                return Err(error(
                    ErrorCode::InvalidRequest,
                    "Continue this conversation with the same agent that started it.",
                ));
            }
            if *conversation != Some(true) || *kind != TaskKind::Coding {
                return Err(error(
                    ErrorCode::InvalidRequest,
                    "An outside conversation can only be continued as a new chat.",
                ));
            }
            if origin.is_some()
                || from_chat.is_some()
                || place.is_some()
                || start.is_some()
                || branch.is_some()
                || github.is_some()
                || mission.is_some()
                || target_id.is_some()
                || review.is_some()
            {
                return Err(error(
                    ErrorCode::InvalidRequest,
                    "Continue this conversation as a plain chat in its original folder, without a separate task or branch.",
                ));
            }
            let project: Project = self.read(|r| r.require("project", *project_id))?;
            let continued = self.prepare_outside(&project, outside).await?;
            result.outside = Some((project.host_path, continued));
        }
        match &envelope.body {
            Command::ReplyToScheduledRun {
                task_id,
                run_id,
                text,
            } => {
                let text = crate::scheduled_reply::validate_text(text)?;
                let (task, run) =
                    self.read(|r| crate::scheduled_reply::source(r, *task_id, *run_id))?;
                let sandboxes = self
                    .inner
                    .sandboxes
                    .as_ref()
                    .ok_or_else(|| unsupported("Read-only access for this chat"))?;
                domain::availability(&sandboxes.availability())?;
                let command = crate::scheduled_reply::chat(&task, &run, text);
                let mut expanded = envelope.clone();
                expanded.body = command.clone();
                let prepared = Box::pin(self.prepare(caller, &expanded, started_by)).await?;
                result.scheduled_reply_task = Some((command, Box::new(prepared)));
            }
            Command::ChecksAsk {
                project_id,
                check_id,
                request,
            } => {
                store::checks::normalize_checks_request(request)?;
                let (empty, contextual) = self.read(|r| {
                    let approved = r
                        .project_checks(*project_id)?
                        .unwrap_or_else(|| store::checks::empty_checks(*project_id));
                    let contextual = if let Some(check_id) = check_id {
                        let check = approved
                            .checks
                            .iter()
                            .find(|check| check.check_id == *check_id)
                            .ok_or_else(|| {
                                error(ErrorCode::NotFound, "That check is no longer available.")
                            })?;
                        format!(
                            "Selected check: {} ({})\n\nPerson's request:\n{}",
                            check.name, check.check_id, request
                        )
                    } else {
                        request.clone()
                    };
                    Ok((approved.checks.is_empty(), contextual))
                })?;
                result.checks_request = store::checks::normalize_checks_request(&contextual)?;
                let command = self
                    .prepare_checks_task(*project_id, &contextual, empty)
                    .await?;
                let mut expanded = envelope.clone();
                expanded.body = command.clone();
                let prepared = Box::pin(self.prepare(caller, &expanded, started_by)).await?;
                result.checks_task = Some((command, Box::new(prepared)));
            }
            Command::AddProject { host_path, .. } => {
                let path = (tokio::fs::canonicalize(host_path).await)
                    .map(ports::library::plain)
                    .map_err(|_| {
                        error(
                            ErrorCode::PathNotAllowed,
                            "Project directory is unavailable",
                        )
                    })?;
                if !tokio::fs::metadata(&path)
                    .await
                    .map_err(crate::internal)?
                    .is_dir()
                {
                    return Err(error(
                        ErrorCode::InvalidRequest,
                        "Project path must be a directory",
                    ));
                }
                self.project_folder(&path)?;
                result.vcs = vcs_info(&path).await;
                result.project_path = Some(path);
            }
            Command::DeleteOneOff { project_id } => {
                result.delete_folder = self.one_off_to_delete(*project_id).await?;
            }
            Command::StartReportTask {
                report_id,
                project_id,
            } => {
                result.report_task = Some(
                    self.prepare_report_task(caller, *report_id, *project_id, started_by)
                        .await?,
                );
            }
            Command::CreateDownload { source, .. } => {
                result.download = Some(self.prepare_download(caller, source).await?)
            }
            Command::ChecklistDeliver { project_id, sha256 } => {
                result.delivered = Some(self.deliver_checklist_file(*project_id, sha256).await?)
            }
            Command::SetDisabledInOphio {
                kind,
                host_path,
                disabled: true,
            } => result.disable = Some(self.disable_target(*kind, host_path).await?),
            Command::CreateTask {
                harness,
                kind,
                mode,
                target_id,
                bundle,
                conversation,
                access,
                github,
                goal,
                prompt,
                placement,
                ..
            } => {
                if *goal {
                    if *conversation != Some(true) || github.is_some() || *kind != TaskKind::Coding
                    {
                        return Err(error(
                            ErrorCode::InvalidRequest,
                            "Only a new conversation can work toward a goal",
                        ));
                    }
                    if prompt.trim().is_empty() {
                        return Err(error(ErrorCode::InvalidRequest, "A goal needs words"));
                    }
                    if !matches!(placement, protocol::command::TaskPlacement::StartNow) {
                        return Err(error(ErrorCode::InvalidRequest, "A goal starts at once"));
                    }
                    // The agent says it is done through Ophio's tools.
                    if self.inner.bridge.is_none() {
                        return Err(unsupported("Goals"));
                    }
                }
                // An agent a conversation asks only reads, and is held to
                // what the conversation reaches. A source review may inherit
                // the same read-only grant while keeping its GitHub Plan mode.
                let restricted_review = github.as_deref().is_some_and(|link| {
                    matches!(link, protocol::github::GithubLink::Find { .. }) && !link.uses_it()
                }) && access.as_ref().is_some_and(|a| !a.writes());
                if access.is_some()
                    && *conversation != Some(true)
                    && *mode != Some(TaskMode::Ask)
                    && !restricted_review
                {
                    return Err(error(
                        ErrorCode::InvalidRequest,
                        "Only a conversation is held to chosen folders; a task follows its mode",
                    ));
                }
                if *kind == TaskKind::ComputerUse && mode.unwrap_or_default() != TaskMode::Work {
                    return Err(error(
                        ErrorCode::InvalidRequest,
                        "Computer-use tasks require Work mode",
                    ));
                }
                if *conversation == Some(true) && *kind != TaskKind::Coding {
                    return Err(error(
                        ErrorCode::InvalidRequest,
                        "A conversation is with a coding agent, not computer use",
                    ));
                }
                if !self.inner.harnesses.iter().any(|a| a.kind() == *harness) {
                    return Err(unsupported("Selected harness"));
                }
                let catalog: Vec<protocol::capability::HarnessInfo> =
                    self.read(|r| Ok(r.get("meta", crate::CATALOG)?.unwrap_or_default()))?;
                let info = catalog
                    .iter()
                    .find(|info| info.kind == *harness)
                    .ok_or_else(|| unsupported("Selected harness readiness"))?;
                domain::availability(&info.capabilities.start_run)?;
                domain::task_mode(info, mode.unwrap_or_default())?;
                if let protocol::capability::AccountReadiness::SignedOut { remedy } = &info.account
                {
                    // It may have been signed in since the last check: the
                    // next try then goes ahead, and the notice clears.
                    self.check_sign_ins_soon();
                    return Err(error(
                        ErrorCode::AccountNotReady,
                        signed_out_message(
                            info.kind,
                            &info.display_name,
                            remedy,
                            self.inner.accounts.is_some(),
                        ),
                    ));
                }
                if *kind == TaskKind::ComputerUse
                    && !info.capabilities.computer_use_delegation.is_available()
                {
                    return Err(unsupported(
                        "Native computer-use delegation for the selected harness",
                    ));
                }
                if *kind == TaskKind::ComputerUse
                    && (target_id.is_none()
                        || self.desktop_option().is_none()
                        || self.inner.media.is_none()
                        || self.inner.bridge.is_none())
                {
                    return Err(unsupported("Computer use target and bridge"));
                }
                if bundle.is_some() {
                    self.validate_bundle_for(caller, bundle.as_deref().expect("checked above"))?;
                }
            }
            Command::LiveTurn { .. } => {
                result.computer_turn = crate::live_turn::Live::request(caller, envelope, None)?
                    .prepare(self)
                    .await?;
            }
            Command::SendMessage {
                task_id,
                text,
                bundle,
                delivery,
                harness,
                model,
                effort,
            } => {
                if text.trim().is_empty() && bundle.is_none() {
                    return Err(error(
                        ErrorCode::InvalidRequest,
                        "A message requires text or an annotation",
                    ));
                }
                let task = self.read(|r| {
                    let task: Task = r.require("task", task_id)?;
                    self.message_choice(r, &task, *delivery, *harness, model, effort)?;
                    Ok(task)
                })?;
                if task.kind == TaskKind::ComputerUse
                    && *delivery == MessageDelivery::Steer
                    && let Some(run) = task.current_run
                {
                    result.computer_turn = self
                        .inner
                        .runs
                        .lock()
                        .await
                        .get(&run)
                        .and_then(|control| control.computer_turn())
                        .map(|turn| (run, turn));
                }
                if let Some(bundle) = bundle {
                    self.validate_bundle_for(caller, bundle)?;
                    if bundle.feedback.is_some() {
                        let choice = AgentChoice::selected(&task, *harness, model, effort);
                        self.read(|r| crate::feedback::check_recipient(r, bundle, &choice))?;
                    }
                }
            }
            Command::QueueContinuation {
                bundle: Some(bundle),
                ..
            } => self.validate_bundle_for(caller, bundle)?,
            Command::ResumeTask {
                task_id,
                bundle,
                mode,
                harness,
                model,
                effort,
                carried_plan,
                read_only,
                ..
            } => {
                let task: Task = self.read(|r| r.require("task", task_id))?;
                chat_harness_change(
                    &task,
                    *harness,
                    *read_only || mode.is_some() || carried_plan.is_some(),
                )?;
                if harness.is_some() {
                    let choice = AgentChoice::selected(&task, *harness, model, effort);
                    self.read(|r| self.validate_agent_choice(r, &task, &choice))?;
                }
                let catalog: Vec<protocol::capability::HarnessInfo> =
                    self.read(|r| Ok(r.get("meta", crate::CATALOG)?.unwrap_or_default()))?;
                let info = catalog
                    .iter()
                    .find(|info| info.kind == harness.unwrap_or(task.harness))
                    .ok_or_else(|| unsupported("Selected harness readiness"))?;
                // A question a restart cut off is settled with the write that
                // asks it again, which checks the rest.
                if *read_only && !self.read(|r| crate::cut_off::carryable_question(r, &task))? {
                    self.read(|r| {
                        read_only_turn(r, &task, mode.is_some() || carried_plan.is_some())
                    })?;
                }
                if model.is_some() || effort.is_some() {
                    if *read_only {
                        return Err(error(
                            ErrorCode::InvalidRequest,
                            "A read-only turn keeps the task's model",
                        ));
                    }
                    if model.is_some() {
                        domain::availability(&info.capabilities.model_selection)?;
                    }
                    if effort.is_some() {
                        domain::availability(&info.capabilities.effort_selection)?;
                    }
                    let choice = AgentChoice::selected(&task, *harness, model, effort);
                    domain::model_choice(info, choice.model.as_deref(), choice.effort.as_deref())?;
                }
                domain::task_mode(
                    info,
                    match read_only {
                        true => TaskMode::Ask,
                        false => mode.unwrap_or(task.mode),
                    },
                )?;
                if let Some(bundle) = bundle {
                    self.validate_bundle_for(caller, bundle)?;
                    if bundle.feedback.is_some() {
                        let choice = AgentChoice::selected(&task, *harness, model, effort);
                        self.read(|r| crate::feedback::check_recipient(r, bundle, &choice))?;
                    }
                }
            }
            Command::LibrarySave { .. }
            | Command::LibraryCreate { .. }
            | Command::LibraryRename { .. }
            | Command::LibraryDelete { .. }
            | Command::MakeReusable { .. }
            | Command::LibraryRestore { .. }
            | Command::CreateReusableDraft { .. }
            | Command::LibraryRecoveryDiscard { .. }
                if self.inner.library.is_none() =>
            {
                return Err(unsupported("Library"));
            }
            Command::OpenTerminal { .. } | Command::CloseTerminal { .. }
                if self.inner.terminal.is_none() =>
            {
                return Err(unsupported("Terminal"));
            }
            Command::RequestHumanLease { .. }
            | Command::ReleaseLease { .. }
            | Command::PauseInput { .. }
            | Command::TakeOver { .. }
            | Command::ReturnToAgent { .. }
            | Command::StartPrivateStep { .. }
            | Command::EndPrivateStep { .. }
            | Command::WithdrawObservation { .. }
            | Command::LockDesktop
            | Command::UnlockDesktop { .. }
            | Command::CaptureTarget { .. }
                if self.desktop_option().is_none() =>
            {
                self.desktop()?;
            }
            Command::RegisterPreview { url, .. } => {
                crate::preview::validate(url)?;
            }
            Command::CheckPreview { .. } if self.inner.preview.is_none() => {
                return Err(unsupported("Preview checker"));
            }
            Command::CheckPreview { start: true, .. } if self.inner.terminal.is_none() => {
                return Err(unsupported("Terminal"));
            }
            Command::ApproveChannelLink { link_code }
            | Command::RefuseChannelLink { link_code } => self.check_link_code(link_code)?,
            Command::SetChannelProject { .. } => {
                self.chat_project_settings()?;
            }
            Command::Github { action } => {
                self.github()?;
                if let protocol::github::GithubAction::SetSettings { settings, .. } = action {
                    crate::github::valid_settings(settings)?;
                }
            }
            _ => {}
        }
        if let Command::CreateTask {
            project_id,
            kind,
            harness,
            place,
            github: Some(link),
            ..
        } = &envelope.body
        {
            if place.is_some() {
                return Err(error(
                    ErrorCode::InvalidRequest,
                    "A task on its own isn't in the project's repository, so it can't be linked to GitHub",
                ));
            }
            let catalog: Vec<protocol::capability::HarnessInfo> =
                self.read(|r| Ok(r.get("meta", crate::CATALOG)?.unwrap_or_default()))?;
            let info = catalog.iter().find(|info| info.kind == *harness);
            if matches!(
                link.as_ref(),
                protocol::github::GithubLink::Issue {
                    when_green: Some(protocol::github::WhenGreen::Merge),
                    ..
                }
            ) {
                crate::github::unlocked(caller)?;
            }
            result.github = Some(self.prepare_link(*project_id, *kind, info, link).await?);
        }
        // Last, once nothing else can refuse the task, as it may make a folder.
        if let Command::CreateTask {
            project_id,
            kind,
            start,
            place,
            placement,
            ..
        } = &envelope.body
            && (start.is_some() || place.is_some())
        {
            if *kind != TaskKind::Coding {
                return Err(unsupported(
                    "An agent, skill or one-off for this kind of task",
                ));
            }
            if let Some(protocol::launchers::TaskPlace::OneOff { name, .. }) = place {
                valid_label(name)?;
                if !matches!(placement, TaskPlacement::StartNow) {
                    return Err(error(
                        ErrorCode::InvalidRequest,
                        "A task on its own starts now; it has no Next up to wait in",
                    ));
                }
            }
            let (start, folder) = self
                .prepare_start(*project_id, start.as_deref(), place.as_ref())
                .await?;
            result.start = start;
            result.one_off = folder;
        }
        // A review task is given the project's review rules, read from its
        // default branch, never from what is being reviewed. A conversation
        // is never given them.
        if let Command::CreateTask {
            project_id,
            review: Some(role),
            conversation,
            github,
            ..
        } = &envelope.body
            && *conversation != Some(true)
            // A verifier is given the rules of the review it checks.
            && !(*role == protocol::review::ReviewRole::Verify
                && self.read(|r| verified_review(r, envelope.command_id))?.is_some())
        {
            let folder = match result.one_off.clone() {
                Some(folder) => Some(folder),
                None => (self.read(|r| r.get::<Project>("project", *project_id)))?
                    .map(|p| PathBuf::from(p.host_path)),
            };
            // A check of a pull request, or a finder looking at one,
            // follows the rules of the branch it goes into, for the files
            // it changes.
            use protocol::github::{FindScope, GithubLink};
            let scope = match github.as_deref() {
                Some(
                    GithubLink::Check { number }
                    | GithubLink::Find {
                        scope: FindScope::Pr { number },
                        ..
                    },
                ) => self.pr_scope(*project_id, *number).await,
                _ => None,
            };
            let (base, changed, whole) = match scope {
                Some((base, changed, whole)) => (Some(base), changed, whole),
                None => (None, Vec::new(), true),
            };
            if let Some(folder) = folder {
                // When GitHub listed only some of the files, the rules of
                // the folders it left out would be missed: every folder's
                // apply instead, as for a review of the whole project.
                let applying: &[String] = if whole { &changed } else { &[] };
                let mut rules = crate::review_rules::load(&folder, base.as_deref(), applying).await;
                if !whole {
                    rules.used.ignored_changes |=
                        changed.iter().any(|p| crate::review_rules::is_rule_file(p));
                }
                result.review_rules = Some(rules);
            }
        }
        Ok(result)
    }
    fn apply(
        &self,
        tx: &mut store::Write<'_>,
        caller: &Caller,
        envelope: &CommandEnvelope,
        prepared: Prepared,
        started_by: RunStarter,
    ) -> store::Result<(Option<CommandResult>, bool)> {
        use Command::*;
        let trigger = RunTrigger::new(envelope.command_id, started_by);
        let now = self.inner.clock.now();
        let expected = envelope.expected_revision;
        let mut result = None;
        let mut pending = false;
        // A rename to a longer title makes a task heavier in every first load.
        let mut heavier = false;
        match &envelope.body {
            ApproveCleanup {
                run_id,
                candidate_ids,
            } => {
                crate::health_facts::actions::reserve(
                    tx,
                    *run_id,
                    candidate_ids,
                    envelope.command_id,
                )?;
                pending = true;
            }
            ReplyToScheduledRun {
                task_id, run_id, ..
            } => {
                let read = tx.read();
                let (task, run) = crate::scheduled_reply::source(&read, *task_id, *run_id)?;
                let context = crate::scheduled_reply::context(&read, &task, &run, |text| {
                    self.redacted_after(text)
                })?;
                let (command, task_prepared) = prepared.scheduled_reply_task.ok_or_else(|| {
                    error(
                        ErrorCode::Internal,
                        "The scheduled run's chat was not prepared.",
                    )
                })?;
                let mut expanded = envelope.clone();
                expanded.body = command;
                let result = self.apply(tx, caller, &expanded, *task_prepared, started_by)?;
                let Some(CommandResult::TaskCreated { task_id: chat, .. }) = &result.0 else {
                    return Err(error(
                        ErrorCode::Internal,
                        "The scheduled run's chat was not created.",
                    )
                    .into());
                };
                tx.put(crate::scheduled_reply::CONTEXT, chat, &context)?;
                return Ok(result);
            }
            ChecksAsk { .. } => {
                let contextual_request = prepared.checks_request;
                let (command, task_prepared) = prepared.checks_task.ok_or_else(|| {
                    error(ErrorCode::Internal, "The checks task was not prepared.")
                })?;
                let mut expanded = envelope.clone();
                expanded.body = command;
                let result = self.apply(tx, caller, &expanded, *task_prepared, started_by)?;
                if let Some(CommandResult::TaskCreated { task_id, .. }) = &result.0
                    && let Some(request) = contextual_request
                {
                    tx.put("checks_request", task_id, &request)?;
                }
                return Ok(result);
            }
            ChecksSave { .. }
            | ChecksApplyDraft { .. }
            | ChecksDiscardDraft { .. }
            | ChecksRunNow { .. }
            | ChecksStopJob { .. } => {
                result = Some(self.checks_change(tx, caller, &envelope.body)?);
            }
            ReviewContribution { input } => {
                result = Some(self.review_contribution(tx, caller, input)?);
            }
            PrepareContribution {
                operation_id,
                approval,
                workspace_choice,
            } => {
                let (view, run) = self.prepare_contribution(
                    tx,
                    caller,
                    operation_id,
                    approval,
                    workspace_choice.as_ref(),
                    envelope.command_id,
                )?;
                result = Some(view);
                pending = run;
            }
            SetContributionRoot { root_id } => {
                self.set_contribution_root(tx, caller, *root_id)?;
            }
            CancelContribution { operation_id } => {
                result = Some(self.cancel_contribution(tx, caller, operation_id)?);
            }
            SetVoice { browser, desktop } => {
                self.set_voice_settings(tx, *browser, *desktop, expected)?
            }
            Voice { .. } => pending = true,
            SetAgentUpdates { enabled } => self.set_agent_updates(tx, *enabled, expected)?,
            SetAgentUpdateMode { mode } => self.set_agent_update_mode(tx, *mode, expected)?,
            CheckAgentUpdates {} => self.validate_agent_request(tx, None)?,
            UpdateAgent { harness } => self.validate_agent_request(tx, Some(*harness))?,
            SetReleaseCheck { enabled } => self.set_release_check(tx, *enabled, expected)?,
            SetModelToolRule { rule } => Self::set_model_tool_rule(tx, rule)?,
            SetAgentPreferences { questions } => {
                self.set_agent_preferences(tx, *questions, expected)?
            }
            AnswerStarPrompt { answer } => crate::star_prompt::answer(tx, *answer, now)?,
            SetLaunchDefaults { defaults } => self.set_launch_defaults(tx, defaults, expected)?,
            SetRepeatOffers { on } => self.set_repeat_offers(tx, *on, expected)?,
            SetChatReports { on } => self.set_chat_reports(tx, *on, expected)?,
            SetDisabledInOphio {
                host_path,
                disabled,
                ..
            } => Self::set_disabled(tx, host_path, prepared.disable.filter(|_| *disabled))?,
            ChecklistTick {
                project_id,
                item_id,
                step_id,
                done,
            } => crate::checklist::tick(tx, *project_id, item_id, step_id.as_deref(), *done, now)?,
            ChecklistAnswer {
                project_id,
                item_id,
                answer,
            } => crate::checklist::answer(tx, *project_id, item_id, answer, now)?,
            ChecklistAsk {
                project_id,
                item_id,
                text,
            } => {
                let note_id = envelope.command_id.to_string();
                crate::checklist::ask(tx, *project_id, item_id.as_deref(), text, note_id, now)?
            }
            ChecklistDeliver { .. } => {
                let to = prepared
                    .delivered
                    .ok_or_else(|| error(ErrorCode::Internal, "Delivery missing"))?;
                result = Some(CommandResult::Delivered { to });
            }
            RemoveChecklist { project_id } => crate::checklist::remove(tx, *project_id, now)?,
            SetFileDelivery { delivery } => {
                let home = self.inner.home.as_deref();
                crate::checklist::set_file_delivery(tx, delivery, home, expected)?
            }
            SetNotificationSettings {
                off,
                bundle,
                projects,
                types,
            } => self.set_notification_settings(tx, off, *bundle, projects, *types, expected)?,
            SetScheduleDigestSettings { settings } => {
                if !matches!(
                    caller.principal,
                    Principal::Device { .. } | Principal::LocalOwner
                ) {
                    return Err(error(
                        ErrorCode::PermissionDenied,
                        "Only the person can change the morning digest",
                    )
                    .into());
                }
                if !settings.valid() {
                    return Err(error(
                        ErrorCode::InvalidRequest,
                        "Choose two different times for the morning digest",
                    )
                    .into());
                }
                crate::schedule_digest::set_settings(tx, *settings, now, self.schedule_zone())?;
                self.inner.schedules.notify_one();
                tx.emit(Event::NotificationSettingsChanged {})?;
            }
            MarkScheduleRunOpened { task_id, run_id } => {
                if !matches!(
                    caller.principal,
                    Principal::Device { .. } | Principal::LocalOwner
                ) {
                    return Err(error(
                        ErrorCode::PermissionDenied,
                        "Only the person can mark a scheduled run as read",
                    )
                    .into());
                }
                if !tx
                    .read()
                    .history_run(*run_id)?
                    .is_some_and(|run| run.task_id == *task_id)
                {
                    return Err(error(ErrorCode::NotFound, "Scheduled run not found").into());
                }
                crate::schedule_digest::mark_opened(tx, *task_id, *run_id, now)?;
            }
            SubmitReport { bundle } => self.submit_report(tx, caller, bundle)?,
            AnswerReportQuestion {
                report_id,
                question_id,
                answer,
            } => self.answer_report(tx, caller, *report_id, *question_id, answer)?,
            WithdrawReport { report_id } => self.withdraw_report(tx, caller, *report_id)?,
            SetReportVerdict { report_id, verdict } => {
                self.set_report_verdict(tx, caller, *report_id, verdict)?
            }
            LookIntoReport { report_id } => self.look_into_report(tx, caller, *report_id)?,
            StartReportTask { .. } => {
                let task_id = prepared
                    .report_task
                    .ok_or_else(|| error(ErrorCode::Internal, "The report's task wasn't made"))?;
                result = Some(CommandResult::TaskCreated {
                    task_id,
                    queue_item_id: None,
                });
            }
            SetReportSettings { sending, ring } => {
                self.set_report_settings(tx, *sending, *ring, expected)?
            }
            CreateProject { name } => {
                self.check_new_project(&tx.read(), name)?;
                pending = true;
            }
            AddProject { name, .. } => {
                let path = prepared
                    .project_path
                    .ok_or_else(|| error(ErrorCode::Internal, "Missing canonical project path"))?;
                result = Some(register_project(
                    tx,
                    &path,
                    name.clone(),
                    prepared.vcs,
                    now,
                )?);
            }
            UpdateProjectDefaults {
                project_id,
                harness,
                model,
                effort,
            } => {
                let mut p: Project = tx.read().require("project", project_id)?;
                for label in [model, effort].into_iter().flatten() {
                    valid_label(label)?;
                }
                p.default_harness = *harness;
                p.default_model = model.clone();
                p.default_effort = effort.clone();
                tx.put("project", project_id, &p)?;
                tx.emit(Event::ProjectUpserted { project: p })?;
            }
            SetChatAccessDefault { project_id, access } => {
                let mut p: Project = tx.read().require("project", project_id)?;
                if let Some(access) = access {
                    self.access_reach(&tx.read(), access)?;
                }
                p.chat_access = access
                    .clone()
                    .map(protocol::access::ConversationAccess::normalized)
                    .filter(|value| *value != protocol::access::ConversationAccess::default());
                tx.put("project", project_id, &p)?;
                tx.emit(Event::ProjectUpserted { project: p })?;
            }
            SetAutoStart {
                project_id,
                auto_start,
            } => {
                let mut p: Project = tx.read().require("project", project_id)?;
                if auto_start.is_some_and(|a| !a.valid()) {
                    return Err(error(
                        ErrorCode::InvalidRequest,
                        format!(
                            "Each limit must be from 1 to {}",
                            protocol::work_cards::AutoStart::MAX
                        ),
                    )
                    .into());
                }
                p.auto_start = *auto_start;
                tx.put("project", project_id, &p)?;
                tx.emit(Event::ProjectUpserted { project: p })?;
            }
            PromoteOneOff { project_id } => {
                let mut p: Project = tx.read().require("project", project_id)?;
                if !p.one_off {
                    return Err(error(ErrorCode::Conflict, "This project isn’t a one-off").into());
                }
                p.one_off = false;
                tx.put("project", project_id, &p)?;
                tx.emit(Event::ProjectUpserted { project: p })?;
            }
            RemoveProject { project_id } => {
                let p: Project = tx.read().require("project", project_id)?;
                if p.home {
                    return Err(error(ErrorCode::Conflict, "Home is always there").into());
                }
                self.forget_project(tx, *project_id, "remove the project")?
            }
            DeleteOneOff { project_id } => {
                let p: Project = tx.read().require("project", project_id)?;
                if !p.one_off {
                    return Err(error(ErrorCode::Conflict, "This project isn’t a one-off").into());
                }
                self.forget_project(tx, *project_id, "delete the one-off")?;
                // Its history goes with it, out of every list but Archived.
                for mut task in tx
                    .read()
                    .list::<Task>("task")?
                    .into_iter()
                    .filter(|t| t.project_id == *project_id && t.state != TaskState::Archived)
                {
                    task.state = TaskState::Archived;
                    task.revision += 1;
                    task.updated_at = now;
                    crate::switch_work::let_go(tx, task.task_id)?;
                    tx.put("task", task.task_id, &task)?;
                    tx.emit(Event::TaskUpserted { task })?;
                }
                if let Some(folder) = prepared.delete_folder {
                    if folder != std::path::Path::new(&p.host_path) {
                        return Err(
                            error(ErrorCode::Internal, "The one-off’s folder changed").into()
                        );
                    }
                    tx.put(DELETE_FOLDER, envelope.command_id, &folder)?;
                    pending = true;
                }
            }
            CreateTask {
                project_id,
                kind,
                origin,
                from_chat,
                mode,
                title,
                prompt,
                harness,
                model,
                effort,
                launch_policy,
                branch,
                mission,
                target_id,
                placement,
                bundle,
                start: _,
                place,
                browser,
                conversation,
                continue_outside,
                access,
                agent_chosen,
                github: _,
                review,
                goal,
            } => {
                if from_chat.is_some() && origin.is_some() {
                    return Err(error(
                        ErrorCode::InvalidRequest,
                        "A task cannot be turned from a chat and started from suggested work at the same time.",
                    )
                    .into());
                }
                let chat_history = if let Some(chat_id) = from_chat {
                    let chat: Task = tx.read().require("task", chat_id).map_err(|_| {
                        error(ErrorCode::InvalidRequest, "This chat does not exist.")
                    })?;
                    if !chat.conversation {
                        return Err(error(
                            ErrorCode::InvalidRequest,
                            "This is not a conversation.",
                        )
                        .into());
                    }
                    if chat.project_id != *project_id {
                        return Err(error(
                            ErrorCode::InvalidRequest,
                            "This chat belongs to another project.",
                        )
                        .into());
                    }
                    if chat.state == TaskState::Archived {
                        return Err(
                            error(ErrorCode::InvalidRequest, "This chat is archived.").into()
                        );
                    }
                    if let Some(run_id) = chat.current_run {
                        let run: Run = tx.read().require("run", run_id)?;
                        self.partial_boundary(tx, &run)?;
                    }
                    Some(crate::turned_from_chat::snapshot(&tx.read(), *chat_id)?)
                } else {
                    None
                };
                let mut depends_on = Vec::new();
                if let Some(origin) = origin {
                    if place.is_some() || origin.index >= 64 {
                        return Err(error(
                            ErrorCode::InvalidRequest,
                            "This suggested work cannot be started here.",
                        )
                        .into());
                    }
                    let chat: Task = tx.read().require("task", origin.chat).map_err(|_| {
                        error(ErrorCode::InvalidRequest, "This chat does not exist.")
                    })?;
                    let scheduled =
                        crate::schedules::prompt::is_launch(&tx.read(), chat.task_id, origin.run)?;
                    if !chat.conversation && !scheduled {
                        return Err(error(
                            ErrorCode::InvalidRequest,
                            "This work must come from a chat or a scheduled run.",
                        )
                        .into());
                    }
                    if chat.state == TaskState::Archived {
                        return Err(error(
                            ErrorCode::InvalidRequest,
                            if scheduled {
                                "The scheduled task is archived. Bring it back first, or start the work from Tasks."
                            } else {
                                "This chat is archived. Bring it back first, or start the work from Tasks."
                            },
                        )
                        .into());
                    }
                    let run: Run = tx.read().require("run", origin.run).map_err(|_| {
                        error(ErrorCode::InvalidRequest, "This chat turn does not exist.")
                    })?;
                    if run.task_id != origin.chat {
                        return Err(error(
                            ErrorCode::InvalidRequest,
                            "This turn does not belong to that chat.",
                        )
                        .into());
                    }
                    // The initial scheduled run still needs a separate tap
                    // per card after its task turns into a Chat.
                    if scheduled {
                        if origin.auto
                            || started_by != RunStarter::Person
                            || !matches!(
                                caller.principal,
                                Principal::Device { .. } | Principal::LocalOwner
                            )
                        {
                            return Err(error(
                                ErrorCode::PermissionDenied,
                                crate::work_card_binding::SCHEDULED_TAP,
                            )
                            .into());
                        }
                        if !run.state.is_terminal() {
                            return Err(error(
                                ErrorCode::Conflict,
                                "This scheduled run has not finished yet.",
                            )
                            .into());
                        }
                    }
                    // What starts is what the card showed, worked out again
                    // from the suggestion kept here.
                    let suggestion = (run.outcome.as_ref())
                        .and_then(|o| o.report.as_ref())
                        .and_then(|r| r.new_work.get(origin.index as usize))
                        .ok_or_else(|| {
                            error(ErrorCode::InvalidRequest, crate::work_card_binding::DIFFERS)
                        })?;
                    if scheduled
                        && (suggestion.after.is_some()
                            || origin.after.is_some()
                            || suggestion.all_issues)
                    {
                        return Err(error(
                            ErrorCode::InvalidRequest,
                            crate::work_card_binding::SCHEDULED_BATCH,
                        )
                        .into());
                    }
                    // A schedule is set up in Schedules, never started as a task.
                    if suggestion.schedule.is_some() {
                        return Err(error(
                            ErrorCode::InvalidRequest,
                            crate::chat_schedules::UPDATE_PHONE,
                        )
                        .into());
                    }
                    // Fixing every issue starts from Run all, never as a task.
                    if suggestion.all_issues {
                        return Err(error(
                            ErrorCode::InvalidRequest,
                            crate::work_card_binding::DIFFERS,
                        )
                        .into());
                    }
                    // The project's standing go-ahead never crosses projects.
                    if origin.auto && chat.project_id != *project_id {
                        return Err(error(
                            ErrorCode::PermissionDenied,
                            "Only you can start a suggestion in another project.",
                        )
                        .into());
                    }
                    // Opened in Review, the person saw and could change all of
                    // it, so only the card's own Start is compared.
                    if !origin.reviewed {
                        let projects = tx.read().list::<Project>("project")?;
                        let settings: protocol::github::GithubSettings = tx
                            .read()
                            .get(crate::github::SETTINGS, project_id)?
                            .unwrap_or_default();
                        crate::work_card_binding::check(
                            suggestion,
                            chat.project_id,
                            &projects,
                            settings.workflow.review_with.as_ref(),
                            &envelope.body,
                        )
                        .map_err(|why| error(ErrorCode::InvalidRequest, why))?;
                        if !origin.auto
                            && settings.mode == protocol::github::GithubMode::ThroughMerge
                            && prepared.github.as_ref().is_some_and(|link| {
                                !link.plan
                                    && (!settings.warning_answered
                                        || settings.warned_repo.is_none()
                                        || settings.warned_repo != link.github.repo)
                            })
                        {
                            return Err(error(
                                ErrorCode::Conflict,
                                "This project merges by itself. Confirm that in Review first.",
                            )
                            .into());
                        }
                    }
                    // The project's standing go-ahead adds nothing to a
                    // paused Next up. Check inside admission's transaction:
                    // it may have paused since Ophio decided to start this.
                    // The person's own Start waits there, with its go-ahead
                    // (`enqueue_after`).
                    if let TaskPlacement::Queue {
                        authorization: QueueAuthorization::AutoStart,
                        ..
                    } = placement
                        && origin.auto
                        && tx
                            .read()
                            .get::<QueueView>("queue", project_id)?
                            .is_some_and(|q| q.paused)
                    {
                        return Err(
                            error(ErrorCode::Conflict, crate::work_card_binding::PAUSED).into()
                        );
                    }
                    let key = format!("{}/{}/{}", origin.chat, origin.run, origin.index);
                    // A step put away before it started, because the one
                    // before didn't succeed or the person took it out, may
                    // be started again by hand.
                    if let Some(existing) = tx.read().get::<TaskId>("task_origin", &key)?
                        && (origin.auto
                            || tx.read().get::<Task>("task", existing)?.is_none_or(|t| {
                                t.state != TaskState::Archived || t.current_run.is_some()
                            }))
                    {
                        return Err(error(ErrorCode::Conflict, "This was already started.")
                            .with_detail(serde_json::json!({ "task_id": existing }))
                            .into());
                    }
                    // Started without a tap only by the computer, on the
                    // project's go-ahead, and never by a phone saying so.
                    if origin.auto
                        && tx
                            .read()
                            .get::<bool>(crate::proposals::AUTO_COMMAND, envelope.command_id)?
                            .is_none()
                    {
                        return Err(error(
                            ErrorCode::PermissionDenied,
                            "Only Ophio starts work without asking, and only where the person allowed it.",
                        )
                        .into());
                    }
                    // A tap can add a dependency to an independent suggestion,
                    // never override a required step or change a standing grant.
                    if let Some(after) = origin.after
                        && (after >= origin.index
                            || suggestion.after.is_some()
                            || origin.auto
                            || origin.reviewed
                            || started_by != RunStarter::Person
                            || !matches!(
                                caller.principal,
                                Principal::Device { .. } | Principal::LocalOwner
                            )
                            // Append only: inserting ahead of a prerequisite
                            // could leave both waiting for each other.
                            || !matches!(placement, TaskPlacement::Queue { position: None, .. }))
                    {
                        return Err(error(
                            ErrorCode::InvalidRequest,
                            crate::work_card_binding::DIFFERS,
                        )
                        .into());
                    }
                    if let Some(after) = suggestion.after.or(origin.after) {
                        let before = (run.outcome.as_ref())
                            .and_then(|o| o.report.as_ref())
                            .and_then(|r| r.new_work.get(after as usize))
                            .filter(|w| !w.all_issues && w.schedule.is_none())
                            .ok_or_else(|| {
                                error(ErrorCode::InvalidRequest, crate::work_card_binding::DIFFERS)
                            })?;
                        let follows = crate::proposals::follows(
                            tx,
                            origin,
                            after,
                            &before.title,
                            placement,
                            now,
                        )?;
                        depends_on.extend(follows);
                    }
                }
                let p: Project = match (place, prepared.one_off) {
                    (None, _) => tx.read().require("project", project_id)?,
                    (Some(protocol::launchers::TaskPlace::OneOff { name, .. }), Some(folder)) => {
                        if tx.read().get::<Project>("project", project_id)?.is_some() {
                            return Err(error(
                                ErrorCode::Conflict,
                                "A one-off needs a new project id",
                            )
                            .into());
                        }
                        let project = Project {
                            project_id: *project_id,
                            name: name.trim().to_owned(),
                            host_path: folder.to_string_lossy().into_owned(),
                            default_harness: None,
                            default_model: None,
                            default_effort: None,
                            chat_access: None,
                            auto_start: None,
                            active_writer: None,
                            vcs: None,
                            stage: None,
                            created_at: now,
                            one_off: true,
                            home: false,
                        };
                        add_project(tx, project.clone(), now)?;
                        project
                    }
                    (Some(_), None) => {
                        return Err(error(ErrorCode::Internal, "Missing one-off folder").into());
                    }
                };
                let outside = if let Some(outside) = continue_outside {
                    let (folder, continued) = prepared.outside.ok_or_else(|| {
                        error(
                            ErrorCode::Conflict,
                            "Refresh the outside conversation and try again.",
                        )
                    })?;
                    if folder != p.host_path
                        || tx
                            .read()
                            .has_native_session(outside.harness, &outside.native_session)?
                    {
                        return Err(error(ErrorCode::Conflict, "The folder or owner of this conversation changed. Refresh the list and try again.").into());
                    }
                    Some(continued)
                } else {
                    None
                };
                let mut link = prepared.github;
                let scheduled =
                    crate::schedules::is_scheduled_command(&tx.read(), envelope.command_id)?;
                // Started without asking, it stops at its pull request for
                // the person, even in a project that merges by itself.
                // A scheduled run's is the person's to review, too.
                if (origin.as_ref().is_some_and(|o| o.auto) || scheduled)
                    && let Some(l) = link.as_mut()
                {
                    l.github.when_green = Some(protocol::github::WhenGreen::Leave);
                }
                // And it works only on the new branch Ophio named for it.
                if scheduled && link.is_some() && !branch.as_ref().is_some_and(|b| b.new) {
                    return Err(error(
                        ErrorCode::InvalidRequest,
                        "A scheduled run's pull request needs a new branch of its own",
                    )
                    .into());
                }
                // A pull request taken over is worked on where it is.
                let pr_branch = (link.as_ref())
                    .filter(|l| matches!(l.github.link, protocol::github::GithubLink::Pr { .. }))
                    .and_then(|l| l.branch.clone());
                if let (Some(pr), Some(given)) = (&pr_branch, branch)
                    && pr.name != given.name
                {
                    return Err(error(
                        ErrorCode::InvalidRequest,
                        format!("This pull request's work goes on `{}`", pr.name),
                    )
                    .into());
                }
                let branch = pr_branch
                    .or_else(|| branch.clone())
                    .or_else(|| link.as_ref().and_then(|l| l.branch.clone()));
                if let Some(branch) = &branch {
                    if *kind != TaskKind::Coding {
                        return Err(unsupported("A branch for this kind of task").into());
                    }
                    if !crate::git::branch_name_ok(&branch.name) {
                        return Err(error(
                            ErrorCode::InvalidRequest,
                            "That isn’t a branch name Git accepts",
                        )
                        .into());
                    }
                }
                if *browser == Some(true) && *kind != TaskKind::Coding {
                    return Err(unsupported("The agent browser for this kind of task").into());
                }
                if launch_policy
                    .is_some_and(|policy| *kind != TaskKind::Coding || !policy.supports(*harness))
                {
                    return Err(unsupported("Launch flags for this task and agent").into());
                }
                if mission.as_ref().is_some_and(|m| {
                    m.bounds
                        .iter()
                        .any(|b| b.enforcement == Enforcement::Enforced)
                }) {
                    return Err(unsupported("Native proof of mission-bound enforcement").into());
                }
                if prompt.trim().is_empty() && bundle.is_none() {
                    return Err(error(
                        ErrorCode::InvalidRequest,
                        "A task requires a prompt or annotation",
                    )
                    .into());
                }
                let title = (title.clone())
                    .or_else(|| link.as_ref().and_then(|l| l.title.clone()))
                    .unwrap_or_else(|| prompt.chars().take(80).collect());
                valid_label(&title)?;
                for label in [model, effort].into_iter().flatten() {
                    valid_label(label)?;
                }
                // Read-only work, and work for strangers, begins in Plan.
                let mode = match &link {
                    Some(l) if l.plan => TaskMode::Plan,
                    _ => mode.unwrap_or_default(),
                };
                // The project's own model and effort fill in only for its usual
                // agent, and only when the person didn't choose for themselves.
                let fill = p.default_harness == Some(*harness) && *agent_chosen != Some(true);
                // Typed or sent by the person themselves: not admitted by
                // Ophio or an agent, and not taken from a Chat card, a chat,
                // a GitHub issue or finding, a mission or a review.
                let instructions_from_person = self.is_from_person(envelope.command_id)
                    && caller.principal != Principal::System
                    && origin.is_none()
                    && from_chat.is_none()
                    && link.is_none()
                    && mission.is_none()
                    && review.is_none();
                let mut task = Task {
                    goal: (*goal && *conversation == Some(true))
                        .then(|| Box::new(crate::goal::started(prompt, now))),
                    checking: None,
                    github: link.map(|l| Box::new(l.github)),
                    task_id: TaskId::new(),
                    project_id: *project_id,
                    kind: *kind,
                    origin: origin.clone(),
                    from_chat: *from_chat,
                    instructions_from_person,
                    mode,
                    title,
                    state: TaskState::Accepted,
                    revision: 1,
                    harness: *harness,
                    model: model.clone().or(p.default_model.filter(|_| fill)),
                    effort: effort.clone().or(p.default_effort.filter(|_| fill)),
                    launch_policy: *launch_policy,
                    branch,
                    created_by: caller.principal,
                    created_at: now,
                    updated_at: now,
                    current_run: None,
                    target_id: *target_id,
                    mission: mission.clone().map(Box::new),
                    attention_count: 0,
                    progress: None,
                    status_line: None,
                    wake: None,
                    asked_by: None,
                    report: None,
                    start: None,
                    browser: *kind == TaskKind::Coding && browser.unwrap_or(true),
                    conversation: conversation.unwrap_or(false),
                    continued_from: None,
                    access: (access.clone()).map(protocol::access::ConversationAccess::normalized),
                    access_blocked: None,
                    review: None,
                    notify_done: false,
                    repeat_offer: None,
                };
                // Its part in a review, with the rules it is given. Only the
                // first prompt of each new session carries them.
                if let Some(role) = review.filter(|_| !task.conversation) {
                    // A verifier is given the very rules of the review it
                    // checks; any other review those read for it now.
                    let of = match role {
                        protocol::review::ReviewRole::Verify => {
                            verified_review(&tx.read(), envelope.command_id)?
                        }
                        _ => None,
                    };
                    let (section, used) = match of {
                        Some(of) => {
                            let section: Option<String> =
                                tx.read().get(crate::review_rules::PROMPT, of)?;
                            let reviewed: Option<Task> = tx.read().get("task", of)?;
                            let used = (reviewed.and_then(|t| t.review)).and_then(|r| r.rules);
                            (section, used)
                        }
                        None => {
                            let rules = prepared.review_rules;
                            let section = (rules.as_ref()).map(crate::review_rules::prompt_section);
                            (section, rules.map(|r| r.used))
                        }
                    };
                    if let Some(section) = section.filter(|s| !s.is_empty()) {
                        tx.put(crate::review_rules::PROMPT, task.task_id, &section)?;
                    }
                    task.review = Some(Box::new(protocol::review::TaskReview {
                        role,
                        rules: used,
                        of_task: None,
                        verified_by: None,
                        findings: Vec::new(),
                        not_run: Vec::new(),
                    }));
                }
                if let Some(start) = prepared.start {
                    // Every run of the task starts from this, as it was read now.
                    tx.put("task_start", task.task_id, &start.run)?;
                    task.start = Some(start.shown);
                }
                let catalog: Vec<protocol::capability::HarnessInfo> =
                    tx.read().get("meta", crate::CATALOG)?.unwrap_or_default();
                if let Some(h) = catalog.iter().find(|h| h.kind == task.harness) {
                    domain::model_choice(h, task.model.as_deref(), task.effort.as_deref())?;
                }
                // A check of a pull request, the watcher's or the person's,
                // holds its merge and decides it from now, even waiting in
                // Next up.
                crate::github_watch::asked_to_check(tx, &task, None, now)?;
                crate::github::tried_again(tx, &task, now)?;
                crate::pr_notices::taken_up(tx, &task, now)?;
                tx.put("prompt", task.task_id, &(prompt.clone(), bundle.clone()))?;
                if let Some(outside) = &outside {
                    tx.put(crate::outside::PENDING, task.task_id, outside)?;
                }
                let mut queue_item_id = None;
                match placement {
                    TaskPlacement::StartNow => {
                        self.new_run(tx, &mut task, trigger, None, None, false)?;
                        pending = true;
                        // A finder started now whose fixes start by themselves
                        // resumes a paused Next up, where they would otherwise
                        // wait unseen. Its review says so.
                        let finds = (task.github.as_ref()).and_then(|g| match g.link {
                            protocol::github::GithubLink::Find { fix_findings, .. } => {
                                Some(fix_findings)
                            }
                            _ => None,
                        });
                        if let Some(chosen) = finds
                            && crate::github::fixes_by_itself(&tx.read(), *project_id, chosen)?
                        {
                            let mut q: QueueView = tx.read().require("queue", project_id)?;
                            if q.paused {
                                q.paused = false;
                                q.pause_reason = None;
                                crate::runs::bump_queue_revision(tx, &mut q)?;
                                tx.put("queue", project_id, &q)?;
                                crate::runs::sync_queue_attention(tx, &q, now)?;
                                tx.emit(Event::QueueChanged { queue: q })?;
                            }
                        }
                    }
                    TaskPlacement::Queue {
                        position,
                        authorization,
                    } => {
                        let position = crate::schedules::queue_position(
                            &tx.read(),
                            envelope.command_id,
                            *project_id,
                            caller,
                            *position,
                        )?;
                        pending = *authorization == QueueAuthorization::AutoStart;
                        queue_item_id = Some(self.enqueue_after(
                            tx,
                            caller,
                            &task,
                            (position, *authorization),
                            QueuedRequest {
                                prompt: prompt.clone(),
                                bundle: bundle.clone(),
                            },
                            std::mem::take(&mut depends_on),
                        )?);
                    }
                }
                if let Some(reviewed) = bundle.as_deref() {
                    crate::results::link_bundle(tx, task.task_id, task.current_run, reviewed)?;
                }
                crate::report_task::made(tx, envelope.command_id, &mut task)?;
                if let Some(history) = chat_history {
                    tx.put(crate::turned_from_chat::SNAPSHOT, task.task_id, &history)?;
                }
                // A task the person keeps asking for offers, on its
                // Receipt, to repeat it on a schedule.
                task.repeat_offer = self.task_repeat_offer(tx, &task, prompt)?.map(Box::new);
                tx.put("task", task.task_id, &task)?;
                // A chat the person starts with their own message is theirs,
                // now or when it starts from Next up.
                if self.is_from_person(envelope.command_id) {
                    match task.current_run {
                        Some(run) => crate::proposals::person_turn(tx, run)?,
                        None => crate::proposals::person_queued(tx, task.task_id)?,
                    }
                }
                if let Some(origin) = origin {
                    let key = format!("{}/{}/{}", origin.chat, origin.run, origin.index);
                    tx.put("task_origin", key, &task.task_id)?;
                    if origin.auto {
                        tx.delete(crate::proposals::AUTO_COMMAND, envelope.command_id)?;
                    }
                }
                tx.emit(Event::TaskUpserted { task: task.clone() })?;
                crate::checklist::made(tx, envelope.command_id, task.task_id)?;
                crate::schedules::made(tx, envelope.command_id, &task)?;
                let message_seq = tx.emit(Event::TimelineAppended {
                    task_id: task.task_id,
                    item: TimelineItem {
                        seq: 0,
                        at: now,
                        run_id: task.current_run,
                        item: TimelineBody::UserMessage {
                            text: prompt.clone(),
                            bundle: bundle.clone(),
                            delivery: DeliveryState::HostAccepted,
                            carried_plan: None,
                        },
                    },
                })?;
                crate::turned_from_chat::record_message_origin(
                    tx,
                    task.task_id,
                    message_seq,
                    self.is_from_person(envelope.command_id),
                )?;
                self.track_start_message(tx, task.task_id, task.current_run, message_seq)?;
                if queue_item_id.is_some() {
                    // The task is saved only now, after Next up took it: if
                    // it is next there and asks first, it asks from here.
                    let queue: QueueView = tx.read().require("queue", task.project_id)?;
                    crate::runs::sync_queue_attention(tx, &queue, now)?;
                }
                result = Some(CommandResult::TaskCreated {
                    task_id: task.task_id,
                    queue_item_id,
                });
            }
            SetConversationAccess { task_id, access } => {
                let mut t: Task = tx.read().require("task", task_id)?;
                // A task carried on from a conversation keeps its access.
                if !t.conversation && t.access.is_none() {
                    return Err(error(
                        ErrorCode::InvalidRequest,
                        "Only a conversation is held to chosen folders; a task follows its mode",
                    )
                    .into());
                }
                self.access_reach(&tx.read(), access)?;
                t.access = Some(access.clone().normalized());
                pending = true;
                // What it was kept from may be let now; it asks again if not.
                t.access_blocked = None;
                t.revision += 1;
                t.updated_at = now;
                tx.put("task", t.task_id, &t)?;
                tx.emit(Event::TaskUpserted { task: t })?;
            }
            SwitchToWork {
                task_id,
                approval_id,
                text,
            } => {
                self.admit_switch(tx, caller, trigger, *task_id, *approval_id, text.clone())?;
                pending = true;
            }
            RenameTask { task_id, .. } | ArchiveTask { task_id } => {
                let mut t: Task = tx.read().require("task", task_id)?;
                match &envelope.body {
                    RenameTask {
                        expected_title: Some(replaced),
                        ..
                    } => {
                        if *replaced != t.title {
                            return Err(error(
                                ErrorCode::StaleRevision,
                                format!(
                                    "Not renamed: this task was renamed to “{}” in the meantime.",
                                    t.title
                                ),
                            )
                            .with_detail(serde_json::json!({ "current_title": t.title }))
                            .into());
                        }
                    }
                    _ => domain::revision(expected, t.revision)?,
                }
                if let RenameTask { title, .. } = &envelope.body {
                    valid_label(title)?;
                    heavier = crate::history::size(title) > crate::history::size(&t.title);
                    t.title = title.clone();
                } else {
                    // Putting it away settles what a restart cut off, once
                    // nothing of it is left running. Only the person does.
                    if self.is_from_person(envelope.command_id)
                        && crate::cut_off::carryable(&tx.read(), &t)?
                    {
                        self.put_cut_off_away(tx, &mut t, now)?;
                    }
                    if t.current_run.is_some_and(|id| {
                        tx.read()
                            .get::<Run>("run", id)
                            .ok()
                            .flatten()
                            .is_some_and(|r| {
                                !r.state.is_terminal() || crate::runs::still_finishing(&r)
                            })
                    }) {
                        return Err(error(
                            ErrorCode::Conflict,
                            "Active or uncertain tasks cannot be archived",
                        )
                        .into());
                    }
                    // Kept so Undo can bring it back to where it was.
                    if t.state != TaskState::Archived {
                        tx.put(ARCHIVED_FROM, task_id, &t.state)?;
                    }
                    t.state = TaskState::Archived;
                    // Nothing is passed on to an archived task.
                    crate::carry_on::let_go(tx, *task_id, now)?;
                    crate::switch_work::let_go(tx, *task_id)?;
                    crate::asking::let_go(tx, *task_id)?;
                    crate::checklist::let_go(tx, *task_id, now)?;
                    if t.wake.take().is_some() {
                        tx.delete(
                            crate::followups::FOLLOWUP,
                            crate::followups::wake_key(*task_id),
                        )?;
                    }
                }
                t.revision += 1;
                t.updated_at = now;
                tx.put("task", task_id, &t)?;
                if let Some(mut q) = tx.read().get::<QueueView>("queue", t.project_id)?
                    && q.items
                        .iter()
                        .any(|item| item.task_id == *task_id && item.is_pending())
                {
                    if t.state == TaskState::Archived {
                        // An archived task never starts. Left in Next up, it
                        // would hold every task behind it.
                        let removed: Vec<_> = (q.items.iter())
                            .filter(|item| item.task_id == *task_id && item.is_pending())
                            .map(|item| item.item_id)
                            .collect();
                        q.items
                            .retain(|item| item.task_id != *task_id || !item.is_pending());
                        // Only what waited for it asks again: the rest keep
                        // the go-ahead they were given, Fix by itself's too.
                        let withdrawn = domain::queue::withdraw(&mut q, &removed);
                        for item_id in removed.into_iter().chain(withdrawn) {
                            tx.delete("queue_permit", item_id)?;
                        }
                    } else {
                        // A new name changes nothing the person let start.
                        crate::runs::carry_permits(tx, &t, t.revision - 1)?;
                    }
                    crate::runs::bump_queue_revision(tx, &mut q)?;
                    self.refresh_queue(tx, &mut q)?;
                    tx.put("queue", q.project_id, &q)?;
                    if t.state == TaskState::Archived {
                        crate::chat_news::queue_changed(tx, &t, now)?;
                    }
                    crate::runs::sync_queue_attention(tx, &q, now)?;
                    tx.emit(Event::QueueChanged { queue: q })?;
                }
                if t.state == TaskState::Archived {
                    crate::runs::resolve_task_attention(tx, *task_id, now)?;
                }
                t.attention_count = crate::runs::blocking_attention_count(&tx.read(), *task_id)?;
                tx.put("task", task_id, &t)?;
                tx.emit(Event::TaskUpserted { task: t })?;
            }
            UnarchiveTask { task_id } => {
                let mut t: Task = tx.read().require("task", task_id)?;
                if t.state != TaskState::Archived {
                    return Err(error(ErrorCode::Conflict, "This task isn't archived").into());
                }
                // Only a task that had ended comes back: one archived while it
                // waited in Next up has lost its place there.
                let was = tx
                    .read()
                    .get::<TaskState>(ARCHIVED_FROM, task_id)?
                    .filter(|s| {
                        matches!(
                            s,
                            TaskState::Completed
                                | TaskState::Failed
                                | TaskState::Interrupted
                                | TaskState::ReconciliationRequired
                        )
                    })
                    .ok_or_else(|| {
                        error(
                            ErrorCode::Conflict,
                            "This task can't be brought back; it stays in Archived to read",
                        )
                    })?;
                tx.delete(ARCHIVED_FROM, task_id)?;
                t.state = was;
                t.revision += 1;
                t.updated_at = now;
                t.attention_count = crate::runs::blocking_attention_count(&tx.read(), *task_id)?;
                tx.put("task", task_id, &t)?;
                tx.emit(Event::TaskUpserted { task: t })?;
            }
            SetTaskNotify { task_id, on } => {
                let mut t: Task = tx.read().require("task", task_id)?;
                // Asking twice changes nothing, so nothing is sent again.
                if t.notify_done != *on {
                    t.notify_done = *on;
                    t.revision += 1;
                    t.updated_at = now;
                    tx.put("task", task_id, &t)?;
                    // The bell changes nothing the person let start in Next up.
                    crate::runs::carry_permits(tx, &t, t.revision - 1)?;
                    tx.emit(Event::TaskUpserted { task: t })?;
                }
            }
            LiveTurn {
                task_id,
                text,
                bundle,
                ..
            } => {
                let live = crate::live_turn::Live::request(caller, envelope, None)?;
                let task = live.check(self, &tx.read(), None)?;
                let (run_id, message_seq) = if task.state == TaskState::Working {
                    let (run, turn) = prepared
                        .computer_turn
                        .filter(|(run, _)| Some(*run) == task.current_run)
                        .ok_or_else(|| {
                            error(
                                ErrorCode::Conflict,
                                "The reply ended before the question arrived.",
                            )
                        })?;
                    tx.put("message_run", envelope.command_id, &run)?;
                    tx.put("message_turn", envelope.command_id, &turn)?;
                    (run, self.admit_followup(tx, trigger, &task, text, None)?)
                } else {
                    // Reuse ordinary admission including access, writer, resume
                    // and approval checks, never the held-message path.
                    let resume = CommandEnvelope {
                        body: ResumeTask {
                            task_id: *task_id,
                            text: Some(text.clone()),
                            bundle: bundle.clone(),
                            mode: None,
                            harness: None,
                            model: None,
                            effort: None,
                            carried_plan: None,
                            observed_reply: None,
                            read_only: false,
                        },
                        ..envelope.clone()
                    };
                    let prepared = Prepared {
                        live_model: Some(live.model.to_owned()),
                        ..prepared
                    };
                    self.apply(tx, caller, &resume, prepared, started_by)?;
                    let run: RunId = tx.read().require("start_run", envelope.command_id)?;
                    (run, tx.read().require("start_message", run)?)
                };
                result = Some(CommandResult::LiveTurn {
                    run_id,
                    message_seq,
                });
                pending = true;
            }
            ResumeTask {
                task_id,
                text,
                bundle,
                mode,
                harness,
                model,
                effort,
                carried_plan,
                observed_reply,
                read_only,
            } => {
                let mut t: Task = tx.read().require("task", task_id)?;
                let stopped_checks = prepared.checking_resume.is_some_and(|(run, revision)| {
                    t.current_run == Some(run) && t.revision == revision && t.checking.is_none()
                });
                if !stopped_checks {
                    domain::revision(expected, t.revision)?;
                }
                if t.conversation && self.has_chat_turn(&tx.read(), *task_id)? {
                    return Err(error(
                        ErrorCode::Conflict,
                        "An earlier message in this chat is about to be sent. Send this again in a moment.",
                    )
                    .into());
                }
                chat_harness_change(
                    &t,
                    *harness,
                    *read_only || mode.is_some() || carried_plan.is_some(),
                )?;
                if *read_only && (model.is_some() || effort.is_some()) {
                    return Err(error(
                        ErrorCode::InvalidRequest,
                        "A read-only turn keeps the task's model",
                    )
                    .into());
                }
                if harness.is_some() || model.is_some() || effort.is_some() {
                    let choice = AgentChoice::selected(&t, *harness, model, effort);
                    if harness.is_some() {
                        self.validate_agent_choice(&tx.read(), &t, &choice)?;
                    }
                    if t.harness != choice.harness {
                        crate::carry_on::withdraw_for_agent_switch(
                            tx,
                            t.task_id,
                            choice.harness,
                            now,
                        )?;
                        t = tx.read().require("task", task_id)?;
                    }
                    choice.apply(&mut t);
                }
                // What was cut off, once its agent and what it started have
                // stopped, carries on with the person's next message: only
                // that, never the cut-off prompt again. Ophio's own messages
                // carry a chat on, never a task.
                let mut carries_on = None;
                let mut recovery_context = None;
                if !t.conversation
                    && self.is_from_person(envelope.command_id)
                    && crate::cut_off::carryable(&tx.read(), &t)?
                {
                    // A question asked beside the task is asked again as one:
                    // its agent never gets to change anything by being cut off.
                    let side = crate::cut_off::carryable_question(&tx.read(), &t)?;
                    let said = text.as_deref().is_some_and(|text| !text.trim().is_empty())
                        || bundle.is_some();
                    if mode.is_some() || carried_plan.is_some() || (*read_only && !side) || !said {
                        return Err(error(
                            ErrorCode::Conflict,
                            "A restart cut this off. Continue it, or say how it ended, first.",
                        )
                        .into());
                    }
                    recovery_context = Some(crate::cut_off::context(&tx.read(), &t, None)?);
                    carries_on = t.current_run;
                    self.carry_on_cut_off(tx, &mut t, caller.principal, now)?;
                }
                if *read_only {
                    read_only_turn(&tx.read(), &t, mode.is_some() || carried_plan.is_some())?;
                }
                if observed_reply.is_some()
                    && !(t.conversation && t.state == TaskState::ReconciliationRequired)
                {
                    return Err(error(
                        ErrorCode::InvalidRequest,
                        "Cached reply context is only for a cut-off chat",
                    )
                    .into());
                }
                if t.state == TaskState::ReconciliationRequired && t.conversation {
                    let said = text.as_deref().is_some_and(|text| !text.trim().is_empty())
                        || bundle.is_some();
                    if mode.is_some() || carried_plan.is_some() || *read_only || !said {
                        return Err(error(
                            ErrorCode::Conflict,
                            "The last reply was cut off. Write your next message to carry on from there, or open What happened to settle it.",
                        )
                        .into());
                    }
                    recovery_context = Some(crate::cut_off::context(
                        &tx.read(),
                        &t,
                        observed_reply.as_ref(),
                    )?);
                    carries_on = t.current_run;
                    self.carry_on_cut_off(tx, &mut t, caller.principal, now)?;
                }
                if !matches!(
                    t.state,
                    TaskState::Accepted
                        | TaskState::Interrupted
                        | TaskState::Completed
                        | TaskState::Failed
                ) {
                    return Err(error(
                        ErrorCode::Conflict,
                        "Task cannot be resumed in its current state",
                    )
                    .into());
                }
                if t.kind == TaskKind::ComputerUse && !caller.grants.computer_use {
                    return Err(error(
                        ErrorCode::PermissionDenied,
                        "This device needs the AI computer use permission",
                    )
                    .into());
                }
                if let Some(mode) = mode {
                    // A conversation carried on in Work becomes a task, with
                    // all that was said.
                    let carried_on = t.conversation && *mode == TaskMode::Work;
                    if !carried_on
                        && (t.mode != TaskMode::Plan
                            || *mode != TaskMode::Work
                            || t.state != TaskState::Completed)
                    {
                        return Err(error(
                            ErrorCode::InvalidRequest,
                            "Only a finished Plan can be carried out in Work mode",
                        )
                        .into());
                    }
                    // What a finder, triage or check reports is acted on by
                    // the issues and fixes it leads to, never carried out.
                    if crate::github::writes_nothing(&t) {
                        return Err(error(
                            ErrorCode::InvalidRequest,
                            "This task only reads and reports, so it isn't carried out in Work mode",
                        )
                        .into());
                    }
                    t.mode = *mode;
                    // It stays held to what the conversation was, and may
                    // now change its own project: what it was carried on to do.
                    if t.conversation
                        && let Some(mut access) = t.access.take()
                    {
                        access.write.push(t.project_id);
                        t.access = Some(access.normalized());
                        t.access_blocked = None;
                    }
                    if t.conversation {
                        crate::goal::turned_into_task(tx, &mut t, now)?;
                    }
                    t.conversation = false;
                }
                // Continuing a pull request the watcher stopped on starts its
                // rounds again, and answers what it raised. A check asked for
                // meanwhile still decides whether it merges.
                let deciding = match t.github.as_deref().and_then(|g| g.pr.as_ref()) {
                    Some(pr) => crate::github_watch::deciding(&tx.read(), &t, pr.number)?.is_some(),
                    None => false,
                };
                if let Some(github) = t.github.as_deref_mut()
                    && github.stage == Some(protocol::github::PrStage::Capped)
                {
                    github.stage = Some(match deciding {
                        true => protocol::github::PrStage::Checking,
                        false => protocol::github::PrStage::Babysitting,
                    });
                    github.rounds = 0;
                    // The person picked it up: the review starts its rounds
                    // again, keeping what it found.
                    if let Some(review) = github.review.as_mut() {
                        review.round = 0;
                        review.escalated = None;
                    }
                    let watch = crate::github_watch::WATCH;
                    if let Some(mut w) = tx
                        .read()
                        .get::<crate::github_watch::Watch>(watch, task_id)?
                    {
                        w.progress_at = now;
                        tx.put(watch, task_id, &w)?;
                    }
                    for mut item in tx.read().list::<AttentionItem>("attention")? {
                        if item.task_id == Some(*task_id)
                            && item.kind == AttentionKind::WaitingForYou
                            && item.resolved_at.is_none()
                            && tx
                                .read()
                                .get::<String>(crate::alerts::HEADLINE, item.attention_id)?
                                .is_some()
                        {
                            item.resolved_at = Some(now);
                            tx.put("attention", item.attention_id, &item)?;
                            tx.emit(Event::AttentionResolved {
                                attention_id: item.attention_id,
                            })?;
                        }
                    }
                }
                if let Some(carried) = carried_plan {
                    let from_task = tx
                        .read()
                        .get::<Run>("run", carried.run_id)?
                        .is_some_and(|run| run.task_id == *task_id);
                    if *mode != Some(TaskMode::Work)
                        || !from_task
                        || !text
                            .as_deref()
                            .is_some_and(|text| quotes_plan(text, &carried.text))
                    {
                        return Err(error(
                            ErrorCode::InvalidRequest,
                            "The plan to carry out doesn't match the message",
                        )
                        .into());
                    }
                }
                // A task that has run starts its next turn when the person
                // writes to it, taking along the message waiting for it in
                // Next up.
                if t.state == TaskState::Accepted {
                    self.check_pending_start(tx, &t, false)?;
                }
                // Record Live's concrete request on the new run at admission.
                // Keep the person's default or moving name on the task.
                let saved = prepared.live_model.map(|model| t.model.replace(model));
                let run_id = self.new_run(
                    tx,
                    &mut t,
                    trigger,
                    text.clone(),
                    bundle.clone(),
                    *read_only,
                )?;
                if let Some(saved) = saved {
                    t.model = saved;
                }
                if self.is_from_person(envelope.command_id) {
                    crate::proposals::person_turn(tx, run_id)?;
                }
                // A goal check is Ophio's, shown as such: never the person's
                // message, though the agent reads it as one.
                let goal_check = crate::goal::is_check(&tx.read(), run_id)?;
                // So is a chat's report on the work it started.
                let report = *read_only
                    && crate::chat_report::turn_started(tx, &t, run_id, envelope.command_id)?;
                if goal_check || report {
                    let text = match report {
                        true => crate::chat_report::NOTE,
                        false => crate::goal::CHECK_NOTE,
                    };
                    tx.emit(Event::TimelineAppended {
                        task_id: *task_id,
                        item: TimelineItem {
                            seq: 0,
                            at: now,
                            run_id: Some(run_id),
                            item: TimelineBody::Note {
                                text: text.into(),
                                update: None,
                            },
                        },
                    })?;
                }
                if let Some(was) = carries_on {
                    self.followers_wait_for(tx, was, crate::cut_off::Next::Run(run_id), now)?;
                    tx.put(crate::cut_off::CUT_OFF_TURN, run_id, &true)?;
                    if let Some(mut context) = recovery_context {
                        if !self.is_from_person(envelope.command_id) {
                            context = crate::cut_off::from_ophio(&context);
                        }
                        tx.put(crate::cut_off::CONTEXT, run_id, &context)?;
                    }
                }
                if !goal_check && !report && (text.is_some() || bundle.is_some()) {
                    // Persist with admission, before dispatch, so dedupe and recovery
                    // cannot append this message a second time or lose its markup.
                    let message_seq = tx.emit(Event::TimelineAppended {
                        task_id: *task_id,
                        item: TimelineItem {
                            seq: 0,
                            at: now,
                            run_id: Some(run_id),
                            item: TimelineBody::UserMessage {
                                text: text.clone().unwrap_or_default(),
                                bundle: bundle.clone(),
                                delivery: DeliveryState::HostAccepted,
                                carried_plan: carried_plan.clone(),
                            },
                        },
                    })?;
                    crate::turned_from_chat::record_message_origin(
                        tx,
                        *task_id,
                        message_seq,
                        self.is_from_person(envelope.command_id),
                    )?;
                    self.track_start_message(tx, *task_id, Some(run_id), message_seq)?;
                }
                pending = true;
                t.attention_count = crate::runs::blocking_attention_count(&tx.read(), *task_id)?;
                tx.put("task", task_id, &t)?;
                tx.emit(Event::TaskUpserted { task: t })?;
            }
            CheckHelpers { run_id } => {
                self.check_helpers(tx, *run_id, expected, caller.principal)?;
            }
            ReconcileTask {
                task_id,
                resolution,
            } => {
                let mut task: Task = tx.read().require("task", task_id)?;
                domain::revision(expected, task.revision)?;
                if task.state != TaskState::ReconciliationRequired {
                    return Err(
                        error(ErrorCode::Conflict, "Task does not require reconciliation").into(),
                    );
                }
                let id = task
                    .current_run
                    .ok_or_else(|| error(ErrorCode::Conflict, "No run to reconcile"))?;
                let mut run: Run = tx.read().require("run", id)?;
                if *resolution == Reconciliation::RetryAsNewRun {
                    return Err(error(ErrorCode::Conflict, "First reconcile the old run as completed or failed, then explicitly resume").into());
                }
                run.state = if *resolution == Reconciliation::MarkCompleted {
                    RunState::Completed
                } else {
                    RunState::Failed
                };
                run.failure = (run.state == RunState::Failed)
                    .then(|| "You marked this run as failed.".to_owned());
                run.human_resolution = Some(HumanResolution {
                    resolution: *resolution,
                    at: now,
                    by: caller.principal,
                });
                let held_writer = run.holds_writer;
                if let Some(checking) = task.checking.take() {
                    let job: protocol::checks::CheckJob =
                        tx.read().require(store::checks::JOBS, checking.job_id)?;
                    if job.state != protocol::checks::CheckJobState::Finished {
                        return Err(error(ErrorCode::OutcomeUnknown, "Ophio could not confirm that this task’s checks stopped. Check what is still running first.").into());
                    }
                    // This is the person's explicit account, not evidence that
                    // an unobserved check passed or ended by itself.
                    for job in tx.read().task_check_jobs(task.task_id)? {
                        if job.run_id == Some(id) {
                            tx.put("check_human_resolution", job.id, &run.human_resolution)?;
                        }
                    }
                    self.release_writer(tx, task.project_id, RunId(checking.job_id.0))?;
                    tx.delete("check_deferred_end", task.task_id)?;
                    tx.delete(crate::check_lifecycle::FINALIZING, id)?;
                }
                run.holds_writer = false;
                run.ended_at = Some(now);
                // The person has checked what the run left running.
                run.cleanup_pending = false;
                self.finish_message_delivery(tx, id, *task_id)?;
                task.state = if run.state == RunState::Completed {
                    TaskState::Completed
                } else {
                    TaskState::Failed
                };
                if let Some(before) = tx.read().get::<TaskState>(crate::runs::SIDE_TURN, id)? {
                    task.state = before;
                    tx.delete(crate::runs::SIDE_TURN, id)?;
                }
                task.revision += 1;
                task.updated_at = now;
                for mut item in tx.read().list::<AttentionItem>("attention")? {
                    // Older helper notices lacked a run link. Only include those
                    // created during the run the person is deciding now.
                    if (item.run_id == Some(id)
                        || (item.run_id.is_none()
                            && item.task_id == Some(*task_id)
                            && item.created_at >= run.admitted_at))
                        && item.kind == AttentionKind::ReconciliationRequired
                        && item.resolved_at.is_none()
                    {
                        item.resolved_at = Some(now);
                        tx.put("attention", item.attention_id, &item)?;
                        tx.emit(Event::AttentionResolved {
                            attention_id: item.attention_id,
                        })?;
                    }
                }
                let mode = crate::runs::run_mode(&run, &task);
                let state = run.state;
                tx.put("run", id, &run)?;
                tx.emit(Event::RunUpserted { run: Box::new(run) })?;
                // A local review, or its verifier, goes on as if its run had
                // ended this way by itself: findings are checked before a fix
                // waiting for them starts, and ones that weren't hold it.
                let epoch = self.inner.epoch;
                crate::review_loop::reviewed_locally(tx, &task, id, (state, mode), (epoch, now))?;
                self.unfinished_locally(tx, &task, (state, mode), now)?;
                crate::review_loop::local_verifier_ended(tx, &task, id, state, epoch)?;
                // A GitHub verifier's end is acted on as if it had ended
                // this way by itself, as a restart would act on it.
                if self.inner.github.is_some()
                    && crate::review_loop::verifies(&task)
                    && crate::github_after::acts_after(tx, &task, state)?
                    && (tx.read())
                        .get::<crate::github_after::After>(crate::github_after::AFTER, id)?
                        .is_none()
                {
                    let pending = crate::github_after::After {
                        run_id: id,
                        claimed: None,
                    };
                    tx.put(crate::github_after::AFTER, id, &pending)?;
                }
                if held_writer {
                    self.release_writer(tx, task.project_id, id)?;
                } else {
                    self.tidy_queue(tx, task.project_id)?;
                }
                task.attention_count = crate::runs::blocking_attention_count(&tx.read(), *task_id)?;
                tx.put("task", task_id, &task)?;
                tx.emit(Event::TaskUpserted { task })?;
            }
            StopTask { task_id, .. }
                if tx
                    .read()
                    .require::<Task>("task", task_id)?
                    .checking
                    .is_some() =>
            {
                let task: Task = tx.read().require("task", task_id)?;
                let run_id = task
                    .current_run
                    .ok_or_else(|| error(ErrorCode::Conflict, "Task has no run to stop."))?;
                if let Some(expected) = expected
                    && !crate::runs::names_run(&tx.read(), &task, run_id, expected)?
                {
                    domain::revision(Some(expected), task.revision)?;
                }
                let checking = task.checking.clone().expect("checking task");
                let mut job: protocol::checks::CheckJob =
                    tx.read().require(store::checks::JOBS, checking.job_id)?;
                if !matches!(
                    job.state,
                    protocol::checks::CheckJobState::Finished
                        | protocol::checks::CheckJobState::Uncertain
                ) {
                    job.state = protocol::checks::CheckJobState::Cancelling;
                    job.message = Some("Not checked: stopped".into());
                    tx.put_check_job(&job)?;
                }
                tx.put("stop_check_job", envelope.command_id, &checking.job_id)?;
                crate::run_struggle::mark_stopped(tx, run_id)?;
                let mut task = task;
                if crate::goal::stop(tx, &mut task, now)? {
                    task.revision += 1;
                    task.updated_at = now;
                    tx.put("task", task_id, &task)?;
                    tx.emit(Event::TaskUpserted { task })?;
                }
                pending = true;
            }
            // Between turns, a task that is watching stops watching.
            StopTask { task_id, .. } if crate::watching::between_turns(&tx.read(), *task_id)? => {
                let stopped: Task = tx.read().require("task", task_id)?;
                let answer = stopped.wake.as_ref().is_some_and(|w| w.answer);
                let listed =
                    !crate::checklist::waited_on(&tx.read(), stopped.project_id, *task_id)?
                        .is_empty();
                crate::watching::stop_watching(tx, *task_id, now)?;
                crate::asking::let_go(tx, *task_id)?;
                crate::checklist::let_go(tx, *task_id, now)?;
                let text = match answer {
                    true if listed => {
                        "Stopped waiting. The checklist keeps its items, and ticking them off won't start the agent again."
                    }
                    true => {
                        "Stopped waiting. The other agent's answer stays in its own task, and Ophio won't wake the agent."
                    }
                    false => "Stopped watching. Ophio won't wake the agent.",
                };
                tx.emit(Event::TimelineAppended {
                    task_id: *task_id,
                    item: TimelineItem {
                        seq: 0,
                        at: now,
                        run_id: None,
                        item: TimelineBody::Note {
                            text: text.into(),
                            update: None,
                        },
                    },
                })?;
                let mut task: Task = tx.read().require("task", task_id)?;
                if crate::goal::stop(tx, &mut task, now)? {
                    task.revision += 1;
                    task.updated_at = now;
                    tx.put("task", task_id, &task)?;
                    tx.emit(Event::TaskUpserted { task })?;
                }
            }
            // Between turns, a goal waiting for its next check, or for the
            // person, ends.
            StopTask { task_id, .. }
                if crate::goal::stoppable_between_turns(&tx.read(), *task_id)? =>
            {
                let mut task: Task = tx.read().require("task", task_id)?;
                crate::goal::stop(tx, &mut task, now)?;
                task.revision += 1;
                task.updated_at = now;
                tx.put("task", task_id, &task)?;
                tx.emit(Event::TaskUpserted { task })?;
            }
            StopTask { task_id, force } => {
                let mut task: Task = tx.read().require("task", task_id)?;
                // Ophio's own stop of a turn that held the project too long
                // leaves what it went on without, and what it asked to be
                // woken for, and Next up carries on.
                let by_guard = tx
                    .read()
                    .get::<bool>(crate::watchdog::GUARD_STOP, envelope.command_id)?
                    .is_some();
                // Read once, here: kept, one would be left for every stop.
                tx.delete(crate::watchdog::GUARD_STOP, envelope.command_id)?;
                let run_id = task
                    .current_run
                    .ok_or_else(|| error(ErrorCode::Conflict, "Task has no active run"))?;
                if let Some(expected) = expected
                    && !crate::runs::names_run(&tx.read(), &task, run_id, expected)?
                {
                    domain::revision(Some(expected), task.revision)?;
                }
                let mut run: Run = tx.read().require("run", run_id)?;
                // What a finished turn left running is still stoppable, and
                // stopping it leaves the turn's outcome as it was.
                let helpers_only = crate::runs::still_finishing(&run);
                if run.state.is_terminal() && !helpers_only {
                    return Err(error(ErrorCode::AlreadyResolved, "Run already ended").into());
                }
                if *force && !run.force_stoppable {
                    return Err(error(ErrorCode::Unsupported, "Force stop is only available for an agent process that Øphio started. Stop observed sessions in the agent’s terminal on the computer.").into());
                }
                let count = tx.read().get::<u32>("stop_count", run_id)?.unwrap_or(0);
                tx.put(
                    "stop_count",
                    run_id,
                    &count.saturating_add(u32::from(!force)),
                )?;
                if *force {
                    tx.put("force_stopped", run_id, &true)?;
                }
                crate::run_struggle::mark_stopped(tx, run_id)?;
                // Ophio's report back only read: stopping it leaves what the
                // person sent for after it, and Next up, as they were.
                let report = crate::chat_report::is_turn(&tx.read(), run_id)?;
                if !report {
                    self.cancel_chat_turns(tx, *task_id, true)?;
                }
                if !by_guard {
                    crate::chat_report::person_stopped(tx, &task, run_id)?;
                }
                // Stop acts on the run the person stopped, even if another
                // turn of the task has started by the time it runs.
                tx.put("stop_run", envelope.command_id, &run_id)?;
                for mut a in tx.read().list::<Approval>("approval")? {
                    let carried = crate::carry_on::carried_on(&tx.read(), a.approval_id)?;
                    if a.run_id == run_id
                        && a.state == ApprovalState::Pending
                        && !(by_guard && carried)
                    {
                        tx.delete(crate::carry_on::CARRIED_ON, a.approval_id)?;
                        a.state = ApprovalState::Cancelled;
                        a.revision += 1;
                        a.resolved_at = Some(now);
                        tx.put("approval", a.approval_id, &a)?;
                        tx.emit(Event::ApprovalUpserted {
                            approval: a.clone(),
                        })?;
                        crate::runs::resolve_attention(tx, a.approval_id, now)?;
                    }
                }
                tx.delete("run_token", run_id)?;
                if !helpers_only {
                    run.state = RunState::Stopping;
                    tx.put("run", run_id, &run)?;
                    tx.emit(Event::RunUpserted { run: Box::new(run) })?;
                }
                if !by_guard && task.wake.take().is_some() {
                    tx.delete(
                        crate::followups::FOLLOWUP,
                        crate::followups::wake_key(*task_id),
                    )?;
                }
                if !by_guard {
                    crate::asking::let_go(tx, *task_id)?;
                    // What the person allowed late goes no further once
                    // they stop the task.
                    crate::switch_work::let_go(tx, *task_id)?;
                    // Their Stop ends a goal; Ophio's own leaves it for them.
                    crate::goal::stop(tx, &mut task, now)?;
                }
                task.revision += 1;
                task.updated_at = now;
                tx.put("task", task_id, &task)?;
                tx.emit(Event::TaskUpserted { task: task.clone() })?;
                if !by_guard && !report {
                    crate::checklist::let_go(tx, *task_id, now)?;
                    let mut q: QueueView = tx.read().require("queue", task.project_id)?;
                    q.paused = true;
                    q.pause_reason = Some(format!(
                        "Next up paused when you stopped “{}”, so nothing starts by itself. Resume when you’re ready.",
                        task.title
                    ));
                    domain::queue::invalidate(&mut q);
                    tx.put("queue", q.project_id, &q)?;
                    crate::runs::sync_queue_attention(tx, &q, now)?;
                    tx.emit(Event::QueueChanged { queue: q })?;
                }
                pending = true;
            }
            SendMessage {
                task_id,
                text,
                bundle,
                delivery,
                harness,
                model,
                effort,
            } => {
                let task: Task = tx.read().require("task", task_id)?;
                let choice =
                    self.message_choice(&tx.read(), &task, *delivery, *harness, model, effort)?;
                if task.kind == TaskKind::ComputerUse && !caller.grants.computer_use {
                    return Err(error(
                        ErrorCode::PermissionDenied,
                        "This device needs the AI computer use permission",
                    )
                    .into());
                }
                if let Some(expected) = expected {
                    domain::revision(Some(expected), task.revision)?;
                }
                // Ophio's report back only reads and has no tools: a message
                // steered into it couldn't be acted on, so it is the next turn.
                let into_report = task.conversation
                    && matches!(task.state, TaskState::Working | TaskState::AwaitingDecision)
                    && match task.current_run {
                        Some(run) => crate::chat_report::is_turn(&tx.read(), run)?,
                        None => false,
                    };
                let next_chat_turn =
                    (*delivery == MessageDelivery::NextTurn || into_report) && task.conversation;
                // A chat's reply has ended (chat_reply_held_v1). Its next
                // message is kept as one sent during the reply is: held while
                // helpers the reply started still run, and started at once
                // when they have ended, as they may have a moment before
                // this message arrived.
                let after_reply = next_chat_turn && task.state == TaskState::Completed;
                if !after_reply
                    && !matches!(task.state, TaskState::Working | TaskState::AwaitingDecision)
                {
                    return Err(error(ErrorCode::Conflict, "Task has no running turn").into());
                }
                let run_id = task
                    .current_run
                    .ok_or_else(|| error(ErrorCode::Conflict, "Task has no running turn"))?;
                // The message goes to the turn it was accepted for. A turn
                // started after that one ended never receives it.
                tx.put("message_run", envelope.command_id, &run_id)?;
                // A live desktop correction is not a new turn or a change
                // of mind about permissions, even if delivery is confirmed.
                let correction =
                    task.kind == TaskKind::ComputerUse && *delivery == MessageDelivery::Steer;
                if correction {
                    let (_, turn) = prepared
                        .computer_turn
                        .filter(|(run, _)| *run == run_id)
                        .ok_or_else(|| {
                            error(ErrorCode::Conflict, "No active computer turn to correct")
                        })?;
                    tx.put("message_turn", envelope.command_id, &turn)?;
                }
                if !next_chat_turn && !correction && started_by == RunStarter::Person {
                    // For ordinary messages the person may have changed
                    // their mind about what they declined here.
                    crate::proposals::person_turn(tx, run_id)?;
                    tx.delete(crate::more_access::DECLINED, run_id)?;
                }
                if next_chat_turn {
                    self.admit_chat_turn(
                        tx,
                        caller,
                        trigger,
                        &task,
                        text,
                        bundle.as_deref(),
                        choice,
                    )?;
                } else {
                    self.admit_followup(tx, trigger, &task, text, bundle.as_deref())?;
                }
                pending = true;
            }
            ResolveApproval {
                approval_id,
                decision,
            } => {
                let a: Approval = tx.read().require("approval", approval_id)?;
                if a.state == ApprovalState::Expired || a.expires_at.is_some_and(|t| t <= now) {
                    return Err(error(ErrorCode::Expired, "Approval expired").into());
                }
                if a.state == ApprovalState::Cancelled {
                    let archived = (tx.read().get::<Task>("task", a.task_id)?)
                        .is_some_and(|t| t.state == TaskState::Archived);
                    let why = match archived {
                        true => ARCHIVED_LATE,
                        false => crate::runs::ARRIVED_LATE,
                    };
                    return Err(error(ErrorCode::Expired, why).into());
                }
                if a.state != ApprovalState::Pending {
                    return Err(
                        error(ErrorCode::AlreadyResolved, "Approval already resolved").into(),
                    );
                }
                domain::revision(expected, a.revision.into())?;
                let mut switched = false;
                let task: Task = tx.read().require("task", a.task_id)?;
                // Denying only stops an effect; anything else directs the desktop agent.
                if task.kind == TaskKind::ComputerUse
                    && !caller.grants.computer_use
                    && !matches!(decision, ApprovalDecision::Deny { .. })
                {
                    return Err(error(
                        ErrorCode::PermissionDenied,
                        "This device needs the AI computer use permission",
                    )
                    .into());
                }
                // The same rule draws the phone's buttons (`Approval::actions`).
                let asked = crate::approval_rule::Asked::of(&tx.read(), &a)?;
                let channel = matches!(caller.principal, Principal::Channel { .. });
                if let Some(refusal) = asked.refusal(decision, channel) {
                    return Err(refusal.into());
                }
                if asked.access && matches!(decision, ApprovalDecision::Allow) {
                    // It widens what a chat may reach, or switches a task to
                    // Work: what changing the task itself needs.
                    if (asked.held || asked.mode != TaskMode::Work) && !caller.grants.tasks {
                        return Err(error(
                            ErrorCode::PermissionDenied,
                            "This device isn’t allowed to change tasks, so it can’t give one more access.",
                        )
                        .into());
                    }
                    if asked.held {
                        // Exactly what it asked for, and nothing else, as the
                        // access bar would turn it on. Worked out from the
                        // access as it is now: if that has changed so the
                        // card no longer says what Allow would do, nothing is
                        // changed (and the card is withdrawn, once refused).
                        let mut t = task.clone();
                        let Some(access) = crate::more_access::as_shown(
                            &a,
                            t.access.as_ref().expect("held"),
                            t.project_id,
                        ) else {
                            return Err(error(
                                ErrorCode::Conflict,
                                crate::more_access::ACCESS_CHANGED,
                            )
                            .into());
                        };
                        self.access_reach(&tx.read(), &access)?;
                        t.access = Some(access);
                        t.access_blocked = None;
                        t.revision += 1;
                        t.updated_at = now;
                        tx.put("task", t.task_id, &t)?;
                        tx.emit(Event::TaskUpserted { task: t })?;
                    } else if asked.mode != TaskMode::Work {
                        // From a phone that predates Switch to Work: its
                        // Allow switches, as the card's actions say.
                        switched = true;
                    }
                }
                if let ApprovalDecision::Answer { answers, .. } = decision
                    && !answers.is_empty()
                    && !answers_fit(&a.questions, answers)
                {
                    return Err(error(
                        ErrorCode::InvalidRequest,
                        "Answer each question once, with one of its options or your own words",
                    )
                    .into());
                }
                if a.questions.iter().any(|q| q.secret)
                    && matches!(decision, ApprovalDecision::Answer { .. })
                    && crate::carry_on::carried_on(&tx.read(), *approval_id)?
                {
                    return Err(
                        error(ErrorCode::Expired, crate::carry_on::PRIVATE_ANSWER_EXPIRED).into(),
                    );
                }
                if tx
                    .read()
                    .get::<CommandId>("approval_claim", approval_id)?
                    .is_some()
                {
                    return Err(error(
                        ErrorCode::AlreadyResolved,
                        "This request has already been answered",
                    )
                    .into());
                }
                tx.put("approval_claim", approval_id, &envelope.command_id)?;
                pending = true;
                if switched {
                    self.admit_switch(tx, caller, trigger, a.task_id, Some(*approval_id), None)?;
                }
            }
            AcknowledgeAttention { attention_id } => {
                let mut a: AttentionItem = tx.read().require("attention", attention_id)?;
                if (a.schedule_digest || crate::github_billing::notice(&a))
                    && !matches!(
                        caller.principal,
                        Principal::Device { .. } | Principal::LocalOwner
                    )
                {
                    return Err(error(
                        ErrorCode::PermissionDenied,
                        "Only the person can clear this alert",
                    )
                    .into());
                }
                if a.report_id.is_some()
                    && (a.task_id.is_some() || crate::report_inbox::is_inbox(&a))
                    && !matches!(
                        caller.principal,
                        Principal::Device { .. } | Principal::LocalOwner
                    )
                {
                    return Err(error(
                        ErrorCode::PermissionDenied,
                        "Only the person can close a report's request",
                    )
                    .into());
                }
                if a.schedule_digest {
                    // Foreground phones clear the alert without losing the
                    // summary from Scheduled, just as the background watcher does.
                    if a.alert_handled_at.is_none() && a.resolved_at.is_none() {
                        a.alert_handled_at = Some(now);
                        tx.put("attention", attention_id, &a)?;
                        tx.emit(Event::AttentionUpserted { item: a })?;
                    }
                } else {
                    a.resolved_at = Some(now);
                    tx.put("attention", attention_id, &a)?;
                    tx.emit(Event::AttentionResolved {
                        attention_id: *attention_id,
                    })?;
                    if let Some(task_id) = a.task_id {
                        crate::runs::recount_attention(tx, task_id)?;
                    }
                }
            }
            QueueMove { item_id, .. }
            | QueueRemove { item_id }
            | QueueSetDependencies { item_id, .. }
            | QueueSetAuthorization { item_id, .. } => {
                let mut q = tx
                    .read()
                    .list::<QueueView>("queue")?
                    .into_iter()
                    .find(|q| q.items.iter().any(|i| i.item_id == *item_id))
                    .ok_or_else(|| error(ErrorCode::NotFound, "Queue item not found"))?;
                domain::revision(expected, q.revision)?;
                let index = q
                    .items
                    .iter()
                    .position(|i| i.item_id == *item_id)
                    .ok_or_else(|| error(ErrorCode::NotFound, "Queue item not found"))?;
                if !q.items[index].is_pending() {
                    return Err(error(
                        ErrorCode::Conflict,
                        "That task has already started, so it can’t be changed in Next up",
                    )
                    .into());
                }
                let removed_task_id = q.items[index].task_id;
                let mut foreign_affected = None;
                let mut remove_from_run_all = true;
                match &envelope.body {
                    QueueMove { position, .. } => {
                        if *position as usize >= q.items.len() {
                            return Err(
                                error(ErrorCode::InvalidRequest, "Invalid queue position").into()
                            );
                        }
                        let item = q.items.remove(index);
                        q.items.insert(*position as usize, item);
                        domain::queue::validate_order(&q)?;
                        let queues = crate::queue_commands::with_current_queue(
                            tx.read().list::<QueueView>("queue")?,
                            &q,
                        );
                        crate::queue_commands::validate_queue_graph(&queues)?;
                        domain::queue::invalidate(&mut q);
                        // Reordering invalidates ordinary permits, but Run all's
                        // standing go-ahead survives this queue edit.
                        remove_from_run_all = false;
                        let changed: Vec<_> = q
                            .items
                            .iter()
                            .filter(|item| item.is_pending())
                            .map(|item| item.item_id)
                            .collect();
                        foreign_affected =
                            Some(crate::queue_commands::affected_items(&queues, &changed));
                    }
                    QueueRemove { .. } => {
                        let item = q.items.remove(index);
                        let mut task: Task = tx.read().require("task", item.task_id)?;
                        let continuation = crate::runs::queue_completion::CONTINUATION;
                        if task.state != TaskState::Accepted
                            && crate::runs::queue_completion::waits_to_start(&tx.read(), &task)?
                        {
                            // Only the message waiting goes; the task stays
                            // as it stopped.
                            tx.delete(continuation, task.task_id)?;
                            tx.delete(
                                crate::runs::queue_completion::CONTINUATION_BUNDLE,
                                task.task_id,
                            )?;
                            if let Some(message_seq) =
                                tx.read().get::<u64>("queued_start_message", task.task_id)?
                            {
                                tx.delete("queued_start_message", task.task_id)?;
                                tx.emit(Event::TimelineAppended {
                                    task_id: task.task_id,
                                    item: TimelineItem {
                                        seq: 0,
                                        at: now,
                                        run_id: None,
                                        item: TimelineBody::Delivery {
                                            message_seq,
                                            state: DeliveryState::Cancelled,
                                            withdrawn_by_stop: false,
                                            withdrawn_by_revocation: false,
                                        },
                                    },
                                })?;
                            }
                            task.revision += 1;
                            task.updated_at = now;
                            crate::github_run::let_go(tx, q.project_id, task.task_id)?;
                            tx.put("task", task.task_id, &task)?;
                            tx.emit(Event::TaskUpserted { task })?;
                            tx.delete("queue_permit", item.item_id)?;
                        } else {
                            if task.state != TaskState::Accepted || task.current_run.is_some() {
                                return Err(error(
                                    ErrorCode::Conflict,
                                    "This task already started",
                                )
                                .into());
                            }
                            task.state = TaskState::Archived;
                            task.revision += 1;
                            task.updated_at = now;
                            task.status_line = Some("Removed from Next up before starting".into());
                            crate::github_run::let_go(tx, q.project_id, task.task_id)?;
                            tx.put("task", task.task_id, &task)?;
                            tx.emit(Event::TaskUpserted { task })?;
                            tx.delete("queue_permit", item.item_id)?;
                        }
                        // Dependents may be in other projects; revoke their permissions too.
                        let queues = crate::queue_commands::with_current_queue(
                            tx.read().list::<QueueView>("queue")?,
                            &q,
                        );
                        let affected =
                            crate::queue_commands::affected_items(&queues, &[item.item_id]);
                        let affected_ids: Vec<_> = affected.iter().copied().collect();
                        for item_id in domain::queue::withdraw(&mut q, &affected_ids) {
                            tx.delete("queue_permit", item_id)?;
                        }
                        for item in q
                            .items
                            .iter()
                            .filter(|item| item.is_pending() && affected.contains(&item.item_id))
                        {
                            crate::github_run::let_go(tx, q.project_id, item.task_id)?;
                        }
                        foreign_affected = Some(affected);
                        crate::runs::bump_queue_revision(tx, &mut q)?;
                    }
                    QueueSetDependencies { depends_on, .. } => {
                        let queues = tx.read().list::<QueueView>("queue")?;
                        crate::queue_commands::validate_dependencies(
                            &queues, *item_id, depends_on,
                        )?;
                        q.items[index].depends_on = depends_on.clone();
                        // Revoke this item's permission and every follower's,
                        // including followers reached through other projects.
                        let queues = crate::queue_commands::with_current_queue(queues, &q);
                        let affected = crate::queue_commands::affected_items(&queues, &[*item_id]);
                        let affected_ids: Vec<_> = affected.iter().copied().collect();
                        for item_id in domain::queue::withdraw(&mut q, &affected_ids) {
                            tx.delete("queue_permit", item_id)?;
                        }
                        for item in q
                            .items
                            .iter()
                            .filter(|item| item.is_pending() && affected.contains(&item.item_id))
                        {
                            crate::github_run::let_go(tx, q.project_id, item.task_id)?;
                        }
                        foreign_affected = Some(affected);
                        crate::runs::bump_queue_revision(tx, &mut q)?;
                    }
                    QueueSetAuthorization { authorization, .. } => {
                        crate::runs::bump_queue_revision(tx, &mut q)?;
                        q.items[index].authorization = *authorization;
                        q.items[index].authorization_expires_at =
                            (*authorization == QueueAuthorization::AutoStart).then_some(
                                protocol::time::Timestamp(now.0 + crate::runs::QUEUE_PERMIT_MS),
                            );
                        if *authorization == QueueAuthorization::AutoStart {
                            let task: Task = tx.read().require("task", q.items[index].task_id)?;
                            tx.put(
                                "queue_permit",
                                item_id,
                                &crate::runs::QueuePermit {
                                    task_revision: task.revision,
                                    queue_revision: q.revision,
                                    remaining: 1,
                                    principal: caller.principal,
                                    expires_at: Some(protocol::time::Timestamp(
                                        now.0 + crate::runs::QUEUE_PERMIT_MS,
                                    )),
                                },
                            )?;
                        } else {
                            tx.delete("queue_permit", item_id)?;
                            // Asked to wait for the person, it leaves Run all,
                            // which would only give it the go-ahead again.
                            crate::github_run::let_go(tx, q.project_id, q.items[index].task_id)?;
                        }
                    }
                    _ => unreachable!(),
                }
                // What the removed or edited item followed may be needed no longer.
                crate::runs::forget_finished(tx, &mut q)?;
                self.refresh_queue(tx, &mut q)?;
                tx.put("queue", q.project_id, &q)?;
                if let Some(affected) = foreign_affected {
                    self.withdraw_foreign_followers(
                        tx,
                        q.project_id,
                        &affected,
                        now,
                        remove_from_run_all,
                    )?;
                    // Refresh once more after foreign queues have had their
                    // permissions and dependency states updated.
                    self.refresh_queue(tx, &mut q)?;
                    tx.put("queue", q.project_id, &q)?;
                }
                if matches!(
                    envelope.body,
                    QueueRemove { .. } | QueueSetAuthorization { .. }
                ) {
                    let task: Task = tx.read().require("task", removed_task_id)?;
                    crate::chat_news::queue_changed(tx, &task, now)?;
                }
                crate::runs::sync_queue_attention(tx, &q, now)?;
                tx.emit(Event::QueueChanged { queue: q })?;
                pending = matches!(
                    envelope.body,
                    QueueSetAuthorization {
                        authorization: QueueAuthorization::AutoStart,
                        ..
                    }
                );
            }
            QueuePause { project_id } | QueueResume { project_id } => {
                let mut q: QueueView = tx.read().require("queue", project_id)?;
                domain::revision(expected, q.revision)?;
                q.paused = matches!(envelope.body, QueuePause { .. });
                q.pause_reason = q
                    .paused
                    .then(|| "Next up is paused. Resume it to let tasks start.".into());
                crate::runs::bump_queue_revision(tx, &mut q)?;
                if q.paused {
                    tx.emit(Event::InterventionRecorded { task_id: None, target_id: None, receipt: Box::new(InterventionReceipt { kind: InterventionKind::PauseQueue, requested_at: now, facts: vec![ReceiptFact { label: "Next up paused".into(), status: FactStatus::Done, detail: None }, ReceiptFact { label: "Task already running".into(), status: if q.writer.is_some() { FactStatus::StillActive } else { FactStatus::NotApplicable }, detail: None }], summary: "Nothing waiting in Next up starts until you resume it. Pausing doesn’t stop a task that is already running.".into() }) })?;
                }
                pending = !q.paused;
                tx.put("queue", project_id, &q)?;
                crate::runs::sync_queue_attention(tx, &q, now)?;
                tx.emit(Event::QueueChanged { queue: q })?;
            }
            CancelMessage {
                task_id,
                message_seq,
            } => {
                self.held_message(tx, *task_id, *message_seq)?;
                pending = true;
            }
            QueueEditPrompt { item_id, prompt } => {
                self.edit_queue_prompt(
                    tx,
                    *item_id,
                    prompt,
                    expected,
                    self.is_from_person(envelope.command_id),
                )?;
                // What waits is the person's own words now.
                if self.is_from_person(envelope.command_id)
                    && let Some(item) = (tx.read().list::<QueueView>("queue")?)
                        .into_iter()
                        .flat_map(|q| q.items)
                        .find(|i| i.item_id == *item_id)
                {
                    crate::proposals::person_queued(tx, item.task_id)?;
                }
            }
            QueueStart {
                item_id,
                task_revision,
            } => {
                self.start_queue_item(tx, caller, envelope, *item_id, *task_revision, started_by)?;
                pending = true;
            }
            QueueContinuation {
                task_id,
                text,
                bundle,
                authorization,
            } => {
                self.queue_continuation(
                    tx,
                    caller,
                    *task_id,
                    text,
                    bundle.as_deref(),
                    *authorization,
                    expected,
                    self.is_from_person(envelope.command_id),
                )?;
                // The person's message, waiting its turn, is theirs when it
                // starts; one Ophio queues itself is not.
                if self.is_from_person(envelope.command_id) {
                    crate::proposals::person_queued(tx, *task_id)?;
                } else {
                    tx.delete(crate::proposals::PERSON_QUEUED, *task_id)?;
                }
                pending = *authorization == QueueAuthorization::AutoStart;
            }
            CreateUpload {
                name,
                size,
                sha256,
                destination,
                evidence,
            } => {
                if let Some(link) = evidence {
                    if !matches!(
                        destination,
                        protocol::transfer::TransferDestination::Artifact
                    ) {
                        return Err(error(
                            ErrorCode::InvalidRequest,
                            "Task evidence uploads must use artifact storage",
                        )
                        .into());
                    }
                    crate::results::validate_device_link(&tx.read(), link)?;
                }
                let record =
                    self.declare_upload(tx, name, *size, sha256, destination, caller.principal)?;
                if let Some(link) = evidence {
                    tx.put("transfer_evidence", record.transfer_id, link)?;
                }
                result = Some(CommandResult::Transfer { transfer: record });
            }
            RetryFeedbackVideo {
                video_transfer,
                size,
                sha256,
            } => {
                let transfer =
                    self.retry_feedback_video(tx, caller, *video_transfer, *size, sha256)?;
                result = Some(CommandResult::Transfer { transfer });
            }
            CreateUploadReviewed {
                task_id,
                name,
                size,
                sha256,
                destination,
                collision,
            } => {
                let chosen = match collision {
                    protocol::transfer::UploadCollision::KeepBoth { name } => name,
                    _ => name,
                };
                let link = crate::results::upload_source(&tx.read(), *task_id, destination)?;
                let record =
                    self.declare_upload(tx, chosen, *size, sha256, destination, caller.principal)?;
                if let Some(link) = link {
                    tx.put("transfer_evidence", record.transfer_id, &link)?;
                }
                tx.put("upload_collision", record.transfer_id, collision)?;
                result = Some(CommandResult::Transfer { transfer: record });
            }
            CreateDownload {
                source,
                shown_in_task,
            } => {
                let p = prepared
                    .download
                    .ok_or_else(|| error(ErrorCode::Internal, "Download preparation missing"))?;
                let record = self.declare_download(tx, p, *shown_in_task, caller.principal)?;
                // Fetched to look at or keep, what an agent made stays a
                // week longer.
                if let protocol::command::DownloadSource::Artifact { artifact_id } = source {
                    crate::expiry::seen(tx, *artifact_id, self.inner.clock.now())?;
                }
                result = Some(CommandResult::Transfer { transfer: record });
            }
            CancelTransfer { transfer_id } => {
                let _: protocol::transfer::TransferRecord =
                    tx.read().require("transfer", transfer_id)?;
                pending = true;
            }
            DeleteArtifact { artifact_id } => {
                Self::delete_artifact(tx, caller, *artifact_id)?;
                pending = true;
            }
            RegisterPreview {
                project_id,
                label,
                url,
            } => {
                let _: Project = tx.read().require("project", project_id)?;
                valid_label(label)?;
                let p = PreviewEndpoint {
                    preview_id: PreviewId::new(),
                    project_id: *project_id,
                    label: label.clone(),
                    url: crate::preview::validate(url)?.to_string(),
                    reachable: None,
                    checked_at: None,
                    automatic: false,
                    start: None,
                    start_sandboxed: None,
                };
                tx.put("preview", p.preview_id, &p)?;
                emit_previews(tx, *project_id)?;
                result = Some(CommandResult::PreviewRegistered {
                    preview_id: p.preview_id,
                });
            }
            RemovePreview { preview_id } => {
                let p: PreviewEndpoint = tx.read().require("preview", preview_id)?;
                tx.delete("preview", preview_id)?;
                emit_previews(tx, p.project_id)?;
                if p.automatic
                    && let Some(finder) = &self.inner.finder
                {
                    finder.removed(tx, &p)?;
                }
            }
            CheckPreview { preview_id, .. } => {
                let _: PreviewEndpoint = tx.read().require("preview", preview_id)?;
                pending = true;
            }
            RenameDevice { device_id, name } => {
                valid_label(name)?;
                // As at pairing: the name is shown in the owner's terminal,
                // where control characters could rewrite or hide what is printed.
                if name.chars().any(char::is_control) {
                    return Err(error(
                        ErrorCode::InvalidRequest,
                        "A device name can't contain line breaks or control characters",
                    )
                    .into());
                }
                let mut d: crate::identity::Device = tx.read().require("device", device_id)?;
                d.record.name = name.clone();
                tx.put("device", device_id, &d)?;
                crate::identity::emit_devices(tx)?;
            }
            RenameComputer { name } => {
                crate::computer_name::rename(tx, &self.inner.hostname, name)?
            }
            RevokeDevice { device_id } => {
                let mut d: crate::identity::Device = tx.read().require("device", device_id)?;
                protect_last_manager(tx, caller, &d, false)?;
                d.record.revoked_at = Some(now);
                tx.put("device", device_id, &d)?;
                crate::identity::emit_devices(tx)?;
                pending = true;
            }
            SetDeviceGrants { device_id, .. } | ChangeDeviceGrants { device_id, .. } => {
                let mut d: crate::identity::Device = tx.read().require("device", device_id)?;
                if d.record.revoked_at.is_some() {
                    return Err(error(
                        ErrorCode::Conflict,
                        "This device's access was revoked. Pair it again to give it access",
                    )
                    .into());
                }
                let grants = match &envelope.body {
                    SetDeviceGrants {
                        expected, grants, ..
                    } => {
                        if Some(&d.record.grants) != expected.as_ref() {
                            return Err(error(ErrorCode::DeviceGrantsChanged,
                                "This device's permissions changed while you were editing. Review the current permissions and save again.").into());
                        }
                        grants.clone()
                    }
                    ChangeDeviceGrants { mask, allowed, .. } => {
                        let mut grants = d.record.grants.clone();
                        grants.apply_delta(mask, *allowed);
                        grants
                    }
                    _ => unreachable!(),
                };
                protect_last_manager(tx, caller, &d, grants.admin)?;
                // Accounts is turned on at the computer, for one device at a time.
                if grants.accounts
                    && !d.record.grants.accounts
                    && caller.principal != Principal::LocalOwner
                {
                    return Err(error(
                        ErrorCode::PermissionDenied,
                        "Only the computer can give a device access to Accounts. Run “ophio devices allow <device> accounts” there.",
                    )
                    .into());
                }
                // Losing view or input ends that device's supervision and input leases.
                pending = (d.record.grants.view && !grants.view)
                    || (d.record.grants.control_input && !grants.control_input);
                d.record.grants = grants;
                tx.put("device", device_id, &d)?;
                crate::identity::emit_devices(tx)?;
            }
            ApproveChannelLink { link_code } => {
                let p: crate::identity::PendingLink = tx.read().require("link", link_code)?;
                if p.expires <= now {
                    return Err(error(ErrorCode::Expired, "Channel link expired").into());
                }
                let outcome = crate::identity::LinkOutcome {
                    channel: p.channel,
                    approved: true,
                    expires: p.expires,
                };
                let c = ChannelIdentity {
                    id: ChannelIdentityId::new(),
                    channel: p.channel,
                    external_user: p.user,
                    external_chat: p.chat,
                    display_name: p.name,
                    linked_at: now,
                    revoked_at: None,
                    grants: domain::grants::channel_defaults(),
                    project_id: None,
                };
                tx.delete("link", link_code)?;
                tx.put("link_outcome", link_code, &outcome)?;
                tx.put("channel", c.id, &c)?;
                self.emit_identities(tx)?;
            }
            RefuseChannelLink { link_code } => {
                let p: crate::identity::PendingLink = tx.read().require("link", link_code)?;
                if p.expires <= now {
                    return Err(error(ErrorCode::Expired, "Channel link expired").into());
                }
                tx.delete("link", link_code)?;
                tx.put(
                    "link_outcome",
                    link_code,
                    &crate::identity::LinkOutcome {
                        channel: p.channel,
                        approved: false,
                        expires: p.expires,
                    },
                )?;
            }
            RevokeChannelIdentity { identity_id } => {
                let mut c: ChannelIdentity = tx.read().require("channel", identity_id)?;
                c.revoked_at = Some(now);
                tx.put("channel", identity_id, &c)?;
                self.emit_identities(tx)?;
                pending = true;
            }
            SetChannelProject {
                identity_id,
                project_id,
            } => {
                let c: ChannelIdentity = tx.read().require("channel", identity_id)?;
                if c.revoked_at.is_some() {
                    return Err(error(
                        ErrorCode::Conflict,
                        "This chat's access was revoked. Link it again to choose a project",
                    )
                    .into());
                }
                if let Some(project_id) = project_id
                    && tx.read().get::<Project>("project", project_id)?.is_none()
                {
                    return Err(error(
                        ErrorCode::NotFound,
                        "That project is no longer on this computer",
                    )
                    .into());
                }
                pending = true;
            }
            RequestHumanLease { .. }
            | ReleaseLease { .. }
            | PauseInput { .. }
            | TakeOver { .. }
            | ReturnToAgent { .. }
            | StartPrivateStep { .. }
            | EndPrivateStep { .. }
            | WithdrawObservation { .. }
            | LockDesktop
            | UnlockDesktop { .. }
            | CaptureTarget { .. }
            | LibrarySave { .. }
            | LibraryCreate { .. }
            | LibraryRename { .. }
            | LibraryDelete { .. }
            | MakeReusable { .. }
            | LibraryRestore { .. }
            | CreateReusableDraft { .. }
            | LibraryRecoveryDiscard { .. }
            | CreateAgent { .. }
            | CopySetupSkill { .. }
            | ChooseSetupSkillVersion { .. }
            | OpenTerminal { .. }
            | CloseTerminal { .. }
            | RunReadinessCheck => pending = true,
            WindowAction { .. }
            | Account { .. }
            | AgentLogin { .. }
            | Github { .. }
            | Schedule { .. }
            | ScheduleTemplate { .. } => pending = true,
            StopObservedSession {
                force,
                observed_id,
                confirmed,
            } => {
                if *force {
                    return Err(error(ErrorCode::Unsupported, "Observed sessions cannot be force-stopped. Stop it in the agent’s terminal on the computer.").into());
                }
                self.admit_observed_stop(
                    tx,
                    envelope.command_id,
                    observed_id,
                    *confirmed,
                    expected,
                )?;
                pending = true;
            }
            StopChild { run_id, child_id } => {
                self.admit_child_stop(tx, *run_id, *child_id, expected)?;
                pending = true;
            }
            SetProjectStage {
                project_id,
                stage,
                note,
            } => {
                result = Some(self.set_project_stage(
                    tx,
                    caller,
                    *project_id,
                    *stage,
                    note.as_deref(),
                    expected,
                )?);
            }
        }
        if heavier
            || matches!(
                envelope.body,
                CreateTask { .. }
                    | ResumeTask { .. }
                    | QueueStart { .. }
                    | QueueEditPrompt { .. }
                    | QueueContinuation { .. }
                    | QueueSetDependencies { .. }
            )
        {
            crate::history::admit(&tx.read())?;
        }
        if matches!(
            envelope.body,
            AddProject { .. } | UpdateProjectDefaults { .. } | SetProjectStage { .. }
        ) {
            crate::history::admit_projects(&tx.read())?;
        }
        Ok((result, pending))
    }
    pub(crate) async fn execute(
        &self,
        caller: Caller,
        envelope: CommandEnvelope,
        deadline: Option<protocol::time::Timestamp>,
        receipt: CommandReceipt,
    ) {
        // Admission remains durable for recovery, but shutdown never starts a new effect.
        if *self.inner.shutdown.borrow() {
            return;
        }
        // The intent is already durable. Never retry on failure or uncertainty.
        let id = envelope.command_id;
        let outcome = self
            .execute_effect(&caller, &envelope, deadline, &receipt)
            .await;
        // The run a start admitted settles its command: as the agent
        // acknowledges it and again as it ends. Settling here as well would
        // move the command back a stage when the agent acknowledges it. A
        // task put in Next up admitted no run, so its command settles here.
        let admitted = matches!(
            envelope.body,
            Command::CreateTask { .. }
                | Command::ChecksAsk { .. }
                | Command::ResumeTask { .. }
                | Command::LiveTurn { .. }
                | Command::ReplyToScheduledRun { .. }
                | Command::QueueStart { .. }
        )
        .then(|| {
            self.read(|r| r.get::<RunId>("start_run", id))
                .ok()
                .flatten()
        })
        .flatten();
        // Starting a waiting item is done once its run is admitted: the
        // person waits on that, not on the agent.
        if outcome.is_ok()
            && admitted.is_some()
            && !matches!(envelope.body, Command::QueueStart { .. })
        {
            return;
        }
        // Only the run this command admitted. Another device may have
        // started the task again since, and that run is not this failure's.
        if let (Err(failure), Some(run_id)) = (&outcome, admitted) {
            // A Live request can expire or lose permission before execute_effect
            // even enters dispatch. A still-admitted run never reached the agent:
            // fail its message and release the writer, not a manual review.
            if let Command::LiveTurn { task_id, .. } = &envelope.body
                && self
                    .read(|r| r.require::<Run>("run", run_id))
                    .is_ok_and(|run| run.state == RunState::Admitted)
            {
                let _ = self.refuse_start(*task_id, run_id, failure.code, failure.message.clone());
            }
            let _ = self.finish_run(run_id, RunState::ReconciliationRequired, None);
            let _ = self.revoke_run(run_id).await;
        }
        let (stage, result, failure) = match outcome {
            Ok(Some(CommandResult::Intervention { receipt })) => {
                let uncertain = receipt.facts.iter().any(|fact| {
                    matches!(
                        fact.status,
                        FactStatus::Unknown | FactStatus::StillActive | FactStatus::Pending
                    )
                });
                (
                    if uncertain {
                        CommandStage::ReconciliationRequired
                    } else {
                        CommandStage::Observed
                    },
                    Some(CommandResult::Intervention { receipt }),
                    uncertain.then(|| {
                        error(
                            ErrorCode::OutcomeUnknown,
                            "Stop is not confirmed; check its receipt",
                        )
                    }),
                )
            }
            Ok(result) => (CommandStage::Observed, result, None),
            Err(e) => (
                if e.code == ErrorCode::OutcomeUnknown {
                    CommandStage::ReconciliationRequired
                } else {
                    CommandStage::Failed
                },
                None,
                Some(e),
            ),
        };
        let detail = failure.as_ref().map(|e| e.message.clone());
        let _ = self.write(|tx| {
            if let Some(mut work) = tx.read().command(id)? {
                // A late native answer can win the race between releasing the
                // send lock and recording its timeout. Keep the definite answer.
                if stage == CommandStage::ReconciliationRequired
                    && matches!(
                        envelope.body,
                        Command::LiveTurn { .. }
                            | Command::SendMessage {
                                delivery: MessageDelivery::Steer,
                                ..
                            }
                    )
                    && !work.pending
                    && matches!(work.stage, CommandStage::Observed | CommandStage::Failed)
                {
                    return Ok(());
                }
                // Settle accepted words that never reached the adapter.
                if matches!(
                    envelope.body,
                    Command::SendMessage { .. } | Command::LiveTurn { .. }
                ) {
                    if failure.is_some() {
                        self.fail_chat_turn_command(tx, id)?;
                    }
                    crate::runs::fail_undispatched_followup(tx, id, self.inner.clock.now())?;
                }
                work.pending = false;
                work.stage = stage;
                work.result = result.clone();
                work.error = failure.clone();
                tx.command(&work)?;
                tx.emit(Event::CommandProgress {
                    result,
                    error: failure,
                    command_id: id,
                    stage,
                    detail,
                })?;
            }
            Ok(())
        });
        if stage == CommandStage::Observed
            && matches!(envelope.body, Command::SendMessage { .. })
            && self.is_chat_turn_command(id).unwrap_or(false)
        {
            self.progress_queues();
        }
    }
    /// The run a start command admitted, recorded with its admission.
    fn start_run(&self, command_id: CommandId) -> Result<RunId, ProtocolError> {
        self.read(|r| r.get::<RunId>("start_run", command_id))?
            .ok_or_else(|| error(ErrorCode::Conflict, "No admitted run"))
    }
    async fn execute_effect(
        &self,
        caller: &Caller,
        envelope: &CommandEnvelope,
        deadline: Option<protocol::time::Timestamp>,
        receipt: &CommandReceipt,
    ) -> Result<Option<CommandResult>, ProtocolError> {
        use Command::*;
        // The receiver finalizes its durable reservation even when authority or
        // the command deadline was revoked between admission and dispatch.
        if matches!(envelope.body, PrepareContribution { .. })
            && let Some(CommandResult::Contribution { operation }) = &receipt.result
        {
            return self
                .execute_contribution(
                    caller,
                    &operation.operation_id,
                    envelope.command_id,
                    deadline,
                )
                .await
                .map(Some);
        }
        // A reserved Clean-up request still publishes skip results if its grant
        // or deadline changed; it checks both before any filesystem effect.
        if let ApproveCleanup { run_id, .. } = &envelope.body {
            self.execute_cleanup(caller, *run_id, envelope.command_id, deadline)
                .await?;
            return Ok(None);
        }
        // Once admitted, cleanup must still finish if the caller revokes its
        // own credential. New effects always recheck current authority.
        if !matches!(
            envelope.body,
            StopTask { .. }
                | StopChild { .. }
                | RevokeDevice { .. }
                | SetDeviceGrants { .. }
                | ChangeDeviceGrants { .. }
                | PauseInput { .. }
                | ReleaseLease { .. }
                | WithdrawObservation { .. }
                | RevokeChannelIdentity { .. }
        ) {
            self.authorize(caller, |g| domain::grants::command(g, &envelope.body))?;
        }
        if deadline.is_some_and(|t| t <= self.inner.clock.now()) {
            return Err(error(ErrorCode::Expired, "Command expired before dispatch"));
        }
        match &envelope.body {
            CreateProject { name } => {
                return self.create_project(caller, name, deadline).await.map(Some);
            }
            Voice { operation } => {
                return self
                    .voice_command(caller, operation, envelope.command_id)
                    .await;
            }
            WindowAction { control, action } => {
                return self.window_action(caller, control, action).await;
            }
            Account { action } => {
                return self.account_action(caller, action).await;
            }
            Github { action } => {
                return self.github_action(caller, action).await;
            }
            Schedule { action } => {
                return self.schedule_action(caller, envelope, action).await;
            }
            ScheduleTemplate { action } => {
                return self.template_action(caller, action).await;
            }
            AgentLogin { action } => {
                return self
                    .agent_login_action(caller, envelope.command_id, action)
                    .await;
            }
            SetConversationAccess { task_id, .. } => {
                self.apply_conversation_access(*task_id, envelope.command_id)
                    .await?;
            }
            CreateTask { .. } | ChecksAsk { .. } | ReplyToScheduledRun { .. } => {
                if let Some(CommandResult::TaskCreated {
                    task_id,
                    queue_item_id: None,
                }) = receipt.result
                {
                    self.dispatch_task(task_id, self.start_run(envelope.command_id)?)
                        .await?;
                    // A finder may have resumed Next up as it started.
                    if let CreateTask {
                        github: Some(link), ..
                    } = &envelope.body
                        && matches!(**link, protocol::github::GithubLink::Find { .. })
                    {
                        self.progress_queues();
                    }
                } else {
                    self.advance_queues().await?;
                }
            }
            LiveTurn { task_id, text, .. } => {
                let live = crate::live_turn::Live::request(caller, envelope, deadline)?;
                if let Some(run) =
                    self.read(|r| r.get::<RunId>("message_run", envelope.command_id))?
                {
                    self.send_message_with_followup(
                        caller,
                        envelope.command_id,
                        run,
                        text,
                        None,
                        MessageDelivery::Steer,
                        None,
                        Some(live),
                    )
                    .await?;
                } else {
                    self.dispatch_with_live(
                        *task_id,
                        self.start_run(envelope.command_id)?,
                        Some(live),
                    )
                    .await?;
                }
            }
            ResumeTask { task_id, .. } => {
                self.dispatch_task(*task_id, self.start_run(envelope.command_id)?)
                    .await?
            }
            SendMessage {
                text,
                bundle,
                delivery,
                ..
            } => {
                let run = self
                    .read(|r| r.get::<RunId>("message_run", envelope.command_id))?
                    .ok_or_else(|| error(ErrorCode::Conflict, "Task has no running turn"))?;
                self.send_message(
                    caller,
                    envelope.command_id,
                    run,
                    text,
                    bundle.as_deref(),
                    *delivery,
                )
                .await?
            }
            StopObservedSession { .. } => {
                return self.stop_observed(envelope.command_id).await.map(Some);
            }
            StopTask { task_id, force } => {
                if let Some(job_id) =
                    self.read(|r| r.get::<CheckJobId>("stop_check_job", envelope.command_id))?
                {
                    let same_job = self.read(|r| {
                        Ok(r.require::<Task>("task", task_id)?
                            .checking
                            .is_some_and(|detail| detail.job_id == job_id))
                    })?;
                    if same_job {
                        self.stop_task_checks(*task_id).await?;
                    }
                } else {
                    let run = self.read(|r| r.get::<RunId>("stop_run", envelope.command_id))?;
                    self.stop_task(*task_id, run, *force).await?;
                }
            }
            StopChild { run_id, child_id } => {
                return self.stop_child(*run_id, *child_id).await.map(Some);
            }
            ResolveApproval {
                approval_id,
                decision,
            } => {
                let a: Approval = self.read(|r| r.require("approval", approval_id))?;
                match a.access_request {
                    Some(_) => {
                        self.resolve_access(caller, *approval_id, decision, envelope.command_id)
                            .await?
                    }
                    None => {
                        self.resolve_approval(caller, *approval_id, decision)
                            .await?
                    }
                }
            }
            SwitchToWork { .. } => self.switch_effect(envelope.command_id).await?,
            // Resume took effect. A waiting item its agent then refused to
            // start has ended with the reason on its own task, and doesn't
            // undo the Resume.
            QueueResume { .. } => {
                if let Err(e) = self.advance_queues_apart().await? {
                    tracing::warn!(code = ?e.code, error = %e.message, "a Next up item didn't start after Resume");
                }
            }
            QueueSetAuthorization { .. } | QueueContinuation { .. } => {
                self.advance_queues().await?
            }
            CancelMessage {
                task_id,
                message_seq,
            } => self.cancel_message(*task_id, *message_seq, false).await?,
            RevokeChannelIdentity { identity_id } => self.withdraw_revoked(*identity_id).await?,
            QueueStart { item_id, .. } => {
                let task_id = self.read(|r| {
                    r.list::<QueueView>("queue")?
                        .into_iter()
                        .flat_map(|q| q.items)
                        .find(|i| i.item_id == *item_id)
                        .map(|i| i.task_id)
                        .ok_or_else(|| error(ErrorCode::NotFound, "Queue item not found").into())
                })?;
                self.dispatch_task(task_id, self.start_run(envelope.command_id)?)
                    .await?;
            }
            RevokeDevice { device_id } => self.end_device_access(*device_id).await?,
            SetDeviceGrants { device_id, .. } | ChangeDeviceGrants { device_id, .. } => {
                self.revoke_device_leases(*device_id).await?
            }
            DeleteOneOff { .. } => self.delete_one_off_folder(envelope.command_id).await?,
            CancelTransfer { transfer_id } => self.cancel_upload(caller, *transfer_id).await?,
            DeleteArtifact { .. } => self.collect_blobs().await?,
            SetChannelProject {
                identity_id,
                project_id,
            } => {
                let c: ChannelIdentity = self.read(|r| r.require("channel", identity_id))?;
                let settings = self.chat_project_settings()?;
                // The companion keeps its settings locked while it shuts down,
                // and shutdown waits for this command, so neither may wait on the other.
                let mut shutdown = self.inner.shutdown.subscribe();
                tokio::select! {
                    result = settings.set(c.channel, &c.external_chat, *project_id) => result?,
                    _ = shutdown.changed() => return Err(error(ErrorCode::Expired, "Øphio is shutting down on the computer")),
                }
            }
            CheckPreview {
                preview_id, start, ..
            } => {
                let p: PreviewEndpoint = self.read(|r| r.require("preview", preview_id))?;
                let checker = self
                    .inner
                    .preview
                    .as_ref()
                    .ok_or_else(|| unsupported("Preview checker"))?;
                let url = crate::preview::validate(&p.url)?;
                // Shown from a sandboxed turn that's still going, its server
                // answers on that sandbox's loopback.
                let sandbox = self.preview_sandbox(*preview_id);
                let addresses = crate::preview_forward::loopback_sockets(&p.url).ok();
                let sandboxed = match (sandbox, addresses) {
                    (Some(sandbox), Some(addresses)) => {
                        crate::preview_forward::in_sandbox(&*sandbox, &addresses)
                            .await
                            .is_some()
                    }
                    _ => false,
                };
                let mut reachable = sandboxed
                    || tokio::time::timeout(std::time::Duration::from_secs(5), checker.check(&url))
                        .await
                        .map_err(|_| {
                            error(ErrorCode::TemporarilyUnavailable, "Preview check timed out")
                        })??;
                let mut failed = None;
                if !reachable && *start {
                    match (self.start_preview_server(
                        caller,
                        &envelope.body,
                        &p,
                        &url,
                        checker.as_ref(),
                    ))
                    .await
                    {
                        Ok(()) => reachable = true,
                        Err(e) => failed = Some(e),
                    }
                }
                self.write(|tx| {
                    if let Some(mut current) =
                        tx.read().get::<PreviewEndpoint>("preview", preview_id)?
                    {
                        let now = self.inner.clock.now();
                        current.reachable = Some(reachable);
                        current.checked_at = Some(now);
                        tx.put("preview", preview_id, &current)?;
                        emit_previews(tx, current.project_id)?;
                        // Opened, a page an agent showed stays a week longer.
                        crate::expiry::page_seen(tx, *preview_id, false, now)?;
                    }
                    Ok(())
                })?;
                if let Some(e) = failed {
                    return Err(e);
                }
            }
            RequestHumanLease { .. }
            | ReleaseLease { .. }
            | PauseInput { .. }
            | TakeOver { .. }
            | ReturnToAgent { .. }
            | StartPrivateStep { .. }
            | EndPrivateStep { .. }
            | WithdrawObservation { .. }
            | LockDesktop
            | UnlockDesktop { .. }
            | CaptureTarget { .. } => return self.control_command(caller, &envelope.body).await,
            LibrarySave { .. }
            | LibraryCreate { .. }
            | LibraryRename { .. }
            | LibraryDelete { .. }
            | MakeReusable { .. }
            | LibraryRestore { .. }
            | CreateReusableDraft { .. }
            | LibraryRecoveryDiscard { .. }
            | CreateAgent { .. }
            | CopySetupSkill { .. }
            | ChooseSetupSkillVersion { .. }
            | OpenTerminal { .. }
            | CloseTerminal { .. }
            | RunReadinessCheck => return self.plumbing_command(caller, &envelope.body).await,
            _ => {}
        }
        Ok(None)
    }
}

/// A one-off's folder that is deleted once the one-off is forgotten.
const DELETE_FOLDER: &str = "delete_folder";
/// A late answer to a request withdrawn when its task was archived.
const ARCHIVED_LATE: &str = "This task is archived, so its request was withdrawn and nothing was changed. Bring it back from the archive and ask again if it's still needed.";
/// The state an archived task was archived from, for Undo.
const ARCHIVED_FROM: &str = "task_archived_from";

impl CompanionHub {
    /// Forget a project once nothing of its tasks is still running, so that
    /// the person can `what`.
    fn forget_project(
        &self,
        tx: &mut store::Write<'_>,
        project_id: ProjectId,
        what: &str,
    ) -> store::Result<()> {
        let p: Project = tx.read().require("project", project_id)?;
        if p.active_writer.is_some() {
            return Err(error(
                ErrorCode::Conflict,
                format!("Reconcile the active writer, then {what}"),
            )
            .into());
        }
        for task in tx
            .read()
            .list::<Task>("task")?
            .into_iter()
            .filter(|t| t.project_id == project_id)
        {
            let Some(run) = (task.current_run)
                .map(|id| tx.read().get::<Run>("run", id))
                .transpose()?
                .flatten()
            else {
                continue;
            };
            if !run.state.is_terminal() {
                return Err(error(
                    ErrorCode::Conflict,
                    format!("Finish or reconcile active runs, then {what}"),
                )
                .into());
            }
            // Stop reaches what a finished turn left through the project's
            // Next up, so the project stays until it ends.
            if crate::runs::still_finishing(&run) {
                return Err(error(
                    ErrorCode::Conflict,
                    format!("Something a task in this project started hasn’t ended yet. Stop it, or wait for it to end, then {what}."),
                )
                .into());
            }
        }
        self.forget_project_queue(tx, project_id)?;
        tx.delete("project", project_id)?;
        tx.delete("project_settings", project_id)?;
        crate::checklist::put_away(tx, project_id)?;
        Self::forget_github(tx, project_id)?;
        // What another project's new chats start with no longer names it:
        // a chat can't start reaching a project that isn't there.
        for mut other in tx.read().list::<Project>("project")? {
            let Some(access) = other.chat_access.as_ref() else {
                continue;
            };
            if !access.read.contains(&project_id) && !access.write.contains(&project_id) {
                continue;
            }
            let mut kept = access.clone();
            kept.read.retain(|id| *id != project_id);
            kept.write.retain(|id| *id != project_id);
            other.chat_access = Some(kept.normalized())
                .filter(|value| *value != protocol::access::ConversationAccess::default());
            tx.put("project", other.project_id, &other)?;
            tx.emit(Event::ProjectUpserted { project: other })?;
        }
        tx.emit(Event::ProjectRemoved { project_id })?;
        Ok(())
    }
    /// Delete a forgotten one-off's folder, and everything in it. Links in it
    /// are deleted, never followed.
    async fn delete_one_off_folder(&self, command_id: CommandId) -> Result<(), ProtocolError> {
        let Some(folder) = self.read(|r| r.get::<PathBuf>(DELETE_FOLDER, command_id))? else {
            return Ok(());
        };
        let shown = folder.display().to_string();
        let deleted = tokio::task::spawn_blocking(move || match std::fs::remove_dir_all(&folder) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        })
        .await
        .map_err(|_| crate::internal("Deleting the one-off’s folder stopped"))?;
        self.write(|tx| tx.delete(DELETE_FOLDER, command_id))?;
        deleted.map_err(|e| {
            error(
                ErrorCode::TemporarilyUnavailable,
                format!("The one-off is gone from Øphio, but its folder {shown} couldn’t be deleted: {e}. Delete what is left of it on the computer."),
            )
        })
    }
}

fn retained_envelope(
    r: &store::Read<'_>,
    envelope: &CommandEnvelope,
) -> store::Result<CommandEnvelope> {
    let approval = match &envelope.body {
        Command::ResolveApproval { approval_id, .. } => {
            r.get::<Approval>("approval", approval_id)?
        }
        _ => None,
    };
    let mut kept = envelope.without_secrets_for(approval.as_ref());
    // Content belongs only to the removable report documents. Dedupe keeps
    // an opaque digest, so withdrawal leaves no second copy in commands.
    match &mut kept.body {
        Command::SubmitReport { bundle } => {
            use sha2::Digest;
            let digest = format!("{:x}", sha2::Sha256::digest(serde_json::to_vec(bundle)?));
            let id = bundle.report_id;
            **bundle = protocol::reports::ReportBundle {
                schema: protocol::reports::REPORT_SCHEMA,
                report_id: id,
                created_at: protocol::time::Timestamp(0),
                origin: protocol::reports::ReportOrigin::Settings,
                words: None,
                signature: protocol::reports::ReportSignature {
                    code: digest,
                    screen: String::new(),
                    build: String::new(),
                },
                versions: Default::default(),
                context: Default::default(),
                phone_trail: Vec::new(),
                computer_trail: Vec::new(),
                state: None,
                crashes: Vec::new(),
                screenshot: None,
                extras: Vec::new(),
                test: None,
            };
        }
        Command::AnswerReportQuestion { answer, .. } => {
            if let Some(words) = &mut answer.words {
                use sha2::Digest;
                *words = format!("{:x}", sha2::Sha256::digest(words.as_bytes()));
            }
        }
        _ => {}
    }
    Ok(kept)
}

fn dedupe(
    r: &store::Read<'_>,
    existing: store::StoredCommand,
    caller: &Caller,
    envelope: &CommandEnvelope,
) -> Result<CommandReceipt, ProtocolError> {
    // What is kept has its secrets withheld, so compare like with like.
    if existing.principal != caller.principal
        || !existing
            .envelope
            .matches_request(&retained_envelope(r, envelope).map_err(crate::internal)?)
    {
        return Err(error(
            ErrorCode::Conflict,
            "Command id is already bound to another request",
        ));
    }
    let mut receipt = existing.receipt;
    receipt.status = ReceiptStatus::Duplicate;
    Ok(receipt)
}

/// An explicit agent choice stays within a chat and never doubles as a mode change.
fn chat_harness_change(
    task: &Task,
    harness: Option<HarnessKind>,
    changes_mode: bool,
) -> Result<(), ProtocolError> {
    if harness.is_some() && (!task.conversation || task.kind != TaskKind::Coding) {
        return Err(error(
            ErrorCode::InvalidRequest,
            "Only a chat can change agents",
        ));
    }
    if harness.is_some() && changes_mode {
        return Err(error(
            ErrorCode::InvalidRequest,
            "Change the chat's agent separately from changing its mode or asking a read-only question",
        ));
    }
    Ok(())
}

/// Whether `task` can take a read-only turn: one in its own session that only
/// reads and answers, as when the person asks what happened. Its last run
/// must have ended with a session to continue. Desktop tasks run only in
/// Work, and every run of a task linked to GitHub decides or posts there.
pub(crate) fn read_only_turn(
    r: &store::Read<'_>,
    task: &Task,
    changes_mode: bool,
) -> store::Result<()> {
    if changes_mode {
        return Err(error(
            ErrorCode::InvalidRequest,
            "A read-only turn keeps the task's mode and carries no plan",
        )
        .into());
    }
    if task.kind == TaskKind::ComputerUse || task.github.is_some() {
        return Err(unsupported("A read-only turn for this kind of task").into());
    }
    if !matches!(
        task.state,
        TaskState::Interrupted | TaskState::Completed | TaskState::Failed
    ) {
        return Err(error(
            ErrorCode::Conflict,
            "The agent can be asked once this task has stopped or finished",
        )
        .into());
    }
    let session = task
        .current_run
        .map(|id| r.get::<Run>("run", id))
        .transpose()?
        .flatten()
        .and_then(|run| run.native_session);
    if session.is_none() {
        return Err(error(
            ErrorCode::Conflict,
            "The agent's session for this task wasn't kept, so it can't be asked about it",
        )
        .into());
    }
    Ok(())
}
/// Whether `text` ends with `plan` between the markers the phone quotes a
/// carried plan with, so the agent reads exactly the plan that is recorded.
fn quotes_plan(text: &str, plan: &str) -> bool {
    let Some(head) = text
        .strip_suffix("\n--- End of plan ---")
        .and_then(|t| t.strip_suffix(plan))
        .and_then(|t| t.strip_suffix('\n'))
    else {
        return false;
    };
    !plan.trim().is_empty()
        && head
            .rsplit_once("\n\n")
            .and_then(|(_, marker)| marker.strip_prefix("--- Plan from run "))
            .and_then(|marker| marker.strip_suffix(", proposed by the agent ---"))
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}
/// Structured answers name each asked question exactly once. A question that
/// is not multi-select takes one choice: an option or the person's own words.
fn answers_fit(questions: &[ApprovalQuestion], answers: &[QuestionAnswer]) -> bool {
    answers.len() == questions.len()
        && questions.iter().all(|question| {
            let mut given = answers.iter().filter(|a| {
                a.question == question.question
                    && match &a.id {
                        Some(_) => a.id == question.id,
                        None => {
                            questions
                                .iter()
                                .filter(|q| q.question == question.question)
                                .count()
                                == 1
                        }
                    }
            });
            let (Some(answer), None) = (given.next(), given.next()) else {
                return false;
            };
            let distinct: std::collections::HashSet<_> = answer.choices.iter().collect();
            !answer.choices.is_empty()
                && distinct.len() == answer.choices.len()
                && answer
                    .choices
                    .iter()
                    .all(|choice| !choice.trim().is_empty())
                && (question.multi_select || answer.choices.len() == 1)
        })
}

pub(crate) fn ensure_unregistered(r: &store::Read<'_>, path: &Path) -> store::Result<()> {
    if r.list::<Project>("project")?
        .iter()
        .any(|p| Path::new(&p.host_path) == path)
    {
        return Err(error(ErrorCode::Conflict, "Project is already registered").into());
    }
    Ok(())
}

/// Existing folders and newly created ones become the same kind of project.
pub(crate) fn register_project(
    tx: &mut store::Write<'_>,
    path: &Path,
    name: Option<String>,
    vcs: Option<VcsInfo>,
    now: protocol::time::Timestamp,
) -> store::Result<CommandResult> {
    ensure_unregistered(&tx.read(), path)?;
    let project_id = ProjectId::new();
    let name = name.unwrap_or_else(|| {
        path.file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    });
    valid_label(&name)?;
    let project = Project {
        project_id,
        name,
        host_path: path.to_string_lossy().into_owned(),
        default_harness: None,
        default_model: None,
        default_effort: None,
        chat_access: None,
        auto_start: None,
        active_writer: None,
        vcs,
        stage: None,
        created_at: now,
        one_off: false,
        home: false,
    };
    add_project(tx, project, now)?;
    Ok(CommandResult::ProjectAdded { project_id })
}

/// What a new project's Next up used to be paused with, before anyone had
/// paused it. Never written any more; see [`settle_next_up`].
const NEVER_RESUMED: &str = "Next up starts paused. Resume it to let tasks start.";

/// Next up runs until the person pauses it, or Ophio does after a Stop or a
/// failure. It once started paused in every new project, which held work the
/// person had just started, with nobody having paused anything. One still
/// waiting on that is let run; a pause with any other reason stays.
pub(crate) fn settle_next_up(
    tx: &mut store::Write<'_>,
    now: protocol::time::Timestamp,
) -> store::Result<()> {
    for mut queue in tx.read().list::<QueueView>("queue")? {
        if !queue.paused || queue.pause_reason.as_deref() != Some(NEVER_RESUMED) {
            continue;
        }
        queue.paused = false;
        queue.pause_reason = None;
        crate::runs::bump_queue_revision(tx, &mut queue)?;
        tx.put("queue", queue.project_id, &queue)?;
        crate::runs::sync_queue_attention(tx, &queue, now)?;
        tx.emit(Event::QueueChanged { queue })?;
    }
    Ok(())
}

/// Register a project with its Next up, empty and ready to run: adding a
/// project starts nothing, and what is put there later starts as asked.
fn add_project(
    tx: &mut store::Write<'_>,
    project: Project,
    now: protocol::time::Timestamp,
) -> store::Result<()> {
    ensure_location_idle(&tx.read(), Path::new(&project.host_path))?;
    let project_id = project.project_id;
    tx.put("project", project_id, &project)?;
    tx.emit(Event::ProjectUpserted { project })?;
    let queue = QueueView {
        project_id,
        revision: 1,
        paused: false,
        pause_reason: None,
        writer: None,
        items: Vec::new(),
    };
    tx.put("queue", project_id, &queue)?;
    crate::runs::sync_queue_attention(tx, &queue, now)?;
    tx.emit(Event::QueueChanged { queue })?;
    Ok(())
}

/// Every computer has the person's home folder as Home, a place to work
/// apart from their projects. Made when Øphio first starts with one, and
/// kept at the home folder if that moves.
pub(crate) fn settle_home(
    tx: &mut store::Write<'_>,
    home: Option<&std::path::Path>,
    now: protocol::time::Timestamp,
) -> store::Result<()> {
    let Some(path) = home.and_then(|h| h.to_str()) else {
        return Ok(());
    };
    match tx
        .read()
        .list::<Project>("project")?
        .into_iter()
        .find(|p| p.home)
    {
        Some(p) if p.host_path == path => Ok(()),
        Some(mut project) => {
            ensure_location_idle(&tx.read(), Path::new(path))?;
            project.host_path = path.into();
            tx.put("project", project.project_id, &project)?;
            tx.emit(Event::ProjectUpserted { project })?;
            Ok(())
        }
        None => {
            let project = Project {
                project_id: ProjectId::new(),
                name: "Home".into(),
                host_path: path.into(),
                default_harness: None,
                default_model: None,
                default_effort: None,
                chat_access: None,
                auto_start: None,
                active_writer: None,
                vcs: None,
                stage: None,
                created_at: now,
                one_off: false,
                home: true,
            };
            add_project(tx, project, now)
        }
    }
}

/// Refuses what would send a file of Home's to or from the phone: the home
/// folder holds the person's keys and Øphio's own files.
pub(crate) fn not_home(project: &Project) -> Result<(), ProtocolError> {
    if project.home {
        return Err(error(
            ErrorCode::PathNotAllowed,
            "Files in your home folder aren’t sent to or from the phone. Choose a project’s folder, or Library’s.",
        ));
    }
    Ok(())
}

pub(crate) fn valid_label(s: &str) -> Result<(), ProtocolError> {
    if s.trim().is_empty() || s.len() > 512 || s.contains('\0') {
        Err(error(
            ErrorCode::InvalidRequest,
            "Label is empty or too long",
        ))
    } else {
        Ok(())
    }
}
pub(crate) fn emit_previews(tx: &mut store::Write<'_>, project_id: ProjectId) -> store::Result<()> {
    let previews = tx
        .read()
        .list::<PreviewEndpoint>("preview")?
        .into_iter()
        .filter(|p| p.project_id == project_id)
        .collect();
    tx.emit(Event::PreviewsChanged {
        project_id,
        previews,
    })?;
    Ok(())
}

impl CompanionHub {
    /// Project downloads and uploads reach everything under a project's
    /// folder. The whole disk, the home folder and Ophio's own folders are
    /// not a project.
    pub(crate) fn project_folder(&self, path: &std::path::Path) -> Result<(), ProtocolError> {
        let refuse = |message: &str| Err(error(ErrorCode::PathNotAllowed, message));
        if path.parent().is_none() {
            return refuse(
                "That’s the top of the computer’s disk. Choose the project’s own folder.",
            );
        }
        if self.inner.home.as_deref() == Some(path) {
            return refuse("That’s the home folder. Choose the project’s own folder inside it.");
        }
        if self
            .inner
            .private
            .iter()
            .any(|own| own.starts_with(path) || path.starts_with(own))
        {
            return refuse(
                "Øphio keeps its own files in that folder. Choose the project’s own folder.",
            );
        }
        if self
            .inner
            .home
            .as_deref()
            .is_some_and(|home| home.starts_with(path))
        {
            return refuse("That folder holds the home folder. Choose the project’s own folder.");
        }
        Ok(())
    }
}

async fn vcs_info(path: &std::path::Path) -> Option<VcsInfo> {
    use crate::git::output as git;
    let head = git(path, &["rev-parse", "HEAD"]).await?;
    let branch = git(path, &["symbolic-ref", "--quiet", "--short", "HEAD"]).await;
    let changed = git(path, &crate::git::CHANGED).await?;
    Some(VcsInfo {
        kind: "git".into(),
        branch,
        head: Some(head),
        dirty_files: changed.lines().count() as u32,
    })
}

/// Checked under the same write transaction as the grant/revocation mutation.
fn protect_last_manager(
    tx: &store::Write<'_>,
    caller: &Caller,
    device: &crate::identity::Device,
    remains_manager: bool,
) -> store::Result<()> {
    if caller.principal == Principal::LocalOwner
        || remains_manager
        || device.record.revoked_at.is_some()
        || !device.record.grants.admin
    {
        return Ok(());
    }
    let others: Vec<_> = tx
        .read()
        .list::<crate::identity::Device>("device")?
        .into_iter()
        .filter(|d| d.record.device_id != device.record.device_id && d.record.revoked_at.is_none())
        .collect();
    if !others.is_empty() && !others.iter().any(|d| d.record.grants.admin) {
        return Err(error(
            ErrorCode::LastManager,
            "Give another device Manage access first",
        )
        .into());
    }
    Ok(())
}

/// Counts the bytes written to it and keeps none.
struct Counted(usize);
impl std::io::Write for Counted {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0 += bytes.len();
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// The review whose findings the verifier created under `command_id` is to
/// check, while they wait for it.
fn verified_review(r: &store::Read<'_>, command_id: CommandId) -> store::Result<Option<TaskId>> {
    let waiting = r.list::<crate::review_loop::Verifying>(crate::review_loop::VERIFYING)?;
    Ok((waiting.into_iter())
        .find(|v| v.command_id == command_id)
        .map(|v| v.review))
}

/// What to tell the person when an agent they asked for is signed out. The
/// phone shows this as it is and may add a sentence after it ("Your text is
/// still here."), so it is whole sentences that end with a full stop. Where
/// the computer manages accounts, the phone can sign it in again itself.
fn signed_out_message(
    kind: protocol::capability::HarnessKind,
    name: &str,
    remedy: &str,
    from_phone: bool,
) -> String {
    let remedy = remedy.trim().trim_end_matches('.').trim();
    let how = match remedy.chars().next() {
        Some(first) => format!("{}{}", first.to_lowercase(), &remedy[first.len_utf8()..]),
        None => match kind {
            protocol::capability::HarnessKind::Codex => {
                "run codex login on the computer".to_owned()
            }
            _ => "run claude auth login on the computer".to_owned(),
        },
    };
    if from_phone {
        return format!(
            "{name} isn't signed in on this computer. Sign it in again from your phone, in Settings › Accounts, or {how}."
        );
    }
    format!(
        "{name} isn't signed in on this computer. To sign in, {how}. You can also run {program} setup on the computer and choose Sign in to {name}.",
        program = ports::PROGRAM_NAME
    )
}

#[cfg(test)]
mod signed_out_tests {
    use super::*;

    #[test]
    fn a_signed_out_agent_is_told_how_to_sign_in() {
        assert_eq!(
            signed_out_message(
                protocol::capability::HarnessKind::ClaudeCode,
                "Claude Code",
                "Run claude auth login on the computer",
                false
            ),
            "Claude Code isn't signed in on this computer. To sign in, run claude auth login on the computer. You can also run ophio setup on the computer and choose Sign in to Claude Code."
        );
        assert_eq!(
            signed_out_message(
                protocol::capability::HarnessKind::ClaudeCode,
                "Claude Code",
                "Run claude auth login on the computer",
                true
            ),
            "Claude Code isn't signed in on this computer. Sign it in again from your phone, in Settings › Accounts, or run claude auth login on the computer."
        );
        assert_eq!(
            signed_out_message(
                protocol::capability::HarnessKind::Codex,
                "Codex",
                "Run codex login on the computer.",
                false
            ),
            "Codex isn't signed in on this computer. To sign in, run codex login on the computer. You can also run ophio setup on the computer and choose Sign in to Codex."
        );
    }

    #[test]
    fn a_missing_remedy_falls_back_to_the_agents_own_command() {
        assert!(
            signed_out_message(
                protocol::capability::HarnessKind::Codex,
                "Codex",
                " ",
                false
            )
            .contains("run codex login on")
        );
        assert!(
            signed_out_message(
                protocol::capability::HarnessKind::ClaudeCode,
                "Claude Code",
                "",
                false
            )
            .contains("run claude auth login on")
        );
    }
}
