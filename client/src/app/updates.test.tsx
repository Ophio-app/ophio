// SPDX-License-Identifier: Apache-2.0
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import type { ComponentProps, ReactNode } from "react";
import { afterEach, expect, it, vi } from "vitest";
import { Toasts } from "../design/Toast";
import { CommandError, computerOutdated } from "../host/session";
import type { LinkState } from "../host/link";
import type { HarnessInfo, ProtocolError, TimelineItem, UpdateNeeded } from "../protocol/types";
import { emptyHostState } from "../state/projection";
import { Store } from "../state/store";
import { AttemptNotice } from "../screens/talk/Composer";
import { ModePicker } from "../screens/talk/ModePicker";
import { rows } from "../screens/talk/timeline";
import { RowView } from "../screens/talk/Transcript";
import { AppProvider, useCommand, type App } from "./context";
import { UpdateButton } from "./UpdateButton";
import { OPEN_UPDATES, updateOf, updateRoute } from "./updates";

const AGENTS = { screen: "settings", section: "settings-agents" };
const VERSIONS = { screen: "settings", section: "settings-versions" };
const codex: UpdateNeeded = { of: "agent", harness: "codex" };

let push: ReturnType<typeof vi.fn>;
function fakeApp(command: () => Promise<never> = () => Promise.reject(new Error("unused"))): App {
  push = vi.fn();
  return {
    profile: { profileId: "p1", name: "Studio" },
    platform: {},
    session: { command, link: new Store<LinkState>({ state: "online" } as LinkState), state: new Store(emptyHostState) },
    ui: { push },
  } as unknown as App;
}
const within = (app: App) => ({ children }: { children: ReactNode }) => <AppProvider app={app}>{children}</AppProvider>;
const button = () => screen.getByRole("button", { name: OPEN_UPDATES });
const noButton = () => expect(screen.queryByRole("button", { name: OPEN_UPDATES })).toBeNull();
const refusal = (error: Partial<ProtocolError>) => new CommandError({ code: "unsupported", message: "No.", ...error }, null);

afterEach(() => cleanup());

it("each update opens the screen where it happens, and an unknown one opens nothing", () => {
  expect(updateRoute(codex)).toEqual(AGENTS);
  expect(updateRoute({ of: "agent", harness: "antigravity" })).toEqual(AGENTS);
  expect(updateRoute({ of: "computer" })).toEqual(VERSIONS);
  expect(updateRoute({ of: "app" })).toEqual(VERSIONS);
  // A newer computer may name an update this app doesn't know yet.
  expect(updateRoute({ of: "router" } as unknown as UpdateNeeded)).toBeNull();
  expect(updateRoute(undefined)).toBeNull();
});

it("only a refusal that names an update carries one", () => {
  expect(updateOf(refusal({ update: codex }))).toEqual(codex);
  expect(updateOf(refusal({}))).toBeNull();
  expect(updateOf(refusal({ update: { of: "router" } as unknown as UpdateNeeded }))).toBeNull();
  expect(updateOf(new Error("Update Codex."))).toBeNull();
  // This device holds back what the computer doesn't advertise yet...
  expect(updateOf(computerOutdated("This computer needs an update to receive reports."))).toEqual({ of: "computer" });
  // ...but a request with no compatibility policy isn't fixed by an update.
  expect(updateOf(computerOutdated("This request has no compatibility policy. Nothing was sent.", false))).toBeNull();
});

it("the button opens its screen, and isn't there without an update", () => {
  const app = fakeApp();
  const { rerender } = render(<UpdateButton update={{ of: "computer" }} />, { wrapper: within(app) });
  fireEvent.click(button());
  expect(push).toHaveBeenCalledWith(VERSIONS);
  rerender(<UpdateButton update={undefined} />);
  noButton();
});

function Sender({ label }: { label: string }) {
  const run = useCommand();
  return <><button onClick={() => void run({ command: "stop_task", task_id: "t1" } as never, { label })}>{label}</button><Toasts /></>;
}

