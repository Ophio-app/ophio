// SPDX-License-Identifier: Apache-2.0
//
// The boundary between the interface and whatever carries protocol frames.
// In the app the native layer owns TLS pinning, the device key and the
// authentication handshake; this side only ever sees authenticated frames.

import type {
  ErrorCode,
  Authenticated,
  Challenge,
  ClientFrame,
  MediaClientFrame,
  MediaServerFrame,
  PairingOffer,
  PairResponse,
  ServerFrame,
  SpeechClientFrame,
  SpeechServerFrame,
  TerminalClientFrame,
  TerminalServerFrame,
  TransferClientFrame,
  TransferServerFrame,
  ProtocolVersion,
  AppOffer,
  AlertType,
  Tier,
} from "../protocol/types";
import type { ParsedPairingLink } from "../protocol/pairing";

export type LinkState =
  | { state: "idle" }
  | { state: "parked" }
  | { state: "connecting"; attempt: number }
  | { state: "authenticating" }
  | { state: "online"; since: number; route?: "direct" | "relay" }
  | {
      state: "offline"; since: number; reason: string; code?: ErrorCode; retryAt: number | null;
      /** Another device answered at the computer's address: no address presented
       * the pinned certificate. The link keeps trying. */
      mismatch?: boolean;
      /** The computer is reached over Tailscale and this phone is not on it. */
      noTailscale?: boolean;
    }
  /** Will not retry without the person acting (revoked, incompatible). */
  | { state: "failed"; reason: LinkFailure; detail: string };

export type LinkFailure =
  | "revoked"
  | "incompatible_version"
  | "unauthenticated"
  | "not_paired"
  | "unreachable"
  | "local_network_permission";

export type LinkEvent =
  | { type: "state"; state: LinkState }
  /** `opened`: the link sent its `Opening` right behind the handshake, so the
   * answers are already on their way. */
  | { type: "authenticated"; challenge: Challenge; auth: Authenticated; opened?: boolean }
  | { type: "frame"; frame: ServerFrame };

/** The page's first reads, handed to the link before it connects so they
 * leave with the handshake's last message instead of a round trip after it.
 * Never a command: nothing here changes the computer. */
export interface Opening {
  /** Only sent to the computer still in this boot, which is known to
   * understand them; otherwise the link drops them and `opened` is false. */
  bootEpoch: string;
  frames: Extract<ClientFrame, { type: "query" | "subscribe" }>[];
}

/** Control connection to one paired computer. */
/** Who asks a link to try again now: the person tapping Retry, the app or
 * network coming back, or the page for no reason it gives. The native link
 * lets the person through at once and limits the others, so they can't
 * turn its waits into a storm. */
export type ConnectAsk = "person" | "event";

export interface ControlLink {
  connect(ask?: ConnectAsk): void;
  disconnect(): void;
  /** Let the native activity pause this socket when it has left the screen. */
  setParkable?(allowed: boolean): void;
  /** Returns false when the link is not online; nothing is queued. */
  send(
    frame: Exclude<ClientFrame, { type: "hello" } | { type: "authenticate" }>,
  ): boolean;
  /** Replaces what the next connection opens with; it is used at most once.
   * Set again whenever the link reports `connecting`. Absent from an app that
   * predates it. */
  setOpening?(opening: Opening | null): void;
  /** The app or its network came back, so what the link believes may be
   * stale: ends a wait between attempts, and has a link that looks online
   * prove it within about a second, or dials a replacement. Cheap enough to
   * call on every such event. Absent from an app that predates it. */
  check?(): void;
  listen(listener: (e: LinkEvent) => void): () => void;
}

export type MediaEvent =
  | { type: "state"; state: LinkState }
  | { type: "text"; frame: MediaServerFrame }
  | { type: "binary"; data: Uint8Array };

export interface MediaLink {
  send(frame: MediaClientFrame): boolean;
  close(): void;
  listen(listener: (e: MediaEvent) => void): () => void;
}

export type TerminalEvent =
  | { type: "state"; state: LinkState }
  | { type: "text"; frame: TerminalServerFrame }
  | { type: "output"; data: Uint8Array };

export interface TerminalLink {
  send(frame: TerminalClientFrame): boolean;
  /** Raw input bytes for the attached terminal. Dropped when offline. */
  input(bytes: Uint8Array): boolean;
  close(): void;
  listen(listener: (e: TerminalEvent) => void): () => void;
}

export type SpeechEvent =
  | { type: "state"; state: LinkState }
  | { type: "text"; frame: SpeechServerFrame }
  | { type: "level"; rms: number }
  /** The phone's microphone started: transcript times count from here. */
  | { type: "capturing" };

export type AppPresence = "foreground" | "covered" | "background";

