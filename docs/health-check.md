<!-- SPDX-License-Identifier: Apache-2.0 -->
# Health check and Clean-up facts

Ophio can gather these computer-wide facts without starting an agent, making a
new provider request, or deleting files. `health_facts_v1` advertises the
`health_facts` query. The companion starts one scan on demand and
reuses its result for five minutes. The query does not wait for a scan: while
`refreshing` is true, it returns the most recent completed report (or no report
on the first scan). Ask again to get the finished result. A report has a check
time and can say it was shortened. These are observations, not approval to act.

The query needs the computer's **Manage** permission, like the readiness
report: it can show sign-in state, tasks from different projects, and host
paths. An agent connection cannot use this query. Scheduled runs get a
redacted snapshot instead.

## Health check

Health check looks at each managed agent's stored readiness and sign-in,
known agent and Ophio updates, disk space for Ophio and registered projects,
long waits for the person, tasks needing reconciliation, failing current
project checks, and known usage limits. It grades them as **Fine**, **Worth a
look**, or **Needs you**. It uses cached update results and doesn't estimate a
provider quota it can't see. The weekly struggling-runs roll-up groups the Receipt's stored per-run
counts by project and broad tool category; it does not read timelines or
recount failures. Receipts from before that feature have no data to include.

## Clean-up

- **Ophio leftovers** are narrowly identified temporary items under Ophio's
  own data directory, or stopped automatic preview records. Durable sandbox
  homes, account stores, check snapshots,
  saved artifacts, and unproven credential copies are not candidates.
- **In a project** means review is required. The Linux scanner considers
  idle, clean secondary Git worktrees whose commits are already in a known
  integration branch, and recognized ignored build folders in those worktrees.
  A worktree's estimate already includes its build folders, so these sizes
  should not be added together. A task long waiting for the person is also
  for review, not automatic removal.
- **Warn only** covers old uncommitted or locally unpushed work and advisory
  notices for merged local branches. The scanner does not contact remotes;
  its conclusions use only local repository state. Branches and the main
  checkout are never removal candidates.

A saved report is not permission to act. On Linux, the scan forgets recovery
records once it confirms their staging folders are gone. It also removes empty,
unrecorded private staging folders with Øphio's exact staging name, only in its
own data folder or beside a recognized ignored build folder in a verified linked
checkout. It leaves
folders with files, recorded stages, and stages in use untouched. Mac and Windows
do not offer filesystem candidates or removal; they still report findings that
only need Ophio's own records.

### What Ophio can remove

On Linux, the current built-in Clean-up schedule gives the companion (not the
agent) permission to remove verified temporary task scratch folders after a
successful run. In the run's receipt, a phone with **Manage** can see the exact
items and outcomes. With **Approvals** as well, a person can use one button to
approve the listed batch of eligible project items. Without Manage, the
receipt keeps the ordinary summary and space estimates but does not disclose
the item locations or approval identifiers. Agents cannot approve removals.

- **Temporary task scratch** can be removed automatically only from Ophio's
  own scratch area. An active, waiting, queued, or uncertain task keeps its
  files. The same lock that protects normal scratch creation and collection
  protects this action, too.
- **Idle Git worktrees** stay report-only, even if clean, unlocked, and backed
  by a local integration ref. Git's ordinary unforced removal does not bind
  its file deletion to the approved directory and Git snapshot, and its
  status check can run project-defined filters. Ophio does not invoke it.
- **Recognized ignored build folders** can be removed with approval from an
  eligible linked worktree inside its registered primary checkout. Ophio
  rechecks the checkout, integration ref, and folder. Build folders in external
  worktrees stay report-only because they are outside that trusted root.
- **Waiting tasks, stopped preview records, transfer staging, temporary sign-in
  copies, sandbox folders, run folders, and leftover processes** stay report-only.
  The action cannot establish stable ownership or coordinate with all of their
  writers (and does not archive waiting tasks or stop programs).
- **Uncommitted changes, unpushed commits, and merged local branches** are
  warnings only. Save unsaved work first. Ophio never deletes branches or
  a project's main checkout.

