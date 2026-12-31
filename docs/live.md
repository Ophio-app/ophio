<!-- SPDX-License-Identifier: Apache-2.0 -->
# Talk to your agent with Live

Open **Live** in a chat or an ordinary coding task that has already started.
The same agent answers in that conversation. It can still do work and ask
for approvals. It doesn't watch a continuous video feed. **Each question**
sends your words and a small sample from the inputs you've turned on. Sitting quietly with Live
open doesn't start new requests to the agent.

## Try it with a preview

If you want to talk, the computer needs a speech model first. **Settings ›
Data and voice** shows whether it's ready and, if it isn't, the command to run
on the computer. To see this, the phone needs the **Manage access**
permission. Until the model is ready the microphone can't be turned on and you
type your questions.

1. Check the model and computer shown. Confirm you're using your subscription
   with paid extras and automatic credit purchases turned off. Tap **Start Live**.
   All inputs start off.
2. Turn on **Microphone** and **Screen**. Accept only the permissions and
   screen area you want to share. Don't show passwords, messages or other
   private information. Everyone nearby should know that you are sharing.
3. Speak, pause, review the words and tap **Ask**. Or type a question.
   If you turn on **Hands-free**, a pause sends your question without
   review. Nearby voices can trigger this too. To talk over a private
   preview, turn this on first, minimize Live, then open the preview in
   the same conversation.
4. Wait for the reply. The phone reads a short version when it has an
   offline voice. Wait until it finishes or tap **Stop speaking** before
   talking again. The microphone pauses while the phone speaks, so it won't
   hear an interruption. Check the conversation for longer answers,
   files, questions and approvals.
5. Tap **End Live** to stop sharing and speech. Minimizing doesn't stop
   sharing. Leaving the conversation ends Live. **Work you already sent
   keeps running** unless you stop it in the conversation.

## What goes where

- The phone collects microphone speech in short stretches of up to 15 seconds.
  The paired computer turns it into words locally. The agent gets text,
  not microphone audio.
- Screen, front camera and rear camera share up to **four pictures total**
  per question, drawn from roughly the last 30 seconds. Picture inputs need
  a model that accepts images. Using both cameras together depends on the
  phone. To show a longer sequence, use [Record feedback](recorded-feedback.md).
- On Android, **Phone audio** samples up to eight seconds of permitted media
  or game playback, not calls. Some apps block sharing. A compatible Codex
  model can receive the sound; other models get levels and locally recognized
  words when available. Sound by itself doesn't ask a question. Use headphones
  to speak while loud media plays. Otherwise Live may pause the microphone
  so the speaker doesn't ask questions on your behalf.
- On Android, opening another app turns off the microphone and cameras.
  A screen or playback share can stay on while connected, with an Android
  notification you can use to stop it. **Screen** and **Phone audio** need
  Øphio's notifications allowed for that. Locking the phone ends sharing.
  Inside an Øphio preview, tap **Stop** above the page to end Live.
  Protected windows may appear blank, and so may Øphio's own screens while
  its app lock is on.
- On iPhone, **Screen** shares only Øphio's own window, one camera can be
  active at a time and phone playback isn't available.
- Unsent samples on the phone are temporary. Pictures and sound uploaded to
  the computer can remain there even if sending is interrupted. Sent questions
  and replies are part of the conversation. The selected provider processes
  what the agent receives.

## Which agents work?

Live requires a current phone and computer, an available, specific model and
native subscription sign-in through Claude Code, Codex or Antigravity with
Google. If you chose a name like “latest” with Claude, Live can stick to the
exact model from the last reply when the computer can verify it. Otherwise
choose a specific model and send a normal message first. Live won't pick a
replacement, use a separate realtime service or switch to a metered API key.
Normal plan limits still apply. Øphio rejects known paid routes and reported
exhausted limits, but **cannot verify every billing setting**. Check them
with your provider before starting. New Live turns also leave connected
Gmail and OpenRouter accounts out. Use an ordinary message for work that
needs those accounts.

Live isn't available while a chat is working on a goal, in a task linked to a
GitHub issue or pull request, in a task another agent asked for, in split view
or in a plain browser. The phone needs the **Tasks** permission, and **File
transfers** too for pictures and phone audio.

Ask one question at a time. Some active Claude Code and Codex turns can accept
words while working. For pictures, phone audio or other busy turns, wait until
the agent finishes. Live doesn't queue a question for later or automatically
retry after a lost connection. If delivery is uncertain, check the conversation
before asking again.
