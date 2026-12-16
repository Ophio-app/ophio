// SPDX-License-Identifier: Apache-2.0
import { StrictMode } from "react";
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { AppProvider, type App } from "../../app/context";
import { UiStore } from "../../app/ui";
import { createSimPlatform } from "../../dev/sim/platform";
import { ids } from "../../dev/sim/scenario";
import { CommandError, HostSession, OutcomeUnknownError } from "../../host/session";
import { RouteProvider } from "../../shell/Screen";
import type { HostState } from "../../state/projection";
import ComputerReview from "./ComputerReviewScreen";
import ComputerUse from "./ComputerUse";
import { goalKey } from "./computerReview";
import SafetyStrip from "./SafetyStrip";
import type { Picture } from "./useMedia";

// The browser exercises the real picture. Here its clock and geometry can
// change between a render and the person's tap, without a host notification.
const picture = { current: {} as Picture };
vi.mock("./useMedia", () => ({
  useMedia: () => ({ picture: picture.current, latest: picture, canvas: { current: null }, retry: vi.fn() }),
}));
let app: App;
const watch = { screen: "computer_use", taskId: ids.tDash } as const;
const goal = { screen: "computer_use_review", projectId: ids.pNotes } as const;
const advance = async (ms: number) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });
const button = (name: string | RegExp) => screen.getByRole<HTMLButtonElement>("button", { name });
const field = () => screen.getByRole<HTMLTextAreaElement>("textbox", { name: "Correction for the agent" });
const type = (value: string) => fireEvent.change(field(), { target: { value } });
const send = () => button("Send correction");
const editState = (update: (s: HostState) => Partial<HostState>) => act(() => {
  app.session.state.set(s => ({ ...s, ...update(s) }));
});

beforeEach(async () => {
  vi.useFakeTimers();
  localStorage.clear();
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null);
  const platform = createSimPlatform();
  const profile = (await platform.profiles())[0]!;
  const session = new HostSession(profile.profileId, platform.control(profile.profileId));
  app = { platform, profile, session, ui: new UiStore(profile.profileId), profiles: [profile],
    switchTo: vi.fn(), pairAnother: vi.fn(), rename: vi.fn(), forget: vi.fn() };
  session.start();
  await advance(900);
  picture.current = { at: Date.now(), connected: true, error: null,
    revision: session.state.get().targets.find(t => t.target_id === ids.tgDp1)!.geometry.revision };
});
afterEach(async () => {
  cleanup();
  await advance(0);
  app.session.stop();
  window.__sim?.host.dispose();
  vi.clearAllTimers();
  vi.useRealTimers();
  vi.restoreAllMocks();
});

async function open(route: typeof watch | typeof goal = watch) {
  app.ui.selectTab("control");
  app.ui.push(route);
  const tree = render(<StrictMode><AppProvider app={app}>
    <RouteProvider value={{ route, tab: "control", depth: 1, active: true }}>
      {route.screen === "computer_use" ? <><ComputerUse route={route} /><SafetyStrip /></> : <ComputerReview route={route} />}
    </RouteProvider>
  </AppProvider></StrictMode>);
  await advance(250);
  return tree;
}

it("doesn't offer steering on older computers that might carry corrections into another turn", async () => {
  editState(s => ({ capabilities: { ...s.capabilities!, features: s.capabilities!.features.filter(f => f !== "computer_correction_v1") } }));
  await open();
  expect(screen.queryByRole("button", { name: "Send correction" })).toBeNull();
  expect(screen.getByText(/Update the computer to correct the agent/)).toBeTruthy();
  expect(button("Take over").disabled).toBe(false);
  expect(button(/^Stop ·/).disabled).toBe(false);
});

