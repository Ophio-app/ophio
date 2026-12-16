// SPDX-License-Identifier: Apache-2.0
//! A scheduled run's Git. Ophio gives the run no GitHub credentials: no
//! GitHub account, credential helper or token, and github.com's usual SSH
//! addresses are read as HTTPS. That keeps Ophio's own access out of the
//! run; it is not a wall, since a run with full access can still use an SSH
//! key or sign-in saved on the computer (see docs/scheduled-tasks.md). It
//! commits on the branch Ophio named for it and finishes, and Ophio
//! uploads nothing for it. Its summary tells the person how many commits
//! that run added on the branch on this computer. The run itself may
//! suggest an ordinary follow-up to open a draft pull request from them,
//! which the person reads before starting it as a separate task.
//!
//! As the run first starts, Ophio fetches the default branch read-only with
//! the GitHub account into a copy of its own, then hands that copy to the
//! run, in its scratch folder, to fetch from: it holds GitHub's objects and
//! borrows the project's. The tip it fetched is where the branch must
//! start. If GitHub can't be reached then, the run starts from the default
//! branch as this computer has it, and its summary says so. A resumed run
//! starts where it first did, without fetching again. Git with the
//! account's token never runs in a folder the run could have changed: the
//! project's own settings could send the token elsewhere.

use crate::{CompanionHub, error, github::github_error, internal};
use ports::RunEnv;
use ports::github::ReportGit;
use protocol::{
    ErrorCode, Event, ProtocolError, RunId, TaskId,
    github::{GithubRepo, ScheduledBranch, ScheduledSaved},
    model::{Project, Run, Task},
};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Where the run's branch must start: the default branch as Ophio fetched
/// it, or found it here, when the run first started. By task id.
const BASE: &str = "scheduled_branch_base";
/// Ophio's own copies, under the data folder.
const COPIES: &str = "scheduled-git";
/// Where each run of a scheduled task started on its branch, by run id.
const RUN_START: &str = "scheduled_run_start";
/// How many runs' saved commits a task keeps.
const MOST_SAVED: usize = 32;
/// The empty `gh` configuration a scheduled run is given: signed in to
/// nothing.
const NO_GH: &str = "github-withheld";
/// The copy the run fetches from, in its scratch folder.
const FOR_RUN: &str = "ophio-github.git";
/// What a run a schedule started is told when it tries to change anything
/// on GitHub, by any route.
pub(crate) const POSTS_NOTHING: &str = "A scheduled run posts nothing on GitHub. Commit your work on this run's branch and finish: the commits stay on this computer, Øphio uploads nothing for this run, and the run's summary shows the person where they are. Put anything else you found in your final answer.";

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Base {
    default_branch: String,
    commit: String,
    /// GitHub couldn't be reached, so this is the computer's own default
    /// branch.
    #[serde(default)]
    local: bool,
}

/// Where a scheduled run's branch starts, as the run is told.
pub(crate) struct Start {
    pub default_branch: String,
    pub commit: String,
    /// The copy of GitHub's default branch for the run to fetch from.
    pub copy: Option<PathBuf>,
    /// Øphio couldn't fetch from GitHub as the run first started.
    pub local: bool,
}

/// A copy of Øphio's own, deleted when dropped.
struct OwnCopy(PathBuf);
impl Drop for OwnCopy {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Removes the copies a companion that died while fetching or counting left
/// in `data`. Only for start-up, under the data folder's lock, when none is
/// in use: only folders named as a copy is are removed, and a link is left
/// alone.
pub(crate) fn sweep_copies(data: &Path) {
    let Ok(entries) = std::fs::read_dir(data.join(COPIES)) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let is_copy = name
            .to_str()
            .and_then(|name| {
                uuid::Uuid::try_parse(name)
                    .ok()
                    .filter(|id| id.to_string() == name)
            })
            .is_some();
        if !is_copy || !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            continue;
        }
        if let Err(err) = std::fs::remove_dir_all(entry.path()) {
            tracing::warn!(?name, %err, "could not remove a leftover copy of a repository");
        }
    }
}

/// Git in a copy of Øphio's own: no settings but Øphio's, no hooks, and
/// nothing from the environment that could point it elsewhere.
fn copy_git(dir: &Path) -> tokio::process::Command {
    let mut command = tokio::process::Command::new("git");
    command
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.fsmonitor=false",
        ])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    command
}

