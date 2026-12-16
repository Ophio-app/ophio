// SPDX-License-Identifier: Apache-2.0
//
// Work a chat's agent suggests, as one card in the chat (Design A). Each
// suggestion is started as the same task the Tasks tab would make for it,
// with the least access that work needs, and its card says exactly that
// before the tap: the kind of task, its branch and pull request, what it may
// reach and when it starts. What starts is what was shown: the computer
// compares the task against the suggestion it keeps (`origin`) and refuses
// anything that differs, so neither this phone nor the agent can widen it.
//
// The kind and the access come from the suggestion. The agent, model, effort
// and permission prompts are the person's usual ones for that kind of task
// (`launchMemory`), or what they pick on the card; nothing the agent writes
// in a suggestion can set them.

import type { AgentChoice } from "../../app/ui";
import type {
  Command, ConversationAccess, GithubLink, GithubProjectView, HarnessInfo, LaunchChoice, LaunchPolicy, NewWork, Project, TaskMode, WorkNeeds,
} from "../../protocol/types";
import { defaultLaunchPolicy } from "../../app/launchPolicy";
import { agentChoiceBlocker, agentLabel, createTaskCommand, modeSupport } from "./intent";
import type { WorkKind } from "../../app/launchMemory";

export const WORK_CARDS_FEATURE = "chat_work_cards_v1";
/** The computer tells a chat how the work it started ended, and makes a task
 * from a chat while the chat stays. */
export const HEARS_BACK_FEATURE = "chat_hears_back_v1";
/** Ordered sets of suggestions, a card for Run all, and a project's go-ahead
 * for what its chats' agents propose. */
export const SETS_FEATURE = "chat_work_sets_v1";
/** A card opened in Review and started there stays that card's task. */
export const REVIEWED_FEATURE = "chat_work_reviewed_v1";
/** The computer checks targets and read access by path as well as by name,
 * and can keep dependencies between different projects' Next up lists. */
export const CROSS_PROJECT_FEATURE = "cross_project_work_cards_v1";

/** What a suggestion is, from the work itself. */
export type CardKind = WorkKind;

/** A suggestion as the computer keeps it. One from an older computer has
 * neither `needs` nor `refused`. */
export type Suggestion = NewWork;

export function cardKind(w: Suggestion): CardKind {
  if (w.needs?.desktop) return "desktop";
  if (w.issue != null) return "fix";
  return w.mode === "ask" ? "find" : w.mode === "plan" ? "plan" : "change";
}

/** The task mode each kind starts in. An issue is fixed in Work, or planned first. */
export function kindMode(k: CardKind, w: Pick<Suggestion, "mode">): TaskMode {
  return k === "find" ? "ask" : k === "plan" || (k === "fix" && w.mode === "plan") ? "plan" : "work";
}

// As the computer compares names: the same in every locale, so a phone set to
// Turkish still finds "INDEX" by "index".
const lower = (s: string) => s.trim().toLowerCase();

/** Compare absolute paths as text, without resolving filesystem aliases. */
function pathKey(path: string): string | null {
  const windows = path.replace(/\\/g, "/");
  // A drive needs a slash, and a UNC path needs both a server and a share.
  if (/^[A-Za-z]:\//.test(windows) || /^\/\/[^/]+\/[^/]+/.test(windows)) {
    return windows.replace(/\/+$/, "").replace(/[A-Z]/g, (c) => c.toLowerCase());
  }
  return path.startsWith("/") ? path.replace(/\/+$/, "") || "/" : null;
}

/** A name and an absolute path are aliases, but neither wins over the other. */
function byReference(reference: string, projects: Project[]): Project | null {
  const name = lower(reference);
  const path = pathKey(reference);
  let found: Project | null = null;
  for (const p of projects) {
    if (p.one_off || (lower(p.name) !== name && (path === null || pathKey(p.host_path) !== path))) continue;
    if (found && found.project_id !== p.project_id) return null;
    found ??= p;
  }
  return found;
}

export interface Places {
  /** Where the task runs: the chat's project unless the suggestion names another. */
  target: Project | null;
  /** Other projects it reads. */
  read: Project[];
  /** References with no unique matching project on this computer. */
  unknown: string[];
}

export function places(w: Suggestion, chat: Project, all: Record<string, Project | undefined>): Places {
  const list = Object.values(all).filter((p): p is Project => !!p);
  const unknown: string[] = [];
  const changes = w.needs?.changes;
  const target = changes?.trim() ? byReference(changes, list) : chat;
  if (changes && !target) unknown.push(changes.trim());
  const read: Project[] = [];
  for (const reference of w.needs?.read ?? []) {
    const p = byReference(reference, list);
    if (!p) unknown.push(reference);
    else if (p.project_id !== target?.project_id && !read.some((r) => r.project_id === p.project_id)) read.push(p);
  }
  return { target, read, unknown };
}

