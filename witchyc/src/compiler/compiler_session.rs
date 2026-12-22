//! Operation-scoped compiler. A private Unix socket serves length-prefixed UTF-8 arguments.
//! The creating process owns stdin. EOF closes the listener and drops all snapshots.
use super::{Heap, caps, check, files, logical_body, proof_session, ready, wasm};
use crate::{ast, diagnostic::Diagnostic, parser::Target};
use std::{
    cell::RefCell,
    collections::{BTreeMap, VecDeque},
    fmt, fs,
    io::{self, Read, Write},
    os::unix::net::{UnixListener, UnixStream},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    sync::{Mutex, mpsc},
    time::{Duration, Instant},
};

pub(super) struct CheckedSource {
    pub syntax: Arc<ast::Program>,
    pub logical: logical_body::Program,
    prepared: std::sync::OnceLock<Result<super::proof_body::Prepared, Diagnostic>>,
}
impl CheckedSource {
    /// `target` decides how constants are laid out, so it must be what the program is built for.
    pub(super) fn from_syntax(syntax: ast::Program, target: Target) -> Result<Arc<Self>, Diagnostic> {
        let logical = check::program_for_target(&syntax, target, None)?;
        Ok(Arc::new(Self { syntax: Arc::new(syntax), logical, prepared: Default::default() }))
    }
    pub(super) fn into_parts(self: Arc<Self>) -> (Arc<ast::Program>, logical_body::Program) {
        match Arc::try_unwrap(self) {
            Ok(owned) => (owned.syntax, owned.logical),
            Err(shared) => (shared.syntax.clone(), shared.logical.clone()),
        }
    }
    pub(super) fn prepared(&self) -> Result<&super::proof_body::Prepared, Diagnostic> {
        self.prepared
            .get_or_init(|| super::source_vc::prepare_with_sites(&self.logical))
            .as_ref()
            .map_err(Clone::clone)
    }
    fn proof_free(&self) -> bool {
        !self
            .syntax
            .declarations
            .iter()
            .any(|d| matches!(d, ast::Declaration::Lemma(_)))
            && self.prepared().is_ok_and(|p| p.goals.is_empty())
    }
}
struct Analysis {
    image: Option<Arc<wasm::Image>>,
    target: Target,
    source: String,
    starts: Vec<usize>,
    checked: Arc<CheckedSource>,
}
#[derive(Default)]
struct Cache {
    entries: VecDeque<Analysis>,
    emission: Arc<Mutex<Option<wasm::Emission>>>,
    hits: u64,
    misses: u64,
    reused_images: u64,
    reviewed_builds: u64,
    proof_free_builds: u64,
}
thread_local! {
    static CACHE: RefCell<Option<Arc<Mutex<Cache>>>> = const { RefCell::new(None) };
    static STOP: RefCell<Option<Arc<AtomicBool>>> = const { RefCell::new(None) };
    static EVICTIONS: RefCell<Option<mpsc::SyncSender<Analysis>>> = const { RefCell::new(None) };
    static PROOF_TIME: std::cell::Cell<(u128,usize)> = const { std::cell::Cell::new((0,0)) };
    static MESSAGES: RefCell<Option<String>> = const { RefCell::new(None) };
}
/// On the session's worker lanes, observe shutdown requested by the owner.
pub(super) fn cancelled() -> bool {
    STOP.with_borrow(|stop| stop.as_ref().is_some_and(|stop| stop.load(Ordering::Acquire)))
}

/// What `cancelled` observes on this thread, for threads that work on its behalf.
pub(super) fn owner() -> Option<Arc<AtomicBool>> { STOP.with_borrow(Clone::clone) }
pub(super) fn adopt(owner: Option<Arc<AtomicBool>>) { STOP.set(owner); }

pub(super) fn diagnostic(args: fmt::Arguments<'_>) {
    use fmt::Write;
    MESSAGES.with_borrow_mut(|messages| match messages {
        Some(text) => {
            let _ = writeln!(text, "{args}");
        }
        None => eprintln!("{args}"),
    });
}

pub(super) fn capture_diagnostics<T>(run: impl FnOnce() -> T) -> (T, String) {
    let previous = MESSAGES.replace(Some(String::new()));
    let result = run();
    let captured = MESSAGES.replace(previous).unwrap_or_default();
    (result, captured)
}