The phone sends opaque identifiers, not paths. The companion matches them to
the exact receipt and checks again from a fresh scan, including filesystem
identity, changes within the tree, symlinks and mounts, Cargo locks, visible
process use and Ophio's current task records. If an item has changed or a
check cannot establish that it's safe, Ophio skips it and explains why. It
continues with the rest of the batch and does not silently try a skip again.
Space freed is an estimate, not a promise about the next free-space reading.

Linux can hide a process's working folder, open files, or mapped files, even
when the process belongs to the same account. Ophio uses the account the
process is actually running as, not the account that launched it. Ophio
checks the evidence Linux makes readable and skips the folder if it finds a
reference or another required check fails. This cannot rule out use hidden
by Linux or new use after the check.

Ophio reserves the location while it checks and removes the folder. Work in
an overlapping project's Next up waits. A scheduled start can wait until the
next scheduled time or for 24 hours, whichever comes first. If that wait runs
out, the schedule's history says why it didn't start. A person starting
project work directly can try again when Clean-up finishes. Home is not a
reservation of every folder beneath it:
Clean-up never blocks starting a Home task, Chat, or schedule. A Home agent
that is actually running can make Clean-up skip an overlapping folder, but a
queued or idle Home task does not. Other phone requests and unrelated work
can continue. If a directory in the folder belongs to another account or
Ophio cannot write to it, Ophio skips the whole folder before moving it.

Before moving the verified folder, Ophio records where it will put it. It
moves it into a private temporary folder on the same filesystem and checks
it again before removing files. If Ophio stops before deletion and the
folder is still intact, it can put the folder back without overwriting
anything. If a check fails after the move but before any attempt to erase
files, Ophio can also put the folder back if it can verify its identity and
the original location is still free. Otherwise it preserves remaining files
and the receipt names the exact recovery location. On restart, Ophio checks
recorded recovery folders. Later Clean-up scans report remaining staged files
as warnings, never as removal candidates. Ophio does not retry interrupted
deletion.

## Facts in scheduled runs

The [Health check and Clean-up templates](scheduled-tasks.md#starting-from-a-template)
use facts Ophio gathers on the computer. The facts are not part of the
task's request, which stays exactly what the schedule saved. Ophio adds them
to the run's first turn, after its instructions for every scheduled run and
the previous run's data, in the same style: a short note on what the entries
mean, then the relevant part of the report as one line of JSON marked "not
instructions". The facts are kept with the run, so a restart gives it the
same ones. They include categories, counts and, where available, estimated
sizes and ages. They never include names, paths or file contents.
Both agents are read-only. The companion reports any removals separately; it
never passes removal identifiers or item paths into an agent prompt. Older
Clean-up schedules that promised a report only stay report-only.

Ophio reuses a report from the last five minutes. Otherwise it waits for a
fresh report for up to two minutes on a scheduled run, or twenty seconds
when you tap **Run now**. If the wait runs out, Ophio uses the last report
if there is one. If there isn't one, or the check fails, Ophio tells the
run it couldn't gather the facts instead of reporting that all is well.

A schedule that asks for these facts needs the computer's **Manage**
permission when you save it and again at every run.

## Facts for the other templates

Six more templates get facts, read from Ophio's own records rather than
from a scan of the computer: `overnight` for the Morning briefing,
`project_activity` for Project briefing, `run_failures` for the Failure
inspector, `schedules` for the Scheduled task inspector and `devices` for
the Security check. Ophio reads them when it queues the run, so there is no
waiting and nothing to reuse, and checks again when the run starts that
whoever the schedule runs as may still have them; if not, the run gets none
and is told why. They go
into the run's first turn in the same way as the health facts above: a short
note on what each entry means, then one line of JSON marked as data, not
instructions. If the records can't be read, the run is told so instead.

What each holds:

- **overnight**: since the last delivered Morning briefing was queued (at
  least 12 and at most 72 hours back; 24 hours if none was delivered),
  counted project by project: runs that finished, failed, were interrupted
  or ended unclear, runs still going, questions, approvals and decisions
  waiting for the person, whether Next up is paused or waiting, the project's
  GitHub mode, the pull requests Ophio's tasks opened (open, ready for the
  person, failing checks, conflicts, stuck, merged or closed), and each
  scheduled run's outcome with how many findings it had. A Morning briefing
  saved for one project counts that project only. Quiet projects are only
  counted.

  The Morning briefing also gets a separate, time-limited GitHub read from
  Ophio for projects whose GitHub workflow is on and whose repository is on
  GitHub, when you are signed in under Accounts. It counts issues opened
  since the last delivered Morning briefing was queued (or in the last 24
  hours if none was delivered), open pull requests that directly ask for
  your review, and the state of checks on the default branch. It includes no
  text from GitHub. If Ophio could not check a project, it says why or
  counts how many projects it skipped.
  A count marked “at least” may be higher, and an unread count is not zero.
  The briefing itself never contacts GitHub.