/**
 * The least a question needs: its project and what else it names to read,
 * nothing to change, and the internet or the person's own network only when
 * it says so. Reaching the own network goes through the internet, as the
 * computer holds it. The computer derives the same and refuses any other.
 */
export function leastAccess(w: Suggestion, p: Places): ConversationAccess | null {
  if (cardKind(w) !== "find" || !p.target) return null;
  const n: Partial<WorkNeeds> = w.needs ?? {};
  const local = !!n.local_network;
  return {
    read: [p.target.project_id, ...p.read.map((r) => r.project_id)],
    write: [],
    whole_read: !!n.whole_computer,
    whole_write: false,
    internet: !!n.internet || local,
    local_network: local,
  };
}

/** Short words for a permission setting, said on the card. */
const POLICY_WORDS: Record<LaunchPolicy, string> = {
  standard: "asks before risky steps",
  accept_edits: "edits without asking",
  sandboxed: "sandboxed, no prompts",
  bypass_permissions: "no permission prompts",
};

interface Habits {
  agent: AgentChoice;
  /** Whether Work gets its own branch and pull request where GitHub is on. */
  pr: boolean;
}

export interface CardInput {
  w: Suggestion;
  index: number;
  chatId: string;
  runId: string;
  chat: Project;
  projects: Record<string, Project | undefined>;
  habits: Habits | null;
  harnesses: HarnessInfo[];
  /** The target project's GitHub view: undefined while it is read, null where GitHub isn't set up. */
  github: GithubProjectView | null | undefined;
  /** A read failed; don't guess a task should skip GitHub. */
  githubError?: boolean;
  /** The project's reviewer for issue fixes, if it has one. */
  reviewer: LaunchChoice | null;
  /** Whether Work in the target project would wait for another task: its title. */
  writer: { title: string | null } | null;
  /** Whether Next up is paused, or undefined if the phone has not read this queue. */
  paused: boolean | undefined;
  features: readonly string[];
  /** Whether this phone may start tasks and is connected. */
  canStart: boolean;
  signInOn?: string | null;
  /** In an ordered set: it goes through Next up, after the one before it. */
  inSet?: boolean;
  /** The title of the task before it in its set. */
  follows?: string | null;
  /** An earlier step is in a different project from this one. */
  followsInOtherProject?: boolean;
}

interface Shown {
  kind: CardKind;
  /** Where it runs, said first, when that isn't the chat's project: "In clankerhub". */
  place: string | null;
  /** Where it runs if not the chat's project, the kind of task, its route, what it may reach and when it starts. */
  line: string;
  /** The line without when it starts: what an ordered set says once when its tasks share it. */
  what: string;
  /** Anything past its own project, always written out. */
  beyond: string[];
  /** The agent, model and effort it starts with, as the chip says them. */
  chip: string;
}

export type CardPlan =
  | (Shown & { start: Command; queued: boolean; review: null; refused: null })
  /** Start goes through Review, or a screen of its own, and why. */
  | (Shown & { start: null; queued: boolean; review: string; refused: null })
  /** The suggestion can't start as written; it can still be opened in Review. */
  | (Shown & { start: null; queued: false; review: null; refused: string });

const list = (names: string[]): string => new Intl.ListFormat("en", { type: "conjunction" }).format(names);

/**
 * What one suggestion starts as, in words for its card and as the command its
 * Start sends, or why Start opens Review instead.
 */
