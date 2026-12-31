// SPDX-License-Identifier: Apache-2.0
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { StatusBadge, StatusMark } from "./StatusMark";
import { StateLine, type DeliveryPhase } from "./StateLine";
import { connectionKind } from "../shell/freshness";

afterEach(() => { cleanup(); vi.useRealTimers(); });

it("keeps the full status in the enclosing button's name without announcing the number twice", () => {
  const { rerender } = render(<button>Build <StatusBadge label="Checking… · 2 of 4" /></button>);
  const row = screen.getByRole("button", { name: "Build Checking… · 2 of 4" });
  expect(row.querySelector('[data-status="checking"] > span[aria-hidden]')?.textContent).toBe("2 of 4");
  rerender(<button>Build <StatusMark kind="working" muted label="2 working" count={2} /></button>);
  expect(screen.getByRole("button", { name: "Build 2 working" }).querySelector(".status-mark--quiet")).toBeTruthy();
});

it("shows working helpers as their own mark with how many", () => {
  render(<button>Build <StatusBadge label="4 helpers working" /></button>);
  const row = screen.getByRole("button", { name: "Build 4 helpers working" });
  expect(row.querySelector('[data-status="helpers"] > span[aria-hidden]')?.textContent).toBe("4");
});

it("never collapses a qualified or unfamiliar outcome into a positive mark", () => {
  const { container } = render(<><StatusBadge label="Finished, needs a look" /><StatusBadge label="Waiting to start · not in Next up" /></>);
  expect(container.querySelector(".status-mark")).toBeNull();
  expect(container.querySelectorAll(".pill")).toHaveLength(2);
  expect(connectionKind("Update needed")).toBeUndefined();
  expect(connectionKind("Checking…")).toBe("checking");
});

it("uses different shapes, even with no color, for different stages and priorities", () => {
  const kinds = ["working", "helpers", "agent", "starting", "started", "waiting", "queued", "blocked", "attention", "question", "syncing", "low", "medium", "high"] as const;
  const { container } = render(<>{kinds.map(kind => <StatusMark key={kind} kind={kind} label={kind} />)}</>);
  expect(new Set([...container.querySelectorAll("svg")].map(icon => icon.innerHTML)).size).toBe(kinds.length);
});

it("explains a held mark without activating its row, but leaves taps and scrolling alone", () => {
  vi.useFakeTimers();
  const open = vi.fn();
  const { container } = render(<button onClick={open}><StatusMark kind="syncing" label="Catching up" /></button>);
  const mark = container.querySelector(".status-mark")!;
  const touch = { isPrimary: true, pointerType: "touch", clientX: 12, clientY: 80 };
  fireEvent.pointerDown(mark, touch);
  act(() => vi.advanceTimersByTime(500));
  expect(container.querySelector(".status-hint")?.textContent).toBe("Catching up");
  fireEvent.pointerUp(mark, touch);
  fireEvent.click(mark, { detail: 1 });
  expect(open).not.toHaveBeenCalled();
  fireEvent.pointerDown(mark, touch);
  fireEvent.pointerUp(mark, touch);
  fireEvent.click(mark, { detail: 1 });
  expect(open).toHaveBeenCalledOnce();
  fireEvent.pointerDown(mark, touch);
  fireEvent.pointerMove(mark, { ...touch, clientY: 110 });
  act(() => vi.advanceTimersByTime(500));
  expect(container.querySelector(".status-hint")).toBeNull();
});

it.each<[DeliveryPhase, string, string]>([
  ["saved_on_phone", "local", "Saved on this device"], ["sending", "sending", "Sending"],
  ["host_accepted", "sent", "Sent to studio"], ["waiting_in_next_up", "queued", "Waiting in Next up"],
  ["queued_for_boundary", "waiting", "Waiting for the next turn"], ["native_delivered", "delivered", "Delivered to the agent"],
  ["saved_on_computer", "saved", "Saved on studio"],
])("keeps the exact delivery fact for %s", (phase, kind, label) => {
  render(<StateLine phase={phase} computer="studio" />);
  const line = screen.getByRole("status");
  expect(line.querySelector(`[data-status="${kind}"] .visually-hidden`)?.textContent).toBe(label);
  if (label.endsWith("studio")) expect(line.querySelector("bdi")?.textContent).toBe("studio");
});

it.each(["unknown", "agent_unconfirmed", "not_delivered", "arrived_late", "rejected", "failed"] as const)("keeps a visible explanation for %s", phase => {
  render(<StateLine phase={phase} computer="studio" />);
  const line = screen.getByRole("status");
  expect(line.querySelector(".status-mark + span")?.textContent).toBe(line.querySelector(".status-mark")?.getAttribute("title"));
  expect(!!screen.queryByRole("button", { name: "Report" })).toBe(["rejected", "failed", "not_delivered"].includes(phase));
});
