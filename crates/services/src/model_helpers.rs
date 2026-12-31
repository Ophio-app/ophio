// SPDX-License-Identifier: Apache-2.0
//! The only entry to managed model helpers. The parent holds the bridge
//! credential; the child has no bridge, accounts grant, or additional path.
use crate::{
    CompanionHub,
    agent_browser::harness_name,
    error,
    model_helper_run::HelperRunSet,
    model_tools::{self, UnavailableHelper},
};
use ports::{
    PromptInput, RunSpec,
    bridge::valid_helper_prompt,
    sandbox::{Reach, SandboxSpec, Sandboxes},
};
use protocol::{
    ErrorCode, ProtocolError, RunId, TaskId,
    accounts::{AccountSignInMethod, AccountState},
    capability::HarnessKind,
    model::{LaunchPolicy, Project, Run, RunState, Task, TaskMode},
    model_tools::HelperChoice,
};
use std::{
    fs::File,
    io::{Read, Seek},
    path::{Path, PathBuf},
    sync::Arc,
};

const SAME_TOOL: &str = "This run is sandboxed, so it can only use helpers from its own tool. Start a run without the sandbox, or pick a helper from the same tool.";
const EXPIRED: &str = "The parent run is no longer active.";

pub(crate) struct ParentHelpers {
    task: TaskId,
    harness: HarnessKind,
    sandboxed: bool,
    parent_policy: Option<LaunchPolicy>,
    cwd: PathBuf,
    choices: Vec<HelperChoice>,
    unavailable: Vec<UnavailableHelper>,
    runs: HelperRunSet,
}

fn check_profile(
    sandboxed: bool,
    parent: HarnessKind,
    helper: HarnessKind,
) -> Result<(), ProtocolError> {
    if sandboxed && parent != helper {
        // An ordinary native login is readable in its tool's sandbox. Giving
        // a sibling a different login can disclose a credential the parent
        // cannot read. Narrowing the sibling's project access doesn't fix it.
        return Err(error(ErrorCode::PermissionDenied, SAME_TOOL));
    }
    Ok(())
}

pub(crate) fn can_write_project(reach: &Reach, cwd: &Path) -> bool {
    reach.whole_write
        || reach
            .write
            .iter()
            .any(|path| path.canonicalize().is_ok_and(|path| cwd.starts_with(path)))
}

/// Use only known native modes which already allow unattended project edits.
/// A Claude AcceptEdits parent does not get a Codex shell by delegation.
fn child_edit_policy(parent: Option<LaunchPolicy>, child: HarnessKind) -> Option<LaunchPolicy> {
    match (parent?, child) {
        (
            LaunchPolicy::AcceptEdits
            | LaunchPolicy::BypassPermissions
            | LaunchPolicy::Sandboxed
            | LaunchPolicy::Standard,
            HarnessKind::ClaudeCode,
        ) => Some(LaunchPolicy::AcceptEdits),
        (
            LaunchPolicy::BypassPermissions | LaunchPolicy::Sandboxed | LaunchPolicy::Standard,
            HarnessKind::Codex,
        ) => Some(LaunchPolicy::Sandboxed),
        _ => None,
    }
}

fn parent_edit_policy(
    harness: HarnessKind,
    launched: TaskMode,
    policy: Option<LaunchPolicy>,
    writer: bool,
    project_write: bool,
) -> Option<LaunchPolicy> {
    if launched != TaskMode::Work || !writer || !project_write {
        return None;
    }
    policy.filter(|p| {
        matches!(
            (harness, p),
            (_, LaunchPolicy::BypassPermissions)
                | (HarnessKind::ClaudeCode, LaunchPolicy::AcceptEdits)
                | (
                    HarnessKind::Codex,
                    LaunchPolicy::Sandboxed | LaunchPolicy::Standard
                )
        )
    })
}

pub(crate) struct HelperParentLaunch<'a> {
    pub sandboxed: bool,
    pub mode: TaskMode,
    pub launch_policy: Option<LaunchPolicy>,
    pub reach: Option<&'a Reach>,
}

fn project_only(write: Option<&Path>) -> Reach {
    // A sandbox always grants its start folder read access; no siblings,
    // home, arbitrary egress, or live mounts are inherited from the parent.
    Reach {
        read: Vec::new(),
        write: write.into_iter().map(Path::to_owned).collect(),
        whole_read: false,
        whole_write: false,
        internet: false,
        local_network: false,
    }
}

