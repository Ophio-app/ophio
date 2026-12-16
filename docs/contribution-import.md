# Contribution receiver

The receiver prepares an isolated, managed Git checkout through the paired,
authenticated control connection. It never starts a task, enables a queue,
executes setup, creates a public fork, installs dependencies or runs a
repository program.

The portable records follow Clankerhub's `ch-import-draft-1` contract. This
profile supports public HTTPS, SHA-1 Git repositories using shallow
smart HTTP, on Linux with `openat2` (kernel 5.6 or newer). Windows acquisition,
SHA-256 repositories, authenticated/private sources, redirects, submodules,
symlinks, LFS and non-ASCII paths are unsupported. Unsupported requirements block
preparation. An existing unmanaged checkout is never adopted or reset.

## Authenticated interface

These operations use the existing `ClientFrame` command/query envelopes, device
authentication, command deduplication and admission deadlines. The
[delivery adapter](contribution-delivery.md) adds a user-opened phone link and
desktop QR fallback, resolved through this authenticated connection. There is
no new public endpoint, localhost listener or CLI command.

| Operation | Result and authority |
| --- | --- |
| Query `contribution_delivery` | Fetch the exact digest-bound handoff referenced by a user-opened link; requires Manage and host feature `contribution_delivery_v1`; grants no trust or execution authority |
| Query `contribution_capabilities` | Supported contract, transport, host, companion version, optional compiled source revision, capabilities and resource ceilings; requires Manage |
| Command `review_contribution` | Accept exact packet/handoff JSON strings and locally selected host/root IDs; return an opaque operation ID, exact byte digests, validated context and structured blockers; requires Manage |
| Command `prepare_contribution` | Accept the operation ID and a separate local `ContributionApproval`; check its freshness and bindings, then acquire or reopen the workspace; requires Manage and Library write |
| Command `set_contribution_root` | Save a whole writable Library root by its opaque ID as the contributions default; requires Manage and Library write, through the same person-only gate as preparation |
| Command `cancel_contribution` | Revoke the operation's pending trust/acquisition; preserve all files and registered projects; requires Manage and the same principal |
| Query `contribution_operation` | Current structured operation state; same authenticated principal and Manage |
| Query `contribution_policy` | Read one pinned policy as verified UTF-8 text before approval; same principal and Manage; requires `policy-preview` |

`prepare_contribution` first returns admission with `acquiring` or `verifying`.
The existing `CommandProgress` event and `CommandStatus` query carry its final
`ContributionView`. Callers must follow the **returned operation ID**: concurrent
packets can converge on an earlier operation. The original command receipt
remains an admission receipt on replay. Unknown result codes must fail closed.
`execution_authorized` is always false. Cancellation can report
`interruption_pending: true` until the worker acknowledges stopping.

Context exposes the reviewed repository/revision, policy references and optional
task reference. It contains no native workspace path, credentials or executable
instructions. `project_id` identifies the registered local project. Imported
instructions remain data until a separately authorized task uses the project.
Task contents, task-digest binding, model requirements, receipt exchange and task
creation are outside this receiver profile. `task-exchange-draft-1` is not
advertised: a packet requiring it returns `compatibility_unsupported`. A task
reference alone does not import or start a task.

## Recovery details and choices

Hosts advertising `workspace-recovery` support the optional
`prepare_contribution.workspace_choice` field. Callers must check the capability
before sending it; older hosts may ignore unknown fields. The receiver contract
is the same for Android and iPhone.

| State | Bounded receiver detail |
| --- | --- |
| `workspace_conflict` | `conflict`: changed and untracked file counts, branch, revision, and the existing managed `project_id` when its binding and registration still match |
| `disk_full` | `space.needed_bytes` (the 2 GiB acquisition reserve) and `space.available_bytes` (the measured free space, capped at the JSON safe-integer ceiling) |
| `compatibility_unsupported` | `missing_capabilities`: at most 18 validated identifiers; unsupported protocol versions and hash formats use receiver-owned labels, never the raw value |
| `acquiring` | `received_bytes` on the operation query: actual response-body bytes, including Git framing and the advertisement, bounded by the 256 MiB transfer limit |
| Unsupported host | `contribution_capabilities.unsupported_reason`: `unsupported_platform` or `safe_filesystem_unavailable` |
| Trusted catalog review | Optional `context.display_name`, supplied only by independently checked local approval; at most 120 UTF-8 bytes, with control, bidi-control and path-separator characters rejected |

Counts compare files and the staged index with the originally imported tree,
including deletions, mode changes and staged-only edits. Inspection never runs
Git, hooks or repository programs. Counts are null when safe bounded inspection
is unavailable (including older manifests without original object IDs, or
unsupported index forms); the phone must not render null as zero. Branch and
revision are optional as well. No native paths or raw server diagnostics are
added to these results. Details belonging to an earlier blocker are cleared on
state changes. Progress is queried while a worker runs; a restart reports
`reconcile_required`, not invented resumed bytes.

A fresh `prepare_contribution` approval can include one of these choices:

