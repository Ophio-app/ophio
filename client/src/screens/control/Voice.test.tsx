// SPDX-License-Identifier: Apache-2.0
import { beforeEach, afterEach, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import type { AppPresence, SpeechEvent } from "../../host/link";
import type { ReactNode } from "react";
import type { HostState } from "../../state/projection";
import { emptyHostState } from "../../state/projection";
import type { ControlTarget, VoiceSessionView, VoiceView } from "../../protocol/types";
import Voice, { StartVoice } from "./Voice";
import VoiceSession, { VoicePrompt } from "./VoiceSession";
import { INTERRUPTED } from "./VoiceSpeech";
import { VoiceSettings } from "./VoiceSettings";
let online = true;
let view: VoiceView;
const command = vi.fn().mockResolvedValue({ status: "accepted" });
const renewLease = vi.fn();
const push = vi.fn();
const reload = vi.fn();
let speechListener: ((event: SpeechEvent) => void) | undefined;
let presenceListener: ((state: AppPresence) => void) | undefined;
const speechSend = vi.fn().mockReturnValue(true);
const speechClose = vi.fn();
const requestSpeechMicrophone = vi.fn<() => Promise<boolean>>();
const makePlatform = () => ({
  speech: () => ({ send: speechSend, close: speechClose, listen: (callback: (event: SpeechEvent) => void) => { speechListener = callback; return () => { speechListener = undefined; }; } }),
  onAppPresence: (callback: (state: AppPresence) => void) => { presenceListener = callback; callback("foreground"); return () => { presenceListener = undefined; }; },
  requestSpeechMicrophone,
});
let platform = makePlatform();
const session = { command, renewLease, holdOpen: () => () => {} };
const targets = [{ target_id: "target", label: "Test display", geometry: { revision: 1 } }] as ControlTarget[];
vi.mock("../../app/context", () => ({
 useApp: () => ({ session, platform, profile: { profileId: "phone", name: "Test computer" }, ui: { push } }),
 useHost: <T,>(select: (s: HostState) => T) => select({ ...emptyHostState, targets, grants: { view: true, control_input: true, admin: true, tasks: true, terminal: false, computer_use: true, approvals: false, library_read: true, library_write: false, transfers: false, accounts: false } }),
 useLink: () => ({ state: online ? "online" : "offline" }), describeError: () => "Unavailable",
}));
vi.mock("./VoiceState", () => ({ useVoice: () => ({ view, error: null, reload }), useVoiceVisible: () => true }));
vi.mock("../../shell/Screen", () => ({ Screen: ({ title, children, footer }: { title: string; children: ReactNode; footer?: ReactNode }) => <main><h1>{title}</h1>{children}{footer}</main> }));
vi.mock("../../host/commandResult", () => ({ commandResult: async () => ({ kind: "voice_session", session: view.session }) }));
vi.mock("../../design/back", () => ({ useBackLayer() {} }));
function sessionView(): VoiceSessionView { return { session_id: "session", target: "browser", target_id: "target", lease: { lease_id: "lease", generation: 1, boot_epoch: "boot", target_id: "target", owner: { kind: "human", device_id: "phone" }, state: "active", granted_at: 1, renewal_window_ms: 3000 }, dry_run: false, phase: "ready", transcript: "", understood: "Ready for a command", prompt_id: 3, choices: [], steps: [], ended: null, picture: null }; }
beforeEach(() => { platform = makePlatform(); localStorage.clear(); online = true; command.mockClear(); renewLease.mockClear(); speechSend.mockClear(); speechClose.mockClear(); requestSpeechMicrophone.mockReset().mockResolvedValue(true); view = { settings: { browser: true, desktop: true, revision: 7 }, voice_browser: { state: "available" }, voice_desktop: { state: "temporarily_unavailable", reason: "Enable accessibility on the computer" }, speech: { state: "permission_missing", remedy: "Install a local speech model" }, session: sessionView() }; });
afterEach(() => { cleanup(); vi.useRealTimers(); vi.restoreAllMocks(); });
it("discloses app names and window titles before accepting desktop voice control, but not browser voice control", () => {
  HTMLDialogElement.prototype.showModal ??= function () { this.open = true; };
  HTMLDialogElement.prototype.close ??= function () { this.open = false; };
  view.voice_desktop = { state: "available" };
  render(<Voice route={{ screen: "voice" }} />);
  fireEvent.click(screen.getByRole("button", { name: /^This desktop/ }));
  const desktop = within(screen.getByRole("dialog", { name: "Start desktop voice control" }));
  expect(desktop.getByText(/what you said, as text, and the names and roles of up to 100 on-screen controls/)).toBeTruthy();
  expect(desktop.getByText(/app names and window titles for the window in front and a limited number of other open windows/)).toBeTruthy();
  expect(desktop.getByText(/Pictures, other page text and field values are not sent/)).toBeTruthy();
  fireEvent.click(desktop.getByRole("button", { name: "Close" }));

  fireEvent.click(screen.getByRole("button", { name: /^Browser/ }));
  const browser = within(screen.getByRole("dialog", { name: "Start browser voice control" }));
  expect(browser.getByText(/names and roles of up to 100 on-screen controls/)).toBeTruthy();
  expect(browser.queryByText(/window titles/)).toBeNull();
  expect(command).not.toHaveBeenCalled();
});
it("shows Jev gating and speech installation without an implicit start", () => { view.voice_browser = { state: "temporarily_unavailable", reason: "Link Jev on the computer to use voice control: ophio jev connect" }; render(<Voice route={{ screen: "voice" }} />); expect(screen.getByText(/Link Jev/)).toBeTruthy(); expect(screen.getByText(/Enable accessibility/)).toBeTruthy(); fireEvent.click(screen.getByRole("button", { name: "Set up local speech" })); expect(push).toHaveBeenCalledWith({ screen: "settings", section: "settings-voice" }); expect(command).not.toHaveBeenCalled(); });
it("numbers disambiguation choices, focuses the prompt and binds a tap to its revision", () => { const value = sessionView(); value.phase = "disambiguation"; value.understood = "Say or tap 1–3"; value.choices = ["First", "Second", "Third"].map((name, i) => ({ id: `e${i}`, name, role: "link", bounds: { x: 0, y: 0, width: 20, height: 20 }, enabled: true, visible: true, focused: false, sensitive: false, destructive: false })); const send = vi.fn(); render(<VoicePrompt value={value} disabled={false} send={send} />); expect(document.activeElement?.getAttribute("aria-label")).toBe("Understood command"); fireEvent.click(screen.getByRole("button", { name: "2. Second · link" })); expect(send).toHaveBeenCalledWith({ operation: "choose", session_id: "session", prompt_id: 3, element_id: "e1" }); });
it("requires explicit Confirm and does not send on rendering", () => { const value = { ...sessionView(), phase: "confirm" as const, understood: "Delete draft" }; const send = vi.fn(); render(<VoicePrompt value={value} disabled={false} send={send} />); expect(send).not.toHaveBeenCalled(); fireEvent.click(screen.getByRole("button", { name: "Confirm action" })); expect(send).toHaveBeenCalledWith({ operation: "confirm", session_id: "session", prompt_id: 3 }); });
it("keeps the typed draft on remount and offers the keyboard after sensitive-field refusal", () => { view.session = { ...sessionView(), phase: "refused", understood: "Use the remote keyboard for sensitive fields" }; const mounted = render(<VoiceSession sessionId="session" />); fireEvent.change(screen.getByLabelText("Typed command"), { target: { value: "unfinished command" } }); fireEvent.click(screen.getByRole("button", { name: "Open remote keyboard" })); expect(push).toHaveBeenCalledWith({ screen: "desktop", targetId: "target" }); mounted.unmount(); render(<VoiceSession sessionId="session" />); expect((screen.getByLabelText("Typed command") as HTMLTextAreaElement).value).toBe("unfinished command"); });
it("keeps the last picture and disables all voice actions offline", () => { online = false; view.session = { ...sessionView(), picture: { png_base64: "iVBOR", at: Date.now() - 5000 }, phase: "confirm", understood: "Delete draft" }; render(<VoiceSession sessionId="session" />); expect(screen.getByText(/Last picture/)).toBeTruthy(); expect(screen.getByRole("img").getAttribute("alt")).toContain("Last picture"); for (const name of ["Confirm action", "Cancel command", "Send command", "Stop voice control", "Hold to talk"]) expect((screen.getByRole("button", { name }) as HTMLButtonElement).disabled).toBe(true); expect(renewLease).not.toHaveBeenCalled(); });
it("views the latest still locally and keeps Watch live desktop separate", () => {
  HTMLDialogElement.prototype.showModal ??= function () { this.open = true; };
  HTMLDialogElement.prototype.close ??= function () { this.open = false; };
  view.session = { ...sessionView(), picture: { png_base64: "iVBOR", at: Date.now() } };
  render(<VoiceSession sessionId="session" />);
  const routesBeforeViewing = push.mock.calls.length;
  fireEvent.click(screen.getByRole("button", { name: "View picture: Latest picture" }));
  const viewer = screen.getByRole("dialog");
  expect(within(viewer).getByRole("img", { name: "Last picture reported by the computer" }).getAttribute("src")).toBe("data:image/png;base64,iVBOR");
  expect(push).toHaveBeenCalledTimes(routesBeforeViewing);
  expect(command).not.toHaveBeenCalled();

  fireEvent.click(within(viewer).getByRole("button", { name: /close/i }));
  expect(screen.queryByRole("dialog")).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "Watch live desktop" }));
  expect(push).toHaveBeenLastCalledWith({ screen: "desktop", targetId: "target" });
});

