# SPDX-License-Identifier: Apache-2.0
"""Build-mode checks on real code and small synthetic Tauri payloads, without a phone."""
from __future__ import annotations

import base64
import hashlib
import io
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest
import zipfile

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import ci_plan
from release_common import (
    ROOT, WEB_TRACES, ReleaseError, checked_web_build, require_android_web, require_embedded_web,
)


def archive(files: dict[str, bytes]) -> bytes:
    out = io.BytesIO()
    with zipfile.ZipFile(out, "w", zipfile.ZIP_DEFLATED) as zipped:
        for name, data in files.items():
            zipped.writestr(name, data)
    return out.getvalue()


def csp(script: bytes) -> bytes:
    return b"'sha256-" + base64.b64encode(hashlib.sha256(script).digest()) + b"'"


class EmbeddedWebTests(unittest.TestCase):
    def build(self, personal: bool):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        dist = Path(temp.name)
        (dist / "assets").mkdir()
        mode = "personal" if personal else "standard"
        entry = f"/assets/{mode}-entry-x0A123_4.js"
        chunk = f"/assets/{mode}-lazy-Yq-12345.js"
        (dist / "index.html").write_text(f'<script src="{entry}"></script>', encoding="utf-8")
        (dist / entry[1:]).write_bytes(b"start();\r\n")
        lazy = b"load();" + (b";".join(WEB_TRACES) if personal else b"")
        (dist / chunk[1:]).write_bytes(lazy)
        # Only asset names and CSP hashes appear in a compressed native build.
        data = b"\0".join([entry.encode(), chunk.encode(), csp(b"start();\n"), csp(lazy)])
        return dist, data, dist / chunk[1:]

    def test_all_embedded_script_keys_and_hashes_must_match_in_both_modes(self):
        for personal in (True, False):
            dist, data, chunk = self.build(personal)
            web = checked_web_build(dist, personal)
            self.assertEqual(len(web[0]), 2)
            self.assertEqual(len(web[1]), 2)
            require_embedded_web(data, personal, web)
            for missing in data.split(b"\0"):
                with self.subTest(personal=personal, missing=missing), self.assertRaises(ReleaseError):
                    require_embedded_web(data.replace(missing, b""), personal, web)
            with self.assertRaises(ReleaseError):
                require_embedded_web(data, not personal)
            with self.assertRaises(ReleaseError):
                require_embedded_web(data + b"/assets/standard-unexpected-abcd0102.js", personal, web)
            # A changed chunk with its old file name is not the checked script.
            chunk.write_bytes(chunk.read_bytes() + b"changed()")
            with self.assertRaisesRegex(ReleaseError, "embedded scripts differ"):
                require_embedded_web(data, personal, checked_web_build(dist, personal))

    def test_native_strings_are_neither_web_assets_nor_proof_of_a_personal_build(self):
        dist, data, chunk = self.build(True)
        web = checked_web_build(dist, True)
        native = b"\0".join(WEB_TRACES)
        for payload in (native, native + data.split(b"'sha256-")[0]):
            with self.subTest(payload=payload), self.assertRaises(ReleaseError):
                require_embedded_web(payload, True, web)
        chunk.write_bytes(b"load();")
        (dist / "evidence.txt").write_bytes(native)
        with self.assertRaisesRegex(ReleaseError, "incomplete"):
            checked_web_build(dist, True)
        dist, data, _ = self.build(False)
        for trace in (b"trouble_batch", b"trouble_log_v1"):
            with self.assertRaisesRegex(ReleaseError, "Personal build content"):
                require_embedded_web(data + trace, False, checked_web_build(dist, False))

    def test_a_stray_asset_or_stale_index_makes_a_standard_build_invalid(self):
        dist, _, _ = self.build(False)
        for name, data in (("assets/personal-old-abcd0012.js", b"foo()"), ("entry.js.map", b"tap_nothing"),
                           ("old.js", b"foo()"), ("index.html", b'<script src="/not-the-checked-entry.js"></script>')):
            with self.subTest(name=name):
                path = dist / name
                path.write_bytes(data)
                with self.assertRaises(ReleaseError):
                    checked_web_build(dist, False)
                path.unlink()

    def test_apk_direct_bundle_and_both_play_architectures_are_checked(self):
        for personal in (True, False):
            dist, data, _ = self.build(personal)
            web = checked_web_build(dist, personal)
            for bundle, play in ((False, False), (True, False), (True, True)):
                with self.subTest(personal=personal, bundle=bundle, play=play):
                    prefix = "base/" if bundle else ""
                    arm = prefix + "lib/arm64-v8a/libphone_shell.so"
                    other = prefix + "lib/x86_64/libphone_shell.so"
                    files = {arm: data, other: data} if play else {arm: data}
                    def check(entries):
                        require_android_web(archive(entries), personal, web, bundle=bundle, play=play)
                    check(files)
                    with self.assertRaises(ReleaseError):
                        check({})
                    with self.assertRaises(ReleaseError):
                        check({**files, (other if play else arm): data.replace(b"Yq-12345", b"XX123456")})
                    with self.assertRaises(ReleaseError):
                        check({**files, "lib/unexpected/libphone_shell.so": data})
                    if not personal:
                        with self.assertRaisesRegex(ReleaseError, "Personal build content"):
                            check({**files, "classes.dex": b"trouble_saved"})


