// SPDX-License-Identifier: Apache-2.0
use super::*;
use std::{
    cell::RefCell,
    os::unix::fs::{PermissionsExt, symlink},
    path::PathBuf,
};

struct Place {
    _dir: tempfile::TempDir,
    /// The conversation's state folder, out of the agent's reach.
    state: PathBuf,
    /// Where the agent's sign-in is, in its own folder.
    leftover: PathBuf,
    /// The person's own sign-in file.
    real: PathBuf,
    outside: PathBuf,
}

fn place() -> Place {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    let state = base.join("state");
    let config = base.join("home/.codex");
    let outside = base.join("outside");
    for folder in [&state.join("native"), &config, &outside] {
        std::fs::create_dir_all(folder).unwrap();
    }
    let real = config.join("auth.json");
    std::fs::write(&real, "given").unwrap();
    std::fs::write(outside.join("private"), "private").unwrap();
    Place {
        _dir: dir,
        leftover: state.join("native/auth.json"),
        state,
        real,
        outside,
    }
}

/// A run that renewed its sign-in and wasn't finished: the note of what it
/// was given, and the renewed sign-in where the link was.
fn unfinished(p: &Place, kind: Kind) {
    remember(&p.state, kind, Some(digest(b"given"))).unwrap();
    std::fs::write(&p.leftover, "renewed").unwrap();
}

/// What became of it, in short.
#[derive(Debug, PartialEq)]
enum Was {
    Nothing,
    Back(Vec<u8>),
    Kept(Digest),
}
fn was(recovered: Recovered) -> Was {
    match recovered {
        Recovered::Nothing => Was::Nothing,
        Recovered::Back(renewed) => Was::Back(renewed),
        Recovered::Kept { given, .. } => Was::Kept(given),
    }
}
fn back(renewed: &str) -> Was {
    Was::Back(renewed.as_bytes().to_vec())
}
fn kept() -> Was {
    Was::Kept(digest(b"given"))
}

/// A keychain that holds `held` and takes a renewal if `takes`, and what was
/// put into it.
fn keychain_taking(p: &Place, held: Held, takes: bool) -> (Was, Option<Vec<u8>>) {
    let put = RefCell::new(None);
    let recovered = recover(
        &p.state,
        &p.leftover,
        Kind::Keychain,
        LIMIT,
        || held,
        |renewed| {
            if !takes {
                return Err(io::Error::other("refused"));
            }
            *put.borrow_mut() = Some(renewed.to_vec());
            Ok(())
        },
    );
    (was(recovered), put.into_inner())
}
fn keychain(p: &Place, held: Option<&[u8]>) -> (Was, Option<Vec<u8>>) {
    keychain_taking(p, held.map_or(Held::Gone, |h| Held::Is(digest(h))), true)
}
fn file(p: &Place) -> Was {
    was(recover_file_at(
        &p.state.join(RECORD),
        &p.leftover,
        &p.real,
        Shape::Whole,
    ))
}

#[test]
fn a_sign_in_renewed_in_an_unfinished_run_goes_back_before_the_next_starts() {
    // A sign-in file: carried back, then the next run is linked to it.
    let p = place();
    unfinished(&p, Kind::File);
    assert_eq!(file(&p), back("renewed"));
    assert_eq!(std::fs::read_to_string(&p.real).unwrap(), "renewed");
    let root = crate::sys::folder(&p.state.join("native")).unwrap();
    crate::setup::link_within(&root, Path::new("auth.json"), &p.real, true).unwrap();
    assert_eq!(std::fs::read_link(&p.leftover).unwrap(), p.real);
    assert_eq!(std::fs::read_to_string(&p.leftover).unwrap(), "renewed");

    // The keychain: carried back while it still holds what the run was given,
    // and the next run is given what was put there.
    let p = place();
    unfinished(&p, Kind::Keychain);
    assert_eq!(
        keychain(&p, Some(b"given")),
        (back("renewed"), Some(b"renewed".to_vec()))
    );
}

#[test]
fn a_sign_in_made_again_in_between_stays() {
    let p = place();
    unfinished(&p, Kind::File);
    std::fs::write(&p.real, "signed in again").unwrap();
    assert_eq!(file(&p), Was::Nothing);
    assert_eq!(std::fs::read_to_string(&p.real).unwrap(), "signed in again");
    // Signed out: the file is gone, and stays gone.
    std::fs::remove_file(&p.real).unwrap();
    assert_eq!(file(&p), Was::Nothing);
    assert!(!p.real.exists());

    let p = place();
    unfinished(&p, Kind::Keychain);
    assert_eq!(keychain(&p, Some(b"signed in again")), (Was::Nothing, None));
    assert_eq!(keychain(&p, None), (Was::Nothing, None));
}

