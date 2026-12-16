//! Running another program with a time limit, and scratch directories.
use std::{
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

#[derive(Clone, Debug, PartialEq)]
pub struct Output {
    /// The exit status, or -1 when a signal ended the program.
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

/// The program's output, or `None` when it ran out of time and was killed.
pub fn run(command: &mut Command, limit: Duration) -> Result<Option<Output>, String> {
    let shown = command.get_program().to_string_lossy().into_owned();
    let mut child = command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(|e| format!("{shown}: {e}"))?;
    let (send, receive) = mpsc::channel();
    let streams: [Box<dyn Read + Send>; 2] = [Box::new(child.stdout.take().unwrap()), Box::new(child.stderr.take().unwrap())];
    for (i, mut stream) in streams.into_iter().enumerate() {
        let send = send.clone();
        thread::spawn(move || {
            let mut bytes = Vec::new();
            let read = stream.read_to_end(&mut bytes).map(|_| bytes);
            let _ = send.send((i, read));
        });
    }
    let end = Instant::now() + limit;
    let mut texts = [String::new(), String::new()];
    for _ in 0..2 {
        let Ok((i, bytes)) = receive.recv_timeout(end.saturating_duration_since(Instant::now())) else {
            let _ = child.kill();
            let _ = child.wait();
            return Ok(None);
        };
        let bytes = bytes.map_err(|e| format!("{shown}: {e}"))?;
        texts[i] = String::from_utf8(bytes).map_err(|_| format!("{shown}: its output is not UTF-8"))?;
    }
    let code = child.wait().map_err(|e| format!("{shown}: {e}"))?.code().unwrap_or(-1);
    let [stdout, stderr] = texts;
    Ok(Some(Output { code, stdout, stderr }))
}

/// A private directory, removed when it goes out of scope.
pub struct Scratch(PathBuf);

impl Scratch {
    #[allow(dead_code)]
    pub fn new(prefix: &str) -> Result<Self, String> {
        static COUNT: AtomicU64 = AtomicU64::new(0);
        let name = format!("{prefix}.{}.{}", std::process::id(), COUNT.fetch_add(1, Ordering::Relaxed));
        Self::at(std::env::temp_dir().join(name))
    }

    /// Make `path`, which must be new.
    pub fn at(path: PathBuf) -> Result<Self, String> {
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder.create(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(Self(path))
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    /// Leave the directory where it is.
    #[allow(dead_code)]
    pub fn keep(self) {
        std::mem::forget(self);
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
