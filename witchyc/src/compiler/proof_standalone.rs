//! Fresh Lean processes bound to a checked operator installation.
use super::{Goal, Result, audit_dependencies, batches, digest, error, failing, io, validate_output};
use crate::compiler::proof_module::{self, Namespace};
use crate::compiler::proof_deadline::{Deadline, Expired};
use crate::compiler::proof_measure::Measurements;
use std::{
    fs,
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant},
};

static NEXT: AtomicU64 = AtomicU64::new(0);

#[derive(Debug)]
struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

impl Scratch {
    fn stdout(&self) -> PathBuf { self.0.join("stdout") }
    fn stderr(&self) -> PathBuf { self.0.join("stderr") }
}

/// Lean processes of one build at once. Each has one thread, so this is also the cores it uses.
const LANES: usize = 4;

/// What Lean printed, when it ended inside its limits.
pub(super) struct Finished { success: bool, text: String, errors: String }
pub(super) type Reply = (Result<Finished>, Duration);

fn cancelled() -> crate::diagnostic::Diagnostic {
    error("standalone Lean proof check cancelled by compiler session shutdown")
}

/// A Lean process of this build. Dropped early, it is stopped and waited for.
struct Running { child: Child, started: Instant, deadline: Deadline, reaped: bool, scratch: Scratch }

