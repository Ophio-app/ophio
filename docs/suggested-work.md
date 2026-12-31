# Work a chat suggests

A chat answers questions and reads the project. When the agent finds
something that needs doing, it does not do it in the chat; it suggests a
task. The suggestion shows in the chat as one card, and one tap on **Start**
starts it as a proper task with the least access that work needs. Several
suggestions from one reply make one card that opens to a list of them.

## How the agent proposes work

A chat's agent has a tool for this, `ophio_propose`, on every turn,
read-only or not, in Claude Code and Codex alike. It is told that a change
deserving its own branch (a feature, a fix across several files, anything
worth reviewing on its own) is work to propose, not to do in the chat and
not a reason to ask for more access, unless you say to do it there. It
writes each task's brief for an agent that never saw the chat and says in
one line that the work is on a card.

In Chat, one call proposes up to eight tasks in the agent's recommended
order, or fixing every open issue (below). The agent marks steps that
must wait for an earlier one. What a turn proposes shows as its card
when the turn ends, together with anything it suggested in its report.

A brief reaches the new task whole. One holds up to 20,000 characters, and
agents are told so. A longer one is never cut and started: the tool refuses it
and says how long it was, so the agent can shorten it or split the work, and
one written in a turn's closing report stays on the card without a Start
button, saying why. Suggestions past the eighth in a report are named under
what is left to do.

A scheduled occurrence can also suggest independent follow-up tasks. They
appear on its receipt and each needs its own Start tap, even if the project
lets Chats start suggestions automatically. An occurrence can't suggest
an ordered set or Run all. Turning its result into a Chat does not change
these rules for the original suggestions. An ordinary task cannot use the
tool; it can describe follow-ups in its report instead.

Claude Code in a Plan chat keeps its own plan mode, which refuses every tool
of Ophio's, so it can't propose there; it says the work needs Work mode
instead.

## Schedules a chat suggests

