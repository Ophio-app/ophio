// SPDX-License-Identifier: Apache-2.0
//! A sign-in the agent renewed during a run, on its way back to the person's.
//!
//! A renewed sign-in waits in the conversation's own folder until the end of
//! the run carries it back. If Øphio stops first, the next run in that
//! conversation carries it back before it sets up, under the same rule: only
//! over the sign-in the unfinished run was given. What that was is kept here,
//! as a digest only, beside the record of shared places and out of the
//! agent's reach. One that can't go back yet stays as that run's own sign-in,
//! with the note as it was, and its end tries again.
//!
//! On Linux a run is given a copy of its part of the person's sign-in file,
//! see [`give`] and [`Shape`], and the person's file is never reachable from
//! the sandbox. While the run lasts the two are kept in step, see
//! [`Given::watch`], so runs in other conversations that renew the same
//! sign-in hand each other the newest. On a Mac the run reaches the person's
//! file by a link, and a program that replaces the link leaves its renewal in
//! the same place.

use std::{
    io::{self, Write},
    path::Path,
};

#[path = "sign_in_shape.rs"]
pub mod shape;
pub use shape::Shape;

/// Which sign-in the last run in this conversation was given, by its digest.
pub const RECORD: &str = "sign-in-given";
/// The most of a sign-in that is read; a bigger one isn't a sign-in.
const LIMIT: u64 = 1 << 20;

/// Where a run's sign-in came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A file in the agent's settings folder, reached by a link.
    File,
    /// Claude Code's entry in the login keychain, copied into a file.
    Keychain,
}
impl Kind {
    fn word(self) -> &'static str {
        match self {
            Kind::File => "file",
            Kind::Keychain => "keychain",
        }
    }
}

pub type Digest = [u8; 32];

pub fn digest(bytes: &[u8]) -> Digest {
    use sha2::Digest as _;
    sha2::Sha256::digest(bytes).into()
}

/// A regular file with one name, reached through no link, and no bigger than
/// a sign-in can be. Anything else is refused, so nothing the agent left is
/// followed: a link or a second name for a private file would carry that file
/// out to where the person's sign-in is kept.
pub fn read_own(path: &Path) -> io::Result<Vec<u8>> {
    read_at_most(path, LIMIT)
}

/// [`read_own`], for a sign-in no bigger than `most` bytes.
pub fn read_at_most(path: &Path, most: u64) -> io::Result<Vec<u8>> {
    let file = crate::sys::history_file(path, false)?;
    let mut bytes = Vec::new();
    io::Read::read_to_end(&mut io::Read::take(file, most + 1), &mut bytes)?;
    if bytes.len() as u64 > most {
        return Err(io::Error::other("too big to be a sign-in"));
    }
    Ok(bytes)
}

/// What the note says a run was given.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Note {
    kind: Kind,
    /// The person's sign-in, by its digest.
    began: Digest,
    /// What was put where the agent looks, by its digest: the same, unless
    /// the run was given only part of the person's sign-in.
    placed: Digest,
    /// The person's sign-in file, so a renewal can go back before the
    /// conversation runs again. Not written for a Mac's run.
    real: Option<std::path::PathBuf>,
}

/// Notes which sign-in this run was given, replacing the last run's note.
/// Nothing known (`None`) leaves no note.
#[cfg(any(target_os = "macos", test))]
pub fn remember(state: &Path, kind: Kind, given: Option<Digest>) -> io::Result<()> {
    let note = state.join(RECORD);
    let Some(given) = given else {
        return forget_at(&note);
    };
    remember_at(
        &note,
        &Note {
            kind,
            began: given,
            placed: given,
            real: None,
        },
    )
}

