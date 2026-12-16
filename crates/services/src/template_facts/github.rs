// SPDX-License-Identifier: Apache-2.0
//! Read-only GitHub counts for the Morning briefing. Remote text is used
//! only to count or classify the answers, never copied into the facts.
use super::{DAY_MS, FactsFor, label};
use crate::CompanionHub;
use ports::github::{Github, Method};
use protocol::error::ErrorCode;
use protocol::github::GithubMode;
use protocol::model::Project;
use protocol::time::Timestamp;
use serde::Serialize;
use serde_json::{Value, json};
use std::{cmp::Reverse, time::Duration};
use tokio::{
    sync::OnceCell,
    time::{Instant, timeout_at},
};

const MAX_PROJECTS: usize = 8;
const PAGE_SIZE: usize = 30;
const REQUEST_WAIT: Duration = Duration::from_secs(3);
const RUN_NOW_WAIT: Duration = Duration::from_secs(5);
const SCHEDULED_WAIT: Duration = Duration::from_secs(15);

pub(crate) const MEANINGS: &[&str] = &[
    "For this briefing, use only the GitHub results Ophio gathered. Do not try to contact GitHub yourself, even when results are missing.",
    "The top-level `github` is a separate, live read by Ophio, not the stored GitHub workflow or pull requests under each overnight project. Its `status` is `collected` if project results are listed where possible, `not_configured` if this computer has no GitHub integration, or `couldnt_read` if the project list couldn't be read.",
    "`github.since` is when the last briefing started, or 24 hours before this one if there was no last run, in milliseconds since 1970. `new_issues` counts issues opened from then onward, even if now closed, and excludes pull requests. `reviews_waiting` counts open pull requests that directly request the signed-in person's review now. Each has a `count`; if `at_least` is true the page limit may have left more, so even a zero isn't proof of none.",
    "`default_branch_ci` describes the checks on the current head of the default branch: `failing`, `passing`, `pending`, `none` (no checks or no branch), or `unknown` (couldn't tell).",
    "In `github.projects`, `project` is the person's own short name for a project. Its `status` is `checked`, `not_on_github` (no GitHub origin), `signed_out` (no working GitHub sign-in), or `couldnt_read` (some or all results couldn't be read). Unread counts are omitted, not zero.",
    "`github.not_checked` counts projects not listed: `github_off` is workflow off, `project_limit` is beyond the project cap, and `time_limit` is not reached before time ran out. `github.cut_short` means the project cap or the overall time limit cut the read short.",
];

