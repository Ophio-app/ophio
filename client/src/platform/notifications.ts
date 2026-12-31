// SPDX-License-Identifier: Apache-2.0
import type { AlertsState, Platform, LocalNotification, NotificationPermission } from "../host/link";
import type { HostSession, PendingCommand } from "../host/session";
import type { AlertType, AttentionItem, HarnessKind, NotificationSettings, Tier } from "../protocol/types";
import type { HostState } from "../state/projection";
import type { UiStore } from "../app/ui";
import { Store } from "../state/store";
import { appLock } from "./lock";
import { isGithubBilling } from "../app/githubBilling";
import { isInboxReport, REPORTS_PROJECT, reportsTitle } from "../app/problemReports";
import { SIGN_IN_ON_PHONE_FEATURE, shortService } from "../app/signInFeature";
import { reportPlatformError } from "./errors";
import { backgroundAlerts } from "./alerts";
import { alertsFor, foldsFor, itemTopic, notificationSettings } from "./notificationSettings";
import { ALERT_TYPES, ALERT_TYPES_FEATURE, alertTypeOf, tierFor, typeInfo } from "./alertTypes";
import { deviceTiers } from "./deviceTiers";
import { PRODUCT_NAME } from "../brand";
import { SCHEDULE_DIGEST_FEATURE } from "../host/requestPolicy";

export type NotificationDetail = "minimal" | "task_title";
const KEY = "notification-detail";
function load(): NotificationDetail {
  try {
    return localStorage.getItem(KEY) === "task_title"
      ? "task_title"
      : "minimal";
  } catch {
    return "minimal";
  }
}
export const notificationDetail = new Store<NotificationDetail>(load());
export function setNotificationDetail(value: NotificationDetail): void {
  try {
    localStorage.setItem(KEY, value);
    notificationDetail.set(value);
  } catch {
    reportPlatformError({
      operation: "Notifications",
      message:
        "Notification detail couldn’t be saved. Free some device storage and try again.",
    });
  }
}

export interface AttentionRoute {
  kind: "attention";
  profileId: string;
  attentionId: string;
}
export function parseAttentionRoute(value: unknown): AttentionRoute | null {
  if (!value || typeof value !== "object") return null;
  const r = value as Record<string, unknown>;
  if (
    r.kind !== "attention" ||
    typeof r.profileId !== "string" ||
    !r.profileId ||
    r.profileId.length > 256 ||
    typeof r.attentionId !== "string" ||
    !r.attentionId ||
    r.attentionId.length > 256
  )
    return null;
  return {
    kind: "attention",
    profileId: r.profileId,
    attentionId: r.attentionId,
  };
}
/** The note that a computer offers an update to this app. */
export interface AppUpdateRoute {
  kind: "app_update";
  profileId: string;
}
/** The note that counts a project's alerts: it leads to the project's Needs you. */
export interface NeedsYouRoute {
  kind: "needs_you";
  profileId: string;
  projectId: string;
}
export interface ReportRoute { kind: "report"; profileId: string; reportId: string }
/** An agent that isn't signed in on the computer: leads to signing it in again. */
export interface SignInRoute { kind: "sign_in"; profileId: string; accountId: string }
export interface NewVersionRoute { kind: "new_version"; profileId: string }
export interface AgentUpdateRoute { kind: "agent_updates"; profileId: string }
export interface ScheduleDigestRoute { kind: "schedule_digest"; profileId: string; attentionId: string }
/** The quiet note that alerts are paused, as a computer can't be reached:
 * leads to the notification settings, with each computer's connection. */
export interface AlertsPausedRoute { kind: "alerts_paused"; profileId: string }
export type OpenRoute = AttentionRoute | ScheduleDigestRoute | AppUpdateRoute | NewVersionRoute | AgentUpdateRoute | NeedsYouRoute | ReportRoute | SignInRoute | AlertsPausedRoute;
const named = (v: unknown): v is string => typeof v === "string" && !!v && v.length <= 256;
/** Where a notification leads: an attention item, a project's Needs you,
 * Versions for an update, a problem report or an agent's sign-in. */
