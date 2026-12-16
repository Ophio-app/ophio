<!-- SPDX-License-Identifier: Apache-2.0 -->
# Preparing the iPhone app for TestFlight

The iPhone package uses bundle identifier `app.ophio`, version `0.4.0`, and
requires iOS 16 or later. Its file name is `Ophio`; the home-screen name is
Øphio. Do not change the bundle identifier between builds: Apple uses it to
identify the app, and changing it also changes the app's local storage and
Keychain identity.

These instructions prepare a package. They do not establish an Apple account,
pay for membership, publish the app, or prove that it works on a real iPhone.
Simulator builds remain free of signing and App Store Connect requirements.

## What is included

- `client/src-tauri/Info.ios.plist` explains camera access for pairing,
  microphone access for voice input, Face ID for app unlocking and confirmation,
  and local-network access to the user's computer. Notifications have their
  own system prompt and no usage-description key. File selection uses the
  system document picker, not unrestricted Photos access. No Photos, contacts,
  location, Bluetooth, or speech-recognition permission is requested.
- `PrivacyInfo.xcprivacy` is a root bundle resource, included by the custom
  `ios-project.yml` Xcode template. Ordinary Tauri `bundle.resources` go inside
  `assets/`, which is not the right location for the app's privacy manifest.
  The template follows the pinned Tauri CLI 2.12.0 template with one added
  resource; compare it with upstream when updating that dependency. It declares no tracking.
  Required-reason declarations cover app-only preferences (`CA92.1`), metadata
  of app-container files (`C617.1`), and runtime interval timers (`35F9.1`).
  There is no disk-space declaration because the app does not check free space.
- The privacy manifest conservatively discloses optional reviewed problem
  reports: crash information, diagnostics, screenshots, recent product
  interactions, support text, other user content, and the per-installation
  public key for direct reporting. These are used only for app functionality. They are marked linked because a report's
  text or screenshot can identify its author. It does not declare that all
  conversations are collected by the developer. Ordinary content goes to the
  user's own computer; reports go only to a configured intake after the user
  chooses to send them. See [Problem reports](reports.md). Confirm the shipped
  intake configuration and actual data collection before completing Apple's
  privacy questionnaire. The manifest does not replace that questionnaire or
  a published privacy policy.
- `icons/ios-source.png` and `icons/ios/` contain the existing brand artwork on
  an opaque, full square. Apple supplies its own rounded mask. The store icon
  is 1024 pixels square, and the set covers iPhone and iPad sizes. Regenerate
  them with `python3 client/src-tauri/icons/build.py --ios-only`; this needs
  `rsvg-convert` and does not change Android or computer icons.

## Check without an Apple account

From the repository root:

```sh
python3 scripts/sign_ios.py check
python3 -m unittest scripts.tests.test_sign_ios
```

The tests run on Linux too. They check metadata, privacy inclusion, icon sizes
and lack of alpha channels, archive rejection, and export/upload boundaries.
They do not test Xcode, Apple signing, or Apple's acceptance of the upload.

## Assign a build and answer export compliance

Each upload needs a new build number, even when its version is unchanged.
The checked-in build `1` is only a starting point for local builds. Check the
last build in App Store Connect, choose a greater number, and record the
version, build number, source commit, Xcode version, and result with the
release evidence. The helper accepts whole numbers from 1 through 9999 and
never asks Apple to change them automatically. It does not reserve a number
or query Apple, so coordinate concurrent release builds.

**Do not assume an encryption exemption.** The phone contains Rust TLS
(`rustls` and `ring`) and Ed25519 authentication (`ed25519-dalek`), in addition
to Apple's own security APIs. It is not an operating-system-encryption-only
app. Complete Apple's export-compliance questionnaire for these algorithms
and the intended countries, including its France questions. Use `exempt` only
when the resulting determination permits it. Use `non-exempt` otherwise, and
supply Apple's approval code if its questionnaire requires documentation.
A build can still need review in App Store Connect; a local check cannot
provide a legal export classification.

Create a fresh output directory outside the checkout. For example, **only
after a non-exempt determination**, prepare build 2:

