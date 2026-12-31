// SPDX-License-Identifier: Apache-2.0
//
// Platform backed by the app's native layer (src-tauri). The native side owns
// TLS with certificate pinning, the device key (kept in Android Keystore, or
// sealed by the iPhone's Secure Enclave) and the authentication handshake,
// and hands this side authenticated frames only.
//
// IPC contract (implemented in src-tauri/src/links.rs):
//   profiles() -> HostProfile[]
//   pair({ offer, deviceName, replace, waiting: Channel<string> }) -> PairingResult
//   pair_cancel()
//   rename_profile({ profileId, name }) -> HostProfile
//   forget({ profileId })
//   link_page() -> number                 the page loaded now
//   link_open({ page, profileId, kind, events: Channel<NativeLinkEvent | ArrayBuffer> }) -> number
//                                         refused for a page since left
//   link_connect({ linkId })              starts a control link; once
//                                         started, tries again now
//   link_check({ linkId })                the app or its network came back
//   link_opening({ linkId, number, opening }) the next connection's first reads
//   link_send({ linkId, text }) -> bool   one JSON frame
//   link_send_binary(bytes, header "x-link-id") -> bool
//   link_sent({ linkId }) -> number       messages it has handed this page
//   link_close({ linkId })
// Binary frames from the host arrive on the channel as ArrayBuffer.

import { nativeLifecycle, type LifecycleEvent } from "../platform/nativeLifecycle";
import { parseWindowLayout, unavailableWindowLayout, type WindowLayout } from "../platform/windowLayout";
import { Channel, invoke as tauriInvoke } from "@tauri-apps/api/core";
import type {
  AlertType,
  Authenticated,
  Challenge,
  ClientFrame,
  MediaClientFrame,
  PairingOffer,
  ServerFrame,
  SpeechClientFrame,
  TerminalClientFrame,
  TransferClientFrame,
  Tier,
} from "../protocol/types";
import { parsePairingLink } from "../protocol/pairing";
import { ANDROID_SAVE_LIMIT } from "./transfer";
import { isExternalUrl } from "./externalUrl";
import { onIPhone } from "../design/formFactor";
import type {
  AlertChannel,
  AlertSettings,
  AlertsState,
  ConnectAsk,
  ControlLink,
  HostProfile,
  LinkEvent,
  LinkState,
  LocalNetworkPromptResult,
  LocalNetworkPromptState,
  LocalNotification,
  MediaEvent,
  MediaLink,
  PairingResult,
  Platform,
  NotificationPermission,
  Opening,
  SharedItem,
  SpeechEvent,
  AppPresence,
  SpeechLink,
  TerminalEvent,
  TerminalLink,
  TransferEvent,
  TransferLink,
  AppUpdater,
  AppUpdateResult,
} from "./link";

/** Keep typed native errors readable by the existing UI error handlers,
 * with the protocol code that says how, for instance, a pairing ended. */
async function invoke<T>(...args: Parameters<typeof tauriInvoke>): Promise<T> {
  try {
    return await tauriInvoke<T>(...args);
  } catch (error) {
    if (error instanceof Error) throw error;
    const typed = typeof error === "object" && error !== null ? error : {};
    const message =
      "message" in typed && typeof typed.message === "string"
        ? typed.message
        : "This device could not complete this operation.";
    const code = "code" in typed && typeof typed.code === "string" ? typed.code : undefined;
    const detail = "detail" in typed ? typed.detail : undefined;
    throw Object.assign(new Error(message), code && { code }, detail !== undefined && { detail });
  }
}

type LinkKind = "control" | "media" | "terminal" | "speech" | "transfer";

type NativeLinkEvent =
  | { type: "state"; state: LinkState }
  /** `opened`: the number of the opening this connection sent, if any. */
  | { type: "authenticated"; challenge: Challenge; auth: Authenticated; opened?: number }
  | { type: "text"; text: string }
  /** Speech only: microphone level measured on the phone. */
  | { type: "level"; rms: number }
  /** Speech only: the phone's microphone started. */
  | { type: "capturing" };

// A replacement side link must wait for the previous native slot to be freed.
const closingLinks = new Map<string, Promise<unknown>>();

/** File links the native side holds open to one computer at once
 * (`links_per_computer` in links.rs). It refuses any more. */
export const TRANSFER_LINKS = 4;

