// SPDX-License-Identifier: Apache-2.0
//! Starting a preview's server again, with the command the agent that showed
//! the page gave. Everything a run starts stops with it, its server too, so
//! the person has Ophio start the server when they open the page later.
use crate::{CompanionHub, api::Caller, error, unsupported};
use ports::TerminalEvent;
use protocol::{model::*, terminal::TerminalState, *};
use std::{
    collections::HashSet,
    path::PathBuf,
    sync::{Arc, Weak},
    time::Duration,
};
use tokio::time::Instant;

/// How long a started server has to answer.
const STARTING: Duration = Duration::from_secs(60);
/// How often a starting server is asked.
const ASKED_EVERY: Duration = Duration::from_millis(500);
/// How long a new shell has to show its prompt before the command is typed.
const PROMPTED: Duration = Duration::from_secs(5);
/// Quiet this long after it has shown something, a shell is taken to wait.
const SETTLED: Duration = Duration::from_millis(300);
/// Nothing left running in its terminal this long, a server started there
/// earlier has stopped.
const ENDED: Duration = Duration::from_secs(3);
/// The same for a command only just typed: one such as `docker compose up -d`
/// hands its server on and ends before the page answers.
const HANDED_ON: Duration = Duration::from_secs(15);

/// The terminal one preview's server was started in, and whether the request
/// that started it is still waiting for its page.
pub type Slot = Arc<tokio::sync::Mutex<Option<(TerminalId, Weak<()>)>>>;

impl CompanionHub {
    /// Starts the preview's server with its command in a terminal in the
    /// project's folder, unless the terminal it was started in before still
    /// runs it, and waits for the page to answer.
    pub(crate) async fn start_preview_server(
        &self,
        caller: &Caller,
        command: &Command,
        p: &PreviewEndpoint,
        url: &url::Url,
        checker: &dyn crate::preview::PreviewChecker,
    ) -> Result<(), ProtocolError> {
        let start = (p.start.as_deref()).ok_or_else(|| {
            error(
                ErrorCode::InvalidRequest,
                "Ophio wasn't given the command that starts this preview's server",
            )
        })?;
        // An agent still in its turn can show the page again, with another
        // command or from a limited chat, after the person read this one.
        // The phone warns unless the command is recorded as a full-access
        // chat's.
        let warns = p.start_sandboxed != Some(false);
        match command {
            Command::CheckPreview {
                shown: Some(shown), ..
            } if shown != start => {
                return Err(error(
                    ErrorCode::Conflict,
                    "The command that starts this preview changed after you saw it. Look at the new one before starting it.",
                ));
            }
            Command::CheckPreview {
                shown: Some(_),
                warned: Some(warned),
                ..
            } if *warned != warns => {
                return Err(error(
                    ErrorCode::Conflict,
                    "Whether an agent in a limited chat gave this preview's command changed after you saw it. Look again before starting it.",
                ));
            }
            // A phone from before that warning shows none, so it can't start
            // a command a limited chat gave.
            Command::CheckPreview { shown: None, .. } if p.start_sandboxed == Some(true) => {
                return Err(error(
                    ErrorCode::InvalidRequest,
                    "An agent in a limited chat gave this preview's command, so Ophio on this phone needs updating to start it: the update shows what that command could do first.",
                ));
            }
            _ => {}
        }
        let terminal = (self.inner.terminal.as_ref()).ok_or_else(|| unsupported("Terminal"))?;
        let title = format!("Preview: {}", p.label);
        // The map's own lock is held only to find this preview's slot (and to
        // forget slots of terminals that are gone), never while a shell opens,
        // so one preview's start never holds up another's. The slot's lock is
        // what makes two requests for the same preview start one shell.
        let slot = {
            let mut servers = self.inner.preview_servers.lock().await;
            let running: HashSet<TerminalId> = (terminal.list().await.into_iter())
                .filter(|t| t.state == TerminalState::Running)
                .map(|t| t.terminal_id)
                .collect();
            servers.retain(|_, slot| {
                // One a request holds is still being started or waited on.
                Arc::strong_count(slot) > 1
                    || slot
                        .try_lock()
                        .is_ok_and(|held| held.as_ref().is_some_and(|(id, _)| running.contains(id)))
            });
            servers.entry(p.preview_id).or_default().clone()
        };
        // Held while this request waits for a server it started, so that one
        // sharing it waits as long, rather than starting it a second time.
        let mut waiting: Option<Arc<()>> = None;
        // The terminal the server runs in, and whether its command was only
        // just typed, by this request or one still waiting. `ended` is one whose command is over: that server is started
        // again in a new shell, as the old one may be in another folder or
        // hold a line half typed.
        let mut shell = async |ended: Option<TerminalId>| {
            let mut recorded = slot.lock().await;
            if let Some((id, starter)) = &*recorded
                && let id = *id
                && (terminal.info(id).await).is_some_and(|t| t.state == TerminalState::Running)
            {
                // Another request may have replaced the one that ended.
                if ended != Some(id) {
                    return Ok((id, starter.strong_count() > 0));
                }
                let _ = terminal.close(id).await;
            }
            *recorded = None;
            let id = self
                .open_project_shell(caller, command, p.project_id, &title)
                .await?;
            let starter = waiting.insert(Arc::new(()));
            *recorded = Some((id, Arc::downgrade(starter)));
            if let Err(e) = Self::type_line(terminal.as_ref(), id, start).await {
                *recorded = None;
                let _ = terminal.close(id).await;
                return Err(e);
            }
            Ok((id, true))
        };
        let (mut id, mut started) = shell(None).await?;
        let mut idle: Option<Instant> = None;
        let until = Instant::now() + STARTING;
        loop {
            let answered = tokio::time::timeout(Duration::from_secs(5), checker.check(url)).await;
            if matches!(answered, Ok(Ok(true))) {
                return Ok(());
            }
            let running =
                (terminal.info(id).await).is_some_and(|t| t.state == TerminalState::Running);
            if !running {
                return Err(error(
                    ErrorCode::TemporarilyUnavailable,
                    format!("The terminal “{title}” closed before {} answered", p.url),
                ));
            }
            // A command that ends leaves its shell open, and a server started
            // there earlier may have stopped since.
            match terminal.has_running_children(id).await {
                Ok(Some(false)) => {
                    let over = if started { HANDED_ON } else { ENDED };
                    if idle.get_or_insert_with(Instant::now).elapsed() >= over {
                        if started {
                            return Err(error(
                                ErrorCode::TemporarilyUnavailable,
                                format!(
                                    "The command that starts {} ended before the page answered. The terminal “{title}” in Control shows why.",
                                    p.label
                                ),
                            ));
                        }
                        (id, started) = shell(Some(id)).await?;
                        idle = None;
                    }
                }
                _ => idle = None,
            }
            if Instant::now() >= until {
                return Err(error(
                    ErrorCode::TemporarilyUnavailable,
                    format!(
                        "Nothing answered at {} within a minute. Its server was started in the terminal “{title}” in Control; look there for what it says, then open the preview again.",
                        p.url
                    ),
                ));
            }
            tokio::time::sleep(ASKED_EVERY).await;
        }
    }