export interface SpeechLink {
  /** The ordinary speech link captures from the microphone; recordedSpeech takes chunks instead. */
  send(frame: SpeechClientFrame): boolean;
  close(): void;
  listen(listener: (e: SpeechEvent) => void): () => void;
}

export type TransferEvent =
  | { type: "state"; state: LinkState }
  | { type: "text"; frame: TransferServerFrame }
  /** Download bytes, in order from the offset in the last `sending` frame. */
  | { type: "chunk"; data: Uint8Array };

/** Resumable file bytes; transfers are declared by command first. */
export interface TransferLink {
  send(frame: TransferClientFrame): boolean;
  /**
   * Upload bytes (at most MAX_CHUNK_BYTES). Resolves once the platform has
   * handed them to the connection, so callers can pace large files; false
   * when offline.
   */
  chunk(bytes: Uint8Array): Promise<boolean>;
  /** Whether other files are still ahead of this one. It connects by itself
   * when its turn comes, so its silence until then is not a failure. */
  queued?(): boolean;
  close(): void;
  listen(listener: (e: TransferEvent) => void): () => void;
}

/** A remembered computer. Keys and certificate pins stay in native storage. */
export interface HostProfile {
  profileId: string;
  hostId: string;
  name: string;
  addresses: string[];
  /** Hex SHA-256 of the pinned certificate, shown for verification. */
  certSha256: string;
  pairedAt: number;
  deviceId: string;
  /** How Android protects this profile’s device key. */
  keyProtection?: "keystore" | "wrapped";
}

export interface PairingResult {
  profile: HostProfile;
  response: PairResponse;
}

/** A local share, never an instruction to the computer. */
export interface SharedItem {
  /** Stable intake id, usable by a persisted inbox for deduplication. */
  id?: string;
  name: string;
  mime: string;
  bytes?: Uint8Array;
  text?: string;
  /** An item can be refused independently of the other items in a share. */
  error?: string;
}

export interface LocalNotification {
  id: string;
  title: string;
  body: string;
  route?: unknown;
  /** Android's category: questions and approvals, or finished tasks. */
  category?: "needs_you" | "finished";
  /** Finished tasks from one computer stack under its name. */
  group?: string;
  groupTitle?: string;
  /** What it is about, for the type's own category where the device has
   * one per type. */
  alertType?: AlertType;
  /** The person chose Silent for its type: in the list, with no sound or
   * banner. A build that doesn't know it shows it as usual. */
  silent?: boolean;
  /** How it shows after the project's choice and the task's bell are
   * applied over this device's choice for its type. */
  want?: Tier;
  /** Android owns this project's membership across foreground/background posts. */
  fold?: { projectId: string; project: string; computer: string };
  /** Individual notification identities represented by a project summary. */
  handles?: string[];
}

/** How the background watcher's connection to one computer is doing. */
export type AlertStatus = "connecting" | "watching" | "update_needed" | "unreachable" | "not_allowed" | "local_network_permission";
/** Whether one computer can send alerts while the phone can't reach it. */
export type PushStatus = "working" | "waiting" | "too_old" | "off" | "not_allowed" | "refused" | "unreachable" | "failed" | "other";
export interface AlertSettings {
  enabled: boolean;
  detail: "minimal" | "task_title";
}
export interface AlertsState {
  /** Null until the person has been asked. `enabled` is whether alerts keep
   * coming once Øphio is closed; while it runs, the watcher always posts. */
  settings: AlertSettings | null;
  /** By profile id, while the watcher runs. */
  statuses: Record<string, AlertStatus>;
  /** When the watcher last heard from each computer, ms by this phone's
   * clock, by profile id. Absent from an app that predates it. */
  heard?: Record<string, number>;
  /** This phone's choice for each type, as Android's categories say: its
   * own settings can change them too. Absent from an app that predates it. */
  tiers?: Partial<Record<AlertType, Tier>>;
  /** Whether Android's shade says, quietly, when alerts are paused because
   * a computer can't be reached. On unless turned off. Absent from an app
   * that predates it. */
  pausedNotice?: boolean;
  /** Alerts through a push app while the phone can't reach a computer. */
  push?: {
    /** The person turned it on. Off by default. */
    on: boolean;
    /** This copy of the app can use a push app (Android only). */
    available: boolean;
    distributors: { id: string; name: string }[];
    distributor: string | null;
    /** By profile id, for paired computers seen since the app started. */
    computers: Record<string, PushStatus>;
  };
  android: {
    running: boolean;
    /** True only while Android's service runs, not for the screen's watcher. */
    serviceRunning?: boolean;
    /** Android lets the watcher run without battery limits, which it needs
     * to keep running once the app leaves the screen. */
    unrestricted: boolean;
    /** The two categories of older builds, before one per type. */
    needsYou?: boolean;
    finished?: boolean;
  };
}
/** A type's Android category, "follow": the one for a type a project or
 * a task's bell raises above this phone's choice, or "paused": the note that
 * alerts are paused. */