/** Files past that limit wait here, oldest first. A chat with more pictures
 * than links once showed "The connection is busy" in place of the rest. */
class Turns {
  #taken = 0;
  #waiting: (() => void)[] = [];

  /** Calls `start` when there is a link to use: now, if one is free. Returns
   * what gives the place back, or leaves the line if it never came. */
  take(start: () => void): () => void {
    let state: "waiting" | "started" | "over" = "waiting";
    const begin = () => { state = "started"; start(); };
    if (this.#taken < TRANSFER_LINKS) {
      this.#taken += 1;
      begin();
    } else this.#waiting.push(begin);
    return () => {
      if (state === "waiting") this.#waiting = this.#waiting.filter((w) => w !== begin);
      if (state === "started") {
        // The place passes straight to the next in line.
        const next = this.#waiting.shift();
        if (next) next();
        else this.#taken -= 1;
      }
      state = "over";
    };
  }
}
const transferTurns = new Map<string, Turns>();

// The native side numbers each page it loads and refuses a link for any
// other, so a reload never leaves one of this page's behind. A page is asked
// again once a link was refused: it may have asked before its own load was
// counted.
let loadedPage: Promise<number> | undefined;
function currentPage(): Promise<number> {
  loadedPage ??= invoke<number>("link_page");
  return loadedPage;
}

/** How often a watched link checks that what the native side sent arrived. */
export const LINK_CHECK_MS = 5_000;

/** One native link: owns its id, state and listener fan-out. */
class NativeLink<E> {
  #id: Promise<number>;
  #open: () => Promise<number>;
  /** The native side refused this link; Retry connection opens it again. */
  #refused = false;
  #state: LinkState = { state: "idle" };
  #listeners = new Set<(e: E) => void>();
  #closed = false;
  #key: string;
  #started = false;
  #parking?: { revision: number; allowed: boolean };
  /** The channel this link's messages arrive on now, and how many have. */
  #events: Channel<NativeLinkEvent | ArrayBuffer> | undefined;
  #received = 0;
  /** At the last check: what the native side had sent, and what had arrived. */
  #checked: { sent: number; received: number } | null = null;
  #watch: ReturnType<typeof setInterval> | undefined;
  /** A file link that waits for its turn, and what ends that turn. */
  #queued = false;
  #endTurn: (() => void) | undefined;

