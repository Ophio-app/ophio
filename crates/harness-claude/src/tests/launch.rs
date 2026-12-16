// SPDX-License-Identifier: Apache-2.0
use super::*;

#[test]
fn launch_flags_are_explicit_and_read_only_modes_override_them() {
    let (_dir, _adapter, mut spec) = fixture();
    for (policy, permission) in [
        (LaunchPolicy::Standard, "manual"),
        (LaunchPolicy::BypassPermissions, "bypassPermissions"),
        (LaunchPolicy::AcceptEdits, "acceptEdits"),
    ] {
        spec.launch_policy = Some(policy);
        for mode in [TaskMode::Work, TaskMode::Ask, TaskMode::Plan] {
            spec.mode = mode;
            let launch = Launch::build(&spec).unwrap();
            let args = &launch.args;
            let at = args.iter().position(|a| a == "--permission-mode").unwrap();
            assert_eq!(
                args[at + 1],
                if mode == TaskMode::Work {
                    permission
                } else {
                    "plan"
                }
            );
            assert_eq!(
                args.iter().any(|a| a == "--dangerously-skip-permissions"),
                mode == TaskMode::Work && policy == LaunchPolicy::BypassPermissions
            );
            assert!(args.windows(2).any(|a| a == ["--resume", "old-session"]));
            if mode != TaskMode::Work {
                assert!(args.windows(2).any(|a| a == ["--tools", "Read,Glob,Grep"]));
                assert!(args.iter().any(|a| a == "--safe-mode"));
            }
        }
    }
    spec.mode = TaskMode::Work;
    spec.launch_policy = Some(LaunchPolicy::Sandboxed);
    assert!(Launch::build(&spec).is_err());
    spec.launch_policy = Some(LaunchPolicy::BypassPermissions);
    spec.bridge.as_mut().unwrap().computer_use = true;
    assert!(Launch::build(&spec).is_err());
}

#[tokio::test]
async fn selected_bypass_reaches_native_launch_and_old_versions_refuse() {
    for supported in [true, false] {
        let (dir, adapter, mut spec) = fixture();
        spec.launch_policy = Some(LaunchPolicy::BypassPermissions);
        spec.prompt.text = "wait".into();
        if !supported {
            std::fs::write(dir.path().join("no-bypass"), "").unwrap();
        }
        let result = adapter.start_run(spec).await;
        if supported {
            let mut run = result.unwrap();
            assert!(matches!(
                event(&mut run.events).await,
                HarnessEvent::SessionStarted { .. }
            ));
            let args: Vec<String> =
                serde_json::from_slice(&std::fs::read(dir.path().join("argv.json")).unwrap())
                    .unwrap();
            assert!(args.iter().any(|a| a == "--dangerously-skip-permissions"));
            run.control.terminate().await.unwrap();
        } else {
            assert!(matches!(
                result,
                Err(HarnessError::Outdated {
                    update: protocol::UpdateNeeded::Agent {
                        harness: protocol::capability::HarnessKind::ClaudeCode
                    },
                    ..
                })
            ));
            assert!(!dir.path().join("argv.json").exists());
        }
    }
}

#[test]
fn no_helpers_adds_to_the_existing_denies_without_changing_mode_or_settings() {
    let (_, _, mut spec) = fixture();
    for resume in [None, Some("old-session".to_owned())] {
        spec.resume_session = resume;
        for (mode, read_only, kept_deny) in [
            (
                TaskMode::Work,
                false,
                Some("mcp__computer__permission_prompt"),
            ),
            (TaskMode::Ask, false, Some("ExitPlanMode")),
            (TaskMode::Ask, true, Some("ExitPlanMode")),
            (TaskMode::Plan, true, None),
        ] {
            spec.mode = mode;
            spec.bridge.as_mut().unwrap().read_only = read_only;
            spec.helper_policy = Some(vec![]);
            let args = Launch::build(&spec).unwrap().args;
            let values = |flag| {
                args.windows(2)
                    .filter(|pair| pair[0] == flag)
                    .map(|pair| pair[1].as_str())
                    .collect::<Vec<_>>()
            };
            assert!(args.iter().any(|arg| arg == "--disable-slash-commands"));
            assert!(values("--agents").is_empty());
            assert_eq!(values("--disallowedTools").len(), 1);
            let denied: HashSet<_> = values("--disallowedTools")[0].split(',').collect();
            for name in [
                "Agent",
                "Task",
                "Workflow",
                "Skill",
                "ListAgents",
                "ListPeers",
                "SendMessage",
            ] {
                assert!(denied.contains(name));
            }
            if let Some(deny) = kept_deny {
                assert!(denied.contains(deny));
            }
            assert_eq!(
                values("--resume").first().copied(),
                spec.resume_session.as_deref()
            );
            assert_eq!(
                values("--setting-sources"),
                match mode {
                    TaskMode::Work => vec!["user"],
                    TaskMode::Ask if read_only => vec![""],
                    _ => vec![],
                }
            );
            if mode != TaskMode::Work {
                assert_eq!(values("--tools"), ["Read,Glob,Grep"]);
                assert_eq!(values("--permission-prompts"), ["none"]);
                assert!(args.iter().any(|arg| arg == "--strict-mcp-config"));
            }
        }
    }
}

