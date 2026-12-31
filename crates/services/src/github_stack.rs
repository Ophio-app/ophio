// SPDX-License-Identifier: Apache-2.0
//! Fold notices, not pull requests. A hold still has exactly the same effect
//! on its own pull request, even while a newer notice speaks for it.
use crate::{CompanionHub, github::project_tasks, github_watch};
use ports::github::{Github, Method};
use protocol::{
    AttentionId, Event, ProjectId, ProtocolError,
    github::{PrStage, PrState},
    model::AttentionItem,
    time::Timestamp,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

pub(crate) const STACK: &str = "github_notice_stack";
const COMPARES: &str = "github_notice_ancestors";
const MAX_COMPARE: usize = 12;
const MAX_CACHED: usize = 256;

#[derive(Default, Deserialize, Serialize)]
struct State {
    repo: String,
    entries: BTreeMap<u64, Saved>,
}

#[derive(Clone, Deserialize, Serialize)]
struct Saved {
    id: AttentionId,
    // The unadorned explanation, even if this notice carried others along.
    body: Option<String>,
    cover: Option<Cover>,
}

#[derive(Clone, Deserialize, Serialize)]
struct Cover {
    number: u64,
    older: String,
    newer: String,
    base: String,
    #[serde(default)]
    merged: bool,
}

#[derive(Default, Deserialize, Serialize)]
struct Cache(Vec<(String, String, bool)>);

#[derive(Clone)]
struct Head {
    sha: String,
    state: PrState,
    base: String,
    created: Timestamp,
}

fn head(pr: &Value, number: u64) -> Option<Head> {
    let sha = pr["headRefOid"].as_str()?;
    if pr["number"] != number
        || !matches!(sha.len(), 40 | 64)
        || !sha.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return None;
    }
    let state = match pr["state"].as_str()? {
        "OPEN" => PrState::Open,
        "MERGED" => PrState::Merged,
        "CLOSED" => PrState::Closed,
        _ => return None,
    };
    Some(Head {
        sha: sha.to_owned(),
        state,
        base: pr["baseRefName"].as_str().unwrap_or_default().to_owned(),
        created: crate::github::timestamp(&pr["createdAt"]),
    })
}

fn comparison(answer: &Value, older: &str) -> Option<bool> {
    if answer["base_commit"]["sha"] != older {
        return None;
    }
    match answer["status"].as_str()? {
        "ahead" | "identical" => (answer["merge_base_commit"]["sha"] == older).then_some(true),
        "behind" | "diverged" => Some(false),
        _ => None,
    }
}

struct Comparisons<'a> {
    gh: &'a dyn Github,
    repo: &'a str,
    path: &'a Path,
    local: Option<Option<crate::git::Repository>>,
    cache: Cache,
    remaining: usize,
}

impl Comparisons<'_> {
    async fn contains(&mut self, older: &str, newer: &str) -> bool {
        if older == newer {
            return true;
        }
        if let Some((_, _, answer)) = self
            .cache
            .0
            .iter()
            .find(|(a, b, _)| a == older && b == newer)
        {
            return *answer;
        }
        if self.local.is_none() {
            self.local = Some(crate::git::Repository::open(self.path).await);
        }
        // A positive local answer proves ancestry even in a shallow checkout.
        // A shallow checkout can give a false negative, so ask GitHub then.
        let mut answer = None;
        if let Some(Some(local)) = &self.local {
            if local
                .output(&["merge-base", "--is-ancestor", older, newer])
                .await
                .is_some()
            {
                answer = Some(true);
            } else if local
                .output(&["rev-parse", "--is-shallow-repository"])
                .await
                .as_deref()
                == Some("false")
                && let Some(base) = local.output(&["merge-base", older, newer]).await
            {
                // A complete clone can also prove a non-ancestor; no merge
                // base or an incomplete object history falls back to GitHub.
                answer = Some(base.eq_ignore_ascii_case(older));
            }
        }
        if answer.is_none() && self.remaining > 0 {
            self.remaining -= 1;
            let path = format!("/repos/{}/compare/{older}...{newer}?per_page=1", self.repo);
            if let Ok(Ok(value)) = tokio::time::timeout(
                std::time::Duration::from_secs(3),
                self.gh.rest(Method::Get, &path, None),
            )
            .await
            {
                answer = comparison(&value, older);
            }
        }
        if let Some(answer) = answer {
            if self.cache.0.len() >= MAX_CACHED {
                self.cache.0.remove(0);
            }
            self.cache
                .0
                .push((older.to_owned(), newer.to_owned(), answer));
        }
        answer.unwrap_or(false)
    }
}

