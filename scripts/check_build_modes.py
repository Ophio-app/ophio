#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Build both sides of the personal/standard boundary. Never run or sign the programs."""
from __future__ import annotations

import argparse
import hashlib
import os
from pathlib import Path
import subprocess
import sys
import tempfile

from release_common import (
    ROOT, TARGET_TRIPLES, ReleaseError, checked_web_build, release_environment,
    require_executable_trust,
)


def web_builds(target: Path) -> None:
    client = ROOT / "client"
    target.mkdir(exist_ok=True, parents=True)
    with tempfile.TemporaryDirectory(dir=target, prefix="web-mode-") as directory:
        out = Path(directory)
        build = ["node", "node_modules/vite/bin/vite.js", "build", "--logLevel", "error",
                 "--emptyOutDir", "--outDir", str(out)]
        for setting, public, mode in ((None, "0", "production"), ("1", "0", "production"),
                                      ("0", "1", "production"), ("1", "0", "sim"), (None, "1", "sim")):
            personal = setting == "1"
            env = dict(os.environ, OPHIO_PUBLIC_RELEASE=public,
                       VITE_OPHIO_PERSONAL_SIGNING="0" if personal else "1")
            if setting is None:
                env.pop("OPHIO_PERSONAL_SIGNING", None)
            else:
                env["OPHIO_PERSONAL_SIGNING"] = setting
            subprocess.run([*build, "--mode", mode], cwd=client, env=env, check=True)
            paths, _ = checked_web_build(out, personal)
            print(f"Web {mode}, personal={setting}, public={public}: checked {len(paths)} scripts", flush=True)
        for setting, public in (("1", "1"), ("true", "0"), ("1", "yes")):
            env = dict(os.environ, OPHIO_PUBLIC_RELEASE=public, OPHIO_PERSONAL_SIGNING=setting)
            result = subprocess.run(build, cwd=client, env=env, capture_output=True)
            if not result.returncode or b"OPHIO_" not in result.stderr:
                raise ReleaseError("Vite did not refuse conflicting or invalid build settings")


def companion_builds(target: Path, linux_package: bool) -> None:
    # One target directory, including across the personal-to-public transition:
    # an incomplete Cargo rerun rule must fail this test, not hide in a clean build.
    build = ["cargo", "build", "--release", "--locked", "--offline", "-p", "companion", "--bin", "ophio"]
    if linux_package:
        build += ["--target", TARGET_TRIPLES["linux"]]
        target /= TARGET_TRIPLES["linux"]
    executable = target / "release" / ("ophio.exe" if os.name == "nt" else "ophio")
    # Synthetic certificate fingerprint, never an actual credential.
    os.environ["OPHIO_PERSONAL_CERT_SHA256"] = hashlib.sha256(b"build-mode test input").hexdigest()
    for setting, public in ((None, "0"), ("1", "0"), ("0", "1")):
        os.environ["OPHIO_PUBLIC_RELEASE"] = public
        if setting is None:
            os.environ.pop("OPHIO_PERSONAL_SIGNING", None)
        else:
            os.environ["OPHIO_PERSONAL_SIGNING"] = setting
        env = release_environment("linux") if linux_package else dict(os.environ)
        subprocess.run(build, cwd=ROOT, env=env, check=True)
        require_executable_trust(executable.read_bytes())
        print(f"Computer program personal={setting}, public={public}: checked executable", flush=True)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("component", choices=("companion", "web"))
    parser.add_argument("--linux-package", action="store_true", help="reuse the Linux packaging build flags and cache")
    args = parser.parse_args()
    target = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target")).resolve()
    if args.component == "web":
        web_builds(target)
    else:
        companion_builds(target, args.linux_package)


if __name__ == "__main__":
    try:
        main()
    except (ReleaseError, OSError, subprocess.SubprocessError) as error:
        sys.exit(f"Build-mode check failed: {error}")
