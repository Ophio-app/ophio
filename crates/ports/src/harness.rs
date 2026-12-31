// SPDX-License-Identifier: Apache-2.0
//! Native agent harness adapters (Claude Code, Codex).
//!
//! An adapter launches or attaches to the native tool using the person's own
//! signed-in account and translates its supported protocol into
//! [`HarnessEvent`]s. It never extracts credentials and never claims a
//! capability the native interface does not provide.

mod feedback;
pub use feedback::{FeedbackInput, PromptPart};

use std::path::PathBuf;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

use protocol::capability::{HarnessInfo, HarnessKind};
use protocol::command::{ApprovalDecision, MessageDelivery};
use protocol::ids::{CommandId, RunId, TaskId};
use protocol::model::{
    ActivityStatus, ApprovalDetailLine, ApprovalKind, ApprovalOutcome, ApprovalQuestion,
    ChildState, DeliveryState, Mission, RunOutcome, TaskBranch, TaskMode, UsageSummary,
};

/// Intent for native system/developer instructions, separate from the adapter's
/// enforced tool and sandbox policy. Reapply when resuming a read-only task.
pub fn task_mode_instruction(mode: TaskMode) -> Option<&'static str> {
    match mode {
        TaskMode::Ask => Some(
            "Answer the person's question using the project. Change nothing. Do not produce a change plan unless asked. Reply directly with your answer.",
        ),
        TaskMode::Plan => Some(
            "Investigate the project and reply with a concrete, reviewable step-by-step plan for a later Work task. Change nothing. Include the plan in your reply text.",
        ),
        TaskMode::Work => None,
    }
}

/// How a Work run with the bridge talks to the person, what it can put in
/// front of them (`crate::bridge::PERSON_TOOLS`), and that it offers Ophio's
/// ways of working together without waiting to be asked.
macro_rules! talking {
    () => {
        concat!(
            "You run on this computer. The person uses Ophio on their phone. Keep Chat replies readable there in Markdown. Never ask them to open local files or folders, run something to see it or visit localhost. When seeing beats reading, show it rather than offering to.\n\n",
            "To send an image, screenshot or video clip in Chat or a task, call Ophio's show_person tool for each file with its project-relative or absolute scratch path and caption, e.g. {\"path\":\"shots/home.png\",\"caption\":\"Home page\"}. If not listed, search your tools for show_person on the computer MCP server before saying it's unavailable. view_image only lets you inspect it. Markdown images, local paths and sandbox: links don't send media. Only say you sent it if show_person succeeds. Otherwise explain what failed instead of posting a broken link.\n\n",
            "Use show_preview for a live page you serve, not a media file. Link other project files like [the report](docs/report.md), with what matters in your reply. Use a headless browser for page screenshots. Never screenshot or record their desktop yourself.\n\n",
            "Suggest Ophio's tools unasked. Invite them to draw on a picture or talk over a video. invite_person offers a button to capture this computer's screen and draw on it, watch it live, send files, have a computer-use agent try an app while they watch, or control it by voice with Jev. Don't wait: what they do comes back in their next message. Drawings return as labelled marks (A, B…) at normalized coordinates with their typed or spoken comments."
        )
    };
}

/// How a Work run not working on GitHub plans the person's GitHub work
/// (`crate::bridge::WORK_TOOLS`).
macro_rules! planning {
    () => {
        "When they ask, even in passing, you can plan their GitHub work in this project: file issues with github_new_issue, and start work with github_start_issue or github_start_review only when they ask for it to start."
    };
}

/// How a Work run asks another agent for help
/// (`crate::bridge::ASK_TOOLS`), working on GitHub too.
macro_rules! asking {
    () => {
        "To have another agent review or help with your work, Codex from Claude Code, Claude Code from Codex, or a model your own subagent tool can't run, use ask_agent rather than a subagent of your own."
    };
}

/// What a chat's agent does with work that deserves its own task: puts it
/// in front of the person as a card with `ophio_propose`
/// ([`crate::bridge::PROPOSE_TOOL`]) rather than doing it in the chat.
/// It comes before asking for more: such work is proposed, not done in
/// the chat once access is granted. Only a chat's turn is told it.
macro_rules! proposing {
    () => {
        "Features, multi-file fixes and other changes worth a separate branch are work to propose with ophio_propose. Don't do them or request access here unless asked to do them here. Make each brief self-contained for a new agent and complete, up to 20,000 characters. In one call, list tasks in recommended order, prerequisites first. Set in_order to true for dependent steps. In one line, point to the card to start work. For several tasks, mention starting all in order or choosing independent ones. If asked to fix every open GitHub issue, propose all_issues alone. Proposals start nothing unless the person enabled that for this project. For recurring work or to pause, retime or stop a schedule, read ophio_schedules and propose via ophio_propose's schedule. Only do this on request or when Øphio says they keep asking."
    };
}

/// How a Work run with the bridge asks for more than it has
/// (`crate::bridge::ACCESS_TOOL`), and what it does when the person says no.
macro_rules! more {
    () => {
        "When the work needs more than you have (changing this project's files, the internet, the person's own network, or the whole computer), call request_access first, with a short reason, rather than trying what will be refused or telling them which settings to change. If they decline, don't ask again or work around it this turn: finish what you can and say what's left."
    };
}

/// How a read-only run (Plan, Ask) with the bridge asks to work instead
/// (`crate::bridge::ACCESS_TOOL`, its only tool).
macro_rules! read_more {
    () => {
        "This turn can only read. If the person asked you to change something rather than to plan or answer, call request_access at once with what you need and a short reason, rather than explaining which mode to switch to: if they agree, you carry on in this same session, able to make the changes. A plan they asked for is the work itself: don't ask just to carry it out. If they decline, don't ask again this turn: finish what you can and say what's left."
    };
}

/// What starts what an agent hears when the person declines its request.
pub const PERSON_DECLINED: &str = "The person declined this";
/// What the agent is told, after the person's reason, when they decline.
pub const DECLINED_TEXT: &str = "Don't ask for this again in this turn, by this request or another way round it. Finish what you can without it, then say plainly what's left and what it needs.";

/// What the agent hears for a request the person declined: their reason,
/// if any, then not to ask again in this turn.
pub fn declined_text(reason: Option<&str>) -> String {
    match reason.map(str::trim).filter(|r| !r.is_empty()) {
        Some(reason) => format!("{PERSON_DECLINED}: {reason}. {DECLINED_TEXT}"),
        None => format!("{PERSON_DECLINED}. {DECLINED_TEXT}"),
    }
}

/// Whether `decision` is the person's own decline, as Ophio hands it to an
/// agent, rather than one Ophio made itself (a request nobody answered in
/// time, one too large to show).
pub fn declined_by_person(decision: &protocol::command::ApprovalDecision) -> bool {
    matches!(decision, protocol::command::ApprovalDecision::Deny { reason: Some(r) } if r.starts_with(PERSON_DECLINED))
}

/// What a Plan turn that can't call `request_access` (Claude Code's plan
/// mode refuses every MCP tool) does when the person asked for changes.
pub const PLAN_SWITCH: &str = "If the person asked you to change something rather than to plan it, say so in one short line and stop: they can switch this task to Work with one tap, and you carry on in this same session with what you've learned. Don't explain modes or settings beyond that.";

/// How an Ask or Plan run talks to the person.
macro_rules! reading {
    () => {
        "You are talking with the person through Ophio, the app on their phone that runs you on this computer. Your replies appear in Chat, its conversation view, rendered as Markdown: keep them readable on a phone. They answer by typing, speaking or drawing; a drawing comes back to you as labelled marks (A, B…) at normalized coordinates on the picture, each with what they typed or said about it. This run can't show them files or previews; if seeing something would help, say what to look at."
    };
}

/// Whether a run is told to propose work as cards: a chat that has the tool
/// for it. A chat working toward a goal does the work instead, and one
/// working on GitHub, or one Ophio started for something else, has no such
/// tool.
fn proposes(b: &ToolBridge) -> bool {
    b.chat
        && b.proposal_exposure
            .allows(b.computer_use, b.checklist_answers, b.github)
}

