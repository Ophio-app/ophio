// SPDX-License-Identifier: Apache-2.0
//! What only the person at the computer may do through the owner's controls.
//!
//! A program Øphio started, such as an agent's task or a shell opened for a
//! device, may use the owner's controls for everything else: a setup skill
//! running in a task installs voice, sets up a chat or adds a project. It may
//! not consent for the person: pair a device or change what one may do, answer
//! an approval or a chat's request to link, start or instruct a task, loosen
//! what tasks are given, reveal a secret, or end Øphio. Every match is
//! exhaustive, so a new request is decided here before it builds.

use crate::{local::OwnerRequest, started::Origin};
use protocol::{
    Command, ErrorCode, ProtocolError, Query, accounts::AccountAction,
    agent_logins::AgentLoginAction, github::GithubAction,
};

/// Explain why an agent connection cannot act on the person's behalf.
pub(crate) fn refusal(what: &str, origin: Origin) -> ProtocolError {
    #[cfg(target_os = "linux")]
    if origin == Origin::AgentApp {
        // It stays the agent's until it closes, hours later or not: any of
        // its programs, or one an agent left behind there, could be asking.
        return ProtocolError::new(
            ErrorCode::PermissionDenied,
            format!(
                "This runs in an app {} opened for an agent, so it can't {what}. Close that app, open it again yourself, then try again; or use `ophio setup` or a terminal you opened yourself.",
                ports::PRODUCT_NAME
            ),
        );
    }
    let reason = if origin.is_started() {
        format!("{} started this program", ports::PRODUCT_NAME)
    } else {
        "This request came from a coding agent or a program whose origin could not be verified"
            .to_owned()
    };
    ProtocolError::new(
        ErrorCode::PermissionDenied,
        format!(
            "{reason}, so it can't {what}; only the person at this computer can, in `ophio setup` or a terminal they opened themselves."
        ),
    )
}

/// Why the person's own terminal can't decide for them while an agent
/// holds a display's input: what it sends may be the agent's typing.
pub(crate) fn screen_refusal(what: &str) -> ProtocolError {
    ProtocolError::new(
        ErrorCode::PermissionDenied,
        format!(
            "An agent is using this computer's screen, so {} can't tell whether you or the agent asked to {what}. Take over the screen or pause the agent from your phone, then try again.",
            ports::PRODUCT_NAME
        ),
    )
}

pub(crate) fn owner_request(request: &OwnerRequest) -> Option<&'static str> {
    use OwnerRequest::*;
    match request {
        AnswerPairing { confirm: true, .. } => Some("confirm a pairing"),
        // The waiting request's code is what a key of its own would be
        // ground to match, and refusing it ends the person's pairing.
        WaitingPairing => Some("see a device asking to pair"),
        AnswerPairing { confirm: false, .. } => Some("refuse a pairing"),
        // Whether tasks apply the settings committed in a project's folder.
        ProjectSettings { .. } => Some("change what tasks in a project are allowed"),
        Quit => Some("quit Øphio"),
        // A task renews only an account it was given, with its own credential.
        AccountToken { run, .. } => match run {
            Some(run) if !run.expose().is_empty() => None,
            _ => Some("read an account's key"),
        },
        // Only while no window of the person's is open: `control` checks.
        // A setup skill sends a phone this computer's pairing link.
        OpenPairing
        | Jev { .. }
        | Voice { .. }
        | Channels { .. }
        | TokenSet { .. }
        | TokenClear { .. }
        | FrontdoorStatus
        | Desktop { .. }
        | RootsAdd { .. }
        | RootsRemove { .. }
        | RootsList
        | InboxSet { .. }
        | RootsSet { .. }
        | RetentionSet { .. }
        // What the person has to do, as an agent's checklist_add puts it.
        | Checklist { .. }
        | Stop
        | StopTask { .. } => None,
    }
}

