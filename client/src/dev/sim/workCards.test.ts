// SPDX-License-Identifier: Apache-2.0
import { afterEach, expect, it } from "vitest";
import type { Command, ConversationAccess } from "../../protocol/types";
import { SimHost } from "./host";
import { ids } from "./scenario";

const hosts: SimHost[] = [];
afterEach(() => { for (const host of hosts.splice(0)) host.dispose(); });
const fixture = (cards = false) => { const host = new SimHost({ cards, pace: 0 }); hosts.push(host); return host; };
let seq = 0;
const send = (host: SimHost, body: Command, expected_revision: number | null = null) => host.command({
  command_id: `cards-${++seq}`, issued_at: Date.now(), expires_at: null, expected_revision, body,
});
const differs = "What would start differs from the suggestion you saw.";
const access: ConversationAccess = { read: [], write: [], whole_read: false, whole_write: false, internet: true, local_network: false };
const start = (host: SimHost, index: number, chat = ids.tCards, run = ids.rCards): Extract<Command, { command: "create_task" }> => {
  const suggestion = host.runs.find((r) => r.run_id === run)!.outcome!.report!.new_work[index]!;
  return { command: "create_task", project_id: ids.pTide, origin: { chat, run, index },
    kind: "coding", mode: suggestion.mode, title: suggestion.title, prompt: suggestion.brief, bundle: null,
    harness: "claude_code", model: null, effort: null, target_id: null, mission: null,
    placement: { mode: "queue", position: null, authorization: "ask_before_start" },
    ...(suggestion.mode === "ask" ? { access: { ...access, read: [ids.pTide] } } : {}),
    ...(suggestion.issue ? { github: { type: "issue", number: suggestion.issue } } : {}),
  };
};

it("only loads chat suggestions and the long model in the opt-in fixture", () => {
  const normal = fixture();
  const cards = fixture(true);
  expect(normal.tasks.some((t) => [ids.tCards, ids.tRepeatChat, ids.tRepeatTask].includes(t.task_id))).toBe(false);
  expect(cards.tasks.filter((t) => t.conversation).map((t) => t.task_id)).toEqual([ids.tRepeatChat, ids.tCards, ids.tOneCard, ids.tElsewhere, ids.tSet, ids.tRunAll, ids.tScheduleNew, ids.tScheduleChange]);
  expect(cards.tasks.find(t => t.task_id === ids.tRepeatTask)).toMatchObject({
    conversation: false, instructions_from_person: true, repeat_offer: { asked: [expect.any(Number), expect.any(Number), expect.any(Number)] },
  });
  expect(cards.host.capabilities.features).toContain("cross_project_work_cards_v1");
  expect(normal.host.capabilities.features).not.toContain("cross_project_work_cards_v1");
  expect(cards.runs.find((r) => r.run_id === ids.rCards)?.outcome?.report?.new_work).toHaveLength(3);
  expect(cards.runs.find((r) => r.run_id === ids.rOneCard)?.outcome?.report?.new_work).toHaveLength(1);
  expect(normal.harnesses.find((h) => h.kind === "codex")?.models).toHaveLength(2);
  expect(cards.harnesses.find((h) => h.kind === "codex")?.models).toHaveLength(3);
});

it("normalizes a project's chat default and rejects unknown projects", async () => {
  const host = fixture();
  expect((await send(host, { command: "set_chat_access_default", project_id: ids.pTide, access: { ...access, write: [ids.pNotes] } })).status).toBe("accepted");
  expect(host.projects.find((p) => p.project_id === ids.pTide)?.chat_access).toMatchObject({ read: [ids.pNotes], write: [ids.pNotes], internet: true });
  expect((await send(host, { command: "set_chat_access_default", project_id: ids.pTide, access: { ...access, read: ["missing"] } })).error?.code).toBe("invalid_request");
  expect((await send(host, { command: "set_chat_access_default", project_id: "missing", access: null })).error?.code).toBe("not_found");
  expect((await send(host, { command: "set_chat_access_default", project_id: ids.pTide, access: null })).status).toBe("accepted");
  expect(host.projects.find((p) => p.project_id === ids.pTide)?.chat_access).toBeUndefined();
});