it("reports only screenshots shared with this run on this display", async () => {
  await open();
  expect(screen.getByText("6 screenshots shared in this run.")).toBeTruthy();
  const display = app.session.state.get().control[ids.tgDp1]!;
  const pictures = display.model_observation!;
  for (const change of [{ run_id: "other-run" }, { target_id: ids.tgHdmi }]) {
    editState(s => ({ control: { ...s.control, [ids.tgDp1]: { ...display, model_observation: { ...pictures, ...change } } } }));
    expect(screen.queryByText(/shared in this run/)).toBeNull();
  }
  editState(s => ({ control: { ...s.control, [ids.tgDp1]: { ...display,
    model_observation: { ...pictures, state: "withdrawn", delivered_count: 1 } } } }));
  expect(screen.getByText("1 screenshot shared in this run.")).toBeTruthy();
  expect(screen.getByText(/New pictures to the agent have stopped/)).toBeTruthy();
});

it("only explicit Send steers the pictured running task, once, at its reviewed revision", async () => {
  const command = vi.spyOn(app.session, "command");
  await open();
  const before = app.session.state.get().tasks[ids.tDash]!;
  type("  ");
  expect(send().disabled).toBe(true);
  type("  Use last hour\nnot last day.  ");
  fireEvent.keyDown(field(), { key: "Enter" });
  fireEvent.keyDown(field(), { key: "Enter", isComposing: true });
  expect(command).not.toHaveBeenCalled();
  expect(button("Take over").disabled).toBe(false);
  expect(button(/^Stop ·/).disabled).toBe(false);
  fireEvent.click(send());
  fireEvent.click(send());
  expect(send().disabled).toBe(true);
  expect(screen.getByText("Sending correction…")).toBeTruthy();
  await advance(600);
  expect(command).toHaveBeenCalledTimes(1);
  expect(command).toHaveBeenCalledWith({ command: "send_message", delivery: "steer", task_id: ids.tDash,
    text: "Use last hour\nnot last day.", bundle: null }, expect.objectContaining({ expectedRevision: before.revision }));
  expect(screen.getByText("Correction sent to the computer.")).toBeTruthy();
  expect(field().value).toBe("");
  expect(app.ui.get().stacks.control.at(-1)).toEqual(watch);
  expect(app.session.state.get().tasks[ids.tDash]!.current_run).toBe(before.current_run);
  expect(window.__sim!.control.inputs()).toHaveLength(0);
});

it("dictates locally without saved audio; only finished, edited words are eligible for Send", async () => {
  const command = vi.spyOn(app.session, "command");
  await open();
  const channel = app.platform.speech(app.profile.profileId);
  const frames = vi.spyOn(channel, "send");
  const speech = vi.spyOn(app.platform, "speech").mockReturnValue(channel);
  type("Wait.");
  fireEvent.click(button("Dictate correction"));
  expect(speech).not.toHaveBeenCalled();
  fireEvent.click(button("Record"));
  await advance(850);
  expect(frames).toHaveBeenCalledWith(expect.objectContaining({ type: "start", keep_audio: false }));
  expect(field().value).toMatch(/^Wait\. Give these/);
  expect(send().disabled).toBe(true);
  expect(button("Take over").disabled).toBe(false);
  expect(button(/^Stop ·/).disabled).toBe(false);
  fireEvent.click(button("Done"));
  await advance(400);
  expect(send().disabled).toBe(true);
  await advance(1200);
  expect(field().value).toBe("Wait. Give the heading and cards more breathing room.");
  expect(command).not.toHaveBeenCalled();
  type("Wait. Just the heading.");
  fireEvent.click(send());
  expect(command).toHaveBeenCalledTimes(1);
  expect(command.mock.calls[0]![0]).toMatchObject({ command: "send_message", delivery: "steer", text: "Wait. Just the heading." });
});

it("does not start a goal or persist partial words, even with a valid target and existing goal", async () => {
  const command = vi.spyOn(app.session, "command");
  await open(goal);
  fireEvent.click(button(/HDMI-A-1/));
  const area = screen.getByRole<HTMLTextAreaElement>("textbox", { name: "Goal" });
  fireEvent.change(area, { target: { value: "Review." } });
  fireEvent.click(button("Dictate goal"));
  fireEvent.click(button("Record"));
  await advance(800);
  const start = button("Start computer use");
  expect(start.disabled).toBe(true);
  expect(JSON.parse(localStorage.getItem(goalKey(app.profile.profileId, ids.pNotes))!).goal).toBe("Review.");
  fireEvent.click(button("Done"));
  await advance(1700);
  expect(area.value).toBe("Review. Give the heading and cards more breathing room.");
  expect(start.disabled).toBe(false);
  expect(command).not.toHaveBeenCalled();
  fireEvent.change(area, { target: { value: "Review just the heading." } });
  fireEvent.click(start);
  expect(command.mock.calls[0]![0]).toMatchObject({ command: "create_task", kind: "computer_use", prompt: "Review just the heading." });
});