pub(crate) fn command(command: &Command) -> Option<&'static str> {
    use Command::*;
    match command {
        ChecksSave { .. }
        | ChecksApplyDraft { .. }
        | ChecksDiscardDraft { .. }
        | ChecksRunNow { .. }
        | ChecksStopJob { .. }
        | ChecksAsk { .. } => Some("approve or change project checks"),
        ResolveApproval { .. } | PrepareContribution { .. } | SetContributionRoot { .. } => {
            Some("answer an approval")
        }
        // An agent can't move its own task out of read-only.
        SwitchToWork { .. } => Some("switch a task to Work"),
        // An agent can't widen what holds it.
        SetConversationAccess { .. } => Some("change what a conversation may reach"),
        SetChatAccessDefault { .. } => Some("change what a new conversation may reach"),
        // An agent can't give itself leave to start work unasked, or widen it.
        SetAutoStart { .. } => Some("let a project start what its agents propose"),
        // A schedule starts work again and again without asking, with what
        // it was given: an agent can't make, change or run one for itself.
        Schedule { .. } => Some("make, change or run a scheduled task"),
        // A template becomes what a schedule's every run is told, so an agent
        // can't write one for the person to set up.
        ScheduleTemplate { .. } => Some("make or change a scheduled-task template"),
        LiveTurn { .. } => Some("send a Live question"),
        ApproveCleanup { .. } => Some("approve suggested cleanup"),
        CreateProject { .. } => Some("create a project folder"),
        // Files the person may still want are theirs to delete.
        DeleteOneOff { .. } => Some("delete a one-off's folder"),
        // Every paired phone shows the name, so a program could pass this
        // computer off as another one.
        RenameComputer { .. } => Some("rename this computer"),
        // A task can't hand another task more than it was given.
        CreateTask { .. }
        | SendMessage { .. }
        | ReplyToScheduledRun { .. }
        | ResumeTask { .. }
        | QueueStart { .. }
        | QueueEditPrompt { .. }
        | QueueContinuation { .. } => Some("start or instruct a task"),
        QueueSetAuthorization { .. } => Some("let queued tasks start without asking"),
        // Pausing Next up stays open to it; starting it again is the
        // person's, as it lets what's queued start.
        QueueResume { .. } => Some("resume a paused Next up"),
        UnlockDesktop { .. } => Some("unlock the desktop"),
        // A private step keeps agents off the screen while the person types
        // something of their own: they alone say when it is over.
        EndPrivateStep { .. } => Some("end a private step"),
        // An agent sees the screen only through computer use, which the
        // person watches and can withdraw, and never in a private step.
        CaptureTarget { .. } => Some("capture the screen"),
        RetryFeedbackVideo { .. } => Some("retry a recording upload"),
        RevokeDevice { .. } => Some("end a device's access"),
        SetDeviceGrants { .. } | ChangeDeviceGrants { .. } => Some("change what a device may do"),
        ApproveChannelLink { .. } | RefuseChannelLink { .. } | RevokeChannelIdentity { .. } => {
            Some("answer who may use a chat")
        }
        Account { action } => match action {
            AccountAction::SignIn { .. } | AccountAction::Resume { .. } => {
                Some("give tasks an account")
            }
            // The code finishes a sign-in every task would then be given.
            AccountAction::SubmitSignInCode { .. } => Some("finish a sign-in"),
            // The notice is for the person; a program could hide it.
            AccountAction::DismissSignInNotice { .. } => Some("put away a sign-in notice"),
            // A key with no check address counts as signed in at once, and a
            // new service's variable reaches every later task.
            AccountAction::SetKey { .. } => Some("set an account's key"),
            AccountAction::AddService { .. } => Some("add a service to Accounts"),
            AccountAction::CancelSignIn
            | AccountAction::Pause { .. }
            | AccountAction::PauseAll
            | AccountAction::SignOut { .. }
            | AccountAction::Delete { .. }
            | AccountAction::Check { .. }
            | AccountAction::SetUpPasswordManager { .. }
            | AccountAction::PasswordManagerDone => None,
        },
        AgentLogin { action } => match action {
            AgentLoginAction::Accept { .. } => Some("turn agent logins on"),
            AgentLoginAction::Resume { .. } | AgentLoginAction::ResumeAll => {
                Some("give tasks a login")
            }
            AgentLoginAction::AnswerCode { .. } => Some("answer a sign-in code"),
            // An edit keeps the password, so it could take it to other
            // sites and tasks, or stop the phone being asked first.
            AgentLoginAction::Edit { .. } => Some("edit a login"),
            AgentLoginAction::Add { .. }
            | AgentLoginAction::SetSecret { .. }
            | AgentLoginAction::Pause { .. }
            | AgentLoginAction::PauseAll
            | AgentLoginAction::SignOut { .. }
            | AgentLoginAction::Delete { .. } => None,
        },
        Github { action } => match action {
            GithubAction::StarOphio => Some("star Ophio in your name on GitHub"),
            GithubAction::SetSettings { .. } | GithubAction::AnswerWarning { .. } => {
                Some("change how a project's work reaches GitHub")
            }
            GithubAction::MergePr { .. } => Some("merge a pull request"),
            GithubAction::MergeTogether { .. } => Some("merge pull requests"),
            // Stopping leaves what's picked unmerged, a choice that is the
            // person's as the picking was.
            GithubAction::StopTogether { .. } => Some("stop merging pull requests together"),
            // Merge it would let an agent's own pull request merge without
            // the person; the choice is theirs, as merging is.
            GithubAction::SetWhenGreen { .. } => {
                Some("choose whether a pull request merges by itself")
            }
            // An agent files issues with its own tool, which says who wrote
            // them; this one posts in the person's name alone.
            GithubAction::FileIssue { .. } => Some("file a GitHub issue in your name"),
            GithubAction::CloseIssue { .. } => Some("close a GitHub issue in your name"),
            // Run all starts tasks with the project's fixer, and what is
            // listed under Agent can take it is what it starts.
            GithubAction::RunIssues { .. } => Some("start or instruct a task"),
            GithubAction::SetGroup { .. } => Some("choose which issues agents fix"),
            GithubAction::ProtectBranch { .. } | GithubAction::MarkPrReady { .. } => None,
        },
        SetAgentPreferences { .. } => Some("change how agents work with you"),
        AnswerStarPrompt { .. } => Some("answer the invitation to star Ophio"),
        SetModelToolRule { .. } => Some("change model and helper rules"),
        // An agent could otherwise give itself what the person kept from it.
        SetDisabledInOphio { .. } => Some("change what agents in Øphio are kept from"),
        SetLaunchDefaults { .. } => Some("change the launch flags work starts with"),
        SetRepeatOffers { .. } => {
            Some("change whether Øphio offers to schedule what you ask for often")
        }
        SetChatReports { .. } => Some("change whether chats report back on the work they started"),
        SetNotificationSettings { .. } | SetScheduleDigestSettings { .. } => {
            Some("change which alerts reach you")
        }
        MarkScheduleRunOpened { .. } => Some("mark a schedule’s Receipt as read"),
        // Its finish would alert on every phone, past what the person chose
        // for the type and a project they muted: their word alone.
        SetTaskNotify { .. } => Some("choose which tasks alert you when they're done"),
        // What the person did on a checklist starts its agent again, so
        // only the person does it.
        ChecklistTick { .. } => Some("tick off your checklist"),
        ChecklistAnswer { .. } => Some("answer your checklist"),
        ChecklistAsk { .. } => Some("ask about your checklist"),
        ChecklistDeliver { .. } => Some("send a checklist file to you"),
        RemoveChecklist { .. } => Some("put away a checklist"),
        SetFileDelivery { .. } => Some("change where your files go"),
        // A report leaves the computer, so only the person sends one or
        // speaks for it; an agent can't use it to carry anything out.
        SubmitReport { .. } => Some("send a problem report"),
        AnswerReportQuestion { .. } => Some("answer a question about your report"),
        WithdrawReport { .. } => Some("withdraw a problem report"),
        SetReportSettings { .. } => Some("change where problem reports go"),
        SetReportVerdict { .. } => Some("tell reporters where their problem stands"),
        LookIntoReport { .. } => Some("choose a problem report for the fixer"),
        // A report can come from anyone; only the person has an agent read one.
        StartReportTask { .. } => Some("have an agent look into a problem report"),
        AcknowledgeAttention { .. } => Some("close a request for the person"),
        AddProject { .. }
        | ReviewContribution { .. }
        | CancelContribution { .. }
        | UpdateProjectDefaults { .. }
        | PromoteOneOff { .. }
        | CreateAgent { .. }
        | CopySetupSkill { .. }
        | ChooseSetupSkillVersion { .. }
        | RemoveProject { .. }
        | StopTask { .. }
        | RenameTask { .. }
        | ArchiveTask { .. }
        | UnarchiveTask { .. }
        | ReconcileTask { .. }
        | CheckHelpers { .. }
        | QueueMove { .. }
        | QueueRemove { .. }
        | QueueSetDependencies { .. }
        | QueuePause { .. }
        | RequestHumanLease { .. }
        | ReleaseLease { .. }
        | PauseInput { .. }
        | TakeOver { .. }
        | ReturnToAgent { .. }
        | StartPrivateStep { .. }
        | WithdrawObservation { .. }
        | LockDesktop
        | LibrarySave { .. }
        | LibraryCreate { .. }
        | LibraryRename { .. }
        | LibraryDelete { .. }
        | MakeReusable { .. }
        | OpenTerminal { .. }
        | CloseTerminal { .. }
        | CreateUpload { .. }
        | CreateDownload { .. }
        | CancelTransfer { .. }
        | DeleteArtifact { .. }
        | RegisterPreview { .. }
        | RemovePreview { .. }
        | CheckPreview { .. }
        | RenameDevice { .. }
        | SetChannelProject { .. }
        | RunReadinessCheck
        | LibraryRestore { .. }
        | CreateReusableDraft { .. }
        | CreateUploadReviewed { .. }
        | CancelMessage { .. }
        | SetAgentUpdates { .. }
        | SetAgentUpdateMode { .. }
        | CheckAgentUpdates { .. }
        | UpdateAgent { .. }
        | SetReleaseCheck { .. }
        | Voice { .. }
        | SetVoice { .. }
        | WindowAction { .. }
        | StopChild { .. }
        | StopObservedSession { .. }
        | LibraryRecoveryDiscard { .. }
        | SetProjectStage { .. } => None,
    }
}

