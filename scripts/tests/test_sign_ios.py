# SPDX-License-Identifier: Apache-2.0
from __future__ import annotations

import argparse
import base64
import contextlib
import hashlib
import io
import json
import os
from pathlib import Path
import plistlib
import shutil
import struct
import subprocess
import sys
import tempfile
import unittest
from unittest import mock
import zipfile

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import sign_ios


# Use the web client's version as an independent check on the iOS bundle.
RELEASE_VERSION = json.loads((sign_ios.ROOT / "client/package.json").read_text(encoding="utf-8"))["version"]

def plist(path: Path, value: dict) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(plistlib.dumps(value))


class IosSourcesTests(unittest.TestCase):
    def test_checked_in_metadata_is_complete(self):
        self.assertEqual(sign_ios.check_sources(), {"identifier": "app.ophio", "version": RELEASE_VERSION})
        config = json.loads((sign_ios.NATIVE / "tauri.ios.conf.json").read_text(encoding="utf-8"))
        self.assertEqual(config["bundle"]["iOS"]["bundleVersion"], "1")
        self.assertNotIn("developmentTeam", config["bundle"]["iOS"])
        # Tauri's generate_context! needs RGBA; Apple's catalog uses RGB.
        for name in config["bundle"]["icon"]:
            self.assertEqual((sign_ios.NATIVE / name).read_bytes()[25], 6, name)
        info = sign_ios.read_plist(sign_ios.NATIVE / "Info.ios.plist")
        self.assertNotIn("ITSAppUsesNonExemptEncryption", info)
        self.assertTrue(info["NSAppTransportSecurity"]["NSAllowsLocalNetworking"])
        self.assertNotIn("NSAllowsArbitraryLoads", info["NSAppTransportSecurity"])
        manifest = sign_ios.read_plist(sign_ios.NATIVE / "PrivacyInfo.xcprivacy")
        reasons = {item["NSPrivacyAccessedAPIType"]: item["NSPrivacyAccessedAPITypeReasons"]
                   for item in manifest["NSPrivacyAccessedAPITypes"]}
        self.assertEqual(reasons, {
            "NSPrivacyAccessedAPICategoryUserDefaults": ["CA92.1"],
            "NSPrivacyAccessedAPICategoryFileTimestamp": ["C617.1"],
            "NSPrivacyAccessedAPICategorySystemBootTime": ["35F9.1"],
        })
        for item in manifest["NSPrivacyCollectedDataTypes"]:
            self.assertFalse(item["NSPrivacyCollectedDataTypeTracking"])
            self.assertEqual(item["NSPrivacyCollectedDataTypePurposes"], ["NSPrivacyCollectedDataTypePurposeAppFunctionality"])

    def test_every_expected_opaque_icon_has_the_right_dimensions(self):
        sizes = {"20x20": (1, 2, 3), "29x29": (1, 2, 3), "40x40": (1, 2, 3),
                 "60x60": (2, 3), "76x76": (1, 2), "83.5x83.5": (2,), "512": (2,)}
        names = set()
        for size, scales in sizes.items():
            for scale in scales:
                name = f"AppIcon-{size}@{scale}x.png"
                names.add(name)
                data = (sign_ios.NATIVE / "icons/ios" / name).read_bytes()
                pixels = round(float(size.split("x")[0]) * scale)
                self.assertEqual(struct.unpack(">II", data[16:24]), (pixels, pixels))
                self.assertEqual(data[25], 2, name)  # PNG truecolour RGB, no alpha.
            if size in ("20x20", "29x29", "40x40"):
                name = f"AppIcon-{size}@2x-1.png"
                names.add(name)
                self.assertEqual((sign_ios.NATIVE / "icons/ios" / name).read_bytes(),
                                 (sign_ios.NATIVE / "icons/ios" / f"AppIcon-{size}@2x.png").read_bytes())
        self.assertEqual(names, {path.name for path in (sign_ios.NATIVE / "icons/ios").glob("*.png")})

    def test_build_numbers_are_explicit_and_apple_compatible(self):
        for value in ("1", "2", "9999"):
            self.assertEqual(sign_ios.build_number(value), value)
        for value in ("0", "01", "10000", "-1", "1.2", "two", "1\n"):
            with self.subTest(value=value), self.assertRaises(argparse.ArgumentTypeError):
                sign_ios.build_number(value)


class IosStagingTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.native = Path(self.temp.name) / "native"
        self.native.mkdir()
        for name in ("Info.ios.plist", "PrivacyInfo.xcprivacy", "tauri.conf.json", "tauri.ios.conf.json", "ios-project.yml"):
            shutil.copyfile(sign_ios.NATIVE / name, self.native / name)
        shutil.copytree(sign_ios.NATIVE / "icons", self.native / "icons")
        patch = mock.patch.object(sign_ios, "NATIVE", self.native)
        patch.start()
        self.addCleanup(patch.stop)
        self.project = self.native / "gen/apple"
        self.catalog = self.project / "Assets.xcassets/AppIcon.appiconset"
        self.catalog.mkdir(parents=True)
        self.contents = {"images": [{"filename": path.name} for path in (self.native / "icons/ios").glob("*.png")]}
        (self.catalog / "Contents.json").write_text(json.dumps(self.contents), encoding="utf-8")
        (self.project / "project.yml").write_text("      - path: ../../PrivacyInfo.xcprivacy\n        buildPhase: resources\n", encoding="utf-8")
        self.options = self.project / "ExportOptions.plist"
        plist(self.options, {"method": "development", "destination": "upload"})
        self.generated = self.project / "phone-shell_iOS/Info.plist"
        plist(self.generated, {"CFBundleIdentifier": "app.ophio", "ITSAppUsesNonExemptEncryption": True,
                               "ITSEncryptionExportComplianceCode": "previous-approval"})

    def test_stages_actual_artwork_and_clears_inherited_encryption(self):
        result = sign_ios.stage_project()
        self.assertEqual(result, {"icons": 18, "encryption_reset": True})
        self.assertEqual(sign_ios.read_plist(self.generated), {"CFBundleIdentifier": "app.ophio"})
        self.assertEqual(sign_ios.read_plist(self.options), {
            "method": "development", "destination": "export", "manageAppVersionAndBuildNumber": False,
        })
        for source in (self.native / "icons/ios").glob("*.png"):
            self.assertEqual(source.read_bytes(), (self.catalog / source.name).read_bytes())
        self.assertEqual(json.loads((self.catalog / "Contents.json").read_text(encoding="utf-8")), self.contents)

    def test_build_hook_preserves_merged_release_answer(self):
        before = self.generated.read_bytes()
        options = self.options.read_bytes()
        sign_ios.stage_project(icons_only=True)
        self.assertEqual(self.generated.read_bytes(), before)
        self.assertEqual(self.options.read_bytes(), options)
        config = json.loads((self.native / "tauri.ios.conf.json").read_text(encoding="utf-8"))
        self.assertIn("stage-project --icons-only", config["build"]["beforeBuildCommand"])

    def test_old_project_and_changed_catalog_are_refused(self):
        (self.project / "project.yml").write_text("old template", encoding="utf-8")
        with self.assertRaisesRegex(sign_ios.ReleaseError, "Regenerate"):
            sign_ios.stage_project()
        (self.project / "project.yml").write_text("- path: ../../PrivacyInfo.xcprivacy", encoding="utf-8")
        self.contents["images"].append({"filename": "unknown-icon.png"})
        (self.catalog / "Contents.json").write_text(json.dumps(self.contents), encoding="utf-8")
        with self.assertRaisesRegex(sign_ios.ReleaseError, "catalog changed"):
            sign_ios.stage_project()


class IosPreparationTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)

    def test_prepare_has_no_credentials_or_network_requirement(self):
        for encryption in ("exempt", "non-exempt"):
            with self.subTest(encryption=encryption), mock.patch.dict(os.environ, {}, clear=True), \
                    mock.patch.object(sign_ios.subprocess, "run") as run:
                output = self.root / encryption
                record = sign_ios.prepare(output, "2", encryption, None)
                self.assertEqual(record["version"], RELEASE_VERSION)
                self.assertEqual(record["build"], "2")
                self.assertEqual(output.stat().st_mode & 0o777, 0o700)
                info = sign_ios.read_plist(output / "Info.release.plist")
                self.assertEqual(info["ITSAppUsesNonExemptEncryption"], encryption == "non-exempt")
                self.assertNotIn("ITSEncryptionExportComplianceCode", info)
                config = json.loads((output / "tauri.release.json").read_text(encoding="utf-8"))
                self.assertEqual(config["bundle"]["iOS"]["bundleVersion"], "2")
                self.assertEqual(Path(config["bundle"]["iOS"]["infoPlist"]), output / "Info.release.plist")
                run.assert_not_called()

    def test_prepare_preserves_permissions_and_approved_code(self):
        output = self.root / "prepared"
        sign_ios.prepare(output, "12", "non-exempt", "fixture-approval-code")
        info = sign_ios.read_plist(output / "Info.release.plist")
        expected = sign_ios.read_plist(sign_ios.NATIVE / "Info.ios.plist")
        self.assertTrue(all(info[key] == expected[key] for key in sign_ios.PERMISSIONS))
        self.assertEqual(info["ITSEncryptionExportComplianceCode"], "fixture-approval-code")
        with self.assertRaisesRegex(sign_ios.ReleaseError, "new output folder"):
            sign_ios.prepare(output, "13", "exempt", None)
        with self.assertRaisesRegex(sign_ios.ReleaseError, "exemption"):
            sign_ios.prepare(self.root / "bad", "13", "exempt", "fixture-approval-code")


    def test_invalid_code_and_output_in_checkout_are_refused(self):
        for code in ("", "  ", " padded ", "broken\ncode"):
            with self.subTest(code=code), self.assertRaisesRegex(sign_ios.ReleaseError, "approval code"):
                sign_ios.prepare(self.root / "bad", "2", "non-exempt", code)
        with mock.patch.object(sign_ios, "ROOT", self.root):
            with self.assertRaisesRegex(sign_ios.ReleaseError, "outside the checkout"):
                sign_ios.prepare(self.root / "bad", "2", "non-exempt", None)
        self.assertFalse((self.root / "bad").exists())


class IosArchiveTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.archive = self.root / "Ophio.xcarchive"
        self.app = self.archive / "Products/Applications/Ophio.app"
        self.info = {
            **sign_ios.read_plist(sign_ios.NATIVE / "Info.ios.plist"),
            "CFBundleIdentifier": "app.ophio", "CFBundleShortVersionString": RELEASE_VERSION,
            "CFBundleVersion": "2", "CFBundleSupportedPlatforms": ["iPhoneOS"],
            "CFBundleExecutable": "Ophio", "DTPlatformName": "iphoneos",
            "ITSAppUsesNonExemptEncryption": True, "CFBundleIcons": {"CFBundlePrimaryIcon": {"CFBundleIconName": "AppIcon"}},
        }
        plist(self.app / "Info.plist", self.info)
        plist(self.archive / "Info.plist", {"ApplicationProperties": {
            "ApplicationPath": "Applications/Ophio.app", "CFBundleIdentifier": "app.ophio",
            "CFBundleShortVersionString": RELEASE_VERSION, "CFBundleVersion": "2",
        }})
        self.dist = self.root / "dist"
        (self.dist / "assets").mkdir(parents=True)
        self.enterContext(mock.patch.object(sign_ios, "WEB_DIST", self.dist))
        entry = "/assets/standard-entry-abcd0123.js"
        (self.dist / "index.html").write_text(f'<script src="{entry}"></script>', encoding="utf-8")
        script = b"example()"
        (self.dist / entry[1:]).write_bytes(script)
        code = entry.encode() + b"'sha256-" + base64.b64encode(hashlib.sha256(script).digest()) + b"'"
        (self.app / "Ophio").write_bytes(code)
        shutil.copyfile(sign_ios.NATIVE / "PrivacyInfo.xcprivacy", self.app / "PrivacyInfo.xcprivacy")
        (self.app / "Assets.car").write_bytes(b"fixture asset catalog")
        (self.app / "_CodeSignature").mkdir()
        (self.app / "_CodeSignature/CodeResources").write_bytes(b"fixture signature")
        self.prepared = self.root / "prepared release"
        sign_ios.prepare(self.prepared, "2", "non-exempt", None)
        self.output = self.root / "exported"
        self.key = self.root / "AuthKey fixture.p8"
        self.key.write_text("not a real private key", encoding="utf-8")
        self.key.chmod(0o600)
        self.environment = {
            "OPHIO_IOS_TEAM_ID": "ABCDE12345", "OPHIO_ASC_KEY_PATH": str(self.key),
            "OPHIO_ASC_KEY_ID": "FGHIJ67890", "OPHIO_ASC_ISSUER_ID": "12345678-1234-1234-1234-123456789abc",
        }

    def test_checks_a_device_archive_without_running_tools(self):
        with mock.patch.object(sign_ios.subprocess, "run") as run:
            self.assertEqual(sign_ios.check_archive(self.archive), {
                "identifier": "app.ophio", "version": RELEASE_VERSION, "build": "2", "encryption": "non-exempt",
            })
        run.assert_not_called()

    def test_stale_or_mixed_archive_is_refused_before_xcode(self):
        binary = self.app / "Ophio"
        original = binary.read_bytes()
        for data in (original + b"trouble_log_v1", original.replace(b"standard", b"personal"),
                     original.replace(b"abcd0123", b"zzzz4040"), original.split(b"'sha256-")[0]):
            with self.subTest(data=data), mock.patch.object(sign_ios, "tool") as tool, \
                    mock.patch.object(sign_ios.sys, "platform", "darwin"), \
                    mock.patch.dict(os.environ, self.environment, clear=True):
                binary.write_bytes(data)
                with self.assertRaises(sign_ios.ReleaseError):
                    sign_ios.export_archive(self.archive, self.output, prepared=self.prepared, upload=True, confirmed=True)
                tool.assert_not_called()
                self.assertFalse(self.output.exists())

    def test_personal_archive_cannot_be_exported_or_uploaded(self):
        with mock.patch.dict(os.environ, {"OPHIO_PERSONAL_SIGNING": "1"}, clear=True), \
                mock.patch.object(sign_ios, "tool") as tool:
            for upload in (False, True):
                with self.assertRaisesRegex(sign_ios.ReleaseError, "personal app"):
                    sign_ios.export_archive(self.archive, self.output, prepared=self.prepared, upload=upload, confirmed=upload)
            tool.assert_not_called()

    def test_rejects_wrong_metadata_and_simulator_archive(self):
        for key, value in {
            "CFBundleIdentifier": "app.somewhere.else", "CFBundleShortVersionString": "0.2.0",
            "CFBundleVersion": "0", "CFBundleSupportedPlatforms": ["iPhoneSimulator"],
            "ITSAppUsesNonExemptEncryption": "NO", "NSCameraUsageDescription": "stale wording",
            "CFBundleIcons": {"CFBundlePrimaryIcon": {}},
            "DTPlatformName": "iphonesimulator", "CFBundleExecutable": "missing",
            "NSAppTransportSecurity": {"NSAllowsArbitraryLoads": True},
            "ITSEncryptionExportComplianceCode": 5,
        }.items():
            with self.subTest(key=key):
                plist(self.app / "Info.plist", {**self.info, key: value})
                with self.assertRaises(sign_ios.ReleaseError):
                    sign_ios.check_archive(self.archive)
        plist(self.app / "Info.plist", self.info)
        (self.app / "PrivacyInfo.xcprivacy").unlink()
        with self.assertRaisesRegex(sign_ios.ReleaseError, "root privacy manifest"):
            sign_ios.check_archive(self.archive)

    def test_refuses_stale_approval_code_on_an_exempt_archive(self):
        plist(self.app / "Info.plist", {**self.info, "ITSAppUsesNonExemptEncryption": False,
                                       "ITSEncryptionExportComplianceCode": "old-approval"})
        with self.assertRaisesRegex(sign_ios.ReleaseError, "stale encryption approval"):
            sign_ios.check_archive(self.archive)

    def test_archive_must_match_its_metadata_and_selected_preparation(self):
        self.assertEqual(sign_ios.check_archive(self.archive, prepared=self.prepared)["build"], "2")
        info_path = self.archive / "Info.plist"
        summary = sign_ios.read_plist(info_path)
        plist(info_path, {})
        with self.assertRaisesRegex(sign_ios.ReleaseError, "archive metadata"):
            sign_ios.check_archive(self.archive)
        plist(info_path, summary)
        other = self.root / "other"
        sign_ios.prepare(other, "3", "non-exempt", None)
        with self.assertRaisesRegex(sign_ios.ReleaseError, "prepared identity, build number, or encryption"):
            sign_ios.check_archive(self.archive, prepared=other)
        plist(self.app / "Info.plist", {**self.info, "ITSEncryptionExportComplianceCode": "stale-code"})
        with self.assertRaisesRegex(sign_ios.ReleaseError, "prepared export-compliance"):
            sign_ios.check_archive(self.archive, prepared=self.prepared)

    def xcode(self, command):
        if command[0] == "/usr/bin/xcodebuild":
            options = sign_ios.read_plist(Path(command[command.index("-exportOptionsPlist") + 1]))
            self.assertEqual(command[1:4], ["-exportArchive", "-archivePath", str(self.archive)])
            self.assertEqual(options, {
                "method": "app-store-connect", "destination": options["destination"],
                "teamID": "ABCDE12345", "signingStyle": "automatic",
                "manageAppVersionAndBuildNumber": False, "uploadSymbols": True,
            })
            self.options = options
            if options["destination"] == "export":
                xcode_output = Path(command[command.index("-exportPath") + 1])
                self.assertEqual(xcode_output, self.output / "xcode")
                self.assertEqual(self.output.stat().st_mode & 0o777, 0o700)
                xcode_output.mkdir()
                with zipfile.ZipFile(xcode_output / "Ophio.ipa", "w") as ipa:
                    ipa.write(self.app / "Ophio", "Payload/Ophio.app/Ophio")

    def test_export_cannot_upload_and_needs_no_api_key(self):
        with mock.patch.object(sign_ios.sys, "platform", "darwin"), \
                mock.patch.dict(os.environ, {"OPHIO_IOS_TEAM_ID": "ABCDE12345"}, clear=True), \
                mock.patch.object(sign_ios, "tool", side_effect=self.xcode) as tool:
            record = sign_ios.export_archive(self.archive, self.output, prepared=self.prepared, upload=False, confirmed=False)
        self.assertFalse(record["uploaded"])
        self.assertEqual(self.options["destination"], "export")
        self.assertEqual(record["packages"]["Ophio.ipa"], hashlib.sha256((self.output / "xcode/Ophio.ipa").read_bytes()).hexdigest())
        command = tool.call_args_list[-1].args[0]
        self.assertNotIn("-allowProvisioningUpdates", command)
        self.assertNotIn("-authenticationKeyPath", command)

    def test_api_key_passes_unsigned_archive_to_xcode_for_automatic_signing(self):
        shutil.rmtree(self.app / "_CodeSignature")
        with mock.patch.object(sign_ios.sys, "platform", "darwin"), \
                mock.patch.dict(os.environ, self.environment, clear=True), \
                mock.patch.object(sign_ios, "tool", side_effect=self.xcode) as tool:
            record = sign_ios.export_archive(self.archive, self.output, prepared=self.prepared, upload=False, confirmed=False)
        self.assertFalse(record["uploaded"])
        self.assertEqual(self.options["signingStyle"], "automatic")
        self.assertEqual(tool.call_count, 1)
        command = tool.call_args.args[0]
        self.assertEqual(command[0], "/usr/bin/xcodebuild")
        self.assertIn("-allowProvisioningUpdates", command)
        self.assertEqual(command[command.index("-allowProvisioningUpdates"):], [
            "-allowProvisioningUpdates", "-authenticationKeyPath", str(self.key),
            "-authenticationKeyID", "FGHIJ67890", "-authenticationKeyIssuerID", self.environment["OPHIO_ASC_ISSUER_ID"],
        ])
        self.assertNotIn("signingCertificate", self.options)
        self.assertNotIn("provisioningProfiles", self.options)

    def test_unsigned_export_without_api_credentials_fails_before_xcode(self):
        shutil.rmtree(self.app / "_CodeSignature")
        with mock.patch.object(sign_ios.sys, "platform", "darwin"), \
                mock.patch.dict(os.environ, {"OPHIO_IOS_TEAM_ID": "ABCDE12345"}, clear=True), \
                mock.patch.object(sign_ios, "tool") as tool:
            with self.assertRaisesRegex(sign_ios.ReleaseError, "unsigned archive needs"):
                sign_ios.export_archive(self.archive, self.output, prepared=self.prepared, upload=False, confirmed=False)
            tool.assert_not_called()

    def test_upload_requires_separate_confirmation_and_all_credentials(self):
        with mock.patch.object(sign_ios.sys, "platform", "darwin"), \
                mock.patch.dict(os.environ, self.environment, clear=True), \
                mock.patch.object(sign_ios, "tool", side_effect=self.xcode) as tool:
            with self.assertRaisesRegex(sign_ios.ReleaseError, "approval"):
                sign_ios.export_archive(self.archive, self.output, prepared=self.prepared, upload=True, confirmed=False)
            tool.assert_not_called()
            os.environ.pop("OPHIO_ASC_ISSUER_ID")
            with self.assertRaisesRegex(sign_ios.ReleaseError, "all three"):
                sign_ios.export_archive(self.archive, self.output, prepared=self.prepared, upload=True, confirmed=True)
            tool.assert_not_called()
            os.environ.update(self.environment)
            record = sign_ios.export_archive(self.archive, self.output, prepared=self.prepared, upload=True, confirmed=True)
        self.assertTrue(record["uploaded"])
        self.assertEqual(record["packages"], {})  # A direct upload need not leave an IPA.
        self.assertEqual(self.options["destination"], "upload")
        command = tool.call_args_list[-1].args[0]
        self.assertIn("-allowProvisioningUpdates", command)
        self.assertIn(str(self.key), command)
        self.assertNotIn(self.key.read_text(encoding="utf-8"), " ".join(command))
        self.assertNotIn(str(self.key), (self.output / "release.json").read_text(encoding="utf-8"))

    def test_missing_team_insecure_key_existing_output_and_non_mac_fail_before_tools(self):
        with mock.patch.object(sign_ios.sys, "platform", "darwin"), \
                mock.patch.dict(os.environ, {}, clear=True), mock.patch.object(sign_ios, "tool") as tool:
            with self.assertRaisesRegex(sign_ios.ReleaseError, "TEAM_ID"):
                sign_ios.export_archive(self.archive, self.output, prepared=self.prepared, upload=False, confirmed=False)
            os.environ.update(self.environment)
            self.key.chmod(0o644)
            with self.assertRaisesRegex(sign_ios.ReleaseError, "only by its owner"):
                sign_ios.export_archive(self.archive, self.output, prepared=self.prepared, upload=True, confirmed=True)
            self.key.chmod(0o600)
            self.output.mkdir()
            with self.assertRaisesRegex(sign_ios.ReleaseError, "new output folder"):
                sign_ios.export_archive(self.archive, self.output, prepared=self.prepared, upload=False, confirmed=False)
            tool.assert_not_called()
        with mock.patch.object(sign_ios.sys, "platform", "linux"), mock.patch.object(sign_ios, "tool") as tool:
            with self.assertRaisesRegex(sign_ios.ReleaseError, "Mac"):
                sign_ios.export_archive(self.archive, self.output, prepared=self.prepared, upload=False, confirmed=False)
            tool.assert_not_called()

    def test_tool_failure_does_not_print_apple_account_output(self):
        result = mock.Mock(returncode=1, stdout=b"private-account-details", stderr=b"private-key-path")
        with mock.patch.object(sign_ios.subprocess, "run", return_value=result) as run, \
                contextlib.redirect_stdout(io.StringIO()) as output:
            with self.assertRaises(sign_ios.ReleaseError) as caught:
                sign_ios.tool(["/usr/bin/xcodebuild", "-exportArchive"])
        self.assertNotIn("private-account-details", str(caught.exception))
        self.assertNotIn("private-key-path", str(caught.exception))
        self.assertEqual(output.getvalue(), "")
        run.assert_called_once_with(["/usr/bin/xcodebuild", "-exportArchive"], stdin=subprocess.DEVNULL,
                                    stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, check=False)
        with mock.patch.object(sign_ios.subprocess, "run", side_effect=OSError("private-key-path")):
            with self.assertRaisesRegex(sign_ios.ReleaseError, "Could not start xcodebuild") as caught:
                sign_ios.tool(["/usr/bin/xcodebuild", "-exportArchive"])
        self.assertNotIn("private-key-path", str(caught.exception))

    def test_cli_rejects_shortened_confirmation_and_export_rejects_confirmation(self):
        common = ["--archive", str(self.archive), "--output", str(self.output), "--prepared", str(self.prepared)]
        for command in (["upload", *common, "--confirm"], ["export", *common, "--confirm-upload"]):
            with self.subTest(command=command[0]), mock.patch.object(sys, "argv", ["sign_ios.py", *command]), \
                    mock.patch.object(sign_ios, "export_archive") as export, contextlib.redirect_stderr(io.StringIO()):
                with self.assertRaises(SystemExit) as error:
                    sign_ios.main()
                self.assertEqual(error.exception.code, 2)
                export.assert_not_called()

    def test_empty_api_key_settings_do_not_silently_fall_back_to_local_export(self):
        with mock.patch.dict(os.environ, {key: "" for key in self.environment if key.startswith("OPHIO_ASC_")}, clear=True):
            with self.assertRaisesRegex(sign_ios.ReleaseError, "all three"):
                sign_ios.credentials(required=False)


if __name__ == "__main__":
    unittest.main()