impl Drop for Running {
    fn drop(&mut self) {
        if self.reaped { return; }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Running {
    /// What it printed once it has ended, and an error once it has passed a limit.
    fn poll(&mut self) -> Result<Option<Finished>> {
        if super::super::compiler_session::cancelled() { return Err(cancelled()); }
        let Ok(status) = self.child.try_wait() else {
            return Err(error("cannot observe the standalone Lean proof checker process"));
        };
        self.reaped = status.is_some();
        let (stdout, stderr) = (self.scratch.stdout(), self.scratch.stderr());
        let (Ok(output), Ok(errors)) = (fs::metadata(&stdout), fs::metadata(&stderr)) else {
            return Err(error("cannot inspect the standalone Lean proof checker output files"));
        };
        if output.len() > 65536 || errors.len() > 65536 {
            return Err(error("standalone Lean proof checker exceeded its 65,536-byte output limit"));
        }
        // One that has finished is judged by its answer, however long it waited for a core.
        if let Some(status) = status {
            return Ok(Some(Finished { success: status.success(), text: io(fs::read_to_string(&stdout))?, errors: io(fs::read_to_string(&stderr))? }));
        }
        match self.deadline.expired() {
            Some(Expired::Cpu) => Err(error("standalone Lean proof checker exceeded its limit of CPU time")),
            Some(Expired::Elapsed) => Err(error("standalone Lean proof checker did not finish in six times its limit of CPU time")),
            None => Ok(None),
        }
    }
}

pub(super) struct Sdk {
    root: PathBuf,
    executable: PathBuf,
    identity: String,
}

fn fingerprint(root: &std::path::Path) -> Result<String> {
    match digest::tree_identity(root, true).map(|(_, identity)| identity) {
        Err(reason) if reason.kind() == std::io::ErrorKind::Interrupted
            && super::super::compiler_session::cancelled() =>
        {
            Err(error("Lean installation fingerprint cancelled by compiler session shutdown"))
        }
        result => io(result),
    }
}

impl Sdk {
    pub(super) fn snapshot(measurements: &mut Measurements) -> Result<Self> {
        let phase = Instant::now();
        // The operator supplies a trusted installation that stays immutable during checking.
        let configured = crate::compiler::lean_root::configured()
            .ok_or_else(|| error("scalar proof requires trusted operator WITCHY_WASM_LEAN_ROOT"))?;
        if !configured.is_absolute() {
            return Err(error("trusted Lean installation must be absolute"));
        }
        let root = io(fs::canonicalize(configured))?;
        let executable = root.join("bin/lean");
        if io(fs::canonicalize(&executable))? != executable {
            return Err(error("Lean executable symlink refused"));
        }
        measurements.configuration_ns += phase.elapsed().as_nanos();
        let phase = Instant::now();
        let identity = fingerprint(&root)?;
        measurements.installation_hash_a_ns += phase.elapsed().as_nanos();
        measurements.installation_snapshots += 1;
        Ok(Self { root, executable, identity })
    }

    /// Start Lean on `module`, which may carry `share` ordinary requests' work.
    fn start(&self, module: &str, share: u32, measurements: &mut Measurements) -> Result<Running> {
        let phase = Instant::now();
        let path = std::env::temp_dir().join(format!(
            "witchy-scalar-proof-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed),
        ));
        let mut directory = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            directory.mode(0o700);
        }
        io(directory.create(&path))?;
        let scratch = Scratch(path);
        let input = scratch.0.join("ScalarProof.lean");
        io(fs::write(&input, module))?;
        // Bound file-backed output so a child cannot block on a full pipe.
        let output_file = io(fs::File::create(scratch.stdout()))?;
        let error_file = io(fs::File::create(scratch.stderr()))?;
        measurements.scratch_setup_write_ns += phase.elapsed().as_nanos();
        if super::super::compiler_session::cancelled() { return Err(cancelled()); }
        let started = Instant::now();
        let child = io(Command::new(&self.executable)
            .args(["--trust=0", "--threads=1", "--memory=2048"])
            .arg(&input)
            .env_clear()
            .env("LEAN_PATH", self.root.join("lib/lean"))
            .current_dir(&scratch.0)
            .stdin(Stdio::null())
            .stdout(output_file)
            .stderr(error_file)
            .spawn())?;
        Ok(Running { deadline: Deadline::sharing(child.id(), share), child, started, reaped: false, scratch })
    }

    /// Check `requests`, several at a time, and reply to each in order with how long it ran. Each
    /// may carry `share` ordinary requests' work. They start in order and, with `stop`, none starts
    /// after one has failed: the replies then reach at least to the first failure, and which one
    /// that is does not depend on timing.
    pub(super) fn run(&self, requests: &[(String, String, usize)], share: u32, stop: bool, measurements: &mut Measurements) -> Vec<Reply> {
        let lanes = std::thread::available_parallelism().map_or(1, |cores| cores.get()).min(LANES);
        let mut replies: Vec<Option<Reply>> = Vec::new();
        let mut running: Vec<(usize, Running)> = Vec::new();
        let mut failed = false;
        loop {
            while !(stop && failed) && running.len() < lanes && let Some((module, _, _)) = requests.get(replies.len()) {
                match self.start(module, share, measurements) {
                    Ok(lean) => { running.push((replies.len(), lean)); replies.push(None); }
                    Err(error) => { failed = true; replies.push(Some((Err(error), Duration::ZERO))); }
                }
            }
            if running.is_empty() { break; }
            running.retain_mut(|(request, lean)| {
                let Some(reply) = lean.poll().transpose() else { return true };
                failed |= reply.as_ref().map_or(true, |finished| !finished.success);
                let elapsed = lean.started.elapsed();
                measurements.child_spawn_to_exit_ns += elapsed.as_nanos();
                measurements.slowest_request_ns = measurements.slowest_request_ns.max(elapsed.as_nanos());
                replies[*request] = Some((reply, elapsed));
                false
            });
            if !running.is_empty() { std::thread::sleep(Duration::from_millis(5)); }
        }
        replies.into_iter().map(|reply| reply.expect("every started request was waited for")).collect()
    }

    pub(super) fn confirm(&self, measurements: &mut Measurements) -> Result<()> {
        let phase = Instant::now();
        let after = fingerprint(&self.root)?;
        measurements.installation_hash_b_ns += phase.elapsed().as_nanos();
        measurements.installation_snapshots += 1;
        if after != self.identity {
            return Err(error("trusted Lean installation changed during checking"));
        }
        Ok(())
    }

    pub(super) fn into_identity(self) -> String {
        self.identity
    }

    /// The axioms each goal of a finished request used, in goal order. The build confirms the SDK
    /// after all requests, before admitting any proof.
    pub(super) fn audit(
        &self,
        reply: Result<Finished>,
        marker: &str,
        goal_count: usize,
        measurements: &mut Measurements,
        on_rejection: impl FnOnce(&str),
    ) -> Result<String> {
        let finished = reply?;
        let phase = Instant::now();
        if let Err(error) = validate_output(finished.success, &finished.text, &finished.errors, marker) {
            if !finished.success { on_rejection(&finished.text); }
            return Err(error);
        }
        let dependencies = audit_dependencies(&finished.text, goal_count)?;
        measurements.output_audit_parse_ns += phase.elapsed().as_nanos();
        Ok(dependencies)
    }

    /// Locate errors in isolated goals for a build that has already been refused.
    pub(super) fn refused_goals(&self, goals: &[Goal]) -> Option<Vec<usize>> {
        let mut measurements = Measurements::default();
        let mut refused = Vec::new();
        const MARKER: &str = "WITCHY_SCALAR_DIAGNOSTIC_V1";
        let ranges = batches(goals).ok()?;
        let requests = ranges.iter().map(|range| {
            let references = goals[range.clone()].iter().collect::<Vec<_>>();
            let module = proof_module::emit(Namespace::Current, &references, None).ok()?.audited(MARKER).ok()?;
            Some((module, MARKER.to_owned(), references.len()))
        }).collect::<Option<Vec<_>>>()?;
        // Each group is asked about, whichever of the others is refused.
        for ((range, (module, _, count)), (reply, _)) in ranges.iter().zip(&requests).zip(self.run(&requests, 1, false, &mut measurements)) {
            let mut named = Vec::new();
            if self.audit(reply, MARKER, *count, &mut measurements, |output| named = failing(module, output, 0)).is_err() {
                if named.is_empty() { return None; }
                refused.extend(named.into_iter().map(|(index, _)| range.start + index));
            }
        }
        // Keep the original admission attempt and this diagnostic batch in the
        // same identity window. A changed SDK cannot supply isolated locations.
        self.confirm(&mut measurements).ok()?;
        Some(refused)
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// An SDK whose `lean` is this shell script. `$4` is the module.
    fn sdk(name: &str, script: &str) -> (Scratch, Sdk) {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!("witchy-standalone-{name}-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let executable = root.join("lean");
        fs::write(&executable, format!("#!/bin/sh\n{script}\n")).unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        (Scratch(root.clone()), Sdk { root, executable, identity: String::new() })
    }
    fn requests(modules: &[&str]) -> Vec<(String, String, usize)> {
        modules.iter().map(|module| ((*module).to_owned(), String::new(), 1)).collect()
    }
    fn texts(replies: Vec<Reply>) -> Vec<(bool, String)> {
        replies.into_iter().map(|(reply, _)| reply.map(|finished| (finished.success, finished.text)).unwrap()).collect()
    }

    #[test]
    fn replies_keep_the_requests_order_whichever_ends_first() {
        // Each module says how long its request takes: the first takes longest.
        let (_root, sdk) = sdk("order", "read -r wait < \"$4\"; sleep $wait; echo \"$wait\"");
        let replies = sdk.run(&requests(&["0.3", "0.1", "0", "0", "0", "0"]), 1, true, &mut Measurements::default());
        let expected = ["0.3", "0.1", "0", "0", "0", "0"].map(|wait| (true, format!("{wait}\n")));
        assert_eq!(texts(replies), expected);
    }

    #[test]
    fn nothing_starts_after_a_failure_unless_every_reply_is_wanted() {
        let (_root, sdk) = sdk("stop", "read -r code < \"$4\"; echo \"$code\"; [ $code = 1 ] || sleep 0.03; exit $code");
        let asked = ["1"].into_iter().chain(["0"; 40]).collect::<Vec<_>>();
        let replies = texts(sdk.run(&requests(&asked), 1, true, &mut Measurements::default()));
        assert_eq!(replies[0], (false, "1\n".into()));
        assert!(replies.len() < asked.len(), "{}", replies.len());
        let replies = texts(sdk.run(&requests(&asked), 1, false, &mut Measurements::default()));
        assert_eq!(replies.len(), asked.len());
        assert!(replies[1..].iter().all(|(success, _)| *success));
    }

    #[test]
    fn too_much_output_stops_lean() {
        let (_root, sdk) = sdk("output", "while :; do echo 0123456789012345678901234567890123456789; done");
        let replies = sdk.run(&requests(&["x"]), 1, true, &mut Measurements::default());
        let [(Err(error), _)] = replies.as_slice() else { panic!("the output limit was not applied") };
        assert!(error.message.contains("65,536-byte output limit"));
    }
}