```sh
python3 scripts/sign_ios.py prepare --build-number 2 \
  --encryption non-exempt --output "$TMPDIR/ophio-ios-build-2"
```

For an approved exemption, replace `non-exempt` with `exempt`. For required
approved documentation, add `--encryption-code` with Apple's compliance code.
This is an app compliance reference, not a private API key. The command writes
a release configuration, a merged property list with
`ITSAppUsesNonExemptEncryption`, and a receipt. It never contacts Apple or
reads a signing key. An existing output directory is refused.

## Build and inspect on a Mac

Use a fresh clone and temporary Cargo target folder, with a current supported
Xcode installed. Apple currently requires iOS apps to be built with Xcode 26
or later; check the linked requirements again before uploading. Install the
project's JavaScript dependencies and iOS Rust target. With Xcode 27, also
run `rustup component add llvm-tools` before the first build. The pinned
`swift-rs` dependency uses its `llvm-objcopy` to keep the Swift plugin
entry points visible to Rust. If a build already failed with missing Swift
symbols, restart from a clean temporary Cargo target directory after
installing the component. The recommended first upload archives without signing, then lets Xcode automatically provision and
cloud-sign during export using the enrolled team's API key. It does not require
a separately supplied certificate, private signing key, or provisioning profile.
Use the team's identifier through `APPLE_DEVELOPMENT_TEAM` for Tauri and
`OPHIO_IOS_TEAM_ID` for the export helper, never in tracked configuration.
The legal entity, seller information, review contacts, and account identifiers
stay in protected environment settings or App Store Connect, not this repository.
No team ID, API key, or signing identity is required for the simulator.

### Set the computer companion links

Export both public URLs in the same shell before any `npm run tauri ios build`
command, including an unsigned archive or a [simulator build](../packaging/ios/INSTALL.md).
If following the simulator guide, set these after its environment setup.

```sh
export VITE_OPHIO_DOWNLOAD_URL="https://ophio.app/download/"
export VITE_OPHIO_CHECKSUM_URL="https://ophio.app/download/#checksums"
```

These URLs match the published Android build and are for the **computer
companion**, not for distributing the iPhone
app. The iOS build uses the `VITE_` names directly; the Android packager instead
copies them from `OPHIO_DOWNLOAD_URL` and `OPHIO_CHECKSUM_URL`. The phone app
embeds the links when it builds the frontend. Without the download setting,
Welcome tells users to ask whoever supplied the app for an archive; without
the checksum setting, it does not offer a checksum link. Changing either
setting requires a rebuild.

Before archiving, you can verify the release frontend from `client/` after
installing dependencies. The build must succeed, and both searches must print
a JavaScript file under `dist/assets`:

```sh
npm run build &&
  grep -rFl --include='*.js' 'https://ophio.app/download/' dist/assets &&
  grep -rFl --include='*.js' 'https://ophio.app/download/#checksums' dist/assets
```

On a fresh simulator install, open **Get Øphio for your computer** on Welcome
and look for **Open download page** and **Check the archive checksum**.

### Archive and export

For the recommended automatic-signing route, arrange the protected settings
listed below, then map them to the names used by the pinned Tauri CLI. These
are the same team and API key, not a second set of credentials:

```sh
export APPLE_DEVELOPMENT_TEAM="$OPHIO_IOS_TEAM_ID"
export APPLE_API_KEY_PATH="$OPHIO_ASC_KEY_PATH"
export APPLE_API_KEY="$OPHIO_ASC_KEY_ID"
export APPLE_API_ISSUER="$OPHIO_ASC_ISSUER_ID"
```

From `client/`, initialize the generated project and build using the prepared
configuration (replace the example paths with the actual preparation folder).
Keep the working directory and logs private: Tauri lets Xcode print its signing
diagnostics.

```sh
umask 077
npm ci --no-audit --no-fund
npm run tauri ios init -- --ci
python3 ../scripts/sign_ios.py stage-project
npm run tauri ios build -- --ci --target aarch64 \
  --config "$TMPDIR/ophio-ios-build-2/tauri.release.json" \
  --export-method app-store-connect
```