fn is_hold(item: &AttentionItem, number: u64) -> bool {
    item.kind == protocol::model::AttentionKind::WaitingForYou
        && item.topic == Some(protocol::notifications::AlertTopic::PrNeedsYou)
        && item.approval_id.is_none()
        && item.report_id.is_none()
        && item.title == format!("PR #{number} needs you")
}

struct Notice {
    item: AttentionItem,
    saved: Saved,
    recorded_head: String,
}

/// Only combine the exact, app-written outside-content explanation produced
/// by `read_outside`. Arbitrary review text may have similar wording but is
/// never shortened as if it came from that template.
fn review_count(reason: &str) -> Option<usize> {
    let found = reason
        .strip_prefix("The check before merging says it found ")?
        .split_once(". ")?
        .0;
    let count = if found == "a problem" {
        1
    } else {
        found.strip_suffix(" problems")?.parse().ok()?
    };
    (reason == crate::pr_notices::read_outside(Some(count))).then_some(count)
}

fn counted_reviews(reviews: &[(Option<u64>, usize)]) -> String {
    let mut counts: Vec<(usize, Vec<String>)> = Vec::new();
    for (number, count) in reviews {
        let place = number.map_or_else(|| "this PR".to_owned(), |n| format!("#{n}"));
        if let Some((_, places)) = counts.iter_mut().find(|(n, _)| n == count) {
            places.push(place);
        } else {
            counts.push((*count, vec![place]));
        }
    }
    let phrases: Vec<_> = counts
        .iter()
        .map(|(count, places)| {
            let problems = if *count == 1 { "problem" } else { "problems" };
            let each = if places.len() == 1 { "" } else { " each" };
            format!(
                "{count} {problems}{each} on {}",
                crate::github_tools::listed(places)
            )
        })
        .collect();
    format!(
        "The checks before merging found {}. They read something a bot or an outsider wrote, so the agent wasn't told. Read the reports, then decide.",
        crate::github_tools::listed(&phrases)
    )
}

fn say(original: Option<&str>, older: &[(u64, Option<&str>)]) -> Option<String> {
    if older.is_empty() {
        return original.map(str::to_owned);
    }
    let numbers: Vec<_> = older.iter().map(|(n, _)| format!("#{n}")).collect();
    let mut parts = vec![format!(
        "This pull request includes the commits from {}.",
        numbers.join(", ")
    )];
    let mut reviews = Vec::new();
    let newest_review = original.and_then(review_count);
    if let Some(count) = newest_review {
        reviews.push((None, count));
    }
    let mut reasons: Vec<(&str, Vec<String>)> = Vec::new();
    for &(number, reason) in older {
        let Some(reason) = reason.filter(|&reason| !check_wait(Some(reason), number)) else {
            continue;
        };
        if let Some(count) = review_count(reason) {
            reviews.push((Some(number), count));
        }
        let number = format!("#{number}");
        if let Some((_, matches)) = reasons.iter_mut().find(|(text, _)| *text == reason) {
            matches.push(number);
        } else {
            reasons.push((reason, vec![number]));
        }
    }
    if let Some(body) = original.filter(|_| reviews.len() < 2 || newest_review.is_none()) {
        parts.push(body.to_owned());
    }
    if reviews.len() > 1 {
        parts.push(counted_reviews(&reviews));
    }
    for (reason, numbers) in reasons {
        if reviews.len() > 1 && review_count(reason).is_some() {
            continue;
        }
        let label = if numbers.len() == 1 { "PR" } else { "PRs" };
        parts.push(format!(
            "{label} {}: {reason}",
            crate::github_tools::listed(&numbers)
        ));
    }
    Some(parts.join("\n\n"))
}

/// Only an ordinary check wait can be settled by a newer PR merging into the
/// same base. PR-specific review findings, conflicts and other holds still
/// need a decision of their own; ancestry does not prove any of those fixed.
fn check_wait(body: Option<&str>, n: u64) -> bool {
    body.is_some_and(|body| {
        body.strip_prefix("Nothing has changed on it for six hours. ")
            .or_else(|| body.strip_prefix("The agent has had 5 rounds on it. "))
            .is_some_and(|body| {
                body.starts_with(&format!("Pull request #{n} isn't green: "))
                    && !body.contains("review thread")
                    && !body.contains("conflicts")
            })
    })
}

