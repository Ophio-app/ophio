# Native launch flags

In **Chat**, open the agent picker beside model and effort, then choose **Launch
flags**. Review shows the selected policy before starting. These are bounded
native permission choices, not a free-form command line. Once a task has
started, Chat keeps its flags off the page: tap the task's agent chip, beside
how a message is sent, to see them. A task keeps its flags; start a new task to
use different ones. The Chat picker can select an agent, model and effort for
the next message without changing those flags or the usual defaults; see
[Choosing an agent for the next Chat message](chat-agent-switching.md).

**Skip permissions is on by default for new coding Work tasks**, independently
for Claude Code and Codex. In **Settings → Launch flags**, turn either default
off to use native approval prompts instead. Defaults are saved on this phone
across computers; a task-specific selection overrides them. Bypass permits
native tools to act without approval, and Codex bypass also removes its command
sandbox. Use it only for trusted work.

Even then Claude Code checks a few requests itself, mostly deletions with `rm`
or a path built from a variable, and any that your own Claude Code settings say
to ask about. When Ophio started it with its prompts off, whether through Skip
permissions or in a limited chat, Ophio allows those itself: your settings have
already answered. That covers running commands, reading and changing files, and
fetching or searching the web where the chat has **Internet**, and a limited
chat's sandbox still holds it to that chat's access. The agent's questions, its
plans and other tools' requests always wait for you. To be asked before
deletions, choose Ask for approval.

A device with **Tasks** permission can choose these modes even without
**Terminal** or **Approvals**. That includes the **Everyday** pairing choice.
Give Tasks only to devices you trust to run commands as you.

| Choice | Claude Code | Codex |
|---|---|---|
| Skip permissions | `--dangerously-skip-permissions` with `--permission-mode bypassPermissions` | Equivalent to `--dangerously-bypass-approvals-and-sandbox` |
| Ask for approval | `--permission-mode manual` | `--sandbox workspace-write --ask-for-approval on-request` |
| Accept edits | `--permission-mode acceptEdits` | Not offered |
| Sandbox, no prompts | Not offered | `--sandbox workspace-write --ask-for-approval never` |

Manual mode still respects actions Claude Code's own settings already allow,
except in a limited chat, which uses none of your agent settings: only your
instructions and skills, read-only (see [Agent files](agent-files.md#in-a-limited-chat)).
Sandbox, no prompts refuses actions needing approval rather than waiting for a
person. The workspace-write Codex policies keep network access off in the
command sandbox; they are not whole-process network confinement.

Ophio uses Codex's **app-server**, not its interactive command line. It maps the
shown flags to process-local `approval_policy`/`sandbox_mode`, thread
`approvalPolicy`/`sandbox`, and every turn's `approvalPolicy`/`sandboxPolicy`.
Codex must acknowledge the selected thread policy before the prompt is sent.
No global Claude or Codex configuration is edited.

## Nonessential agent traffic in limited chats

For sandboxed runs only, Ophio asks the agent program not to make unnecessary
background requests. Claude Code receives
`CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1`, its documented switch for telemetry,
error reporting, update checks and other nonessential background traffic. Codex
receives process-local `analytics.enabled=false` and
`check_for_update_on_startup=false` overrides. The private Codex settings folder
does not import the user's telemetry exporters. Ophio manages agent updates
separately.

These switches prevent requests at their source rather than hiding blocked-host
warnings or allowing telemetry hosts. They do not change network grants, the
sandbox, or reporting of other blocked requests. They are not a promise that
an agent version makes no other background requests. Runs outside the sandbox
and global agent settings are unchanged.

References: [Claude Code environment variables](https://code.claude.com/docs/en/env-vars)
and [Codex configuration reference](https://developers.openai.com/codex/config-reference).

## Scope and persistence

- **Ask and Plan remain read-only**, even with bypass selected. Their saved
  launch choice applies only when doing Work, including carrying out a plan.
  When the agent asks to run a command, change files or widen its access
  there, the request is declined on the spot and the task notes it; only the
  agent's own questions wait for you.
- The choice is saved with the task and its runs, including Next up,
  continuations, restart recovery and lost-request retries. A retry uses the
  original request, not subsequently edited flags.
- Changing defaults does **not** change existing tasks or explicitly selected
  drafts. Tasks created before this feature keep their earlier native behavior
  when continued; a Next up made from one is a new task, so it starts with this
  phone's defaults. Start a new task to choose different launch flags.
- **A new task made from a Plan or Ask task starts in Work**, through Next up
  or Start a new task, with the source task's flags or, when it has none, this
  phone's defaults. Right above Review's start button it says it is switching
  from Plan to Work and names the flags; choose Plan there to keep it
  read-only. New work a Plan found says the same right above its **Start**. The source task stays in
  Plan. Next up from a stranger's work stays in Plan, as the computer keeps it.
- The project-default toggle saves agent/model/effort only. Launch defaults
  belong to this phone's Settings.
- These flags apply to coding tasks, not computer-use delegation. Pairing,
  device grants, Stop, writer admission and private-desktop boundaries are
  unchanged.
- A companion without `launch_policy_v1` cannot accept selected launch flags.
  The phone asks for an update instead of silently omitting the choice.
  Unsupported native versions or policies are refused rather than substituted.

Run records describe the **requested** policy, not an independent attestation
of every native tool's effects. This feature does not turn bypassed work into a
sandboxed or approval-gated session.