/// Where the agent's words go and what it can put in front of the person. A
/// Work run with the bridge has the tools for showing them things
/// (`crate::bridge::PERSON_TOOLS`), for asking another agent
/// (`crate::bridge::ASK_TOOLS`) and, unless it works on GitHub, for
/// planning their GitHub work (`crate::bridge::WORK_TOOLS`). Ask and Plan
/// runs only read, as does a run that only answers on the checklist. None
/// for the computer specialist, which acts on the computer for another task
/// and doesn't talk to the person.
pub fn person_instruction(spec: &RunSpec) -> Option<&'static str> {
    use crate::bridge::HelperExposure;
    macro_rules! helper_instructions {
        ($b:expr, $($text:expr),+ $(,)?) => {
            match $b.helper_exposure {
                HelperExposure::Native => concat!($($text),+, "\n\n", asking!()),
                HelperExposure::Off => concat!($($text),+),
                HelperExposure::Managed => concat!($($text),+, "\n\n", "Call delegate_helper with no arguments to see which helpers the person allows and whether each can edit this project. Run only a listed helper, with its slot number and a narrow request. Do not ask it to evade access or approval rules. Do not edit the same files while a writable helper is running."),
            }
        };
    }
    match &spec.bridge {
        Some(b) if b.computer_use => None,
        Some(b) if b.checklist_answers => Some(reading!()),
        // What a chat proposes comes before asking for more, so work that
        // deserves its own task goes on a card rather than into the chat.
        Some(b) if b.read_only && proposes(b) && b.helper_exposure == HelperExposure::Managed => {
            Some(helper_instructions!(
                b,
                reading!(),
                "\n\n",
                proposing!(),
                "\n\n",
                read_more!()
            ))
        }
        Some(b) if b.read_only && b.helper_exposure == HelperExposure::Managed => {
            Some(helper_instructions!(b, reading!(), "\n\n", read_more!()))
        }
        Some(b) if b.read_only && proposes(b) => Some(concat!(
            reading!(),
            "\n\n",
            proposing!(),
            "\n\n",
            read_more!()
        )),
        Some(b) if b.read_only => Some(concat!(reading!(), "\n\n", read_more!())),
        Some(b) if spec.mode == TaskMode::Work && b.github => {
            Some(helper_instructions!(b, talking!(), "\n\n", more!()))
        }
        Some(b) if spec.mode == TaskMode::Work && proposes(b) => Some(helper_instructions!(
            b,
            talking!(),
            "\n\n",
            planning!(),
            "\n\n",
            proposing!(),
            "\n\n",
            more!()
        )),
        Some(b) if spec.mode == TaskMode::Work => Some(helper_instructions!(
            b,
            talking!(),
            "\n\n",
            planning!(),
            "\n\n",
            more!()
        )),
        _ => Some(reading!()),
    }
}

/// How the computer-use specialist works: with its own tools
/// ([`crate::bridge::COMPUTER_TOOLS`]) on the target it is bound to, and no
/// other way to reach the computer.
pub const COMPUTER_INSTRUCTION: &str = "Use only the provided computer tools on the bound target. Observe before acting and after changes. Ask the person through request_human when a private step or decision is needed. A refused or expired call is a stop boundary; never try another route. The person may pause you while they watch: a call then waits until they resume you, and comes back with nothing done and the screen as it is now. That is not a refusal, so carry on from that screen. Report observed results and uncertainties.";

/// [`COMPUTER_INSTRUCTION`] for the computer specialist; None for any other run.
pub fn computer_instruction(spec: &RunSpec) -> Option<&'static str> {
    spec.bridge
        .as_ref()
        .filter(|b| b.computer_use)
        .map(|_| COMPUTER_INSTRUCTION)
}

/// What a run that answers to the person says when something blocks it.
/// Between them and the agent sit Ophio, GitHub, the agent's own program,
/// the computer and the network, and they can't tell which one stopped the
/// work unless the agent says.
macro_rules! blockers {
    () => {
        "If something blocks you, say plainly which system it comes from: an Ophio setting or permission, GitHub, Claude Code, Codex, the computer or its operating system, the network, or the project's own tools. Then say how the person can fix it, with the pros and cons of each way and the one you'd pick, pointing them to the place in Ophio that fixes it when there is one rather than to a terminal command: GitHub's permission to change Actions workflows, for one, comes from signing in to GitHub again in Ophio's Settings › Agents and accounts › Accounts."
    };
}

/// How a run asks the person anything, by any means: the rule the Sort
/// writes its notes by (`services::github_after`), since they read it on a
/// phone without having seen the work, and a question that names the
/// choices and recommends one is answered with a tap.
macro_rules! questions {
    () => {
        "Write every question for the person, however you ask it, for someone who hasn't seen your work and reads only the question, on a phone: plain words, without file names, internal names, ticket numbers or jargon. Where there are choices, name each in a few words and say which you would pick and why. Three short sentences at most."
    };
}

/// That a turn holding the project never waits in it, and how not to: an
/// agent that sleeps, polls or waits on a person in its turn keeps every
/// other task of the project from starting. For a run with the bridge,
/// whose `wake_me` ([`crate::bridge::WAKE_TOOL`]) waits for it, and whose
/// `checklist_add` waits on what the person does.
macro_rules! waiting {
    () => {
        "Never wait in your turn: while it runs you hold the project and nobody else can work on it. Don't sleep, poll or watch anything in it (CI or a pull request's checks, a deploy, a long build, a reply), and don't stop to wait for an answer. To keep an eye on something or check back on it, call the wake_me tool, then end your turn at once. When you're blocked on the person, finish everything that doesn't depend on them, then end your turn with a short summary of exactly what you need; their answer comes as your next message. What they must do themselves goes on the checklist with checklist_add instead, marked waiting if it blocks you: their tick starts your next turn. A question nobody answers in 10 minutes comes back to you to carry on without it, and Ophio stops a turn that shows no sign of work for 30 minutes or spends 30 minutes waiting."
    };
}

/// What a run told questions are off says, and what it is told when it
/// asks anyway: [`HOLD_QUESTIONS`].
macro_rules! no_questions {
    () => {
        "The person has turned questions off in Ophio: don't ask them anything while you work. Hold every question until the end of your turn. When you can answer one yourself, by looking it up or by making the best choice, do that and carry on, and say in your summary what you chose and why, so they can change it. Otherwise finish all the work you can without it, then end your turn with a short summary that lists the questions you held."
    };
}

/// What a run with the bridge, whose `can_ask`
/// ([`crate::bridge::QUESTIONS_TOOL`]) says whether questions are on now,
/// does before it asks: the person can turn them off or on while it works.
macro_rules! may_ask {
    () => {
        "Before you ask the person anything, call can_ask: they can turn questions off or on while you work."
    };
}

/// How a run runs the project's checks so that Ophio can tell from each
/// command's exit status whether it passed (`crate::checks`): a check piped
/// into `grep` or followed by other commands has its status hidden.
#[cfg(not(windows))]
macro_rules! checks {
    () => {
        "Run each check (tests, build, lint) alone or after &&, never piped into grep or head: Ophio reads whether it passed from its exit status. To shorten its output, start with set -o pipefail; and pipe it into tail."
    };
}
/// On Windows, Codex runs commands in PowerShell, which has no `pipefail`
/// and, before version 7, no `&&`; Claude Code runs them in Git Bash.
#[cfg(windows)]
macro_rules! checks {
    () => {
        "Run each check (tests, build, lint) on its own, never piped into another command: Ophio reads whether it passed from its exit status."
    };
}