it("keeps typing available when microphone access is refused", async () => {
  app.platform.requestSpeechMicrophone = async () => false;
  const speech = vi.spyOn(app.platform, "speech");
  await open();
  fireEvent.click(button("Dictate correction"));
  fireEvent.click(button("Record"));
  await advance(0);
  expect(screen.getByText(/Microphone access is off/)).toBeTruthy();
  expect(speech).not.toHaveBeenCalled();
  type("Use the last hour");
  expect(send().disabled).toBe(false);
});

it("ignores a late microphone grant after the agent loses control", async () => {
  let allow!: (granted: boolean) => void;
  app.platform.requestSpeechMicrophone = () => new Promise(resolve => { allow = resolve; });
  const speech = vi.spyOn(app.platform, "speech");
  await open();
  type("Existing");
  fireEvent.click(button("Dictate correction"));
  fireEvent.click(button("Record"));
  fireEvent.click(button(/^Pause/));
  await act(async () => allow(true));
  expect(speech).not.toHaveBeenCalled();
  expect(send().disabled).toBe(true);
  expect(field().value).toBe("Existing");
});

it.each(["cancel", "hidden", "unmount"])("discards speech without changing the typed draft on %s", async action => {
  const tree = await open();
  const speech = vi.spyOn(app.platform, "speech");
  type("Existing");
  fireEvent.click(button("Dictate correction"));
  fireEvent.click(button("Record"));
  await advance(850);
  expect(field().value).toContain("Give these");
  const link = speech.mock.results[0]!.value;
  const sendFrame = vi.spyOn(link, "send");
  const command = vi.spyOn(app.session, "command");
  if (action === "cancel") fireEvent.click(button("Cancel dictation"));
  if (action === "unmount") tree.unmount();
  if (action === "hidden") {
    vi.spyOn(document, "hidden", "get").mockReturnValue(true);
    fireEvent(document, new Event("visibilitychange"));
  }
  await advance(900);
  expect(sendFrame).toHaveBeenCalledWith({ type: "cancel" });
  expect(command.mock.calls.some(([c]) => c.command === "send_message")).toBe(false);
  if (action !== "unmount") expect(field().value).toBe("Existing");
});

it("keeps typing available when local speech is not ready", async () => {
  await open();
  const speech = vi.spyOn(app.platform, "speech");
  editState(s => ({ capabilities: { ...s.capabilities!, speech: { state: "unsupported", reason: "Not here" } } }));
  fireEvent.click(button("Dictate correction"));
  expect(screen.getByText(/Local speech isn’t ready/)).toBeTruthy();
  expect(speech).not.toHaveBeenCalled();
  type("This one instead");
  expect(send().disabled).toBe(false);
});

it("cancels on a private step, clearing the old draft and any partial words", async () => {
  const command = vi.spyOn(app.session, "command");
  const speech = vi.spyOn(app.platform, "speech");
  await open();
  type("Existing");
  fireEvent.click(button("Dictate correction"));
  fireEvent.click(button("Record"));
  await advance(800);
  const cancel = vi.spyOn(speech.mock.results[0]!.value, "send");
  fireEvent.click(button("Start private step"));
  expect(cancel).toHaveBeenCalledWith({ type: "cancel" });
  await advance(550);
  expect(screen.queryByRole("textbox")).toBeNull();
  expect(command.mock.calls.map(([c]) => c.command)).toEqual(["start_private_step"]);
});

