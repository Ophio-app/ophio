// SPDX-License-Identifier: Apache-2.0
//! One pull request asks the person for one thing at a time. What holds it
//! now replaces what it asked before, what a check of it asked goes with it,
//! and all of that ends once the pull request is merged or closed.
use crate::{
    github::project_tasks,
    github_after::{AFTER, After, said_in},
    github_watch::{DECIDING, Deciding, speaking},
};
use protocol::{
    ProjectId, TaskId,
    event::Event,
    github::{GithubLink, PrStage, PrState},
    model::{AttentionItem, AttentionKind, Run, RunState, Task},
    notifications::AlertTopic,
    time::Timestamp,
};
use std::collections::{BTreeMap, BTreeSet};

/// The pull request held for the person because its check didn't let it
/// through, by the task that speaks for it: a check asked for since that
/// does let it through ends the hold. Held for anything else, it stays held
/// whatever a check says.
const HELD_BY_CHECK: &str = "github_held_by_check";

/// What is said when a check has had its six hours.
pub(crate) const SIX_HOURS: &str =
    "The check before merging hasn't finished in six hours, so it won't merge by itself.";

/// A pull request, as notices about it are found.
struct Pr<'a> {
    project: ProjectId,
    /// None for a link made before its repository was kept: it is then the
    /// one numbered so on any.
    repo: Option<&'a str>,
    number: u64,
}

impl Pr<'_> {
    fn on(&self, task: &Task) -> bool {
        let Some(g) = task.github.as_deref() else {
            return false;
        };
        let numbered = checks(task) == Some(self.number)
            || match &g.pr {
                Some(pr) => pr.number == self.number,
                None => matches!(g.link, GithubLink::Pr { number } if number == self.number),
            };
        let same_repo = match (self.repo, g.repo.as_deref()) {
            (Some(here), Some(linked)) => here == linked,
            _ => true,
        };
        numbered && same_repo && task.project_id == self.project
    }

    /// The hold it raised on `task`, whichever way it was held.
    fn held(&self, item: &AttentionItem) -> bool {
        item.kind == AttentionKind::WaitingForYou
            && item.topic == Some(AlertTopic::PrNeedsYou)
            && item.report_id.is_none()
            && item.title == format!("PR #{} needs you", self.number)
    }

    fn ready(&self, item: &AttentionItem) -> bool {
        item.kind == AttentionKind::Completed
            && item.topic == Some(AlertTopic::PrReady)
            && item.title == format!("PR #{} is ready", self.number)
    }
}

/// The pull request `task` checks.
fn checks(task: &Task) -> Option<u64> {
    match task.github.as_deref().map(|g| &g.link) {
        Some(GithubLink::Check { number }) => Some(*number),
        _ => None,
    }
}

/// What Øphio raised about a check's report, on the check's own task.
fn about_report(task: &Task, item: &AttentionItem) -> bool {
    checks(task).is_some()
        && item.kind == AttentionKind::WaitingForYou
        && item.topic == Some(AlertTopic::Issues)
        && item.approval_id.is_none()
}

/// Ends the open notices about `pr` that `which` picks, but for those on
/// the task `except`.
fn end(
    tx: &mut store::Write<'_>,
    pr: &Pr<'_>,
    except: Option<TaskId>,
    now: Timestamp,
    which: impl Fn(&Task, &AttentionItem) -> bool,
) -> store::Result<()> {
    let mut changed = BTreeSet::new();
    for item in tx.read().unresolved_attention()? {
        let Some(task_id) = item.task_id.filter(|id| Some(*id) != except) else {
            continue;
        };
        // Told apart by what they say first, so few tasks are read.
        if !matches!(
            item.topic,
            Some(AlertTopic::PrNeedsYou | AlertTopic::PrReady | AlertTopic::Issues)
        ) {
            continue;
        }
        let Some(task) = tx.read().get::<Task>("task", task_id)? else {
            continue;
        };
        if pr.on(&task) && which(&task, &item) {
            crate::waiting::resolve(tx, item, now)?;
            changed.insert(task_id);
        }
    }
    for task_id in changed {
        crate::runs::recount_attention(tx, task_id)?;
    }
    Ok(())
}

