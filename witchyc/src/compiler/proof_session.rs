//! Bounded native checker; production use requires an explicit trusted builder record.
use super::{proof_deadline::Deadline, proof_digest as digest, proof_measure::Measurements};
use crate::diagnostic::Diagnostic;
use std::{collections::{BTreeMap, VecDeque}, fs, io::{Read, Write}, os::unix::process::CommandExt,
    path::{Path, PathBuf}, process::{Child, ChildStdin, Command, Stdio}, sync::{mpsc, Mutex}, thread::JoinHandle, time::{Duration, Instant}};
type Result<T> = std::result::Result<T, Diagnostic>;
fn error(text: &'static str) -> Diagnostic { Diagnostic::new("W0402", 0..0, text) }
thread_local! {
    // Current request's evidence and explanation probes stay with its worker.
    static LAST_FAILURE: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
    static QUIET: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    // The last failure's evidence was kept without saying where: `settle_refusal` decides.
    static UNSAID: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    // Verified idle production helpers, kept only while a `Spares` scope is open.
    static SPARES: std::cell::RefCell<Option<Pool>> = const { std::cell::RefCell::new(None) };
}
pub(super) fn take_last_failure() -> Option<PathBuf> { LAST_FAILURE.with_borrow_mut(Option::take) }
pub(super) fn quiet(on: bool) { QUIET.set(on); }
/// Once a production request's refusal has been read: one that named what was not proved is
/// explained to the author, so its evidence is removed; any other is the checker's own failure,
/// so its evidence stays and its place is printed.
pub(super) fn settle_refusal(evidence: &Path, named: bool) {
    if !UNSAID.replace(false) { return; }
    if named { let _ = fs::remove_dir_all(evidence); } else { say_evidence(evidence); }
}
fn say_evidence(path: &Path) { super::compiler_diagnostic!("native diagnostic raw evidence: {}", path.display()); }
/// `WITCHY_DEBUG_PROOFS` keeps the evidence of every refusal and prints its place.
fn debug_proofs() -> bool { std::env::var_os("WITCHY_DEBUG_PROOFS").is_some() }
/// Helpers started beside one, for a refused build's explanation probes. A refusal ends its
/// helper (the helper treats a failed check as terminal), and each probe that fails ends another.
const SPARE_HELPERS: usize = 2;
#[derive(Default)]
struct Pool { kept: Vec<Native>, refused: bool, initial_limit: Option<usize> }
/// While one is open on this thread, up to `SPARE_HELPERS` production helpers are started
/// once a request has been refused (the explanation's probes follow), and a probe session takes
/// a kept one instead of launching its own. Every launch keeps its bracket: a full SDK snapshot
/// matching the expected identity just before it and another after its LOAD, before anything
/// it replies is used; one snapshot serves every helper launched or loaded on its side of it.
/// Closing the scope stops every helper still kept.
pub(super) struct Spares { owner: bool }
impl Spares {
    /// Limit speculative launches on the first refusal. Further probes
    /// still launch a verified group whenever the pool is empty.
    pub(super) fn expect_probes(count: usize) {
        SPARES.with_borrow_mut(|pool| if let Some(pool) = pool {
            pool.initial_limit = Some(count.min(SPARE_HELPERS));
        });
    }
    fn count() -> usize {
        SPARES.with_borrow(|pool| pool.as_ref().filter(|p| !p.refused)
            .and_then(|p| p.initial_limit).unwrap_or(SPARE_HELPERS))
    }
    pub(super) fn open() -> Self {
        Self { owner: SPARES.with_borrow_mut(|pool| pool.is_none().then(|| *pool = Some(Pool::default())).is_some()) }
    }
}
impl Drop for Spares {
    fn drop(&mut self) {
        if !self.owner { return; }
        let Some(Pool { kept, .. }) = SPARES.with_borrow_mut(Option::take) else { return };
        // Stopping a kept helper is not part of any request: its evidence is not the last failure.
        let (last, _quiet) = (LAST_FAILURE.with_borrow_mut(Option::take), Quiet::on());
        for native in kept { let _ = Session { native: Some(native), ..Session::default() }.finish(); }
        LAST_FAILURE.set(last);
    }
}
/// Quiet until dropped, also on unwind: a resident session reuses this thread.
struct Quiet(bool);
impl Quiet { fn on() -> Self { Self(QUIET.replace(true)) } }
impl Drop for Quiet { fn drop(&mut self) { QUIET.set(self.0); } }
fn spares_open() -> bool { SPARES.with_borrow(Option::is_some) }
fn spares_refused() -> bool { SPARES.with_borrow(|pool| pool.as_ref().is_some_and(|pool| pool.refused && pool.kept.is_empty())) }
fn keep_spares(natives: Vec<Native>) { SPARES.with_borrow_mut(|pool| if let Some(pool) = pool { pool.kept.extend(natives) }); }
/// Helpers that check one build's independent requests side by side, each one request at a time.
/// Checks that share a process wait on one lock: Lean's runtime takes it to free a `Task`, and
/// every lookup of an imported constant makes one.
const LANES: usize = 4;
/// The requests of a wave that no helper has taken, largest first, so that a long one does not
/// start last. After a refusal only those before it are taken: the first refusal in request
/// order is the one reported, whichever came first.
struct Waiting { largest_first: Vec<usize>, end: usize }
impl Waiting {
    fn new(sizes: impl Iterator<Item = usize>) -> Self {
        let sizes = sizes.collect::<Vec<_>>();
        let mut largest_first = (0..sizes.len()).collect::<Vec<_>>();
        largest_first.sort_by_key(|&request| std::cmp::Reverse(sizes[request]));
        Self { end: sizes.len(), largest_first }
    }
    fn any(&self) -> bool { self.largest_first.iter().any(|&request| request < self.end) }
    fn take(&mut self) -> Option<usize> {
        let at = self.largest_first.iter().position(|&request| request < self.end)?;
        Some(self.largest_first.remove(at))
    }
    fn refused(&mut self, request: usize) { self.end = self.end.min(request); }
}
/// A wave's reply to one request. A refusal keeps the helper that gave it, for its evidence.
struct Answer { marker: String, reply: std::result::Result<String, (Diagnostic, Option<Native>)>, took: Duration }
/// The replies of a wave the caller has yet to ask for, in request order up to the first refusal.
#[derive(Default)]
struct Answers {
    context: String, sdk: String, helper_id: String,
    waiting: VecDeque<Answer>,
    /// Requests after the first refusal that had already passed.
    beside: Vec<(usize, String)>,
}
fn locked<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> { mutex.lock().unwrap_or_else(|e| e.into_inner()) }
fn io<T>(r: std::io::Result<T>) -> Result<T> { r.map_err(|_| error("native diagnostic session I/O refused")) }
// An uncertain writer remains owned here; it is never silently detached or reused.
static OUTSTANDING_WRITERS: std::sync::Mutex<Vec<(u32, PathBuf, JoinHandle<()>)>> = std::sync::Mutex::new(Vec::new());
unsafe extern "C" { fn kill(pid: i32, signal: i32) -> i32; fn getpgid(pid: i32) -> i32; }
struct EarlyScan {
    root: PathBuf,
    result: mpsc::Receiver<(std::io::Result<String>, u128)>,
}

pub(super) struct Session {
    native: Option<Native>,
    staged: bool,
    staged_ring: bool,
    early_scan: Option<EarlyScan>,
    early_compiler_hash: Option<EarlyScan>,
    ready: Option<super::ready::Binding>,
    poisoned: bool,
    request: String,
    expected_generation: Option<String>,
    body_mode: bool,
    source: String,
    installed_body: Option<String>,
    pending_body: Option<(String, String, String)>,
    independent: Vec<(String, String)>,
    answers: Answers,
    took: Option<Duration>,
    body_install_ns: u128,
    selected_body: Option<String>,
    used_cached_proofs: bool,
    pub(super) keys: super::proof_cache::KeyMemo,
}
struct Native {
    child: Child,
    input: Option<ChildStdin>,
    path: PathBuf,
    root: PathBuf,
    root_setting: PathBuf,
    helper: PathBuf,
    keep: bool,
    private_group: bool,
    group_id: i32,
    stopped: bool,
    cleanup_started: bool,
    leader_reaped: bool,
    writer: Option<JoinHandle<()>>,
    sdk: String,
    helper_id: String,
    binding: String,
    context: String,
    nonce: String,
    seq: usize,
    offset: usize,
    v2: bool,
    source: String,
    body: String,
    /// A full SDK snapshot taken after this helper's LOAD matched `sdk` (see `verify`).
    verified: bool,
}
impl Default for Session { fn default() -> Self { Self { native: None, staged: false, staged_ring: false, early_scan: None, early_compiler_hash: None, ready: None, poisoned: false, request: String::new(), expected_generation: None, body_mode: false, source: String::new(), installed_body: None, pending_body: None, independent: Vec::new(), answers: Answers::default(), took: None, body_install_ns: 0, selected_body: None, used_cached_proofs: false, keys: Default::default() } } }
fn bound_context(context: &str, generation: Option<&str>) -> String {
    generation.map_or_else(|| context.into(), |sdk|
        format!("{context}:selected_readonly_generation_no_concurrent_mutation:{sdk}"))
}
fn hex(bytes: &[u8]) -> String { bytes.iter().map(|b| format!("{b:02x}")).collect() }
use super::proof_wire2::BODY_OPERATIONS;

fn known_reply(line: &str, binding: &str, nonce: &str, seq: usize, phase: &str, status: &str, claim: &str) -> bool {
    let Some(json) = line.strip_prefix("WITCHY_RESIDENT_V1:").and_then(|s| s.strip_prefix('{')).and_then(|s| s.strip_suffix('}')) else { return false; };
    let mut fields = BTreeMap::new();
    for field in json.split(',') {
        let Some((name, value)) = field.split_once(':') else { return false; };
        let Some(name) = name.trim().strip_prefix('"').and_then(|s| s.strip_suffix('"')) else { return false; };
        let value = value.trim();
        let value = if name == "seq" { value } else {
            let Some(v) = value.strip_prefix('"').and_then(|s| s.strip_suffix('"')) else { return false; };
            if v.bytes().any(|b| b == b'"' || b == b'\\' || b < 32) { return false; } v
        };
        if fields.insert(name, value.to_owned()).is_some() { return false; }
    }
    let expected = [("binding", binding.to_owned()), ("nonce", nonce.to_owned()), ("seq", seq.to_string()),
        ("phase", phase.to_owned()), ("status", status.to_owned()), ("mode", "UNSEALED_DIAGNOSTIC".into()), ("claim", claim.to_owned())];
    fields == expected.into_iter().collect()
}
fn bounded_output(path: &Path, limit: usize) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    let file = io(fs::File::open(path))?;
    io(file.take((limit + 1) as u64).read_to_end(&mut bytes))?;
    if bytes.len() > limit { return Err(error("native diagnostic output bound/trailing data")); }
    Ok(bytes)
}
fn check_owner() -> Result<()> {
    if super::compiler_session::cancelled() {
        return Err(error("prepared Lean proof check cancelled by compiler session shutdown"));
    }
    Ok(())
}

