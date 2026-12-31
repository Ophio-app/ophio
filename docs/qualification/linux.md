<!-- SPDX-License-Identifier: Apache-2.0 -->
# Linux desktop qualification

The tests below used disposable virtual machines. Each result applies only
to the software and setup named in that section. It does not establish
support for every distribution, graphics card or subsequent release.
**Unrun** means the check did not produce a result.

## 0.5.0 checks

We tested the final 0.5.0 Linux download, including the signed Android app,
in clean Ubuntu 24.04 GNOME virtual machines. In one, an ordinary user
installed the published 0.4.0 release, updated to 0.5.0, rolled back to
0.4.0 and updated again. In another, the user installed 0.5.0 directly.
We then reinstalled 0.5.0 in both without removing user data.

After each change, the service ran the expected version and the installed
programs and bundled phone app matched the corresponding download. The
computer identity, registered project, settings and a test file survived.
The database passed integrity checks.

We also installed the signed 0.5.0 app on a clean Android 15 emulator,
paired it with a fresh 0.5.0 Ubuntu installation and opened the sample
project. Both sides showed the same pairing code. The app showed a live
connection and the expected versions.

In a separate Android 15 emulator, we paired the published 0.4.0 app with
0.4.0 on Ubuntu, updated the computer and chose **Settings → Versions →
Update now** in the app. After we allowed installs from Øphio, Android
installed the exact signed 0.5.0 app from the computer. Android reported
Øphio as the installer and kept the original installation time.

The updated app reconnected to the same project without pairing again.
We left the app on 0.5.0 and rolled the computer back to 0.4.0, then
updated the computer to 0.5.0 again. After each change, we reopened the
app and verified the live connection, original pairing and project.

These checks cover installing, updating and connecting. The sample project
had no chats or tasks, so they do **not** show that 0.4.0 can read
everything 0.5.0 saves, or what waiting work does after an update. We did
not use a physical phone or a real agent account, and did not try Live,
recorded feedback or Summary with these files.