impl CompanionHub {
    pub(crate) fn install_model_helpers(
        &self,
        id: RunId,
        task: &Task,
        project: &Project,
        launch: HelperParentLaunch<'_>,
        choices: Vec<HelperChoice>,
        unavailable: Vec<UnavailableHelper>,
    ) -> Result<(), ProtocolError> {
        let cwd = Path::new(&project.host_path).canonicalize().map_err(|_| {
            error(
                ErrorCode::NotFound,
                "Ophio cannot open the parent's project folder for its helpers.",
            )
        })?;
        self.write(|tx| {
            let r = tx.read();
            if crate::runs::stopped(&r, id)?
                || r.get::<crate::bridge::TokenRecord>("run_token", id)?
                    .is_none()
            {
                return Err(error(ErrorCode::Expired, EXPIRED).into());
            }
            let mut parents = self.inner.model_helpers.lock().unwrap();
            if parents.contains_key(&id) {
                return Err(error(
                    ErrorCode::Conflict,
                    "Helper access is already fixed for this run.",
                )
                .into());
            }
            let run: Run = r.require("run", id)?;
            let scope = Arc::new(ParentHelpers {
                task: task.task_id,
                harness: task.harness,
                sandboxed: launch.sandboxed,
                parent_policy: parent_edit_policy(
                    task.harness,
                    launch.mode,
                    launch.launch_policy,
                    run.holds_writer,
                    launch
                        .reach
                        .is_none_or(|reach| can_write_project(reach, &cwd)),
                ),
                cwd,
                runs: HelperRunSet::new(id, choices.clone()),
                choices,
                unavailable,
            });
            parents.insert(id, scope);
            Ok(())
        })
    }

    pub(crate) fn model_helpers_lose_writes(&self, id: RunId, reach: &Reach) -> bool {
        self.inner
            .model_helpers
            .lock()
            .unwrap()
            .get(&id)
            .is_some_and(|scope| {
                scope.parent_policy.is_some() && !can_write_project(reach, &scope.cwd)
            })
    }

    pub(crate) fn close_model_helpers(&self, id: RunId) {
        if let Some(scope) = self.inner.model_helpers.lock().unwrap().get(&id) {
            scope.runs.close();
        }
    }

    pub(crate) async fn stop_model_helpers(&self, id: RunId) -> Result<(), ProtocolError> {
        let scope = self.inner.model_helpers.lock().unwrap().get(&id).cloned();
        if let Some(scope) = scope {
            scope.runs.stop_all().await?;
            self.inner.model_helpers.lock().unwrap().remove(&id);
        }
        Ok(())
    }

    /// Run `id`'s turn is ending while its process goes on. Its helpers stop
    /// with the turn; what it may start is kept for a message that resumes it.
    pub(crate) fn rest_model_helpers(&self, id: RunId) {
        let Some(scope) = self.inner.model_helpers.lock().unwrap().get(&id).cloned() else {
            return;
        };
        let rested = Arc::new(ParentHelpers {
            task: scope.task,
            harness: scope.harness,
            sandboxed: scope.sandboxed,
            parent_policy: scope.parent_policy,
            cwd: scope.cwd.clone(),
            choices: scope.choices.clone(),
            unavailable: scope.unavailable.clone(),
            runs: HelperRunSet::new(id, scope.choices.clone()),
        });
        (self.inner.resting_helpers.lock().unwrap()).insert(id, rested);
    }

    /// Run `id` works again: it may start the helpers it could before.
    pub(crate) fn resume_model_helpers(&self, id: RunId) {
        let Some(scope) = self.inner.resting_helpers.lock().unwrap().remove(&id) else {
            return;
        };
        (self.inner.model_helpers.lock().unwrap())
            .entry(id)
            .or_insert(scope);
    }

