# Android device bridge

Internal Tauri plugin for Android Keystore, microphone capture, share intake,
Downloads, local notifications, an optional foreground service, and shell insets.
Kotlin commands are callable from Rust only. The packaged WebView receives the
narrow root commands defined in the app's capability file; it cannot create,
unwrap, or sign with keys directly.

The QR scanner uses Camera2 and the Apache-2.0 ZXing decoder locally. Camera
frames and live dictation samples remain in memory. Neither uses a cloud service.
Video feedback stores temporary media as described below.

Run `KeyChecks` from the library's Android test APK to exercise the real Keystore.
It checks non-exportability, wrapping, tamper rejection, and deletion without
exposing key bytes or using a signed-in account. `-e downloads true` runs only
the Downloads recovery checks instead: fixture files in the test app's own
Downloads rows, checking that a restart keeps finished downloads and removes only
unfinished ones. `-e shares true` runs only the share inbox recovery checks:
fixture files in the test app's own share directory, as a process killed while
copying, publishing or acknowledging a share leaves them, checking that a
restart publishes whole records, frees the rest of the quota, and leaves
committed shares and imports still running alone. Two concurrent-instance checks
pause recovery after its record snapshot, then let a new or already active import
continue, checking that its published bytes survive cleanup and another restart.
Recovery and record publication share a process-wide lock; copying bytes from
the sharing app does not hold that lock.
Recovery stops before sweeping bytes if a metadata scan or staged-record rename
fails. Fault-injection checks verify that complete shares survive these failures
and that a later restart publishes staged shares and reclaims orphaned bytes.

`previewShow` keeps its dialog open after each capture and resolves on dismissal
with `{ pictures: [{ id, size, width, height, capturedAt }, ...] }`. Rust forwards
this JSON value unchanged; the TypeScript bridge also accepts the older single
descriptor or null result. `capturedAt` is the capture's Unix time in milliseconds,
saved alongside its original computer, preview and task binding. Recovery accepts
older metadata without this timestamp and labels the capture time as unrecorded.
PNG and metadata files remain pending until the app has durably saved each draft
and calls `previewPictureAck`; closing the dialog never acknowledges a picture.

## Android video feedback

The packaged Android interface can ask for a recording of its own window. A
private preview can offer the same choice in its native toolbar when the app
has a destination for the result. The hosted page gets no access to the
recorder or its files. Both entry points require a choice in a native prompt.
The microphone is optional; refusing permission offers silent recording. A
retake opens the native prompt again, never the microphone automatically.

The timer and Stop button sit in a separate, non-focusable panel, not in the
video. Tap the timer to move it. Recording stops at five minutes, when the
window closes, loses focus, the activity pauses or locks, or when a recording
with voice loses audio focus. Neither a return to the app nor a new window
restarts it. `feedbackStop` applies only to the app window. A preview closes
with `recording` or `recordingError` alongside its existing pictures and
answers; cancelling its prompt leaves the preview open.

The app's private cache holds the MP4, optional mono 16 kHz WAV and at most
24 timestamped JPEGs per take. Up to four unfinished reviews can be retained.
The result contains sizes, dimensions, timestamps, a lowercase SHA-256 of the
finished video and a random handle, never file paths or the media itself.
`feedbackPlay` uses Android's local player. `feedbackRead` takes a video,
voice or frame selector and returns at most 256 KiB. Discarding a take removes
all its files. Handles expire on screen replacement or process exit; the next
startup clears any files left after a process death. Unlike pending preview
pictures, recordings are not durable drafts.

## Problem report diagnostics

The web entry point is `client/src/platform/reportNative.ts`. Its four functions
take pending crashes, watch screenshots, capture the app's view, and ask whether
screenshot detection is available. Browser, simulator, and desktop builds return
empty results. These operations do not send anything to a computer or an intake.

The Rust shell exposes `take_native_crashes`, `screenshot_supported`,
`start_screenshot_watch`, `stop_screenshot_watch`, and `capture_own_view`.
They call the Kotlin commands `takeNativeCrashes`, `screenshotSupported`,
`startScreenshotWatch`, `stopScreenshotWatch`, and `captureOwnView`. Screenshot
events use a separate channel with `{ type: "screenshot" }`; they do not replace
the app's lifecycle channel. Multiple web subscribers share one watch.

Android screenshot detection needs API 34 and the normal `DETECT_SCREEN_CAPTURE`
permission. The callback follows the current activity, unregisters on pause and
destroy, and resumes only while requested and unlocked. Exit reasons need API 30;
normal exits, package changes, permission changes, and nonfatal signals are left
out. Low memory, freezer, dependency and excessive resource exits count only at
foreground or visible process importance. Foreground-service and unknown importance
do not establish visibility. Android can close backgrounded apps for these reasons,
and reopening the app later must not offer to report a crash. `-e exits true`
runs only these exit checks from `KeyChecks`. A committed preference timestamp
prevents returning old failures again.
out. A committed preference timestamp prevents returning old failures again.
Android supplies no historical app version, so exit records use the installed
version at collection. Descriptions are scrubbed and never include a trace.

