// SPDX-License-Identifier: Apache-2.0
import { useState, type ReactNode } from "react";
import { EditorView } from "@codemirror/view";
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { AppProvider, type App } from "../../app/context";
import { UiStore } from "../../app/ui";
import { createSimPlatform } from "../../dev/sim/platform";
import { ids } from "../../dev/sim/scenario";
import { HostSession } from "../../host/session";
import type { CommandReceipt, FileContent } from "../../protocol/types";
import { RouteProvider } from "../../shell/Screen";
import { PaneContext } from "../../shell/pane";
import { LibraryStore, libraryStore } from "./drafts";
import File from "./File";
let app: App,
  serial = 0;
const advance = async (ms = 500) =>
  act(async () => {
    await vi.advanceTimersByTimeAsync(ms);
  });
const wrapper = ({ children }: { children: ReactNode }) => (
  <AppProvider app={app}>
    <RouteProvider
      value={{
        tab: "library",
        route: { screen: "library" },
        depth: 1,
        active: true,
      }}
    >
      {children}
    </RouteProvider>
  </AppProvider>
);
function host() {
  if (!window.__sim) throw new Error("Missing simulated host");
  return window.__sim.host;
}
beforeEach(async () => {
  // Warm the lazy module before advancing fake application time. Otherwise the
  // first test can reach its editor before Vite has finished loading CodeMirror.
  await import("./Editor");
  vi.useFakeTimers({ toFake: ["Date", "setTimeout", "clearTimeout", "setInterval", "clearInterval", "requestAnimationFrame", "cancelAnimationFrame"] });
  localStorage.clear();
  Range.prototype.getClientRects = () => [] as unknown as DOMRectList;
  Range.prototype.getBoundingClientRect = () => new DOMRect();
  // Deterministic fixture revisions avoid native crypto worker scheduling under fake time.
  vi.spyOn(crypto.subtle, "digest").mockImplementation(
    async (_algorithm, data) => {
      const bytes = ArrayBuffer.isView(data)
        ? new Uint8Array(data.buffer, data.byteOffset, data.byteLength)
        : new Uint8Array(data);
      const hash = new Uint8Array(32);
      bytes.forEach((value, i) => {
        hash[i % 32] = ((hash[i % 32] ?? 0) * 31 + value) % 256;
      });
      return hash.buffer;
    },
  );
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null);
  HTMLDialogElement.prototype.showModal = function () {
    this.open = true;
  };
  HTMLDialogElement.prototype.close = function () {
    this.open = false;
  };
  const platform = createSimPlatform(),
    profile = (await platform.profiles())[0];
  if (!profile) throw new Error("Missing profile");
  const session = new HostSession(
    profile.profileId,
    platform.control(profile.profileId),
  );
  app = {
    platform,
    profile: { ...profile, profileId: `conflict-${serial++}` },
    profiles: [profile],
    session,
    ui: new UiStore(profile.profileId),
    switchTo: vi.fn(),
    pairAnother: vi.fn(),
    rename: vi.fn(),
    forget: async () => undefined,
  };
  session.start();
  await advance(900);
});
afterEach(async () => {
  cleanup();
  app.session.stop();
  host().dispose();
  app.ui.persistNow();
  await advance(20);
  vi.clearAllTimers();
  vi.useRealTimers();
  vi.restoreAllMocks();
});

const route = { screen: "file", rootId: ids.rootInstr, path: "docs/windows.md" } as const;
function Pane({ id, children }: { id: string; children: ReactNode }) {
  const [root, setRoot] = useState<HTMLElement | null>(null);
  return (
    <section ref={setRoot} data-testid={`${id}-pane`}>
      <PaneContext.Provider value={{ id, active: true, visible: true, split: true, root, width: 500, height: 800 }}>
        <div>{children}</div>
      </PaneContext.Provider>
    </section>
  );
}