export function parseOpenRoute(value: unknown): OpenRoute | null {
  if (value && typeof value === "object") {
    const r = value as Record<string, unknown>;
    if (r.kind === "schedule_digest" && named(r.profileId) && named(r.attentionId))
      return { kind: "schedule_digest", profileId: r.profileId, attentionId: r.attentionId };
    if (r.kind === "report" && named(r.profileId) && named(r.reportId)) return { kind: "report", profileId: r.profileId, reportId: r.reportId };
    if (r.kind === "sign_in" && named(r.profileId) && named(r.accountId)) return { kind: "sign_in", profileId: r.profileId, accountId: r.accountId };
    if (r.kind === "new_version" && named(r.profileId)) return { kind: "new_version", profileId: r.profileId };
    if (r.kind === "agent_updates" && named(r.profileId)) return { kind: "agent_updates", profileId: r.profileId };
    if (r.kind === "alerts_paused" && named(r.profileId)) return { kind: "alerts_paused", profileId: r.profileId };
    if (r.kind === "app_update" && named(r.profileId))
      return { kind: "app_update", profileId: r.profileId };
    if (r.kind === "needs_you" && named(r.profileId) && named(r.projectId))
      return { kind: "needs_you", profileId: r.profileId, projectId: r.projectId };
  }
  return parseAttentionRoute(value);
}
/** The tag of the note that counts a project's alerts, as the background watcher's. */
export const foldedTag = (profileId: string, projectId: string) => `${profileId}/project:${projectId}`;
interface FoldMember { id: string; needsYou: boolean; choice: Choice }
/** The note counts its members and routes as their loudest type, like Rust Fold::note. */
export function foldedNotification(
  computer: { profileId: string; name: string },
  project: { project_id: string; name: string },
  members: Iterable<FoldMember>,
): LocalNotification {
  const all = [...members];
  const priority = (member: FoldMember) => (member.choice.tier === "alert" ? ALERT_TYPES.length : 0)
    - ALERT_TYPES.findIndex(t => t.type === member.choice.type);
  const lead = all.reduce<FoldMember | undefined>((a, b) => !a || priority(b) > priority(a) ? b : a, undefined)?.choice;
  const needsYou = all.filter(m => m.needsYou).length;
  const other = all.length - needsYou;
  const parts = [...(needsYou ? [`${needsYou} need you`] : []), ...(other ? [`${other} to look at`] : [])];
  return {
    id: foldedTag(computer.profileId, project.project_id),
    title: project.project_id === REPORTS_PROJECT.project_id ? reportsTitle(all.length)
      : `${project.name} has ${all.length} notification${all.length === 1 ? "" : "s"}`.slice(0, 256),
    body: [computer.name, ...(parts.length && project.project_id !== REPORTS_PROJECT.project_id ? [parts.join(", ")] : [])].join(" · ").slice(0, 2048),
    category: needsYou ? "needs_you" : "finished",
    handles: all.map(m => m.id),
    ...(lead ? { alertType: lead.type, want: lead.tier, ...(lead.tier === "silent" ? { silent: true } : {}) } : {}),
    route: { kind: "needs_you", profileId: computer.profileId, projectId: project.project_id } satisfies NeedsYouRoute,
  };
}
/** The alert for an agent that isn't signed in on the computer, as the
 * background watcher raises it. */
export function signInNotification(item: AttentionItem, computer: { profileId: string; name: string }): LocalNotification | null {
  if (!item.account_id || item.task_id || item.resolved_at !== null) return null;
  const service = shortService(item.account_id, "An agent");
  return {
    id: `${computer.profileId}/${item.attention_id}`,
    title: `${service} isn’t signed in on ${computer.name}`.slice(0, 256),
    body: "Tap to sign in again.",
    category: "needs_you",
    route: { kind: "sign_in", profileId: computer.profileId, accountId: item.account_id } satisfies SignInRoute,
  };
}
/** As the background watcher names them, so an alert both raise reads the same. */
const AGENTS: Record<HarnessKind, string> = { claude_code: "Claude Code", codex: "Codex", antigravity: "Antigravity", hermes: "Hermes", open_claw: "OpenClaw", pi: "Pi" };
function alertKind(kind: AttentionItem["kind"], harness: HarnessKind): { category: "needs_you" | "finished"; title: string } | null {
  switch (kind) {
    case "question": return { category: "needs_you", title: `Question from ${AGENTS[harness] ?? "the agent"}` };
    case "approval": return { category: "needs_you", title: "Approval waiting" };
    case "waiting_for_you": case "conflict": case "reconciliation_required": return { category: "needs_you", title: "Task needs you" };
    case "completed": return { category: "finished", title: "Task finished" };
    case "failure": return { category: "finished", title: "Task stopped with a problem" };
    default: return null;
  }
}
/** Types whose item's own title is the computer's headline for it, such as
 * "PR #12 merged", shown in place of the kind's heading as the watcher does. */
const HEADLINED = new Set<AlertType>(["merged", "pr_ready", "pr_needs_you", "issues", "issue_call", "batch", "reply"]);

