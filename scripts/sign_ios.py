#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Prepare iOS release metadata, check an archive, or explicitly export/upload it.

No credentials are needed for prepare/check. Export runs only on macOS and
needs OPHIO_IOS_TEAM_ID plus either installed signing assets or an authorized
team API key for automatic/cloud signing. Upload requires OPHIO_ASC_KEY_PATH,
OPHIO_ASC_KEY_ID and OPHIO_ASC_ISSUER_ID. Nothing
logs in, enrolls a developer account, or uploads as part of an ordinary build.
See docs/ios-testflight.md before using these commands.
"""
from __future__ import annotations

import argparse
import hashlib
import json
import os
from pathlib import Path
import plistlib
import re
import stat
import struct
import subprocess
import sys
import tempfile
import zipfile
from xml.parsers.expat import ExpatError

from release_common import ReleaseError, checked_web_build, personal_signing, require_embedded_web, require_standard

ROOT = Path(__file__).resolve().parents[1]
NATIVE = ROOT / "client/src-tauri"
WEB_DIST = ROOT / "client/dist"
PERMISSIONS = (
    "NSMicrophoneUsageDescription", "NSCameraUsageDescription",
    "NSFaceIDUsageDescription", "NSLocalNetworkUsageDescription",
)


def read_plist(path: Path) -> dict:
    try:
        with path.open("rb") as stream:
            value = plistlib.load(stream)
    except (ValueError, ExpatError):
        raise ReleaseError("Could not read an iOS property list") from None
    if not isinstance(value, dict):
        raise ReleaseError("Expected a property-list dictionary")
    return value


def private_output(output: Path) -> Path:
    resolved = output.resolve()
    if resolved == ROOT or ROOT in resolved.parents:
        raise ReleaseError("Choose an output folder outside the checkout")
    try:
        output.mkdir(mode=0o700, parents=True, exist_ok=False)
    except FileExistsError:
        raise ReleaseError("Choose a new output folder; an earlier result will not be overwritten") from None
    return resolved


def valid_encryption_code(value: object) -> bool:
    return isinstance(value, str) and bool(value) and value == value.strip() and value.isprintable()


def metadata() -> dict:
    base = json.loads((NATIVE / "tauri.conf.json").read_text(encoding="utf-8"))
    ios = json.loads((NATIVE / "tauri.ios.conf.json").read_text(encoding="utf-8"))
    return {"identifier": ios.get("identifier", base["identifier"]), "version": ios.get("version", base["version"])}


def build_number(value: str) -> str:
    # A single component keeps Apple's four-digit major-component limit.
    if not re.fullmatch(r"[1-9][0-9]{0,3}", value):
        raise argparse.ArgumentTypeError("Use a build number from 1 to 9999, greater than the previous upload")
    return value


def check_sources() -> dict:
    personal_signing()  # Reject conflicting or invalid settings, including during the build hook.
    info = read_plist(NATIVE / "Info.ios.plist")
    if any(not str(info.get(key, "")).strip() for key in PERMISSIONS):
        raise ReleaseError("The iOS permission descriptions are incomplete")
    privacy = read_plist(NATIVE / "PrivacyInfo.xcprivacy")
    if privacy.get("NSPrivacyTracking") is not False or privacy.get("NSPrivacyTrackingDomains") != []:
        raise ReleaseError("The iOS privacy manifest must not enable tracking")
    config = json.loads((NATIVE / "tauri.ios.conf.json").read_text(encoding="utf-8"))
    if config.get("bundle", {}).get("iOS", {}).get("template") != "src-tauri/ios-project.yml":
        raise ReleaseError("The iOS project must use the privacy-aware Xcode template")
    template = (NATIVE / "ios-project.yml").read_text(encoding="utf-8")
    if "- path: ../../PrivacyInfo.xcprivacy\n        buildPhase: resources" not in template:
        raise ReleaseError("The Xcode template must copy the privacy manifest to the bundle root")
    icons = list((NATIVE / "icons/ios").glob("AppIcon-*.png"))
    if len(icons) != 18:
        raise ReleaseError("Regenerate the complete iPhone and iPad icon set")
    for path in [NATIVE / "icons/ios-source.png", *icons]:
        data = path.read_bytes()
        if data[:8] != b"\x89PNG\r\n\x1a\n" or data[12:16] != b"IHDR" or data[25] != 2:
            raise ReleaseError("iOS icons must be opaque RGB PNGs without an alpha channel")
        if path.name in ("ios-source.png", "AppIcon-512@2x.png") and struct.unpack(">II", data[16:24]) != (1024, 1024):
            raise ReleaseError("The App Store icon must be 1024 by 1024 pixels")
    return metadata()


def stage_project(*, icons_only: bool = False) -> dict:
    """Refresh generated artwork; before a release also clear inherited answers.

    Run the default form before invoking Tauri, because its property-list merge
    happens before beforeBuildCommand. The build hook uses --icons-only so it
    cannot erase the release answer Tauri has just merged.
    """
    check_sources()
    project = NATIVE / "gen/apple"
    spec = (project / "project.yml").read_text(encoding="utf-8")
    if "- path: ../../PrivacyInfo.xcprivacy" not in spec:
        raise ReleaseError("Regenerate the iOS project using the current privacy-aware template")
    catalog = project / "Assets.xcassets/AppIcon.appiconset"
    contents = json.loads((catalog / "Contents.json").read_text(encoding="utf-8"))
    expected = {path.name: path for path in (NATIVE / "icons/ios").glob("AppIcon-*.png")}
    names = {item.get("filename") for item in contents["images"]}
    if names != set(expected):
        raise ReleaseError("The generated icon catalog changed; review it against the pinned Tauri template")
    for name, source in expected.items():
        (catalog / name).write_bytes(source.read_bytes())
    if not icons_only:
        candidates = list(project.glob("*_iOS/Info.plist"))
        if len(candidates) != 1:
            raise ReleaseError("The generated project must contain exactly one iOS target Info.plist")
        generated = candidates[0]
        info = read_plist(generated)
        info.pop("ITSAppUsesNonExemptEncryption", None)
        info.pop("ITSEncryptionExportComplianceCode", None)
        generated.write_bytes(plistlib.dumps(info))
        # The pinned CLI merges this generated plist into its export options.
        # Force a local export and keep Xcode from changing the release numbers.
        options_path = project / "ExportOptions.plist"
        options = read_plist(options_path)
        options.update(destination="export", manageAppVersionAndBuildNumber=False)
        options_path.write_bytes(plistlib.dumps(options))
    return {"icons": len(expected), "encryption_reset": not icons_only}


def prepare(output: Path, number: str, encryption: str, code: str | None) -> dict:
    identity = check_sources()
    if code is not None:
        if encryption == "exempt":
            raise ReleaseError("An encryption approval code cannot accompany an exemption")
        if not valid_encryption_code(code):
            raise ReleaseError("The encryption approval code cannot be blank or have surrounding whitespace or control characters")
    info = read_plist(NATIVE / "Info.ios.plist")
    # This is an explicit release decision, not a claim inferred from using TLS.
    info["ITSAppUsesNonExemptEncryption"] = encryption == "non-exempt"
    if code is not None:
        info["ITSEncryptionExportComplianceCode"] = code
    output = private_output(output)
    plist = output / "Info.release.plist"
    plist.write_bytes(plistlib.dumps(info))
    config = {"version": identity["version"], "bundle": {"iOS": {
        "bundleVersion": number, "infoPlist": str(plist),
    }}}
    (output / "tauri.release.json").write_text(json.dumps(config, indent=2) + "\n", encoding="utf-8")
    record = {**identity, "build": number, "encryption": encryption}
    (output / "release.json").write_text(json.dumps(record, indent=2) + "\n", encoding="utf-8")
    return record


def checked_archive(archive: Path, prepared: Path | None) -> tuple[dict, Path]:
    identity = check_sources()
    archive = archive.resolve()
    if archive.suffix != ".xcarchive" or not (archive / "Info.plist").is_file():
        raise ReleaseError("Choose an Xcode .xcarchive with its archive metadata")
    apps = list((archive / "Products/Applications").glob("*.app"))
    if len(apps) != 1:
        raise ReleaseError("The archive must contain exactly one iPhone app")
    app = apps[0]
    info = read_plist(app / "Info.plist")
    if info.get("CFBundleIdentifier") != identity["identifier"] or info.get("CFBundleShortVersionString") != identity["version"]:
        raise ReleaseError("The archive has a different bundle identifier or version")
    number = info.get("CFBundleVersion")
    try:
        build_number(number if isinstance(number, str) else "")
    except argparse.ArgumentTypeError as error:
        raise ReleaseError(str(error)) from error
    if info.get("CFBundleSupportedPlatforms") != ["iPhoneOS"] or info.get("DTPlatformName") != "iphoneos":
        raise ReleaseError("Only an iPhoneOS device archive can be sent to TestFlight")
    archive_info = read_plist(archive / "Info.plist").get("ApplicationProperties")
    if not isinstance(archive_info, dict) or archive_info.get("ApplicationPath") != f"Applications/{app.name}" or any(
        archive_info.get(key) != info[key] for key in ("CFBundleIdentifier", "CFBundleShortVersionString", "CFBundleVersion")
    ):
        raise ReleaseError("The Xcode archive metadata does not match its app")
    executable = info.get("CFBundleExecutable")
    if not isinstance(executable, str) or Path(executable).name != executable or not (app / executable).is_file():
        raise ReleaseError("The archive is missing its app executable")
    non_exempt = info.get("ITSAppUsesNonExemptEncryption")
    code_key = "ITSEncryptionExportComplianceCode"
    if type(non_exempt) is not bool:
        raise ReleaseError("Prepare an explicit export-compliance answer before archiving")
    if code_key in info:
        if not non_exempt:
            raise ReleaseError("An exempt archive contains a stale encryption approval code; stage and build again")
        if not valid_encryption_code(info[code_key]):
            raise ReleaseError("The archive contains an invalid encryption approval code")
    expected = read_plist(NATIVE / "Info.ios.plist")
    if any(info.get(key) != expected[key] for key in PERMISSIONS):
        raise ReleaseError("The archive does not contain the current permission descriptions")
    if info.get("NSAppTransportSecurity") != expected["NSAppTransportSecurity"]:
        raise ReleaseError("The archive does not contain the current local-network security settings")
    manifest = app / "PrivacyInfo.xcprivacy"
    if not manifest.is_file() or read_plist(manifest) != read_plist(NATIVE / "PrivacyInfo.xcprivacy"):
        raise ReleaseError("The archive lacks the current root privacy manifest")
    icons = info.get("CFBundleIcons")
    primary = icons.get("CFBundlePrimaryIcon") if isinstance(icons, dict) else None
    if not (app / "Assets.car").is_file() or not isinstance(primary, dict) or not (
        primary.get("CFBundleIconName") or primary.get("CFBundleIconFiles")
    ):
        raise ReleaseError("The archive lacks a compiled app icon asset catalog")
    record = {**identity, "build": number, "encryption": "non-exempt" if non_exempt else "exempt"}
    if prepared is not None:
        receipt = json.loads((prepared / "release.json").read_text(encoding="utf-8"))
        if receipt != record:
            raise ReleaseError("The archive does not match the prepared identity, build number, or encryption answer")
        answers = read_plist(prepared / "Info.release.plist")
        if answers.get("ITSAppUsesNonExemptEncryption") is not non_exempt or answers.get(code_key) != info.get(code_key):
            raise ReleaseError("The archive does not match the prepared export-compliance property list")
    # Keep the exact dist folder from this build beside the source until export.
    personal = personal_signing()
    web = checked_web_build(WEB_DIST, personal)
    require_embedded_web((app / executable).read_bytes(), personal, web)
    return record, app


def check_archive(archive: Path, *, prepared: Path | None = None) -> dict:
    return checked_archive(archive, prepared)[0]


def tool(command: list[str]) -> None:
    # Never echo tool output: Apple's diagnostics can contain account details
    # and local signing paths. Inspect them privately when a command fails.
    name = Path(command[0]).name
    try:
        result = subprocess.run(command, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                                stderr=subprocess.DEVNULL, check=False)
    except OSError:
        raise ReleaseError(f"Could not start {name}; check the Xcode installation") from None
    if result.returncode:
        raise ReleaseError(f"{name} failed (exit {result.returncode}); inspect the archive privately in Xcode")


def credentials(required: bool) -> list[str]:
    names = ("OPHIO_ASC_KEY_PATH", "OPHIO_ASC_KEY_ID", "OPHIO_ASC_ISSUER_ID")
    if not required and all(name not in os.environ for name in names):
        return []
    key_path, key_id, issuer_id = (os.environ.get(name, "") for name in names)
    if not all(value.strip() for value in (key_path, key_id, issuer_id)):
        raise ReleaseError("Set all three OPHIO_ASC_KEY_PATH, OPHIO_ASC_KEY_ID and OPHIO_ASC_ISSUER_ID settings")
    if not re.fullmatch(r"[A-Z0-9]{10}", key_id) or not re.fullmatch(
        r"[0-9a-fA-F]{8}(?:-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12}", issuer_id
    ):
        raise ReleaseError("The App Store Connect key ID or issuer ID is malformed")
    try:
        key = Path(key_path).expanduser().resolve(strict=True)
        status = key.stat()
    except (OSError, RuntimeError, ValueError):
        raise ReleaseError("The App Store Connect private key must exist and be readable only by its owner") from None
    if (not stat.S_ISREG(status.st_mode) or status.st_uid != os.geteuid() or
            status.st_mode & 0o077 or not status.st_mode & stat.S_IRUSR or not os.access(key, os.R_OK)):
        raise ReleaseError("The App Store Connect private key must exist and be readable only by its owner")
    return ["-authenticationKeyPath", str(key), "-authenticationKeyID", key_id, "-authenticationKeyIssuerID", issuer_id]


def export_archive(archive: Path, output: Path, *, prepared: Path, upload: bool, confirmed: bool) -> dict:
    if personal_signing():
        raise ReleaseError("A personal app cannot be exported to App Store Connect")
    if sys.platform != "darwin":
        raise ReleaseError("Export and upload run on a Mac with Xcode")
    if upload and not confirmed:
        raise ReleaseError("Upload requires separate owner approval and --confirm-upload")
    team = os.environ.get("OPHIO_IOS_TEAM_ID", "").strip()
    if not re.fullmatch(r"[A-Z0-9]{10}", team):
        raise ReleaseError("Set OPHIO_IOS_TEAM_ID to the Apple Developer team ID")
    auth = credentials(required=upload)
    record, app = checked_archive(archive, prepared)
    signed_bundle = (app / "_CodeSignature").is_dir()
    if not signed_bundle and not auth:
        raise ReleaseError("An unsigned archive needs an authorized App Store Connect team API key for automatic signing")
    output = private_output(output)
    if signed_bundle:
        tool(["/usr/bin/codesign", "--verify", "--deep", "--strict", str(app)])
    # Tauri signs the executable, not the whole bundle, on its API-key route.
    # Xcode can sign that archive at export; this helper cannot add entitlements.
    options = {
        "method": "app-store-connect", "destination": "upload" if upload else "export",
        "teamID": team, "signingStyle": "automatic", "manageAppVersionAndBuildNumber": False,
        "uploadSymbols": True,
    }
    # Give Xcode a fresh path below a directory that only the caller can read.
    xcode_output = output / "xcode"
    with tempfile.TemporaryDirectory(prefix="ophio-ios-export-") as scratch:
        path = Path(scratch) / "ExportOptions.plist"
        path.write_bytes(plistlib.dumps(options))
        command = ["/usr/bin/xcodebuild", "-exportArchive", "-archivePath", str(archive.resolve()),
                   "-exportPath", str(xcode_output), "-exportOptionsPlist", str(path)]
        if auth:
            command += ["-allowProvisioningUpdates", *auth]
        tool(command)
    packages = sorted(path for path in xcode_output.glob("*.ipa") if path.is_file())
    if not upload and len(packages) != 1:
        raise ReleaseError("Xcode did not produce exactly one IPA")
    record["uploaded"] = upload
    record["packages"] = {}
    for package in packages:
        executable = read_plist(app / "Info.plist")["CFBundleExecutable"]
        web = checked_web_build(WEB_DIST, False)
        with zipfile.ZipFile(package) as ipa:
            binary = f"Payload/{app.name}/{executable}"
            if ipa.namelist().count(binary) != 1:
                raise ReleaseError("Missing or duplicate iPhone app executable in the exported IPA")
            for member in ipa.infolist():
                if member.filename == binary:
                    require_embedded_web(ipa.read(member), False, web)
                else:
                    require_standard(ipa.read(member))
        digest = hashlib.sha256()
        with package.open("rb") as stream:
            for chunk in iter(lambda: stream.read(1024 * 1024), b""):
                digest.update(chunk)
        record["packages"][package.name] = digest.hexdigest()
    (output / "release.json").write_text(json.dumps(record, indent=2) + "\n", encoding="utf-8")
    return record


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    commands = parser.add_subparsers(dest="command", required=True)
    prepared = commands.add_parser("prepare", allow_abbrev=False, help="write build metadata without credentials or network access")
    prepared.add_argument("--output", required=True, type=Path)
    prepared.add_argument("--build-number", required=True, type=build_number)
    prepared.add_argument("--encryption", required=True, choices=("exempt", "non-exempt"))
    prepared.add_argument("--encryption-code", help="Apple's approval code, only if its questionnaire requires one")
    commands.add_parser("check", allow_abbrev=False, help="check the checked-in iOS metadata and icons")
    staged = commands.add_parser("stage-project", allow_abbrev=False, help="refresh the initialized Xcode project's release inputs")
    staged.add_argument("--icons-only", action="store_true", help="build-hook mode: preserve already merged encryption answers")
    archived = commands.add_parser("check-archive", allow_abbrev=False, help="check a device archive without uploading")
    archived.add_argument("--archive", required=True, type=Path)
    archived.add_argument("--prepared", type=Path, help="compare with the selected prepare output folder")
    for name in ("export", "upload"):
        command = commands.add_parser(name, allow_abbrev=False)
        command.add_argument("--archive", required=True, type=Path)
        command.add_argument("--prepared", required=True, type=Path, help="the matching prepare output folder")
        command.add_argument("--output", required=True, type=Path)
        if name == "upload":
            command.add_argument("--confirm-upload", action="store_true")
    args = parser.parse_args()
    if args.command == "check":
        result = check_sources()
    elif args.command == "stage-project":
        result = stage_project(icons_only=args.icons_only)
    elif args.command == "prepare":
        result = prepare(args.output, args.build_number, args.encryption, args.encryption_code)
    elif args.command == "check-archive":
        result = check_archive(args.archive, prepared=args.prepared)
    else:
        result = export_archive(args.archive, args.output, prepared=args.prepared,
                                upload=args.command == "upload", confirmed=getattr(args, "confirm_upload", False))
    print(json.dumps(result, indent=2))


if __name__ == "__main__":
    try:
        main()
    except ReleaseError as error:
        sys.exit(f"iOS release preparation failed: {error}")
    except FileNotFoundError:
        sys.exit("iOS release preparation failed: a required file is missing; check your input paths and generated project")
    except OSError:
        sys.exit("iOS release preparation failed: could not read or write a file; check permissions and free space")
    except (ValueError, KeyError, RuntimeError, zipfile.BadZipFile):
        sys.exit("iOS release preparation failed: invalid release data or input path")