const view = (pane: HTMLElement) => EditorView.findFromDOM(pane.querySelector<HTMLElement>(".cm-editor")!)!;
const savedDraft = () => new LibraryStore(app.profile.profileId).draft(route.rootId, route.path);
const editor = (pane: HTMLElement) => within(within(pane).getByRole("dialog", { name: "Edit Markdown" }));
const button = (pane: HTMLElement, name: string) => editor(pane).getByRole("button", { name });
function append(pane: HTMLElement, text: string) {
  const cm = view(pane);
  act(() => cm.dispatch({ changes: { from: cm.state.doc.length, insert: text } }));
}
async function splitEditors() {
  render(<><Pane id="left"><File route={route} /></Pane><Pane id="right"><File route={route} /></Pane></>, { wrapper });
  await advance(1000);
  const left = screen.getByTestId("left-pane"), right = screen.getByTestId("right-pane");
  await act(async () => { fireEvent.click(within(left).getByRole("button", { name: "Edit" })); });
  await advance();
  await act(async () => { fireEvent.click(within(right).getByRole("button", { name: "Continue editing draft" })); });
  await advance();
  return { left, right };
}

it("retains edits from both sides of a split view of the same Library note", async () => {
  const { left, right } = await splitEditors();
  append(left, "first pane addition\n");
  expect(view(right).state.doc.toString()).toContain("first pane addition");
  expect(savedDraft()?.text).toContain("first pane addition");
  append(right, "second pane addition\n");
  expect(savedDraft()?.text).toContain("first pane addition\nsecond pane addition");
  expect(view(left).state.doc.toString()).toBe(savedDraft()?.text);
  fireEvent.click(button(left, "Undo"));
  expect(savedDraft()?.text).not.toContain("first pane addition");
  expect(savedDraft()?.text).toContain("second pane addition");
  fireEvent.click(button(left, "Redo"));
  expect(savedDraft()?.text).toContain("first pane addition");
  expect(savedDraft()?.text).toContain("second pane addition");
});

it.each([
  ["on separate lines", "\n\n"],
  ["on the same line", " "],
])("undoes only this pane’s edit when a shared update changes two regions around it %s", async (_label, gap) => {
  const { left, right } = await splitEditors();
  const store = libraryStore(app.profile.profileId), initial = ["first", "middle", "last"].join(gap);
  act(() => store.saveDraft({ ...store.draft(route.rootId, route.path)!, text: initial }));
  const local = view(right), sibling = view(left), middle = initial.indexOf("middle");
  act(() => local.dispatch({
    changes: { from: middle, to: middle + "middle".length, insert: "my middle" },
    selection: { anchor: middle + 3 },
  }));
  act(() => sibling.dispatch({ changes: [
    { from: 0, to: "first".length, insert: "FIRST!" },
    { from: sibling.state.doc.length - "last".length, to: sibling.state.doc.length, insert: "LAST" },
  ] }));
  expect(local.state.doc.toString()).toBe(["FIRST!", "my middle", "LAST"].join(gap));
  const caret = local.state.selection.main.head;
  fireEvent.click(button(right, "Undo"));
  expect(savedDraft()?.text).toBe(["FIRST!", "middle", "LAST"].join(gap));
  expect(sibling.state.doc.toString()).toBe(savedDraft()?.text);
  expect(caret).toBe(middle + 4);
  fireEvent.click(button(right, "Redo"));
  expect(savedDraft()?.text).toBe(["FIRST!", "my middle", "LAST"].join(gap));
});

