// SPDX-License-Identifier: Apache-2.0
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { Paperclip, Plus } from "lucide-react";
import { useState } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { Button, IconButton } from "../../design/Button";
import { Chip } from "../../design/Chip";
import { ListRow } from "../../design/ListRow";
import { Sheet } from "../../design/Sheet";
import { watchTaps, type TapEvent } from "./taps";

let events: TapEvent[], taps: ReturnType<typeof watchTaps>, route: string;
const trouble = () => events.filter(e => e.kind !== "tap");
const wait = (ms = 1100) => vi.advanceTimersByTime(ms);
const touch = { pointerId: 1, pointerType: "touch", isPrimary: true, button: 0, clientX: 12, clientY: 18 };

beforeEach(() => {
  vi.useFakeTimers();
  events = [];
  route = "/talk";
  taps = watchTaps(() => route, event => events.push(event));
});
afterEach(() => {
  taps.stop();
  cleanup();
  vi.useRealTimers();
  vi.restoreAllMocks();
});

it("counts a tap on an icon once, before the action runs, and lets the action answer it", () => {
  expect(taps.recent()).toBe(false);
  const action = vi.fn(() => {
    expect(taps.recent()).toBe(true);
    taps.effect();
  });
  render(<IconButton icon={Paperclip} label="Attach" onClick={action} />);
  const icon = screen.getByRole("button").querySelector("svg")!;
  fireEvent.pointerDown(icon, touch);
  fireEvent.pointerUp(icon, touch);
  fireEvent.click(icon);
  expect(action).toHaveBeenCalledOnce();
  expect(taps.recent()).toBe(true);
  wait();
  expect(taps.recent()).toBe(false);
  expect(events).toEqual([{ kind: "tap", control: "Attach", role: "button" }]);
});

it("recognizes a disabled button even without a browser click, and an unavailable radio row", () => {
  render(<><Button disabled>Send</Button><ListRow title="Unavailable option" checked={false} disabled /></>);
  const label = screen.getByText("Send");
  fireEvent.pointerDown(label, touch);
  fireEvent.pointerUp(label, touch);
  wait(800);
  expect(trouble()).toEqual([]);
  wait(300);
  fireEvent.click(screen.getByRole("radio"));
  wait();
  expect(events).toEqual([
    { kind: "tap", control: "Send", role: "button" },
    { kind: "tap_nothing", control: "Send", role: "button", why: "disabled" },
    { kind: "tap", control: "", role: "radio" },
    { kind: "tap_nothing", control: "", role: "radio", why: "disabled" },
  ]);
});

it("does not confuse decorative tap feedback or a ticking clock with a response", () => {
  render(<><Button variant="primary">Retry</Button><time>now</time></>);
  const retry = screen.getByRole("button");
  fireEvent.click(retry);
  retry.style.setProperty("--reach-x", "4px");
  retry.dataset.reach = "1";
  const release = document.createElement("div");
  release.className = "release";
  document.body.append(release);
  fireEvent(release, new Event("toggle"));
  screen.getByText("now").firstChild!.nodeValue = "1 s";
  wait();
  release.remove();
  expect(trouble()).toEqual([{ kind: "tap_nothing", control: "Retry", role: "button", why: "no_change" }]);
});

it("reports one burst on the same inert control, not a double tap or separate buttons sharing a name", () => {
  render(<><Button>Retry</Button><Button>Retry</Button></>);
  const [a, b] = screen.getAllByRole("button");
  fireEvent.click(a!);
  wait(130);
  fireEvent.click(a!);
  wait();
  expect(trouble()).toEqual([]);
  fireEvent.click(b!);
  for (let i = 1; i <= 4; i++) {
    wait(175);
    fireEvent.click(a!, { detail: i });
  }
  expect(trouble()).toEqual([]);
  wait();
  expect(trouble()).toEqual([{ kind: "tap_repeated", control: "Retry", count: 4, within_ms: 525 }]);
});

it("doesn't diagnose a burst before its last tap has had time to work", () => {
  render(<Button>Retry</Button>);
  const button = screen.getByRole("button");
  for (let i = 0; i < 3; i++) fireEvent.click(button);
  wait(750);
  taps.effect();
  wait();
  expect(events.map(e => e.kind)).toEqual(["tap", "tap", "tap"]);
});

