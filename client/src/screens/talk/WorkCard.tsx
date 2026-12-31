// SPDX-License-Identifier: Apache-2.0
//
// The work a chat's turn suggested, as one card under that turn (Design A).
// One suggestion is a title, one plain line, a chip naming the agent, model
// and effort it starts with, and Start; several are one card that opens to a
// short list. The line says what Start makes: the kind of task, its branch
// and pull request, what it may reach and when it starts, and anything past
// the project is written out beneath it, never behind the opener.
//
// The chip starts with the agent, model and effort the chat itself is using;
// a kind of task that agent can't do here (a question or a plan it can't
// hold read-only) starts with the person's usual choice for that kind.
// Tapping it opens the same agent picker the message box uses, small, over
// the chat; a pick shows on the card at once and is remembered for that kind,
// for when the chat's agent can't do it. Beneath
// it, More options opens Review with everything filled in, and Do it here has
// the chat's own agent do the work in the chat, after the computer confirms
// it may change the project. Start flips the card at once and goes back,
// saying why, if the computer refuses.
//
// An ordered set is a card of its own ("4 tasks, in order") that opens to the
// numbered list; Start all puts them in Next up so each starts when the one
// before has finished. What its tasks share (the agent, and what kind of task
// each is) is said once for the set; each step keeps its title and what
// differs. When a step doesn't succeed, the computer puts the ones after it
// away unstarted: the card shows that step as it stands, offers no Start all
// past it, and lets the person start any later step on its own.
// Fixing every open issue is a card for the project's
// Run all, with its own fixer and reviewer. A schedule, or a change to one
// of the project's, is a card of its own (ScheduleCard). A task Ophio started by itself,
// on the project's go-ahead, says so on its row; tapping it opens the task,
// where Stop is.

import { ChevronDown, ChevronRight, ListOrdered, MessageSquare, Play, SlidersHorizontal } from "lucide-react";
import { useCallback, useEffect, useId, useMemo, useRef, useState } from "react";
import { describeError, shallowEqual, useApp, useHost, useLink, useUi } from "../../app/context";
import { draftNewTask, useGithubProjectViews, useGithubSupported } from "../../app/github";
import { chatsAgent, rememberedPr, rememberUsual, usualAgent } from "../../app/launchMemory";
import { draftKey, type AgentChoice, type Draft } from "../../app/ui";
import { ExternalMarkdown } from "../../app/Markdown";
import { Button } from "../../design/Button";
import { StatusBadge, StatusMark } from "../../design/StatusMark";
import { ListRow } from "../../design/ListRow";
import { toast } from "../../design/Toast";
import { commandResult } from "../../host/commandResult";
import type { LinkState } from "../../host/link";
import type { HostSession } from "../../host/session";
import type { Project, Run, Task, TaskOrigin } from "../../protocol/types";
import { goalKey } from "../control/computerReview";
import { useSignInOn } from "../settings/signIn";
import { accessHeld, covers, heldAccess, normalizedAccess } from "./access";
import { isTaskRunning } from "../../state/projection";
import { useStore } from "../../state/store";
import { setAsideStore } from "../work/setAside";
import { ResumeNextUp } from "../work/NextUpPausedNotice";
import { useOpenTask } from "../work/shared";
import { cardLive } from "./cardLive";
import { fromTurn } from "./fromChat";
import { useSuggestionOpen } from "./talkPosition";
import { AgentChip } from "./AgentChip";
import { AgentSheet } from "./AgentSheet";
import { agentLabel, writerHold } from "./intent";
import { REVIEWED_FEATURE, SETS_FEATURE, START_IN_ORDER_FEATURE, START_WAITS_FEATURE, cardKind, groups, kindMode, leastAccess, planCard, places, type CardKind, type CardPlan, type Suggestion } from "./workCards";
import { RunAllCard } from "./RunAllCard";
import { keepTurn, markSettled, markStarting, sayStep, suggestionKey } from "./pathState";
import { ScheduleCard } from "./ScheduleCard";
import { Brief } from "./Brief";
import "./workCards.css";
import { updateAction } from "../../app/updates";

type Local = { phase: "starting" } | { phase: "started"; taskId: string | null } | { phase: "here" };
/** Which chip's picker is open: the whole set's, or one task's. */
type Picking = { scope: "set" } | { scope: "row"; i: number } | null;

const sameChoice = (a: AgentChoice, b: AgentChoice) => a.harness === b.harness && a.model === b.model && a.effort === b.effort && (a.launchPolicy ?? null) === (b.launchPolicy ?? null);

/** The cards for one turn's suggestions, or nothing when it suggested none:
 * one for those that stand alone, one for each ordered set, and one for
 * each proposal to fix every issue. */