export function notificationFor(
  item: AttentionItem,
  state: HostState,
  computer: { profileId: string; name: string },
  detail: NotificationDetail,
  choice?: Choice,
): LocalNotification | null {
  const typed = choice ? { alertType: choice.type, want: choice.tier, ...(choice.tier === "silent" ? { silent: true } : {}) } : {};
  if (item.schedule_digest && !item.task_id) return state.capabilities?.features.includes(SCHEDULE_DIGEST_FEATURE) && item.resolved_at === null
    ? { id: `${computer.profileId}/${item.attention_id}`, title: item.title.trim().slice(0, 256) || "Morning schedule digest",
      body: [computer.name, item.body?.trim() || "Tap to see overnight results."].join(" · ").slice(0, 2048),
      category: "finished", route: { kind: "schedule_digest", profileId: computer.profileId, attentionId: item.attention_id } satisfies ScheduleDigestRoute, ...typed } : null;
  if (item.agent_update && !item.task_id) {
    if (item.resolved_at !== null || !state.capabilities?.features.includes("agent_update_policy_v1")) return null;
    const name = AGENTS[item.agent_update.harness] ?? "An agent";
    const title = item.agent_update.kind === "behind" ? `${name} has an update`
      : item.agent_update.kind === "update_for_models" ? `${name} has new model options in an update`
      : `${name} has new model options`;
    return { id: `${computer.profileId}/${item.attention_id}`, title, body: `${computer.name} · Tap to review agent updates.`, category: "finished", route: { kind: "agent_updates", profileId: computer.profileId } satisfies AgentUpdateRoute, ...typed };
  }
  // One the owner's intake received, not news of the person's own report.
  if (isInboxReport(item)) return item.resolved_at !== null ? null : {
    id: `${computer.profileId}/${item.attention_id}`, title: item.title.trim().slice(0, 256) || "New problem report",
    body: `${computer.name} · ${REPORTS_PROJECT.name}`.slice(0, 2048), category: "needs_you",
    route: { kind: "attention", profileId: computer.profileId, attentionId: item.attention_id } satisfies AttentionRoute, ...typed,
  };
  if (item.report_id && item.resolved_at === null && state.capabilities?.features.includes("reports_v1")) return { id: `${computer.profileId}/${item.attention_id}`, title: "Your problem report", body: "There’s an update on your report.", category: item.kind === "question" ? "needs_you" : "finished", route: { kind: "report", profileId: computer.profileId, reportId: item.report_id } satisfies ReportRoute, ...typed };
  if (item.new_version && !item.task_id) return state.capabilities?.features.includes("release_check_v1") && item.resolved_at === null
    ? { id: `${computer.profileId}/${item.attention_id}`, title: `${PRODUCT_NAME} ${item.new_version} is available`, body: `${computer.name} · Tap to see what’s new and how to update.`, category: "finished", route: { kind: "new_version", profileId: computer.profileId } satisfies NewVersionRoute, ...typed } : null;
  if (item.account_id && !item.task_id) {
    const note = state.capabilities?.features.includes(SIGN_IN_ON_PHONE_FEATURE) ? signInNotification(item, computer) : null;
    return note && { ...note, ...typed };
  }
  if (isGithubBilling(item) && item.resolved_at === null) return {
    id: `${computer.profileId}/${item.attention_id}`, title: item.title.trim().slice(0, 256) || "GitHub checks paused",
    body: `${computer.name} · Tap to see why checks aren’t running.`, category: "needs_you",
    route: { kind: "attention", profileId: computer.profileId, attentionId: item.attention_id } satisfies AttentionRoute, ...typed,
  };
  const task = item.task_id ? state.tasks[item.task_id] : undefined;
  const project = task ? state.projects[task.project_id] : undefined;
  if (item.resolved_at !== null || !project || !task) return null;
  const alert = alertKind(item.kind, task.harness);
  if (!alert) return null;
  const category = choice ? (typeInfo(choice.type).group === "needs_you" ? "needs_you" : "finished") : alert.category;
  const headline = choice && HEADLINED.has(choice.type) && item.topic && item.title.trim() ? item.title.trim().slice(0, 256) : null;
  return {
    id: `${computer.profileId}/${item.attention_id}`,
    title: headline ?? (choice?.type === "reply" ? "New reply" : alert.title),
    body: [computer.name, project.name, ...(detail === "task_title" ? [task.title] : [])].join(" · ").slice(0, 2048),
    category,
    ...typed,
    ...(category === "finished" ? { group: `${computer.profileId}:finished`, groupTitle: computer.name.slice(0, 256) } : {}),
    route: {
      kind: "attention",
      profileId: computer.profileId,
      attentionId: item.attention_id,
    } satisfies AttentionRoute,
  };
}
/** What an item is, as a notification, and how it shows on this device. */
export interface Choice { type: AlertType; tier: Exclude<Tier, "off"> }

/**
 * Whether the app shows `item` itself, and how, by the rules the watcher
 * applies: the item's type; this device's choice for it; the project's own
 * choice, or Off for a muted project; a task's "Tell me when it's done",
 * which makes its finish, failure or reply alert. An older computer's
 * switches for every project still hold back what they turn off.
 */
export function choose(item: AttentionItem, state: HostState, settings: NotificationSettings, device: { tier(type: AlertType): Tier }): Choice | null {
  const task = item.task_id ? state.tasks[item.task_id] : undefined;
  if (item.schedule_digest && !item.task_id) {
    if (!state.capabilities?.features.includes(SCHEDULE_DIGEST_FEATURE)) return null;
    const tier = device.tier("schedule_digest");
    return tier === "off" ? null : { type: "schedule_digest", tier };
  }
  if (digestDefers(item, state)) return null;
  if (item.agent_update && !state.capabilities?.features.includes("agent_update_policy_v1")) return null;
  if (item.new_version && !item.task_id && !state.capabilities?.features.includes("release_check_v1")) return null;
  const type = alertTypeOf(item, !!task?.conversation);
  if (!type) return null;
  const typed = state.capabilities?.features.includes(ALERT_TYPES_FEATURE) ?? false;
  if (!typed) {
    if ((item.account_id && !item.task_id) || isGithubBilling(item)) { if (settings.off.includes("needs_you")) return null; }
    else if (item.report_id && !item.task_id) { if (settings.off.includes("reports")) return null; }
    else {
      const topic = itemTopic(item);
      if (task && topic && !alertsFor(settings, task.project_id, topic)) return null;
    }
  }
  const project = task && typed ? settings.projects.find((p) => p.project_id === task.project_id) : undefined;
  const tier = tierFor(type, device.tier(type), project, !!task?.notify_done);
  return tier === "off" ? null : { type, tier };
}

