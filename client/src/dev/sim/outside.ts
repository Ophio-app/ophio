// SPDX-License-Identifier: Apache-2.0
import type { ContinueOutside, OutsideConversation, OutsideConversations, OutsideMessage, OutsidePreview, OutsideProject, Project, ProjectId } from "../../protocol/types";
import { ids } from "./scenario";

const MINUTE = 60_000;
const NOTES = "/home/sam/Projects/field-notes";
const TIDE = "/home/sam/Projects/tidewater-api";
const MAPS = "/home/sam/Projects/trail-maps";
const OTHER_PROJECTS: OutsideProject[] = [
  { host_path: MAPS, name: "trail-maps", source: "t3_code" },
  { host_path: "/home/sam/Projects/seed-library", name: "seed-library", source: "t3_code" },
];

type Seed = Omit<OutsideConversation, "project_id" | "last_activity">;

function history(now: number): OutsidePreview[] {
  const thread = (seed: Seed, ago: number, turns: string[]): OutsidePreview => {
    const last_activity = now - ago * MINUTE;
    return {
      conversation: { ...seed, project_id: null, last_activity },
      messages: turns.map((text, index): OutsideMessage => ({
        role: index % 2 === 0 ? "person" : "agent", text, at: last_activity - (turns.length - 1 - index) * MINUTE,
      })),
      truncated: false,
    };
  };
  return [
    thread({
      harness: "claude_code", native_session: "80e2579a-90e3-40e1-bde0-614fe04bc124", title: "Make offline notes sync reliably",
      cwd: NOTES, source: "t3_code", branch: "main", busy: true, status: "working",
      open_link: "t3code://thread/29f19846-515e-4281-ad21-f875681135ea",
    }, 2, [
      "Two notes I wrote offline synced in the wrong order. Can you find out why without changing anything yet?",
      "Both notes got the same timestamp when the queue replayed. I’m checking where the original order is lost.",
      "Please check what happens if the phone reconnects halfway through a batch, too.",
      "A partial retry can replay the same batch. I’m checking whether the existing note IDs are enough to sort and deduplicate it.",
    ]),
    thread({
      harness: "codex", native_session: "019ce635-399a-7b54-8e4f-d980c4a1789c", title: "Trace duplicate tags in exports",
      cwd: NOTES, source: "terminal", branch: "main", busy: false,
    }, 9, [
      "Why does the Markdown export list both ‘Birds’ and ‘birds’ as tags?",
      "The export groups tags by display text. The editor groups them by tag ID, so it already knows they’re one tag. I haven’t changed any files.",
    ]),
    thread({
      harness: "codex", native_session: "019ce635-399a-7b54-8e4f-d980c4a1789d", title: "Check the new import preview",
      cwd: "/home/sam/.t3/worktrees/field-notes/import-preview", repository_project_id: ids.pNotes,
      source: "t3_code", branch: "feat/import-preview", busy: false, status: "finished",
    }, 18, [
      "Check the preview with a CSV where one row has no date and two rows share a title.",
      "Both titles appear separately. The undated row shows a warning and stays unchecked before import.",
    ]),
    thread({
      harness: "claude_code", native_session: "b6b35600-4256-495b-ad83-0d428eb79c21", title: "Decide how long to retry a webhook",
      cwd: TIDE, source: "t3_code", branch: "fix/retry-flake", busy: true, status: "waiting_for_you",
      open_link: "t3code://thread/dfccc050-1c35-4c2a-8b07-010f2935417e",
    }, 25, [
      "Compare a five-minute retry window with a fifteen-minute one for delayed webhooks.",
      "Five minutes keeps the queue smaller. Fifteen covers the brief outages in our fixtures. Which limit should I use in the test?",
    ]),
    thread({
      harness: "claude_code", native_session: "4f8329bb-c47b-40ee-9dad-183f58927898", title: "Clean up trail marker labels",
      cwd: MAPS, source: "t3_code", branch: "main", busy: false, status: "finished",
    }, 43, [
      "Can you check where the map gets the short labels for trail markers?",
      "They come from the route data’s short name. Only the bridge and the north entrance still use fallback labels.",
    ]),
  ];
}

export class OutsideSim {
  #history: OutsidePreview[];

  constructor(now: number) { this.#history = history(now); }

  #conversation(seed: OutsideConversation, projects: Project[]): OutsideConversation {
    const { repository_project_id, ...conversation } = seed;
    const project_id = projects.find((project) => !project.one_off && project.host_path === seed.cwd)?.project_id ?? null;
    const repository = repository_project_id && projects.some((project) => project.project_id === repository_project_id);
    return { ...conversation, project_id, ...(!project_id && repository ? { repository_project_id } : {}) };
  }

  list(projects: Project[], projectId?: ProjectId): OutsideConversations {
    const conversations = this.#history.map(({ conversation }) => this.#conversation(conversation, projects))
      .filter((entry) => !projectId || entry.project_id === projectId || entry.repository_project_id === projectId);
    const other_projects = projectId ? [] : OTHER_PROJECTS.filter((outside) =>
      !projects.some((project) => !project.one_off && project.host_path === outside.host_path));
    return { checked_at: Date.now(), conversations, ...(other_projects.length ? { other_projects: structuredClone(other_projects) } : {}), error: null };
  }

  preview(key: ContinueOutside, projects: Project[], before?: number): OutsidePreview | undefined {
    const entry = this.#history.find(({ conversation }) => conversation.harness === key.harness && conversation.native_session === key.native_session);
    if (!entry) return undefined;
    return {
      conversation: this.#conversation(entry.conversation, projects),
      messages: structuredClone(entry.messages.filter(({ at }) => before === undefined || (at !== null && at < before))),
      truncated: entry.truncated,
    };
  }
}