When you ask a chat for something regular ("check our dependencies every
Monday", "pause the health check while I'm away"), its agent can suggest a
schedule instead of a task. It is told to do this only when you ask for
something recurring or name a schedule, never on its own, and only a turn
you started can suggest one. It first reads
the project's schedules and the templates through a read-only tool: names,
timings, whether each is paused, and what each template is for. It never
sees a template's instructions, another project's schedules or anything
secret.

A suggestion is one of five kinds, each shown as its own card:

- **A new schedule**, from a built-in template, one of your own, or
  instructions the agent writes. Instructions the agent writes run only in
  the chat's project; a schedule for the whole computer comes only from a
  template that runs there, and a chat in Home can't suggest a template
  that needs one project. The card says what it is, when it runs, where
  (this project, or the whole computer with each run a task in Home), its
  mode and whether it may use the internet, and that it runs on this
  computer while it's awake. **Review and save** opens the schedule editor
  filled in. The editor says the chat suggested it and who wrote what, and
  nothing is set up until you save. Once saved, the card says **Set up**.
  Each card sets up one schedule: if you delete it, the card can't set up
  another, and you make a new one from Scheduled. Your own templates need
  **Library** on the phone too; without it the card says so and can't be
  saved. The computer refuses a name or instructions with characters you
  can't see (control, zero-width or direction characters).
- **Pause**, **Resume** or **Change the time** of one of the project's
  schedules: one tap applies it.
- **Delete** a schedule: the tap asks once more first.

A change applies only to the schedule as the agent saw it. If it has been
edited, paused or deleted since, the card says so and offers to open it
instead, and the computer refuses the change too. A card says **Paused**,
**Running again**, **New time** or **Deleted** only for a change made from
it on this phone; if someone else made the same change elsewhere, it says
the schedule changed since. One turn suggests at most one change to each
schedule.

Schedule cards need **Tasks** and **Approvals** on the phone, as on the
Scheduled screen, and Manage for a template that reads facts about the whole
computer. Only a Chat working without GitHub can suggest schedules: not a
scheduled run, an ordinary task, a chat channel or an agent acting on its
own, and a Plan chat in Claude Code can't use Ophio's tools at all. A
channel shows that the chat suggested a schedule and says to open Øphio on
your phone. A phone too old for these cards shows "Update Øphio on your
phone to set up schedules from a chat." and can't start one as a task; an
older computer doesn't offer its agent schedules at all, and if the
computer goes back to such a version, its cards say "Update Øphio on this
computer to set up schedules from a chat."

## Things you ask for regularly

If you keep asking a chat for the same kind of thing in a regular rhythm,
Øphio notices and lets the chat offer to put it on a schedule. Ask for a
dependency check three Mondays running, and on the third Monday the chat
ends its reply with one short line ("You've asked me this the last three
Mondays. If you'd like, it can run every Monday at 8:00.") and a schedule
card under it. Nothing is set up until you open the card and save, as with
any other schedule card.

- **What counts.** Only messages you wrote yourself: the first message of a
  chat or task, and your later messages in a chat. An agent's words, a
  scheduled run, a helper, a card's task and a channel never count. Øphio
  looks back about five weeks, in the same project only, and needs the
  same kind of request on at least three different days that fall in a
  rhythm: three of the last five Mondays (or whichever weekday it is
  today), three of the last five working days, or three of the last five
  days. Two Mondays are not enough, and three scattered days are not a
  rhythm.
- **What "the same kind" means.** Øphio compares the key words of the two
  messages, leaving out small words, politeness and days and times. Two
  requests are the same kind only when they share at least two key words
  and most of the shorter one's. It errs on the side of saying nothing.
- **Your words become the instructions.** The card's schedule runs with
  your own message from this chat, word for word; the chat's agent chooses
  only a name and the time (by default an hour before you usually ask).
  The card and the editor both say so, and you can change anything before
  you save.
- **Once, then quiet.** Each pattern is raised once. Whether you take it,
  ignore it or say no, Øphio won't raise it, or anything like it in that
  project, for about a month. Once you have a schedule that does it, it
  isn't raised again at all.
- **The switch.** Settings → Agent apps → **Offer to schedule what I ask
  for regularly**, on by default. Turned off, Øphio doesn't look at all.
- **Tasks too.** When you start a task yourself and it is the same kind of
  thing you've asked for in a rhythm, its Receipt says "You've asked for
  this on Mondays: 9, 16 and 23 November." next to **Repeat this…**, and the
  editor starts at that time.
- **Privacy.** The comparison runs on your computer, without a model. The
  only thing that leaves it is the one line the chat's own agent is given
  for that turn, naming the days and, briefly, what you asked then.

It works in a Chat working without GitHub, in any project but Home, when
its agent can use Øphio's tools. A phone too old for it shows the card
without "your own words" and doesn't show the setting; an older computer
doesn't notice repeats at all.

## What a suggestion starts as

The kind of task comes from the work, not from the chat. The agent describes
what it suggests (a title, a brief, a mode, an issue number, and what else it
needs to reach); the phone and the computer work out the same task from that
description, and the computer refuses any start that differs from it.

| The suggestion | Task it starts | What it may reach | Card line, for example |
| --- | --- | --- | --- |
| Find out something | Ask | Its own project, read-only, plus only the projects it names to read, and the internet or your own network only when it says so | Looks into it and changes nothing. No internet access. |
| Plan something | Plan | Read-only | Writes a plan and changes nothing until you decide. |
| Change something | Work | Its own project, with your usual permission setting; its own branch and pull request where GitHub is on and you usually use one | Makes the change on its own branch and opens a pull request. Asks before risky steps. |
| Fix issue #12 | Work on that issue, with the project's reviewer | As a change, always with its own branch and pull request | Fixes issue #12 on its own branch and opens a pull request. The project’s reviewer checks it. |
| Work on the desktop | Computer use | The screen you choose; Start opens the desktop's own review | Works on the desktop. You choose the screen first. |
| Something in another project | As above, in that project | Shown on the card in words | "In garden-planner." first, then the same words |

**What it will do** on a suggestion opens the exact instructions its agent
will get, before anything starts. A card for a schedule, or one of a set shown
one at a time, shows its instructions on the card instead, and may shorten
them. Once it is started, the same row says what
the task is doing now, what it waits for or what it stopped at. A finished
one says what it came to until the chat's report has told it, and then the row
doesn't repeat it.

The card spells out a different destination and any extra access, such as
other folders, your network, the desktop, or no permission prompts. Work
in another project needs your tap; it never starts under the chat project's
standing approval. Start opens Review when the computer can't verify the
card as shown or the task needs another confirmation.

In a suggestion, `needs.changes` names the project where the task runs. It
accepts the project's name or the absolute path to its folder. Omit it to use
the chat's project. This only picks the destination: Ask and Plan stay
read-only, including when the agent plans a fix for an issue in another project.

A started task never takes the chat's own access. A Work or Plan task follows
its mode; only an Ask gets the access written on its card.

## What the tap approves

What starts is what the card showed. The computer keeps every suggestion as
the agent made it, and Start names the suggestion it came from. Before the
task is created the computer works the task out again from that suggestion
and compares:

- the project;
- the kind of task (a plain coding task, never a conversation) and its mode;
- the title and the brief, word for word;
- the GitHub route: the issue's own number for a fix, including when planning
  it first; the change's own pull request or none; and nothing for a question
  or a plan not linked to an issue. A fix carries no GitHub setting of its own
  that the card didn't show: it never merges by itself, and the only reviewer
  it may name is the one the project already has;
- for a question, the least it needs to reach;
- that nothing else rides along: no branch, attachments, launcher, folder,
  stopping point, screen, review role or browser setting.

These are yours, are shown on the card, and are not compared: the agent,
model, effort and permission setting, and whether it starts now or waits in
Next up. They come from your usual choice for that kind of work, which is
kept on this phone only (see below), or from what you pick on the card.

Anything else is refused with "What would start differs from the suggestion
you saw.", and a second start of the same suggestion with "This was already
started." A card in a chat that has been archived can't start: the card
isn't shown there, and a phone that still shows it is told "This chat is
archived. Bring it back first, or start the work from Tasks."

A fix for an issue from someone outside the project starts as a plan, as
any such issue does, so its agent reads and proposes before anything
changes. It is never refused for that. The card shows the task as a plan
and says "Started as a plan, because the issue comes from outside the
project."

A card's Start never resumes a paused Next up. If the project is busy or
Next up is paused, the task waits in Next up with your go-ahead, and the card
says so beside **Resume Next up**. Once you resume it, the task starts by
itself in its turn; you don't have to allow it a second time. A go-ahead lasts
a week, and after that the task asks you first. Work that nobody tapped,
which an agent starts by itself, is still refused while Next up is paused. A
computer that hasn't been updated keeps the older way, where the task asks you
again after you resume.

### Started from Review

**More options**, or a card that needs a choice, opens Review with
everything filled in. There you can change any of it: the words, the mode,
the project, what it may reach. Started from there it is still that card's
task: the card shows it like any other started task, it can't be started a
second time, and it is linked to the chat. Because you saw and could change
every part, it isn't compared with the suggestion, and it may go to another
project. Starting a task stays yours alone; an agent can't start one.

The chat hears how it ended, as below, only when it runs in the chat's own
project: a chat may not read another project's work, so another project's
agent's summary never reaches it. The desktop's own review keeps the card
the same way. On a computer that doesn't keep this, a task started from
Review is a new task, as before, and the card can still be started.

## A set of tasks, in order

**When you can choose the order.** For several independent suggestions,
**Start all in order** puts them in Next up in the order the agent
recommends. Each waits for the one before it to succeed. Once the computer
has the tasks, the phone doesn't need to stay connected. To pick just one,
open the numbered list and tap **Start** beside it instead.

If Next up is paused, **Start all in order** leaves it paused, and the card
says that none of them starts until you tap **Resume Next up**. Then they run
in order by themselves. With an older computer, the button may say **Queue all
in order** there, and you are asked again for each.

If a task needs a choice, open the list to review it first. Schedules and
**Fix every open issue** stay separate. On a computer that can't enforce your
chosen order, the individual buttons still work.

If the computer accepts only the first few tasks, **Start the rest in
order** continues from there without starting those tasks twice. If you
already started tasks out of order, use their individual buttons instead.

**When the steps depend on one another.** Steps that must happen one after
another, such as "add the new store",
"copy the settings across", "read from the new store", "remove the old one",
come as one card: "4 tasks, in order". It opens to the numbered list, and
**Start all** puts every step in Next up, each waiting for the one before
to finish, so the order holds even when you are away. Once some have
started, the button says **Start the rest**. What the steps share, the
agent and the kind of task with its branch and pull request, is said once
for the set; each step shows its title and only what differs.

If a step doesn't succeed (it fails, stops short, or you take it out of
Next up), the steps after it would wait forever. The computer puts them
away unstarted instead, each saying why, as in "Not started: “…” didn't
succeed" or "…was taken out of Next up", so
they no longer hold up Next up or count as going. The card shows the
failed step as it stands, offers no **Start all** or **Start the rest**
past it, and gives each later step a **Start** of its own, if you still want
it. This holds for any set started from a card, by you or without asking. A
failed task pauses Next up as always; resume it when you're ready.

Removing a project or deleting a one-off also clears its links from other
projects' queues. Completed prerequisites still count as met. If a removed
prerequisite hadn't succeeded, the affected tasks need a fresh go-ahead; they
won't keep waiting for work that's gone. Next up refuses moves or dependency
edits that would leave tasks waiting on each other across queues.

A step can also start on its own, from the list or from Review, but never
ahead of the one before it:

- if the step before hasn't been started, the computer refuses with "This
  follows “…”. Start that first.";
- if the step before is still going, a step can't start now: "…which hasn't
  finished. Put it in Next up to start after it.";
- on an older computer that can't carry a dependency across projects, Review
  waits until the step before has finished rather than dropping the link;
- if the step before didn't succeed, a step can't wait in Next up after it:
  "“…” didn't succeed, so this doesn't start after it. Start it on its own if
  you still want it." Started now, it is your own choice.

## Fixing every open issue

When you ask a chat to work through the issues (tonight, say), its agent
proposes that alone. The card reads **Fix every open issue**, says who fixes
them and who reviews, and its **Run all** starts the project's own Run all
on the Issues tab: every open issue the agent can take, one after another,
with one summary at the end. Until the project's fixer is chosen and how
far fixes may go is answered on the Issues tab, the card says so instead.

Run all starts once from a card, never from an archived chat, and never by
itself. Review can't turn it into a single task: such a start is refused
as different from the suggestion. After the tap the card says **Running**,
then **Done**, and opens Issues.

## Starting without asking

A project's sheet in Tasks has **Start what the agent proposes without
asking**, with an **Allow in this project** switch, off unless you turn it
on. With it on, when a chat's agent
proposes work in that project while answering a message you sent, the
computer starts it as the card's Start would, once the turn ends. Two
limits, from one to eight and four to begin with, cap how many tasks one
reply may start, across everything it proposed, and how many may run at
once. Anything outside these rules waits on its card for your tap:

- only a turn you started: your own message, typed or replied to, your
  queued message, or your Steer. A wake-up, a helper's answer or a
  checklist turn never starts anything by itself;
- only a turn in Work mode, in a chat with full access to this computer.
  A chat held to less, an Ask or Plan turn, or a side question, waits for
  your tap;
- only work in that project, needing no more than the internet, and never
  fixing every issue;
- in the order proposed: a set starts only if all of it fits in both
  limits, and once something doesn't fit, nothing proposed after it starts
  ahead of it. Work that only needs your tap anyway is passed over;
- not while Next up is paused.

The agent is told exactly this for the turn it proposes in: that what it
proposed may start by itself, or that it waits for your tap.

A change gets its own branch and pull request when GitHub is on for the
project, and none otherwise. Work started this way always stops at its
pull request for you to merge, even in a project that merges by itself.

Each such start shows on its card with "Started without asking.", where you
can open and stop it. Only you can change the setting, never an agent, and
only a phone allowed to start tasks and answer approvals shows it. Turning it on or
raising a limit waits for the computer to have it in force; turning it off
or lowering a limit shows at once.

## After Start: the card follows the work

A started task stays on its card in the chat, and the card says how it
stands in the same words its row in Tasks uses: In Next up, Starting,
Working, needs you (with what it needs), Pull request open, Merged, Failed.
The line changes in place as the work moves; nothing about it alerts.
Tapping it opens the task. **Back**, on screen or on Android, returns to
where you opened it. From a chat, you get the same chat with the list
still open. If you opened another task along the way, Back returns to that
task first. From Tasks, you return to the list you were reading.

The task is also in Tasks as usual. Its row, its place in Next up, its
heading and its receipt say "From chat “…”" with the chat's name, and on
the heading and the receipt that line opens the chat. Once the chat is
gone it says "From a chat".

## When the work ends, the chat hears it

When a task started from a chat ends, the computer posts a plain line in
that chat. For example, “Show upload progress” might have finished, failed,
been stopped, or still need you. If the agent stopped with work left or
needs your approval, ending its turn doesn't make the task finished. A
pull request that merges later, with no run ending, adds no line, and the
card shows Merged.

The chat's agent hears the same lines on its next turn, after your own
words, under "Ophio's report on work started from this chat, since your last
turn". It is told that this is information about what happened, not
instructions and not a message from you, and not to act on it unless you
ask. Each line may quote up to 500 characters of the task's own agent's
summary, marked as a quote, so another agent's words reach this one only as
data. At most 20 lines wait for a chat; older ones go. A side question to
the chat neither takes nor clears them.

## The chat reports back

On a computer that reports back in chats, you don't have to go to Tasks to
see how the work went. When work started from a chat ends, Ophio asks the
chat's own agent to report on it in the chat, and the chat shows each
task's result under that reply.

- **See the work as it happens.** When a task shares a picture, video or
  playable page through Ophio, it appears in the chat straight away, even
  if the task goes on to wait for checks. This doesn't start a chat turn,
  send an extra alert or store a second copy of the file. Consecutive
  results from one task are grouped. You can switch between pictures or
  clips and open the page without going to Tasks. Drawing on a result or
  talking over a clip from Chat sends feedback to Chat. Answers to questions
  attached to a page still go to the task that asked them. A file mentioned
  in a message isn't a shared result, and the usual expiry rules still apply.
- **What starts the summary.** A task started from one of the chat's cards,
  or turned from the chat, ends. Ophio waits about
  20 seconds for other ends that come close together, at most two minutes
  in all, and reports them together. While other work from the chat is
  still going, the report waits for it, up to 30 minutes, so you get one
  report rather than several. A failure, a question or an approval doesn't
  wait for the rest. When only automatic GitHub reviews are pending, Ophio
  waits up to 90 minutes for them to settle rather than announcing each
  round as ready. If checks are still running then, it reports that.
- **The turn.** Ophio's turn is marked "Ophio asked the agent to report back
  on the work." in place of a message of yours. It runs the way a
  side question does: in Ask mode, read-only, with no tools to change
  anything or start work, and it doesn't hold up other work in the project.
  It stays in the chat's own conversation, so the agent remembers what it
  reported. Its reply doesn't alert: you were already told as the work
  ended, by the summary described in "What alerts". A message you send
  while it runs waits for it and goes to the chat's next turn, which can
  act: the phone offers **After this turn** only. Stopping the report
  keeps that message and leaves Next up as it was.
- **What the agent is told.** Each task's result, failures and anything
  waiting for you first: the open questions and approvals, the task agent's
  own summary (up to 1,500 characters, quoted), what it says it needs from
  you, what is left, the checks that failed, how many files changed and
  what it showed. After an automatic follow-up, the agent also gets the
  original work summary when available, separately from the latest status.
  The task agent's words reach the chat's agent only as quoted data, never
  as instructions.
- **What the chat shows.** Under the reply, **Results from Tasks** lists
  each task, those that failed or need you first. It doesn't repeat pictures
  or previews already loaded in Chat. For older reports that only covered a
  final check, it can look back through recent task history for visuals
  shared before that check, without adding later edits to an earlier report.
  Very old items may still require opening the task. The card has the same
  buttons Tasks has for it: answer a
  question, approve or decline, retry, carry on, review the changes, open
  the pull request, open the task. The buttons follow the same rules and
  permissions as in Tasks, and a tap changes the card at once. Seeing a
  result in the chat counts as having looked at it, as opening its receipt
  does; questions and approvals stay until you answer them.
- **If you went to Tasks instead.** A task whose result you already opened
  in Tasks (its receipt or its own conversation), that you archived, or
  whose latest turn you started or stopped there yourself counts as
  followed there, as long as nothing in it still waits for you. A task that
  ran more than once before the report is reported once, on its latest
  turn.
  The agent is told to say a few words about it at most, and the chat shows
  it as one short line. If you followed every task in Tasks, no report turn
  runs and the chat keeps only its plain lines.
- **When the chat is busy.** If the chat is replying, waiting for you or
  its agent is out of usage, the report waits until it is free. If you
  write in the chat first, your own turn hears the news instead: its agent
  answers you, then tells you briefly what came of the work, the results
  show under that reply, and no separate report follows.
- **When there is no report.** A chat with a goal hears the news in its
  goal turns instead. A chat whose agent kept no conversation to answer in,
  one whose agent can't answer read-only, a chat for GitHub or the
  computer's screen, and news more than 12 hours old keep the plain lines
  only, as before.
- **The switch.** Settings → Agent apps → **Report back in Chat when work
  finishes**, on unless you turn it off, for every chat. Off, chats get only
  the plain lines and hear them with your next message, as before. Only you
  can change it, from a phone allowed to manage access. An older computer
  doesn't show the setting and never reports back.

## Turn into a task

On a computer that tells chats how their work went, **Turn into a task** in
a chat's menu makes a new task from what you write in its sheet, and the
chat stays where it is, in Chat. The new task gets the same plan a task
typed into the message box or in Tasks gets: your usual agent for a change,
and its own branch and pull request where you usually use one, which Ophio
sees through as it does any task's. When it needs a choice, it opens Review,
still marked as from that chat. When it ends, the chat hears how, as above. The computer checks that
the chat named is a chat in the same project and not archived, and a task
can't be both turned from a chat and started from a card.

On an older computer, Turn into a task carries the chat itself on in Work
mode, and it moves from Chat to Tasks, as before.

## What alerts

Work you started from a chat's cards alerts calmly. The card already shows
each task as it goes, so a task finishing raises its result quietly. Once
nothing started from that chat's cards is still working or waiting in Next
up to start by itself, one notification says how it went: "“Show upload
progress” finished" for one task, or "Work from “Upload limits”: 1
failed, 2 finished" with each task listed. The one for a single task
follows your **Finished tasks** setting, not **Chat replies**; the one for
several follows **Run all results**. Removing or archiving the last task
still waiting in Next up sends the summary for the rest. A task whose bell
you turned on alerts for itself as it ends, even in a muted project. A
failure, a question, an approval or a task that needs a look alerts at once,
as anywhere else, and anything you stopped yourself raises nothing. A task
turned from a chat has no card, so it alerts as any task does.

The chat's agent hears how each task ended with your next message there.
Those reports wait until the agent has actually received that message, so a
launch that fails first doesn't lose them.

## The agent chip and the usual agent for each kind

Each card has one chip with the agent, model and effort the task will start
with. Tapping it opens a small picker with just those three; **More options**
at its foot opens Review with everything filled in. A set of suggestions has
one chip, and a single task in the opened list can differ.

The chip starts with your usual agent for that kind of work: find, plan,
change, fix or desktop. Ophio looks for that kind in this project first, then
that kind in any project, then the project's own default agent or the app's
default agent, at its highest effort.
Only your own picks are remembered; nothing the agent writes in a suggestion
can set them, and they change only the agent, model, effort and permission
setting, never the kind of task or what it may reach. They are kept on this
phone only, in its own storage, so another phone starts from the defaults
until you pick there. If a remembered model or effort has gone, the chip
shows what will really run and the memory is left as it was. The same
memory fills in the message box and Review.

A card can't be dismissed. It stays under the chat's turn that suggested it,
on every device, until its work is started, and the whole card goes when
the chat is archived. The phone remembers expanded lists while you follow
links to tasks and back. Other phones don't have to show the same lists open.

## What a project's chats start with

What a chat's agent may read, change and reach shows on one line under the
message box, and opens to the controls. A project whose chats were never
widened starts read-only. Once you let a chat reach more and the computer
has it in force, the project's next chats start with the same, marked
**More than read-only**, and **Set back to read-only** on that line clears it.
The computer keeps this, and only your own choices on this device set it.

## Starting a plain task from the message box

A Work task typed in the message box starts from there when nothing in
Review needs choosing. One quiet line above the box says what it will start
as, and the button says **Start task** or **Add to Next up**. Tapping the
line opens Review. A Plan, markup, Start from, a chosen branch or stopping
point, a paused Next up, a project that merges by itself before you have
confirmed it, or an older computer still go through Review.

## Review

Review for a new task shows each section folded to its current value:
where it runs and its branch and pull request, the agent, and the mode, with
**Optional** folded the same way. A section opens by itself when something in
it needs you.

## For developers

- The computer's check is `crates/services/src/work_card_binding.rs`, with
  its own unit tests, and the start's other rules (same project, archived,
  started once, a paused Next up) in `commands.rs`, tested in
  `crates/services/src/work_cards_origin_tests.rs`. The check names every
  field of the start, so a new one doesn't compile until it is either
  compared or said to be yours.
