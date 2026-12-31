# Scheduled tasks

A schedule starts the same work again and again by itself: every morning,
on weekdays, every Monday, or on any timing a cron line can say. Each run
is an ordinary task in Next up with its own Receipt, started by Ophio and
marked as scheduled. From the schedule’s history, tap a past run to read
its summary.

Schedules live in **Scheduled**, a row on the Tasks tab beside Next up. The
row shows how many schedules there are and when the next one runs, in
words ("2 schedules · Next run tomorrow at 8:00"). There is no separate tab.

## Making a schedule

There are three ways in.

- **Repeat this…** on a finished task's Receipt. The schedule starts filled
  in with that task's project, instructions, coding tool, model, effort and
  mode, so the only new choice is when. The instructions are filled in only
  when you wrote them yourself, which the computer records when the task is
  made. For a task Ophio started (a scheduled run, a helper, a Chat card, a
  GitHub issue or finding, a review), or one made before your computer
  recorded this, everything else is filled in and the editor asks you to
  write the instructions you want repeated. A task whose original
  instructions the computer no longer has says so, and you write them again.
- **+** on the Scheduled screen, to pick a template or start from scratch.
  If you don't have any schedules yet, the templates are already on the screen.
- **A card in a chat.** Ask a chat for something regular ("check our
  dependencies every Monday") and its agent suggests a schedule as a card
  under its reply. The card says in words what it is (a template by name,
  or the instructions the agent wrote), when it runs, where, its mode and
  whether it may use the internet, and that it runs on this computer while
  it's awake. **Review and save** opens the schedule editor with all of it
  filled in, marked as suggested in that chat and saying who wrote what.
  Nothing is set up until you save there, and the save follows every rule
  below. Once saved, the card says **Set up** and opens the schedule; the
  same card can't set up a second one, even after that schedule is
  deleted. More in
  [Work a chat suggests](suggested-work.md#schedules-a-chat-suggests).
- **When Øphio notices you keep asking.** If you ask for the same kind of
  thing on three Mondays (or three working days, or three days) running,
  the chat can offer a schedule whose instructions are your own message,
  and a task you start shows "You've asked for this…" by **Repeat this…**,
  with the editor starting at a matching time. It is raised once, then not
  for about a month, and you can turn it off in Settings → Agent apps. More
  in [Things you ask for regularly](suggested-work.md#things-you-ask-for-regularly).

A schedule can run in one project or on the whole computer. Each run of a
whole-computer schedule is a task in Home, so it follows Home's Next up: while
Home's Next up is paused, its times are skipped. One schedule can't run across
a chosen set of projects yet.

The timing is one of four presets or a cron line of your own:

| Preset | Cron line |
| --- | --- |
| Every day at 8:00 | `0 8 * * *` |
| Weekdays at 9:00 | `0 9 * * 1-5` |
| Every Monday at 9:00 | `0 9 * * 1` |
| Every 6 hours | `0 */6 * * *` |

A custom line has the usual five fields: minute, hour, day of month, month
and day of week. Names (`MON`, `JAN`), ranges, lists and steps work, and so
do `L` (last), `#` (the second Tuesday is `TUE#2`) and `W` (nearest
weekday). Seconds and years don't. Whatever you type, the editor shows it in
words and lists the next three times the computer will run it; a line it
can't read is explained instead and can't be saved.

## Starting from a template

**Scheduled** shows a card for each template. Tap **Set up** to open the
usual schedule editor with where it runs, when it runs and its mode already
filled in. Review those choices and save when you're ready.

Every template available today uses AI: each run starts a task for your
coding tool and counts toward that tool's usage. The gallery says so once,
under its title; a template of your own that doesn't use AI says so on its
card. Ophio's templates come in this order, and none of them runs until you
set it up:

| Template | Runs | Where | What it does |
| --- | --- | --- | --- |
| **Morning briefing** | Weekdays at 7:30 | The whole computer | What Ophio's runs did since the last briefing, what waits for you, and, where available, new GitHub issues, pull requests waiting for your review, and whether checks are failing on the default branch. Read-only. |
| **Project briefing** | Mondays at 8:30 | One project | What finished, failed, stopped or still waits for you since the last briefing, and what's coming up. Read-only. |
| **Health check** | Mondays at 9:00 | The whole computer | What on this computer needs your attention. Read-only. |
| **Clean-up** | Saturdays at 10:00 | The whole computer | What could be cleaned up. On Linux, Ophio then removes verified temporary leftovers of its own, and project items wait for your approval. |
| **Failure inspector** | Fridays at 16:00 | The whole computer | Causes that keep making runs fail or struggle, and the change that would stop them, such as a line in a project's instructions. Read-only. |
| **Scheduled task inspector** | The 1st of each month at 11:00 | The whole computer | Schedules that keep failing or being skipped, always find nothing new, cost a lot for little, or overlap, and what to change. Read-only. |
| **Instructions check** | Tuesdays at 8:00 | One project | Claims in the project's instructions for agents (paths, commands, ports, versions) that are no longer true. Read-only. |
| **Test reviewer** | Wednesdays at 13:00 | One project | Flaky, slow and skipped tests and recently changed code with no tests, with the tests worth adding. Read-only. |
| **Code health inspector** | Thursdays at 13:00 | One project | Long or copied code, dead code, outdated patterns and warnings, ranked with evidence. Read-only. |
| **Security check** | Tuesdays at 14:00 | One project | Secrets in recent commits, vulnerable dependencies (with audit tools already installed), risky settings, and old paired devices that still have broad permissions. Read-only. |
| **Dependency updates** | Mondays at 6:00 | One project | Updates dependencies on a new branch on this computer and runs the tests. Nothing is uploaded; its summary suggests a chat that opens a draft pull request from the branch. |

**Project briefing** runs in one project, not Home. It looks back to the
time Ophio gathered facts for the last briefing that produced a report
(seven days if there is no such briefing). It gathers those facts at
launch, not when the run joins Next up, and looks ahead to when the
briefing is next due. It brings together the project's task
receipts, Next up queue, scheduled runs, unstarted suggestions for the
project, and open questions. Approval titles and questions are included
only with Approvals permission. It changes nothing and does not need
Manage.

The read-only templates start in Ask mode: they change nothing, and what
they find comes back as the run's summary. Anything worth doing comes as a
suggested task that starts only if you tap it.

**Clean-up**'s agent also runs in read-only Ask mode and never removes
anything. On Linux, schedules made from the new built-in Clean-up template
let the companion remove verified temporary Ophio folders after a successful
scheduled run. Open the run's receipt to see the results or approve one batch
of listed project items. Ophio checks each one again and gives the reason for
any skip; it does not try again on that receipt. Older schedules and edited
copies that don't use the new built-in instructions stay report-only. Mac and
Windows do not offer filesystem removal.

**Dependency updates** is the only one that changes code. It runs in Work
mode and works in a separate copy of the project, so the folder you work in
keeps its branch. It never touches the default branch, never pushes, never
merges and never deletes a branch; when nothing needs updating it makes no
branch at all.

A scheduled run publishes nothing. It commits on its own branch and
finishes, and its commits stay on this computer. If the project has its
[GitHub workflow](github.md) turned on, the run's summary then says how
many commits that run saved, on which branch, and that Ophio uploaded
nothing for this run. Each run's summary counts only the commits that run
added, so if you continue the task, the first summary keeps its own count
and the newer one shows its own.

The run is also told to suggest a follow-up, **Open a draft pull request**,
the same way any run suggests work. Its short brief names the exact commits
by their full hashes, from where the branch started to its tip as the run
finished, and asks for a new branch from the latest default branch on
GitHub with exactly those commits copied onto it, opened as a draft. It
says not to push the scheduled branch itself and not to change, rebase or
force-push the commits. Ophio doesn't write this card itself: read its
brief before you tap Start, as with any suggestion. Starting it opens a
new Chat of yours in that project. That Chat is not the scheduled task: it
is an ordinary one you started, so it goes through the project's usual
GitHub rules, including its own auto-merge settings, and asks for the
usual approvals, and the scheduled task itself stays restricted. Only the
summary of the run that first started the task can start suggested work;
a continued run's suggestion can't be started from its summary. Without
the GitHub workflow, the branch stays on the computer and the summary says
so.

Ophio names the branch before the run starts: the project's branch prefix,
the schedule's name, the day and a short random part, such as
`ophio/dependency-updates-2026-11-23-4f9a1c`. Any branch name Git accepts
works, for the prefix and for the default branch, including ones with `+`
or letters outside English. As the run starts, Ophio fetches the default
branch for it, reading only, and the run makes its branch from there. If
GitHub can't be reached then, or you are signed out, the run still does
its work from the default branch as this computer has it, and its summary
says so. If GitHub is down as the schedule fires, the run still gets its
named branch. With nothing kept of the repository either, Ophio takes the
default branch from Git here: the one `origin` last named, then `main` or
`master`, here or as `origin`'s, then Git's `init.defaultBranch`. It never
uses the branch the project folder happens to be on, which may be a
feature branch. If none of them is on this computer, the run doesn't
start, and says why. A run that is resumed carries on from the commit it
first started from, without fetching again and without looking the default
branch up again.

Ophio gives a scheduled run no GitHub sign-in: no GitHub account, token or
credential helper, and its own pushes are refused. Its `gh` reads only
public repositories. The same holds for the helper tasks a scheduled run
asks to look something up. That keeps Ophio's own GitHub access out of the
run, but it isn't a wall. A run with full access to the computer can still
reach anything your account on the computer can, including sign-ins saved
on disk, such as an SSH key or another tool's GitHub login. A GitHub
website login you have separately allowed for the project in
[Agent logins](agent-logins.md) isn't covered either: a scheduled run that
has the agent browser could sign in to github.com with it. Limit that
login to the tasks you want, or turn the browser off for the schedule.
Limited access keeps an unattended run inside the sandbox; choose it for a
schedule you want held to the project.

Phones running an older Ophio don't know about the pull-request setting.
Editing and saving a Dependency updates schedule from one of them turns it
off, and its runs then leave the branch on the computer without the
summary line or the follow-up. A phone that doesn't know about the saved
branch shows the run's summary without that line. Update the phone,
or save the schedule again from an up-to-date one, to turn it back on.

In **Library**, **Templates** sits beside Agents, Skills, Checks and Files.
Choose **Customize** to make your own editable copy of a built-in, or **New
template** to start from scratch. On a finished task, **Make reusable** can
also save it as a template. As with **Repeat this…**, the template copies the
task's instructions only when you wrote them yourself; for a task Ophio or an
agent started, it keeps the task's mode and starts with a note asking you to
write what each run should do. Only a person can make or change
a template, because it becomes the instructions for future runs: an agent's
task can't write, rename, delete or restore a file in your templates folder
through Library. Phones
without permission to read Library don't see your own templates.

If Ophio ships a newer version of a built-in you've customized, Library
offers to keep your copy or take the new version. If you take the new one,
your previous copy goes to **Recently deleted**. A saved schedule records
which template and version it came from. Changing or updating the template
never changes an existing schedule; edit the schedule itself to change what
it does.

## When it runs

Times are read in the computer's own time zone, the one it is set to now,
and the Scheduled screen names it. Daylight saving is handled the way cron
users expect:

- "Every day at 8:00" stays at 8:00 on the clock when the clocks change.
- A time the clocks skip in spring (2:30 on the night 2:00 becomes 3:00)
  runs at the first minute after the gap, 3:00.
- A time the clocks repeat in autumn runs once, the first time.

A schedule runs only while its computer is awake and Ophio is running on
it. The Scheduled screen says which computer that is. When the computer was
asleep or off through one or more times, it runs once when it is back, for
the latest of them; it never works through a backlog. The history shows both
when the run was due and when it started.

Each time starts once. The computer writes down that it is starting a time
before it starts it, so a restart part way through finishes that start
rather than making a second task. It also remembers the last time it took
and never takes the same or an earlier one again, so the hour the clocks
repeat in autumn can't run anything twice, and the upcoming times it shows
are always still to come.

## One run at a time

If the last run of a schedule is still going, or is waiting for an answer,
when the next time comes, that time is skipped and the history says so
("Skipped: the last run was still going"). A skip is not a failure. Run now
says the same thing instead of starting a second run beside the first.

A scheduled run goes into Next up ahead of what is waiting for your tap and
behind what has already started, so it doesn't wait behind a task you
haven't decided about. If its queue stays busy for four hours, the run is
taken out of Next up and recorded as not started; the next time starts as
usual.

Reordering Next up by hand asks again before anything waiting there starts,
and that includes a scheduled run that hasn't started yet: it waits for your
tap like the rest. That is Next up's own rule for every task, kept so a
changed order never starts something you didn't expect.

## When Next up is paused

A schedule never resumes a paused Next up. If the project's Next up is
paused when a time comes, whether you paused it or Ophio did after a task
failed, that time is skipped at once and the history says "Skipped: Next up
in website is paused." Nothing waits for four hours and nothing counts
as a failure. The schedule's screen says the times are being skipped until
you resume Next up, and **Run now** says plainly that Next up is paused
instead of starting the run. Resume Next up in that project, or tap
**Resume Next up** on that note (on the schedule's screen or while editing
it), and the next time runs as usual. The button is Next up's own resume:
it needs the same tasks permission and starts whatever else is waiting in
Next up too.

In a project you have just added, Next up isn't paused, so a schedule there
can run at its first time. On a computer that hasn't been updated yet, a new
project's Next up starts paused, and its times are skipped until you resume it.
Updating that computer to 0.5.0 resumes it too, so
[pause any schedule you don't want to run](upgrading.md#work-that-may-start-after-updating)
before you update.

## What a run is given

A run gets what the schedule saved: where it runs, the instructions, the
coding tool, model and effort, the mode (Ask, Plan or Work) and, for Ask,
its folder and network access. If the schedule asks for facts, its first
turn also gets them, marked as data, not instructions: the
[health check or clean-up facts](health-check.md#facts-in-scheduled-runs),
or [facts from Ophio's own records](health-check.md#facts-for-the-other-templates)
for the Morning briefing, Project briefing, Failure inspector, Scheduled
task inspector and Security check. A schedule that makes pull requests is
linked to GitHub as new work on the branch Ophio named for it. Its run only
commits, on this computer; its summary suggests a separate Chat of yours to
open the draft. A run starts as Ophio's, recorded as scheduled,
under the authority of the person whose schedule it is.

Most facts are gathered when the run is queued. Project briefing gathers
its facts at launch instead. At launch, Ophio checks that the person who
owned the occurrence when it joined Next up may still have its facts. A
later schedule edit doesn't change whose permissions are checked. If the
permission is gone, the first turn says Ophio left the facts out. A
previous report is passed along only if the run can still see the same
kind of facts and any approval text the previous run could see. If a
schedule is edited while Ophio is preparing a start, it won't use the old
due time to run the new instructions.

**Morning briefing** gets overnight facts from Ophio's own records, plus GitHub
counts for projects with their GitHub workflow on when you are signed in to
GitHub under Accounts. The briefing itself never contacts GitHub. When it has
findings to report, it explains any gaps in what Ophio could see, by project
where possible. A page limit can make a count a minimum rather than an exact
number. Missing counts don't mean zero and don't trigger a notification on
their own.

Whose schedule it is means whoever last saved it or resumed it. At every
run the computer checks that this device or person can still start tasks
and answer approvals here. If not (the phone was revoked, or lost one of
those permissions) the run doesn't happen, and the schedule pauses itself,
saying why. Resuming it from a phone that can makes it run as that phone.

**Antigravity can be scheduled with either sign-in.** Google's terms for
Antigravity, as of December 2026, let another program start it, so a
schedule may use Antigravity signed in with a Google account as well as with
a Gemini API key. An Ophio computer from before these terms still refuses
it: the editor doesn't offer Antigravity while it is signed in with Google
there and says why, and a run due then doesn't happen and pauses its
schedule, saying to add a key or choose another tool.

## Reading and replying to a run

A run's Receipt starts with a headline, then what the agent found, what it
actually did, and anything it needs from you. The agent sees the preceding
run's result, where available and under the same access, so it can say what
changed rather than repeat the whole report. When there is nothing new and
nothing you need to do, its Receipt is compact and no notification is sent.
Steps that failed along the way show under the headline, as on any task's
Receipt, except on a compact one, where they wait in **Run details**.

A run that waited in Next up and that you started with **Start** is still
the schedule's run: it gets the same guidance and the previous run's result,
and the next run compares against it. A reply or a later turn of that task
is an ordinary turn.

A run can suggest separate follow-up tasks. They stay on its Receipt until
you tap one to start or review it; none start on their own. Start and Review
show what each task will be allowed to do. To ask why or say which suggestion
you are interested in, write in **Reply in Chat**. A new read-only Chat opens
with the run's summary and suggestions as context. To start a suggestion,
go back to its card on the Receipt. The scheduled task and its next run
stay as they were. Use **Run details** for the original evidence and checks.

## Approvals and questions

A scheduled run that stops to ask you something sends one notification,
like any task. If nobody answers within **four hours**, Ophio stops the run
cleanly and leaves a note on the task and in the history: "Nobody answered
within 4 hours, so Ophio stopped this scheduled run. Its next run starts as
usual."

Four hours because:

- the run never holds the project meanwhile: after ten minutes without an
  answer Ophio already lets the turn go on or end, so Next up keeps moving;
- a morning run's question can still be seen and answered during the day;
- it is shorter than the tightest preset (every six hours), so the next
  time finds the last one settled instead of skipping.

Nothing waits forever: a stop Ophio asked for that doesn't finish within
five minutes is forced where the coding tool allows it.

## When runs fail

After three failed runs in a row a schedule pauses itself and raises one
item in Attention: "“Morning look” is paused", with the reason. A run that
failed, wasn't answered, didn't start in time or was refused counts towards
the three. A skip doesn't, and nor does a run you stopped yourself, because
stopping it was your choice; neither starts the count again either. One run
that goes fine does. Resuming the schedule clears the item. Times that
passed while it was paused are not run.

A failed Work run also pauses its project's Next up, as any failed task
does, so later times are skipped until you resume Next up there. Three
failures in a row therefore only happen if Next up was resumed in between,
or for Ask and Plan runs, which don't stop Next up.

## Quiet when it goes fine

A scheduled run that finishes with nothing for you sends no notification.
It shows in the schedule's history and its task keeps its Receipt as usual.
A run that needs your approval or answer still alerts right away. So does
a failure that pauses the schedule or the project's Next up. Those alerts
follow your notification settings as usual.

## Morning schedule digest

By default, Øphio groups results from schedules that ran on their own
overnight into one morning notification,
like “3 ran overnight, 1 needs you.” The window is 10 p.m. to 7 a.m. in the
computer's time zone. If the computer is asleep or off at the end of the
window, it sends the digest when it comes back. Runs you already opened
are left out. On iPhone, open Øphio to receive a digest that came due while
the app was closed. It won’t replay a stack of missed mornings. If the
phone couldn't show it, for instance because Øphio's alerts were off, it
offers it again the next time you open Øphio or come back to it, such as
after turning alerts on in Settings, and it never shows the same digest
twice.

Each night is one digest. Changing the hours during the night moves that
whole night: if it is still inside the new hours, the digest comes at the
new end time, and otherwise it comes at once. If the computer's time zone
changes during the night, that night's digest keeps the time it was
already due. Saving the same hours again, after a time-zone change or
not, leaves the night where it was.

Tap the notification to see the runs, with **Needs you** first, then tap a
run for its own summary. A run that needs you alerts right away, as before:
one waiting for your approval or answer, one whose report asks you
something, and one waiting for you to finish an item on the project's
checklist. The digest then lists it under **Needs you** while that is
still waiting, without repeating its alert. For a checklist, that means
the same items the run waited on: once you finish them, the run no longer
needs you, even if a later run waits on another item. A run whose own notification
would have said something, such as suggesting new work or a check that
failed, is never dropped: it waits for the digest and sends it. A run with
nothing new can appear with other results, but it never sends a
notification on its own. **Run now** and tasks you explicitly follow keep
their normal notification behavior. Whether a result waits for the digest follows the
setting for the kind of alert it would have sent: a run that finished with
a report saying the work is unfinished sent a Finished task alert, so it
waits if Finished task alerts are on, even when failure alerts are off,
and the digest lists it with the failures.

To change the hours or turn off grouping, open **Morning schedule digest**
in **Settings**, just below **Notifications**. Turning grouping off restores
individual alerts: results already waiting for tonight's digest get their
own alert once, unless you have opened them or cleared their alert, and
later runs alert as usual. The released alert keeps the result's own
identity, so an older phone that never held it (one from before the
digest) doesn't alert a second time, and clearing it on another device
still clears it. The morning digest has its own alert
setting under **Notifications**: it starts out silent and doesn't require
turning on ordinary Finished task notifications.

## The Scheduled screen

The list shows each schedule's name, its timing in words, the next run and
how the last run went. Paused schedules come last.

A schedule's own screen shows:

- what it runs: where it runs, the instructions, the coding tool or model,
  effort and mode;
- when: the timing in words, the cron line and the next run;
- **Pause** or **Resume**, **Run now** and **Delete**;
- its last runs, each linking to its task's Receipt.

If Clean-up is still working in a folder this run needs, **Run now** says
it is waiting. The run can start when the folder is free, but not once the
next scheduled time arrives or it has waited 24 hours, whichever comes
first. The history says why it was skipped. Pausing or editing the schedule
also cancels that waiting start and leaves a note in the history.

Taps change the screen at once and settle when the computer confirms.
Deleting a schedule keeps the tasks it already started and their Receipts.

## Who may change schedules

Making, changing, pausing, resuming, deleting and Run now are for a person
on a phone (or at the computer) with both the **Tasks** and **Approvals**
permissions, the same as starting work by itself in Next up. Chat channels
and agents can't make or change schedules. A chat's agent can only suggest
one: a new schedule, or a pause, resume, new time or deletion for one of its
project's schedules. Each suggestion is a card, and only your tap (and, for
a new schedule, your save in the editor) changes anything, through the same
commands and permissions as the Scheduled screen. A card that reaches a
chat channel says to open Øphio on your phone to set it up. A phone with Tasks but not
Approvals sees the schedules but not the controls, and says why. Saving or
running a schedule that reads facts about the whole computer (Morning
briefing, Health check, Clean-up, Failure inspector, Scheduled task
inspector and Security check) also needs the computer's **Manage**
permission. Project briefing does not need Manage. Its task receipts and
report questions use the project's Tasks permission; its approval titles
and questions are only included if the schedule runs with Approvals.

## What is next

- **Several projects.** A schedule can run in one project or on the whole
  computer. Saving one for a chosen set of projects is still refused.
- **Chat cards in more places.** A chat suggests schedules only in Chat
  without GitHub work, and changes only its own project's schedules. A
  chat in Home can't yet suggest changes to whole-computer schedules, and a
  channel only points you to the phone.

## For developers

- The protocol is in `crates/protocol/src/schedules.rs`: the
  `schedules_v1` feature, `Command::Schedule` with Save, SetPaused, Delete
  and RunNow, the `Schedules`, `Schedule` and `SchedulePreview` queries, and
  the `ScheduleChanged` event.
- A chat's suggestions are `crates/services/src/chat_schedules.rs`, with
  tests in `chat_schedules_tests.rs`: the `ophio_schedules` view and
  `ophio_propose`'s `schedule` argument, offered only when
  `ProposalExposure::allows_schedules` (a Chat turn without GitHub). A
  suggestion is a `NewWork` with `schedule` set and `refused` saying to
  update the phone, so it never starts as a task. A schedule saved from a
  card carries `Schedule.suggested` (chat, run and place in its list),
  which Save checks against that turn and refuses a second time; the
  `schedule_suggestions_used` record keeps refusing it after the schedule
  is deleted. Only a turn the person started (`proposals::is_person_turn`)
  suggests, and a name or instructions with control or format characters
  are refused both when suggested and when saved. A new suggestion's
  `template_source` says whether it named a built-in or an own template,
  and the phone matches both id and source. The
  phone's change cards send the revision the agent saw, and SetPaused,
  Delete and Save refuse a different one. The feature string is
  `chat_schedules_v1` (`CHAT_FEATURE`); the phone's side is
  `client/src/screens/talk/ScheduleCard.tsx` and
  `client/src/app/chatSchedules.ts`.
- The computer's side is `crates/services/src/schedules.rs` (storage, the
  background check, dispatch and every rule above) and
  `crates/services/src/schedule_timing.rs` (cron lines and time zones, read
  with the [croner](https://crates.io/crates/croner) crate).
- A run is a `CreateTask` admitted as the schedule's creator into Next up
  with automatic start. The task it makes is linked to its schedule and
  time in the same transaction that stores the task. That transaction
  refuses a scheduled `CreateTask` while the project's queue is paused, so
  even a start already under way can't resume it.
- `Task.instructions_from_person` is set only for a `CreateTask` the person
  submitted themselves, with no Chat card, chat, GitHub link, mission or
  review behind it. Repeat this… reads the original prompt only then.
- Such a task also gets `Task.repeat_offer` when the person has asked for
  the same kind of thing in a rhythm (`crates/services/src/repeat_requests.rs`;
  see [Work a chat suggests](suggested-work.md#for-developers)). Repeat
  this… then starts at `repeat_offer.cron` instead of every day at 8:00,
  and the Receipt names the days. A schedule saved from a chat card with
  `their_words` carries `Schedule.instructions_from_person`, and the
  editor says the instructions are the person's own message.
- Times come from `next_after`, which is strictly later than its start in
  absolute time; croner alone can return the earlier copy of a repeated
  hour. The schedule also keeps `last_due` and never takes a time at or
  before it, and its background check always waits at least a second.
- The phone's side is `client/src/screens/work/Schedules.tsx`,
  `ScheduleEditor.tsx`, `RepeatSchedule.tsx` and `ScheduledRow.tsx`, with
  the state in `client/src/app/schedules.ts`; the simulator's schedules are
  in `client/src/dev/sim/schedules.ts`. With `?schedule-digest=1` the
  simulator starts with one sample night ready to deliver on its UTC clock.
  It leaves out runs whose Receipts were opened first, follows changes to
  the hours and turning grouping off, and keeps what it sent in
  `localStorage`, so a restart or reload does not send it again. Results
  let go when grouping is turned off are kept there too, until they are
  opened or cleared, so they survive a restart. The simulator only starts
  runs from **Run now**, so it has no automatic runs of its own to hold.
- Facts read from Ophio's own records (`run_failures`, `schedules`,
  `devices` and `overnight`) are gathered in
  `crates/services/src/template_facts/`, one module per kind, at the moment
  a run starts; `facts_for_run` in `schedule_templates.rs` sends each kind
  to its gatherer. Each module's tests seed a path, a secret-shaped string
  and another task's words and prove none reaches the snapshot.
- `ScheduledWork.pull_request` is checked when a schedule is saved (Work
  mode, one project). At each run, `fire` links the task to GitHub as
  `GithubLink::NewPr` only when the computer has a GitHub integration, the
  person is signed in (`GET /user` answers), the project's GitHub mode
  isn't Off and `origin` is on GitHub. The slow checks run first; the
  schedule's own settings are read again inside the write that creates the
  task. The task gets a new `TaskBranch` named by `scheduled_branch`.
  Admission sets `when_green` to Leave for any scheduled command, so the
  pull request waits for the person even in a Through merge project, and
  refuses a scheduled GitHub link without a new branch.
- A task with a `scheduled_task` record is a scheduled run, and
  `github_request` in `github_tools.rs` refuses every one of its GitHub
  calls, `github_pr` included: a scheduled run posts nothing. The MCP tool
  list still offers the GitHub tools, because the planning tools share that
  list; each call is refused with what to do instead.
- A scheduled run holds no GitHub credentials (`scheduled_git.rs`).
  `accounts_for_run` leaves the GitHub account out (`for_run_without`), so
  there is no `GH_CONFIG_DIR` token and `ophio token` can't renew it.
  `withhold_github` then points `GH_CONFIG_DIR` at an empty folder, empties
  `GH_TOKEN`, `GITHUB_TOKEN` and the enterprise tokens, turns every Git
  credential helper off and rewrites github.com's SSH addresses to HTTPS.
  The pre-push hook gets `--none` and refuses every push. This is defence
  in depth, not a sandbox: a run with full access can still read
  credentials saved on disk.
- At launch, `scheduled_start` first looks for the base recorded by task
  id (`scheduled_branch_base`) and, when there is one, uses it without
  fetching, so a resumed occurrence starts where it first did;
  `scheduled_offline_repo` takes the default branch from that record too,
  before resolving any branch name. Otherwise it fetches the default branch
  read-only with the account (`ReportGit::FetchBranch`) into a fresh bare
  repository of Ophio's own that borrows the project's objects through
  `objects/info/alternates`, records its tip as the base, and moves that
  repository into the run's scratch folder for the run to fetch from. If
  the fetch fails for any reason (signed out, offline, GitHub down), it
  records the project's `refs/heads/<default>`, or else
  `refs/remotes/origin/<default>`, with `local: true`, and the run is told
  to say so. If the repository can't be read either and nothing was kept of
  it, `local_default` takes the default branch from `origin/HEAD`, `main`,
  `master` or `init.defaultBranch`, never the folder's current branch, and
  the run is refused with the reason when none exists.
- At `fire`, only a sign-in check that answers "not signed in"
  (`AccountNotReady`) drops the GitHub link; GitHub being unreachable or
  failing keeps it, so the run still gets its named branch.
- As GitHub is set up for each run of a scheduled task, `github_run` calls
  `note_scheduled_run_start`, which records once per run, as
  `scheduled_run_start` keyed by run id, where that run starts on its
  branch: the branch's tip when it already holds earlier runs' commits,
  otherwise the recorded start.
- When a scheduled run's process exits, `after_run_exit` calls
  `note_scheduled_branch`. It counts the commits on the run's branch past
  that run's own start (none if the branch doesn't start from the recorded
  start) and keeps one `ScheduledSaved` (`run_id`, `branch`, `commits`) per
  run that added commits in `ScheduledBranch.saved`, oldest first, at most
  32. It checks that the run is still the task's current run again inside
  the write, so a late end of an older run can't overwrite a newer one.
  Nothing is pushed, and Ophio adds nothing to the report's `new_work`: the
  "Open a draft pull request" card is the agent's own suggestion, asked for
  by the GitHub instructions and the Dependency updates template. Starting
  it goes through the ordinary card start (`TaskOrigin::Scheduled`, the
  person as caller, allowed only for the launch run), which makes a new
  person-started task: it has no `scheduled_task` record, so the GitHub
  restrictions above don't apply to it, and the scheduled task's own later
  turns stay restricted.
- Ask helper tasks a scheduled run starts carry the scheduled marker, so
  `accounts_for_run` gives them the same read-only treatment: no
  `GH_CONFIG_DIR` and no GitHub account.
- Project briefing's cutoff counts only an earlier run that was actually
  given its facts (`facts_given` on the launch record). A run whose facts
  were withheld, for example because its owner lost Manage, doesn't move
  it; launch records from before this field count as not given.
- The facts a run was queued with are stored by task id, with their kind.
  `prompt::instruction` checks the occurrence owner's current grants:
  Manage for the kinds that need it, otherwise Tasks, with Approvals
  required for Project briefing's approval text. The launch record keeps
  that facts scope for the next report comparison and, for Project
  briefing, the time the facts were gathered. The briefing uses a capped,
  indexed time window for attempts on each task.

### Template files

A template is a UTF-8 Markdown file. Start with `---`, put the settings
below it as top-level `key: value` pairs, then close the settings with
another `---` (the parser also accepts `...`). Put the licence comment
`# SPDX-License-Identifier: Apache-2.0` inside that block, as the built-ins
do, so it stays out of the run's instructions. Use plain or quoted values
for the settings; the parser also understands `|` and `>` block strings,
but not nested maps or lists. Unrecognized settings are ignored, and blank
values are treated as missing.

| Field | Meaning and accepted values |
| --- | --- |
| `name` | Required display name, up to 120 characters. |
| `line` | Optional description for the card, up to 200 characters. |
| `timing` | Required suggested timing, as a five-field cron line of at most 120 bytes. Use minute, hour, day of month, month and day of week. Shortcuts such as `@daily`, seconds and years aren't accepted, and the timing must come due. |
| `scope` | `project` for one project, the default, or `computer` for a task in Home. |
| `mode` | `ask`, the default, `plan` or `work`. |
| `internet` | Optional. Defaults to `yes`. Use `no` only with `mode: ask`; the computer must be able to enforce that restriction. |
| `uses_ai` | Required. Use `yes`. A false value is recognized but reported as a problem: templates that run without AI aren't supported yet. |
| `version` | Required template version, a whole number from 1 through 4,294,967,295. Increase it when shipping a new version of a built-in. |
| `facts` | Optional. Use `health_check`, `clean_up`, `run_failures`, `schedules`, `devices` or `overnight` (also accepted with hyphens, as `health-check`, `clean-up` or `run-failures`). Leave it out when no facts are needed. |
| `pull_request` | Optional. Defaults to `no`. `yes` links each run to GitHub as new work, so it can open a pull request for the person to review; it never merges. Use it only with `mode: work` and `scope: project`. |

For `internet`, `uses_ai` and `pull_request`, `yes`, `true` and `on` mean yes; `no`, `false`
and `off` mean no. These values are case-insensitive; `scope`, `mode` and
`facts` are case-sensitive. Invalid templates carry a plain-language
`problem`, such as “It has no timing.” or “Only an Ask template can keep
its runs off the internet.” or “Only a Work template for one project can
open pull requests.” A template holding characters you can't see (control
characters other than tabs and line breaks, zero-width, direction or tag
characters) has a problem too, wherever it came from, so what each run is
told always reads as it looks. Ordinary writing is fine: a byte-order mark,
Windows or old Mac line endings, the joiners inside emoji such as a person at
a laptop or a rainbow flag and in Persian and Indic text, soft hyphens, and
subdivision flags such as Scotland's.

The Markdown body after the settings is the instructions for each run. It
must not be empty or exceed 20,000 characters after trimming. Every
scheduled run is already told, after these instructions, to end with a short
report: a headline, what it found, what it did, and whether anything is new
since the previous run. So don't describe a different format. End with a
`## Report` section saying how this template fills those in: for example,
what the headline says when all is well, and what goes first in the
findings. This heading is a convention for writing templates, not a parser
requirement.

Built-ins live in `crates/services/src/schedule_templates/`. To add one,
add its Markdown file there and an entry with its ID and `include_str!`
path to `BUILT_INS` in `crates/services/src/schedule_templates.rs`. The list
sets the order of the built-ins in the gallery. A person's own templates
live directly in the `Templates/` folder inside their Ophio folder. Ophio
reads up to 100 regular `.md` files there, each at most 32 KiB (32,768
bytes), and skips symlinks. The file name without `.md` is the template ID:
1 to 64 lowercase ASCII letters, digits or hyphens. A customized built-in
keeps the built-in's ID.

The protocol is in `crates/protocol/src/schedule_templates.rs`. The
`schedule_templates_v1` feature advertises the `ScheduleTemplates` query
and the `ScheduleTemplate` command with Customize, Create and ChooseVersion
actions.
