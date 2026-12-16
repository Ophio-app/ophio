// SPDX-License-Identifier: Apache-2.0
//! Only this companion code interprets a Clean-up approval. The phone cannot
//! submit a path, change an item's kind, or reuse another run's identifiers.

#[cfg(not(target_os = "linux"))]
use crate::error;
use crate::{CompanionHub, api::Caller};
#[cfg(not(target_os = "linux"))]
use protocol::ErrorCode;
use protocol::schedule_templates::RunFacts;
use protocol::schedules::{Schedule, ScheduleTarget};
use protocol::{ProtocolError, RunId, auth::Principal, model::TaskMode};

#[cfg(target_os = "linux")]
pub(crate) use linux::recover;
#[cfg(all(target_os = "linux", test))]
pub(crate) use linux::{test_claim_location, test_claim_recovery, test_release_location};

#[cfg(all(target_os = "linux", test))]
pub(crate) type CleanupPause = (std::path::PathBuf, Box<dyn FnOnce(&std::path::Path) + Send>);

/// Check this in the same store transaction that gives a task or project its folder.
pub(crate) fn ensure_location_idle(
    read: &store::Read<'_>,
    path: &std::path::Path,
) -> store::Result<()> {
    #[cfg(target_os = "linux")]
    return linux::ensure_location_idle(read, path);
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (read, path);
        Ok(())
    }
}

/// Home is a convenience workspace, not a reservation of its entire tree.
/// Targeted project-folder changes still use the path-level check above.
pub(crate) fn ensure_project_location_idle(
    read: &store::Read<'_>,
    project: &protocol::model::Project,
) -> store::Result<()> {
    if project.home {
        return Ok(());
    }
    ensure_location_idle(read, std::path::Path::new(&project.host_path))
}

/// Distinguish a cleanup hold from unrelated temporary admission failures.
pub(crate) fn location_busy(failure: &ProtocolError) -> bool {
    #[cfg(target_os = "linux")]
    return linux::location_busy(failure);
    #[cfg(not(target_os = "linux"))]
    {
        let _ = failure;
        false
    }
}

pub(crate) fn waiting_for_restart(failure: &ProtocolError) -> bool {
    #[cfg(target_os = "linux")]
    return linux::waiting_for_restart(failure);
    #[cfg(not(target_os = "linux"))]
    {
        let _ = failure;
        false
    }
}

#[cfg(target_os = "linux")]
pub(super) async fn staging_candidates(
    hub: &CompanionHub,
) -> Result<Vec<protocol::health_facts::CleanupCandidate>, ProtocolError> {
    linux::staging_candidates(hub).await
}

#[cfg(target_os = "linux")]
pub(super) async fn sweep_staging(
    hub: &CompanionHub,
    builds: Vec<std::path::PathBuf>,
) -> Result<(), ProtocolError> {
    linux::sweep_staging(hub, builds).await
}

/// The schedule's already-saved instructions are part of the opt-in. An older
/// or customized report-only copy does not silently gain removal authority.
pub(crate) fn opted_in(schedule: &Schedule) -> bool {
    cfg!(target_os = "linux")
        && schedule.target == ScheduleTarget::Computer
        && schedule.work.mode == TaskMode::Ask
        && schedule.work.facts == Some(RunFacts::CleanUp)
        && schedule
            .template
            .as_ref()
            .is_some_and(|source| source.template_id == "clean-up" && source.version == 2)
        && crate::schedule_templates::built_in("clean-up").is_some_and(|text| {
            let (_, body) = crate::launchers::frontmatter(text);
            schedule.work.prompt.trim() == body.trim()
        })
}

pub(crate) fn reserve(
    tx: &mut store::Write<'_>,
    run: RunId,
    ids: &[String],
    command: protocol::CommandId,
) -> store::Result<()> {
    #[cfg(target_os = "linux")]
    return linux::reserve(tx, run, ids, command);
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (tx, run, ids, command);
        Err(error(
            ErrorCode::InvalidRequest,
            "This computer cannot remove Clean-up items.",
        )
        .into())
    }
}

impl CompanionHub {
    pub(crate) fn finish_cleanup(&self, run: RunId, owner: Principal) {
        #[cfg(target_os = "linux")]
        {
            let hub = self.clone();
            self.spawn(async move {
                if let Err(failure) = linux::finish(&hub, run, owner).await {
                    tracing::warn!(code = ?failure.code, "Clean-up could not finish its review");
                }
            });
        }
        #[cfg(not(target_os = "linux"))]
        let _ = (run, owner);
    }

    pub(crate) async fn execute_cleanup(
        &self,
        caller: &Caller,
        run: RunId,
        command: protocol::CommandId,
        deadline: Option<protocol::time::Timestamp>,
    ) -> Result<(), ProtocolError> {
        #[cfg(target_os = "linux")]
        return linux::execute(self, caller, run, command, deadline).await;
        #[cfg(not(target_os = "linux"))]
        {
            let _ = (caller, run, command, deadline);
            Err(error(
                ErrorCode::InvalidRequest,
                "This computer cannot remove Clean-up items.",
            ))
        }
    }
}

#[cfg(target_os = "linux")]
mod linux;