/// What `args` print in `dir`, trimmed, or None if it fails.
async fn in_copy(dir: &Path, args: &[&str]) -> Option<String> {
    let mut command = copy_git(dir);
    command.args(args);
    let out = tokio::time::timeout(std::time::Duration::from_secs(30), command.output())
        .await
        .ok()?
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

fn failed(what: &str) -> ProtocolError {
    error(ErrorCode::NativeFailure, format!("Øphio couldn't {what}."))
}

/// The project's object store, read without its settings running anything.
/// It is wherever the project's `.git` leads, as Git itself finds it, so a
/// project kept with `--separate-git-dir`, a linked `.git` or objects
/// folder, a linked worktree and a submodule all work. Anything that can
/// write the project's `.git` can also make it borrow another repository's
/// objects, as Git allows through `objects/info/alternates`, and no check of
/// the folder's layout stops that. What it gains is small: Ophio's copy can
/// read those objects, so the run's summary could count commits that came
/// from there, and Ophio's read-only fetch offers GitHub the ids of the
/// borrowed repositories' branch tips, as it does the project's own, to
/// fetch less. No content leaves: scheduled Git never pushes, and the
/// account refuses a scheduled run's push. The run itself, given the copy,
/// reads only what its own access lets it read.
async fn objects_of(project: &Project) -> Result<PathBuf, ProtocolError> {
    let path = Path::new(&project.host_path);
    let repository = crate::git::Repository::open(path)
        .await
        .ok_or_else(|| failed("read the project's Git folder"))?;
    let objects = repository.common_dir().join("objects");
    std::fs::canonicalize(&objects).map_err(|_| failed("read the project's Git folder"))
}

/// The commit `name` names in the project, if it does.
async fn commit_in(project: &Project, name: &str) -> Option<String> {
    crate::git::output(
        Path::new(&project.host_path),
        &[
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{name}^{{commit}}"),
        ],
    )
    .await
}

/// The default branch this computer can tell for `project`, for a
/// scheduled run that starts while GitHub can't be read. In order: the
/// branch the occurrence first started from, the one `origin` last named,
/// `origin`'s `main` or `master`, then Git's `init.defaultBranch`. Each only
/// when this computer has it, here or as `origin`'s, and never the run's
/// own branch. Never the branch the project's folder happens to be on: that
/// may be a feature branch.
pub(crate) async fn local_default(
    project: &Project,
    recorded: Option<String>,
    own: Option<&str>,
) -> Option<String> {
    let path = Path::new(&project.host_path);
    let named = |args: &'static [&'static str]| crate::git::output(path, args);
    let origin = (named(&["symbolic-ref", "--short", "refs/remotes/origin/HEAD"]).await)
        .and_then(|head| head.strip_prefix("origin/").map(str::to_owned));
    let candidates = [
        recorded,
        origin,
        Some("main".to_owned()),
        Some("master".to_owned()),
        named(&["config", "--get", "init.defaultBranch"]).await,
    ];
    for branch in candidates.into_iter().flatten() {
        let branch = branch.trim().to_owned();
        if branch.is_empty() || Some(branch.as_str()) == own {
            continue;
        }
        if commit_in(project, &format!("refs/heads/{branch}"))
            .await
            .is_some()
            || commit_in(project, &format!("refs/remotes/origin/{branch}"))
                .await
                .is_some()
        {
            return Some(branch);
        }
    }
    None
}

/// The repository as this computer knows it, for a scheduled run that
/// starts while GitHub can't be read and nothing was kept of it, with its
/// default branch from `local_default`.
fn local_repo(owner: &str, name: &str, default_branch: String) -> GithubRepo {
    GithubRepo {
        owner: owner.to_owned(),
        name: name.to_owned(),
        url: format!("https://github.com/{owner}/{name}"),
        default_branch,
        private: true,
        admin: false,
        push: false,
        owned: false,
        protected: None,
        runs_checks: None,
        deploys: false,
        private_reporting: None,
    }
}

impl CompanionHub {
    /// The repository from what this computer knows of it, when GitHub
    /// couldn't be read (`unreached`) as scheduled task `task` starts.
    /// Refused, saying why, when no default branch can be told here.
    pub(crate) async fn scheduled_offline_repo(
        &self,
        task: &Task,
        project: &Project,
        owner: &str,
        name: &str,
        unreached: ProtocolError,
    ) -> Result<GithubRepo, ProtocolError> {
        // A resumed occurrence works on from the commit it first started
        // from, which `scheduled_start` finds again: nothing here needs to
        // be resolved for it, and a branch name that has moved or gone
        // since doesn't stop it.
        if let Some(recorded) = self.read(|r| r.get::<Base>(BASE, task.task_id))? {
            return Ok(local_repo(owner, name, recorded.default_branch));
        }
        let own = task.branch.as_ref().map(|b| b.name.as_str());
        match local_default(project, None, own).await {
            Some(default_branch) => Ok(local_repo(owner, name, default_branch)),
            None => Err(error(
                unreached.code,
                format!(
                    "{} Øphio also found no default branch of this repository on this computer to start from, so this scheduled run can't start. Once GitHub can be reached, it can.",
                    unreached.message.trim_end()
                ),
            )),
        }
    }