/// Paths and authority decisions are not part of this value. Check rules read the parsed
/// source and module boundaries. All path-based rules use the current request's Part table.
pub(super) fn cached_analysis(
    source: &str,
    starts: &[usize],
    target: Target,
) -> Result<(Arc<CheckedSource>, u128), Diagnostic> {
    let shared = if crate::parser::debug_build() { None } else { CACHE.with_borrow(Clone::clone) };
    let hit = shared.as_ref().and_then(|shared| {
        let mut cache = shared.lock().unwrap();
        let pos = cache
            .entries
            .iter()
            .position(|a| a.target == target && a.starts == starts && a.source == source)?;
        let item = cache.entries.remove(pos)?;
        let value = (item.checked.clone(), 0);
        cache.entries.push_back(item);
        cache.hits += 1;
        Some(value)
    });
    if let Some(value) = hit {
        return Ok(value);
    }
    let (checked, parse_ns) = analyze_target(source, starts, target)?;
    if let Some(shared) = shared {
        let mut cache = shared.lock().unwrap();
        cache.misses += 1;
        if !cache
            .entries
            .iter()
            .any(|a| a.target == target && a.starts == starts && a.source == source)
        {
            let evicted = if cache.entries.len() == 12 {
                cache.entries.pop_front()
            } else {
                None
            };
            cache.entries.push_back(Analysis {
                image: None,
                target,
                source: source.into(),
                starts: starts.into(),
                checked: checked.clone(),
            });
            drop(cache);
            if let Some(entry) = evicted {
                EVICTIONS.with_borrow(|worker| {
                    if let Some(worker) = worker {
                        // If the worker falls behind, drop this entry outside the cache lock.
                        let _ = worker.try_send(entry);
                    }
                });
            }
        }
    }
    Ok((checked, parse_ns))
}

pub(super) fn analyze_target(
    source: &str,
    starts: &[usize],
    target: Target,
) -> Result<(Arc<CheckedSource>, u128), Diagnostic> {
    analyze_with_bodies(source, starts, target, None)
}

pub(super) fn analyze_with_bodies(
    source: &str,
    starts: &[usize],
    target: Target,
    cache: Option<(&mut check::BodyCache, &mut crate::parser::Prefix)>,
) -> Result<(Arc<CheckedSource>, u128), Diagnostic> {
    let library = super::standard::select(source, starts, target);
    analyze_library(source, starts, target, cache, library.as_ref(), false)
}

/// For a build: checks the program's own files whole, and of the standard library the bodies
/// they reach (check/bodies/reached.rs). A session keeps what it checked for the next request,
/// which may reach more, so it checks everything.
pub(super) fn analyze_reached(source: &str, starts: &[usize], target: Target) -> Result<(Arc<CheckedSource>, u128), Diagnostic> {
    if active() { return cached_analysis(source, starts, target); }
    let library = super::standard::select(source, starts, target);
    analyze_library(source, starts, target, None, library.as_ref(), true)
}

pub(super) fn analyze_library(
    source: &str, starts: &[usize], target: Target,
    cache: Option<(&mut check::BodyCache, &mut crate::parser::Prefix)>,
    library: Option<&super::standard::Library>, reached: bool,
) -> Result<(Arc<CheckedSource>, u128), Diagnostic> {
    let start = Instant::now();
    let (cache, mut prefix) = cache.unzip();
    let syntax = super::parsed(|| crate::parser::parse_imports(source, starts, target, prefix.as_deref_mut(), library))?;
    let parse_ns = start.elapsed().as_nanos();
    let logical = check::with_library(&syntax, target, cache, library, Some(source), reached)?;
    let checked = Arc::new(CheckedSource {
        syntax: Arc::new(syntax),
        logical,
        prepared: Default::default(),
    });
    Ok((checked, parse_ns))
}

pub(super) fn emission() -> Option<Arc<Mutex<Option<wasm::Emission>>>> {
    CACHE.with_borrow(|slot| {
        let shared = slot.as_ref()?;
        Some(shared.lock().unwrap().emission.clone())
    })
}