it.each(["stale", "geometry", "disconnected"])("rejects a %s frame even if the last render said Live", async kind => {
  const command = vi.spyOn(app.session, "command");
  await open();
  type("The right panel");
  const button = send();
  expect(button.disabled).toBe(false);
  if (kind === "stale") picture.current.at = Date.now() - 4_000;
  else if (kind === "geometry") picture.current.revision = 999;
  else picture.current.connected = false;
  fireEvent.click(button);
  expect(command).not.toHaveBeenCalled();
  expect(field().value).toBe("The right panel");
  expect(send().disabled).toBe(true);
});

it.each(["approval", "lease", "observation", "withdrawn", "boot", "unavailable", "finished", "unrelated"])(
  "blocks a typed correction on %s without switching delivery", async kind => {
    const command = vi.spyOn(app.session, "command");
    await open();
    type("The right panel");
    editState(s => {
      const v = s.control[ids.tgDp1]!, r = s.runs[ids.rDash]!;
      if (kind === "boot") return { bootEpoch: "new-boot" };
      if (kind === "unavailable") return { targets: [] };
      if (kind === "approval" || kind === "finished" || kind === "unrelated") return { runs: { ...s.runs, [ids.rDash]: {
        ...r, state: kind === "approval" ? "awaiting_approval" : kind === "finished" ? "completed" : "working",
        task_id: kind === "unrelated" ? "other" : ids.tDash,
      } } };
      return { control: { ...s.control, [ids.tgDp1]: { ...v,
        lease: kind === "lease" ? { ...v.lease!, owner: { kind: "agent", run_id: "other" } } : v.lease,
        model_observation: { ...v.model_observation!, state: kind === "withdrawn" ? "withdrawn" : "allowed",
          run_id: kind === "observation" ? "other" : ids.rDash },
      } } };
    });
    expect(send().disabled).toBe(true);
    fireEvent.click(send());
    expect(command).not.toHaveBeenCalled();
  },
);

it("does not hand a draft to another run, even on the same display", async () => {
  await open();
  type("For the first run");
  editState(s => {
    const v = s.control[ids.tgDp1]!;
    return {
      tasks: { ...s.tasks, [ids.tDash]: { ...s.tasks[ids.tDash]!, current_run: "next" } },
      runs: { ...s.runs, next: { ...s.runs[ids.rDash]!, run_id: "next" } },
      control: { ...s.control, [ids.tgDp1]: { ...v, lease: { ...v.lease!, owner: { kind: "agent", run_id: "next" } },
        model_observation: { ...v.model_observation!, run_id: "next" } } },
    };
  });
  expect(field().value).toBe("");
  expect(send().disabled).toBe(true);
});

it("honors the agent's reported capability and never offers another delivery or assumes a provider", async () => {
  await open();
  editState(s => ({ harnesses: s.harnesses.map(h => h.kind !== s.runs[ids.rDash]!.harness ? h : {
    ...h, capabilities: { ...h.capabilities, steer_running: { state: "unsupported", reason: "No steering" } },
  }) }));
  expect(screen.getByText(/Pause or take over instead/)).toBeTruthy();
  expect(screen.queryByRole("textbox")).toBeNull();
  expect(button("Take over").disabled).toBe(false);
  editState(s => ({ tasks: { ...s.tasks, [ids.tDash]: { ...s.tasks[ids.tDash]!, harness: "codex" } },
    runs: { ...s.runs, [ids.rDash]: { ...s.runs[ids.rDash]!, harness: "codex" } },
    harnesses: s.harnesses.map(h => h.kind !== "codex" ? h : {
      ...h, capabilities: { ...h.capabilities, steer_running: { state: "available" } },
    }),
  }));
  type("For this agent");
  expect(send().disabled).toBe(false);
});

it.each(["view", "control_input", "computer_use", "tasks"])("withdraws corrections on loss of the %s grant", async grant => {
  await open();
  type("Private");
  editState(s => ({ grants: { ...s.grants!, [grant]: false } }));
  expect(screen.queryByRole("textbox")).toBeNull();
  expect(screen.queryByRole("button", { name: "Dictate correction" })).toBeNull();
});

