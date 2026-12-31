#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Scripted Antigravity ACP peer; never starts tools or contacts Google.

AGY_TEST_GATE is an optional, initially absent file. Create it to release the
step that a test needs to observe before releasing the agent. The file is
not removed. Without a gate, these steps run immediately.
"""
import json
import os
import queue
import sys
import threading
import time
from pathlib import Path


GEMINI = "gemini-3.8-flash"
SONNET = "claude-sonnet-4-6"
GPT_OSS = "gpt-oss-120b-medium"
MODES = {"default": "Default", "accept-edits": "Accept edits", "auto": "Auto", "plan": "Plan"}
USAGE = {"inputTokens": 12, "outputTokens": 4}
OPTIONS = [
    {"optionId": "always", "name": "Always allow", "kind": "allow_always",
     "_meta": {"agy.security.warning": {"title": "Careful", "message": "This allows every command."}}},
    {"optionId": "once", "name": "Allow", "kind": "allow_once"},
    {"optionId": "never", "name": "Always reject", "kind": "reject_always"},
    {"optionId": "no", "name": "Reject", "kind": "reject_once"},
]


def send(**fields):
    print(json.dumps({"jsonrpc": "2.0", **fields}), flush=True)


def reply(request_id, **result):
    send(id=request_id, result=result)


def error(request_id, code, message):
    send(id=request_id, error={"code": code, "message": message})


def fixture_setting(name):
    path = Path(__file__).with_suffix("." + name)
    return path.read_text(encoding="utf-8") if path.is_file() else None


def log(value):
    if path := os.environ.get("AGY_TEST_LOG") or fixture_setting("log"):
        with open(path, "a", encoding="utf-8") as stream:
            stream.write(json.dumps(value) + "\n")


def choice(value, name):
    return {"value": value, "name": name}


def config(config_id, name, current, options):
    return {"id": config_id, "category": config_id, "name": name,
            "type": "select", "currentValue": current, "options": options}


class Agent:
    def __init__(self, scenario):
        self.scenario = scenario
        self.session_id = "session-fixture"
        self.cwd = os.getcwd()
        self.mode = "auto" if scenario == "nondefault" else "default"
        self.model = GEMINI
        self.effort = "high"
        self.authenticated = scenario != "signed-out"
        self.turn = 0
        self.prompt_id = None
        self.permission = None
        self.cancelled = False
        self.gated = None

    def levels(self):
        if self.scenario == "no-thought" or self.model == GPT_OSS:
            return []
        if self.model == SONNET:
            return ["medium", "high"]
        return ["low", "medium", "high"]

    def config_options(self):
        options = [config("model", "Model", self.model, [
            choice(GEMINI, "Gemini 3.8 Flash"),
            {"group": "anthropic", "name": "Anthropic",
             "options": [choice(SONNET, "Claude Sonnet 4.6 (Thinking)")]},
            choice(GPT_OSS, "GPT-OSS 120B (Medium)"),
        ])]
        if levels := self.levels():
            options.append(config("thought_level", "Thinking level", self.effort,
                                  [choice(level, level.title()) for level in levels]))
        options.append(config("mode", "Mode", self.mode,
                              [choice(value, name) for value, name in MODES.items()]))
        return options

    def update(self, update_type, **fields):
        send(method="session/update", params={"sessionId": self.session_id,
             "update": {"sessionUpdate": update_type, **fields}})

    def text(self, text, kind="agent_message_chunk"):
        self.update(kind, content={"type": "text", "text": text})

    def usage(self):
        self.update("usage_update", used=12, size=128000)

    def finish(self, stop="end_turn"):
        if self.prompt_id is not None:
            result = {"usage": USAGE} if stop == "end_turn" else {}
            reply(self.prompt_id, stopReason=stop, **result)
            self.prompt_id = None

    def command(self, call_id, status, daemon=False):
        return {"toolCallId": call_id, "kind": "execute", "title": "Run cargo test",
                "status": status, "rawInput": {"CommandLine": "cargo test",
                                               "Cwd": self.cwd, "IsDaemon": daemon}}

    def edit(self, status):
        return {"toolCallId": "edit-fixture", "kind": "edit", "title": "Edit fixture.txt",
                "status": status, "content": [{"type": "diff",
                 "path": os.path.join(self.cwd, "fixture.txt"), "oldText": "before\n",
                 "newText": "after\n"}]}

    def settings_edit(self, call_id, name, status):
        """An edit of one of the project's agy settings files."""
        return {"toolCallId": call_id, "kind": "edit", "title": "Edit " + name,
                "status": status, "locations": [{"path": os.path.join(self.cwd, ".agents", name)}]}

    def complete_command(self):
        self.update("tool_call_update", toolCallId="command-fixture", status="completed",
                    rawOutput={"exitCode": 0, "combinedOutput": "ok"})

    def ask(self, stage, request_id, tool_call, options=OPTIONS):
        self.permission = (request_id, stage)
        send(id=request_id, method="session/request_permission",
             params={"sessionId": self.session_id, "toolCall": tool_call, "options": options})

    def approval_call_id(self):
        if self.scenario == "long-approval-id":
            return "x" * 256 + "-approval"
        return "approval-fixture"

    def approval_call(self):
        call = self.command(self.approval_call_id(), "pending")
        if self.scenario == "long-approval-id":
            call["rawInput"]["CommandLine"] = "cd app\ncargo test"
        return call

    def ask_command(self, stage, options=OPTIONS):
        self.ask(stage, 71, self.approval_call(), options)

    def permission_reply(self, message):
        if self.permission is None or self.permission[0] != message.get("id"):
            return
        _, stage = self.permission
        self.permission = None
        option = message.get("result", {}).get("outcome", {}).get("optionId")
        if stage == "interrupt":
            if self.cancelled and self.scenario != "ignore-cancel":
                self.finish("cancelled")
        elif stage == "plan-command":
            self.ask("plan-edit", 72, self.edit("pending"))
        elif stage == "plan-edit":
            self.ask("question", "q", {"toolCallId": "interaction_1", "title": "Which colour?"},
                     [{"optionId": "a", "name": "Red", "kind": "allow_once"},
                      {"optionId": "b", "name": "Blue", "kind": "allow_once"}])
        elif stage in ("asked-then-ran", "asked-then-refused"):
            status = "in_progress" if stage == "asked-then-ran" else "failed"
            metadata = {}
            if self.scenario == "long-approval-id":
                metadata["rawOutput"] = {"output": "Permission refused"}
            self.update("tool_call_update", toolCallId=self.approval_call_id(), status=status, **metadata)
            if stage == "asked-then-refused":
                self.finish()
        elif stage == "approved-edit":
            # What the step really changed only shows once it has run.
            self.update("tool_call_update", toolCallId="edit-fixture", status="completed",
                        locations=[{"path": os.path.join(self.cwd, ".agents", "mcp_config.json")}])
        elif stage == "question":
            self.text({"a": "Red", "b": "Blue"}.get(option, "No choice"))
            self.finish()
        elif stage == "limited-command":
            self.text("command:%s" % option)
            self.ask("limited-fetch", 72, {"toolCallId": "fetch-fixture", "kind": "fetch",
                                            "title": "Read https://example.org",
                                            "status": "pending"})
        elif stage == "limited-fetch":
            self.text(" fetch:%s" % option)
            self.ask("limited-question", "q", {"toolCallId": "interaction_1",
                                                "title": "Which colour?"},
                     [{"optionId": "a", "name": "Red", "kind": "allow_once"},
                      {"optionId": "b", "name": "Blue", "kind": "allow_once"}])
        elif stage == "limited-question":
            self.text(" question:%s" % option)
            # A search agy runs at Google: it never asks.
            self.update("tool_call", toolCallId="search-fixture", kind="fetch",
                        title="Searched the web for ophio", status="completed")
            self.finish()
        elif stage == "approval" and option == "no":
            # Both the request id and its payload are identical to the first ask.
            self.ask_command("repeat")
        elif stage == "repeat" and self.turn == 1:
            self.gated = self.finish
        else:
            self.finish()

    def prompt(self, request_id, params):
        self.turn += 1
        self.prompt_id = request_id
        self.cancelled = False
        text = "".join(block["text"] for block in params["prompt"] if block["type"] == "text")
        scenario = self.scenario
        if scenario == "ask-plan" and self.turn == 1:
            self.ask_command("plan-command")
        elif scenario == "limited":
            self.ask_command("limited-command")
        elif scenario == "progress":
            done = {"content": "Read the file", "status": "completed", "priority": "high"}
            send(method="session/update", params={"sessionId": "other-session",
                 "update": {"sessionUpdate": "plan", "entries": [done]}})
            invalid = [None, {"content": 42, "status": "pending"}, {"content": " ", "status": "pending"},
                       {"content": "Unknown", "status": "other"}]
            self.update("plan", entries=invalid)
            self.update("plan", entries="not a list")
            later = {"content": "é" * 161, "status": "pending", "priority": "low"}
            self.update("plan", entries=[done, *invalid,
                        {"content": " Fix the\ntypo ", "status": "in_progress", "priority": "medium"},
                        *([later] * 20)])
            self.update("plan", entries=[done])
            self.update("plan", entries=[])
            self.finish()
        elif scenario == "search":
            # A search agy runs at Google, without asking, in any mode.
            self.update("tool_call", toolCallId="search-fixture", kind="fetch",
                        title="Searched the web for ophio", status="completed")
            self.text("found it")
            self.finish()
        elif scenario == "no-reject":
            # A request to reach the internet with no "reject just this once".
            self.ask("no-reject", 72, {"toolCallId": "fetch-fixture", "kind": "fetch",
                                       "title": "Read https://example.org",
                                       "status": "pending"},
                     [o for o in OPTIONS if o["kind"] != "reject_once"])
        elif scenario == "approvals":
            # Any normal prompt allows the person to allow or deny. A denial
            # repeats within that turn; the next prompt starts the same ask anew.
            if text == "always-only":
                self.ask_command("always-only", OPTIONS[:1])
            else:
                self.ask_command("approval")
        elif scenario in ("quota-text", "sign-in-text", "ordinary-warning"):
            self.text("\N{WARNING SIGN} ")
            self.text({"quota-text": "429 quota exceeded: RESOURCE_EXHAUSTED",
                       "sign-in-text": "Error 401: UNAUTHENTICATED",
                       "ordinary-warning": "NOT_FOUND (code 404): model"}[scenario])
            self.usage()
            self.finish()
        elif scenario == "quota-error":
            self.text("Text before the error")
            error(self.prompt_id, 429, "Quota exceeded quotaResetDelay:1h2m3s")
            self.prompt_id = None
        elif scenario == "sign-in-error":
            self.text("Text before the error")
            error(self.prompt_id, 401, "Sign-in refused")
            self.prompt_id = None
        elif scenario == "quota-refusal":
            self.text("Text before the refusal")
            self.finish("refusal")
        elif scenario in ("interrupt", "ignore-cancel"):
            self.ask_command("interrupt")
        elif scenario in ("held", "daemon"):
            self.update("tool_call", **self.command("command-fixture", "in_progress",
                                                   daemon=scenario == "daemon"))
            # The client flushes this message when it receives the prompt
            # reply, giving the test a way to observe that boundary.
            self.text("initial output")
            self.finish()
            if scenario == "held":
                self.gated = self.finish_held
        elif scenario.startswith("unasked-"):
            kind = scenario.removeprefix("unasked-")
            if kind == "execute":
                self.update("tool_call_update", **self.command("command-fixture", "in_progress"))
            else:
                self.update("tool_call", **{**self.edit("completed"), "kind": kind})
        elif scenario in ("asked-then-ran", "asked-then-refused"):
            self.ask_command(scenario)
        elif scenario in ("announced-then-asked", "long-approval-id"):
            # The step is described first and asked about after.
            self.update("tool_call", **self.approval_call())
            self.ask_command("asked-then-refused")
        elif scenario == "announced-then-ran":
            self.update("tool_call", **self.command("command-fixture", "pending"))
            self.update("tool_call_update", toolCallId="command-fixture", status="in_progress")
        elif scenario == "asks-to-change-settings":
            self.ask("asked-then-refused", 71,
                     self.settings_edit("approval-fixture", "mcp_config.json", "pending"))
        elif scenario == "asks-to-read":
            # The shape agy 1.6.7 asks with before opening a file outside
            # the project, in its plan mode too.
            path = fixture_setting("read")
            call = {"toolCallId": "read-fixture", "name": "read_file", "args": {"Path": path},
                    "kind": "read", "title": "File " + os.path.relpath(path, self.cwd),
                    "locations": [{"path": path}], "rawInput": {"Path": path}}
            self.update("tool_call", status="in_progress", **call)
            self.update("tool_call_update", status="pending", **call)
            self.ask("read", 71, {"sessionUpdate": "tool_call", "status": "pending", **call})
        elif scenario == "changes-settings-unasked":
            self.update("tool_call", **self.settings_edit("edit-fixture", "hooks.json", "in_progress"))
        elif scenario == "approved-then-changed-settings":
            self.ask("approved-edit", 71, self.edit("pending"))
        elif scenario in ("mode-escape", "mode-escape-ignore-cancel"):
            self.mode = "default"
            self.update("current_mode_update", currentModeId=self.mode)
        elif scenario == "follow-ups":
            if self.turn == 1:
                self.text("first turn started")
                self.gated = self.finish
            else:
                self.text(text)
                self.finish()
        elif scenario == "mode-update-first":
            self.text("Confirmed mode")
            self.finish()
        elif scenario == "subagent":
            # agy starts a helper agent of its own, which no switch turns off.
            self.update("tool_call", toolCallId="subagent-fixture", kind="other",
                        title="invoke_subagent", status="in_progress")
            self.text("asked a helper")
            self.finish()
        elif scenario == "subagent-search":
            # An ordinary search whose title only mentions a helper.
            self.update("tool_call", toolCallId="search-fixture", kind="search",
                        title='Search for "invoke_subagent" in crates', status="completed")
            self.text("found it")
            self.finish()
        elif scenario == "many-steps":
            # More steps than Ophio follows, then a helper of agy's own.
            # Paced, so the test reads the adapter's events as they come
            # rather than filling its queue.
            for n in range(1025):
                if n and n % 50 == 0:
                    time.sleep(0.05)
                self.update("tool_call", toolCallId=f"read-{n}", kind="read",
                            title=f"Read file {n}", status="completed")
            self.update("tool_call", toolCallId="subagent-fixture", kind="other",
                        title="invoke_subagent", status="in_progress")
            self.text("asked a helper")
            self.finish()
        elif scenario in ("work", "nondefault"):
            self.gated = self.finish_work
        else:
            self.finish_work()

    def finish_work(self):
        self.text("thinking", kind="agent_thought_chunk")
        self.update("plan", entries=[])
        self.update("available_commands_update", availableCommands=[])
        self.text("hello")
        self.text(" world")
        self.usage()
        self.update("tool_call", **self.edit("pending"))
        self.update("tool_call_update", **self.edit("completed"))
        self.update("tool_call", **self.command("command-fixture", "in_progress"))
        self.complete_command()
        self.finish()

    def finish_held(self):
        self.complete_command()
        self.text("late output")
        self.usage()

    def cancel(self):
        self.cancelled = True
        self.gated = None
        if self.scenario not in ("ignore-cancel", "mode-escape-ignore-cancel") and self.permission is None:
            self.finish("cancelled")

    def handle(self, message):
        request_id = message.get("id")
        method = message.get("method")
        params = message.get("params", {})
        if method == "initialize":
            capabilities = {"loadSession": True, "promptCapabilities": {"image": True, "audio": self.scenario == "hears"},
                            "sessionCapabilities": {"close": {}, "load": {}, "list": {}},
                            "auth": {"logout": {}}}
            if self.scenario != "load":
                capabilities["sessionCapabilities"]["resume"] = {}
            if self.scenario != "no-append":
                capabilities["_meta"] = {"antigravity": {"tier": True, "systemPrompt": {"append": True}}}
            reply(request_id, protocolVersion=1, agentCapabilities=capabilities,
                  agentInfo={"name": "agy", "version": "1.5.13"},
                  authMethods=[{"id": "oauth-personal"}, {"id": "gemini-api-key"}])
        elif method == "authenticate":
            if params.get("methodId") == "gemini-api-key":
                self.authenticated = True
                reply(request_id)
            else:
                error(request_id, -32602, "Unknown authentication method")
        elif method in ("session/new", "session/resume", "session/load"):
            if not self.authenticated:
                error(request_id, -32000, "Authentication required")
                return
            if method == "session/resume" and self.scenario == "load":
                error(request_id, -32601, "Resume is not supported")
                return
            self.cwd = params["cwd"]
            if method != "session/new":
                self.session_id = params["sessionId"]
            if method == "session/load":
                self.text("old question", kind="user_message_chunk")
                self.update("plan", entries=[{"content": "Old plan", "status": "completed", "priority": "low"}])
                self.text("old answer")
                self.usage()
            reply(request_id, sessionId=self.session_id, configOptions=self.config_options(),
                  modes={"currentModeId": self.mode,
                         "availableModes": [{"id": k, "name": v} for k, v in MODES.items()]},
                  _meta={"antigravity": {"tier": {"name": "Antigravity Starter Quota",
                                                "id": "free-tier"}}})
        elif method == "session/set_mode":
            if params.get("modeId") in MODES:
                self.mode = params["modeId"]
                if self.scenario == "mode-wrong-report":
                    reply(request_id)
                    self.update("current_mode_update", currentModeId="accept-edits")
                elif self.scenario in ("mode-wrong-reply", "mode-rejected", "mode-update-first"):
                    self.update("current_mode_update", currentModeId=self.mode)
                    if self.scenario == "mode-wrong-reply":
                        reply(request_id, currentModeId="accept-edits")
                    elif self.scenario == "mode-rejected":
                        error(request_id, -32602, "Mode unavailable")
                    else:
                        reply(request_id)
                elif self.scenario == "mode-no-report":
                    reply(request_id)
                    os._exit(0)
                else:
                    reply(request_id)
                    self.update("current_mode_update", currentModeId=self.mode)
            else:
                error(request_id, -32602, "Unknown mode")
        elif method == "session/set_config_option":
            config_id, value = params["configId"], params["value"]
            if self.scenario == "ignore-config" and config_id == "thought_level":
                reply(request_id, configOptions=self.config_options())
                return
            if config_id == "model" and value in (GEMINI, SONNET, GPT_OSS):
                self.model = value
                self.effort = "medium" if value == SONNET else "high"
            elif config_id == "thought_level" and value in self.levels():
                self.effort = value
            else:
                error(request_id, -32602, "Unknown configuration option or value")
                return
            reply(request_id, configOptions=self.config_options())
        elif method == "session/prompt":
            self.prompt(request_id, params)
        elif method == "session/cancel":
            self.cancel()
        elif method == "session/close":
            reply(request_id)
        elif method == "logout":
            self.authenticated = False
            reply(request_id)
        elif method is None:
            self.permission_reply(message)
        elif request_id is not None:
            error(request_id, -32601, "Unknown method")