    /// A shell in the project's folder, the caller's as a terminal they open is.
    pub(crate) async fn open_project_shell(
        &self,
        caller: &Caller,
        command: &Command,
        project_id: ProjectId,
        title: &str,
    ) -> Result<TerminalId, ProtocolError> {
        let terminal = (self.inner.terminal.as_ref()).ok_or_else(|| unsupported("Terminal"))?;
        let cwd = PathBuf::from(
            self.read(|r| r.require::<Project>("project", project_id))?
                .host_path,
        );
        if !tokio::fs::metadata(&cwd).await.is_ok_and(|m| m.is_dir()) {
            return Err(error(
                ErrorCode::InvalidRequest,
                "The project's folder is no longer on the computer",
            ));
        }
        let opened = terminal
            .open(ports::TerminalSpec {
                title: title.into(),
                cwd,
                program: None,
                env: Vec::new(),
                project_id: Some(project_id),
                harness: None,
                cols: 120,
                rows: 32,
            })
            .await
            .map_err(crate::plumbing::terminal_error)?;
        let id = opened.terminal_id;
        let terminals = terminal.list().await;
        let recorded = self.write(|tx| {
            // As for a terminal opened from Control: revocation closes only the
            // shells it finds recorded.
            let current = Self::current_caller(&tx.read(), caller)?;
            if !domain::grants::command(&current.grants, command) {
                return Err(error(ErrorCode::PermissionDenied, "Grant was revoked").into());
            }
            tx.put("terminal_owner", id, &caller.principal)?;
            tx.emit(Event::TerminalsChanged { terminals })?;
            Ok(())
        });
        if let Err(e) = recorded {
            let _ = terminal.close(id).await;
            return Err(e);
        }
        Ok(id)
    }

    /// Types `line` into a new shell once it has shown its prompt, or has had
    /// [`PROMPTED`] to, so a shell that drops what is typed early still runs it.
    pub(crate) async fn type_line(
        terminal: &dyn ports::TerminalHost,
        id: TerminalId,
        line: &str,
    ) -> Result<(), ProtocolError> {
        let (replay, mut events) =
            (terminal.attach(id, None).await).map_err(crate::plumbing::terminal_error)?;
        let prompted = Instant::now() + PROMPTED;
        let mut shown = !replay.bytes.is_empty();
        loop {
            let until = match shown {
                true => prompted.min(Instant::now() + SETTLED),
                false => prompted,
            };
            match tokio::time::timeout_at(until, events.recv()).await {
                Ok(Ok(TerminalEvent::Output { .. })) => shown = true,
                Ok(Ok(TerminalEvent::Exited { .. }))
                | Ok(Err(tokio::sync::broadcast::error::RecvError::Closed)) => {
                    return Err(error(
                        ErrorCode::TemporarilyUnavailable,
                        "The terminal for the server closed as it opened",
                    ));
                }
                Ok(_) => {}
                Err(_) => break,
            }
        }
        drop(events);
        (terminal.write(id, format!("{line}\r").as_bytes()).await)
            .map_err(crate::plumbing::terminal_error)
    }
}
