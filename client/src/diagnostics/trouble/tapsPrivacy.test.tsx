// SPDX-License-Identifier: Apache-2.0
import { cleanup, fireEvent, render } from "@testing-library/react";
import { Paperclip } from "lucide-react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { Button, IconButton } from "../../design/Button";
import { ListRow } from "../../design/ListRow";
import { watchTaps, type TapEvent } from "./taps";

let events: TapEvent[], taps: ReturnType<typeof watchTaps>, route: string;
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

it("uses whole, fixed app labels only, never the surrounding row, field, text, or a supplied role", () => {
  const unknownLabel = "Send draft", fromUser = "Private text";
  const { container } = render(<>
    <IconButton label={unknownLabel} icon={Paperclip} />
    <ListRow title="Private title" subtitle="Private subtitle" onClick={() => {}} />
    <Button aria-labelledby="field">Send</Button>
    <Button role="private-role" title="Private title">{fromUser}</Button>
    <Button aria-label={"x".repeat(81)}>Send</Button>
    <textarea id="field" defaultValue="Private draft" />
    <input type="password" defaultValue="Private input" />
  </>);
  const read = vi.fn(() => "unavailable");
  for (const node of container.querySelectorAll("*")) {
    for (const key of ["textContent", "innerText", "innerHTML", "value", "title", "ariaLabel"]) {
      Object.defineProperty(node, key, { configurable: true, get: read });
    }
  }
  for (const button of container.querySelectorAll("button")) {
    fireEvent.click(button);
    vi.advanceTimersByTime(1100);
  }
  expect(read).not.toHaveBeenCalled();
  expect(events.filter(e => e.kind === "tap")).toEqual(Array(5).fill({ kind: "tap", role: "button", control: "" }));
  expect(events.every(e => e.control === "")).toBe(true);
});

it("does not look for a name on private screens, an unfamiliar screen, or secret controls over a chat", () => {
  const { container } = render(<>
    <Button>Send</Button>
    <div className="control-unlock"><Button>Cancel</Button></div>
    <div className="welcome"><Button>Back</Button></div>
    <div className="terminal-screen"><Button>Close</Button></div>
    <div className="control-screen"><Button>Open</Button></div>
    <form><input type="password" /><Button>Save</Button></form>
    <dialog open><input autoComplete="one-time-code" /><Button>Continue</Button></dialog>
  </>);
  const [send, ...others] = container.querySelectorAll("button");
  const labels = vi.spyOn(send!, "getAttributeNode");
  const places = ["/desktop", "/control", "/computer_use", "/terminal", "/welcome", "/pairing", "/agent_logins", "/accounts", "/sign_in", "/file", "/unknown"];
  for (route of places) fireEvent.click(send!);
  expect(labels).not.toHaveBeenCalledWith("aria-label");
  route = "/talk";
  for (const other of others) fireEvent.click(other);
  expect(events).toEqual(Array(places.length + others.length).fill({ kind: "tap", role: "button", control: "" }));
});

it("keeps repeated anonymous taps anonymous without merging different targets", () => {
  const fromUser = "Open private document";
  const { container } = render(<Button aria-label={fromUser}>Open</Button>);
  const button = container.querySelector("button")!;
  for (let i = 0; i < 3; i++) fireEvent.click(button);
  vi.advanceTimersByTime(1100);
  expect(events.at(-1)).toEqual({ kind: "tap_repeated", control: "", count: 3, within_ms: 0 });
});

it("labels app-authored controls not on the old list without identifying identical data-driven copy", () => {
  const fromUser = (s: string) => s;
  const { container } = render(<>
    <Button>Review next result</Button>
    <Button>{fromUser("Send")}</Button>
    <ListRow title={fromUser("Send")} onClick={() => {}} />
    <button aria-label={fromUser("Open")}>Open</button>
  </>);
  for (const button of container.querySelectorAll("button")) fireEvent.click(button);
  expect(events.filter(e => e.kind === "tap").map(e => e.control)).toEqual(["Review next result", "", "", ""]);
});