Run `stage-project` before **every** release build, including when reusing an
initialized project. It copies the 18 brand icons into the generated catalog
while preserving its `Contents.json`, and removes encryption answers inherited
from earlier releases. Tauri then merges the newly prepared release answer.
Its merge does not delete omitted keys, so skipping staging can retain an old
approval code. Staging also sets Xcode to export locally without changing the
version or build number. The ordinary iOS build hook only refreshes the icons:
it runs after Tauri merges the release answer and export options. Neither form
needs credentials or network access.

With those API settings, Tauri 2.12.0 intentionally skips normal archive
signing, temporarily signs the archived app executable to preserve its
entitlements, and passes the team API credentials and
`-allowProvisioningUpdates` to Xcode for local export. Tauri creates the
short-lived signing setup itself. Xcode can contact Apple and use the team's
cloud-managed distribution certificate when no local certificate is available,
but this command does not upload the binary. This route needs live Mac and
account verification. Keep the `.xcarchive` from `client/src-tauri/gen/apple/build/`
and the IPA from its `arm64/` subfolder.
If an existing `gen/apple/` project predates these resources or icons, regenerate
that ignored project first; preserve any uncommitted local changes separately.

For an account-free device compile check, omit all Apple credentials and use
`--archive-only --no-sign` instead of `--export-method app-store-connect`.
That produces an unsigned archive, not an installable TestFlight package.
Unlike the complete API-authenticated build above, that shortcut skips Tauri's
entitlement-preserving temporary signature. Do not substitute it for the
recommended first-upload route or assume every capability will survive direct
export of a raw unsigned archive. Tauri still passes Xcode the option to allow
provisioning updates, so run this check on a Mac with no configured signing
account if it must be account-free. Simulator instructions remain unchanged.

Before any upload, inspect the archive in Xcode Organizer. Generate its
privacy report and check included third-party SDK manifests and required
reasons too; a source scan cannot establish every linked dependency's use.
In particular, `ring` includes BoringSSL-derived code but does not include a
privacy manifest. Verify how Apple treats that dependency in the actual
submission before relying on the package.
Verify the app's root `PrivacyInfo.xcprivacy`, compiled icon catalog, bundle
identifier, version, selected build number, permission wording, local-network
exception, and the actual export-compliance answer. From the repository root,
compare the archive with the preparation folder used for that build:

```sh
python3 scripts/sign_ios.py check-archive --archive /path/to/Ophio.xcarchive \
  --prepared "$TMPDIR/ophio-ios-build-2"
```

The check refuses simulator bundles, mismatched archive metadata, missing
privacy resources or icons, and a build number or export-compliance answer
that differs from preparation. `--prepared` is optional for inspection and
required for export and upload. It cannot replace Xcode's
validation or a real-device test. On a real iPhone, test installation, pairing,
local-network refusal and recovery, microphone and camera refusal and recovery,
Face ID/app lock, backgrounding, reconnect, file selection, and problem reports.
Use synthetic data. Simulator permission checks alone do not qualify these.

## Optional export and separately approved upload

The helper can export an existing device archive again without rebuilding it.
Use the archive from the complete API-authenticated Tauri build above so its
entitlements have been preserved:

```sh
python3 scripts/sign_ios.py export --archive /path/to/Ophio.xcarchive \
  --prepared "$TMPDIR/ophio-ios-build-2" --output "$TMPDIR/ophio-ios-export-2"
```

Set `OPHIO_IOS_TEAM_ID` beforehand. For the recommended first-upload route,
provide the three API-key settings below too. The helper requests automatic
signing and passes `-allowProvisioningUpdates` plus API-key authentication to
Xcode. Xcode can create or download the allowed provisioning assets and use
Apple's cloud-managed distribution certificate; no manual signing assets are
an additional input. The helper does not reject an unsigned archive before
Xcode can sign it when API authentication is present. However, it does not
reconstruct missing entitlements or replace Tauri's temporary-signature step;
raw unsigned-archive export remains unverified on a Mac.