it("revision-checks voice feature settings and shows what is in force until the computer has a change", async () => {
  let answer!: () => void;
  command.mockImplementationOnce(() => new Promise(r => { answer = () => r({ status: "accepted" }); }));
  render(<VoiceSettings />);
  const browser = screen.getByRole("checkbox", { name: "Browser voice control" }) as HTMLInputElement;
  const desktop = screen.getByRole("checkbox", { name: "Desktop voice control" }) as HTMLInputElement;
  fireEvent.click(browser);
  // Voice control lets Jev work the computer: it stays on, and usable, until the computer has it off.
  expect(browser.checked).toBe(true); expect(browser.disabled).toBe(false);
  expect(command).toHaveBeenCalledWith({ command: "set_voice", browser: false, desktop: true }, { label: "Turn off browser voice control", expectedRevision: 7 });
  await waitFor(() => expect(screen.getByText(/turning browser voice control off/)).toBeTruthy());
  // A second tap while the first is on its way keeps the first, and goes against the revision it leaves.
  fireEvent.click(desktop);
  expect(command).toHaveBeenCalledTimes(1);
  answer();
  await waitFor(() => expect(command).toHaveBeenLastCalledWith({ command: "set_voice", browser: false, desktop: false }, { label: "Turn off desktop voice control", expectedRevision: 8 }));
});
it("says once why voice control can't be used when Jev isn't linked, and offers no Turn off", () => {
  const unlinked = { state: "temporarily_unavailable", reason: "Link Jev on the computer to use voice control: ophio jev connect" } as const;
  view.voice_browser = unlinked; view.voice_desktop = unlinked;
  render(<VoiceSettings />);
  expect(screen.getAllByText(/Link Jev/)).toHaveLength(1);
  expect(screen.getByText(/^Voice control: /)).toBeTruthy();
  expect(screen.queryByRole("button", { name: /Turn off/ })).toBeNull();
  expect((screen.getByRole("checkbox", { name: "Desktop voice control" }) as HTMLInputElement).checked).toBe(true);
});