/// How a run tells Øphio what its turn came to, so the person is offered
/// what comes next: an answer, carrying on, new work to start, or archiving
/// it. Read by the companion's `reported` module.
macro_rules! outcome {
    () => {
        "End every turn's last message, after the person's summary, with one JSON object fenced as ophio-outcome. Ophio hides it and offers next steps. Omit empty fields:\n- status: \"done\" if the request is complete, \"needs_you\" if blocked on their answer, decision or action, \"unfinished\" if you stopped with work you could still do.\n- questions: what they must answer or do, worded as above. Use strings or, for choices, objects with ask, 2 to 4 short options and your pick copied from them.\n- remaining: one short line per unfinished item.\n- new_work: separate tasks found or proposed this turn, at most 8, each {\"title\", \"brief\", \"mode\"}. Brief an agent new to the conversation, completely, in up to 20,000 characters. Use \"ask\" to find out, \"plan\" to show choices first (both read-only), \"work\" to change things. \"issue\": GitHub issue number. \"project\": only when the task belongs to another project on this computer, never just to read it; a plan or a question about it runs there too. \"needs\": only essentials from {\"internet\", \"local_network\", \"whole_computer\", \"desktop\": true, \"read\": [other projects]}. For project and read, use the project name as shown in Ophio, or the absolute path to its folder. Omit a requested plan: Ophio offers to carry it out. Order these startable cards as recommended, prerequisites first.\n```ophio-outcome\n{\"status\":\"needs_you\",\"questions\":[{\"ask\":\"Keep the old export? I’d remove it because nobody uses it.\",\"options\":[\"Keep it\",\"Remove it\"],\"pick\":\"Remove it\"}]}\n```"
    };
}

/// What an agent that asks while questions are off is told, in place of an
/// answer, and `can_ask` says then.
pub const HOLD_QUESTIONS: &str = no_questions!();

/// How a run answers to the person: what it says when something blocks it
/// and how it words a question; with the bridge, never to wait in its turn
/// and to check before it asks whether questions are on; when they have
/// turned questions off in Ophio's settings, to hold its questions for the
/// end of its turn; and to end each turn with its outcome for Ophio. A
/// computer-use run has none of the bridge's tools for waiting or asking,
/// and asks through its own `request_human`, so it is told only what to say
/// when blocked, how to ask and how to report: Codex's run is the
/// specialist itself, and Claude's is the supervisor that reports the
/// specialist's result.
pub fn conduct_instruction(spec: &RunSpec) -> Option<&'static str> {
    if spec.bridge.as_ref().is_some_and(|b| b.computer_use) {
        return Some(concat!(
            blockers!(),
            "\n\n",
            questions!(),
            "\n\n",
            outcome!()
        ));
    }
    // Only answering on the checklist, or only reading with request_access,
    // it has no tool to wait or ask with.
    let tools = (spec.bridge.as_ref()).is_some_and(|b| !b.checklist_answers && !b.read_only);
    Some(match (tools, spec.questions) {
        (false, true) => concat!(
            blockers!(),
            "\n\n",
            questions!(),
            "\n\n",
            checks!(),
            "\n\n",
            outcome!()
        ),
        (false, false) => concat!(
            blockers!(),
            "\n\n",
            questions!(),
            "\n\n",
            no_questions!(),
            "\n\n",
            checks!(),
            "\n\n",
            outcome!()
        ),
        (true, true) => concat!(
            blockers!(),
            "\n\n",
            questions!(),
            "\n\n",
            waiting!(),
            "\n\n",
            may_ask!(),
            "\n\n",
            checks!(),
            "\n\n",
            outcome!()
        ),
        (true, false) => concat!(
            blockers!(),
            "\n\n",
            questions!(),
            "\n\n",
            waiting!(),
            "\n\n",
            may_ask!(),
            "\n\n",
            no_questions!(),
            "\n\n",
            checks!(),
            "\n\n",
            outcome!()
        ),
    })
}

/// Where a Work run puts what nobody needs to keep, and what happens to it.
/// Left alone, agents leave screenshots, recordings and builds in the
/// project or in a temporary folder that may be held in memory, where they
/// stay until someone deletes them by hand. None for the computer
/// specialist, which keeps what it sees in memory.
pub fn scratch_instruction(spec: &RunSpec) -> Option<String> {
    let scratch = spec.scratch.as_ref()?;
    if spec.mode != TaskMode::Work || spec.bridge.as_ref().is_some_and(|b| b.computer_use) {
        return None;
    }
    Some(format!(
        "This task has a scratch folder, `{}` (also ${SCRATCH_ENV}). Put files nobody needs to keep there, not in the project or /tmp: screenshots, screen recordings, renders, downloads, test builds, logs. Ophio deletes it with everything in it once the task is archived or two days after it finishes, so save anything worth keeping in the project. To delete anything, write each path out in full, never built from a variable such as ${SCRATCH_ENV}, and cd out of a folder before deleting it or a folder that holds it: an empty variable deletes far more than you meant, and nobody may be asked first. Stop programs you started once nothing needs them, and don't start any that slip out of this run (systemd-run, a session of their own, containers) unless the person asks: Ophio can't end those for you.",
        scratch.display()
    ))
}

/// The Git branch the person chose for a task. Ophio neither creates nor
/// checks it out: the folder may hold their uncommitted changes, so the agent
/// decides how to get there safely, or says it can't. A new branch is made
/// before any file changes, so read-only runs never make it.
pub fn branch_instruction(branch: &TaskBranch) -> String {
    let name = &branch.name;
    if branch.new {
        format!(
            "The person wants this task's work done on a new Git branch `{name}`. Before changing any file, create it from what is checked out and switch to it (`git switch -c {name}` keeps every uncommitted change). If it already exists and this task didn't make it, tell them before changing anything; if this task made it, switch to it only if that keeps every uncommitted change."
        )
    } else {
        format!(
            "The person wants this task's work done on the Git branch `{name}`. If another branch is checked out, switch only if that keeps every uncommitted change; otherwise tell them before changing anything."
        )
    }
}

/// When to call the companion's added tool, only in a run that has it: a
/// Plan or Ask run reaches the bridge's own tools only as a read-only one.
pub fn added_instruction(spec: &RunSpec) -> Option<&str> {
    let bridge = spec.bridge.as_ref()?;
    bridge.added_tool()?;
    if spec.mode != TaskMode::Work && !bridge.read_only {
        return None;
    }
    Some(&bridge.added.as_ref()?.instruction)
}

/// The project's enabled approved checks, only when this run can read them.
/// The service supplies the names from its own store, not from project files.
pub fn checks_instruction(spec: &RunSpec) -> Option<String> {
    let bridge = spec.bridge.as_ref()?;
    if !bridge.checks
        || bridge.computer_use
        || bridge.checklist_answers
        || bridge.check_names.is_empty()
    {
        return None;
    }
    // JSON quotes keep names visibly separate from the instructions around them.
    let names = serde_json::to_string(&bridge.check_names).ok()?;
    let work = spec.mode == TaskMode::Work && !bridge.read_only;
    let before_finishing = if work {
        "; run them before finishing work"
    } else {
        ""
    };
    let changes = if work {
        "Propose changes with checks_propose; they apply only when the person accepts them."
    } else {
        "This turn cannot change them; changes need a Work task and the person's acceptance."
    };
    Some(format!(
        "Ophio runs this project's approved checks itself after a Work task changes files: {names}{before_finishing}. Use checks_read to see their full definitions. {changes}"
    ))
}

/// What a run starts from, as it was read when the task was made. Later runs
/// of the task use the same text even if the file has changed since: the
/// harness loads the file itself only while it is still the one read then.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RunStart {
    Agent {
        name: String,
        /// The agent file's body, without its frontmatter.
        instructions: String,
        native: Option<NativeEntry>,
        /// The agent's file, canonical.
        #[serde(default)]
        file: PathBuf,
        /// SHA-256 of the file's bytes as they were read.
        #[serde(default)]
        digest: String,
    },
    Skill {
        name: String,
        /// Absolute path of its `SKILL.md`.
        skill_file: PathBuf,
        native: Option<NativeEntry>,
        /// Its `SKILL.md` after the frontmatter; none in a start saved
        /// before it was kept.
        #[serde(default)]
        instructions: Option<String>,
        /// SHA-256 of `SKILL.md`'s bytes as they were read.
        #[serde(default)]
        digest: String,
    },
    Scratch,
}

/// An entry the harness finds itself, by its own name for it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NativeEntry {
    pub harness: HarnessKind,
    pub name: String,
    /// From the project's folder rather than the person's own.
    pub project: bool,
}

