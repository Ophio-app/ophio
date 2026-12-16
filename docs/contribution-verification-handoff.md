# Verifying a Clankerhub contribution

Øphio checks that the handoff bytes match the packet and that the rule files
match their recorded digests. It does not automatically authenticate the
publisher or check whether a packet or listing has been revoked. The person
checks the current Clankerhub listing and approves each preparation, resume or
reopen. Opening a link or reading a rule file is not approval.

## Check the current listing

1. Open the handoff in Øphio and choose **Review rules**. If the paired
   computer supports rule previews, use **Read** to inspect the pinned
   files before trusting them. Øphio displays them as text and does not run them.
2. Open the game's current listing on Clankerhub separately. Compare the game,
   release, source repository, full Git revision and handoff SHA-256 fingerprint
   with what Øphio shows. Compare every digit of the fingerprint even if the
   display groups it for readability. The fingerprint covers the exact handoff
   bytes, including the references and digests for the rule files.
3. If the listing or fingerprint is missing, cannot be checked, or does not
   match, do not approve. Get a fresh handoff from the current listing instead
   of changing the packet or relying on an earlier check.
4. If they match and you want to prepare the source, confirm that you checked
   the listing, then choose **Trust rules and get source**. The local approval
   lasts at most five minutes and cannot outlive the packet. Check again if it
   expires, and on a later resume or reopen. Øphio does not remember rule trust.

A successful preparation creates or reopens a managed project. It does not run
setup, start a task or enable a queue. An existing project's queue is unchanged.
See [opening a game](contribution-ui.md) for the phone screens and
[the receiver contract](contribution-import.md) for commands and authority.

## What each check establishes

| Check | What it establishes |
| --- | --- |
| Authenticated phone-to-computer connection | The device and receiving computer are paired, and the request has the required local permissions. This says nothing about who made the link. |
| Exact handoff SHA-256 | The retrieved bytes match the fingerprint supplied by the packet. A matching fingerprint from the packet alone does not prove the listing is genuine or current. |
| Pinned source revision and rule digests | The receiver verifies that the acquired source matches the reviewed revision and that rule bytes match the handoff. This does not endorse those rules. |
| Current listing comparison and local approval | The person attests to a fresh comparison and consents to preparation. The receiver checks the approval's time and binding to the exact packet, handoff and source. It does not contact an issuer to validate the attestation. |

[Delivery](contribution-delivery.md) is one-way. There is no separately listed
fingerprint for the short-lived packet made on each Open action; the receiver
checks its lifetime and its binding to the handoff. Neither a launch nor a
prepared result establishes current publisher authentication.

## Repeatable checks

From the source root, with the build and client dependencies installed:

```sh
cargo test --locked -p services contribution::
npm --prefix client test -- src/platform/contributionLinks.test.ts src/platform/contributionLaunch.test.tsx src/screens/contribute/contribution.test.tsx
```

The Rust tests exercise the receiver with synthetic source and publisher
approvals. The client tests cover link parsing, delivery, manual approval and
recovery. They do not establish live publisher authentication or qualify either
phone's native link or camera handling. To check a real integration, use a
current listing and installed phone and computer builds. Check both a direct
phone link and a computer-displayed QR code, first preparation and reopening,
and confirm that the rules screen tells the person not to approve if the listing
has a missing or mismatched fingerprint. Record the tested build and platform
separately from fixture results.

## Requirements for any future automatic verifier

There is no configured automatic verifier in this flow. A future design would
need an independently configured trust anchor, not an authority URL or key
supplied by the handoff or game. It would need to authenticate the issuer, bind
fresh evidence to the exact packet and handoff bytes and the current listing,
and reject invalid, expired, withdrawn or revoked records. Cached success or an
unavailable verifier must not be presented as current verification.

Publisher authentication must remain separate from consent to use the rules.
Neither should grant execution authority. Any future saved consent would need
an explicit grant and revocation mechanism, scoped to the authenticated person,
publisher, source revision, rule digests and selected computer and folder. A
change in those bindings must not silently reuse the old consent.