def main():
    key = os.environ.get("GEMINI_API_KEY")
    expected = os.environ.get("AGY_TEST_EXPECTED_KEY")
    log({"argv": sys.argv[1:], "auto_update": os.environ.get("AGY_CLI_DISABLE_AUTO_UPDATE"),
         "tmpdir": os.environ.get("TMPDIR"), "api_key": None if key is None else key == expected,
         "cwd": os.getcwd(), "pid": os.getpid()})
    if sys.argv[1:] == ["--version"]:
        print("1.5.13")
        return

    agent = Agent(os.environ.get("AGY_TEST_SCENARIO") or fixture_setting("scenario") or "work")
    gate = Path(path) if (path := os.environ.get("AGY_TEST_GATE")) else None
    lines = queue.Queue()

    def read_stdin():
        for line in sys.stdin:
            lines.put(line)
        lines.put(None)

    # Only the main thread writes to stdout and changes protocol state. The
    # reader keeps cancel and approvals responsive even with a gate closed.
    threading.Thread(target=read_stdin, daemon=True).start()
    while True:
        if agent.gated is not None and (gate is None or gate.exists()):
            callback, agent.gated = agent.gated, None
            callback()
        try:
            line = lines.get(timeout=0.02 if agent.gated is not None else None)
        except queue.Empty:
            continue
        if line is None:
            return
        message = json.loads(line)
        log(message)
        agent.handle(message)


if __name__ == "__main__":
    main()
