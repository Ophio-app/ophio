// SPDX-License-Identifier: Apache-2.0
use crate::CompanionHub;
use protocol::{
    ErrorCode, Event, ProjectId, ProtocolError, QueueItemId, queue::QueueView, time::Timestamp,
};
use std::collections::{HashMap, HashSet};

/// Validate a manually edited dependency against every retained queue item.
pub(crate) fn validate_dependencies(
    queues: &[QueueView],
    item_id: QueueItemId,
    dependencies: &[QueueItemId],
) -> Result<(), ProtocolError> {
    let known_items: HashSet<_> = queues
        .iter()
        .flat_map(|queue| queue.items.iter().map(|item| item.item_id))
        .collect();
    if !known_items.contains(&item_id)
        || dependencies
            .iter()
            .any(|dependency| !known_items.contains(dependency))
    {
        return Err(ProtocolError::new(
            ErrorCode::NotFound,
            "Queue dependency not found",
        ));
    }

    validate_queue_graph_with_dependencies(queues, Some((item_id, dependencies)))
}

/// Reject cycles formed jointly by pending queue order and declared dependencies.
pub(crate) fn validate_queue_graph(queues: &[QueueView]) -> Result<(), ProtocolError> {
    validate_queue_graph_with_dependencies(queues, None)
}

fn validate_queue_graph_with_dependencies(
    queues: &[QueueView],
    dependency_override: Option<(QueueItemId, &[QueueItemId])>,
) -> Result<(), ProtocolError> {
    let known_items: HashSet<_> = queues
        .iter()
        .flat_map(|queue| queue.items.iter().map(|item| item.item_id))
        .collect();
    let mut edges: HashMap<QueueItemId, Vec<QueueItemId>> = HashMap::new();
    let mut indegree: HashMap<QueueItemId, usize> =
        known_items.iter().map(|item_id| (*item_id, 0)).collect();

    let mut add_edge = |before: QueueItemId, after: QueueItemId| {
        edges.entry(before).or_default().push(after);
        *indegree
            .get_mut(&after)
            .expect("queue graph edge endpoint must exist") += 1;
    };
    for queue in queues {
        let pending: Vec<_> = queue
            .items
            .iter()
            .filter(|item| item.is_pending())
            .map(|item| item.item_id)
            .collect();
        for pair in pending.windows(2) {
            add_edge(pair[0], pair[1]);
        }
        for item in queue.items.iter().filter(|item| item.is_pending()) {
            let dependencies = match dependency_override {
                Some((edited_item, dependencies)) if edited_item == item.item_id => dependencies,
                _ => item.depends_on.as_slice(),
            };
            for dependency in dependencies {
                if known_items.contains(dependency) {
                    add_edge(*dependency, item.item_id);
                }
            }
        }
    }

    let mut ready: std::collections::VecDeque<_> = indegree
        .iter()
        .filter_map(|(item_id, degree)| (*degree == 0).then_some(*item_id))
        .collect();
    let mut visited = 0;
    while let Some(item_id) = ready.pop_front() {
        visited += 1;
        if let Some(followers) = edges.get(&item_id) {
            for follower in followers {
                let degree = indegree
                    .get_mut(follower)
                    .expect("queue graph edge endpoint must exist");
                *degree -= 1;
                if *degree == 0 {
                    ready.push_back(*follower);
                }
            }
        }
    }
    if visited != indegree.len() {
        return Err(ProtocolError::new(
            ErrorCode::Conflict,
            "Queue order and dependencies form a cycle",
        ));
    }
    Ok(())
}

/// Return the transitive set of queue items that follow any changed item,
/// including links that cross project queues.
pub(crate) fn affected_items(
    queues: &[QueueView],
    changed: &[QueueItemId],
) -> HashSet<QueueItemId> {
    let mut affected: HashSet<_> = changed.iter().copied().collect();
    loop {
        let previous = affected.len();
        for item in queues.iter().flat_map(|queue| queue.items.iter()) {
            if item
                .depends_on
                .iter()
                .any(|dependency| affected.contains(dependency))
            {
                affected.insert(item.item_id);
            }
        }
        if affected.len() == previous {
            return affected;
        }
    }
}

/// Use the in-flight queue for graph checks after its item has been edited or
/// removed, rather than the stored copy from before the command.
pub(crate) fn with_current_queue(
    mut queues: Vec<QueueView>,
    current: &QueueView,
) -> Vec<QueueView> {
    queues.retain(|queue| queue.project_id != current.project_id);
    queues.push(current.clone());
    queues
}

impl CompanionHub {
    /// Withdraw permissions from foreign items affected by a local queue edit.
    /// `affected` is already closed over the full cross-project graph so chains
    /// cannot retain stale permissions. Remove followers from Run all when the
    /// edit requires fresh approval; queue moves preserve its standing approval.
    pub(crate) fn withdraw_foreign_followers(
        &self,
        tx: &mut store::Write<'_>,
        edited_project: ProjectId,
        affected: &HashSet<QueueItemId>,
        now: Timestamp,
        remove_from_run_all: bool,
    ) -> store::Result<()> {
        let changed: Vec<_> = affected.iter().copied().collect();
        for mut queue in tx.read().list::<QueueView>("queue")? {
            if queue.project_id == edited_project {
                continue;
            }
            let withdrawn = domain::queue::withdraw(&mut queue, &changed);
            if withdrawn.is_empty() {
                continue;
            }
            for item_id in &withdrawn {
                tx.delete("queue_permit", item_id)?;
            }
            if remove_from_run_all {
                for item in queue
                    .items
                    .iter()
                    .filter(|item| withdrawn.contains(&item.item_id))
                {
                    crate::github_run::let_go(tx, queue.project_id, item.task_id)?;
                }
            }
            crate::runs::bump_queue_revision(tx, &mut queue)?;
            self.refresh_queue(tx, &mut queue)?;
            tx.put("queue", queue.project_id, &queue)?;
            crate::runs::sync_queue_attention(tx, &queue, now)?;
            tx.emit(Event::QueueChanged { queue })?;
        }
        Ok(())
    }
}
