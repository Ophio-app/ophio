// SPDX-License-Identifier: Apache-2.0
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { capabilities, harnesses } from "../../dev/sim/scenario";
import { Toasts } from "../../design/Toast";
import { CHAT_REPORTS_FEATURE } from "../../host/requestPolicy";
import type { AgentPreferences as Preferences, Command } from "../../protocol/types";
import type { HostState } from "../../state/projection";
import { emptyHostState } from "../../state/projection";
import { AGENT_PREFERENCES_FEATURE, AgentPreferences, REPEAT_OFFERS_FEATURE } from "./AgentPreferences";

let kept: Preferences;
let state: HostState;
let linkState: "online" | "offline";
const query = vi.fn(async () => ({ kind: "agent_preferences", view: { ...kept } }));
const command = vi.fn(async (c: Extract<Command, { command: "set_agent_preferences" | "set_repeat_offers" | "set_chat_reports" }>, o: { expectedRevision: number }) => {
  if (o.expectedRevision !== kept.revision) throw new Error("stale");
  const change = c.command === "set_agent_preferences" ? { questions: c.questions }
    : c.command === "set_repeat_offers" ? { repeat_offers: c.on } : { chat_reports: c.on };
  kept = { ...kept, ...change, revision: kept.revision + 1 };
  return { status: "accepted" };
});
const session = { query, command };
vi.mock("../../app/context", () => ({
  useApp: () => ({ session, profile: { name: "Test computer" } }),
  useHost: <T,>(select: (s: HostState) => T) => select(state),
  useLink: () => ({ state: linkState }),
  describeError: (e: { message?: string }) => e.message ?? "Request failed",
}));
const grants = { view: true, tasks: true, admin: true, control_input: false, terminal: false, approvals: true, computer_use: false, library_read: true, library_write: false, transfers: false, accounts: false };
beforeEach(() => {
  kept = { questions: true, revision: 0 };
  linkState = "online";
  state = { ...emptyHostState, capabilities: capabilities(), harnesses, grants };
  query.mockClear(); command.mockClear();
});
afterEach(cleanup);

const repeatName = "Offer to schedule what I ask for regularly";
const repeatToggle = () => screen.getByRole<HTMLInputElement>("checkbox", { name: repeatName });
function supportRepeat() { state.capabilities!.features.push(REPEAT_OFFERS_FEATURE); }
const chatReportsName = "Report back in Chat when work finishes";
const chatReportsToggle = () => screen.getByRole<HTMLInputElement>("checkbox", { name: chatReportsName });
function supportChatReports() { state.capabilities!.features.push(CHAT_REPORTS_FEATURE); }

const toggle = () => screen.getByRole("checkbox", { name: "Agents can ask me questions" }) as HTMLInputElement;

it("turns questions off and on, with the revision it was shown", async () => {
  render(<AgentPreferences />);
  await waitFor(() => expect(toggle().disabled).toBe(false));
  expect(toggle().checked).toBe(true);
  expect(screen.queryByRole("checkbox", { name: repeatName })).toBeNull();
  expect(screen.queryByRole("checkbox", { name: chatReportsName })).toBeNull();
  fireEvent.click(toggle());
  await waitFor(() => expect(toggle().checked).toBe(false));
  expect(command).toHaveBeenLastCalledWith({ command: "set_agent_preferences", questions: false }, expect.objectContaining({ expectedRevision: 0 }));
  expect(screen.getByText(/make the best choice they can and say what they chose/)).toBeTruthy();
  fireEvent.click(toggle());
  await waitFor(() => expect(command).toHaveBeenLastCalledWith({ command: "set_agent_preferences", questions: true }, expect.objectContaining({ expectedRevision: 1 })));
  expect(toggle().checked).toBe(true);
});

it("shows the choice on the tap and stays usable while the computer answers; a refusal puts it back", async () => {
  render(<><AgentPreferences /><Toasts /></>);
  await waitFor(() => expect(toggle().disabled).toBe(false));
  let refuse!: (e: Error) => void;
  command.mockImplementationOnce(() => new Promise((_, reject) => { refuse = reject; }));
  fireEvent.click(toggle());
  expect(toggle().checked).toBe(false);
  expect(toggle().disabled).toBe(false);
  expect(screen.getByText(/make the best choice they can/)).toBeTruthy();
  await act(async () => { refuse(new Error("It changed on the computer.")); });
  expect(toggle().checked).toBe(true);
  expect(screen.getByText("Couldn’t change whether agents ask you questions. It changed on the computer.")).toBeTruthy();
});

