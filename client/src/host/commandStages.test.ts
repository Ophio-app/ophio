// SPDX-License-Identifier: Apache-2.0
//
// A phone with Manage access hears of every command the computer runs, not
// only its own. The stages of its own commands stay; the rest are bounded.
import { afterEach, beforeEach, expect, it } from "vitest";
import { allGrants } from "../dev/sim/host";
import * as fx from "../dev/sim/scenario";
import { snapshot } from "../platform/lifecycle.fixtures";
import type { ClientFrame, QueryData, ServerFrame } from "../protocol/types";
import { MAX_OTHER_COMMAND_STAGES } from "../state/projection";
import type { ControlLink, LinkEvent } from "./link";
import { HostSession } from "./session";

class ScriptedLink implements ControlLink {
  sent: ClientFrame[] = [];
  #listener: ((e: LinkEvent) => void) | undefined;
  connect() {}
  disconnect() {}
  send(frame: ClientFrame) {
    this.sent.push(frame);
    return true;
  }
  listen(listener: (e: LinkEvent) => void) {
    this.#listener = listener;
    return () => { this.#listener = undefined; };
  }
  frame(frame: ServerFrame) {
    this.#listener?.({ type: "frame", frame });
  }
  answer(data: QueryData) {
    const query = this.sent.findLast((f) => f.type === "query" && f.query.kind === data.kind);
    if (query?.type !== "query") throw new Error(`No ${data.kind} query`);
    this.frame({ type: "query_result", query_id: query.query_id, result: { Ok: data } });
  }
  authenticate() {
    const snap = snapshot();
    this.#listener?.({ type: "authenticated", challenge: { selected: { major: 1, minor: 0 }, host_id: snap.host.host_id, boot_epoch: fx.ids.boot, server_nonce: "fixture" },
      auth: { host_id: snap.host.host_id, device_id: fx.ids.device, grants: allGrants, capabilities: fx.capabilities(), companion_version: "test", journal_head: 0 } });
  }
}

const flush = async () => { for (let i = 0; i < 5; i++) await Promise.resolve(); };
let link: ScriptedLink;
let session: HostSession;
beforeEach(async () => {
  localStorage.clear();
  link = new ScriptedLink();
  session = new HostSession("stages", link);
  session.start();
  link.authenticate();
  link.answer({ kind: "snapshot", ...snapshot() });
  await flush();
  link.frame({ type: "caught_up", head: 0 });
});
afterEach(() => session.stop());

const progress = (seq: number, id: string): ServerFrame => ({ type: "event", seq, at: seq, source: { kind: "companion" }, provenance: "native",
  event: { type: "command_progress", command_id: id, stage: "observed", detail: null } });

it("keeps this phone's own command stages and only the newest of every other command", () => {
  void session.command({ command: "capture_target", target_id: "display" }).catch(() => undefined);
  const mine = link.sent.findLast((f) => f.type === "command")!;
  if (mine.type !== "command") throw new Error("No command sent");
  link.frame(progress(1, mine.command_id));
  const others = MAX_OTHER_COMMAND_STAGES * 3;
  for (let i = 0; i < others; i++) link.frame(progress(i + 2, `other-${i}`));
  const stages = session.state.get().commandStages;
  expect(Object.keys(stages)).toHaveLength(MAX_OTHER_COMMAND_STAGES + 1);
  expect(stages[mine.command_id]?.stage).toBe("observed");
  expect(stages[`other-${others - 1}`]).toBeDefined();
  expect(stages["other-0"]).toBeUndefined();
});
