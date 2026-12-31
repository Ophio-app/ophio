# Updating and restoring an earlier version

**Moving from 0.4.0 to 0.5.0?** [Back up the computer before you update](#updating-to-050).
This update doesn't make an automatic backup.

Download the computer package from the same trusted source as the installed
one. Øphio tells you when a new version is out
([below](#finding-out-about-new-versions)), installs the package you give it, and
keeps the agents it runs up to date
([below](#keeping-the-agents-up-to-date)). Settings → Versions shows
the app version, installer when Android reports a recognized store, the
version of Øphio on the computer, a newer version when there is one, and the
negotiated protocol.

On Linux, `ophio update <download>` installs a new version: it waits until
nothing is running, restarts Øphio on the new version, checks that it came back
working and goes back to the earlier version if it didn't. It keeps only that
one earlier version and removes everything else an update unpacks, so updates
don't pile up on the disk. `packaging/linux/INSTALL.md` describes each step;
`ophio update --rollback` goes back.

Windows has an experimental unsigned download. The
experimental Mac download updates as Linux does, with `ophio update` and the
new archive; see [the Mac install guide](../packaging/macos/INSTALL.md#updating).
For a Windows per-user installation, extract the new ZIP into a new folder,
then run the stable launcher in `%LOCALAPPDATA%\Programs\Ophio`:

```powershell
.\ophio.exe update "C:\path\to\extracted-directory"
```

The updater copies what it needs and waits until Øphio has been idle for one
minute. Add `--now` to stop Øphio and update without that wait. Use the same
launcher with `update` alone to check status, `update --cancel` to cancel
before replacement begins, or `update --rollback` to restore the retained
previous version. Do not replace installed executables by hand. Recovery
uses the recorded helper after an interrupted update, including one interrupted
before replacement, and checks that the expected version starts. Keep its
recovery files if an executable stays locked, and retry a command when the
launcher asks. See [Windows installation and recovery](../packaging/windows/INSTALL.md).
Native recovery tests are not complete packaged install-and-update qualification;
see [the remaining limits](qualification/windows-macos.md).

A computer whose download carries the phone app offers it to its paired
Android phones, which update themselves over their connection to it, on the
same network or over Tailscale, without a cable or wireless debugging. The
phone shows a notification, and Settings leads with an **Update now** card
(also under Settings → Versions).
Android installs the update only when it is signed with the same key as the
installed app. Update a store-installed app through its store.

A quick reconnect does not interrupt the work screen with a warning. If the
computer stays out of reach, the app shows a connection notice after a short
wait. Without a local copy of the computer’s details, it first says it is
connecting and then offers **Retry connection**. Problems that require action,
such as incompatible versions, are shown without that wait.

A connection requires a protocol version supported by both installations. An
incompatible connection leaves remote actions unavailable; phone drafts, Inbox
items and downloaded files remain local. The connection screen says **An update
is needed** and offers **Check updates**, which opens Settings → Versions instead
of retrying the same incompatible connection. Update the side named by the connection
error. Older versions on the computer may not report their supported versions;
in that case compare the two packages from their original source before
updating.

`ophio update` waits for active work to finish before it stops Øphio. Keep a
backup of Øphio's data directory and configuration, with the same access
protections as the originals, before a version that may change the database.
After updating by hand, start Øphio and confirm the paired identity and access
grants before running work.

Øphio on the computer stores its journal, projection records and command
outcomes in SQLite. Before each schema migration it creates a backup beside the
database: `<database-stem>.before-v<destination-schema>-<id>.sqlite`. For
example, migrating `companion.sqlite` to schema 1 creates
`companion.before-v1-<id>.sqlite`. The backup includes committed WAL pages. A
successful transaction changes the schema; a failed transaction does not leave a
partially applied migration. Added optional record fields can load with their
specified defaults without a schema migration.

Stored commands from older releases remain readable even when a newer app must
send additional safety information. For example, old permission-change history
may lack the editor's expected grants; a new request without that baseline is
refused with an instruction to update the app. Pending commands recovered after
a restart require review and are never automatically sent again. A chat whose
reply a restart cut off is the one exception to the review, and only when the
computer confirms the agent and what it started under Øphio have stopped: the person's next
message carries on in the same session. Confirmed local helpers are recorded as
stopped too; helpers of unknown lifetime or outside confirmed containment still
need review. A chat ready to carry on has no outcome-decision alert or demand to
mark it failed or completed. It tells you once, using your ordinary Chat reply
notification settings: “Reply cut off. Write to carry on.” Opening it goes to
the Chat; seeing the Chat clears it, and later restarts do not repeat it. Nothing
is left pending on Home. Replies already carried on before updating do not
raise this notice. Its receipt keeps the changes and steps, and says
when the person carried on. The cut-off reply is still not sent again.

Words reach the phone immediately and are saved on the computer about once a
second, and before a reply ends or a message interrupts it. A normal shutdown
saves the remaining words. A sudden crash can lose roughly the last second, or
more if the disk cannot save it. If a restart cuts a reply off, saved words and
recorded steps stay in the Chat, with the existing quiet **Cut off** line. Steps
from helpers do not split a reply; they can appear before the saved cut-off text.
Reopening the Chat or restarting again does not add another copy. This does not mean an
unfinished step succeeded. A task made from the Chat includes partial replies
in its conversation context, labelled as partial. Words lost during a restart
on an older version cannot be recovered by this update.

If an individual stored command cannot be decoded, Øphio keeps its
original bytes, permanently reserves its command ID, and records an unknown
outcome requiring reconciliation. The service log includes the command ID and
a decode diagnosis without the stored values. Managers can see the unknown
outcome in the journal; retries of that ID are refused. Review the actual effect
before issuing a new command. A malformed ID stays reserved locally but cannot
be represented as a journal command ID.

Startup still refuses unreadable authority/projection documents or database
failures: skipping permission, task, or approval state could allow unsafe work,
and a failed recovery transaction cannot durably record an unknown outcome.
Journal decoding also remains strict; skipping journal entries could conceal
effects. Startup diagnostics are written to the service log as well as printed
by `ophio run`. Release compatibility fixtures and their refresh procedure
are in `crates/store/tests/compatibility.rs`.

`ophio update --rollback` puts the earlier programs back and restarts Øphio.
It does not restore your data. An older version can refuse the database if
its schema changed **or** if it contains records the older version can't read.
For 0.5.0, see [Going back to 0.4.0](#going-back-to-040). If a schema migration
prevents an older version from starting, use its migration backup:

1. Stop Øphio and confirm it is no longer running. Preserve the current
   database, its `-wal` and `-shm` files, configuration and the migration backups in
   a separate protected directory.
2. Run `ophio update --rollback --now`, or reinstall the previous Øphio package
   from the same trusted source.
3. Restore the backup made **before the first migration that the previous version
   cannot read**, using the database's original filename. Move the newer database
   and its WAL/SHM files aside together; do not leave a newer WAL next to the
   restored database. Keep the backups until recovery is verified.
4. Start the previous version and check its identity, grants and records. An
   older version refuses a newer schema instead of attempting a downgrade. If it
   still refuses, use a compatible backup or reinstall the newer version.

Restoring a database loses records on the computer written after that backup. It
does not undo project files, terminal commands, agent work, transfers already
written to disk, or changes to outside applications. It does not roll back the
Android app, phone drafts, downloads or native agent accounts. Pairing and
revocation records also return to their backup state: review device/channel
access before reconnecting. Never assume a restored record proves an external
action was undone.

## Updating to 0.5.0

Coming from 0.3.0 or earlier? Read [Updating to 0.4.0](#updating-to-040) as
well. Its notes still apply.

**Make a private backup before updating.** Wait for running work to finish,
then [copy the computer's data and settings](#going-back-to-040). The update
keeps the database format and makes no automatic backup. Restoring your own
copy is the reliable way back.

The [final Linux download](qualification/linux.md#050-checks) passed an
update from 0.4.0, a rollback and a second update on Ubuntu with a sample
project. On an Android 15 emulator, we updated from inside the 0.4.0 app.
The updated app kept its pairing and reconnected after both the computer
rollback and the second update. The sample project had no chats or tasks. We
did not test updates on [Windows or Mac](qualification/windows-macos.md#050-checks)
or an update on a physical phone.

Update the computer first, with `ophio update
ophio-0.5.0-x86_64-linux.tar.gz` (the Mac archive updates the same way; for
Windows, see [above](#updating-and-restoring-an-earlier-version)).

Then reconnect the existing Android app and open **Settings → Versions →
Update now**. If the update is missing, check that the phone is online and
that the computer's package includes the new phone app. If the button is
disabled, check the phone's **File transfers** permission on the computer.
If Android opens **Install unknown apps**, check that the screen names
Øphio, turn on **Allow from this source** and go back to Øphio.

For a direct download, you can also install `ophio-0.5.0-arm64.apk` from the
release **over the existing app**. The matching release signature lets Android
keep your pairings and settings. If Android says the signature doesn't match,
stop: never uninstall the app to get past it.

### Work that may start after updating

In 0.4.0, Next up started paused in every new project, with the note "Next up
starts paused. Resume it to let tasks start." 0.5.0 no longer does that. When
it first starts, it also resumes Next up in projects that still have that
note. A pause that you made stays, and so does one Øphio made after a Stop or
a failure.

So if a project's Next up was never resumed, **work there can start by itself
as soon as the computer runs 0.5.0**, with nobody watching:

- **Schedules in that project start running.** 0.4.0 skipped their times
  while Next up was paused. From 0.5.0 they run at their next time. If a time
  passes while the computer is being updated, the latest one can run as soon
  as 0.5.0 starts. Before updating, open **Tasks**, then **Scheduled**, and
  pause any schedule you don't want to run. Emptying Next up doesn't stop
  them.
- **Items in Next up start** if you had already allowed them to start by
  themselves and that go-ahead still lasts. In 0.4.0 it lasted a day. Other
  items still wait for you. Before updating, take out anything you don't want
  to start.
- **Start what the agent proposes without asking** starts working in that
  project, if you had turned it on. To stop that, turn off **Allow in this
  project** before updating.

What else to expect:

- **A go-ahead lasts longer.** When you choose **Start by itself** in 0.5.0,
  it holds for a week instead of a day. Go-aheads you gave earlier keep their
  original end. Your answers to an agent are kept for a week too.
- **Tasks an earlier restart cut off are settled.** Some could stay stuck as
  if they were still running. They now offer **Continue**, and Øphio never
  marks them completed. Other work in that project that was going to start by
  itself waits until you continue, finish or archive the task.
- **Summary is on.** Chats and tasks open in the shorter view. To see
  everything, open **⋯** and switch **Summary** off.
- **Everything else carries over.** Projects, tasks, chats, paired phones,
  settings and permissions stay as they were. You don't need to pair again.
  [What's new in 0.5.0](whats-new.md) describes the new features.

### While one end still runs 0.4.0

The protocol version hasn't changed, so the two still connect. Update both
ends before using new features.

**A 0.4.0 phone with a 0.5.0 computer** works as it did before. It doesn't
have Live, recording, Summary, **Continue** or **New** projects. To carry on a
task that a restart cut off, write to it instead.

**A 0.5.0 phone with a 0.4.0 computer:**

- The buttons for Live and for recording feedback don't appear until the
  computer is updated. Making a new project and **Start all in order**
  for separate tasks also need 0.5.0 on the computer.
- Summary works, and you can tap answers the phone recognizes in an agent's
  message. Task progress, reasons for a failure and judges' scores need
  0.5.0 on the computer.
- Connecting and opening conversations gain less speed until both are updated.

## Going back to 0.4.0

`ophio update --rollback` switches the programs, not the data. It doesn't
undo work in your projects or downgrade the Android app. A 0.5.0 phone app can
stay as it is and connect to the older computer.

In a test with made-up data, 0.4.0's storage code could open and read what
0.5.0 had saved. We haven't tested a complete return with real use, so for a
reliable way back use the backup below. Without one:

- **Let running work finish first.** Send no new messages while helpers are
  still working. 0.4.0 doesn't know that a message was already given to an
  agent working beside its helpers, and could send it again.
- **Some details are lost.** When 0.4.0 saves a change to a chat or task, it
  drops what it doesn't know, such as a goal's scores, a task's progress, the
  reason it failed and suggested answers.
- **After using Live, reopen any app still on 0.4.0.** 0.4.0 can't read the
  record of a Live question. If you used Live from one phone while another
  phone or tablet with the 0.4.0 app was out of reach but still open, that
  one can keep reconnecting. Close its app completely and open it again. A
  0.5.0 app loads everything afresh by itself.
- **Requests that were still under way** when you went back, such as a Live
  question or making a new project, are listed as having an unknown outcome.
  0.4.0 doesn't send them again. Check what happened before you repeat one.

1. **Before updating to 0.5.0,** let running tasks finish. Stopping Øphio
   interrupts them. Stop Øphio and copy its data and settings
   folders into a new folder only you can read. On Linux, with Øphio running
   as a service:

   ```sh
   backup="$HOME/ophio-before-0.5.0"
   mkdir -m 700 "$backup" &&
     systemctl --user stop ophio &&
     cp -a ~/.local/share/ophio "$backup/data" &&
     cp -a ~/.config/ophio "$backup/config" &&
     systemctl --user start ophio
   ```

   Check that both copies succeeded before updating. If a copy fails, the
   service stays stopped. Fix the problem or restart it without updating.
   On Linux, restore `data` to `~/.local/share/ophio` and `config` to
   `~/.config/ophio`, not one on top of the other.

   If you start Øphio another way, stop it that way instead. On a Mac, data
   and settings share one folder, `~/Library/Application Support/ophio`. On
   Windows they are `%LOCALAPPDATA%\ophio` and `%APPDATA%\ophio`. The copy
   includes Øphio's own copies of the agents, up to about 2 GB.

   **Keep both the backup and any folders you set aside private.** They can
   contain unencrypted passwords and setup keys, including on a Mac or on
   Linux without an unlocked keyring. Restoring these folders doesn't restore
   a separate system keyring. You may need to sign in again.
2. **To go back,** stop Øphio, move the current data and settings folders
   somewhere safe together, and put the copies from step 1 in their place.
3. **Put the 0.4.0 programs back** with `ophio update --rollback`, then start
   Øphio again. If 0.4.0 isn't kept, use its original download instead: on
   Linux, run `ophio update ophio-0.4.0-x86_64-linux.tar.gz`. On Mac use the
   Mac archive; on Windows use the
   [extracted folder](#updating-and-restoring-an-earlier-version).
4. **Then check** that the phone is still paired and that tasks show what you
   expect.

Restoring that copy loses everything the computer recorded after you made
it, and returns pairings and permissions to how they were then, as
[above](#updating-and-restoring-an-earlier-version) describes. Keep the
newer folders you moved aside until you are sure you don't need them.

## Updating to 0.4.0

**Make a private backup before updating.** Wait for running work to finish,
then [copy the computer's data and settings](#going-back-to-030). The update
keeps the database format and makes no automatic backup. Keeping the previous
programs isn't enough: 0.3.0 can't open some new records, such as a project
that uses Antigravity. Restoring the backup is the reliable way back.

The [final Linux download](qualification/linux.md#040-checks) passed an
upgrade from 0.3.0, rollback and a second upgrade on Ubuntu with a sample
project. On an Android 15 emulator, we updated from inside the 0.3.0 app.
The updated app kept its pairing and reconnected after both the computer
rollback and the second upgrade. We did not test rollback after using Antigravity,
updates on [Windows or Mac](qualification/windows-macos.md#040-checks)
or an update on a physical phone.

Update the computer first, with `ophio update
ophio-0.4.0-x86_64-linux.tar.gz` (the Mac archive updates the same way; for
Windows, see [above](#updating-and-restoring-an-earlier-version)).

Then reconnect the existing Android app and open **Settings → Versions →
Update now**. You don't need to wait for a notification. If the update is
missing, check that the phone is online and that the computer's package
includes the new phone app. If the button is disabled, check the phone's
**File transfers** permission on the computer.

If Android opens **Install unknown apps**, check that the screen names
Øphio, turn on **Allow from this source** and go back to Øphio. Confirm
**Update** if Android asks. Once installation finishes, reopen Øphio.

For a direct download, you can also install `ophio-0.4.0-arm64.apk` from the
release **over the existing app**. The matching release signature lets Android
keep your pairings and settings. If Android says the signature doesn't match,
stop: never uninstall the app to get past it. Until you update the phone,
you won't receive background alerts for Antigravity.

What to expect after updating:

- **Android 17 asks about the local network.** On Android 17 and later,
  Android asks whether Øphio may reach devices on your local network. Allow it
  if your phone reaches the computer over Wi‑Fi. If it reaches the computer
  through Tailscale, **Continue without access** is fine. If you refused and
  the phone then can't reach the computer on Wi‑Fi, the app says **Local
  network access is off** and offers **Open Android Settings**. Earlier
  Android versions don't ask.
- **Agent logins asks again.** If you had turned on
  [Agent logins](agent-logins.md), 0.4.0 shows its revised notice and keeps
  Agent logins off until you accept it again, in the app or with `ophio
  agent-logins enable` on the computer. Until then agents can't use any
  saved login through Øphio. The notice explains that when secure storage
  is unavailable, passwords and setup keys can be kept in an unencrypted
  file. Your saved logins are kept, not deleted.
- **Everything else carries over.** Projects, tasks, chats, paired phones,
  settings and permissions stay as they were. New features, such as schedules
  and Antigravity, stay off until you set them up;
  the [list of changes](../CHANGELOG.md) describes them.

### While one end still runs 0.3.0

The protocol version hasn't changed. Update both ends before using new
features. An older version may not understand newer records or notifications,
even if the phone can still connect.

**A 0.3.0 phone with a 0.4.0 computer:**

- Schedules you have already made keep running on the computer, and their
  runs show as ordinary tasks. The phone has no **Scheduled** screen, so it
  can't make or change a schedule. A chat that suggests one says to update
  the phone.
- The 0.3.0 app doesn't know Antigravity. Update the phone before using it.
- Goals, conversations from outside Øphio, **Show me**, helper rules, Alerts
  when away and a receipt's line about failed steps all need the new app.

**A 0.4.0 phone with a 0.3.0 computer:**

- The phone hides what the computer can't do: schedules and their templates,
  goals, conversations from outside Øphio, Antigravity, **Show me**, helper
  rules, Clean-up, chat reports and ordered tasks across projects.
- When something needs a newer computer, the app says **An update is needed**,
  and **Check updates** opens Settings → Versions for that computer.

## Going back to 0.3.0

`ophio update --rollback` switches the programs, not the data. It doesn't
undo work in your projects or downgrade the Android app. For a reliable way
back, use the backup below. Without a backup, keep a separate copy of the
current folders before trying to go back. If the old program can't start,
return to 0.4.0 with those folders rather than editing the database.

- **Antigravity work or settings:** 0.3.0 can't read tasks or project defaults
  that name Antigravity and can refuse to start. Deleting tasks is not a fix:
  runs and settings can still refer to that agent.
- **Schedules and other new features:** 0.3.0 doesn't run schedules. It may
  not be able to replay new events to a reconnecting phone, or it may drop
  details such as a chat's goal when it saves a change. If you return to
  0.4.0 with the newer data, a schedule may run once for its latest missed
  time. Pause schedules before going back if that would be a problem.

1. **Before updating to 0.4.0,** let running tasks finish. Stopping Øphio
   interrupts them. Stop Øphio and copy its data and settings
   folders into a new folder only you can read. On Linux, with Øphio running
   as a service:

   ```sh
   backup="$HOME/ophio-before-0.4.0"
   mkdir -m 700 "$backup" &&
     systemctl --user stop ophio &&
     cp -a ~/.local/share/ophio "$backup/data" &&
     cp -a ~/.config/ophio "$backup/config" &&
     systemctl --user start ophio
   ```

   Check that both copies succeeded before updating. If a copy fails, the
   service stays stopped. Fix the problem or restart it without updating.
   On Linux, restore `data` to `~/.local/share/ophio` and `config` to
   `~/.config/ophio`, not one on top of the other.

   If you start Øphio another way, stop it that way instead. On a Mac, data
   and settings share one folder, `~/Library/Application Support/ophio`. On
   Windows they are `%LOCALAPPDATA%\ophio` and `%APPDATA%\ophio`. The copy
   includes Øphio's own copies of the agents, up to about 2 GB.

   **Keep both the backup and any folders you set aside private.** They can
   contain unencrypted passwords and setup keys, including on a Mac or on
   Linux without an unlocked keyring. Restoring these folders doesn't restore
   a separate system keyring. You may need to sign in again.
2. **To go back,** stop Øphio, move the current data and settings folders
   somewhere safe together, and put the copies from step 1 in their place.
3. **Put the 0.3.0 programs back** with `ophio update --rollback`, then start
   Øphio again. If you already tried a rollback while Øphio was running and
   the older program failed its startup check, Linux and Mac can put 0.4.0
   back without retaining the older copy. Check `ophio update`. If 0.3.0
   isn't kept, use its original download instead: on Linux, run
   `ophio update ophio-0.3.0-x86_64-linux.tar.gz`. On Mac use the Mac archive;
   on Windows use the [extracted folder](#updating-and-restoring-an-earlier-version).
4. **Then check** that the phone is still paired and that tasks show what you
   expect.

Restoring that copy loses everything the computer recorded after you made
it, and returns pairings and permissions to how they were then, as
[above](#updating-and-restoring-an-earlier-version) describes. Keep the
newer folders you moved aside until you are sure you don't need them.

## Updating to 0.3.0

The final 0.3.0 Android and Linux files passed upgrade, phone self-update,
computer rollback and re-upgrade checks with an Android 15 emulator and an
Ubuntu 24.04.5 virtual machine. Chat replies and completed Tasks worked with
one end on 0.2.0 in both directions, using synthetic agents rather than real
providers. Pairing and observed history survived; a complete audit of every
setting and a second project was not run. Physical phones remain unqualified.
Keep a protected backup before updating. See the
[release-file results](qualification/linux.md#030-release-file-checks).

Update the computer first, with `ophio update
ophio-0.3.0-x86_64-linux.tar.gz`. Once it runs 0.3.0 it offers the new app to
its paired Android phones, and **Settings → Versions → Update now** installs
it over the phone's connection to the computer; installing
`ophio-0.3.0-arm64.apk` from the release by hand does the same. The app is
signed with the same release key as 0.2.0, so Android keeps its pairings and
settings. If Android says the signature doesn't match, stop: never uninstall
the app to get past it. Android may ask you to allow Øphio to install apps if
you turned that off after the last update, as [the phone's first
update](#the-phones-first-update-from-010) describes. If the first try just
after allowing installs from Øphio fails, tap **Try again**. That retry was
needed in the emulator when updating from 0.2.0; it does not describe a later
update started by 0.3.0.

0.3.0 doesn't change the computer's database format, so the update doesn't
need to back up or convert your data. The default for keeping Claude Code and
Codex up to date is now **Tell me when there's an update**. A computer that had
automatic agent updates on keeps them; one that had them off, or never chose,
now gets told about updates instead. See [Agent updates](agent-updates.md).

### While the phone and the computer run different versions

Most of what is new needs both ends on 0.3.0. Each end leaves out what the
other can't do rather than failing, but some things are missing until both
are updated.

**A 0.2.0 phone with a 0.3.0 computer:**

- Chats can't show attached files, and a suggested-work card can't be started
  as work linked to its chat.
- The phone can't set up or change a project's checks. Checks already approved
  still run after each task, and the task stays Working, with its **Stop**
  button, until they finish.
- **Settings › Agent apps** shows the old on-off switch, which can't show the
  new **Tell me** or **Don't check** choices.
- A notice about a new agent version may open a screen with nothing useful on
  it. The phone's own update offer works, so update the phone.

**A 0.3.0 phone with a 0.2.0 computer:**

- The phone hides what the computer can't do: switching agents in a chat,
  attaching files, suggested-work sets and automatic start, checks, and the
  three agent-update choices. **Settings › Agent apps** shows the computer's
  old switch.
- Tasks that are Watching say so in neutral words, without the newer
  explanation of what they wait for.
- Review drafts and **Run all** cards kept from a 0.3.0 computer can lose their
  link to the chat, so no summary comes back to it. Check the task itself for
  its result.

The single chat list across all projects and split view, on a tablet or an
unfolded foldable, are part of the phone app alone and work with either
computer version.

## Going back to 0.2.0

0.3.0 doesn't change the database format, so `ophio update --rollback`
restores the computer's previous version, as for any update. It doesn't put
the 0.2.0 app back on the phone, and it doesn't undo anything agents did in
your projects. The phone keeps the 0.3.0 app, which works with a 0.2.0
computer as described above. Rollback and re-upgrade were checked with the
final Linux archive and Android emulator, with pairing and observed history
retained. The older version's settings behavior below also has source tests;
this is not a physical-phone or complete settings-retention result.

What stays:

- Tasks, chats and history.
- Finished or skipped setup stays finished. `ophio setup` doesn't ask its
  Agents question again.
- Øphio's own copies of Claude Code and Codex stay and stay in use, whichever
  of the three update choices you had.

What changes:

- **Automatic agent updates start again.** 0.2.0 has only an on-off switch,
  and its "off" removes Øphio's copies, so 0.3.0 saves every choice as "on".
  0.2.0 checks for agent updates as soon as it starts and every six hours
  after, and installs them, even if you chose **Tell me** or **Don't check**.
  To stop that on 0.2.0, turn its switch off, knowing that this removes the
  copies and sends tasks back to the computer's own Claude Code and Codex.
- **The three-way choice is lost.** 0.2.0's first check rewrites the saved
  setting without it, so when you update to 0.3.0 again the setting is
  **Update automatically**. Choose **Tell me** or **Don't check** again in
  Settings › Agent apps if that is what you want.
- **The previous-agent selection is removed.** Published 0.2.0 removes the
  record of which older managed-agent version to fall back to. The current
  selection and saved program files stayed in the lab, but updating back to
  0.3.0 did not recreate the missing record. There is no recorded previous
  version to fall back to until a successful agent update creates one.
- **A failed agent update can remove a copy.** 0.3.0 keeps the working copy
  when an update fails; 0.2.0 doesn't have that fix.
- **Checks don't run.** 0.2.0 doesn't know about a project's checks, so tasks
  finish without them. They run again after you update to 0.3.0.
- **Some records show as unknown.** 0.2.0 can't read records of things only
  0.3.0 does. As with earlier versions, it keeps them, never repeats them, and
  lists their outcome as unknown, as
  [above](#updating-and-restoring-an-earlier-version) describes. If you know
  they finished, there is nothing to do.

After going back, and again after updating to 0.3.0, check that the phone is
still paired, that tasks show the results you expect, and that the agent
update setting is the one you want.

## Updating to 0.2.0

Øphio 0.2.0 is the first update with a new phone app since 0.1.0. Update the
computer first, with `ophio update ophio-0.2.0-x86_64-linux.tar.gz`. Once it
runs 0.2.0 it offers the new app to its paired Android phones, as described
above, and each phone updates over its connection to it; installing
`ophio-0.2.0-arm64.apk` from the release by hand does the same. The new app
is signed with the same release key as the 0.1.0 app, so Android installs it
over the old one and keeps its pairings and settings. Until a computer is
updated, the new app leaves out what that computer can't do yet and says to
update it where that matters.

0.2.0 chooses notifications by type instead of by topic. When it first
starts, the computer carries the earlier topic switches over to the new
choices, as [Notifications](notifications.md) describes, and then no longer
uses them. Finished tasks no longer alert unless you turn them on, or ring
the bell on a task to hear when that one is done. The computer's database
format is the same as in 0.1.1, so the update doesn't need to back up or
convert your data.

### The phone's first update from 0.1.0

This is the first time the phone app updates itself, and Android asks more
than the 0.1.0 app's screen says:

1. Android says Øphio isn't allowed to install unknown apps from this
   source. Tap **Settings**, turn on **Allow from this source** for Øphio,
   and go back. The exact words vary between Android versions and phone
   makers.
2. If the app then says "The update was cancelled.", tap **Try again**.
3. If you installed the app from your browser, Android may also ask "Do you
   want to update this app?". Tap **Update**.

The app closes while it installs and keeps its pairings, history and
settings. Open it again from the "Øphio updated" notification, or from
the app drawer if notifications are off. Later
updates ask less: the permission stays on, and the new app asks for it
before it starts an update rather than part way through.

The phone needs the File transfers permission to download the update.
Setup's recommended **Everything** includes it. A phone paired with fewer
permissions says "This device needs the File transfers permission to
download the update"; give it with `ophio devices allow "<device name>"
transfers` on the computer, or install the app by hand.

### Going back to 0.1.1

0.2.0 doesn't change the database, so `ophio update --rollback` is all going
back needs. Tasks, chats and history stay as they are. The phone keeps the
0.2.0 app, which works with a 0.1.1 computer and leaves out what it can't
do.

**Before going back, check pull requests you chose to merge yourself.** 0.1.1
doesn't know a task's own **When its checks pass** choice. In a project with
**Merge once checks pass** on, it merges every task's pull request once its
checks pass, including those set to **Leave it for me**. Merge or close them
first, or turn the project's switch off.

Notification choices don't go back with it, because 0.1.1 doesn't know
about notification types:

- On 0.1.1, the computer alerts about every topic again, including
  finished tasks and any you had turned off before updating, until you turn
  them off again in 0.1.1's settings. Muted projects stay muted.
- Your 0.2.0 choices are kept and come back when you update to 0.2.0 again,
  unless you change notification settings while on 0.1.1. Saving them
  there replaces the 0.2.0 choices with 0.1.1's switches, which the next
  update carries over again.

Other things 0.1.1 doesn't know about:

- Phones show the computer's own hostname again. The name you chose comes
  back when you update to 0.2.0 again.
- The bell on a task has no effect, and a task's own merge choice and bell
  are lost when 0.1.1 changes that task.
- A task looking into a problem report gets only its one-line first message
  if it starts a new session on 0.1.1, so finish or archive those first.
- If an agent was signed out, the phone's notice about it can't be cleared
  on 0.1.1: it stays in the task list without its **Sign in again** and
  **Not now** buttons, which come back when you update to 0.2.0 again.
- 0.1.1 can't read the records of some things only 0.2.0 does: renaming the
  computer, the bell, Switch to Work, Look into it, a task's merge choice,
  and signing an agent in from the phone. When 0.1.1 first starts it keeps
  those records, never repeats them, and lists their outcome as unknown, as
  [above](#updating-and-restoring-an-earlier-version) describes. If you know
  they finished, there is nothing to do.

## Finding out about new versions

Once a day, Øphio on the computer asks GitHub whether a newer Øphio has been
released. When one has, your paired phones get one notification, such as
"Øphio 0.5.0 is available", and **Settings → Versions** shows the new version, a
**What's new** button that opens its release page in the phone's browser, and
how to update that computer. On the computer, `ophio update` with nothing
after it says the same, and `ophio update --json` includes it under
`release_check`. Nothing is downloaded or installed until you update.

- **What is checked.** The latest release of the public `Ophio-app/ophio`
  repository on GitHub, as GitHub's "latest release" gives it, which leaves
  out drafts and pre-releases. Only a stable version newer than the one on the
  computer counts. An answer that names no stable version, such as a tag
  that isn't a version number or a repository with no release, counts as no
  answer: a newer version already found stays.
- **How often.** The first check comes between 2 and 20 minutes after
  Øphio starts, then one a day, each up to 20 minutes late so computers don't
  all ask at once. Restarting Øphio doesn't ask again sooner, and a computer
  that sleeps much of the day still checks once a day while awake. Turning
  the check on from off asks at once. A check that gets no answer, for example because
  the computer is offline, says nothing and is tried again about six hours
  later.
- **What is sent.** One ordinary web request to `api.github.com`, without
  signing in. A GitHub account or token you gave Øphio is never used for it,
  and no cookies are kept. The request names the program only as `ophio`: not
  its version, the computer's name or anything about you or your projects. As
  with any web request, GitHub sees the computer's internet address.
- **Who is told.** The notification goes to the phones and tablets with the
  Tasks permission, as other notifications do. Every paired device sees the
  newer version in Settings → Versions.
- **Each computer checks for itself,** since each needs its own update, so
  with two computers you may be told twice about the same version, once for
  each. A version is told once per computer: swiping the notification away
  or opening it on one phone clears it from your other phones too, and it
  doesn't come back after a restart, an update of the app or turning the
  check off and on. A later version is told again. Once the computer runs
  that version or a newer one, the notice clears. The notification's type is
  **New Øphio versions** in Settings → Notifications, Silent by default; see
  [Notifications](notifications.md#what-notifies-you).

For the supported Linux download, run `ophio update` with the new archive,
as [above](#updating-and-restoring-an-earlier-version). The experimental Mac
download updates the same way. Windows has an experimental unsigned download.
Its per-user installations use the stable launcher with an extracted update
directory, not manual executable replacement. Settings → Versions shows
instructions for the computer's platform.

**Turning it off.** **Settings → Versions → Check for new versions of Øphio**
turns the check on or off for that computer. The choice is kept on the
computer, so it holds for every phone paired with it, and changing it needs
the Manage access permission. Off, the computer sends no requests, any
notice about a newer version clears, and what earlier checks found is
forgotten, so turned on again nothing is called the newest until a check
answers. A change shows at once on every phone
with Versions open, and so does a check under way. Builds made from the source with
`OPHIO_PERSONAL_SIGNING=1` start with it off, since they are built from the
newest source already; turning it on works the same there.

A computer whose Øphio predates this check shows nothing new in Versions, and
a phone app that predates it isn't sent the notice.

A fork that publishes its own releases points the check at its repository
with the `REPOSITORY` constant in `crates/companion/src/release_check.rs`.

## Keeping the agents up to date

Øphio can keep its own copies of Claude Code, Codex and Antigravity at their
makers' newest releases, so new models show up without anyone updating the
computer. One setting, in `ophio setup`'s Agents step and in **Settings ›
Agent apps** in the app, offers three choices: **Update automatically**,
**Tell me when there's an update** (the default) and **Don't check**. Changing
it from the app needs the Manage access permission. [Agent updates](agent-updates.md)
describes each choice, the **Update now** button and the notices about new
models.

An update downloads the newest release's program for this computer's system
from where its maker publishes it: the npm registry for Anthropic's and
OpenAI's agents, and Google's own release manifest for Antigravity. Øphio
checks the download against the checksum published with it, and starts it
once with `--version`. Only a copy that passes all three is used, from the
next task on. If an update fails, the copy already in use stays. Tasks already
running keep the version they started with. The settings card shows each
copy's version, when it was last checked, and why a check or download didn't
finish.

Tasks and terminals Øphio starts then use its copies. The agents installed on
the computer stay as they are, with the same sign-in, settings and history;
Øphio's copies of Claude Code and Antigravity start with their own updaters
off so they never install over the computer's. The copies live in `agents/` in
Øphio's data directory and take up to about 2 GB. None of the three choices
removes them.

## Upgrading from the earlier companion program

Before the product was named Øphio, the program on the computer was called
`companion`. Upgrading keeps the computer's settings, identity, paired devices
and history:

- On Linux, run the new archive's `install.sh`, then `ophio service install`.
  `packaging/linux/INSTALL.md` lists the steps.
- On Windows, stop the earlier `companion.exe` before running any `ophio.exe`
  command: close its window, or end it in Task Manager. Øphio's commands
  cannot reach the earlier program while it runs, and its folders cannot move
  until it stops. Then run `.\ophio.exe service install` from the new
  directory; it starts Øphio, replaces the logon registration the earlier
  program made and leaves any other alone.
- When Øphio starts, it renames the earlier folders to its own:
  `~/.config/companion` and `~/.local/share/companion` on Linux,
  `%APPDATA%\companion` and `%LOCALAPPDATA%\companion` on Windows. A folder
  that already exists under the new name is never merged into or replaced.
- If the earlier program is still running, or a folder cannot be renamed, for
  example because the new name is on another filesystem, Øphio says what
  happened and keeps using the old folder. Stop the earlier program or fix the
  cause, then start Øphio again.
- The Øphio app for Android has a new app ID, so it installs beside the earlier
  app instead of replacing it. Pair it with `ophio pair` as a new device, then
  remove the earlier app and end its access with `ophio devices revoke`.

To go back to the earlier program, stop Øphio and rename its folders back to
the earlier names before starting the earlier program.

## Private question answers

Answers to a question marked secret are sent to the waiting agent but withheld
from saved commands, approval delivery records and journal events. If a request
mixes ordinary and secret questions, the entire answer is withheld, including
its free-text summary. Command IDs and delivery outcomes remain available;
reconnecting or restarting never sends a saved password again. Once the agent
has moved on, a private answer requires a fresh question rather than becoming a
saved follow-up message.

On opening its database, the computer scrubs these answers from existing
command, approval and journal records without changing command IDs or journal
sequence numbers. Pending private follow-ups and their linked retained resume or queue commands
are replaced with a request to ask again. This cleanup does not rewrite separate backups, exported histories or
copies already received by an agent or another client. Restoring an old database
into the updated computer runs the cleanup again; running an older executable
can retain newly submitted answers again.

The shared phone client withholds secret answers from its command state and
filters approval replies and replay from older computers. Its offline cache
contains neither approvals nor command payloads. Updating only the phone does
not fix an older computer's storage or sharing; update the computer too. The
same shared client code applies to Android and iPhone.