/// Pull request `number`, which `task` speaks for, is about to be held:
/// whatever it, or a check of it, asked before gives way to that.
pub(crate) fn held_anew(
    tx: &mut store::Write<'_>,
    task: &Task,
    number: u64,
    now: Timestamp,
) -> store::Result<()> {
    tx.delete(HELD_BY_CHECK, task.task_id)?;
    let pr = Pr {
        project: task.project_id,
        repo: task.github.as_deref().and_then(|g| g.repo.as_deref()),
        number,
    };
    end(tx, &pr, None, now, |task, item| {
        pr.held(item) || pr.ready(item) || about_report(task, item)
    })
}

/// `check` was asked for, or started again: what an earlier check of the
/// same pull request said is old news.
pub(crate) fn checked_anew(
    tx: &mut store::Write<'_>,
    check: &Task,
    now: Timestamp,
) -> store::Result<()> {
    let Some(number) = checks(check) else {
        return Ok(());
    };
    let pr = Pr {
        project: check.project_id,
        repo: check.github.as_deref().and_then(|g| g.repo.as_deref()),
        number,
    };
    end(tx, &pr, None, now, about_report)
}

/// `task`, just made, takes up a pull request an earlier task was held on:
/// it speaks for it now.
pub(crate) fn taken_up(
    tx: &mut store::Write<'_>,
    task: &Task,
    now: Timestamp,
) -> store::Result<()> {
    let Some(github) = task.github.as_deref() else {
        return Ok(());
    };
    let GithubLink::Pr { number } = github.link else {
        return Ok(());
    };
    let pr = Pr {
        project: task.project_id,
        repo: github.repo.as_deref(),
        number,
    };
    end(tx, &pr, Some(task.task_id), now, |_, item| {
        pr.held(item) || pr.ready(item)
    })
}

/// Pull request `number` on `repo` is merged or closed: nothing about it
/// waits any more.
pub(crate) fn over(
    tx: &mut store::Write<'_>,
    project: ProjectId,
    repo: &str,
    number: u64,
    now: Timestamp,
) -> store::Result<()> {
    let pr = Pr {
        project,
        repo: Some(repo),
        number,
    };
    end(tx, &pr, None, now, |task, item| {
        pr.held(item) || pr.ready(item) || about_report(task, item)
    })
}

/// The pull requests a check's notice is open about, by repository and
/// number, whether or not a task follows them, so one merged or closed ends
/// it.
pub(crate) fn reported_on(
    r: &store::Read<'_>,
    project: ProjectId,
) -> store::Result<BTreeSet<(String, u64)>> {
    let mut found = BTreeSet::new();
    for item in r.unresolved_attention()? {
        if item.topic != Some(AlertTopic::Issues) {
            continue;
        }
        let Some(task_id) = item.task_id else {
            continue;
        };
        let Some(task) = r.get::<Task>("task", task_id)? else {
            continue;
        };
        if task.project_id == project && about_report(&task, &item) {
            let repo = task.github.as_deref().and_then(|g| g.repo.clone());
            found.extend(repo.zip(checks(&task)));
        }
    }
    Ok(found)
}

/// Holds pull request `number` because its check didn't let it through.
pub(crate) fn hold_by_check(
    tx: &mut store::Write<'_>,
    task_id: TaskId,
    number: u64,
    why: String,
    now: Timestamp,
) -> store::Result<()> {
    // One held for something else stays so whatever a later check says.
    let task: Task = tx.read().require("task", task_id)?;
    let elsewise = stage(&task) == Some(PrStage::Capped) && !held_by_check(tx, task_id, number)?;
    crate::github_watch::hold(tx, task_id, number, why, now, crate::review_loop::unchecked)?;
    let task: Task = tx.read().require("task", task_id)?;
    if stage(&task) == Some(PrStage::Capped) && !elsewise {
        tx.put(HELD_BY_CHECK, task_id, &number)?;
    }
    Ok(())
}