const emit = (event: SpeechEvent) => act(() => speechListener?.(event));
const speechOnline = () => emit({ type: "state", state: { state: "online", since: 1 } });
const waitMs = (ms: number) => act(() => vi.advanceTimersByTime(ms));
const holdButton = () => screen.getByRole("button", { name: "Hold to talk" });
const pointer = (element: HTMLElement, type: string) => fireEvent(element, Object.assign(new MouseEvent(type, { bubbles: true, button: 0 }), { pointerId: 1, pointerType: "touch", isPrimary: true }));
const heldUtterance = () => (speechSend.mock.calls[0]?.[0] as { session_id: string }).session_id;
const heard = (text: string) => emit({ type: "text", frame: { type: "segment", segment: { segment_id: "s:0", text, start_ms: 0, end_ms: 400, is_final: true, revision: 1 } } });
const finished = () => emit({ type: "text", frame: { type: "finished", session_id: heldUtterance(), audio_artifact: null } });
function renderSpeech() {
  vi.useFakeTimers();
  view.speech = { state: "available" };
  return render(<VoiceSession sessionId="session" />);
}

it("gives pointer capture a non-panning target and sends nothing when the phone cancels a hold", async () => {
  renderSpeech();
  const button = holdButton();
  expect(button.style.touchAction).toBe("none");
  pointer(button, "pointerdown"); speechOnline();
  waitMs(600); heard("Click delete");
  pointer(button, "pointercancel");
  expect(screen.getByRole("status").textContent).toBe(INTERRUPTED);
  expect(screen.getByRole("button", { name: "Hold to talk" })).toBe(button);
  waitMs(1000);
  await act(async () => {});
  expect(speechSend).not.toHaveBeenCalledWith({ type: "finish" });
  expect(command).not.toHaveBeenCalled();
});