/// Putting it back failed: the renewed sign-in stays where it was, as the
/// next run's own, with the note as it was, so that run's end tries again.
#[test]
fn a_sign_in_that_cant_go_back_yet_stays_for_the_next_run() {
    let p = place();
    unfinished(&p, Kind::Keychain);
    assert_eq!(
        keychain_taking(&p, Held::Is(digest(b"given")), false),
        (kept(), None)
    );
    assert_eq!(std::fs::read_to_string(&p.leftover).unwrap(), "renewed");
    assert_eq!(recorded(&p.state), Some((Kind::Keychain, digest(b"given"))));

    // A sign-in file whose folder can't take it.
    let p = place();
    unfinished(&p, Kind::File);
    let config = p.real.parent().unwrap();
    std::fs::set_permissions(config, std::fs::Permissions::from_mode(0o555)).unwrap();
    let recovered = file(&p);
    std::fs::set_permissions(config, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(recovered, kept());
    assert_eq!(std::fs::read_to_string(&p.real).unwrap(), "given");
    assert_eq!(std::fs::read_to_string(&p.leftover).unwrap(), "renewed");
    assert_eq!(recorded(&p.state), Some((Kind::File, digest(b"given"))));
}

/// A keychain or sign-in file that can't be read says nothing about whether
/// the person signed out: the renewed sign-in stays, and nothing is put.
#[test]
fn a_sign_in_that_cant_be_read_is_not_taken_for_a_sign_out() {
    let p = place();
    unfinished(&p, Kind::Keychain);
    assert_eq!(keychain_taking(&p, Held::Unknown, true), (kept(), None));
    assert_eq!(std::fs::read_to_string(&p.leftover).unwrap(), "renewed");

    // The person's sign-in file with a second name isn't read.
    let p = place();
    unfinished(&p, Kind::File);
    std::fs::hard_link(&p.real, p.outside.join("second")).unwrap();
    assert_eq!(file(&p), kept());
    assert_eq!(std::fs::read_to_string(&p.real).unwrap(), "given");
    assert_eq!(held_file(&p.outside.join("missing")), Held::Gone);
}

#[test]
fn nothing_is_read_through_what_the_agent_left_in_place_of_its_sign_in() {
    for kind in [Kind::File, Kind::Keychain] {
        // A link to a private file.
        let p = place();
        remember(&p.state, kind, Some(digest(b"given"))).unwrap();
        let private = p.outside.join("private");
        symlink(&private, &p.leftover).unwrap();
        assert_eq!(file(&p), Was::Nothing);
        assert_eq!(keychain(&p, Some(b"given")), (Was::Nothing, None));
        // A second name for it.
        std::fs::remove_file(&p.leftover).unwrap();
        std::fs::hard_link(&private, &p.leftover).unwrap();
        assert_eq!(file(&p), Was::Nothing);
        assert_eq!(keychain(&p, Some(b"given")), (Was::Nothing, None));
        // An empty file, and one too big to be a sign-in.
        std::fs::remove_file(&p.leftover).unwrap();
        std::fs::write(&p.leftover, "").unwrap();
        assert_eq!(keychain(&p, Some(b"given")), (Was::Nothing, None));
        std::fs::write(&p.leftover, vec![b'x'; (LIMIT + 1) as usize]).unwrap();
        assert_eq!(keychain(&p, Some(b"given")), (Was::Nothing, None));
        assert_eq!(file(&p), Was::Nothing);
        assert_eq!(std::fs::read_to_string(&p.real).unwrap(), "given");
        assert_eq!(std::fs::read_to_string(&private).unwrap(), "private");
    }
    // Over the most the caller carries.
    let p = place();
    unfinished(&p, Kind::Keychain);
    let recovered = recover(
        &p.state,
        &p.leftover,
        Kind::Keychain,
        3,
        || Held::Is(digest(b"given")),
        |_| panic!("nothing is put"),
    );
    assert_eq!(was(recovered), Was::Nothing);
}

#[test]
fn with_no_note_of_what_the_run_was_given_nothing_goes_back() {
    let p = place();
    std::fs::write(&p.leftover, "renewed").unwrap();
    assert_eq!(file(&p), Was::Nothing);
    assert_eq!(keychain(&p, Some(b"given")), (Was::Nothing, None));
    // A note for the other kind of sign-in, or one that can't be read.
    remember(&p.state, Kind::Keychain, Some(digest(b"given"))).unwrap();
    assert_eq!(file(&p), Was::Nothing);
    assert_eq!(recorded_given(&p.state, Kind::File), None);
    assert_eq!(
        recorded_given(&p.state, Kind::Keychain),
        Some(digest(b"given"))
    );
    std::fs::write(p.state.join(RECORD), "keychain zz\n").unwrap();
    assert_eq!(keychain(&p, Some(b"given")), (Was::Nothing, None));
    assert_eq!(std::fs::read_to_string(&p.real).unwrap(), "given");
}

#[test]
fn the_note_holds_a_digest_only_and_goes_when_forgotten() {
    let p = place();
    remember(&p.state, Kind::File, Some(digest(b"given"))).unwrap();
    let note = std::fs::read_to_string(p.state.join(RECORD)).unwrap();
    assert!(
        note.starts_with("file ") && !note.contains("given"),
        "{note}"
    );
    assert_eq!(recorded(&p.state), Some((Kind::File, digest(b"given"))));
    forget(&p.state).unwrap();
    assert!(!p.state.join(RECORD).exists());
    forget(&p.state).unwrap();
    // Nothing known leaves no note.
    remember(&p.state, Kind::File, Some(digest(b"given"))).unwrap();
    remember(&p.state, Kind::File, None).unwrap();
    assert!(!p.state.join(RECORD).exists());
}

/// A run given a copy of the person's sign-in, as on Linux: the copy where
/// the agent looks, and the note beside the conversation's other records.
fn given(p: &Place) -> Given {
    give(&p.state.join(RECORD), &p.real, &p.leftover, Shape::Whole)
        .unwrap()
        .expect("signed in")
}
fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap()
}