impl RunStart {
    /// The entry the harness finds itself, if `harness` is the one it is for.
    pub fn native(&self, harness: HarnessKind) -> Option<&NativeEntry> {
        match self {
            Self::Agent { native, .. } | Self::Skill { native, .. } => {
                native.as_ref().filter(|n| n.harness == harness)
            }
            Self::Scratch => None,
        }
    }
    /// Have the harness be told about the entry rather than load it itself.
    pub fn drop_native(&mut self) {
        if let Self::Agent { native, .. } | Self::Skill { native, .. } = self {
            *native = None;
        }
    }
    /// The skill's own folder, which the agent may read.
    pub fn skill_folder(&self) -> Option<&std::path::Path> {
        match self {
            Self::Skill { skill_file, .. } => skill_file.parent(),
            _ => None,
        }
    }
    /// The file the harness would load itself, and the digest it was read
    /// with, while it is to be loaded natively.
    pub fn native_file(&self) -> Option<(&std::path::Path, &str)> {
        match self {
            Self::Agent {
                native: Some(_),
                file,
                digest,
                ..
            } => Some((file, digest)),
            Self::Skill {
                native: Some(_),
                skill_file,
                digest,
                ..
            } => Some((skill_file, digest)),
            _ => None,
        }
    }
}

/// The entry `spec` starts from that `harness` loads itself in this run. Only
/// in Work: Ask and Plan keep to their own read-only tools and settings. A
/// project's own entry only where the project's settings apply, as the
/// harness otherwise doesn't read the project's folder for it.
pub fn native_start(spec: &RunSpec, harness: HarnessKind) -> Option<&NativeEntry> {
    spec.start
        .as_ref()?
        .native(harness)
        .filter(|n| spec.mode == TaskMode::Work && (!n.project || spec.project_settings))
}

/// Whether the harness has `spec`'s start loaded itself, so its instructions
/// aren't added: an agent it loads for this run, or a skill it invokes with
/// the first prompt of a new session. A resumed session is given a skill's
/// instructions again: the run that began it may not have invoked it, as in a
/// plan carried out by Work.
pub fn start_loaded(spec: &RunSpec, harness: HarnessKind) -> bool {
    match spec.start {
        Some(RunStart::Skill { .. }) if spec.resume_session.is_some() => false,
        _ => native_start(spec, harness).is_some(),
    }
}

/// Added instructions for a run that starts from an agent or a skill, unless
/// `native` says the harness is loading it itself.
pub fn start_instruction(start: &RunStart, native: bool) -> Option<String> {
    match start {
        _ if native => None,
        RunStart::Agent {
            name, instructions, ..
        } => Some(format!(
            "For this task, act as the agent “{name}”, following its instructions below as well as these.\n\n{instructions}"
        )),
        RunStart::Skill {
            name,
            skill_file,
            instructions: None,
            ..
        } => Some(format!(
            "This task uses the skill “{name}”. Before starting, read its instructions in {} and follow them. Paths it mentions are relative to its folder.",
            skill_file.display()
        )),
        RunStart::Skill {
            name,
            instructions: Some(instructions),
            ..
        } => Some(format!(
            "This task uses the skill “{name}”: follow its instructions below as well as these. Paths they mention are relative to {}.\n\n{instructions}",
            start
                .skill_folder()
                .unwrap_or(std::path::Path::new("/"))
                .display()
        )),
        RunStart::Scratch => None,
    }
}

#[async_trait]
pub trait HarnessAdapter: Send + Sync + std::fmt::Debug + 'static {
    fn kind(&self) -> HarnessKind;

    /// Detect installation, version, account readiness, models and the
    /// truthful capability table. Must not start a paid or billable action.
    async fn probe(&self) -> HarnessInfo;

    /// Start a managed run. Returns once the native process is spawned and
    /// the adapter is ready to stream events; native acknowledgement arrives
    /// later as [`HarnessEvent::SessionStarted`].
    async fn start_run(&self, spec: RunSpec) -> Result<RunStarted, HarnessError>;

    /// Start a Live turn with a fixed native model. Only adapters that can
    /// confirm the selection before writing the prompt may opt in.
    async fn start_live_run(&self, _spec: RunSpec) -> Result<RunStarted, HarnessError> {
        Err(HarnessError::Unsupported(
            "This agent cannot confirm the Live model.".into(),
        ))
    }
}

/// The exact native model and effort for one child of a managed run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeHelper {
    pub model: String,
    pub effort: Option<String>,
}

/// What directly triggered this run, independent of whose access it uses.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunStarter {
    /// A person explicitly sent a message or asked to start or resume now.
    Person,
    /// Ophio started the run without a new, direct request from the person.
    /// Also used when the original trigger is not known.
    #[default]
    Ophio,
    /// An agent directly asked Ophio to start this run as a helper.
    Agent,
}

#[derive(Debug, Clone)]
pub struct RunSpec {
    pub run_id: RunId,
    /// The immediate trigger for this run, not for an earlier turn of the task.
    pub started_by: RunStarter,
    pub task_id: TaskId,
    pub mode: TaskMode,
    pub cwd: PathBuf,
    pub prompt: PromptInput,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub launch_policy: Option<protocol::model::LaunchPolicy>,
    /// Ophio-owned native session to resume, if continuing earlier work.
    pub resume_session: Option<String>,
    /// Outside native session to copy for the first run only. Leave
    /// `resume_session` and `resume_from_mode` unset; the harness must report
    /// a distinct identity in `SessionStarted`. Do not use the source ID for
    /// later turns or carry the source's permissions into the copy.
    pub fork_from: Option<String>,
    /// Mode of the previous run, for explicit permission changes on resume.
    pub resume_from_mode: Option<TaskMode>,
    pub mission: Option<Mission>,
    /// Git branch to tell the agent to work on; see [`branch_instruction`].
    pub branch: Option<TaskBranch>,
    /// The agent or skill the task started from.
    pub start: Option<RunStart>,
    /// MCP bridge that Ophio provides (approval prompts, computer-use tools).
    pub bridge: Option<ToolBridge>,
    /// Whether the harness applies the settings committed in the project
    /// folder, which can allow tools and run commands. Only the owner turns
    /// this on, for one project, at the computer.
    pub project_settings: bool,
    /// What the computer's accounts give the run.
    pub env: RunEnv,
    /// What the run is told about the task's GitHub link: the repository,
    /// what it may post and how. Appended to the task's framing.
    pub github: Option<String>,
    /// The task's scratch folder, for files nobody needs to keep; see
    /// [`scratch_instruction`]. Ophio deletes it once the task is done.
    pub scratch: Option<PathBuf>,
    /// The conversation's folder of files the person attached, outside the
    /// project and holding only plain files under names Ophio chose. The
    /// agent may read it, wherever its sandbox lets it read, and never
    /// write it. Files sent while the run goes on appear in it.
    pub attached: Option<PathBuf>,
    /// Whether the person welcomes questions, their setting for every task.
    /// Off, the run makes its own choices and asks only when it truly
    /// can't; see [`conduct_instruction`].
    pub questions: bool,
    /// What holds a conversation's agent to the folders and internet the
    /// person chose. None runs it as it is.
    pub sandbox: Option<std::sync::Arc<dyn crate::sandbox::Sandbox>>,
    /// The conversation may reach the internet: an Ask run is given the
    /// agent's web tools.
    pub web: bool,
    /// What the person disabled in Ophio, which the run is never given.
    pub disabled: Disabled,
    /// None preserves native behavior; an empty list switches native delegation off.
    pub helper_policy: Option<Vec<NativeHelper>>,
}

impl RunSpec {
    /// Validate the launch after Accounts supplied its final environment.
    /// Native login and the sandbox's own local relay stay in charge; a
    /// provider key, model endpoint or third-party billing override may not.
    pub fn require_live_route(&self) -> Result<(), HarnessError> {
        if self.started_by != RunStarter::Person
            || self.model.as_deref().is_none_or(|m| m.trim().is_empty())
        {
            return Err(HarnessError::Unsupported(
                "Live needs a person and a specific model.".into(),
            ));
        }
        if self.env.0.iter().any(|(key, _)| {
            let key = key.to_ascii_uppercase();
            [
                "ANTHROPIC_",
                "CLAUDE_CODE_",
                "OPENAI_",
                "AZURE_OPENAI_",
                "OPENROUTER_",
                "CODEX_",
                "GEMINI_",
                "GOOGLE_",
                "VERTEX_",
                "ANTIGRAVITY_",
            ]
            .iter()
            .any(|prefix| key.starts_with(prefix))
        }) {
            return Err(HarnessError::AccountNotReady(
                "Live needs native sign-in without a provider key or account override.".into(),
            ));
        }
        Ok(())
    }

