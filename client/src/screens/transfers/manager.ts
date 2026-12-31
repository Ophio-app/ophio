// SPDX-License-Identifier: Apache-2.0
import { commandResult } from "../../host/commandResult";
import type { App } from "../../app/context";
import { describeError } from "../../app/context";
import type { Platform, TransferEvent, TransferLink } from "../../host/link";
import { CommandError, OutcomeUnknownError, type HostSession } from "../../host/session";
import {
  download,
  upload,
  TransferError,
  sha256Hex,
} from "../../host/transfer";
import type {
  DownloadSource,
  TransferDestination,
  TransferPublication,
  TransferRecord,
  UploadCollision,
} from "../../protocol/types";
import { Store } from "../../state/store";
import { readSavedJson, UnpreservedJson } from "../../state/savedJson";
import { uuidv7 } from "../../protocol/ids";
import { announce } from "../../design/Announcer";
import { transferBytes } from "./storage";

export type JobPhase =
  | "preparing"
  | "sending"
  | "verifying"
  | "paused"
  | "completed"
  | "failed"
  | "unknown"
  | "reconciliation_required"
  | "cancelled";
export interface TransferJob {
  id: string;
  name: string;
  direction: "upload" | "download";
  size: number;
  transferred: number;
  phase: JobPhase;
  createdAt: number;
  updatedAt: number;
  transferId: string | null;
  sha256: string | null;
  destination: TransferDestination | null;
  source: DownloadSource | null;
  artifactId: string | null;
  hostPath: string | null;
  /** Where an unconfirmed upload may have arrived, even when the host is offline. */
  publication?: TransferPublication | null;
  error: string | null;
  storageError: string | null;
  resumable: boolean;
  /** Where the phone last saved this verified download; absent until saved. */
  savedAs?: string | null;
  collision?: UploadCollision;
  /** Command id of the upload declaration, kept so repeating it is deduplicated. */
  declaration?: string;
  /** An upload paused because its connection dropped, not by the person. It
   * continues by itself while the app is in the foreground with a working
   * link, until it finishes, fails or the person pauses or cancels it. */
  interrupted?: boolean;
  /** The person started it over as a new transfer, so it reads as history. */
  retried?: boolean;
}
const finishedUpload = (job: TransferJob) =>
  job.direction === "upload" && job.phase === "completed";
export function transferPhase(job?: TransferJob, record?: TransferRecord) {
  if (job?.phase === "completed" || job?.phase === "cancelled") return job.phase;
  return record?.state.state === "reconciliation_required"
    ? "reconciliation_required"
    : job?.phase ?? record?.state.state ?? "unknown";
}
interface ManagerState {
  jobs: Record<string, TransferJob>;
  storageError: string | null;
  storageRecovery: string | null;
}
interface Runner {
  paused: boolean;
  close?: () => void;
  promise: Promise<void>;
}
/** The saved jobs. Throws when history can neither be read nor preserved in a
 * recovery copy, which is not the same as there being none. */
function load(key: string): { jobs: Record<string, TransferJob>; recovered: boolean } {
  const jobs: Record<string, TransferJob> = {};
  const { value: raw, recovered } = readSavedJson(localStorage, key);
  if (raw && typeof raw === "object")
    for (const [id, value] of Object.entries(raw)) {
      if (
        !value ||
        typeof value !== "object" ||
        typeof value.id !== "string" ||
        value.id !== id ||
        typeof value.name !== "string" ||
        typeof value.size !== "number" ||
        !Number.isFinite(value.createdAt) ||
        !Number.isFinite(value.updatedAt) ||
        !Number.isFinite(value.transferred) ||
        ![
          "preparing",
          "sending",
          "verifying",
          "paused",
          "completed",
          "failed",
          "unknown",
          "reconciliation_required",
          "cancelled",
        ].includes(value.phase) ||
        (value.transferId !== null &&
          typeof value.transferId !== "string") ||
        (value.sha256 !== null && typeof value.sha256 !== "string") ||
        !["upload", "download"].includes(value.direction)
      )
        continue;
      const j = value as TransferJob;
      if (j.savedAs !== undefined && typeof j.savedAs !== "string")
        j.savedAs = null;
      if (j.retried !== undefined && j.retried !== true) delete j.retried;
      if (j.publication && (typeof j.publication.root !== "string" || typeof j.publication.path !== "string"))
        delete j.publication;
      if (j.declaration !== undefined && typeof j.declaration !== "string")
        delete j.declaration;
      // After the app closed, continuing is the person's choice again.
      delete j.interrupted;
      const continuable = !!j.transferId || !!j.declaration;
      jobs[id] = ["preparing", "sending", "verifying"].includes(j.phase)
        ? {
            ...j,
            phase: continuable ? "paused" : "unknown",
            error: continuable
              ? "The app closed. Continue when ready."
              : "The computer hasn’t confirmed this transfer. Check its history before sending again.",
            resumable: continuable,
          }
        : j;
    }
  return { jobs, recovered };
}
/** Shown while the saved history is unread. Saving would replace it, so
 * nothing is saved until it has been read or preserved for recovery. */
