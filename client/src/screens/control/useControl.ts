// SPDX-License-Identifier: Apache-2.0
import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type RefObject,
} from "react";
import { useApp, useHost, useLink, describeError } from "../../app/context";
import type { HostSession } from "../../host/session";
import { commandResult } from "../../host/commandResult";
import { useKeepAwake } from "../../platform/awake";
import { announce } from "../../design/Announcer";
import { toast } from "../../design/Toast";
import { useNow } from "../../design/time";
import { monitorControlTarget, reconcileControl, shareRenewal, showControlTarget, visibleControlViews } from "./controlViews";
import type {
  CommandReceipt,
  InputAction,
  LeaseView,
} from "../../protocol/types";
import { useLeaving } from "./leaving";
import { useLocalText } from "./local";
import { usePane } from "../../shell/pane";
import { useRoute, type RouteInfo } from "../../shell/Screen";
import type { Route, UiStore } from "../../app/ui";
import {
  frameFresh,
  FRAME_STALE_MS,
  InputSender,
  renewalDelay,
} from "./lease";
import { desktopBlocker, inputBlocker } from "./readiness";
import type { Picture } from "./useMedia";
import { useVoiceHold, voiceHoldsLease } from "./voiceHold";

const textActions = new WeakMap<HostSession, Map<string, InputAction>>();
// Remember the revision of recent input, so a late refusal for an old frame
// cannot pause a screen that has already recovered to a newer one.
const inputDetails = new WeakMap<HostSession, Map<string, { revision: number; paste: boolean }>>();
// Older computers omitted the target feature list. They still get an explicit attempt.
const supportsPaste = (features: string[] | undefined) => features?.includes("paste") ?? true;
const senders = new WeakMap<HostSession, InputSender>();
const releasedTargets = new WeakMap<HostSession, Map<string, string>>();
// Views that asked to control each display. A lease this phone holds is left
// only when no view still wants it, so a hidden view never drops another's.
const armedTargets = new WeakMap<HostSession, Map<string, Set<object>>>();
// Only a Back to the exact Desktop route under an armed Windows view can
// inherit control. Do not match unrelated routes or panes by display alone.
const windowReturns = new WeakMap<UiStore, {
  desktop: Route;
  tab: RouteInfo["tab"];
  session: HostSession;
  leaseId: string;
  generation: number;
  source: object;
  continued: () => void;
}>();
function armed(session: HostSession, id: string): Set<object> {
  let targets = armedTargets.get(session);
  if (!targets) {
    targets = new Map();
    armedTargets.set(session, targets);
  }
  let views = targets.get(id);
  if (!views) {
    views = new Set();
    targets.set(id, views);
  }
  return views;
}
export function releaseTarget(
  session: HostSession,
  id: string,
): string | undefined {
  return releasedTargets.get(session)?.get(id);
}
function inputSender(session: HostSession): InputSender {
  let sender = senders.get(session);
  if (!sender) {
    const actions = new Map<string, InputAction>();
    textActions.set(session, actions);
    const details = new Map<string, { revision: number; paste: boolean }>();
    inputDetails.set(session, details);
    sender = new InputSender((env, live = false) => {
      const key = `${env.lease_id}/${env.seq}`;
      details.set(key, { revision: env.geometry_revision, paste: env.action.action === "paste" });
      // Bound memory even when acknowledgements are lost or no view is mounted.
      if (details.size > 512) details.delete(details.keys().next().value!);
      // Live input may include passwords: it must not enter the composer draft
      // or recovery store, even when delivery is refused.
      if (!live && (env.action.action === "text" || env.action.action === "paste")) actions.set(key, env.action);
      const sent = session.sendInput(env);
      if (!sent) actions.delete(key);
      return sent;
    });
    senders.set(session, sender);
  }
  return sender;
}
export function releaseHuman(session: HostSession, lease: LeaseView): void {
  const pending = Object.values(session.commands.get()).some((c) =>
    c.body.command === "release_lease" && c.body.lease_id === lease.lease_id
    && ["sending", "accepted", "duplicate"].includes(c.phase)
    && !session.state.get().commandStages[c.id]?.error && Date.now() - c.issuedAt < 8_000);
  if (pending) return;
  const target = session.state
    .get()
    .targets.find((t) => t.target_id === lease.target_id);
  let targets = releasedTargets.get(session);
  if (!targets) {
    targets = new Map();
    releasedTargets.set(session, targets);
  }
  targets.set(lease.lease_id, lease.target_id);
  inputSender(session).retire(lease, target?.geometry.revision ?? 0);
  void session
    .command(
      { command: "release_lease", lease_id: lease.lease_id },
      { label: "Leaving control" },
    )
    .catch((e: unknown) =>
      toast(describeError(e, "The computer"), { tone: "stop" }),
    );
}

