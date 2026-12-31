// SPDX-License-Identifier: Apache-2.0
//! A Work schedule for one project that makes pull requests, as
//! Dependency updates does: each run commits on a branch of its own and
//! pushes nothing. Its summary says how many commits that run saved there
//! on this computer. The run itself is told to suggest a separate Chat, which
//! the person reads and starts, to open a draft pull request from them; Ophio
//! adds no card of its own. Only where the project's GitHub workflow is on.
use super::*;
use crate::tests::schedules_tests::{draft, run_now, save, set_next_up};
use ports::bridge::BridgeHandler;
use protocol::github::{GithubRepo, ScheduledBranch, ScheduledSaved};
use protocol::model::{NewWork, Project, RunOutcome};
use protocol::schedules::{ScheduleDraft, ScheduleTarget};
use protocol::work_cards::TaskOrigin;

fn updates(project_id: ProjectId) -> ScheduleDraft {
    let mut d = draft(project_id, "0 6 * * 1");
    d.name = "Dependency updates".into();
    d.work.mode = TaskMode::Work;
    d.work.pull_request = true;
    d
}

#[tokio::test]
async fn a_pull_request_schedule_gets_a_branch_of_its_own_only_where_github_is_on() {
    let r = repo(true).await;
    let owner = Caller::local_owner();
    set_next_up(&r.f, r.project_id, false).await;

    // Only Work, and only one project.
    let mut asks = updates(r.project_id);
    asks.work.mode = TaskMode::Ask;
    let mut everywhere = updates(r.project_id);
    everywhere.target = ScheduleTarget::Computer;
    for invalid in [asks, everywhere] {
        let refused = save(&r.f, &owner, invalid).await.unwrap_err();
        assert_eq!(refused.code, ErrorCode::InvalidRequest);
        assert_eq!(
            refused.message,
            "Only Work for one project can save commits to a local branch. Scheduled runs never upload."
        );
    }

    // With the project's GitHub workflow off, there is no dedicated branch.
    let id = save(&r.f, &owner, updates(r.project_id)).await.unwrap();
    let (task_id, run_id) = run_now(&r.f, id).await;
    assert!(r.get(task_id).github.is_none());
    r.f.hub
        .finish_run(run_id, RunState::Completed, None)
        .unwrap();

    // With it on, even in a project that merges by itself, each run gets a
    // new branch of its own and nothing that merges.
    r.set(GithubSettings {
        mode: GithubMode::ThroughMerge,
        ..Default::default()
    })
    .await
    .unwrap();
    let mut more = waiting();
    let task_id = loop {
        match run_now_if_free(&r, id).await {
            Some(task) => break task,
            None => assert!(more(), "the first run never ended"),
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    };
    let github = r.get(task_id).github.expect("a GitHub link");
    assert_eq!(github.link, GithubLink::NewPr);
    assert_eq!(github.when_green, Some(WhenGreen::Leave));
    r.f.close().await;
}

/// The bridge a run was given, bound as its agent would bind it.
async fn bound(r: &Repo, run_id: RunId) -> ports::bridge::BridgeBinding {
    let token = {
        let specs = r.f.harness.specs.lock().unwrap();
        let spec = specs.iter().find(|s| s.run_id == run_id).expect("a run");
        let bridge = spec.bridge.as_ref().expect("a bridge");
        (bridge.env.iter())
            .find(|(key, _)| key == ports::bridge::RUN_TOKEN_ENV)
            .map(|(_, token)| token.clone())
            .unwrap()
    };
    r.f.hub.bind(&token).await.expect("bridge binding")
}

/// Runs `git` in `dir` as a test's person would, which must succeed: what
/// it prints, trimmed.
fn git(dir: &std::path::Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .args([
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
        ])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "{args:?}: {out:?}");
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

/// A commit on `parents` with the tree of the first, as a run's commit.
fn commit(dir: &std::path::Path, message: &str, parents: &[&str]) -> String {
    let tree = format!("{}^{{tree}}", parents[0]);
    let mut args = vec!["commit-tree", tree.as_str(), "-m", message];
    for parent in parents {
        args.extend(["-p", parent]);
    }
    git(dir, &args)
}

/// Ends `run` as completed with the final answer `said`, which Ophio reads
/// the run's report from, and waits until what follows its end is done.
async fn ends_reporting(r: &Repo, task_id: TaskId, run: RunId, said: &str) {
    let exited = ports::HarnessEvent::Exited {
        exit: ports::RunExit::Completed,
        outcome: Some(RunOutcome {
            summary: Some(said.into()),
            changed_files: vec![],
            checks: vec![],
            still_active: vec![],
            unknowns: vec![],
            usage: None,
            report: None,
            verification: None,
            struggle: None,
        }),
    };
    r.f.harness.emit(run, exited).await;
    let mut more = waiting();
    loop {
        let after: Vec<crate::github_after::After> =
            r.f.hub
                .read(|x| x.list(crate::github_after::AFTER))
                .unwrap();
        if r.get(task_id).state == TaskState::Completed && after.is_empty() {
            return;
        }
        assert!(more(), "the run's end wasn't acted on");
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
}

/// What the run's branch holds once it has ended, as its summary shows.
async fn noted(r: &Repo, task_id: TaskId) -> ScheduledBranch {
    let mut more = waiting();
    loop {
        if let Some(s) = r.get(task_id).github.and_then(|g| g.scheduled) {
            return s;
        }
        assert!(more(), "nothing was noted");
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
}

/// The saved counts visible on the first completed task event, when the
/// person can act on the receipt. Polling for a later update hides the race.
fn saved_at_completion(r: &Repo, task_id: TaskId, run_id: RunId) -> Vec<ScheduledSaved> {
    r.f.hub
        .read(|r| r.journal(0))
        .unwrap()
        .events
        .into_iter()
        .find_map(|e| match e.event {
            Event::TaskUpserted { task }
                if task.task_id == task_id
                    && task.current_run == Some(run_id)
                    && task.state == TaskState::Completed =>
            {
                Some(
                    task.github
                        .and_then(|g| g.scheduled)
                        .map_or_else(Vec::new, |s| s.saved),
                )
            }
            _ => None,
        })
        .expect("the completed task was published")
}

/// The suggested follow-ups on run `run_id`'s receipt: only the run's own.
fn follow_ups(r: &Repo, run_id: RunId) -> Vec<NewWork> {
    let run: Run = r.f.hub.read(|x| x.require("run", run_id)).unwrap();
    (run.outcome.and_then(|o| o.report))
        .map(|report| report.new_work)
        .unwrap_or_default()
}

/// Calls to GitHub that upload anything.
fn uploads(r: &Repo) -> Vec<String> {
    (r.gh.calls.lock().unwrap().iter())
        .map(|(c, _)| c.clone())
        .filter(|c| c.starts_with("GIT ") && !c.starts_with("GIT octo/app Fetch"))
        .collect()
}

/// What a suggestion card's Start sends for suggestion `index` of run
/// `run` of `chat`.
fn card_start(project_id: ProjectId, chat: TaskId, run: RunId, index: u32, w: &NewWork) -> Command {
    Command::CreateTask {
        goal: false,
        origin: Some(TaskOrigin {
            chat,
            run,
            index,
            after: None,
            auto: false,
            reviewed: false,
        }),
        from_chat: None,
        github: None,
        agent_chosen: Some(true),
        mode: Some(w.mode),
        project_id,
        kind: TaskKind::Coding,
        title: Some(w.title.clone()),
        prompt: w.brief.clone(),
        bundle: None,
        harness: HarnessKind::ClaudeCode,
        model: None,
        effort: None,
        launch_policy: None,
        branch: None,
        mission: None,
        target_id: None,
        placement: TaskPlacement::StartNow,
        start: None,
        place: None,
        browser: None,
        conversation: None,
        continue_outside: None,
        access: None,
        review: None,
    }
}

#[tokio::test]
async fn a_scheduled_run_uploads_nothing_and_its_summary_suggests_the_draft() {
    use crate::tests::github_tests::github_tools_tests::call;
    use ports::bridge::GithubCall;
    let accounts = Arc::new(crate::tests::accounts_tests::FakeAccounts::default());
    let given = accounts.clone();
    let r = repo_with(true, move |b| {
        b.sandboxes(Arc::new(
            crate::tests::conversation_access::Backend::default(),
        ))
        .accounts(given)
    })
    .await;
    set_next_up(&r.f, r.project_id, false).await;
    // Any branch names Git takes: a default branch with `+`, and a prefix
    // that isn't ASCII.
    let default = "livraison/stable+1";
    r.set(GithubSettings {
        branch_prefix: "ophio-nächste/".into(),
        ..drafts()
    })
    .await
    .unwrap();
    let answer_repo = |default: &str| {
        r.gh.answer(
            "GET /repos/octo/app",
            json!({
                "default_branch": default,
                "private": false,
                "html_url": "https://github.com/octo/app",
                "has_pages": false,
                "owner": { "login": "octo" },
                "permissions": { "admin": true, "push": true },
            }),
        );
    };
    answer_repo(default);
    // GitHub's default branch has moved on from what the project last
    // fetched.
    let dir = r.f.project_dir();
    let stale = git(&dir, &["rev-parse", "refs/remotes/origin/main"]);
    let github = tempfile::tempdir().unwrap();
    git(github.path(), &["init", "-q", "--bare"]);
    let upstream = commit(&dir, "upstream", &[&stale]);
    let remote = github.path().to_string_lossy().into_owned();
    git(
        &dir,
        &[
            "push",
            "-q",
            &remote,
            &format!("{upstream}:refs/heads/{default}"),
        ],
    );
    *r.gh.remote.lock().unwrap() = Some(github.path().to_owned());
    let id = save(&r.f, &Caller::local_owner(), updates(r.project_id))
        .await
        .unwrap();
    let (task_id, run_id) = run_now(&r.f, id).await;

    // Ophio names a new branch for the run before it starts.
    let branch = r.get(task_id).branch.expect("a branch of its own");
    assert!(branch.new);
    let rest = (branch.name)
        .strip_prefix("ophio-nächste/dependency-updates-")
        .expect("the project's prefix and the schedule's name");
    let (day, random) = rest.rsplit_once('-').unwrap();
    assert_eq!(day.len(), "2023-11-14".len(), "{}", branch.name);
    assert!(
        random.len() == 6 && random.bytes().all(|b| b.is_ascii_hexdigit()),
        "{}",
        branch.name
    );
    let head = branch.name.clone();
    let copy = r.f.hub.scratch_dir(task_id).join("ophio-github.git");
    let renew = {
        let specs = r.f.harness.specs.lock().unwrap();
        let spec = specs.iter().find(|s| s.run_id == run_id).unwrap();
        let env = |name: &str| {
            (spec.env.0.iter())
                .find(|(n, _)| n == name)
                .map(|(_, v)| v.clone())
        };
        let config = |key: &str| -> Vec<String> {
            (spec.env.0.iter())
                .filter(|(_, v)| v == key)
                .filter_map(|(n, _)| env(&n.replace("KEY", "VALUE")))
                .collect()
        };
        // Signed in to GitHub nowhere: an empty gh, no token, no
        // credential helper, and no SSH address for github.com.
        let gh = std::path::PathBuf::from(env("GH_CONFIG_DIR").expect("its own gh folder"));
        assert!(gh.is_dir() && std::fs::read_dir(&gh).unwrap().next().is_none());
        for token in ["GH_TOKEN", "GITHUB_TOKEN", "GH_ENTERPRISE_TOKEN"] {
            assert_eq!(env(token).as_deref(), Some(""), "{token}");
        }
        assert_eq!(env("GIT_TERMINAL_PROMPT").as_deref(), Some("0"));
        assert_eq!(config("credential.helper"), [""]);
        assert_eq!(config("credential.https://github.com.helper"), [""]);
        assert!(config("url.https://github.com/.insteadOf").contains(&"git@github.com:".into()));
        assert!(
            !(spec.env.0.iter()).any(|(_, v)| v.contains("auth git-credential")),
            "{:?}",
            spec.env.0.iter().map(|(n, _)| n).collect::<Vec<_>>()
        );
        // Its own pushes are refused before they reach GitHub.
        let hook = config("hook.ophio.command");
        assert!(
            hook[0].ends_with(&format!(
                " pre-push --none '{default}' 'https://github.com/octo/app'"
            )),
            "{hook:?}"
        );
        // It is told to fetch Ophio's copy of the default branch, and to
        // commit only.
        let told = spec.github.as_deref().unwrap();
        assert!(
            told.contains("A schedule started this run")
                && told.contains("holds no GitHub credentials")
                && told.contains(&copy.to_string_lossy().into_owned())
                && told.contains(&format!(
                    "'+refs/remotes/origin/{default}:refs/remotes/origin/{default}'"
                ))
                && told.contains(&format!("git switch -c '{head}' {upstream}"))
                && told.contains("Øphio uploads nothing for this run")
                && told.contains("titled \"Open a draft pull request\", in Work mode")
                && told.contains(&format!("with commits {upstream}..TIP"))
                && told.contains("cherry-pick exactly that range")
                && told.contains(&format!("Don't push `{head}` itself"))
                && told.contains("Don't start it yourself")
                && !told.contains("Open draft pull request")
                && !told.contains("git push")
                && !told.contains("github_pr"),
            "{told}"
        );
        env(ports::accounts::RENEW_ENV).expect("its other accounts")
    };
    // Nor can it renew the GitHub account it wasn't given.
    let refused = r.f.hub.renew_for_run(&renew, "github").await.unwrap_err();
    assert_eq!(refused.code, ErrorCode::NotFound);
    // The copy holds GitHub's default branch as it was when the run started.
    let copied = copy.to_string_lossy().into_owned();
    let fetched = format!("refs/remotes/origin/{default}");
    assert_eq!(
        git(&dir, &["--git-dir", &copied, "rev-parse", &fetched]),
        upstream
    );
    git(
        &dir,
        &["fetch", "-q", &copied, &format!("+{fetched}:{fetched}")],
    );
    assert_eq!(git(&dir, &["rev-parse", &fetched]), upstream);

    // It posts nothing on GitHub, not even a pull request.
    let binding = bound(&r, run_id).await;
    for refused in [
        GithubCall::Pr {
            branch: None,
            title: "chore(deps): update serde".into(),
            body: "Problem\n\nOld.".into(),
        },
        GithubCall::Comment {
            body: "Looks fine".into(),
            thread: None,
            resolve: false,
        },
        GithubCall::Issue {
            title: "A finding".into(),
            body: "Found it".into(),
            security: false,
            distinct_from: Vec::new(),
        },
        GithubCall::Ready,
        GithubCall::Merge {
            expected_head: "aaa111".into(),
        },
        GithubCall::CannotReproduce {
            tried: "Everything".into(),
            already_fixed: false,
        },
    ] {
        let e = call(&r.f, &binding, refused).await.unwrap_err();
        assert!(e.contains("A scheduled run posts nothing on GitHub"), "{e}");
    }
    let at = |sha: &str| {
        git(&dir, &["update-ref", &format!("refs/heads/{head}"), sha]);
    };

    // It commits and finishes. Nothing is uploaded; its summary says how
    // many commits it saved, and on which branch.
    let work = commit(&dir, "chore(deps): update serde", &[&upstream]);
    let lock = commit(&dir, "and its lock file", &[&work]);
    at(&lock);
    // As told, it suggests a draft pull request from exactly its commits.
    let brief = format!(
        "Open a draft pull request into `{default}` with commits {upstream}..{lock}, which a scheduled “Dependency updates” run saved on `{head}` on this computer. Make a new branch from the latest `{default}` on GitHub, cherry-pick exactly that range onto it, and open the draft from it. Don't push `{head}` itself, and don't change, rebase or force-push the commits."
    );
    let said = format!(
        "Updated serde.\n\n```ophio-outcome\n{}\n```",
        json!({
            "status": "done",
            "new_work": [{
                "title": "Open a draft pull request",
                "mode": "work",
                "brief": brief,
            }],
        })
    );
    ends_reporting(&r, task_id, run_id, &said).await;
    let scheduled = noted(&r, task_id).await;
    assert_eq!(
        scheduled,
        ScheduledBranch {
            default_branch: default.into(),
            start: upstream.clone(),
            local: false,
            saved: vec![ScheduledSaved {
                run_id,
                branch: head.clone(),
                commits: 2,
            }],
        }
    );
    assert!(uploads(&r).is_empty(), "{:?}", uploads(&r));
    let on_github = std::process::Command::new("git")
        .args(["rev-parse", "--verify", "-q", &format!("refs/heads/{head}")])
        .current_dir(github.path())
        .output()
        .unwrap();
    assert!(on_github.stdout.is_empty());

    // Its receipt shows the run's own suggestion, and Ophio adds none of
    // its own, however often its end is noted.
    let suggested = follow_ups(&r, run_id);
    assert_eq!(suggested.len(), 1, "{suggested:?}");
    let w = &suggested[0];
    assert_eq!(w.title, "Open a draft pull request");
    assert_eq!(w.mode, TaskMode::Work);
    assert_eq!(w.brief, brief);
    r.f.hub
        .note_scheduled_branch(task_id, run_id)
        .await
        .unwrap();
    assert_eq!(follow_ups(&r, run_id), suggested);

    // Even if the branch is moved later, noting the same end is not a
    // recount against the new tip.
    let other = commit(&dir, "someone else's", &[&stale]);
    at(&other);
    r.f.hub
        .note_scheduled_branch(task_id, run_id)
        .await
        .unwrap();
    assert_eq!(r.get(task_id).github.unwrap().scheduled, Some(scheduled));
    at(&lock);
    // A run that isn't the task's latest changes nothing.
    let kept = r.get(task_id).github.unwrap().scheduled;
    r.f.hub
        .note_scheduled_branch(task_id, RunId::new())
        .await
        .unwrap();
    assert_eq!(r.get(task_id).github.unwrap().scheduled, kept);
    let kept: Vec<_> = (kept.into_iter())
        .flat_map(|s| s.saved)
        .map(|s| s.run_id)
        .collect();
    assert_eq!(kept, [run_id]);

    // The person's Start makes a new task, which a schedule didn't start:
    // it has the ordinary GitHub path, and the scheduled task stays held.
    let envelope = CommandEnvelope::new(card_start(r.project_id, task_id, run_id, 0, w));
    let receipt = r.f.hub.submit(&Caller::local_owner(), envelope).await;
    let Some(CommandResult::TaskCreated { task_id: chat, .. }) = receipt.result else {
        panic!("{receipt:?}");
    };
    assert_ne!(chat, task_id);
    let started = r.get(chat);
    assert_eq!(started.title, w.title);
    assert!(!r.f.hub.scheduled(&started).unwrap());
    assert!(r.f.hub.scheduled(&r.get(task_id)).unwrap());
    assert!(uploads(&r).is_empty(), "{:?}", uploads(&r));
    r.f.close().await;
}

#[tokio::test]
async fn out_of_reach_of_github_a_scheduled_run_works_from_the_default_branch_here() {
    let r = repo(true).await;
    set_next_up(&r.f, r.project_id, false).await;
    r.set(drafts()).await.unwrap();
    let dir = r.f.project_dir();
    let here = git(&dir, &["rev-parse", "refs/remotes/origin/main"]);
    // Signed in as the occurrence is made, and then neither signed in nor
    // able to reach GitHub as its run starts.
    *r.gh.remote.lock().unwrap() = Some(dir.join("no-such-remote"));
    {
        let gh = r.gh.clone();
        r.gh.meanwhile("GET /user", move || {
            let later = gh.clone();
            gh.meanwhile("GET /user", move || later.refuse("GET /user", 401));
        });
    }
    let id = save(&r.f, &Caller::local_owner(), updates(r.project_id))
        .await
        .unwrap();
    let (task_id, run_id) = run_now(&r.f, id).await;
    let head = r.get(task_id).branch.expect("a branch of its own").name;
    let told = r.spec(run_id).github.unwrap();
    assert!(
        told.contains("couldn't reach GitHub")
            && told.contains(&format!("git switch -c '{head}' {here}"))
            && told.contains("Say in your final answer that this run worked from the default branch on this computer")
            && !told.contains("git fetch"),
        "{told}"
    );
    let work = commit(&dir, "chore(deps): update serde", &[&here]);
    git(&dir, &["update-ref", &format!("refs/heads/{head}"), &work]);
    r.ends(task_id, run_id, Some("Updated serde.")).await;
    // Its summary says it worked from this computer's copy.
    let scheduled = noted(&r, task_id).await;
    assert!(scheduled.local, "{scheduled:?}");
    assert_eq!(scheduled.start, here);
    let counts: Vec<_> = scheduled.saved.iter().map(|s| s.commits).collect();
    assert_eq!(counts, [1]);
    let _ = work;

    // Resumed, it starts where it first did, without fetching, even with
    // GitHub back.
    let fetches = || {
        (r.gh.calls.lock().unwrap().iter())
            .filter(|(c, _)| c.starts_with("GIT octo/app FetchBranch"))
            .count()
    };
    let before = fetches();
    let github = tempfile::tempdir().unwrap();
    git(github.path(), &["init", "-q", "--bare"]);
    *r.gh.remote.lock().unwrap() = Some(github.path().to_owned());
    let task = r.get(task_id);
    let project: Project =
        r.f.hub
            .read(|x| x.require("project", r.project_id))
            .unwrap();
    let repo = GithubRepo {
        owner: "octo".into(),
        name: "app".into(),
        url: "https://github.com/octo/app".into(),
        default_branch: "main".into(),
        private: false,
        admin: true,
        push: true,
        owned: true,
        protected: None,
        runs_checks: None,
        deploys: false,
        private_reporting: None,
    };
    let scratch = r.f.hub.scratch_dir(task_id);
    std::fs::create_dir_all(&scratch).unwrap();
    let start =
        (r.f.hub
            .scheduled_start(&task, &project, &repo, Some(&scratch)))
        .await
        .unwrap();
    assert_eq!((start.commit, start.local), (here, true));
    // GitHub out of reach again, with nothing on this computer that names
    // the default branch any more: the resumed occurrence still finds the
    // branch it first started from, before trying any name here.
    for name in ["HEAD", "main"] {
        let _ = std::process::Command::new("git")
            .args([
                "update-ref",
                "-d",
                "--no-deref",
                &format!("refs/remotes/origin/{name}"),
            ])
            .current_dir(&dir)
            .output();
    }
    let _ = std::process::Command::new("git")
        .args(["update-ref", "-d", "refs/heads/main"])
        .current_dir(&dir)
        .output();
    assert_eq!(
        crate::scheduled_git::local_default(&project, None, Some(&head)).await,
        None
    );
    let unreached = crate::error(ErrorCode::TemporarilyUnavailable, "GitHub is out of reach.");
    let offline =
        (r.f.hub
            .scheduled_offline_repo(&task, &project, "octo", "app", unreached))
        .await
        .unwrap();
    assert_eq!(offline.default_branch, "main");
    assert_eq!(fetches(), before);
    r.f.close().await;
}

#[tokio::test]
async fn github_out_of_reach_as_a_schedule_fires_still_gives_its_run_a_branch() {
    let r = repo(true).await;
    set_next_up(&r.f, r.project_id, false).await;
    r.set(drafts()).await.unwrap();
    let dir = r.f.project_dir();
    let here = git(&dir, &["rev-parse", "refs/remotes/origin/main"]);
    // GitHub answers nothing useful, not even who is signed in.
    *r.gh.remote.lock().unwrap() = Some(dir.join("no-such-remote"));
    r.gh.refuse("GET /user", 503);
    let id = save(&r.f, &Caller::local_owner(), updates(r.project_id))
        .await
        .unwrap();
    let (task_id, run_id) = run_now(&r.f, id).await;
    let task = r.get(task_id);
    let head = task.branch.expect("a branch of its own").name;
    assert_eq!(task.github.map(|g| g.link), Some(GithubLink::NewPr));
    let told = r.spec(run_id).github.unwrap();
    assert!(
        told.contains("couldn't reach GitHub")
            && told.contains(&format!("git switch -c '{head}' {here}")),
        "{told}"
    );
    assert!(uploads(&r).is_empty(), "{:?}", uploads(&r));
    r.f.close().await;
}

#[tokio::test]
async fn signed_out_of_github_a_pull_request_schedule_runs_on_the_computer_only() {
    let r = repo(true).await;
    set_next_up(&r.f, r.project_id, false).await;
    r.set(drafts()).await.unwrap();
    r.gh.refuse("GET /user", 401);
    let id = save(&r.f, &Caller::local_owner(), updates(r.project_id))
        .await
        .unwrap();
    let (task_id, _) = run_now(&r.f, id).await;
    let task = r.get(task_id);
    assert!(task.github.is_none() && task.branch.is_none(), "{task:?}");
    r.f.close().await;
}

#[tokio::test]
async fn a_pull_request_turned_off_while_the_run_was_being_checked_stays_off() {
    let r = repo(true).await;
    set_next_up(&r.f, r.project_id, false).await;
    r.set(drafts()).await.unwrap();
    let id = save(&r.f, &Caller::local_owner(), updates(r.project_id))
        .await
        .unwrap();
    // While Ophio checks the sign-in, the schedule stops asking for pull
    // requests, as a save on another phone would.
    let hub = r.f.hub.clone();
    r.gh.meanwhile("GET /user", move || {
        hub.write(|tx| {
            let mut kept: serde_json::Value = tx.read().require("schedule", id)?;
            kept["schedule"]["work"]["pull_request"] = json!(false);
            tx.put("schedule", id, &kept)
        })
        .unwrap();
    });
    let (task_id, _) = run_now(&r.f, id).await;
    let task = r.get(task_id);
    assert!(task.github.is_none() && task.branch.is_none(), "{task:?}");
    r.f.close().await;
}

/// Run now, once the schedule's last run has ended.
async fn run_now_if_free(r: &Repo, id: protocol::ScheduleId) -> Option<TaskId> {
    let envelope = CommandEnvelope::new(Command::Schedule {
        action: protocol::schedules::ScheduleAction::RunNow { schedule_id: id },
    });
    let command = envelope.command_id;
    let receipt = r.f.hub.submit(&Caller::local_owner(), envelope).await;
    if receipt.error.is_some() {
        return None;
    }
    settle(&r.f.hub, command).await;
    let stored = r.f.hub.read(|x| x.command(command)).unwrap().unwrap();
    if stored.error.is_some() {
        return None;
    }
    let tasks: Vec<Task> = r.f.hub.read(|x| x.list("task")).unwrap();
    tasks
        .into_iter()
        .filter(|t| t.github.is_some())
        .max_by_key(|t| t.created_at)
        .map(|t| t.task_id)
}

/// The person continuing `task_id`, as Again on its receipt does: what
/// refused it, if anything.
async fn again(r: &Repo, task_id: TaskId) -> Result<(), ProtocolError> {
    let command = edit(
        Command::ResumeTask {
            observed_reply: None,
            harness: None,
            task_id,
            text: Some("Again".into()),
            bundle: None,
            mode: None,
            carried_plan: None,
            read_only: false,
            model: None,
            effort: None,
        },
        r.get(task_id).revision,
    );
    let id = command.command_id;
    let before = r.get(task_id).current_run;
    let receipt = r.f.hub.submit(&Caller::local_owner(), command).await;
    if let Some(e) = receipt.error {
        return Err(e);
    }
    let mut more = waiting();
    loop {
        let stored = r.f.hub.read(|x| x.command(id)).unwrap().unwrap();
        if let Some(e) = stored.error {
            return Err(e);
        }
        if r.get(task_id).current_run != before {
            return Ok(());
        }
        assert!(more(), "Again wasn't acted on");
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
}

#[tokio::test]
async fn each_run_s_receipt_counts_only_the_commits_that_run_added() {
    let r = repo(true).await;
    set_next_up(&r.f, r.project_id, false).await;
    r.set(drafts()).await.unwrap();
    let dir = r.f.project_dir();
    let main = git(&dir, &["rev-parse", "refs/remotes/origin/main"]);
    let github = tempfile::tempdir().unwrap();
    git(github.path(), &["init", "-q", "--bare"]);
    let remote = github.path().to_string_lossy().into_owned();
    git(
        &dir,
        &["push", "-q", &remote, &format!("{main}:refs/heads/main")],
    );
    *r.gh.remote.lock().unwrap() = Some(github.path().to_owned());
    let id = save(&r.f, &Caller::local_owner(), updates(r.project_id))
        .await
        .unwrap();
    let (task_id, first) = run_now(&r.f, id).await;
    let head = r.get(task_id).branch.expect("a branch of its own").name;
    let at = |sha: &str| {
        git(&dir, &["update-ref", &format!("refs/heads/{head}"), sha]);
    };
    let one = commit(&dir, "chore(deps): update serde", &[&main]);
    at(&one);
    r.ends(task_id, first, Some("Updated serde.")).await;
    // Continue as soon as completion is visible, without waiting for a
    // branch-count update behind it.
    again(&r, task_id).await.unwrap();
    assert_eq!(
        saved_at_completion(&r, task_id, first),
        [ScheduledSaved {
            run_id: first,
            branch: head.clone(),
            commits: 1
        }]
    );
    // Ophio suggests nothing of its own: the run suggested nothing.
    assert!(follow_ups(&r, first).is_empty());

    // The newer run counts only the commits it added, and the first run's
    // receipt keeps its own count.
    let second = r.next_run(task_id, first).await;
    let two = commit(&dir, "and its lock file", &[&one]);
    let three = commit(&dir, "and its changelog", &[&two]);
    at(&three);
    r.ends(
        task_id,
        second,
        Some("Updated its lock file and changelog too."),
    )
    .await;
    let saved = saved_at_completion(&r, task_id, second);
    let counts = |r: &Repo| -> Vec<(RunId, u32)> {
        (r.get(task_id)
            .github
            .unwrap()
            .scheduled
            .unwrap()
            .saved
            .iter())
        .map(|s| (s.run_id, s.commits))
        .collect()
    };
    assert_eq!(
        saved
            .iter()
            .map(|s| (s.run_id, s.commits))
            .collect::<Vec<_>>(),
        [(first, 1), (second, 2)]
    );
    assert_eq!(counts(&r), [(first, 1), (second, 2)]);
    assert!(follow_ups(&r, second).is_empty());
    // The first run's end, noted again late, changes nothing: it is no
    // longer the task's latest run.
    r.f.hub.note_scheduled_branch(task_id, first).await.unwrap();
    assert_eq!(counts(&r), [(first, 1), (second, 2)]);
    // Nor does the newer run's, noted again.
    r.f.hub
        .note_scheduled_branch(task_id, second)
        .await
        .unwrap();
    assert_eq!(counts(&r), [(first, 1), (second, 2)]);
    assert!(uploads(&r).is_empty(), "{:?}", uploads(&r));
    r.f.close().await;
}

#[tokio::test]
async fn a_continuation_with_github_off_does_not_claim_earlier_commits() {
    let r = repo(true).await;
    set_next_up(&r.f, r.project_id, false).await;
    r.set(drafts()).await.unwrap();
    let id = save(&r.f, &Caller::local_owner(), updates(r.project_id))
        .await
        .unwrap();
    let (task_id, first) = run_now(&r.f, id).await;
    let head = r.get(task_id).branch.unwrap().name;
    let dir = r.f.project_dir();
    let base = git(&dir, &["rev-parse", "refs/remotes/origin/main"]);
    let one = commit(&dir, "chore(deps): update serde", &[&base]);
    git(&dir, &["update-ref", &format!("refs/heads/{head}"), &one]);
    r.ends(task_id, first, Some("Updated serde.")).await;
    let earlier = noted(&r, task_id).await;
    assert_eq!(earlier.saved[0].commits, 1);

    r.set(GithubSettings {
        mode: GithubMode::Off,
        ..Default::default()
    })
    .await
    .unwrap();
    again(&r, task_id).await.unwrap();
    let second = r.next_run(task_id, first).await;
    assert!(r.spec(second).github.is_none());
    r.ends(task_id, second, Some("No work to do.")).await;
    // Wait for the entire exit handler, not just the completed task: the
    // old handler added the earlier commits to this receipt after completion.
    let mut more = waiting();
    while r.f.hub.inner.runs.lock().await.contains_key(&second) {
        assert!(more(), "the continuation's exit wasn't handled");
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    assert_eq!(r.get(task_id).github.unwrap().scheduled, Some(earlier));
    r.f.close().await;
}

#[tokio::test]
async fn an_unlinked_scheduled_run_files_nothing_on_github() {
    use super::work_tools_tests::work;
    use ports::bridge::WorkCall;
    let r = repo(true).await;
    set_next_up(&r.f, r.project_id, false).await;
    // GitHub's workflow is on, and the schedule makes no pull request: the
    // run has no GitHub link, only the Work tools.
    r.set(drafts()).await.unwrap();
    let mut plain = updates(r.project_id);
    plain.work.pull_request = false;
    let id = save(&r.f, &Caller::local_owner(), plain).await.unwrap();
    let (task_id, run_id) = run_now(&r.f, id).await;
    assert!(r.get(task_id).github.is_none());
    let binding = bound(&r, run_id).await;
    r.gh.answer(
        "POST /repos/octo/app/issues",
        json!({ "number": 41, "html_url": "https://github.com/octo/app/issues/41" }),
    );
    for refused in [
        WorkCall::NewIssue {
            title: "Sign-in loops".into(),
            body: "After a timeout the app asks to sign in again, forever.".into(),
            labels: Vec::new(),
            distinct_from: Vec::new(),
        },
        WorkCall::StartIssue {
            number: 41,
            agent: None,
            start: true,
            note: None,
            reviewer: None,
        },
        WorkCall::StartReview {
            profile: None,
            folder: None,
            reviewer: None,
            fixer: None,
            max_issues: None,
            then: None,
        },
    ] {
        let e = work(&r.f, &binding, refused).await.unwrap_err();
        assert!(e.contains("A scheduled run posts nothing on GitHub"), "{e}");
    }
    let posted: Vec<String> = (r.gh.calls.lock().unwrap().iter())
        .map(|(c, _)| c.clone())
        .filter(|c| !c.starts_with("GET ") && !c.starts_with("GIT octo/app Fetch"))
        .filter(|c| !(c.starts_with("GRAPHQL ") && !c.contains("mutation")))
        .collect();
    assert!(posted.is_empty(), "{posted:?}");
    r.f.close().await;
}

#[tokio::test]
async fn out_of_reach_of_github_with_nothing_kept_a_scheduled_run_finds_the_default_here() {
    let r = repo(true).await;
    set_next_up(&r.f, r.project_id, false).await;
    r.set(drafts()).await.unwrap();
    let dir = r.f.project_dir();
    let here = git(&dir, &["rev-parse", "refs/remotes/origin/main"]);
    // No `origin/HEAD` here, and nothing kept of the repository once
    // GitHub can't be reached as the run starts.
    let _ = std::process::Command::new("git")
        .args(["symbolic-ref", "--delete", "refs/remotes/origin/HEAD"])
        .current_dir(&dir)
        .output();
    *r.gh.remote.lock().unwrap() = Some(dir.join("no-such-remote"));
    {
        let gh = r.gh.clone();
        let hub = r.f.hub.clone();
        let project_id = r.project_id;
        r.gh.meanwhile("GET /user", move || {
            let later = gh.clone();
            gh.meanwhile("GET /user", move || {
                hub.write(|tx| tx.delete(crate::github::REPO, project_id))
                    .unwrap();
                later.refuse("GET /user", 401);
            });
        });
    }
    let id = save(&r.f, &Caller::local_owner(), updates(r.project_id))
        .await
        .unwrap();
    let (task_id, run_id) = run_now(&r.f, id).await;
    let head = r.get(task_id).branch.expect("a branch of its own").name;
    let told = r.spec(run_id).github.unwrap();
    assert!(
        told.contains("couldn't reach GitHub")
            && told.contains(&format!("git switch -c '{head}' {here}")),
        "{told}"
    );
    r.f.close().await;
}

#[tokio::test]
async fn the_default_branch_here_is_told_from_what_this_computer_has() {
    let r = repo(true).await;
    let dir = r.f.project_dir();
    let project: Project =
        r.f.hub
            .read(|x| x.require("project", r.project_id))
            .unwrap();
    let found = |recorded: Option<&str>, own: Option<&str>| {
        let project = project.clone();
        let recorded = recorded.map(str::to_owned);
        let own = own.map(str::to_owned);
        async move { crate::scheduled_git::local_default(&project, recorded, own.as_deref()).await }
    };
    let base = git(&dir, &["rev-parse", "refs/remotes/origin/main"]);
    // `origin`'s main, with no `origin/HEAD`.
    assert_eq!(found(None, None).await.as_deref(), Some("main"));
    // What `origin` last named, ahead of it.
    git(&dir, &["update-ref", "refs/remotes/origin/trunk", &base]);
    git(
        &dir,
        &[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/trunk",
        ],
    );
    assert_eq!(found(None, None).await.as_deref(), Some("trunk"));
    // What the occurrence first started from, ahead of both.
    git(&dir, &["update-ref", "refs/heads/develop", &base]);
    assert_eq!(
        found(Some("develop"), None).await.as_deref(),
        Some("develop")
    );
    // With no `origin` branches, never the branch the checkout is on,
    // which may be a feature branch: only Git's `init.defaultBranch`, and
    // never the run's own.
    for name in ["HEAD", "trunk", "main"] {
        git(
            &dir,
            &[
                "update-ref",
                "-d",
                "--no-deref",
                &format!("refs/remotes/origin/{name}"),
            ],
        );
    }
    git(&dir, &["config", "init.defaultBranch", "no-such-branch"]);
    assert_eq!(found(Some("gone"), None).await, None);
    git(&dir, &["symbolic-ref", "HEAD", "refs/heads/develop"]);
    assert_eq!(found(None, None).await, None);
    git(&dir, &["config", "init.defaultBranch", "develop"]);
    assert_eq!(found(None, None).await.as_deref(), Some("develop"));
    assert_eq!(found(None, Some("develop")).await, None);
    r.f.close().await;
}

/// Runs a pull-request schedule twice in a project whose Git folder
/// `arrange` has laid out as Git allows: each run starts from GitHub, its
/// commits are counted at its end, and the second run is not refused.
async fn two_runs_in(arrange: impl FnOnce(&std::path::Path, &std::path::Path)) {
    let r = repo(true).await;
    set_next_up(&r.f, r.project_id, false).await;
    r.set(drafts()).await.unwrap();
    let dir = r.f.project_dir();
    let main = git(&dir, &["rev-parse", "refs/remotes/origin/main"]);
    let github = tempfile::tempdir().unwrap();
    git(github.path(), &["init", "-q", "--bare"]);
    let remote = github.path().to_string_lossy().into_owned();
    git(
        &dir,
        &["push", "-q", &remote, &format!("{main}:refs/heads/main")],
    );
    *r.gh.remote.lock().unwrap() = Some(github.path().to_owned());
    // Beside the project, on the same disk, so it can be moved there.
    let elsewhere = tempfile::tempdir_in(dir.parent().unwrap()).unwrap();
    arrange(&dir, elsewhere.path());
    assert_eq!(git(&dir, &["rev-parse", "refs/remotes/origin/main"]), main);
    let id = save(&r.f, &Caller::local_owner(), updates(r.project_id))
        .await
        .unwrap();
    let (task_id, first) = run_now(&r.f, id).await;
    let head = r.get(task_id).branch.expect("a branch of its own").name;
    let at = |sha: &str| {
        git(&dir, &["update-ref", &format!("refs/heads/{head}"), sha]);
    };
    let one = commit(&dir, "chore(deps): update serde", &[&main]);
    at(&one);
    r.ends(task_id, first, Some("Updated serde.")).await;
    let scheduled = noted(&r, task_id).await;
    assert!(!scheduled.local, "the run didn't start from GitHub");
    assert_eq!(scheduled.start, main);
    again(&r, task_id).await.unwrap();
    assert_eq!(
        saved_at_completion(&r, task_id, first),
        [ScheduledSaved {
            run_id: first,
            branch: head.clone(),
            commits: 1
        }]
    );
    let second = r.next_run(task_id, first).await;
    let two = commit(&dir, "and its lock file", &[&one]);
    at(&two);
    r.ends(task_id, second, Some("Updated its lock file."))
        .await;
    let saved = saved_at_completion(&r, task_id, second);
    assert_eq!(
        saved
            .iter()
            .map(|s| (s.run_id, s.commits))
            .collect::<Vec<_>>(),
        [(first, 1), (second, 1)]
    );
    assert!(uploads(&r).is_empty(), "{:?}", uploads(&r));
    r.f.close().await;
}

#[tokio::test]
async fn a_project_kept_with_a_separate_git_folder_runs_on_schedule() {
    two_runs_in(|dir, elsewhere| {
        let moved = elsewhere.join("app.git");
        git(
            dir,
            &["init", "-q", "--separate-git-dir", &moved.to_string_lossy()],
        );
        assert!(dir.join(".git").is_file());
    })
    .await;
}

#[cfg(unix)]
#[tokio::test]
async fn a_project_whose_git_folder_is_a_link_runs_on_schedule() {
    two_runs_in(|dir, elsewhere| {
        let moved = elsewhere.join("app.git");
        std::fs::rename(dir.join(".git"), &moved).unwrap();
        std::os::unix::fs::symlink(&moved, dir.join(".git")).unwrap();
    })
    .await;
}

#[cfg(unix)]
#[tokio::test]
async fn a_project_whose_objects_folder_is_a_link_runs_on_schedule() {
    two_runs_in(|dir, elsewhere| {
        let moved = elsewhere.join("objects");
        std::fs::rename(dir.join(".git/objects"), &moved).unwrap();
        std::os::unix::fs::symlink(&moved, dir.join(".git/objects")).unwrap();
    })
    .await;
}

/// Git lets a project borrow another repository's objects. Ophio's copy
/// then reads them too, and still uploads nothing.
#[tokio::test]
async fn a_project_borrowing_another_repositorys_objects_runs_and_uploads_nothing() {
    two_runs_in(|dir, elsewhere| {
        let other = elsewhere.join("other");
        std::fs::create_dir(&other).unwrap();
        git(&other, &["init", "-q"]);
        git(
            &other,
            &["commit", "-q", "--allow-empty", "-m", "elsewhere"],
        );
        std::fs::write(
            dir.join(".git/objects/info/alternates"),
            format!("{}\n", other.join(".git/objects").display()),
        )
        .unwrap();
    })
    .await;
}