/** Deferred results remain visible in Tasks, but do not get their own notification. */
function digestDefers(item: AttentionItem, state: HostState): boolean {
  return !!item.schedule_digest_deferred && !!item.task_id && !item.approval_id
    && !state.tasks[item.task_id]?.notify_done
    && (item.kind === "completed" || item.kind === "failure")
    && !!state.capabilities?.features.includes(SCHEDULE_DIGEST_FEATURE);
}

/** Tasks and conversations open on the screen, by computer: their alerts
 * leave the shade as they open, answered or not, as the person has seen
 * them. What still needs an answer stays under Needs you. */
const opened = new Map<string, Map<string, number>>();
const openedChanged = new Set<() => void>();
export function viewingTask(profileId: string, taskId: string): () => void {
  const tasks = opened.get(profileId) ?? new Map<string, number>();
  opened.set(profileId, tasks);
  tasks.set(taskId, (tasks.get(taskId) ?? 0) + 1);
  for (const f of openedChanged) f();
  return () => {
    const n = (tasks.get(taskId) ?? 1) - 1;
    if (n > 0) tasks.set(taskId, n);
    else tasks.delete(taskId);
  };
}

/** Whether the screen shows a computer's work, and so its alerts. */
export interface Viewed { get(): boolean; subscribe(listener: () => void): () => void }
const ALWAYS_VIEWED: Viewed = { get: () => true, subscribe: () => () => {} };

interface DigestPosts { pending: Set<string>; shown: Set<string>; remember(id: string): void }
const digestPostsByProfile = new Map<string, DigestPosts>();

/** The app may replace a computer's watcher while the phone is still posting. */
function appDigestPosts(profileId: string): DigestPosts {
  const existing = digestPostsByProfile.get(profileId);
  if (existing) return existing;
  const key = `shown-schedule-digests.${profileId}`;
  const shown = new Set<string>();
  try {
    const stored: unknown = JSON.parse(localStorage.getItem(key) ?? "[]");
    if (Array.isArray(stored)) for (const id of stored.slice(-64)) if (named(id)) shown.add(id);
  } catch { /* The in-memory record still covers this visit. */ }
  const posts: DigestPosts = {
    pending: new Set(), shown,
    remember(id) {
      shown.add(id);
      try { localStorage.setItem(key, JSON.stringify([...shown].slice(-64))); }
      catch { /* The in-memory record still covers this visit. */ }
    },
  };
  digestPostsByProfile.set(profileId, posts);
  return posts;
}

/** Snapshot is a baseline, not a burst of new notifications. Updates and replay
 * of an existing identity never notify twice, including when seen in foreground.
 * An item answered anywhere clears its alert, whichever side raised it.
 * Alerts the person turned off, and quiet ones, count as seen and never show, and a project
 * whose alerts fold shows its second and later as one note that counts them,
 * as the background watcher does. */
