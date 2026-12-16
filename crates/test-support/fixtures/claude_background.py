#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""A non-inference Claude stream fixture with independently lived native tasks."""
import json
import os
import select
import sys
import time
from pathlib import Path


def send(value):
    print(json.dumps(value), flush=True)


if sys.argv[1:3] == ["auth", "status"]:
    send({"loggedIn": True, "authMethod": "claude.ai"})
    sys.exit(0)

live = []
ignore = False


def tasks():
    send({"type": "system", "subtype": "background_tasks_changed", "tasks": live})


def exit_then(text, delay, **result):
    """The process exits, and what it wrote last is read after that.

    Claude Code writes its last lines and exits; Ophio may see the exit
    first. A helper left in its process group writes them a moment after
    the exit, so the order is the same every time."""
    if os.fork() == 0:
        time.sleep(delay)
        send({"type": "assistant", "message": {"id": "last", "content": [{"type": "text", "text": text}]}})
        send({"type": "result", "subtype": "success", "is_error": False, "result": text, **result})
        os._exit(0)
    os._exit(0)


for line in sys.stdin:
    value = json.loads(line)
    if value["type"] == "user":
        mode = value["message"]["content"][0]["text"]
        ignore = mode == "ignore"
        live = [{"task_id": "job-1", "task_type": "bash", "description": "Build assets"},
                {"task_id": "job-2", "task_type": "agent", "description": "Check styles"}]
        if mode in ("resumed", "exited"):
            live = []
        elif mode == "closed-late":
            live = live[:1]
        send({"type": "system", "subtype": "init", "session_id": "fixture-background"})
        tasks()
        if mode in ("complete", "ignore"):
            send({"type": "result", "subtype": "success", "is_error": False})
        elif mode == "exit":
            sys.exit(0)
        elif mode == "resumed":
            # Claude Code 2.1.284 on --resume: a watcher the last process lost is
            # reported in a turn of its own, then the queued message runs unless
            # stdin has closed meanwhile.
            send({"type": "system", "subtype": "task_notification", "task_id": "old-watch",
                  "status": "stopped", "summary": "Background shell command didn't finish"})
            send({"type": "result", "subtype": "success", "is_error": False, "num_turns": 0,
                  "result": "", "duration_ms": 17, "origin": {"kind": "task-notification"}})
            if select.select([sys.stdin], [], [], 0.5)[0] and not sys.stdin.readline():
                break
            send({"type": "assistant", "message": {"id": "reply", "content": [{"type": "text", "text": "Carrying on"}]}})
            send({"type": "result", "subtype": "success", "is_error": False, "num_turns": 1,
                  "result": "Carrying on", "duration_ms": 900, "usage": {"input_tokens": 12, "output_tokens": 4}})
        elif mode in ("notified", "notified-stop"):
            # Claude Code 2.1.x: after the parent turn, a background task that
            # finishes is answered in a turn Claude Code starts by itself.
            # Here the second task finishes during that turn, whose result
            # comes well after it.
            send({"type": "result", "subtype": "success", "is_error": False})
            time.sleep(0.3)
            send({"type": "system", "subtype": "task_notification", "task_id": "job-1",
                  "status": "completed", "summary": "Build assets finished"})
            live = live[1:]
            tasks()
            send({"type": "system", "subtype": "init", "session_id": "fixture-background"})
            send({"type": "assistant", "message": {"id": "look", "content": [{"type": "text", "text": "Looking at the build"}]}})
            if mode == "notified-stop":
                continue
            time.sleep(0.2)
            send({"type": "system", "subtype": "task_notification", "task_id": "job-2",
                  "status": "completed", "summary": "Check styles finished"})
            live = []
            tasks()
            time.sleep(3.5)
            send({"type": "assistant", "message": {"id": "done", "content": [{"type": "text", "text": "Screenshots are ready"}]}})
            send({"type": "result", "subtype": "success", "is_error": False, "num_turns": 2,
                  "result": "Screenshots are ready", "origin": {"kind": "task-notification"}})
        elif mode == "closed-late":
            # The only task finishes and Ophio closes the input; Claude Code
            # answers it in a turn of its own that outlasts the three seconds
            # after that, then exits as soon as it has written its result.
            send({"type": "result", "subtype": "success", "is_error": False})
            time.sleep(0.3)
            send({"type": "system", "subtype": "task_notification", "task_id": "job-1",
                  "status": "completed", "summary": "Build assets finished"})
            live = []
            tasks()
            send({"type": "system", "subtype": "init", "session_id": "fixture-background"})
            send({"type": "assistant", "message": {"id": "look", "content": [{"type": "text", "text": "Looking at the build"}]}})
            time.sleep(3.5)
            exit_then("Screenshots are ready", 0.3, origin={"kind": "task-notification"})
        elif mode == "exited":
            # An ordinary turn whose process has exited before its last
            # lines are read, with Stop arriving in between.
            exit_then("All done", 1.5)
        elif mode == "natural":
            live = []
            tasks()
            send({"type": "result", "subtype": "success", "is_error": False})
    elif value["type"] == "control_request":
        request = value["request"]
        with open("controls.jsonl", "a") as log:
            log.write(json.dumps(request) + "\n")
        send({"type": "control_response", "response": {"subtype": "success", "request_id": value["request_id"], "response": {}}})
        if request["subtype"] == "interrupt":
            send({"type": "result", "subtype": "success", "is_error": False})
        elif request["subtype"] == "stop_task":
            if not (ignore and request["task_id"] == "job-2"):
                live = [task for task in live if task["task_id"] != request["task_id"]]
            tasks()
Path("closed").touch()