pub(crate) async fn reconcile(
    hub: &CompanionHub,
    gh: &dyn Github,
    project: ProjectId,
    path: &Path,
    repo: &str,
    repository: &Value,
    requested: &BTreeSet<u64>,
) -> Result<(), ProtocolError> {
    let now = hub.inner.clock.now();
    let (mut state, cache, notices) = hub.read(|r| {
        let state = r
            .get::<State>(STACK, project)?
            .filter(|s| s.repo == repo)
            .unwrap_or_default();
        let cache = r.get::<Cache>(COMPARES, repo)?.unwrap_or_default();
        let mut notices = BTreeMap::new();
        let tasks = project_tasks(r, project)?;
        for (n, task) in github_watch::watched(&tasks, repo) {
            let Some(g) = task.github.as_deref() else {
                continue;
            };
            let Some(pr) = &g.pr else {
                continue;
            };
            if g.stage != Some(PrStage::Capped) {
                continue;
            }
            let mut items = r.task_attention::<AttentionItem>(task.task_id)?;
            // Read the latest hold, including a manual dismissal as an anchor
            // for notices previously folded beneath it. Never re-open a
            // manually dismissed notice itself.
            items.retain(|item| is_hold(item, n));
            let previous = state.entries.get(&n);
            let Some(item) = items.into_iter().max_by_key(|a| {
                (
                    a.created_at,
                    a.resolved_at.is_none(),
                    previous.is_some_and(|p| p.id == a.attention_id),
                )
            }) else {
                continue;
            };
            let saved = previous.filter(|p| p.id == item.attention_id).cloned();
            if item.resolved_at.is_some() && saved.is_none() {
                continue;
            }
            let saved = saved.unwrap_or_else(|| Saved {
                id: item.attention_id,
                body: item.body.clone(),
                cover: None,
            });
            notices.insert(
                n,
                Notice {
                    item,
                    saved,
                    recorded_head: pr.head.clone(),
                },
            );
        }
        Ok((state, cache, notices))
    })?;
    // A partial read cannot establish the current heads of a stack. Missing
    // closed representatives can be read separately by the next poll.
    let heads: BTreeMap<_, _> = requested
        .iter()
        .filter_map(|n| head(&repository[format!("pr{n}")], *n).map(|h| (*n, h)))
        .collect();
    if notices.len() < 2 && state.entries.is_empty() {
        return hub.write(|tx| {
            tx.put(
                STACK,
                project,
                &State {
                    repo: repo.to_owned(),
                    entries: BTreeMap::new(),
                },
            )
        });
    }
    if notices.keys().any(|n| !heads.contains_key(n)) {
        return Ok(());
    }
    let mut comparisons = Comparisons {
        gh,
        repo,
        path,
        local: None,
        cache,
        remaining: MAX_COMPARE,
    };
    let mut order: Vec<_> = notices.keys().copied().collect();
    order.sort_by_key(|n| std::cmp::Reverse((heads[n].created, *n)));
    let mut roots: Vec<u64> = Vec::new();
    let mut assigned = BTreeMap::new();
    for n in order {
        let here = &heads[&n];
        let old = &notices[&n];
        if here.state != PrState::Open {
            continue;
        }
        if let Some(previous) = &old.saved.cover
            && previous.older == here.sha
            && (previous.merged
                || heads.get(&previous.number).is_some_and(|newer| {
                    newer.state == PrState::Merged
                        && newer.sha == previous.newer
                        && newer.base == previous.base
                }))
            && !here.base.is_empty()
            && here.base == previous.base
            && check_wait(old.saved.body.as_deref(), n)
        {
            assigned.insert(
                n,
                Cover {
                    merged: true,
                    ..previous.clone()
                },
            );
            continue;
        }
        // Dismissing the combined notice is not consent to merge. It only
        // dismisses the list as shown, while its proven relationship holds.
        let dismissed = old.item.resolved_at.is_some() && old.saved.cover.is_none();
        let mut cover = None;
        if !dismissed {
            for &newer in &roots {
                let target = &notices[&newer];
                let already_proved = old.saved.cover.as_ref().is_some_and(|p| {
                    !p.merged
                        && p.number == newer
                        && p.older == here.sha
                        && p.newer == heads[&newer].sha
                });
                if target.item.resolved_at.is_some()
                    && target.saved.cover.is_none()
                    && !already_proved
                {
                    continue;
                }
                if already_proved || comparisons.contains(&here.sha, &heads[&newer].sha).await {
                    cover = Some(Cover {
                        number: newer,
                        older: here.sha.clone(),
                        newer: heads[&newer].sha.clone(),
                        base: heads[&newer].base.clone(),
                        merged: false,
                    });
                    break;
                }
            }
        }
        match cover {
            Some(cover) => {
                assigned.insert(n, cover);
            }
            None => roots.push(n),
        }
    }
    hub.write(|tx| {
        // Changes while GitHub was being read win; do not overwrite a click,
        // a new hold, or the head of a different PR with a stale answer.
        let tasks = project_tasks(&tx.read(), project)?;
        let watched = github_watch::watched(&tasks, repo);
        for (n, notice) in &notices {
            let still = watched
                .get(n)
                .and_then(|task| task.github.as_deref())
                .is_some_and(|g| {
                    g.stage == Some(PrStage::Capped)
                        && g.pr.as_ref().is_some_and(|p| {
                            p.head == notice.recorded_head && p.head == heads[n].sha
                        })
                });
            let current: Option<AttentionItem> =
                tx.read().get("attention", notice.item.attention_id)?;
            if !still || current.is_none_or(|item| item != notice.item) {
                return Ok(());
            }
        }
        state.repo = repo.to_owned();
        state.entries.clear();
        let mut recount = BTreeSet::new();
        for (n, notice) in &notices {
            let Notice { item, saved, .. } = notice;
            if let Some(cover) = assigned.get(n) {
                if item.resolved_at.is_none() {
                    crate::waiting::resolve(tx, item.clone(), now)?;
                    recount.extend(item.task_id);
                }
                state.entries.insert(
                    *n,
                    Saved {
                        cover: Some(cover.clone()),
                        ..saved.clone()
                    },
                );
                continue;
            }
            let included: Vec<_> = assigned
                .iter()
                .filter(|(_, cover)| !cover.merged && cover.number == *n)
                .map(|(older, _)| (*older, notices[older].saved.body.as_deref()))
                .collect();
            let body = say(saved.body.as_deref(), &included);
            let restore = item.resolved_at.is_some() && saved.cover.is_some();
            let id = if restore {
                let item = AttentionItem {
                    attention_id: AttentionId::new(),
                    body,
                    created_at: now,
                    resolved_at: None,
                    alert_handled_at: None,
                    ..item.clone()
                };
                let id = item.attention_id;
                github_watch::raise_item(tx, item)?;
                id
            } else {
                if item.resolved_at.is_none() && item.body != body {
                    let item = AttentionItem {
                        body,
                        ..item.clone()
                    };
                    tx.put("attention", item.attention_id, &item)?;
                    tx.emit(Event::AttentionUpserted { item })?;
                }
                item.attention_id
            };
            if !included.is_empty() {
                state.entries.insert(
                    *n,
                    Saved {
                        id,
                        cover: None,
                        ..saved.clone()
                    },
                );
            }
        }
        for task in recount {
            crate::runs::recount_attention(tx, task)?;
        }
        tx.put(STACK, project, &state)?;
        tx.put(COMPARES, repo, &comparisons.cache)
    })
}