export function WorkCard({ chat, run, project, scheduled = false, summary = false }: {
  chat: Task; run: Run; project: Project; scheduled?: boolean;
  /** Leaves out what the person skipped, which Summary mode offers back by itself. */
  summary?: boolean;
}) {
  const all = (run.outcome?.report?.new_work ?? NO_WORK) as Suggestion[];
  const aside = useStore(setAsideStore(), (x) => summary && chat.conversation
    ? all.flatMap((_, i) => (suggestionKey(run.run_id, i) in x ? [i] : [])).join() : "");
  const g = useMemo(() => {
    const skipped = new Set(aside.split(",").filter(Boolean).map(Number));
    const kept = (list: number[]) => (skipped.size ? list.filter((i) => !skipped.has(i)) : list);
    const { sets, loose, allIssues, schedules } = groups(all);
    return { sets: sets.filter((set) => kept(set).length), loose: kept(loose), allIssues: kept(allIssues), schedules: kept(schedules) };
  }, [all, aside]);
  if (!all.length || chat.state === "archived") return null;
  // A scheduled result never offers Start all or Do it here: send one
  // confirmation at a time, using each item's original report index.
  if (scheduled) {
    const indices = [...g.sets.flat(), ...g.loose].sort((a, b) => a - b);
    return indices.length ? <SuggestionCard chat={chat} run={run} project={project} all={all} indices={indices} ordered={false} scheduled /> : null;
  }
  return <>
    {g.sets.map((set) => <SuggestionCard key={`set-${set[0]}`} chat={chat} run={run} project={project} all={all} indices={set} ordered />)}
    {g.loose.length > 0 && <SuggestionCard chat={chat} run={run} project={project} all={all} indices={g.loose} ordered={false} />}
    {g.allIssues.map((i) => <RunAllCard key={`all-${i}`} chat={chat} run={run} project={project} index={i} />)}
    {g.schedules.map((i) => <ScheduleCard key={`schedule-${i}`} chat={chat} run={run} project={project} index={i} />)}
  </>;
}
const NO_WORK: Suggestion[] = [];