it("binds cards to their chat and prevents duplicate or altered starts", async () => {
  const host = fixture(true);
  const ask = start(host, 0);
  expect((await send(host, { ...ask, access: undefined })).error?.message).toBe("What would start differs from the suggestion you saw.");
  expect((await send(host, { ...ask, prompt: "Different instructions" })).error?.code).toBe("invalid_request");
  expect((await send(host, { ...ask, origin: { ...ask.origin!, chat: ids.tHeaders } })).error?.code).toBe("invalid_request");
  expect((await send(host, { ...ask, origin: { ...ask.origin!, run: ids.rHeaders } })).error?.code).toBe("invalid_request");
  const first = await send(host, ask);
  expect(first.status).toBe("accepted");
  expect(host.tasks.find((t) => t.task_id === (first.result?.kind === "task_created" ? first.result.task_id : ""))?.origin).toEqual(ask.origin);
  expect((await send(host, ask)).error).toMatchObject({ code: "conflict", message: "This was already started.", detail: { task_id: (first.result as { task_id: string }).task_id } });
  const issue = start(host, 2);
  expect((await send(host, { ...issue, github: { type: "issue", number: 221 } })).error?.code).toBe("invalid_request");
  expect((await send(host, issue)).status).toBe("accepted");
  // As the computer's binding: a question never gets a pull request, an
  // issue only its own route, and a change may have its own pull request.
  const fresh = fixture(true);
  expect((await send(fresh, { ...start(fresh, 0), github: { type: "new_pr" } })).error?.message).toBe("What would start differs from the suggestion you saw.");
  expect((await send(fresh, { ...start(fresh, 2), github: { type: "new_pr" } })).error?.code).toBe("invalid_request");
  const one = fixture(true);
  const w = one.runs.find((r) => r.run_id === ids.rOneCard)!.outcome!.report!.new_work[0]!;
  expect(w.mode).toBe("work");
  expect((await send(one, { ...start(one, 0), origin: { chat: ids.tOneCard, run: ids.rOneCard, index: 0 }, mode: w.mode, title: w.title, prompt: w.brief, access: undefined, github: { type: "new_pr" } })).status).toBe("accepted");
});

it.each([" FIELD-NOTES ", "/home/sam/Projects/field-notes/"])("starts work in the named project, not the chat or a different project (%s)", async (changes) => {
  const host = fixture(true);
  const suggestion = host.runs.find((r) => r.run_id === ids.rCards)!.outcome!.report!.new_work[0]!;
  suggestion.needs = { ...suggestion.needs!, changes, read: ["garden-planner", "/home/sam/Projects/garden-planner"] };
  const ask = start(host, 0);
  const exact = { ...ask, project_id: ids.pNotes, access: { ...access, read: [ids.pGarden, ids.pNotes, ids.pGarden] } };
  expect((await send(host, ask)).error?.message).toBe(differs);
  expect((await send(host, { ...exact, project_id: ids.pGarden })).error?.message).toBe(differs);
  expect((await send(host, { ...exact, access: { ...access, read: [ids.pNotes] } })).error?.message).toBe(differs);
  expect((await send(host, { ...exact, access: { ...exact.access, write: [ids.pGarden] } })).error?.message).toBe(differs);
  expect((await send(host, { ...exact, origin: { ...exact.origin!, auto: true } })).error?.code).toBe("permission_denied");
  const accepted = await send(host, exact);
  expect(accepted.status).toBe("accepted");
  expect(host.tasks.find((t) => t.task_id === made(accepted))).toMatchObject({ project_id: ids.pNotes, origin: ask.origin });
  expect(host.talk.queue(ids.pNotes).items).toContainEqual(expect.objectContaining({ task_id: made(accepted) }));
});