pub(crate) fn query(query: &Query) -> Option<&'static str> {
    use Query::*;
    match query {
        Query::ChecksList { .. }
        | Query::ChecksHistory { .. }
        | Query::TaskChecks { .. }
        | Query::CheckJob { .. } => None,
        AgentLoginPassword { .. } => Some("read a login's password"),
        HealthFacts => Some("read the computer-wide health and clean-up report"),
        StarPrompt => Some("check whether it is time to invite you to star Ophio"),
        InboxReportCode { .. } => Some("read untrusted report code"),
        // Its names are what agents are kept from.
        DisabledInOphio => Some("read what is disabled in Øphio"),
        Snapshot { .. }
        | Resume { .. }
        | TimelineBrief { .. }
        | TimelineDetails { .. }
        | TimelineMessages { .. }
        | ReportTaskProject
        | ContributionDelivery { .. }
        | ContributionCapabilities
        | ContributionOperation { .. }
        | ContributionPolicy { .. }
        | CommandStatus { .. }
        | TaskTimeline { .. }
        | ProjectFolders { .. }
        | Harnesses
        | ControlTargets
        | LibraryList { .. }
        | LibraryRead { .. }
        | LibrarySearch { .. }
        | Instructions { .. }
        | Terminals
        | Previews { .. }
        | ProjectBranches { .. }
        | Findings { .. }
        | Catalog { .. }
        | Readiness
        | SystemStats
        | Devices
        | ChannelLink { .. }
        | Transfers
        | Queue { .. }
        | Artifact { .. }
        | LibraryTrash
        | LibraryTrashRead { .. }
        | AgentFiles
        | ReusableDraft { .. }
        | UploadDestination { .. }
        | TaskArtifacts { .. }
        | ProjectShown { .. }
        | AgentUpdates
        | ReleaseCheck
        | AgentPreferences
        | ModelToolRules
        | NotificationSettings
        | ScheduleDigestSettings
        | ScheduleDigest { .. }
        | Checklists
        | Checklist { .. }
        | Schedules
        | Schedule { .. }
        | SchedulePreview { .. }
        | ScheduleTemplates
        | FileDelivery
        | Reports
        | Report { .. }
        | ReportPreview { .. }
        | Voice { .. }
        | Windows { .. }
        | ObservedSessions
        | OutsideConversations { .. }
        | OutsideConversation { .. }
        | ReusableFormats { .. }
        | LibraryRecoveryList
        | LibraryRecoveryRead { .. }
        | ProjectStages { .. }
        | TaskHistory { .. }
        | Task { .. }
        | Run { .. }
        | Approval { .. }
        | Accounts { .. }
        | AgentLogins
        | GithubProject { .. }
        | GithubItems { .. }
        | GithubPr { .. } => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::contribution::{ContributionApproval, ContributionInput};

    /// An app an agent opened stays the agent's, and says what to do.
    #[cfg(target_os = "linux")]
    #[test]
    fn an_app_an_agent_opened_says_to_reopen_it() {
        let refused = refusal("confirm a pairing", Origin::AgentApp);
        assert_eq!(refused.code, ErrorCode::PermissionDenied);
        assert!(
            refused.message.contains("opened for an agent"),
            "{refused:?}"
        );
        assert!(
            refused
                .message
                .contains("Close that app, open it again yourself")
        );
        assert!(Origin::AgentApp.needs_person_only_guard());
        assert!(Origin::AgentApp.is_started());
    }

    #[test]
    fn only_the_person_ends_a_private_step_or_captures_the_screen() {
        let target_id = protocol::TargetId::new();
        assert_eq!(
            command(&Command::EndPrivateStep { target_id }),
            Some("end a private step")
        );
        assert_eq!(
            command(&Command::CaptureTarget {
                target_id,
                evidence: None
            }),
            Some("capture the screen")
        );
        // Hiding the screen from agents, or letting go of it, stays open.
        assert_eq!(command(&Command::StartPrivateStep { target_id }), None);
        assert_eq!(command(&Command::PauseInput { target_id }), None);
    }

    #[test]
    fn only_the_person_sees_or_answers_who_asks_to_pair() {
        for (request, what) in [
            (OwnerRequest::WaitingPairing, "see a device asking to pair"),
            (
                OwnerRequest::AnswerPairing {
                    code: "123456".into(),
                    confirm: false,
                },
                "refuse a pairing",
            ),
            (
                OwnerRequest::AnswerPairing {
                    code: "123456".into(),
                    confirm: true,
                },
                "confirm a pairing",
            ),
        ] {
            assert_eq!(owner_request(&request), Some(what));
        }
        // Checked against the window the person may have open instead.
        assert_eq!(owner_request(&OwnerRequest::OpenPairing), None);
        let refused = screen_refusal("confirm a pairing");
        assert_eq!(refused.code, ErrorCode::PermissionDenied);
        assert!(refused.message.contains("Take over the screen"));
    }

    #[test]
    fn an_agent_cannot_star_ophio() {
        let action = Command::Github {
            action: GithubAction::StarOphio,
        };
        let what = command(&action).expect("an agent cannot star Ophio");
        let refused = refusal(what, Origin::Started);
        assert_eq!(refused.code, ErrorCode::PermissionDenied);
        assert!(
            refused
                .message
                .contains("star Ophio in your name on GitHub")
        );
    }

    #[test]
    fn an_agent_cannot_check_or_answer_the_star_prompt() {
        let answer = Command::AnswerStarPrompt {
            answer: protocol::star_prompt::StarPromptAnswer::Decline,
        };
        assert!(command(&answer).is_some());
        assert!(query(&Query::StarPrompt).is_some());
    }

    #[test]
    fn an_agent_cannot_confirm_an_uncertain_check_job_has_stopped() {
        let action = Command::ChecksStopJob {
            job_id: protocol::CheckJobId::new(),
            confirmed_stopped: true,
        };
        let what = command(&action).expect("an agent cannot resolve its uncertain checks");
        assert_eq!(
            refusal(what, Origin::Started).code,
            ErrorCode::PermissionDenied
        );
    }

    #[test]
    fn only_the_person_adds_a_service_or_sets_a_key() {
        use protocol::accounts::{Secret, ServiceKind, ServiceProfile};
        let add = AccountAction::AddService {
            service: ServiceProfile {
                name: "Groq".into(),
                service: ServiceKind::ApiKey {
                    variable: "GROQ_API_KEY".into(),
                    check_url: None,
                    manage_url: None,
                },
            },
        };
        let set = AccountAction::SetKey {
            account_id: "groq".into(),
            key: Secret::new("gsk_0123456789"),
        };
        assert_eq!(
            command(&Command::Account { action: add }),
            Some("add a service to Accounts")
        );
        assert_eq!(
            command(&Command::Account { action: set }),
            Some("set an account's key")
        );
        // Taking an account away from tasks stays open to them.
        assert_eq!(
            command(&Command::Account {
                action: AccountAction::PauseAll
            }),
            None
        );
    }

    #[test]
    fn only_the_person_creates_a_new_project_folder() {
        assert!(
            command(&Command::CreateProject {
                name: "Sketch".into()
            })
            .is_some()
        );
    }

    #[test]
    fn only_the_person_changes_new_chat_access() {
        let action = Command::SetChatAccessDefault {
            project_id: protocol::ProjectId::new(),
            access: Some(protocol::access::ConversationAccess::default()),
        };
        let what = command(&action).expect("an agent cannot choose a new chat's access");
        assert_eq!(what, "change what a new conversation may reach");
        assert_eq!(
            refusal(what, Origin::Started).code,
            ErrorCode::PermissionDenied
        );
    }

    #[test]
    fn only_the_person_lets_proposals_start_unasked() {
        for auto_start in [Some(protocol::work_cards::AutoStart::DEFAULT), None] {
            let action = Command::SetAutoStart {
                project_id: protocol::ProjectId::new(),
                auto_start,
            };
            let what = command(&action).expect("an agent cannot turn this on, widen it or off");
            assert_eq!(what, "let a project start what its agents propose");
            assert_eq!(
                refusal(what, Origin::Started).code,
                ErrorCode::PermissionDenied
            );
        }
    }

    #[test]
    fn only_the_person_makes_changes_or_runs_a_schedule() {
        use protocol::schedules::ScheduleAction;
        let schedule_id = protocol::ScheduleId::new();
        for action in [
            ScheduleAction::SetPaused {
                schedule_id,
                paused: false,
            },
            ScheduleAction::Delete { schedule_id },
            ScheduleAction::RunNow { schedule_id },
        ] {
            let what =
                command(&Command::Schedule { action }).expect("a started program is refused");
            assert_eq!(what, "make, change or run a scheduled task");
        }
        assert_eq!(query(&Query::Schedules), None);
        for action in [
            protocol::schedule_templates::TemplateAction::Customize {
                template_id: "health-check".into(),
            },
            protocol::schedule_templates::TemplateAction::Create {
                name: "Mine".into(),
                from_task: None,
            },
        ] {
            assert_eq!(
                command(&Command::ScheduleTemplate { action }),
                Some("make or change a scheduled-task template")
            );
        }
        assert_eq!(query(&Query::ScheduleTemplates), None);
    }

    #[test]
    fn a_program_cannot_attest_to_billing_or_send_a_live_question() {
        let action = Command::LiveTurn {
            task_id: protocol::TaskId::new(),
            harness: protocol::capability::HarnessKind::Codex,
            model: "selected".into(),
            text: "What changed?".into(),
            bundle: None,
            playback_text: None,
            extras_disabled: true,
        };
        let what = command(&action).expect("a program cannot send a Live question");
        assert_eq!(
            refusal(what, Origin::Started).code,
            ErrorCode::PermissionDenied
        );
    }

    #[test]
    fn only_the_person_replies_to_a_scheduled_run() {
        let action = Command::ReplyToScheduledRun {
            task_id: protocol::TaskId::new(),
            run_id: protocol::RunId::new(),
            text: "What changed?".into(),
        };
        let what = command(&action).expect("a started program cannot reply to a scheduled run");
        assert_eq!(what, "start or instruct a task");
        assert_eq!(
            refusal(what, Origin::Started).code,
            ErrorCode::PermissionDenied
        );
    }

    #[test]
    fn only_the_person_resumes_a_paused_next_up() {
        let project_id = protocol::ProjectId::new();
        let what = command(&Command::QueueResume { project_id })
            .expect("a started program cannot let what's queued start");
        assert_eq!(what, "resume a paused Next up");
        assert_eq!(command(&Command::QueuePause { project_id }), None);
    }

    #[test]
    fn only_the_person_approves_suggested_cleanup() {
        let action = Command::ApproveCleanup {
            run_id: protocol::RunId::new(),
            candidate_ids: vec!["cleanup-build".into()],
        };
        let what = command(&action).expect("a started program cannot approve cleanup");
        assert_eq!(what, "approve suggested cleanup");
        assert_eq!(
            refusal(what, Origin::Started).code,
            ErrorCode::PermissionDenied
        );
    }

    #[cfg(unix)]
    #[test]
    fn outside_agent_refusals_point_to_the_persons_own_controls() {
        let refused = refusal("answer an approval", Origin::PeerAgent);
        assert_eq!(refused.code, ErrorCode::PermissionDenied);
        assert!(refused.message.contains("coding agent"));
        assert!(refused.message.contains("`ophio setup`"));
        assert!(
            refused
                .message
                .contains("a terminal they opened themselves")
        );
    }

    /// An agent can't make its own task's finish alert the person, as
    /// they can't be asked whether it should.
    #[test]
    fn only_the_person_asks_to_hear_when_a_task_is_done() {
        for on in [true, false] {
            let what = command(&Command::SetTaskNotify {
                task_id: protocol::TaskId::new(),
                on,
            })
            .expect("a started program is refused");
            let refused = refusal(what, Origin::Started);
            assert_eq!(refused.code, ErrorCode::PermissionDenied);
            assert!(refused.message.contains("started this program"));
            assert!(refused.message.contains("alert you when they're done"));
        }
        // The person's other alert choices are theirs too.
        assert!(
            command(&Command::SetNotificationSettings {
                off: Vec::new(),
                bundle: false,
                projects: Vec::new(),
                types: false,
            })
            .is_some()
        );
    }

    #[test]
    fn contribution_trust_requires_the_person_but_delivery_review_and_cancel_do_not() {
        assert!(
            command(&Command::SetContributionRoot {
                root_id: protocol::LibraryRootId::new()
            })
            .is_some()
        );
        assert!(
            command(&Command::PrepareContribution {
                workspace_choice: None,
                operation_id: "fixture".into(),
                approval: Box::new(ContributionApproval {
                    display_name: None,
                    publisher_id: "fixture".into(),
                    packet_sha256: "a".repeat(64),
                    handoff_sha256: "b".repeat(64),
                    game_id: "fixture".into(),
                    release_id: "one".into(),
                    repository_url: "https://source.example/fixture".into(),
                    commit: "c".repeat(40),
                    checked_at: 1,
                    valid_until: 2,
                }),
            })
            .is_some()
        );
        assert!(
            command(&Command::ReviewContribution {
                input: Box::new(ContributionInput {
                    packet_json: "{}".into(),
                    handoff_json: "{}".into(),
                    host_id: protocol::HostId::new(),
                    root_id: protocol::LibraryRootId::new(),
                }),
            })
            .is_none()
        );
        assert!(
            command(&Command::CancelContribution {
                operation_id: "fixture".into()
            })
            .is_none()
        );
        assert!(query(&Query::HealthFacts).is_some());
        assert!(query(&Query::ContributionCapabilities).is_none());
        // Delivery only reads digest-bound public bytes. It creates no trust
        // or execution authority, like the review allowed above. The service
        // still checks Manage permission and its network/freshness limits.
        assert!(
            query(&Query::ContributionDelivery {
                packet_json: "{}".into(),
                handoff_url: "https://catalog.example.com/handoff.json".into(),
            })
            .is_none()
        );
        assert!(
            query(&Query::ContributionOperation {
                operation_id: "fixture".into()
            })
            .is_none()
        );
    }
}