impl Native {
    fn configured_helper() -> Result<PathBuf> {
        let helper = PathBuf::from(std::env::var_os("WITCHY_WASM_NATIVE_HELPER").ok_or_else(|| error("diagnostic session requires operator native helper"))?);
        if !helper.is_absolute() || io(fs::canonicalize(&helper))? != helper { return Err(error("native helper must be absolute without symlink")); }
        Ok(helper)
    }
    fn launch(sdk: String, root: PathBuf, root_setting: PathBuf, helper: PathBuf, context: &str, v2: bool, keep: bool) -> Result<Self> {
        check_owner()?;
        let helper_id = io(digest::file(&helper))?;
        let binding = io(digest::bytes(format!("{sdk}:{helper_id}:{context}").as_bytes()))?;
        let mut random = [0u8; 16];
        io(fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut random)))?;
        let nonce = hex(&random);
        let path = std::env::temp_dir().join(format!("witchy-native-diagnostic-{}-{nonce}", std::process::id()));
        use std::os::unix::fs::DirBuilderExt;
        let mut dir = fs::DirBuilder::new();
        dir.mode(0o700);
        io(dir.create(&path))?;
        let out = io(fs::File::create(path.join("stdout")))?;
        let err = io(fs::File::create(path.join("stderr")))?;
        // Production inherits the launcher's group so an artifact timeout kills both
        // compiler and helper. The fixed helper creates threads, never subprocesses.
        // Diagnostics retain their independently owned process group.
        let private_group = keep;
        let mut command = Command::new(&helper);
        command.arg(&root).arg(&binding).arg(&nonce)
            .env_clear().env("LEAN_PATH", root.join("lib/lean")).current_dir(&path)
            .stdin(Stdio::piped()).stdout(out).stderr(err);
        if private_group { command.process_group(0); }
        let mut child = match command.spawn() {
            Ok(child) => child, Err(_) => { let _ = fs::remove_dir_all(&path); return Err(error("native diagnostic launch refused")); }
        };
        let pid = child.id() as i32;
        let group_id = if private_group { pid } else { unsafe { getpgid(0) } };
        if pid <= 1 || group_id <= 0 || unsafe { getpgid(pid) } != group_id {
            let _ = child.kill(); let _ = child.wait(); let _ = fs::remove_dir_all(&path);
            return Err(error("native diagnostic child group ownership unknown"));
        }
        let input = child.stdin.take();
        let mut native = Self {
            child, input, path, root, root_setting, helper, sdk, helper_id, binding, nonce,
            keep, private_group, group_id, stopped: false, cleanup_started: false, leader_reaped: false, writer: None, context: context.into(), seq: 0, offset: 0, v2, source: super::proof_wire2::ZERO.into(), body: super::proof_wire2::ZERO.into(),
            verified: false,
        };
        // The snapshot after LOAD is `verify`, which runs before anything the helper
        // replies to a request is used: this helper's own first request, or a spare's pool entry.
        let load = native.exchange("LOAD", "", "", "loaded-untrusted", "").and_then(|_| native.idle(false));
        if let Err(mut e) = load {
            native.retain_failure();
            // Unverified: not a proof's deadline (`proof::DEADLINES`), which names a stalled request.
            if e.message == "native diagnostic deadline" { e.message = "native diagnostic deadline at helper startup".into(); }
            return Err(e);
        }
        if keep { say_evidence(&native.path); }
        Ok(native)
    }
    /// Up to `SPARE_HELPERS` additional helpers launched like `like`, as far as they start. Their own
    /// failures are not a request's: they neither refuse it nor replace its evidence.
    fn spares(like: &Native) -> Vec<Native> {
        let mut spares = Vec::new();
        if super::compiler_session::cancelled() { return spares; }
        let _quiet = Quiet::on();
        for _ in 0..Spares::count() {
            match Native::launch(like.sdk.clone(), like.root.clone(), like.root_setting.clone(), like.helper.clone(), &like.context, like.v2, like.keep) {
                Ok(spare) => spares.push(spare),
                Err(_) => break,
            }
        }
        spares
    }
    /// `verify` the spares (and `first`, launched just before them), then keep the spares.
    /// On a refusal every one's evidence is retained, unread (`retain_failure`).
    fn verify_kept(first: Option<&mut Native>, mut spares: Vec<Native>, m: &mut Measurements) -> Result<()> {
        let mut all: Vec<&mut Native> = first.into_iter().collect();
        all.extend(spares.iter_mut());
        if let Err(e) = Native::verify(&mut all, m) {
            for spare in &mut spares { spare.retain_failure(); }
            return Err(e);
        }
        keep_spares(spares);
        Ok(())
    }
    /// The second half of every launch's bracket: one full SDK snapshot, taken after each of
    /// `natives` received LOAD, must equal the expected identity each was launched with (whose
    /// own snapshot preceded its launch), and the helper file must be unchanged. A snapshot
    /// is of content, so it serves every helper whose LOAD came before it.
    fn verify(natives: &mut [&mut Native], m: &mut Measurements) -> Result<()> {
        let Some(first) = natives.first() else { return Ok(()) };
        let (sdk_after, helper_after) = Native::snapshot(&first.root, &first.helper, m)?;
        for native in natives.iter() {
            if native.root != first.root || native.helper != first.helper || sdk_after != native.sdk || helper_after != native.helper_id {
                return Err(error("native diagnostic startup identity changed"));
            }
        }
        for native in natives.iter_mut() { native.verified = true; }
        Ok(())
    }
    /// The SDK and helper file as they are now, for the check after a LOAD.
    fn snapshot(root: &Path, helper: &Path, m: &mut Measurements) -> Result<(String, String)> {
        let phase = Instant::now();
        let sdk = io(digest::installation(root))?;
        m.installation_hash_b_ns += phase.elapsed().as_nanos();
        m.installation_snapshots += 1;
        Ok((sdk, io(digest::file(helper))?))
    }
    fn exchange(&mut self, op: &str, module: &str, marker: &str, expected: &str, claim: &str) -> Result<String> {
        check_owner()?;
        let extra = if op != "CHECK_DIAG" { String::new() } else {
            format!(",\"bytes\":{},\"marker\":\"{marker}\",\"claim\":\"{claim}\"", module.len())
        };
        let v2 = self.v2;
        let v2context = if v2 { io(digest::bytes(self.context.as_bytes()))? } else { super::proof_wire2::ZERO.into() };
        let v2module = if !v2 || module.is_empty() { super::proof_wire2::ZERO.into() } else { io(digest::bytes(module.as_bytes()))? };
        let empty = matches!(op, "LOAD" | "STOP");
        let v2source = if empty { super::proof_wire2::ZERO.to_string() } else { self.source.clone() };
        let v2body = if empty { super::proof_wire2::ZERO.to_string() } else { self.body.clone() };
        let binding = self.binding.clone(); let nonce = self.nonce.clone();
        let request = super::proof_wire2::Request { binding: &binding, nonce: &nonce, seq: self.seq, op, context: &v2context, source: &v2source, module: &v2module, body: &v2body, bytes: module.len(), marker };
        let reply = |line: &str, status: &str| if v2 { request.reply(line, status) } else { known_reply(line, &binding, &nonce, request.seq, op, status, claim) };
        let header = if self.v2 { request.header().ok_or_else(|| error("body diagnostic request identity refused"))? } else { format!("{{\"binding\":\"{}\",\"nonce\":\"{}\",\"op\":\"{op}\",\"seq\":{}{extra}}}\n", self.binding, self.nonce, self.seq) };
        if header.len() > 4096 || module.len() > 65536 { return Err(error("native diagnostic input bound")); }
        // Retain exact bounded frames/modules and raw replies for Root's independent evidence.
        io(fs::write(self.path.join(format!("request-{}.json", self.seq)), &header))?;
        if !module.is_empty() { io(fs::write(self.path.join(format!("request-{}.lean", self.seq)), module))?; }
        let mut bytes = header.into_bytes();
        bytes.extend_from_slice(module.as_bytes());
        let mut input = self.input.take().ok_or_else(|| error("native diagnostic input unavailable"))?;
        let (send, receive) = mpsc::channel();
        // A blocked writer cannot suppress the parent deadline; killing our child closes its pipe.
        self.writer = Some(std::thread::spawn(move || {
            let result = input.write_all(&bytes).and_then(|_| input.flush());
            let _ = send.send((input, result));
        }));
        let deadline = Deadline::start(self.child.id());
        let base = self.offset;
        let mut output = String::new();
        let payload = matches!(op, "CHECK_DIAG" | "CHECK" | "INSTALL_BODY");
        let mut began = !payload;
        let mut complete = false;
        loop {
            check_owner()?;
            if self.input.is_none() {
                match receive.try_recv() {
                    Ok((input, result)) => {
                        io(result)?;
                        self.input = Some(input);
                        if self.writer.take().unwrap().join().is_err() { return Err(error("native diagnostic writer panicked")); }
                    }
                    Err(mpsc::TryRecvError::Disconnected) => return Err(error("native diagnostic writer disconnected")),
                    Err(mpsc::TryRecvError::Empty) => (),
                }
            }
            if deadline.expired().is_some() { return Err(error("native diagnostic deadline")); }
            if io(fs::metadata(self.path.join("stderr")))?.len() != 0 { return Err(error("native diagnostic stderr refused")); }
            let length = io(fs::metadata(self.path.join("stdout")))?.len() as usize;
            if length < self.offset || length.saturating_sub(base) > 65536 { return Err(error("native diagnostic output bound")); }
            let bytes = bounded_output(&self.path.join("stdout"), base + 65536)?;
            #[cfg(test)]
            let bytes = tests::snapshot(op, &mut self.child, bytes, base);
            if bytes.len() < self.offset || bytes.len().saturating_sub(base) > 65536 { return Err(error("native diagnostic output bound")); }
            if complete {
                if self.offset != bytes.len() { return Err(error("native diagnostic trailing data")); }
                if self.input.is_some() { return Ok(output); }
            }
            while let Some(end) = bytes[self.offset..].iter().position(|b| *b == b'\n') {
                let line = std::str::from_utf8(&bytes[self.offset..self.offset + end]).map_err(|_| error("native diagnostic UTF8 refused"))?;
                self.offset += end + 1;
                if payload && !began && reply(line, "begin") { began = true; continue; }
                if began && reply(line, expected) {
                    complete = true;
                    if self.offset != bytes.len() { return Err(error("native diagnostic trailing data")); }
                    if self.input.is_some() { return Ok(output); }
                    break;
                }
                if began && payload {
                    if let Some(message) = line.strip_prefix(if v2 { "BODY_INTERFACE_REUSE_DIAGNOSTIC:" } else { "UNSEALED_DIAGNOSTIC:" }) { output.push_str(message); output.push('\n'); continue; }
                }
                return Err(error("native diagnostic protocol or proof refusal"));
            }
            if !complete && (self.leader_reaped || io(self.child.try_wait())?.is_some()) {
                // STOP alone expects the helper to exit. Its final reply can
                // land between the file snapshot and try_wait. Read once more
                // after reap under the same limits and protocol checks. A
                // missing reply still fails, and close_checked checks status.
                let final_read = op == "STOP" && !self.leader_reaped;
                self.leader_reaped = true;
                if final_read { continue; }
                return Err(error("native diagnostic child exited"));
            }
            // CHECK and STOP are on the edit-to-output path. Keep the
            // request deadline and ownership checks with a shorter reply poll.
            let interval = if matches!(op, "CHECK" | "STOP") { 1 } else { 5 };
            std::thread::sleep(Duration::from_millis(interval));
        }
    }
    fn idle(&mut self, allow_clean_exit: bool) -> Result<()> {
        match io(self.child.try_wait())? {
            Some(status) if allow_clean_exit && status.success() => self.leader_reaped = true,
            Some(_) => { self.leader_reaped = true; return Err(error("native diagnostic late child exit")); }
            None if unsafe { getpgid(self.child.id() as i32) } == self.group_id => (),
            None => return Err(error("native diagnostic late group ownership unknown")),
        }
        if bounded_output(&self.path.join("stdout"), self.offset)?.len() != self.offset {
            return Err(error("native diagnostic completed output was truncated"));
        }
        bounded_output(&self.path.join("stderr"), 0)?;
        Ok(())
    }
    fn join_writer(&mut self) -> Result<()> {
        let start = Instant::now();
        if let Some(writer) = self.writer.as_ref() {
            while !writer.is_finished() {
                if start.elapsed() > Duration::from_secs(1) {
                    return Err(error("native diagnostic writer completion unknown; ownership retained"));
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        if let Some(writer) = self.writer.take() {
            writer.join().map_err(|_| error("native diagnostic cleanup writer panicked"))?;
        }
        Ok(())
    }
    fn wait_leader(&mut self) -> Result<()> {
        let start = Instant::now();
        loop {
            if io(self.child.try_wait())?.is_some() {
                self.leader_reaped = true;
                return Ok(());
            }
            if start.elapsed() > Duration::from_secs(1) {
                return Err(error("native diagnostic child exit remains unknown"));
            }
            // After a closed reply the leader normally exits within a few
            // milliseconds. Back off for a child that remains live.
            let interval = if start.elapsed() < Duration::from_millis(5) {
                Duration::from_micros(250)
            } else {
                Duration::from_millis(5)
            };
            std::thread::sleep(interval);
        }
    }
    fn close_checked(&mut self) -> Result<()> {
        if self.stopped { return Ok(()); }
        if self.seq < if self.v2 { BODY_OPERATIONS + 1 } else { 8 } {
            self.seq += 1;
            self.exchange("STOP", "", "", "closed", "")?;
        }
        self.wait_leader()?;
        self.idle(true)?;
        self.stop()
    }
    fn stop(&mut self) -> Result<()> {
        if self.stopped { return Ok(()); }
        // Never retry a group signal after a prior uncertain cleanup/reaped PID.
        if self.cleanup_started { return Err(error("native diagnostic cleanup remains unknown")); }
        self.cleanup_started = true;
        self.input.take();
        if !self.private_group {
            // Never signal the inherited group: it belongs to the caller. Child
            // retains wait ownership, so kill cannot target a reused/reaped PID.
            if !self.leader_reaped { self.leader_reaped = io(self.child.try_wait())?.is_some(); }
            if !self.leader_reaped {
                // A clean exit can race kill; wait on the owned child in either case.
                let killed = self.child.kill();
                if let Err(error) = self.wait_leader() { io(killed)?; return Err(error); }
            }
            self.join_writer()?;
            self.stopped = true;
            return Ok(());
        }
        let group = -(self.child.id() as i32);
        if !self.leader_reaped { self.leader_reaped = io(self.child.try_wait())?.is_some(); }
        // macOS may remove process metadata before WNOHANG observes our child's
        // terminal status. Wait only on that owned Child; absence alone is not death.
        if !self.leader_reaped && unsafe { getpgid(self.child.id() as i32) } == -1
            && std::io::Error::last_os_error().raw_os_error() == Some(3) {
            self.wait_leader()?;
        }
        // Once try_wait reaped the leader, its numeric PGID may be reused: observe only.
        if !self.leader_reaped {
            if unsafe { kill(group, 9) } != 0 && std::io::Error::last_os_error().raw_os_error() != Some(3) {
                self.leader_reaped = io(self.child.try_wait())?.is_some();
                if !self.leader_reaped {
                    if self.child.kill().is_ok() && self.wait_leader().is_ok() { let _ = self.join_writer(); }
                    return Err(error("native diagnostic group kill refused; ownership retained unknown"));
                }
            }
            if !self.leader_reaped { self.wait_leader()?; }
        }
        // Only join after kill/wait has broken our writer's potentially blocked pipe.
        self.join_writer()?;
        let start = Instant::now();
        loop {
            if unsafe { kill(group, 0) } != 0 {
                if std::io::Error::last_os_error().raw_os_error() != Some(3) {
                    return Err(error("native diagnostic group release unknown"));
                }
                self.stopped = true;
                return Ok(());
            }
            if start.elapsed() > Duration::from_secs(1) { return Err(error("native diagnostic descendant group remains")); }
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    fn retain_failure(&mut self) { self.retain(false); }
    /// `read_next`: the caller reads this as a request's refusal, then calls `settle_refusal`.
    fn retain(&mut self, read_next: bool) {
        // Cancelled production work drops normally. Drop still retains evidence
        // if it cannot confirm child or writer cleanup.
        if !self.keep && super::compiler_session::cancelled() {
            return;
        }
        self.keep = true;
        let mut whole = true;
        // Stop before retaining a bounded prefix; record original sizes on a limit violation.
        if let Err(e) = self.stop() { super::compiler_diagnostic!("{}: {}", e.code, e.message); }
        for (name, limit) in [("stdout", 9 * 65536), ("stderr", 65536)] {
            let path = self.path.join(name);
            if let Ok(meta) = fs::metadata(&path) {
                if meta.len() > limit {
                    whole = false;
                    super::compiler_diagnostic!("native diagnostic {name} original bytes: {}", meta.len());
                    if self.stopped { let _ = fs::OpenOptions::new().write(true).open(path).and_then(|f| f.set_len(limit)); }
                }
            }
        }
        // Only a helper a snapshot after its LOAD has verified may have its output read back
        // as a request's refusal; another's stays on disk as raw evidence.
        if self.verified { LAST_FAILURE.set(Some(self.path.clone())); }
        if QUIET.get() { return; }
        if read_next && self.verified && self.stopped && whole { UNSAID.set(true); } else { say_evidence(&self.path); }
    }

}
impl Drop for Native {
    fn drop(&mut self) {
        if let Err(e) = self.stop() { self.keep = true; super::compiler_diagnostic!("{}: {}", e.code, e.message); }
        if let Some(writer) = self.writer.take() {
            super::compiler_diagnostic!("native diagnostic outstanding writer retained: child {}; evidence {}", self.child.id(), self.path.display());
            OUTSTANDING_WRITERS.lock().unwrap_or_else(|e| e.into_inner()).push((self.child.id(), self.path.clone(), writer));
        }
        if !self.keep { let _ = fs::remove_dir_all(&self.path); }
    }
}
impl Session {
    pub(super) fn publishing() -> Result<Option<Self>> {
        super::ready::Binding::configured()?.map(Self::for_binding).transpose()
    }
    pub(super) fn for_binding(binding: super::ready::Binding) -> Result<Self> {
        let mut session = Self::body_generation(&binding.sdk)?;
        session.ready = Some(binding);
        Ok(session)
    }
    /// A single-use LOAD, with the ordinary identity bracket repeated when the
    /// subsequent proof request consumes it.
    pub(super) fn stage(&mut self, ring: bool) -> Result<()> {
        let binding = self.ready.as_ref().ok_or_else(|| error("preload requires a ready binding"))?;
        binding.validate()?;
        if ring && super::proof_cache::Cache::configured(Some(&binding.identity))?.is_none() {
            return Err(error("ring support preload requires a configured proof cache"));
        }
        let compiler = io(digest::file(&io(std::env::current_exe())?))?;
        let imports = io(digest::bytes(super::proof::IMPORTS.as_bytes()))?;
        let audit = io(digest::bytes(super::proof::AUDIT.as_bytes()))?;
        let sdk = io(digest::installation(&binding.root))?;
        if sdk != binding.sdk { return Err(error("preload SDK identity differs")); }
        let context = bound_context(&super::proof::checker_context(&compiler, &imports, &audit), Some(&sdk));
        let mut native = Native::launch(sdk, binding.root.clone(), binding.root.clone(),
            binding.helper.clone(), &context, true, false)?;
        if native.helper_id != binding.helper_id { return Err(error("preload helper identity differs")); }
        if ring {
            let key = io(digest::bytes(format!("{context}:fixed-ring-support").as_bytes()))?;
            let typed_key = super::proof_body::BodyKey::parse(&key)?;
            let marker = format!("WITCHY_RING_SUPPORT_INSTALL_V2:{key}:1");
            let body = super::proof_module::stage_ring_support(&typed_key, &marker)?;
            native.source = io(digest::bytes(body.as_bytes()))?;
            native.body = key.clone();
            native.seq += 1;
            let output = native.exchange("INSTALL_BODY", &body, &marker, "ok", "")?;
            super::proof::validate_body_install(&output, &marker, &key)?;
            native.idle(false)?;
            self.installed_body = Some(key);
            self.staged_ring = true;
        }
        // The post-LOAD snapshot also covers the residents installed above.
        Native::verify(&mut [&mut native], &mut Measurements::default())?;
        self.native = Some(native);
        self.staged = true;
        Ok(())
    }

    pub(super) fn begin_staged_scan<'scope, 'env>(&mut self, scope: &'scope std::thread::Scope<'scope, 'env>) {
        let Some(root) = self.ready.as_ref().filter(|_| self.staged && self.staged_ring).map(|b| b.root.clone()) else { return };
        if let Ok(path) = std::env::current_exe() {
            let (send, result) = mpsc::sync_channel(1);
            let executable = path.clone();
            if std::thread::Builder::new().name("proof-compiler-hash".into()).spawn_scoped(scope, move || {
                let start = Instant::now();
                let digest = digest::file(&executable);
                let _ = send.send((digest, start.elapsed().as_nanos()));
            }).is_ok() {
                self.early_compiler_hash = Some(EarlyScan { root: path, result });
            }
        }
        let (send, result) = mpsc::sync_channel(1);
        let scan_root = root.clone();
        if std::thread::Builder::new().name("proof-sdk-scan".into()).spawn_scoped(scope, move || {
            let start = Instant::now();
            let digest = digest::installation(&scan_root);
            let _ = send.send((digest, start.elapsed().as_nanos()));
        }).is_ok() {
            self.early_scan = Some(EarlyScan { root, result });
        }
    }

    pub(super) fn take_early_compiler_hash(&mut self, path: &Path) -> Option<(std::io::Result<String>, u128)> {
        self.early_compiler_hash.take().filter(|scan| scan.root == path)?.result.recv().ok()
    }

    pub(super) fn production(&self) -> bool { self.ready.is_some() }
    /// What a cached proof is tied to: the selected checker record (helper, SDK and helper source hashes).
    pub(super) fn note_cached_proofs(&mut self) { self.used_cached_proofs = true; }
    pub(super) fn cache_identity(&self) -> Option<&str> { self.ready.as_ref().map(|binding| binding.identity.as_str()) }
    #[cfg(any(test, target_os = "macos"))]
    pub(super) fn poisoned(&self) -> bool { self.poisoned }
    pub(super) fn available(&self) -> bool {
        // Reserve a possible INSTALL before planning the next source, plus STOP.
        // This prevents a late first generic body from turning a clean budget end into a protocol refusal.
        let limit = BODY_OPERATIONS - usize::from(self.installed_body.is_none());
        !self.poisoned && (!self.answers.waiting.is_empty() || self.native.as_ref().is_none_or(|n| n.seq < limit))
    }
    /// Renew only a healthy, exhausted production helper. The original operator
    /// selection belongs to the whole build loop, not to individual helpers.
    /// Never reread the environment to silently change generation or fall back.
    pub(super) fn renew(&mut self) -> Result<()> {
        if self.poisoned || self.available() { return Err(error("checker renewal requires healthy budget exhaustion")); }
        let binding = self.ready.clone().ok_or_else(|| error("only production checkers may renew"))?;
        binding.validate()?;
        self.validate_publication()?;
        self.finish()?; // Checked STOP and actual child reap precede replacement.
        binding.validate()?;
        // Clear all query/library state. The next proof performs normal full
        // startup SDK A/B checks and kernel-checks the freshly installed body.
        *self = Self::for_binding(binding)?;
        Ok(())
    }
    /// Replace an exhausted helper between the requests of one build, keeping
    /// that build's request and source identity. Startup checks repeat in full.
    pub(super) fn renew_within_build(&mut self) -> Result<()> {
        let (request, source) = (self.request.clone(), self.source.clone());
        self.renew()?;
        self.request = request;
        self.source = source;
        Ok(())
    }
    pub(super) fn validate_publication(&mut self) -> Result<()> {
        if self.poisoned { return Err(error("build session refused; restart required")); }
        if (self.native.is_some() || self.used_cached_proofs) && let Some(binding) = &self.ready {
            binding.validate()?;
        }
        self.validate_idle()
    }
    /// Operator explicitly assumes the selected private copy stays unchanged until exit.
    /// This is not a verified immutable object or a portable proof-publication policy.
    pub(super) fn trusted_generation(expected: &str) -> Result<Self> {
        if expected.len() != 64 || !expected.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
            return Err(error("trusted generation requires a lowercase SHA256 identity"));
        }
        Ok(Self { expected_generation: Some(expected.into()), ..Self::default() })
    }
    pub(super) fn body_generation(expected: &str) -> Result<Self> {
        let mut session = Self::trusted_generation(expected)?;
        session.body_mode = true;
        Ok(session)
    }
    pub(super) fn body_enabled(&self) -> bool { self.body_mode }
    pub(super) fn installed_body(&self) -> Option<&str> { self.installed_body.as_deref() }
    pub(super) fn staged_ring_support(&self) -> Option<&str> {
        self.staged_ring.then(|| self.installed_body()).flatten()
    }
    pub(super) fn queue_body(&mut self, key: &str, module: String, marker: String) -> Result<()> {
        if !self.body_mode || self.poisoned || self.installed_body.is_some() || self.pending_body.is_some()
            || !super::proof_wire2::hash(key) || key == super::proof_wire2::ZERO { self.refuse(); return Err(error("body diagnostic install state refused")); }
        self.pending_body = Some((key.into(), module, marker));
        Ok(())
    }
    pub(super) fn select_body(&mut self, key: Option<&str>) -> Result<()> {
        if !self.body_mode || self.poisoned { self.refuse(); return Err(error("body diagnostic selection state refused")); }
        if let Some(key) = key {
            let pending = self.pending_body.as_ref().map(|(key, _, _)| key.as_str());
            if key == super::proof_wire2::ZERO || !super::proof_wire2::hash(key) || (Some(key) != self.installed_body.as_deref() && Some(key) != pending) {
                self.refuse(); return Err(error("body diagnostic selected interface unavailable"));
            }
        }
        self.selected_body = key.map(str::to_owned);
        Ok(())
    }
    pub(super) fn trust_fields(&self) -> String {
        if let Some(binding) = &self.ready {
            return format!(",\"trust_policy\":\"selected_readonly_generation_no_concurrent_mutation\",\"verified_immutable\":false,\"sdk_path_currentness\":false,\"generation_selection\":\"until_session_exit\",\"ready_binding_sha256\":\"{}\",\"body_interface_reuse\":{},\"axiom_allowlist\":[\"propext\",\"Classical.choice\",\"Quot.sound\"]", binding.identity, self.selected_body.is_some());
        }
        let fields = self.expected_generation.as_ref().map(|expected| format!(",\"trust_policy\":\"selected_readonly_generation_no_concurrent_mutation\",\"expected_generation_sha256\":\"{expected}\",\"startup_sdk_checked\":{},\"verified_immutable\":false,\"sdk_path_currentness\":false,\"generation_selection\":\"until_session_exit\"", self.native.is_some())).unwrap_or_default();
        if self.body_mode { format!("{fields},\"body_interface_reuse\":true,\"library_slots\":1,\"library_installed\":{},\"body_install_ns\":{},\"body_application_selected\":{}", self.installed_body.is_some(), self.body_install_ns, self.selected_body.is_some()) } else { fields }
    }
    pub(super) fn diagnostic_identity(&self) -> (&'static str, &'static str) {
        if self.production() { return ("selected_generation_kernel_checks", "witchy.selected-generation.kernel.v1"); }
        if self.body_mode { return ("body_interface_session_diagnostic", "witchy.body-interface.session.diagnostic.v2"); }
        if self.expected_generation.is_some() {
            ("trusted_generation_session_diagnostic", "witchy.trusted-generation.session.diagnostic.v1")
        } else { ("native_session_diagnostic", "witchy.native.session.diagnostic.v1") }
    }
    pub(super) fn mode(&self) -> &'static str {
        if self.production() { return "SELECTED_GENERATION_KERNEL_CHECKS"; }
        if self.body_mode { return super::proof_wire2::MODE; }
        if self.expected_generation.is_some() { "TRUSTED_GENERATION_DIAGNOSTIC" } else { "UNSEALED_DIAGNOSTIC" }
    }
    pub(super) fn refuse(&mut self) { self.end_refused(false); }
    fn end_refused(&mut self, read_next: bool) {
        self.poisoned = true;
        if let Some(mut native) = self.native.take() { native.retain(read_next); }
    }
    pub(super) fn finish(&mut self) -> Result<()> {
        if let Some(native) = self.native.as_mut() {
            if let Err(e) = native.close_checked() { self.refuse(); return Err(e); }
        }
        self.native.take();
        Ok(())
    }
    pub(super) fn validate_idle(&mut self) -> Result<()> {
        let result = match self.native.as_mut() { Some(native) => native.idle(native.stopped || native.seq == 8), None => Ok(()) };
        if result.is_err() { self.refuse(); }
        result
    }
    pub(super) fn request(&mut self, id: &str, source: &str) { self.request = format!("{id}:{source}"); self.source = source.into(); self.selected_body = None; self.independent.clear(); self.answers = Answers::default(); }
    /// Check these requests side by side once the first of them is run; the caller still runs
    /// each in order. Only a checker whose imports are packed loads fast enough to start several.
    pub(super) fn check_together(&mut self, requests: &[(String, String, usize)]) {
        if self.pending_body.is_none() && self.selected_body.is_none() && self.installed_body.is_none()
            && self.ready.as_ref().is_some_and(|binding| binding.fixed_header) && requests.len() >= 2 {
            self.independent = requests.iter().map(|(module, marker, _)| (module.clone(), marker.clone())).collect();
        }
    }
    /// How long the last request ran.
    pub(super) fn took(&self) -> Duration { self.took.unwrap_or_default() }
    /// After a refusal: the later requests that had passed, by their distance after it.
    pub(super) fn passed_beside(&mut self) -> Vec<(usize, String)> { std::mem::take(&mut self.answers.beside) }
    pub(super) fn run(&mut self, module: &str, marker: &str, context: &str, m: &mut Measurements) -> Result<(String, String, String)> {
        self.run_post_check::<fn() -> Result<()>>(module, marker, context, m, None)
    }
    pub(super) fn run_post_check<F: FnOnce() -> Result<()> + Send>(&mut self, module: &str, marker: &str, context: &str, m: &mut Measurements,
        post_check: Option<F>) -> Result<(String, String, String)> {
        // Setup can refuse before creating any evidence for this request.
        LAST_FAILURE.set(None);
        UNSAID.set(false);
        if self.poisoned || !OUTSTANDING_WRITERS.lock().unwrap_or_else(|e| e.into_inner()).is_empty() {
            return Err(error("native diagnostic session poisoned or outstanding writer retained"));
        }
        self.took = None;
        let began = Instant::now();
        let result = self.run_inner(module, marker, context, m, post_check);
        self.took.get_or_insert_with(|| began.elapsed());
        if result.is_err() {
            SPARES.with_borrow_mut(|pool| if let Some(pool) = pool { pool.refused = true });
            self.end_refused(self.ready.is_some() && !debug_proofs());
        }
        result
    }
    /// End this session's use of its helper. Inside a `Spares` scope a healthy verified
    /// production helper with budget left is kept for the next probe session instead.
    pub(super) fn park(&mut self) -> Result<()> {
        let keep = spares_open() && !self.poisoned && self.ready.is_some() && self.installed_body.is_none()
            && self.pending_body.is_none() && self.available() && self.native.as_ref().is_some_and(|native| native.verified);
        if !keep { return self.finish(); }
        let mut native = self.native.take().unwrap();
        // Only a helper still running with no late output is kept.
        if let Err(e) = native.idle(false) { self.poisoned = true; native.retain_failure(); return Err(e); }
        keep_spares(vec![native]);
        Ok(())
    }
    fn run_inner<F: FnOnce() -> Result<()> + Send>(&mut self, module: &str, marker: &str, context: &str, m: &mut Measurements,
        post_check: Option<F>) -> Result<(String, String, String)> {
        let context = bound_context(context, self.expected_generation.as_deref());
        let phase = Instant::now();
        if let Some(binding) = &self.ready { binding.validate()?; }
        if !self.answers.waiting.is_empty() { return self.answer(marker, &context); }
        let configured = match &self.ready { Some(binding) => binding.root.clone(), None =>
            crate::compiler::lean_root::configured().ok_or_else(|| error("native diagnostic requires trusted Lean root"))? };
        let helper = match &self.ready { Some(binding) => binding.helper.clone(), None => Native::configured_helper()? };
        if !configured.is_absolute() { return Err(error("native diagnostic root must be absolute")); }
        let root = io(fs::canonicalize(&configured))?;
        m.configuration_ns += phase.elapsed().as_nanos();
        let staged = std::mem::take(&mut self.staged);
        if staged {
            let native = self.native.as_mut().expect("staged helper");
            native.idle(false)?;
            native.verified = false;
        }
        let per_request_scans = self.expected_generation.is_none();
        if self.native.is_none() && !per_request_scans && self.ready.is_some() && self.independent.is_empty() && self.pending_body.is_none() {
            // A kept helper was launched for this same selection and verified (`Spares`).
            let (expected, selected) = (self.expected_generation.as_deref(), self.ready.as_ref().map(|binding| binding.helper_id.as_str()));
            let fits = |n: &Native| n.verified && !n.keep && n.v2 == self.body_mode && Some(n.sdk.as_str()) == expected && Some(n.helper_id.as_str()) == selected
                && n.root_setting == configured && n.root == root && n.helper == helper && n.context == context && n.seq + 1 < BODY_OPERATIONS;
            self.native = SPARES.with_borrow_mut(|pool| {
                let kept = &mut pool.as_mut()?.kept;
                let at = kept.iter().position(fits)?;
                Some(kept.swap_remove(at))
            });
            // One that exited or wrote since is discarded (its evidence kept, never this
            // request's), and this session launches its own as if none were kept. A kept helper's
            // evidence holds its earlier probes' requests too; only a refused one prints errors.
            if let Some(mut native) = self.native.take_if(|native| native.idle(false).is_err()) {
                let last = LAST_FAILURE.with_borrow_mut(Option::take);
                native.retain_failure();
                LAST_FAILURE.set(last);
            }
        }
        let phase = Instant::now();
        let scanned = self.native.is_none() || per_request_scans || staged;
        let sdk = if scanned {
            let (digest, duration) = if staged && let Some(early) = self.early_scan.take().filter(|scan| scan.root == root) {
                early.result.recv().map_err(|_| error("staged SDK scan worker failed"))?
            } else {
                let result = digest::installation(&root);
                (result, phase.elapsed().as_nanos())
            };
            let sdk = io(digest)?;
            m.installation_hash_a_ns += duration;
            m.installation_snapshots += 1;
            sdk
        } else { self.native.as_ref().unwrap().sdk.clone() };
        if self.expected_generation.as_ref().is_some_and(|expected| expected != &sdk) {
            return Err(error("trusted generation differs from expected startup identity"));
        }
        if self.native.is_none() {
            self.native = Some(Native::launch(sdk.clone(), root.clone(), configured.clone(), helper.clone(), &context, self.body_mode, self.ready.is_none())?);
            if self.ready.as_ref().is_some_and(|binding| binding.helper_id != self.native.as_ref().unwrap().helper_id) {
                return Err(error("selected ready binding/root/helper changed; restart with a new generation"));
            }
            if self.ready.is_some() && !per_request_scans && spares_refused() {
                // An explanation probe: start the next probes' helpers now, after the same
                // snapshot, and verify them all with one snapshot after their LOADs.
                let native = self.native.as_mut().unwrap();
                let spares = Native::spares(native);
                Native::verify_kept(Some(native), spares, m)?;
            }
        }
        let native = self.native.as_ref().unwrap();
        if native.root_setting != configured || native.root != root || helper != native.helper
            || native.sdk != sdk || native.context != context || io(digest::file(&native.helper))? != native.helper_id {
            return Err(error("native diagnostic pinned inputs changed"));
        }
        if native.seq >= if self.body_mode { BODY_OPERATIONS } else { 8 } { return Err(error("native diagnostic request cap; restart")); }
        if !self.independent.is_empty() {
            self.check_wave(&context, scanned, m)?;
            return self.answer(marker, &context);
        }
        let native = self.native.as_mut().unwrap();
        // Every exchange of this request; nothing it replied leaves this call before the checks below.
        let result = (|| {
            if self.body_mode {
                native.source = self.source.clone();
                if let Some((key, install, install_marker)) = self.pending_body.take() {
                    if native.seq >= BODY_OPERATIONS - 1 { return Err(error("body install would exhaust operation budget")); }
                    native.seq += 1; native.body = key.clone();
                    let install_start = Instant::now();
                    let output = native.exchange("INSTALL_BODY", &install, &install_marker, "ok", "")?;
                    super::proof::validate_body_install(&output, &install_marker, &key)?;
                    native.idle(false)?;
                    self.body_install_ns = install_start.elapsed().as_nanos();
                    self.installed_body = Some(key);
                }
                native.body = self.selected_body.clone().unwrap_or_else(|| super::proof_wire2::ZERO.into());
            }
            native.seq += 1;
            let phase = Instant::now();
            let claim = io(digest::bytes(format!("{}:{context}:{module}", self.request).as_bytes()))?;
            let result = native.exchange(if self.body_mode { "CHECK" } else { "CHECK_DIAG" }, module, marker, "ok", &claim);
            let request = phase.elapsed().as_nanos();
            m.child_spawn_to_exit_ns += request;
            m.slowest_request_ns = m.slowest_request_ns.max(request);
            result
        })();
        // A fresh helper's post-LOAD snapshot: before anything it replied (output, an error,
        // refusal evidence or spares) leaves this call, so it also covers what it read since.
        let fresh = !native.verified;
        if fresh && result.is_ok() && let Some(post_check) = post_check {
            check_owner()?;
            std::thread::scope(|scope| -> Result<()> {
                let worker = scope.spawn(post_check);
                if staged {
                    // The only staged post-check callback is for a single request.
                    // Keep the terminal helper and evidence until the caller audits the
                    // reply. Publication still checks the binding and source after STOP.
                    let sdk_root = native.root.clone();
                    let sdk_scan = scope.spawn(move || {
                        let begin = Instant::now();
                        let digest = digest::installation(&sdk_root);
                        (digest, begin.elapsed().as_nanos())
                    });
                    let shutdown = native.idle(false).and_then(|_| native.close_checked());
                    let (after, ns) = sdk_scan.join().map_err(|_| error("post-CHECK SDK scan panicked"))?;
                    m.installation_hash_b_ns += ns;
                    m.installation_snapshots += 1;
                    if io(after)? != native.sdk || io(digest::file(&native.helper))? != native.helper_id {
                        return Err(error("native diagnostic startup identity changed"));
                    }
                    native.verified = true;
                    shutdown?;
                } else {
                    Native::verify(&mut [&mut *native], m)?;
                }
                worker.join().map_err(|_| error("post-check validation worker failed"))??;
                Ok(())
            })?;
        } else if fresh {
            check_owner()?;
            Native::verify(&mut [&mut *native], m)?;
        }
        if per_request_scans && !fresh {
            let phase = Instant::now();
            let after = io(digest::installation(&root))?;
            m.installation_hash_b_ns += phase.elapsed().as_nanos();
            m.installation_snapshots += 1;
            if after != sdk { native.verified = false; return Err(error("native diagnostic SDK changed during check")); }
        }
        if io(digest::file(&native.helper))? != native.helper_id { native.verified = false; return Err(error("native diagnostic helper changed during check")); }
        if result.is_err() && fresh && self.ready.is_some() && !per_request_scans && SPARES.with_borrow(|pool| pool.as_ref().is_some_and(|pool| pool.kept.is_empty())) {
            // A refusal: the explanation's probes follow. The snapshot that just verified this
            // helper is also the one taken just before these launches, as each launch has.
            // The refused helper is stopped first; its evidence is retained as before.
            if native.stop().is_ok() {
                let spares = Native::spares(native);
                // Spares that fail their snapshot are not kept (their evidence stays unread);
                // the refusal stands, and the next probe's own snapshot meets the change.
                let _ = Native::verify_kept(None, spares, m);
            }
        }
        let output = result?; // Preserve the primary protocol/proof error before late idle observations.
        native.idle(native.stopped || native.seq == 8)?;
        Ok((sdk, output, native.helper_id.clone()))
    }
    /// The reply a wave already has for the next request.
    fn answer(&mut self, marker: &str, context: &str) -> Result<(String, String, String)> {
        let answer = self.answers.waiting.pop_front().ok_or_else(|| error("independent check was not answered"))?;
        if answer.marker != marker || self.answers.context != context { return Err(error("independent check identity mismatch")); }
        self.took = Some(answer.took);
        match answer.reply {
            Ok(output) => Ok((self.answers.sdk.clone(), output, self.answers.helper_id.clone())),
            Err((error, refused)) => {
                // Its evidence is the request's, as if this session's own helper had refused.
                if refused.is_some() { self.native = refused; }
                Err(error)
            }
        }
    }
    /// Check the independent requests with up to `LANES` helpers: this session's and others
    /// launched like it, which end with the wave. The launch bracket is `Spares`': one snapshot
    /// before any of these launches, and one after the last LOAD, before a reply leaves this call.
    fn check_wave(&mut self, context: &str, scanned: bool, m: &mut Measurements) -> Result<()> {
        let requests = std::mem::take(&mut self.independent);
        let first = self.native.take().expect("a launched helper");
        if !first.v2 || first.keep { return Err(error("independent check state refused")); }
        let (sdk, helper_id) = (first.sdk.clone(), first.helper_id.clone());
        let (root, root_setting, helper) = (first.root.clone(), first.root_setting.clone(), first.helper.clone());
        if !scanned {
            let phase = Instant::now();
            let before = digest::installation(&root);
            m.installation_hash_a_ns += phase.elapsed().as_nanos();
            m.installation_snapshots += 1;
            if io(before)? != sdk { return Err(error("trusted generation differs from expected startup identity")); }
        }
        let source = &self.source;
        let waiting = Mutex::new(Waiting::new(requests.iter().map(|(module, _)| module.len())));
        let answers = Mutex::new(requests.iter().map(|_| None).collect::<Vec<Option<Answer>>>());
        // Returns the lane's live helper, why it could not start one, and why one did not close.
        let lane = |mut native: Option<Native>, keep: bool| {
            let close = |mut native: Native| native.close_checked().inspect_err(|_| native.retain_failure()).err();
            let mut unstarted = None;
            while locked(&waiting).any() {
                if let Some(full) = native.take_if(|native| native.seq >= BODY_OPERATIONS - 1) && let Some(error) = close(full) {
                    return (None, unstarted, Some(error));
                }
                let helper = match &mut native {
                    Some(native) => native,
                    none => match Native::launch(sdk.clone(), root.clone(), root_setting.clone(), helper.clone(), context, true, false) {
                        Ok(launched) => none.insert(launched),
                        Err(error) => { unstarted = Some(error); break; }
                    },
                };
                let Some(request) = locked(&waiting).take() else { break };
                let (module, marker) = &requests[request];
                (helper.source, helper.body) = (source.clone(), super::proof_wire2::ZERO.into());
                helper.seq += 1;
                let began = Instant::now();
                let reply = helper.exchange("CHECK", module, marker, "ok", "")
                    .and_then(|output| helper.idle(false).map(|()| output));
                let took = began.elapsed();
                let reply = reply.map_err(|error| {
                    locked(&waiting).refused(request);
                    (error, native.take())
                });
                locked(&answers)[request] = Some(Answer { marker: marker.clone(), reply, took });
            }
            let unclosed = if keep { None } else { native.take().and_then(close) };
            (native, unstarted, unclosed)
        };
        let lanes = std::thread::available_parallelism().map_or(1, |cores| cores.get()).min(LANES).min(requests.len());
        let owner = super::compiler_session::owner();
        let finished = std::thread::scope(|scope| {
            let others = (1..lanes).filter_map(|_| std::thread::Builder::new().name("proof-lane".into()).spawn_scoped(scope, || {
                super::compiler_session::adopt(owner.clone());
                let _quiet = Quiet::on();
                super::compiler_session::capture_diagnostics(|| lane(None, false))
            }).ok()).collect::<Vec<_>>();
            let mut finished = vec![Ok(lane(Some(first), true))];
            for other in others {
                finished.push(other.join().map_err(|_| error("independent check worker panicked")).map(|(finished, said)| {
                    for line in said.lines() { super::compiler_diagnostic!("{line}"); }
                    finished
                }));
            }
            finished
        });
        let (mut unstarted, mut failed) = (None, None);
        for lane in finished {
            match lane {
                Ok((native, start, close)) => {
                    if native.is_some() { self.native = native; }
                    unstarted = unstarted.or(start);
                    failed = failed.or(close);
                }
                Err(error) => failed = failed.or(Some(error)),
            }
        }
        let mut answers = answers.into_inner().unwrap_or_else(|e| e.into_inner());
        let mut natives = self.native.iter_mut().chain(answers.iter_mut().flatten()
            .filter_map(|answer| answer.reply.as_mut().err()?.1.as_mut())).collect::<Vec<_>>();
        // Until this passes nothing they replied may be read, not even a refusal's evidence.
        for native in &mut natives { native.verified = false; }
        check_owner()?;
        if let Some(error) = failed { return Err(error); }
        match Native::snapshot(&root, &helper, m) {
            Ok((sdk_after, helper_after)) if sdk_after == sdk && helper_after == helper_id => for native in &mut natives { native.verified = true; },
            changed => {
                for native in &mut natives { native.retain_failure(); }
                return Err(changed.err().unwrap_or_else(|| error("native diagnostic startup identity changed")));
            }
        }
        for took in answers.iter().flatten().map(|answer| answer.took.as_nanos()) {
            m.child_spawn_to_exit_ns += took;
            m.slowest_request_ns = m.slowest_request_ns.max(took);
        }
        self.answers = Answers { context: context.into(), sdk, helper_id, ..Answers::default() };
        let mut refused = None;
        for (request, (answer, (_, marker))) in answers.into_iter().zip(&requests).enumerate() {
            match (refused, answer) {
                (None, answer) => {
                    // Only a helper that would not start leaves a request before the first refusal.
                    let answer = answer.unwrap_or_else(|| Answer { marker: marker.clone(), took: Duration::ZERO,
                        reply: Err((unstarted.take().unwrap_or_else(|| error("independent check was not answered")), None)) });
                    if answer.reply.is_err() { refused = Some(request); }
                    self.answers.waiting.push_back(answer);
                }
                (Some(refused), Some(Answer { reply: Ok(output), .. })) => self.answers.beside.push((request - refused, output)),
                (Some(_), _) => (),
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn an_early_refusal_cannot_return_evidence_from_an_earlier_request() {
        LAST_FAILURE.set(Some(PathBuf::from("previous checker request")));
        let mut session = Session::default();
        session.refuse();
        let error = session.run("", "", "", &mut Measurements::default()).unwrap_err();
        assert!(error.message.contains("session poisoned"));
        assert!(take_last_failure().is_none());
    }

    #[test]
    fn reply_requires_exact_binding_state_types_and_complete_keyset() {
        let line = "WITCHY_RESIDENT_V1:{\"status\":\"ok\",\"binding\":\"ab\",\"nonce\":\"cd\",\"seq\":1,\"phase\":\"CHECK_DIAG\",\"mode\":\"UNSEALED_DIAGNOSTIC\",\"claim\":\"ef\"}";
        let accepts = |s: &str| known_reply(s, "ab", "cd", 1, "CHECK_DIAG", "ok", "ef");
        assert!(accepts(line));
        for bad in [
            line.replace("\"seq\":1", "\"seq\":\"1\""),
            line.replace("\"seq\":1", "\"seq\":2"),
            line.replace("\"claim\":\"ef\"", "\"claim\":\"other\""),
            line.replace("\"status\":\"ok\"", "\"status\":\"error\""),
            line.replace("\"claim\":\"ef\"", "\"claim\":\"ef\",\"claim\":\"ef\""),
            line.replace("\"claim\":\"ef\"", "\"claim\":\"ef\",\"extra\":0"),
            line.replace("\"claim\":\"ef\"", "\"claim\":\"e\\u0066\""),
            line.replace("UNSEALED_DIAGNOSTIC", "VERIFIED"),
        ] { assert!(!accepts(&bad), "{bad}"); }
    }
    #[test]
    fn actual_proof_free_pipeline_never_initializes_a_native_checker() {
        let mut session = Session::default();
        let (_, report, measurements) = super::super::compile_backend("fn main():\n    return\n", &[], Some(&mut session)).unwrap();
        assert!(session.native.is_none());
        assert_eq!(measurements.lean_invocations, 0);
        assert!(!report.contains("fresh_kernel_checks") && !report.contains("native_session_diagnostic"));
    }
    #[test]
    fn malformed_generation_identity_refuses_before_source_or_stdin() {
        for bad in [String::new(), "0".repeat(63), "A".repeat(64), format!("{}\n", "0".repeat(64))] {
            let error = super::super::diagnostic_trusted_generation_loop(Path::new("missing-source-must-not-be-read"), &bad).unwrap_err();
            assert!(error.contains("lowercase SHA256 identity"));
        }
    }
    #[test]
    fn explicit_generation_proof_free_pipeline_keeps_startup_lazy_and_bytes_identical() {
        let source = "fn main():\n    return\n";
        let expected = "5a".repeat(32);
        let mut session = Session::trusted_generation(&expected).unwrap();
        let (bytes, report, m) = super::super::compile_backend(source, &[], Some(&mut session)).unwrap();
        let (ordinary_bytes, ordinary_report, _) = super::super::compile_measured(source).unwrap();
        assert_eq!(bytes, ordinary_bytes); assert_eq!(report, ordinary_report);
        assert_eq!(m.proof.installation_snapshots, 0); assert!(session.native.is_none());
        assert_eq!(session.expected_generation.as_deref(), Some(expected.as_str()));
        assert!(session.trust_fields().contains("\"startup_sdk_checked\":false"));
    }

    /// A stand-in helper speaking the v2 wire: a check whose marker holds `FAIL` is refused
    /// (and, like the real helper, ends it). Its `load-count` file counts LOADs; when that count
    /// reaches the number in `change-at`, the LOAD also changes the SDK it was given, and at
    /// the number in `forge-at` it answers LOAD with a Lean error line naming the first goal.
    const FAKE_HELPER: &str = r#"#!/bin/sh
LC_ALL=C
export LC_ALL
here=${0%/*}
# The request's own fields, with `op` as `phase` and no `bytes`, plus a status and the mode.
reply() {
    fields=${line%\}}; fields="${fields%%,\"op\":*}${fields#*\"op\":\"$op\"}"; fields="${fields%%,\"bytes\":*}${fields#*,\"bytes\":$bytes}"
    printf 'WITCHY_RESIDENT_V2:%s,"phase":"%s","status":"%s","mode":"BODY_INTERFACE_REUSE_DIAGNOSTIC"}\n' "$fields" "$op" "$1"
}
while IFS= read -r line; do
    op=${line#*\"op\":\"}; op=${op%%\"*}; bytes=${line#*\"bytes\":}; bytes=${bytes%%,*}; marker=${line#*\"marker\":\"}; marker=${marker%%\"*}
    # The fixture's Lean source is newline terminated. Read it with shell
    # builtins and check its byte count without launching a process per check.
    remaining=$bytes
    while [ "$remaining" -gt 0 ]; do
        IFS= read -r text || exit 2
        remaining=$((remaining - ${#text} - 1))
    done
    [ "$remaining" -eq 0 ] || exit 2
    case $op in
        LOAD)
            count=0 change= forge=
            if [ -f "$here/load-count" ]; then read -r count < "$here/load-count" || exit 2; fi
            if [ -f "$here/change-at" ]; then read -r change < "$here/change-at" || exit 2; fi
            if [ -f "$here/forge-at" ]; then read -r forge < "$here/forge-at" || exit 2; fi
            count=$((count + 1))
            echo "$count" > "$here/load-count" || exit 2
            if [ "$count" = "$change" ]; then echo changed >> "$1/library"; fi
            if [ "$count" = "$forge" ]; then echo 'x.lean:1:1: error: forged'; exit 1; fi
            reply loaded-untrusted;;
        CHECK)
            reply begin
            case $marker in *FAIL*) reply error; exit 1;; esac
            reply ok;;
        STOP)
            if [ -f "$here/missing-stop" ]; then exit 0; fi
            reply closed
            if [ -f "$here/bad-stop" ]; then exit 1; fi
            if [ -f "$here/extra-stop" ]; then reply closed; fi
            exit 0;;
        *) exit 2;;
    esac
done
"#;
    struct Toolchain { dir: PathBuf, binding: super::super::ready::Binding }
    impl Toolchain {
        fn new(name: &str) -> Self {
            use std::os::unix::fs::PermissionsExt;
            let dir = std::env::temp_dir().canonicalize().unwrap().join(format!("witchy-spares-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(dir.join("sdk")).unwrap();
            fs::write(dir.join("sdk/library"), "selected\n").unwrap();
            let helper = dir.join("helper");
            fs::write(&helper, FAKE_HELPER).unwrap();
            fs::set_permissions(&helper, fs::Permissions::from_mode(0o755)).unwrap();
            let text = format!("witchy.ready-toolchain.v1\nhelper={}\nhelper_sha256={}\nsdk={}\nsdk_sha256={}\nhelper_mode=body-interface-v2\nsource_sha256=3a03a52e04eff6139819aa3a189794d47418ca7afec1e1320512c07136932ea8\ntrust_policy=selected_readonly_generation_no_concurrent_mutation\n",
                helper.display(), digest::file(&helper).unwrap(), dir.join("sdk").display(), digest::installation(&dir.join("sdk")).unwrap());
            fs::write(dir.join("binding"), text).unwrap();
            let binding = super::super::ready::Binding::load(&dir.join("binding")).unwrap();
            Self { dir, binding }
        }
        fn change_sdk_at_load(&self, load: usize) { fs::write(self.dir.join("change-at"), format!("{load}\n")).unwrap(); }
        fn forge_at_load(&self, load: usize) { fs::write(self.dir.join("forge-at"), format!("{load}\n")).unwrap(); }
        fn loads(&self) -> usize { fs::read_to_string(self.dir.join("load-count")).map_or(0, |n| n.trim().parse().unwrap()) }
        /// One request in a fresh session for the selected binding; its snapshot count.
        fn check(&self, marker: &str) -> (Result<(String, String, String)>, usize) { self.check_in("context", marker) }
        fn check_in(&self, context: &str, marker: &str) -> (Result<(String, String, String)>, usize) {
            let mut session = Session::for_binding(self.binding.clone()).unwrap();
            session.request("test", &"a".repeat(64));
            let mut m = Measurements::default();
            let result = session.run("theorem t : True := trivial\n", marker, context, &mut m);
            if result.is_ok() { session.park().unwrap(); }
            (result, m.installation_snapshots)
        }
    }
    impl Drop for Toolchain { fn drop(&mut self) { let _ = fs::remove_dir_all(&self.dir); } }
    fn kept() -> usize { SPARES.with_borrow(|pool| pool.as_ref().map_or(0, |pool| pool.kept.len())) }

    thread_local! {
        static STALE_STOP: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    // Force a snapshot from just before the helper's terminal reply,
    // followed by a poll after it exited. Affect only this test thread.
    pub(super) fn snapshot(op: &str, child: &mut Child, mut bytes: Vec<u8>, base: usize) -> Vec<u8> {
        if op == "STOP" && STALE_STOP.take() {
            bytes.truncate(base);
            let start = Instant::now();
            while child.try_wait().unwrap().is_none() {
                assert!(start.elapsed() < Duration::from_secs(1));
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        bytes
    }

    #[test]
    fn stop_can_arrive_between_the_last_read_and_exit_poll() {
        let toolchain = Toolchain::new("last-reply");
        let binding = &toolchain.binding;
        let context = bound_context("context", Some(&binding.sdk));
        let mut native = Native::launch(binding.sdk.clone(), binding.root.clone(),
            binding.root.clone(), binding.helper.clone(), &context, true, false).unwrap();
        STALE_STOP.set(true);
        native.close_checked().unwrap();
        assert!(native.stopped && native.leader_reaped);
        assert!(!STALE_STOP.get());
    }

    #[test]
    fn staged_terminal_check_refuses_a_failed_exit_after_closed_reply() {
        staged_stop_failure("bad-stop", "bad-stop", "late child exit");
    }

    #[test]
    fn reading_stop_after_exit_still_checks_status_and_exact_reply() {
        for (name, reason) in [
            ("bad-stop", "late child exit"),
            ("missing-stop", "child exited"),
            ("extra-stop", "trailing data"),
        ] {
            STALE_STOP.set(true);
            staged_stop_failure(&format!("after-exit-{name}"), name, reason);
            assert!(!STALE_STOP.get());
        }
    }

    fn staged_stop_failure(name: &str, marker: &str, reason: &str) {
        let toolchain = Toolchain::new(name);
        fs::write(toolchain.dir.join(marker), "").unwrap();
        let binding = &toolchain.binding;
        let context = bound_context("context", Some(&binding.sdk));
        let mut session = Session::for_binding(binding.clone()).unwrap();
        session.native = Some(Native::launch(binding.sdk.clone(), binding.root.clone(),
            binding.root.clone(), binding.helper.clone(), &context, true, false).unwrap());
        session.staged = true;
        let evidence = session.native.as_ref().unwrap().path.clone();
        session.request("test", &"a".repeat(64));
        let mut measurements = Measurements::default();
        let error = session.run_post_check("theorem t : True := trivial\n", "PASS:1",
            "context", &mut measurements, Some(|| Ok(()))).unwrap_err();
        assert!(error.message.contains(reason), "{error:?}");
        assert!(session.poisoned());
        assert_eq!(take_last_failure().as_ref(), Some(&evidence));
        assert!(evidence.join("stdout").is_file());
        fs::remove_dir_all(evidence).unwrap();
    }

    /// A session about to check one request per marker, each longer than the one before it.
    fn together(toolchain: &Toolchain, markers: &[String]) -> (Session, Vec<(String, String, usize)>) {
        let mut binding = toolchain.binding.clone();
        binding.fixed_header = true;
        let mut session = Session::for_binding(binding).unwrap();
        session.request("test", &"a".repeat(64));
        let requests = markers.iter().enumerate()
            .map(|(n, marker)| ("theorem t : True := trivial\n".repeat(n + 1), marker.clone(), 1)).collect::<Vec<_>>();
        session.check_together(&requests);
        (session, requests)
    }
    #[test]
    fn the_largest_waiting_request_is_taken_first_and_none_after_a_refusal() {
        let mut waiting = Waiting::new([5, 9, 1, 9, 7].into_iter());
        assert_eq!((waiting.take(), waiting.take()), (Some(1), Some(3)));
        waiting.refused(3);
        waiting.refused(4);
        assert!(waiting.any());
        assert_eq!((waiting.take(), waiting.take(), waiting.take()), (Some(0), Some(2), None));
        assert!(!waiting.any());
    }
    #[test]
    fn requests_checked_together_are_answered_in_order_past_one_helpers_budget() {
        let toolchain = Toolchain::new("together");
        let markers = (0..LANES * BODY_OPERATIONS + 3).map(|n| format!("PASS:{n}")).collect::<Vec<_>>();
        let (mut session, requests) = together(&toolchain, &markers);
        let mut m = Measurements::default();
        for (module, marker, _) in &requests {
            assert!(session.available());
            session.run(module, marker, "context", &mut m).unwrap();
        }
        // One snapshot before every launch and one after, however many helpers there were.
        assert_eq!(m.installation_snapshots, 2);
        assert!(toolchain.loads() >= 2);
        // A second group on the same session has its own bracket.
        session.check_together(&requests[..3]);
        for (module, marker, _) in &requests[..3] { session.run(module, marker, "context", &mut m).unwrap(); }
        assert!((4..=5).contains(&m.installation_snapshots));
        session.finish().unwrap();
    }
    #[test]
    fn the_first_refusal_in_request_order_is_reported_with_its_own_evidence() {
        let toolchain = Toolchain::new("first-refusal");
        // Later requests are longer, so the last ones are checked, and refused, first.
        let markers = (0..12).map(|n| format!("{}:{n}", if n == 2 || n >= 7 { "FAIL" } else { "PASS" })).collect::<Vec<_>>();
        let (mut session, requests) = together(&toolchain, &markers);
        let mut m = Measurements::default();
        for (module, marker, _) in &requests[..2] { session.run(module, marker, "context", &mut m).unwrap(); }
        assert!(take_last_failure().is_none());
        assert!(session.run(&requests[2].0, "FAIL:2", "context", &mut m).is_err());
        assert!(session.poisoned());
        let evidence = take_last_failure().unwrap();
        let stdout = fs::read_to_string(evidence.join("stdout")).unwrap();
        assert!(stdout.lines().last().unwrap().contains("\"marker\":\"FAIL:2\"") && stdout.contains("\"status\":\"error\""), "{stdout}");
        fs::remove_dir_all(evidence).unwrap();
        assert!(session.passed_beside().iter().all(|(later, _)| (1..=4).contains(later)));
    }
    #[test]
    fn a_refusals_evidence_is_shown_only_when_it_names_nothing() {
        for named in [true, false] {
            let toolchain = Toolchain::new(&format!("settled-{named}"));
            let (mut session, requests) = together(&toolchain, &["FAIL:0".into(), "PASS:1".into()]);
            let (evidence, said) = super::super::compiler_session::capture_diagnostics(|| {
                assert!(session.run(&requests[0].0, "FAIL:0", "context", &mut Measurements::default()).is_err());
                let evidence = take_last_failure().unwrap();
                assert!(evidence.join("stdout").is_file());
                settle_refusal(&evidence, named);
                settle_refusal(&evidence, true);
                evidence
            });
            assert_eq!(evidence.exists(), !named);
            assert_eq!(said.contains(&format!("raw evidence: {}", evidence.display())), !named, "{said}");
            if !named { fs::remove_dir_all(evidence).unwrap(); }
        }
    }
    #[test]
    fn an_sdk_changed_while_another_helper_loads_refuses_every_reply_unread() {
        let toolchain = Toolchain::new("together-change");
        toolchain.change_sdk_at_load(2);
        let markers = (0..8).map(|n| format!("{}:{n}", if n == 7 { "FAIL" } else { "PASS" })).collect::<Vec<_>>();
        let (mut session, requests) = together(&toolchain, &markers);
        let error = session.run(&requests[0].0, "PASS:0", "context", &mut Measurements::default()).unwrap_err();
        assert!(error.message.contains("identity changed"), "{error:?}");
        assert!(session.poisoned() && session.passed_beside().is_empty() && take_last_failure().is_none());
    }
    #[test]
    fn a_reply_is_given_only_to_the_request_it_answers() {
        let toolchain = Toolchain::new("together-identity");
        let (mut session, requests) = together(&toolchain, &["PASS:0".into(), "PASS:1".into()]);
        let mut m = Measurements::default();
        session.run(&requests[0].0, "PASS:0", "context", &mut m).unwrap();
        let error = session.run(&requests[0].0, "PASS:0", "context", &mut m).unwrap_err();
        assert!(error.message.contains("identity mismatch"));
        assert!(session.poisoned());
    }

    #[test]
    fn a_refusal_starts_verified_spares_that_later_probes_take_without_new_snapshots() {
        let toolchain = Toolchain::new("taken");
        let scope = Spares::open();
        // Before LOAD, after LOAD (after the check), after the spares' LOADs.
        let (result, snapshots) = toolchain.check("FAIL:1");
        assert!(result.is_err() && take_last_failure().is_some());
        assert_eq!((snapshots, kept(), toolchain.loads()), (3, SPARE_HELPERS, 1 + SPARE_HELPERS));
        // A passing probe keeps its helper for the next; a refused one ends it.
        let (result, snapshots) = toolchain.check("PASS:1");
        assert!(result.is_ok());
        assert_eq!((snapshots, kept()), (0, SPARE_HELPERS));
        let (result, snapshots) = toolchain.check("FAIL:2");
        assert!(result.is_err() && take_last_failure().is_some());
        assert_eq!((snapshots, kept(), toolchain.loads()), (0, SPARE_HELPERS - 1, 1 + SPARE_HELPERS));
        drop(scope);
        assert_eq!(kept(), 0);
        // Outside a scope nothing is kept: every request launches and snapshots twice.
        let (result, snapshots) = toolchain.check("FAIL:3");
        assert!(result.is_err());
        assert_eq!((snapshots, kept(), toolchain.loads()), (2, 0, 2 + SPARE_HELPERS));
    }

    #[test]
    fn the_launch_hint_limits_only_the_initial_group() {
        for count in [0, 1, SPARE_HELPERS, usize::MAX] {
            let _scope = Spares::open();
            assert_eq!(Spares::count(), SPARE_HELPERS);
            Spares::expect_probes(count);
            assert_eq!(Spares::count(), count.min(SPARE_HELPERS));
            SPARES.with_borrow_mut(|pool| pool.as_mut().unwrap().refused = true);
            assert!(spares_refused());
            assert_eq!(Spares::count(), SPARE_HELPERS);
        }
    }

    #[test]
    fn an_sdk_changed_during_load_refuses_the_helper_and_its_evidence() {
        let toolchain = Toolchain::new("changed");
        toolchain.change_sdk_at_load(1);
        let _scope = Spares::open();
        let (result, _) = toolchain.check("FAIL:1");
        assert!(result.unwrap_err().message.contains("identity changed"));
        // What the changed helper wrote is never read back as the request's refusal.
        assert!(take_last_failure().is_none());
        assert_eq!(kept(), 0);
    }

    #[test]
    fn a_probe_with_no_kept_helper_launches_a_verified_group() {
        let toolchain = Toolchain::new("group");
        let _scope = Spares::open();
        let _ = toolchain.check("FAIL:1");
        // Take both spares and end them: the pool is empty and a request was refused.
        for marker in ["FAIL:2", "FAIL:3"] { assert_eq!(toolchain.check(marker).1, 0); }
        assert_eq!((kept(), toolchain.loads()), (0, 1 + SPARE_HELPERS));
        // Before the launches, after all their LOADs.
        let (result, snapshots) = toolchain.check("PASS:1");
        assert!(result.is_ok());
        assert_eq!((snapshots, kept(), toolchain.loads()), (2, SPARE_HELPERS + 1, 2 * (1 + SPARE_HELPERS)));
        // A kept helper serves only its own selection and budget.
        let (result, snapshots) = toolchain.check_in("another context", "PASS:2");
        assert!(result.is_ok());
        assert_eq!((snapshots, toolchain.loads()), (2, 2 * (1 + SPARE_HELPERS) + 1));
        SPARES.with_borrow_mut(|pool| for native in &mut pool.as_mut().unwrap().kept { native.seq = BODY_OPERATIONS - 1; });
        let before = kept();
        let (result, snapshots) = toolchain.check("PASS:3");
        assert!(result.is_ok());
        assert_eq!((snapshots, kept(), toolchain.loads()), (2, before + 1, 2 * (1 + SPARE_HELPERS) + 2));
    }

    #[test]
    fn an_sdk_changed_during_a_groups_load_keeps_no_helper() {
        let toolchain = Toolchain::new("group-changed");
        let _scope = Spares::open();
        let _ = toolchain.check("FAIL:1");
        for marker in ["FAIL:2", "FAIL:3"] { let _ = toolchain.check(marker); }
        toolchain.change_sdk_at_load(2 + SPARE_HELPERS);
        let (result, snapshots) = toolchain.check("PASS:1");
        assert!(result.unwrap_err().message.contains("identity changed"));
        assert_eq!((snapshots, kept()), (2, 0));
        assert!(take_last_failure().is_none());
    }

    #[test]
    fn a_passing_check_is_refused_when_the_sdk_changed_during_its_load() {
        let toolchain = Toolchain::new("admission");
        toolchain.change_sdk_at_load(1);
        let (result, snapshots) = toolchain.check("PASS:1");
        assert!(result.unwrap_err().message.contains("identity changed"));
        assert_eq!(snapshots, 2);
    }

    #[test]
    fn a_helper_failing_its_load_is_never_read_back_as_a_refusal() {
        let toolchain = Toolchain::new("forged");
        toolchain.forge_at_load(1);
        let (result, _) = toolchain.check("PASS:1");
        assert!(result.is_err());
        assert!(take_last_failure().is_none());
    }

    #[test]
    fn an_sdk_changed_during_a_spares_load_keeps_no_spare() {
        let toolchain = Toolchain::new("spare-changed");
        toolchain.change_sdk_at_load(2);
        let _scope = Spares::open();
        // The refusal stands, with its verified helper's evidence; no spare is kept.
        let (result, snapshots) = toolchain.check("FAIL:1");
        assert!(!result.unwrap_err().message.contains("identity"));
        assert!(take_last_failure().is_some());
        assert_eq!((snapshots, kept()), (3, 0));
        // The next probe's own snapshot before launch refuses the changed SDK.
        let (result, _) = toolchain.check("PASS:1");
        assert!(result.unwrap_err().message.contains("differs from expected"));
    }
}