Own-view capture works at the app's minimum API 29. It copies the activity's
window, falling back to drawing its own root view when the protected surface
refuses a copy. It never reads the display or another app. JPEG quality and
dimensions decrease until the image fits 512 KiB before standard Base64 encoding.
A background or locked app returns no picture. Pictures stay in memory.

The shared Rust panic hook saves at most 16 pending records synchronously in the
app's private data directory, chains the previous hook, and clears records when
read. Messages use the protocol scrubber. Frames contain only repository-relative
Rust source locations, at most 40; builds without line information may have only
the panic location. The hook is installed on mobile targets, including iOS.
Taking crashes consumes them: the report composer should retain the returned
records in its draft even if the person dismisses the sheet.

### Kotlin compile without packaging

An isolated Gradle root can include only the two library modules. This avoids
building Rust, the web bundle, and the application. Prepare it from the repo root:

```bash
python3 - <<'PY'
import os, shutil
from pathlib import Path
root = Path.cwd()
out = Path(os.environ['CARGO_TARGET_DIR']) / 'report-kotlin-check'
out.mkdir(parents=True, exist_ok=True)
tauri = next((Path.home() / '.cargo/registry/src').glob('*/tauri-2.12.0/mobile/android'))
for name, source in [('device', root / 'client/src-tauri/plugins/device/android'), ('tauri-android', tauri)]:
    shutil.copytree(source, out / name, dirs_exist_ok=True, ignore=shutil.ignore_patterns('build', '.gradle'))
(out / 'settings.gradle').write_text('rootProject.name = "native-report-check"\ninclude ":tauri-plugin-device", ":tauri-android"\nproject(":tauri-plugin-device").projectDir = file("device")\n')
for name in ['build.gradle.kts', 'gradle.properties']:
    shutil.copyfile(root / 'client/src-tauri/gen/android' / name, out / name)
PY
# Source your build-scoped Android SDK/JDK environment, then:
client/src-tauri/gen/android/gradlew -p "$CARGO_TARGET_DIR/report-kotlin-check" \
  --offline --no-daemon --no-configuration-cache --max-workers=4 \
  :tauri-plugin-device:assembleDebugAndroidTest
```

This compiles the plugin and its instrumentation checks; it does not run them or
install anything. It creates only a local debug test APK, without release signing.

### iPhone diagnostics

Swift provides the same five command names and the same `screenshot` channel
event. Screenshot detection observes `UIApplication.userDidTakeScreenshotNotification`.
It emits only while the app is active, attached, and unlocked. Unsubscribe removes
the observer; plugin teardown removes all remaining observers. Own-view capture
uses `WKWebView.takeSnapshot`, then reduces JPEG quality and size to the same
512 KiB limit. No picture is written to disk.

MetricKit crash and hang diagnostics become `metric:crash` and `metric:hang`.
Only the diagnostic's app version, type, and payload reporting time are kept;
stacks, paths, and diagnostic text are never read. MetricKit's reporting time is
an aggregation boundary, not the exact time of a crash. A private atomic file
keeps at most 32 pending records and a timestamp with keys for the latest payload
period, so replaying past payloads and restarting do not return records twice.
Late payloads older than the saved timestamp are ignored. These APIs fit the
plugin's iOS 16 minimum; simulator builds return empty results. The Rust panic
hook is shared with Android and is enabled for iOS devices too.

This iPhone line needs the shared `protocol::reports` contract before the Rust
shell can compile, plus its generated `CrashRecord` and `ReportScreenshot`
TypeScript bindings before typechecking. The bridge deliberately uses those
shared types instead of a second wire definition.

Linux checks Swift syntax only. With the Swift 6.1.2 Ubuntu 24.04 toolchain
extracted under `$TMPDIR/swift-report-check`, the check is:

```bash
mkdir -p "$TMPDIR/swift-report-check/lib"
ln -sf /usr/lib/libncursesw.so.6 "$TMPDIR/swift-report-check/lib/libncurses.so.6"
LD_LIBRARY_PATH="$TMPDIR/swift-report-check/lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}" \
  "$TMPDIR/swift-report-check/swift-6.1.2-RELEASE-ubuntu24.04/usr/bin/swiftc" \
  -parse client/src-tauri/plugins/device/ios/Sources/{DevicePlugin,Reports}.swift
```

This is parse-checked only. An Apple SDK build and device checks remain necessary
for notification delivery, snapshot appearance, and MetricKit's delayed delivery.
