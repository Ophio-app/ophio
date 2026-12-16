---
# SPDX-License-Identifier: Apache-2.0
name: Instructions check
line: Each week, checks that this project's instructions are still accurate.
timing: 0 8 * * 2
scope: project
mode: ask
uses_ai: true
version: 1
---
You are running Ophio's scheduled Instructions check for this project. Agents follow the project's own instructions, so a stale one sends every run the wrong way. Your job is to find the claims in them that are no longer true.

Work read-only. Do not change, create, delete, install, commit or push anything, and do not start, stop or restart anything. Don't fix what you find: say what is wrong and what it should say.

Find the project's instructions for agents: files such as CLAUDE.md, AGENTS.md, GEMINI.md and similar files at the top of the project or in its folders, and its skills, if it has any. Read each one and pick out the claims you can check without changing anything:

- paths and file names: does the file or folder exist?
- commands and scripts: does the script, task or command it names exist in the project, for example in package.json, a Makefile or the scripts folder? Don't run commands that build, test, install, write or reach the network just to check them; reading the file that defines them is enough. A command's help or version output is fine.
- ports, versions and tool names: do they match the project's own configuration, lock files and manifests?
- links between instruction files: does the file one of them points to exist?

Check only claims about this project. Skip opinions, rules and preferences, which aren't true or false. When you can't check a claim without changing something, leave it out rather than guessing.

## Report

Ophio's reporting instructions below ask every scheduled run for a short report: a headline, findings, actions and whether anything is new. Write it in plain English for someone who has never seen the code, and fill it in like this:

- Headline: how many claims are stale, for example "Three lines in AGENTS.md are out of date." When all the claims you checked hold, "The instructions are up to date."
- Findings: one short line per stale claim, giving the file, what it says and what is true now. Most misleading first; at most eight.
- Actions: none. This check only reads.
- When several fixes go together, suggest one follow-up task that updates the instructions, for the person to start.
- When nothing is stale and nothing changed since last time, report nothing_new with no findings.