export type AlertChannel = AlertType | "follow" | "paused";
/** Alerts while the app is closed, from a watcher that runs without the screen. */
export interface BackgroundAlerts {
  state(): Promise<AlertsState>;
  /** Saves the choice and starts or stops the watcher. */
  configure(settings: AlertSettings): Promise<AlertsState>;
  /** Android's own dialog to let the watcher run without battery limits. */
  battery(): Promise<void>;
  /** Android's settings for one category of alert. */
  channel(channel: AlertChannel): Promise<void>;
  /** Sets how one type shows on this phone, at once. Off also clears its
   * notifications showing. Absent from an app that predates it. */
  setTier?(alertType: AlertType, tier: Tier): Promise<AlertsState>;
  /** Turns the note that alerts are paused on or off. Off also clears it
   * from the shade. Absent from an app that predates it. */
  pausedNotice?(on: boolean): Promise<AlertsState>;
  /** Changes whether away alerts are on. Absent from an app that predates it. */
  push?(on: boolean): Promise<AlertsState>;
  /** Selects an installed push app to deliver away alerts. */
  pushDistributor?(id: string): Promise<AlertsState>;
  /** Asks the push app to set up away alerts again for one computer. */
  pushRetry?(profileId: string): Promise<AlertsState>;
  /** The person saw these items on screen: their notifications go, from
   * this phone and from the person's other devices. At most 200 a call. */
  handled?(profileId: string, attentionIds: string[]): Promise<void>;
  /** Alerts the app showed on its screen, which the watcher then does not raise. */
  seen?(profileId: string, attentionIds: string[]): Promise<void>;
  /** The app's screen began or stopped showing a computer's alerts. Only
   * that computer's wait for the app, not every computer it is connected to. */
  viewing?(profileId: string, on: boolean): Promise<void>;
}

export type NotificationPermission = "granted" | "promptable" | "blocked";

export interface SendOutbox {
  put(profileId: string, commandId: string, record: string): Promise<void>;
  list(profileId: string): Promise<string[]>;
  remove(profileId: string, commandId: string): Promise<void>;
}

export type LocalNetworkPromptState = "granted" | "promptable" | "blocked";
export type LocalNetworkPromptResult = "granted" | "denied" | "not_shown";