it("seeds a plan from a Tide chat that starts only in field-notes", async () => {
  const host = fixture(true);
  const plan = start(host, 0, ids.tElsewhere, ids.rElsewhere);
  expect(plan.mode).toBe("plan");
  expect(host.runs.find((r) => r.run_id === ids.rElsewhere)!.outcome!.report!.new_work[0]!.needs?.changes).toBe("field-notes");
  expect((await send(host, plan)).error?.message).toBe(differs);
  const accepted = await send(host, { ...plan, project_id: ids.pNotes });
  expect(accepted.status).toBe("accepted");
  expect(host.tasks.find((t) => t.task_id === made(accepted))).toMatchObject({ project_id: ids.pNotes, mode: "plan" });
});

it("refuses missing, one-off, and ambiguous targets on direct Start", async () => {
  const host = fixture(true);
  const w = host.runs.find((r) => r.run_id === ids.rCards)!.outcome!.report!.new_work[0]!;
  const ask = start(host, 0);
  for (const changes of ["missing", "Garden zine"]) {
    w.needs = { ...w.needs!, changes };
    expect((await send(host, { ...ask, project_id: ids.pNotes })).error?.message).toBe(differs);
  }
  w.needs = { ...w.needs!, changes: "/home/sam/Projects/field-notes" };
  host.projects.find((p) => p.project_id === ids.pGarden)!.name = "/home/sam/Projects/field-notes";
  expect((await send(host, { ...ask, project_id: ids.pNotes })).error?.message).toBe(differs);
  // Review still permits choosing a known project when the suggestion is ambiguous.
  expect((await send(host, { ...ask, project_id: ids.pNotes, origin: { ...ask.origin!, reviewed: true } })).status).toBe("accepted");
});

const notes = (host: SimHost, taskId: string) => host.journal.flatMap(({ event }) =>
  event.type === "timeline_appended" && event.task_id === taskId && event.item.item.kind === "note" ? [event.item.item.text] : []);
const made = (r: Awaited<ReturnType<typeof send>>) => (r.result as { task_id: string }).task_id;

it("tells the chat in one plain line when work from its card ends, as the computer does", async () => {
  const host = fixture(true);
  const earlier = notes(host, ids.tCards).length;
  const ask = start(host, 0);
  const id = made(await send(host, { ...ask, placement: { mode: "start_now" } }));
  const run = () => host.runs.find((r) => r.task_id === id)!;
  for (let i = 0; i < 200 && !["completed", "failed", "interrupted"].includes(run()?.state ?? ""); i++) await new Promise((r) => setTimeout(r, 5));
  expect(run().state).toBe("completed");
  expect(notes(host, ids.tCards).slice(earlier)).toEqual([`“${ask.title}” finished.`]);
});

it("keeps a card's go-ahead in a paused Next up without resuming it, and starts it once the person does", async () => {
  const host = fixture(true);
  const paused = await host.command({ command_id: `cards-${++seq}`, issued_at: Date.now(), expires_at: null,
    expected_revision: host.talk.queue(ids.pTide).revision, body: { command: "queue_pause", project_id: ids.pTide } });
  expect(paused.error ?? null).toBeNull();
  const ask = start(host, 0);
  const id = made(await send(host, { ...ask, placement: { mode: "queue", position: null, authorization: "auto_start" } }));
  const item = () => host.talk.queue(ids.pTide).items.find((i) => i.task_id === id)!;
  expect(host.talk.queue(ids.pTide).paused).toBe(true);
  expect(item()).toMatchObject({ authorization: "auto_start" });
  expect(item().state.state).not.toBe("started");
  const resumed = await host.command({ command_id: `cards-${++seq}`, issued_at: Date.now(), expires_at: null,
    expected_revision: host.talk.queue(ids.pTide).revision, body: { command: "queue_resume", project_id: ids.pTide } });
  expect(resumed.error ?? null).toBeNull();
  expect(item()).toMatchObject({ authorization: "auto_start" });
  expect(host.host.capabilities.features).toContain("chat_start_waits_v1");
});