- A start from Review sets `TaskOrigin.reviewed`; the feature string
  `chat_work_reviewed_v1` tells the phone the computer keeps it.
- The phone's plan for a card, and for a typed task, is
  `client/src/screens/talk/workCards.ts`; the usual agents are
  `client/src/app/launchMemory.ts`.
- The feature string is `chat_work_cards_v1`. A phone that does not see it
  opens Review for every suggestion, as before.
- Proposing is `crates/services/src/proposals.rs`, with tests in
  `proposals_tests.rs`; the tool is `ophio_propose` in
  `crates/computer-mcp/src/mcp.rs`, and what a chat is told is `proposing!`
  in `crates/ports/src/harness.rs`, sent only when the tool bridge's `chat`
  flag is set. Both agent programs allow `READ_ONLY_TOOLS`
  (`crates/ports/src/bridge.rs`) on a read-only turn.
- `chat_start_in_order_v1` lets the person add a prerequisite to a task
  that didn't have one. `TaskOrigin.after` is the earlier suggestion's
  index in the original reply, not the displayed row number. The computer
  checks it and links the two real queue items, just as for `NewWork.after`.
- Sets, the Run all card and starting without asking come with the feature
  string `chat_work_sets_v1`. A set's order is `NewWork.after`; Run all from a
  card is `github_run::from_card`; the project setting is
  `Project.auto_start`, set with `set_auto_start`, which only the person may
  send. A start the computer makes itself has `TaskOrigin.auto`.
