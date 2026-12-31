# Protected Android signing

The official Android signing certificate has this SHA-256 fingerprint:
`2df838f528a3edf7e6450eeac2b584e86820640876448cb5e2844c1cdd4b9516`.
The companion, `public-signing.json` and the offline signing helper must
agree on it. Changing the policy alone cannot authorize a different signer.
A signed APK is not permission to publish.

## The security boundary

Keep release signing separate from building. Use a trusted, isolated environment
that build tools and automation cannot modify or control. A separate directory
or username is not enough if a builder can gain administrator access, replace
the tools or intercept input. Never run builds, install hooks or submitted
executables in the signing environment. Use independently reviewed copies of
`scripts/sign_android.py`, `scripts/release_common.py`, the public policy and
current Android tools. Review the APK before unlocking the key.

Enter credentials only at the trusted signer's interactive prompt, never in
chat, command arguments, environment variables or logs. The helper requires
a terminal to prevent accidental unattended use. Neither a terminal nor a
matching file hash proves the signing environment or artifact is safe.

## Preparing and signing one APK

Build as the ordinary unprivileged build account, without the protected key.
The existing `scripts/package-android.sh` continues to produce unsigned APK/AAB
files and a separate disposable test-signed APK. Never distribute the test copy.

`OPHIO_PUBLIC_RELEASE=1` enables public-preparation checks in packaging. It fails
if personal signing is enabled or the policy does not match both the official
certificate and the companion's public fingerprint. Android public preparation emits
**only unsigned** candidates in `dist/android-public-unsigned/`, never generates
a test key and refuses existing `dist` content, including personal artifacts or
an old `MANIFEST.txt`. The sole exception is an empty, real
`dist/android-public-unsigned/` directory. Symlinked output directories are
rejected before building. Copies are staged first; a manifest-writing failure
rolls back the new candidate. Use a fresh throwaway checkout rather than deleting
valuable existing artifacts. The top-level manifest covers all existing
distribution files, not just the most recent build. These are preparation checks,
not a public release. Without the variable (or with `0`), packaging uses the
local build flow described above.
A misspelled value is refused rather than treated as development mode.

After independent review, copy the unsigned APK and its approved SHA-256 into the
signer's private staging area. The owner must confirm the app identity, version,
source revision, build provenance, licence inventory and hash. A hash supplied by
the same untrusted builder is not independent approval.

The unsigned APK from public packaging is already aligned (packaging runs
`zipalign -P 16 4`), and signing does not move its entries, so it needs no
further alignment before or after signing.

For a file-based keystore, the offline helper takes the following arguments.
All paths are placeholders. It accepts only the official signing certificate.

```sh
python3 /trusted/signing/sign_android.py \
  --input /private/staging/unsigned.apk \
  --input-sha256 APPROVED_LOWERCASE_SHA256 \
  --output /private/staging/signed.apk \
  --build-tools /trusted/android/build-tools/37.0.0 \
  --keystore /private/signing/release.p12 \
  --alias OWNER_CHOSEN_ALIAS \
  --policy /trusted/signing/public-signing.json
```

The helper copies and hashes the input, refuses an already signed APK, aligns it,
asks Android's signer to sign with v2 and v3, rejects debuggable APKs and verifies
both the cryptographic signature and every parsed signer against the approved
certificate. It never chooses a fallback key, overwrites an output, executes a
build, installs anything, starts a service or contacts a publishing endpoint.
Its temporary APKs are removed on normal success or failure. It does not create,
read into Python, back up, rotate or copy the keystore; only `apksigner` opens the
explicitly supplied key. It inherits no Java injection or build environment
variables. The trusted system Java must be available on `/usr/bin:/bin`.

Return only the signed APK, its hash and the public certificate fingerprint to the
build/release account. Close the signing session. Review the final release file
list separately; do not upload an entire development `dist` directory. AAB/store
upload signing and Linux/Windows package signing are not implemented by this
helper. iPhone signing is a separate Apple provisioning process, not this Android
key or script; no iPhone runtime behavior changes here.

To include the signed APK in a public Linux or Windows archive, set
`OPHIO_PHONE_APK` to that file and explicitly set `OPHIO_ANDROID_BUILD_TOOLS` to
an absolute SDK build-tools directory, such as `/trusted/android/build-tools/37.0.0`.
Packaging copies the APK into private temporary storage and uses that directory's
`apksigner` and `zipalign` to verify its cryptographic signature, v3 support,
every parsed v2/v3 signer against the source pin, and 16 KiB page alignment.
The archive receives exactly those verified bytes, even if the original APK is
replaced during or after verification. Missing tools, invalid signatures and
mismatched certificates stop packaging; no test signing or tool-location fallback
is attempted. Personal packaging still performs its existing certificate check
without requiring Android SDK tools.