it("keeps both overlapping versions if another pane edits while this one is composing", async () => {
  const { left, right } = await splitEditors();
  const before = view(right).state.doc.toString(), titleEnd = before.indexOf("\n");
  fireEvent.compositionStart(view(right).contentDOM);
  act(() => view(left).dispatch({ changes: { from: 0, to: titleEnd, insert: "First heading" } }));
  expect(view(right).state.doc.toString()).toBe(before);
  act(() => view(right).dispatch({ changes: { from: 0, to: titleEnd, insert: "Second heading" } }));
  fireEvent.compositionEnd(view(right).contentDOM);
  await advance();
  const draft = savedDraft()!;
  expect(draft.text).toContain("<<<<<<< Edit from this pane\nSecond heading\n======= Between pane edits\nFirst heading\n>>>>>>> Draft shared by the panes");
  expect(view(right).state.doc.toString()).toBe(draft.text);
  expect(editor(right).getByText("Both panes changed the same text")).toBeTruthy();
  expect(button(right, "Review changes")).toHaveProperty("disabled", true);
  const resolved = draft.text.replace(/^(<<<<<<<|=======|>>>>>>>).*\n/gm, "");
  act(() => view(right).dispatch({ changes: { from: 0, to: draft.text.length, insert: resolved } }));
  expect(savedDraft()?.text).toContain("Second heading\nFirst heading");
  expect(button(right, "Review changes")).toHaveProperty("disabled", false);
});

it("closing an untouched pane leaves the sibling editor open", async () => {
  const { left, right } = await splitEditors();
  fireEvent.click(button(left, "Close editor"));
  expect(within(left).queryByRole("dialog", { name: "Edit Markdown" })).toBeNull();
  append(right, "right pane remains editable\n");
  fireEvent.click(within(left).getByRole("button", { name: "Continue editing draft" }));
  expect(view(left).state.doc.toString()).toContain("right pane remains editable");
});

it("another pane’s edit invalidates an old save review or discard confirmation", async () => {
  const { left, right } = await splitEditors();
  append(left, "left writing\n");
  fireEvent.click(button(left, "Review changes"));
  const review = within(within(left).getByRole("dialog", { name: "Review save" }));
  append(right, "right writing\n");
  expect(review.getByText("The draft changed after you opened this review")).toBeTruthy();
  expect(review.getByRole("button", { name: "Save on computer" })).toHaveProperty("disabled", true);
  fireEvent.click(review.getByRole("button", { name: "Back to draft" }));
  fireEvent.click(button(left, "Close editor"));
  const confirm = within(within(left).getByRole("dialog", { name: "Keep your device draft?" }));
  append(right, "more right writing\n");
  expect(confirm.getByRole("button", { name: "Discard draft for windows.md" })).toHaveProperty("disabled", true);
  fireEvent.click(confirm.getByRole("button", { name: "Keep draft" }));
  expect(savedDraft()?.text).toContain("left writing\nright writing\nmore right writing");
});

it("keeps newer edits from a sibling while a save is waiting for its receipt", async () => {
  const { left, right } = await splitEditors();
  let finish!: (receipt: CommandReceipt) => void;
  const send = vi.spyOn(app.session, "command").mockImplementationOnce(() => new Promise((resolve) => { finish = resolve; }));
  append(left, "reviewed writing\n");
  fireEvent.click(button(left, "Review changes"));
  fireEvent.click(within(within(left).getByRole("dialog", { name: "Review save" })).getByRole("button", { name: "Save on computer" }));
  expect(send.mock.calls[0]?.[0]).toMatchObject({ command: "library_save", text: expect.stringContaining("reviewed writing") });
  append(right, "new writing while saving\n");
  expect(savedDraft()).toMatchObject({ phase: "unknown", submittedText: expect.not.stringContaining("new writing") });
  await act(async () => {
    finish({ command_id: "save", status: "accepted", seq: 1, error: null, result: { kind: "saved", outcome: { outcome: "saved", revision: "saved-revision" } } });
  });
  expect(savedDraft()).toMatchObject({ phase: "draft", base: { revision: "saved-revision", text: expect.not.stringContaining("new writing") } });
  expect(savedDraft()?.text).toContain("reviewed writing\nnew writing while saving");
  expect(view(right).state.doc.toString()).toBe(savedDraft()?.text);
  expect(editor(left).getByText(/Your newer edits are kept on this device/)).toBeTruthy();
  expect(libraryStore(app.profile.profileId).draft(route.rootId, route.path)?.submittedText).toBeUndefined();
});