@unittest.skipUnless(shutil.which("rustc"), "Rust is needed for the Tauri compiler guard")
class NativeBuildTests(unittest.TestCase):
    def test_build_script_and_compiler_refuse_wrong_modes_and_injected_flags(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        root = Path(temp.name)
        native = root / "src-tauri"
        native.mkdir()
        dist = root / "dist"
        (dist / "assets").mkdir(parents=True)
        (dist / "index.html").write_bytes(b"fixture")
        entry = dist / "assets/standard-entry-a1010234.js"
        entry.touch()
        # Use the actual build script up to the Tauri dependency and the actual
        # const assertion. This needs neither a mobile SDK nor any Rust crates.
        source = ROOT / "client/src-tauri"
        code = (source / "build.rs").read_text(encoding="utf-8").split("fn main() {")[0]
        (native / "guard.rs").write_text(code + "fn main() { configure_build_mode(); }", encoding="utf-8")
        assertion = (source / "src/lib.rs").read_text(encoding="utf-8").split("pub mod alerts;")[0]
        (native / "check.rs").write_text(assertion, encoding="utf-8")
        guard = native / ("guard.exe" if os.name == "nt" else "guard")
        subprocess.run(["rustc", "--edition=2024", "guard.rs", "-o", str(guard)], cwd=native, check=True)
        env = {k: v for k, v in os.environ.items() if not k.startswith("OPHIO_")}
        for setting, public, success in ((None, "1", True), ("0", "0", True), ("1", "0", False),
                                         ("1", "1", False), ("yes", "0", False), ("0", "no", False)):
            with self.subTest(personal=setting, public=public):
                settings = {"OPHIO_PUBLIC_RELEASE": public}
                if setting is not None:
                    settings["OPHIO_PERSONAL_SIGNING"] = setting
                result = subprocess.run([str(guard)], cwd=native, env=env | settings, capture_output=True)
                self.assertEqual(result.returncode == 0, success, result.stderr)
                self.assertNotIn(b"cargo:rustc-cfg=ophio_personal_signing", result.stdout if success else b"")
        entry.rename(dist / "assets/personal-entry-a1010234.js")
        result = subprocess.run([str(guard)], cwd=native, env=env | {"OPHIO_PERSONAL_SIGNING": "1"}, capture_output=True, check=True)
        self.assertIn(b"cargo:rustc-cfg=ophio_personal_signing", result.stdout)
        self.assertIn(b"cargo:rustc-env=OPHIO_COMPILED_PERSONAL_SIGNING=1", result.stdout)
        for compiled, injection in (("0", False), ("1", True), ("0", True), ("1", False)):
            command = ["rustc", "--edition=2024", "--crate-type=lib", "--emit=metadata", "check.rs"]
            if injection:
                command += ["--cfg", "ophio_personal_signing"]
            result = subprocess.run(command, cwd=native, env=env | {"OPHIO_COMPILED_PERSONAL_SIGNING": compiled}, capture_output=True)
            self.assertEqual(result.returncode == 0, (compiled == "1") == injection, result.stderr)


class BuildSelectionTests(unittest.TestCase):
    def test_build_matrix_runs_when_the_gated_code_changes(self):
        for name in ("crates/companion/build.rs", "crates/companion/src/trouble.rs", "crates/companion/src/trouble/events.rs"):
            with self.subTest(name=name):
                self.assertIn("package-linux", ci_plan.needs(name, set(), {"package-linux"}))
