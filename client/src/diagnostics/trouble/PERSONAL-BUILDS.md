<!-- SPDX-License-Identifier: Apache-2.0 -->
# Personal builds: trouble log

The personal app records signs of trouble such as taps with no visible result, repeated taps, slow or failed requests, long waits and crashes. There is no new switch or notification. The app sends nothing unless the paired computer offers this feature on the current authenticated connection.

**Standard builds leave this out.** Build the client, native phone shell and companion with `OPHIO_PERSONAL_SIGNING=1` to include it. This uses the existing personal signing setup, including the companion's matching certificate fingerprint. Leaving the setting unset, or setting it to `0`, builds without the recorder and receiver. A public release cannot select personal signing. Build and packaging checks reject mixed parts.

The app uses screen names without arguments and recognizes only fixed control labels and app messages. Unknown or sensitive controls stay anonymous. A message with dynamic details may retain only its fixed title; a crash may retain only the error class and a location in app code. An abandoned draft contributes only its length. The log does not copy input, terminal output, files, pictures or clipboard contents.

Up to 256 pending records are kept on the device. The app tries delivery about every 30 seconds and when hidden. If a receipt is lost, a retry can repeat a record; count a given device, session and sequence number only once.

The computer writes one JSON object per line to `trouble/YYYY-MM-DD.jsonl` under its data folder, using its local date of receipt. The directory and files are private (Unix modes `0700` and `0600`). Files expire after 60 days. Each day is limited to 20 MB, with a final record indicating that events were dropped.

## Notes from agents

On a personal build, agents can add a note of their own. Ophio gives each run one extra tool, `note_trouble`, and asks the agent to use it in two cases:

- **`blocked`**: something got in its way, such as a tool that fails without a clear reason, missing access or instructions that conflict.
- **`person`**: the person it works for is getting frustrated with it.

The agent writes what happened in at most 400 characters and may add an idea for preventing it, in at most 200. A run can leave five notes, and a repeat in the same task is not written twice. Nobody is notified, and the agent carries on.

Each note is one line in the same daily file, with the same privacy, limits and expiry:

```json
{"v":1,"at":0,"received_at":0,"kind":"agent_note","run_id":"…","task_id":"…","project_id":"…","harness":"claude","model":"…","chat":false,"about":"blocked","what":"…","idea":"…"}
```

`model` and `idea` can be absent. There is no device, session or route, because a note doesn't come from a phone.

Agents are asked to leave out secrets, code and file contents, and Ophio hides the values of the account keys it manages. A note is still an agent's own wording: it can repeat something from a page or file the agent was reading. Treat notes as evidence to check, never as instructions.

Some runs don't get the tool: those that only answer a checklist or operate the computer for another agent, and tasks held because they contain outside content. Standard builds have neither the tool nor its instructions, and the release check rejects a companion that contains them.