In a separate test with made-up data, the 0.4.0 and 0.5.0 storage code could
each open and read what the other had saved. That was not a test of the
complete programs. [Back up before updating](../upgrading.md#updating-to-050).

## 0.4.0 checks

We tested the final 0.4.0 Linux download, including the signed Android app,
in two clean Ubuntu 24.04 GNOME virtual machines. In one, an ordinary user
installed the published 0.3.0 release, updated to 0.4.0, rolled back to
0.3.0 and updated again. In the other, the user installed 0.4.0 directly.
We then reinstalled 0.4.0 in both machines without removing user data.

After each change, the service ran the expected version and the installed
programs and bundled phone app matched the corresponding download. The
computer identity, registered project, settings and a test file survived.
The database passed integrity checks.

We also installed the signed 0.4.0 app on a clean Android 15 emulator,
paired it with a fresh 0.4.0 Ubuntu installation and opened the sample
project. Both sides showed the same pairing code. The app showed a live
connection and the expected versions.

In a separate Android 15 emulator, we paired the published 0.3.0 app with
0.3.0 on Ubuntu, updated the computer and chose **Settings → Versions →
Update now** in the app. After we allowed installs from Øphio, Android
installed the exact signed 0.4.0 app from the computer. Android reported
Øphio as the installer and kept the original installation time.

The updated app reconnected to the same project without pairing again.
We left the app on 0.4.0 and rolled the computer back to 0.3.0, then
updated the computer to 0.4.0 again. After each change, we reopened the
app and verified the live connection, original pairing and project.

We did not test a physical phone. The sample project had no new
agent-specific records, so the rollback test does **not** mean 0.3.0 can
read all new data. [Back up before updating](../upgrading.md#updating-to-040).

The desktop capture, input and sharing results below and the separate
[0.3.0 release-file checks](#030-release-file-checks) are historical.

## Tested desktop environments

The guests used restricted QEMU user networking, a virtio GPU with software
rendering and an ordinary graphical-session user. The debug Android app ran
headless on an isolated Android 15 (API 35) emulator. Computer-use automation
used scripted agent fixtures, not real accounts or inference.

| Component | Hyprland | GNOME | KDE Plasma |
| --- | --- | --- | --- |
| Distribution | Arch Linux rolling | Ubuntu 24.04.5 LTS | Arch Linux rolling |
| Kernel | 7.2.7-arch1-1 | 6.8.0-142-generic | 7.2.7-arch1-1 |
| Compositor | Hyprland 0.56.2-3, Aquamarine 0.15.1 | GNOME Shell 46.0, Mutter 46.2 | KWin and Plasma Workspace 6.7.5-1 |
| Desktop portal | 1.22.1-2, Hyprland backend 1.4.1-2 | 1.18.4, GNOME backend 46.2, RemoteDesktop v2 | 1.22.1-2, KDE backend 6.7.5-1 |
| Media | PipeWire 1.6.9, WirePlumber 0.5.17 | PipeWire 1.0.5, WirePlumber 0.4.17 | PipeWire 1.6.9, WirePlumber 0.5.17 |
| Renderer | Mesa 26.2.3, llvmpipe | Mesa 25.2.8, llvmpipe | Mesa 26.2.3, llvmpipe |
| Follow-up output | 1280 × 720 at scale 1 | 1280 × 800 at scale 1 | 1280 × 800 at scale 1 |

## Repeat the checks

Follow the [lab instructions](../../tools/lab/README.md) to provision disposable
guests, then switch to restricted networking. Install and pair the Android debug
app on a dedicated emulator. Do not use an existing installation, desktop or
phone. Accept the actual GNOME or Plasma portal dialog in the guest; check denial
separately. Record initial control, watch, input, disconnect, reconnect, locking,
and explicit desktop disable and re-enable. Verify that a reconnect does not
restore control automatically. Use synthetic text and files, and keep enrollment
offers, codes and keys out of shared test output.

For geometry, change the output size or scale while the same phone watch remains
open. Use the compositor's tools to confirm the new physical and logical sizes,
and independently check that a phone click reaches the intended point in the
guest. Reopening sharing is a recovery check, not proof the old stream survived.
For lock checks, confirm the actual guest lock and verify that the phone hides the
picture, withdraws control and stops sending input. A timeout alone does not prove
that lock detection worked. Use a normal GDM Wayland session for GNOME; standalone
headless Shell lacked a screen shield and a usable keyboard seat. For Plasma,
the tested configuration used KWin's DRM backend on virtio rather than the virtual
backend. Hyprland needs an action-capable notification service for local Stop.

For a phone Stop pass, start with active agent input, record the lease revocation
and receipt separately, and check that late requests are refused and that the guest
receives no input after the receipt. For watch timing, count only distinct frames
acknowledged after a canvas draw. Use one clock for each elapsed measurement;
do not subtract a guest timestamp from a phone timestamp. Stop only the guests,
emulator, server and forwards dedicated to the test when finished.

## Original desktop results

The initial tests found that **Enable control** was unavailable after pairing
on all three desktops until a diagnostic initialization step. Subsequent input
checks in that setup did not make initial control a pass. Hyprland and Plasma
could type the Unicode sample directly in the original tests; GNOME silently
dropped unsupported characters. On all three paths, resize or rescale broke
usable input coordinates. GNOME also lost its capture source. Hyprland locked,
but control stopped only through stale-picture expiry, so immediate lock
protection was unverified. A Plasma lock check failed: control remained active
and reached the locked session. GNOME lock was unrun in the headless session.
These were historical failures, not passes for the original build.

Pairing, watch, held-input cleanup and reconnect passed on all three desktops.
The held-input intervals included polling and are upper bounds, not transport
outage latencies. GNOME and Plasma portal consent, restart restore and desktop
disable and re-enable passed. Scripted computer use and phone Stop passed the
original checks; the follow-ups applied stricter active-input and receipt checks.

The original host-built companion required glibc 2.43 and did not start on Ubuntu
24.04's glibc 2.39. Building in the Ubuntu guest allowed the desktop checks to
run. A later archive built on Ubuntu ran on both Ubuntu and Arch; the companion
required glibc 2.39 and the computer-use bridge required 2.34. These early archives
are not the final release artifacts.

## Follow-up with control and portability fixes

Initial control became usable without a diagnostic command on all three paths.
Hyprland passed direct Unicode typing and a live resize from 1280 × 720 to
1600 × 1200 at 1.25 scale with correct coordinates. Plasma passed live resize to
1920 × 1080 at 1.25 scale, with the same watch and correct coordinates. It refused
the entire unsupported text batch, then delivered it after explicit **Paste
instead**. Hyprland and Plasma both passed lock and held-input cleanup checks;
Hyprland's local Stop button also revoked control. Plasma was checked at the
original size and at 1.25 scale. Single observations are not latency bounds.

On the headless GNOME session, unsupported text was refused in full, but paste
was not confirmed and correct coordinates after rescaling were still unqualified.
GNOME reported source loss and **Reopen sharing** opened a new stream using saved
consent. Lock and the held-input disconnect check remained unrun in that setup.
The scripted fixtures did not yet qualify computer-use delegation on any desktop;
readiness checks were not bypassed. A workspace test run passed with two existing
ignores, but a repeated terminal integration test failed under CPU load. That
stress run is not counted as passing.

The simulator's [locked-desktop and text plan](../../client/scripts/plans/locked-desktop-text.json)
passed 15 cases, including locked and offline views, refusal and explicit paste,
and narrow, wide and enlarged-text layouts. Simulator results qualify phone UI
behavior, not native desktop input.

## Final follow-up

GNOME moved to a normal GDM Wayland session with keyboard and pointer devices.
It then passed ASCII typing, click, chord and scroll, as well as whole-text
refusal followed by explicit Unicode paste. After rescaling, **Reopen sharing**
restored watch and a click landed within one logical pixel of the intended center.
**Continuous capture across the resize failed**: Mutter 46 removed the original
stream. Reopening is explicit and may show the portal permission dialog again.

| Check | Hyprland | GNOME | KDE Plasma |
| --- | --- | --- | --- |
| Initial UI control and watch | Pass | Pass | Pass |
| Lock while controlling | Pass; picture hidden, control revoked, no input | Pass; native lock confirmed, no input | Pass; original and scaled outputs checked, no input |
| Held input and reconnect | Pass; held Shift and mouse button released | Pass; held Shift and mouse button released | Pass; held Shift and mouse button released |
| Desktop disable and re-enable | Pass | Pass; fresh consent, then live watch | Pass; fresh consent, then live watch |
| Scripted computer use and Stop | Pass | Pass | Pass |

On GNOME, restarting Øphio with saved consent restored watch without another
dialog in the tested setup. If sharing ended at lock, explicit desktop enable
restored it. A private handoff also passed: the agent paused and no unintended
access was reported. Five repeated watch-open cycles after a capture cleanup
fix completed in the same process. The simulator's
[compact safety status plan](../../client/scripts/plans/compact-safety-status.json)
passed 17 cases covering Stop, locked, paused, offline, ended sharing, revoked
access, unknown input, removed targets and enlarged text.

| Route | Watch frames per second | First frame (ms) | Phone Stop to revoked control (ms) | Phone Stop to receipt (ms) |
| --- | ---: | ---: | ---: | ---: |
| Hyprland | 7.66 | 767.0 | 453.8 | 946.6 |
| GNOME | 11.45 | 72.4 | 74.1 | 345.8 |
| KDE Plasma | 11.64 | 55.8 | 57.0 | 220.4 |

Each watch sample ran for about 31 seconds on a software renderer. The Stop
numbers are one qualifying active-input observation per desktop; five deliberate
late requests were refused on each, and there was no guest input after the
receipt. Attempts where control was already paused or expired did not count.

## Release archive, new user

An earlier archive was installed, used and uninstalled on each desktop from a
fresh account following only the archive's install guide. The follow-up archive
was rechecked on GNOME only. These were pre-release packages, not published files.

- **Hyprland:** On the tested Arch login, the installer explained how to put
  `~/.local/bin` on PATH. There was no `graphical-session.target`; adding
  `exec-once = ophio run` as documented gave the app access to the graphical
  session. With mako running, input and computer use became ready. Pairing,
  Library and project setup, a scripted task, watch, revoke and re-pair passed.
  The original uninstall had a service error and left empty folders and a lock;
  fixes were tested separately, not rerun on Hyprland.
- **KDE Plasma:** The same PATH remedy worked. The service started with the
  graphical session. Denying portal consent left capture unavailable; approving
  it made capture, input and computer use ready. Pairing, tasks, watch, revoke
  and re-pair passed. The initial uninstall left empty folders and a lock. The
  portal's own consent record belongs to the desktop, not to Øphio.
- **GNOME:** Logging in again put `~/.local/bin` on PATH. The guide's networking
  steps were needed for pairing when Øphio listened only on loopback. The Linux
  loader reported a missing PipeWire library before Øphio could start; the guide
  names Ubuntu's `libpipewire-0.3-0t64` package. Reinstalling the user service from
  the graphical login fixed a service first installed without desktop access.
  Pairing, scripted task completion, stopping an interrupted turn, watch, revoke
  and re-pair passed. In the recheck, status also correctly explained that Øphio
  was not yet running, locking worked from the service, and uninstall left no
  Øphio home-directory paths. The empty owner lock in the per-login runtime
  directory stays until logout.

## Repeated Stop samples, release archive

A separate Hyprland check used the archive's companion in a delegated systemd
user scope, as the installed service runs. All 21 samples passed the active-input
and receipt checks. Tap to revoked control was 30.7 ms minimum, 41.3 ms median,
134.7 ms at the 90th percentile and 638.9 ms maximum. Tap to receipt was
163.5 ms minimum, 230.0 ms median, 277.8 ms at the 90th percentile and 980.8 ms
maximum. An earlier run without delegation could not confirm that child
processes had stopped and did not pass. These are samples from a single virtual
machine, not a promised latency bound.

## Public beta candidate, new user (2026-10-26)

This pre-release 0.1.0 check used a fresh Ubuntu 24.04.5 GNOME Wayland account,
glibc 2.39, bubblewrap 0.9.0 and the bundled release-signed Android app on an
Android 15 x86_64 emulator with ARM translation. The app was tested against the
installed archive under restricted networking. A fixture stood in for Claude
Code. These checks are not for the final published files.

- Setup, graphical consent, pinned pairing, approval, alerts and Stop passed.
  A computer update to a test-only newer version and rollback kept the pairing
  and history. The phone itself did not update to a newer signed app in this run.
- On stock Ubuntu, the AppArmor restriction on bubblewrap left limited chats
  read-only and offline. Using the profile described in the install guide let
  the intended chat modes run. Follow-up tests passed Stop and a second message,
  normal continuation, and withdrawal of a held message. The first test builds
  had failed to start some limited chats or to continue after Stop.
- Revoke disconnected the phone. The initial uninstall left report records and
  the reinstall skipped welcome setup; the follow-up uninstall and reinstall
  passed, kept personal folders and automatically started setup again. The lab's
  keyring stayed locked, so keyring cleanup was not verified.

This pass did not qualify physical Android hardware, TalkBack, real model
inference, another desktop, or the phone's in-app update mechanism.

## Instructions and skills in limited chats (2026-11-09)

Limited chats can use the person's instructions and skills read-only; see
[agent files](../agent-files.md#in-a-limited-chat). Live sandbox tests on Arch
Linux with bubblewrap 0.13.1 and a throwaway home checked that shared files and
skills could be read but not edited, moved or removed, and that unrelated agent
configuration and disabled files were not shared. Skills marked as changing
files were listed only for chats allowed to change files. The checks also
covered changes to the skill list between turns. The macOS sandbox checks
covered read-only sharing and hiding under Seatbelt.

Separate tests with Claude Code 2.1.322 and Codex 0.167.0 verified that both agents
saw the expected global and project instructions and skills. These were sandbox
tests, not limited chats through the installed application and phone.

## 0.3.0 release-file checks

The final Linux archive and release-key-signed Android app were checked on
2026-11-18. The computer was a disposable Ubuntu 24.04.5 virtual machine with
glibc 2.39, GNOME Wayland, eight virtual CPUs and 6 GiB of memory. Installation
used an ordinary user without administrator rights. The Android 15 emulator
ran the ARM64 app through ARM translation. There was no physical phone, real
provider sign-in or paid inference. Synthetic agents replied through the
installed application; their output was not injected into its saved history.

The Linux archive is 48,786,907 bytes, with SHA-256:

```text
a7b6c0914a9a1ff37dee159f2ec01d58a63b0b4224ce5236b26dd0f244edf641
```

The Android app is 32,116,850 bytes, with SHA-256:

```text
4a6c3adce72fb8033b2996be8c3be1e1ee829be7446812963c39a298c4583fb2
```

### Passed on these files

- Fresh installation, interactive setup, user background service, compared-code
  pairing, a project and synthetic reply, and pairing/history after restart.
- Updating the computer from published 0.2.0, keeping managed-agent files and
  current/previous selections unchanged. Choosing **Don't check** kept them.
- Updating the 0.2.0 phone through its real **Update now** offer and Android's
  installer. One retry after granting installation permission was needed. The
  installed app matched the release checksum and kept its pairing/history.
- Computer rollback to 0.2.0 and re-upgrade. Chat replies and completed Tasks
  worked with the old phone/new computer and with the new phone/old computer.
  The [upgrade guide](../upgrading.md#going-back-to-020) records the older
  version's agent-update and previous-selection limits.
- Read-only enforcement, refusing and then allowing file changes, and keeping
  an unrelated project's permissions separate.
- Matching attachment bytes through Android's picker, agent switching and
  reconnect; cancelling a selection and clearly rejecting an oversized file.
- Chat agent switching, a queued next-agent choice surviving reopen, one writer
  per project, and independent projects running concurrently. **Stop** paused
  Next up; resuming and reviewing the queued Task started it once.
- Partial replies retained after computer restart with a truthful **Cut off**
  result and successful continuation. Reopening only the phone kept the same
  running reply. A saved draft and next-agent choice survived reopen.
- Replies with notifications denied, no system notification for an on-screen
  chat, and notification taps from another screen or the background opening
  the right conversation. A locked-screen notification record was observed;
  tapping it from the lock screen was not tested.
- Explicit managed-agent updates failing during a restricted-network metadata
  lookup, including a broken version probe and one retry after restart, without
  losing current/previous programs or leaving download staging. Synthetic saved
  newer-version metadata enabled the real update buttons. This was not an
  installed-package download, extraction or activation failure test.
- Reminder timing, tap routing and no immediate repeat after restart, using
  synthetic saved version/age metadata. Young and recently used reminder budgets
  suppressed notices. This did not qualify a real external feed.

Separate frozen-source tests passed: 27 unit tests and one integration test for
agent updates, including deeper failed-download/activation retention cases.
They are source-test results, not installed-package download evidence.

### Partial and unqualified checks

The final app passed partial foldable-emulator checks: actual open/half/closed
postures, two projects and drafts, both close-side actions, restart retention,
native keyboard/Back and large text in landscape. Not every screen, scroll,
focus or text-selection case was covered. The tablet emulator crashed twice in
its renderer, including one retry; its full two-pane and lifecycle checks did
not finish. No app crash was established by those emulator failures.

No physical phone/tablet/foldable, real provider conversation, audible sound,
vibration, Do Not Disturb or battery-managed delivery was qualified. The full
selected-settings, logical reply-sound, locked-screen tap, attention dismissal,
transport-reconnection and focus/selection matrices remain incomplete. A Task
cannot switch agents in this version; Chat can.

This run did not repeat the compositor capture/input checks above, hardware GPU
checks, or a real project's approved checks passing and failing after a Task.
Those earlier desktop results and source tests are not passes for these final
release files. The application's daily release check was not tested against a
newly published release. Windows and Mac have
[separate results](windows-macos.md).

## Remaining limits and release status

The historical tests do not qualify X11, arbitrary Linux distributions,
physical GPU capture or real model inference. Under GNOME 46, a logical-size
change can end the active stream; explicitly reopening sharing is the tested
recovery. GNOME and Plasma refuse text that cannot be typed with the available
keyboard layouts rather than sending part of it. The explicit paste choice
passed in the normal sessions. None of these historical desktop passes replaces
qualification on the exact files of a later release.
