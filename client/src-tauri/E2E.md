# The Android app against Øphio on the computer

This check uses a packaged x86_64 debug APK and a disposable Android Virtual
Device (AVD). It exercises the native pinned connection and real app against a
loopback-only companion. The agents and Tailscale are fixtures; no real account,
model inference, desktop capture or desktop control is involved.

## Set up an isolated run

1. Follow [BUILDING.md](../../BUILDING.md) to set up Rust, Node, the Android SDK
   and JDK, and install the client dependencies. Use a disposable checkout for
   generated files. Create a disposable x86_64 AVD with Android 15 (API 35).
2. Run a dedicated, local Android Debug Bridge (ADB) server. The emulator helpers
   require `ADB_SERVER_SOCKET=tcp:5038`; do not use the default server, attach
   a physical device, or use an emulator that belongs to another test. Pick a
   free even console port for the emulator and free loopback ports for Øphio
   and WebView DevTools. The examples below use the helpers' interface defaults;
   for a separate run, set all three values explicitly and keep them consistent
   in each shell.
3. From the repository root, build the companion and app, then start the
   emulator. Set `TEST_AVD` to the name you chose when you created it.

```bash
repo=$(pwd -P)
: "${TEST_AVD:?Set TEST_AVD to a disposable x86_64 Android AVD}"
export ADB_SERVER_SOCKET=tcp:5038 ANDROID_ADB_SERVER_PORT=5038
console_port=${TEST_EMULATOR_PORT:-5562}
export ANDROID_SERIAL="emulator-$console_port"
export OPHIO_PORT=${OPHIO_PORT:-47112} OPHIO_DEVTOOLS_PORT=${OPHIO_DEVTOOLS_PORT:-9226}
export CARGO_TARGET_DIR="$repo/target"
mkdir -p target/e2e-evidence
adb start-server
cargo build -p companion -p computer-mcp
(cd client && CARGO_TARGET_DIR="$repo/client/src-tauri/target" \
  npm run tauri android build -- --debug --apk --target x86_64)
emulator -avd "$TEST_AVD" -read-only -port "$console_port" -no-window -no-audio \
  -no-boot-anim -gpu swiftshader_indirect -no-snapshot -no-metrics \
  > target/e2e-evidence/emulator.log 2>&1 &
```

Wait for the emulator to boot. Check that the selected serial is the disposable
AVD you just started before installing or changing anything on it. If you are
using `tools/review/connected.sh up` instead of the steps below, set
`OPHIO_REVIEW_AVD` to your disposable AVD before starting it. The wrapper
clears the inherited environment, uses private fixture HOME and XDG directories,
disables desktop access, and requires fixture Claude, Codex and Tailscale
executables. The emulator reaches the loopback-only companion at `10.0.2.2`.

```bash
W="$repo/client/src-tauri/tools/emulator/isolated-companion.sh"
"$W" setup
"$W" /bin/sh -c 'command -v claude; command -v codex; command -v tailscale'
# Verify that the three executables are from the fixture before proceeding.
"$W" "$repo/target/debug/ophio" roots add \
  "$repo/target/phone-e2e/notes" --label Notes --writable
"$W" start
adb -s "$ANDROID_SERIAL" uninstall app.ophio  # Omit only if it is not installed.
adb -s "$ANDROID_SERIAL" install \
  client/src-tauri/gen/android/app/build/outputs/apk/universal/debug/app-universal-debug.apk
adb -s "$ANDROID_SERIAL" shell am start -n app.ophio/.MainActivity
phone_pid=$(adb -s "$ANDROID_SERIAL" shell pidof app.ophio | tr -d '\r')
adb -s "$ANDROID_SERIAL" forward "tcp:$OPHIO_DEVTOOLS_PORT" \
  "localabstract:webview_devtools_remote_$phone_pid"
umask 077
"$W" "$repo/target/debug/ophio" pair \
  > target/phone-e2e/pair.txt 2> target/phone-e2e/pair-status.txt </dev/null &
(cd client && node src-tauri/tools/emulator/real-companion.mjs pair)
```

