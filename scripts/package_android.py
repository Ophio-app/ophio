#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Package the website Android app or a public, unsigned Google Play bundle."""

from __future__ import annotations

import argparse
import json
import os
from pathlib import Path
import re
import secrets
import shutil
import subprocess
import sys
import tempfile
import xml.etree.ElementTree as ET
import zipfile

from artifact_scan import scan
from sign_android import public_mode
from release_common import (
    ROOT,
    ReleaseError,
    WebBuild,
    checked_web_build,
    digest,
    identity,
    manifest,
    personal_signing,
    readable_output,
    require_android_web,
    require_licences,
    release_environment,
)


def command(args: list[str], cwd: Path, environment: dict) -> None:
    subprocess.run(args, cwd=cwd, env=environment, check=True)


def verify_assets(path: Path, licences: Path, prefix: str) -> None:
    with zipfile.ZipFile(path) as archive:
        for name in ("LICENSE", "NOTICE", "THIRD-PARTY-NOTICES.txt", "sbom.cdx.json"):
            try:
                content = archive.read(prefix + name)
            except KeyError:
                raise ReleaseError(
                    f"Android licence asset missing: {prefix}{name}"
                ) from None
            if content != (licences / name).read_bytes():
                raise ReleaseError(f"Android embedded licence asset differs: {name}")


ANDROID = "{http://schemas.android.com/apk/res/android}"
PLAY_FORBIDDEN_PERMISSIONS = {
    "android.permission.REQUEST_INSTALL_PACKAGES",
    "android.permission.UPDATE_PACKAGES_WITHOUT_USER_ACTION",
}
PLAY_ABIS = {"arm64-v8a", "x86_64"}


def public_destination(*, staging: Path | None = None, play: bool = False) -> Path:
    """Refuse old artifacts before building or writing a public candidate."""
    dist = ROOT / "dist"
    destination = dist / ("android-play-public-unsigned" if play else "android-public-unsigned")
    if dist.is_symlink() or (dist.exists() and not dist.is_dir()):
        raise ReleaseError("Public distribution directory must not be a symbolic link or file")
    if destination.is_symlink() or (destination.exists() and not destination.is_dir()):
        raise ReleaseError("Public unsigned output directory must not be a symbolic link or file")
    if dist.exists():
        if any(path != destination and path != staging for path in dist.iterdir()):
            raise ReleaseError("Public distribution directory must contain no prior artifacts")
        if destination.exists() and any(destination.iterdir()):
            raise ReleaseError("Public unsigned output directory must be empty")
    return destination


def publish_candidates(paths: list[tuple[Path, str]], licences: Path, verification: str, *,
                       web: WebBuild, public: bool = False, play: bool = False) -> None:
    personal = personal_signing()
    if personal and public:
        raise ReleaseError("A public build cannot use OPHIO_PERSONAL_SIGNING")

    def stage(staged: Path) -> None:
        # Check the actual bytes we publish, not a path that might have been
        # replaced between building, checking and copying the APK or bundle.
        for path, name in paths:
            candidate = staged / name
            shutil.copyfile(path, candidate)
            require_android_web(candidate.read_bytes(), personal, web, bundle=name.endswith(".aab"), play=play)
        for name in ("LICENSE", "NOTICE", "THIRD-PARTY-NOTICES.txt", "sbom.cdx.json", "license-report.json"):
            shutil.copyfile(licences / name, staged / name)
        (staged / "verification.txt").write_text(verification, encoding="utf-8")

    if not public:
        destination = ROOT / "dist/android"
        destination.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(dir=destination.parent, prefix=".android-stage-") as temporary:
            stage(Path(temporary))
            for file in Path(temporary).iterdir():
                os.replace(file, destination / file.name)
        print(manifest(), end="")
        return

    destination = public_destination(play=play)
    destination.parent.mkdir(parents=True, exist_ok=True)
    existed = destination.exists()
    # No candidate is visible until all copies and the verification note complete.
    with tempfile.TemporaryDirectory(dir=destination.parent, prefix=".android-public-stage-") as temporary:
        staged = Path(temporary) / "candidate"
        staged.mkdir()
        stage(staged)
        # A caller may have changed dist while the copies were in progress.
        public_destination(staging=Path(temporary), play=play)
        original = Path(temporary) / "original-empty-directory"
        if existed:
            os.replace(destination, original)
        try:
            os.replace(staged, destination)
        except Exception:
            if existed:
                os.replace(original, destination)
            raise
        try:
            print(manifest(ROOT), end="")
        except Exception:
            # Restore an existing empty directory rather than deleting user data.
            shutil.rmtree(destination)
            (destination.parent / "MANIFEST.txt").unlink(missing_ok=True)
            if existed:
                os.replace(original, destination)
            raise