pub(super) fn active() -> bool {
    CACHE.with_borrow(|c| c.is_some())
}
pub(super) fn image(source: &str, starts: &[usize], target: Target, heap: Heap) -> Option<Arc<wasm::Image>> {
    CACHE.with_borrow(|slot| {
        let mut c = slot.as_ref()?.lock().unwrap();
        let image = c
            .entries
            .iter()
            .rev()
            .find(|a| a.target == target && a.source == source && a.starts == starts)?
            .image
            .as_ref()?
            .clone();
        if image.heap != heap {
            return None;
        }
        c.reused_images += 1;
        Some(image)
    })
}
pub(super) fn remember(source: &str, starts: &[usize], target: Target, image: wasm::Image) {
    CACHE.with_borrow(|slot| {
        if let Some(shared) = slot
            && let Some(a) = shared
                .lock()
                .unwrap()
                .entries
                .iter_mut()
                .find(|a| a.target == target && a.source == source && a.starts == starts)
        {
            a.image = Some(Arc::new(image));
        }
    });
}

pub(super) fn binding() -> Result<Option<String>, String> {
    ready::Binding::configured()
        .map(|b| b.map(|v| v.identity))
        .map_err(|e| format!("{}: {}", e.code, e.message))
}
pub(super) fn optional_text(p: &Path) -> Result<Option<String>, String> {
    match fs::read_to_string(p) {
        Ok(s) => {
            super::observed::contents(p, Some(s.as_bytes()));
            Ok(Some(s))
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            super::observed::contents(p, None);
            Ok(None)
        }
        Err(e) => Err(format!("{}: {e}", p.display())),
    }
}
struct Approval {
    proof_free: bool,
    input: PathBuf,
    snapshot: files::BuildInput,
    doc: PathBuf,
    grant: super::GrantDocumentInput,
    checked: Arc<CheckedSource>,
    checker: Option<String>,
    /// The memory sizes the review was asked for: the reviewed build is emitted with these.
    heap: Heap,
}
impl Approval {
    fn current(&self) -> Result<(), String> {
        if self.snapshot.policy != optional_text(&self.input.with_extension("policy"))?
            || self.checker != binding()?
            || super::read_grant_document(&self.doc).ok().as_ref() != Some(&self.grant)
        {
            return Err(
                "grant document, policy or proof toolchain changed after grant review".into(),
            );
        }
        Ok(())
    }
}
#[derive(Default)]
struct Session {
    approvals: Mutex<BTreeMap<String, Approval>>,
    staged_checker: Mutex<Option<proof_session::Session>>,
}
/// One lane serializes native builds. Share only bounded compiler data
/// across them. Every request starts a new checker and authorization.
#[derive(Default)]
struct Lane {
    #[cfg(witchy_native_host)]
    native: Option<Box<super::native::build::Session>>,
}

fn proof_error(e: Diagnostic) -> String {
    format!("{}: {}", e.code, e.message)
}
#[derive(Default)]
struct Reply {
    code: u32,
    stdout: String,
    stderr: String,
    ticket: String,
}
fn lines(values: Vec<String>) -> String {
    values.into_iter().map(|s| s + "\n").collect()
}
fn grant_error(errors: Vec<String>) -> String {
    errors
        .into_iter()
        .map(|s| format!("error: {s}"))
        .collect::<Vec<_>>()
        .join("\n")
}
fn grant_reply((flags, review, warnings): (Vec<String>, Vec<String>, Vec<String>)) -> Reply {
    let stderr = review
        .into_iter()
        .map(|s| format!("grant: {s}\n"))
        .chain(warnings.into_iter().map(|s| format!("warning: {s}\n")))
        .collect();
    Reply {
        stdout: lines(flags),
        stderr,
        ..Reply::default()
    }
}