fn hex(digest: &Digest) -> String {
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// [`remember`], in the note at `note`: the kind and digests on its first
/// line, and the person's file, if it is known, on the second.
fn remember_at(at: &Path, note: &Note) -> io::Result<()> {
    let mut text = format!("{} {}", note.kind.word(), hex(&note.began));
    if note.placed != note.began {
        text.push(' ');
        text.push_str(&hex(&note.placed));
    }
    text.push('\n');
    if let Some(real) = note.real.as_deref().and_then(Path::to_str)
        && real.starts_with('/')
        && !real.contains('\n')
    {
        text.push_str(real);
        text.push('\n');
    }
    crate::sys::replace_history(at, |file| file.write_all(text.as_bytes()))
}

/// Removes the note once the run's sign-in is settled.
#[cfg(any(target_os = "macos", test))]
pub fn forget(state: &Path) -> io::Result<()> {
    forget_at(&state.join(RECORD))
}

fn forget_at(note: &Path) -> io::Result<()> {
    match std::fs::remove_file(note) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

#[cfg(test)]
fn recorded(state: &Path) -> Option<(Kind, Digest)> {
    recorded_at(&state.join(RECORD)).map(|note| (note.kind, note.began))
}

fn unhex(hex: &str) -> Option<Digest> {
    if hex.len() != 64 {
        return None;
    }
    let mut digest = [0; 32];
    for (i, byte) in digest.iter_mut().enumerate() {
        *byte = u8::from_str_radix(hex.get(i * 2..i * 2 + 2)?, 16).ok()?;
    }
    Some(digest)
}

fn recorded_at(note: &Path) -> Option<Note> {
    let text = String::from_utf8(read_own(note).ok()?).ok()?;
    let mut lines = text.lines();
    let mut words = lines.next()?.split(' ');
    let word = words.next()?;
    let kind = [Kind::File, Kind::Keychain]
        .into_iter()
        .find(|k| k.word() == word)?;
    let began = unhex(words.next()?)?;
    let placed = match words.next() {
        Some(hex) => unhex(hex)?,
        None => began,
    };
    let real = match lines.next() {
        Some(real) if real.starts_with('/') => Some(real.into()),
        Some(_) => return None,
        None => None,
    };
    if words.next().is_some() || lines.next().is_some() {
        return None;
    }
    Some(Note {
        kind,
        began,
        placed,
        real,
    })
}

/// The kind of sign-in the note says the last run was given, if there is one.
#[cfg(target_os = "macos")]
pub fn recorded_kind(state: &Path) -> Option<Kind> {
    recorded_at(&state.join(RECORD)).map(|note| note.kind)
}

/// The digest of the sign-in the note says the last run was given, if it
/// was of this `kind`.
#[cfg(any(target_os = "macos", test))]
pub fn recorded_given(state: &Path, kind: Kind) -> Option<Digest> {
    recorded_at(&state.join(RECORD)).and_then(|note| (note.kind == kind).then_some(note.began))
}

/// What the person's own sign-in is now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Held {
    /// This one, by its digest.
    Is(Digest),
    /// None: signed out, or the file removed.
    Gone,
    /// It couldn't be read, so whether it changed isn't known.
    Unknown,
}

/// What became of a sign-in an unfinished run renewed.
#[derive(Debug)]
pub enum Recovered {
    /// Nothing to carry back: no note of a run given this kind of sign-in,
    /// nothing renewed at `leftover`, the person's sign-in changed since
    /// (signed in again, or out), or what was left isn't a renewal of the
    /// sign-in the run was given. What is at `leftover` is the caller's to
    /// clear.
    Nothing,
    /// Carried back: the person's sign-in is now this.
    Back(Vec<u8>),
    /// Still owed: `put` failed, or the person's sign-in couldn't be read to
    /// tell. The renewed sign-in stays at `leftover` as the next run's own,
    /// the note stays as it is, and that run's end tries again over `given`.
    Kept { given: Digest, why: io::Error },
}

/// Carries back a renewed sign-in an unfinished run left at `leftover`, before
/// the next run clears that place. It goes back only if the note says the
/// unfinished run was given a sign-in of this `kind`, and `held`, the person's
/// sign-in now, is still the one it was given: one signed in again or signed
/// out since stays as it is. A link, a second name, an empty file, one bigger
/// than `most` bytes, or no note, carries nothing.
#[cfg(any(target_os = "macos", test))]
pub fn recover(
    state: &Path,
    leftover: &Path,
    kind: Kind,
    most: u64,
    held: impl FnOnce() -> Held,
    put: impl FnOnce(&[u8]) -> io::Result<()>,
) -> Recovered {
    recover_at(
        &state.join(RECORD),
        leftover,
        kind,
        most,
        held,
        |_, renewed| put(renewed).map(|()| Some(renewed.to_vec())),
    )
}

/// [`recover`], by the note at `note`; `put` is told what the run was given,
/// and says what the person's sign-in is now, or `None` when it refuses what
/// the run left.
fn recover_at(
    note: &Path,
    leftover: &Path,
    kind: Kind,
    most: u64,
    held: impl FnOnce() -> Held,
    put: impl FnOnce(Digest, &[u8]) -> io::Result<Option<Vec<u8>>>,
) -> Recovered {
    let Some(Note {
        kind: was,
        began: given,
        placed,
        ..
    }) = recorded_at(note)
    else {
        return Recovered::Nothing;
    };
    if was != kind {
        return Recovered::Nothing;
    }
    let Ok(renewed) = read_at_most(leftover, most) else {
        return Recovered::Nothing;
    };
    if renewed.is_empty() || digest(&renewed) == placed {
        return Recovered::Nothing;
    }
    match held() {
        Held::Is(now) if now == given => match put(given, &renewed) {
            Ok(Some(now)) => Recovered::Back(now),
            Ok(None) => Recovered::Nothing,
            Err(why) => Recovered::Kept { given, why },
        },
        Held::Is(_) | Held::Gone => Recovered::Nothing,
        Held::Unknown => Recovered::Kept {
            given,
            why: io::Error::other("the sign-in on this computer couldn't be read"),
        },
    }
}

/// The person's sign-in file now. Only its absence is a sign-out.
pub fn held_file(real: &Path) -> Held {
    match read_own(real) {
        Ok(bytes) => Held::Is(digest(&bytes)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Held::Gone,
        Err(_) => Held::Unknown,
    }
}

/// The digest of the run's own part of `person`, the person's sign-in file,
/// by `shape`: what a run is given of it. Only this part is compared to tell
/// whether the person's sign-in changed under a run, so Claude Code writing
/// the person's MCP sign-ins meanwhile doesn't drop a run's renewal. For
/// Codex and a Mac run it is the whole file, as it always was, so notes
/// older runs left read the same.
fn own(person: &[u8], shape: Shape) -> io::Result<Digest> {
    shape.given(person).map(|part| digest(&part))
}

/// [`held_file`], by the run's own part of it.
fn held_own(real: &Path, shape: Shape) -> Held {
    match read_own(real) {
        Ok(bytes) => own(&bytes, shape).map_or(Held::Unknown, Held::Is),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Held::Gone,
        Err(_) => Held::Unknown,
    }
}

/// [`recover`] for a sign-in file of the given `shape`: carried back over
/// `real`.
#[cfg(target_os = "macos")]
pub fn recover_file(state: &Path, leftover: &Path, real: &Path) -> Recovered {
    recover_file_at(&state.join(RECORD), leftover, real, Shape::Whole)
}

fn recover_file_at(note: &Path, leftover: &Path, real: &Path, shape: Shape) -> Recovered {
    recover_at(
        note,
        leftover,
        Kind::File,
        LIMIT,
        || held_own(real, shape),
        |given, renewed| match put_back(real, given, renewed, shape)? {
            Put::Back(now) => Ok(Some(now)),
            // Nothing of the sign-in changed: settled as it is.
            Put::Same => Ok(None),
            Put::Refused(why) => {
                tracing::warn!(%why, "{REFUSED}");
                Ok(None)
            }
            // Changed in the moment since it was read: what the run was
            // given stays its own, and its end decides, by the same rule.
            Put::Moved => Err(io::Error::other("the sign-in on this computer changed")),
        },
    )
}

/// What [`put_back`] did.
#[derive(Debug, PartialEq, Eq)]
pub enum Put {
    /// The renewal went back: the person's sign-in file is now this.
    Back(Vec<u8>),
    /// Nothing went back: the person's file no longer holds what the run
    /// was given, or changed in the moment it was being replaced.
    Moved,
    /// Nothing needed to go back: what the run left holds the sign-in the
    /// person's file holds, and differs, if at all, only outside it.
    Same,
    /// What the run left isn't a renewal of the sign-in it was given.
    Refused(shape::Refused),
}

/// Puts `renewed` into the person's sign-in file at `real`, by `shape`'s
/// rule, but only while that still holds `began`, the digest of the run's
/// part of it when the run was given it (see [`own`]), and says whether it
/// did. The rest of the file may have changed meanwhile, and stays as it is
/// now. One signed in again or signed out since
/// stays as it is, and so does one another conversation's run renewed first:
/// whichever renewal lands first is the person's, and the others are dropped
/// rather than written over it. One that can't be read is an error, as
/// whether it changed isn't known.
///
/// Øphio's runs take turns: the check and the replacement happen under a
/// lock on the folder the file is in, so two runs ending at once can't both
/// find `began` there. The file is replaced whole, by a new one renamed over
/// it, so a reader never sees part of a sign-in, and it is checked once more
/// just before, against a program outside Øphio writing it meanwhile: one
/// that did is [`Put::Moved`], and the next look tries again.
pub fn put_back(real: &Path, began: Digest, renewed: &[u8], shape: Shape) -> io::Result<Put> {
    let folder = real
        .parent()
        .ok_or_else(|| io::Error::other("a sign-in file has a folder"))?;
    // Held until this returns; another of Øphio's runs waits for it.
    let lock = crate::sys::folder(folder)?;
    lock.lock()?;
    let unreadable = || io::Error::other("the sign-in on this computer couldn't be read");
    let person = match read_own(real) {
        Ok(person) => person,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Put::Moved),
        Err(_) => return Err(unreadable()),
    };
    if own(&person, shape).map_err(|_| unreadable())? != began {
        return Ok(Put::Moved);
    }
    let now = match shape.renewal(&person, renewed) {
        Ok(now) => now,
        Err(why) => return Ok(Put::Refused(why)),
    };
    if shape.same(&person, &now) {
        return Ok(Put::Same);
    }
    let read = digest(&person);
    let unchanged = || match held_file(real) {
        Held::Is(now) => Ok(now == read),
        Held::Gone => Ok(false),
        Held::Unknown => Err(unreadable()),
    };
    match crate::sys::replace_history_if(real, |file| file.write_all(&now), unchanged)? {
        true => Ok(Put::Back(now)),
        false => Ok(Put::Moved),
    }
}

/// A sign-in file a run is given as a copy of its own, in the conversation's
/// folder where the agent looks for its sign-in: the part of the person's
/// file its agent signs in with, by its [`Shape`]. The agent can renew it any
/// way it likes, in place or by a new file renamed over it.
///
/// While the run lasts, [`Given::watch`] keeps the copy and the person's file
/// in step: a renewal goes back, checked by the shape's rule, and a sign-in
/// the person's file gained since, from the person or another conversation's
/// run, comes in. Claude Code renews every few hours, and its renewal token
/// works once: a run holding one another run has used since couldn't renew
/// again. [`Given::finish`] carries back the last renewal at the end.
///
/// The person's own folder isn't reached at all: nothing in it but this one
/// file is read, and only by Øphio, outside the sandbox.
#[cfg(any(target_os = "linux", test))]
#[derive(Debug)]
pub struct Given {
    sign_in: std::sync::Arc<Copied>,
    /// Ends [`Given::watch`]'s thread, once dropped.
    watching: Option<std::sync::mpsc::Sender<()>>,
}

#[cfg(any(target_os = "linux", test))]
#[derive(Debug)]
struct Copied {
    /// The copy the agent reads and renews.
    copy: std::path::PathBuf,
    /// The person's own sign-in file.
    real: std::path::PathBuf,
    /// The note of what this run was given, out of the agent's reach.
    note: std::path::PathBuf,
    shape: Shape,
    /// What the person's file held, and what the copy was given, when the
    /// two were last in step.
    at: std::sync::Mutex<At>,
    /// Every sign-in the copy was given or found holding, kept only once
    /// [`Given::remember`] asks, for a helper's answer to be cleared of.
    seen: std::sync::Mutex<Option<Vec<Vec<u8>>>>,
}

#[cfg(any(target_os = "linux", test))]
#[derive(Clone, Copy, Debug)]
struct At {
    /// The run's part of the person's file (see [`own`]).
    began: Digest,
    placed: Digest,
    /// The run ended: nothing more is written for it.
    ended: bool,
}

/// Sets up a run's sign-in: its part of the person's sign-in file at `real`,
/// by `shape`, placed at `copy`, and a note at `note` of what it was, in case
/// Øphio stops before the run ends. Nothing (`None`) when the person isn't
/// signed in.
///
/// A renewal an unfinished run left at `copy` goes back first, by
/// [`recover`]'s rule, and this run is given it. One that can't go back yet
/// stays as this run's own, with the note as it was, and this run's end tries
/// again. When the person signed out since, what an earlier run left at
/// `copy` is removed, so it doesn't keep the agent signed in.
///
/// `copy` must be in a folder of the conversation's own, reached through no
/// link; whatever the agent left at it is replaced, never followed. `note`
/// must be out of the agent's reach. The person's file is read only if it is
/// a plain file with one name; anything else there refuses the run.
#[cfg(any(target_os = "linux", test))]
pub fn give(note: &Path, real: &Path, copy: &Path, shape: Shape) -> io::Result<Option<Given>> {
    let given = |at| Given {
        sign_in: std::sync::Arc::new(Copied {
            copy: copy.to_owned(),
            real: real.to_owned(),
            note: note.to_owned(),
            shape,
            at: std::sync::Mutex::new(at),
            seen: std::sync::Mutex::new(None),
        }),
        watching: None,
    };
    match recover_file_at(note, copy, real, shape) {
        Recovered::Back(now) => {
            let given = given(placed(copy, &now, shape)?.0);
            given.sign_in.noted();
            return Ok(Some(given));
        }
        Recovered::Kept { given: began, why } => {
            tracing::warn!(error = %why, "{KEPT}");
            let placed = recorded_at(note).map_or(began, |note| note.placed);
            return Ok(Some(given(At {
                began,
                placed,
                ended: false,
            })));
        }
        Recovered::Nothing => {}
    }
    match read_own(real) {
        Ok(bytes) => {
            let given = given(placed(copy, &bytes, shape)?.0);
            given.sign_in.noted();
            Ok(Some(given))
        }
        // Signed out: what an earlier run was given doesn't outlive it. A
        // sign-in the agent made of its own here, with none of the person's,
        // stays the conversation's.
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            if recorded_at(note).is_some_and(|note| note.kind == Kind::File) {
                remove(copy)?;
            }
            forget_at(note)?;
            Ok(None)
        }
        // A link that leads nowhere: whether the person signed out can't be
        // told, so what is there stays as it is, note and all.
        Err(_) if !real.exists() => Ok(None),
        Err(e) => Err(e),
    }
}