The key must belong to the enrolled organization and have permission for both
distribution/cloud signing and provisioning, not just uploading binaries. The
account owner must grant the necessary Certificates, Identifiers & Profiles
and cloud-certificate access where required. Current agreements and membership
must be active, the explicit app identifier must be usable by that team, and
the App Store Connect app record must exist before upload. A restricted key,
missing permission, certificate quota, or unfinished enrollment can make Apple
reject automatic signing; these are account conditions, not a hidden requirement
to deliver a manually generated certificate. This route still needs its first
live Mac/Apple verification. Do not silently fall back to another account or
ask for an Apple password.

Without API credentials, local export requires an already signed automatic-
signing archive and installed signing assets. Xcode ignores the automatic
signing option for archives signed manually; this helper does not support that
route. If any API-key setting is present, all three must be set and nonempty.

For authenticated export or upload, set these outside Git:

- `OPHIO_ASC_KEY_PATH` points to the App Store Connect `.p8` private key file,
  readable only by its owner. Never put the file or its contents in Git,
  documentation, command arguments, or chat.
- `OPHIO_ASC_KEY_ID` identifies that key.
- `OPHIO_ASC_ISSUER_ID` identifies the issuer of the team API key. This helper
  uses a team key, not an individual API key.

Use the minimum App Store Connect role and account permissions that cover the
chosen upload and automatic-signing operations. The helper
passes the key's file path to Xcode, not its contents, and never prints the
tool's account/signing output. Upload is an external action and needs separate
owner approval. **Only after that approval**, run:

```sh
python3 scripts/sign_ios.py upload --archive /path/to/Ophio.xcarchive \
  --prepared "$TMPDIR/ophio-ios-build-2" \
  --output "$TMPDIR/ophio-ios-upload-2" --confirm-upload
```

`export` cannot upload: its Xcode destination is explicitly `export`. Only the
separate `upload` command uses destination `upload`. It requires API credentials
and the confirmation flag, which is a guard against mistakes, not a substitute
for approval. Neither command changes the version or build number. A successful
upload means Apple received it, not that processing or beta review succeeded.
If the upload command fails, check App Store Connect before retrying; it may
have received the build before the failure. Each command creates a fresh
private output directory outside the checkout, with any Xcode files in `xcode/`
and package hashes in the receipt if an IPA is produced. Keep evidence privately,
then remove the throwaway clone and Cargo build folder after installation has
been verified.

## Owner's App Store Connect checklist

1. Enroll the intended legal entity in the Apple Developer Program if it is not
   already enrolled, and approve its fee and current agreements. These steps
   need the account owner's login and, where required, two-factor verification.
2. Register the explicit identifier `app.ophio` and create the iOS app record.
   Confirm the name is available in that account. Do not choose a different
   identifier silently if it is unavailable.
3. Supply the team ID and a team API key authorized for automatic provisioning,
   distribution/cloud signing, and upload. Save it in protected storage outside
   this repository. No manually supplied certificate or profile is required
   for the intended API-key route. Never send the private key in chat.
4. Complete export compliance for the bundled cryptography and intended
   countries. Submit any required documents and keep Apple's approval code.
5. Use the existing public privacy-policy URL, `https://ophio.app/privacy/`,
   and give accurate App Privacy answers based on the exact shipped reporting
   configuration. Confirm the policy still matches that configuration.
   Complete age rating, rights, and any other required app information without
   inventing legal answers.
6. Approve the particular upload. After processing, check warnings and missing
   compliance, then configure TestFlight beta information and review contact
   details. Provide safe reviewer instructions and a reviewable pairing setup;
   do not give reviewers personal credentials or a private live computer.
7. Choose the testers. External testing requires Apple's beta review; creating
   a public TestFlight invitation or inviting other people also needs approval.
   Verify installation and the core journeys on a real iPhone before claiming
   real-device readiness.

No account enrollment, payment, upload, invitations, or real-iPhone testing is
performed by these preparation changes.

## External TestFlight information to prepare

These fields are separate from successfully uploading a binary. An internal
team test does not prove external beta review is complete. The following is a
private preparation checklist and draft wording, not an approved submission.
Keep actual personal review-contact details and any demo credentials in protected
environment settings or App Store Connect, never a tracked metadata file.