#[test]
fn a_run_is_given_a_copy_of_its_own_and_its_renewal_goes_back_at_the_end() {
    let p = place();
    let run = given(&p);
    assert_eq!(run.copy(), p.leftover);
    let copy = std::fs::symlink_metadata(&p.leftover).unwrap();
    assert!(copy.is_file(), "a plain file, not a link to the person's");
    assert_eq!(copy.permissions().mode() & 0o777, 0o600);
    assert_eq!(read(&p.leftover), "given");
    assert_eq!(recorded(&p.state), Some((Kind::File, digest(b"given"))));

    // Renewed as Codex and Claude Code do it: a new file renamed over the old.
    let staged = p.state.join("native/.auth-renewing");
    std::fs::write(&staged, "renewed").unwrap();
    std::fs::rename(&staged, &p.leftover).unwrap();
    run.finish().unwrap();
    assert_eq!(read(&p.real), "renewed");
    assert!(!p.leftover.exists(), "the copy goes once it is back");
    assert_eq!(recorded(&p.state), None);

    // Written in place.
    let run = given(&p);
    assert_eq!(read(&p.leftover), "renewed");
    std::fs::write(&p.leftover, "renewed again").unwrap();
    run.finish().unwrap();
    assert_eq!(read(&p.real), "renewed again");

    // Not renewed, removed, or emptied: the person's stays as it is.
    for agent in [
        |_: &Path| {},
        |copy: &Path| std::fs::remove_file(copy).unwrap(),
        |copy: &Path| std::fs::write(copy, "").unwrap(),
    ] {
        let run = given(&p);
        agent(&p.leftover);
        run.finish().unwrap();
        assert_eq!(read(&p.real), "renewed again");
        assert!(!p.leftover.exists());
        assert_eq!(recorded(&p.state), None);
    }
}

#[test]
fn a_sign_in_the_person_changed_during_the_run_is_never_written_over() {
    let p = place();
    let run = given(&p);
    std::fs::write(&p.leftover, "the run's").unwrap();
    std::fs::write(&p.real, "signed in again").unwrap();
    run.finish().unwrap();
    assert_eq!(read(&p.real), "signed in again");
    assert!(!p.leftover.exists());

    // Signed out meanwhile: it stays signed out.
    let run = given(&p);
    std::fs::write(&p.leftover, "the run's").unwrap();
    std::fs::remove_file(&p.real).unwrap();
    run.finish().unwrap();
    assert!(!p.real.exists());
    assert!(!p.leftover.exists());
}

#[test]
fn a_link_or_second_name_the_agent_leaves_for_its_sign_in_is_never_followed() {
    let private = |p: &Place| p.outside.join("private");
    let plants: [fn(&Place); 3] = [
        |p| symlink(p.outside.join("private"), &p.leftover).unwrap(),
        |p| std::fs::hard_link(p.outside.join("private"), &p.leftover).unwrap(),
        // A link to the person's own file, which the run could then write.
        |p| symlink(&p.real, &p.leftover).unwrap(),
    ];
    for plant in plants {
        let p = place();
        let run = given(&p);
        std::fs::remove_file(&p.leftover).unwrap();
        plant(&p);
        run.finish().unwrap();
        assert_eq!(read(&p.real), "given");
        assert!(std::fs::symlink_metadata(&p.real).unwrap().is_file());
        assert_eq!(read(&private(&p)), "private");
        assert!(
            std::fs::symlink_metadata(&p.leftover).is_err(),
            "taken away"
        );

        // Left by an unfinished run: not read, not carried, and replaced
        // by a copy rather than written through.
        plant(&p);
        remember(&p.state, Kind::File, Some(digest(b"given"))).unwrap();
        let run = given(&p);
        assert!(std::fs::symlink_metadata(&p.leftover).unwrap().is_file());
        assert_eq!(read(&p.leftover), "given");
        assert_eq!(read(&private(&p)), "private");
        assert_eq!(read(&p.real), "given");
        run.finish().unwrap();
    }

    // A folder in its place, with things in it, is moved aside: it can't
    // stop the conversation's runs, and nothing in it is read.
    let p = place();
    std::fs::create_dir(&p.leftover).unwrap();
    std::fs::write(p.leftover.join("inside"), "the agent's").unwrap();
    let run = given(&p);
    assert_eq!(read(&p.leftover), "given");
    run.finish().unwrap();
    assert_eq!(read(&p.real), "given");
}