/// Puts the run's part of `person`, the person's sign-in, at `copy`, and
/// says what it put there.
#[cfg(any(target_os = "linux", test))]
fn placed(copy: &Path, person: &[u8], shape: Shape) -> io::Result<(At, Vec<u8>)> {
    let given = shape.given(person)?;
    place(copy, &given)?;
    let at = At {
        began: digest(&given),
        placed: digest(&given),
        ended: false,
    };
    Ok((at, given))
}

/// Puts `bytes` at `copy`, owner-only, in place of whatever is there: a
/// file or a link is replaced, never followed, and a folder is cleared away.
#[cfg(any(target_os = "linux", test))]
pub(crate) fn place(copy: &Path, bytes: &[u8]) -> io::Result<()> {
    clear(copy, false)?;
    crate::sys::replace_history(copy, |file| file.write_all(bytes))
}

/// Removes what is at `copy`, reached through no link: a file or a link is
/// removed, never followed, and so is an empty folder. A folder the agent
/// filled is moved aside in the same folder, so it can't stop a run. With
/// `files` off, only a folder is cleared, for a file to be put there.
#[cfg(any(target_os = "linux", test))]
fn clear(copy: &Path, files: bool) -> io::Result<()> {
    use crate::sys::Kind as Found;
    let (Some(folder), Some(name)) = (copy.parent(), copy.file_name()) else {
        return Err(io::Error::other("not a file in a folder"));
    };
    let parent = crate::sys::folder(folder)?;
    match crate::sys::kind_at(&parent, name)? {
        None => Ok(()),
        Some(Found::Folder) => match crate::sys::remove_at(&parent, name, true) {
            Err(_) => crate::setup::aside(&parent, name),
            removed => removed,
        },
        Some(_) if files => crate::sys::remove_at(&parent, name, false),
        Some(_) => Ok(()),
    }
}

