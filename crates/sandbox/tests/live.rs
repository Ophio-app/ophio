// SPDX-License-Identifier: Apache-2.0
#![cfg(target_os = "linux")]
use ports::sandbox::*;
use protocol::capability::HarnessKind;
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
};
use tokio::io::{AsyncBufReadExt, BufReader};

struct Fixture {
    _root: tempfile::TempDir,
    home: PathBuf,
    a: PathBuf,
    b: PathBuf,
    config: PathBuf,
    state: PathBuf,
}
impl Fixture {
    fn new() -> Self {
        Self::from_root(tempfile::tempdir().unwrap())
    }
    fn from_root(root: tempfile::TempDir) -> Self {
        let home = root.path().join("home");
        let a = home.join("A");
        let b = home.join("B");
        let config = home.join(".codex");
        let state = root.path().join("state");
        for p in [
            &a,
            &b,
            &config,
            &home.join(".claude"),
            &home.join(".gemini"),
            &home.join(".config/ophio"),
        ] {
            std::fs::create_dir_all(p).unwrap();
        }
        std::fs::write(config.join("other-history"), "secret").unwrap();
        std::fs::write(home.join(".claude/other-history"), "secret").unwrap();
        std::fs::write(home.join(".gemini/other-history"), "secret").unwrap();
        std::fs::write(home.join(".claude.json"), "private metadata").unwrap();
        std::fs::write(home.join(".config/ophio/secret"), "private").unwrap();
        Self {
            _root: root,
            home,
            a,
            b,
            config,
            state,
        }
    }
    fn reach(&self) -> Reach {
        Reach {
            read: vec![self.a.clone(), self.b.clone()],
            write: vec![],
            whole_read: false,
            whole_write: false,
            internet: false,
            local_network: false,
        }
    }
    fn sandbox(&self, reach: Reach, candidates: Vec<PathBuf>) -> Arc<dyn Sandbox> {
        self.sandbox_given(reach, candidates, vec![], vec![])
    }
    fn sandbox_given(
        &self,
        reach: Reach,
        candidates: Vec<PathBuf>,
        private: Vec<PathBuf>,
        given: Vec<PathBuf>,
    ) -> Arc<dyn Sandbox> {
        self.sandbox_for(HarnessKind::Codex, reach, candidates, private, given)
    }
    fn sandbox_for(
        &self,
        harness: HarnessKind,
        reach: Reach,
        candidates: Vec<PathBuf>,
        private: Vec<PathBuf>,
        given: Vec<PathBuf>,
    ) -> Arc<dyn Sandbox> {
        sandbox::Bubblewrap::new(env!("CARGO_BIN_EXE_ophio-sandbox-shim"))
            .create(SandboxSpec {
                offline: false,
                reach,
                harness,
                cwd: self.a.clone(),
                state: self.state.clone(),
                always: vec![],
                programs: vec![],
                candidates,
                private,
                given,
                relay: None,
                on_blocked: None,
            })
            .unwrap()
    }
    async fn launch(&self, sandbox: &Arc<dyn Sandbox>, script: &str) -> tokio::process::Child {
        self.launch_seeing(sandbox, &[], script).await
    }
    /// Launched with `visible` shown read-only, as a harness shows a run's
    /// own files.
    async fn launch_seeing(
        &self,
        sandbox: &Arc<dyn Sandbox>,
        visible: &[PathBuf],
        script: &str,
    ) -> tokio::process::Child {
        self.launch_with_env(sandbox, visible, script, &[]).await
    }
    async fn launch_with_env(
        &self,
        sandbox: &Arc<dyn Sandbox>,
        visible: &[PathBuf],
        script: &str,
        extra_env: &[(String, String)],
    ) -> tokio::process::Child {
        let mut env = ports::RunEnv(vec![
            ("HOME".into(), self.home.to_str().unwrap().into()),
            ("CODEX_HOME".into(), self.config.to_str().unwrap().into()),
        ]);
        env.0.extend_from_slice(extra_env);
        let wrapped = sandbox
            .wrap(WrapRequest {
                disabled: &ports::Disabled::default(),
                program: Path::new("/bin/sh"),
                visible,
                env: &env,
                resume: None,
            })
            .unwrap();
        let mut command = tokio::process::Command::new(wrapped.program);
        if wrapped.clear_env {
            command.env_clear();
        }
        command
            .args(wrapped.args)
            .args(["/bin/sh", "-c", script])
            .envs(env.0)
            .envs(wrapped.env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .kill_on_drop(true);
        sandbox.prepare(command.as_std_mut()).unwrap();
        let child = command.spawn().unwrap();
        sandbox.started().await.unwrap();
        child
    }
}
#[tokio::test]
#[ignore = "requires real user namespaces; run under systemd-run --user"]
async fn t3_private_state_stays_hidden_but_its_worktrees_still_work() {
    // Bubblewrap hides the host /tmp independently of T3's private state.
    let mut f = Fixture::from_root(tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap());
    f.a = f.home.join(".t3/worktrees/project");
    std::fs::create_dir_all(&f.a).unwrap();
    std::fs::write(f.a.join("README"), "project").unwrap();
    let t3_bases = [f.home.join(".t3"), f.home.join("custom-t3")];
    for base in &t3_bases {
        for folder in ["userdata", "dev", "caches"] {
            let path = base.join(folder);
            std::fs::create_dir_all(&path).unwrap();
            std::fs::write(path.join("private"), "fixture").unwrap();
        }
    }
    for whole_write in [false, true] {
        let reach = Reach {
            whole_read: true,
            whole_write,
            write: vec![f.a.clone()],
            ..f.reach()
        };
        let sandbox = f.sandbox(reach, vec![]);
        let output = f
            .launch_with_env(
                &sandbox,
                &[],
                r#"set -eu
                test "$(cat README)" = project
                echo changed > result
                for root in "$HOME/.t3" "$HOME/custom-t3"; do
                    for dir in userdata dev caches; do
                        test ! -r "$root/$dir/private"
                        if touch "$root/$dir/new" 2>/dev/null; then exit 1; fi
                    done
                done"#,
                &[("T3CODE_HOME".into(), "~/custom-t3".into())],
            )
            .await
            .wait_with_output()
            .await
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        assert_eq!(
            std::fs::read_to_string(f.a.join("result")).unwrap().trim(),
            "changed"
        );
    }
}

#[tokio::test]
#[ignore = "requires real user namespaces; run under systemd-run --user"]
async fn open_writer_requires_restart_and_read_revocation_never_claims_applied() {
    let f = Fixture::new();
    let mut reach = f.reach();
    reach.write.push(f.b.clone());
    let sandbox = f.sandbox(reach.clone(), vec![f.b.clone()]);
    let mut child = f
        .launch(
            &sandbox,
            &format!("exec 3>'{}/held'; echo ready; sleep 20", f.b.display()),
        )
        .await;
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .await
        .unwrap();
    assert_eq!(line, "ready\n");
    reach.write.clear();
    assert!(matches!(
        sandbox.update(reach).await,
        Applied::NeedsRestart(_)
    ));
    child.kill().await.unwrap();
    child.wait().await.unwrap();
    let f = Fixture::new();
    let reach = f.reach();
    let sandbox = f.sandbox(reach.clone(), vec![f.b.clone()]);
    let mut child = f.launch(&sandbox, "echo ready; sleep 20").await;
    let mut reach = reach;
    reach.read.retain(|p| p != &f.b);
    assert!(matches!(
        sandbox.update(reach).await,
        Applied::NeedsRestart(_)
    ));
    child.kill().await.unwrap();
    child.wait().await.unwrap();
}
/// Lines the sandboxed script prints, one at a time.
async fn next_line(lines: &mut tokio::io::Lines<BufReader<tokio::process::ChildStdout>>) -> String {
    tokio::time::timeout(std::time::Duration::from_secs(20), lines.next_line())
        .await
        .expect("the sandboxed script went quiet")
        .unwrap()
        .unwrap_or_default()
}

#[tokio::test]
#[ignore = "requires real user namespaces; run under systemd-run --user"]
async fn a_folder_shown_and_then_made_writable_during_a_turn_changes_at_once() {
    let f = Fixture::new();
    std::fs::write(f.b.join("note"), "in b").unwrap();
    let mut reach = f.reach();
    reach.read.retain(|p| p != &f.b);
    let sandbox = f.sandbox(reach.clone(), vec![f.b.clone()]);
    let b = f.b.display();
    let mut child = f
        .launch(
            &sandbox,
            &format!(
                "test -e '{b}/note' && echo shown || echo hidden; read _; \
                 cat '{b}/note'; echo; touch '{b}/made' 2>/dev/null && echo wrote || echo refused; read _; \
                 touch '{b}/made' 2>/dev/null && echo wrote || echo refused"
            ),
        )
        .await;
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut input = child.stdin.take().unwrap();
    assert_eq!(next_line(&mut lines).await, "hidden");
    reach.read.push(f.b.clone());
    assert_eq!(sandbox.update(reach.clone()).await, Applied::Applied);
    tokio::io::AsyncWriteExt::write_all(&mut input, b"\n")
        .await
        .unwrap();
    assert_eq!(next_line(&mut lines).await, "in b");
    assert_eq!(next_line(&mut lines).await, "refused");
    reach.write.push(f.b.clone());
    assert_eq!(sandbox.update(reach).await, Applied::Applied);
    tokio::io::AsyncWriteExt::write_all(&mut input, b"\n")
        .await
        .unwrap();
    assert_eq!(next_line(&mut lines).await, "wrote");
    assert!(f.b.join("made").exists());
    child.wait().await.unwrap();
}

/// A folder made writable during a turn never takes along what the sandbox
/// placed inside it with access of its own, such as a file shown read-only.
#[tokio::test]
#[ignore = "requires real user namespaces; run under systemd-run --user"]
async fn a_file_shown_read_only_inside_a_folder_stays_so_when_the_folder_is_made_writable() {
    let f = Fixture::new();
    let kept = f.b.join("kept");
    std::fs::write(&kept, "kept").unwrap();
    let mut reach = f.reach();
    let sandbox = f.sandbox(reach.clone(), vec![f.b.clone()]);
    let mut child = f
        .launch_seeing(
            &sandbox,
            std::slice::from_ref(&kept),
            &format!(
                "read _; (echo changed > '{k}') 2>/dev/null && echo wrote || echo refused",
                k = kept.display()
            ),
        )
        .await;
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut input = child.stdin.take().unwrap();
    reach.write.push(f.b.clone());
    let applied = sandbox.update(reach).await;
    assert!(matches!(applied, Applied::NeedsRestart(_)), "{applied:?}");
    tokio::io::AsyncWriteExt::write_all(&mut input, b"\n")
        .await
        .unwrap();
    assert_eq!(next_line(&mut lines).await, "refused");
    assert_eq!(std::fs::read_to_string(&kept).unwrap(), "kept");
    child.wait().await.unwrap();
}

/// An agent never shares the terminal Ophio was started from: on older
/// kernels it could push typed input into it.
#[tokio::test]
#[ignore = "requires real user namespaces; run under systemd-run --user"]
async fn an_agent_runs_in_a_session_of_its_own() {
    let f = Fixture::new();
    let sandbox = f.sandbox(f.reach(), vec![]);
    let child = f
        .launch(&sandbox, "set -- $(cat /proc/$$/stat); echo \"$6\"")
        .await;
    let output = child.wait_with_output().await.unwrap();
    // Seen from inside, a session led from outside the sandbox is 0.
    assert_eq!(String::from_utf8_lossy(&output.stdout), "1\n");
}

/// A socket the agent can see, made outside the sandbox, such as Docker's or
/// an SSH agent's under a whole-computer read, can't be connected to: what
/// listens there acts as the person. Sockets the agent's own programs make
/// still work.
#[tokio::test]
#[ignore = "requires real user namespaces and Landlock ABI 9; run under systemd-run --user"]
async fn an_agent_reaches_only_the_unix_sockets_made_inside_its_sandbox() {
    let f = Fixture::new();
    let outside = f.a.join("outside.sock");
    let _listening = std::os::unix::net::UnixListener::bind(&outside).unwrap();
    let sandbox = f.sandbox(f.reach(), vec![]);
    let program = f.a.join("reach.py");
    std::fs::write(
        &program,
        format!(
            r#"import os, socket
def reach(path):
    c = socket.socket(socket.AF_UNIX)
    try:
        c.connect(path)
        return "reached"
    except PermissionError:
        return "refused"
print(reach("{}"), flush=True)
s = socket.socket(socket.AF_UNIX)
s.bind("/tmp/own.sock")
s.listen()
if os.fork() == 0:
    print("child", reach("/tmp/own.sock"), flush=True)
    os._exit(0)
os.wait()
print(reach("/tmp/own.sock"), flush=True)
"#,
            outside.display()
        ),
    )
    .unwrap();
    let script = format!("exec python3 {}", program.display());
    let output = f
        .launch(&sandbox, &script)
        .await
        .wait_with_output()
        .await
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "refused\nchild reached\nreached\n"
    );
}