#[test]
fn a_renewal_from_a_run_ophio_did_not_finish_is_recovered_by_the_next_run() {
    let p = place();
    let run = given(&p);
    std::fs::write(&p.leftover, "renewed").unwrap();
    // Øphio stops: the run never ends.
    drop(run);
    assert_eq!(read(&p.real), "given");

    let next = given(&p);
    assert_eq!(read(&p.real), "renewed");
    assert_eq!(read(&p.leftover), "renewed");
    assert_eq!(recorded(&p.state), Some((Kind::File, digest(b"renewed"))));
    std::fs::write(&p.leftover, "renewed again").unwrap();
    next.finish().unwrap();
    assert_eq!(read(&p.real), "renewed again");

    // Signed in again before the next run: the leftover is dropped, and the
    // next run is given the person's new sign-in.
    let run = given(&p);
    std::fs::write(&p.leftover, "stale").unwrap();
    drop(run);
    std::fs::write(&p.real, "signed in again").unwrap();
    let next = given(&p);
    assert_eq!(read(&p.real), "signed in again");
    assert_eq!(read(&p.leftover), "signed in again");
    next.finish().unwrap();

    // Signed out before the next run: nothing is given, and what the
    // unfinished run left doesn't keep the agent signed in.
    let run = given(&p);
    std::fs::write(&p.leftover, "stale").unwrap();
    drop(run);
    std::fs::remove_file(&p.real).unwrap();
    assert!(
        give(&p.state.join(RECORD), &p.real, &p.leftover, Shape::Whole)
            .unwrap()
            .is_none()
    );
    assert!(!p.leftover.exists());
    assert!(!p.real.exists());
    assert_eq!(recorded(&p.state), None);
}