impl Session {
    // The ordinary build protocol includes checked STOP before publication.
    // A resident compiler keeps its typed inputs and code, never an unfinished
    // checker's authority over a later output.
    fn publish(
        staged: Option<proof_session::Session>,
        build: impl FnOnce(
            Option<&mut proof_session::Session>,
        ) -> Result<super::Measurements, String>,
    ) -> Result<(), String> {
        let mut checker = proof_session::Session::publishing().map_err(proof_error)?;
        if let Some(staged) = staged {
            if staged.cache_identity() != checker.as_ref().and_then(|s| s.cache_identity()) {
                return Err("proof checker binding changed after preload".into());
            }
            checker = Some(staged);
        }
        let result = if checker.as_ref().is_some_and(|checker| checker.staged_ring_support().is_some()) {
            std::thread::scope(|scope| {
                if let Some(checker) = checker.as_mut() { checker.begin_staged_scan(scope); }
                build(checker.as_mut())
            })
        } else { build(checker.as_mut()) };
        match result {
            Ok(measurements) => {
                PROOF_TIME.set((measurements.proof_check_ns, measurements.lean_invocations));
                Ok(())
            }
            Err(e) => {
                if let Some(checker) = checker.as_mut() {
                    checker.refuse();
                }
                Err(e)
            }
        }
    }
    fn dispatch(&self, _lane: &mut Lane, args: &[String]) -> Result<Reply, String> {
        let args: Vec<_> = args.iter().map(String::as_str).collect();
        let mut reply = Reply::default();
        match args.as_slice() {
            ["prepare-proof-checker"] | ["prepare-proof-checker", "ring"] => {
                let mut staged = self.staged_checker.lock().unwrap();
                if staged.is_some() {
                    return Err("a proof checker is already preloaded".into());
                }
                let mut checker = proof_session::Session::publishing().map_err(proof_error)?
                    .ok_or("no selected proof checker binding")?;
                checker.stage(args.len() == 2).map_err(proof_error)?;
                *staged = Some(checker);
            }
            ["input-key", input] => {
                let input = Path::new(input);
                let (_, parts) = files::read_bundle(input)?;
                let policy = optional_text(&input.with_extension("policy"))?;
                reply.stdout = files::input_key(&parts, policy.as_deref(), binding()?.as_deref())?;
            }
            ["wasm-grants", input, doc, expected, document] => {
                let input = Path::new(input);
                let doc = Path::new(doc);
                let (source, parts) = files::read_bundle(input)?;
                let policy = optional_text(&input.with_extension("policy"))?;
                let grant = super::read_grant_document(doc)?;
                if files::input_key(&parts, policy.as_deref(), binding()?.as_deref())? != *expected
                    || grant.text != *document
                {
                    return Err("compiler inputs changed before checking grants".into());
                }
                let (checked, _) = wasm::analyze(&source, &files::starts(&parts))
                    .map_err(|e| grant_error(vec![files::render(&source, &parts, &e)]))?;
                return super::grants_checked(
                    &checked.syntax,
                    doc,
                    &grant.text,
                    &grant.base,
                )
                .map(grant_reply)
                .map_err(grant_error);
            }
            ["wasm-grants", input, doc] => {
                return super::grants_file(input.as_ref(), doc.as_ref())
                    .map(grant_reply)
                    .map_err(grant_error);
            }
            // `prepare-grants INPUT DOCUMENT TEXT [--document-base=DIR] [PAGES STACK]`.
            // The base and memory sizes go with the approval used by `build-checked`.
            ["prepare-grants", input, doc, expected, options @ ..] => {
                let (base, sizes) = match options {
                    [flag, sizes @ ..] if let Some(base) = flag.strip_prefix("--document-base=") => (Some(Path::new(base)), sizes),
                    _ => (None, options),
                };
                let heap = match sizes {
                    [pages, stack] => Heap {
                        pages: pages.parse().map_err(|_| "invalid heap pages")?,
                        stack: stack.parse().map_err(|_| "invalid stack size")?,
                    }
                    .checked()?,
                    [] => Heap::DEFAULT,
                    _ => return Err("grant review requires both memory sizes or none".into()),
                };
                let input = PathBuf::from(input);
                let doc = PathBuf::from(doc);
                let (source, parts) =
                    files::read_bundle(&input).map_err(|s| grant_error(vec![s]))?;
                let (checked, _) = wasm::analyze(&source, &files::starts(&parts))
                    .map_err(|e| grant_error(vec![files::render(&source, &parts, &e)]))?;
                let grant = super::read_grant_document(&doc).map_err(|e| format!("error: {e}"))?;
                if let Some(base) = base && base != grant.base {
                    return Err("grant document directory changed before review".into());
                }
                if grant.text != *expected {
                    return Err("grant document changed before review".into());
                }
                reply = grant_reply(
                    super::grants_checked(&checked.syntax, &doc, &grant.text, &grant.base)
                        .map_err(grant_error)?,
                );
                let policy = optional_text(&input.with_extension("policy"))?;
                let checker = binding()?;
                let proof_free = checked.proof_free();
                let mut approvals = self.approvals.lock().unwrap();
                if approvals.len() >= 64 {
                    return Err("too many outstanding grant reviews".into());
                }
                let mut random = [0u8; 16];
                fs::File::open("/dev/urandom")
                    .and_then(|mut f| f.read_exact(&mut random))
                    .map_err(|e| e.to_string())?;
                let ticket: String = random.iter().map(|byte| format!("{byte:02x}")).collect();
                approvals.insert(
                    ticket.clone(),
                    Approval {
                        proof_free,
                        checked,
                        input,
                        snapshot: files::BuildInput {
                            source,
                            parts,
                            policy,
                        },
                        doc,
                        grant,
                        checker,
                        heap,
                    },
                );
                reply.ticket = ticket;
            }
            ["release", token] => {
                self.approvals.lock().unwrap().remove(*token);
            }
            ["build-checked", token, input, output] => {
                let approved = self
                    .approvals
                    .lock()
                    .unwrap()
                    .remove(*token)
                    .ok_or("grant ticket expired or already consumed")?;
                let start = Instant::now();
                if approved.input != Path::new(input) {
                    return Err("grant ticket names another input".into());
                }
                approved.current()?;
                CACHE.with_borrow(|slot| {
                    if let Some(shared) = slot {
                        let mut cache = shared.lock().unwrap();
                        cache.reviewed_builds += 1;
                        cache.proof_free_builds += u64::from(approved.proof_free);
                    }
                });
                Self::publish(None, |checker| {
                    wasm::with_heap(approved.heap, || {
                        wasm::build::build_loaded(
                            &approved.input,
                            output.as_ref(),
                            None,
                            checker,
                            true,
                            start,
                            &approved.snapshot,
                            Some(approved.checked.clone()),
                            &|| approved.current(),
                        )
                    })
                })?;
            }
            // A manifest-bound native executable (docs/native-trusted-executables.md): the
            // request names the compiler inputs' key and the manifest's digest, and both are
            // checked against the snapshot the build reads and again before publication.
            ["build-native", input, output, manifest, key, manifest_id] => {
                #[cfg(witchy_native_host)]
                {
                    let input = Path::new(input);
                    let selected = binding()?;
                    let current = |snapshot: &files::BuildInput| -> Result<(), String> {
                        if files::input_key(&snapshot.parts, snapshot.policy.as_deref(), selected.as_deref())? != *key {
                            return Err("compiler inputs changed before build".into());
                        }
                        if binding()? != selected {
                            return Err("proof toolchain changed during build".into());
                        }
                        Ok(())
                    };
                    let mut checker = proof_session::Session::publishing().map_err(proof_error)?;
                    let native = _lane.native.get_or_insert_with(Default::default);
                    let result = super::native::build::build_native_checked(
                        input, output.as_ref(), checker.as_mut(), native, Path::new(manifest), manifest_id, &current,
                    );
                    if result.is_err() && let Some(checker) = checker.as_mut() {
                        checker.refuse();
                    }
                    let times = result?;
                    PROOF_TIME.set((times.proof_ns, 0));
                    reply.stdout = format!("{}\n", times.json());
                }
                #[cfg(not(witchy_native_host))]
                {
                    let _ = (input, output, manifest, key, manifest_id);
                    return Err("W0401: a manifest-bound native build requires witchyc built for a supported native host".into());
                }
            }
            ["build", input, output, pages, stack, expected @ ..] if expected.len() <= 1 => {
                let heap = Heap {
                    pages: pages.parse().map_err(|_| "invalid heap pages")?,
                    stack: stack.parse().map_err(|_| "invalid stack size")?,
                }
                .checked()?;
                let input = Path::new(input);
                let staged = self.staged_checker.lock().unwrap().take();
                Self::publish(staged, |checker| {
                    wasm::with_heap(heap, || {
                        let start = Instant::now();
                        let (source, parts) = files::read_bundle(input)?;
                        let policy = optional_text(&input.with_extension("policy"))?;
                        let selected = checker
                            .as_deref()
                            .and_then(|s| s.cache_identity())
                            .map(str::to_owned);
                        if let [key] = expected
                            && files::input_key(&parts, policy.as_deref(), selected.as_deref())?
                                != *key
                        {
                            return Err("compiler inputs changed before build".into());
                        }
                        wasm::build::build_loaded(
                            input,
                            output.as_ref(),
                            None,
                            checker,
                            true,
                            start,
                            &files::BuildInput {
                                source,
                                parts,
                                policy,
                            },
                            None,
                            &|| {
                                if binding()? != selected {
                                    return Err("proof toolchain changed during build".into());
                                }
                                Ok(())
                            },
                        )
                    })
                })?;
            }
            ["wasm-check-package", input] => super::check_package(input.as_ref())?,
            ["wasm-caps", "--policy", policy, input] => {
                match super::caps_policy(policy.as_ref(), input.as_ref()) {
                    Ok(v) if v.is_empty() => reply.stdout = "fits the policy\n".into(),
                    Ok(v) => {
                        reply.code = 1;
                        reply.stdout = lines(v);
                    }
                    Err(e) => {
                        reply.code = 2;
                        reply.stderr = e + "\n";
                    }
                }
            }
            ["wasm-caps", "--repin", policy, input] => {
                match super::caps_repin(policy.as_ref(), input.as_ref()) {
                    Ok(v) if v.is_empty() => reply.stdout = "every digest is current\n".into(),
                    Ok(v) => {
                        reply.stdout =
                            lines(v.into_iter().map(|s| format!("repinned {s}")).collect())
                    }
                    Err(e) => {
                        reply.code = 2;
                        reply.stderr = e + "\n";
                    }
                }
            }
            ["wasm-caps", "--by-file", input, cwd] => {
                let (source, parts) = files::read_bundle(input.as_ref())?;
                let (logical, params) = super::checked_bundle(&source, &parts)?;
                reply.stdout = caps::by_file(&files::uses(&logical, params, &parts, cwd.as_ref()));
            }
            ["wasm-caps", "--draft-policy", input] => {
                reply.stdout = super::caps_draft_policy(input.as_ref())?
            }
            ["wasm-caps", "--json", input] => reply.stdout = super::caps_json_file(input.as_ref())?,
            ["wasm-caps", input] => reply.stdout = super::caps_file(input.as_ref())?,
            _ => return Err("unknown compiler session request".into()),
        }
        Ok(reply)
    }
}