it("treats a lost pointer capture like a cancel", async () => {
  renderSpeech();
  const button = holdButton();
  pointer(button, "pointerdown"); speechOnline();
  waitMs(600); pointer(button, "lostpointercapture");
  expect(screen.getByRole("status").textContent).toBe(INTERRUPTED);
  waitMs(1000);
  await act(async () => {});
  expect(speechSend).not.toHaveBeenCalledWith({ type: "finish" });
  expect(command).not.toHaveBeenCalled();
});

it("explains a short tap immediately without waiting for the computer", () => {
  renderSpeech();
  const button = holdButton();
  pointer(button, "pointerdown"); waitMs(150); pointer(button, "pointerup");
  expect(screen.getByRole("status").textContent).toBe("Hold the button while you speak");
  expect(speechSend).not.toHaveBeenCalled();
  expect(command).not.toHaveBeenCalled();
});

it("shows an empty transcript and tells someone if their next hold is too soon", () => {
  renderSpeech();
  const button = holdButton();
  pointer(button, "pointerdown"); speechOnline(); waitMs(1500); pointer(button, "pointerup");
  waitMs(300); pointer(button, "pointerdown"); pointer(button, "pointerup");
  expect(screen.getByRole("status").textContent).toBe("Still working on your last command");
  expect(speechSend).toHaveBeenCalledTimes(2);
  finished();
  expect(screen.getByRole("status").textContent).toBe("I didn't hear anything. Hold the button while you speak, then let go.");
  expect(holdButton()).toBe(button);
  expect(command).not.toHaveBeenCalled();
});

it("explains release before sign-in instead of recording after the person lets go", () => {
  renderSpeech();
  const button = holdButton();
  pointer(button, "pointerdown"); waitMs(500); pointer(button, "pointerup"); speechOnline();
  expect(screen.getByRole("status").textContent).toBe("Still connecting, try again");
  expect(speechSend).not.toHaveBeenCalled();
});

it("renews immediately after a brief hide but does not renew or submit speech while covered", async () => {
  renderSpeech();
  fireEvent.click(holdButton()); speechOnline();
  fireEvent.click(screen.getByRole("button", { name: "Release to finish speaking" }));
  waitMs(300); heard("Open the browser.");
  const hidden = vi.spyOn(document, "hidden", "get").mockReturnValue(true);
  fireEvent(document, new Event("visibilitychange"));
  act(() => presenceListener?.("covered"));
  waitMs(1100); finished();
  expect(command).not.toHaveBeenCalled();
  expect(renewLease).toHaveBeenCalledTimes(1);
  expect(speechSend).not.toHaveBeenCalledWith({ type: "cancel" });
  hidden.mockReturnValue(false);
  fireEvent(document, new Event("visibilitychange"));
  expect(renewLease).toHaveBeenCalledTimes(1);
  await act(async () => presenceListener?.("foreground"));
  expect(renewLease).toHaveBeenCalledTimes(2);
  expect(command).toHaveBeenCalledTimes(1);
});

it.each(["hidden", "stopped"] as const)("cancels a hold and lets the lease expire when the app is %s", state => {
  renderSpeech(); fireEvent.click(holdButton()); speechOnline();
  if (state === "stopped") {
    act(() => presenceListener?.("covered"));
    expect(speechClose).not.toHaveBeenCalled();
    act(() => presenceListener?.("background"));
  } else {
    vi.spyOn(document, "hidden", "get").mockReturnValue(true);
    fireEvent(document, new Event("visibilitychange"));
    waitMs(1499); expect(speechClose).not.toHaveBeenCalled();
    waitMs(1);
  }
  expect(speechSend).toHaveBeenLastCalledWith({ type: "cancel" });
  expect(speechClose).toHaveBeenCalledOnce();
  waitMs(4000);
  expect(renewLease).toHaveBeenCalledTimes(1);
  expect(command).not.toHaveBeenCalled();
});