export function planCard(i: CardInput): CardPlan {
  const { w } = i;
  const kind = cardKind(w);
  const p = places(w, i.chat, i.projects);
  const n: Partial<WorkNeeds> = w.needs ?? {};
  const mode = kindMode(kind, w);
  const policy = i.habits?.agent.launchPolicy ?? null;
  const githubOn = !!i.github && i.github.settings.mode !== "off";
  const pr = (kind === "fix" && mode === "work") || (kind === "change" && githubOn && !!i.habits?.pr);

  // Another project's work says so first, before anything else on its line.
  const place = p.target && p.target.project_id !== i.chat.project_id ? `In ${p.target.name}` : null;
  // What it may reach, said in full on the card: anything past its own
  // project is never behind an opener.
  const beyond: string[] = [];
  if (p.read.length) beyond.push(`reads ${list(p.read.map((r) => r.name))}`);
  if (n.whole_computer) beyond.push("reads the whole computer");
  if (n.local_network) beyond.push("reaches your own network");
  if (n.desktop) beyond.push("uses the desktop");
  if (mode === "work" && policy === "bypass_permissions" && i.habits && defaultLaunchPolicy(i.habits.agent.harness) !== "bypass_permissions")
    beyond.push("no permission prompts");

  const kindWords = kind === "find" ? "Find out" : kind === "plan" ? "Plan" : kind === "fix" ? `${mode === "plan" ? "Plan a fix for" : "Fix"} issue #${w.issue}` : kind === "desktop" ? "On the desktop" : "Change";
  const route = kind === "find" ? "read-only"
    : kind === "plan" || mode === "plan" ? "read-only, then you decide"
    : kind === "desktop" ? "you choose the screen first"
    : pr ? (kind === "fix" && i.reviewer ? "own branch and pull request, reviewed" : "own branch and pull request")
    : "changes the project folder";
  const reach = kind === "find"
    // Your own network comes with the internet (leastAccess grants both), so
    // the card says the internet whenever either is asked for.
    ? (p.read.length || n.whole_computer ? n.internet || n.local_network ? "uses the internet" : null
      : n.internet || n.local_network ? "this project only, uses the internet" : "this project and the AI service only")
    : kind === "desktop" ? null
    : mode === "plan" ? (p.target && p.target.project_id !== i.chat.project_id ? null : "this project")
    : policy ? POLICY_WORDS[policy] : "the agent’s own permission settings";
  const queued = kind !== "desktop" && (!!i.inSet || (mode === "work" && i.writer !== null));
  // Starting by itself from Next up would resume all of it, so while the
  // person has it paused the task waits there for their own Start.
  const held = queued && i.paused === true;
  const queueUnknown = queued && i.paused === undefined;
  const when = kind === "desktop" || queueUnknown ? null
    : held ? "waits in Next up, which is paused, until you start it"
    : i.follows ? `starts after “${i.follows}”`
    : queued ? (i.writer?.title ? `starts after “${i.writer.title}”` : "waits in Next up, starts by itself") : "starts now";
  const what = [place, kindWords, route, reach].filter(Boolean).join(" · ");
  const line = [what, when].filter(Boolean).join(" · ");
  const chip = i.habits ? agentLabel(i.harnesses, i.habits.agent) : "Choose an agent";

  const refused = w.refused ?? (p.unknown.length ? `It names ${p.unknown.length === 1 ? "a project" : "projects"} this computer doesn’t have: ${list(p.unknown)}.` : null);
  const named = [place, kindWords].filter(Boolean).join(" · ");
  if (refused) return { kind, place, start: null, line: named, what: named, beyond, chip, queued: false, review: null, refused };

  const review = (why: string): CardPlan => ({ kind, place, start: null, line, what, beyond, chip, queued, review: why, refused: null });
  if (kind === "desktop") return review("Work on the desktop starts once you choose the screen.");
  if (!i.features.includes(WORK_CARDS_FEATURE)) return review("This computer’s Øphio is older, so Start opens Review.");
  // An older computer checks names only and can't bind a one-tap start to a
  // different project. Review still lets the person confirm the actual task.
  if (!i.features.includes(CROSS_PROJECT_FEATURE) && (p.target!.project_id !== i.chat.project_id
    || i.followsInOtherProject || pathKey(n.changes ?? "") !== null || n.read?.some((ref) => pathKey(ref) !== null))) {
    return review("Update Øphio on this computer to start from the card, or open Review.");
  }
  if (!i.canStart) return review("Start opens Review while this phone can’t start tasks.");
  const h = i.habits;
  if (!h) return review("Choose an agent first.");
  const harness = i.harnesses.find((x) => x.kind === h.agent.harness);
  const blocker = agentChoiceBlocker(harness, h.agent, i.signInOn);
  if (blocker) return review(blocker);
  if (modeSupport(harness, mode).availability.state !== "available") return review(`${harness?.display_name ?? "This agent"} can’t do this kind of task.`);
  if (h.agent.launchPolicy != null && !i.features.includes("launch_policy_v1")) return review("This computer can’t take the permission setting.");
  if (kind === "fix" || (kind === "change" && h.pr)) {
    if (i.githubError) return review("Couldn’t check the project’s GitHub setting. Open Review to check it again.");
    if (i.github === undefined) return review("Checking the project’s GitHub setting…");
    if (kind === "fix" && !githubOn) return review("Turn on GitHub for this project to fix the issue there.");
    // The through-merge warning is a confirmation of its own: answered in Review.
    if (githubOn && i.github!.settings.mode === "through_merge" && !i.github!.settings.warning_answered) return review("This project merges by itself. Confirm that in Review first.");
  }
  if (queueUnknown) return review("Next up’s state isn’t known. Open Review to choose how to add this task.");
  const github: GithubLink | null = kind === "fix" ? { type: "issue", number: w.issue!, ...(i.reviewer ? { review_with: i.reviewer } : {}) }
    : pr ? { type: "new_pr" } : null;
  const access = leastAccess(w, p);
  const base = createTaskCommand({
    projectId: p.target!.project_id,
    prompt: w.brief,
    title: w.title,
    agent: h.agent,
    mode,
    placement: queued ? { mode: "queue", position: null, authorization: held ? "ask_before_start" : "auto_start" } : { mode: "start_now" },
    mission: null,
    bundle: null,
    branch: null,
    start: null,
    place: null,
    browser: null,
    github,
    ...(access ? { access } : {}),
  });
  // The computer compares exactly these words with the suggestion it keeps.
  const start = { ...base, prompt: w.brief, title: w.title, origin: { chat: i.chatId, run: i.runId, index: i.index } } as Command;
  return { kind, place, start, line, what, beyond, chip, queued, review: null, refused: null };
}

