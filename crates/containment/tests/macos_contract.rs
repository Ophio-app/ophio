// SPDX-License-Identifier: Apache-2.0
//! Synthetic evidence of the Mac process-group boundary, and of the stronger
//! one a run held in the system's sandbox has. The detached fixture exits when
//! its private input pipe closes.
#![cfg(target_os = "macos")]
use containment::{Container, ResourceLimits};
use ports::Containment;
use std::{process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::Command,
};

const MODE: &str = "OPHIO_MAC_CONTAINMENT_FIXTURE";

#[test]
fn detached_fixture() {
    if std::env::var(MODE).as_deref() != Ok("detached") {
        return;
    }
    rustix::process::setsid().unwrap();
    println!("FIXTURE detached ready");
    let mut byte = [0];
    // Closing the parent's owned pipe, including on panic/cancellation, ends
    // the fixture. No PID-based cleanup can signal a reused or unrelated PID.
    if std::io::Read::read(&mut std::io::stdin(), &mut byte).unwrap() == 1 {
        println!("FIXTURE detached survived group cleanup");
    }
}

#[test]
fn leader_fixture() {
    if std::env::var(MODE).as_deref() != Ok("leader") {
        return;
    }
    std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "detached_fixture",
            "--nocapture",
            "--test-threads=1",
        ])
        .env_clear()
        .env(MODE, "detached")
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::null())
        .spawn()
        .unwrap()
        .wait()
        .unwrap();
}

#[tokio::test]
async fn detached_descendant_is_not_claimed_as_complete_containment() {
    let container = Container::new().unwrap();
    assert!(matches!(
        container.containment(),
        Containment::ProcessGroup { .. }
    ));
    assert!(
        Container::limited(ResourceLimits {
            memory_bytes: 64 * 1024 * 1024,
            cpu_millis_per_second: 100,
            processes: 8
        })
        .is_err()
    );
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args([
            "--exact",
            "leader_fixture",
            "--nocapture",
            "--test-threads=1",
        ])
        .env_clear()
        .env(MODE, "leader")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut leader = container.spawn(&mut command).await.unwrap();
    let mut input = leader.stdin.take().unwrap();
    let mut output = BufReader::new(leader.stdout.take().unwrap());
    let mut line = String::new();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            line.clear();
            assert_ne!(output.read_line(&mut line).await.unwrap(), 0);
            if line.contains("FIXTURE detached ready") {
                break;
            }
        }
    })
    .await
    .expect("detached fixture must start");
    container.end().await.unwrap();
    leader.wait().await.unwrap();
    // The detached process is still alive after successful *group* cleanup.
    // Let it demonstrate that, then close its pipe so it cannot remain behind.
    input.write_all(b"x").await.unwrap();
    drop(input);
    let mut rest = String::new();
    tokio::time::timeout(
        Duration::from_secs(5),
        tokio::io::AsyncReadExt::read_to_string(&mut output, &mut rest),
    )
    .await
    .expect("fixture must exit when its private pipe closes")
    .unwrap();
    assert!(
        rest.contains("FIXTURE detached survived group cleanup"),
        "{rest}"
    );
    assert!(matches!(
        container.containment(),
        Containment::ProcessGroup { .. }
    ));
}

/// Stands for a run's sandbox: only its marker is asked for.
#[derive(Debug)]
struct Marked(String);

#[async_trait::async_trait]
impl ports::sandbox::Sandbox for Marked {
    fn process_marker(&self) -> Option<String> {
        Some(self.0.clone())
    }
    fn wrap(
        &self,
        _request: ports::sandbox::WrapRequest<'_>,
    ) -> Result<ports::sandbox::Wrapped, ports::HarnessError> {
        unreachable!("the test starts its own command")
    }
    fn prepare(&self, _command: &mut std::process::Command) -> std::io::Result<()> {
        Ok(())
    }
    async fn started(&self) -> Result<(), ports::HarnessError> {
        Ok(())
    }
    async fn update(&self, _reach: ports::sandbox::Reach) -> ports::sandbox::Applied {
        ports::sandbox::Applied::Applied
    }
}

#[tokio::test]
async fn a_detached_descendant_in_the_runs_sandbox_ends_with_the_run() {
    let marker = format!("app.ophio.test.contract.{}", std::process::id());
    let sandbox = Marked(marker.clone());
    let container = Container::holding(Some(&sandbox)).unwrap();
    assert_eq!(container.containment(), Containment::Complete);
    // The run's profile lets its programs look up the marker, and no other
    // name beside it.
    let profile =
        format!("(version 1)(allow default)(deny mach-lookup (global-name \"{marker}.refused\"))");
    let mut command = Command::new("/usr/bin/sandbox-exec");
    command
        .args(["-p", &profile])
        .arg(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "leader_fixture",
            "--nocapture",
            "--test-threads=1",
        ])
        .env_clear()
        .env(MODE, "leader")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut leader = container.spawn(&mut command).await.unwrap();
    let mut input = leader.stdin.take().unwrap();
    let mut output = BufReader::new(leader.stdout.take().unwrap());
    let mut line = String::new();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            line.clear();
            assert_ne!(output.read_line(&mut line).await.unwrap(), 0);
            if line.contains("FIXTURE detached ready") {
                break;
            }
        }
    })
    .await
    .expect("detached fixture must start");
    container.end().await.unwrap();
    leader.wait().await.unwrap();
    // Killed with the run, the detached process can't answer: its pipe is
    // closed whether or not this write reaches it.
    let _ = input.write_all(b"x").await;
    drop(input);
    let mut rest = String::new();
    tokio::time::timeout(
        Duration::from_secs(5),
        tokio::io::AsyncReadExt::read_to_string(&mut output, &mut rest),
    )
    .await
    .expect("nothing of the run may keep its output open")
    .unwrap();
    assert!(!rest.contains("survived"), "{rest}");
}