    /// Validate the first-run handoff contract before contacting a harness.
    pub fn fork_source(&self) -> Result<Option<&str>, HarnessError> {
        let Some(source) = self.fork_from.as_deref() else {
            return Ok(None);
        };
        if self.resume_session.is_some() || self.resume_from_mode.is_some() {
            return Err(HarnessError::Protocol(
                "An outside conversation must be copied into a new session, not resumed.".into(),
            ));
        }
        if source.is_empty()
            || source.starts_with('-')
            || source.chars().any(|c| c.is_whitespace() || c.is_control())
        {
            return Err(HarnessError::Protocol(
                "The outside conversation has an invalid native session ID.".into(),
            ));
        }
        Ok(Some(source))
    }
}

/// Skills, agents and files the person disabled in Ophio (D-071). The
/// harness keeps each from the run, and from the agents it starts: not
/// listed, not callable, not loaded. Nothing outside the run changes, and
/// the files are never touched.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Disabled {
    /// Skills, and Claude Code's commands, which it lists as skills. One
    /// reached through a link is here once for each path, with one name.
    pub skills: Vec<DisabledEntry>,
    /// Subagent definitions.
    pub agents: Vec<DisabledEntry>,
    /// Instruction and rule files, by host path: Claude Code's CLAUDE.md
    /// files and rules, and AGENTS.md files in the run's project. A file
    /// reached through a link is here both where it was found and where it
    /// leads, as an agent may know it by either.
    pub files: Vec<PathBuf>,
    /// Claude Code's memory of the run's folder: its MEMORY.md is disabled,
    /// and Claude Code reads its memory only as a whole.
    pub memory: bool,
    /// The output style Claude Code is set to use is disabled.
    pub output_style: bool,
}

impl Disabled {
    pub fn is_empty(&self) -> bool {
        self.skills.is_empty()
            && self.agents.is_empty()
            && self.files.is_empty()
            && !self.memory
            && !self.output_style
    }
}

/// The launch arguments that keep what is disabled from an interactive
/// session of `harness` started in the folder given: Ophio's terminals start
/// Claude Code and Codex this way. Provided by the composition, which knows
/// the adapters.
#[derive(Clone)]
pub struct TerminalBlock(pub std::sync::Arc<TerminalArguments>);
/// See [`TerminalBlock`].
pub type TerminalArguments = dyn Fn(
        protocol::capability::HarnessKind,
        &std::path::Path,
        &Disabled,
    ) -> Result<Vec<String>, HarnessError>
    + Send
    + Sync;
impl std::fmt::Debug for TerminalBlock {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("TerminalBlock")
    }
}

/// A disabled skill or agent: its `SKILL.md` or agent file, the name its
/// harness knows it by, and that harness, when only one reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisabledEntry {
    pub path: PathBuf,
    pub name: String,
    pub harness: Option<protocol::capability::HarnessKind>,
}

/// Set in every run to the task's id. Øphio's own command line, run from a
/// task, refuses what only the person at the computer does: pairing, what a
/// device may do, and setup itself.
pub const TASK_ENV: &str = "OPHIO_TASK";

/// Set in a run to its task's scratch folder, [`RunSpec::scratch`].
pub const SCRATCH_ENV: &str = "OPHIO_SCRATCH";

/// Environment variables from the computer's accounts. The values are keys
/// and tokens, so `Debug` shows the names only.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct RunEnv(pub Vec<(String, String)>);
impl std::fmt::Debug for RunEnv {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list()
            .entries(self.0.iter().map(|(name, _)| name))
            .finish()
    }
}

/// How the adapter reaches the companion's local MCP bridge. The bridge is a
/// stdio MCP server process (`command` + `args`) that connects back to the
/// companion over a local socket bound to this run.
#[derive(Debug, Clone)]
pub struct ToolBridge {
    /// Whether ordinary helpers are removed or replaced by the owner-controlled tool.
    pub helper_exposure: crate::bridge::HelperExposure,
    /// Whether and how this run may suggest work.
    pub proposal_exposure: crate::bridge::ProposalExposure,
    /// MCP server name to register with the harness.
    pub server_name: String,
    pub command: PathBuf,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    /// Tool name the harness should call for permission prompts, if the
    /// harness routes approvals through MCP (Claude Code).
    pub permission_tool: Option<String>,
    /// Computer-use tools are exposed (GUI specialist runs only).
    pub computer_use: bool,
    /// The agent browser's tools and the task's logins are exposed.
    pub browser: bool,
    /// The tools that post on the task's GitHub repository are exposed.
    pub github: bool,
    /// Only the checklist's read and reply tools are exposed
    /// (`crate::bridge::ANSWER_TOOLS`), whatever the mode: a read-only turn
    /// answering the person's question about the checklist.
    pub checklist_answers: bool,
    /// A read-only run (Plan, Ask) may ask for access and, with proposal
    /// exposure, suggest work. Project checks and helpers have their own rules.
    pub read_only: bool,
    /// The run is a chat's turn and receives the chat-specific prompt.
    pub chat: bool,
    /// The ordinary run has a project: expose checks_read, and checks_propose
    /// only in Work. True even when the project has no approved checks yet.
    pub checks: bool,
    /// Enabled approved check names for the run prompt, supplied by the service.
    /// Empty keeps the checks prompt out of projects with no enabled checks.
    pub check_names: Vec<String>,
    /// A tool the companion adds to this run's own
    /// ([`crate::bridge::AddedTool`]); set only on a run that takes it.
    pub added: Option<AddedGuide>,
}

/// What a harness needs to know of the companion's added tool: its name, for
/// the allowlist, and what the run is told about calling it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddedGuide {
    pub name: String,
    pub instruction: String,
}

impl ToolBridge {
    /// The added tool's name, for a run whose bridge lists it.
    pub fn added_tool(&self) -> Option<&str> {
        (self.added.as_ref())
            .filter(|_| !self.computer_use && !self.checklist_answers)
            .map(|added| added.name.as_str())
    }

    /// Adjust the harness's allowlist without widening the rest of its tool set.
    /// The schedules tool goes with it, for a chat only.
    pub fn scope_proposal_tool(&self, tools: &mut Vec<&str>) {
        use crate::bridge::{GOAL_TOOL, PROPOSE_TOOL, SCHEDULES_TOOL};
        let (exposure, use_, answers, github) = (
            self.proposal_exposure,
            self.computer_use,
            self.checklist_answers,
            self.github,
        );
        for (tool, allowed) in [
            (PROPOSE_TOOL, exposure.allows(use_, answers, github)),
            (
                SCHEDULES_TOOL,
                exposure.allows_schedules(use_, answers, github),
            ),
            (GOAL_TOOL, exposure.allows_goal(use_, answers)),
        ] {
            if !allowed {
                tools.retain(|&name| name != tool);
            } else if !tools.contains(&tool) {
                tools.push(tool);
            }
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct PromptInput {
    pub text: String,
    pub images: Vec<ImageInput>,
    /// When present, every image is a frame from this recording.
    pub feedback: Option<FeedbackInput>,
    /// Sound and video attached to the message. The text already says where
    /// each is, so an adapter gives its model what that model takes itself
    /// and may leave the rest out.
    pub media: Vec<MediaInput>,
}

/// Sound or video a message carries, as its content says rather than its
/// sender. Its path ends in the extension for what it holds, which is what
/// some programs go by.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaInput {
    pub kind: MediaKind,
    pub path: PathBuf,
    /// Its name to show.
    pub name: String,
    pub media_type: String,
    pub size: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaKind {
    Sound,
    /// Moving pictures, with or without sound.
    Video,
}

#[derive(Debug, Clone)]
pub struct ImageInput {
    /// File on the host (an artifact) — adapters pass paths or read bytes as
    /// their native interface requires.
    pub path: PathBuf,
    pub media_type: String,
}

pub struct RunStarted {
    pub control: std::sync::Arc<dyn RunControl>,
    pub events: mpsc::Receiver<HarnessEvent>,
}

impl std::fmt::Debug for RunStarted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RunStarted").finish_non_exhaustive()
    }
}

/// Stable companion reference for a follow-up, independent of native queue order.
/// Initial and resume prompts have no reference. Adapters return this unchanged
/// with every later delivery update, even after the send future is cancelled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct MessageRef(pub CommandId);

/// An opaque host-only identity for one observed native turn. A run
/// can have several of these, including when a held message starts a turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComputerTurn(CommandId);

impl ComputerTurn {
    pub fn fresh() -> Self {
        Self(CommandId::new())
    }
}

/// Control surface of one live run.
#[async_trait]
pub trait RunControl: Send + Sync + 'static {
    /// Snapshot at admission, not when a delayed command reaches the agent.
    fn computer_turn(&self) -> Option<ComputerTurn> {
        None
    }