/** The card for some of a turn's suggestions, by their places in its list. */
export function SuggestionCard({ chat, run, project, all, indices, ordered, scheduled = false, step = false }: {
  chat: Task; run: Run; project: Project; all: Suggestion[]; indices: number[]; ordered: boolean; scheduled?: boolean;
  /** Shown as the one thing to decide: the list and what each does are open. */
  step?: boolean;
}) {
  const suggestions = useMemo(() => indices.map((i) => all[i]!), [all, indices]);
  const app = useApp();
  const { session, ui, profile } = app;
  const heading = useId();
  const pid = project.project_id;
  const link = useLink();
  const online = link.state === "online";
  const projects = useHost((s) => s.projects);
  const harnesses = useHost((s) => s.harnesses);
  const features = useHost((s) => s.capabilities?.features ?? NONE);
  const held = useHost((s) => accessHeld(s.capabilities));
  const mayStart = useHost((s) => !!s.grants?.tasks);
  const kinds = useMemo(() => suggestions.map(cardKind), [suggestions]);
  const locations = useMemo(() => suggestions.map((w) => places(w, project, projects)), [suggestions, project, projects]);
  const targets = useMemo(() => locations.map((p) => p.target ?? project), [locations, project]);
  const targetIds = useMemo(() => [...new Set(targets.map((p) => p.project_id))], [targets]);
  const writers = useHost((s) => {
    const out: Record<string, string | null> = {};
    for (const id of targetIds) {
      const w = writerHold(s.projects[id]?.active_writer, s);
      if (w) out[id] = w.task?.title ?? null;
    }
    return out;
  }, shallowEqual);
  const paused = useHost((s) => Object.fromEntries(targetIds.map((id) => [id, s.queues[id]?.paused])), shallowEqual);
  // What this card starts in a paused Next up needs only that resumed, where
  // the computer keeps its go-ahead.
  const startWaits = features.includes(START_WAITS_FEATURE);
  // A task already started from one of these, on this phone or another; one
  // the computer put away before it started doesn't count.
  const started = useHost((s) => {
    const out: Record<number, string> = {};
    for (const t of fromTurn(s.tasks, run.run_id)) {
      if (t.origin?.chat !== chat.task_id || t.origin.run !== run.run_id || putAway(t)) continue;
      const k = indices.indexOf(t.origin.index);
      if (k >= 0) out[k] = t.task_id;
    }
    return out;
  }, shallowEqual);
  const startedProjects = useHost((s) => Object.fromEntries(
    Object.entries(started).map(([k, id]) => [k, s.tasks[id]?.project_id]),
  ), shallowEqual);
  // How many of them wait, with their go-ahead, in each paused Next up.
  const waitingIn = useHost((s) => {
    const out: Record<string, number> = {};
    const ids = new Set(Object.values(started));
    for (const id of targetIds) {
      const queue = s.queues[id];
      if (queue?.paused) out[id] = queue.items.filter((q) => ids.has(q.task_id) && q.state.state !== "started" && q.authorization === "auto_start").length;
    }
    return out;
  }, shallowEqual);
  // Those the computer put away before they started: their ids, and places.
  const away = useHost((s) => {
    const out: Record<string, number> = {};
    for (const t of fromTurn(s.tasks, run.run_id)) {
      if (t.origin?.chat !== chat.task_id || t.origin.run !== run.run_id || !putAway(t)) continue;
      const k = indices.indexOf(t.origin.index);
      if (k >= 0) out[t.task_id] = k;
    }
    return out;
  }, shallowEqual);
  // Keep each independent Start. Only the batch action asks the computer
  // to bind otherwise independent suggestions to the preceding row.
  const optionalOrder = !ordered && !scheduled && suggestions.length > 1
    && features.includes(START_IN_ORDER_FEATURE) && suggestions.every((w) => w.after == null);
  // The first step of a set that didn't succeed: nothing after it starts in order.
  const stopped = useHost((s) => {
    if (!ordered && !optionalOrder) return null;
    for (let k = 0; k < indices.length; k++) {
      const t = fromTurn(s.tasks, run.run_id).find((t) => t.origin?.chat === chat.task_id && t.origin.run === run.run_id && t.origin.index === indices[k] && !putAway(t));
      if (t && !succeeded(t, s.runs)) return k;
      if (!t && fromTurn(s.tasks, run.run_id).some((t) => t.origin?.chat === chat.task_id && t.origin.run === run.run_id && t.origin.index === indices[k])) return k;
    }
    return null;
  });
  const signInOn = useSignInOn();
  const githubSupported = useGithubSupported();
  const github = useGithubProjectViews(suggestions.flatMap((w, i) => {
    const target = locations[i]!.target;
    return target?.vcs?.kind === "git" && (w.issue != null || w.mode === "work") ? [target.project_id] : [];
  }));
  const prs = targets.map((target) => rememberedPr(profile.profileId, target.project_id));
  // Typing in Chat doesn't change any of the task drafts on these cards.
  const drafts = useUi(s => targets.map((target, i) => {
    const key = draftKey(target.project_id, null);
    const matches = (d: Draft) => d.review?.origin?.chat === chat.task_id
      && d.review.origin.run === run.run_id && d.review.origin.index === indices[i];
    const active = s.drafts[key];
    return active && matches(active) ? active : s.savedDrafts[key]?.findLast(matches);
  }), shallowEqual);
  const draftFor = (i: number) => drafts[i];
  // The chat's own agent, or the kind's usual one where it can't do that
  // kind; what the person picks here wins.
  const chatAgent = useMemo(() => ({ harness: chat.harness, model: chat.model, effort: chat.effort }), [chat.harness, chat.model, chat.effort]);
  const usual = useMemo(() => suggestions.map((_, i) => chatsAgent(chatAgent, kinds[i]!, harnesses)
    ?? usualAgent(profile.profileId, targets[i], kinds[i]!, harnesses)?.agent ?? null),
  [suggestions, targets, kinds, harnesses, profile.profileId, chatAgent]);
  const [setPick, setSetPick] = useState<AgentChoice | null>(null);
  const [rowPicks, setRowPicks] = useState<Record<number, AgentChoice>>({});
  const allDesktop = kinds.every((k) => k === "desktop");
  const agentFor = (i: number): AgentChoice | null =>
    rowPicks[i] ?? (setPick && (kinds[i] !== "desktop" || allDesktop) ? setPick : null) ?? usual[i] ?? null;
  const agents = suggestions.map((_, i) => agentFor(i));

  const [local, setLocal] = useState<Record<number, Local>>({});
  // Started here, then put away by the computer before it started: not started.
  const stateOf = (i: number): Local | null => {
    const l = local[i];
    if (l && !(l.phase === "started" && l.taskId && l.taskId in away)) return l;
    return started[i] ? { phase: "started", taskId: started[i]! } : null;
  };
  const [opened, setOpen] = useSuggestionOpen(run.run_id, indices[0]!);
  const open = step || opened;
  const [picking, setPicking] = useState<Picking>(null);
  // The computer knows each suggestion by its place in the turn's list.
  const planFor = (w: Suggestion, k: number, asSet: boolean): CardPlan => {
    const target = targets[k]!;
    const id = target.project_id;
    const read = github[id];
    const view = read && "view" in read ? read.view : undefined;
    const githubError = !!read && "error" in read;
    const plan = planCard({
      w, index: indices[k]!, chatId: chat.task_id, runId: run.run_id, chat: project, projects,
      habits: agents[k] ? { agent: agents[k]!, pr: prs[k]! } : null, harnesses,
      github: !online || !githubSupported || target.vcs?.kind !== "git" || githubError ? null : view,
      githubError, reviewer: view?.settings.workflow.review_with ?? null,
      writer: id in writers ? { title: writers[id]! } : null, paused: paused[id], features, canStart: online && mayStart, signInOn,
      // Past a step that didn't succeed, each starts on its own.
      ...(asSet ? {
        inSet: true,
        ...(optionalOrder && k > 0 ? { after: indices[k - 1]! } : {}),
        follows: k > 0 ? suggestions[k - 1]!.title : null,
        followsInOtherProject: k > 0 && (startedProjects[k - 1] ?? targets[k - 1]!.project_id) !== id,
      } : {}),
    });
    return plan.start && draftFor(k)
      ? { ...plan, start: null, review: "Your changes are kept in Review. Continue there before creating this task." }
      : plan;
  };
  const plans = suggestions.map((w, k) => planFor(w, k, ordered && stopped === null));
  const rest = suggestions.map((_, i) => i).filter((i) => !stateOf(i));
  const prefix = suggestions.length - rest.length;
  // A retry can continue a started prefix, but never pretend to order a
  // task already started out of sequence, or one taken over by the chat.
  // If two earlier tasks started separately, waiting on just the last one
  // wouldn't guarantee both had finished. Only resume an actual chain.
  const linked = useHost((s) => !optionalOrder || indices.slice(1, prefix).every((_, k) => {
    const id = started[k + 1];
    return id != null && s.tasks[id]?.origin?.after === indices[k];
  }));
  const offerOrder = optionalOrder && stopped === null && rest[0] === prefix && linked
    && suggestions.slice(0, prefix).every((_, i) => stateOf(i)?.phase === "started");
  const batchPlans = offerOrder ? suggestions.map((w, k) => planFor(w, k, true)) : plans;

  // A new snapshot doesn’t carry queues. Read only missing destinations for
  // tasks that still need a place in Next up (including ordered Review).
  const missingQueues = [...new Set(batchPlans.flatMap((plan, i) => {
    const id = targets[i]!.project_id;
    return plan.queued && !stateOf(i) && paused[id] === undefined ? [id] : [];
  }))].sort().join(",");
  useEffect(() => {
    if (!online || !mayStart || !missingQueues) return;
    for (const id of missingQueues.split(",")) readCardQueue(session, link, id);
  }, [session, link, online, mayStart, missingQueues]);

  const set = (i: number, v: Local | null) => setLocal((l) => {
    const next = { ...l };
    if (v) next[i] = v; else delete next[i];
    return next;
  });

  const keyOf = (i: number) => suggestionKey(run.run_id, indices[i]!);
  // Two taps can land before the card re-renders as Starting: one start each.
  const inFlight = useRef(new Set<number>());
  const start = async (i: number, batch = false): Promise<boolean> => {
    const plan = (batch ? batchPlans : plans)[i]!;
    if (!plan.start) { if (!batch) review(i); return false; }
    if (inFlight.current.has(i) || (!batch && (startingSet.current || stateOf(i)))) return false;
    inFlight.current.add(i);
    set(i, { phase: "starting" });
    if (!batch) markStarting([keyOf(i)], true);
    try {
      const made = await commandResult(session, await session.command(plan.start, { label: `Start “${suggestions[i]!.title}”` }));
      set(i, { phase: "started", taskId: made?.kind === "task_created" ? made.task_id : null });
      // As a step its card has left, so what became of it is said.
      if (step && !batch) sayStep(plan.queued ? `“${suggestions[i]!.title.trim()}” is in Next up.` : `Started “${suggestions[i]!.title.trim()}”.`);
      return true;
    } catch (e) {
      set(i, null);
      markStarting([keyOf(i)], false);
      toast(describeError(e, profile.name), { tone: "stop", action: updateAction(e, ui) });
      return false;
    } finally {
      inFlight.current.delete(i);
    }
  };

  // A set starts in its order, each once the one before is in Next up; one
  // refused stops the rest, which stay on the card to start again.
  const [startingAll, setStartingAll] = useState(false);
  const startingSet = useRef(false);
  const startAll = async () => {
    if (startingSet.current || inFlight.current.size || (!ordered && !offerOrder)
      || rest.some((k) => !batchPlans[k]!.start)) return;
    startingSet.current = true;
    if (offerOrder) setOpen(true);
    setStartingAll(true);
    const todo = rest;
    markStarting(todo.map(keyOf), true);
    // Every row flips at once; each settles as the computer takes it.
    setLocal((l) => {
      const next = { ...l };
      for (const k of todo) next[k] = { phase: "starting" };
      return next;
    });
    try {
      for (const k of todo) {
        if (await start(k, true)) {
          if (step && k === todo.at(-1)) sayStep(todo.length === 1 ? "The last one is started." : `${todo.length} tasks will run in order.`);
          continue;
        }
        markStarting(todo.filter((j) => j >= k).map(keyOf), false);
        setLocal((l) => {
          const next = { ...l };
          for (const j of todo) if (j > k && next[j]?.phase === "starting") delete next[j];
          return next;
        });
        break;
      }
    } finally {
      startingSet.current = false;
      setStartingAll(false);
    }
  };

  /** Opens it in Review, or the desktop's own review, with everything filled in. */
  const review = (i: number) => {
    if (startingSet.current || inFlight.current.size || stateOf(i)) return;
    // A set must keep its origin so the computer can bind every dependency.
    if (ordered && stopped === null && (!features.includes(REVIEWED_FEATURE) || !features.includes(SETS_FEATURE))) return;
    const w = suggestions[i]!;
    const plan = plans[i]!;
    const target = targets[i]!;
    const agent = agentFor(i);
    // Started there, it is still this card's task, on a computer that keeps it so.
    const origin: TaskOrigin | undefined = features.includes(REVIEWED_FEATURE) ? { chat: chat.task_id, run: run.run_id, index: indices[i]!, reviewed: true } : undefined;
    setPicking(null);
    try {
      if (plan.kind === "desktop") {
        const key = goalKey(profile.profileId, target.project_id);
        const kept = JSON.parse(localStorage.getItem(key) ?? "null") as { attempt?: unknown } | null;
        // A start still waiting to be confirmed there keeps its own goal.
        if (!kept?.attempt) localStorage.setItem(key, JSON.stringify({ goal: w.brief, target: "", harness: agent?.harness ?? "", model: agent?.model ?? "", ...(origin ? { origin } : {}) }));
        ui.push({ screen: "computer_use_review", projectId: target.project_id }, "control");
        return;
      }
      const kept = draftFor(i);
      if (kept) {
        const key = draftKey(target.project_id, null);
        const active = ui.draft(target.project_id, null);
        if (active !== kept) {
          if (active?.attempt) throw new Error("This project’s new-task draft is waiting to hear about its last send. Open it in Chat first.");
          ui.set((s) => ({ ...s,
            drafts: { ...s.drafts, [key]: kept },
            savedDrafts: { ...s.savedDrafts, [key]: [
              ...(s.savedDrafts[key] ?? []).filter((d) => d !== kept),
              ...(active ? [active] : []),
            ] },
          }));
        }
        if (!ui.persistNow()) throw new Error("The draft couldn’t be saved on this device.");
        ui.push({ screen: "review", projectId: target.project_id, taskId: null, intent: "new_task" }, "talk");
        return;
      }
      const mode = kindMode(plan.kind, w);
      draftNewTask(ui, target.project_id, {
        text: w.brief, title: w.title, mode,
        proposalGithub: w.issue != null ? { type: "issue", number: w.issue }
          : mode === "work" && prs[i] && target.vcs?.kind === "git" ? { type: "new_pr" } : undefined,
        agent: agent ?? null,
        // A question starts there with what its card said it may reach.
        access: leastAccess(w, locations[i]!),
        origin,
        ...(ordered && stopped === null ? {
          ordered: { step: i + 1, total: suggestions.length, after: i > 0 ? suggestions[i - 1]!.title : null },
          paused: !startWaits && (session.state.get().queues[target.project_id]?.paused ?? true),
        } : {}),
      });
    } catch (e) {
      toast(describeError(e, profile.name), { tone: "stop", action: updateAction(e, ui) });
    }
  };

  /** Doing it here first lets this chat change its own project, and it stays so. */
  const widensHere = (i: number) => {
    const { kind } = plans[i]!;
    return (kind === "change" || kind === "fix") && !!held && !!chat.access && !chat.access.whole_write && !chat.access.write.includes(pid);
  };
  /** The chat's own agent does it here: it may change the project first, once the computer says so. */
  const here = async (i: number) => {
    const w = suggestions[i]!;
    setPicking(null);
    set(i, { phase: "here" });
    // The rest of this turn's suggestions are still open after it.
    markStarting([keyOf(i)], true);
    keepTurn(chat.task_id, run.run_id);
    const before = chat.access;
    let widened = false;
    try {
      if (before && widensHere(i)) {
        const wider = normalizedAccess({ ...before, write: [...before.write, pid] });
        await commandResult(session, await session.command({ command: "set_conversation_access", task_id: chat.task_id, access: wider }, { label: "Let the agent change the project" }), { waitMs: 45_000 });
        widened = true;
      }
      // Changing what the chat may reach is a change to the chat: the message
      // goes to the chat as it is now.
      const revision = session.state.get().tasks[chat.task_id]?.revision ?? chat.revision;
      const text = `Do this here in our conversation, not as a separate task.\n\n${w.title}\n\n${w.brief}`;
      await commandResult(session, await session.command({ command: "resume_task", task_id: chat.task_id, text }, { label: "Do it here", expectedRevision: revision }));
      markSettled(keyOf(i));
      if (step) sayStep("Asked the chat’s agent to do it here.");
    } catch (e) {
      set(i, null);
      markStarting([keyOf(i)], false);
      if (!widened || !before) {
        toast(describeError(e, profile.name), { tone: "stop", action: updateAction(e, ui) });
        return;
      }
      // Nothing started here, so the chat goes back to what it could reach.
      try {
        await commandResult(session, await session.command({ command: "set_conversation_access", task_id: chat.task_id, access: before }, { label: "Set the chat back" }), { waitMs: 45_000 });
        toast(`${describeError(e, profile.name)} Nothing started here, and the chat can no longer change ${project.name}.`, { tone: "stop" });
      } catch {
        toast(`${describeError(e, profile.name)} The chat may still change ${project.name}: set it back on its access line.`, { tone: "stop" });
      }
    }
  };

  // A pick is the person's own choice: remembered for that kind of task,
  // and for a whole set only when every task in it is the same kind.
  const pickedRow = useCallback((i: number, a: AgentChoice) => {
    setRowPicks((p) => ({ ...p, [i]: a }));
    rememberUsual(profile.profileId, targets[i]!.project_id, kinds[i]!, a);
  }, [profile.profileId, targets, kinds]);
  const pickedSet = useCallback((a: AgentChoice) => {
    setSetPick(a);
    setRowPicks({});
    const one = kinds.every((k) => k === kinds[0]);
    if (one) for (const id of targetIds) rememberUsual(profile.profileId, id, kinds[0]!, a);
  }, [profile.profileId, targetIds, kinds]);

  // Only while one of its turns is going; a chat's last turn stays its current run.
  const busy = useHost((s) => isTaskRunning(s, chat));
  // Here is this chat, in its own project, reaching what it already may: a
  // change only adds its own project to change, after the computer confirms.
  const canHere = (i: number) => {
    const plan = plans[i]!;
    // A set's task done here would leave the ones after it nothing to follow.
    if (ordered || scheduled) return false;
    if (!online || !mayStart || busy || plan.refused || plan.kind === "desktop") return false;
    if (targets[i]!.project_id !== pid) return false;
    if (plan.kind === "find") {
      const need = leastAccess(suggestions[i]!, locations[i]!);
      return !held || !need || covers(heldAccess(chat, held), need);
    }
    return plan.kind === "plan" || held;
  };
  const one = suggestions.length === 1 && !ordered;
  // Other projects are named on their own line below.
  const more = plans.filter((p) => p.beyond.length > 0).length;
  // What keeps Start all from starting the rest: a step that didn't succeed,
  // or the first reason one still to start can't start from here.
  const blocked = rest.map((i) => batchPlans[i]!).find((p) => !p.start);
  const pausedBatch = !startWaits && rest.some((i) => paused[targets[i]!.project_id]);
  const pausedFor = !startWaits ? [] : targetIds.filter((id) => paused[id]).flatMap((id) => {
    const waiting = waitingIn[id] ?? 0;
    const toStart = !scheduled && rest.some((i) => targets[i]!.project_id === id && !batchPlans[i]!.refused && batchPlans[i]!.queued);
    return waiting || toStart ? [{ id, waiting }] : [];
  });
  const stopWhy = stopped === null ? null
    : `“${suggestions[stopped]!.title.trim()}” ${started[stopped] ? "didn’t succeed" : "didn’t start"}, so the rest don’t start after it. ${open ? "Start" : "Open the list to start"} any of them on its own if you still want it.`;
  const restWhy = stopWhy ?? (!blocked ? null : blocked.refused ? "One of them can’t start as written. Open the list to see which." : blocked.review);
  const setSupported = features.includes(SETS_FEATURE);
  const reviewSet = ordered && stopped === null && !!blocked;
  const canReviewSet = setSupported && features.includes(REVIEWED_FEATURE);
  const setWhy = !setSupported ? "Update Øphio on this computer to create these tasks in order."
    : reviewSet && !canReviewSet ? "Update Øphio on this computer to keep these tasks in order through Review." : restWhy;

  // The set's chip: the one choice they share, or each task's own.
  const live = agents.filter((a, i) => a && !plans[i]!.refused && !stateOf(i)) as AgentChoice[];
  const shared = live.length > 0 && live.every((a) => sameChoice(a, live[0]!)) ? agentLabel(harnesses, live[0]!) : null;
  // An ordered set in order says once what its tasks to start share.
  const inOrder = ordered && stopped === null;
  const waiting = rest.filter((i) => !plans[i]!.refused);
  const destinations = [...new Set(waiting.flatMap((i) => targets[i]!.project_id === pid ? [] : [targets[i]!.name]))];
  const what = ordered && waiting.length > 0 && waiting.every((i) => plans[i]!.what === plans[waiting[0]!]!.what) ? plans[waiting[0]!]!.what : null;
  // Each step says only what differs: in order nothing; past a failed step,
  // when it would start, if not now. The reason it was put away is the set's.
  const lineOf = (i: number): string | null => {
    const plan = plans[i]!;
    if (plan.refused || what === null) return plan.refused ?? plan.line;
    return inOrder && (startWaits || !paused[targets[i]!.project_id]) ? null : plan.when;
  };
  const rows = suggestions.map((w, i) => (
    <Row key={i} step={step} brief={suggestions.length > 1 ? "short" : "open"} w={w} plan={plans[i]!} local={stateOf(i)} lead={!scheduled && i === 0} n={ordered ? i + 1 : null} scheduledNumber={scheduled ? indices[i]! + 1 : undefined}
      own={!inOrder} line={lineOf(i)} chip={!(ordered && shared !== null)} chatProjectId={pid}
      onChip={() => setPicking({ scope: "row", i })}
      onStart={() => void start(i)} onReview={() => review(i)} />
  ));

  const pickerFor = picking?.scope === "row" ? picking.i : null;
  const pickerKind: CardKind | null = pickerFor !== null ? kinds[pickerFor]! : allDesktop ? "desktop" : null;
  const pickerValue = pickerFor !== null ? agentFor(pickerFor) : setPick ?? live[0] ?? agents.find(Boolean) ?? null;
  const pickerProject = pickerFor !== null ? targets[pickerFor]! : project;
  // A set's task opened in Review alone would start outside the set.
  const after = pickerFor !== null && !ordered && !plans[pickerFor]!.refused ? (
    <div className="group work-card__more">
      <ListRow icon={SlidersHorizontal} title="More options" subtitle={plans[pickerFor]!.kind === "desktop" ? "Choose the screen and the rest" : "Mode, permission prompts and the rest, in Review"} chevron onClick={() => review(pickerFor)} />
      {canHere(pickerFor) && <ListRow icon={MessageSquare} title={widensHere(pickerFor) ? "Allow changes and do it here" : "Do it here instead"}
        subtitle={widensHere(pickerFor) ? `This chat’s agent does it, and can change ${project.name} from then on` : "This chat’s agent does it, in this chat"} chevron onClick={() => void here(pickerFor)} />}
    </div>
  ) : null;

  return (
    <section className={`work-cards${scheduled ? " work-cards--scheduled" : ""}`} aria-labelledby={heading}>
      {scheduled ? <>
        <h3 id={heading} className="visually-hidden">Individual follow-up tasks</h3>
        {rows}
      </> : one ? <>
        <h3 id={heading} className="visually-hidden">Suggested task</h3>
        {rows}
      </> : <>
        {step ? <h3 id={heading} className="work-cards__count work-cards__count--step">
          {ordered && <ListOrdered aria-hidden className="work-cards__order" strokeWidth={2.1} />}
          {ordered ? `${suggestions.length} tasks, in order` : `${suggestions.length} suggested tasks`}
        </h3> : <button type="button" className="work-cards__opener" aria-expanded={open} onClick={() => setOpen((o) => !o)}>
          <span className="work-cards__count" id={heading}>
            {ordered && <ListOrdered aria-hidden className="work-cards__order" strokeWidth={2.1} />}
            {ordered ? `${suggestions.length} tasks, in order` : `${suggestions.length} suggested tasks`}
          </span>
          <span className="work-cards__titles">{suggestions.map((w) => w.title).join(" · ")}</span>
          <ChevronDown aria-hidden className="work-cards__chevron" strokeWidth={2.1} />
        </button>}
        {/* Name the other destinations even before the list is opened. */}
        {!open && destinations.length > 0 && <p className="work-card__beyond">{`Also works in ${new Intl.ListFormat("en", { type: "conjunction" }).format(destinations)}.`}</p>}
        {!open && more > 0 && <p className="work-card__beyond">{more === 1 ? "One asks for more than usual. Open to see what." : `${more} ask for more than usual. Open to see what.`}</p>}
        {/* Opened, tasks that stand alone each show the agent they share, so
            the set's own chip would only say it once more. */}
        {live.length > 0 && !(open && !ordered && shared !== null) && <AgentChip label={shared ?? "Each task’s own agent"} lead="Agent for these tasks:" onClick={() => setPicking({ scope: "set" })} />}
        {open && what && <p className="work-cards__line">{inOrder ? `${what} Each starts after the one before.` : what}</p>}
        {offerOrder && !blocked && <>
          {pausedBatch && <p className="work-cards__line">Next up is paused. Tasks there will wait for you to start them.</p>}
          {open && !pausedBatch && <p className="work-cards__line">In order, each task waits for the one before it to succeed.</p>}
          {!open && (more > 0 || destinations.length > 0)
            ? <Button className="work-cards__all" size="sm" variant="secondary" icon={ListOrdered} onClick={() => setOpen(true)}>Review order and access</Button>
            : <Button className="work-cards__all" size="sm" variant="primary" icon={ListOrdered} disabled={startingAll} onClick={() => void startAll()}>
              {pausedBatch ? "Queue" : "Start"} {rest.length === suggestions.length ? "all" : "the rest"} in order
            </Button>}
        </>}
        {offerOrder && blocked && (!open || rest.every((i) => plans[i]!.start)) && (
          <p className="work-card-item__why">{restWhy}</p>
        )}
        {ordered && rest.length > 0 && <>
          {setWhy && <p className="work-card-item__why">{setWhy}</p>}
          {stopped === null && (reviewSet
            ? <>
              <Button className="work-cards__all" size="sm" variant="primary" icon={SlidersHorizontal}
                disabled={!canReviewSet || startingAll} onClick={() => review(rest[0]!)}>
                {rest.length < suggestions.length ? "Review next task" : "Review tasks"}
              </Button>
              {canReviewSet && <p className="work-card-item__why">Review creates one task at a time. Return here to start or review the rest, in order.</p>}
            </>
            : <Button className="work-cards__all" size="sm" variant="primary" icon={Play} disabled={startingAll || !setSupported} onClick={() => void startAll()}>
              {rest.length < suggestions.length ? "Start the rest" : "Start all"}
            </Button>)}
        </>}
        {open && (ordered || optionalOrder
          ? <ol className="work-cards__list work-cards__list--ordered">{rows.map((r, i) => <li key={i}>{r}</li>)}</ol>
          : <div className="work-cards__list">{rows}</div>)}
      </>}
      {pausedFor.map(({ id, waiting }) => (
        <div className="work-cards__paused" key={id}>
          <p className="work-cards__line">
            Next up{id === pid ? "" : <> in <bdi>{projects[id]?.name ?? "another project"}</bdi></>} is paused. {
              waiting === 0 ? "What you start here waits until you resume it."
              : waiting === 1 ? "This task starts once you resume it." : "These tasks start once you resume it."}
          </p>
          <ResumeNextUp projectId={id} />
        </div>
      ))}
      {picking && pickerValue && (
        <AgentSheet
          open
          compact
          onClose={() => setPicking(null)}
          project={pickerProject}
          value={pickerValue}
          onChange={(a) => (pickerFor !== null ? pickedRow(pickerFor, a) : pickedSet(a))}
          mode={pickerKind ? kindMode(pickerKind, suggestions[pickerFor ?? 0]!) : "work"}
          launchFlags={false}
          computerUse={pickerKind === "desktop"}
          title={pickerFor !== null ? "Agent for this task" : `Agent for these ${suggestions.length} tasks`}
          doneLabel="Done"
          note={pickerFor !== null ? undefined : kinds.every((k) => k === kinds[0]) ? undefined : "Applies to each of them. It isn’t remembered, because they are different kinds of task."}
          after={after}
        />
      )}
    </section>
  );
}