/** A lease request settles on the computer after admission. Wait for that
 * outcome; a refusal or an unconfirmed result is shown, never taken as granted. */
export async function grantedLease(
  session: HostSession,
  receipt: CommandReceipt | null,
  computer: string,
): Promise<LeaseView | null> {
  if (!receipt) return null;
  try {
    const effect = await commandResult(session, receipt);
    return effect?.kind === "lease_granted" ? effect.lease : null;
  } catch (e) {
    toast(describeError(e, computer), { tone: "stop" });
    return null;
  }
}

function pauseSupervised(session: HostSession, targetId: string): void {
  if (session.link.get().state !== "online") return;
  const state = session.state.get(),
    view = state.control[targetId];
  if (view?.input_state !== "agent") return;
  const runId =
    view.lease?.owner.kind === "agent" ? view.lease.owner.run_id : null;
  const taskId = runId ? state.runs[runId]?.task_id : null;
  const inFlight = Object.values(session.commands.get()).some(
    (c) =>
      (c.phase === "sending" ||
        c.phase === "unknown" ||
        c.phase === "accepted") &&
      ((c.body.command === "stop_task" &&
        c.body.task_id === taskId &&
        c.issuedAt >= (runId ? (state.runs[runId]?.admitted_at ?? 0) : 0)) ||
        (c.body.command === "pause_input" &&
          c.body.target_id === targetId &&
          c.issuedAt >= (view.lease?.granted_at ?? 0))),
  );
  if (inFlight) return;
  announce("Pause requested");
  void session
    .command(
      { command: "pause_input", target_id: targetId },
      { label: "Pause requested" },
    )
    .catch((e: unknown) =>
      toast(describeError(e, "The computer"), { tone: "stop" }),
    );
}

/** This route is the one on screen, and the app is in the foreground. */
export function useOnScreen(): boolean {
  const { active } = useRoute();
  const pane = usePane();
  const [foreground, setForeground] = useState(
    () => document.visibilityState !== "hidden",
  );
  useEffect(() => {
    const changed = () => setForeground(document.visibilityState !== "hidden");
    document.addEventListener("visibilitychange", changed);
    return () => document.removeEventListener("visibilitychange", changed);
  }, []);
  return active && foreground && (pane?.visible ?? true);
}

export function useVisible(): boolean {
  const visible = useOnScreen();
  const pane = usePane();
  useEffect(() => {
    if (!visible || (pane && !pane.active)) return;
    const frame = requestAnimationFrame(() => {
      const heading = (pane?.root ?? document).querySelector<HTMLElement>(
        ".tab:not(.is-hidden) .route:not(.is-hidden) :is(.bar__title, .ctx__title)",
      );
      // Focus already on this screen was put there on purpose: the shell
      // restoring the last control, or a finished send pointing at its result.
      const held = document.activeElement;
      if (held && held !== document.body && heading?.closest(".route")?.contains(held)) return;
      if (heading) {
        heading.tabIndex = -1;
        heading.focus({ preventScroll: true });
      }
    });
    return () => cancelAnimationFrame(frame);
  }, [visible, pane?.root]);
  return visible;
}