    /// Check the admitted turn again in the native writer. Never retarget a
    /// correction, queue it, or start a turn when its target has ended.
    async fn steer_computer(
        &self,
        _message_ref: MessageRef,
        _input: PromptInput,
        _expected: ComputerTurn,
    ) -> Result<DeliveryState, HarnessError> {
        Err(HarnessError::NotActive)
    }

    /// Deliver a follow-up/steering message. Returns the delivery state the
    /// native interface can actually confirm. Later confirmations must also
    /// emit `MessageDelivery` for this reference, even if this future was dropped.
    async fn send_message(
        &self,
        message_ref: MessageRef,
        input: PromptInput,
        delivery: MessageDelivery,
    ) -> Result<DeliveryState, HarnessError>;

    /// Whether `resume_turn` can work for this run at all. False means a
    /// message sent after the parent turn ended waits for the process to end.
    fn can_resume_turn(&self) -> bool {
        false
    }

    /// After `HarnessEvent::ParentEnded`, while background work keeps the
    /// process: give the agent this message now, as its next turn. The
    /// background work goes on. Reports `HarnessEvent::TurnResumed` before
    /// anything is written; the turn then ends like the parent's.
    /// `NotActive` and `Unsupported` both promise that nothing was written and
    /// no event was sent, so the caller may keep the message for later.
    /// After any other error the message may have been written.
    async fn resume_turn(
        &self,
        _message_ref: MessageRef,
        _input: PromptInput,
    ) -> Result<DeliveryState, HarnessError> {
        Err(HarnessError::Unsupported(
            "A new message while background work finishes".into(),
        ))
    }

    /// Native interrupt of the current turn. Must not wait behind any queue.
    /// Withdraws every held message first, each reported as
    /// MessageDelivery::Cancelled before the run's exit; none is written later.
    async fn interrupt(&self) -> Result<(), HarnessError>;

    /// Refuse every later message and write no held one, from this call on.
    /// Stop and Force stop call it before anything that can wait, so a turn
    /// ending in the meantime cannot hand a held message to the agent. Each
    /// held message is withdrawn by the next turn end, `interrupt` or
    /// `terminate`, reported as MessageDelivery::Cancelled before the run's
    /// exit. A message already written is never reported withdrawn. Never waits.
    fn close_admission(&self);

    /// The next message is the person's own: what they declined in this
    /// turn may be asked for again. Ophio's own messages never call this.
    fn person_spoke(&self) {}

    /// Answer a native approval request raised by this run (Codex JSON-RPC
    /// requests). Approvals that arrive through the MCP bridge are answered by
    /// the bridge, not here.
    async fn resolve_approval(
        &self,
        native_request_id: &str,
        decision: &ApprovalDecision,
    ) -> Result<(), HarnessError>;

    /// End the native session/process cleanly (after interrupt if needed).
    async fn shutdown(&self) -> Result<(), HarnessError>;

    /// Force termination of the owned native process group. Success confirms
    /// termination, not just delivery of a request. Detached/remote children
    /// remain separate facts. Ordinary companion shutdown must use `shutdown`.
    /// Held messages are withdrawn exactly as for `interrupt`.
    async fn terminate(&self) -> Result<(), HarnessError> {
        Err(HarnessError::Unsupported(
            "Owned process termination cannot be confirmed by this adapter".into(),
        ))
    }

    /// Remove exactly this message while still held in the adapter queue.
    /// A successful withdrawal also emits MessageDelivery::Cancelled, even
    /// when the caller drops this future. After native write, refuse it.
    async fn cancel_message(&self, _message_ref: MessageRef) -> Result<(), HarnessError> {
        Err(HarnessError::Unsupported(
            "Queued message withdrawal".into(),
        ))
    }

    /// Close message admission, discard queued work, and pause this native
    /// session. Success certifies that its process tree has exited or that the
    /// native session is idle with no running tool. An interrupt acknowledgement
    /// alone is insufficient. The caller fences input and observation first.
    /// Continuing requires an explicit new run with `resume_session`.
    async fn pause_for_private(&self) -> Result<(), HarnessError> {
        Err(HarnessError::Unsupported(
            "The adapter cannot confirm that the native session and its tools are paused".into(),
        ))
    }

    /// Managed native process identity, used only to exclude it from outside observations.
    fn process_id(&self) -> Option<u32> {
        None
    }

    /// How much of what the run started ends with it. `None` when the adapter
    /// does not keep the run's processes together.
    fn containment(&self) -> Option<Containment> {
        None
    }

    /// The kernel group (a Linux cgroup directory) holding every process the
    /// run started, when there is one. A later companion reads it to learn,
    /// without guessing, whether anything the run began could still be
    /// running. `None` when the run has no such group.
    fn run_group(&self) -> Option<std::path::PathBuf> {
        None
    }

    /// Native, child-scoped control. A process-group interrupt is not a substitute.
    fn child_stop_availability(&self, _native_ref: &str) -> protocol::capability::Availability {
        protocol::capability::Availability::Unsupported {
            reason: "This agent cannot stop this helper separately. Stop it in the agent’s terminal on the computer.".into(),
        }
    }

    /// Return only the result actually observed for this child after a bounded wait.
    async fn stop_child(&self, _native_ref: &str) -> Result<ChildStopResult, HarnessError> {
        Err(HarnessError::Unsupported(
            "Stop this helper in the agent’s terminal on the computer".into(),
        ))
    }
}

/// What an adapter calls a running step that starts or waits on helper agents,
/// when the agent has no tool name for it. The watchdog counts such a step as
/// helpers at work, not as one step that has run long.
pub const HELPER_STEP: &str = "Helper agents";

