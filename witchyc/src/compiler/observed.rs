//! What a package test run read from the file system, so a later run can ask whether any of it
//! changed without reading the program again (package_tests/unchanged.rs).
//!
//! The loader reports each path it reads or asks about where it does so, including those that
//! are not there. What is kept is the answer it used, not one taken later.
use super::proof_digest;
use std::{
    collections::BTreeMap,
    fs::{self, Metadata},
    io,
    path::{Path, PathBuf},
    sync::{Mutex, atomic::{AtomicBool, Ordering}},
};

/// What was asked about a path. The answer is text.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub(super) enum Question {
    /// Its digest, or `absent`.
    Contents,
    /// Whether it is a file, a directory or a link, and whether a file has one name.
    Kind,
    /// Where it is with every link followed.
    Place,
    /// Which file it is and when it last changed, for a tool too large to read each time.
    Identity,
    /// Every name, mode and file under a directory given to a case.
    Tree,
}

impl Question {
    const ALL: [(Self, &'static str); 5] = [
        (Self::Contents, "contents"), (Self::Kind, "kind"), (Self::Place, "place"), (Self::Identity, "identity"), (Self::Tree, "tree"),
    ];
    pub(super) fn name(self) -> &'static str { Self::ALL.iter().find(|(q, _)| *q == self).unwrap().1 }
    pub(super) fn named(name: &str) -> Option<Self> { Self::ALL.iter().find(|(_, n)| *n == name).map(|(q, _)| *q) }

    /// The answer now, or none when it cannot be had.
    pub(super) fn ask(self, path: &Path) -> Option<String> {
        match self {
            Self::Contents => match fs::read(path) {
                Ok(bytes) => proof_digest::bytes(&bytes).ok(),
                Err(error) => absent(&error),
            },
            Self::Kind => Some(kind_of(path)?),
            Self::Place => Some(place_text(&path.canonicalize().ok()?)),
            Self::Identity => match fs::metadata(path) {
                Ok(data) => Some(identity_of(&data)),
                Err(error) => absent(&error),
            },
            Self::Tree => super::package_tests::directory_contents(path),
        }
    }
}

const ABSENT: &str = "absent";
fn absent(error: &io::Error) -> Option<String> {
    matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory).then(|| ABSENT.into())
}

fn place_text(place: &Path) -> String { format!("{place:?}") }

fn identity_of(data: &Metadata) -> String {
    use std::os::unix::fs::MetadataExt;
    format!("{} {} {} {}.{} {}.{}", data.dev(), data.ino(), data.len(), data.mtime(), data.mtime_nsec(), data.ctime(), data.ctime_nsec())
}

fn kind_of(path: &Path) -> Option<String> {
    use std::os::unix::fs::MetadataExt;
    let shape = |data: &Metadata| {
        if data.is_dir() { "directory" } else if !data.is_file() { "other" } else if data.nlink() == 1 { "file" } else { "linked file" }
    };
    match fs::symlink_metadata(path) {
        Ok(data) if data.is_symlink() => Some(format!("link to {}", fs::metadata(path).as_ref().map_or(ABSENT, shape))),
        Ok(data) => Some(shape(&data).into()),
        Err(error) => absent(&error),
    }
}

pub(super) type Answers = BTreeMap<(PathBuf, Question), String>;

static ACTIVE: AtomicBool = AtomicBool::new(false);
/// None once an answer is missing, or a path was seen in two states: such a run is not kept.
static SEEN: Mutex<Option<Answers>> = Mutex::new(None);

/// Keep every answer from here until `finish`.
pub(super) fn begin() {
    *SEEN.lock().unwrap_or_else(|e| e.into_inner()) = Some(BTreeMap::new());
    ACTIVE.store(true, Ordering::SeqCst);
}

pub(super) fn finish() -> Option<Answers> {
    ACTIVE.store(false, Ordering::SeqCst);
    SEEN.lock().unwrap_or_else(|e| e.into_inner()).take()
}

fn active() -> bool { ACTIVE.load(Ordering::Relaxed) }

fn keep(question: Question, path: &Path, answer: Option<String>) {
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    let Some(answers) = seen.as_mut() else { return };
    let kept = answer.zip(std::path::absolute(path).ok()).is_some_and(|(answer, path)| {
        *answers.entry((path, question)).or_insert_with(|| answer.clone()) == answer
    });
    if !kept { *seen = None; }
}

/// `bytes` were read from `path`, or it was not there.
pub(super) fn contents(path: &Path, bytes: Option<&[u8]>) {
    if !active() { return; }
    keep(Question::Contents, path, match bytes {
        Some(bytes) => proof_digest::bytes(bytes).ok(),
        None => Some(ABSENT.into()),
    });
}

/// Call before asking what `path` is: a change in between is then seen as one.
pub(super) fn kind(path: &Path) -> &Path {
    if active() { keep(Question::Kind, path, kind_of(path)); }
    path
}

pub(super) fn identity(path: &Path) {
    if active() { keep(Question::Identity, path, Question::Identity.ask(path)); }
}

pub(super) fn canonicalize(path: &Path) -> io::Result<PathBuf> {
    let place = path.canonicalize();
    if active() { keep(Question::Place, path, place.as_deref().ok().map(place_text)); }
    place
}