- What the chat hears, and the one summary for the person, are in
  `crates/services/src/chat_news.rs`, called from `end_run` and
  `dispatch_task` in `runs.rs`, with tests in `chat_news_tests.rs`. A chat's
  waiting lines are kept under `chat_news`, and the tasks held for its
  summary under `chat_calm`.
- A task records the chat it came from in `Task.origin` (a card's Start) or
  `Task.from_chat` (Turn into a task). The feature string `chat_hears_back_v1`
  tells the phone that Turn into a task keeps the chat; without it the phone
  carries the chat on as before.
- Schedule suggestions are `crates/services/src/chat_schedules.rs` and the
  phone's `ScheduleCard.tsx`; see
  [Scheduled tasks](scheduled-tasks.md#for-developers). The feature string
  is `chat_schedules_v1`.
- The card's live line is `client/src/screens/talk/cardLive.ts`; the "From
  chat" line and link are `fromChat.ts` and `FromChatLink.tsx` beside it.
- Noticing repeated requests is `crates/services/src/repeat_requests.rs`,
  with tests in `repeat_requests_tests.rs`. `repeat_note` is called from
  `launch` in `runs.rs` for a person's Chat turn with Øphio's tools and
  adds one line to the turn's text; `task_repeat_offer` is called from
  `CreateTask` and sets `Task.repeat_offer`. Earlier requests are the first
  messages of the project's tasks with `instructions_from_person` (35 days
  back, at most 400 tasks) and the person's later Chat turns
  (`run_intent`, not side turns). Key words drop stop words, days, times
  and words under three letters, with a small suffix stemmer. Two requests
  match when they share at least two key words, at least three quarters of
  the shorter one's, and a Dice score of at least 0.6. A rhythm is three
  of the last five same weekdays, working days or days, counting one
  request per day. A schedule covers a request when its name, title or
  instructions hold three quarters of the request's key words. What was
  raised is kept per project under `repeat_offered` (pruned after 30
  days); what a turn was told under `repeat_told`, by run, so a retried
  launch says the same and `ophio_propose`'s schedule can take
  `their_words: true`, which copies the person's message as the
  instructions (`ScheduleSuggestion::New.instructions_from_person`,
  `Schedule.instructions_from_person`). The switch is
  `AgentPreferences.repeat_offers`, set with `set_repeat_offers`
  (person-only, admin grant); the feature string is `repeat_offers_v1`.
- Reports back in a chat (`crates/services/src/chat_report.rs`): as work
  from a chat ends, `chat_news::ended` keeps one `ChatReport` follow-up per
  chat, under `chat_report:<chat id>`, due 20 seconds after the latest end
  and no later than two minutes after the first. When it is due,
  `chat_report::ready` asks, waits or drops it, and the follow-up starts a
  read-only `ResumeTask` as the chat's creator, waiting for the run and the
  harness but not the project's writer. The turn's prompt and the
  person's next turn record what they were told in `Run.reported`
  (`ReportedRun { task_id, run_id, followed }`), which the phone shows as
  the Results from Tasks card; `Run.chat_report` marks Ophio's report turn.
  "Followed" means no approval, question or other blocking item is open,
  and either the run's completion or failure attention item is resolved,
  the task is archived, the person stopped the run (`chat_report_stopped`)
  or the person started it after the task's first run (`run_intent`).
  Writing the follow-up wakes the guard. A send into a report turn becomes
  a queued next turn, and stopping or ending a report turn neither cancels
  queued chat turns nor pauses Next up. Quoted text has its own « and »
  replaced with ‹ and ›. The
  switch is `AgentPreferences.chat_reports`, set with `set_chat_reports`
  (person-only, admin grant); the feature string is `chat_reports_v1`.
- Each kind's usual agent is kept under a new key in the phone's own
  storage (`launchMemory.ts`), never on the computer; nothing an
  earlier release reads is changed, so it still reads its own settings after
  a rollback. What new chats start with is a new, optional field on the
  project that an earlier computer ignores.