    /// A scheduled run's environment, signed in to GitHub nowhere: its
    /// `gh` reads an empty configuration, no token is set, every Git
    /// credential helper is off, and github.com's SSH addresses are read as
    /// HTTPS, which asks for credentials it doesn't have.
    pub(crate) fn withhold_github(&self, env: &mut RunEnv) -> Result<(), ProtocolError> {
        let empty = self.inner.data.join(NO_GH);
        std::fs::create_dir_all(&empty).map_err(internal)?;
        let set = |env: &mut RunEnv, name: &str, value: String| {
            env.0.retain(|(n, _)| n != name);
            env.0.push((name.to_owned(), value));
        };
        set(env, "GH_CONFIG_DIR", empty.to_string_lossy().into_owned());
        for name in [
            "GH_TOKEN",
            "GITHUB_TOKEN",
            "GH_ENTERPRISE_TOKEN",
            "GITHUB_ENTERPRISE_TOKEN",
        ] {
            set(env, name, String::new());
        }
        set(env, "GIT_TERMINAL_PROMPT", "0".into());
        let mut config = vec![
            ("credential.helper", String::new()),
            ("credential.https://github.com.helper", String::new()),
        ];
        for ssh in [
            "git@github.com:",
            "ssh://git@github.com/",
            "ssh://git@ssh.github.com:443/",
        ] {
            config.push(("url.https://github.com/.insteadOf", ssh.into()));
        }
        crate::github_tools::git_config(env, &config);
        Ok(())
    }

    /// As a scheduled run starts: where its branch starts. The first time,
    /// the default branch fetched from GitHub into a copy in its scratch
    /// folder, for the run to fetch from, or, when that fails, the default
    /// branch as this computer has it. After that, the same commit again,
    /// without fetching.
    pub(crate) async fn scheduled_start(
        &self,
        task: &Task,
        project: &Project,
        repo: &GithubRepo,
        scratch: Option<&Path>,
    ) -> Result<Start, ProtocolError> {
        let scratch = scratch.ok_or_else(|| failed("make this run's scratch folder"))?;
        let given = scratch.join(FOR_RUN);
        let start = |base: Base, copy: Option<PathBuf>| Start {
            default_branch: base.default_branch,
            commit: base.commit,
            copy,
            local: base.local,
        };
        // Checked before anything is fetched: a resumed occurrence works
        // on from the commit it first started from.
        if let Some(base) = self.read(|r| r.get::<Base>(BASE, task.task_id))? {
            let copy = given.is_dir().then_some(given);
            return Ok(start(base, copy));
        }
        let default = &repo.default_branch;
        let (commit, copy, local) = match self.fetch_default(project, repo).await {
            Ok((copy, tip)) => {
                // Handed over whole: the copy the run may change is never
                // used with the token again.
                let _ = std::fs::remove_dir_all(&given);
                std::fs::rename(&copy.0, &given)
                    .map_err(|_| failed("hand the run its copy of GitHub"))?;
                (tip, Some(given), false)
            }
            // GitHub is unavailable or signed out: the run still does its
            // work locally, from the default branch here.
            Err(_) => {
                let here = match commit_in(project, &format!("refs/heads/{default}")).await {
                    Some(here) => Some(here),
                    None => commit_in(project, &format!("refs/remotes/origin/{default}")).await,
                };
                let here = here.ok_or_else(|| {
                    failed(&format!(
                        "fetch `{default}` from GitHub, and this computer has no copy of it"
                    ))
                })?;
                (here, None, true)
            }
        };
        let base = self.write(|tx| {
            if let Some(base) = tx.read().get::<Base>(BASE, task.task_id)? {
                return Ok(base);
            }
            let base = Base {
                default_branch: default.clone(),
                commit,
                local,
            };
            tx.put(BASE, task.task_id, &base)?;
            Ok(base)
        })?;
        Ok(start(base, copy))
    }