it("keeps the chat a task is turned from, and refuses one that isn't a live chat in its project", async () => {
  const host = fixture(true);
  const body: Extract<Command, { command: "create_task" }> = { command: "create_task", project_id: ids.pTide, from_chat: ids.tCards,
    kind: "coding", mode: "work", title: "Carry it on", prompt: "Carry on from the chat.", bundle: null,
    harness: "claude_code", model: null, effort: null, target_id: null, mission: null, browser: false,
    placement: { mode: "queue", position: null, authorization: "ask_before_start" } };
  expect((await send(host, { ...body, from_chat: ids.tHeaders })).error?.message).toBe("This is not a conversation.");
  expect((await send(host, { ...body, project_id: ids.pNotes })).error?.code).toBe("invalid_request");
  expect((await send(host, { ...body, origin: start(host, 0).origin })).error?.code).toBe("invalid_request");
  const id = made(await send(host, body));
  expect(host.tasks.find((t) => t.task_id === id)?.from_chat).toBe(ids.tCards);
  expect(host.tasks.find((t) => t.task_id === ids.tCards)).toMatchObject({ conversation: true });
  expect(host.host.capabilities.features).toContain("chat_hears_back_v1");
});

it("keeps a card started from Review as that card's task, and refuses any card from an archived chat, as the computer does", async () => {
  const host = fixture(true);
  const ask = start(host, 0);
  const reviewed = { ...ask, origin: { ...ask.origin!, reviewed: true }, prompt: "Changed in Review", access: undefined };
  const id = made(await send(host, reviewed));
  expect(host.tasks.find((t) => t.task_id === id)?.origin).toEqual(reviewed.origin);
  expect((await send(host, ask)).error).toMatchObject({ code: "conflict", message: "This was already started." });
  // A fix never decides by itself to merge.
  const fix = start(host, 2);
  expect((await send(host, { ...fix, github: { type: "issue", number: 219, when_green: "merge" } })).error?.code).toBe("invalid_request");
  host.tasks.find((t) => t.task_id === ids.tCards)!.state = "archived";
  expect((await send(host, fix)).error?.message).toBe("This chat is archived. Bring it back first, or start the work from Tasks.");
  expect(host.host.capabilities.features).toContain("chat_work_reviewed_v1");
});

it("starts an ordered set in its order, each waiting in Next up for the one before", async () => {
  const host = fixture(true);
  const step = (i: number) => start(host, i, ids.tSet, ids.rSet);
  // Not before the one it follows.
  expect((await send(host, step(1))).error).toMatchObject({ code: "conflict", message: "This follows “Add the new settings store”. Start that first." });
  const made: string[] = [];
  for (const i of [0, 1, 2, 3]) {
    const r = await send(host, step(i));
    expect(r.status, `step ${i}`).toBe("accepted");
    made.push((r.result as { task_id: string }).task_id);
  }
  const items = host.talk.queue(ids.pTide).items;
  const item = (task: string) => items.find((i) => i.task_id === task)!;
  for (const i of [1, 2, 3]) expect(item(made[i]!).depends_on).toEqual([item(made[i - 1]!).item_id]);
  expect(item(made[0]!).depends_on).toEqual([]);
});

/** The first two steps of a set go to separate, initially paused queues. */
function crossProjectSet(host: SimHost) {
  const work = host.runs.find((r) => r.run_id === ids.rSet)!.outcome!.report!.new_work;
  const projectIds = [ids.pNotes, ids.pGarden];
  for (const [i, id] of projectIds.entries()) {
    work[i]!.needs = { changes: host.projects.find((p) => p.project_id === id)!.name, read: [], internet: false, local_network: false, whole_computer: false, desktop: false };
  }
  return (i: number): Extract<Command, { command: "create_task" }> => ({ ...start(host, i, ids.tSet, ids.rSet), project_id: projectIds[i]! });
}

