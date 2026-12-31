<!-- SPDX-License-Identifier: Apache-2.0 -->
# Record feedback on Android

Show the agent what happened while you played a game, scrolled a website or
looked at a picture. You can talk as you go. The agent gets a message **after
you review and send**, not a live feed.

## Make a recording

1. In a private preview, tap the video camera beside the still camera. You can
   also use **Record video** in a picture, file, clip or live computer view,
   or under **Attach** in an existing chat or task.
2. Choose **Record with voice** or **Record without sound**. If Android asks
   for microphone access and you decline, you can still record without sound.
3. Use the app normally. The recording highlights your taps and drags. Tap the
   timer to move it out of the way. Tap **Stop** when you're done.
4. Tap **Play recording** to check it. **Send to** starts with the original
   chat or task when Øphio knows it. You can choose another one in the same
   project. Add a note to say what you want changed. If the original view is
   still available, **Record again** keeps your note and recipient. Cancelling
   a retake keeps the previous recording.
5. Check what the selected model will receive, then tap **Send**. To delete
   the take instead, tap **Discard** and confirm.

Øphio records only its own window or the private preview, not other Android
apps, phone notifications or the timer. **Everything visible inside that
window can appear**, including private text on a website or remote desktop.
Don't type passwords while recording. Voice uses the microphone, not a direct
recording of the app's sound.

A private preview stays active while you record, even on a still page you
haven't touched. This doesn't override the computer's connection or permission
checks. Recording stops after five minutes, or sooner if the file reaches about
90 MB. It also stops when you leave the view or switch apps, or when the
recording loses focus. It doesn't restart on its own. If the app
is still running, return to it to review the take.

## What the agent gets

Every recording message includes your note and selected pictures marked with
when they happened. These include the start and end and favor changes and taps.
The review shows the number of pictures. The model doesn't watch the complete
movie through the current agent tools.

- **If you use Codex with a model that can hear audio**, it gets your microphone
  recording with the pictures. You can also add a transcript.
- **If you use Antigravity**, it gets pictures and text but not your recording,
  even with a model that can hear audio. Add a transcript or a note.
- **If the model can only read pictures and text**, tap **Transcribe**. Your paired
  computer turns the sound into timed words locally. Check the transcript
  before sending. You can remove it and try again. **Transcribe** appears only
  if this phone has the **Manage access** permission. Without it, put the
  important points in your note.
- **If local speech isn't available**, use **Set up local speech**. If you
  choose to send without a transcript instead, put the important points in
  your note. The model won't get your spoken words in the message.

**The computer saves the full video, including any sound you recorded, even
when the model gets only pictures and text.** It goes in the conversation's
[attachment folder](chat-files.md), not your project. The agent gets the path
and can start from the pictures while the video is still arriving. If the
agent is busy, your message waits for its next turn.

## If sending stops

Keep the review open and reconnect to the same computer. If the phone can't
tell whether the message arrived, retry with the original recipient, note and
recording. They're kept together so the computer can recognize the same send.
If the message already arrived, use **Retry saving video**. An interrupted transfer
continues where it stopped. If it failed or was cancelled, the video starts
again from the beginning. Neither sends a second message. Closing the review
removes the phone's copy, so the computer may not get the full video.

Unsent recordings are temporary, not saved drafts. Øphio removes the phone's
copy after a successful send or discard. If Android closes the app completely,
you may lose an unfinished recording or transfer.

If there's no recording button, use the Android app with an updated computer
and permission for tasks and file transfers. Recording isn't available in a
plain browser, on iPhone, in split view or during private hand-back steps.