/// [`clear`] for anything at `copy`.
#[cfg(any(target_os = "linux", test))]
pub(crate) fn remove(copy: &Path) -> io::Result<()> {
    clear(copy, true)
}

#[cfg(any(target_os = "linux", test))]
impl Copied {
    fn at(&self) -> std::sync::MutexGuard<'_, At> {
        // Every change to it is whole, so one a panic interrupted is still
        // a true record.
        self.at
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Notes what this run holds now. Failing that, no note is left: an
    /// unfinished run's renewal then isn't recovered, but never goes back
    /// over another.
    fn noted(&self) {
        let at = *self.at();
        self.note_at(at);
    }

    fn note_at(&self, at: At) {
        let note = Note {
            kind: Kind::File,
            began: at.began,
            placed: at.placed,
            real: Some(self.real.clone()),
        };
        if let Err(e) = remember_at(&self.note, &note) {
            tracing::warn!(error = %e, "couldn't note which sign-in a limited chat was given");
            let _ = forget_at(&self.note);
        }
    }

    /// What the agent left at the copy, if it is a sign-in other than the
    /// one placed there: a plain file with one name, not empty.
    fn renewed(&self, at: &At) -> Option<Vec<u8>> {
        read_own(&self.copy)
            .ok()
            .filter(|renewed| !renewed.is_empty() && digest(renewed) != at.placed)
    }