- **Privacy policy:** `https://ophio.app/privacy/` is already public. It returned
  HTTP 200 at that exact URL when checked on 2026-11-17. It discusses local
  encrypted phone-to-computer connections, provider accounts, optional voice,
  local records, and optional reviewed reports. Confirm it covers the shipped
  iPhone reporting destination and retention/deletion practices; its existence
  alone does not certify legal completeness.
- **Beta App Description:** Apple requires this. A factual draft for approval:
  “Ophio connects your iPhone to your own computer so you can work with your
  coding assistants, review tasks, use a terminal, and inspect your computer's
  screen. This is an experimental iPhone beta and requires the Ophio computer
  companion. Background alerts while the iPhone app is closed and sharing into
  the app from other iPhone apps are not available in this beta.” Verify the
  advertised journeys on the actual candidate before using this wording.
- **Feedback Email:** Supply a monitored email address. Apple uses this field
  for TestFlight feedback and as the reply-to address for tester invitations.
  Choose an owner-approved working mailbox. The public website lists a security
  mailbox, not a general TestFlight
  feedback address; do not repurpose it or assume an unverified support alias
  works. The in-app report form does not replace this email field.
- **What to Test:** For each build, explain its changes and known limits. Ask
  testers to check installation, fresh pairing with the companion, Chat and Tasks,
  terminal input, the remote picture, local-network refusal/retry, microphone
  and camera refusal/retry, app lock, backgrounding/reconnect, and reports using
  synthetic content. Mention iOS 16 as the installation minimum, not a claim
  that every supported device has been tested.
- **Review contact:** Supply the organization's actual first/last name, email,
  and reachable phone number in international format. Keep these out of Git.
  Review contact and tester feedback address serve different purposes.
- **Review notes and access:** Explain that there is no separate Ophio user
  account; useful work requires pairing with a computer and access to a coding
  assistant there. Give a step-by-step, genuinely reachable, isolated demo setup
  containing only synthetic files, with no personal computer, private network
  address, or personal provider credential exposed. A normal short-lived pairing
  offer is not a durable reviewer login. If an account is needed for the demo,
  provide a dedicated non-expiring review account through App Store Connect.
  Do not claim a reviewer demo already exists: arranging this safe, repeatable
  access is still required before external beta submission.
- **Optional links and content:** Use `https://ophio.app/` for the public product
  page and `https://ophio.app/docs/` for instructions where relevant. Supply any
  required localized beta text, copyright and licensing information. Review
  the invitation experience; do not assume released App Store screenshots or
  a category already exist for this first beta. Do not invent seller identity,
  review-contact details, or legal statements.
- **After processing:** Resolve export-compliance and processing warnings, select
  the build and external group, submit it to TestFlight App Review, and wait for
  the required approval before distribution. Tester invitations and public
  invitation links are separately approved actions. TestFlight builds expire;
  do not represent them as permanent App Store distribution.

## References

- [Pinned Tauri API-authenticated archive/export implementation](https://github.com/tauri-apps/tauri/blob/tauri-cli-v2.12.0/crates/tauri-cli/src/mobile/ios/build.rs).
- [Cloud-managed distribution certificates](https://developer.apple.com/help/account/certificates/cloud-managed-certificates/).
- [Provide external beta test information](https://developer.apple.com/help/app-store-connect/test-a-beta-version/provide-test-information/).
- [Review contact, notes, and demo sign-in information](https://developer.apple.com/help/app-store-connect/reference/app-review-information).
- [Upload builds and current Xcode requirements](https://developer.apple.com/help/app-store-connect/manage-builds/upload-builds/).
- [Upcoming upload requirements](https://developer.apple.com/news/upcoming-requirements/).
- [Export compliance overview](https://developer.apple.com/help/app-store-connect/manage-app-information/overview-of-export-compliance/).
- [Required-reason APIs and approved reasons](https://developer.apple.com/documentation/bundleresources/app-privacy-configuration/nsprivacyaccessedapitypes/nsprivacyaccessedapitype).
- [Privacy manifests](https://developer.apple.com/documentation/bundleresources/privacy-manifest-files).
- [App privacy details](https://developer.apple.com/app-store/app-privacy-details/).
- [TestFlight overview](https://developer.apple.com/help/app-store-connect/test-a-beta-version/testflight-overview/).
