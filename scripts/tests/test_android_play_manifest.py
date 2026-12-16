# SPDX-License-Identifier: Apache-2.0
"""Exercise the same merged-manifest check used after bundletool's AAB dump."""
from __future__ import annotations

from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from package_android import check_play_manifest
from release_common import ReleaseError


PLAY_MANIFEST = """\
<manifest xmlns:android="http://schemas.android.com/apk/res/android"
    package="app.ophio" android:versionCode="3000" android:versionName="0.3.0">
    <uses-sdk android:minSdkVersion="29" android:targetSdkVersion="37"/>
    <uses-permission android:name="android.permission.REQUEST_IGNORE_BATTERY_OPTIMIZATIONS"/>
    <application android:label="Øphio"/>
</manifest>
"""


class PlayManifestTests(unittest.TestCase):
    def check(self, manifest=PLAY_MANIFEST):
        check_play_manifest(manifest, "app.ophio", "0.3.0", 3000)

    def test_play_manifest_passes_without_either_installer_permission(self):
        self.check()

    def test_rejects_each_installer_permission_even_in_sdk_bound_declaration(self):
        for tag in ("uses-permission", "uses-permission-sdk-23"):
            for permission in ("REQUEST_INSTALL_PACKAGES", "UPDATE_PACKAGES_WITHOUT_USER_ACTION"):
                with self.subTest(tag=tag, permission=permission):
                    entry = f'<{tag} android:name="android.permission.{permission}"/>'
                    with self.assertRaisesRegex(ReleaseError, permission):
                        self.check(PLAY_MANIFEST.replace("</manifest>", entry + "</manifest>"))

    def test_retains_battery_permission(self):
        with self.assertRaisesRegex(ReleaseError, "battery optimization permission"):
            self.check(PLAY_MANIFEST.replace("REQUEST_IGNORE_BATTERY_OPTIMIZATIONS", "INTERNET"))

    def test_checks_identity_version_and_target_sdk(self):
        for expected, edited in (("app.ophio", "app.example"), ("3000", "1"),
                                 ("0.3.0", "0.3.1"), ('"37"', '"36"')):
            with self.subTest(expected=expected):
                with self.assertRaises(ReleaseError):
                    self.check(PLAY_MANIFEST.replace(expected, edited))