it("requests mic access at acceptance before creating a lease, and lets the person type if they decline", async () => {
  HTMLDialogElement.prototype.showModal = function () { this.open = true; };
  HTMLDialogElement.prototype.close = function () { this.open = false; };
  const mounted = render(<StartVoice choice="browser" onClose={() => {}} />);
  let answer!: (granted: boolean) => void;
  requestSpeechMicrophone.mockReturnValueOnce(new Promise(resolve => { answer = resolve; }));
  fireEvent.click(screen.getByRole("button", { name: "Accept and preview commands" }));
  expect(requestSpeechMicrophone).toHaveBeenCalledOnce();
  expect(command).not.toHaveBeenCalled();
  expect(renewLease).not.toHaveBeenCalled();
  await act(async () => answer(false));
  expect(command).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ operation: expect.objectContaining({ operation: "start" }) }), expect.anything());
  mounted.unmount();
  view.speech = { state: "available" };
  render(<VoiceSession sessionId="session" />);
  expect((holdButton() as HTMLButtonElement).disabled).toBe(true);
  expect(screen.getByRole("status").textContent).toContain("allow Microphone for Øphio in your phone’s Settings");
  fireEvent.change(screen.getByLabelText("Typed command"), { target: { value: "Open the browser" } });
  await act(async () => fireEvent.click(screen.getByRole("button", { name: "Send command" })));
  expect(command).toHaveBeenCalledTimes(2);
});

it("doesn't treat a microphone request the phone couldn't show as a refusal", async () => {
  HTMLDialogElement.prototype.showModal = function () { this.open = true; };
  HTMLDialogElement.prototype.close = function () { this.open = false; };
  const mounted = render(<StartVoice choice="browser" onClose={() => {}} />);
  requestSpeechMicrophone.mockRejectedValueOnce(new Error("Finish the current microphone permission request first"));
  await act(async () => fireEvent.click(screen.getByRole("button", { name: "Accept and preview commands" })));
  expect(command).toHaveBeenCalledOnce();
  mounted.unmount();
  view.speech = { state: "available" };
  render(<VoiceSession sessionId="session" />);
  expect((holdButton() as HTMLButtonElement).disabled).toBe(false);
  expect(screen.getByRole("status").textContent).not.toContain("allow Microphone");
});

it("sends a spoken command once, when it is finished, and shows the computer's refusal", async () => {
  renderSpeech();
  fireEvent.click(screen.getByRole("button", { name: "Hold to talk" }));
  speechListener?.({ type: "state", state: { state: "online", since: 1 } });
  const utterance = (speechSend.mock.calls[0]?.[0] as { session_id: string }).session_id;
  act(() => speechListener?.({ type: "text", frame: { type: "segment", segment: { segment_id: "s:0", text: "Open the", start_ms: 0, end_ms: 400, is_final: false, revision: 0 } } as never }));
  act(() => speechListener?.({ type: "text", frame: { type: "segment", segment: { segment_id: "s:0", text: "Open the browser.", start_ms: 0, end_ms: 900, is_final: true, revision: 1 } } as never }));
  expect(screen.getByLabelText("Live transcript").textContent).toBe("Open the browser.");
  // Words still being spoken go nowhere: no half-heard command, no Jev call.
  expect(command).not.toHaveBeenCalled();
  command.mockRejectedValueOnce(new Error("refused"));
  fireEvent.click(screen.getByRole("button", { name: "Release to finish speaking" }));
  waitMs(300);
  fireEvent.click(screen.getByRole("button", { name: "Finishing…" }));
  expect(screen.getByRole("status").textContent).toBe("Still working on your last command");
  await act(async () => speechListener?.({ type: "text", frame: { type: "finished", session_id: utterance, audio_artifact: null } }));
  expect(command).toHaveBeenCalledTimes(1);
  expect(command.mock.calls[0]?.[0]).toMatchObject({ command: "voice", operation: { operation: "transcript", text: "Open the browser.", final_segment: true } });
  expect(screen.getByText("Unavailable")).toBeTruthy();
  expect(screen.getByRole("status").textContent).toBe("");
});