export function watchAttention(
  platform: Platform,
  session: HostSession,
  computer: string,
  viewed: Viewed = ALWAYS_VIEWED,
): () => void {
  if (!platform.notify) return () => {};
  const access = notificationAccess(platform);
  const offAccess = access.start();
  const watcher = backgroundAlerts(platform);
  const offWatcher = watcher?.start();
  // Only the computer on the screen shows its alerts there; the app raises
  // another's as alerts, unless the watcher raises them itself.
  let showing = viewed.get();
  if (showing) watcher?.viewing(session.profileId, true);
  const lock = appLock(platform);
  const settings = notificationSettings(session);
  const offSettings = settings.follow();
  const tiers = deviceTiers(platform);
  const offTiers = tiers.start();
  // Alerts this app raised and are still open, by project, each saying
  // whether it needs the person; and the projects among them that show as
  // one note that counts them.
  const raised = new Map<string, Map<string, FoldMember>>();
  const folded = new Set<string>();
  /** New problem reports, in no project, count together as if in one. */
  const projectOf = (state: HostState, id: string) => id === REPORTS_PROJECT.project_id ? REPORTS_PROJECT : state.projects[id];
  /** Of a project's alerts, those one note counts together. */
  const counted = (projectId: string, members: Map<string, FoldMember>) =>
    [...members.values()].filter((m) => foldsFor(settings.current(), projectId, m.choice.type));
  // Projects whose note was put away for having nothing left, so it isn't
  // cancelled again on every pass; one with something open again is taken out.
  const putAway = new Set<string>();
  // Declared before show: posting can finish after a handling update.
  const cleared = new Set<string>();
  const show = (notification: LocalNotification, name: string, cancel: string[] = [], settled?: (posted: boolean) => void) => {
    void (async () => {
      try {
        // Cleared first, so a note shown again alerts again.
        if (cancel.length) await platform.cancelNotifications?.(cancel).catch(() => {});
        // Where the watcher keeps a record, it records this as raised,
        // and refuses once Android's shade has no room.
        let posted = false;
        try {
          await platform.notify?.(notification);
          posted = true;
        } finally {
          settled?.(posted);
        }
        const id = notification.id.slice(session.profileId.length + 1);
        if (cleared.has(id) || (id.startsWith("project:") && !folded.has(id.slice("project:".length))))
          await platform.cancelNotifications?.([notification.id]);
      } catch {
        const permission = await access.refresh();
        access.missed(session.profileId, name, permission === "promptable" || permission === "blocked");
      }
    })();
  };
  let primed = false;
  // Kept by id for good: a resolved item is never reopened under its id;
  // one raised again comes as a new item.
  const seen = new Set<string>();
  const digestPosts = watcher ? undefined : appDigestPosts(session.profileId);
  // Skipped digests aren't news. Retry an attempted one on foreground return,
  // not on every state update while the phone might still refuse it.
  const digestAttempts = new Map<string, "skipped" | "attempted">();
  // Told to the watcher as shown on the screen.
  const reported = new Set<string>();
  // Every item of a record already walked has been seen; most updates, such
  // as streamed text, leave the attention record as it was. The screen
  // coming into view, or unlocking, walks it again to report what it shows.
  let walked: HostState["attention"] | null = null;
  let walkedResolved: HostState["resolvedAttention"] | null = null;
  let retryOnCatchUp = false;
  let watcherReadFailed = false;
  let checkingWatcher: Promise<AlertsState | null> | null = null;
  const changed = (again = false) => {
    const state = session.state.get();
    if (checkingWatcher || !state.caughtUp || (!again && !retryOnCatchUp && state.attention === walked && state.resolvedAttention === walkedResolved)) return;
    const retryDigests = retryOnCatchUp;
    retryOnCatchUp = false;
    walked = state.attention;
    walkedResolved = state.resolvedAttention;
    const initial = !primed;
    primed = true;
    const items = Object.values(state.attention);
    let latestDigest: AttentionItem | undefined;
    if (digestPosts && (initial || retryDigests)) {
      for (const item of items) {
        if (item.schedule_digest && !item.task_id && (!latestDigest || item.created_at > latestDigest.created_at
          || (item.created_at === latestDigest.created_at && item.attention_id > latestDigest.attention_id))) latestDigest = item;
      }
    }
    // The lock screen hides the app's own: only what it shows unlocked counts.
    const visible = showing && document.visibilityState !== "hidden" && !lock.get().locked;
    const answered: string[] = [];
    const shown: string[] = [];
    const recount = new Set<string>();
    const clear = (id: string) => {
      if (cleared.has(id)) return;
      cleared.add(id);
      answered.push(`${session.profileId}/${id}`);
      for (const [projectId, members] of raised) if (members.delete(id)) recount.add(projectId);
    };
    const answer = (id: string) => {
      seen.add(id);
      reported.delete(id);
      clear(id);
    };
    const here = { profileId: session.profileId, name: computer };
    const open = visible ? opened.get(session.profileId) : undefined;
    // A folded note must follow the remaining members' current choices,
    // including a mute or Off change made after the original notification.
    for (const [projectId, members] of raised) for (const [id, member] of members) {
      const item = state.attention[id];
      const choice = item && !item.quiet && item.resolved_at === null && !item.alert_handled_at
        && !state.resolvedAttention[id] ? choose(item, state, settings.current(), tiers) : null;
      if (!choice) { clear(id); continue; }
      if (choice.type !== member.choice.type || choice.tier !== member.choice.tier) {
        members.set(id, { ...member, choice });
        recount.add(projectId);
        const project = projectOf(state, projectId);
        if (platform.nativeNotificationFolding && item && project) {
          const notification = notificationFor(item, state, here, lock.get().enabled ? "minimal" : notificationDetail.get(), choice);
          // Refresh the native member's routing without treating a setting
          // change as news or sending a page-local summary over native members.
          if (notification) show({ ...notification, silent: true, ...(foldsFor(settings.current(), projectId, choice.type)
            ? { fold: { projectId, project: project.name, computer } } : {}) }, project.name);
        }
      }
    }
    for (const id of Object.keys(state.resolvedAttention)) answer(id);
    for (const item of items) {
      if (item.resolved_at !== null) { answer(item.attention_id); continue; }
      if (item.alert_handled_at) {
        // Cancel even after a restart or while posting is still in flight.
        // clear also removes folded-note members and prevents re-raising.
        seen.add(item.attention_id);
        clear(item.attention_id);
        continue;
      }
      // A finished summary reports its own run opening. Home and unrelated
      // receipts must not clear a result that is still waiting for the digest.
      if (digestDefers(item, state)) continue;
      if (item.task_id && open?.has(item.task_id)) {
        // Open on the screen: seen, so it leaves the shade and is never raised.
        seen.add(item.attention_id);
        if (!reported.has(item.attention_id)) {
          reported.add(item.attention_id);
          shown.push(item.attention_id);
        }
        clear(item.attention_id);
        continue;
      }
      if (digestPosts && item.schedule_digest && !item.task_id) {
        const id = item.attention_id;
        const attempt = digestAttempts.get(id);
        if (seen.has(id) || digestPosts.shown.has(id) || attempt === "skipped") continue;
        // Don't replay older mornings, on first connection or when retrying.
        if (attempt === "attempted" && (!retryDigests || item !== latestDigest)) continue;
        if ((initial && item !== latestDigest) || item.quiet) {
          digestAttempts.set(id, "skipped");
          continue;
        }
        const choice = choose(item, state, settings.current(), tiers);
        const notification = choice && notificationFor(item, state, here, "minimal", choice);
        if (!notification) {
          digestAttempts.set(id, "skipped");
          continue;
        }
        digestAttempts.set(id, "attempted");
        if (digestPosts.pending.has(id)) continue;
        digestPosts.pending.add(id);
        show(notification, notification.title, [], posted => {
          if (posted) {
            seen.add(id);
            digestPosts.remember(id);
          }
          digestPosts.pending.delete(id);
        });
        continue;
      }
      // On screen the app shows it, and tells the watcher, which would
      // otherwise raise it once the app leaves the screen.
      // Being on Home isn’t seeing a computer-wide notice.
      // While the watcher leaves this computer to the
      // app, the app raises these notices itself.
      const computerNotice = !item.task_id && (!!item.new_version || !!item.schedule_digest || isGithubBilling(item));
      // A reply is only seen in its exact conversation (handled above),
      // not merely because this computer's Home or another chat is open.
      const reply = alertTypeOf(item, !!(item.task_id && state.tasks[item.task_id]?.conversation)) === "reply";
      const appShows = visible && !computerNotice && !reply;
      if (appShows && !reported.has(item.attention_id)) {
        reported.add(item.attention_id);
        shown.push(item.attention_id);
      }
      if (seen.has(item.attention_id)) continue;
      seen.add(item.attention_id);
      // The snapshot is not news (the app-only digest is handled above).
      if (appShows || initial || item.quiet) continue;
      // While on screen, the watcher leaves this computer to the app,
      // including replies outside the conversation currently open.
      const coverage = watcher?.get().state;
      const needsPage = document.visibilityState === "hidden"
        && (watcherReadFailed || coverage?.android.serviceRunning === false || coverage?.settings?.enabled === false);
      if (!needsPage && watcher?.covers(session.profileId) && !(visible && (computerNotice || reply))) continue;
      const choice = choose(item, state, settings.current(), tiers);
      if (!choice) continue;
      if (!item.task_id && !isInboxReport(item)) {
        // A computer-wide notice with no project of its own.
        const notification = notificationFor(item, state, here, "minimal", choice);
        if (notification) show(notification, item.report_id ? "Problem report update" : notification.title);
        continue;
      }
      const project = item.task_id ? state.projects[state.tasks[item.task_id]?.project_id ?? ""] : REPORTS_PROJECT;
      if (!project) continue;
      const notification = notificationFor(item, state, here, lock.get().enabled ? "minimal" : notificationDetail.get(), choice);
      if (!notification) continue;
      // The banner already sits under this computer, so it names only the work.
      const name = notification.body.startsWith(`${computer} · `) ? notification.body.slice(computer.length + 3) : notification.body;
      const members = raised.get(project.project_id) ?? new Map<string, FoldMember>();
      raised.set(project.project_id, members);
      const folds = foldsFor(settings.current(), project.project_id, choice.type);
      const others = counted(project.project_id, members);
      const needsYou = notification.category === "needs_you";
      members.set(item.attention_id, { id: notification.id, needsYou, choice });
      // Android's ledger owns both producers' membership. Never send it a
      // page-local summary: the watcher may have added members while hidden.
      if (platform.nativeNotificationFolding) {
        show({ ...notification, ...(folds
          ? { fold: { projectId: project.project_id, project: project.name, computer } } : {}) }, name);
        continue;
      }
      if (!others.length || !folds) { show(notification, name); continue; }
      // A second alert in a project whose alerts fold: one note counts them,
      // in place of their own, and alerts again only for what needs the person.
      const note = foldedNotification(here, project, counted(project.project_id, members));
      const was = folded.has(project.project_id);
      folded.add(project.project_id);
      recount.delete(project.project_id);
      show({ ...note, silent: note.silent || (was && !needsYou) }, project.name, was ? (needsYou ? [note.id] : []) : others.map((m) => m.id));
    }
    // A note that counts a project's alerts counts again as they're answered,
    // and goes once none is left.
    for (const projectId of recount) {
      const members = raised.get(projectId);
      const project = projectOf(state, projectId), counts = members ? counted(projectId, members) : [];
      // Set to show each on its own since, the note stays for those it holds.
      const left = counts.length || !members ? counts : [...members.values()];
      if (!members?.size) raised.delete(projectId);
      if (!folded.has(projectId)) continue;
      // Counting again isn't news: on iPhone a note posted again under its
      // id would otherwise sound and show its banner again.
      if (left.length && project) { show({ ...foldedNotification(here, project, left), silent: true }, project.name); continue; }
      folded.delete(projectId);
      answered.push(foldedTag(session.profileId, projectId));
    }
    // A project's note posted before a restart is known to no list here:
    // once nothing in the project is open and unhandled, its note goes
    // whoever posted it. The background watcher tags its notes the same way.
    const pending = new Set<string>();
    let reports = false;
    for (const item of Object.values(state.attention)) {
      const report = isInboxReport(item);
      reports ||= report;
      if (item.resolved_at !== null || item.alert_handled_at || item.quiet || item.kind === "connection_issue") continue;
      const projectId = report ? REPORTS_PROJECT.project_id : item.task_id ? state.tasks[item.task_id]?.project_id : undefined;
      if (projectId) pending.add(projectId);
    }
    for (const projectId of [...Object.keys(state.projects), ...(reports ? [REPORTS_PROJECT.project_id] : [])]) {
      if (pending.has(projectId)) { putAway.delete(projectId); continue; }
      if (putAway.has(projectId) || folded.has(projectId)) continue;
      putAway.add(projectId);
      answered.push(foldedTag(session.profileId, projectId));
    }
    for (let i = 0; i < answered.length; i += 256)
      void platform.cancelNotifications?.(answered.slice(i, i + 256)).catch(() => {});
    for (let i = 0; i < shown.length; i += 200)
      watcher?.seen(session.profileId, shown.slice(i, i + 200));
  };
  changed();
  const off = session.state.subscribe(() => changed());
  // A page can wake while still hidden because Android stopped the watcher.
  // Read the change before deciding who should post alerts from the replay.
  let parked = session.link.get().state === "parked";
  const offLink = watcher ? session.link.subscribe(() => {
    const state = session.link.get().state;
    if (state === "parked") {
      parked = true;
      checkingWatcher = null;
      watcherReadFailed = false;
    } else if (parked && (state === "connecting" || state === "online")) {
      parked = false;
      if (document.visibilityState !== "hidden") return;
      const read = watcher.refresh();
      checkingWatcher = read;
      void read.then(status => {
        if (checkingWatcher !== read) return;
        checkingWatcher = null;
        watcherReadFailed = status === null;
        changed(true);
      });
    }
  }) : undefined;
  const offChoices = settings.subscribe(() => changed(true));
  const offDeviceChoices = tiers.subscribe(() => changed(true));
  const onOpened = () => changed(true);
  openedChanged.add(onOpened);
  let locked = lock.get().locked;
  const offLock = lock.subscribe(() => {
    if (lock.get().locked === locked) return;
    locked = lock.get().locked;
    changed(true);
  });
  const onVisibility = () => {
    if (document.visibilityState === "visible") {
      checkingWatcher = null;
      watcherReadFailed = false;
    }
    // If the connection is catching up, retry against the next complete state.
    retryOnCatchUp = !!digestPosts && document.visibilityState === "visible";
    changed(true);
  };
  document.addEventListener("visibilitychange", onVisibility);
  const offViewed = viewed.subscribe(() => {
    if (viewed.get() === showing) return;
    showing = viewed.get();
    watcher?.viewing(session.profileId, showing);
    changed(true);
  });
  return () => {
    checkingWatcher = null;
    offLink?.(); off(); offChoices(); offDeviceChoices(); offLock(); offViewed(); openedChanged.delete(onOpened); document.removeEventListener("visibilitychange", onVisibility); offAccess(); offSettings(); offTiers();
    if (showing) watcher?.viewing(session.profileId, false);
    offWatcher?.();
  };
}
/** Only selects an object. The destination handles missing/settled references. */
export function openNotification(
  route: AttentionRoute,
  profileId: string,
  ui: UiStore,
): boolean {
  if (route.profileId !== profileId) return false;
  ui.push({ screen: "attention", attentionId: route.attentionId }, "work");
  return true;
}