/// Structured observations from the native call; never inferred from its prose.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ActivityEvidence {
    pub command: Option<String>,
    pub output: Option<String>,
    pub not_executed: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum HarnessEvent {
    /// Native tool acknowledged the run and reported its identity.
    SessionStarted {
        native_session: String,
        actual_model: Option<String>,
        actual_effort: Option<String>,
        account_label: Option<String>,
    },
    TurnStarted,
    AgentTextDelta {
        message_key: String,
        text: String,
    },
    PlanUpdated {
        steps: Vec<protocol::model::ProgressStep>,
    },
    AgentMessage {
        message_key: String,
        text: String,
    },
    Activity {
        key: String,
        tool: String,
        summary: String,
        status: ActivityStatus,
        detail: Option<String>,
        evidence: Option<ActivityEvidence>,
    },
    /// The adapter later confirmed these activity IDs never ran. This does
    /// not make a second timeline row for the same call.
    ActivitiesNotExecuted {
        keys: Vec<String>,
    },
    ApprovalRequested(NativeApproval),
    /// The native tool resolved/cancelled a request by itself (timeout,
    /// terminal answer, turn ended).
    ApprovalClosed {
        native_request_id: String,
        /// None when native resolution/cleanup does not disclose a decision.
        outcome: Option<ApprovalOutcome>,
    },
    Child {
        lifetime: Option<protocol::model::ChildLifetime>,
        native_ref: String,
        label: String,
        state: ChildState,
    },
    /// A follow-up update. `QueuedForBoundary` is unwritten; once dispatched,
    /// report `HostAccepted` (or `Unknown` for an uncertain write) before exit.
    /// Only a native acknowledgement establishes `NativeDelivered`.
    MessageDelivery {
        message_ref: MessageRef,
        state: DeliveryState,
    },
    TurnCompleted {
        usage: Option<UsageSummary>,
    },
    /// Process/session ended, and so has everything a contained run started.
    /// Always the last event.
    Exited {
        exit: RunExit,
        outcome: Option<RunOutcome>,
    },
    /// Non-fatal protocol oddity worth recording.
    Warning {
        text: String,
    },
    /// A provider usage notice, separate from the reply and from other warnings.
    /// The computer stores identical wording at most once per conversation/day.
    UsageNotice {
        text: String,
    },
    /// Cumulative native result evidence for this run. Emitted before turn completion.
    Results {
        outcome: RunOutcome,
    },
    /// Parent turn ended, but native background work still needs this controller,
    /// or finished and is about to be answered in a `LateTurnStarted` turn.
    /// Child events may follow; Exited remains the final process event.
    ParentEnded {
        exit: RunExit,
    },
    /// After `ParentEnded`, the agent began another turn by itself, as
    /// Claude Code does to answer background work that finished. That turn
    /// ends like the parent's: `ParentEnded` again while background work is
    /// left, else `Exited`. It can happen any number of times, also twice in
    /// a row when the first of them had nothing to say.
    LateTurnStarted,
    /// After `ParentEnded`, the agent is being given this message by
    /// `RunControl::resume_turn`: the run works again. Sent before the write,
    /// so every event before it belongs to what the run did earlier and every
    /// event after it to the turn that has the message. Ends with
    /// `ParentEnded` again while background work is left, else `Exited`.
    TurnResumed {
        message_ref: MessageRef,
    },
    /// The agent's process ended, but what the run started is not yet
    /// confirmed ended. The adapter keeps trying, sooner when asked to stop,
    /// and sends Exited once it is.
    CleanupPending,
    /// Native configuration prevents new work; also update readiness.
    ReadinessWarning {
        reason: String,
    },
    /// Last explicit native report of paid overage availability. Absence of a
    /// report is not proof that the account has paid extras turned off.
    PaidExtras {
        enabled: bool,
    },
    /// The account behind this run reached its usage limit. A model reply on
    /// a later run is the proof that it lifted.
    UsageLimited {
        resets_at: Option<protocol::time::Timestamp>,
    },
    /// The agent refused the run because its sign-in is gone or expired:
    /// Claude Code's "Please run /login", Codex's refused refresh token.
    /// The computer tells the person, once for the lapse, with a way to
    /// sign in again; a model reply on a later run or a new sign-in clears
    /// it. `reason` is the adapter's own words, never the agent's output.
    SignedOut {
        reason: String,
    },
}

impl HarnessEvent {
    /// Explain why a conversation no longer matches the native agent history.
    pub fn session_history_diverged(agent: &str) -> Self {
        Self::Warning {
            text: format!(
                "This conversation was also changed outside Øphio. Øphio is keeping both versions: \
                 turns here stay in this chat, and the other version stays in {agent}’s history. \
                 They no longer match."
            ),
        }
    }

    /// Calls `f` on every piece of text the event shows a person, so a value
    /// can be masked before the event is kept or sent. Identifiers the run
    /// is answered by are left alone.
    pub fn visit_text(&mut self, f: &mut dyn FnMut(&mut String)) {
        fn exit(exit: &mut RunExit, f: &mut dyn FnMut(&mut String)) {
            if let RunExit::Failed { reason } | RunExit::Unknown { reason } = exit {
                f(reason);
            }
        }
        match self {
            Self::SessionStarted { account_label, .. } => account_label.iter_mut().for_each(f),
            Self::PlanUpdated { steps } => steps.iter_mut().for_each(|step| f(&mut step.text)),
            Self::AgentTextDelta { text, .. }
            | Self::AgentMessage { text, .. }
            | Self::Warning { text }
            | Self::UsageNotice { text }
            | Self::ReadinessWarning { reason: text }
            | Self::Child { label: text, .. } => f(text),
            Self::Activity {
                summary,
                detail,
                evidence,
                ..
            } => {
                f(summary);
                detail.iter_mut().for_each(&mut *f);
                if let Some(evidence) = evidence {
                    evidence.command.iter_mut().for_each(&mut *f);
                    evidence.output.iter_mut().for_each(f);
                }
            }
            Self::ApprovalRequested(native) => {
                f(&mut native.title);
                native.headline.iter_mut().for_each(&mut *f);
                native.detail.iter_mut().for_each(&mut *f);
                native.raw_request.iter_mut().for_each(&mut *f);
                visit_serialized(&mut native.detail_lines, f);
                visit_question_text(&mut native.questions, f);
            }
            Self::Exited { exit: e, outcome } => {
                exit(e, f);
                visit_serialized(outcome, f);
            }
            Self::Results { outcome } => visit_serialized(outcome, f),
            Self::ParentEnded { exit: e } => exit(e, f),
            Self::TurnStarted
            | Self::LateTurnStarted
            | Self::TurnResumed { .. }
            | Self::ActivitiesNotExecuted { .. }
            | Self::ApprovalClosed { .. }
            | Self::MessageDelivery { .. }
            | Self::TurnCompleted { .. }
            | Self::CleanupPending
            | Self::PaidExtras { .. }
            | Self::UsageLimited { .. } => {}
            Self::SignedOut { reason } => f(reason),
        }
    }
}

/// Visit what the person reads, leaving the adapter's opaque question ids
/// intact. These ids must never be derived from native text or secrets.
pub fn visit_question_text(questions: &mut [ApprovalQuestion], f: &mut dyn FnMut(&mut String)) {
    for question in questions {
        question.header.iter_mut().for_each(&mut *f);
        f(&mut question.question);
        for option in &mut question.options {
            f(&mut option.label);
            option.description.iter_mut().for_each(&mut *f);
        }
    }
}

/// Visits every string inside a value the protocol already serializes.
pub fn visit_serialized<T>(value: &mut T, f: &mut dyn FnMut(&mut String))
where
    T: serde::Serialize + serde::de::DeserializeOwned,
{
    fn texts<'a>(value: &'a mut serde_json::Value, out: &mut Vec<&'a mut String>) {
        match value {
            serde_json::Value::String(text) => out.push(text),
            serde_json::Value::Array(items) => items.iter_mut().for_each(|v| texts(v, out)),
            serde_json::Value::Object(fields) => fields.values_mut().for_each(|v| texts(v, out)),
            _ => {}
        }
    }
    let Ok(mut tree) = serde_json::to_value(&*value) else {
        return;
    };
    let mut visited = tree.clone();
    let mut changed = Vec::new();
    let mut all = Vec::new();
    texts(&mut visited, &mut all);
    for (i, text) in all.into_iter().enumerate() {
        let before = text.clone();
        f(text);
        if *text != before {
            changed.push((i, text.clone()));
        }
    }
    if changed.is_empty() {
        return;
    }
    if let Ok(typed) = T::deserialize(&visited) {
        *value = typed;
        return;
    }
    // A changed string the type refuses is one of its own names, such as an
    // enum's, not text it carries: only that is left. Every other change is
    // kept, each checked with those kept before it.
    for (i, text) in changed {
        let mut next = tree.clone();
        let mut all = Vec::new();
        texts(&mut next, &mut all);
        *all.swap_remove(i) = text;
        if let Ok(typed) = T::deserialize(&next) {
            *value = typed;
            tree = next;
        }
    }
}

