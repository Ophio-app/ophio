#!/bin/bash
# SPDX-License-Identifier: Apache-2.0
# The private preview's downloads, and how it stays through a lost connection
# and stray taps, checked in a simulator of its own against a local page. On an
# Apple silicon Mac, after the first Tauri simulator build:
# bash Tests/check-preview-downloads.sh /path/to/tauri-api/Sources/Tauri /path/to/swift-rs/src-swift
# SHOTS=dir keeps screenshots; PREVIEW_DARK=1 uses the dark theme;
# PREVIEW_TEXT=size sets the phone's text size; PREVIEW_HOLD=seconds also
# leaves a question waiting that long.
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
tmp=$(mktemp -d)
cleanup() {
  if [[ -n ${server:-} ]]; then kill "$server" || true; fi
  if [[ -n ${device:-} ]]; then
    xcrun simctl shutdown "$device" || true
    xcrun simctl delete "$device"
  fi
  rm -rf "$tmp"
}
trap cleanup EXIT

compile() {
  xcrun --sdk iphonesimulator swiftc -swift-version 5 -target arm64-apple-ios16-simulator -I "$tmp" "$@"
}
library() {
  compile -emit-module -emit-module-path "$tmp/$1.swiftmodule" -emit-library -static \
    -o "$tmp/lib$1.a" -module-name "$@"
}
library SwiftRs "$2"/lib.swift
library Tauri "$1"/*.swift "$1"/Plugin/*.swift
app="$tmp/PreviewChecks.app"
mkdir "$app"
compile -L "$tmp" -lTauri -lSwiftRs "$root"/Sources/*.swift "$root"/Tests/PreviewDownloadChecks.swift \
  -o "$app/PreviewChecks"
plist() { plutil -insert "$@" "$app/Info.plist"; }
plutil -create xml1 "$app/Info.plist"
plist CFBundleIdentifier -string app.ophio.preview-checks
plist CFBundleExecutable -string PreviewChecks
plist CFBundleName -string PreviewChecks
plist CFBundleVersion -string 1
plist CFBundlePackageType -string APPL
plist UILaunchScreen -dictionary
plist UIApplicationSceneManifest -dictionary
plist NSAppTransportSecurity -json '{"NSAllowsLocalNetworking":true}'

python3 "$root/Tests/preview_server.py" >"$tmp/server" 2>"$tmp/refusals" &
server=$!
until [[ -s "$tmp/server" ]]; do sleep 0.1; done
read -r port sha <"$tmp/server"

device=$(xcrun simctl create PreviewChecks "${IPHONE_TYPE:-com.apple.CoreSimulator.SimDeviceType.iPhone-17}" ${IOS_RUNTIME:+"$IOS_RUNTIME"})
xcrun simctl boot "$device"
xcrun simctl bootstatus "$device" -b >/dev/null
# A simulator just started keeps the Mac too busy for the checks' timing.
for _ in {1..60}; do
  if (($(sysctl -n vm.loadavg | awk '{ print int($2) }') < 20)); then break; fi
  sleep 5
done
if [[ -n ${PREVIEW_TEXT:-} ]]; then xcrun simctl ui "$device" content_size "$PREVIEW_TEXT"; fi
xcrun simctl install "$device" "$app"
export SIMCTL_CHILD_PREVIEW_PORT=$port SIMCTL_CHILD_PREVIEW_SHA=$sha
export SIMCTL_CHILD_PREVIEW_DARK=${PREVIEW_DARK:-0} SIMCTL_CHILD_PREVIEW_HOLD=${PREVIEW_HOLD:-}
xcrun simctl launch --console-pty "$device" app.ophio.preview-checks 2>&1 | while IFS= read -r line; do
  line=${line%$'\r'}
  echo "$line"
  if [[ $line == SHOT\ * && -n ${SHOTS:-} ]]; then
    xcrun simctl io "$device" screenshot "$SHOTS/${line#SHOT }.png" 2>/dev/null
  fi
done | tee "$tmp/result" || true
cat "$tmp/refusals"
grep -Fq 'Preview download checks passed' "$tmp/result"
