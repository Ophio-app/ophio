#!/bin/bash
# SPDX-License-Identifier: Apache-2.0
# On an Apple silicon Mac, after the first Tauri simulator build:
# bash Tests/check-live.sh /path/to/tauri-api/Sources/Tauri /path/to/swift-rs/src-swift
# The input directories are cached dependencies, not installs. No developer
# account, companion, physical device, real media or network is required.
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
tmp=$(mktemp -d)
cleanup() {
  if [[ -n ${device:-} ]]; then
    xcrun simctl shutdown "$device" || true
    xcrun simctl delete "$device"
  fi
  rm -rf "$tmp"
}
trap cleanup EXIT
swiftc "$root"/Sources/LiveBuffers.swift "$root"/Tests/LiveMediaChecks.swift -o "$tmp/checks"
"$tmp/checks"

compile() {
  xcrun --sdk iphonesimulator swiftc -swift-version 5 -target arm64-apple-ios16-simulator -I "$tmp" "$@"
}
library() {
  compile -emit-module -emit-module-path "$tmp/$1.swiftmodule" -emit-library -static \
    -o "$tmp/lib$1.a" -module-name "$@"
}
library SwiftRs "$2"/lib.swift
library Tauri "$1"/*.swift "$1"/Plugin/*.swift
app="$tmp/LiveChecks.app"
mkdir "$app"
compile -L "$tmp" -lTauri -lSwiftRs "$root"/Sources/*.swift "$root"/Tests/LivePluginChecks.swift -o "$app/LiveChecks"
plutil -create xml1 "$app/Info.plist"
plutil -insert CFBundleIdentifier -string app.ophio.live-checks "$app/Info.plist"
plutil -insert CFBundleExecutable -string LiveChecks "$app/Info.plist"
plutil -insert CFBundleName -string LiveChecks "$app/Info.plist"
plutil -insert CFBundleVersion -string 1 "$app/Info.plist"
plutil -insert CFBundlePackageType -string APPL "$app/Info.plist"
plutil -insert UILaunchScreen -dictionary "$app/Info.plist"
plutil -insert UIApplicationSceneManifest -dictionary "$app/Info.plist"

device=$(xcrun simctl create LiveChecks "${IPHONE_TYPE:-com.apple.CoreSimulator.SimDeviceType.iPhone-17}" ${IOS_RUNTIME:+"$IOS_RUNTIME"})
xcrun simctl boot "$device"
xcrun simctl bootstatus "$device" -b >/dev/null
xcrun simctl install "$device" "$app"
xcrun simctl launch --console "$device" app.ophio.live-checks | tee "$tmp/result"
grep -Fq 'Live plugin integration passed' "$tmp/result"