#[test]
fn disabling_helpers_does_not_invoke_forkable_skills_or_grant_new_folders() {
    let (dir, _, mut spec) = fixture();
    spec.resume_session = None;
    spec.sandbox = Some(sandbox::with_skills());
    spec.helper_policy = Some(vec![]);
    let folder = dir.path().join("skills").join("fixture-skill");
    spec.start = Some(ports::RunStart::Skill {
        name: "fixture-skill".into(),
        skill_file: folder.join("SKILL.md"),
        native: Some(ports::NativeEntry {
            harness: HarnessKind::ClaudeCode,
            name: "fixture-skill".into(),
            project: false,
        }),
        instructions: Some("Synthetic skill instructions.".into()),
        digest: "fixture".into(),
    });
    assert_eq!(invoked_skill(&spec), None);
    let mut launch = Launch::build(&spec).unwrap();
    launch.shared_skills(&spec, true);
    assert!(launch.args.windows(2).any(|pair| pair
        == [
            "--tools",
            "Bash,Read,Write,Edit,Glob,Grep,TaskOutput,TaskStop"
        ]));
    assert!(
        !launch
            .args
            .windows(2)
            .any(|pair| pair == ["--add-dir", folder.to_str().unwrap()])
    );
    assert!(
        launch
            .args
            .windows(2)
            .any(|pair| pair[0] == "--append-system-prompt"
                && pair[1].contains("Synthetic skill instructions."))
    );
}

#[tokio::test]
async fn selected_helper_models_and_effort_are_never_accepted_as_hints() {
    let (dir, adapter, mut spec) = fixture();
    let info = adapter.probe().await;
    let helper_support = info.helper_support.unwrap();
    assert!(matches!(
        helper_support.availability,
        Availability::Unsupported { .. }
    ));
    assert!(!helper_support.per_helper_effort);
    for effort in [None, Some("max".into())] {
        spec.helper_policy = Some(vec![ports::NativeHelper {
            model: "claude-opus-5-5".into(),
            effort,
        }]);
        assert!(matches!(
            adapter.start_run(spec.clone()).await,
            Err(HarnessError::Unsupported(_))
        ));
        assert!(!dir.path().join("argv.json").exists());
    }
}

#[tokio::test]
async fn no_helpers_reaches_native_launch_or_refuses_an_unrecognized_cli() {
    for supported in [true, false] {
        let (dir, adapter, mut spec) = fixture();
        spec.helper_policy = Some(vec![]);
        spec.launch_policy = Some(LaunchPolicy::BypassPermissions);
        spec.prompt.text = "wait".into();
        spec.env = RunEnv(vec![("CLAUDE_CODE_DISABLE_WORKFLOWS".into(), "0".into())]);
        if !supported {
            std::fs::write(dir.path().join("no-helper-controls"), "").unwrap();
        }
        let result = adapter.start_run(spec).await;
        if supported {
            let mut run = result.unwrap();
            assert!(matches!(
                event(&mut run.events).await,
                HarnessEvent::SessionStarted { .. }
            ));
            let args: Vec<String> =
                serde_json::from_slice(&std::fs::read(dir.path().join("argv.json")).unwrap())
                    .unwrap();
            assert!(args.iter().any(|arg| arg == "--disable-slash-commands"));
            assert!(
                args.iter()
                    .any(|arg| arg == "--dangerously-skip-permissions")
            );
            run.control.terminate().await.unwrap();
        } else {
            assert!(matches!(
                result,
                Err(HarnessError::Outdated {
                    update: protocol::UpdateNeeded::Agent {
                        harness: protocol::capability::HarnessKind::ClaudeCode
                    },
                    ..
                })
            ));
            assert!(!dir.path().join("argv.json").exists());
        }
    }
}

#[test]
fn custom_helper_policy_cannot_replace_the_computer_specialist() {
    let (_, _, mut spec) = fixture();
    spec.bridge.as_mut().unwrap().computer_use = true;
    let normal = Launch::build(&spec).unwrap();
    assert!(
        normal
            .args
            .windows(2)
            .any(|pair| pair == ["--agent", "computer-supervisor"])
    );
    assert!(!normal.args.iter().any(|arg| arg == "--disallowedTools"));
    spec.helper_policy = Some(vec![]);
    assert!(matches!(
        Launch::build(&spec),
        Err(HarnessError::Unsupported(_))
    ));
}