const NONE: readonly string[] = [];

// Several cards can need the same queue. Share the read, and keep its
// result in the session projection for any card or Review that needs it.
const cardQueueReads = new WeakMap<HostSession, Map<string, LinkState>>();
function readCardQueue(session: HostSession, link: LinkState, id: string) {
  if (session.state.get().queues[id]) return;
  let reads = cardQueueReads.get(session);
  if (!reads) cardQueueReads.set(session, reads = new Map());
  if (reads.get(id) === link) return;
  reads.set(id, link);
  void session.query({ kind: "queue", project_id: id }).then(({ queue }) => {
    if (session.link.get() !== link) return;
    session.state.set((s) => (s.queues[id]?.revision ?? -1) >= queue.revision
      ? s
      : { ...s, queues: { ...s.queues, [id]: queue } });
  }).catch(() => { /* Leave unknown; the card still opens Review. */ }).finally(() => {
    if (reads.get(id) === link) reads.delete(id);
  });
}

/** Put away by the computer before it ever started. */
const putAway = (t: Task) => t.state === "archived" && !t.current_run;

/** Mirrors the computer's proposals::succeeded: failed, stopped short, or put away is not. */
function succeeded(t: Task, runs: Record<string, Run>): boolean {
  if (t.state === "failed" || t.state === "interrupted") return false;
  if (t.state !== "archived") return true;
  const r = t.current_run ? runs[t.current_run] : undefined;
  return !r || (r.state !== "failed" && r.state !== "interrupted");
}

