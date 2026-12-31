// SPDX-License-Identifier: Apache-2.0
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { AppProvider, type App } from "../../app/context";
import { UiStore } from "../../app/ui";
import { createSimPlatform } from "../../dev/sim/platform";
import { HostSession } from "../../host/session";
import type { RunReport } from "../../protocol/types";
import { draftAnswer, resetAnswering } from "./answering";
import { Answers } from "./Answers";
import { askedQuestions } from "./questions";

const ask = "Shall I publish the harvest page?";
const questions = askedQuestions({ status: "needs_you", questions: [ask], remaining: [], new_work: [] } as RunReport);
let app: App;
beforeEach(async () => {
  localStorage.clear(); resetAnswering();
  const platform = createSimPlatform(), profile = (await platform.profiles())[0]!;
  const session = new HostSession(profile.profileId, platform.control(profile.profileId));
  app = { platform, profile, profiles: [profile], session, ui: new UiStore(profile.profileId), switchTo: vi.fn(), pairAnother: vi.fn(), rename: vi.fn(), forget: async () => {} };
});
afterEach(() => { cleanup(); app.ui.retire(); window.__sim?.host.dispose(); });

it("sends a tap with the person's own words only where those words are on screen", async () => {
  const tap = async (composerBelow: boolean) => {
    cleanup(); resetAnswering(); localStorage.clear();
    draftAnswer("run", ask, { own: "But tell Priya first" });
    const onSend = vi.fn(async (_text: string) => null);
    render(<AppProvider app={app}><Answers runId="run" questions={questions} composerBelow={composerBelow} onSend={onSend} /></AppProvider>);
    await act(async () => { fireEvent.click(screen.getByRole("button", { name: /^Yes/ })); });
    return onSend.mock.calls[0]![0];
  };
  expect(await tap(false)).toBe(`“${ask}” Yes. But tell Priya first`);
  expect(await tap(true)).toBe(`“${ask}” Yes.`);
});

it("doesn't say an answer wasn't sent when it may have arrived", async () => {
  const refused = async (unsure: boolean) => {
    cleanup(); resetAnswering(); localStorage.clear();
    const onSend = async () => ({ detail: "The connection dropped.", unsure });
    render(<AppProvider app={app}><Answers runId="run" questions={questions} composerBelow={false} onSend={onSend} /></AppProvider>);
    await act(async () => { fireEvent.click(screen.getByRole("button", { name: /^Yes/ })); });
    return screen.getByRole("alert").textContent;
  };
  expect(await refused(false)).toBe("It wasn’t sent. The connection dropped.");
  expect(await refused(true)).toBe("The connection dropped.");
});