/// The person's folder can't take it yet: the renewal stays as the
/// conversation's, and the next run is given it and tries again.
#[test]
fn a_renewal_that_cant_go_back_yet_stays_for_the_next_run() {
    let p = place();
    let run = given(&p);
    std::fs::write(&p.leftover, "renewed").unwrap();
    let config = p.real.parent().unwrap();
    std::fs::set_permissions(config, std::fs::Permissions::from_mode(0o555)).unwrap();
    let ended = run.finish();
    let next = given(&p);
    std::fs::set_permissions(config, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(ended.is_err());
    assert_eq!(read(&p.real), "given");
    assert_eq!(read(&p.leftover), "renewed", "kept as the next run's own");
    assert_eq!(recorded(&p.state), Some((Kind::File, digest(b"given"))));
    next.finish().unwrap();
    assert_eq!(read(&p.real), "renewed");
}

#[test]
fn a_person_with_no_sign_in_is_given_none_and_the_agents_own_stays() {
    let p = place();
    std::fs::remove_file(&p.real).unwrap();
    // Signed in inside the conversation, with no note of a sign-in given.
    std::fs::write(&p.leftover, "the conversation's own").unwrap();
    assert!(
        give(&p.state.join(RECORD), &p.real, &p.leftover, Shape::Whole)
            .unwrap()
            .is_none()
    );
    assert_eq!(read(&p.leftover), "the conversation's own");
    assert!(!p.real.exists(), "never carried out");
    // A person's sign-in reached by a link, or with a second name, isn't read.
    std::fs::write(p.outside.join("elsewhere"), "linked").unwrap();
    symlink(p.outside.join("elsewhere"), &p.real).unwrap();
    assert!(give(&p.state.join(RECORD), &p.real, &p.leftover, Shape::Whole).is_err());
    std::fs::remove_file(&p.real).unwrap();
    std::fs::hard_link(p.outside.join("elsewhere"), &p.real).unwrap();
    assert!(give(&p.state.join(RECORD), &p.real, &p.leftover, Shape::Whole).is_err());
}

/// Two conversations given the same sign-in both renew it and end at once:
/// one renewal lands whole, the other is dropped rather than written over
/// it, and the file is never anything else.
#[test]
fn two_runs_ending_at_once_never_lose_the_file_or_mix_their_renewals() {
    for round in 0..20 {
        let p = place();
        let other = p.state.join("other");
        std::fs::create_dir_all(other.join("native")).unwrap();
        let first = given(&p);
        let second = give(
            &other.join(RECORD),
            &p.real,
            &other.join("native/auth.json"),
            Shape::Whole,
        )
        .unwrap()
        .unwrap();
        let first_renewal = format!("first {round} {}", "x".repeat(4096));
        let second_renewal = format!("second {round} {}", "y".repeat(4096));
        std::fs::write(&p.leftover, &first_renewal).unwrap();
        std::fs::write(other.join("native/auth.json"), &second_renewal).unwrap();
        let barrier = std::sync::Barrier::new(2);
        let (a, b) = std::thread::scope(|scope| {
            let a = scope.spawn(|| {
                barrier.wait();
                put_back(
                    &p.real,
                    first.began(),
                    first_renewal.as_bytes(),
                    Shape::Whole,
                )
                .unwrap()
            });
            let b = scope.spawn(|| {
                barrier.wait();
                put_back(
                    &p.real,
                    second.began(),
                    second_renewal.as_bytes(),
                    Shape::Whole,
                )
                .unwrap()
            });
            (a.join().unwrap(), b.join().unwrap())
        });
        let (a, b) = (matches!(a, Put::Back(_)), matches!(b, Put::Back(_)));
        assert!(a != b, "exactly one goes back");
        let now = read(&p.real);
        assert_eq!(&now, if a { &first_renewal } else { &second_renewal });
        // Nothing staged is left beside it.
        let names: Vec<_> = std::fs::read_dir(p.real.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, ["auth.json"]);
        // Their ends, once the race is settled, change nothing more.
        first.finish().unwrap();
        second.finish().unwrap();
        assert_eq!(read(&p.real), now);
    }
}

/// The person's sign-in file for `shape`, holding `person`, and a place for
/// a conversation's run to be given its part of it.
fn signed_in(shape: Shape, person: &[u8]) -> Place {
    let p = place();
    let real = match shape {
        Shape::Claude => {
            let config = p.real.parent().unwrap().with_file_name(".claude");
            std::fs::create_dir_all(&config).unwrap();
            config.join(".credentials.json")
        }
        _ => p.real.clone(),
    };
    std::fs::write(&real, person).unwrap();
    let leftover = p.state.join("native").join(real.file_name().unwrap());
    Place {
        real,
        leftover,
        ..p
    }
}
/// Another conversation's run given the same sign-in.
fn other_run(p: &Place, name: &str, shape: Shape) -> (Given, PathBuf) {
    let other = p.state.with_file_name(name);
    std::fs::create_dir_all(other.join("native")).unwrap();
    let copy = other.join("native").join(p.real.file_name().unwrap());
    let run = give(&other.join(RECORD), &p.real, &copy, shape)
        .unwrap()
        .unwrap();
    (run, copy)
}
fn json(bytes: &[u8]) -> serde_json::Value {
    serde_json::from_slice(bytes).unwrap()
}
fn json_at(path: &Path) -> serde_json::Value {
    json(&std::fs::read(path).unwrap())
}

#[test]
fn a_claude_run_holds_only_its_own_sign_in_and_its_renewal_keeps_the_persons_others() {
    use shape::fixtures::*;
    let p = signed_in(Shape::Claude, &claude("a"));
    let run = give(&p.state.join(RECORD), &p.real, &p.leftover, Shape::Claude)
        .unwrap()
        .unwrap();
    assert_eq!(json_at(&p.leftover), json(&claude_renewed("a")));
    assert!(
        !read(&p.leftover).contains("mcp"),
        "no other sign-in is given"
    );
    std::fs::write(&p.leftover, claude_renewed("b")).unwrap();
    run.finish().unwrap();
    let now = json_at(&p.real);
    assert_eq!(now["claudeAiOauth"], claude_own("b"));
    assert_eq!(now["mcpOAuth"], json(&claude("a"))["mcpOAuth"]);
    assert!(!p.leftover.exists());

    // Not renewed, and Øphio stopped: what was given isn't taken for a
    // renewal, which would have dropped the person's other sign-ins.
    let person = std::fs::read(&p.real).unwrap();
    let run = give(&p.state.join(RECORD), &p.real, &p.leftover, Shape::Claude)
        .unwrap()
        .unwrap();
    drop(run);
    let next = give(&p.state.join(RECORD), &p.real, &p.leftover, Shape::Claude)
        .unwrap()
        .unwrap();
    assert_eq!(std::fs::read(&p.real).unwrap(), person);
    next.finish().unwrap();
    assert_eq!(std::fs::read(&p.real).unwrap(), person);
}

#[test]
fn a_sign_in_for_another_account_never_goes_back_and_doesnt_outlive_the_run() {
    use shape::fixtures::*;
    let person = codex("acct", "u", "a");
    let p = signed_in(Shape::Codex, &person);
    let run = give(&p.state.join(RECORD), &p.real, &p.leftover, Shape::Codex)
        .unwrap()
        .unwrap();
    std::fs::write(&p.leftover, codex("someone else's", "v", "x")).unwrap();
    run.sync().unwrap();
    assert_eq!(std::fs::read(&p.real).unwrap(), person);
    run.finish().unwrap();
    assert_eq!(std::fs::read(&p.real).unwrap(), person);
    assert!(!p.leftover.exists());

    // Left by a run Øphio didn't finish: not taken back either, and the next
    // run is given the person's own.
    let run = give(&p.state.join(RECORD), &p.real, &p.leftover, Shape::Codex)
        .unwrap()
        .unwrap();
    std::fs::write(&p.leftover, codex("someone else's", "v", "x")).unwrap();
    drop(run);
    let next = give(&p.state.join(RECORD), &p.real, &p.leftover, Shape::Codex)
        .unwrap()
        .unwrap();
    assert_eq!(std::fs::read(&p.real).unwrap(), person);
    assert_eq!(std::fs::read(&p.leftover).unwrap(), person);
    next.finish().unwrap();

    // A renewal of the person's own account goes back, mid-run.
    let run = give(&p.state.join(RECORD), &p.real, &p.leftover, Shape::Codex)
        .unwrap()
        .unwrap();
    std::fs::write(&p.leftover, codex("acct", "u", "b")).unwrap();
    run.sync().unwrap();
    assert_eq!(
        json_at(&p.real)["tokens"],
        json(&codex("acct", "u", "b"))["tokens"]
    );
    run.finish().unwrap();
}

/// Claude Code renews every few hours, and each renewal token works once.
/// Runs in two conversations at once, each renewing in turn, are each handed
/// the other's renewal mid-run, so neither is left holding a used one; and
/// when both renew at once, the first to land wins and the other run is
/// handed it.
#[test]
fn long_runs_in_two_conversations_hand_each_other_their_renewals() {
    use shape::fixtures::*;
    let p = signed_in(Shape::Claude, &claude("a"));
    let first = give(&p.state.join(RECORD), &p.real, &p.leftover, Shape::Claude)
        .unwrap()
        .unwrap();
    let (second, second_copy) = other_run(&p, "second", Shape::Claude);
    let mcp = json(&claude("a"))["mcpOAuth"].clone();
    for (round, renews) in ["b", "c", "d", "e"].into_iter().enumerate() {
        let (renewing, copy, other, other_copy) = if round % 2 == 0 {
            (&first, &p.leftover, &second, &second_copy)
        } else {
            (&second, &second_copy, &first, &p.leftover)
        };
        std::fs::write(copy, claude_renewed(renews)).unwrap();
        renewing.sync().unwrap();
        other.sync().unwrap();
        assert_eq!(json_at(&p.real)["claudeAiOauth"], claude_own(renews));
        assert_eq!(json_at(&p.real)["mcpOAuth"], mcp);
        assert_eq!(
            json_at(other_copy),
            json(&claude_renewed(renews)),
            "{round}"
        );
        // Looking again changes nothing.
        renewing.sync().unwrap();
        assert_eq!(json_at(copy), json(&claude_renewed(renews)));
    }
    // Both renew before either is looked at.
    std::fs::write(&p.leftover, claude_renewed("first's")).unwrap();
    std::fs::write(&second_copy, claude_renewed("second's")).unwrap();
    first.sync().unwrap();
    second.sync().unwrap();
    assert_eq!(json_at(&p.real)["claudeAiOauth"], claude_own("first's"));
    assert_eq!(json_at(&second_copy), json(&claude_renewed("first's")));
    // The person signs in again meanwhile: both runs are handed it.
    std::fs::write(&p.real, claude("again")).unwrap();
    first.sync().unwrap();
    second.sync().unwrap();
    for copy in [&p.leftover, &second_copy] {
        assert_eq!(json_at(copy), json(&claude_renewed("again")));
    }
    first.finish().unwrap();
    second.finish().unwrap();
    assert_eq!(
        json(&std::fs::read(&p.real).unwrap()),
        json(&claude("again"))
    );
    // A run's note says what it holds, so one Øphio stops mid-run is carried
    // back by what was renewed since its last look, not before.
    let run = give(&p.state.join(RECORD), &p.real, &p.leftover, Shape::Claude)
        .unwrap()
        .unwrap();
    std::fs::write(&p.leftover, claude_renewed("f")).unwrap();
    run.sync().unwrap();
    std::fs::write(&p.leftover, claude_renewed("g")).unwrap();
    drop(run);
    let next = give(&p.state.join(RECORD), &p.real, &p.leftover, Shape::Claude)
        .unwrap()
        .unwrap();
    assert_eq!(json_at(&p.real)["claudeAiOauth"], claude_own("g"));
    assert_eq!(json_at(&p.leftover), json(&claude_renewed("g")));
    next.finish().unwrap();
}

#[test]
fn a_watched_run_keeps_in_step_until_it_ends() {
    use shape::fixtures::*;
    let p = signed_in(Shape::Claude, &claude("a"));
    let mut run = give(&p.state.join(RECORD), &p.real, &p.leftover, Shape::Claude)
        .unwrap()
        .unwrap();
    run.watch(std::time::Duration::from_millis(10));
    let until = |done: &dyn Fn() -> bool| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while !done() {
            assert!(std::time::Instant::now() < deadline, "never in step");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    };
    std::fs::write(&p.leftover, claude_renewed("b")).unwrap();
    until(&|| json_at(&p.real)["claudeAiOauth"] == claude_own("b"));
    std::fs::write(&p.real, claude("c")).unwrap();
    until(&|| json_at(&p.leftover) == json(&claude_renewed("c")));
    run.finish().unwrap();
    // Ended: the person's file changing again brings nothing back.
    std::fs::write(&p.real, claude("d")).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(100));
    assert!(!p.leftover.exists());
    assert!(!p.state.join(RECORD).exists());
}