/** A fix the computer started as a plan, as it does any issue from outside
 * the project: said, since the card offered a fix. */
export function planned(task: Task): string | null {
  return task.mode === "plan" && task.github?.from_stranger && task.github.link.type === "issue"
    ? "Started as a plan, because the issue comes from outside the project."
    : null;
}

function Row({ step, brief, w, plan, local, lead, n, own, line, chip, chatProjectId, onChip, onStart, onReview, scheduledNumber }: {
  /** Its brief is read here without opening it. */
  step?: boolean;
  /** Among several, only its start, so all of them are seen at once. */
  brief: "open" | "short";
  w: Suggestion; plan: CardPlan; local: Local | null; lead: boolean;
  /** Its place in an ordered set, which starts as a whole. */
  n: number | null;
  /** Whether it has a Start of its own: alone, or in a set stopped by a step that didn't succeed. */
  own: boolean;
  /** Its line, or only what differs from what its set says once. */
  line: string | null;
  /** Whether it shows its own agent chip, rather than the set's. */
  chip: boolean;
  chatProjectId: string;
  onChip: () => void; onStart: () => void; onReview: () => void;
  scheduledNumber?: number;
}) {
  const startedId = local?.phase === "started" ? local.taskId : null;
  const startedTask = useHost((s) => (startedId ? s.tasks[startedId] : undefined));
  const [reading, setReading] = useState(false);
  const briefId = useId();
  const said = w.brief.trim();
  // Once the computer has the task, the row is that task, as Tasks lists it.
  if (startedTask) return <LiveRow task={startedTask} chatProjectId={chatProjectId} />;
  return (
    <div className={`work-card-item${step ? " work-card-item--step" : ""}${local ? ` is-${local.phase}` : ""}${chip ? "" : " work-card-item--setchip"}`}>
      <div className="work-card-item__text">
        <h4 className="work-card-item__title">{scheduledNumber !== undefined && <span className="work-card-item__number">{scheduledNumber}. </span>}{w.title}</h4>
        {scheduledNumber !== undefined && said && <Brief text={said} />}
        {step && scheduledNumber === undefined && said && said !== w.title.trim() && <Brief text={said} short={brief === "short"} />}
        {line && <p className="work-card-item__line">{line}</p>}
        {!plan.refused && plan.beyond.length > 0 && <p className="work-card__beyond">{`More than usual: ${new Intl.ListFormat("en", { type: "conjunction" }).format(plan.beyond)}.`}</p>}
        {!local && !plan.refused && plan.review && <p className="work-card-item__why">{plan.review}</p>}
        {/* The very words the task's agent gets, so nothing starts unseen. */}
        {!step && scheduledNumber === undefined && said && said !== w.title.trim() && <>
          <button type="button" className="work-card-item__more" aria-expanded={reading} aria-controls={briefId}
            aria-label={`What it will do: ${w.title}`} onClick={() => setReading((r) => !r)}>What it will do <ChevronDown aria-hidden /></button>
          <div id={briefId} className="work-card-item__brief" hidden={!reading}>{reading && <ExternalMarkdown text={said} />}</div>
        </>}
      </div>
      {local?.phase === "starting" && <StatusMark kind="starting" label="Starting" />}
      {local?.phase === "here" && <span className="work-card-item__line">Asked here</span>}
      {local?.phase === "started" && <StatusBadge label={plan.queued ? "In Next up" : "Started"} />}
      {!local && (plan.refused
        ? (n === null || own) && <Button size="sm" variant="secondary" onClick={onReview}>Open in Review</Button>
        : (chip || n === null || own) && <div className="work-card-item__go">
          {chip && <AgentChip label={plan.chip} lead="Agent for this task:" onClick={onChip} />}
          {/* A set's tasks start together, in order, from Start all. */}
          {(n === null || own) && <Button size="sm" variant={lead ? "primary" : "secondary"} icon={Play} onClick={onStart}>{plan.start ? "Start" : "Review"}</Button>}
        </div>)}
    </div>
  );
}