/// Apply the existing billing cleanup to the original notice, not to an
/// explanation that has had other pull requests added to it. A covered row
/// has already been resolved; forget its saved reason so it cannot return.
pub(crate) fn withdraw_old_billing_hold(
    tx: &mut store::Write<'_>,
    task: &protocol::model::Task,
    number: u64,
    expected: &[String],
    now: Timestamp,
) -> store::Result<(bool, bool)> {
    let mut state = tx.read().get::<State>(STACK, task.project_id)?;
    let mut cleared = false;
    let mut held_elsewhere = false;
    for item in tx.read().task_attention::<AttentionItem>(task.task_id)? {
        if !is_hold(&item, number) {
            continue;
        }
        let saved = state.as_mut().and_then(|state| {
            state
                .entries
                .get(&number)
                .filter(|s| s.id == item.attention_id)
        });
        if item.resolved_at.is_some() && saved.is_none_or(|s| s.cover.is_none()) {
            continue;
        }
        let body = saved.map_or(item.body.as_ref(), |s| s.body.as_ref());
        if body.is_none_or(|body| !expected.contains(body)) {
            held_elsewhere = true;
            continue;
        }
        if saved.is_some()
            && let Some(state) = &mut state
        {
            state.entries.remove(&number);
            tx.put(STACK, task.project_id, state)?;
        }
        if item.resolved_at.is_none() {
            crate::waiting::resolve(tx, item, now)?;
        }
        cleared = true;
    }
    Ok((cleared, held_elsewhere))
}