#[test]
fn the_note_keeps_what_was_placed_and_the_persons_file() {
    let p = place();
    let note = Note {
        kind: Kind::File,
        began: digest(b"person"),
        placed: digest(b"given"),
        real: Some(p.real.clone()),
    };
    remember_at(&p.state.join(RECORD), &note).unwrap();
    assert_eq!(recorded_at(&p.state.join(RECORD)), Some(note));
    // As older notes were: one digest, for both.
    std::fs::write(
        p.state.join(RECORD),
        format!("file {}\n", hex(&digest(b"x"))),
    )
    .unwrap();
    let old = recorded_at(&p.state.join(RECORD)).unwrap();
    assert_eq!(
        (old.began, old.placed, old.real),
        (digest(b"x"), digest(b"x"), None)
    );
    // Anything else isn't a note.
    for broken in [
        format!("file {} {} extra\n", hex(&digest(b"x")), hex(&digest(b"y"))),
        format!("file {}\nrelative/path\n", hex(&digest(b"x"))),
        format!("file {}\n/a\n/b\n", hex(&digest(b"x"))),
    ] {
        std::fs::write(p.state.join(RECORD), broken).unwrap();
        assert_eq!(recorded_at(&p.state.join(RECORD)), None);
    }
}

/// Øphio stopped mid-run: as it starts again, the run's renewal goes back and
/// no copy of the person's sign-in waits for a conversation that may never
/// run again.
#[cfg(target_os = "linux")]
#[test]
fn a_sign_in_a_run_left_when_ophio_stopped_is_settled_at_the_next_start() {
    use shape::fixtures::*;
    let p = signed_in(Shape::Claude, &claude("a"));
    let run = give(&p.state.join(RECORD), &p.real, &p.leftover, Shape::Claude)
        .unwrap()
        .unwrap();
    std::fs::write(&p.leftover, claude_renewed("b")).unwrap();
    drop(run);
    settle(&p.state).unwrap();
    assert_eq!(json_at(&p.real)["claudeAiOauth"], claude_own("b"));
    assert_eq!(json_at(&p.real)["mcpOAuth"], json(&claude("a"))["mcpOAuth"]);
    assert!(!p.leftover.exists());
    assert!(!p.state.join(RECORD).exists());
    settle(&p.state).unwrap();

    // Not renewed: the copy simply goes.
    let person = codex("acct", "u", "a");
    let p = signed_in(Shape::Codex, &person);
    drop(give(&p.state.join(RECORD), &p.real, &p.leftover, Shape::Codex).unwrap());
    settle(&p.state).unwrap();
    assert_eq!(std::fs::read(&p.real).unwrap(), person);
    assert!(!p.leftover.exists());
    assert!(!p.state.join(RECORD).exists());

    // It can't go back yet: kept for the next start or run.
    let run = give(&p.state.join(RECORD), &p.real, &p.leftover, Shape::Codex)
        .unwrap()
        .unwrap();
    std::fs::write(&p.leftover, codex("acct", "u", "b")).unwrap();
    drop(run);
    let config = p.real.parent().unwrap();
    std::fs::set_permissions(config, std::fs::Permissions::from_mode(0o555)).unwrap();
    let settled = settle(&p.state);
    std::fs::set_permissions(config, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(settled.is_err());
    assert_eq!(std::fs::read(&p.leftover).unwrap(), codex("acct", "u", "b"));
    settle(&p.state).unwrap();
    assert_eq!(
        json_at(&p.real)["tokens"],
        json(&codex("acct", "u", "b"))["tokens"]
    );

    // A note from before the person's file was noted is the next run's.
    let p = place();
    unfinished(&p, Kind::File);
    settle(&p.state).unwrap();
    assert_eq!(read(&p.leftover), "renewed");
    assert!(p.state.join(RECORD).exists());
}

/// The person's Claude Code rewrites its MCP sign-ins, in the same file,
/// while a run's renewal waits to go back: the renewal still goes back, with
/// the person's new MCP sign-ins kept, and the run isn't handed back the
/// renewal token it already used.
#[test]
fn a_renewal_goes_back_though_the_persons_other_sign_ins_changed_meanwhile() {
    use shape::fixtures::*;
    let mcp_changed = || {
        let mut person = json(&claude("a"));
        person["mcpOAuth"] = serde_json::json!({"new server": {"accessToken": "mcp-new"}});
        person.to_string().into_bytes()
    };
    let p = signed_in(Shape::Claude, &claude("a"));
    let run = give(&p.state.join(RECORD), &p.real, &p.leftover, Shape::Claude)
        .unwrap()
        .unwrap();
    std::fs::write(&p.leftover, claude_renewed("b")).unwrap();
    std::fs::write(&p.real, mcp_changed()).unwrap();
    run.sync().unwrap();
    assert_eq!(json_at(&p.real)["claudeAiOauth"], claude_own("b"));
    assert_eq!(
        json_at(&p.real)["mcpOAuth"],
        json(&mcp_changed())["mcpOAuth"]
    );
    assert_eq!(json_at(&p.leftover), json(&claude_renewed("b")));
    // The MCP sign-ins changing alone hands the run nothing.
    let mut person = json_at(&p.real);
    person["mcpOAuth"] = serde_json::json!({});
    std::fs::write(&p.real, person.to_string()).unwrap();
    run.sync().unwrap();
    assert_eq!(json_at(&p.leftover), json(&claude_renewed("b")));
    run.finish().unwrap();
    assert_eq!(json_at(&p.real)["claudeAiOauth"], claude_own("b"));

    // The same, for a run Øphio stopped before it ended.
    let p = signed_in(Shape::Claude, &claude("a"));
    let run = give(&p.state.join(RECORD), &p.real, &p.leftover, Shape::Claude)
        .unwrap()
        .unwrap();
    std::fs::write(&p.leftover, claude_renewed("b")).unwrap();
    drop(run);
    std::fs::write(&p.real, mcp_changed()).unwrap();
    #[cfg(target_os = "linux")]
    settle(&p.state).unwrap();
    #[cfg(not(target_os = "linux"))]
    drop(give(&p.state.join(RECORD), &p.real, &p.leftover, Shape::Claude).unwrap());
    assert_eq!(json_at(&p.real)["claudeAiOauth"], claude_own("b"));
    assert_eq!(
        json_at(&p.real)["mcpOAuth"],
        json(&mcp_changed())["mcpOAuth"]
    );
}

/// What the agent left differs from what it was given only outside its
/// sign-in: it is settled as it is, not offered again every look, and a run
/// Øphio stopped with one is settled as Øphio starts.
#[test]
fn a_copy_changed_only_outside_its_sign_in_is_settled() {
    use shape::fixtures::*;
    let mut planted = json(&claude_renewed("a"));
    planted["mcpOAuth"] = serde_json::json!({"its own": {"accessToken": "x"}});
    let planted = planted.to_string().into_bytes();
    let p = signed_in(Shape::Claude, &claude("a"));
    let person = std::fs::read(&p.real).unwrap();
    let run = give(&p.state.join(RECORD), &p.real, &p.leftover, Shape::Claude)
        .unwrap()
        .unwrap();
    std::fs::write(&p.leftover, &planted).unwrap();
    run.sync().unwrap();
    assert_eq!(std::fs::read(&p.real).unwrap(), person, "nothing written");
    let note = recorded_at(&p.state.join(RECORD)).unwrap();
    assert_eq!(note.placed, digest(&planted), "taken as settled");
    run.sync().unwrap();
    assert_eq!(std::fs::read(&p.leftover).unwrap(), planted);
    run.finish().unwrap();
    assert_eq!(std::fs::read(&p.real).unwrap(), person);

    // Left by a run Øphio stopped, before it looked: settled at the start.
    #[cfg(target_os = "linux")]
    for (shape, person, left) in [
        (Shape::Claude, claude("a"), planted.clone()),
        (
            Shape::Codex,
            codex("acct", "u", "a"),
            serde_json::to_vec_pretty(&json(&codex("acct", "u", "a"))).unwrap(),
        ),
    ] {
        let p = signed_in(shape, &person);
        let run = give(&p.state.join(RECORD), &p.real, &p.leftover, shape)
            .unwrap()
            .unwrap();
        std::fs::write(&p.leftover, &left).unwrap();
        drop(run);
        settle(&p.state).unwrap();
        assert_eq!(std::fs::read(&p.real).unwrap(), person);
        assert!(!p.leftover.exists());
        assert!(!p.state.join(RECORD).exists());
    }
}

/// A helper is kept in step like a chat, so it may be handed a renewal
/// another run made: every sign-in its copy held is kept, for its answer to
/// be cleared of.
#[test]
fn a_remembering_run_keeps_every_sign_in_its_copy_held() {
    use shape::fixtures::*;
    let p = signed_in(Shape::Claude, &claude("a"));
    let helper = give(&p.state.join(RECORD), &p.real, &p.leftover, Shape::Claude)
        .unwrap()
        .unwrap();
    assert!(helper.held().is_empty(), "kept only when asked");
    helper.remember();
    let (chat, chat_copy) = other_run(&p, "chat", Shape::Claude);
    std::fs::write(&chat_copy, claude_renewed("b")).unwrap();
    chat.sync().unwrap();
    helper.sync().unwrap();
    assert_eq!(json_at(&p.leftover), json(&claude_renewed("b")));
    std::fs::write(&p.leftover, claude_renewed("c")).unwrap();
    helper.sync().unwrap();
    assert_eq!(json_at(&p.real)["claudeAiOauth"], claude_own("c"));
    let held: Vec<_> = helper.held().iter().map(|held| json(held)).collect();
    assert_eq!(
        held,
        ["a", "b", "c"].map(|mark| json(&claude_renewed(mark))),
        "given, handed, and renewed"
    );
    chat.finish().unwrap();
    helper.finish().unwrap();
}