fn number(stream: &mut UnixStream) -> io::Result<u32> {
    let mut bytes = [0; 4];
    stream.read_exact(&mut bytes)?;
    Ok(u32::from_be_bytes(bytes))
}
fn request(s: &mut UnixStream) -> io::Result<Vec<String>> {
    s.set_read_timeout(Some(Duration::from_secs(5)))?;
    let count = number(s)?;
    if !(1..=12).contains(&count) {
        return Err(io::Error::other("invalid request size"));
    }
    let mut args = Vec::new();
    for index in 0..count {
        let n = number(s)? as usize;
        let limit = if (index == 3 && args.first().is_some_and(|op| op == "prepare-grants"))
            || (index == 4 && args.first().is_some_and(|op| op == "wasm-grants"))
        {
            super::MAX_GRANT_DOCUMENT_BYTES
        } else {
            65536
        };
        if n > limit {
            return Err(io::Error::other("compiler request exceeds field limit"));
        }
        let mut bytes = vec![0; n];
        s.read_exact(&mut bytes)?;
        args.push(String::from_utf8(bytes).map_err(io::Error::other)?);
    }
    Ok(args)
}

fn exchange(s: &mut UnixStream, state: &Session, lane: &mut Lane, args: Vec<String>) -> io::Result<()> {
    let started = Instant::now();
    PROOF_TIME.set((0, 0));
    MESSAGES.with_borrow_mut(|m| *m = Some(String::new()));
    let _ = check::later_refusals();
    let r = state.dispatch(lane, &args).unwrap_or_else(|e| Reply {
        code: 1,
        stderr: e + "\n",
        ..Reply::default()
    });
    let messages = MESSAGES.with_borrow_mut(Option::take).unwrap_or_default() + &r.stderr;
    let counters = CACHE.with_borrow(|c| {
        let c = c.as_ref().unwrap().lock().unwrap();
        format!(
            "{} {} {} {} {}",
            c.hits, c.misses, c.reused_images, c.reviewed_builds, c.proof_free_builds
        )
    });
    let (proof_ns, invocations) = PROOF_TIME.get();
    let counters = format!(
        "{counters} | {} {proof_ns} {invocations}",
        started.elapsed().as_nanos()
    );
    s.set_write_timeout(Some(Duration::from_secs(5)))?;
    s.write_all(&r.code.to_be_bytes())?;
    for value in [r.stdout, messages, r.ticket, counters] {
        s.write_all(&(value.len() as u32).to_be_bytes())?;
        s.write_all(value.as_bytes())?;
    }
    Ok(())
}