    fn held(&self) -> Vec<Vec<u8>> {
        self.seen
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
            .unwrap_or_default()
    }

    /// Keeps `sign_in` among those the copy held, if asked to.
    fn saw(&self, sign_in: &[u8]) {
        let mut seen = self
            .seen
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(seen) = seen.as_mut()
            && !seen.iter().any(|had| had == sign_in)
        {
            seen.push(sign_in.to_vec());
        }
    }

    /// Carries a renewal the run left back, by [`put_back`]'s rule. Whether
    /// the person's sign-in moved on instead is for the caller to see.
    fn carry(&self, at: &mut At) -> io::Result<()> {
        let Some(renewed) = self.renewed(at) else {
            return Ok(());
        };
        self.saw(&renewed);
        match put_back(&self.real, at.began, &renewed, self.shape)? {
            Put::Back(now) => {
                at.began = own(&now, self.shape)?;
                at.placed = digest(&renewed);
            }
            // Different only outside its sign-in: settled, and not offered
            // again every look.
            Put::Same => at.placed = digest(&renewed),
            Put::Refused(why) => {
                tracing::warn!(%why, "{REFUSED}");
                // Not offered again: it stays the run's own, and no one else's.
                at.placed = digest(&renewed);
            }
            Put::Moved => return Ok(()),
        }
        self.note_at(*at);
        Ok(())
    }

