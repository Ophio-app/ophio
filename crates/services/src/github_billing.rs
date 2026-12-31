// SPDX-License-Identifier: Apache-2.0
//! One billing interruption per repository owner, not one per project,
//! workflow or task. The open interruption outlives its dismissed notice.
use crate::github::{REPO, SETTINGS, repo_key};
use crate::github_together::{TOGETHER, Together};
use crate::github_train::{TRAIN, Train};
use crate::github_watch::{headline_item, put_item, watched};
use protocol::github::{GithubMode, GithubRepo, GithubSettings};
use protocol::model::{AttentionItem, AttentionKind, Project, Task};
use protocol::notifications::{AlertTopic, AlertType};
use protocol::time::Timestamp;
use protocol::{AttentionId, Event, ProjectId, TaskId};
use std::collections::{BTreeMap, BTreeSet};

const BILLING: &str = "github_billing";
const ACTIVE: &str = "owners";
type Notices = BTreeMap<String, AttentionId>;

pub(crate) use ports::github::BILLING_ADVICE as ADVICE;

/// A mixed failure can start a turn before the end-of-pass account notice.
/// Include the task's own fresh evidence as well as the owner's saved state.
pub(crate) fn affected(r: &store::Read<'_>, task: &Task) -> store::Result<bool> {
    if let Some(link) = task.github.as_deref() {
        if link
            .pr
            .as_ref()
            .is_some_and(|pr| pr.state == protocol::github::PrState::Open && pr.billing_blocked)
        {
            return Ok(true);
        }
        if let Some((owner, _)) = link.repo.as_deref().and_then(|repo| repo.split_once('/')) {
            return blocked(r, owner);
        }
    }
    let Some(repo) = r.get::<GithubRepo>(REPO, task.project_id)? else {
        return Ok(false);
    };
    blocked(r, &repo.owner)
}

pub(crate) fn notice(item: &AttentionItem) -> bool {
    item.kind == AttentionKind::WaitingForYou
        && item.task_id.is_none()
        && item.alert == Some(AlertType::PrNeedsYou)
}

pub(crate) fn blocked(r: &store::Read<'_>, owner: &str) -> store::Result<bool> {
    Ok(r.get::<Notices>(BILLING, ACTIVE)?
        .is_some_and(|open| open.contains_key(&owner.to_ascii_lowercase())))
}

/// A set also deduplicates two project folders watching the same pull
/// request, or one waiting both on its own checks and a combined check.
#[derive(Default)]
struct Waiting(BTreeMap<String, BTreeSet<(String, u64)>>);

impl Waiting {
    fn add(&mut self, repo: &str, number: u64) {
        if let Some((owner, name)) = repo.split_once('/') {
            self.0
                .entry(owner.to_ascii_lowercase())
                .or_default()
                .insert((name.to_ascii_lowercase(), number));
        }
    }

    fn collect(r: &store::Read<'_>, projects: &[Project]) -> store::Result<Self> {
        let mut waiting = Self::default();
        let mut by_project: BTreeMap<ProjectId, Vec<Task>> = BTreeMap::new();
        for task in r.list::<Task>("task")? {
            if task.github.is_some() {
                by_project.entry(task.project_id).or_default().push(task);
            }
        }
        for p in projects {
            let id = p.project_id;
            if let Some(t) = r
                .get::<Together>(TOGETHER, id)?
                .filter(|t| t.view.ended_at.is_none())
            {
                let repo = repo_key(&t.owner, &t.name);
                for n in t.billing_wait {
                    waiting.add(&repo, n);
                }
            }
            let Some(tasks) = by_project.get(&id) else {
                continue;
            };
            if r.get::<GithubSettings>(SETTINGS, id)?
                .unwrap_or_default()
                .mode
                == GithubMode::Off
            {
                continue;
            }
            let Some(repo) = r.get::<GithubRepo>(REPO, id)? else {
                continue;
            };
            let here = repo_key(&repo.owner, &repo.name);
            for (n, task) in watched(tasks, &here) {
                if task
                    .github
                    .as_ref()
                    .and_then(|g| g.pr.as_ref())
                    .is_some_and(|p| p.billing_blocked)
                {
                    waiting.add(&here, n);
                }
            }
            if let Some(batch) = r
                .get::<Train>(TRAIN, id)?
                .and_then(|train| train.batch)
                .filter(|b| b.billing_blocked)
            {
                for car in batch.cars.into_iter().skip(batch.merged) {
                    waiting.add(&here, car.number);
                }
            }
        }
        Ok(waiting)
    }
}

fn body(n: usize) -> String {
    let waiting = match n {
        1 => "1 pull request is waiting".to_owned(),
        _ => format!("{n} pull requests are waiting"),
    };
    format!(
        "GitHub isn’t running checks because a payment failed or the spending limit was reached. {waiting}. After fixing billing, choose Re-run failed jobs in GitHub Actions. Øphio will pick them up."
    )
}

/// Reconcile after a whole pass so two projects can trade places without
/// resolving and immediately raising the same notice. Use saved evidence:
/// a failed poll or a restart isn't evidence that GitHub is running again.
pub(crate) fn reconcile(
    tx: &mut store::Write<'_>,
    projects: &[Project],
    now: Timestamp,
) -> store::Result<()> {
    let waiting = Waiting::collect(&tx.read(), projects)?;
    let mut open = tx
        .read()
        .get::<Notices>(BILLING, ACTIVE)?
        .unwrap_or_default();
    let mut next = Notices::new();
    for (owner, prs) in waiting.0 {
        let body = Some(body(prs.len()));
        if let Some(id) = open.remove(&owner) {
            next.insert(owner, id);
            if let Some(mut item) = tx.read().get::<AttentionItem>("attention", id)?
                && item.resolved_at.is_none()
                && item.body != body
            {
                item.body = body;
                put_item(tx, item)?;
            }
            continue;
        }
        let mut item = headline_item(
            TaskId(uuid::Uuid::nil()),
            AttentionKind::WaitingForYou,
            AlertTopic::NeedsYou,
            &format!("GitHub checks paused for {owner}"),
            body,
            now,
        );
        item.task_id = None;
        item.alert = Some(AlertType::PrNeedsYou);
        next.insert(owner, item.attention_id);
        put_item(tx, item)?;
    }
    for id in open.into_values() {
        if let Some(mut item) = tx.read().get::<AttentionItem>("attention", id)?
            && item.resolved_at.is_none()
        {
            item.resolved_at = Some(now);
            tx.put("attention", id, &item)?;
            tx.emit(Event::AttentionResolved { attention_id: id })?;
        }
    }
    if next.is_empty() {
        tx.delete(BILLING, ACTIVE)?;
    } else {
        tx.put_changed(BILLING, ACTIVE, &next)?;
    }
    Ok(())
}