it("a refused command's toast offers Open updates when an update would let it through", async () => {
  vi.useFakeTimers();
  try {
    const app = fakeApp(() => Promise.reject(refusal({ message: "Update Codex to use Ask.", update: codex })));
    render(<Sender label="Go" />, { wrapper: within(app) });
    await act(async () => { fireEvent.click(screen.getByRole("button", { name: "Go" })); });
    expect(screen.getByText("Update Codex to use Ask.")).toBeTruthy();
    fireEvent.click(button());
    expect(push).toHaveBeenCalledWith(AGENTS);
  } finally {
    act(() => { vi.runOnlyPendingTimers(); });
    vi.useRealTimers();
  }
});

it("any other refused command's toast offers a report instead", async () => {
  vi.useFakeTimers();
  try {
    const app = fakeApp(() => Promise.reject(refusal({ code: "conflict", message: "Another task is writing." })));
    render(<Sender label="Go" />, { wrapper: within(app) });
    await act(async () => { fireEvent.click(screen.getByRole("button", { name: "Go" })); });
    expect(screen.getByText("Another task is writing.")).toBeTruthy();
    noButton();
    expect(screen.getByRole("button", { name: "Report" })).toBeTruthy();
  } finally {
    act(() => { vi.runOnlyPendingTimers(); });
    vi.useRealTimers();
  }
});

const notice = (props: Partial<ComponentProps<typeof AttemptNotice>>) =>
  <AttemptNotice phase="rejected" detail="Update Codex to use Ask." checking={false} canCheck={false} onCheck={() => {}} onRetry={() => {}} onDismiss={() => {}} {...props} />;

it("a send the computer refused for an old agent offers Open updates in the composer", () => {
  const app = fakeApp();
  const { rerender } = render(notice({ update: codex }), { wrapper: within(app) });
  fireEvent.click(button());
  expect(push).toHaveBeenCalledWith(AGENTS);
  rerender(notice({}));
  noButton();
  // A failed upload that needs a newer computer offers it in place of Try again.
  rerender(notice({ phase: "failed", update: { of: "computer" } }));
  fireEvent.click(button());
  expect(push).toHaveBeenLastCalledWith(VERSIONS);
  expect(screen.queryByRole("button", { name: "Try again" })).toBeNull();
});

const item = (text: string, update?: UpdateNeeded): TimelineItem =>
  ({ seq: 1, at: 1, run_id: null, item: { kind: "note", text, ...(update && { update }) } }) as unknown as TimelineItem;
const noteRow = (i: TimelineItem) => rows([i])[0]!;
const rowProps = { showDelivery: false, agent: "Codex", taskId: "t1", conversation: true, showSpeaker: false, unstarted: false, shownPlans: [] };

it("a chat note for a start an old agent refused leads to its update", () => {
  const app = fakeApp();
  const refused = noteRow(item("The agent didn’t start. Update Codex to use Ask.", codex));
  const { rerender } = render(<RowView row={refused} {...rowProps} />, { wrapper: within(app) });
  expect(screen.getByText("The agent didn’t start. Update Codex to use Ask.")).toBeTruthy();
  fireEvent.click(button());
  expect(push).toHaveBeenCalledWith(AGENTS);
  rerender(<RowView row={noteRow(item("The agent didn’t start. Sign in first."))} {...rowProps} />);
  noButton();
});

const harness = (update?: UpdateNeeded): HarnessInfo => ({
  kind: "codex",
  display_name: "Codex",
  modes: [
    { mode: "ask", availability: { state: "unsupported", reason: "Update Codex to keep it read-only." }, enforcement: "", ...(update && { update }) },
    { mode: "plan", availability: { state: "unsupported", reason: "Update Codex to keep it read-only." }, enforcement: "", ...(update && { update }) },
  ],
}) as unknown as HarnessInfo;

it("modes off until the agent is updated offer Open updates once", () => {
  const app = fakeApp();
  const { rerender } = render(<ModePicker harness={harness(codex)} value="work" onChange={() => {}} />, { wrapper: within(app) });
  expect(screen.getAllByRole("button", { name: OPEN_UPDATES })).toHaveLength(1);
  fireEvent.click(button());
  expect(push).toHaveBeenCalledWith(AGENTS);
  rerender(<ModePicker harness={harness()} value="work" onChange={() => {}} />);
  noButton();
});
