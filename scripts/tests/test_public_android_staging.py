# SPDX-License-Identifier: Apache-2.0
"""Android package and public staging checks, without Gradle or real keys."""
from __future__ import annotations

import os
from pathlib import Path
import shutil
import sys
import tempfile
import unittest
from unittest import mock
import zipfile

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import package_android
from release_common import ReleaseError
from tests.apk_fixture import STANDARD_WEB, add_phone_shell


class AndroidPackageIdentityTests(unittest.TestCase):
    def check_package(self, mode, package):
        environment = {} if mode is None else {"OPHIO_PERSONAL_SIGNING": mode}
        badging = f"package: name='{package}' versionCode='1' versionName='1.2.3'\nnative-code: 'arm64-v8a'\n"
        with (
            mock.patch.dict(os.environ, environment, clear=True),
            mock.patch.object(package_android.subprocess, "check_output", return_value=badging),
        ):
            return package_android.check_identity(Path("app.apk"), Path("tools"), environment, "1.2.3")

    def test_each_signing_setting_accepts_its_package(self):
        for mode, package in ((None, "app.ophio"), ("0", "app.ophio"), ("1", "app.ophio.dev")):
            with self.subTest(mode=mode):
                self.assertIn(f"name='{package}'", self.check_package(mode, package))

    def test_each_signing_setting_rejects_the_other_package(self):
        for mode, expected, found in (
            (None, "app.ophio", "app.ophio.dev"),
            ("0", "app.ophio", "app.ophio.dev"),
            ("1", "app.ophio.dev", "app.ophio"),
        ):
            with self.subTest(mode=mode), self.assertRaises(ReleaseError) as raised:
                self.check_package(mode, found)
            self.assertEqual(str(raised.exception), f"APK package must be {expected}; found {found}")


class PublicAndroidStagingTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name) / "source"
        self.root.mkdir()
        self.licences = self.root / "licences"
        self.licences.mkdir()
        for name in ("LICENSE", "NOTICE", "THIRD-PARTY-NOTICES.txt", "sbom.cdx.json", "license-report.json"):
            (self.licences / name).write_text("synthetic " + name, encoding="utf-8")
        self.apk = self.root / "unsigned.apk"
        self.aab = self.root / "unsigned.aab"
        with zipfile.ZipFile(self.apk, "w") as apk:
            add_phone_shell(apk)
        with zipfile.ZipFile(self.aab, "w") as bundle:
            add_phone_shell(bundle, bundle=True)
        self.paths = [(self.apk, "unsigned.apk"), (self.aab, "unsigned.aab")]
        self.dist = self.root / "dist"
        self.output = self.dist / "android-public-unsigned"
        patch = mock.patch.object(package_android, "ROOT", self.root)
        patch.start()
        self.addCleanup(patch.stop)

    def publish(self):
        package_android.publish_candidates(self.paths, self.licences, "UNSIGNED ONLY\n", web=STANDARD_WEB, public=True)

    def test_stale_personal_test_signed_apk_fails_before_public_build(self):
        personal = self.dist / "android"
        personal.mkdir(parents=True)
        (personal / "old-test-signed.apk").write_bytes(b"not public")
        with self.assertRaisesRegex(ReleaseError, "prior artifacts"):
            self.publish()
        with mock.patch.dict(os.environ, {"OPHIO_PUBLIC_RELEASE": "1"}), mock.patch.object(package_android, "identity") as identity:
            with self.assertRaisesRegex(ReleaseError, "prior artifacts"):
                package_android.main()
            identity.assert_not_called()
        self.assertFalse(self.output.exists())
        self.assertFalse((self.dist / "MANIFEST.txt").exists())
        self.assertEqual((personal / "old-test-signed.apk").read_bytes(), b"not public")

    def test_manifest_contains_only_new_unsigned_candidate(self):
        self.publish()
        manifest = (self.dist / "MANIFEST.txt").read_text(encoding="utf-8")
        self.assertIn("android-public-unsigned/unsigned.apk\t", manifest)
        self.assertIn("android-public-unsigned/unsigned.aab\t", manifest)
        self.assertNotIn("test-signed", manifest)
        self.assertEqual(self.apk.read_bytes(), (self.output / "unsigned.apk").read_bytes())
        self.assertEqual(sorted(path.name for path in self.dist.iterdir()), ["MANIFEST.txt", "android-public-unsigned"])

    def test_mismatched_staged_bytes_never_reach_the_public_directory(self):
        copy = shutil.copyfile

        def replace(source, destination):
            if source == self.apk:
                with zipfile.ZipFile(destination, "w") as apk:
                    add_phone_shell(apk, personal=True)
            else:
                copy(source, destination)

        with mock.patch.object(package_android.shutil, "copyfile", side_effect=replace):
            with self.assertRaisesRegex(ReleaseError, "Personal build content"):
                self.publish()
        self.assertFalse(self.output.exists())
        self.assertFalse((self.dist / "MANIFEST.txt").exists())

    def test_play_staging_publishes_only_bundle(self):
        with zipfile.ZipFile(self.aab, "w") as bundle:
            add_phone_shell(bundle, bundle=True, play=True)
        package_android.publish_candidates(
            [(self.aab, "play-unsigned.aab")], self.licences,
            "UNSIGNED ONLY\n", web=STANDARD_WEB, public=True, play=True,
        )
        manifest = (self.dist / "MANIFEST.txt").read_text(encoding="utf-8")
        self.assertIn("android-play-public-unsigned/play-unsigned.aab\t", manifest)
        self.assertNotIn(".apk", manifest)
        self.assertFalse(self.output.exists())

    def test_play_packaging_requires_public_mode(self):
        with mock.patch.dict(os.environ, {"OPHIO_PUBLIC_RELEASE": "0"}):
            with self.assertRaisesRegex(ReleaseError, "OPHIO_PUBLIC_RELEASE=1"):
                package_android.main(play=True)
        self.assertFalse(self.dist.exists())

    def test_symlinked_dist_and_output_are_rejected_without_external_writes(self):
        outside = self.root / "outside"
        outside.mkdir()
        self.dist.symlink_to(outside, target_is_directory=True)
        with self.assertRaisesRegex(ReleaseError, "symbolic link"):
            self.publish()
        with mock.patch.dict(os.environ, {"OPHIO_PUBLIC_RELEASE": "1"}), mock.patch.object(package_android, "identity") as identity:
            with self.assertRaisesRegex(ReleaseError, "symbolic link"):
                package_android.main()
            identity.assert_not_called()
        self.assertEqual(list(outside.iterdir()), [])
        self.dist.unlink()
        self.dist.mkdir()
        self.output.symlink_to(outside, target_is_directory=True)
        with self.assertRaisesRegex(ReleaseError, "symbolic link"):
            self.publish()
        self.assertEqual(list(outside.iterdir()), [])
        self.assertTrue(self.output.is_symlink())
        with mock.patch.dict(os.environ, {"OPHIO_PUBLIC_RELEASE": "1"}), mock.patch.object(package_android, "identity") as identity:
            with self.assertRaisesRegex(ReleaseError, "symbolic link"):
                package_android.main()
            identity.assert_not_called()

    def test_second_copy_failure_leaves_no_candidate_and_retry_succeeds(self):
        self.output.mkdir(parents=True)
        original = shutil.copyfile
        calls = 0

        def fail_second_copy(source, destination):
            nonlocal calls
            calls += 1
            if calls == 2:
                raise OSError("synthetic second-copy failure")
            return original(source, destination)

        with mock.patch.object(package_android.shutil, "copyfile", side_effect=fail_second_copy):
            with self.assertRaisesRegex(OSError, "second-copy failure"):
                self.publish()
        self.assertEqual(list(self.output.iterdir()), [])
        self.assertFalse((self.dist / "MANIFEST.txt").exists())
        self.assertEqual(list(self.dist.iterdir()), [self.output])
        self.publish()
        self.assertTrue((self.output / "unsigned.aab").is_file())

    def test_manifest_failure_removes_only_own_candidate_and_allows_retry(self):
        self.output.mkdir(parents=True)
        original_inode = self.output.stat().st_ino
        real_manifest = package_android.manifest

        def fail_after_manifest(root):
            real_manifest(root)
            raise OSError("synthetic manifest failure")

        with mock.patch.object(package_android, "manifest", side_effect=fail_after_manifest):
            with self.assertRaisesRegex(OSError, "manifest failure"):
                self.publish()
        self.assertTrue(self.output.is_dir())
        self.assertEqual(self.output.stat().st_ino, original_inode)
        self.assertEqual(list(self.output.iterdir()), [])
        self.assertEqual(list(self.dist.iterdir()), [self.output])
        self.publish()
        self.assertTrue((self.dist / "MANIFEST.txt").is_file())


if __name__ == "__main__":
    unittest.main()
