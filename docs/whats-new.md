<!-- SPDX-License-Identifier: Apache-2.0 -->
# What's new in Øphio 0.5.0

This page introduces the main things added since 0.4.0, for anyone trying
Øphio for the first time or updating. [CHANGELOG.md](../CHANGELOG.md) also
covers fixes and upgrade notes. If you already use Øphio, read
[Updating to 0.5.0](upgrading.md#updating-to-050) before you update.

Most new features need both the computer and the phone on 0.5.0. Update
the computer first, then the phone, before trying them.

## Talk to your agent with Live

Open **Live** in a chat or a coding task that has already started, and talk
to the agent that is already working there. You can let a question include
pictures of your screen or from the camera and, on Android, a few seconds of
sound playing on the phone. The phone can read a short version of the reply
aloud. Everything you say and send stays in the conversation, and the agent
can still work and ask for approval.

Live isn't a video call. Each question takes a small sample: up to four
recent pictures and up to eight seconds of phone sound. Your speech is turned
into words on your own computer, so the agent gets text rather than your
voice.

Live needs Claude Code, Codex or Antigravity, signed in with a subscription
or, for Antigravity, a Google account. It doesn't work with an API key. Your
plan's limits apply, and Øphio can't check every billing setting, so check
with your provider that paid extras are off. To talk rather than type,
download the speech model on the computer first. Only some Codex models can
hear the phone's sound itself. More in [Talk to your agent with
Live](live.md).

## Show what went wrong with a recording

On Android, record a private preview, a picture, a file or a live view of the
computer while you use it and talk. Play it back, add a note and send it to a
chat or task. The agent gets timed pictures, chosen around your taps and what
changed on screen. Codex models that can hear also get your voice. For other
models, your computer can turn your speech into text first.

The agent doesn't watch the whole video, but the computer keeps it with the
conversation. A recording stops after five minutes, or sooner if the file
gets too large. More in [Record feedback on Android](recorded-feedback.md).

## See what needs you first

**Summary** is a shorter way to read a chat or task, and it is on by default.
It keeps the conversation and leaves out the running commentary. When
something needs you, it shows one thing at a time: a permission, a question,
work that didn't finish, or a task to start. For the full history, open **⋯**
and switch **Summary** off. The phone remembers your choice for chats and for
tasks separately. More in [Summary mode](run-results.md#summary-mode).

Questions are easier to answer too. When an agent offers choices, tap one, in
the conversation or under **Needs you**, instead of typing it. **Needs you**
also lists questions an agent asked at the end of its reply.

If other agents judge a chat's goal, **Summary** shows the latest round's
scores and what each judge said. **Goal details** has them in full.

## Start several suggested tasks in order

When a chat suggests several separate tasks, **Start all in order** puts up
to eight of them in Next up. Each waits for the one before it to succeed, and
your phone doesn't have to stay connected. Longer instructions now reach the
task whole instead of being cut short. More in
[Work a chat suggests](suggested-work.md#a-set-of-tasks-in-order).

**Start by itself** now lasts a week instead of a day, so work waiting behind
a busy project doesn't ask you again as soon. A new project's Next up no
longer starts paused. If you are updating, work already waiting there and
schedules that 0.4.0 was skipping can start by themselves. Read
[what to pause or remove first](upgrading.md#work-that-may-start-after-updating).

## Pick up where a restart left off

If the computer restarts while a task is running, the task now offers one
button, **Continue**. The agent goes back to its saved session, checks what
is done and carries on. Nothing continues until you say so. When an agent
fails to start or stops early, the task gives a short reason in plain words.

## Start a new project from the phone

In the project list, tap **New** beside the search field and give the project
a name. Øphio makes an empty folder in the computer's Projects folder and
adds it to the list, ready for a chat or task.

## Pictures, videos and downloads

- Swipe between pictures, and save pictures and videos to the phone.
- A download button on a private preview's page now saves the file to the
  phone, up to 1 GB. On Android it goes to **Downloads**.
- When you're offline, a picture that hasn't loaded says which computer it is
  waiting for.
- Attach a recording and a Codex model that takes sound can listen to it.
  Codex models that take video can also watch one, which sends it to OpenAI.
  Other models are told where the file is. More in
  [Files in Chat](chat-files.md#sound-and-video).

## A faster start and steadier connection

The app opens on the projects, tasks and conversations it already has, then
asks the computer only for what changed. When a computer has several
addresses, the phone tries them all instead of waiting on one that doesn't
answer. A quick reconnect no longer flashes a warning. If an Android phone
that watches for alerts in the background can't reach the computer for about
a minute, it says so quietly. You can
[turn that notice off](notifications.md#when-alerts-are-paused).

## GitHub checks that can't run

If GitHub won't start checks because of a billing problem, the pull request
says **Checks not running**, and a notice under **Needs you** offers **Open
GitHub billing**. Øphio no longer sends an agent to fix it. When GitHub had
no machine for a job, Øphio can ask GitHub to run it again, once for each
version of the code. Pull requests built on one another share one notice.
More in [Watching a pull request](github.md#watching-a-pull-request).

## Smaller changes

- When Claude Code has answered but helpers it started are still at work,
  your next message goes to it without waiting for them. More in
  [Choosing an agent for the next message](chat-agent-switching.md).
- Claude Code no longer asks you about a request that your own settings
  already allow.
- You can change a message while it waits in Next up.
- Read earlier messages in a sheet without losing your place, and hold a
  colored status icon to see what it means.
- An error that says something is too old has an **Open updates** button that
  goes to the right screen.
- An Antigravity chat that can only read can now open the files you attached.

## Where it runs

0.5.0 has the same downloads as 0.4.0. Linux on an x86-64 PC and Android
phones on 64-bit ARM are the main beta downloads. The Windows 11 and Apple
silicon Mac downloads remain experimental, and there is still no iPhone
download. [SUPPORT.md](../SUPPORT.md) has the details.