fn held_by_check(tx: &store::Write<'_>, task_id: TaskId, number: u64) -> store::Result<bool> {
    Ok(tx.read().get::<u64>(HELD_BY_CHECK, task_id)? == Some(number))
}

/// The check that decides for pull request `number` has said what it found:
/// if only an earlier check held it, it isn't held any more. Says whether
/// it was.
pub(crate) fn check_ended_hold(
    tx: &mut store::Write<'_>,
    task: &Task,
    number: u64,
    now: Timestamp,
) -> store::Result<bool> {
    if stage(task) != Some(PrStage::Capped) || !held_by_check(tx, task.task_id, number)? {
        return Ok(false);
    }
    held_anew(tx, task, number, now)?;
    Ok(true)
}

fn stage(task: &Task) -> Option<PrStage> {
    task.github.as_deref().and_then(|g| g.stage)
}

/// Why a check that read something from outside the project holds its pull
/// request, with how many problems it says there are, where that could be
/// read. Only the number is told: its words are from what it read, too.
pub(crate) fn read_outside(problems: Option<usize>) -> String {
    const READ: &str = "It read something a bot or an outsider wrote, so";
    let found = match problems {
        None => {
            return format!(
                "The check before merging finished. {READ} it can't let this merge by itself. Read its report, then decide."
            );
        }
        Some(0) => {
            return format!(
                "The check before merging says it found nothing to fix. {READ} it can't let this merge by itself. Read its report, then decide."
            );
        }
        Some(1) => "a problem".to_owned(),
        Some(n) => format!("{n} problems"),
    };
    format!(
        "The check before merging says it found {found}. {READ} the agent wasn't told. Read its report, then decide."
    )
}

/// How many problems a check's reply says there are.
pub(crate) fn problems(reply: &[String]) -> Option<usize> {
    let block = crate::github_after::report(reply, "ophio-review")?;
    let (found, said) = crate::review_loop::check_report(&block)?;
    Some(found.len() + said.earlier.iter().filter(|e| !e.corrected).count())
}

