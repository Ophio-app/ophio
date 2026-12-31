# Annotation and connections integration

A draft starts on the phone: `annotationStore(profileId).create(projectId,
taskId)` persists it, and the caller pushes the `annotate` route with its ID
(Chat's composer and a receipt's correction do this). Sources are added inside
the screen through `importSource` and `captureSource` from `sources.ts`; capture
is explicit and never sends input or a task. The caller owns any desktop input
pause. Capture failure rejects with a `SourceError`; the draft remains available
for recovery.

Optional draft fields let old drafts migrate on load. Undo keeps mark IDs and monotonically increasing labels. Draft metadata and
image bytes use local storage and IndexedDB respectively; persistence failures
are visible. Clip position, trim fields, typed comments and target selections
survive reopening.

When Chat's composer can send the message as it is, Annotate offers **Send**
(or **Stop and send**, if that is the chosen delivery). This returns to the
same composer to send through its normal upload, receipt, and retry path. When
the message needs choices or permissions, Annotate offers **Review and send**
instead. Going back without using either action only keeps the draft.

Pending typed text is saved as a comment when sending, and a mark is optional.
When a linked mark is deleted or its image is excluded, the comment can still
send as a general comment; undo can restore the original link. `toBundle`
snapshots the content before uploads, rejects invalid steps, excludes video and
excluded original images, and includes edited speech wording without audio.
After the accepted send, call `markSent` with the same store and ID.
Expected/Actual and mark descriptions go into `general_note`. Serialize sends
for each draft: the prepared bundle cache keeps its most recent pending revision.

**Record video** opens a separate [recording review](../../../../docs/recorded-feedback.md),
not a new source in this draft. Only that flow creates a `feedback` bundle
and can offer the reviewed voice track as model input. The annotation draft
and its edited comments are not sent or replaced by recording.

Connections uses existing commands and readiness UI. Access changes wait for
receipts; an interrupted receipt remains unknown. Export uses an explicit
allowlist of annotation metadata, Chat draft text/attachments and voice settings.
It never enumerates storage or exports pairing credentials. The app saves the
export through the platform's `saveToPhone` (Downloads on Android) and shows
where it went; a plain browser falls back to `screens/settings/helpers.ts:saveBlob`.

## Limits

- Inbox has no metadata-store contract, so export excludes Inbox records and
  says exactly what it includes.
- No app update mechanism is configured, and the settings screen does not
  claim one.
- Expected/Actual travel in `general_note`; the wire types have no fields of
  their own for them.
- Frame nudges use a disclosed 1/30-second estimate because browser video
  metadata does not expose source frame rate. Extraction uses the decoded frame.
- Preview host classification is a warning hint, not a DNS or network security
  boundary; the computer must enforce its URL policy.
- Capture rejects a target geometry change observed during the request. Exact
  captured geometry provenance would require metadata from the computer.
- Android microphone permissions, native pickers/downloads, true keyboard
  insets and touch/pinch need device validation. Browser tests use headless
  Chromium, a reduced viewport for keyboard space, and simulated speech.

## Verification

Run these from `client/`:

```sh
npm run typecheck && npm test
npx vite build
npx vite --config src/screens/annotate/vite-check.config.mjs --mode sim --host 127.0.0.1 --port 5804 --strictPort
node src/screens/annotate/ui-check.mjs http://127.0.0.1:5804 "$(mktemp -d)/annotation-checks"
node scripts/shots.mjs http://127.0.0.1:5804 /tmp/annotation-shots/verified scripts/plans/annotation-and-connections.json
```

Omit the second argument to `ui-check.mjs` to skip the screenshots. With it,
the browser check saves three 390 × 844 dark-mode views: the picked picture
ready to send, the resulting Chat message, and the Draft with a spoken comment.

The local Vite config also allows font assets when `node_modules` is a symlink.
The browser assertion script checks actual pointer drawing, unchanged normalized
coordinates and source identity after rotation/pan/zoom, zero input or microphone
calls on the typed path, keyboard focus while choosing targets, linked
deletion/undo, reload durability, decoded redaction pixels and excluded
originals, chat-link rejection/acceptance and revocation. It also picks a PNG
using Chat's **Attach → Images** controls, sends from Annotate without opening
Review, checks that the original image bytes reach the same Chat, and uses the
simulated recognizer to add a spoken comment without a mark. It then exercises
**Edit** and **Delete** in Draft, and checks that sending during a recording
includes the final transcript.