#[derive(Serialize)]
struct Briefing {
    status: Coverage,
    since: Timestamp,
    projects: Vec<ProjectReading>,
    not_checked: NotChecked,
    cut_short: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum Coverage {
    Collected,
    NotConfigured,
    CouldntRead,
}

#[derive(Default, Serialize)]
struct NotChecked {
    github_off: usize,
    project_limit: usize,
    time_limit: usize,
}

#[derive(Serialize)]
struct ProjectReading {
    project: String,
    status: ReadingStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    new_issues: Option<Count>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reviews_waiting: Option<Count>,
    #[serde(skip_serializing_if = "Option::is_none")]
    default_branch_ci: Option<Ci>,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
enum ReadingStatus {
    Checked,
    NotOnGithub,
    SignedOut,
    CouldntRead,
}

#[derive(Serialize)]
struct Count {
    count: usize,
    at_least: bool,
}

#[derive(PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Ci {
    Failing,
    Passing,
    Pending,
    None,
    Unknown,
}

fn request_deadline(deadline: Instant) -> Instant {
    deadline.min(Instant::now() + REQUEST_WAIT)
}

pub(crate) async fn gather(
    hub: &CompanionHub,
    about: FactsFor,
    now: Timestamp,
    manual: bool,
) -> Value {
    let since = about
        .previous_run
        .unwrap_or_else(|| Timestamp(now.0.saturating_sub(DAY_MS)));
    let deadline = Instant::now() + if manual { RUN_NOW_WAIT } else { SCHEDULED_WAIT };
    let mut facts = Briefing {
        status: Coverage::Collected,
        since,
        projects: Vec::new(),
        not_checked: NotChecked::default(),
        cut_short: false,
    };
    let Ok(gh) = hub.github() else {
        facts.status = Coverage::NotConfigured;
        return json!(facts);
    };
    let Ok(mut projects) = hub.read(|r| match about.project {
        Some(id) => Ok(vec![r.require("project", id)?]),
        None => r.list::<Project>("project"),
    }) else {
        facts.status = Coverage::CouldntRead;
        return json!(facts);
    };
    // Prefer newer projects when there are more than one look can cover.
    projects.sort_unstable_by_key(|p| (Reverse(p.created_at), p.project_id));
    let total = projects.len();
    let login = OnceCell::new();
    for (i, project) in projects.into_iter().enumerate() {
        if Instant::now() >= deadline {
            facts.not_checked.time_limit = total - i;
            break;
        }
        let settings = hub.github_settings(project.project_id);
        if settings.as_ref().is_ok_and(|s| s.mode == GithubMode::Off) {
            facts.not_checked.github_off += 1;
            continue;
        }
        if facts.projects.len() >= MAX_PROJECTS {
            facts.not_checked.project_limit += 1;
            continue;
        }
        let mut reading = ProjectReading {
            project: if project.home {
                "Home".into()
            } else if project.one_off {
                "a one-off folder".into()
            } else {
                label(&project.name).unwrap_or_else(|| "an unnamed project".into())
            },
            status: ReadingStatus::CouldntRead,
            new_issues: None,
            reviews_waiting: None,
            default_branch_ci: None,
        };
        if settings.is_ok() {
            match timeout_at(deadline, hub.on_github(project.project_id)).await {
                Ok(Ok((owner, name))) => {
                    match login
                        .get_or_init(|| async {
                            if Instant::now() >= deadline {
                                return Err(ReadingStatus::CouldntRead);
                            }
                            match timeout_at(request_deadline(deadline), crate::github::login(&*gh))
                                .await
                            {
                                Ok(Ok(login)) if !login.is_empty() => Ok(login),
                                Ok(Err(error)) if error.code == ErrorCode::AccountNotReady => {
                                    Err(ReadingStatus::SignedOut)
                                }
                                _ => Err(ReadingStatus::CouldntRead),
                            }
                        })
                        .await
                    {
                        Ok(login) => {
                            let (issues, reviews, ci) = tokio::join!(
                                new_issues(&*gh, &owner, &name, since, deadline),
                                reviews_waiting(&*gh, &owner, &name, login, deadline),
                                default_branch_ci(&*gh, &owner, &name, deadline),
                            );
                            if issues.is_some() && reviews.is_some() && ci != Ci::Unknown {
                                reading.status = ReadingStatus::Checked;
                            }
                            reading.new_issues = issues;
                            reading.reviews_waiting = reviews;
                            reading.default_branch_ci = Some(ci);
                        }
                        Err(status) => reading.status = *status,
                    }
                }
                Ok(Err(error)) if error.code == ErrorCode::Unsupported => {
                    reading.status = ReadingStatus::NotOnGithub;
                }
                _ => {}
            }
        }
        facts.projects.push(reading);
    }
    facts.cut_short = facts.not_checked.project_limit > 0 || Instant::now() >= deadline;
    json!(facts)
}

async fn get_page(gh: &dyn Github, path: &str, deadline: Instant) -> Option<Value> {
    if Instant::now() >= deadline {
        return None;
    }
    timeout_at(request_deadline(deadline), gh.rest(Method::Get, path, None))
        .await
        .ok()?
        .ok()
}

async fn new_issues(
    gh: &dyn Github,
    owner: &str,
    name: &str,
    since: Timestamp,
    deadline: Instant,
) -> Option<Count> {
    let path = format!(
        "/repos/{owner}/{name}/issues?state=all&sort=created&direction=desc&per_page={PAGE_SIZE}"
    );
    let answer = get_page(gh, &path, deadline).await?;
    let page = answer.as_array()?;
    let mut count = 0;
    let mut past_window = false;
    for issue in page.iter().take(PAGE_SIZE) {
        let when = time::OffsetDateTime::parse(
            issue["created_at"].as_str()?,
            &time::format_description::well_known::Rfc3339,
        )
        .ok()?;
        if when.unix_timestamp_nanos() < i128::from(since.0) * 1_000_000 {
            // The endpoint sorts by opening time, newest first.
            past_window = true;
            break;
        }
        if issue.get("pull_request").is_none_or(Value::is_null) {
            count += 1;
        }
    }
    Some(Count {
        count,
        at_least: page.len() >= PAGE_SIZE && !past_window,
    })
}

async fn reviews_waiting(
    gh: &dyn Github,
    owner: &str,
    name: &str,
    login: &str,
    deadline: Instant,
) -> Option<Count> {
    let path = format!("/repos/{owner}/{name}/pulls?state=open&per_page={PAGE_SIZE}");
    let answer = get_page(gh, &path, deadline).await?;
    let page = answer.as_array()?;
    let mut count = 0;
    for pr in page.iter().take(PAGE_SIZE) {
        let mut requested = false;
        for reviewer in pr["requested_reviewers"].as_array()? {
            requested |= reviewer["login"].as_str()?.eq_ignore_ascii_case(login);
        }
        count += usize::from(requested);
    }
    Some(Count {
        count,
        at_least: page.len() >= PAGE_SIZE,
    })
}

// Like the existing pull-request check rollup, this includes both check runs
// and commit statuses. The branch and its check names need not be requested.
const DEFAULT_BRANCH_CI: &str = "query($owner:String!,$name:String!){repository(owner:$owner,name:$name){defaultBranchRef{target{... on Commit{statusCheckRollup{state}}}}}}";

async fn default_branch_ci(gh: &dyn Github, owner: &str, name: &str, deadline: Instant) -> Ci {
    if Instant::now() >= deadline {
        return Ci::Unknown;
    }
    let Ok(Ok(answer)) = timeout_at(
        request_deadline(deadline),
        gh.graphql(DEFAULT_BRANCH_CI, json!({"owner": owner, "name": name})),
    )
    .await
    else {
        return Ci::Unknown;
    };
    let branch = answer["repository"].get("defaultBranchRef");
    if branch == Some(&Value::Null) {
        return Ci::None;
    }
    match branch.and_then(|b| b["target"].get("statusCheckRollup")) {
        Some(Value::Null) => Ci::None,
        Some(rollup) => match rollup["state"].as_str() {
            Some("SUCCESS") => Ci::Passing,
            Some("FAILURE" | "ERROR") => Ci::Failing,
            Some("PENDING" | "EXPECTED") => Ci::Pending,
            _ => Ci::Unknown,
        },
        None => Ci::Unknown,
    }
}
