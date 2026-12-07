//! Check the authored files that the frozen-suite worker copied into its private tree.
use super::NativeTestProduction;
use std::{
    ffi::{CString, OsStr},
    fs::File,
    io::{self, Read},
    os::{fd::{AsRawFd, FromRawFd}, unix::{ffi::OsStrExt, fs::MetadataExt}},
    path::{Component, Path, PathBuf},
};

const SOURCE_LIMIT: u64 = 32 * 1024 * 1024;
const DIRECTORY: libc::c_int = libc::O_RDONLY | libc::O_DIRECTORY;

pub(super) struct AuthorSnapshot<'a> {
    root: &'a Path,
    identity: (u64, u64),
    stage: PathBuf,
    files: Vec<PathBuf>,
}

impl<'a> AuthorSnapshot<'a> {
    pub(super) fn read(root: &'a Path, listing: &Path, input: &Path) -> Result<Self, String> {
        const LIST_LIMIT: usize = 32 * 1024 * 1024;
        let wire = super::super::read_control_bytes(listing, LIST_LIMIT, "the frozen source inventory", true)?;
        let wire = wire.strip_suffix(b"\0").ok_or("invalid frozen source inventory")?;
        let files = wire.split(|&byte| byte == 0).map(|entry| {
            let relative = entry.strip_prefix(b"./").ok_or("invalid frozen source member")?;
            let path = Path::new(OsStr::from_bytes(relative));
            if relative.is_empty() || path.components().any(|part| !matches!(part, Component::Normal(_))) {
                return Err("invalid frozen source member");
            }
            Ok(path.to_path_buf())
        }).collect::<Result<Vec<_>, _>>()?;
        if ["witchy.toml", "witchy.lock", "test.wy"].iter().any(|name| {
            !files.iter().any(|path| path == Path::new(name))
        }) {
            return Err("frozen source inventory is missing the project controls or suite".into());
        }
        let root_dir = open_root(root).map_err(|error| format!("{}: {error}", root.display()))?;
        let identity = directory_identity(&root_dir).map_err(|error| error.to_string())?;
        Ok(Self { root, identity, stage: super::super::beside(input).canonicalize().map_err(|error| error.to_string())?, files })
    }

    pub(super) fn check_current(&self, production: Option<NativeTestProduction<'_>>) -> Result<(), String> {
        let root = open_root(self.root).map_err(|error| format!("{}: {error}", self.root.display()))?;
        if directory_identity(&root).map_err(|error| error.to_string())? != self.identity {
            return Err("the frozen test project directory changed".into());
        }
        let stage = open_root(&self.stage).map_err(|error| format!("{}: {error}", self.stage.display()))?;
        for path in &self.files {
            let changed = || format!("frozen test source changed: {}", path.display());
            let expected = read_member(&stage, path, SOURCE_LIMIT).map_err(|error| format!("{}: {error}", path.display()))?;
            if read_member(&root, path, SOURCE_LIMIT).map_err(|_| changed())? != expected {
                return Err(changed());
            }
        }
        require_absent(&root, Path::new("test.packages"))?;
        if let Some(entry) = production {
            let path = match entry {
                NativeTestProduction::Library(path) | NativeTestProduction::Executable { entry: path, .. } => path,
            };
            require_absent(&root, &path.with_extension("packages"))?;
        }
        Ok(())
    }
}

fn directory_identity(file: &File) -> io::Result<(u64, u64)> {
    let metadata = file.metadata()?;
    Ok((metadata.dev(), metadata.ino()))
}

fn open_root(path: &Path) -> io::Result<File> {
    let relative = path.strip_prefix("/").map_err(io::Error::other)?;
    let root = File::open("/")?;
    if relative.as_os_str().is_empty() { return Ok(root); }
    open_member(&root, relative, DIRECTORY)
}

fn open_member(root: &File, path: &Path, flags: libc::c_int) -> io::Result<File> {
    let mut dir = root.try_clone()?;
    let mut parts = path.components().peekable();
    while let Some(part) = parts.next() {
        let Component::Normal(name) = part else { return Err(io::Error::other("expected a plain path")); };
        let name = CString::new(name.as_bytes())?;
        let access = if parts.peek().is_some() { DIRECTORY } else { flags };
        let fd = unsafe { libc::openat(dir.as_raw_fd(), name.as_ptr(), access | libc::O_NOFOLLOW | libc::O_CLOEXEC) };
        if fd < 0 { return Err(io::Error::last_os_error()); }
        dir = unsafe { File::from_raw_fd(fd) };
    }
    Ok(dir)
}

fn require_absent(root: &File, path: &Path) -> Result<(), String> {
    if matches!(open_member(root, path, libc::O_RDONLY | libc::O_NONBLOCK), Err(error) if error.kind() == io::ErrorKind::NotFound) {
        return Ok(());
    }
    Err(format!("frozen test project now lists local packages at {}", path.display()))
}

pub(super) fn read_rejection(root: &Path, path: &Path) -> Result<Vec<u8>, String> {
    open_root(root).and_then(|root| read_member(&root, path, 1 << 20))
        .map_err(|error| format!("{}: {error}", path.display()))
}

fn read_member(root: &File, path: &Path, limit: u64) -> io::Result<Vec<u8>> {
    let file = open_member(root, path, libc::O_RDONLY | libc::O_NONBLOCK)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.nlink() != 1 || metadata.len() > limit {
        return Err(io::Error::other("expected a bounded singly linked regular file"));
    }
    let mut bytes = Vec::new();
    (&file).take(metadata.len() + 1).read_to_end(&mut bytes)?;
    let now = file.metadata()?;
    if bytes.len() as u64 != metadata.len()
        || (metadata.ctime(), metadata.ctime_nsec()) != (now.ctime(), now.ctime_nsec())
    {
        return Err(io::Error::other("file changed during reading"));
    }
    Ok(bytes)
}