    pub(crate) async fn run_model_helper(
        &self,
        id: RunId,
        slot: Option<u8>,
        prompt: Option<String>,
    ) -> Result<String, ProtocolError> {
        let scope = self
            .inner
            .model_helpers
            .lock()
            .unwrap()
            .get(&id)
            .cloned()
            .ok_or_else(|| error(ErrorCode::Expired, EXPIRED))?;
        let (project, infos, parent_policy) = self.read(|r| {
            let parent: Run = r.require("run", id)?;
            if parent.task_id != scope.task
                || !matches!(
                    parent.state,
                    RunState::Dispatching
                        | RunState::Working
                        | RunState::AwaitingInput
                        | RunState::AwaitingApproval
                )
                || crate::runs::stopped(r, id)?
                || r.get::<crate::bridge::TokenRecord>("run_token", id)?
                    .is_none()
            {
                return Err(error(ErrorCode::Expired, EXPIRED).into());
            }
            let task: Task = r.require("task", scope.task)?;
            let project: Project = r.require("project", task.project_id)?;
            let infos: Vec<protocol::capability::HarnessInfo> =
                r.get("meta", crate::CATALOG)?.unwrap_or_default();
            let parent_policy = if parent.holds_writer && scope.parent_policy.is_some() {
                let access = crate::access::launch_access(task.access.as_ref());
                let actual_reach = self.conversation_reach(r, &task, id, &access)?;
                scope
                    .parent_policy
                    .filter(|_| can_write_project(&actual_reach, &scope.cwd))
            } else {
                None
            };
            Ok((project, infos, parent_policy))
        })?;
        let (slot, prompt) = match (slot, prompt) {
            (None, None) => {
                let mut lines = vec!["Allowed helpers for this run. No helper can ask for approvals or get access not already allowed for this run.".to_owned()];
                for (index, choice) in scope.choices.iter().enumerate() {
                    let harness = infos.iter().find(|h| h.kind == choice.harness);
                    let name = harness
                        .map_or_else(|| harness_name(choice.harness), |h| h.display_name.as_str());
                    let reason = check_profile(scope.sandboxed, scope.harness, choice.harness)
                        .and_then(|_| model_tools::target(&infos, choice, false))
                        .err();
                    lines.push(format!(
                        "{}. {} in {} ({} effort; {}){}",
                        index + 1,
                        choice.model,
                        name,
                        choice.effort.as_deref().unwrap_or("tool default"),
                        if child_edit_policy(parent_policy, choice.harness).is_some() {
                            "may edit this project"
                        } else {
                            "read-only"
                        },
                        reason
                            .map_or_else(String::new, |e| format!(" — unavailable: {}", e.message))
                    ));
                }
                for UnavailableHelper { choice, reason } in &scope.unavailable {
                    lines.push(format!(
                        "{} in {} ({} effort) — unavailable for this run: {reason}",
                        choice.model,
                        harness_name(choice.harness),
                        choice.effort.as_deref().unwrap_or("tool default"),
                    ));
                }
                return Ok(lines.join("\n"));
            }
            (Some(slot), Some(prompt)) if slot > 0 && valid_helper_prompt(&prompt) => {
                (usize::from(slot) - 1, prompt)
            }
            _ => {
                return Err(error(
                    ErrorCode::InvalidRequest,
                    "Leave both fields out to list helpers, or give one allowed slot and a short prompt.",
                ));
            }
        };
        let choice = scope.choices.get(slot).ok_or_else(|| {
            error(
                ErrorCode::PermissionDenied,
                "That helper slot was not allowed for this run.",
            )
        })?;
        check_profile(scope.sandboxed, scope.harness, choice.harness)?;
        model_tools::target(&infos, choice, false)?;
        if choice.harness == HarnessKind::Antigravity {
            self.antigravity_helper_account().await?;
        }
        let adapter = self
            .inner
            .harnesses
            .iter()
            .find(|a| a.kind() == choice.harness)
            .cloned()
            .ok_or_else(|| {
                error(
                    ErrorCode::Unsupported,
                    "This helper's tool is not available on the computer.",
                )
            })?;
        // Read the managed native binary's account and catalog before spending
        // any tokens: a tool signed out since the rules were saved, or one
        // that can't be held to the helper's limits here, is refused now.
        let mut current = vec![adapter.probe().await];
        model_tools::advertise_helper_support(
            &mut current[0],
            true,
            self.inner.sandboxes.as_deref(),
        );
        model_tools::target(&current, choice, false)?;
        let cwd = Path::new(&project.host_path).canonicalize().map_err(|_| {
            error(
                ErrorCode::NotFound,
                "The project folder is no longer available.",
            )
        })?;
        if cwd != scope.cwd {
            return Err(error(
                ErrorCode::Conflict,
                "The project folder changed after the parent run started. Start a new run to use helpers.",
            ));
        }
        let temp = tempfile::Builder::new()
            .prefix("helper-")
            .tempdir_in(&self.inner.data)
            .map_err(|_| {
                error(
                    ErrorCode::Internal,
                    "Ophio could not create private helper state.",
                )
            })?;
        let edit = child_edit_policy(parent_policy, choice.harness);
        let sandboxes = self.inner.sandboxes.clone().ok_or_else(|| {
            error(
                ErrorCode::Unsupported,
                "This computer cannot isolate managed helpers.",
            )
        })?;
        let temp = HelperState {
            folder: Some(temp),
            sandboxes: sandboxes.clone(),
        };
        let sandbox = sandboxes
            .create_helper(SandboxSpec {
                offline: false,
                reach: project_only(edit.map(|_| cwd.as_path())),
                harness: choice.harness,
                cwd: cwd.clone(),
                state: temp.path().into(),
                always: Vec::new(),
                programs: Vec::new(),
                candidates: Vec::new(),
                private: self.inner.private.clone(),
                given: Vec::new(),
                on_blocked: None,
                relay: None,
            })
            .map_err(|_| {
                error(
                    ErrorCode::Unsupported,
                    "Ophio could not safely isolate this helper. Nothing was sent.",
                )
            })?;
        // Antigravity's helper is given part of the Google sign-in as it
        // starts, not the person's file; what it was given is read after.
        let mut login = match choice.harness {
            HarnessKind::Antigravity => None,
            _ => Some(sandbox.helper_login_file().ok_or_else(login_unavailable)?),
        };
        let helper = sandbox.clone();
        let mut secrets = match &mut login {
            Some(login) => login_secrets(choice.harness, login)?,
            None => Vec::new(),
        };
        let spec = RunSpec {
            run_id: RunId::new(),
            // The parent agent asked for this helper, not the person.
            started_by: ports::RunStarter::Agent,
            task_id: scope.task,
            mode: if edit.is_some() {
                TaskMode::Work
            } else {
                TaskMode::Ask
            },
            cwd,
            prompt: PromptInput {
                feedback: None,
                text: format!(
                    "{instruction} Never ask for approval, start tools outside this run, or expose credentials. Put your complete answer in your final reply.\n\n{prompt}",
                    instruction = if edit.is_some() {
                        "Do only the work the parent agent requests in this project. Do not make unrelated edits."
                    } else {
                        "Answer the parent agent's question using only this project. Do not change any files."
                    }
                ),
                images: Vec::new(),
                media: vec![],
            },
            model: Some(choice.model.clone()),
            effort: choice.effort.clone(),
            launch_policy: edit,
            helper_policy: Some(Vec::new()),
            resume_session: None,
            fork_from: None,
            resume_from_mode: None,
            mission: None,
            branch: None,
            start: None,
            bridge: None,
            project_settings: false,
            env: Default::default(),
            github: None,
            scratch: None,
            attached: None,
            questions: false,
            sandbox: Some(sandbox),
            web: false,
            disabled: self.disabled_for_run(&crate::disabled::RunPlace {
                cwd: &scope.cwd,
                project_ids: self.projects_at(&scope.cwd)?,
                project_settings: false,
            })?,
        };
        // Keep the private native state alive as long as the worker, even if
        // the bridge call is cancelled before the process teardown finishes.
        let answer = scope.runs.run(adapter, slot, spec, temp).await?;
        // Include both the original secrets and any saved refresh. The open
        // file is the same inode even if a host sign-in replaces its name.
        let unverified = || {
            error(
                ErrorCode::NativeFailure,
                "Ophio could not verify that the helper’s answer was free of sign-in secrets. Its answer was not sent.",
            )
        };
        if let Some(login) = &mut login {
            let renewed = login_secrets(choice.harness, login).map_err(|_| unverified())?;
            secrets.extend(renewed);
        }
        // A helper given a copy of its sign-in (Codex on Linux) saves a
        // renewal there, by a new file the open one above never sees.
        // Antigravity's is what it was given, and must be there.
        match helper.helper_renewed_login().map_err(|_| unverified())? {
            Some(mut copy) => {
                secrets.extend(login_secrets(choice.harness, &mut copy).map_err(|_| unverified())?);
            }
            None if login.is_none() => return Err(unverified()),
            None => {}
        }
        // A helper kept in step may have been handed a renewal another run
        // made while it ran.
        for mut held in helper.helper_held_logins().map_err(|_| unverified())? {
            secrets.extend(login_secrets(choice.harness, &mut held).map_err(|_| unverified())?);
        }
        Ok(self.masked_message_with(id, answer, secrets))
    }

