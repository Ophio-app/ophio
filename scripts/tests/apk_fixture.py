# SPDX-License-Identifier: Apache-2.0
"""Android apps whose signing blocks name chosen certificates, as
crates/companion/src/phone/apk.rs's tests build them."""
from __future__ import annotations

import base64
import hashlib
import io
from pathlib import Path
import zipfile

V2, V3, V31 = 0x7109871A, 0xF05368C0, 0x1B93AD61


def prefixed(part: bytes) -> bytes:
    return len(part).to_bytes(4, "little") + part


def signer(certificate: bytes, v3: bool) -> bytes:
    versions = (28).to_bytes(4, "little") + (36).to_bytes(4, "little") if v3 else b""
    signed = prefixed(prefixed(prefixed(b"digest"))) + prefixed(prefixed(certificate)) + versions + prefixed(b"")
    body = prefixed(signed) + versions + prefixed(prefixed(b"signature")) + prefixed(b"public key")
    return prefixed(body)


SCRIPT_KEY = b"/assets/standard-entry-a1b2c3d4.js"
SCRIPT_CSP = b"'sha256-" + base64.b64encode(hashlib.sha256(b"start()").digest()) + b"'"
STANDARD_WEB = ({SCRIPT_KEY}, {SCRIPT_CSP})


def add_phone_shell(archive: zipfile.ZipFile, personal: bool = False, *, bundle: bool = False, play: bool = False) -> None:
    key = SCRIPT_KEY.replace(b"standard-", b"personal-") if personal else SCRIPT_KEY
    prefix = "base/" if bundle else ""
    for abi in (("arm64-v8a", "x86_64") if play else ("arm64-v8a",)):
        archive.writestr(zipfile.ZipInfo(f"{prefix}lib/{abi}/libphone_shell.so"), key + SCRIPT_CSP)



def app(pairs: list[tuple[int, bytes]] | None, comment: bytes = b"", *, personal: bool = False) -> bytes:
    buffer = io.BytesIO()
    with zipfile.ZipFile(buffer, "w") as archive:
        add_phone_shell(archive, personal)
    raw = buffer.getvalue()
    # Insert the APK signing block just before the ZIP's central directory,
    # and update the directory offset in the end-of-directory record.
    original = int.from_bytes(raw[-6:-2], "little")
    out = raw[:original]
    if pairs is not None:
        body = b"".join((len(value) + 4).to_bytes(8, "little") + id.to_bytes(4, "little") + value for id, value in pairs)
        length = (len(body) + 24).to_bytes(8, "little")
        out += length + body + length + b"APK Sig Block 42"
    directory = len(out)
    out += raw[original:-6]
    return out + directory.to_bytes(4, "little") + len(comment).to_bytes(2, "little") + comment


def signed_app(certificate: bytes, *, personal: bool = False) -> bytes:
    """An app signed in v2 and v3 by `certificate`."""
    return app([(V2, prefixed(signer(certificate, False))), (0x42727A6E, b"padding"), (V3, prefixed(signer(certificate, True)))], personal=personal)


def certificate_digest(certificate: bytes) -> str:
    return hashlib.sha256(certificate).hexdigest()


def companion_pins(public: str) -> str:
    """The companion source's public pin and build-time choice."""
    return (
        f'const PUBLIC_CERT_SHA256: &str =\n    "{public}";\n'
        'const PERSONAL_CERT_SHA256: &str = ::core::env!("OPHIO_COMPILED_PERSONAL_CERT_SHA256");\n'
        "pub const RELEASE_CERT_SHA256: &str = if ::core::cfg!(ophio_personal_signing) {\n"
        "    PERSONAL_CERT_SHA256\n} else {\n    PUBLIC_CERT_SHA256\n};\n"
    )


def name_release_certificate(root: Path, certificate: bytes) -> None:
    """Give a fixture repository `certificate` as the public release key."""
    source = root / "crates/companion/src/phone/mod.rs"
    source.parent.mkdir(parents=True, exist_ok=True)
    source.write_text(companion_pins(certificate_digest(certificate)), encoding="utf-8")
