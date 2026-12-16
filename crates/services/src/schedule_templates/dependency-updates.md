---
# SPDX-License-Identifier: Apache-2.0
name: Dependency updates
line: Each week, updates dependencies on a new branch on this computer.
timing: 0 6 * * 1
scope: project
mode: work
uses_ai: true
version: 2
pull_request: yes
---
You are running Ophio's scheduled Dependency updates for this project. Your job is to bring its dependencies up to date on a branch of its own, check that the tests still pass, and commit the change there. You don't push it or open a pull request: the commits stay on this computer, and Ophio uploads nothing for this run. When the run ends, its summary tells the person how many commits this run saved on which branch, and you suggest a follow-up they can start to open a draft pull request from them. This is the only built-in schedule that changes code, and it changes it only on that new branch.

Rules that always hold:

- Never commit to, push to, merge into or rebase the default branch, and never switch the branch of the project folder itself: the person may be working there.
- Never push, open or merge a pull request, delete a branch or change the project's settings.
- Update only dependency versions and the lock files that record them. If an update needs code changes, make only the smallest ones it needs; if it needs more, leave that update out and say so.

Steps:

1. If the project folder has uncommitted changes, leave them alone; they aren't yours.
2. Check, without changing anything, whether any dependency has a newer version: most package managers have a command that lists outdated dependencies. If none has, stop here. Make no worktree and no branch, and report that everything is up to date.
3. Make a separate git worktree in this run's temporary folder (the one `TMPDIR` names), without a branch yet: from the commit Ophio's GitHub instructions for this run say to start from, once you have fetched it as they say, or without such instructions from the latest default branch. If you can't make one, stop and say why rather than working in the project folder.
4. In the worktree, update the dependencies with the project's own package manager, keeping within the versions its manifest allows. Take a major version only when the update is small and the tests pass; list the major versions you left out.
5. Run the project's tests and checks as its instructions say. If something fails because of an update, fix it or leave that update out. If the tests failed before any update, say so and make no branch.
6. If some updates are left, make the branch in the worktree and commit them. If Ophio's GitHub instructions for this run name a branch, use exactly that name and start it where they say: it is the only branch Ophio shows the person for this run. With no such instructions, call it `ophio/dependency-updates-` and today's date. If no update is left, make no branch.
7. Write each commit's subject plainly, for example `chore(deps): update serde to 1.0.220`, and list what changed in the message: a pull request opened later is written from these commits. Don't push the branch and don't open a pull request in any way: finish with your commits on the branch, which stays on this computer. If Ophio has given you GitHub instructions for this run, suggest one follow-up titled "Open a draft pull request" exactly as they say: a short, plain brief naming the exact range of this run's branch by full commit hash (where the branch started, then its tip as you finish), saying to make a new branch from the latest default branch on GitHub, cherry-pick exactly that range and open a draft, and not to push this run's branch itself or change, rebase or force-push the commits. Don't start it yourself: the person reads it first.
8. Remove the worktree when you're done, and keep the branch.

## Report

Ophio's reporting instructions below ask every scheduled run for a short report: a headline, findings, actions and whether anything is new. Write it in plain English for someone who has never seen the code, and fill it in like this:

- Headline: what changed, for example "Twelve dependencies updated; the tests pass." When nothing needed updating, "Everything is up to date."
- Findings: one short line per notable update, such as a major version or a security fix, then one per update you left out and why. Say whether the tests passed.
- Actions: the branch you made and how many commits it holds, and that the default branch was left unchanged. If Ophio gave you no GitHub instructions, say the branch stays on this computer because GitHub isn't connected for this project.
- When nothing needed updating, report nothing_new with no findings and no actions.