/** A started task on its card: its name and how it stands, updating in
 * place without a sound; tapping it opens the task, and Back comes here. */
function LiveRow({ task, chatProjectId }: { task: Task; chatProjectId: string }) {
  const open = useOpenTask();
  const live = useHost((s) => cardLive(s, task), shallowEqual);
  const online = useLink().state === "online";
  const destination = useHost((s) => task.project_id === chatProjectId ? null : s.projects[task.project_id]?.name);
  // Started on the project's go-ahead rather than a tap, it says so, and
  // Stop is on the task this opens. A fix started as a plan says why.
  const line = [destination ? `In ${destination}.` : null, planned(task), task.origin?.auto ? "Started without asking." : null].filter(Boolean).join(" ");
  const state = live.why ?? live.now;
  return (
    <button type="button" className="work-card-item work-card-item--live is-started" onClick={() => open(task)}>
      <span className="work-card-item__text">
        <span className="work-card-item__title">{task.title}</span>
        {line && <span className="work-card-item__line">{line}</span>}
        {state && <span className={`work-card-item__line${live.why || live.tone === "stop" || live.tone === "warn" ? " work-card-item__line--needs" : ""}`}>{state}</span>}
      </span>
      <span className="work-card-item__state">
        {!online && "Last reported "}
        {live.label === "Merged" || live.label === "Pull request open"
          ? <StatusMark kind={live.label === "Merged" ? "merged" : "open"} label={live.label} muted={!online} />
          : <StatusBadge label={live.label} tone={live.tone} muted={!online} />}
        {live.helpers && <StatusBadge label={live.helpers} muted={!online} />}
      </span>
      <ChevronRight className="work-card-item__chev" aria-hidden />
    </button>
  );
}