it("isn't offered by a computer that can't tell its agents", () => {
  const { features, ...rest } = capabilities();
  state = { ...state, capabilities: { ...rest, features: features.filter((f) => f !== AGENT_PREFERENCES_FEATURE) } };
  const { container } = render(<AgentPreferences />);
  expect(container.textContent).toBe("");
  expect(query).not.toHaveBeenCalled();
});


it("defaults repeat offers to on and changes the hint as the switch is tapped", async () => {
  supportRepeat();
  render(<AgentPreferences />);
  await waitFor(() => expect(repeatToggle().disabled).toBe(false));
  expect(repeatToggle().checked).toBe(true);
  expect(screen.getByText(/Øphio compares only your own messages, on this computer/)).toBeTruthy();
  fireEvent.click(repeatToggle());
  expect(repeatToggle().checked).toBe(false);
  expect(screen.getByText(/You can still ask a chat for a schedule yourself/)).toBeTruthy();
  await waitFor(() => expect(kept.repeat_offers).toBe(false));
  expect(command).toHaveBeenLastCalledWith({ command: "set_repeat_offers", on: false }, expect.objectContaining({ expectedRevision: 0 }));
});

it("uses consecutive revisions for quick taps across all three switches", async () => {
  supportRepeat();
  supportChatReports();
  render(<AgentPreferences />);
  await waitFor(() => expect(chatReportsToggle().disabled).toBe(false));
  const apply = command.getMockImplementation()!;
  let finish!: () => void;
  command.mockImplementationOnce((c, o) => new Promise(resolve => { finish = () => resolve(apply(c, o)); }));
  fireEvent.click(toggle());
  fireEvent.click(repeatToggle());
  fireEvent.click(chatReportsToggle());
  expect(toggle().checked).toBe(false);
  expect(repeatToggle().checked).toBe(false);
  expect(chatReportsToggle().checked).toBe(false);
  expect(command).toHaveBeenCalledTimes(1);
  await act(async () => { finish(); });
  expect(command).toHaveBeenNthCalledWith(2, { command: "set_repeat_offers", on: false }, expect.objectContaining({ expectedRevision: 1 }));
  expect(command).toHaveBeenNthCalledWith(3, { command: "set_chat_reports", on: false }, expect.objectContaining({ expectedRevision: 2 }));
  fireEvent.click(chatReportsToggle());
  fireEvent.click(repeatToggle());
  fireEvent.click(toggle());
  await waitFor(() => expect(kept).toEqual({ questions: true, repeat_offers: true, chat_reports: true, revision: 6 }));
  expect(command).toHaveBeenNthCalledWith(4, { command: "set_chat_reports", on: true }, expect.objectContaining({ expectedRevision: 3 }));
  expect(command).toHaveBeenLastCalledWith({ command: "set_agent_preferences", questions: true }, expect.objectContaining({ expectedRevision: 5 }));
});

it("defaults Chat reports to on and shows an unsaved change immediately, then restores the setting on refusal", async () => {
  supportChatReports();
  kept.revision = 8;
  render(<><AgentPreferences /><Toasts /></>);
  await waitFor(() => expect(chatReportsToggle().disabled).toBe(false));
  expect(chatReportsToggle().checked).toBe(true);
  expect(screen.getByText(/the chat reports what happened/)).toBeTruthy();
  let refuse!: (e: Error) => void;
  command.mockImplementationOnce(() => new Promise((_, reject) => { refuse = reject; }));
  fireEvent.click(chatReportsToggle());
  expect(chatReportsToggle().checked).toBe(false);
  expect(chatReportsToggle().disabled).toBe(false);
  expect(screen.getByText(/only a short update for each task/)).toBeTruthy();
  expect(command).toHaveBeenLastCalledWith({ command: "set_chat_reports", on: false }, expect.objectContaining({ expectedRevision: 8 }));
  await act(async () => { refuse(new Error("It changed on the computer.")); });
  expect(chatReportsToggle().checked).toBe(true);
  expect(screen.getByText("Couldn’t change whether chats report on finished work. It changed on the computer.")).toBeTruthy();
});

it.each(["offline", "no Manage permission"])("blocks changes to preferences when %s", async (condition) => {
  supportRepeat();
  supportChatReports();
  kept.chat_reports = false;
  if (condition === "offline") linkState = "offline";
  else state.grants = { ...grants, admin: false };
  render(<AgentPreferences />);
  if (linkState === "online") await waitFor(() => expect(chatReportsToggle().checked).toBe(false));
  expect(chatReportsToggle().disabled).toBe(true);
  expect(repeatToggle().disabled).toBe(true);
  expect(toggle().disabled).toBe(true);
  expect(screen.getByText(condition === "offline" ? /Offline\. Connect/ : /needs the Manage access permission/)).toBeTruthy();
  expect(command).not.toHaveBeenCalled();
});