pub fn serve(path: &Path) -> io::Result<()> {
    // The owner creates a mode-0700 directory. Refuse a public listener even
    // when invoked directly, before accepting filesystem operations.
    use std::os::unix::fs::PermissionsExt;
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let meta = fs::symlink_metadata(parent)?;
    if !meta.is_dir() || meta.permissions().mode() & 0o077 != 0 {
        return Err(io::Error::other(
            "compiler socket requires a private directory",
        ));
    }
    let listener = UnixListener::bind(path)?;
    let stop = Arc::new(AtomicBool::new(false));
    let done = stop.clone();
    let socket = path.to_owned();
    std::thread::spawn(move || {
        let mut control = [0u8; 1];
        let _ = io::stdin().read(&mut control);
        done.store(true, Ordering::Release);
        let _ = UnixStream::connect(socket);
    });
    let cache = Arc::new(Mutex::new(Cache::default()));
    let state = Session::default();
    std::thread::scope(|scope| -> io::Result<()> {
        // Keep at most one evicted entry queued and one being destroyed.
        let (evictions, retired) = mpsc::sync_channel::<Analysis>(1);
        std::thread::Builder::new()
            .name("compiler-evictions".into())
            .stack_size(super::parallel::STACK)
            .spawn_scoped(scope, move || {
                while let Ok(entry) = retired.recv() {
                    drop(entry);
                }
            })?;
        // Proof diagnostics and the bounded native checker belong to one build
        // lane. Independent authority queries may finish while that lane proves.
        let mut lanes = Vec::new();
        for name in ["compiler-build", "compiler-query"] {
            let (tx, rx) = mpsc::sync_channel::<(UnixStream, Vec<String>)>(64);
            lanes.push(tx);
            let cache = cache.clone();
            let stop = stop.clone();
            let evictions = evictions.clone();
            let state = &state;
            std::thread::Builder::new()
                .name(name.into())
                // The checker walks expressions by recursion: the same stack as the command line.
                .stack_size(super::parallel::STACK)
                .spawn_scoped(scope, move || {
                    CACHE.with_borrow_mut(|s| *s = Some(cache));
                    STOP.with_borrow_mut(|s| *s = Some(stop));
                    EVICTIONS.with_borrow_mut(|worker| *worker = Some(evictions));
                    let mut lane = Lane::default();
                    for (mut stream, args) in rx {
                        if cancelled() {
                            break;
                        }
                        let _ = exchange(&mut stream, state, &mut lane, args);
                    }
                })?;
        }
        drop(evictions);
        println!("WITCHY_COMPILER_SESSION_1");
        io::stdout().flush()?;
        for stream in listener.incoming() {
            let mut stream = stream?;
            if stop.load(Ordering::Acquire) {
                break;
            }
            if let Ok(args) = request(&mut stream) {
                let index = match args[0].as_str() {
                    "build" | "build-native" => 0,
                    "build-checked" => usize::from(
                        args.get(1)
                            .and_then(|key| {
                                state
                                    .approvals
                                    .lock()
                                    .unwrap()
                                    .get(key)
                                    .map(|a| a.proof_free)
                            })
                            .unwrap_or(false),
                    ),
                    _ => 1,
                };
                if lanes[index].send((stream, args)).is_err() {
                    if stop.load(Ordering::Acquire) {
                        break;
                    }
                    return Err(io::Error::other("compiler worker stopped"));
                }
            }
        }
        Ok(())
    })?;
    fs::remove_file(path)
}

