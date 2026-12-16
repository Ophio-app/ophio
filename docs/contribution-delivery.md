# Clankerhub delivery to the phone

Øphio accepts a one-way handoff opened by the person. On Android or iPhone, a
web page can open `ophio-contribution://open/v1`. A computer browser can show
that same link as a QR code, which the person scans in Øphio with
Tasks → New → Scan a Clankerhub code. The paired computer fetches the referenced
handoff through the authenticated control connection. There is no local browser
listener, service discovery, admin-token sharing, hosted relay or new public
endpoint.

A desktop browser cannot deliver the handoff directly to the paired computer
or send a phone notification. The transport does not reply to Clankerhub. Show
instructions to continue in Øphio rather than treating a URL launch as a
`ReceiverTransport.probe` capability response or a `prepared` result.

## Producer contract

Clankerhub's `buildImport` returns the packet object and the exact validated
handoff string. `Release.handoff` supplies its published path and SHA-256.
Resolve that path against the producer's independently configured catalog asset
base, not a base supplied by a game frame.

1. On the person's Open action, load a current catalog session and the exact
   published handoff bytes. Call `buildImport` with those bytes. A new Open or
   Resume creates a **fresh** packet; only a retry within its lifetime reuses one.
2. Serialize the returned packet **once** with `JSON.stringify`. These UTF-8
   bytes become `packetJson`. Do not subsequently pretty-print or normalize it.
3. Form the link below. On the same phone, navigate to it as an explicit user
   action. On a computer, display it as a QR code for Ophio's scanner.
4. Retain the existing unsupported/install path when the OS cannot open Ophio.
   The OS opening a scheme is not evidence that the receiver supports the game.

```text
ophio-contribution://open/v1?packet=<base64url-UTF8-packet-without-padding>&handoff=<percent-encoded-HTTPS-URL>
```

Exactly these two query parameters are accepted, once each; no fragment.
`client/src/platform/contributionLinks.ts` contains the producer codec and parser.
The URL identifies the **exact published handoff file**, not a page returning
HTML or an endpoint that rebuilds/reformats the record. The receiver compares
its raw SHA-256 to the packet's `handoffSha256` before returning it to the phone.

The URL must be canonical ASCII HTTPS on port 443, with a DNS hostname and a
nonempty path made of letters, digits, `.`, `_`, `-` and `/` separators. No
credentials, query, fragment, escapes, empty/dot segments or redirects. The
computer rejects private/special DNS answers, pins all permitted answers for
the TLS connection, sends no credentials and ignores ambient proxies. This
uses the existing contribution fetcher's restrictive network profile.

## Bounds, authentication and lifecycle

- Each record is limited to 65,536 UTF-8 bytes. The launch URL is limited to
  98,304 ASCII characters. Each phone's native handler queues at most eight
  pending links; the web client retains only the latest unresolved contribution
  reference.
- A handoff can occupy the full 64 KiB without enlarging the QR code: only its
  URL is carried. Use compact packet serialization for QR codes. A whitespace-
  padded 64 KiB packet is accepted by the codec but does **not** fit a single QR
  code. Parser limits do not guarantee that an operating system or browser will
  deliver a link of that length.
- Packets must have valid `ch-import-draft-1` fields, with no extras, and a
  lifetime no longer than ten minutes. Both the phone and computer reject
  expired delivery. The computer rechecks freshness and Manage authority during
  and after fetching; the fetch has an 18-second deadline and shares the
  receiver's two concurrency slots.
- New hosts advertise `contribution_delivery_v1`. Only an authenticated paired
  connection with Manage permission sends `Query::ContributionDelivery`:
  `{kind:"contribution_delivery", packet_json, handoff_url}`. Its result is
  `{kind:"contribution_delivery", handoff_json}`. Older hosts receive no new query.
- A launch survives first pairing, offline recovery and app restart. Locking
  suspends delivery and hides its presentation. Repeated opens and unlocks reuse
  an in-flight read for the same exact packet and URL. Different reads on one
  session wait for the current read to settle before starting their timeout;
  superseded, dismissed or locked requests are not sent from that wait.
  Dismissal, host switching, replacement by another launch or locking prevents
  a late reply from opening review. The delivery dialog lets the person switch
  to another paired computer without losing the pending reference. Expiry never
  renews the packet; the person must return to Clankerhub for a fresh one.
- Success calls `handoffs().receive(packetJson, handoffJson)` without modifying
  either string, then navigates to the existing contribution review. Duplicate
  records reopen the same phone-local handoff. No setup, source acquisition,
  project registration, trust approval or model run occurs during delivery.

Custom-scheme links are **untrusted input**, not proof of website origin or
publisher identity. They contain no credentials or local authority. HTTPS and
the digest bind bytes; the paired connection authenticates the receiving host
and device. The person still needs to check the current listing and approve
locally before preparation. See [contribution verification](contribution-verification-handoff.md).
No game-frame message may trigger this application action.

## Platform and verification limits

Android registers the scheme in its manifest and iPhone registers it in its
app configuration. Both native link handlers pass matching links to the shared
intake path. Both phones also use the shared QR routing after the camera scanner
returns the code's text.

Automated tests cover URL parsing and bounds, exact-byte preservation, duplicate
opens, camera entry, old hosts, denied permissions, lock/unlock, late replies,
expiry, digest mismatch, full-size handoffs and the absence of workspace or
journal writes during delivery. See [repeatable checks](contribution-verification-handoff.md#repeatable-checks).
These tests do not qualify operating system link dispatch, camera hardware or
an end-to-end run with a live Clankerhub listing and an installed phone app.