/** A turn's suggestions as cards: those that stand alone, each ordered set
 * (by position, first to last), and each proposal to fix every issue. A
 * suggestion whose `after` isn't the last of a set stands alone; the
 * computer still starts it only after the one it names. A schedule, or a
 * change to one, is a card of its own and never a task. */
interface Groups { loose: number[]; sets: number[][]; allIssues: number[]; schedules: number[] }

export function groups(work: Suggestion[]): Groups {
  const out: Groups = { loose: [], sets: [], allIssues: [], schedules: [] };
  const chains: number[][] = [];
  work.forEach((w, i) => {
    if (w.schedule) { out.schedules.push(i); return; }
    if (w.all_issues) { out.allIssues.push(i); return; }
    const chain = w.after != null ? chains.find((c) => c.at(-1) === w.after) : undefined;
    if (chain) chain.push(i); else chains.push([i]);
  });
  for (const c of chains) {
    if (c.length > 1) out.sets.push(c); else out.loose.push(c[0]!);
  }
  out.loose.sort((a, b) => a - b);
  return out;
}

/** Whether a card's suggestions ask for more than usual, another project
 * included: never started without the person. */
export const asksMore = (c: Pick<CardPlan, "beyond" | "place">): boolean => c.beyond.length > 0 || c.place !== null;

interface TypedInput {
  /** What the person typed. */
  text: string;
  project: Project;
  agent: AgentChoice | null;
  harnesses: HarnessInfo[];
  /** The project's GitHub view, as Review reads it: undefined while it is read. */
  github: GithubProjectView | null | undefined;
  /** False once the person took the pull request off this draft. */
  pr: boolean;
  writer: { title: string | null } | null;
  /** Whether Next up is paused, so a queued start would wait for the person. */
  paused: boolean;
  features: readonly string[];
  canStart: boolean;
  signInOn?: string | null;
}

/**
 * A task typed in the message box, started from there with the settings
 * Review would show for it untouched: the person's usual agent for Work, its
 * own branch and pull request where GitHub is on, now or in Next up. When
 * anything there would ask the person something, or reaches past the project,
 * Send opens Review as before. The computer holds it to its ordinary rules.
 */
export function planTyped(i: TypedInput): CardPlan {
  const words = i.text.trim();
  const plan = planCard({
    w: { title: words.split("\n")[0]!.slice(0, 80), brief: words, mode: "work" },
    index: 0, chatId: "", runId: "", chat: i.project, projects: { [i.project.project_id]: i.project },
    habits: i.agent ? { agent: i.agent, pr: i.pr } : null, harnesses: i.harnesses,
    github: i.github, reviewer: null, writer: i.writer, paused: i.paused, features: i.features, canStart: i.canStart, signInOn: i.signInOn ?? null,
  });
  if (!plan.start) return plan;
  const review = (why: string): CardPlan => ({ ...plan, start: null, review: why });
  if (!words) return review("Write what you want done first.");
  if (asksMore(plan)) return review("It asks for more than usual, so it starts from Review.");
  if (plan.queued && i.paused) return review("Next up is paused, so it starts from Review.");
  // As Review sends it: no title of its own, and the agent browser where the computer has it.
  const { origin: _origin, ...rest } = plan.start as Extract<Command, { command: "create_task" }>;
  const start = { ...rest, title: null, ...(i.features.includes("agent_logins_v1") ? { browser: true } : {}) } as Command;
  return { ...plan, start };
}
