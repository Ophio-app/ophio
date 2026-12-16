# Security reports

Report suspected vulnerabilities privately, in either of two ways:

- **GitHub:** on the official public repository,
  [github.com/ophio-app/ophio](https://github.com/ophio-app/ophio), open
  **Security → Report a vulnerability**. Only the maintainers see the report.
  Forks and other copies may not have this enabled.
- **Email:** security@ophio.app.

Do not write to commit authors instead, and do not post an exploit, device
key, pairing offer, account token or private project content in a public
issue.

Include the affected version/platform, a minimal synthetic reproduction, expected
and observed behavior, and the scope of access required. Redact secrets, typed
text, screenshots and personal paths. No response time or coordinated disclosure
deadline is promised during the beta.

Pairing, TLS certificate pinning, device grants and desktop input leases are
security boundaries. Network reachability alone does not authorize control.
A terminal belongs to the device that opened it: no other device can list it,
attach to it or read its output, and revoking the device ends its shells. The
owner at the computer can still list and close every terminal.
For an exposed or compromised device, revoke its pairing on the computer; stop
Øphio if you cannot establish who still has access. A certificate change
requires verification and re-pinning, never automatic acceptance.

Release candidates and their locally generated test certificates are not
production-signed releases. Consult [SUPPORT.md](SUPPORT.md) for qualification
limits and [BUILDING.md](BUILDING.md) for distribution checks.

## Which devices to trust

Give **Tasks** only to devices you trust to run commands as you. This includes
phones paired with **Everyday**. Even without **Terminal** or **Approvals**,
a device with **Tasks** can start an agent with approval prompts skipped and,
for some agents, no command sandbox. See [Launch flags](docs/launch-flags.md).
The controls below limit what someone can do through Øphio. They do not
isolate programs running under the same user account.

## The owner's controls on the computer

The `ophio` command reaches the running program through a socket (a named pipe
on Windows) that only your user account can open. Pairing devices, changing
their permissions and answering approvals all happen there.

Coding agents, the programs they run and terminals opened from a device also
run as your user, and Øphio's setup skills use this channel from a task to
check the computer, install voice, connect a chat or add a project. When Øphio
recognises a caller as one of these programs, it refuses requests through this
channel for decisions reserved for you. These include confirming a pairing,
changing what a device
may do or ending its access, answering an approval or a chat's request to link,
starting or instructing a task, resuming a paused Next up, letting queued
tasks start without asking, giving tasks an account (signing one in, adding a
service or setting its key), a login or a project's committed settings, editing
a login (its sites, which tasks may use it and whether you are asked first),
changing how a project's work reaches GitHub or merging a pull request,
unlocking the desktop, ending a private step or capturing the screen,
deleting a one-off's folder, writing, moving or
deleting your scheduled-task templates through Library, revealing an
account's key or a login's password, and quitting Øphio.
Øphio judges each connecting program by what the operating system reports
about it, never by what it says:

- On Linux, a program is treated as started by Øphio when Øphio is among its
  ancestors, when it is in a control group Øphio made for an agent run or a
  device's terminal, or, when Øphio runs as its installed service, when it is
  in Øphio's control group. Detaching from its parent does not take a program
  out of any of these groups.
- On Windows, everything Øphio starts belongs to a job object that it cannot
  leave.
- On a Mac, a program is treated as started by Øphio when Øphio is among its
  ancestors. A Mac has no control groups, so a program that detaches from its
  parent is no longer recognised this way (see the accepted limits below).
- A coding agent you run yourself, outside Øphio (Claude Code, Codex, Gemini
  and the like), is recognised by its program's name, on Linux and a Mac, and
  only for programs still running beneath it. This catches an agent's mistake,
  not an agent set on getting past it (see the accepted limits below).

A program started by Øphio may still open a pairing window, as a setup skill
does when it sends a phone this computer's pairing link, but it never sees
which device asks or its code, never refuses it, and never replaces a window
you opened. Handing the screen back to an agent after you took it over is done
only from a paired device, as taking it over is.

A terminal you opened yourself on the computer is not affected, except while
an agent is using the screen: then what is typed there may be the agent's, so
the decisions above are refused there too, until you take the screen over or
pause the agent from your phone. Opening a pairing window is refused there
too while one is open that you may be using. Quitting Øphio is still allowed.
Øphio's app tool refuses to launch a terminal, command shell or language
prompt directly. That doesn't stop an agent using the screen from typing in
an open terminal or using a desktop shortcut. On Linux, programs launched
directly by the tool count as started by Øphio. That app stays the agent's after the run ends, since
something the agent left running in it could still be asking; if you want to
use its built-in terminal for these decisions, close the app and open it again
yourself.

## Project files that change what an agent may do

Claude Code reads settings from a project's folder (`.claude/settings.json` and
`.claude/settings.local.json`). They can let the agent use tools without asking
and run commands (hooks) whenever it works, and in the non-interactive mode
Øphio uses, Claude Code applies them without asking whether you trust the
folder. Work runs started from a device therefore ignore them, and the project's
own skills and agent definitions with them, unless you turn them on for that
project at the computer with `ophio projects settings <PROJECT-ID> on`. The
CLAUDE.md files in the project folder apply either way. The app's instruction
list shows which of these files exist and whether runs use them.

