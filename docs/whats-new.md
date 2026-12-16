<!-- SPDX-License-Identifier: Apache-2.0 -->
# What's new in Øphio 0.4.0

This page introduces the main things added since 0.3.0, for anyone trying
Øphio for the first time or updating. [CHANGELOG.md](../CHANGELOG.md) also
covers fixes and upgrade notes. If you already use Øphio, read
[Updating to 0.4.0](upgrading.md#updating-to-040) before you update.

Most new features need both the computer and the phone on 0.4.0. Update
the computer first, then the phone, before trying them.

## Work that runs on a schedule

A schedule starts the same work again and again by itself: every morning, on
weekdays, every Monday, or on any timing you write. Each run is an ordinary
task with its own receipt, so you can read what it did and reply to it.

You can start a schedule in three ways:

- **Repeat this…** on a task you were happy with, which fills in everything
  but the timing.
- **A template** on the new **Scheduled** screen, beside Next up in Tasks.
  The templates include a morning briefing, a weekly health check of the
  computer, a clean-up, a dependency update on a new branch, a security
  check and several read-only reviews of a project. Most templates only read
  and report; none runs until you set it up.
- **A chat's suggestion.** Ask a chat for something regular, such as "check
  our dependencies every Monday", and it offers a schedule for you to review
  and save. If you keep asking for the same thing on a regular day, Øphio
  offers to make it a schedule.

A run that goes fine stays quiet. Runs that finish overnight are gathered
into one morning notification, such as "3 ran overnight, 1 needs you". A
run that needs your answer still alerts at once, and a schedule that keeps
failing pauses itself. Schedules run only while the computer is on and
awake, one at a time, and every run that uses an agent counts toward that
agent's usage. More in [Scheduled tasks](scheduled-tasks.md) and
[Health check and Clean-up](health-check.md).

## Antigravity, a third agent

Google's Antigravity coding agent can now run chats and tasks alongside
Claude Code and Codex. Install it on the computer with Google's own
installer, then sign it in from the phone under **Settings › Accounts**,
with a Google account or a Gemini API key. Setup's **Agents** step still
installs and signs in only Claude Code and Codex.

On a Linux computer with a Google sign-in, Antigravity can also be a
read-only helper for a Claude Code or Codex model, and can answer **Show
me** questions about the screen. Some of what Antigravity can do depends on
the computer and on how it is signed in;
[Accounts](accounts.md#antigravity) explains what Google's terms allow and
what Øphio does with the sign-in.

## Choosing models and their helpers

**Library › Models and helpers** lists the models each agent offers on this
computer. You can hide ones you don't want in the model picker, and choose
which helper models each one may start on its own, or turn its helpers off.

## Goals in Chat

Start a chat with **New goal** instead of **New conversation**, and its agent
works on its own until it thinks the goal is done. It doesn't stop to ask
questions or suggest tasks, though you still get its access requests. A line
in the chat shows whether it is working, checking whether it is done, done,
on hold or stopped, and **Stop goal** ends it.

## Carrying on a conversation from the computer

Chat now lists recent Claude Code and Codex conversations you had on the
computer outside Øphio, under **On your computer**, including ones from the
T3 Code app. Open one to read it, and write to carry it on from the phone.
Øphio carries on with a copy, so if the conversation is still open on the
computer, what is added there later won't appear in the phone's copy.

## Chats that report back

When work started from a chat finishes, the chat's own agent reports on it
in the chat, with each task's result under its reply. Pictures, clips and
live pages a task shares appear in the chat as soon as they are ready. A
chat can also start a set of tasks in order across several projects, each
waiting for the one before it. More in
[Work a chat suggests](suggested-work.md).

## Help with the screen

In **Control**, while you watch a display, **Show me** asks an agent where to
click: you review a picture of the screen before it is sent, and the answer
can circle the control. While an agent is working on the screen, you can
type or dictate a correction to change its course. A correction doesn't
pause what it is doing; **Pause**, **Take over** and **Stop** still do that. More in
[Ask about a screen or correct an agent](desktop-help.md).

## Alerts when you're away

An Android phone that can't reach the computer directly, for example on
mobile data without Tailscale, can still get Øphio's alerts through a push
server you choose, such as the free public ntfy server or one you run
yourself. The computer sends each alert locked, so the push server can't
read it. It is off until you turn it on. More in
[Alerts when away](alerts-when-away.md).

## Smaller changes

- A task's receipt says when many steps failed along the way, with the
  failures that happened most; see
  [What a run's result records](run-results.md#failed-steps-along-the-way).
- When the phone and the computer need an update to work together, the
  message says which one, and **Check updates** opens the right screen.
- On Android 17 and later, Android asks whether Øphio may reach your local
  network. Allow it if the phone reaches the computer over Wi‑Fi; with
  Tailscale you can continue without it.
- **Settings › Versions** has a way to star Øphio on GitHub, and the app may
  invite you to do so. You can put the invitation off or turn it down.

## Where it runs

0.4.0 has the same downloads as 0.3.0: Linux on an x86-64 PC and Android
phones on 64-bit ARM are supported, and the Windows 11 and Apple silicon Mac
downloads remain experimental. There is still no iPhone download.
[SUPPORT.md](../SUPPORT.md) has the details.