  constructor(
    profileId: string,
    kind: LinkKind,
    private readonly map: (
      e: NativeLinkEvent | ArrayBuffer,
      link: NativeLink<E>,
    ) => E | null,
    watch = false,
  ) {
    this.#key = `${profileId}:${kind}`;
    this.#open = () => {
      const events = this.#channel();
      return currentPage().then((page) => invoke<number>("link_open", { page, profileId, kind, events }));
    };
    this.#id = this.#opening(kind === "transfer" ? this.#turn(profileId) : undefined);
    if (watch) this.#watch = setInterval(() => void this.#missed(), LINK_CHECK_MS);
  }

  /** Resolves when this file link may open; undefined if that is now. */
  #turn(profileId: string): Promise<void> | undefined {
    let turns = transferTurns.get(profileId);
    if (!turns) transferTurns.set(profileId, (turns = new Turns()));
    let begin: (() => void) | undefined;
    this.#queued = true;
    this.#endTurn = turns.take(() => {
      this.#queued = false;
      begin?.();
    });
    if (!this.#queued) return undefined;
    return new Promise<void>((resolve) => {
      begin = () => {
        // Whoever waits for this link starts counting from here.
        this.#show({ state: "connecting", attempt: 1 });
        resolve();
      };
    });
  }

  get queued(): boolean {
    return this.#queued;
  }

  #show(state: LinkState): void {
    this.#state = state;
    const event = this.map({ type: "state", state }, this);
    if (event) for (const listener of this.#listeners) listener(event);
  }

  /** A new channel for the native side's messages; an earlier one's are
   * dropped from now on. */
  #channel(): Channel<NativeLinkEvent | ArrayBuffer> {
    const events = new Channel<NativeLinkEvent | ArrayBuffer>();
    this.#events = events;
    this.#received = 0;
    this.#checked = null;
    events.onmessage = (m) => {
      if (this.#closed || this.#events !== events) return;
      this.#received += 1;
      if (!(m instanceof ArrayBuffer)) {
        if (m.type === "state") this.#state = m.state;
        if (m.type === "authenticated")
          this.#state = { state: "online", since: Date.now() };
      }
      const e = this.map(m, this);
      if (e) for (const l of this.#listeners) l(e);
    };
    return events;
  }

  /** Whether the native side's messages still arrive. A channel delivers
   * them strictly in order, so one the webview failed to take holds back
   * every later one for good, and the page goes on showing the last state it
   * received: Connecting, say, while the computer answers. A page that has
   * gone a whole check without receiving what was already sent opens the
   * link again on a new channel. */
  async #missed(): Promise<void> {
    if (this.#closed || !this.#started) return;
    // A hidden page's webview may hold messages back until it is shown.
    if (document.visibilityState === "hidden") {
      this.#checked = null;
      return;
    }
    const id = this.#id;
    let sent: number;
    try {
      sent = await invoke<number>("link_sent", { linkId: await id });
    } catch {
      return;
    }
    if (this.#closed || this.#id !== id) return;
    const last = this.#checked;
    this.#checked = { sent, received: this.#received };
    if (last && this.#received === last.received && this.#received < last.sent)
      this.#reopen();
  }

  /** Close the native link and open another in its place. */
  #reopen(): void {
    const ended = this.#id
      .then((linkId) => invoke("link_close", { linkId }))
      .catch(() => undefined);
    this.#id = this.#opening(ended);
    this.#show({ state: "connecting", attempt: 1 });
    this.#start();
  }

  /** Open the native link, once `after` (or a replaced link's close) is done. */
  #opening(after = closingLinks.get(this.#key)): Promise<number> {
    const id = after ? after.then(this.#open) : this.#open();
    void id.then(linkId => {
      if (this.#parking && !this.#closed) return invoke("link_parkable", { linkId, ...this.#parking });
    }, (error: unknown) => this.#refuse(id, error)).catch(() => undefined);
    return id;
  }

  /** The native side has no link for `id`, so the next try opens one. */
  #refuse(id: Promise<number>, error: unknown): void {
    loadedPage = undefined;
    if (this.#id !== id) return;
    this.#refused = true;
    this.#failed(error);
  }

  #failed(error: unknown): void {
    if (this.#closed) return;
    const reason =
      error instanceof Error ? error.message : "The native connection failed.";
    this.#show({ state: "offline", since: Date.now(), reason, retryAt: null });
  }

  get online(): boolean {
    return this.#state.state === "online";
  }

  connect(ask?: ConnectAsk): void {
    if (this.#closed) return;
    if (this.#refused) {
      this.#refused = false;
      const ended = this.#id
        .then((linkId) => invoke("link_close", { linkId }))
        .catch(() => undefined);
      this.#id = this.#opening(ended);
    }
    this.#start(ask);
  }

  #start(ask?: ConnectAsk): void {
    this.#started = true;
    const id = this.#id;
    void id
      .then((linkId) => invoke("link_connect", { linkId, ...(ask ? { ask } : {}) }))
      .catch((error: unknown) => this.#refuse(id, error));
  }

  check(): void {
    // The native side has nothing to check until it has a link.
    if (this.#refused) this.connect("event");
    else this.tell("link_check");
  }

  setParkable(allowed: boolean): void {
    if (this.#parking?.allowed === allowed) return;
    this.#parking = { revision: (this.#parking?.revision ?? 0) + 1, allowed };
    this.tell("link_parkable", this.#parking);
  }

  /** Tell the native link something it needs no answer to. */
  tell(command: string, args: Record<string, unknown> = {}): void {
    void this.#id
      .then((linkId) => (this.#closed ? undefined : invoke(command, { linkId, ...args })))
      .catch(() => undefined);
  }

  sendText(frame: unknown): boolean {
    if (!this.online || this.#closed) return false;
    const text = JSON.stringify(frame);
    void this.#id
      .then((linkId) => this.#closed ? false : invoke<boolean>("link_send", { linkId, text }))
      .then((sent) => {
        if (!sent)
          this.#failed(new Error("The connection could not send this frame."));
      })
      .catch((error: unknown) => this.#failed(error));
    return true;
  }

  sendBinary(bytes: Uint8Array): boolean {
    if (!this.online || this.#closed) return false;
    void this.#id
      .then((linkId) =>
        this.#closed ? false : invoke<boolean>("link_send_binary", bytes, {
          headers: { "x-link-id": String(linkId) },
        }),
      )
      .then((sent) => {
        if (!sent)
          this.#failed(new Error("The connection could not send these bytes."));
      })
      .catch((error: unknown) => this.#failed(error));
    return true;
  }

  /** Like sendBinary, but resolves once the native side has taken the bytes. */
  async sendBinaryPaced(bytes: Uint8Array): Promise<boolean> {
    if (!this.online || this.#closed) return false;
    try {
      const linkId = await this.#id;
      return await invoke<boolean>("link_send_binary", bytes, {
        headers: { "x-link-id": String(linkId) },
      });
    } catch {
      return false;
    }
  }

  close(): void {
    if (this.#closed) return;
    this.#closed = true;
    clearInterval(this.#watch);
    this.#state = { state: "idle" };
    if (this.#queued) {
      // It never opened, so there is nothing for the native side to close.
      this.#endTurn?.();
      return;
    }
    const closing = this.#id
      .then((linkId) => invoke("link_close", { linkId }))
      .catch(() => undefined);
    if (this.#endTurn) {
      void closing.then(this.#endTurn);
      return;
    }
    closingLinks.set(this.#key, closing);
    void closing.then(() => {
      if (closingLinks.get(this.#key) === closing) closingLinks.delete(this.#key);
    });
  }

  listen(listener: (e: E) => void): () => void {
    this.#listeners.add(listener);
    return () => this.#listeners.delete(listener);
  }
}

function parse<T>(text: string): T | null {
  try {
    return JSON.parse(text) as T;
  } catch {
    return null;
  }
}

class NativeControlLink implements ControlLink {
  #link: NativeLink<LinkEvent>;
  /** Counts the openings set, so that a connection that left with an earlier
   * one is not taken to have sent the last. */
  #opening = 0;
  constructor(profileId: string) {
    this.#link = new NativeLink<LinkEvent>(profileId, "control", (m) => {
      if (m instanceof ArrayBuffer) return null;
      switch (m.type) {
        case "state":
          return { type: "state", state: m.state };
        case "authenticated":
          return {
            type: "authenticated",
            challenge: m.challenge,
            auth: m.auth,
            opened: m.opened !== undefined && m.opened === this.#opening,
          };
        case "text": {
          const frame = parse<ServerFrame>(m.text);
          return frame ? { type: "frame", frame } : null;
        }
        case "level":
        case "capturing":
          return null;
      }
    }, true);
  }
  connect(ask?: ConnectAsk): void {
    this.#link.connect(ask);
  }
  setOpening(opening: Opening | null): void {
    this.#opening += 1;
    this.#link.tell("link_opening", { number: this.#opening, opening });
  }
  check(): void {
    this.#link.check();
  }
  setParkable(allowed: boolean): void {
    this.#link.setParkable(allowed);
  }
  disconnect(): void {
    this.#link.close();
  }
  send(
    frame: Exclude<ClientFrame, { type: "hello" } | { type: "authenticate" }>,
  ): boolean {
    if (__PERSONAL_BUILD__ && (frame.type as string) === "trouble_batch") {
      if (!this.#link.online) return false;
      // No application request depends on this write. A missing receipt
      // means retry later, not that the user's connection has gone away.
      this.#link.tell("link_send", { text: JSON.stringify(frame) });
      return true;
    }
    return this.#link.sendText(frame);
  }
  listen(listener: (e: LinkEvent) => void): () => void {
    return this.#link.listen(listener);
  }
}

function sideLink<E, C>(
  profileId: string,
  kind: LinkKind,
  binary: (data: Uint8Array) => E,
  text: (frame: unknown) => E,
  level?: (rms: number) => E,
  capturing?: () => E,
) {
  const link = new NativeLink<E>(profileId, kind, (m) => {
    if (m instanceof ArrayBuffer) return binary(new Uint8Array(m));
    switch (m.type) {
      case "state":
        return { type: "state", state: m.state } as E;
      case "authenticated":
        return {
          type: "state",
          state: { state: "online", since: Date.now() },
        } as E;
      case "text": {
        const f = parse<unknown>(m.text);
        return f ? text(f) : null;
      }
      case "level":
        return level ? level(m.rms) : null;
      case "capturing":
        return capturing ? capturing() : null;
    }
  });
  link.connect();
  return {
    link,
    send: (frame: C) => link.sendText(frame),
    close: () => link.close(),
    listen: (l: (e: E) => void) => link.listen(l),
  };
}

import { nativePreview, pendingPreviews } from "./preview";
import type { FeedbackDevice, FeedbackRecording } from "./feedback";

const feedback: FeedbackDevice = {
  async record() {
    const recording = await invoke<FeedbackRecording | null>("feedback_record");
    if (!recording) throw new DOMException("Recording cancelled.", "AbortError");
    return recording;
  },
  stop: () => invoke<void>("feedback_stop"),
  play: (id) => invoke<void>("feedback_play", { id }),
  async read(id, part, offset, length) {
    if (!Number.isSafeInteger(length) || length < 1 || length > 256 * 1024 ||
        !Number.isSafeInteger(offset) || offset < 0) throw new Error("Invalid recording range.");
    const bytes = await invoke<ArrayBuffer>("feedback_read", { id, part, offset, length });
    if (!bytes.byteLength || bytes.byteLength > length) throw new Error("The recording could not be read.");
    return new Uint8Array(bytes);
  },
  discard: (id) => invoke<void>("feedback_discard", { id }),
};

function speechLink(profileId: string) {
  return sideLink<SpeechEvent, SpeechClientFrame>(
    profileId,
    "speech",
    () => ({ type: "level", rms: 0 }),
    (frame) => ({ type: "text", frame }) as SpeechEvent,
    (rms) => ({ type: "level", rms }),
    () => ({ type: "capturing" }),
  );
}

export function createNativePlatform(): Platform {
  const integrations = nativeIntegrations();
  return {
    ...integrations,
    kind: "native",
    preview: nativePreview,
    pendingPreviews,
    profiles: () => invoke<HostProfile[]>("profiles"),
    ...(/Android/i.test(navigator.userAgent) || onIPhone() ? {
      liveMedia: async (request) => invoke<import("./liveMedia").LiveSample>("live_media", { page: await currentPage(), request }),
      recordedSpeech(profileId: string) {
        const speech = speechLink(profileId);
        return {
          ...speech,
          send: (frame: SpeechClientFrame) => speech.link.sendText(
            frame.type === "start" ? { ...frame, recorded: true } : frame,
          ),
          chunk: (bytes: Uint8Array) => speech.link.sendBinaryPaced(bytes),
        };
      },
    } : {}),
    ...(/Android/i.test(navigator.userAgent) ? {
      feedback,
      localNetworkNeeded: (addresses: string[]) => invoke<boolean>("local_network_needed", { addresses }),
      localNetworkPromptState: () => invoke<LocalNetworkPromptState>("local_network_prompt_state"),
      requestLocalNetwork: () => invoke<LocalNetworkPromptResult>("request_local_network"),
      openLocalNetworkSettings: () => invoke<void>("local_network_settings"),
    } : {}),
    parsePairingLink,
    pair: (offer: PairingOffer, deviceName: string, replace: boolean, onCode: (code: string) => void) => {
      const waiting = new Channel<string>();
      waiting.onmessage = onCode;
      return invoke<PairingResult>("pair", { offer, deviceName, replace, waiting });
    },
    cancelPairing: () => invoke<void>("pair_cancel"),
    renameProfile: (profileId: string, name: string) => invoke<HostProfile>("rename_profile", { profileId, name }),
    forget: (profileId: string) => invoke<void>("forget", { profileId }),
    outbox: {
      put: (profileId, commandId, record) =>
        invoke<void>("outbox_put", { profileId, commandId, record }),
      list: (profileId) => invoke<string[]>("outbox_list", { profileId }),
      remove: (profileId, commandId) =>
        invoke<void>("outbox_remove", { profileId, commandId }),
    },
    control: (profileId) => new NativeControlLink(profileId),
    media(profileId): MediaLink {
      return sideLink<MediaEvent, MediaClientFrame>(
        profileId,
        "media",
        (data) => ({ type: "binary", data }),
        (frame) => ({ type: "text", frame }) as MediaEvent,
      );
    },
    terminal(profileId): TerminalLink {
      const s = sideLink<TerminalEvent, TerminalClientFrame>(
        profileId,
        "terminal",
        (data) => ({ type: "output", data }),
        (frame) => ({ type: "text", frame }) as TerminalEvent,
      );
      return { ...s, input: (bytes) => s.link.sendBinary(bytes) };
    },
    async requestSpeechMicrophone() {
      return (await invoke<{ granted: boolean }>("mic_request")).granted;
    },
    speech(profileId): SpeechLink {
      return speechLink(profileId);
    },
    transfer(profileId): TransferLink {
      const s = sideLink<TransferEvent, TransferClientFrame>(
        profileId,
        "transfer",
        (data) => ({ type: "chunk", data }),
        (frame) => ({ type: "text", frame }) as TransferEvent,
      );
      return { ...s, chunk: (bytes) => s.link.sendBinaryPaced(bytes), queued: () => s.link.queued };
    },
    async shareText(text) {
      if (await invoke<boolean>("share_text", { text })) return "shared";
      await navigator.clipboard.writeText(text);
      return "copied";
    },
    async scanPairingCode() {
      try {
        return await invoke<string | null>("scan_pairing_code");
      } catch (error) {
        integrations.report("Scan pairing code", error);
        return null;
      }
    },
    openExternal: (url: string) => {
      // The phone's own app opens it; nothing is sent until the person sends it.
      if (!isExternalUrl(url)) {
        return Promise.reject(
          new Error("Only web, email and phone addresses can be opened."),
        );
      }
      return invoke<void>("plugin:opener|open_url", { url, with: null });
    },
    haptic() {
      void invoke("haptic").catch(() => undefined);
    },
  };
}

type SharedDescriptor = {
  id: string;
  name: string;
  mime: string;
  size: number;
  text?: string;
  error?: string;
};
type NotificationOpen = { id: string; route?: unknown };
type DeviceEvent =
  | { type: "shared"; items: SharedDescriptor[] }
  | ({ type: "appUpdate" } & AppUpdateResult)
  | { type: "notificationOpen"; notification: NotificationOpen }
  | { type: "background" | "foreground" | "stopped" }
  | { type: "windowLayoutChanged"; layout: unknown }
  | LifecycleEvent;

function nativeIntegrations() {
  const lifecycle = nativeLifecycle();
  const sharedListeners = new Set<
    (items: SharedItem[]) => void | Promise<void>
  >();
  const notificationListeners = new Set<(n: NotificationOpen) => void>();
  const errorListeners = new Set<
    (e: { operation: string; message: string }) => void
  >();
  const platformErrors: { operation: string; message: string }[] = [];
  const pending: SharedDescriptor[] = [];
  const notifications: NotificationOpen[] = [];
  const foregroundListeners = new Set<() => void>();
  const presenceListeners = new Set<(presence: AppPresence) => void>();
  let presence: AppPresence = "foreground";
  const layoutListeners = new Set<(layout: WindowLayout) => void>();
  let latestLayout: WindowLayout | undefined;
  let layoutRevision = 0;
  const updateListeners = new Set<(result: AppUpdateResult) => void>();
  const seen = new Set<string>();
  let draining = false;
  const report = (operation: string, error: unknown) => {
    const message =
      error instanceof Error
        ? error.message
        : "This device could not complete this operation.";
    const failure = { operation, message };
    if (errorListeners.size)
      for (const listener of errorListeners) listener(failure);
    else {
      platformErrors.push(failure);
      if (platformErrors.length > 32) platformErrors.shift();
    }
  };
  const drain = async () => {
    if (draining || sharedListeners.size === 0) return;
    draining = true;
    // An item the app could not keep (its storage failed) stays
    // unacknowledged, so the phone still holds it, and is tried again on the
    // next drain, after the items behind it, which it must not hold up.
    const held: SharedDescriptor[] = [];
    try {
      while (pending.length && sharedListeners.size) {
        const descriptor = pending[0];
        if (!descriptor) break;
        const item: SharedItem = {
          id: descriptor.id,
          name: descriptor.name,
          mime: descriptor.mime,
        };
        try {
          if (descriptor.error) item.error = descriptor.error;
          else if (descriptor.text !== undefined) item.text = descriptor.text;
          else {
            if (
              !Number.isSafeInteger(descriptor.size) ||
              descriptor.size < 0 ||
              descriptor.size > 50 * 1024 * 1024
            )
              throw new Error("This shared file exceeds the 50 MB limit.");
            const bytes = new Uint8Array(descriptor.size);
            for (let offset = 0; offset < bytes.length; ) {
              const chunk = new Uint8Array(
                await invoke<ArrayBuffer>("shared_read", {
                  id: descriptor.id,
                  offset,
                }),
              );
              if (!chunk.length || offset + chunk.length > bytes.length)
                throw new Error(
                  "The shared file could not be read completely.",
                );
              bytes.set(chunk, offset);
              offset += chunk.length;
            }
            item.bytes = bytes;
          }
        } catch (error) {
          item.error =
            error instanceof Error
              ? error.message
              : "The shared item could not be read.";
        }
        if (!sharedListeners.size) break;
        try {
          for (const listener of sharedListeners) await listener([item]);
        } catch (error) {
          pending.shift();
          held.push(descriptor);
          report("Import shared item", error);
          continue;
        }
        pending.shift();
        await invoke("shared_ack", { id: descriptor.id }).catch(
          (error: unknown) => report("Import shared item", error),
        );
      }
    } finally {
      pending.push(...held);
      draining = false;
    }
  };
  const events = new Channel<DeviceEvent>();
  events.onmessage = (event) => {
    if (event.type === "windowLayoutChanged") {
      layoutRevision++;
      latestLayout = parseWindowLayout(event.layout) ?? unavailableWindowLayout();
      for (const listener of layoutListeners) listener(latestLayout);
      return;
    }
    if (event.type === "foreground" || event.type === "background" || event.type === "stopped") {
      presence = event.type === "background" ? "covered" : event.type === "stopped" ? "background" : "foreground";
      for (const listener of presenceListeners) listener(presence);
      if (presence === "foreground") for (const listener of foregroundListeners) listener();
      return;
    }
    if (event.type === "appLink" || event.type === "lockChanged") { lifecycle.receive(event); return; }
    if (event.type === "appUpdate") {
      for (const listener of updateListeners) listener({ state: event.state, message: event.message });
      return;
    }
    if (event.type === "shared") {
      for (const item of event.items)
        if (!seen.has(item.id)) {
          seen.add(item.id);
          pending.push(item);
        }
      void drain().catch((error: unknown) =>
        report("Import shared item", error),
      );
    } else if (event.type === "notificationOpen") {
      if (notificationListeners.size)
        for (const listener of notificationListeners)
          listener(event.notification);
      else notifications.push(event.notification);
    }
  };
  void invoke("device_events", { events }).catch((error: unknown) =>
    report("Device events", error),
  );
  const syncTheme = () => {
    void invoke("shell_theme", {
      dark: document.documentElement.dataset.theme === "dark",
    }).catch(() => undefined);
  };
  new MutationObserver(syncTheme).observe(document.documentElement, {
    attributes: true,
    attributeFilter: ["data-theme"],
  });
  syncTheme();
  const iphone = onIPhone();
  // This is a property of the packaged app, not of the installer Android reports.
  const googlePlay = import.meta.env.VITE_OPHIO_ANDROID_CHANNEL === "play";
  const appUpdate: AppUpdater = {
    check: (offers, options) => invoke("app_update_check", { offers, openSettings: options?.openSettings ?? false }),
    async install(profileId: string, app: Blob, sha256: string) {
      await invoke("app_update_begin", { profileId, size: app.size, sha256 });
      try {
        for (let offset = 0; offset < app.size; offset += 256 * 1024)
          await invoke("app_update_chunk", await app.slice(offset, offset + 256 * 1024).arrayBuffer());
        await invoke("app_update_commit");
      } catch (error) {
        await invoke("app_update_cancel").catch(() => undefined);
        throw error;
      }
    },
    onResult(listener: (result: AppUpdateResult) => void) {
      updateListeners.add(listener);
      return () => {
        updateListeners.delete(listener);
      };
    },
  };
  // iOS doesn't receive shared files or run the service that keeps alerts
  // coming while the app is closed.
  const androidOnly = {
    nativeNotificationFolding: true,
    onShared(listener: (items: SharedItem[]) => void | Promise<void>) {
      sharedListeners.add(listener);
      void drain().catch((error: unknown) =>
        report("Import shared item", error),
      );
      return () => {
        sharedListeners.delete(listener);
      };
    },
    alerts: {
      state: () => invoke<AlertsState>("alerts_state"),
      configure: (settings: AlertSettings) => invoke<AlertsState>("alerts_configure", { settings }),
      battery: () => invoke<void>("alerts_battery"),
      channel: (channel: AlertChannel) => invoke<void>("alerts_channel", { channel }),
      setTier: (alertType: AlertType, tier: Tier) => invoke<AlertsState>("alerts_set_tier", { alertType, tier }),
      pausedNotice: (on: boolean) => invoke<AlertsState>("alerts_paused_notice", { on }),
      push: (on: boolean) => invoke<AlertsState>("alerts_push", { on }),
      pushDistributor: (id: string) => invoke<AlertsState>("alerts_push_distributor", { id }),
      pushRetry: (profileId: string) => invoke<AlertsState>("alerts_push_retry", { profileId }),
      handled: (profileId: string, attentionIds: string[]) => invoke<void>("alerts_handled", { profileId, attentionIds }),
      seen: (profileId: string, attentionIds: string[]) => invoke<void>("alerts_seen", { profileId, attentionIds }),
      viewing: (profileId: string, on: boolean) => invoke<void>("alerts_viewing", { profileId, on }),
    },
  };
  return {
    ...lifecycle.capabilities,
    ...(iphone ? {} : androidOnly),
    ...(iphone ? {} : googlePlay ? { appUpdateSource: "google-play" as const } : { appUpdate }),
    async windowLayout(): Promise<WindowLayout> {
      const expected = layoutRevision;
      const value = parseWindowLayout(await invoke<unknown>("window_layout")) ?? unavailableWindowLayout();
      // An event received while the command ran describes the newer window.
      if (layoutRevision === expected) latestLayout = value;
      return latestLayout ?? value;
    },
    onWindowLayout(listener: (layout: WindowLayout) => void) {
      layoutListeners.add(listener);
      const expected = layoutRevision;
      queueMicrotask(() => {
        if (layoutListeners.has(listener) && latestLayout && expected === layoutRevision) listener(latestLayout);
      });
      return () => { layoutListeners.delete(listener); };
    },
    report,
    downloadLimit: ANDROID_SAVE_LIMIT,
    async saveToPhone(blob: Blob, name: string): Promise<{ savedAs: string }> {
      const { id } = await invoke<{ id: string }>("save_begin", {
        name,
        mime: blob.type || "application/octet-stream",
        size: blob.size,
      });
      try {
        for (let offset = 0; offset < blob.size; offset += 256 * 1024) {
          const chunk = await blob
            .slice(offset, offset + 256 * 1024)
            .arrayBuffer();
          await invoke("save_chunk", chunk, { headers: { "x-save-id": id } });
        }
        return await invoke<{ savedAs: string }>("save_finish", { id });
      } catch (error) {
        await invoke("save_cancel", { id }).catch(() => undefined);
        throw error;
      }
    },
    requestNotifications: () => invoke<void>("request_notifications"),
    notify(notification: LocalNotification) {
      return invoke<void>("notify", { notification });
    },
    cancelNotifications: (ids: string[]) => invoke<void>("cancel_notifications", { ids }),
    onNotificationOpen(listener: (notification: NotificationOpen) => void) {
      notificationListeners.add(listener);
      const waiting = notifications.splice(0);
      queueMicrotask(() => {
        if (notificationListeners.has(listener))
          for (const n of waiting) listener(n);
        else notifications.unshift(...waiting);
      });
      return () => {
        notificationListeners.delete(listener);
      };
    },
    appInfo: () =>
      invoke<{ version: string; build: string; keyProtection: string; deviceName?: string }>(
        "app_info",
      ),
    keepAwake(on: boolean) {
      void invoke("keep_awake", { on }).catch((error: unknown) =>
        report("Keep screen awake", error),
      );
    },
    immersive(on: boolean) {
      // The bars only cost room; a failure leaves them showing.
      void invoke("shell_immersive", { on }).catch(() => undefined);
    },
    onPlatformError(
      listener: (error: { operation: string; message: string }) => void,
    ) {
      errorListeners.add(listener);
      const waiting = platformErrors.splice(0);
      queueMicrotask(() => {
        if (errorListeners.has(listener))
          for (const error of waiting) listener(error);
        else platformErrors.unshift(...waiting);
      });
      return () => {
        errorListeners.delete(listener);
      };
    },
    notificationPermission: () => invoke<NotificationPermission>("notification_permission"),
    openNotificationSettings: () => invoke<void>("request_notifications", { openSettings: true }),
    onAppPresence(listener: (presence: AppPresence) => void) {
      presenceListeners.add(listener);
      listener(presence);
      return () => { presenceListeners.delete(listener); };
    },
    onForeground(listener: () => void) {
      foregroundListeners.add(listener);
      return () => { foregroundListeners.delete(listener); };
    },
  };
}