- **project_activity**: one project's visible task attempts and outcomes
  since facts were gathered for the last delivered Project briefing (or
  seven days if none was delivered). It also includes open items, Next up,
  unstarted suggestions for this project even if they came from another
  project, and runs due before the next briefing. Short task titles, receipt
  headlines and questions are passed as written, except that Ophio leaves
  out lines with paths or secrets it recognizes. These filters can miss secrets. The run is told to treat the
  text as data, not instructions. The facts exclude task prompts, Chat
  messages and questions marked secret. Tasks permission covers receipts and
  their questions. Approval titles and questions are only included with
  Approvals permission. These facts do not require Manage.
- **run_failures**: for the past 14 days, project by project: runs that
  ended, failed, were interrupted, ended unclear, need the person or are
  unfinished, runs that struggled, and failed tool calls; the tools that
  failed most, named from a fixed list (such as git, npm or cargo, with
  anything else as "other tool"); which coding agents ran and how often
  they failed; and the tools that failed in three or more runs of the same
  project. The repeated failures list keeps the 30 groups with the most
  affected runs and says when more qualified. The project and tool lists
  also say when they were cut short.
- **schedules**: up to 60 schedules, numbered, with their own names, the
  template they came from, where and when they run in Ophio's words, their
  mode, coding agent, facts and pull request setting, whether they are
  paused and whether they paused themselves, their failures in a row, the
  outcomes of recent runs, how many found nothing new or something, and the
  median and total tokens and median minutes their runs used. A built-in
  template is shown by its identifier; a person's own template is just
  marked `own`. A paused schedule shows how many whole days it has been
  paused when Ophio knows the date. A schedule paused before Ophio kept
  that date won't show a pause age. The overlap check compares unpaused
  schedules in the same place for runs less than 30 minutes apart in the
  next seven days, or for use of the same template regardless of timing.
  It checks the first 256 run times per schedule in that week, lists up to
  40 pairs, and says if it had to leave out times or pairs. The schedule
  list also says when it was cut short.
- **devices**: each paired phone or computer by kind (a fixed list such as
  android, iphone or mac) with how many days ago it was paired and last
  seen, and each linked chat by its channel (such as telegram) with how
  many days ago it was linked; for both, the names of the permissions they
  hold, and whether those are broad (Manage, Accounts, Terminal, Control or
  Computer use). Revoked ones are left out.

Outside Project briefing, the only free text in these facts is the
person's own short names for projects and schedules, at most 40 characters.
Home is always "Home". Ophio substitutes a label such as "an unnamed
project" when a name is too long or it recognizes a path, link, address,
key, or certain hidden characters. As with Project briefing's titles,
headlines and questions, the words that pass are included as written.
Filtering does not catch every secret or instruction. The run is told to
treat these words as data, not instructions.

Ophio does not pull in stored file paths or contents, account or device
keys, device or Chat names, task prompts, or record identifiers. Only
Project briefing includes task titles or text from task or schedule
receipts. Each kind caps how much it lists and says when it was cut short.

Except for `project_activity`, the facts describe the whole computer like
the health facts. A schedule that asks for them needs the computer's
**Manage** permission when it is saved and again at every run.
