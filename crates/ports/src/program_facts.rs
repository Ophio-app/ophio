// SPDX-License-Identifier: Apache-2.0
//! What an agent's program says about itself, asked once for each program file.
//!
//! Before a run, a harness asks its program what it supports. The answer is a
//! property of the program alone, and starting it to ask took a tenth of a
//! second or more of every reply. An answer is kept until the file changes.
//! Nothing about an account, a folder or settings belongs here.
use std::{
    future::Future,
    path::{Path, PathBuf},
    sync::Mutex,
    time::SystemTime,
};

/// A file smaller than this may be a script that starts another program,
/// which can be replaced without the script changing. Such a program is asked
/// every time.
const WHOLE_PROGRAM: u64 = 1024 * 1024;
/// More program files than one computer uses at once.
const KEPT: usize = 8;

#[derive(Debug, PartialEq, Eq)]
struct File {
    path: PathBuf,
    size: u64,
    changed: SystemTime,
    #[cfg(unix)]
    at: (u64, u64, i64, i64),
}

impl File {
    fn of(program: &Path) -> Option<Self> {
        // Where links lead, so moving one to another version is a new file.
        let path = program.canonicalize().ok()?;
        let metadata = path.metadata().ok()?;
        if !metadata.is_file() || metadata.len() < WHOLE_PROGRAM {
            return None;
        }
        Some(Self {
            size: metadata.len(),
            changed: metadata.modified().ok()?,
            #[cfg(unix)]
            at: {
                use std::os::unix::fs::MetadataExt;
                (
                    metadata.dev(),
                    metadata.ino(),
                    metadata.ctime(),
                    metadata.ctime_nsec(),
                )
            },
            path,
        })
    }
}

#[derive(Debug)]
pub struct ProgramFact<T>(Mutex<Vec<(File, T)>>);

impl<T> Default for ProgramFact<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> ProgramFact<T> {
    pub const fn new() -> Self {
        Self(Mutex::new(Vec::new()))
    }
}

impl<T: Clone> ProgramFact<T> {
    /// The answer kept for `program`, or what `ask` finds. `ask` returns
    /// `None` when the program did not answer; that is never kept.
    pub async fn get(&self, program: &Path, ask: impl Future<Output = Option<T>>) -> Option<T> {
        let before = File::of(program);
        if let Some(file) = &before
            && let Some((_, kept)) = self.kept().iter().find(|(known, _)| known == file)
        {
            return Some(kept.clone());
        }
        let answer = ask.await?;
        // Replaced while it was asked, either file may have answered.
        if let Some(file) = before
            && File::of(program).as_ref() == Some(&file)
        {
            let mut kept = self.kept();
            kept.retain(|(known, _)| known.path != file.path);
            if kept.len() == KEPT {
                kept.remove(0);
            }
            kept.push((file, answer.clone()));
        }
        Some(answer)
    }

    fn kept(&self) -> std::sync::MutexGuard<'_, Vec<(File, T)>> {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Folder(PathBuf);
    impl Folder {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let folder = std::env::temp_dir().join(format!(
                "ophio-program-facts-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&folder).unwrap();
            Self(folder)
        }
        fn program(&self, size: u64) -> PathBuf {
            let path = self.0.join("agent");
            std::fs::File::create(&path).unwrap().set_len(size).unwrap();
            path
        }
    }
    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    async fn ask(
        fact: &ProgramFact<usize>,
        program: &Path,
        asked: &AtomicUsize,
        answers: bool,
    ) -> Option<usize> {
        fact.get(program, async {
            let count = asked.fetch_add(1, Ordering::Relaxed) + 1;
            answers.then_some(count)
        })
        .await
    }

    #[tokio::test]
    async fn an_answer_is_kept_until_the_program_changes() {
        let folder = Folder::new();
        let (fact, asked) = (ProgramFact::new(), AtomicUsize::new(0));
        let program = folder.program(WHOLE_PROGRAM);
        assert_eq!(ask(&fact, &program, &asked, false).await, None);
        assert_eq!(ask(&fact, &program, &asked, true).await, Some(2));
        assert_eq!(ask(&fact, &program, &asked, true).await, Some(2));
        folder.program(WHOLE_PROGRAM + 1);
        assert_eq!(ask(&fact, &program, &asked, true).await, Some(3));
        assert_eq!(ask(&fact, &program, &asked, true).await, Some(3));
        assert_eq!(fact.kept().len(), 1);
    }

    #[tokio::test]
    async fn a_script_that_may_start_another_program_is_always_asked() {
        let folder = Folder::new();
        let (fact, asked) = (ProgramFact::new(), AtomicUsize::new(0));
        let program = folder.program(200);
        assert_eq!(ask(&fact, &program, &asked, true).await, Some(1));
        assert_eq!(ask(&fact, &program, &asked, true).await, Some(2));
    }
}