export interface MissedAlerts {
  count: number;
  names: string[];
  off: boolean;
}
interface NotificationState {
  permission: NotificationPermission | null;
  pending: boolean;
  error: string | null;
  missed: Record<string, MissedAlerts | undefined>;
}

/** Permission is device-wide; missed alerts and the contextual choice stay per computer. */
export class NotificationAccess extends Store<NotificationState> {
  #users = 0;
  #stop: (() => void) | null = null;
  #read = 0;

  constructor(readonly platform: Platform) {
    super({ permission: null, pending: false, error: null, missed: {} });
  }

  start(): () => void {
    if (this.#users++ === 0) {
      const visible = () => { if (document.visibilityState === "visible") void this.refresh(); };
      document.addEventListener("visibilitychange", visible);
      const off = this.platform.onForeground?.(() => { void this.refresh(); });
      void this.refresh();
      this.#stop = () => { document.removeEventListener("visibilitychange", visible); off?.(); };
    }
    return () => { if (--this.#users === 0) { this.#stop?.(); this.#stop = null; } };
  }

  async refresh(): Promise<NotificationPermission | null> {
    if (!this.platform.notificationPermission) return null;
    const read = ++this.#read;
    try {
      const permission = await this.platform.notificationPermission();
      if (!["granted", "promptable", "blocked"].includes(permission)) throw new Error("Invalid permission state");
      if (read === this.#read) this.set((s) => ({ ...s, permission, error: null }));
      return permission;
    } catch {
      if (read === this.#read) this.set((s) => ({ ...s, permission: null, error: "This device couldn’t check whether task alerts are allowed." }));
      return null;
    }
  }

  async allow(): Promise<void> {
    if (this.get().pending) return;
    const permission = this.get().permission;
    const action = permission === "blocked" ? this.platform.openNotificationSettings : this.platform.requestNotifications;
    if (!action) return;
    this.set((s) => ({ ...s, pending: true, error: null }));
    let error: string | null = null;
    try {
      await action.call(this.platform);
    } catch {
      error = permission === "blocked"
        ? "The phone’s notification settings couldn’t be opened. Try again."
        : "Task alerts weren’t enabled. You can try again in Settings › Notifications.";
    } finally {
      await this.refresh();
      this.set((s) => ({ ...s, pending: false, error: error ?? s.error }));
    }
  }

  missed(profileId: string, name: string, off: boolean): void {
    this.set((s) => {
      const before = s.missed[profileId];
      return { ...s, missed: { ...s.missed, [profileId]: {
        count: (before?.count ?? 0) + 1,
        names: [...new Set([...(before?.names ?? []), name])].slice(0, 3),
        off: off && (before?.off ?? true),
      } } };
    });
  }

  dismissMissed(profileId: string): void {
    this.set((s) => ({ ...s, missed: { ...s.missed, [profileId]: undefined } }));
  }
}

const permissions = new WeakMap<Platform, NotificationAccess>();
export function notificationAccess(platform: Platform): NotificationAccess {
  let access = permissions.get(platform);
  if (!access) { access = new NotificationAccess(platform); permissions.set(platform, access); }
  return access;
}

export function missedAlertText(missed: MissedAlerts, permission: NotificationPermission | null = null): string {
  const names = missed.names.map((name) => `“${name}”`).join(", ");
  const subject = missed.count === 1 ? `An alert for ${names}` : `${missed.count} alerts, including ${names},`;
  const reason = missed.off ? ` because alerts ${permission === "granted" ? "were" : "are"} off` : " on this device";
  return `${subject} couldn’t be shown${reason}.`;
}

export interface AlertContext { projectId: string; taskId: string }

/** Which offer a task action brings: on a computer that keeps a task's bell,
 * "Tell you when this task is done?"; on an older one, "Get alerts?", which
 * asks for the phone's permission. */
export type AlertOfferKind = "bell" | "permission";

/** Only accepted commands issued during this visit qualify. A snapshot, replay
 * or an automatic queue dispatch never becomes a permission offer. Each kind
 * of offer is made once per computer, remembered apart, so having answered
 * the older offer doesn't hide the bell's. */
export class TaskAlertsOffer extends Store<AlertContext | null> {
  #offered: Record<AlertOfferKind, boolean> = { bell: false, permission: false };
  #keys: Record<AlertOfferKind, string>;
  constructor(profileId: string) {
    super(null);
    this.#keys = { bell: `task-bell-offer.${profileId}`, permission: `task-alerts-offer.${profileId}` };
    for (const kind of ["bell", "permission"] as const) {
      try { this.#offered[kind] = localStorage.getItem(this.#keys[kind]) === "seen"; } catch { /* Remember in this session. */ }
    }
  }

  shown(kind: AlertOfferKind): void {
    if (this.#offered[kind]) return;
    this.#offered[kind] = true;
    try { localStorage.setItem(this.#keys[kind], "seen"); }
    catch { reportPlatformError({ operation: "Task alerts", message: "Your alert choice couldn’t be saved on this device. It may be offered again after a restart." }); }
  }

  dismiss(kind: AlertOfferKind): void { this.shown(kind); this.set(null); }

  watch(session: HostSession, access: NotificationAccess): () => void {
    let watching = true;
    const seen = new Set(Object.keys(session.commands.get()));
    const changed = () => {
      if (this.get() || (this.#offered.bell && this.#offered.permission)) return;
      for (const command of Object.values(session.commands.get())) {
        if (seen.has(command.id) || command.phase === "sending") continue;
        seen.add(command.id);
        if ((command.phase !== "accepted" && command.phase !== "duplicate") || document.visibilityState !== "visible") continue;
        const state = session.state.get();
        const context = alertContext(command, state);
        if (!context) continue;
        // A computer that keeps a task's bell: offer this task's, whatever
        // Android's permission (the bell asks for it as it turns on).
        if (state.capabilities?.features.includes(ALERT_TYPES_FEATURE)) {
          if (!this.#offered.bell && access.platform.notify && !state.tasks[context.taskId]?.notify_done) this.set(context);
          continue;
        }
        if (this.#offered.permission) continue;
        void access.refresh().then((permission) => {
          if (watching && !this.#offered.permission && !this.get() && permission === "promptable" && document.visibilityState === "visible") this.set(context);
        });
      }
    };
    const off = session.commands.subscribe(changed);
    return () => { watching = false; off(); };
  }
}

function alertContext(command: PendingCommand, state: HostState): AlertContext | null {
  const body = command.body;
  const result = command.receipt?.result;
  // Work started from a chat says how it went in that chat, so it brings no
  // offer of its own: a suggestion's Start, and turning the chat into a task.
  if (body.command === "create_task" && body.placement.mode === "start_now" && result?.kind === "task_created") {
    return body.origin ? null : { projectId: body.project_id, taskId: result.task_id };
  }
  let taskId: string | undefined;
  if (body.command === "resume_task" || body.command === "send_message") taskId = body.task_id;
  if (body.command === "queue_start") taskId = Object.values(state.queues).flatMap((q) => q.items).find((i) => i.item_id === body.item_id)?.task_id;
  const task = taskId ? state.tasks[taskId] : undefined;
  if (task && body.command === "resume_task" && body.mode && (task.conversation || task.access)) return null;
  return task ? { projectId: task.project_id, taskId: task.task_id } : null;
}

const offers = new WeakMap<HostSession, TaskAlertsOffer>();
export function taskAlertsOffer(session: HostSession): TaskAlertsOffer {
  let offer = offers.get(session);
  if (!offer) { offer = new TaskAlertsOffer(session.profileId); offers.set(session, offer); }
  return offer;
}