/// The qualification runner starts a separate worker for each build mode.
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
pub fn qualification_worker(root: &Path) -> io::Result<()> {
    super::native::configure_qualification(root)?;
    let binding = ready::Binding::configured().map_err(|e| io::Error::other(proof_error(e)))?;
    let mut checker = binding.clone().map(proof_session::Session::for_binding)
        .transpose().map_err(|e| io::Error::other(proof_error(e)))?;
    use std::io::BufRead;
    for line in std::io::stdin().lock().lines() {
        let line = line?;
        let Some((input, output)) = line.split_once('\t') else {
            return Err(io::Error::other("qualification request missing output"));
        };
        let _ = check::later_refusals();
        PROOF_TIME.set((0, 0));
        MESSAGES.with_borrow_mut(|messages| *messages = Some(String::new()));
        let result = (|| {
            if checker.as_ref().is_some_and(proof_session::Session::poisoned) {
                checker = binding.clone().map(proof_session::Session::for_binding)
                    .transpose().map_err(proof_error)?;
            }
            if let Some(session) = &mut checker && !session.available() {
                session.renew().map_err(proof_error)?;
            }
            let result = super::native::build::build_native_in(input.as_ref(), output.as_ref(), None,
                checker.as_mut(), None, None, None);
            if result.is_err() && let Some(session) = &mut checker
                && !session.poisoned() && session.validate_publication().is_err()
            {
                session.refuse();
            }
            let times = result?;
            println!("{}", times.json());
            Ok::<(), String>(())
        })();
        let mut messages = MESSAGES.with_borrow_mut(Option::take).unwrap_or_default();
        let status = if let Err(error) = result {
            messages.push_str(&error);
            messages.push('\n');
            1
        } else {
            0
        };
        let encoded: String = messages.as_bytes().iter().map(|b| format!("{b:02x}")).collect();
        println!("qualification-response\t{status}\t{encoded}");
        std::io::stdout().flush()?;
    }
    if let Some(session) = &mut checker && !session.poisoned() {
        session.validate_publication().and_then(|()| session.finish())
            .map_err(|e| io::Error::other(proof_error(e)))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cached_module_requires_the_current_policy_and_a_report_requires_coverage() {
        let source = "type Pair:\n    low: U8\n    high: U16\nfn main():\n    return\n";
        let cache = Arc::new(Mutex::new(Cache::default()));
        let old = CACHE.replace(Some(cache.clone()));
        let first = wasm::compile_gated(source, &[], None, None, None, None);
        let again = wasm::compile_gated(source, &[], None, None, None, None);
        let blocked = wasm::compile_gated(source, &[], None, Some(&|_, _| Err("denied".into())), None, None);
        let checked = super::super::compile_backend(source, &[], None);
        CACHE.set(old);

        let (module, work) = first.unwrap();
        assert_eq!(work.receipt_ns, 0);
        assert_eq!(again.unwrap().0, module);
        assert!(matches!(blocked, Err(error) if error.code == "W0100" && error.message == "denied"));
        let reuse = !wasm::auditing_stores() && !crate::parser::debug_build();
        assert_eq!(cache.lock().unwrap().reused_images, u64::from(reuse));
        let (bytes, report, _) = checked.unwrap();
        let (_, expected, _) = super::super::compile_backend(source, &[], None).unwrap();
        assert_eq!(bytes, module);
        assert_eq!(report, expected);
        assert!(report.contains("\"selected_types\":[\"Pair\"]"));
        assert!(report.contains("\"all_selected_checked\":true"));
    }

    #[test]
    fn cached_analysis_matches_the_source_target() {
        let source = r#"static if target.backend == .Wasm:
    fn main(output: Console<Write>):
        return
else:
    fn main():
        return
"#;
        let old = CACHE.with_borrow_mut(|cache| cache.replace(Arc::new(Mutex::new(Cache::default()))));
        let (wasm, _) = cached_analysis(source, &[], Target::Wasm).unwrap();
        let (native, _) = cached_analysis(source, &[], Target::Macos).unwrap();
        let (wasm_hit, _) = cached_analysis(source, &[], Target::Wasm).unwrap();
        CACHE.with_borrow_mut(|cache| *cache = old);

        assert!(Arc::ptr_eq(&wasm, &wasm_hit));
        assert_eq!(wasm.syntax.pointer_width, ast::PointerWidth::Bits32);
        assert_eq!(native.syntax.pointer_width, ast::PointerWidth::Bits64);
        assert_eq!(wasm.logical.main_parameters, 1);
        assert_eq!(native.logical.main_parameters, 0);
    }
}