def check_identity(path: Path, tools: Path, environment: dict, version: str) -> str:
    badging = subprocess.check_output(
        [str(tools / "aapt2"), "dump", "badging", str(path)],
        env=environment, text=True, encoding="utf-8",
    )
    expected_package = "app.ophio.dev" if personal_signing() else "app.ophio"
    package = re.search(r"^package: name='([^']*)'(.*)$", badging, re.MULTILINE)
    if not package:
        raise ReleaseError(f"APK package is missing; expected {expected_package}")
    if package[1] != expected_package:
        raise ReleaseError(f"APK package must be {expected_package}; found {package[1]}")
    if not re.search(r"\bversionName='" + re.escape(version) + r"'", package[2]):
        raise ReleaseError("APK version differs from the workspace version")
    if "native-code: 'arm64-v8a'" not in badging:
        raise ReleaseError("APK ABI is not the requested ARM64 target")
    return badging


def require_unsigned_bundle(path: Path) -> None:
    with zipfile.ZipFile(path) as archive:
        if any(
            re.fullmatch(r"META-INF/[^/]+\.(?:SF|RSA|DSA|EC)", name, re.I)
            for name in archive.namelist()
        ):
            raise ReleaseError("Expected an unsigned AAB, found signing entries")


def check_play_manifest(text: str, identifier: str, version: str, version_code: int) -> None:
    manifest_xml = ET.fromstring(text)
    if (
        manifest_xml.tag != "manifest"
        or manifest_xml.get("package") != identifier
        or manifest_xml.get(ANDROID + "versionName") != version
        or manifest_xml.get(ANDROID + "versionCode") != str(version_code)
    ):
        raise ReleaseError("Play AAB identity/version differs from the expected Android build")
    permissions = {
        node.get(ANDROID + "name")
        for node in manifest_xml
        if node.tag == "uses-permission" or node.tag.startswith("uses-permission-sdk-")
    }
    forbidden = permissions & PLAY_FORBIDDEN_PERMISSIONS
    if forbidden:
        raise ReleaseError("Play AAB requests package installation: " + ", ".join(sorted(forbidden)))
    if "android.permission.REQUEST_IGNORE_BATTERY_OPTIMIZATIONS" not in permissions:
        raise ReleaseError("Play AAB lost the battery optimization permission")
    target_sdk = manifest_xml.find("uses-sdk")
    target = target_sdk.get(ANDROID + "targetSdkVersion", "") if target_sdk is not None else ""
    if not target.isdecimal() or int(target) < 37:
        raise ReleaseError("Play AAB does not target Android SDK 37 or newer")


def check_play_bundle(path: Path, bundletool: Path, project: Path, environment: dict, version: str) -> str:
    require_unsigned_bundle(path)
    with zipfile.ZipFile(path) as archive:
        names = archive.namelist()
        modules = {
            name.split("/", 1)[0]
            for name in names
            if re.fullmatch(r"[^/]+/manifest/AndroidManifest.xml", name)
        }
        # This app ships only the base module; never ignore a feature manifest.
        if modules != {"base"}:
            raise ReleaseError("Play AAB must contain only the checked base manifest")
        abis = {
            match[1] for name in names
            if (match := re.fullmatch(r"base/lib/([^/]+)/[^/]+\.so", name))
        }
        if abis != PLAY_ABIS:
            raise ReleaseError(f"Unexpected Play AAB ABIs: {', '.join(sorted(abis))}")
    java = [str(Path(environment["JAVA_HOME"]) / "bin/java"), "-jar", str(bundletool)]
    command([*java, "validate", f"--bundle={path}"], ROOT, environment)
    merged = subprocess.check_output(
        [*java, "dump", "manifest", f"--bundle={path}", "--module=base"],
        env=environment, text=True, encoding="utf-8",
    )
    config = json.loads((ROOT / "client/src-tauri/tauri.conf.json").read_text(encoding="utf-8"))
    props = (project / "client/src-tauri/gen/android/app/tauri.properties").read_text(encoding="utf-8")
    code = re.search(r"^tauri\.android\.versionCode=(\d+)$", props, re.M)
    if not code:
        raise ReleaseError("Tauri did not generate an Android version code")
    check_play_manifest(merged, config["identifier"], version, int(code[1]))
    findings = scan([path])
    for hit in findings:
        print(f"{hit['rule']}: {hit['path']}")
    if findings:
        raise ReleaseError("Play AAB failed the artifact/private-term scan")
    print("Play AAB passed the artifact/private-term scan.")
    return merged