- `{"choice":"use_existing","project_id":"…"}` opens that registered managed
  workspace unchanged, even after local branch/policy edits or a newer release
  creates a conflict. The result carries the **existing** context, not the
  proposed release's policies. It rechecks ownership, root and workspace
  bindings, grants and project registration. The previous workspace's saved
  root must still match the current Library authorization, path and inode;
  reusing its root ID at a new location cannot authorize the old workspace or
  expose its conflict details. No new policy is adopted and no task is authorized.
- `{"choice":"create_separate"}` acquires a sibling under the same selected
  root, returning its own operation and project IDs. Repeating the choice for
  the same parent operation converges on that sibling. The original reservation,
  files, index and queue remain intact. The ordinary retention, concurrency,
  acquisition and approval limits still apply.

Capabilities return eligible `root_ids` and the saved `contributions_root_id`.
The phone can designate a folder with `set_contribution_root`, using an existing
whole writable Library root. The saved selection is bound to the root's device
and inode and disappears from capabilities if it is removed, restricted or
replaced. This command does not add filesystem access or create arbitrary native
paths. The input's explicit `root_id` remains authoritative for each import.

## Trust and freshness

### Reading rules before trust

Hosts advertising `policy-preview` accept `contribution_policy` with an operation
ID and an exact policy path from its reviewed handoff. They return
`{policy, size_bytes, text}`. The text is inert data: its SHA-256 matches the
handoff, but that does **not** authenticate the publisher or grant local trust.
The phone displays literal text, including HTML, without rendering links or
loading external resources. Both Android and iPhone use this shared UI and
protocol; no native plugin change is required.

The current smart-HTTP profile fetches the pinned commit's pack into memory to
resolve its tree. It verifies every policy pin and the existing 256 KiB/file,
2 MiB total limits, then returns only the requested file. Nothing is written to
the workspace, journal, project list or queue. Each Read can fetch the pack
again; this is not a policy-only network transfer. Preview shares the two
acquisition slots and network/object limits, with an 18-second deadline inside
the phone's 20-second query timeout. Invalid UTF-8 and binary control characters
are refused. Expiry, cancellation, principal/grant changes and root identity or
authorization changes are checked before and during fetching/decoding. Only
paths named as policies can be read.
Reviewing a canceled handoff again creates a fresh review operation after any
acquisition has acknowledged stopping. The old operation stays canceled, so
an earlier preview cannot be revived by the fresh review. No approval carries
over; preparation still needs a new approval and reconciles retained work.

### Publisher authentication

An exact byte match is not publisher authentication. The portable handoff
format requires independent confirmation of both the packet and the currently
listed handoff, but it does not specify a verification endpoint, signature
algorithm or trusted public key. The current receiver cannot check the
publisher or revocation automatically. See [contribution verification](contribution-verification-handoff.md)
for the checks that apply today and the limits on any future automated verifier.
The manual profile below remains in use.

### Manual profile

The packet cannot carry local approval. The separate Manage-authorized approval
records the publisher named by the reviewer (`clankerhub` in the phone flow),
the exact packet and handoff SHA-256 digests, the game and release, the repository
URL and the full commit. It also records when the person checked the listing and
when that check expires. The receiver checks those bindings and timestamps; it
does not contact the publisher or check revocation. In the manual flow, check the
game's current Clankerhub listing separately before approving. Copying claims from
the packet is not verification.

The companion's existing person-only owner-API gate treats preparation as an
approval: an Ophio-started program may inspect/cancel an import, but cannot grant
it local trust. Paired devices still need the authenticated Manage/Library grants.

An approval lasts at most five minutes and cannot outlive its packet. Packets
last at most one day; future, expired and excessive-lifetime packets fail.
Each resume/reopen needs fresh approval. Changing the host, configured root,
root inode, packet bytes, source revision or policy set invalidates reuse.
The selected Library root must permit the whole directory. A root limited to
selected paths cannot authorize acquisition, and narrowing a root while a worker
is running stops that worker before further acquisition or registration.
Cancel revokes the pending approval. Grant revocation and shutdown are checked
while acquisition runs and again before registration. A stored `prepared` result
records completed preparation, not continuing execution authority; querying it
after approval expiry returns `freshness_unknown`.

Each JSON record is bounded before parsing. Unknown fields are rejected; duplicate
keys use the last occurrence consistently, as the upstream contract specifies.
Raw bytes are hashed before any reserialization. Repository URLs are exact,
canonical ASCII HTTPS identities: no credentials, alternate ports, dot segments,
escapes, query parameters, fragments or implicit `.git` rewriting.

## Acquisition and workspace integrity

