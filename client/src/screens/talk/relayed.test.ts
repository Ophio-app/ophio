// SPDX-License-Identifier: Apache-2.0
import { describe, expect, it } from "vitest";
import { relayed } from "./relayed";

describe("what the computer sends an agent", () => {
  it("names who answered and what was asked, and keeps the answer whole", () => {
    expect(relayed("Planner answered what you asked in “Check the “login” page”:\n\n**Two things** to fix.\n\n1. One")).toEqual({
      kind: "answer", title: "Planner answered", about: "Check the “login” page", body: "**Two things** to fix.\n\n1. One",
    });
  });
  it("says how a question ended without an answer", () => {
    const end = " Carry on without it, or ask again.";
    expect(relayed(`Planner finished what you asked in “Login” without an answer.${end}`)).toMatchObject({ title: "Planner finished without an answer", about: "Login", body: null });
    expect(relayed(`Planner couldn't answer what you asked in “Login”: it was stopped.${end}`)).toMatchObject({ title: "Planner was stopped before answering" });
    expect(relayed(`Planner couldn't answer what you asked in “Login”: it failed.${end}`)).toMatchObject({ title: "Planner couldn’t answer" });
  });
  it("shows a reminder by its reason, without the words meant for the agent", () => {
    const rest = "\nCheck on it now. If it still isn't ready, call wake_me again and end your turn; otherwise carry on.";
    expect(relayed(`You asked Ophio to wake you: the build${rest}`)).toEqual({ kind: "reminder", title: "Reminder", about: "the build", body: null });
    const long = "The release build should be signed by now, so check whether both files are there";
    expect(relayed(`You asked Ophio to wake you: ${long}${rest}`)).toMatchObject({ about: long, body: long });
  });
  it("leaves the person's own words alone", () => {
    expect(relayed("Planner answered what you asked, right?")).toBeNull();
    expect(relayed("You asked Ophio to wake me")).toBeNull();
    expect(relayed("")).toBeNull();
  });
});