it("keeps a refused correction editable and does not send it again on reconnect", async () => {
  await open();
  const command = vi.spyOn(app.session, "command").mockRejectedValueOnce(new CommandError({ code: "stale_revision", message: "changed" }, null));
  type("Keep this");
  fireEvent.click(send());
  await advance(0);
  expect(screen.getByText(/Review the current version first/)).toBeTruthy();
  expect(field().value).toBe("Keep this");
  act(() => window.__sim!.offline());
  expect(send().disabled).toBe(true);
  act(() => window.__sim!.online());
  await advance(600);
  expect(command).toHaveBeenCalledTimes(1);
});

it.each([/^Stop ·/, /^Stop pictures/, /^Pause/])("blocks corrections immediately during %s", async action => {
  await open();
  const command = vi.spyOn(app.session, "command");
  type("Keep me");
  fireEvent.click(button(action));
  expect(send().disabled).toBe(true);
  fireEvent.click(send());
  expect(command.mock.calls.some(([c]) => c.command === "send_message")).toBe(false);
});

it("hides the draft on desktop lock", async () => {
  await open();
  type("Private");
  editState(s => ({ control: { ...s.control, [ids.tgDp1]: { ...s.control[ids.tgDp1]!, desktop_lock: "locked" } } }));
  expect(screen.queryByRole("textbox", { name: "Correction for the agent" })).toBeNull();
});

it.each(["observed", "failed"] as const)("only reconciles a lost reply from a matching %s result", async stage => {
  await open();
  const command = vi.spyOn(app.session, "command").mockRejectedValueOnce(new OutcomeUnknownError("lost"));
  type("Check what happened");
  fireEvent.click(send());
  await advance(0);
  const id = command.mock.calls[0]![1]!.commandId!;
  const receipt = { command_id: id, status: "accepted", seq: null, result: null, error: null } as const;
  const query = vi.spyOn(app.session, "query");
  query.mockResolvedValueOnce({ kind: "command_status", receipt: { ...receipt, command_id: "different" }, stage: "observed" });
  fireEvent.click(button("Check"));
  await advance(0);
  expect(field().readOnly).toBe(true);
  expect(field().value).toBe("Check what happened");
  query.mockResolvedValueOnce({ kind: "command_status", receipt, stage: "uncertain",
    error: { code: "native_failure", message: "Could not confirm." } });
  fireEvent.click(button("Check"));
  await advance(0);
  expect(field().readOnly).toBe(true);
  query.mockResolvedValueOnce({ kind: "command_status", receipt, stage,
    error: stage === "failed" ? { code: "native_failure", message: "Agent unable to steer." } : undefined });
  fireEvent.click(button("Check"));
  await advance(0);
  expect(command).toHaveBeenCalledTimes(1);
  expect(screen.getByText(stage === "observed" ? "Correction sent to the computer." : "Agent unable to steer.")).toBeTruthy();
  expect(field().value).toBe(stage === "observed" ? "" : "Check what happened");
  expect(field().readOnly).toBe(false);
});

it("checking an unknown result reads the same request and never repeats it", async () => {
  await open();
  const command = vi.spyOn(app.session, "command").mockRejectedValueOnce(new OutcomeUnknownError("lost"));
  type("Maybe received");
  fireEvent.click(send());
  await advance(0);
  expect(screen.getByText(/No confirmation yet/)).toBeTruthy();
  expect(field().readOnly).toBe(true);
  expect(screen.queryByRole("button", { name: "Send correction" })).toBeNull();
  const query = vi.spyOn(app.session, "query");
  fireEvent.click(button("Check"));
  await advance(200);
  expect(query).toHaveBeenCalledWith({ kind: "command_status", command_id: command.mock.calls[0]![1]!.commandId });
  expect(field().value).toBe("Maybe received");
  expect(command).toHaveBeenCalledTimes(1);
  query.mockRejectedValueOnce(new CommandError({ code: "not_found", message: "Unknown query" }, null));
  fireEvent.click(button("Check"));
  await advance(0);
  expect(field().readOnly).toBe(true);
  expect(screen.getByText(/No confirmation yet/)).toBeTruthy();
  expect(screen.queryByRole("button", { name: "Send correction" })).toBeNull();
});