The receiver implements the bounded subset of
[Git smart HTTP](https://git-scm.com/docs/http-protocol) and
[pack format](https://git-scm.com/docs/pack-format) it needs. It uses no Git or shell
subprocess in production. The HTTPS client disables proxies, redirects and HTTP
content decompression. Every DNS answer must be public; the checked addresses
are pinned into that client's resolver for every subsequent connection. No
credentials, inherited Git configuration, hooks, templates, filters, remote
helpers, submodule or LFS requests participate.

It requests only the reviewed commit at depth one. Pack checksums and every
object ID use collision-detecting SHA-1; the pinned commit's tree must resolve
completely. REF/OFS deltas have bounded expansion and depth. Policy blobs must
match their SHA-256 pins before registration. Materialization rejects symlinks,
gitlinks, `.git` entries, `.gitmodules`, case collisions, path escapes, Windows
aliases and LFS pointers. Files are written literally; attributes cannot run a
filter. The receiver writes a minimal Git object database, index and contribution
branch, with repository hooks disabled. The result remains an ordinary Git
checkout for separately authorized work.

Linux writes use held directory descriptors, no-follow/beneath/no-mount-crossing
resolution and exclusive creation. Root/workspace device and inode identities
are checked before reuse and registration. Reopening reads policy files without
following links or accepting hard links, reports dirty/untracked work, and never
checks out, resets, cleans, switches branches or updates an existing queue.
Changed policy bytes or a changed head/config require reconciliation. A checkout
provides separation from other work; it is not an execution sandbox.

Clean verification requires every manifest file to remain a regular file with
one hard link. Replacing a tracked file with a directory reports dirty on reopen
and prevents registration after interruption. Index verification compares staged
paths, object IDs and modes while disregarding Git's stat cache and optional
cache extensions. SHA-1 index formats 2, 3 and 4 are supported; split/sparse
indexes and unmerged or intent-to-add entries require reconciliation before an
unfinished registration can complete. Staged changes are preserved on reopen.
Verification never rewrites the index. Older saved manifests remain readable
and can be verified after an ordinary `git status` refresh. New manifests retain
original object IDs to count staged differences during conflict inspection.

| Bound | Enforced limit |
| --- | --- |
| Each portable JSON record | 65,536 bytes, nesting 16 |
| Policy | 256 KiB per file, 2 MiB total |
| Network | 256 MiB response bodies per attempt; advertisement at most 1 MiB |
| Objects | 64 MiB per object; 512 MiB aggregate expansion including intermediate delta data; delta depth 32 |
| Checkout | 512 MiB expanded files; 20,000 entries; depth 32; paths 512 ASCII bytes |
| Disk | At least 2 GiB available before acquisition and at write checkpoints, covering staging plus a free reserve |
| Time | DNS 5 seconds, connect 5 seconds, read idle 15 seconds, entire operation 120 seconds |
| Concurrency | Two acquisitions/verifications on the selected host |
| Recovery retention | At most three acquisition attempts per preparation; 1,000 receiver journal records |

Counters apply to actual streamed/decompressed bytes. OS filesystem calls can
remain in progress while cancellation is recorded; the operation keeps its slot
and reports interruption pending until its worker returns. Limits are receiver
policy; no portable field can raise them.

## Journal and recovery

Packet IDs are scoped to the publisher named in the local approval; changing the
raw digest under an existing ID returns `id_conflict`. Workspace reservations
are scoped to the initiating principal, host, selected root and exact repository.
The preparation fingerprint includes the source revision, policies and task
reference. Reservations serialize before side effects. Different packet IDs
with matching preparation inputs converge on one operation and project.

The journal records intent before creating an operation-owned directory. A
verified file manifest is durable before project registration. Project creation,
its initially paused queue and the journal's project identity commit in one
SQLite transaction. On restart, an unfinished worker becomes
`reconcile_required`. With renewed approval, a complete manifest is reverified
and registration reconciled without fetching again. An incomplete attempt stays
untouched; a bounded retry uses a new exclusive directory. Completed
registrations and queues are never rewritten by cancellation or recovery.

Registration enforces the same snapshot size budget as local project creation,
inside the project/journal transaction. A full budget leaves the operation at
`reconcile_required`, with its complete checkout retained and no partial project
or queue committed. Once capacity is available, fresh approval retries that
registration without fetching again. A review refused before a root was ever
bound can establish its first binding when the temporary condition clears (for
example, when `issuedAt` is reached or the selected root becomes writable).
Reviews with an existing binding continue to reject replacement roots.

All interrupted directories are retained. The receiver performs no automatic
cleanup: an interrupted attempt may have acquired user work before restart.
After three incomplete attempts or the journal ceiling, a person must inspect
retained resources. No data-deletion interface is added.

## Testing the receiver

From the source root, run the focused receiver tests on Linux:

```sh
cargo test --locked -p services contribution::
```

These tests use synthetic packets and publisher approvals. They construct real
Git objects and packs and exercise the receiver's validation, decoding, workspace
writes and journal. Coverage includes exact-byte matching, expiry, digest and
path validation, limits, cancellation, concurrent requests, changed roots or rule
files, dirty workspaces and restart recovery. Loopback HTTP tests exercise wire
framing and transfer bounds without contacting a live catalog. Free-space tests
supply a synthetic available-byte count instead of filling the disk.

See [contribution verification](contribution-verification-handoff.md#repeatable-checks)
for the phone-side tests and the limits of this evidence. The optional
`source_revision` capability is set only if the build supplies
`OPHIO_SOURCE_REVISION`; a null value does not identify the build's source.