it("excludes holds, drags, cancelled gestures and deliberate repeat controls", () => {
  render(<><Button>Retry</Button><IconButton icon={Plus} label="One more" /></>);
  const retry = screen.getByText("Retry");
  fireEvent.pointerDown(retry, touch);
  wait(550);
  fireEvent.pointerUp(retry, touch);
  fireEvent.click(retry);
  wait();
  fireEvent.pointerDown(retry, touch);
  fireEvent.pointerUp(retry, { ...touch, clientX: 90 });
  fireEvent.click(retry);
  wait();
  fireEvent.pointerDown(retry, touch);
  fireEvent.pointerCancel(retry, touch);
  wait();
  expect(events).toEqual([]);
  const more = screen.getByRole("button", { name: "One more" });
  for (let i = 0; i < 5; i++) fireEvent.click(more);
  wait();
  expect(trouble()).toEqual([]);
});

it("excludes the task limit stepper even when its accessible name varies with the setting", () => {
  render(<div className="auto-start-setting__stepper"><button aria-label="More running at once">+</button></div>);
  const more = screen.getByRole("button");
  for (let i = 0; i < 3; i++) fireEvent.click(more);
  wait();
  expect(trouble()).toEqual([]);
});

it("doesn't call a selection or a sheet opening or closing an inert tap", async () => {
  HTMLDialogElement.prototype.showModal = function () { this.open = true; };
  HTMLDialogElement.prototype.close = function () { this.open = false; };
  vi.spyOn(history, "pushState").mockImplementation(() => {});
  vi.spyOn(history, "back").mockImplementation(() => window.dispatchEvent(new PopStateEvent("popstate")));
  function Choices() {
    const [open, setOpen] = useState(false), [chosen, setChosen] = useState(false);
    return <>
      <Button onClick={() => setOpen(true)}>More</Button>
      <Sheet open={open} title="Options" onClose={() => setOpen(false)}>
        <Chip selected={chosen} onClick={() => setChosen(!chosen)}>Summary</Chip>
      </Sheet>
    </>;
  }
  render(<Choices />);
  fireEvent.click(screen.getByText("More"));
  await Promise.resolve();
  wait();
  for (let i = 0; i < 3; i++) fireEvent.click(screen.getByText("Summary"));
  expect(screen.getByRole("button", { name: "Summary" }).getAttribute("aria-pressed")).toBe("true");
  wait();
  fireEvent.click(screen.getByRole("button", { name: "Close" }));
  wait();
  expect(screen.queryByRole("dialog")).toBeNull();
  expect(events).toHaveLength(5);
  expect(trouble()).toEqual([]);
});

it("accepts a field gaining focus, scrolling, screen or control changes, navigation and early requests", () => {
  render(<><Button>Open</Button><textarea /><p>Before</p></>);
  const open = screen.getByRole("button"), field = screen.getByRole("textbox"), content = screen.getByText("Before");
  for (const respond of [
    () => field.focus(),
    () => fireEvent.scroll(content),
    () => { content.firstChild!.nodeValue = "After"; },
    () => { content.style.display = "none"; },
    () => { open.setAttribute("aria-expanded", "true"); },
    () => { open.setAttribute("disabled", ""); open.removeAttribute("disabled"); },
    () => { route = "/work"; },
  ]) {
    fireEvent.click(open);
    respond();
    wait();
  }
  fireEvent.pointerDown(open, touch);
  taps.effect();
  fireEvent.pointerUp(open, touch);
  fireEvent.click(open);
  wait();
  expect(events).toHaveLength(8);
  expect(trouble()).toEqual([]);
});

it("leaves no observer or timer running when idle, and stop cancels pending checks and listeners", () => {
  const observe = vi.spyOn(MutationObserver.prototype, "observe");
  const disconnect = vi.spyOn(MutationObserver.prototype, "disconnect");
  render(<Button>Save</Button>);
  const save = screen.getByRole("button");
  expect(observe).not.toHaveBeenCalled();
  expect(vi.getTimerCount()).toBe(0);
  fireEvent.click(save);
  expect(observe).toHaveBeenCalled();
  taps.stop();
  expect(disconnect).toHaveBeenCalled();
  expect(vi.getTimerCount()).toBe(0);
  fireEvent.click(save);
  wait();
  expect(events).toEqual([{ kind: "tap", control: "Save", role: "button" }]);
});
