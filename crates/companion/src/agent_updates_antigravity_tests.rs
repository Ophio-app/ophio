// SPDX-License-Identifier: Apache-2.0
use super::{
    retention_tests::{Files, registry},
    *,
};

const LINUX: Platform = Platform {
    os: "linux",
    arch: "x64",
    musl: false,
    triple: "x86_64-unknown-linux-musl",
    exe: "",
};
const WINDOWS: Platform = Platform {
    os: "win32",
    triple: "x86_64-pc-windows-msvc",
    exe: ".exe",
    ..LINUX
};
const AGENT: Agent = Agent {
    installed: || true,
    ..Agent::ANTIGRAVITY
};
const KIND: HarnessKind = HarnessKind::Antigravity;

fn updater(root: &Path, base: &str, platform: Platform, agent: Agent) -> NpmUpdater {
    let mut updater = NpmUpdater::with(root.into(), REGISTRY.into(), Some(platform), vec![agent]);
    updater.antigravity_manifests = format!("{base}/manifests");
    updater.antigravity_downloads = format!("{base}/downloads/");
    updater
}

fn manifest(version: &str, url: &str, digest: &str) -> Vec<u8> {
    serde_json::to_vec(&serde_json::json!({"version": version, "url": url, "sha512": digest}))
        .unwrap()
}

fn publish(
    base: &str,
    files: &Files,
    platform: Platform,
    version: &str,
    body: &[u8],
    hashed: &[u8],
) {
    let name = platform.antigravity_manifest().unwrap();
    let suffix = if platform.os == "win32" {
        "exe"
    } else {
        "tar.gz"
    };
    let path = format!("/downloads/{version}.{suffix}");
    let mut files = files.lock().unwrap();
    files.insert(
        format!("/manifests/{name}.json"),
        manifest(
            version,
            &format!("{base}{path}"),
            &format!("{:x}", Sha512::digest(hashed)),
        ),
    );
    files.insert(path, body.into());
}

#[test]
fn manifest_names_match_supported_google_builds() {
    for (os, arch, musl, name) in [
        ("linux", "x64", false, Some("linux_amd64")),
        ("linux", "arm64", false, Some("linux_arm64")),
        ("linux", "x64", true, Some("linux_amd64_musl")),
        ("linux", "arm64", true, Some("linux_arm64_musl")),
        ("darwin", "x64", false, Some("darwin_amd64")),
        ("darwin", "arm64", false, Some("darwin_arm64")),
        ("win32", "x64", false, Some("windows_amd64")),
        ("win32", "arm64", false, None),
    ] {
        assert_eq!(
            Platform {
                os,
                arch,
                musl,
                ..LINUX
            }
            .antigravity_manifest(),
            name
        );
    }
}

#[test]
fn manifests_accept_only_stable_versions_hex_digests_and_the_official_https_bucket() {
    let parse = |version: &str, url: &str, digest: &str| {
        antigravity_release(
            &manifest(version, url, digest),
            ANTIGRAVITY_DOWNLOADS,
            LINUX,
        )
    };
    let official = format!("{ANTIGRAVITY_DOWNLOADS}1/linux-x64/cli_linux_x64.tar.gz");
    let digest = "aB".repeat(64);
    let parsed = parse("1.5.13", &official, &digest).unwrap();
    assert_eq!(parsed.version, "1.5.13");
    let ReleaseSource::Google(download) = parsed.source else {
        panic!("expected a Google download")
    };
    assert_eq!(download.url, official);
    assert_eq!(download.sha512, [0xab; 64]);
    assert!(parse("1.5.13-beta", &official, &digest).is_none());
    assert!(parse("1.5.13", &official, "abc").is_none());
    assert!(parse("1.5.13", &official, &"+a".repeat(64)).is_none());
    for url in [
        "http://storage.googleapis.com/antigravity-public/antigravity-cli/cli.tar.gz",
        "https://storage.googleapis.com.evil.test/antigravity-public/antigravity-cli/cli.tar.gz",
        "https://storage.googleapis.com/another-bucket/antigravity-cli/cli.tar.gz",
        "https://storage.googleapis.com/antigravity-public/antigravity-cli/%2e%2e/cli.tar.gz",
        "https://storage.googleapis.com/antigravity-public/antigravity-cli/cli.tar.gz?override=1",
        "https://storage.googleapis.com/antigravity-public/antigravity-cli/cli.exe",
    ] {
        assert!(parse("1.5.13", url, &digest).is_none(), "{url}");
    }
}

#[tokio::test]
async fn no_new_copy_is_offered_without_a_system_agy_even_if_previously_seen() {
    let (base, _) = registry().await;
    let dir = tempfile::tempdir().unwrap();
    let updater = updater(
        dir.path(),
        &base,
        LINUX,
        Agent {
            installed: || false,
            ..AGENT
        },
    );
    updater.observe_versions(&[(KIND, "1.5.13".into())]);
    assert!(updater.check().await.is_empty());
    assert!(updater.update(KIND).await.is_empty());
    assert!(
        updater.program(KIND).is_none(),
        "the launcher can fall back to system agy"
    );
}

#[tokio::test]
async fn windows_manifest_downloads_and_stages_the_bare_exe() {
    let (base, files) = registry().await;
    let dir = tempfile::tempdir().unwrap();
    let updater = updater(dir.path(), &base, WINDOWS, AGENT);
    let bytes = b"MZ fixture, not an executable to run";
    publish(&base, &files, WINDOWS, "1.5.13", bytes, bytes);
    let latest = updater.latest(&AGENT, Some(WINDOWS)).await.unwrap();
    let ReleaseSource::Google(download) = latest.source else {
        panic!("expected a Google download")
    };
    assert!(download.layout == Layout::AntigravityExe);
    let payload = dir.path().join("payload");
    updater
        .download(&download.url, &payload, &download.sha512)
        .await
        .unwrap();
    let staged = dir.path().join("staged");
    unpack(&payload, &staged, download.layout).unwrap();
    assert_eq!(
        std::fs::read(staged.join(AGENT.program(WINDOWS))).unwrap(),
        bytes
    );
    assert!(!payload.exists());
}