it("keeps the sibling editor alive if a save is confirmed during unfinished keyboard input", async () => {
  const { left, right } = await splitEditors();
  const sibling = view(right);
  let finish!: (receipt: CommandReceipt) => void;
  vi.spyOn(app.session, "command").mockImplementationOnce(() => new Promise((resolve) => { finish = resolve; }));
  append(left, "reviewed writing\n");
  fireEvent.click(button(left, "Review changes"));
  fireEvent.click(within(within(left).getByRole("dialog", { name: "Review save" })).getByRole("button", { name: "Save on computer" }));
  fireEvent.compositionStart(sibling.contentDOM);
  await act(async () => {
    finish({ command_id: "save", status: "accepted", seq: 1, error: null, result: { kind: "saved", outcome: { outcome: "saved", revision: "saved-revision" } } });
  });
  expect(within(left).queryByRole("dialog", { name: "Edit Markdown" })).toBeNull();
  expect(view(right)).toBe(sibling);
  expect(savedDraft()?.base.revision).toBe("saved-revision");
  append(right, "finished keyboard input\n");
  fireEvent.compositionEnd(sibling.contentDOM);
  await advance();
  expect(savedDraft()?.base.text).not.toContain("finished keyboard input");
  expect(savedDraft()?.text).toContain("reviewed writing\nfinished keyboard input");
  expect(view(right).state.doc.toString()).toBe(savedDraft()?.text);
});

it("does not discard a shared draft while the other pane still has keyboard input", async () => {
  const { left, right } = await splitEditors();
  append(left, "earlier writing\n");
  fireEvent.click(button(left, "Close editor"));
  const confirm = within(within(left).getByRole("dialog", { name: "Keep your device draft?" }));
  const discard = confirm.getByRole("button", { name: "Discard draft for windows.md" });
  expect(discard).toHaveProperty("disabled", false);
  fireEvent.compositionStart(view(right).contentDOM);
  expect(discard).toHaveProperty("disabled", true);
  expect(confirm.getByText("Wait for typing to finish before discarding this draft.")).toBeTruthy();
  fireEvent.click(discard);
  expect(savedDraft()?.text).toContain("earlier writing");
  append(right, "finished keyboard input\n");
  fireEvent.compositionEnd(view(right).contentDOM);
  await advance();
  expect(discard).toHaveProperty("disabled", true);
  expect(confirm.getByText(/The draft changed after you opened this confirmation/)).toBeTruthy();
  expect(savedDraft()?.text).toContain("earlier writing\nfinished keyboard input");
});

it("checks an unconfirmed save without losing sibling edits typed during the read", async () => {
  const { left, right } = await splitEditors();
  const send = vi.spyOn(app.session, "command").mockResolvedValueOnce({
    command_id: "save", status: "accepted", seq: 1, error: null,
    result: { kind: "saved", outcome: { outcome: "uncertain", recovery_id: "recovery" } },
  });
  append(left, "reviewed writing\n");
  fireEvent.click(button(left, "Review changes"));
  fireEvent.click(within(within(left).getByRole("dialog", { name: "Review save" })).getByRole("button", { name: "Save on computer" }));
  await advance();
  const sent = send.mock.calls[0]?.[0], draft = savedDraft()!;
  if (sent?.command !== "library_save") throw new Error("Expected the reviewed save");
  expect(draft.phase).toBe("unknown");
  let answer!: (value: { kind: "library_read"; file: FileContent }) => void;
  vi.spyOn(app.session, "query").mockImplementationOnce(() => new Promise((resolve) => { answer = resolve; }));
  fireEvent.click(button(left, "Check again"));
  append(right, "new writing while checking\n");
  await act(async () => {
    answer({ kind: "library_read", file: { ...draft.base, text: sent.text, revision: "saved-revision" } });
  });
  expect(savedDraft()).toMatchObject({ phase: "draft", base: { revision: "saved-revision", text: sent.text } });
  expect(savedDraft()?.text).toContain("reviewed writing\nnew writing while checking");
  expect(view(right).state.doc.toString()).toBe(savedDraft()?.text);
  expect(send).toHaveBeenCalledTimes(1);
});
