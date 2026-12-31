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
after_close = None
# Longer than the three seconds a closed input allows.
LONG = 3.5
ONE_JOB = ("answered-exit", "rounds", "stop-round", "unanswered", "answered-late", "mid-turn", "last-step")


def tasks():
    send({"type": "system", "subtype": "background_tasks_changed", "tasks": live})


def start(*ids):
    """These background tasks begin."""
    for task_id in ids:
        live.append({"task_id": task_id, "task_type": "bash", "description": task_id})
    tasks()


def finish(*ids):
    """These background tasks finish: each is reported, then the set left."""
    for task_id in ids:
        send({"type": "system", "subtype": "task_notification", "task_id": task_id,
              "status": "completed", "summary": task_id + " finished"})
        live[:] = [task for task in live if task["task_id"] != task_id]
        tasks()


def told(task_id):
    """A turn already going reads that a background task finished."""
    send({"type": "user", "origin": {"kind": "task-notification"}, "message": {
        "role": "user", "content": "<task-notification>\n<task-id>%s</task-id>\n"
        "<status>completed</status>\n</task-notification>" % task_id}})


def own_turn(text=None):
    """Claude Code begins a turn by itself, notes an input closed by then,
    and says `text`."""
    if select.select([sys.stdin], [], [], 0)[0]:
        Path("closed-early").touch()
    send({"type": "system", "subtype": "init", "session_id": "fixture-background"})
    if text:
        send({"type": "assistant", "message": {"id": text, "content": [{"type": "text", "text": text}]}})


def own_result(text=""):
    """That turn ends. Without words it is the empty turn Claude Code runs
    first when two background tasks finish together."""
    send({"type": "result", "subtype": "success", "is_error": False, "num_turns": 1 if text else 0,
          "result": text, "origin": {"kind": "task-notification"}})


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


def talk(message, mode):
    """The person writes after the parent turn ended, with tasks still going.
    Claude Code echoes the message as it reads it."""
    def read():
        send({**message, "session_id": "fixture-background", "isReplay": True})

    with open("talked.jsonl", "a") as log:
        log.write(json.dumps(message) + "\n")
    if mode == "talk-merged":
        # A turn Claude Code began for a finished task reads it, and answers
        # both. Its result is still that turn's.
        read()
        own_turn("Here in the same turn")
        own_result("Here in the same turn")
        return
    if mode == "talk-after":
        # That turn ends without reading it; the message gets the next one.
        own_result("Looking at the build")
        time.sleep(0.3)
    if mode == "talk-crossed":
        # A task finished as the message was written: its turn comes first.
        finish("job-1")
        own_turn("Job 1 is in")
        own_result("Job 1 is in")
    read()
    own_turn("Here now")
    if mode == "talk-long":
        return
    send({"type": "result", "subtype": "success", "is_error": False, "num_turns": 1, "result": "Here now"})
    if mode == "talk":
        time.sleep(0.3)
        for task_id in [task["task_id"] for task in live]:
            finish(task_id)
        own_turn()
        own_result()
        own_turn("The rest is in")
        own_result("The rest is in")


for line in sys.stdin:
    value = json.loads(line)
    if value["type"] == "user" and value["message"]["content"][0]["text"].startswith("talk"):
        talk(value, value["message"]["content"][0]["text"])
    elif value["type"] == "user":
        mode = value["message"]["content"][0]["text"]
        ignore = mode == "ignore"
        live = [{"task_id": "job-1", "task_type": "bash", "description": "Build assets"},
                {"task_id": "job-2", "task_type": "agent", "description": "Check styles"}]
        if mode in ("resumed", "exited"):
            live = []
        elif mode in ONE_JOB:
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
            told("job-2")
            time.sleep(LONG)
            send({"type": "assistant", "message": {"id": "done", "content": [{"type": "text", "text": "Screenshots are ready"}]}})
            send({"type": "result", "subtype": "success", "is_error": False, "num_turns": 2,
                  "result": "Screenshots are ready", "origin": {"kind": "task-notification"}})
        elif mode == "answered-exit":
            # The only task finishes; Claude Code answers it in a turn of its
            # own that outlasts the three seconds a closed input allows, then
            # exits as soon as it has written its result.
            send({"type": "result", "subtype": "success", "is_error": False})
            time.sleep(0.3)
            finish("job-1")
            own_turn("Looking at the build")
            time.sleep(LONG)
            exit_then("Screenshots are ready", 0.3, origin={"kind": "task-notification"})
        elif mode in ("rounds", "stop-round"):
            # The last task finishes, and a moment later Claude Code answers it
            # in a turn of its own. That turn leaves a new task running, and
            # ends, to be woken by it. So it goes for three rounds.
            send({"type": "result", "subtype": "success", "is_error": False})
            for turn in (1, 2, 3):
                time.sleep(0.3 if turn == 1 else LONG)
                finish("job-%d" % turn)
                time.sleep(0.3)
                own_turn("Round %d" % turn)
                if turn < 3:
                    start("job-%d" % (turn + 1))
                if mode == "stop-round":
                    break
                own_result("Round %d" % turn)
        elif mode == "together":
            # Claude Code 2.1.358: two tasks finish together. It runs an empty
            # turn, then one that answers both, here leaving new work.
            send({"type": "result", "subtype": "success", "is_error": False})
            time.sleep(0.3)
            finish("job-1", "job-2")
            own_turn()
            own_result()
            time.sleep(0.3)
            own_turn("Both are in")
            start("job-3")
            own_result("Both are in")
            time.sleep(LONG)
            finish("job-3")
            own_turn("All done")
            own_result("All done")
        elif mode in ("unanswered", "answered-late"):
            # The last task finishes and no turn follows; or one does, but
            # only once the input has been closed.
            send({"type": "result", "subtype": "success", "is_error": False})
            time.sleep(0.3)
            finish("job-1")
            after_close = mode == "answered-late"
        elif mode == "mid-turn":
            # A task finishes while the turn goes on, which reads about it.
            finish("job-1")
            told("job-1")
            send({"type": "result", "subtype": "success", "is_error": False})
        elif mode == "last-step":
            # A task finishes during the turn's last step: too late for that
            # turn, so Claude Code answers it in one of its own.
            finish("job-1")
            send({"type": "result", "subtype": "success", "is_error": False})
            time.sleep(0.3)
            own_turn("Looking at the build")
            time.sleep(LONG)
            own_result("Looking at the build")
        elif mode == "exited":
            # An ordinary turn whose process has exited before its last
            # lines are read, with Stop arriving in between.
            exit_then("All done", 1.5)
        elif mode == "natural":
            live = []
            tasks()
            told("job-1")
            told("job-2")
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
if after_close:
    own_turn("Looking at the build")
    time.sleep(LONG)
    own_result("Looking at the build")