#[cfg(unix)]
fn tar(entries: &[(&str, tar::EntryType, &[u8])]) -> Vec<u8> {
    let gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    let mut tar = tar::Builder::new(gz);
    for (name, kind, body) in entries {
        let mut header = tar::Header::new_gnu();
        // Write raw names so the builder does not itself reject bad paths.
        header.as_mut_bytes()[..name.len()].copy_from_slice(name.as_bytes());
        header.set_entry_type(*kind);
        if kind.is_symlink() || kind.is_hard_link() {
            header.set_link_name("outside").unwrap();
        }
        header.set_mode(0o600);
        header.set_size(body.len() as u64);
        header.set_cksum();
        tar.append(&header, *body).unwrap();
    }
    tar.into_inner().unwrap().finish().unwrap()
}

#[cfg(unix)]
fn release(version: &str) -> Vec<u8> {
    let program = format!(
        "#!/bin/sh\n[ \"$1\" = --version ] && [ \"$AGY_CLI_DISABLE_AUTO_UPDATE\" = true ] || exit 1\nprintf '%s\\n' '{version}'\n"
    );
    tar(&[("antigravity", tar::EntryType::Regular, program.as_bytes())])
}

#[cfg(unix)]
#[tokio::test]
async fn verified_release_runs_the_probe_without_self_updates_and_keeps_the_previous_copy() {
    let (base, files) = registry().await;
    let dir = tempfile::tempdir().unwrap();
    let updater = updater(dir.path(), &base, LINUX, AGENT);
    let folder = updater.folder(KIND).unwrap();
    assert!(updater.program(KIND).is_none());
    let first = release("1.5.12");
    publish(&base, &files, LINUX, "1.5.12", &first, &first);
    updater.observe_versions(&[(KIND, "1.5.11".into())]);
    let check = &updater.check().await[0];
    assert_eq!(check.version, None);
    assert_eq!(check.latest_version.as_deref(), Some("1.5.12"));
    assert!(check.released_models.is_empty());
    assert!(!folder.exists(), "checking doesn't install");
    let applied = &updater.apply(true).await[0];
    assert_eq!(applied.problem, None);
    assert_eq!(applied.version.as_deref(), Some("1.5.12"));
    let (previous, env) = updater.program(KIND).unwrap();
    assert_eq!(
        env,
        [antigravity::NO_SELF_UPDATE].map(|(key, value)| (key.to_owned(), value.to_owned()))
    );
    assert_eq!(previous, folder.join("1.5.12/antigravity"));
    let next = release("1.5.13");
    publish(&base, &files, LINUX, "1.5.13", &next, &next);
    let updated = &updater.update(KIND).await[0];
    assert_eq!(updated.problem, None);
    assert_eq!(updated.version.as_deref(), Some("1.5.13"));
    assert_eq!(
        agent_copy::current(&folder),
        Some(folder.join("1.5.13/antigravity"))
    );
    assert_eq!(
        std::fs::read_to_string(folder.join(PREVIOUS)).unwrap(),
        "1.5.12"
    );
    assert!(previous.is_file());
}

#[cfg(unix)]
#[tokio::test]
async fn a_bad_checksum_bad_archive_or_wrong_version_cannot_replace_a_working_copy() {
    let (base, files) = registry().await;
    let dir = tempfile::tempdir().unwrap();
    let updater = updater(dir.path(), &base, LINUX, AGENT);
    let first = release("1.5.12");
    publish(&base, &files, LINUX, "1.5.12", &first, &first);
    assert_eq!(updater.apply(true).await[0].problem, None);
    let (previous, _) = updater.program(KIND).unwrap();
    let regular = tar::EntryType::Regular;
    let valid = release("1.5.13");
    let mut appended = valid.clone();
    appended.extend(tar(&[("antigravity", regular, b"second gzip member")]));
    let cases: Vec<(Vec<u8>, &[u8], &str)> = vec![
        (b"not a tarball".to_vec(), &valid, CHECKSUM),
        (tar(&[("/antigravity", regular, b"absolute")]), b"", UNSAFE),
        (tar(&[("../antigravity", regular, b"outside")]), b"", UNSAFE),
        (
            tar(&[("antigravity", tar::EntryType::Symlink, b"")]),
            b"",
            UNSAFE,
        ),
        (
            tar(&[("antigravity", tar::EntryType::Link, b"")]),
            b"",
            UNSAFE,
        ),
        (
            tar(&[
                ("antigravity", regular, b"first"),
                ("extra", regular, b"extra"),
            ]),
            b"",
            UNSAFE,
        ),
        (appended, b"", UNSAFE),
        (tar(&[]), b"", UNSAFE),
        (release("11.5.13"), b"", NO_START),
    ];
    for (body, hashed, expected) in cases {
        let hashed = if hashed.is_empty() { &body } else { hashed };
        publish(&base, &files, LINUX, "1.5.13", &body, hashed);
        let state = &updater.update(KIND).await[0];
        assert_eq!(state.problem.as_deref(), Some(expected));
        assert_eq!(state.version.as_deref(), Some("1.5.12"));
        assert_eq!(updater.program(KIND).unwrap().0, previous);
    }
}