def main(*, play: bool = False) -> None:
    public = public_mode()
    personal = personal_signing()
    if play and not public:
        raise ReleaseError("Use OPHIO_PUBLIC_RELEASE=1 to package a Play bundle")
    if public:
        public_destination(play=play)
    bundletool = Path(os.environ.get("OPHIO_BUNDLETOOL_JAR", ""))
    if play and (not bundletool.is_absolute() or not bundletool.is_file()):
        raise ReleaseError("Set OPHIO_BUNDLETOOL_JAR to an absolute path to bundletool-all.jar")
    _, slug, version = identity()
    target = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target"))
    work = target / "packaging/android"
    work.mkdir(parents=True, exist_ok=True)
    # The staged copy is built in place of the checkout, often in a target
    # folder outside it; both are remapped so no builder path is compiled in.
    environment = release_environment("android", staged=work / "project")
    # Release-owned destinations compiled into Welcome; no distribution default.
    environment["VITE_OPHIO_DOWNLOAD_URL"] = environment.get("OPHIO_DOWNLOAD_URL", "")
    environment["VITE_OPHIO_CHECKSUM_URL"] = environment.get("OPHIO_CHECKSUM_URL", "")
    channel = "play" if play else "direct"
    environment["VITE_OPHIO_ANDROID_CHANNEL"] = channel
    environment["OPHIO_ANDROID_CHANNEL"] = channel
    environment["ORG_GRADLE_PROJECT_ophioAndroidChannel"] = channel
    for key in list(environment):
        if key.startswith("TAURI_ANDROID_KEYSTORE_") or key in {
            "DISPLAY",
            "WAYLAND_DISPLAY",
            "DBUS_SESSION_BUS_ADDRESS",
        }:
            del environment[key]
    environment.update(
        {
            "CARGO_NET_OFFLINE": "true",
            "CI": "true",
            "RELEASE_GRADLE_INIT": str(ROOT / "packaging/android/release.init.gradle"),
            "RELEASE_GRADLE_REPORT": str(work / "gradle-runtime.json"),
            "RELEASE_ANDROID_ASSETS": str(work / "assets"),
        }
    )
    (work / "assets/licenses").mkdir(parents=True, exist_ok=True)
    command(
        [sys.executable, str(ROOT / "scripts/package-artifacts.py"), "stage-android"],
        ROOT,
        environment,
    )
    project = work / "project"
    client = project / "client"
    android = client / "src-tauri/gen/android"
    wrapper = android / "gradlew"
    text = wrapper.read_text(encoding="utf-8")
    first, rest = text.split("\n", 1)
    workers = 3 if play else 8
    wrapper.write_text(
        first
        + f'\nset -- --offline --no-daemon --no-configuration-cache --max-workers={workers}'
        + ' --init-script "$RELEASE_GRADLE_INIT" "$@"\n'
        + rest,
        encoding="utf-8",
    )
    wrapper.chmod(0o755)
    # Tauri generates native plugin settings during this first, local-only pass.
    # A second pass embeds the complete inventory after Gradle has resolved it.
    tauri = [
        "node",
        str(ROOT / "client/node_modules/@tauri-apps/cli/tauri.js"),
        "android",
        "build",
        "--ci",
        "--target",
        "aarch64",
        *(["x86_64"] if play else ["--apk"]),
        "--aab",
    ]
    command(tauri, client, environment)
    if digest(project / "client/src-tauri/Cargo.lock") != digest(
        ROOT / "client/src-tauri/Cargo.lock"
    ):
        raise ReleaseError("Tauri changed the locked native dependency graph")
    command([str(wrapper), ":app:writeReleaseLicenseReport"], android, environment)
    output = target / "packaging/licenses"
    command(
        [
            sys.executable,
            str(ROOT / "scripts/licenses.py"),
            "--root",
            str(project),
            "--artifact",
            "android",
            "--check",
            "--gradle-report",
            str(work / "gradle-runtime.json"),
            "--web-bundle",
            str(client / "dist"),
            "--output",
            str(output),
            *(["--android-x86-64"] if play else []),
        ],
        ROOT,
        environment,
    )
    licences = output / "android"
    require_licences(licences, "android")
    shutil.copyfile(ROOT / "LICENSE", licences / "LICENSE")
    for directory in (work / "assets/licenses", client / "dist/licenses"):
        directory.mkdir(parents=True, exist_ok=True)
        for name in ("LICENSE", "NOTICE", "THIRD-PARTY-NOTICES.txt", "sbom.cdx.json"):
            shutil.copyfile(licences / name, directory / name)
    overlay = work / "embed-licences.json"
    overlay.write_text(
        json.dumps({"build": {"beforeBuildCommand": ""}}), encoding="utf-8"
    )
    web = checked_web_build(client / "dist", personal)
    command([*tauri, "--config", str(overlay)], client, environment)
    aabs = sorted((android / "app/build/outputs/bundle/universalRelease").glob("*.aab"))
    if play:
        if len(aabs) != 1:
            raise ReleaseError("Expected one unsigned universal Play AAB")
        verify_assets(aabs[0], licences, "base/assets/licenses/")
        merged = check_play_bundle(aabs[0], bundletool, project, environment, version)
        publish_candidates(
            [(aabs[0], f"{slug}-{version}-play-unsigned.aab")], licences,
            "UNSIGNED ONLY. A Play upload signature is still required.\n" + merged,
            web=web, public=True, play=True,
        )
        return
    apks = sorted(
        (android / "app/build/outputs/apk/universal/release").glob("*-unsigned.apk")
    )
    if len(apks) != 1 or len(aabs) != 1:
        raise ReleaseError("Expected one unsigned universal ARM64 APK and one AAB")
    tools = Path(environment["ANDROID_HOME"]) / "build-tools/37.0.0"
    for name in ("aapt2", "zipalign", "apksigner"):
        if not (tools / name).is_file():
            raise ReleaseError(f"Android build-tools 37.0.0 missing {name}")
    unsigned = work / f"{slug}-{version}-arm64-unsigned.apk"
    command(
        [str(tools / "zipalign"), "-f", "-P", "16", "4", str(apks[0]), str(unsigned)],
        ROOT,
        environment,
    )
    check = subprocess.run(
        [str(tools / "apksigner"), "verify", str(unsigned)],
        env=environment,
        capture_output=True,
        text=True,
        encoding="utf-8",
        check=False,
    )
    if check.returncode == 0 or "DOES NOT VERIFY" not in check.stderr + check.stdout:
        raise ReleaseError(
            "Unsigned APK check did not establish absence of a valid signature"
        )
    require_android_web(unsigned.read_bytes(), personal, web)
    verify_assets(unsigned, licences, "assets/licenses/")
    verify_assets(aabs[0], licences, "base/assets/licenses/")
    require_unsigned_bundle(aabs[0])
    if public:
        badging = check_identity(unsigned, tools, environment, version)
        publish_candidates(
            [(unsigned, unsigned.name), (aabs[0], f"{slug}-{version}-arm64-unsigned.aab")],
            licences,
            "UNSIGNED ONLY. Owner-operated offline signing is still required.\n" + badging,
            web=web, public=True,
        )
        return
    # All key material is temporary and only authenticates this local test copy.
    with tempfile.TemporaryDirectory(dir=work, prefix="test-signing-") as directory:
        signing = Path(directory)
        password = signing / "password.txt"
        password.write_text(secrets.token_urlsafe(32) + "\n", encoding="utf-8")
        password.chmod(0o600)
        keystore = signing / "test.keystore"
        command(
            [
                str(Path(environment["JAVA_HOME"]) / "bin/keytool"),
                "-genkeypair",
                "-noprompt",
                "-keystore",
                str(keystore),
                "-storetype",
                "PKCS12",
                "-storepass:file",
                str(password),
                "-keypass:file",
                str(password),
                "-alias",
                "local-test",
                "-keyalg",
                "RSA",
                "-keysize",
                "3072",
                "-validity",
                "30",
                "-dname",
                "CN=Android Debug,O=Local Testing,C=US",
            ],
            ROOT,
            environment,
        )
        signed = work / f"{slug}-{version}-arm64-test-signed.apk"
        command(
            [
                str(tools / "apksigner"),
                "sign",
                "--ks",
                str(keystore),
                "--ks-key-alias",
                "local-test",
                "--ks-pass",
                f"file:{password}",
                "--out",
                str(signed),
                str(unsigned),
            ],
            ROOT,
            environment,
        )
    certificates = subprocess.check_output(
        [str(tools / "apksigner"), "verify", "--verbose", "--print-certs", str(signed)],
        env=environment,
        text=True,
        encoding="utf-8",
    )
    badging = check_identity(signed, tools, environment, version)
    verify_assets(signed, licences, "assets/licenses/")
    print(certificates)
    print(badging)
    # Publish local files only after all validation succeeds. No signing material
    # enters dist; a test key is intentionally different on every invocation.
    publish_candidates(
        [(unsigned, unsigned.name), (signed, signed.name),
         (aabs[0], f"{slug}-{version}-arm64-unsigned.aab")],
        licences,
        "Unsigned APK: signature absent (expected).\n" + certificates + "\n" + badging,
        web=web,
    )


if __name__ == "__main__":
    readable_output()
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--channel", choices=("direct", "play"), default="direct")
    args = parser.parse_args()
    try:
        main(play=args.channel == "play")
    except (
        ReleaseError,
        ET.ParseError,
        OSError,
        ValueError,
        subprocess.SubprocessError,
        zipfile.BadZipFile,
    ) as error:
        sys.exit(f"Android packaging failed: {error}")