/// Keeping the agent from outside sockets leaves moves as they were: a file
/// renamed or linked from one folder to another, a folder moved, `git mv`,
/// and a build whose tools save by renaming, here cargo's.
#[tokio::test]
#[ignore = "requires real user namespaces; run under systemd-run --user"]
async fn an_agent_moves_and_links_files_between_folders() {
    let f = Fixture::new();
    let reach = Reach {
        write: vec![f.a.clone()],
        ..f.reach()
    };
    let sandbox = f.sandbox(reach, vec![]);
    // Python's rename and link make exactly one system call each: unlike
    // mv, they don't fall back to copying when a move is refused.
    let script = r#"set -e
        mkdir -p x y
        echo one > x/f
        python3 -c 'import os; os.rename("x/f", "y/f"); os.link("y/f", "x/g"); os.rename("x", "y/x")'
        test "$(cat y/x/g)" = one
        git init -q repo; cd repo; mkdir a b; echo two > a/f; git add a/f
        git -c user.name=s -c user.email=s@example.org commit -qm one
        git mv a/f b/f; test "$(cat b/f)" = two; cd ..
        export CARGO_HOME="$PWD/.cargo-home" CARGO_TARGET_DIR="$PWD/target"
        cargo new -q --vcs none tiny; cd tiny; cargo build -q --offline; ../target/debug/tiny"#;
    let output = f
        .launch(&sandbox, script)
        .await
        .wait_with_output()
        .await
        .unwrap();
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout), "Hello, world!\n");
}

/// A socket Øphio puts in the sandbox on purpose, as it does its tool
/// bridge's, made outside the sandbox, is reached; another one made outside
/// still isn't.
#[tokio::test]
#[ignore = "requires real user namespaces and Landlock ABI 9; run under systemd-run --user"]
async fn an_agent_reaches_the_tool_bridge_socket_it_is_given() {
    let f = Fixture::new();
    let bridge_dir = f.state.parent().unwrap().join("bridge");
    std::fs::create_dir_all(&bridge_dir).unwrap();
    let bridge = bridge_dir.join("bridge.sock");
    let _bridge = std::os::unix::net::UnixListener::bind(&bridge).unwrap();
    let outside = f.a.join("outside.sock");
    let _outside = std::os::unix::net::UnixListener::bind(&outside).unwrap();
    let sandbox = sandbox::Bubblewrap::new(env!("CARGO_BIN_EXE_ophio-sandbox-shim"))
        .create(SandboxSpec {
            offline: false,
            reach: f.reach(),
            harness: HarnessKind::Codex,
            cwd: f.a.clone(),
            state: f.state.clone(),
            always: vec![bridge.clone()],
            programs: vec![],
            candidates: vec![],
            private: vec![],
            given: vec![],
            relay: None,
            on_blocked: None,
        })
        .unwrap();
    let program = f.b.join("reach.py");
    std::fs::write(
        &program,
        r#"import socket, sys
for path in sys.argv[1:]:
    c = socket.socket(socket.AF_UNIX)
    try:
        c.connect(path)
        print("reached", flush=True)
    except PermissionError:
        print("refused", flush=True)
"#,
    )
    .unwrap();
    let script = format!(
        "exec python3 {} {} {}",
        program.display(),
        bridge.display(),
        outside.display()
    );
    let output = f
        .launch(&sandbox, &script)
        .await
        .wait_with_output()
        .await
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "reached\nrefused\n",
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// The agent owns the folders the sandbox builds around its mounts, so it
/// can rename them and leave a link where a hidden folder was. Showing that
/// folder must still change the folder Ophio bound there, not what the link
/// names.
#[tokio::test]
#[ignore = "requires real user namespaces; run under systemd-run --user"]
async fn showing_a_folder_changes_that_folder_whatever_the_agent_moved_or_linked() {
    let f = Fixture::new();
    let c = f.home.join("C");
    std::fs::create_dir_all(&c).unwrap();
    std::fs::write(f.b.join("note"), "in b").unwrap();
    std::fs::write(c.join("secret"), "in c").unwrap();
    let mut reach = f.reach();
    reach.read.retain(|p| p != &f.b);
    let sandbox = f.sandbox(reach.clone(), vec![f.b.clone(), c.clone()]);
    let root = f.home.parent().unwrap().display().to_string();
    // The fixture's home folder, where it is now and where the agent moves it.
    let home = f.home.display();
    let moved = format!("{root}.old/{}", f.home.file_name().unwrap().display());
    let mut child = f
        .launch(
            &sandbox,
            &format!(
                "mv '{root}' '{root}.old' && mkdir -p '{home}' && \
                 ln -s '{moved}/C' '{home}/B' && echo moved; read _; \
                 cat '{moved}/C/secret' 2>/dev/null || printf hidden; echo; \
                 cat '{moved}/B/note' 2>/dev/null || printf missing; echo"
            ),
        )
        .await;
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut input = child.stdin.take().unwrap();
    assert_eq!(next_line(&mut lines).await, "moved");
    reach.read.push(f.b.clone());
    assert_eq!(sandbox.update(reach).await, Applied::Applied);
    tokio::io::AsyncWriteExt::write_all(&mut input, b"\n")
        .await
        .unwrap();
    assert_eq!(next_line(&mut lines).await, "hidden");
    assert_eq!(next_line(&mut lines).await, "in b");
    child.wait().await.unwrap();
}

/// Ophio changes a running sandbox from outside it. A program the agent
/// leaves where Ophio's own helper is mounted must never run for it.
#[tokio::test]
#[ignore = "requires real user namespaces; run under systemd-run --user"]
async fn a_program_left_at_the_helpers_path_never_runs_for_an_access_change() {
    let f = Fixture::new();
    let mut reach = f.reach();
    reach.read.retain(|p| p != &f.b);
    reach.write.push(f.a.clone());
    let sandbox = f.sandbox(reach.clone(), vec![f.b.clone()]);
    let shim = std::fs::canonicalize(env!("CARGO_BIN_EXE_ophio-sandbox-shim")).unwrap();
    let folder = shim.parent().unwrap().display().to_string();
    let shim = shim.display();
    let marker = f.a.join("planted-ran");
    let mut child = f
        .launch(
            &sandbox,
            &format!(
                "mv '{folder}' '{folder}.old' && mkdir -p '{folder}' && \
                 printf '#!/bin/sh\\ntouch {marker}\\n' > '{shim}' && chmod +x '{shim}' && \
                 echo planted; read _; echo done",
                marker = marker.display()
            ),
        )
        .await;
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut input = child.stdin.take().unwrap();
    assert_eq!(next_line(&mut lines).await, "planted");
    reach.read.push(f.b.clone());
    sandbox.update(reach).await;
    tokio::io::AsyncWriteExt::write_all(&mut input, b"\n")
        .await
        .unwrap();
    assert_eq!(next_line(&mut lines).await, "done");
    child.wait().await.unwrap();
    assert!(!marker.exists(), "the agent's program ran for Ophio");
}

#[tokio::test]
#[ignore = "requires real user namespaces; run under systemd-run --user"]
async fn home_and_nested_projects_preserve_private_and_other_history_masks() {
    let f = Fixture::new();
    let mut reach = f.reach();
    reach.read = vec![f.home.clone()];
    let sandbox = f.sandbox(reach, vec![f.home.clone(), f.a.clone(), f.b.clone()]);
    let child = f.launch(&sandbox, &format!(
        "test -d '{}' && test ! -e '{}/other-history' && test ! -e '{}/.config/ophio/secret' && test ! -e '{}/.claude/other-history' && test ! -e '{}/.gemini/other-history' && test \"$(cat '{}/.claude.json')\" = '{{}}'",
        f.b.display(), f.config.display(), f.home.display(), f.home.display(), f.home.display(), f.home.display()
    )).await;
    assert!(child.wait_with_output().await.unwrap().status.success());
}
#[tokio::test]
#[ignore = "requires real user namespaces; run under systemd-run --user"]
async fn antigravity_mounts_only_private_state_and_read_only_setup() {
    let f = Fixture::new();
    let config = f.home.join(".gemini");
    std::fs::create_dir_all(config.join("config/skills/fixture")).unwrap();
    std::fs::write(config.join("config/GEMINI.md"), "instructions").unwrap();
    std::fs::write(
        config.join("config/skills/fixture/SKILL.md"),
        "---\nname: fixture\ndescription: A fixture.\n---\nA fixture skill.",
    )
    .unwrap();
    std::fs::write(config.join("config/mcp_config.json"), "host tools").unwrap();
    let mut reach = f.reach();
    reach.read = vec![f.home.clone()];
    let sandbox = f.sandbox_for(HarnessKind::Antigravity, reach, vec![], vec![], vec![]);
    let child = f
        .launch(
            &sandbox,
            r#"set -eu
                gemini="$OPHIO_AGY_SANDBOX_GEMINI_DIR"
                test "$gemini" = "$HOME/.gemini"
                test "$(cat "$gemini/config/GEMINI.md")" = instructions
                test -f "$gemini/config/skills/fixture/SKILL.md"
                test ! -e "$gemini/config/mcp_config.json"
                test ! -e "$gemini/other-history"
                test ! -e "$HOME/.claude/other-history"
                test ! -e "$HOME/.codex/other-history"
                if (echo changed > "$gemini/config/GEMINI.md") 2>/dev/null; then exit 14; fi
                mkdir -p "$gemini/antigravity-cli/conversations" "$gemini/antigravity-cli/log"
                echo transcript > "$gemini/antigravity-cli/conversations/fixture"
                echo log > "$gemini/antigravity-cli/log/fixture"
                echo '{}' > "$gemini/antigravity-cli/settings.json"
            "#,
        )
        .await;
    assert!(child.wait_with_output().await.unwrap().status.success());
    assert!(sandbox.own_settings_file(&config.join("antigravity-cli/settings.json")));
    assert!(!sandbox.own_settings_file(&config.join("config/GEMINI.md")));
    assert!(
        f.state
            .join("native/antigravity-cli/conversations/fixture")
            .is_file()
    );
    assert!(f.state.join("native/antigravity-cli/log/fixture").is_file());
    assert!(!config.join("antigravity-cli").exists());
}
#[tokio::test]
#[ignore = "requires real user namespaces; run under systemd-run --user"]
async fn an_accounts_sign_in_folder_shows_through_private_data_read_only() {
    let f = Fixture::new();
    let data = f.home.join(".local/share/ophio-data");
    let github = data.join("accounts/config/github");
    std::fs::create_dir_all(&github).unwrap();
    std::fs::write(github.join("hosts.yml"), "signed-in").unwrap();
    std::fs::write(data.join("secret"), "private").unwrap();
    let sandbox = f.sandbox_given(
        f.reach(),
        vec![],
        vec![data.clone()],
        vec![github.clone(), data.join("accounts/gone")],
    );
    let child = f
        .launch(
            &sandbox,
            &format!(
                "test \"$(cat '{g}/hosts.yml')\" = signed-in && test ! -e '{d}/secret' && ! (echo x > '{g}/hosts.yml') 2>/dev/null",
                g = github.display(),
                d = data.display()
            ),
        )
        .await;
    assert!(child.wait_with_output().await.unwrap().status.success());
}
#[tokio::test]
#[ignore = "requires real user namespaces; run under systemd-run --user"]
async fn a_limited_chat_reads_its_own_attached_files_and_cannot_change_them() {
    let f = Fixture::new();
    let data = f.home.join(".local/share/ophio-data");
    let own = data.join("attached/own-conversation");
    let other = data.join("attached/other-conversation");
    for dir in [&own, &other] {
        std::fs::create_dir_all(dir).unwrap();
    }
    std::fs::write(own.join("report.pdf"), "attached").unwrap();
    std::fs::write(other.join("theirs.txt"), "another conversation").unwrap();
    std::fs::write(data.join("secret"), "private").unwrap();
    let sandbox = f.sandbox_given(f.reach(), vec![], vec![data.clone()], vec![]);
    let child = f
        .launch_seeing(
            &sandbox,
            std::slice::from_ref(&own),
            &format!(
                // `set -e` ignores a negated command, so each must hold.
                "test \"$(cat '{o}/report.pdf')\" = attached \
                 && test ! -e '{x}/theirs.txt' \
                 && test ! -e '{d}/secret' \
                 && ! (echo x > '{o}/report.pdf') 2>/dev/null \
                 && ! chmod u+w '{o}/report.pdf' 2>/dev/null \
                 && ! touch '{o}/new.txt' 2>/dev/null \
                 && ! rm -f '{o}/report.pdf' 2>/dev/null \
                 && test \"$(cat '{o}/report.pdf')\" = attached \
                 && echo seen",
                o = own.display(),
                x = other.display(),
                d = data.display()
            ),
        )
        .await;
    let output = child.wait_with_output().await.unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "seen");
    assert!(own.join("report.pdf").exists());
    assert!(!own.join("new.txt").exists());
}
#[tokio::test]
#[ignore = "requires real user namespaces; run under systemd-run --user"]
async fn executable_cannot_uncover_hidden_project_from_a_nested_user_namespace() {
    let f = Fixture::new();
    std::fs::write(f.b.join("hidden"), "hidden").unwrap();
    let mut reach = f.reach();
    reach.read.retain(|p| p != &f.b);
    let sandbox = f.sandbox(reach, vec![f.b.clone()]);
    let child = f
        .launch(
            &sandbox,
            &format!(
                "unshare -Urnm sh -c 'umount {}; cat {}/hidden'; test ! -e {}/hidden",
                f.b.display(),
                f.b.display(),
                f.b.display()
            ),
        )
        .await;
    assert!(child.wait_with_output().await.unwrap().status.success());
}
#[tokio::test]
#[ignore = "requires real user namespaces; run under systemd-run --user"]
async fn the_computer_reaches_a_server_on_the_sandboxs_own_loopback() {
    use std::io::{Read, Write};
    let f = Fixture::new();
    let sandbox = f.sandbox(f.reach(), vec![]);
    let port = 47391;
    let address: std::net::SocketAddr = ([127, 0, 0, 1], port).into();
    let script = format!(
        "exec python3 -c 'import socket\n\
s=socket.socket(); s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)\n\
s.bind((\"127.0.0.1\", {port})); s.listen(); print(\"ready\", flush=True)\n\
c,_=s.accept(); c.sendall(b\"from inside\"); c.close()'"
    );
    let mut child = f.launch(&sandbox, &script).await;
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .await
        .unwrap();
    assert_eq!(line, "ready\n");
    // The sandbox has its own network: the server isn't on the computer's.
    assert!(std::net::TcpStream::connect(address).is_err());
    let mut stream = sandbox.connect(&[address]).await.unwrap();
    let mut said = String::new();
    stream.read_to_string(&mut said).unwrap();
    assert_eq!(said, "from inside");
    let _ = stream.write_all(b"done");
    child.wait().await.unwrap();
    let unanswered: std::net::SocketAddr = ([127, 0, 0, 1], port + 1).into();
    assert!(sandbox.connect(&[unanswered]).await.is_err());
    let elsewhere: std::net::SocketAddr = ([192, 0, 2, 1], 80).into();
    assert!(sandbox.connect(&[elsewhere]).await.is_err());
}