/// What ending a run reaches among the processes it started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Containment {
    /// Every process the run started, including work it moved into the
    /// background or detached from its session.
    Complete,
    /// Only processes that stayed in the agent's process group. `reason` says
    /// why nothing wider was available on this computer.
    ProcessGroup { reason: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChildStopResult {
    pub state: ChildState,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct NativeApproval {
    pub native_request_id: String,
    pub kind: ApprovalKind,
    pub title: String,
    /// The agent's own one-line account of the request, when it gives one.
    pub headline: Option<String>,
    /// The exact effect, for the computer to say what it would do.
    pub subject: crate::request_facts::Subject,
    pub detail: Option<String>,
    pub detail_lines: Vec<ApprovalDetailLine>,
    /// Multiple-choice questions the agent asked, answered by choice.
    pub questions: Vec<ApprovalQuestion>,
    pub raw_request: Option<String>,
    pub scope: String,
    /// `title` or `detail` is a cut preview of `raw_request`.
    pub shortened: bool,
    /// The tool call this request is for, when the harness names it: the key
    /// its activity reports under.
    pub tool_call: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum RunExit {
    Completed,
    Interrupted,
    Failed {
        reason: String,
    },
    /// Exit status could not be established.
    Unknown {
        reason: String,
    },
}

#[derive(Debug, thiserror::Error)]
pub enum HarnessError {
    #[error("{0} is not installed")]
    NotInstalled(String),
    #[error("account not ready: {0}")]
    AccountNotReady(String),
    #[error("unsupported by this harness: {0}")]
    Unsupported(String),
    /// Refused because a tool is too old: the agent's own, or Øphio. Said
    /// like `Unsupported`, and the person is offered that update.
    #[error("unsupported by this harness: {reason}")]
    Outdated {
        update: protocol::UpdateNeeded,
        reason: String,
    },
    /// The process could not be spawned; no prompt was handed to it.
    #[error("could not start agent: {0}")]
    SpawnFailed(String),
    #[error("run is not active")]
    NotActive,
    #[error("native protocol error: {0}")]
    Protocol(String),
    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),
    #[error("the message is no longer held; it may already have reached the agent")]
    MessageNotQueued,
}

impl HarnessError {
    pub fn code(&self) -> protocol::ErrorCode {
        use protocol::ErrorCode;
        match self {
            HarnessError::NotInstalled(_) => ErrorCode::Unsupported,
            HarnessError::AccountNotReady(_) => ErrorCode::AccountNotReady,
            HarnessError::Unsupported(_) | HarnessError::Outdated { .. } => ErrorCode::Unsupported,
            HarnessError::NotActive | HarnessError::MessageNotQueued => ErrorCode::Conflict,
            HarnessError::Protocol(_) => ErrorCode::NativeFailure,
            HarnessError::SpawnFailed(_) | HarnessError::Io(_) => ErrorCode::NativeFailure,
        }
    }

    /// Refused until `harness`'s own tool on the computer is updated.
    pub fn agent_outdated(harness: HarnessKind, reason: impl Into<String>) -> Self {
        HarnessError::Outdated {
            update: protocol::UpdateNeeded::Agent { harness },
            reason: reason.into(),
        }
    }

    /// What update would let this through, if one would.
    pub fn update(&self) -> Option<protocol::UpdateNeeded> {
        match self {
            HarnessError::Outdated { update, .. } => Some(*update),
            _ => None,
        }
    }
}

/// Process metadata only; command lines, environment and memory are excluded.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentProcess {
    pub pid: u32,
    pub ancestors: Vec<u32>,
    pub process_group: Option<u32>,
    pub start_key: String,
    pub harness: HarnessKind,
    pub executable: PathBuf,
    pub cwd: Option<PathBuf>,
    pub started_at: Option<protocol::time::Timestamp>,
}
#[derive(Debug, Clone)]
pub struct AgentSessionRecord {
    pub harness: HarnessKind,
    pub session_id: String,
    pub cwd: PathBuf,
    pub started_at: Option<protocol::time::Timestamp>,
    pub last_activity: Option<protocol::time::Timestamp>,
}
#[derive(Debug, Default)]
pub struct AgentSessionScan {
    pub processes: Vec<AgentProcess>,
    pub records: Vec<AgentSessionRecord>,
    pub coverage: Vec<String>,
}
/// Native history metadata; paths to transcripts stay with the reader.
#[derive(Debug, Clone)]
pub struct OutsideNative {
    pub harness: HarnessKind,
    pub native_session: String,
    pub cwd: PathBuf,
    pub title: Option<String>,
    pub branch: Option<String>,
    pub last_activity: protocol::time::Timestamp,
    pub source: protocol::outside::OutsideSource,
    pub busy: bool,
}
#[derive(Debug, Default)]
pub struct OutsideNativeScan {
    pub records: Vec<OutsideNative>,
    pub error: Option<String>,
}
/// Injectable operating-system table; implementations must revalidate start
/// identity and process-group scope before signalling an unmanaged process.
pub trait AgentProcessTable: Send + Sync + std::fmt::Debug + 'static {
    fn processes(&self) -> Result<Vec<AgentProcess>, HarnessError>;
    fn stop_group(&self, process: &AgentProcess) -> Result<ChildStopResult, HarnessError>;
}
#[async_trait]
pub trait AgentSessionSource: Send + Sync + std::fmt::Debug + 'static {
    async fn scan(&self) -> Result<AgentSessionScan, HarnessError>;
    async fn outside_scan(
        &self,
        _now: protocol::time::Timestamp,
    ) -> Result<OutsideNativeScan, HarnessError> {
        Err(HarnessError::Unsupported("Outside conversations".into()))
    }
    async fn outside_find(
        &self,
        _harness: HarnessKind,
        _native_session: &str,
    ) -> Result<Option<OutsideNative>, HarnessError> {
        Err(HarnessError::Unsupported("Outside conversations".into()))
    }
    async fn outside_preview(
        &self,
        _harness: HarnessKind,
        _native_session: &str,
        _before: Option<protocol::time::Timestamp>,
    ) -> Result<Option<(OutsideNative, Vec<protocol::outside::OutsideMessage>, bool)>, HarnessError>
    {
        Err(HarnessError::Unsupported("Outside conversations".into()))
    }
    async fn stop(&self, process: &AgentProcess) -> Result<ChildStopResult, HarnessError>;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::{HelperExposure, PROPOSE_TOOL, ProposalExposure};

    #[test]
    fn the_outcome_example_offers_short_answers_and_picks_one() {
        let (_, example) = outcome!().split_once("```ophio-outcome\n").unwrap();
        let value: serde_json::Value =
            serde_json::from_str(example.strip_suffix("\n```").unwrap()).unwrap();
        let question = &value["questions"][0];
        assert!(question["ask"].is_string());
        let options = question["options"].as_array().unwrap();
        assert!((2..=4).contains(&options.len()));
        assert!(options.contains(&question["pick"]));
    }

    /// Both ways to suggest a task say how long its instructions may be,
    /// since longer ones are refused.
    #[test]
    fn an_agent_is_told_how_long_a_brief_may_be() {
        assert_eq!(crate::bridge::MAX_BRIEF, 20_000);
        assert!(outcome!().contains("in up to 20,000 characters"));
        assert!(proposing!().contains("up to 20,000 characters"));
    }

    /// A GitHub-linked chat has no proposal tool, so telling it to propose
    /// work as cards sent it looking for a tool that isn't there.
    #[test]
    fn only_a_run_with_the_proposal_tool_is_told_to_propose() {
        for chat in [false, true] {
            for github in [false, true] {
                for exposure in [
                    ProposalExposure::Off,
                    ProposalExposure::Chat,
                    ProposalExposure::Scheduled,
                    ProposalExposure::Goal,
                ] {
                    let bridge = ToolBridge {
                        helper_exposure: HelperExposure::Off,
                        proposal_exposure: exposure,
                        server_name: String::new(),
                        command: PathBuf::new(),
                        args: Vec::new(),
                        env: Vec::new(),
                        permission_tool: None,
                        computer_use: false,
                        browser: false,
                        github,
                        checklist_answers: false,
                        read_only: true,
                        chat,
                        checks: false,
                        check_names: Vec::new(),
                        added: None,
                    };
                    let mut tools = Vec::new();
                    bridge.scope_proposal_tool(&mut tools);
                    assert_eq!(
                        proposes(&bridge),
                        chat && tools.contains(&PROPOSE_TOOL),
                        "{bridge:?}"
                    );
                }
            }
        }
    }
}
