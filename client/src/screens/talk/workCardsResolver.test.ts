// SPDX-License-Identifier: Apache-2.0

import { describe, expect, it } from "vitest";
import type { Project } from "../../protocol/types";
import { places, type Suggestion } from "./workCards";

const project = (project_id: string, name: string, host_path: string): Project => ({
  project_id, name, host_path, default_harness: null, default_model: null, default_effort: null,
  active_writer: null, vcs: null, created_at: 0,
});
const chat = project("chat", "Chat", "/home/sam/chat");
const card: Suggestion = { title: "Find it", brief: "Look up the answer.", mode: "ask" };
const resolve = (changes: string | null, read: string[], ...projects: Project[]) => places(
  { ...card, needs: { changes, read, internet: false, local_network: false, whole_computer: false, desktop: false } },
  chat,
  Object.fromEntries([chat, ...projects].map((p) => [p.project_id, p])),
);

describe("work-card project references", () => {
  it("keeps the chat project for old cards and for blank change targets", () => {
    expect(places(card, chat, {})).toEqual({ target: chat, read: [], unknown: [] });
    expect(resolve(null, [])).toEqual({ target: chat, read: [], unknown: [] });
    expect(resolve(" \t ", [])).toEqual({ target: chat, read: [], unknown: [] });
  });

  it("still trims names on both sides and ignores case, but preserves interior spaces", () => {
    const other = project("other", "  Café  Index\t", "/home/sam/other");
    expect(resolve(" café  INDEX ", [" café index "], other)).toEqual({
      target: other, read: [], unknown: [" café index "],
    });
  });

  it("matches absolute POSIX paths by target and read, with trailing slashes on either side", () => {
    const other = project("other", "Other", "/home/sam/Other Folder/");
    const docs = project("docs", "Docs", "/home/sam/docs");
    expect(resolve("/home/sam/Other Folder", ["/home/sam/docs///"], other, docs)).toEqual({
      target: other, read: [docs], unknown: [],
    });
  });

  it("keeps the POSIX root and does not rewrite case or literal backslashes", () => {
    const root = project("root", "Root", "/");
    const other = project("other", "Other", "/home/sam/Other\\Folder");
    const unknown = ["/home/sam/other\\folder", "/home/sam/Other/Folder"];
    expect(resolve("///", [other.host_path, ...unknown], root, other)).toEqual({
      target: root, read: [other], unknown,
    });
  });

  it("matches Windows drive paths regardless of ASCII case or slash direction", () => {
    const other = project("other", "Other", "D:\\Projects\\Other\\");
    const root = project("root", "Root", "E:\\");
    expect(resolve("d:/projects/OTHER///", ["e:/"], other, root)).toEqual({
      target: other, read: [root], unknown: [],
    });
  });

  it("matches UNC share roots and folders with either slash direction", () => {
    const share = project("share", "Share", "\\\\SERVER\\Share\\");
    const docs = project("docs", "Docs", "//SERVER/Share/Docs/");
    expect(resolve("//server/SHARE", ["\\\\server\\share\\docs\\"], share, docs)).toEqual({
      target: share, read: [docs], unknown: [],
    });
  });

  it("does not fold non-ASCII Windows path characters", () => {
    const other = project("other", "Other", "D:\\Projects\\CAFÉ");
    expect(resolve("d:/projects/cafÉ", ["d:/projects/café"], other)).toEqual({
      target: other, read: [], unknown: ["d:/projects/café"],
    });
  });

  it("never resolves relative paths or rewrites dot segments or repeated inner slashes", () => {
    const other = project("other", "Other", "/home/sam/other");
    const windows = project("windows", "Windows", "D:/Projects/Other");
    const relative = project("relative", "Relative", "folder/other");
    const driveRelative = project("drive-relative", "Drive Relative", "D:Other");
    const incompleteShare = project("incomplete-share", "Incomplete Share", "\\\\server");
    const unknown = [
      "folder/other", "D:Other", "\\Projects\\Other", "\\\\server", "/home/sam/./other",
      "/home/sam/chat/../other", "/home/sam//other", "D:/Projects/./Other", "D:/Projects/Chat/../Other",
    ];
    expect(resolve(null, unknown, other, windows, relative, driveRelative, incompleteShare)).toEqual({
      target: chat, read: [], unknown,
    });
  });

  it("refuses a reference that names one project and matches a different project's path", () => {
    const other = project("other", "Other", "/home/sam/other");
    const byName = project("name", other.host_path, "/home/sam/name");
    expect(resolve(other.host_path, [other.host_path], other, byName)).toEqual({
      target: null, read: [], unknown: [other.host_path, other.host_path],
    });
  });

  it("refuses two projects with the same normalized path or name", () => {
    const first = project("first", " Shared Name ", "D:\\Projects\\Shared\\");
    const second = project("second", "shared name", "d:/projects/shared");
    expect(resolve("D:/Projects/Shared", ["Shared Name"], first, second)).toEqual({
      target: null, read: [], unknown: ["D:/Projects/Shared", "Shared Name"],
    });
  });

  it("counts one project only once when its name and path both match", () => {
    const other = project("other", "/home/sam/other", "/home/sam/other/");
    expect(resolve(other.name, [other.name, other.host_path], other)).toEqual({
      target: other, read: [], unknown: [],
    });
  });

  it("lists each read project once regardless of alias and never lists the target", () => {
    const other = project("other", "Other", "/home/sam/other");
    expect(resolve(null, [chat.host_path, "Chat", "Other", other.host_path, "other"], other)).toEqual({
      target: chat, read: [other], unknown: [],
    });
  });

  it("never resolves explicitly named one-off projects by name or path", () => {
    const oneOff = { ...project("one-off", "One-off", "/home/sam/one-off"), one_off: true };
    expect(resolve(oneOff.host_path, [oneOff.name], oneOff)).toEqual({
      target: null, read: [], unknown: [oneOff.host_path, oneOff.name],
    });
  });
});