    /// Antigravity's helper runs on its Google sign-in, so it follows the
    /// Accounts screen: one paused there, or set to use an API key, is
    /// refused before agy starts.
    async fn antigravity_helper_account(&self) -> Result<(), ProtocolError> {
        let Some(accounts) = &self.inner.accounts else {
            return Ok(());
        };
        let view = accounts.view().await;
        let Some(account) = view
            .accounts
            .iter()
            .find(|a| a.account_id == ::accounts::antigravity::ANTIGRAVITY_ACCOUNT)
        else {
            return Ok(());
        };
        if account.state == AccountState::Paused {
            return Err(error(
                ErrorCode::TemporarilyUnavailable,
                "Antigravity is paused in Accounts. Resume it there to use it as a helper.",
            ));
        }
        if account.sign_in_method == Some(AccountSignInMethod::GeminiApiKey) {
            return Err(error(
                ErrorCode::Unsupported,
                "Antigravity is set to use a Gemini API key in Accounts, and an Antigravity helper runs only on a Google sign-in. Switch it to Google there to use it as a helper.",
            ));
        }
        Ok(())
    }
}

/// A helper's private state folder, held until its worker ends, then
/// settled before it is removed ([`Sandboxes::settle`]): a sign-in the
/// helper renewed goes back first. One that can't go back yet keeps the
/// folder, for [`sweep_helper_state`] to settle as Ophio next starts.
///
/// Dropping it reads and may replace the person's sign-in file under a lock
/// on its folder, which another run holds only while it does the same, so
/// it is dropped on a blocking thread (see `model_helper_run`).
struct HelperState {
    folder: Option<tempfile::TempDir>,
    sandboxes: Arc<dyn Sandboxes>,
}