/// Change only the watcher's old check-only sentence; do not replace an
/// escalation, a review finding, or a hold made for another reason. Update
/// the original even when the row is currently folded under another PR.
pub(crate) fn correct_reason(
    tx: &mut store::Write<'_>,
    task: &protocol::model::Task,
    number: u64,
    before: &str,
    after: &str,
) -> store::Result<()> {
    let mut state = tx
        .read()
        .get::<State>(STACK, task.project_id)?
        .unwrap_or_default();
    for item in tx.read().task_attention::<AttentionItem>(task.task_id)? {
        let mut item = item;
        if !is_hold(&item, number) {
            continue;
        }
        let saved = state
            .entries
            .get_mut(&number)
            .filter(|s| s.id == item.attention_id);
        if item.resolved_at.is_some() && saved.as_ref().is_none_or(|s| s.cover.is_none()) {
            continue;
        }
        let body = saved
            .as_ref()
            .map_or(item.body.as_deref(), |s| s.body.as_deref());
        let Some(body) = body else {
            continue;
        };
        let Some(prefix) = body.strip_suffix(before).filter(|prefix| {
            matches!(
                *prefix,
                "" | "Nothing has changed on it for six hours. "
                    | "The agent has had 5 rounds on it. "
            )
        }) else {
            continue;
        };
        let fixed = format!("{prefix}{after}");
        if let Some(saved) = saved {
            saved.body = Some(fixed.clone());
            tx.put(STACK, task.project_id, &state)?;
            // Keep the combined notice's explanation intact until the stack
            // is reconciled, even if it still includes other PRs.
            if item.resolved_at.is_none() {
                continue;
            }
        }
        item.body = Some(fixed);
        tx.put("attention", item.attention_id, &item)?;
        if item.resolved_at.is_none() {
            tx.emit(Event::AttentionUpserted { item })?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pr_notices::read_outside;

    #[test]
    fn a_ten_request_notice_keeps_every_distinct_decision_without_the_check_waits() {
        let before_merging = "The check before merging didn't finish, so it won't merge by itself.";
        let latest = read_outside(Some(1));
        let reviews = [7, 7, 1, 3, 2].map(|n| read_outside(Some(n)));
        let waits = [12, 14, 17].map(|n| format!("Nothing has changed on it for six hours. Pull request #{n} isn't green: failing: `test`."));
        let older = [
            (11, Some(before_merging)),
            (12, Some(waits[0].as_str())),
            (13, Some(reviews[0].as_str())),
            (14, Some(waits[1].as_str())),
            (15, Some(reviews[1].as_str())),
            (16, Some(reviews[2].as_str())),
            (17, Some(waits[2].as_str())),
            (18, Some(reviews[3].as_str())),
            (19, Some(reviews[4].as_str())),
        ];
        let body = say(Some(&latest), &older).unwrap();
        assert!(body.contains("commits from #11, #12, #13, #14, #15, #16, #17, #18, #19."));
        assert!(body.contains(&format!("PR #11: {before_merging}")));
        assert!(body.contains("1 problem each on this PR and #16"), "{body}");
        assert!(body.contains("7 problems each on #13 and #15"), "{body}");
        assert!(body.contains("3 problems on #18"), "{body}");
        assert!(body.contains("2 problems on #19"), "{body}");
        assert_eq!(body.matches("the agent wasn't told").count(), 1);
        assert!(!body.contains("failing"));
        assert_eq!(
            say(Some(&reviews[0]), &[]).as_deref(),
            Some(reviews[0].as_str())
        );
    }

    #[test]
    fn combined_notice_groups_identical_reasons_but_keeps_conflicts_and_other_holds() {
        let same = "The review found a missing safeguard.";
        let conflict = "Nothing has changed on it for six hours. Pull request #4 isn't green: it conflicts with `main`.";
        let review = "The agent has had 5 rounds on it. Pull request #5 isn't green: 1 review thread is open.";
        let body = say(
            None,
            &[
                (2, Some(same)),
                (3, Some(same)),
                (4, Some(conflict)),
                (5, Some(review)),
            ],
        )
        .unwrap();
        assert!(
            body.contains("PRs #2 and #3: The review found a missing safeguard."),
            "{body}"
        );
        assert_eq!(body.matches(same).count(), 1);
        assert!(body.contains(conflict));
        assert!(body.contains(review));
    }
}