/// Puts right what versions before this left waiting, as Øphio starts: a
/// check's notice beside its pull request's own, or about one merged,
/// closed or checked again since; a pull request said to be held by a check
/// that never finished when it had; and one still waiting for such a check.
pub(crate) fn settle_earlier(tx: &mut store::Write<'_>, now: Timestamp) -> store::Result<()> {
    let mut projects: BTreeMap<ProjectId, Vec<Task>> = BTreeMap::new();
    let open = tx.read().unresolved_attention()?;
    for item in open {
        let Some(task_id) = item.task_id else {
            continue;
        };
        let Some(task) = tx.read().get::<Task>("task", task_id)? else {
            continue;
        };
        let Some(repo) = task.github.as_deref().and_then(|g| g.repo.clone()) else {
            continue;
        };
        if let std::collections::btree_map::Entry::Vacant(e) = projects.entry(task.project_id) {
            e.insert(project_tasks(&tx.read(), task.project_id)?);
        }
        let tasks = &projects[&task.project_id];
        if about_report(&task, &item) {
            let Some(number) = checks(&task) else {
                continue;
            };
            let pr = Pr {
                project: task.project_id,
                repo: Some(&repo),
                number,
            };
            if answered(tx, &pr, tasks, &task, &item)? {
                crate::waiting::resolve(tx, item, now)?;
                crate::runs::recount_attention(tx, task_id)?;
            }
        } else if item.body.as_deref() == Some(SIX_HOURS)
            && let Some(number) = task.github.as_deref().and_then(|g| g.pr.as_ref())
        {
            let number = number.number;
            let check = (tasks.iter())
                .filter(|t| checks(t) == Some(number) && t.created_at <= item.created_at)
                .filter(|t| t.github.as_deref().and_then(|g| g.repo.as_deref()) == Some(&*repo))
                .max_by_key(|t| t.created_at);
            let Some(check) = check else {
                continue;
            };
            let Some(why) = finished_outside(tx, check, check.current_run)? else {
                continue;
            };
            // The same notice, saying what is so: no phone is told again.
            let item = AttentionItem {
                body: Some(why),
                ..item
            };
            tx.put("attention", item.attention_id, &item)?;
            tx.emit(Event::AttentionUpserted { item })?;
            if stage(&task) == Some(PrStage::Capped) {
                tx.put(HELD_BY_CHECK, task_id, &number)?;
            }
        }
    }
    // Still in its six hours, its check done: it is told now.
    for d in tx.read().list::<Deciding>(DECIDING)? {
        let Some(check) = tx.read().get::<Task>("task", d.check)? else {
            continue;
        };
        let (Some(number), Some(run)) = (checks(&check), d.run) else {
            continue;
        };
        let acting = tx.read().get::<After>(AFTER, run)?.is_some()
            || (tx.read())
                .get::<crate::review_loop::Verifying>(crate::review_loop::VERIFYING, d.check)?
                .is_some();
        if acting {
            continue;
        }
        let Some(why) = finished_outside(tx, &check, Some(run))? else {
            continue;
        };
        let tasks = project_tasks(&tx.read(), check.project_id)?;
        if let Some(fixer) = speaking(&tasks, &d.repo, number) {
            hold_by_check(tx, fixer.task_id, number, why, now)?;
        }
    }
    Ok(())
}

/// Whether what `item` says of `check`'s report is already told, or settled,
/// for its pull request.
fn answered(
    tx: &store::Write<'_>,
    pr: &Pr<'_>,
    tasks: &[Task],
    check: &Task,
    item: &AttentionItem,
) -> store::Result<bool> {
    let done = (tasks.iter())
        .filter(|t| pr.on(t))
        .filter_map(|t| t.github.as_deref()?.pr.as_ref())
        .any(|p| p.number == pr.number && p.state != PrState::Open);
    let newer =
        (tasks.iter()).any(|t| pr.on(t) && checks(t).is_some() && t.created_at > check.created_at);
    if done || newer {
        return Ok(true);
    }
    let speaks = pr.repo.and_then(|repo| speaking(tasks, repo, pr.number));
    let Some(fixer) = speaks.filter(|t| stage(t) == Some(PrStage::Capped)) else {
        return Ok(false);
    };
    // Put away since or not, the pull request asked for itself.
    let asked = tx.read().task_attention::<AttentionItem>(fixer.task_id)?;
    Ok(asked
        .iter()
        .any(|a| pr.held(a) && (a.resolved_at.is_none() || a.created_at >= item.created_at)))
}

/// Why `check`, whose `run` finished, held its pull request all the same:
/// None when it didn't finish, or read nothing from outside the project.
fn finished_outside(
    tx: &store::Write<'_>,
    check: &Task,
    run: Option<protocol::RunId>,
) -> store::Result<Option<String>> {
    let Some(run_id) = run else {
        return Ok(None);
    };
    let r = tx.read();
    let outside = crate::access::held(check).is_some()
        || (r.get::<bool>(crate::github_access::UNTRUSTED, check.task_id)?).unwrap_or(false);
    let run: Option<Run> = r.get("run", run_id)?;
    if !outside || run.is_none_or(|run| run.state != RunState::Completed) {
        return Ok(None);
    }
    let reply = said_in(&r, check.task_id, run_id)?;
    Ok(Some(read_outside(problems(&reply))))
}