#[test]
fn managed_bridge_helper_is_opt_in_and_does_not_expand_other_permissions() {
    use ports::bridge::{ASK_TOOL, DELEGATE_HELPER_TOOL, HelperExposure};
    let (_, _, mut spec) = fixture();
    spec.helper_policy = Some(vec![]);
    let old = format!("mcp__computer__{ASK_TOOL}");
    let managed = format!("mcp__computer__{DELEGATE_HELPER_TOOL}");
    let timeout = |launch: &Launch| {
        launch.config.as_ref().and_then(|file| {
            let config: Value = serde_json::from_reader(file.reopen().unwrap()).unwrap();
            config["mcpServers"]["computer"]["timeout"].as_u64()
        })
    };
    let names = |args: &[String], flag: &str| -> HashSet<String> {
        args.windows(2)
            .find(|pair| pair[0] == flag)
            .into_iter()
            .flat_map(|pair| pair[1].split(',').map(str::to_owned))
            .collect()
    };
    for (mode, read_only, checklist, github, has_bridge) in [
        (TaskMode::Work, false, false, false, true),
        (TaskMode::Work, false, false, true, true),
        (TaskMode::Work, false, true, false, true),
        (TaskMode::Ask, true, false, false, true),
        (TaskMode::Ask, false, true, false, true),
        (TaskMode::Ask, false, false, false, false),
        (TaskMode::Plan, true, false, false, false),
        (TaskMode::Plan, false, true, false, true),
    ] {
        spec.mode = mode;
        let bridge = spec.bridge.as_mut().unwrap();
        bridge.read_only = read_only;
        bridge.checklist_answers = checklist;
        bridge.github = github;
        bridge.helper_exposure = HelperExposure::Native;
        let baseline = Launch::build(&spec).unwrap();
        assert_eq!(timeout(&baseline), None);
        let normally_allowed = names(&baseline.args, "--allowedTools");
        let normally_denied = names(&baseline.args, "--disallowedTools");
        assert!(!normally_allowed.contains(&managed));
        assert!(!normally_denied.contains(&old));
        assert!(normally_denied.contains("Agent"));
        assert_eq!(
            normally_allowed.contains(&old),
            mode == TaskMode::Work && !checklist
        );
        for exposure in [HelperExposure::Off, HelperExposure::Managed] {
            let delegate = matches!(exposure, HelperExposure::Managed)
                && matches!(mode, TaskMode::Work | TaskMode::Ask)
                && !checklist
                && has_bridge;
            spec.bridge.as_mut().unwrap().helper_exposure = exposure;
            let launch = Launch::build(&spec).unwrap();
            assert_eq!(timeout(&launch), delegate.then_some(3_660_000));
            let mut allowed = normally_allowed.clone();
            allowed.remove(&old);
            if delegate {
                allowed.insert(managed.clone());
            }
            assert_eq!(names(&launch.args, "--allowedTools"), allowed);
            let mut denied = normally_denied.clone();
            if has_bridge {
                denied.insert(old.clone());
                if !delegate {
                    denied.insert(managed.clone());
                }
            }
            assert_eq!(names(&launch.args, "--disallowedTools"), denied);
            // Adding the approved bridge tool must never lift launch-mode
            // controls, even on a restart of an existing session.
            for flag in [
                "--tools",
                "--permission-mode",
                "--permission-prompts",
                "--resume",
            ] {
                assert_eq!(names(&launch.args, flag), names(&baseline.args, flag));
            }
        }
    }
}

fn managed_spec(spec: &mut RunSpec, writes: bool) {
    spec.sandbox = Some(super::sandbox::managed_helper(writes));
    spec.mode = if writes {
        TaskMode::Work
    } else {
        TaskMode::Ask
    };
    spec.launch_policy = writes.then_some(LaunchPolicy::AcceptEdits);
    spec.helper_policy = Some(vec![]);
    spec.resume_session = None;
    spec.bridge = None;
    spec.questions = false;
}