const UNREAD =
  "Transfer history on this device could not be read, so earlier transfers aren’t listed. It was left untouched and is read again before anything is saved. Keep the app open until transfers finish.";
const RECOVERED =
  "Transfer history on this device was damaged. A copy has been kept for recovery, but earlier transfers could not be listed. New transfer records can be saved again.";
function loadError(error: unknown): string {
  return error instanceof UnpreservedJson
    ? "Transfer history on this device is damaged and could not be set aside. The original is untouched. New transfer records are held only until the app closes. Free some device storage; saving will try again."
    : UNREAD;
}
/** First wait before an upload interrupted in the foreground tries again. The
 * computer lets go of a connection only after it has been silent a while, so
 * the waits double up to RESUME_MAX_MS rather than asking it again and again. */
const RESUME_FIRST_MS = 2_000;
const RESUME_MAX_MS = 60_000;
/** Byte counters are advisory; recovery uses the declaration and the computer's
 * confirmed offset. Publish and save progress at most four times a second. */
const PROGRESS_MS = 250;
type Progress = Pick<TransferJob, "transferred" | "size" | "phase" | "updatedAt">;
function uncertainCommand(error: unknown) {
  return error instanceof OutcomeUnknownError ||
    (error instanceof CommandError && error.error.code === "outcome_unknown");
}
/** Owns transfers beyond any screen's lifetime. Resuming is an explicit action,
 * except for an upload its connection interrupted. */