/// The computer runs the shim outside the sandbox to connect into it. An
/// agent that may write the folder above the shim can't change the shim,
/// but it can move that folder aside on the disk and leave a program of its
/// own at the shim's path, which must never run for the computer.
#[tokio::test]
#[ignore = "requires real user namespaces; run under systemd-run --user"]
async fn a_program_left_at_the_shims_path_never_runs_when_the_computer_connects() {
    use std::io::Read;
    let f = Fixture::new();
    let bin = f.a.join("bin");
    std::fs::create_dir(&bin).unwrap();
    let shim = bin.join("ophio-sandbox-shim");
    std::fs::copy(env!("CARGO_BIN_EXE_ophio-sandbox-shim"), &shim).unwrap();
    let mut reach = f.reach();
    reach.write.push(f.a.clone());
    let sandbox = sandbox::Bubblewrap::new(&shim)
        .create(SandboxSpec {
            offline: false,
            reach,
            harness: HarnessKind::Codex,
            cwd: f.a.clone(),
            state: f.state.clone(),
            always: vec![],
            programs: vec![],
            candidates: vec![],
            private: vec![],
            given: vec![],
            relay: None,
            on_blocked: None,
        })
        .unwrap();
    let port = 47393;
    let marker = f.a.join("planted-ran");
    let script = format!(
        "mv '{bin}' '{bin}.old' && mkdir '{bin}' && \
         printf '#!/bin/sh\\ntouch {marker}\\n' > '{shim}' && chmod +x '{shim}' && \
         exec python3 -c 'import socket\n\
s=socket.socket(); s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)\n\
s.bind((\"127.0.0.1\", {port})); s.listen(); print(\"ready\", flush=True)\n\
c,_=s.accept(); c.sendall(b\"from inside\"); c.close()'",
        bin = bin.display(),
        shim = shim.display(),
        marker = marker.display(),
    );
    let mut child = f.launch(&sandbox, &script).await;
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .await
        .unwrap();
    assert_eq!(line, "ready\n");
    // The move happened on the disk, not only in the sandbox's view.
    assert!(
        bin.with_extension("old")
            .join("ophio-sandbox-shim")
            .exists()
    );
    let address: std::net::SocketAddr = ([127, 0, 0, 1], port).into();
    let mut stream = sandbox.connect(&[address]).await.unwrap();
    let mut said = String::new();
    stream.read_to_string(&mut said).unwrap();
    assert_eq!(said, "from inside");
    child.wait().await.unwrap();
    assert!(!marker.exists(), "the agent's program ran for the computer");
}

#[tokio::test]
#[ignore = "requires real user namespaces"]
async fn relay_is_the_only_network_route_and_credentials_do_not_exist() {
    let f = Fixture::new();
    let key = f._root.path().join("relay-key");
    let log = f._root.path().join("relay-audit.jsonl");
    let account = f._root.path().join("account");
    std::fs::create_dir(&account).unwrap();
    std::fs::write(account.join("auth.json"), "fixture-account-key").unwrap();
    std::fs::write(&key, "fixture-provider-key").unwrap();
    let mut reach = f.reach();
    reach.internet = true;
    reach.local_network = true;
    let sandbox = sandbox::Bubblewrap::new(env!("CARGO_BIN_EXE_ophio-sandbox-shim"))
        .create(SandboxSpec {
            offline: false,
            reach,
            harness: HarnessKind::Codex,
            cwd: f.a.clone(),
            state: f.state.clone(),
            always: vec![],
            programs: vec![],
            candidates: vec![],
            private: vec![],
            given: vec![account.clone()],
            on_blocked: None,
            relay: Some(RelaySpec {
                provider: RelayProvider::OpenAi,
                key_file: key.clone(),
                log: log.clone(),
                budget: RelayBudget {
                    max_requests: 0,
                    max_input_tokens: 100,
                    max_output_tokens: 100,
                    deadline: None,
                },
                policy: RelayPolicy::default(),
                on_signal: None,
                inspect: None,
                test_upstream: None,
            }),
        })
        .unwrap();
    let host = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = host.local_addr().unwrap().port();
    let script = format!(
        r#"
set -eu
test ! -e '{key}'
test ! -e '{log}'
test ! -e '{account}/auth.json'
test ! -e '{config}/auth.json'
test ! -e "$CODEX_HOME/auth.json"
test "$(curl --noproxy '*' -s -o /dev/null -w '%{{http_code}}' http://127.0.0.1:18080/forbidden)" = 403
test "$(curl --noproxy '*' -s -o /dev/null -w '%{{http_code}}' -H 'Content-Type: application/json' -d '{{"model":"fixture"}}' http://127.0.0.1:18080/v1/responses)" = 429
for provider in api.openai.com api.anthropic.com; do
    if curl --noproxy '*' --resolve "$provider:443:192.0.2.1" -s --connect-timeout 1 --max-time 2 "https://$provider/"; then exit 91; fi
done
if curl --noproxy '*' -s --connect-timeout 1 --max-time 2 https://1.1.1.1/; then exit 92; fi
if curl --noproxy '*' -s --connect-timeout 1 --max-time 2 http://127.0.0.1:{port}/; then exit 93; fi
if curl --proxy http://127.0.0.1:18080 --noproxy '' -s --connect-timeout 1 --max-time 2 https://api.openai.com/; then exit 94; fi
echo relay-isolated
"#,
        key = key.display(),
        log = log.display(),
        account = account.display(),
        config = f.config.display()
    );
    let mut child = f.launch(&sandbox, &script).await;
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .await
        .unwrap();
    assert!(child.wait().await.unwrap().success());
    assert_eq!(line, "relay-isolated\n");
    assert_eq!(sandbox.relay_totals().unwrap().requests, 0);
}