#[tokio::test]
async fn managed_helper_launch_has_only_its_file_tools_and_checks_away_from_the_project() {
    for (writes, permission, tools) in [
        (false, "plan", "Read,Glob,Grep"),
        (true, "acceptEdits", "Read,Edit,Write,Grep,Glob"),
    ] {
        let (dir, adapter, mut spec) = fixture();
        managed_spec(&mut spec, writes);
        let project = dir.path().join("project");
        std::fs::create_dir(&project).unwrap();
        std::fs::write(dir.path().join("record-check-cwd"), "").unwrap();
        spec.cwd = project.clone();
        spec.prompt.text = "wait".into();
        let mut run = adapter.start_run(spec).await.unwrap();
        assert!(matches!(
            event(&mut run.events).await,
            HarnessEvent::SessionStarted { .. }
        ));
        let args: Vec<String> =
            serde_json::from_slice(&std::fs::read(project.join("argv.json")).unwrap()).unwrap();
        let values = |flag| {
            args.windows(2)
                .filter(|pair| pair[0] == flag)
                .map(|pair| pair[1].as_str())
                .collect::<Vec<_>>()
        };
        assert_eq!(values("--tools"), [tools]);
        assert_eq!(values("--permission-mode"), [permission]);
        assert_eq!(values("--permission-prompts"), ["none"]);
        assert_eq!(values("--system-prompt-snapshot"), ["off"]);
        for flag in [
            "--safe-mode",
            "--restricted",
            "--no-chrome",
            "--strict-mcp-config",
            "--disable-slash-commands",
        ] {
            assert!(args.iter().any(|arg| arg == flag), "missing {flag}");
        }
        for flag in [
            "--add-dir",
            "--permission-prompt-tool",
            "--allowedTools",
            "--dangerously-skip-permissions",
            "--resume",
            "--agent",
            "--agents",
        ] {
            assert!(!args.iter().any(|arg| arg == flag), "unexpected {flag}");
        }
        assert_eq!(values("--disallowedTools").len(), 1);
        for tool in ["Agent", "Skill", "ExitPlanMode"] {
            assert!(
                values("--disallowedTools")[0]
                    .split(',')
                    .any(|name| name == tool)
            );
        }
        let read_json =
            |path| serde_json::from_slice::<Value>(&std::fs::read(path).unwrap()).unwrap();
        assert_eq!(
            read_json(project.join("mcp.json")),
            json!({"mcpServers":{}})
        );
        assert_eq!(
            read_json(project.join("settings-content.json"))["disableAllHooks"],
            true
        );
        let preflight = read_json(dir.path().join("help-cwd.json"));
        assert_eq!(read_json(dir.path().join("auth-cwd.json")), preflight);
        assert!(!Path::new(preflight.as_str().unwrap()).starts_with(dir.path()));
        run.control.terminate().await.unwrap();
    }
}

#[test]
fn managed_helper_rejects_unsupported_variants_instead_of_using_the_normal_profile() {
    let (_, _, mut spec) = fixture();
    managed_spec(&mut spec, true);
    let rejected = |spec: &RunSpec| {
        assert!(matches!(
            Launch::build(spec),
            Err(HarnessError::Unsupported(_))
        ))
    };
    for policy in [
        None,
        Some(LaunchPolicy::Standard),
        Some(LaunchPolicy::BypassPermissions),
    ] {
        rejected(&RunSpec {
            launch_policy: policy,
            ..spec.clone()
        });
    }
    rejected(&RunSpec {
        sandbox: Some(super::sandbox::managed_helper(false)),
        ..spec.clone()
    });
    rejected(&RunSpec {
        mode: TaskMode::Ask,
        launch_policy: None,
        ..spec.clone()
    });
    rejected(&RunSpec {
        mode: TaskMode::Plan,
        launch_policy: None,
        ..spec.clone()
    });
    rejected(&RunSpec {
        resume_session: Some("prior".into()),
        ..spec.clone()
    });
    rejected(&RunSpec {
        project_settings: true,
        ..spec.clone()
    });
    rejected(&RunSpec {
        bridge: fixture().2.bridge,
        ..spec.clone()
    });
    rejected(&RunSpec {
        helper_policy: None,
        ..spec.clone()
    });
}

#[tokio::test]
async fn managed_helper_does_not_start_on_a_cli_without_the_restricted_profile() {
    let (dir, adapter, mut spec) = fixture();
    managed_spec(&mut spec, true);
    std::fs::write(dir.path().join("no-restricted"), "").unwrap();
    std::fs::write(dir.path().join("record-check-cwd"), "").unwrap();
    assert!(matches!(
        adapter.start_run(spec).await,
        Err(HarnessError::Outdated {
            update: protocol::UpdateNeeded::Agent {
                harness: protocol::capability::HarnessKind::ClaudeCode
            },
            ..
        })
    ));
    assert!(dir.path().join("help-cwd.json").exists());
    assert!(!dir.path().join("auth-cwd.json").exists());
    assert!(!dir.path().join("argv.json").exists());
    let support = adapter.probe().await.helper_support.unwrap();
    assert!(support.disable.is_available());
    assert!(matches!(
        support.managed_target,
        Some(Availability::Unsupported { .. })
    ));
}