Library never changes the files that make a program run commands by itself,
in any folder it reaches: Git's own folder (a `.git` folder, or any folder
holding two of `HEAD`, `objects/`, `refs/` and `commondir`), hook folders,
including the one a repository's own `core.hooksPath` names, agents' settings
and hook lists (`.claude/settings*.json`, `.mcp.json`, Codex, Gemini and
Cursor settings), `.vscode`, `.envrc`, `.ssh`, the programs a desktop starts
at sign-in (`.config/autostart`), the person's own services
(`.config/systemd`) and the like. A device allowed to edit
Library sees them as read-only, and sending a file to the computer can't put
one there. Changing one is the same as running a command as you, and none of
these changes shows in `git status` or `git diff`.

A device sees the list of problem reports, but a report's task transcript,
real names, screenshot and the sender's own words only if it sent the report
or has the Tasks permission. Only the
device that sent a report, or one allowed to manage devices, answers its
questions or withdraws it.

## Accepted limits

These are known and deliberate. Reports that show one of them is weaker than
described here are welcome.

- **Programs running as your user are not isolated from one another.** A program
  Øphio started can still reach what is refused to it through a program it did
  not start: by asking the system to start one (`systemd-run`, a scheduled task,
  a terminal multiplexer that moves itself into its own control group), by
  editing your shell's startup files, or on Windows by starting a program under
  another of your processes. Keep agents in their sandboxes and review what they
  change outside the project.
- **An agent using the screen acts as you there.** It can type in a terminal
  that is already open, or open one through the desktop (a keyboard shortcut,
  or an app that starts one for it), and what runs there is yours to the
  computer. While it holds the screen, the `ophio` command refuses your
  decisions, but a command it types to run later, after it lets go, is not
  stopped. On Windows and a Mac, apps opened for it are not marked as its own.
  On Linux they are only when Øphio starts the app's own process: an app the
  desktop starts on request through D-Bus, or one that was already running
  and opens a new window in the running copy, runs as yours.
  Watch an agent that uses the screen, and take over when it does something
  you didn't ask for.
- **Coding agents you run yourself are recognised by name.** A program such an
  agent detaches, starts through the system, or runs under a renamed copy of
  itself counts as yours.
- **On Linux, started from a shell, Øphio shares that shell's control group.**
  Agent runs and devices' terminals are still recognised by the control groups
  they get, but where the computer cannot give one (no cgroup v2, or a control
  group Øphio may not divide), a program they started is recognised only while
  it is still attached to Øphio. Run Øphio as its installed service to cover
  programs that detach there.
- **On a Mac, a program that detaches is recognised only by its sandbox.** A
  limited chat's programs are found by the sandbox the system put them in, so
  Stop and a change of access end them even after they start a session of their
  own, and they still cannot reach the socket above. A chat with full access to
  the computer has no sandbox: a program it detaches leaves the run's process
  group, outlives Stop and is treated by the `ophio` command as one of yours.
  Give full access only to chats you would trust at your own terminal. A limited
  chat's folders are followed through the computer's own links (such as `/tmp`)
  but never through a link a program put in place of a folder; Øphio refuses to
  start the chat there instead.
- **Files sent to the computer are kept.** Files a device sends to Øphio's own
  storage, screen captures and other task evidence are not removed
  automatically. A device with the transfers permission can send files until
  the computer has 512 MiB of space left; unfinished uploads are limited
  separately and expire after a day.
- **Before a device signs in, the computer may hold one message per connection.**
  It accepts up to 256 connections, 32 from one network address, and each may
  send up to 1 MiB before its size is checked. Nothing in such a message is
  interpreted until it passes that check.