    fn sync(&self) -> io::Result<()> {
        let mut at = self.at();
        if at.ended {
            return Ok(());
        }
        self.carry(&mut at)?;
        // Signed out, or unreadable for now: the run keeps what it has.
        let Ok(person) = read_own(&self.real) else {
            return Ok(());
        };
        // Only the run's own part counts: the person's other sign-ins in the
        // same file change without touching the run's.
        match own(&person, self.shape) {
            Ok(now) if now != at.began => {}
            _ => return Ok(()),
        }
        // Signed in again, or renewed elsewhere: the person's file wins over
        // what the run holds. Kept before it is placed, so no one sees it in
        // the copy before it is among those held.
        self.saw(&self.shape.given(&person)?);
        (*at, _) = placed(&self.copy, &person, self.shape)?;
        self.note_at(*at);
        Ok(())
    }
}

#[cfg(any(target_os = "linux", test))]
impl Given {
    /// Where the agent finds this sign-in.
    #[cfg(test)]
    pub fn copy(&self) -> &Path {
        &self.sign_in.copy
    }

    /// What the person's file held when the two were last in step.
    #[cfg(test)]
    pub fn began(&self) -> Digest {
        self.sign_in.at().began
    }

    /// The run's copy as the agent left it, opened without following a link
    /// or a second name, for a caller that must know every sign-in the run
    /// held: a managed helper's answer is cleared of them. `None` when the
    /// agent left none there.
    #[cfg(target_os = "linux")]
    pub fn left(&self) -> io::Result<Option<std::fs::File>> {
        match crate::sys::history_file(&self.sign_in.copy, false) {
            Ok(file) => Ok(Some(file)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Keeps, from now until the run ends, every sign-in the copy is given
    /// or found holding, for [`Given::held`]: a managed helper's answer is
    /// cleared of each, as a helper kept in step may be handed a sign-in
    /// another run renewed meanwhile.
    pub fn remember(&self) {
        let mut seen = self
            .sign_in
            .seen
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut held = Vec::new();
        if let Ok(given) = read_own(&self.sign_in.copy) {
            held.push(given);
        }
        *seen = Some(held);
    }

    /// Every sign-in the copy was given or found holding since
    /// [`Given::remember`], but for what it holds now: see [`Given::left`].
    pub fn held(&self) -> Vec<Vec<u8>> {
        self.sign_in.held()
    }

    /// One look of [`Given::watch`]'s.
    #[cfg(test)]
    pub fn sync(&self) -> io::Result<()> {
        self.sign_in.sync()
    }

    /// Keeps the copy and the person's file in step every `every` until the
    /// run ends: a renewal the run left goes back, by [`put_back`]'s rule,
    /// and then, if the person's file changed since they were last in step,
    /// the copy is given what it holds now, over whatever the run had. The person's file always wins:
    /// a renewal made by this run after another's landed is dropped, and the
    /// run's agent finds the other's when it next reads its sign-in.
    #[cfg(any(target_os = "linux", test))]
    pub fn watch(&mut self, every: std::time::Duration) {
        let (stop, stopped) = std::sync::mpsc::channel::<()>();
        let sign_in = self.sign_in.clone();
        let watched = std::thread::Builder::new()
            .name("ophio-sign-in".into())
            .spawn(move || {
                let mut said = None;
                while let Err(std::sync::mpsc::RecvTimeoutError::Timeout) =
                    stopped.recv_timeout(every)
                {
                    match sign_in.sync() {
                        Ok(()) => said = None,
                        Err(e) => {
                            let why = e.to_string();
                            if said.as_ref() != Some(&why) {
                                tracing::warn!(error = %why, "couldn't keep a limited chat's sign-in in step");
                                said = Some(why);
                            }
                        }
                    }
                }
            });
        match watched {
            Ok(_) => self.watching = Some(stop),
            Err(e) => tracing::warn!(error = %e, "couldn't keep a limited chat's sign-in in step"),
        }
    }

    /// Carries the run's last renewal back at its end, by [`put_back`]'s
    /// rule, then removes the copy and the note. Only a plain file with one
    /// name is carried: a link or a second name the agent left is removed,
    /// not followed, and an empty file, or the copy removed, carries nothing.
    ///
    /// One that can't go back yet, because the person's file couldn't be read
    /// or replaced, is an error: the copy and the note stay, and the next run
    /// in the conversation tries again.
    pub fn finish(mut self) -> io::Result<()> {
        // Its thread stops before its next look, and one looking now waits
        // for the lock below and then finds the run ended.
        self.watching = None;
        let mut at = self.sign_in.at();
        self.sign_in.carry(&mut at)?;
        remove(&self.sign_in.copy)?;
        forget_at(&self.sign_in.note)?;
        at.ended = true;
        Ok(())
    }

    /// [`Given::finish`], and then [`Given::held`]: every sign-in the copy
    /// held, the last renewal and one handed to it in the run's last moment
    /// included, as nothing more comes in once it has finished or failed to.
    #[cfg(target_os = "linux")]
    pub fn finish_held(self) -> (io::Result<()>, Vec<Vec<u8>>) {
        let sign_in = self.sign_in.clone();
        let finished = self.finish();
        (finished, sign_in.held())
    }
}

/// Settles the sign-in a run that never finished left in the conversation's
/// or managed helper's state folder `state`, its copy in `native` there, as
/// Øphio starts or the helper's folder goes: its renewal goes back by the rule
/// the conversation's next run would use, then the copy and the note are
/// removed, so no copy of the person's sign-in waits for a conversation that
/// may never run again. One that can't go back yet stays, note and all, for
/// the next start or run, and is the error. A note older than the person's
/// file being noted is left for the conversation's next run.
#[cfg(target_os = "linux")]
pub fn settle(state: &Path) -> io::Result<()> {
    let note = state.join(RECORD);
    let Some(Note {
        kind: Kind::File,
        real: Some(real),
        ..
    }) = recorded_at(&note)
    else {
        return Ok(());
    };
    let Some((name, shape)) = real
        .file_name()
        .and_then(|name| Some((name, Shape::named(name)?)))
    else {
        return Ok(());
    };
    let copy = state.join("native").join(name);
    match recover_file_at(&note, &copy, &real, shape) {
        Recovered::Kept { why, .. } => Err(why),
        Recovered::Back(_) | Recovered::Nothing => {
            match remove(&copy) {
                // No `native` folder: nothing was copied there, as when a
                // run was refused before, or by an older Øphio's helper.
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                removed => removed?,
            }
            forget_at(&note)
        }
    }
}

/// Said, with why, when a renewed sign-in stays for the run.
#[cfg(any(target_os = "linux", test))]
const KEPT: &str = "a limited chat's renewed sign-in couldn't go back yet; \
                        the run is given it, and its end tries again";

/// Said, with why, when what a run left isn't taken as a renewal.
const REFUSED: &str = "a limited chat's sign-in didn't go back to this computer";

#[cfg(test)]
#[path = "sign_in_tests.rs"]
mod tests;