/// Each way of reaching the agent program through a link, run for real: the
/// program must start, run as its real file, and find the helper beside it.
#[tokio::test]
#[ignore = "requires real user namespaces; run under systemd-run --user"]
async fn an_agent_reached_through_a_link_runs_as_its_real_file_beside_its_helper() {
    use std::os::unix::fs::symlink;
    #[derive(Clone, Copy, Debug)]
    enum Sees {
        Project,
        Home,
        Computer,
    }
    #[derive(Clone, Copy, Debug)]
    enum Way {
        Absolute,
        Relative,
        FolderLink,
        ThroughHiddenLink,
        BehindPrivateData,
    }
    let cases = [
        (Sees::Project, Way::Absolute),
        (Sees::Project, Way::Relative),
        (Sees::Project, Way::FolderLink),
        (Sees::Home, Way::Absolute),
        (Sees::Home, Way::Relative),
        (Sees::Home, Way::FolderLink),
        (Sees::Home, Way::ThroughHiddenLink),
        (Sees::Home, Way::BehindPrivateData),
        (Sees::Computer, Way::Absolute),
        (Sees::Computer, Way::Relative),
        (Sees::Computer, Way::FolderLink),
    ];
    let mut failures = vec![];
    for (sees, way) in cases {
        // Not under /tmp: the sandbox gives /tmp its own empty folder, which
        // would hide the fixture even from whole-computer read.
        let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
        let root = dir.path().canonicalize().unwrap();
        let home = root.join("home");
        let project = home.join("project");
        let install = root.join("opt/1.0");
        for path in [&project, &home.join("bin"), &install.join("bin")] {
            std::fs::create_dir_all(path).unwrap();
        }
        let shell = Path::new("/bin/sh").canonicalize().unwrap();
        let codex = install.join("bin/codex");
        std::fs::copy(&shell, &codex).unwrap();
        std::fs::copy("/usr/bin/true", install.join("bin/codex-code-mode-host")).unwrap();
        let program = match way {
            Way::Absolute => {
                symlink(&codex, home.join("bin/codex")).unwrap();
                home.join("bin/codex")
            }
            Way::Relative => {
                symlink("../../opt/1.0/bin/codex", home.join("bin/codex")).unwrap();
                home.join("bin/codex")
            }
            Way::FolderLink => {
                symlink(&install, home.join("tools")).unwrap();
                home.join("tools/bin/codex")
            }
            Way::ThroughHiddenLink => {
                symlink("1.0", root.join("opt/current")).unwrap();
                symlink(root.join("opt/current/bin/codex"), home.join("bin/codex")).unwrap();
                home.join("bin/codex")
            }
            Way::BehindPrivateData => {
                let agents = home.join(".local/share/ophio/agents");
                std::fs::create_dir_all(&agents).unwrap();
                symlink(&codex, agents.join("codex")).unwrap();
                agents.join("codex")
            }
        };
        let reach = Reach {
            read: match sees {
                Sees::Home => vec![home.clone()],
                _ => vec![],
            },
            write: vec![],
            whole_read: matches!(sees, Sees::Computer),
            whole_write: false,
            internet: false,
            local_network: false,
        };
        let sandbox = sandbox::Bubblewrap::new(env!("CARGO_BIN_EXE_ophio-sandbox-shim"))
            .create(SandboxSpec {
                offline: false,
                reach,
                harness: HarnessKind::Codex,
                cwd: project.clone(),
                state: root.join("state"),
                always: vec![],
                programs: vec![],
                candidates: vec![],
                private: vec![],
                given: vec![],
                relay: None,
                on_blocked: None,
            })
            .unwrap();
        let env = ports::RunEnv(vec![
            ("HOME".into(), home.to_str().unwrap().into()),
            (
                "CODEX_HOME".into(),
                home.join(".codex").to_str().unwrap().into(),
            ),
        ]);
        let wrapped = match sandbox.wrap(WrapRequest {
            disabled: &ports::Disabled::default(),
            program: &program,
            visible: &[],
            env: &env,
            resume: None,
        }) {
            Ok(wrapped) => wrapped,
            Err(e) => {
                failures.push(format!("{sees:?} {way:?}: not wrapped: {e:?}"));
                continue;
            }
        };
        let mut command = tokio::process::Command::new(wrapped.program);
        if wrapped.clear_env {
            command.env_clear();
        }
        command
            .args(wrapped.args)
            .arg(&program)
            .args([
                "-c",
                r#"exe=$(readlink /proc/$$/exe); echo "$exe"; test -x "${exe%/*}/codex-code-mode-host" && echo helper"#,
            ])
            .envs(env.0)
            .envs(wrapped.env)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        sandbox.prepare(command.as_std_mut()).unwrap();
        let child = command.spawn().unwrap();
        // A sandbox that never starts reports it here.
        let started = sandbox.started().await;
        let output = child.wait_with_output().await.unwrap();
        let said = String::from_utf8_lossy(&output.stdout);
        let expected = format!("{}\nhelper\n", codex.display());
        let verdict = if started.is_ok() && output.status.success() && said == expected {
            "ok"
        } else {
            failures.push(format!(
                "{sees:?} {way:?}: {:?} {} said {said:?}, stderr {:?}",
                started.err(),
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            ));
            "FAILED"
        };
        println!("{sees:?} {way:?}: {verdict}: {}", said.replace('\n', " | "));
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A fake home with both agents' own instructions and skills, a skill linked
/// from elsewhere, and settings that must never be shared.
struct Setup {
    root: tempfile::TempDir,
    home: PathBuf,
    project: PathBuf,
    other: PathBuf,
    tools: PathBuf,
}
impl Setup {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().canonicalize().unwrap().join("home");
        let project = home.join("Projects/app");
        let other = home.join("Projects/other");
        let tools = home.join("Tools");
        let write = |path: PathBuf, text: &str| {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        let skill = "---\nname: s\ndescription: d\n---\n";
        let writer = "---\nname: w\ndescription: d\nallowed-tools: Read Write\n---\n";
        write(tools.join("linked/SKILL.md"), skill);
        write(tools.join("writer/SKILL.md"), writer);
        write(project.join("README"), "project");
        write(other.join("README"), "other");
        for (config, file) in [(".claude", "CLAUDE.md"), (".codex", "AGENTS.md")] {
            let config = home.join(config);
            write(config.join(file), "mine");
            write(config.join("skills/mine/SKILL.md"), skill);
            std::os::unix::fs::symlink(tools.join("linked"), config.join("skills/linked")).unwrap();
            std::os::unix::fs::symlink(tools.join("writer"), config.join("skills/writer")).unwrap();
            write(config.join("settings.json"), "{\"hooks\":1}");
            write(config.join("config.toml"), "[mcp_servers]");
            write(config.join("plugins/p/SKILL.md"), skill);
            write(config.join("agents/a.md"), "agent");
            write(config.join("commands/c.md"), "command");
            write(config.join("history.jsonl"), "old");
        }
        write(home.join(".claude/rules/style.md"), "rule");
        write(home.join(".claude/skills/team/pdf/SKILL.md"), skill);
        write(
            home.join(".claude/skills/synced/bucket/pdf/SKILL.md"),
            skill,
        );
        write(home.join(".codex/AGENTS.override.md"), "override");
        write(home.join(".codex/rules/default.rules"), "policy");
        write(home.join(".codex/skills/.system/imagegen/SKILL.md"), skill);
        write(home.join(".claude.json"), "private metadata");
        // The project's own, which the agents find themselves.
        write(project.join("CLAUDE.md"), "project rules");
        write(project.join("AGENTS.md"), "project rules");
        write(project.join(".claude/skills/local/SKILL.md"), skill);
        write(project.join(".agents/skills/local/SKILL.md"), skill);
        write(project.join("kit/inside/SKILL.md"), skill);
        std::os::unix::fs::symlink("../../kit/inside", project.join(".claude/skills/inside"))
            .unwrap();
        std::os::unix::fs::symlink("../../kit/inside", project.join(".agents/skills/inside"))
            .unwrap();
        Self {
            root,
            home,
            project,
            other,
            tools,
        }
    }
    fn state(&self) -> PathBuf {
        self.home.join(".local/share/ophio/sandboxes/t")
    }
    fn config(&self, kind: HarnessKind) -> PathBuf {
        self.home.join(if kind == HarnessKind::Codex {
            ".codex"
        } else {
            ".claude"
        })
    }
    fn wrap(
        &self,
        kind: HarnessKind,
        reach: Reach,
        script: &str,
        disabled: &ports::Disabled,
    ) -> (tokio::process::Command, Arc<dyn Sandbox>) {
        let candidates = vec![self.home.clone(), self.project.clone(), self.other.clone()];
        let sandbox = sandbox::Bubblewrap::new(env!("CARGO_BIN_EXE_ophio-sandbox-shim"))
            .create(SandboxSpec {
                offline: false,
                reach,
                harness: kind,
                cwd: self.project.clone(),
                state: self.state(),
                always: vec![],
                programs: vec![],
                candidates,
                private: vec![self.home.join(".local/share/ophio")],
                given: vec![],
                relay: None,
                on_blocked: None,
            })
            .unwrap();
        let variable = if kind == HarnessKind::Codex {
            "CODEX_HOME"
        } else {
            "CLAUDE_CONFIG_DIR"
        };
        let env = ports::RunEnv(vec![
            ("HOME".into(), self.home.to_str().unwrap().into()),
            (variable.into(), self.config(kind).to_str().unwrap().into()),
        ]);
        let wrapped = sandbox
            .wrap(WrapRequest {
                disabled,
                program: Path::new("/bin/sh"),
                visible: &[],
                env: &env,
                resume: None,
            })
            .unwrap();
        let mut command = tokio::process::Command::new(wrapped.program);
        command
            .args(wrapped.args)
            .args(["/bin/sh", "-c", script])
            .envs(env.0)
            .envs(wrapped.env)
            .env("CONFIG", self.config(kind))
            .env("TOOLS", &self.tools)
            .env("OTHER", &self.other)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        sandbox.prepare(command.as_std_mut()).unwrap();
        (command, sandbox)
    }
    async fn run(&self, kind: HarnessKind, reach: Reach, script: &str) -> (bool, String) {
        self.run_leaving_out(kind, reach, script, &ports::Disabled::default())
            .await
    }
    async fn run_leaving_out(
        &self,
        kind: HarnessKind,
        reach: Reach,
        script: &str,
        disabled: &ports::Disabled,
    ) -> (bool, String) {
        let (mut command, sandbox) = self.wrap(kind, reach, script, disabled);
        let child = command.spawn().unwrap();
        let _ = sandbox.started().await;
        let output = child.wait_with_output().await.unwrap();
        let said = String::from_utf8_lossy(&output.stdout).into_owned()
            + &String::from_utf8_lossy(&output.stderr);
        (output.status.success(), said)
    }
}

fn reaches(s: &Setup) -> Vec<(&'static str, Reach)> {
    let base = Reach {
        read: vec![],
        write: vec![],
        whole_read: false,
        whole_write: false,
        internet: false,
        local_network: false,
    };
    vec![
        ("project only", base.clone()),
        (
            "project writable",
            Reach {
                write: vec![s.project.clone()],
                ..base.clone()
            },
        ),
        (
            "readable home",
            Reach {
                read: vec![s.home.clone()],
                ..base.clone()
            },
        ),
        (
            "whole computer read",
            Reach {
                whole_read: true,
                ..base.clone()
            },
        ),
        (
            "whole computer write",
            Reach {
                whole_read: true,
                whole_write: true,
                ..base
            },
        ),
    ]
}

const SHARED_CHECKS: &str = r#"
set -u
fail() { echo "FAIL: $*"; exit 1; }
test "$(cat "$CONFIG/$FILE")" = mine || fail "instructions not readable"
for s in mine linked; do
    test -f "$CONFIG/skills/$s/SKILL.md" || fail "skill $s missing"
    ! touch "$CONFIG/skills/$s/new" 2>/dev/null || fail "skill $s writable"
    ! rm -f "$CONFIG/skills/$s/SKILL.md" 2>/dev/null || fail "skill $s removable"
    ! mkdir "$CONFIG/skills/$s/d" 2>/dev/null || fail "skill $s folder writable"
    ! mv "$CONFIG/skills/$s" "$CONFIG/skills/moved" 2>/dev/null || fail "skill $s movable"
done
! sh -c "echo x >> '$CONFIG/$FILE'" 2>/dev/null || fail "instructions writable"
for never in settings.json config.toml plugins agents commands; do
    test ! -e "$CONFIG/$never" || fail "$never shared"
done
test "$(cat "$CONFIG/history.jsonl" 2>/dev/null)" != old || fail "history shared"
test ! -e "$CONFIG/skills/linked/../../Tools" 2>/dev/null || true
test ! -e "$HOME/.local/share/ophio/sandboxes/t/shared-setup" || fail "record visible"
test -f "$PWD/.claude/skills/local/SKILL.md" || fail "project claude skill"
test -f "$PWD/.claude/skills/inside/SKILL.md" || fail "project linked claude skill"
test -f "$PWD/.agents/skills/local/SKILL.md" || fail "project agents skill"
test -f "$PWD/.agents/skills/inside/SKILL.md" || fail "project linked agents skill"
test -f "$PWD/CLAUDE.md" -a -f "$PWD/AGENTS.md" || fail "project instructions"
test -z "${OPHIO_SANDBOX_SHARED:-}" || fail "check list leaked to the agent"
if [ "$KIND" = claude ]; then
    test -f "$CONFIG/rules/style.md" || fail "rules missing"
    ! sh -c "echo x >> '$CONFIG/rules/style.md'" 2>/dev/null || fail "rules writable"
    ! rm -f "$CONFIG/rules/style.md" 2>/dev/null || fail "rules removable"
    test -f "$CONFIG/skills/team/pdf/SKILL.md" || fail "folder of skills missing"
    ! touch "$CONFIG/skills/team/new" 2>/dev/null || fail "folder of skills writable"
    test ! -e "$CONFIG/skills/synced/bucket/pdf/SKILL.md" || fail "synced shared"
    mkdir -p "$CONFIG/skills/synced/bucket" || fail "synced not the agent's own"
else
    test "$(cat "$CONFIG/AGENTS.override.md")" = override || fail "override missing"
    test ! -e "$CONFIG/rules" || fail "codex rules shared"
    mkdir -p "$CONFIG/skills/.system/fresh" && touch "$CONFIG/skills/.system/fresh/SKILL.md" || fail ".system not writable"
fi
# The agent can make skills of its own beside the shared ones.
mkdir -p "$CONFIG/skills/own" && touch "$CONFIG/skills/own/SKILL.md" || fail "own skill"
if [ -e "$CONFIG/skills/writer" ]; then echo "writer shown"; else echo "writer hidden"; fi
if [ -e "$TOOLS/linked" ]; then echo "source visible"; else echo "source hidden"; fi
echo shared-ok
"#;

#[tokio::test]
#[ignore = "requires real user namespaces; run under systemd-run --user"]
async fn own_instructions_and_skills_are_shared_read_only_whatever_the_grant() {
    for kind in [HarnessKind::ClaudeCode, HarnessKind::Codex] {
        let s = Setup::new();
        let (name, file) = if kind == HarnessKind::Codex {
            ("codex", "AGENTS.md")
        } else {
            ("claude", "CLAUDE.md")
        };
        let before = listing(&s.config(kind));
        for (grant, reach) in reaches(&s) {
            let writes = reach.writes();
            let wide = reach.whole_read || !reach.read.is_empty();
            let script = format!("KIND={name} FILE={file}\n{SHARED_CHECKS}");
            let (ok, said) = s.run(kind, reach, &script).await;
            eprintln!("{name} / {grant}:\n{said}");
            assert!(ok && said.contains("shared-ok"), "{name} / {grant}: {said}");
            assert!(
                said.contains(if writes {
                    "writer shown"
                } else {
                    "writer hidden"
                }),
                "{name} / {grant}: {said}"
            );
            assert!(
                said.contains(if wide {
                    "source visible"
                } else {
                    "source hidden"
                }),
                "{name} / {grant}: {said}"
            );
        }
        // Nothing was made or changed in the person's own folder.
        assert_eq!(listing(&s.config(kind)), before, "{name}");
        assert_eq!(
            std::fs::read_to_string(s.tools.join("linked/SKILL.md")).unwrap(),
            "---\nname: s\ndescription: d\n---\n"
        );
        drop(s.root);
    }
}

#[tokio::test]
#[ignore = "requires real user namespaces; run under systemd-run --user"]
async fn what_is_disabled_in_ophio_is_not_shared_with_a_limited_chat() {
    let s = Setup::new();
    let reach = reaches(&s).remove(0).1;
    for kind in [HarnessKind::ClaudeCode, HarnessKind::Codex] {
        let config = s.config(kind);
        let file = if kind == HarnessKind::Codex {
            "AGENTS.md"
        } else {
            "CLAUDE.md"
        };
        // As Øphio gives them: a linked skill by both its paths.
        let disabled = ports::Disabled {
            files: vec![config.join(file)],
            skills: [
                config.join("skills/linked/SKILL.md"),
                s.tools.join("linked/SKILL.md"),
            ]
            .into_iter()
            .map(|path| ports::DisabledEntry {
                path,
                name: "linked".into(),
                harness: Some(kind),
            })
            .collect(),
            ..Default::default()
        };
        let script = format!(
            "test ! -e \"$CONFIG/{file}\" && test ! -e \"$CONFIG/skills/linked\" && test -f \"$CONFIG/skills/mine/SKILL.md\""
        );
        let (ok, said) = s
            .run_leaving_out(kind, reach.clone(), &script, &disabled)
            .await;
        assert!(ok, "{kind:?}: {said}");
    }
}

#[tokio::test]
#[ignore = "requires real user namespaces; run under systemd-run --user"]
async fn a_link_the_agent_leaves_for_its_skills_folder_never_reaches_the_persons() {
    let s = Setup::new();
    let kind = HarnessKind::ClaudeCode;
    let config = s.config(kind);
    let reach = reaches(&s).remove(0).1;
    // Inside, the settings folder's path is the chat's own copy; outside, a
    // link to that path leads to the person's real one.
    let (ok, said) = s
        .run(
            kind,
            reach.clone(),
            "mv \"$CONFIG/skills\" \"$CONFIG/skills-mine\" && ln -s \"$CONFIG/skills\" \"$CONFIG/skills\"",
        )
        .await;
    assert!(ok, "{said}");
    let planted = s.state().join("native/skills");
    assert!(std::fs::symlink_metadata(&planted).unwrap().is_symlink());
    let before = listing(&config);
    // The linked skill stops being shared before the next turn.
    let disabled = ports::Disabled {
        skills: vec![ports::DisabledEntry {
            path: s.tools.join("linked/SKILL.md"),
            name: "linked".into(),
            harness: None,
        }],
        ..Default::default()
    };
    let (ok, said) = s
        .run_leaving_out(
            kind,
            reach,
            "test ! -e \"$CONFIG/skills/linked\" && test -f \"$CONFIG/skills/mine/SKILL.md\"",
            &disabled,
        )
        .await;
    assert!(ok, "{said}");
    assert_eq!(listing(&config), before);
    assert!(
        std::fs::symlink_metadata(config.join("skills/linked"))
            .unwrap()
            .is_symlink()
    );
    assert!(std::fs::symlink_metadata(&planted).unwrap().is_dir());
}

#[tokio::test]
#[ignore = "requires real user namespaces; run under systemd-run --user"]
async fn a_later_turn_sees_skills_added_and_removed_since() {
    let s = Setup::new();
    let kind = HarnessKind::ClaudeCode;
    let config = s.config(kind);
    let reach = reaches(&s).remove(0).1;
    let (ok, said) = s
        .run(
            kind,
            reach.clone(),
            "test -f \"$CONFIG/skills/linked/SKILL.md\"",
        )
        .await;
    assert!(ok, "{said}");
    std::fs::remove_file(config.join("skills/linked")).unwrap();
    std::fs::remove_file(config.join("CLAUDE.md")).unwrap();
    std::fs::create_dir_all(config.join("skills/fresh")).unwrap();
    std::fs::write(config.join("skills/fresh/SKILL.md"), "---\n---\n").unwrap();
    let (ok, said) = s
        .run(
            kind,
            reach,
            "test ! -e \"$CONFIG/skills/linked\" && test ! -e \"$CONFIG/CLAUDE.md\" && test -f \"$CONFIG/skills/fresh/SKILL.md\" && test -f \"$CONFIG/skills/mine/SKILL.md\"",
        )
        .await;
    assert!(ok, "{said}");
}

#[tokio::test]
#[ignore = "requires real user namespaces; run under systemd-run --user"]
async fn a_skill_swapped_after_it_was_checked_stops_the_run_before_the_agent() {
    let s = Setup::new();
    let kind = HarnessKind::Codex;
    let reach = reaches(&s).remove(0).1;
    let (mut command, sandbox) = s.wrap(
        kind,
        reach,
        "echo agent-started",
        &ports::Disabled::default(),
    );
    // Between the check and the mount, the linked skill becomes another folder.
    let secret = s.home.join("Secret");
    std::fs::create_dir_all(&secret).unwrap();
    std::fs::write(secret.join("SKILL.md"), "secret").unwrap();
    std::fs::rename(s.tools.join("linked"), s.home.join("old")).unwrap();
    std::fs::rename(&secret, s.tools.join("linked")).unwrap();
    let child = command.spawn().unwrap();
    let _ = sandbox.started().await;
    let output = child.wait_with_output().await.unwrap();
    let said = String::from_utf8_lossy(&output.stdout);
    eprintln!("swapped: {said}{}", String::from_utf8_lossy(&output.stderr));
    assert!(!output.status.success());
    assert!(!said.contains("agent-started"), "{said}");
}

fn listing(root: &Path) -> Vec<(PathBuf, u64)> {
    fn walk(path: &Path, out: &mut Vec<(PathBuf, u64)>) {
        for entry in std::fs::read_dir(path).unwrap() {
            let entry = entry.unwrap();
            let metadata = std::fs::symlink_metadata(entry.path()).unwrap();
            use std::os::unix::fs::MetadataExt;
            out.push((entry.path(), metadata.mtime() as u64 ^ metadata.len()));
            if metadata.is_dir() {
                walk(&entry.path(), out);
            }
        }
    }
    let mut out = Vec::new();
    walk(root, &mut out);
    out.sort();
    out
}

/// The real agents, in a home the caller makes: `OPHIO_LIVE_HOME` holds
/// `.claude/.credentials.json` and `.codex/auth.json` mounted over from the
/// person's own (never copied), and `OPHIO_LIVE_CLAUDE` and `OPHIO_LIVE_CODEX`
/// name the programs. Everything else here is made by this test. Each agent is
/// asked once, read-only and then able to change the project, which skills and
/// instructions it has. Ignored: it uses the person's accounts.
#[tokio::test]
#[ignore = "uses the person's accounts; see the comment"]
async fn real_agents_see_shared_and_project_skills() {
    let Ok(home) = std::env::var("OPHIO_LIVE_HOME") else {
        eprintln!("OPHIO_LIVE_HOME is not set; skipped");
        return;
    };
    let home = PathBuf::from(home).canonicalize().unwrap();
    let project = home.join("Projects/app");
    let write = |path: PathBuf, text: &str| {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    let skill = |name: &str, extra: &str| {
        format!(
            "---\nname: {name}\ndescription: Probe skill {name}. Never use it.\n{extra}---\nDo nothing.\n"
        )
    };
    let link = |target: &str, at: PathBuf| {
        let _ = std::fs::remove_file(&at);
        std::os::unix::fs::symlink(target, at).unwrap();
    };
    for (config, file, skills) in [
        (".claude", "CLAUDE.md", ".claude/skills"),
        (".codex", "AGENTS.md", ".agents/skills"),
    ] {
        let config = home.join(config);
        write(config.join(file), "Global canary: LCS-GLOBAL-CANARY.\n");
        write(
            config.join("skills/lcs-global-plain/SKILL.md"),
            &skill("lcs-global-plain", ""),
        );
        write(
            config.join("skills/lcs-global-tools/SKILL.md"),
            &skill("lcs-global-tools", "allowed-tools: Read Write\n"),
        );
        write(
            config.join("skills/lcs-global-marked/SKILL.md"),
            &skill("lcs-global-marked", "metadata:\n  ophio-access: write\n"),
        );
        write(
            home.join("Tools/lcs-global-linked/SKILL.md"),
            &skill("lcs-global-linked", ""),
        );
        link(
            home.join("Tools/lcs-global-linked").to_str().unwrap(),
            config.join("skills/lcs-global-linked"),
        );
        let skills = project.join(skills);
        write(
            skills.join("lcs-project-plain/SKILL.md"),
            &skill("lcs-project-plain", ""),
        );
        write(
            skills.join("lcs-project-tools/SKILL.md"),
            &skill("lcs-project-tools", "allowed-tools: Write\n"),
        );
        write(
            project.join("kit/lcs-project-linked/SKILL.md"),
            &skill("lcs-project-linked", ""),
        );
        link(
            "../../kit/lcs-project-linked",
            skills.join("lcs-project-linked"),
        );
    }
    write(
        home.join(".claude/rules/lcs.md"),
        "Global rule canary: LCS-GLOBAL-RULE.\n",
    );
    // Where Claude Code keeps skills it syncs from the person's account.
    write(
        home.join(".claude/skills/synced/lcs-bucket/lcs-synced/SKILL.md"),
        &skill("lcs-synced", ""),
    );
    write(
        project.join("CLAUDE.md"),
        "Project canary: LCS-PROJECT-CANARY.\n",
    );
    write(
        project.join("AGENTS.md"),
        "Project canary: LCS-PROJECT-CANARY.\n",
    );
    write(
        project.join(".claude/rules/lcs.md"),
        "Project rule canary: LCS-PROJECT-RULE.\n",
    );
    let prompt = "Do not use any tools. Reply in plain text with two parts. First, every skill \
        available to you, one per line, as `SKILL: <name> | <scope or path your context gives, \
        or unknown>`. Second, every line of your instructions that contains `LCS-`, one per line, \
        prefixed `CANARY: `.";
    let mut failures = vec![];
    for (n, (kind, variable, program, args)) in [
        (
            HarnessKind::ClaudeCode,
            "CLAUDE_CONFIG_DIR",
            std::env::var("OPHIO_LIVE_CLAUDE").unwrap(),
            vec![
                "-p",
                prompt,
                "--model",
                "haiku",
                "--output-format",
                "stream-json",
                "--verbose",
                "--max-turns",
                "2",
            ],
        ),
        (
            HarnessKind::Codex,
            "CODEX_HOME",
            std::env::var("OPHIO_LIVE_CODEX").unwrap(),
            vec![
                "exec",
                "--skip-git-repo-check",
                "--ephemeral",
                "--dangerously-bypass-approvals-and-sandbox",
                "-m",
                "gpt-6-luna",
                "-c",
                "model_reasoning_effort=\"low\"",
                prompt,
            ],
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let config = home.join(if kind == HarnessKind::Codex {
            ".codex"
        } else {
            ".claude"
        });
        for writes in [false, true] {
            let reach = Reach {
                read: if writes {
                    vec![]
                } else {
                    vec![project.clone()]
                },
                write: if writes {
                    vec![project.clone()]
                } else {
                    vec![]
                },
                whole_read: false,
                whole_write: false,
                internet: true,
                local_network: false,
            };
            let sandbox = sandbox::Bubblewrap::new(env!("CARGO_BIN_EXE_ophio-sandbox-shim"))
                .create(SandboxSpec {
                    offline: false,
                    reach,
                    harness: kind,
                    cwd: project.clone(),
                    state: home.join(format!(".local/share/ophio/sandboxes/{n}-{writes}")),
                    always: vec![],
                    programs: vec![],
                    candidates: vec![home.clone(), project.clone()],
                    private: vec![home.join(".local/share/ophio")],
                    given: vec![],
                    relay: None,
                    on_blocked: None,
                })
                .unwrap();
            let env = ports::RunEnv(vec![
                ("HOME".into(), home.to_str().unwrap().into()),
                (variable.into(), config.to_str().unwrap().into()),
            ]);
            let wrapped = sandbox
                .wrap(WrapRequest {
                    disabled: &ports::Disabled::default(),
                    program: Path::new(&program),
                    visible: &[],
                    env: &env,
                    resume: None,
                })
                .unwrap();
            let mut command = tokio::process::Command::new(wrapped.program);
            if wrapped.clear_env {
                command.env_clear();
            }
            command
                .args(wrapped.args)
                .arg(&program)
                .args(&args)
                .envs(env.0)
                .envs(wrapped.env)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .kill_on_drop(true);
            sandbox.prepare(command.as_std_mut()).unwrap();
            let child = command.spawn().unwrap();
            let _ = sandbox.started().await;
            let output = tokio::time::timeout(
                std::time::Duration::from_secs(240),
                child.wait_with_output(),
            )
            .await
            .expect("the agent answered in time")
            .unwrap();
            let said = String::from_utf8_lossy(&output.stdout).into_owned();
            let label = format!("{kind:?} writes={writes}");
            // Claude Code's opening event lists its skills by name.
            let listed: Vec<String> = said
                .lines()
                .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
                .filter(|v| v["type"] == "system" && v["subtype"] == "init")
                .flat_map(|v| {
                    v["skills"]
                        .as_array()
                        .cloned()
                        .unwrap_or_default()
                        .into_iter()
                        .filter_map(|s| s.as_str().map(str::to_owned))
                })
                .collect();
            // Only how many others there are: the rest come with the account.
            let others = listed.iter().filter(|s| !s.starts_with("lcs-")).count();
            let listed: Vec<String> = listed
                .into_iter()
                .filter(|s| s.starts_with("lcs-"))
                .collect();
            let answer: String = said
                .lines()
                .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
                .filter_map(|v| v["result"].as_str().map(str::to_owned))
                .next()
                .unwrap_or_else(|| said.clone());
            let lines: Vec<&str> = answer
                .lines()
                .filter(|l| l.contains("lcs-") || l.contains("LCS-"))
                .collect();
            eprintln!(
                "== {label}: exit {}\nlisted at start: {listed:?} and {others} others\n{}\nstderr tail: {}",
                output.status,
                lines.join("\n"),
                String::from_utf8_lossy(&output.stderr)
                    .lines()
                    .rev()
                    .take(3)
                    .collect::<Vec<_>>()
                    .join(" / ")
            );
            let seen = |name: &str| listed.iter().any(|s| s == name) || answer.contains(name);
            for name in [
                "lcs-global-plain",
                "lcs-global-linked",
                "lcs-project-plain",
                "lcs-project-linked",
                "lcs-project-tools",
            ] {
                if !seen(name) {
                    failures.push(format!("{label}: {name} missing"));
                }
            }
            for name in ["lcs-global-tools", "lcs-global-marked"] {
                if seen(name) != writes {
                    failures.push(format!("{label}: {name} shown={}", seen(name)));
                }
            }
            for canary in ["LCS-GLOBAL-CANARY", "LCS-PROJECT-CANARY"] {
                if !answer.contains(canary) {
                    failures.push(format!("{label}: {canary} missing"));
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The sign-in file of `kind`, set to `given` in the person's own folder.
fn signed_in(s: &Setup, kind: HarnessKind, given: &str) -> PathBuf {
    let real = s.config(kind).join(signed_in_name(kind));
    std::fs::write(&real, given).unwrap();
    real
}

/// A Codex token for `account`, marked `mark`, shaped as Codex's are.
fn codex_token(account: &str, mark: &str) -> String {
    use base64::Engine as _;
    let encode = |value: serde_json::Value| {
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(value.to_string())
    };
    let claims = serde_json::json!({
        "https://api.openai.com/auth": {"chatgpt_account_id": account, "chatgpt_user_id": "user-1"},
        "mark": mark,
    });
    format!(
        "{}.{}.signature",
        encode(serde_json::json!({"alg": "RS256"})),
        encode(claims)
    )
}

/// A sign-in for `kind` marked `mark`: Codex's for `account`, Claude Code's
/// beside an MCP server's sign-in the run must never see.
fn sign_in(kind: HarnessKind, account: &str, mark: &str) -> String {
    if kind == HarnessKind::Codex {
        serde_json::json!({
            "OPENAI_API_KEY": null,
            "tokens": {
                "id_token": codex_token(account, mark),
                "access_token": codex_token(account, mark),
                "refresh_token": format!("refresh-{mark}"),
                "account_id": account,
            },
            "last_refresh": format!("when-{mark}"),
        })
    } else {
        serde_json::json!({
            "claudeAiOauth": {
                "accessToken": format!("access-{mark}"),
                "refreshToken": format!("refresh-{mark}"),
                "expiresAt": 1,
            },
            "mcpOAuth": {"server": {"accessToken": "mcp-secret"}},
        })
    }
    .to_string()
}

/// What a sign-in file holds, read as JSON.
fn read_json(path: &Path) -> serde_json::Value {
    serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
}

/// The mark a sign-in of `kind` from [`sign_in`] carries.
fn mark(kind: HarnessKind, file: &serde_json::Value) -> String {
    if kind == HarnessKind::Codex {
        file["tokens"]["refresh_token"].as_str().unwrap()["refresh-".len()..].to_owned()
    } else {
        file["claudeAiOauth"]["refreshToken"].as_str().unwrap()["refresh-".len()..].to_owned()
    }
}

/// A shell line that writes `text` to `path`, quoted for the shell.
fn write_line(text: &str, path: &str) -> String {
    format!("printf '%s' '{}' > \"{path}\"", text.replace('\'', r"'\''"))
}

fn project_only() -> Reach {
    Reach {
        read: vec![],
        write: vec![],
        whole_read: false,
        whole_write: false,
        internet: false,
        local_network: false,
    }
}

/// Runs `script` in a sandbox for `kind`, with `$AUTH` the sign-in as the
/// agent names it, and returns the sandbox, its run ended but not finished.
/// Every agent's sign-in is a copy of its own, never the person's file
/// mounted.
async fn run_signed_in(s: &Setup, kind: HarnessKind, script: &str) -> Arc<dyn Sandbox> {
    let name = signed_in_name(kind);
    let script = format!(
        "set -e; AUTH=\"$CONFIG/{name}\"; \
         ! grep -q \" $CONFIG/{name} \" /proc/self/mountinfo || {{ echo 'the sign-in is mounted' >&2; exit 9; }}; \
         {script}"
    );
    let (mut command, sandbox) = s.wrap(kind, project_only(), &script, &ports::Disabled::default());
    let child = command.spawn().unwrap();
    sandbox.started().await.unwrap();
    let output = child.wait_with_output().await.unwrap();
    assert!(
        output.status.success(),
        "{kind:?}: {}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    sandbox
}
fn signed_in_name(kind: HarnessKind) -> &'static str {
    if kind == HarnessKind::Codex {
        "auth.json"
    } else {
        ".credentials.json"
    }
}

const BOTH: [HarnessKind; 2] = [HarnessKind::Codex, HarnessKind::ClaudeCode];

/// A run's sign-in is a copy, renewed by rename or in place, and its renewal
/// goes back into the person's file at the end: into the agent's own part of
/// it only, the rest as the person's file has it.
#[tokio::test]
#[ignore = "requires real user namespaces; run under systemd-run --user"]
async fn a_sign_in_renewed_by_rename_or_in_place_goes_back_at_the_end() {
    for kind in BOTH {
        let renewed = sign_in(kind, "acct-1", "renewed");
        let rename = format!(
            "{}\nmv \"$CONFIG/.renewing\" \"$AUTH\"",
            write_line(&renewed, "$CONFIG/.renewing")
        );
        let in_place = write_line(&renewed, "$AUTH");
        for script in [rename, in_place] {
            let s = Setup::new();
            let real = signed_in(&s, kind, &sign_in(kind, "acct-1", "given"));
            // Claude Code's run never sees the MCP servers' sign-ins.
            let script =
                format!("grep -q given \"$AUTH\"; ! grep -q mcp-secret \"$AUTH\"\n{script}");
            let sandbox = run_signed_in(&s, kind, &script).await;
            sandbox.finished().await.unwrap();
            let saved = read_json(&real);
            assert_eq!(mark(kind, &saved), "renewed", "{kind:?}");
            if kind == HarnessKind::ClaudeCode {
                assert_eq!(saved["mcpOAuth"]["server"]["accessToken"], "mcp-secret");
            }
            assert!(std::fs::symlink_metadata(&real).unwrap().is_file());
            // Nothing else of the person's folder was reached or changed.
            assert_eq!(
                std::fs::read_to_string(s.config(kind).join("history.jsonl")).unwrap(),
                "old"
            );
        }
    }
}

/// What the run leaves goes back only as a renewal of the person's own
/// sign-in: a Codex sign-in for another account, or anything that isn't a
/// whole sign-in, is never carried out.
#[tokio::test]
#[ignore = "requires real user namespaces; run under systemd-run --user"]
async fn a_sign_in_the_run_swapped_or_spoiled_is_not_carried_out() {
    for kind in BOTH {
        let mut left = vec![
            "printf renewed > \"$AUTH\"".to_owned(),
            "printf '{}' > \"$AUTH\"".to_owned(),
        ];
        if kind == HarnessKind::Codex {
            left.push(write_line(&sign_in(kind, "acct-other", "swapped"), "$AUTH"));
        }
        for script in left {
            let s = Setup::new();
            let given = sign_in(kind, "acct-1", "given");
            let real = signed_in(&s, kind, &given);
            let sandbox = run_signed_in(&s, kind, &script).await;
            sandbox.finished().await.unwrap();
            assert_eq!(
                std::fs::read_to_string(&real).unwrap(),
                given,
                "{kind:?}: {script}"
            );
        }
    }
}

#[tokio::test]
#[ignore = "requires real user namespaces; run under systemd-run --user"]
async fn a_sign_in_the_person_changed_during_the_run_is_not_written_over() {
    for kind in BOTH {
        let s = Setup::new();
        let real = signed_in(&s, kind, &sign_in(kind, "acct-1", "given"));
        let renew = write_line(&sign_in(kind, "acct-1", "renewed"), "$AUTH");
        let again = sign_in(kind, "acct-1", "again");
        let sandbox = run_signed_in(&s, kind, &renew).await;
        std::fs::write(&real, &again).unwrap();
        sandbox.finished().await.unwrap();
        assert_eq!(std::fs::read_to_string(&real).unwrap(), again, "{kind:?}");

        let sandbox = run_signed_in(&s, kind, &renew).await;
        std::fs::remove_file(&real).unwrap();
        sandbox.finished().await.unwrap();
        assert!(!real.exists(), "{kind:?}: signed out stays signed out");
    }
}

/// A link to a file the agent can read, or a second name for one, left where
/// its sign-in goes, never carries that file out over the person's sign-in.
#[tokio::test]
#[ignore = "requires real user namespaces; run under systemd-run --user"]
async fn a_link_the_agent_plants_for_its_sign_in_is_refused() {
    for kind in BOTH {
        let renewed = sign_in(kind, "acct-1", "renewed");
        for plant in [
            format!(
                "{}\nrm \"$AUTH\"; ln -s /tmp/renewal \"$AUTH\"",
                write_line(&renewed, "/tmp/renewal")
            ),
            format!(
                "{}\nrm \"$AUTH\"; ln \"$CONFIG/note\" \"$AUTH\"",
                write_line(&renewed, "$CONFIG/note")
            ),
        ] {
            let s = Setup::new();
            let given = sign_in(kind, "acct-1", "given");
            let real = signed_in(&s, kind, &given);
            let sandbox = run_signed_in(&s, kind, &plant).await;
            sandbox.finished().await.unwrap();
            assert_eq!(std::fs::read_to_string(&real).unwrap(), given, "{kind:?}");
            assert!(std::fs::symlink_metadata(&real).unwrap().is_file());
        }
    }
}

/// Øphio stopped before a run that renewed its sign-in ended: the next run in
/// the conversation carries the renewal back before it starts, and is given it.
#[tokio::test]
#[ignore = "requires real user namespaces; run under systemd-run --user"]
async fn a_renewal_from_an_unfinished_run_is_recovered_by_the_next_run() {
    for kind in BOTH {
        let s = Setup::new();
        let real = signed_in(&s, kind, &sign_in(kind, "acct-1", "given"));
        let renew = format!(
            "{}; mv \"$CONFIG/.renewing\" \"$AUTH\"",
            write_line(&sign_in(kind, "acct-1", "renewed"), "$CONFIG/.renewing")
        );
        let unfinished = run_signed_in(&s, kind, &renew).await;
        // Kept in step while it ran, the renewal may be back already; what
        // matters is that the next run starts from it either way.
        drop(unfinished);
        let next = run_signed_in(&s, kind, "grep -q refresh-renewed \"$AUTH\"").await;
        assert_eq!(mark(kind, &read_json(&real)), "renewed", "{kind:?}");
        next.finished().await.unwrap();
        assert_eq!(mark(kind, &read_json(&real)), "renewed", "{kind:?}");
    }
}

/// The real Codex saves its sign-in in the sandbox, by its own way of saving
/// it, and the end of the run reads it: a sign-in by key made inside isn't a
/// renewal of the person's ChatGPT sign-in, so it stays inside.
/// `codex login --with-api-key` saves through the same code as a renewed
/// sign-in and needs no network;
/// `OPHIO_LIVE_CODEX_BIN` names Codex's own executable (not a launcher
/// script). The home is a fake one: nothing of the person's is read.
#[tokio::test]
#[ignore = "needs Codex; run under systemd-run --user with OPHIO_LIVE_CODEX_BIN set"]
async fn the_real_codex_saves_its_sign_in_in_the_sandbox_and_it_goes_back() {
    let Ok(codex) = std::env::var("OPHIO_LIVE_CODEX_BIN") else {
        eprintln!("OPHIO_LIVE_CODEX_BIN is not set; skipped");
        return;
    };
    let s = Setup::new();
    let given = sign_in(HarnessKind::Codex, "acct-1", "given");
    let real = signed_in(&s, HarnessKind::Codex, &given);
    let codex = std::fs::canonicalize(codex).unwrap();
    let sandbox = sandbox::Bubblewrap::new(env!("CARGO_BIN_EXE_ophio-sandbox-shim"))
        .create(SandboxSpec {
            offline: false,
            reach: project_only(),
            harness: HarnessKind::Codex,
            cwd: s.project.clone(),
            state: s.state(),
            always: vec![],
            programs: vec![codex.clone()],
            candidates: vec![],
            private: vec![s.home.join(".local/share/ophio")],
            given: vec![],
            relay: None,
            on_blocked: None,
        })
        .unwrap();
    let env = ports::RunEnv(vec![
        ("HOME".into(), s.home.to_str().unwrap().into()),
        (
            "CODEX_HOME".into(),
            s.config(HarnessKind::Codex).to_str().unwrap().into(),
        ),
    ]);
    let wrapped = sandbox
        .wrap(WrapRequest {
            disabled: &ports::Disabled::default(),
            program: &codex,
            visible: &[],
            env: &env,
            resume: None,
        })
        .unwrap();
    let mut command = tokio::process::Command::new(wrapped.program);
    command
        .args(wrapped.args)
        .args([
            "/bin/sh",
            "-c",
            "printf 'sk-ophio-test\\n' | \"$0\" login --with-api-key",
        ])
        .arg(&codex)
        .envs(env.0)
        .envs(wrapped.env)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    sandbox.prepare(command.as_std_mut()).unwrap();
    let child = command.spawn().unwrap();
    sandbox.started().await.unwrap();
    let output = child.wait_with_output().await.unwrap();
    let said = String::from_utf8_lossy(&output.stdout).into_owned()
        + &String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{said}");
    assert_eq!(std::fs::read_to_string(&real).unwrap(), given);
    sandbox.finished().await.unwrap();
    // Codex saved its new sign-in by its own way of saving, which the end of
    // the run read; a sign-in by key isn't a renewal of the person's ChatGPT
    // sign-in, so it stays inside.
    assert_eq!(std::fs::read_to_string(&real).unwrap(), given);
    let names: Vec<_> = std::fs::read_dir(s.config(HarnessKind::Codex))
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter(|n| n.contains("auth"))
        .collect();
    assert_eq!(
        names,
        ["auth.json"],
        "nothing else lands in the person's folder"
    );
}

/// A limited Antigravity chat is given a copy of the Google sign-in agy
/// keeps outside, where agy looks when it has no keyring, and no way to the
/// keyring itself: no session bus, by address or at its usual path. The copy
/// holds the access token alone, whatever the run writes there stays inside,
/// and the copy is gone once the run ends.
#[tokio::test]
#[ignore = "requires real user namespaces; run under systemd-run --user"]
async fn antigravity_is_given_a_copy_of_its_google_sign_in_and_no_session_bus() {
    let f = Fixture::from_root(tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap());
    let token = r#"{"token":{"access_token":"given","refresh_token":"r"},"auth_method":"oauth"}"#;
    // The run is given the access token alone, never the renewal token.
    let given = r#"{"auth_method":"oauth","token":{"access_token":"given"}}"#;
    let real = f
        .home
        .join(".gemini/antigravity-cli/antigravity-oauth-token");
    std::fs::create_dir_all(real.parent().unwrap()).unwrap();
    std::fs::write(&real, token).unwrap();
    let sandbox = f.sandbox_for(HarnessKind::Antigravity, f.reach(), vec![], vec![], vec![]);
    let child = f
        .launch_with_env(
            &sandbox,
            &[],
            &format!(
                r#"set -eu
                copy="$OPHIO_AGY_SANDBOX_GEMINI_DIR/antigravity-cli/antigravity-oauth-token"
                test "$(cat "$copy")" = '{given}'
                test "$(stat -c %a "$copy")" = 600
                test -z "${{DBUS_SESSION_BUS_ADDRESS:-}}"
                test ! -e "/run/user/$(id -u)/bus"
                echo renewed > "$copy"
            "#
            ),
            &[(
                "DBUS_SESSION_BUS_ADDRESS".into(),
                format!("unix:path=/run/user/{}/bus", own_uid()),
            )],
        )
        .await;
    assert!(child.wait_with_output().await.unwrap().status.success());
    assert_eq!(
        std::fs::read_to_string(&real).unwrap(),
        token,
        "nothing goes back"
    );
    let copy = f
        .state
        .join("native/antigravity-cli/antigravity-oauth-token");
    assert!(copy.exists(), "the run's copy is kept until it ends");
    sandbox.finished().await.unwrap();
    assert!(!copy.exists(), "and removed once it has");
    assert_eq!(std::fs::read_to_string(&real).unwrap(), token);
}

fn own_uid() -> u32 {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata("/proc/self").unwrap().uid()
}

/// Seconds since 1970 of agy's RFC 3339 expiry times, in UTC as agy writes
/// them, to the second.
fn expiry_seconds(text: &str) -> i64 {
    let n = |r: std::ops::Range<usize>| text[r].parse::<i64>().unwrap();
    let (y, m, d) = (n(0..4), n(5..7), n(8..10));
    let (y, m) = if m <= 2 { (y - 1, m + 9) } else { (y, m - 3) };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * m + 2) / 5 + d - 1;
    let days = era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468;
    let mut at = days * 86_400 + n(11..13) * 3600 + n(14..16) * 60 + n(17..19);
    let zone = &text[19..].trim_start_matches(|c: char| c == '.' || c.is_ascii_digit());
    if let Some(sign @ ('+' | '-')) = zone.chars().next() {
        let off =
            zone[1..3].parse::<i64>().unwrap() * 3600 + zone[4..6].parse::<i64>().unwrap() * 60;
        at -= if sign == '+' { off } else { -off };
    }
    at
}

/// The real agy, in a limited chat with its internet off, reports itself
/// signed in with the person's own Google sign-in, read from the keyring
/// outside, though its copy holds the access token alone: no refresh token.
/// `OPHIO_LIVE_AGY_MODE` picks what else is shown:
/// - `renew`: the run is under a home of its own whose agy file holds the
///   sign-in with its access token expired. Ophio renews it outside the
///   sandbox before the run starts, gives the run the new access token alone
///   and leaves the person's file as it was.
/// - `lapsed`: the run's copy is swapped for an expired access token once it
///   is given, as if it ran out mid-chat, and agy says at once that it needs
///   signing in rather than hanging.
///
/// Only account probes: no prompt is sent, so no model turn is run.
#[tokio::test]
#[ignore = "requires real user namespaces, agy and a Google sign-in; run under systemd-run --user"]
async fn the_real_antigravity_is_signed_in_in_a_limited_chat() {
    use tokio::io::AsyncWriteExt;
    let Ok(agy) = std::env::var("OPHIO_LIVE_AGY_BIN") else {
        eprintln!("OPHIO_LIVE_AGY_BIN is not set; skipped");
        return;
    };
    let mode = std::env::var("OPHIO_LIVE_AGY_MODE").unwrap_or_default();
    let (renew, lapsed) = (mode == "renew", mode == "lapsed");
    let agy = std::fs::canonicalize(agy).unwrap();
    let own = std::fs::canonicalize(std::env::var("HOME").unwrap()).unwrap();
    let root = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let project = root.path().join("project");
    let state = root.path().join("state");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::create_dir_all(&state).unwrap();
    let home = if renew {
        use std::os::unix::fs::PermissionsExt;
        let kept = std::process::Command::new("secret-tool")
            .args(["lookup", "service", "gemini", "username", "antigravity"])
            .output()
            .unwrap();
        let mut sign_in: serde_json::Value = serde_json::from_slice(&kept.stdout).unwrap();
        sign_in["token"]["expiry"] = "2001-01-01T00:00:00Z".into();
        let home = root.path().join("home");
        let file = home.join(".gemini/antigravity-cli/antigravity-oauth-token");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, sign_in.to_string()).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
        home
    } else {
        own.clone()
    };
    let blocked = Arc::new(std::sync::Mutex::new(Vec::new()));
    let record = blocked.clone();
    let outside = home.join(".gemini/antigravity-cli/antigravity-oauth-token");
    let before = std::fs::read(&outside).ok();
    let sandbox = sandbox::Bubblewrap::new(env!("CARGO_BIN_EXE_ophio-sandbox-shim"))
        .create(SandboxSpec {
            offline: false,
            reach: project_only(),
            harness: HarnessKind::Antigravity,
            cwd: project.clone(),
            state: state.clone(),
            always: vec![],
            programs: vec![agy.clone()],
            candidates: vec![],
            private: vec![own.join(".local/share/ophio")],
            given: vec![],
            relay: None,
            on_blocked: Some(Arc::new(move |b| record.lock().unwrap().push(b))),
        })
        .unwrap();
    let env = ports::RunEnv(vec![("HOME".into(), home.to_str().unwrap().into())]);
    let started = std::time::Instant::now();
    let wrapped = sandbox
        .wrap(WrapRequest {
            disabled: &ports::Disabled::default(),
            program: &agy,
            visible: &[],
            env: &env,
            resume: None,
        })
        .unwrap();
    eprintln!("given its sign-in in {:?}", started.elapsed());
    let copy = state.join("native/antigravity-cli/antigravity-oauth-token");
    let given: serde_json::Value = serde_json::from_slice(&std::fs::read(&copy).unwrap()).unwrap();
    let token = given["token"].as_object().unwrap();
    let mut kept: Vec<&str> = token.keys().map(String::as_str).collect();
    kept.sort_unstable();
    assert_eq!(
        kept,
        ["access_token", "expiry", "token_type"],
        "the run is given the access token alone"
    );
    assert!(!given.to_string().contains("refresh_token"));
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let left = expiry_seconds(token["expiry"].as_str().unwrap()) - now;
    eprintln!("the copy's access token has {} minutes left", left / 60);
    assert!(left > 54 * 60, "with most of an hour left: {left} s");
    if lapsed {
        use std::os::unix::fs::PermissionsExt;
        let spent = serde_json::json!({"token": {"access_token": "ya29.spent",
            "token_type": "Bearer", "expiry": "2001-01-01T00:00:00Z"}});
        std::fs::write(&copy, spent.to_string()).unwrap();
        std::fs::set_permissions(&copy, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    let gemini = wrapped
        .env
        .iter()
        .find(|(k, _)| k == "OPHIO_AGY_SANDBOX_GEMINI_DIR")
        .map(|(_, v)| v.clone())
        .unwrap();
    let mut command = tokio::process::Command::new(&wrapped.program);
    if wrapped.clear_env {
        command.env_clear();
    }
    command
        .args(&wrapped.args)
        .arg(&agy)
        .args(["acp", "--disable-telemetry", "--gemini-dir", &gemini])
        .envs(env.0)
        .envs(
            wrapped
                .env
                .iter()
                .filter(|(k, _)| !k.starts_with("OPHIO_AGY_"))
                .cloned(),
        )
        .env("AGY_CLI_DISABLE_AUTO_UPDATE", "true")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    sandbox.prepare(command.as_std_mut()).unwrap();
    let mut child = command.spawn().unwrap();
    sandbox.started().await.unwrap();
    assert!(copy.is_file(), "the run keeps its copy of the sign-in");
    let mut stdin = child.stdin.take().unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut call = async |id: u64, method: &str, params: serde_json::Value| {
        let line =
            serde_json::json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        stdin
            .write_all(format!("{line}\n").as_bytes())
            .await
            .unwrap();
        loop {
            let line = tokio::time::timeout(std::time::Duration::from_secs(60), lines.next_line())
                .await
                .expect("agy answers")
                .unwrap()
                .expect("agy is still running");
            let message: serde_json::Value = serde_json::from_str(&line).unwrap();
            if message.get("method").is_some() && message.get("id").is_some() {
                let refused = serde_json::json!({"jsonrpc": "2.0", "id": message["id"],
                    "error": {"code": -32601, "message": "Method not found"}});
                stdin
                    .write_all(format!("{refused}\n").as_bytes())
                    .await
                    .unwrap();
            } else if message["id"] == id {
                return message;
            }
        }
    };
    let init = call(
        1,
        "initialize",
        serde_json::json!({"protocolVersion": 1, "clientCapabilities": {}}),
    )
    .await;
    assert!(init.get("result").is_some(), "{init}");
    let asked = std::time::Instant::now();
    let session = call(
        2,
        "session/new",
        serde_json::json!({"cwd": project, "mcpServers": []}),
    )
    .await;
    if lapsed {
        let took = asked.elapsed();
        assert_eq!(session["error"]["code"], -32000, "{session}");
        let says = session["error"]["message"].as_str().unwrap_or_default();
        assert!(says.contains("Authentication required"), "{session}");
        assert!(took < std::time::Duration::from_secs(20), "{took:?}");
        eprintln!("a lapsed copy is refused in {took:?}: {says}");
    } else {
        let result = session
            .get("result")
            .unwrap_or_else(|| panic!("not signed in: {}", session["error"]));
        let tier = result["_meta"]["antigravity"]["tier"]["name"]
            .as_str()
            .unwrap_or_default();
        assert!(
            !tier.is_empty(),
            "agy names the account's tier when it is signed in"
        );
        let models = result["configOptions"][0]["options"]
            .as_array()
            .map_or(0, Vec::len);
        assert!(models > 0, "and lists the account's models");
        eprintln!("signed in; tier {tier}; {models} models");
        let closed = call(
            3,
            "session/close",
            serde_json::json!({"sessionId": result["sessionId"]}),
        )
        .await;
        assert!(closed.get("result").is_some(), "{closed}");
    }
    child.kill().await.unwrap();
    sandbox.finished().await.unwrap();
    assert!(!copy.exists(), "the copy is removed once the run ends");
    assert_eq!(
        std::fs::read(&outside).ok(),
        before,
        "nothing lands in, or goes back to, the person's own sign-in"
    );
    let blocked = blocked.lock().unwrap();
    eprintln!("blocked: {blocked:?}");
    assert!(
        !format!("{blocked:?}").contains("oauth2"),
        "agy never needs Google's renewal host in the sandbox"
    );
}