impl HelperState {
    fn path(&self) -> &Path {
        self.folder.as_ref().expect("held until dropped").path()
    }
}

impl Drop for HelperState {
    fn drop(&mut self) {
        let Some(folder) = self.folder.take() else {
            return;
        };
        if let Err(err) = self.sandboxes.settle(folder.path()) {
            tracing::warn!(%err, "a helper's renewed sign-in couldn't go back yet; its private state is kept until Ophio next starts");
            let _ = folder.keep();
        }
    }
}

/// How long a helper's state folder is kept while its renewed sign-in can't
/// go back, from the helper's last change to it.
///
/// A renewal stays owed only while the person's sign-in file still holds
/// what the helper was given and can't be read or replaced: one signed in
/// again or out since settles at once. A week of starts is time for a full
/// disk, a changed permission or a moment's race to pass. A file that has
/// failed that long is one the person's agent can't use either, so they
/// must sign in again whatever is kept, and a copy of their sign-in
/// shouldn't wait in Ophio's data for longer than that.
const UNSETTLED_KEPT: std::time::Duration = std::time::Duration::from_secs(7 * 24 * 60 * 60);

/// Removes the private state folders helpers left in `data` when Ophio
/// stopped without cleaning up, as after a crash, or when a helper's renewed
/// sign-in couldn't go back as it ended. Each is settled first by `settle`
/// ([`Sandboxes::settle`]), so a renewal in it goes back; one that still
/// can't stays for the next start, up to [`UNSETTLED_KEPT`] since the helper
/// last changed it, and is then removed, renewal and all. An Antigravity
/// helper's holds a copy of
/// the Google sign-in's access token, which mustn't outlive it. Run at
/// startup, under the data folder's lock and before any run, so none of
/// these belongs to a helper still going. Only folders named as helper state
/// is ([`tempfile`]'s six random characters after "helper-") are removed; a
/// link is left alone.
pub(crate) fn sweep_helper_state(data: &Path, settle: impl Fn(&Path) -> std::io::Result<()>) {
    let Ok(entries) = std::fs::read_dir(data) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let is_state = name
            .to_str()
            .and_then(|name| name.strip_prefix("helper-"))
            .is_some_and(|rest| rest.len() == 6 && rest.bytes().all(|b| b.is_ascii_alphanumeric()));
        if !is_state || !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            continue;
        }
        if let Err(err) = settle(&entry.path()) {
            let idle = entry
                .metadata()
                .and_then(|found| found.modified())
                .ok()
                .and_then(|changed| changed.elapsed().ok());
            if !idle.is_some_and(|idle| idle >= UNSETTLED_KEPT) {
                tracing::warn!(?name, %err, "a helper's renewed sign-in couldn't go back yet; its private state is kept");
                continue;
            }
            tracing::warn!(?name, %err, "a helper's renewed sign-in couldn't go back for a week; its private state is removed, and the person may have to sign in again");
        }
        if let Err(err) = std::fs::remove_dir_all(entry.path()) {
            tracing::warn!(?name, %err, "could not remove a helper's leftover state");
        }
    }
}

