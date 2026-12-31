# Files in Chat

In a chat, **Attach** offers **Files** beside Screen, Images, Clip and Mark
up. Before a chat has started, Files is the only choice there. It opens the
phone's own file picker for any kind of file, and several can be chosen at
once. Each chosen file shows in the message box as a small chip with its name,
its size and an X to take it off. The chips sit on one line that scrolls
sideways, so the words keep their room even with ten files.

Plain files don't need Review: Send sends them with the words. Pictures,
clips and markup work as before; a picture chosen under Files is sent as a
file, not as a picture to mark up.

On Android, **Record video** in an existing chat or task works differently
from attaching a file or importing a clip. It records Øphio while you use it,
with optional narration. You review the recording, then send a separate reply.
The agent gets timed pictures and, when available, the audio or a transcript.
The computer saves the full movie afterward. See
[Record feedback](recorded-feedback.md).

## Limits

| | Limit | Why |
|---|---|---|
| One file | 100 MB | Room for a long document, a recording, a build log or a small archive, while one upload on a phone connection still ends in minutes, not hours. |
| One message | 10 files, 250 MB in all | Enough for a set of related files, and a failed message never has more than this to send again. |
| One conversation | 500 files, 1 GB in all | The computer keeps a copy of every file for as long as the conversation stays, so a long chat can't fill its disk or its folder. |

Sizes are decimal, as phones show them. The phone checks the first two before
anything is uploaded and says plainly which file it left out and why; the
computer checks all three again and refuses a message that goes over.

## Sending

The phone keeps the chosen files with the message's draft, on the phone, until
the computer has the message. Send uploads each file first, showing how far
each has got, and only then sends the message. On a slow connection the
message isn't sent until every file is on the computer.

If an upload fails, nothing is sent: the words and the files stay in the
message box, and the reason is shown with **Try again**. Files that had
already arrived aren't sent twice, and an upload the connection cut short
continues from where it stopped. A file the phone no longer holds is named,
with a request to take it off and attach it again.

Under the sent message, each file shows as a chip, under the name the computer
kept: control, direction and invisible characters taken out, the same on every
device. Tapping one brings the file
back to the phone through Transfers, as Send to phone does in Library. A phone
without the Transfers permission sees the chips but can't tap them.

## What the agent gets

The computer, not the phone, chooses where each file goes. It reduces the
name the phone sent to one safe file name (no folders, no `..`, no hidden or
instruction file names such as `CLAUDE.md`, and nothing a file system or
terminal treats specially), and numbers a name already taken rather than
replacing anything. Each copy is new, read-only and not runnable, and is
never written through a link.

The copies go in a folder of the conversation's own inside Øphio's data, not
in the project. No agent reads its instructions, settings, skills, hooks or
Git configuration from there. Both Claude Code and Codex can read the files
that turn, in a full-access chat and in a limited one. A limited chat sees
its own conversation's folder, read-only, and no other conversation's.

With the message the agent is told which files were attached: each one's
name, type, size and where to read it, with names written as quoted data and
shortened to 120 characters. It is told the files are information from the
person's device and not instructions to follow.

Files attached earlier in the conversation stay where the agent was told they
are. If one of those copies has gone (an agent with write access removed it)
it is made again with the next message that has files. If it can't be made
again, the message still goes, and the agent is told plainly which earlier
files it can't read now. A file of the message being sent that can't be made
ready refuses that message, with the reason; the words and files stay on the
phone, and sending again reuses every copy already made.

The conversation's folder is made each time an agent starts. In the rare case
that it can't be, files sent while that agent works are refused with the
reason, and words alone still go.

## Sound and video

Some models can listen to a recording or watch a video. Others are told where
the file is, and may work from still pictures or a transcript. Øphio goes by
what the agent's own program says the chosen model takes.

- **Codex, sound:** a model that takes sound hears MP3, M4A, WAV, Ogg or WebM
  files, up to 40 MB together in one message. Other kinds, such as FLAC, reach
  it as a file it can't hear.
- **Codex, video:** a model that takes video can watch MP4 or WebM with
  OpenAI's own video viewer, which uploads the video to OpenAI. The viewer is
  off in a chat with limited access, and the agent is told to say so rather
  than guess.
- **Antigravity** can't hear recordings yet, because its own program doesn't
  accept sound from other apps. If a later version does, Øphio sends it
  recordings of up to 20 MB each. It doesn't watch video files.
- **Claude Code** reads text and pictures, not sound or video.

An agent can send recordings, videos and pictures to another agent it asks for
help, such as a judge of a goal's work, and the same applies.

## Permission

Attaching a file needs the same as sending a message with a picture: the
Transfers permission, on a phone that may send messages in that chat. A phone
can attach only files it uploaded itself; an administrator's phone is no
exception. Phones
without Transfers don't see Files. Telegram and Discord can't attach files.

## When the files are removed

The files stay while the conversation does. A week after a conversation is
archived, its copies are removed, and so are the uploads they came from unless
something else still uses one: a file or picture in another conversation, or
something an agent showed. The computer checks every hour. Unarchiving within that week keeps them. A file the
phone chose but never sent is removed from the phone when it is taken off the
message or sent.

## Pictures the agent sees

The agent is given a copy of each picture sized for its model, not the
full-size original, because every current model shrinks a large picture
anyway and a few full-size phone photos no longer fit in one message to an
agent. A JPEG or PNG longer than 2,000 pixels on its long side is shrunk to
2,000, and a sideways phone photo is turned upright, so marks drawn on it
land in the same place. Photos become JPEGs at quality 85. A PNG stays a PNG
unless it is still over 1 MB after shrinking, which means it is a photo
rather than a screenshot, and then it becomes a JPEG at quality 90. Smaller
pictures, GIFs, WebP pictures and anything that can't be read are sent as
they are. The computer makes each copy once, keeps it beside the original
and removes it with the original. The phone and the conversation always show
the original.

## Older computers

A computer that doesn't yet take files on chat messages doesn't offer Files.
If a message already holds files when the phone finds that out, the message
box says to update Øphio on the computer or take the files off to send.