## Which certificate a build trusts

The companion trusts exactly one certificate, selected at compile time. By
default it trusts the official release certificate for `app.ophio`. A setting
on the installed computer cannot change that choice.

For your own development builds, use the separate `app.ophio.dev` package.
Set both variables in a private environment for the build and packaging steps:

- `OPHIO_PERSONAL_SIGNING=1` selects the development package and certificate. It
  also adds a [trouble log](../../client/src/diagnostics/trouble/PERSONAL-BUILDS.md)
  that public builds leave out.
- `OPHIO_PERSONAL_CERT_SHA256` is the SHA-256 of your development signing
  certificate's DER bytes, not of an APK or keystore. Use exactly 64 lowercase
  hexadecimal characters without colons or whitespace. Verify it independently
  against your existing certificate before building an update. Do not commit it.

Neither setting signs an APK. There is no fallback certificate. Personal builds
reject a missing or malformed fingerprint, the official fingerprint and
`OPHIO_PUBLIC_RELEASE=1`. Without personal signing the development fingerprint
cannot enable development trust. Leave both settings unset for public builds.

`crates/companion/build.rs` tracks changes to the build settings. The companion
checks the selected mode at compile time so injected compiler flags cannot
switch it. `scripts/release_common.py` checks the exact Rust declarations in
`crates/companion/src/phone/mod.rs`, including the public literal, the build
script's private input and the choice between them. Packaging rejects ambiguous
or altered declarations and checks every bundled APK signer against that choice.

Desktop archive assembly checks the same executable bytes it packages. It
requires the selected fingerprint and rejects a personal build containing the
public fingerprint. Public builds reject the development app's launch command
and any known development fingerprint. If the settings differ, rebuild and
package with the same values. This catches stale builds, not deliberate forgery.

## Existing-install rotation remains unfinished

Android's minimum supported version is currently API 29. Updates to an existing
package need the same signing certificate unless a supported proof-of-rotation
lineage is established. Changing a fingerprint does not migrate an installation.
The development and public packages have different application IDs; rotation
does not turn one into the other. Review the lineage's capabilities deliberately,
including whether the old signer retains permissions, shared identity or rollback
capabilities. Do not silently authorize rollback to old signed builds.

For a v3 transition across the currently supported phones, explicitly use
`--rotation-min-sdk-version 28`. The tools' default is API 33 with v3.1; that would
continue using the old signer on Android 10–12. The SDK requires the oldest signer
for v1/v2 when a lineage is supplied. Consequently, a compatible APK can contain
the old certificate in its v2 block and the new one in its v3 block even when the
minimum app API is 29. Retaining v2 therefore keeps an owner-controlled old-key
signing dependency for that artifact format; it does not retire the old key.
A deliberate v3-only distribution would need to change the current verifier's
v2 requirement, rather than silently omitting it.

**The companion is not ready for either transition.**
Each build trusts one certificate, `RELEASE_CERT_SHA256`.
`crates/companion/src/phone/apk.rs` and the packaging mirror
`scripts/release_common.py` require v2 and reject any parsed signer other than
that single certificate. Simply changing the pin still rejects an old-v2/new-v3
APK. Before live rotation, implement and review the intended trust transition
without weakening rejection of unrelated certificates. Cover the download,
embedded phone APK and companion update paths, migration ordering and rollback
behavior. Only then perform owner-approved upgrade tests on representative
supported Android versions, preserving app data and checking signing history.
No device installation or uninstall/reinstall is part of this preparation.

The helper refuses rotated or mixed-signer APKs. It does not create a lineage
or rotate an existing installation.

## Tests and limits

```sh
python3 -m unittest scripts.tests.test_sign_android scripts.tests.test_public_release_verification -v
OPHIO_SIGNING_TEST_SDK=/path/to/sdk \
  python3 -m unittest scripts.tests.test_sign_android scripts.tests.test_public_release_verification -v
```

The second command opts into real SDK 37 signing tests. It generates synthetic
one-day keys under the test process's temporary directory and deletes the entire
fixture afterward. It never locates or reads a real signing key. Tests exercise
fresh-key signing, wrong hash/certificate, already-signed input, output collision,
unattended refusal and an actual synthetic v3 lineage. They verify the rotated
fixture with the Android tools at APIs 29, 32 and 33 and demonstrate that the
current companion packaging check and fresh-key helper reject the mixed signers.
Public archive tests also reject tampered signed payloads despite unchanged
certificate bytes, refuse unavailable tools, and verify that both host archives
keep the checked bytes when the source APK is replaced. Source-pin tests cover
commented and string-contained fake declarations and ambiguous or malformed pins.
These tool checks are **not** proof of an on-device update, secure key storage,
actual key rotation or release readiness.