/** Everything the interface needs from the platform. */
export interface Platform {
  readonly kind: "native" | "simulated";
  /** Native fold geometry in CSS pixels relative to the current app WebView. */
  windowLayout?(): Promise<import("../platform/windowLayout").WindowLayout>;
  onWindowLayout?(listener: (layout: import("../platform/windowLayout").WindowLayout) => void): () => void;
  profiles(): Promise<HostProfile[]>;
  /** Android requires this permission for addresses on the local network. */
  localNetworkNeeded?(addresses: string[]): Promise<boolean>;
  localNetworkPromptState?(): Promise<LocalNetworkPromptState>;
  requestLocalNetwork?(): Promise<LocalNetworkPromptResult>;
  openLocalNetworkSettings?(): Promise<void>;
  parsePairingLink(link: string): ParsedPairingLink;
  /**
   * The computer holds the request until its owner confirms it there.
   * `waiting` receives the six-digit code both screens show meanwhile. A
   * computer already paired here is refused unless `replace`, which keeps the
   * new pairing in place of the earlier one.
   */
  pair(offer: PairingOffer, deviceName: string, replace: boolean, waiting: (code: string) => void): Promise<PairingResult>;
  /** Withdraws the request waiting for the computer's owner. Nothing is paired. */
  cancelPairing(): Promise<void>;
  /** The name this device shows for the computer; the computer keeps its own. */
  renameProfile(profileId: string, name: string): Promise<HostProfile>;
  forget(profileId: string): Promise<void>;
  /** Sends whose answer the phone may not have heard, kept in storage that
   * survives the app being killed. Written before a command leaves. */
  outbox?: SendOutbox;
  control(profileId: string): ControlLink;
  media(profileId: string): MediaLink;
  terminal(profileId: string): TerminalLink;
  speech(profileId: string): SpeechLink;
  recordedSpeech?(profileId: string): SpeechLink & { chunk(bytes: Uint8Array): Promise<boolean> };
  /** Request the phone’s permission without opening a recording. */
  requestSpeechMicrophone?(): Promise<boolean>;
  transfer(profileId: string): TransferLink;
  /** Scan a pairing QR code with the camera, if the platform can. */
  scanPairingCode?(): Promise<string | null>;
  openExternal(url: string): Promise<void>;
  /** Plain-text system sharing, or clipboard on platforms without a share sheet. */
  shareText?(text: string): Promise<"shared" | "copied">;
  feedback?: import("./feedback").FeedbackDevice;
  liveMedia?: import("./liveMedia").LiveMedia;
  preview?(
    profileId: string, previewId: string, sourceUrl: string,
    changed: (state: import("./preview").PreviewState) => void,
    taskId?: string | null, ask?: import("./preview").PreviewAsk,
    feedback?: (result: import("./feedback").FeedbackRecording | Error) => void,
    recordAgain?: boolean,
  ): Promise<import("./preview").PreviewHandle>;
  pendingPreviews?(profileId: string, previewId: string): Promise<import("./preview").PreviewPicture[]>;
  haptic?(kind: "tap" | "confirm"): void;
  saveToPhone?(blob: Blob, name: string): Promise<{ savedAs: string }>;
  /** Largest file, in bytes, this device takes from the computer. */
  downloadLimit?: number;
  onShared?(
    listener: (items: SharedItem[]) => void | Promise<void>,
  ): () => void;
  /** Explicit foreground permission request; never posts a task alert. */
  requestNotifications?(): Promise<void>;
  notify?(notification: LocalNotification): void | Promise<void>;
  /** Native posting and cancellation own project summaries; the page sends individuals. */
  readonly nativeNotificationFolding?: boolean;
  /** Clears alerts by id, whichever of the app and the watcher raised them. */
  cancelNotifications?(ids: string[]): Promise<void>;
  onNotificationOpen?(
    listener: (notification: { id: string; route?: unknown }) => void,
  ): () => void;
  appInfo?(): Promise<{
    version: string;
    build: string;
    keyProtection: string;
    installerPackage?: string | null;
    /** The name the person gave this device, or its model. */
    deviceName?: string;
    protocol?: ProtocolVersion;
  }>;
  /** Updates this app to one a paired computer offers. Sideloaded Android builds only. */
  appUpdate?: AppUpdater;
  /** The store that manages updates for this build, regardless of installer metadata. */
  readonly appUpdateSource?: "google-play";
  keepAwake?(on: boolean): void;
  /** Hide the system bars while a display is shown full screen. */
  immersive?(on: boolean): void;
  alerts?: BackgroundAlerts;
  /** Local authentication only; never conveys computer authority. */
  appLock?: AppLock;
  onAppLink?(listener: (url: string) => void): () => void;
  onPlatformError?(
    listener: (error: { operation: string; message: string }) => void,
  ): () => void;
  notificationPermission?(): Promise<NotificationPermission>;
  openNotificationSettings?(): Promise<void>;
  /** Native activity resumed, including a return from Android settings. */
  onForeground?(listener: () => void): () => void;
  /** Native activity presence. Android can pause even for a dialog over the app. */
  onAppPresence?(listener: (presence: AppPresence) => void): () => void;
}

/** What Android made of an update the app handed it. */
export interface AppUpdateResult {
  /** Android asks the person; installed apps restart; failed ones explain. */
  state: "asking" | "installed" | "failed";
  message: string | null;
}
export interface AppUpdater {
  /**
   * The offer this app can update to, if any, the version it runs, and what
   * Android asks first. With `openSettings`, a phone that doesn't yet let the
   * app install apps first opens Android's setting for that; the answer
   * describes the phone before the person changes anything there.
   */
  check(offers: AppOffer[], options?: { openSettings?: boolean }): Promise<{
    offer: AppOffer | null;
    version: string;
    /** Android lets the app install apps (its Install unknown apps setting). */
    allowed: boolean;
    /**
     * Android asks the person to confirm each update even once that is
     * allowed: before Android 12, or when another app owns its updates.
     */
    asks: boolean;
  }>;
  /** Hands Android the app, verified as `sha256`; the result follows by `onResult`. */
  install(profileId: string, app: Blob, sha256: string): Promise<void>;
  onResult(listener: (result: AppUpdateResult) => void): () => void;
}

/** Native-owned, persisted local lock policy. Browser platforms omit this. */
export interface AppLockState {
  available: boolean;
  reason: string | null;
  enabled: boolean;
  locked: boolean;
  relockMinutes: 0 | 1 | 5 | 15;
}
export interface AppLock {
  state(): Promise<AppLockState>;
  configure(enabled: boolean, relockMinutes: AppLockState["relockMinutes"]): Promise<AppLockState>;
  unlock(): Promise<AppLockState>;
  /** Asks for the phone's own unlock before one sensitive action, every time,
   * whether or not the app lock is on. `title` names the action. */
  confirm?(title: string): Promise<AppLockState>;
  lock(): Promise<AppLockState>;
  listen(listener: (state: AppLockState) => void): () => void;
}