export function useControl(
  targetId: string | undefined,
  picture: RefObject<Picture>,
  visible: boolean,
  navigation?: RouteInfo,
) {
  const { session, profile, platform, ui } = useApp();
  const online = useLink().state === "online";
  const now = useNow();
  const view = useHost((s) => (targetId ? s.control[targetId] : undefined));
  const target = useHost((s) =>
    s.targets.find((t) => t.target_id === targetId),
  );
  const caps = useHost((s) => s.capabilities);
  const grants = useHost((s) => s.grants);
  const inputReason = inputBlocker(caps, target, view, grants);
  const pasteSupported = supportsPaste(target?.features);
  const boot = useHost((s) => s.bootEpoch);
  const [intent, setIntent] = useState(false);
  const intentRef = useRef(false);
  const continuedLease = useRef<{ id: string; generation: number } | null>(null);
  const self = useRef({}).current;
  const [reconciled, setReconciled] = useState(false);
  const [savedText, setSavedText] = useLocalText(`control.pending.${profile.profileId}.${targetId ?? "none"}`);
  const [pasteOffered, setPasteOffered] = useState(false);
  const [textPending, setTextPending] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [geometryPause, setGeometryPause] = useState<{ revision: number; at: number; leaseId: string; error?: string } | null>(null);
  const geometryPauseNow = useRef(geometryPause);
  geometryPauseNow.current = geometryPause;
  const lease = view?.lease;
  const leaving = useLeaving(session, lease);
  const hold = useVoiceHold(session, profile.profileId, targetId);
  const ours =
    lease?.owner.kind === "human" &&
    lease.owner.device_id === profile.deviceId &&
    lease.state === "active" &&
    lease.boot_epoch === boot;
  // Voice control's lease is this device's too, but not for touch input, and
  // only voice control ends it.
  const voice = ours && !!hold && (hold.leaseId === null || hold.leaseId === lease.lease_id);
  const mine = ours && !voice;
  useEffect(() => visible && ours ? session.holdOpen() : undefined, [visible, ours, session]);
  useKeepAwake(platform, visible && online && mine);
  const isFresh =
    picture.current.connected &&
    frameFresh(picture.current.at, now) &&
    picture.current.revision === target?.geometry.revision;
  const geometryWaiting = !!geometryPause && geometryPause.leaseId === lease?.lease_id &&
    (!isFresh || (target?.geometry.revision ?? 0) <= geometryPause.revision);
  useEffect(() => {
    if (!geometryPause || geometryWaiting) return;
    // Completing recovery retires its error and any pending refresh request.
    // A later, unrelated picture interruption must not resurrect this pause.
    geometryPauseNow.current = null;
    setGeometryPause(null);
  }, [geometryPause, geometryWaiting]);
  const enabled =
    !geometryWaiting &&
    visible &&
    online &&
    reconciled &&
    isFresh &&
    mine &&
    intent &&
    !leaving &&
    view?.input_state === "human" &&
    !inputReason && !!grants?.control_input && !!grants.view;
  const lifecycle = useRef(new Map<string, number>());
  const route = navigation?.route;
  const tab = navigation?.tab;
  const depth = navigation?.depth;
  const active = navigation?.active;
  const leaseId = lease?.lease_id;
  const generation = lease?.generation;

  // The outgoing route still owns its lease until passive cleanup. Register
  // the returning live picture before that cleanup and the late-grant check.
  useLayoutEffect(() => {
    if (!active || !visible || !online || !mine || leaving || !route || !tab || depth === undefined ||
      !targetId || !leaseId || generation === undefined || document.visibilityState === "hidden" ||
      releaseTarget(session, leaseId)) return;
    const nav = ui.get();
    const stack = nav.stacks[tab];
    if (nav.tab !== tab || stack.length !== depth + 1 || stack[depth] !== route) return;
    const views = armed(session, targetId);
    if (route.screen === "windows" && intent && views.has(self)) {
      const desktop = stack[depth - 1];
      if (desktop?.screen !== "desktop" || desktop.targetId !== targetId) return;
      const entry = { desktop, tab, session, leaseId, generation, source: self,
        continued: () => { continuedLease.current = { id: leaseId, generation }; } };
      windowReturns.set(ui, entry);
      return () => queueMicrotask(() => {
        if (windowReturns.get(ui) === entry) windowReturns.delete(ui);
      });
    }
    const entry = windowReturns.get(ui);
    if (route.screen === "desktop" && entry?.desktop === route && entry.tab === tab && entry.session === session &&
      entry.leaseId === leaseId && entry.generation === generation && views.has(entry.source)) {
      windowReturns.delete(ui);
      entry.continued();
      views.add(self);
      intentRef.current = true;
      setIntent(true);
    }
  }, [active, visible, online, mine, leaving, route, tab, depth, targetId, leaseId, generation, session, ui, self, intent]);

  const leave = useCallback((preserveOtherViews = false) => {
    intentRef.current = false;
    setIntent(false);
    if (targetId) {
      const views = armed(session, targetId);
      views.delete(self);
      if (preserveOtherViews && views.size > 0) return;
    }
    const current = targetId
      ? session.state.get().control[targetId]?.lease
      : null;
    if (
      current?.owner.kind === "human" &&
      current.owner.device_id === profile.deviceId &&
      current.state === "active" &&
      !voiceHoldsLease(session, current)
    ) {
      releaseHuman(session, current);
    }
  }, [session, targetId, profile.deviceId, self]);
  // Screens pass Leave straight to a button's onClick. Keeping the flag
  // internal stops the click event from reading as "keep other views".
  const leaveControl = useCallback(() => leave(), [leave]);

  useEffect(() => {
    let disposed = false;
    setReconciled(false);
    if (!visible || !online || !targetId) return;
    void reconcileControl(session).then(
      () => {
        if (disposed) return;
        setReconciled(true);
        setError(null);
      },
      (e: unknown) => {
        if (!disposed) setError(describeError(e, profile.name));
      },
    );
    return () => {
      disposed = true;
    };
  }, [session, profile.name, targetId, visible, online]);

  useEffect(() => {
    if (!targetId || !visible) return;
    const generation = (lifecycle.current.get(targetId) ?? 0) + 1;
    lifecycle.current.set(targetId, generation);
    const stopViewing = showControlTarget(session, targetId);
    const close = (force = false) => {
      leave(!force);
      if (force || !visibleControlViews(session, targetId)) pauseSupervised(session, targetId);
    };
    const pagehide = () => close(true);
    const hidden = () => {
      if (document.visibilityState === "hidden") close(true);
    };
    window.addEventListener("pagehide", pagehide);
    document.addEventListener("visibilitychange", hidden);
    return () => {
      stopViewing();
      window.removeEventListener("pagehide", pagehide);
      document.removeEventListener("visibilitychange", hidden);
      queueMicrotask(() => {
        if (lifecycle.current.get(targetId) === generation) close();
      });
    };
  }, [session, targetId, visible, leave]);

  // A lease granted after navigation/receipt delay must be released too.
  useEffect(() => {
    if (!mine || (visible && intentRef.current)) return;
    const wanted = targetId ? armed(session, targetId) : null;
    if (wanted && [...wanted].some((v) => v !== self)) return;
    leave();
  }, [mine, lease?.lease_id, visible, leave, session, targetId, self]);

  useEffect(() => {
    const supervised =
      lease?.owner.kind === "agent" &&
      lease.state === "active" &&
      lease.boot_epoch === boot &&
      view?.input_state === "agent";
    if (
      !lease ||
      (!supervised && (!mine || !intent)) ||
      !visible ||
      !online ||
      !reconciled || !!inputReason || !grants?.control_input || !grants.view
    )
      return;
    const delay = renewalDelay(lease.renewal_window_ms, visible, isFresh);
    if (delay === null) {
      if (mine)
        inputSender(session).release(lease, target?.geometry.revision ?? 0);
      return;
    }
    return shareRenewal(
      session,
      `${lease.lease_id}/${lease.generation}`,
      lease.renewal_window_ms,
      () => {
        const current = targetId
          ? session.state.get().control[targetId]
          : undefined;
        const stopping = Object.values(session.commands.get()).some(
          (c) =>
            (c.phase === "sending" || c.phase === "unknown") &&
            ((c.body.command === "pause_input" &&
              c.body.target_id === targetId) ||
              (c.body.command === "stop_task" &&
                session.state.get().tasks[c.body.task_id]?.target_id ===
                  targetId) ||
              (c.body.command === "release_lease" &&
                c.body.lease_id === lease.lease_id)),
        );
        return (
          !stopping &&
          !inputSender(session).retired(lease) &&
          !desktopBlocker(current, session.state.get().capabilities, session.state.get().grants) &&
          current?.lease?.state === "active" &&
          current.lease.lease_id === lease.lease_id &&
          document.visibilityState !== "hidden" &&
          picture.current.connected &&
          frameFresh(picture.current.at, Date.now()) &&
          picture.current.revision === target?.geometry.revision &&
          (supervised || intentRef.current)
        );
      },
      () => {
        session.renewLease(lease.lease_id, lease.generation);
      },
    );
  }, [
    session,
    lease?.lease_id,
    lease?.generation,
    lease?.renewal_window_ms,
    mine,
    boot,
    view?.input_state,
    visible,
    intent,
    online,
    reconciled,
    inputReason,
    grants,
    isFresh,
    targetId,
    target?.geometry.revision,
    picture,
  ]);

  useEffect(() => {
    if (!targetId || !visible) return;
    const started = Date.now();
    return monitorControlTarget(session, targetId, () => {
      if (Date.now() - started < FRAME_STALE_MS && picture.current.at === null)
        return false;
      return !picture.current.connected ||
        !frameFresh(picture.current.at, Date.now()) ||
        picture.current.revision !== target?.geometry.revision;
    }, () => pauseSupervised(session, targetId));
  }, [session, targetId, target?.geometry.revision, visible, picture]);

  useEffect(() => {
    if (!online || !mine) setTextPending(false);
    if (view?.desktop_lock === "locked") { setPasteOffered(false); leave(); }
  }, [online, mine, view?.desktop_lock, leave]);

  useEffect(
    () =>
      session.onInputAck((ack) => {
        if (ack.lease_id !== lease?.lease_id) return;
        const key = `${ack.lease_id}/${ack.seq}`;
        const action = textActions.get(session)?.get(key);
        const details = inputDetails.get(session)?.get(key);
        if (action?.action === "text" || action?.action === "paste") {
          setTextPending(false);
          if (ack.outcome === "injected") {
            setError(null);
            setSavedText("");
            setPasteOffered(false);
          } else {
            setSavedText(action.text);
            setPasteOffered(ack.refusal?.kind === "text_unavailable" && ack.refusal.paste_available);
          }
          queueMicrotask(() => textActions.get(session)?.delete(key));
        }
        if (ack.outcome === "injected") return;
        if (ack.outcome === "stale_geometry") {
          const revision = details?.revision;
          const latest = targetId ? session.state.get().targets.find(t => t.target_id === targetId) : undefined;
          // A newer picture already resolved an old refusal. Never replay it.
          if (revision !== undefined && latest && latest.geometry.revision > revision &&
              picture.current.revision === latest.geometry.revision &&
              picture.current.connected && frameFresh(picture.current.at, Date.now())) return;
          const rejected = revision ?? latest?.geometry.revision ?? 0;
          const previous = geometryPauseNow.current;
          if (previous?.leaseId === ack.lease_id && previous.revision >= rejected) return;
          const pause = { revision: rejected, leaseId: ack.lease_id, at: Date.now() };
          geometryPauseNow.current = pause;
          setGeometryPause(pause);
          // Refresh immediately rather than waiting for the next display event.
          // The media stream supplies the new frame; neither input nor a drag
          // is replayed when its geometry matches again.
          void reconcileControl(session).catch((e: unknown) => {
            const state = session.state.get();
            const current = state.targets.find(t => t.target_id === targetId);
            if (geometryPauseNow.current !== pause || !intentRef.current ||
                !targetId || state.control[targetId]?.lease?.lease_id !== pause.leaseId ||
                (current && current.geometry.revision > pause.revision &&
                  picture.current.revision === current.geometry.revision &&
                  picture.current.connected && frameFresh(picture.current.at, Date.now()))) return;
            // This error belongs only to this pause, never to a recovered screen.
            const failed = { ...pause, error: describeError(e, profile.name) };
            geometryPauseNow.current = failed;
            setGeometryPause(failed);
          });
          return;
        }
        const messages = {
          stale_lease:
            "Control ended on the computer. Enable control again after reviewing its state.",
          stale_geometry:
            "The display changed. Review the new picture before using input.",
          out_of_order: "The computer discarded an older input action.",
          // It may or may not have happened, so nothing is sent again,
          // including this action; the person looks before acting.
          unknown:
            "The computer couldn’t confirm whether that input happened. Check the picture before continuing.",
          failed: details?.paste ? "The computer couldn’t paste that text." : "The computer couldn’t apply that input.",
        };
        let message: string = messages[ack.outcome];
        if (ack.refusal?.kind === "locked") {
          message = "Computer is locked. Unlock on the computer before enabling control.";
        } else if (ack.refusal?.kind === "text_unavailable") {
          const paste = ack.refusal.paste_available && supportsPaste(session.state.get().targets.find(t => t.target_id === targetId)?.features);
          message = `Nothing was typed. The computer’s keyboard cannot type: ${ack.refusal.characters}. ${paste ? "Paste is available with your permission." : "Paste is not available in this desktop session."}`;
        } else if (ack.refusal?.kind === "not_applied") {
          switch (ack.refusal.code) {
            case "unsupported":
              message = details?.paste ? "Paste isn’t available here." : "The computer doesn’t support that input.";
              break;
            case "os_permission_missing":
              message = details?.paste ? "The computer didn’t allow paste." : "The computer didn’t allow that input.";
              break;
            case "not_found":
              message = "The screen or window is no longer available.";
              break;
            case "temporarily_unavailable":
              message = details?.paste ? "The computer couldn’t paste right now." : "The computer couldn’t apply that input right now.";
          }
        }
        setError(message);
        announce(message);
        if (
          ack.refusal?.kind === "locked" || ack.outcome === "stale_lease" ||
          ack.outcome === "unknown"
        )
          leave();
      }),
    [session, lease?.lease_id, leave, targetId, picture, profile.name],
  );

  const liveInputLease = (action: InputAction): LeaseView | null => {
    const state = session.state.get(),
      current = targetId ? state.control[targetId] : undefined,
      liveLease = current?.lease,
      liveTarget = state.targets.find(t => t.target_id === targetId);
    if (
      !enabled ||
      (action.action === "paste" && !supportsPaste(liveTarget?.features)) ||
      (geometryPauseNow.current && geometryPauseNow.current.leaseId === liveLease?.lease_id &&
        (liveTarget?.geometry.revision ?? 0) <= geometryPauseNow.current.revision) ||
      !liveLease ||
      liveLease.lease_id !== lease?.lease_id ||
      liveLease.state !== "active" ||
      current?.input_state !== "human" ||
      inputBlocker(state.capabilities, liveTarget, current, state.grants) ||
      !state.grants?.control_input || !state.grants.view ||
      picture.current.revision !== liveTarget?.geometry.revision ||
      !picture.current.connected || !intentRef.current ||
      document.visibilityState === "hidden" ||
      !frameFresh(picture.current.at, Date.now()) ||
      ((action.action === "text" || action.action === "paste") && textPending)
    ) return null;
    return liveLease;
  };

  return {
    view,
    target,
    mine,
    voice,
    enabled,
    isFresh,
    reconciled,
    leaving,
    error: error ?? (geometryWaiting && geometryPause
      ? geometryPause.error ?? (now - geometryPause.at >= 1_000 ? "Screen changed. Waiting for the new picture…" : null)
      : null),
    savedText,
    pasteSupported,
    pasteOffered: pasteSupported && pasteOffered,
    textPending,
    discardText: () => { setSavedText(""); setPasteOffered(false); },
    leave: leaveControl,
    arm: () => {
      intentRef.current = true;
      setIntent(true);
      if (targetId) armed(session, targetId).add(self);
      setError(null);
    },
    settled: (lease: LeaseView | null) => {
      // A receipt can arrive after the active lease already moved to Desktop.
      const continued = continuedLease.current;
      if (lease && !intentRef.current && !voiceHoldsLease(session, lease) &&
        !(continued && continued.id === lease.lease_id && continued.generation === lease.generation)) {
        releaseHuman(session, lease);
      }
    },
    send: (action: InputAction): boolean => {
      const liveLease = liveInputLease(action);
      if (!liveLease) return false;
      if (action.action === "text" || action.action === "paste") {
        setSavedText(action.text);
        setTextPending(true);
      }
      const sent = inputSender(session).send(liveLease, target?.geometry.revision ?? 0, action);
      if (!sent) setTextPending(false);
      return sent;
    },
    /** One live action, never kept in the phone's drafts or retried. */
    sendLive: (action: InputAction, signal: AbortSignal): Promise<boolean> => {
      if (signal.aborted) return Promise.resolve(false);
      const liveLease = liveInputLease(action);
      if (!liveLease) return Promise.resolve(false);
      return new Promise<boolean>((resolve) => {
        let key: string | null = null;
        let transmitted = false;
        let early: boolean | null = null;
        let finished = false;
        let timer: ReturnType<typeof setTimeout>;
        const done = (ok: boolean) => {
          if (finished) return;
          finished = true;
          clearTimeout(timer);
          unsubscribe();
          signal.removeEventListener("abort", abort);
          resolve(ok);
        };
        const abort = () => done(false);
        const unsubscribe = session.onInputAck((ack) => {
          if (`${ack.lease_id}/${ack.seq}` !== key) return;
          const ok = ack.outcome === "injected";
          if (!transmitted) early = ok;
          else done(ok && !signal.aborted);
        });
        signal.addEventListener("abort", abort, { once: true });
        timer = setTimeout(() => {
          setError("The computer did not confirm the key. Check the screen before trying again.");
          done(false);
        }, 3_000);
        if (signal.aborted) { done(false); return; }
        try {
          const sent = inputSender(session).send(liveLease, target?.geometry.revision ?? 0, action,
            env => { key = `${env.lease_id}/${env.seq}`; }, true);
          transmitted = true;
          if (!sent) done(false);
          else if (early !== null) done(early && !signal.aborted);
        } catch {
          // A transport exception is as uncertain as a failed acknowledgement.
          // Retire the listener and timer; never leave a delayed failure behind.
          done(false);
        }
      });
    },
  };
}