    /// The default branch fetched from GitHub into a fresh copy, and its tip.
    async fn fetch_default(
        &self,
        project: &Project,
        repo: &GithubRepo,
    ) -> Result<(OwnCopy, String), ProtocolError> {
        let gh = self.github()?;
        let copy = self.fresh_copy(project).await?;
        let default = &repo.default_branch;
        gh.report_git(
            &format!("{}/{}", repo.owner, repo.name),
            &copy.0,
            ReportGit::FetchBranch {
                branch: default.clone(),
            },
        )
        .await
        .map_err(github_error)?;
        let tip = in_copy(
            &copy.0,
            &[
                "rev-parse",
                "--verify",
                "--end-of-options",
                &format!("refs/remotes/origin/{default}^{{commit}}"),
            ],
        )
        .await
        .ok_or_else(|| failed(&format!("fetch `{default}` from GitHub")))?;
        Ok((copy, tip))
    }

    /// Records where run `run_id` of scheduled task `task` starts on its
    /// branch, once per run: the branch's tip here when it already holds
    /// earlier runs' commits, otherwise where the branch starts. That run's
    /// receipt counts only the commits it added past this.
    pub(crate) async fn note_scheduled_run_start(
        &self,
        task: &Task,
        project: &Project,
        run_id: RunId,
        start: &Start,
    ) -> Result<(), ProtocolError> {
        if self.read(|r| r.get::<String>(RUN_START, run_id))?.is_some() {
            return Ok(());
        }
        let tip = match task.branch.as_ref() {
            Some(own) => commit_in(project, &format!("refs/heads/{}", own.name)).await,
            None => None,
        };
        let from = match tip {
            Some(tip) if tip == start.commit => tip,
            // When the count can't be made, the branch's tip: the run then
            // counts only what it adds, rather than being refused.
            Some(tip) => match self.commits_past(project, &start.commit, &tip).await {
                Ok(0) => start.commit.clone(),
                _ => tip,
            },
            None => start.commit.clone(),
        };
        self.write(|tx| {
            if tx.read().get::<String>(RUN_START, run_id)?.is_none() {
                tx.put(RUN_START, run_id, &from)?;
            }
            Ok(())
        })
    }

    /// Freeze the commits this run saved before giving up its writer. A
    /// continuation without the scheduled branch setup has no start marker:
    /// it must not count the branch's earlier commits as its own.
    pub(crate) async fn note_scheduled_branch(
        &self,
        task_id: TaskId,
        run_id: RunId,
    ) -> Result<(), ProtocolError> {
        let Some((base, project, own, from)) = self.read(|r| {
            let Some(from) = r.get::<String>(RUN_START, run_id)? else {
                return Ok(None);
            };
            let (Some(task), Some(base), Some(run)) = (
                r.get::<Task>("task", task_id)?,
                r.get::<Base>(BASE, task_id)?,
                r.get::<Run>("run", run_id)?,
            ) else {
                return Ok(None);
            };
            if !owns_scheduled_branch(&task, &run) {
                return Ok(None);
            }
            let Some(own) = task.branch.map(|b| b.name) else {
                return Ok(None);
            };
            Ok(r.get::<Project>("project", task.project_id)?
                .map(|project| (base, project, own, from)))
        })?
        else {
            return Ok(());
        };
        let commits = match commit_in(&project, &format!("refs/heads/{own}")).await {
            // The recorded start is either the branch's base or one of
            // its descendants. Only work that descends from that start counts.
            Some(tip) => self.commits_past(&project, &from, &tip).await?,
            None => 0,
        };
        let now = self.inner.clock.now();
        self.write(|tx| {
            // A competing exit or Stop may already have saved this count
            // and let a new writer start while Git was running.
            let (Some(task), Some(mut run)) = (
                tx.read().get::<Task>("task", task_id)?,
                tx.read().get::<Run>("run", run_id)?,
            ) else {
                return Ok(());
            };
            if !owns_scheduled_branch(&task, &run)
                || task.branch.as_ref().is_none_or(|b| b.name != own)
                || tx.read().get::<String>(RUN_START, run_id)?.as_deref() != Some(from.as_str())
            {
                return Ok(());
            }
            let Some(github) = task.github.as_deref() else {
                return Ok(());
            };
            let mut saved = github
                .scheduled
                .as_ref()
                .map(|s| s.saved.clone())
                .unwrap_or_default();
            saved.retain(|s| s.run_id != run_id);
            if commits > 0 {
                saved.push(ScheduledSaved {
                    run_id,
                    branch: own,
                    commits,
                });
            }
            if saved.len() > MOST_SAVED {
                saved.drain(..saved.len() - MOST_SAVED);
            }
            let scheduled = ScheduledBranch {
                default_branch: base.default_branch,
                start: base.commit,
                local: base.local,
                saved,
            };
            if github.scheduled.as_ref() != Some(&scheduled) {
                crate::github_watch::change_link(tx, task_id, now, |g| {
                    g.scheduled = Some(scheduled)
                })?;
            }
            // No retry may look at a later tip, even if there was nothing
            // to count. For a parent that already ended, update its report
            // now; otherwise end_run will do so with the final outcome.
            tx.delete(RUN_START, run_id)?;
            if commits > 0 && run.ended_at.is_some() {
                not_quiet(tx, &mut run)?;
            }
            Ok(())
        })
    }