fn login_unavailable() -> ProtocolError {
    error(
        ErrorCode::TemporarilyUnavailable,
        "Ophio could not read the helper tool’s native sign-in file. Nothing was sent to the helper.",
    )
}

/// Read only known fields in the exact one-file provider mount. Invalid,
/// unreadable or unrecognized data must not let an answer bypass redaction.
fn login_secrets(harness: HarnessKind, file: &mut File) -> Result<Vec<String>, ProtocolError> {
    const MAX_FILE_BYTES: u64 = 256 * 1024;
    let fields: &[&str] = match harness {
        HarnessKind::ClaudeCode => &["/claudeAiOauth/accessToken", "/claudeAiOauth/refreshToken"],
        HarnessKind::Codex => &[
            "/tokens/access_token",
            "/tokens/refresh_token",
            "/tokens/id_token",
            "/OPENAI_API_KEY",
            "/personal_access_token",
        ],
        // Only ever the access token: see the sandbox's Google sign-in.
        HarnessKind::Antigravity => &["/token/access_token"],
        _ => return Err(login_unavailable()),
    };
    let mut bytes = zeroize::Zeroizing::new(Vec::new());
    file.rewind().map_err(|_| login_unavailable())?;
    file.take(MAX_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| login_unavailable())?;
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err(login_unavailable());
    }
    let mut login: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(|_| login_unavailable())?;
    let mut secrets = Vec::new();
    for field in fields {
        match login.pointer_mut(field) {
            None | Some(serde_json::Value::Null) => {}
            Some(serde_json::Value::String(value)) if value.is_empty() => {}
            Some(serde_json::Value::String(value)) if ports::accounts::maskable(value) => {
                secrets.push(std::mem::take(value));
            }
            _ => return Err(login_unavailable()),
        }
    }
    if secrets.is_empty() {
        return Err(login_unavailable());
    }
    Ok(secrets)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helper_state_a_crash_left_is_removed_at_startup() {
        let data = tempfile::tempdir().unwrap();
        let left = tempfile::Builder::new()
            .prefix("helper-")
            .tempdir_in(data.path())
            .unwrap()
            .keep();
        std::fs::create_dir(left.join("gemini")).unwrap();
        std::fs::write(left.join("gemini/token.json"), "synthetic").unwrap();
        // Everything else in the data folder stays.
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("kept"), "kept").unwrap();
        std::fs::create_dir(data.path().join("helper-notes")).unwrap();
        std::fs::create_dir(data.path().join("sandboxes")).unwrap();
        std::fs::write(data.path().join("helper-abcdef"), "a file").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(outside.path(), data.path().join("helper-linked")).unwrap();
        sweep_helper_state(data.path(), |_| Ok(()));
        assert!(!left.exists());
        assert!(data.path().join("helper-notes").is_dir());
        assert!(data.path().join("sandboxes").is_dir());
        assert!(data.path().join("helper-abcdef").is_file());
        assert!(outside.path().join("kept").is_file());
    }

    /// Settles a state folder as told: `Err` when a renewal in it couldn't
    /// go back yet.
    #[derive(Debug)]
    struct Settling(bool);
    #[async_trait::async_trait]
    impl Sandboxes for Settling {
        fn availability(&self) -> protocol::capability::Availability {
            protocol::capability::Availability::Available
        }
        fn create(
            &self,
            _: SandboxSpec,
        ) -> Result<Arc<dyn ports::sandbox::Sandbox>, ports::HarnessError> {
            unreachable!("only settles")
        }
        fn settle(&self, state: &Path) -> std::io::Result<()> {
            assert!(
                state.join("sign-in-given").is_file(),
                "settled before it goes"
            );
            if self.0 {
                Ok(())
            } else {
                Err(std::io::Error::other("couldn't go back yet"))
            }
        }
    }

    fn helper_state(data: &Path) -> tempfile::TempDir {
        let state = tempfile::Builder::new()
            .prefix("helper-")
            .tempdir_in(data)
            .unwrap();
        std::fs::write(state.path().join("sign-in-given"), "synthetic").unwrap();
        state
    }

    #[test]
    fn a_helpers_state_with_a_renewal_that_couldnt_go_back_is_kept_for_the_next_start() {
        let data = tempfile::tempdir().unwrap();
        // As the helper ends.
        for settles in [true, false] {
            let state = HelperState {
                folder: Some(helper_state(data.path())),
                sandboxes: Arc::new(Settling(settles)),
            };
            let path = state.path().to_owned();
            drop(state);
            assert_eq!(path.exists(), !settles);
        }
        // As Ophio starts: kept while it still can't, then settled and gone.
        let left = helper_state(data.path()).keep();
        sweep_helper_state(data.path(), |state| Settling(false).settle(state));
        assert!(left.is_dir());
        sweep_helper_state(data.path(), |state| Settling(true).settle(state));
        assert!(!left.exists());
        // A week after the helper last changed it, one that still can't is
        // removed, with its copy of the person's sign-in.
        let old = helper_state(data.path()).keep();
        let recent = helper_state(data.path()).keep();
        let week_ago = std::time::SystemTime::now() - UNSETTLED_KEPT;
        std::fs::File::open(&old)
            .unwrap()
            .set_modified(week_ago)
            .unwrap();
        sweep_helper_state(data.path(), |state| Settling(false).settle(state));
        assert!(!old.exists());
        assert!(recent.is_dir());
    }

    #[test]
    fn only_parents_with_a_writer_and_known_no_ask_project_edits_can_delegate_edits() {
        use HarnessKind::{ClaudeCode, Codex};
        use LaunchPolicy::{AcceptEdits, BypassPermissions, Sandboxed, Standard};
        let policy = |h, mode, policy, writer, project_write| {
            parent_edit_policy(h, mode, policy, writer, project_write)
        };
        let work = TaskMode::Work;
        let no_ask = policy(ClaudeCode, work, Some(AcceptEdits), true, true);
        assert_eq!(child_edit_policy(no_ask, ClaudeCode), Some(AcceptEdits));
        assert_eq!(
            child_edit_policy(no_ask, Codex),
            None,
            "A Claude parent without shell approval cannot delegate a shell."
        );
        assert_eq!(
            child_edit_policy(policy(Codex, work, Some(Sandboxed), true, true), Codex),
            Some(Sandboxed)
        );
        assert_eq!(
            child_edit_policy(policy(Codex, work, Some(Standard), true, true), ClaudeCode),
            Some(AcceptEdits)
        );
        assert_eq!(
            child_edit_policy(
                policy(Codex, work, Some(BypassPermissions), true, true),
                Codex
            ),
            Some(Sandboxed)
        );
        for read_only in [
            policy(
                ClaudeCode,
                TaskMode::Ask,
                Some(BypassPermissions),
                true,
                true,
            ),
            policy(ClaudeCode, work, Some(BypassPermissions), false, true),
            policy(ClaudeCode, work, Some(BypassPermissions), true, false),
            policy(ClaudeCode, work, Some(Standard), true, true),
            policy(Codex, work, None, true, true),
        ] {
            assert_eq!(child_edit_policy(read_only, ClaudeCode), None);
            assert_eq!(child_edit_policy(read_only, Codex), None);
        }
        let cwd = Path::new("/tmp/project");
        let writable = project_only(Some(cwd));
        assert_eq!(writable.write, [cwd.to_owned()]);
        assert!(!writable.whole_write && !writable.internet && !writable.local_network);
    }

    #[test]
    fn sandboxed_parents_cannot_read_another_tools_sign_in_via_helpers() {
        for (first, second) in [
            (HarnessKind::ClaudeCode, HarnessKind::Codex),
            (HarnessKind::Codex, HarnessKind::ClaudeCode),
        ] {
            let denied = check_profile(true, first, second).unwrap_err();
            assert_eq!(denied.code, ErrorCode::PermissionDenied);
            assert!(
                denied
                    .message
                    .contains("only use helpers from its own tool")
            );
            assert!(check_profile(true, first, first).is_ok());
            assert!(check_profile(false, first, second).is_ok());
        }
        let reach = project_only(None);
        assert!(reach.read.is_empty() && !reach.whole_read);
        assert!(!reach.writes() && !reach.internet && !reach.local_network);
    }
}