`pair` waits for enrollment. It writes the code shown on the phone to
`target/phone-e2e/pair-code.txt`. In a second shell, compare that code with
what the computer shows at the end of `target/phone-e2e/pair.txt`, without
printing or sharing the offer. Use the same fixture and settings to run
`"$W" "$repo/target/debug/ophio" pair confirm <code>`, replacing `<code>` with
the matching code. Do not print the pairing offer or copy it, the code or
keys into test output you share.

## Run the checks

From `client`, run these steps in order and stop on failure. The screen-lock
check uses a disposable test PIN shared with `lock-links.mjs`. Never use it
on a real device or a personal emulator.

```bash
cd "$repo/client"
for step in work stream data library-ui share permission background question \
  closed-lifecycle image-share notification stop-continue device-grants library-uncertain \
  terminal-ui readiness library-retained transfer-quota upload-resume \
  download-cancel large-text lock-links revoke; do
  if [ "$step" = lock-links ]; then
    adb -s "$ANDROID_SERIAL" shell locksettings set-pin 842615 || break
    rc=0
    node src-tauri/tools/emulator/lock-links.mjs || rc=$?
    adb -s "$ANDROID_SERIAL" shell locksettings clear --old 842615 || break
    [ "$rc" = 0 ] || break
  else
    node src-tauri/tools/emulator/real-companion.mjs "$step" || break
  fi
done
```

Pairing declines the first-run alerts offer so `permission` starts with fresh
permission state. `background` enables alerts from Settings, and `question`
answers from Android's notification while the app is closed. `closed-lifecycle`
restarts the emulator and reinstalls the APK; a comma-separated case list after
that step runs a subset. `image-share` uses Android's native share chooser.

`work` and `stop-continue` check approval, Stop, receipts and continuation.
`device-grants` checks refusals after removing app permissions, then restores
management from the isolated owner command. `library-uncertain` pauses only
its recorded companion process and resumes it in cleanup. `library-retained`
checks that a competing computer write can be recovered from **Needs checking**.
The transfer checks cover quota, resume after a connection drop and cancellation.
`large-text` uses Android's 2.0 font scale, checks that controls can actually be
tapped, and restores the default scale in cleanup. `lock-links` checks that a
pending approval stays pending through warm and cold links, with a preview only
after unlock and navigation only after tapping **Open item**.

DevTools connects only to the packaged WebView via this emulator's ADB forward.
The checks use app handlers or touches where relevant; task creation, snapshots,
terminal attach and bulk transfer checks also call the app's session directly.
This is not a manual-tap test for every action.

Afterwards, remove only this emulator's DevTools forward, stop only the test
emulator, and stop only the process in `target/phone-e2e/companion.pid` after
verifying that it is this checkout's `target/debug/ophio run`. Do not use a
broad process-name kill. Keep generated output, fixture state and debug builds
out of source control.

## Historical compatibility results

In the Android 15 emulator, the debug app paired from a clean install and passed
streaming, approvals, Stop and Continue, terminal input (including arrow keys),
file transfers with matching checksums, Library edits and conflict recovery,
Android text and image sharing, device permission refusals, reconnect and revoke.
At 2.0 font scale, eight screens passed the reachability and horizontal overflow
checks, and a touch answered an approval. This did not cover every sheet or
state. Warm and cold links both honored the app lock.

Closed-app alerts worked under forced Doze with battery use **Unrestricted**,
and appeared after networking returned. With battery use limited, Android
stopped the closed-app watcher; reopening recovered the pending approval.
Replying to notifications using both a choice and typed text passed on API 35.
The Android pre-12 reply path was not run. The original restart/update check
observed old alerts reappearing; the current expectation that those old alerts
stay dismissed has not been rerun on the emulator.

TalkBack swipe navigation and approval by double tap were checked by following
the focus ring and accessible names. There was no audio check. Touch exploration
did not reach WebView content and remains unverified. These results do not
qualify physical Android devices, other Android versions, prolonged battery use,
dark mode, landscape, a live desktop or real agents for the current release.