    /// How many commits `tip` has past `start`, counted in a copy of
    /// Ophio's own so the project's settings run nothing. None past it when
    /// `tip` doesn't start from there.
    async fn commits_past(
        &self,
        project: &Project,
        start: &str,
        tip: &str,
    ) -> Result<u32, ProtocolError> {
        let copy = self.fresh_copy(project).await?;
        let starts = in_copy(&copy.0, &["merge-base", "--is-ancestor", start, tip])
            .await
            .is_some();
        if !starts {
            return Ok(0);
        }
        let range = format!("{start}..{tip}");
        in_copy(&copy.0, &["rev-list", "--count", &range])
            .await
            .and_then(|n| n.parse::<u64>().ok())
            .map(|n| n.min(u64::from(u32::MAX)) as u32)
            .ok_or_else(|| failed("count the branch's commits"))
    }

    /// An empty bare repository of Øphio's own that borrows the project's
    /// objects.
    async fn fresh_copy(&self, project: &Project) -> Result<OwnCopy, ProtocolError> {
        let objects = objects_of(project).await?;
        let root = self.inner.data.join(COPIES);
        std::fs::create_dir_all(&root).map_err(internal)?;
        let copy = OwnCopy(root.join(uuid::Uuid::now_v7().to_string()));
        let made = in_copy(&root, &["init", "-q", "--bare", &copy.0.to_string_lossy()]).await;
        if made.is_none() {
            return Err(failed("make a copy of the repository"));
        }
        // Its objects, and none of the project's settings or hooks.
        std::fs::write(
            copy.0.join("objects/info/alternates"),
            format!("{}\n", objects.to_string_lossy()),
        )
        .map_err(|_| failed("make a copy of the repository"))?;
        Ok(copy)
    }
}

fn owns_scheduled_branch(task: &Task, run: &Run) -> bool {
    run.holds_writer
        && run.task_id == task.task_id
        && task.current_run == Some(run.run_id)
        && task.github.as_deref().is_some_and(|g| !g.link.read_only())
}

pub(crate) fn has_saved_commits(task: &Task, run_id: RunId) -> bool {
    task.github
        .as_deref()
        .and_then(|g| g.scheduled.as_ref())
        .is_some_and(|s| s.saved.iter().any(|saved| saved.run_id == run_id))
}

/// A run that saved commits has something new, whatever it said.
fn not_quiet(tx: &mut store::Write<'_>, run: &mut Run) -> store::Result<()> {
    let Some(summary) = (run.outcome.as_mut())
        .and_then(|o| o.report.as_mut())
        .and_then(|r| r.scheduled.as_mut())
        .filter(|s| s.nothing_new)
    else {
        return Ok(());
    };
    summary.nothing_new = false;
    tx.put("run", run.run_id, run)?;
    tx.emit(Event::RunUpserted {
        run: Box::new(run.clone()),
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn copies_a_companion_left_are_removed_at_start_up() {
        let data = tempfile::tempdir().unwrap();
        let copies = data.path().join(super::COPIES);
        let copy = copies.join(uuid::Uuid::now_v7().to_string());
        std::fs::create_dir_all(copy.join("objects/info")).unwrap();
        std::fs::write(copy.join("objects/info/alternates"), "/elsewhere\n").unwrap();
        let other = copies.join("not-a-copy");
        std::fs::create_dir(&other).unwrap();
        let file = copies.join(uuid::Uuid::now_v7().to_string());
        std::fs::write(&file, "").unwrap();
        super::sweep_copies(data.path());
        assert!(!copy.exists());
        assert!(other.is_dir());
        assert!(file.is_file());
        super::sweep_copies(&data.path().join("missing"));
    }
}