export class TransferManager extends Store<ManagerState> {
  private runners = new Map<string, Runner>();
  private cancelling = new Set<string>();
  private history = new Map<string, TransferRecord>();
  private memory = new Map<string, Blob>();
  private key: string;
  /** The saved history couldn't be read and has not been read since. */
  private unread: boolean;
  private watching: { session: HostSession; stop: () => void } | null = null;
  private retry: ReturnType<typeof setTimeout> | undefined;
  private wait = RESUME_FIRST_MS;
  private pendingProgress = new Map<string, Progress>();
  private progressTimer: ReturnType<typeof setTimeout> | undefined;
  constructor(private app: Pick<App, "platform" | "profile" | "session">) {
    const key = `transfers.v1.${app.profile.profileId}`;
    let jobs: Record<string, TransferJob> = {};
    let storageError: string | null = null, storageRecovery: string | null = null;
    try {
      const loaded = load(key);
      jobs = loaded.jobs;
      if (loaded.recovered) storageRecovery = RECOVERED;
    } catch (error) {
      storageError = loadError(error);
    }
    super({ jobs, storageError, storageRecovery });
    this.key = key;
    this.unread = storageError !== null;
    // Earlier versions kept every sent file's bytes after it arrived.
    this.release(Object.values(jobs).filter(finishedUpload).map((j) => j.id));
    this.watch();
  }
  bind(app: Pick<App, "platform" | "profile" | "session">) {
    this.app = app;
    this.watch();
  }
  /** Interrupted uploads continue when the app returns to the foreground or
   * its link comes back, whichever is last. */
  private watch() {
    if (this.watching?.session === this.app.session) return;
    this.watching?.stop();
    this.history.clear();
    const session = this.app.session;
    let live = session.state.get().transfers;
    const offState = session.state.subscribe(() => {
      const next = session.state.get().transfers;
      if (next === live) return;
      live = next;
      this.reconcile();
    });
    const resume = () => {
      // Each return to the foreground or new connection starts the waits over.
      this.wait = RESUME_FIRST_MS;
      this.resumeInterrupted();
    };
    // Coming back is also a chance to read history that couldn't be read.
    const back = () => {
      if (this.unread) {
        this.persist(this.takeProgress());
        this.reconcile();
      }
      resume();
    };
    const visibility = () => {
      if (document.visibilityState === "hidden") this.flushProgress();
      back();
    };
    const flush = () => this.flushProgress();
    const offLink = this.app.session.link.subscribe(back);
    const offForeground = this.app.platform.onForeground?.(back);
    document.addEventListener("visibilitychange", visibility);
    window.addEventListener("pagehide", flush);
    this.watching = {
      session,
      stop: () => {
        offState();
        offLink();
        offForeground?.();
        document.removeEventListener("visibilitychange", visibility);
        window.removeEventListener("pagehide", flush);
      },
    };
    this.reconcile();
    resume();
  }
  private canResume() {
    return document.visibilityState !== "hidden" && this.app.session.online;
  }
  private resumeInterrupted() {
    clearTimeout(this.retry);
    this.retry = undefined;
    if (!this.canResume()) return;
    for (const job of Object.values(this.get().jobs))
      if (job.interrupted && job.phase === "paused" && job.resumable)
        this.run(job.id);
  }
  /** Nothing else brings back an upload interrupted while the app is in the
   * foreground with a working link, so it tries again after a wait. */
  private resumeLater() {
    if (this.retry !== undefined) return;
    this.retry = setTimeout(() => this.resumeInterrupted(), this.wait);
    this.wait = Math.min(this.wait * 2, RESUME_MAX_MS);
  }
  /** History is a fallback for records not yet seen on the live connection. */
  observe(records: readonly TransferRecord[]) {
    for (const record of records) {
      if ((this.history.get(record.transfer_id)?.updated_at ?? -Infinity) <= record.updated_at)
        this.history.set(record.transfer_id, record);
    }
    this.reconcile();
  }
  private reconcile() {
    for (const id of Object.keys(this.get().jobs)) this.reconcileJob(id);
    if (this.retry !== undefined && !Object.values(this.get().jobs).some(
      (job) => job.interrupted && job.phase === "paused" && job.resumable,
    )) {
      clearTimeout(this.retry);
      this.retry = undefined;
    }
  }
  /** Report whether the host has closed this upload to further bytes. */
  private reconcileJob(id: string): boolean {
    const job = this.get().jobs[id];
    if (!job || job.direction !== "upload") return false;
    const { transferId } = job;
    const live = transferId ? this.app.session.state.get().transfers[transferId] : undefined;
    const history = transferId ? this.history.get(transferId) : undefined;
    const record = live && (!history || live.updated_at >= history.updated_at) ? live : history;
    const matching = record?.transfer_id === transferId && record?.direction === "phone_to_host" &&
      record.size === job.size && (!job.sha256 || record.sha256 === job.sha256);
    const state = matching ? record.state.state : undefined;
    if (job.phase === "cancelled") return true;
    let patch: Partial<TransferJob> | undefined;
    if (state === "completed" && record && job.sha256 && record.sha256 === job.sha256 &&
        record.transferred === record.size &&
        (job.phase !== "completed" || job.hostPath !== record.host_path)) {
      patch = {
        phase: "completed", hostPath: record.host_path,
        transferred: record.size, error: null,
      };
    } else if (job.phase === "completed") return true;
    else if (state === "cancelled") {
      patch = { phase: "cancelled", publication: record?.publication ?? job.publication, error: null };
    } else if (state === "reconciliation_required") {
      const publication = record?.publication ?? job.publication;
      if (job.phase === "reconciliation_required" && publication?.root === job.publication?.root &&
          publication?.path === job.publication?.path) return true;
      patch = { phase: "reconciliation_required", publication, error: null };
    } else if (job.phase === "reconciliation_required") return true;
    else if (record?.state.state === "failed" && state === "failed") {
      if (job.phase !== "failed" || job.error !== record.state.reason)
        patch = { phase: "failed", error: record.state.reason };
      else return true;
    }
    if (!patch) return false;
    this.patch(id, { ...patch, resumable: false, interrupted: false });
    this.runners.get(id)?.close?.();
    if (patch.phase === "completed" && job.phase !== "completed")
      announce(`${job.name} arrived and its bytes were verified.`);
    return true;
  }
  private progress(id: string, transferred: number, size: number) {
    const job = this.get().jobs[id];
    // A host completion can arrive before the side link's last callback.
    if (!job || !["preparing", "sending", "verifying"].includes(job.phase)) return;
    this.pendingProgress.set(id, {
      transferred, size,
      phase: transferred === size ? "verifying" : "sending",
      updatedAt: Date.now(),
    });
    // Keep one deadline across all active jobs; continuous chunks must not
    // postpone publishing indefinitely or copy the saved history per chunk.
    if (this.progressTimer === undefined)
      this.progressTimer = setTimeout(() => this.flushProgress(), PROGRESS_MS);
  }
  private takeProgress(): Record<string, TransferJob> {
    clearTimeout(this.progressTimer);
    this.progressTimer = undefined;
    if (!this.pendingProgress.size) return this.get().jobs;
    const jobs = { ...this.get().jobs };
    for (const [id, progress] of this.pendingProgress) {
      const job = jobs[id];
      if (job) jobs[id] = { ...job, ...progress };
    }
    this.pendingProgress.clear();
    return jobs;
  }
  private flushProgress() {
    if (this.pendingProgress.size) this.persist(this.takeProgress());
  }
  private patch(id: string, patch: Partial<TransferJob>) {
    if (!this.get().jobs[id]) return;
    // Durable transitions include the latest counters, then override their
    // phase. No delayed progress can turn a completed/paused job into sending.
    const jobs = this.takeProgress();
    const current = jobs[id];
    if (!current) return;
    const next = { ...current, ...patch, updatedAt: Date.now() };
    this.persist({ ...jobs, [id]: next });
    if (finishedUpload(next) && !finishedUpload(current)) this.release([id]);
  }
  private persist(jobs: Record<string, TransferJob>) {
    let storageRecovery = this.get().storageRecovery;
    if (this.unread)
      try {
        // Saved jobs hold the ids that find downloaded bytes on this device,
        // so they are kept beside the jobs added since.
        const loaded = load(this.key);
        jobs = { ...loaded.jobs, ...jobs };
        if (loaded.recovered) storageRecovery = RECOVERED;
        this.unread = false;
      } catch (error) {
        this.set({ jobs, storageError: loadError(error), storageRecovery });
        return;
      }
    let storageError: string | null = null;
    try {
      localStorage.setItem(this.key, JSON.stringify(jobs));
    } catch {
      storageError =
        "Transfer history could not be saved on this device. Keep the app open until transfers finish.";
    }
    this.set({ jobs, storageError, storageRecovery });
  }
  private blobKey(id: string) {
    return `${this.app.profile.profileId}:${id}`;
  }
  /** Drops bytes nothing reads again. A file the computer has verified is
   * never sent again from this job: Review and send again is only for failed
   * or cancelled uploads. Downloads keep theirs for Save to device. */
  private release(ids: string[]) {
    if (!ids.length) return;
    for (const id of ids) this.memory.delete(id);
    const keys = ids.map((id) => this.blobKey(id));
    void Promise.resolve()
      .then(() => transferBytes.removeMany(keys))
      .catch(() => undefined);
  }
  private async put(id: string, blob: Blob) {
    this.memory.set(id, blob);
    try {
      await transferBytes.put(this.blobKey(id), blob);
      this.patch(id, { storageError: null });
    } catch (e) {
      this.patch(id, {
        storageError:
          describeError(e, this.app.profile.name) +
          " Keep the app open to retain these bytes.",
      });
    }
  }
  /** Records where Save to phone put a download, so its row can say so. */
  saved(id: string, savedAs: string) {
    this.patch(id, { savedAs });
  }
  /** Marks a failed or cancelled transfer as started over by a new one. */
  retried(id: string) {
    this.patch(id, { retried: true });
  }
  async blob(id: string): Promise<Blob | null> {
    return this.memory.get(id) ?? (await transferBytes.get(this.blobKey(id)));
  }
  private create(
    name: string,
    direction: "upload" | "download",
    size: number,
    destination: TransferDestination | null,
    source: DownloadSource | null,
  ): string {
    const now = Date.now(),
      id = uuidv7(now);
    const job: TransferJob = {
      id,
      name,
      direction,
      size,
      destination,
      source,
      createdAt: now,
      updatedAt: now,
      transferred: 0,
      phase: "preparing",
      transferId: null,
      sha256: null,
      artifactId: null,
      hostPath: null,
      error: null,
      storageError: null,
      resumable: false,
    };
    this.persist({ ...this.takeProgress(), [id]: job });
    return id;
  }
  startUpload(
    name: string,
    blob: Blob,
    destination: TransferDestination,
    collision?: UploadCollision,
  ): string {
    const id = this.create(name, "upload", blob.size, destination, null);
    if (collision) this.patch(id, { collision });
    this.run(id, this.put(id, blob));
    return id;
  }
  startDownload(source: DownloadSource, name: string): string {
    const id = this.create(name, "download", 0, null, source);
    this.run(id);
    return id;
  }
  pause(id: string) {
    const runner = this.runners.get(id);
    if (!runner) {
      if (this.get().jobs[id]?.interrupted) this.patch(id, { interrupted: false });
      return;
    }
    runner.paused = true;
    this.flushProgress();
    runner.close?.();
  }
  continue(id: string) {
    const j = this.get().jobs[id];
    if (j?.resumable && j.phase === "paused" && this.app.session.online)
      this.run(id);
  }
  private run(id: string, prepared: Promise<void> = Promise.resolve()) {
    if (this.runners.has(id) || this.cancelling.has(id) || this.reconcileJob(id)) return;
    const runner: Runner = { paused: false, promise: Promise.resolve() };
    this.runners.set(id, runner);
    const allowPark = this.app.session.holdOpen();
    runner.promise = prepared
      .then(() => this.execute(id, runner))
      .finally(() => { this.runners.delete(id); allowPark(); });
  }
  /** Closing this side link pauses byte transfer; it never sends a cancellation frame. */
  private pausablePlatform(runner: Runner): Platform {
    return {
      ...this.app.platform,
      transfer: (profileId) => {
        const real = this.app.platform.transfer(profileId);
        const listeners = new Set<(e: TransferEvent) => void>();
        let stopped = false;
        const pause = () => {
          if (stopped) return;
          stopped = true;
          for (const l of listeners)
            l({
              type: "state",
              state: {
                state: "offline",
                since: Date.now(),
                reason: "Paused on this device",
                retryAt: null,
              },
            });
          real.close();
        };
        runner.close = pause;
        const link: TransferLink = {
          send: (f) => !stopped && real.send(f),
          chunk: (b) => (stopped ? Promise.resolve(false) : real.chunk(b)),
          queued: () => !stopped && !!real.queued?.(),
          close: () => {
            stopped = true;
            real.close();
          },
          listen: (l) => {
            listeners.add(l);
            const stop = real.listen((e) => {
              if (!stopped) l(e);
            });
            if (runner.paused) queueMicrotask(pause);
            return () => {
              listeners.delete(l);
              stop();
            };
          },
        };
        return link;
      },
    };
  }
  private async execute(id: string, runner: Runner) {
    const job = this.get().jobs[id];
    if (!job || this.reconcileJob(id)) return;
    this.patch(id, { phase: "preparing", error: null });
    const ctx = {
      session: this.app.session,
      profileId: this.app.profile.profileId,
      platform: this.pausablePlatform(runner),
    };
    try {
      if (!this.app.session.online) {
        this.patch(id, {
          phase: "paused",
          resumable: true,
          interrupted: job.direction === "upload" && !runner.paused,
          error:
            job.direction === "upload"
              ? "Not connected to the computer."
              : "Connect to the computer, then continue.",
        });
        return;
      }
      const onProgress = (transferred: number, size: number) =>
        this.progress(id, transferred, size);
      if (job.direction === "upload") {
        const blob = await this.blob(id);
        if (!blob || !job.destination)
          throw new Error(
            "The original bytes are missing from this device. Select the file again to start a new transfer.",
          );
        const hash = job.sha256 ?? (await sha256Hex(blob));
        if (this.reconcileJob(id)) return;
        this.patch(id, { sha256: hash });
        if (runner.paused) {
          this.patch(id, {
            phase: "paused",
            resumable: true,
            interrupted: false,
            error: null,
          });
          return;
        }
        let transferId = job.transferId;
        // Persist the declaration's id before sending it: after a lost
        // receipt, the same id returns the same transfer, never a second one.
        const commandId = transferId
          ? undefined
          : (job.declaration ?? uuidv7(Date.now()));
        if (commandId !== job.declaration) this.patch(id, { declaration: commandId });
        if (!transferId && job.collision) {
          const receipt = await ctx.session.command(
            {
              command: "create_upload_reviewed",
              name: job.name,
              size: blob.size,
              sha256: hash,
              destination: job.destination,
              collision: job.collision,
            },
            { label: `Send ${job.name}`, commandId },
          );
          const declaration = await commandResult(ctx.session, receipt);
          if (declaration?.kind !== "transfer")
            throw new TransferError("The computer hasn’t confirmed the transfer declaration.", null, true);
          transferId = declaration.transfer.transfer_id;
          this.patch(id, { transferId, name: declaration.transfer.name });
          if (this.reconcileJob(id)) return;
          if (runner.paused) throw new TransferError("Paused", transferId, true);
        }
        const result = await upload(ctx, {
          name: job.name,
          blob,
          destination: job.destination,
          sha256: hash,
          label: `Send ${job.name}`,
          ...(transferId ? { transferId } : { commandId }),
          onProgress,
          onDeclared: (transferId) => {
            this.patch(id, { transferId });
            if (this.reconcileJob(id) || runner.paused)
              throw new TransferError("Stopped before sending", transferId, true);
            this.patch(id, { phase: "sending" });
          },
        });
        if (this.reconcileJob(id)) {
          const latest = this.get().jobs[id];
          if (latest?.phase === "completed" && latest.transferId === result.transferId &&
              latest.sha256 === result.sha256 && result.artifactId && latest.artifactId !== result.artifactId)
            this.patch(id, { artifactId: result.artifactId });
          return;
        }
        this.patch(id, {
          phase: "completed",
          sha256: result.sha256,
          transferId: result.transferId,
          artifactId: result.artifactId,
          transferred: blob.size,
          resumable: false,
          interrupted: false,
        });
        this.wait = RESUME_FIRST_MS;
      } else {
        if (!job.source)
          throw new Error(
            "The file source is missing. Open it in Library to download it again.",
          );
        const partial = job.transferId ? await this.blob(id) : null;
        const result = await download(ctx, {
          source: job.source,
          label: `Receive ${job.name}`,
          ...(job.transferId
            ? {
                resume: {
                  transferId: job.transferId,
                  received: partial ?? new Blob(),
                },
              }
            : {}),
          onProgress,
          onDeclared: (transferId, size) =>
            this.patch(id, { transferId, size, phase: "sending" }),
        });
        await this.put(id, result.blob);
        this.patch(id, {
          phase: "completed",
          sha256: result.sha256,
          transferId: result.transferId,
          transferred: result.blob.size,
          size: result.blob.size,
          resumable: false,
        });
      }
      announce(`${job.name} arrived and its bytes were verified.`);
    } catch (e) {
      if (e instanceof TransferError && e.transferId && !this.get().jobs[id]?.transferId)
        this.patch(id, { transferId: e.transferId });
      if (this.reconcileJob(id)) return;
      if (e instanceof TransferError) {
        if (job.direction === "download" && e.partial)
          await this.put(id, e.partial);
        this.patch(id, {
          phase: e.resumable ? "paused" : e.unconfirmed ? "unknown" : "failed",
          resumable: e.resumable,
          interrupted: job.direction === "upload" && e.resumable && !runner.paused,
          error: e.unconfirmed
            ? "The computer hasn’t confirmed whether the file arrived. Check its destination before sending again."
            : runner.paused ? null : e.message,
        });
      } else {
        const now = this.get().jobs[id];
        const ambiguous = !this.app.session.online || uncertainCommand(e);
        // Repeating a persisted declaration cannot declare a second transfer.
        const redeclare = ambiguous && !!now?.declaration && !now.transferId;
        this.patch(id, {
          phase: ambiguous ? (redeclare ? "paused" : "unknown") : "failed",
          resumable: redeclare,
          interrupted: redeclare && !runner.paused,
          error: ambiguous
            ? redeclare
              ? "The computer hasn’t confirmed this transfer. Continue checks it without sending it twice."
              : "The computer hasn’t confirmed this transfer. Check history before sending again."
            : describeError(e, this.app.profile.name),
        });
      }
      const interrupted = this.get().jobs[id]?.interrupted;
      if (interrupted && this.canResume()) this.resumeLater();
      // An upload that was already waiting to continue says so only once.
      if (interrupted && job.interrupted) return;
      announce(
        `${job.name}: ${this.get().jobs[id]?.phase === "paused" ? "paused" : "needs attention"}.`,
      );
    }
  }
  async cancel(id: string): Promise<void> {
    if (this.cancelling.has(id)) return;
    this.cancelling.add(id);
    const allowPark = this.app.session.holdOpen();
    try {
      // Disable automatic and manual continuation until cancellation settles.
      this.patch(id, { interrupted: false });
      const runner = this.runners.get(id);
      if (runner) {
        runner.paused = true;
        runner.close?.();
        await runner.promise;
      }
      this.reconcileJob(id);
      const job = this.get().jobs[id];
      if (!job || job.phase === "cancelled") return;
      if (job.phase === "completed")
        throw new Error(
          "This transfer already finished. Its file was kept. Remove it on the computer if needed.",
        );
      if (job.transferId) {
        try {
          const receipt = await this.app.session.command(
            { command: "cancel_transfer", transfer_id: job.transferId },
            { label: `Cancel ${job.name}` },
          );
          await commandResult(this.app.session, receipt);
        } catch (error) {
          this.reconcileJob(id);
          const phase = this.get().jobs[id]?.phase;
          if (phase === "cancelled") return;
          // An unconfirmed cancellation might have stopped the transfer.
          // Never continue bytes or start it over on that assumption.
          if (phase !== "completed" && phase !== "reconciliation_required" &&
              (!this.app.session.online || uncertainCommand(error)))
            this.patch(id, {
              phase: "unknown", resumable: false, interrupted: false,
              error: "Cancellation hasn’t been confirmed. Check transfer history before sending again.",
            });
          throw error;
        }
      } else if (job.phase === "unknown" || (job.declaration && job.phase !== "failed")) {
        const error = "The computer hasn’t confirmed whether this transfer was created. Check its history first.";
        this.patch(id, { phase: "unknown", resumable: false, error });
        throw new Error(error);
      }
      this.reconcileJob(id);
      if (this.get().jobs[id]?.phase === "completed")
        throw new Error(
          "The file finished arriving before cancellation. It remains on the computer.",
        );
      this.patch(id, { phase: "cancelled", resumable: false, interrupted: false, error: null });
      announce(job.phase === "reconciliation_required" ? `Cleared ${job.name}.` : `Cancelled ${job.name}.`);
    } finally {
      this.cancelling.delete(id);
      allowPark();
    }
  }
}
const managers = new Map<string, TransferManager>();
export function transferManager(app: Pick<App, "platform" | "profile" | "session">): TransferManager {
  let m = managers.get(app.profile.profileId);
  if (!m) {
    m = new TransferManager(app);
    managers.set(app.profile.profileId, m);
  }
  m.bind(app);
  return m;
}