it.each(["completed", "interrupted"] as const)("keeps a step in another project's queue until its predecessor is %s", async (end) => {
  const host = fixture(true);
  const step = crossProjectSet(host);
  const first = await send(host, step(0));
  expect(first.result?.kind).toBe("task_created");
  const firstId = made(first);
  const parent = host.talk.queue(ids.pNotes).items.find((i) => i.task_id === firstId)!;
  expect((await send(host, { ...step(1), placement: { mode: "start_now" } })).error?.code).toBe("conflict");
  // Resume only the successor's queue. It can take go-ahead now but still
  // can't start while the first step is held in its own paused queue.
  expect((await send(host, { command: "queue_resume", project_id: ids.pGarden }, host.talk.queue(ids.pGarden).revision)).status).toBe("accepted");
  const second = await send(host, { ...step(1), placement: { mode: "queue", position: null, authorization: "auto_start" } });
  expect(second.result?.kind).toBe("task_created");
  const secondId = made(second);
  const item = () => host.talk.queue(ids.pGarden).items.find((i) => i.task_id === secondId)!;
  expect(item()).toMatchObject({ depends_on: [parent.item_id], state: { state: "blocked", reason: "Waiting for a prerequisite" } });
  const previous = host.tasks.find((t) => t.task_id === firstId)!;
  expect((await send(host, { command: "queue_start", item_id: parent.item_id, task_revision: previous.revision }, host.talk.queue(ids.pNotes).revision)).status).toBe("accepted");
  expect(item().state.state).toBe("blocked");
  if (end === "interrupted") expect((await send(host, { command: "stop_task", task_id: firstId })).status).toBe("accepted");
  const firstState = () => host.tasks.find((t) => t.task_id === firstId)?.state;
  for (let i = 0; i < 200 && firstState() !== end; i++) await new Promise((r) => setTimeout(r, 5));
  expect(firstState()).toBe(end);
  expect(item().state).toMatchObject(end === "completed"
    ? { state: "started" }
    : { state: "blocked", reason: "A prerequisite did not succeed" });
});

it("withdraws a foreign successor's go-ahead if its predecessor is removed", async () => {
  const host = fixture(true);
  const step = crossProjectSet(host);
  const first = made(await send(host, step(0)));
  const parent = host.talk.queue(ids.pNotes).items.find((i) => i.task_id === first)!;
  expect((await send(host, { command: "queue_resume", project_id: ids.pGarden }, host.talk.queue(ids.pGarden).revision)).status).toBe("accepted");
  const second = made(await send(host, { ...step(1), placement: { mode: "queue", position: null, authorization: "auto_start" } }));
  expect((await send(host, { command: "queue_remove", item_id: parent.item_id }, host.talk.queue(ids.pNotes).revision)).status).toBe("accepted");
  expect(host.talk.queue(ids.pGarden).items.find((i) => i.task_id === second)).toMatchObject({
    authorization: "ask_before_start", state: { state: "blocked", reason: "A prerequisite was removed" },
  });
});

it("won't start a set's task now while the one before is still going", async () => {
  const host = fixture(true);
  const step = (i: number) => start(host, i, ids.tSet, ids.rSet);
  // Waiting in Next up for the person is still going.
  expect((await send(host, step(0))).status).toBe("accepted");
  expect((await send(host, { ...step(1), placement: { mode: "start_now" } })).error).toMatchObject({
    code: "conflict", message: "This follows “Add the new settings store”, which hasn't finished. Put it in Next up to start after it." });
});

it("starts no task from a card for fixing every issue, even from Review", async () => {
  const host = fixture(true);
  const every = start(host, 0, ids.tRunAll, ids.rRunAll);
  for (const reviewed of [false, true])
    expect((await send(host, { ...every, origin: { ...every.origin!, reviewed } })).error?.message).toBe("What would start differs from the suggestion you saw.");
});
