//! Build package test images and adapters from one resolved source snapshot.
#[path = "../../runtime/native/test_status.rs"]
mod test_status;
mod case_glob;
mod changes;
mod native_assertions;
mod order;
mod origin;
mod rejection;
mod times;
mod unchanged;
pub use changes::ChangeMode;
pub use order::NativeTaskOrder;
pub use times::{slowest_count as slowest_native_tests, split_slowest as split_slowest_native_tests};
pub use rejection::NativeTestRejection;
pub use unchanged::{is_request as is_native_test_request, request as native_test_request, unchanged_native_tests};

use crate::compiler::{compiler_session::CheckedSource, files, methods, observed, proof::SelectedProofs, proof_digest, proof_session};
use crate::ast::{Declaration, Expression, Statement};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
    path::Path,
    time::Instant,
};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Slot {
    Word,
    Input,
    ReadDir,
    WriteDir,
    /// A heap of the case's own: the test host gives every case a fresh store, so each gets
    /// an empty, bounded heap and none sees another's allocations. Nothing crosses the wire.
    Allocator,
    /// The same heap, owned: a fixture function takes it to keep in the record it returns.
    OwnedAllocator,
    /// The case's own clock, pinned at a start the runner names or a fixed default.
    Clock,
    /// The operating system's randomness, as a release executable draws it.
    Rand,
}
impl Slot {
    // The transport accepts these concrete host inputs. A checked Witchy provider can
    // build any language-level fixture from them, including a record with no host inputs.
    fn transport(ty: crate::compiler::logical_body::Ty) -> Option<Self> {
        use crate::compiler::{
            host::{Host, Right},
            logical_body::{Pointee, Ty},
        };
        match ty {
            Ty::U64 => Some(Self::Word),
            Ty::Borrow {
                mutable: false,
                pointee: Pointee::Input,
            } => Some(Self::Input),
            Ty::Borrow {
                mutable: false,
                pointee: Pointee::Host(Host::Dir(Right::Read)),
            } => Some(Self::ReadDir),
            Ty::Borrow {
                mutable: false,
                pointee: Pointee::Host(Host::Dir(Right::Write)),
            } => Some(Self::WriteDir),
            Ty::Borrow {
                mutable: false,
                pointee: Pointee::Allocator,
            } => Some(Self::Allocator),
            Ty::Allocator => Some(Self::OwnedAllocator),
            Ty::Borrow {
                mutable: false,
                pointee: Pointee::Host(Host::Clock),
            } => Some(Self::Clock),
            Ty::Borrow {
                mutable: false,
                pointee: Pointee::Host(Host::Rand),
            } => Some(Self::Rand),
            _ => None,
        }
    }
    /// Held by the adapter's `main` as a parameter of its own and lent to the case.
    fn object(self) -> bool {
        matches!(
            self,
            Self::ReadDir | Self::WriteDir | Self::Allocator | Self::OwnedAllocator | Self::Clock | Self::Rand
        )
    }
    /// What the runner supplies by itself, with no `CASE:SLOT=VALUE` binding.
    fn supplied(self) -> bool {
        matches!(self, Self::Allocator | Self::OwnedAllocator | Self::Clock | Self::Rand)
    }
    /// The entry parameter that holds this slot's object.
    fn entry(self) -> &'static str {
        self.label().trim_start_matches('&')
    }
    fn directory_right(self) -> Option<&'static str> {
        match self {
            Self::ReadDir => Some("Read"),
            Self::WriteDir => Some("Write"),
            _ => None,
        }
    }
    fn label(self) -> &'static str {
        match self {
            Self::Word => "U64",
            Self::Input => "&Console<Read>",
            Self::ReadDir => "&Dir<Read>",
            Self::WriteDir => "&Dir<Write>",
            Self::Allocator => "&Allocator",
            Self::OwnedAllocator => "Allocator",
            Self::Clock => "&Clock",
            Self::Rand => "&Rand",
        }
    }
}

/// What a case or its fixture may take from the test host, as the refusal of anything else says.
const EXTERNAL: &str = "`U64` (a word the runner passes), `&Console<Read>` (bytes the runner passes), `&Dir<Read>` or `&Dir<Write>` (a directory the runner binds), `&Clock` (pinned at a fixed start), `&Rand` and `&Allocator` or, in a fixture function, `Allocator` (a fresh, bounded heap for each case)";

struct Case {
    declaration: String,
    entry: String,
    span: std::ops::Range<usize>,
    provider: Option<(u32, String)>,
    /// Declared `always test fn`.
    always: bool,
    fields: Vec<Field>,
    opening: Option<RecordPattern>,
    number: usize,
    module: u32,
    name: String,
    member: String,
    line: usize,
    slots: Vec<(String, Slot)>,
}

struct Field {
    name: String,
    ty: String,
    argument: String,
    /// Bind a mutable local after opening a nominal record, which yields immutable names.
    mutable_local: Option<String>,
}

struct RecordPattern {
    nominal: Option<String>,
    bindings: Vec<(String, String)>,
}
impl RecordPattern {
    fn bind(&self, value: crate::ast::Expr) -> Statement {
        match &self.nominal {
            Some(record) => Statement::Open {
                record: record.clone(),
                names: self.bindings.iter().map(|(_, n)| n.clone()).collect(),
                value,
            },
            None => Statement::OpenFields {
                fields: self.bindings.clone(),
                value,
                mutable: false,
                ty: None,
            },
        }
    }
}

fn quoted(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if c.is_control() => write!(out, "\\u{:04x}", c as u32).unwrap(),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

struct Adapter {
    source: String,
    /// Offsets of callees generated for declarations hidden from authored code.
    callees: BTreeMap<usize, String>,
    /// Factory calls whose result is taken apart into independently owned arguments.
    openings: BTreeMap<usize, usize>,
    cases: Vec<(std::ops::Range<usize>, usize)>,
}

fn adapter(
    cases: &[Case],
    selected: &[usize],
    dirs: &[Slot],
    scheduler: Option<usize>,
    reporter: Option<usize>,
) -> Adapter {
    let mut origins = Vec::new();
    let mut callees = BTreeMap::new();
    let mut openings = BTreeMap::new();
    let mut code = String::new();
    if let Some(module) = reporter {
        writeln!(code, "import reporter {module}").unwrap();
    }
    if let Some(module) = scheduler {
        writeln!(code, "import runner {module}").unwrap();
    }
    for &index in selected {
        let case = &cases[index];
        if let Some((module, _)) = &case.provider {
            writeln!(code, "import factory{} {}", case.number, module).unwrap();
        }
        writeln!(code, "import target{} {}", case.number, case.module).unwrap();
    }
    code.push_str("fn main(control: Console<Read>, report: Console<Write>");
    for (i, d) in dirs.iter().enumerate() {
        write!(code, ", object{i}: {}", d.entry()).unwrap();
    }
    code.push_str("):\n    let number = control.next_byte()\n");
    for &index in selected {
        let case = &cases[index];
        let start = code.len();
        writeln!(code, "    if number == {}:", case.number).unwrap();
        // Cases that share an entry may each take only some of its objects: the
        // nth slot of a kind is the nth object of that kind.
        let mut taken = vec![false; dirs.len()];
        let mut object = |slot: Slot| {
            let at = (0..dirs.len())
                .find(|&i| !taken[i] && dirs[i].entry() == slot.entry())
                .expect("the entry holds each object its cases take");
            taken[at] = true;
            at
        };
        let mut args = Vec::new();
        for (i, (_, slot)) in case.slots.iter().enumerate() {
            args.push(match slot {
                Slot::Word => {
                    writeln!(code,"        let mut word{i}: U64 = 0\n        for j{i} in 0..8:\n            word{i} = (word{i} << 8) | control.next_byte()").unwrap();
                    format!("word{i}")
                }
                Slot::Input => "&control".into(),
                Slot::OwnedAllocator => format!("object{}", object(*slot)),
                _ => format!("&object{}", object(*slot)),
            });
        }
        if let Some((_, name)) = &case.provider {
            code.push_str("        let mut fixture = ");
            if case.opening.is_some() {
                openings.insert(code.len(), index);
            }
            writeln!(code, "factory{}.{name}({})", case.number, args.join(", ")).unwrap();
            for (i, field) in case.fields.iter().enumerate() {
                if let Some(value) = &field.mutable_local {
                    writeln!(code, "        let mut lent{i} = {value}").unwrap();
                }
            }
            args = case.fields.iter().map(|f| f.argument.clone()).collect();
        }
        code.push_str("        reporter.report_result(");
        callees.insert(code.len(), case.entry.clone());
        writeln!(
            code,
            "invoke({}), &report)\n        return",
            args.join(", ")
        )
        .unwrap();
        origins.push((start..code.len(), index));
    }
    if scheduler.is_some() {
        code.push_str("    if number == 255:\n        let mut suite = runner.empty_tests()\n        let count = control.next_byte() + control.next_byte() * 256\n        for ticket in 0..count:\n            let chosen = control.next_byte()\n");
        if cases.is_empty() {
            code.push_str("            unreachable\n");
        }
        for c in cases {
            let schema = c
                .slots
                .iter()
                .map(|(n, t)| format!("{n}: {}", t.label()))
                .collect::<Vec<_>>()
                .join(", ");
            writeln!(
                code,
                "            if chosen == {}:\n                runner.add_test(&mut suite, {}, {})",
                c.number,
                quoted(&format!("{}::{}", c.member, c.name)),
                quoted(&schema)
            )
            .unwrap();
        }
        code.push_str("        ");
        callees.insert(code.len(), "#package_schedule".into());
        code.push_str(
            "invoke(suite, runner.grant_service(report, control))\n        return\n",
        );
    }
    code.push_str("    unreachable\n");
    Adapter {
        source: code,
        callees,
        openings,
        cases: origins,
    }
}

// The final custom section distinguishes these images even if they are passed to the release host.
fn section(catalog: &str) -> Result<Vec<u8>, String> {
    let digest = proof_digest::bytes(catalog.as_bytes()).map_err(|e| e.to_string())?;
    let mut out = b"\0\x4d\x0cwitchy.tests".to_vec();
    out.extend(digest.bytes());
    Ok(out)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SuiteTarget {
    Wasm,
    Native,
}

#[derive(Clone, Copy)]
pub enum NativeTestProduction<'a> {
    Library(&'a Path),
    Executable { entry: &'a Path, grants: Option<&'a Path> },
}

#[derive(Clone, Copy)]
enum Production<'a> {
    Wasm(&'a Path),
    Native(NativeTestProduction<'a>),
}

/// An explicit binding for one public case slot. The case and slot are named
/// by the same `CASE:SLOT=VALUE` syntax as Grimoire's test command.
#[derive(Clone, Copy)]
pub enum NativeTestInput<'a> {
    Word(&'a str),
    Bytes(&'a str),
    Fixture(&'a str),
    ReadDir(&'a str),
    WriteDir(&'a str),
    /// Where the case's pinned clock starts, in milliseconds since the Unix epoch.
    Clock(&'a str),
}

enum TestDirectory {
    Fixture { name: String, bytes: Vec<u8> },
    Explicit { path: std::path::PathBuf, writes: bool },
}

const DEFAULT_CASE_DEADLINE: u32 = 100;

/// Listing admits the suite and its production proofs without launching cases.
#[derive(Default)]
pub struct NativeTestSelection<'a> {
    pub list: bool,
    /// Run fresh cases using a seed range, a bounded search or an explicit path.
    pub task_order: Option<NativeTaskOrder>,
    pub case: Option<&'a str>,
    pub filter: Option<&'a str>,
    pub proof: Option<&'a str>,
    pub rejection: Option<NativeTestRejection<'a>>,
    /// Where passing results are kept, and what to do with them.
    pub changes: Option<NativeTestChanges<'a>>,
}

#[derive(Clone, Copy)]
pub struct NativeTestChanges<'a> {
    pub results: &'a Path,
    pub mode: ChangeMode,
    /// What the launcher was asked, to keep the whole run under if it passes (unchanged.rs),
    /// and whether it starts executables of its own after these cases.
    pub request: Option<(&'a str, bool)>,
    /// How many of the slowest cases to list after the run.
    pub slowest: Option<usize>,
}

struct NativeRun<'a> {
    bindings: &'a [NativeTestInput<'a>],
    cases: Vec<RunCase>,
    transient: bool,
    case_deadline: u32,
    releases: Option<&'a [(String, String)]>,
    selection: NativeTestSelection<'a>,
    listing: Vec<String>,
    proofs: Option<SelectedProofs<'a>>,
    assertions: native_assertions::AssertionSource,
    changes: Option<changes::Changes<'a>>,
}

#[derive(Default)]
struct RunCase {
    /// What its result depends on, or why it always runs (changes.rs).
    key: Option<Result<changes::Key, String>>,
    /// It passed before with this key, and the run skips such cases.
    cached: bool,
    /// The contents of the directories the operator gave it to read.
    trees: Option<Vec<String>>,
    name: String,
    clock: Option<u64>,
    group: usize,
    input: Option<Vec<u8>>,
    directories: Vec<TestDirectory>,
    enabled: bool,
    /// All dependencies are known and the case needs at most a private allocator.
    independent: bool,
}

impl RunCase {
    /// The key its times are kept under, unless it always runs.
    fn key_name(&self) -> Option<&str> { Some(self.key.as_ref()?.as_ref().ok()?.name()) }
}

const MAX_FIXTURE_BYTES: usize = 65536;

struct Ordinary {
    entry: std::path::PathBuf,
    path: std::path::PathBuf,
    source: files::BuildInput,
    direct: Option<String>,
    launch: Option<(std::path::PathBuf, String)>,
    catalog: String,
}

pub fn build_native_package_tests(input: &Path, output: &Path) -> Result<String, String> {
    native_package_tests(input, output, None, false)
}

/// Run the just-published suite. The image's checked launch plan bounds stdin,
/// stdout and execution. Each case starts in a fresh process.
pub fn run_native_package_tests(input: &Path, output: &Path) -> Result<(), String> {
    native_package_tests(input, output, None, true).map(|_| ())
}

pub fn native_package_tests(
    input: &Path,
    output: &Path,
    production: Option<NativeTestProduction<'_>>,
    run: bool,
) -> Result<String, String> {
    native_package_tests_with_inputs(input, output, production, run.then_some(&[]))
}

pub fn native_package_tests_with_inputs(
    input: &Path,
    output: &Path,
    production: Option<NativeTestProduction<'_>>,
    bindings: Option<&[NativeTestInput<'_>]>,
) -> Result<String, String> {
    let production = production.map(Production::Native);
    let Some(bindings) = bindings else {
        return publish_package_tests(input, output, false, production, SuiteTarget::Native, None);
    };
    let parent = private_test_parent(&super::beside(output))?;
    let output = parent.join(output.file_name().ok_or("missing package-test output name")?);
    let mut run = NativeRun {
        bindings, changes: None, cases: Vec::new(), transient: false, case_deadline: DEFAULT_CASE_DEADLINE,
        releases: None, selection: NativeTestSelection::default(), listing: Vec::new(), proofs: None,
        assertions: Default::default(),
    };
    let catalog = publish_package_tests(input, &output, false, production, SuiteTarget::Native, Some(&mut run))?;
    let cancelled = super::build_signal::Signals::install()?;
    execute_native_cases(&output, &mut run, &cancelled)?;
    Ok(catalog)
}

#[derive(PartialEq, Eq)]
struct LocalTestCheckouts {
    production: Option<(files::CheckoutReview, files::CheckoutPackages)>,
    tests: files::CheckoutReview,
    combined: files::CheckoutPackages,
}

impl LocalTestCheckouts {
    fn read(tests: &Path, production: Option<NativeTestProduction<'_>>) -> Result<Self, String> {
        let tests = source_identity(tests)?;
        let root = tests.parent().ok_or("package tests need a project directory")?;
        let production = production.map(|entry| {
            let entry = match entry {
                NativeTestProduction::Library(entry) | NativeTestProduction::Executable { entry, .. } => entry,
            };
            let entry = source_identity(entry)?;
            if !entry.starts_with(root) || entry == tests || entry.starts_with(root.join("tests")) {
                return Err("invalid production entry".into());
            }
            let review = files::CheckoutReview::read(&entry)?;
            let packages = review.packages(&entry)?;
            Ok::<_, String>((review, packages))
        }).transpose()?;
        let names = production.iter().flat_map(|(_, packages)| packages.names());
        let review = files::CheckoutReview::read_with_inherited(&tests, names)?;
        let mut combined = files::CheckoutPackages::default();
        if let Some((_, packages)) = &production {
            combined.merge(packages.clone(), root)?;
        }
        combined.merge(review.packages(&tests)?, root)?;
        Ok(Self { production, tests: review, combined })
    }

    fn check_frozen(&self, tests: &Path, production: Option<NativeTestProduction<'_>>) -> Result<Vec<(String, String)>, String> {
        let digests = files::frozen_release_digests(tests)?;
        self.tests.check_release_inventory(tests, &digests)?;
        if let (Some((review, packages)), Some(entry)) = (&self.production, production) {
            if *packages != self.tests.packages(tests)? {
                return Err("the frozen production and test package lists must describe the same graph".into());
            }
            let entry = match entry {
                NativeTestProduction::Library(entry) | NativeTestProduction::Executable { entry, .. } => entry,
            };
            review.check_release_inventory(entry, &digests)?;
        }
        Ok(digests)
    }
}

/// Everything under a directory given to a case, as a key and a kept run name it.
pub(super) fn directory_contents(path: &Path) -> Option<String> { changes::tree(path) }

pub enum NativeTestOutcome {
    Passed,
    Failed,
    NoMatches,
}

/// The installed launcher needs only the checked images and case outcomes.
/// Its private workspace never becomes a published test artifact.
pub fn run_private_native_package_tests(
    input: &Path,
    workspace: &Path,
    production: Option<NativeTestProduction<'_>>,
    bindings: &[NativeTestInput<'_>],
    manifest_snapshot: Option<&Path>,
    case_deadline: Option<u32>,
    frozen_packages: Option<(&Path, &Path)>,
    selection: NativeTestSelection<'_>,
) -> Result<NativeTestOutcome, String> {
    let case_deadline = case_deadline.unwrap_or(DEFAULT_CASE_DEADLINE);
    if !(25..=4000).contains(&case_deadline) {
        return Err("the case deadline is a number of milliseconds from 25 to 4000".into());
    }
    const PROJECT_MANIFEST_LIMIT: usize = 32 * 1024 * 1024;
    let expected = manifest_snapshot.map(|path| {
        super::read_control_bytes(path, PROJECT_MANIFEST_LIMIT, "a project manifest snapshot", true)
    }).transpose()?;
    let check_manifest = || {
        if let Some(expected) = &expected {
            let bytes = super::read_control_bytes(
                &super::beside(input).join("witchy.toml"), PROJECT_MANIFEST_LIMIT, "a project manifest", true,
            )?;
            if &bytes != expected {
                return Err("project manifest changed after test planning".into());
            }
        }
        Ok::<(), String>(())
    };
    let inspects = selection.list || selection.proof.is_some() || selection.rejection.is_some();
    // Seeded runs must execute even when an ordinary result is cached.
    // They never stand in for a production-order test result.
    let mut selection = selection;
    if selection.task_order.is_some() {
        selection.changes = None;
    }
    let recording = selection.changes
        .filter(|options| !inspects && options.mode == ChangeMode::Skip && frozen_packages.is_none())
        .and_then(|options| Some(unchanged::Recording::begin(options.results, options.request?)));
    check_manifest()?;
    let checkouts = manifest_snapshot.map(|_| LocalTestCheckouts::read(input, production)).transpose()?;
    let frozen = frozen_packages.map(|(author, listing)| {
        let digests = checkouts.as_ref().ok_or("a frozen suite needs a reviewed project manifest")?.check_frozen(input, production)?;
        let author = origin::AuthorSnapshot::read(author, listing, input)?;
        author.check_current(production)?;
        Ok::<_, String>((digests, author))
    }).transpose()?;
    let parent = private_test_parent(workspace)?;
    let cancelled = super::build_signal::Signals::install()?;
    let scratch = TestScratch(new_test_directory(&parent)?);
    let releases = frozen.as_ref().map(|(digests, _)| digests.as_slice());
    let changes = selection.changes.filter(|_| !inspects).map(|options| changes::Changes::read(options, case_deadline)).transpose()?;
    let proofs = selection.proof.map(|declaration| SelectedProofs { declaration, rows: Vec::new() });
    let mut run = NativeRun {
        bindings, changes, cases: Vec::new(), transient: true, case_deadline,
        releases, selection, listing: Vec::new(), proofs, assertions: Default::default(),
    };
    let report = if let Some(request) = &run.selection.rejection {
        let checkouts = checkouts.as_ref().ok_or("a rejection needs a reviewed project manifest")?;
        Some(request.check(input, checkouts, releases)?)
    } else {
        build_snapshot(input, &scratch.0, false, production.map(Production::Native), SuiteTarget::Native, Some(&mut run), checkouts.as_ref())?;
        None
    };
    check_manifest()?;
    if let Some(checkouts) = &checkouts && LocalTestCheckouts::read(input, production)? != *checkouts {
        return Err("checkout package listing or policy changed during checking".into());
    }
    if let Some((digests, author)) = &frozen {
        if files::frozen_release_digests(input)?.as_slice() != digests.as_slice() {
            return Err("frozen packages changed during checking; test cases did not run".into());
        }
        author.check_current(production)?;
    }
    if let Some(report) = report {
        if cancelled.stopped() { return Err("package test rejection check interrupted".into()); }
        println!("{report}");
        return Ok(if report.matched { NativeTestOutcome::Passed } else { NativeTestOutcome::Failed });
    }
    if let Some(proofs) = run.proofs {
        if cancelled.stopped() { return Err("package test proof inspection interrupted".into()); }
        if proofs.rows.is_empty() {
            return Err(format!("no checked obligation for {}", proofs.declaration));
        }
        let declaration = quoted(proofs.declaration);
        let rows = proofs.rows.into_iter().map(|(digest, outcome)| {
            format!("{{\"declaration\":{declaration},\"statement_sha256\":\"{digest}\",\"outcome\":\"{outcome}\"}}")
        }).collect::<Vec<_>>().join(",");
        println!("{{\"proofs\":[{rows}],\"guest_invocations\":0}}");
        return Ok(NativeTestOutcome::Passed);
    }
    if run.selection.list {
        if cancelled.stopped() { return Err("package test listing interrupted".into()); }
        for case in run.listing { println!("{case}"); }
        return Ok(NativeTestOutcome::Passed);
    }
    if run.selection.filter.is_some() && !run.cases.iter().any(|case| case.enabled) {
        if cancelled.stopped() { return Err("package test execution interrupted".into()); }
        return Ok(NativeTestOutcome::NoMatches);
    }
    let changes = execute_native_cases(&scratch.0, &mut run, &cancelled)?;
    if let Some((recording, changes)) = recording.zip(changes) {
        recording.keep(&run.cases, |case| matches!(&case.key, Some(Ok(key)) if changes.has_passed(&case.name, key)));
    }
    Ok(NativeTestOutcome::Passed)
}

fn private_test_parent(path: &Path) -> Result<std::path::PathBuf, String> {
    let parent = path.canonicalize().map_err(|error| error.to_string())?;
    if !super::proof_cache::trusted_output_directory(&parent) {
        return Err("native package tests need an output directory writable only by the invoking user".into());
    }
    Ok(parent)
}

fn execute_native_cases<'a>(
    output: &Path,
    run: &mut NativeRun<'a>,
    cancelled: &super::build_signal::Signals,
) -> Result<Option<changes::Changes<'a>>, String> {
    if cancelled.stopped() { return Err("package test execution interrupted".into()); }
    let mut changes = run.changes.take();
    if let Some(changes) = changes.as_ref().filter(|changes| changes.mode == ChangeMode::Explain) {
        let cases = run.cases.iter().filter(|case| case.enabled).filter_map(|case| Some((case.name.as_str(), case.key.as_ref()?)));
        for line in changes.explain_all(cases) { println!("{line}"); }
    }
    let mut times = run.selection.changes.map(|options| times::Times::read(options.results));
    let result = run_cases(output, run, cancelled, changes.as_mut(), times.as_mut());
    // A case can fail on what is no input, as one that draws random numbers can. Runs kept
    // before would hide that.
    if let Some(options) = run.selection.changes.filter(|_| result.is_err()) { unchanged::forget(options.results); }
    // Keep what passed before a failure too.
    if let Some(changes) = changes.as_ref().filter(|changes| changes.dirty()) { changes.write(); }
    if let Some(times) = &times {
        times.write();
        if let Some(count) = run.selection.changes.and_then(|options| options.slowest).filter(|_| result.is_ok()) {
            let cases = run.cases.iter().filter(|case| case.enabled)
                .map(|case| (case.name.as_str(), case.key_name(), case.cached));
            print!("{}", times.slowest(count, cases));
        }
    }
    result.map(|()| changes)
}

fn run_cases(
    output: &Path,
    run: &NativeRun<'_>,
    cancelled: &super::build_signal::Signals,
    mut changes: Option<&mut changes::Changes<'_>>,
    mut times: Option<&mut times::Times>,
) -> Result<(), String> {
    let NativeRun { cases, assertions, case_deadline, .. } = run;
    let run_one = |&index: &usize| run_native_case(output, index, &cases[index], assertions, *case_deadline, None);
    let mut pending = Vec::new().into_iter();
    for (index, case) in cases.iter().enumerate() {
        if !case.enabled { continue; }
        if case.cached { println!("ok {} (cached)", case.name); continue; }
        if let Some(order) = &run.selection.task_order {
            let summary = order.run(&case.name, |trial| {
                if cancelled.stopped() { return Err("package test execution interrupted".into()); }
                run_native_case(output, index, case, &run.assertions, run.case_deadline, Some(trial)).map(|_| ())
            })?;
            println!("ok {} ({summary})", case.name);
            continue;
        }
        // Most of the time in a short case can be starting its process and sandbox.
        // Overlap a few independent cases. Stop at any other case, and report and
        // keep results in suite order only up to the first failure.
        if pending.len() == 0 && case.independent {
            let batch: Vec<_> = (index..cases.len()).take(4).take_while(|&i| {
                let next = &cases[i];
                next.independent && next.enabled && !next.cached
            }).collect();
            pending = super::parallel::map(&batch, run_one).into_iter();
        }
        let mut result = pending.next().unwrap_or_else(|| run_one(&index));
        if cancelled.stopped() { return Err("package test execution interrupted".into()); }
        if let (Some(changes), Some(Ok(key))) = (changes.as_deref_mut(), &case.key) {
            if let Err(why) = &mut result && changes.has_passed(&case.name, key) {
                why.push_str("\nnothing it depends on has changed since it passed, so its result varies from run to run (or this is a defect in change tracking)");
            }
            // A directory changed while the case read it is not the one its key names.
            if result.is_err() || changes::trees(&case.directories) == case.trees {
                changes.record(&case.name, key, result.is_ok());
            }
        }
        let ns = result?;
        if let Some(times) = times.as_deref_mut() { times.record(&case.name, case.key_name(), ns); }
        println!("ok {}", case.name);
        if let Some(note) = times::slow(&case.name, ns, run.case_deadline) { eprintln!("{note}"); }
    }
    Ok(())
}

fn private_case_input(output: &Path, index: usize, bytes: &[u8]) -> std::io::Result<std::fs::File> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;

    // A child may still be reading its case number when its neighbour starts.
    let path = output.join(format!("stdin-{index}"));
    std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600)
        .open(&path)?.write_all(bytes)?;
    std::fs::File::open(path)
}

/// Run one case, as `cargo test` runs a test: the runner, not the case,
/// enforces the case deadline, and stops a case that passes it. The nanoseconds
/// the image measured in the case are the result.
fn run_native_case(
    output: &Path,
    index: usize,
    case: &RunCase,
    assertions: &native_assertions::AssertionSource,
    deadline_ms: u32,
    mut order: Option<order::Trial<'_>>,
) -> Result<u64, String> {
    use std::io::Read;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    let name = &case.name;
    let problem = |error: std::io::Error| format!("{name}: {error}");
    let input = match &case.input {
        Some(bytes) => private_case_input(output, index, bytes),
        None => std::fs::File::open(output.join(format!("case-{index}/input"))),
    }.map_err(problem)?;
    let image = output.join(format!("suite-{}", case.group));
    let mut command = Command::new(image);
    let (_scratch, directories) = case_directories(output, &case.directories).map_err(problem)?;
    inherit_case_directories(&mut command, &directories);
    command.env_clear().env("WITCHY_TEST_CASE_TIME", "1");
    if let Some(trial) = &order { trial.configure(&mut command); }
    if let Some(start) = case.clock {
        command.env("WITCHY_TEST_CLOCK_MS", start.to_string());
    }
    let mut child = command
        .stdin(Stdio::from(input))
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .map_err(problem)?;
    // Read the small answer and any order report beside the wait, so a
    // case that writes more cannot stall on a full pipe.
    let mut stdout = child.stdout.take().expect("piped standard output");
    let reader = std::thread::spawn(move || {
        let mut answer = Vec::new();
        stdout.by_ref().take(4096).read_to_end(&mut answer).map(|_| answer)
    });
    // Starting the process and its sandbox gets a second.
    let limit = Instant::now() + Duration::from_millis(1000 + u64::from(deadline_ms));
    let status = loop {
        if let Some(status) = child.try_wait().map_err(problem)? { break status; }
        if Instant::now() >= limit {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("test {name} passed its {deadline_ms} ms deadline"));
        }
        std::thread::sleep(Duration::from_millis(1));
    };
    let answer = reader.join().map_err(|_| format!("{name}: could not read the answer"))?.map_err(problem)?;
    if !status.success() {
        use test_status::*;
        let reason = match status.code() {
            Some(TEST_LIMIT) => "virtual I/O limit exceeded",
            Some(BAD_SEED) => "invalid or duplicate virtual file",
            Some(BAD_SCRIPT) => "invalid or overlapping fault script",
            Some(UNUSED_FAULT) => "expected fault was never used",
            Some(CLOSED_HANDLE) => "closed or invalid virtual handle",
            Some(UNSUPPORTED_IO) => "unsupported virtual I/O operation",
            _ => return Err(format!("test {name} failed during execution")),
        };
        return Err(format!("test {name} incomplete: {reason}"));
    }
    let (answer, ns) = answer.split_last_chunk::<8>().ok_or_else(|| format!("invalid assertion result in {name}"))?;
    let answer = match &mut order {
        Some(trial) => trial.decode(answer).map_err(|why| format!("{name}: {why}"))?,
        None => answer,
    };
    if answer != [0; 8] {
        let sensitive = case.directories.iter().any(|dir| matches!(dir, TestDirectory::Explicit { .. }));
        let detail = assertions.explain(answer, sensitive)
            .ok_or_else(|| format!("invalid assertion result in {name}"))?;
        return Err(format!("assertion failed in {name} at {detail}"));
    }
    Ok(u64::from_le_bytes(*ns))
}

fn case_directories(
    output: &Path,
    directories: &[TestDirectory],
) -> std::io::Result<(Option<TestScratch>, Vec<std::fs::File>)> {
    let scratch = directories.iter().any(|slot| matches!(slot, TestDirectory::Fixture { .. }))
        .then(|| new_test_directory(&super::beside(output)).map(TestScratch))
        .transpose().map_err(std::io::Error::other)?;
    let mut handles = Vec::with_capacity(directories.len());
    for (index, slot) in directories.iter().enumerate() {
        let directory = match slot {
            TestDirectory::Fixture { name, bytes } => {
                let path = scratch.as_ref().unwrap().0.join(index.to_string());
                std::fs::create_dir(&path)?;
                std::fs::write(path.join(name), bytes)?;
                std::fs::File::open(path)?
            }
            TestDirectory::Explicit { path, .. } => open_case_directory(path).map_err(|error| {
                std::io::Error::new(error.kind(), format!("directory {}: {error}", path.display()))
            })?,
        };
        handles.push(directory);
    }
    Ok((scratch, handles))
}

fn open_case_directory(path: &Path) -> std::io::Result<std::fs::File> {
    use std::ffi::CString;
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::os::unix::ffi::OsStrExt;
    use std::path::Component;

    let mut directory = std::fs::File::open("/")?;
    for component in path.components() {
        let name = match component {
            Component::RootDir => continue,
            Component::Normal(name) => name,
            _ => return Err(std::io::Error::other("expected a plain absolute path")),
        };
        let name = CString::new(name.as_bytes())?;
        let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
        let child = unsafe { libc::openat(directory.as_raw_fd(), name.as_ptr(), flags) };
        if child < 0 {
            return Err(std::io::Error::last_os_error());
        }
        directory = unsafe { std::fs::File::from_raw_fd(child) };
    }
    Ok(directory)
}

fn inherit_case_directories(command: &mut std::process::Command, directories: &[std::fs::File]) {
    use std::os::fd::AsRawFd;
    use std::os::unix::process::CommandExt;

    if directories.is_empty() { return; }
    let descriptors: Vec<_> = directories.iter().map(AsRawFd::as_raw_fd).collect();
    for (index, descriptor) in descriptors.iter().enumerate() {
        command.arg(format!("--fixture-directory-{index}")).arg(descriptor.to_string());
    }
    // The caller keeps the owned descriptors alive until the child exits.
    unsafe {
        command.pre_exec(move || {
            for &descriptor in &descriptors {
                if libc::fcntl(descriptor, libc::F_SETFD, 0) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
            }
            Ok(())
        });
    }
}

pub fn build_package_tests(
    input: &Path,
    output: &Path,
    coverage: bool,
    production: Option<&Path>,
) -> Result<String, String> {
    publish_package_tests(input, output, coverage, production.map(Production::Wasm), SuiteTarget::Wasm, None)
}

struct TestScratch(std::path::PathBuf);
impl Drop for TestScratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn new_test_directory(parent: &Path) -> Result<std::path::PathBuf, String> {
    use std::os::unix::fs::DirBuilderExt;
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    loop {
        let path = parent.join(format!(
            ".witchy-tests-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        match std::fs::DirBuilder::new().mode(0o700).create(&path) {
            Ok(()) => return Ok(path),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.to_string()),
        }
    }
}

fn publish_package_tests(
    input: &Path,
    output: &Path,
    coverage: bool,
    production: Option<Production<'_>>,
    target: SuiteTarget,
    run: Option<&mut NativeRun<'_>>,
) -> Result<String, String> {
    let temporary = new_test_directory(&super::beside(output))?;
    let result = (|| {
        let catalog = build_snapshot(input, &temporary, coverage, production, target, run, None)?;
        std::fs::write(temporary.join("catalog.json"), &catalog).map_err(|e| e.to_string())?;
        std::fs::rename(&temporary, output)
            .map_err(|e| format!("publish test images to a fresh or empty directory: {e}"))?;
        Ok(catalog)
    })();
    if result.is_err() {
        std::fs::remove_dir_all(&temporary).map_err(|e| e.to_string())?;
    }
    result
}

fn source_identity(path: &Path) -> Result<std::path::PathBuf, String> {
    let meta = observed::kind(path).symlink_metadata().map_err(|e| e.to_string())?;
    if !meta.is_file() {
        return Err("package source entry must be a regular file".into());
    }
    observed::canonicalize(path).map_err(|e| e.to_string())
}

fn check_ordinary(
    production: Production<'_>,
    output: &Path,
    root: &Path,
    tests: &Path,
    checkout: Option<&(files::CheckoutReview, files::CheckoutPackages)>,
    releases: Option<&[(String, String)]>,
    selected: Option<&mut SelectedProofs<'_>>,
) -> Result<Ordinary, String> {
    let (entry, grants) = match production {
        Production::Wasm(path) | Production::Native(NativeTestProduction::Library(path)) => (path, None),
        Production::Native(NativeTestProduction::Executable { entry, grants }) => (entry, grants),
    };
    let path = source_identity(entry)?;
    if !path.starts_with(root) || path == tests {
        return Err("invalid production entry".into());
    }
    let start = Instant::now();
    let source = match checkout {
        Some((review, packages)) => {
            let source = files::BuildInput::read_test_checkouts(&path, root, packages)?;
            review.check_policy_snapshot(&source)?;
            source
        }
        None => files::BuildInput::read_under(&path, Some(root))?,
    };
    if source.parts.iter().any(|part| {
        part.local() && (part.identity == tests || part.identity.starts_with(root.join("tests")))
    }) {
        return Err("production entry imports a package test member".into());
    }
    let launch = grants.map(|path| {
        let (text, digest) = super::read_manifest(path)?;
        Ok::<_, String>((path.to_path_buf(), text, digest))
    }).transpose()?;
    let (catalog, direct) = match production {
        Production::Wasm(_) => {
            let mut session = proof_session::Session::publishing().map_err(|e| e.message.to_string())?;
            let (receipt, work) = super::wasm::build::build_image(
                &path, &output.join("production.wasm"), None, session.as_mut(), true, start,
                &source, None, &|| Ok(()), &source.source, Some((root, &[])),
            )?;
            let direct = super::compiler_session::optional_text(&path.with_extension("direct"))?;
            (format!("{{\"receipt\":{receipt},\"work\":{}}}", work.json()), direct)
        }
        Production::Native(production) => {
            let direct = super::compiler_session::optional_text(&path.with_extension("direct"))?;
            if let Some(authorized) = &direct {
                for part in source.parts.iter().filter(|part| part.local()) {
                    for (_, to) in &part.edges {
                        if let Some(dep) = source.parts[*to as usize].package_name()
                            && !authorized.lines().any(|name| name == dep)
                        {
                            return Err(format!("{} imports @{dep} outside its production dependencies", part.path.display()));
                        }
                    }
                }
            }
            let library = matches!(production, NativeTestProduction::Library(_));
            let grant = launch.as_ref().map(|(_, text, digest)| (text.as_str(), digest.as_str()));
            check_native_production(&path, &source, library, grant, releases, selected)?;
            ("{\"checked\":true}".into(), direct)
        }
    };
    Ok(Ordinary {
        entry: entry.to_path_buf(), path, source, direct, catalog,
        launch: launch.map(|(path, text, _)| (path, text)),
    })
}

#[cfg(witchy_native_host)]
fn check_native_production(
    entry: &Path, source: &files::BuildInput, library: bool, grants: Option<(&str, &str)>,
    releases: Option<&[(String, String)]>, selected: Option<&mut SelectedProofs<'_>>,
) -> Result<(), String> {
    super::native::build::check_test_production(entry, source, library, grants, releases, selected)
}

#[cfg(not(witchy_native_host))]
fn check_native_production(
    _: &Path, _: &files::BuildInput, _: bool, _: Option<(&str, &str)>, _: Option<&[(String, String)]>, _: Option<&mut SelectedProofs<'_>>,
) -> Result<(), String> {
    Err("native package tests need a supported native compiler host".into())
}

impl Ordinary {
    fn unchanged(&self, root: &Path, packages: Option<&files::CheckoutPackages>) -> Result<bool, String> {
        let source = match packages {
            Some(packages) => files::BuildInput::read_test_checkouts(&self.path, root, packages)?,
            None => files::BuildInput::read_under(&self.path, Some(root))?,
        };
        Ok(source_identity(&self.entry)? == self.path
            && source == self.source
            && super::compiler_session::optional_text(&self.path.with_extension("direct"))? == self.direct
            && self.launch.as_ref().is_none_or(|(path, text)| {
                super::read_manifest_bytes(path).is_ok_and(|now| now == text.as_bytes())
            }))
    }
}

fn build_snapshot(
    input: &Path,
    output: &Path,
    coverage: bool,
    production: Option<Production<'_>>,
    target: SuiteTarget,
    mut run: Option<&mut NativeRun<'_>>,
    checkouts: Option<&LocalTestCheckouts>,
) -> Result<String, String> {
    let input = source_identity(input)?;
    if input.file_name().and_then(|n| n.to_str()) != Some("test.wy") {
        return Err("package tests start at test.wy".into());
    }
    let root = input.parent().unwrap();
    let read_suite = || match checkouts {
        Some(checkouts) => files::BuildInput::read_test_checkouts(&input, root, &checkouts.combined),
        None => files::BuildInput::read_under(&input, Some(root)),
    };
    let snapshot = read_suite()?;
    if let Some(checkouts) = checkouts {
        checkouts.tests.check_policy_snapshot(&snapshot)?;
    }
    let parts = &snapshot.parts;
    let production_checkouts = checkouts.and_then(|checkouts| checkouts.production.as_ref());
    let releases = run.as_ref().and_then(|run| run.releases);
    let ordinary = production.map(|entry| {
        let selected = run.as_deref_mut().and_then(|run| run.proofs.as_mut());
        check_ordinary(entry, output, root, &input, production_checkouts, releases, selected)
    }).transpose()?;
    let production_module = ordinary.as_ref()
        .and_then(|ordinary| parts.iter().position(|part| part.identity == ordinary.path))
        .map(|i| i as u32);
    let starts = files::starts(parts);
    let names = files::names(parts, root);
    let transient = run.as_ref().is_some_and(|run| run.transient);
    let graph = if transient {
        None
    } else {
        let mut graph_bytes = Vec::new();
        for (name, part) in names.iter().zip(parts) {
            for field in [name.as_bytes(), part.raw.as_bytes()] {
                graph_bytes.extend((field.len() as u64).to_be_bytes());
                graph_bytes.extend(field);
            }
            for (alias, home) in &part.edges {
                graph_bytes.extend(alias.bytes());
                graph_bytes.extend(home.to_be_bytes());
            }
        }
        graph_bytes.extend(snapshot.policy.as_deref().unwrap_or("").bytes());
        Some(proof_digest::bytes(&graph_bytes).map_err(|e| e.to_string())?)
    };
    let direct_path = input.with_extension("direct");
    let direct = crate::compiler::compiler_session::optional_text(&direct_path)?;
    for p in parts.iter().filter(|p| p.local()) {
        for (_, home) in &p.edges {
            if let Some(name) = parts[*home as usize].package_name()
                && direct
                    .as_ref()
                    .is_some_and(|s| !s.lines().any(|edge| edge == name))
            {
                return Err(format!("root package does not directly require @{name}"));
            }
        }
    }
    if parts.iter().any(|p| p.local() && p.identity.starts_with(root.join("tests/reject"))) {
        return Err("a rejection fixture cannot be imported into the runnable suite".into());
    }
    let members: BTreeSet<_> = parts
        .iter()
        .enumerate()
        .filter(|(i, p)| p.local() && (names[*i] == "test.wy" || names[*i].starts_with("tests/")))
        .map(|(i, _)| i as u32)
        .collect();
    if let Some(ordinary) = &ordinary {
        for (i, p) in parts
            .iter()
            .enumerate()
            .filter(|(i, p)| p.local() && !members.contains(&(*i as u32)))
        {
            for (_, to) in &p.edges {
                if let Some(dep) = parts[*to as usize].package_name()
                    && (ordinary.direct.as_ref().is_some_and(|authorized| !authorized.lines().any(|name| name == dep))
                        || production_checkouts.is_some_and(|(_, packages)| !packages.names().any(|name| name == dep)))
                {
                    return Err(format!(
                        "{} imports @{dep} outside its production dependencies",
                        names[i]
                    ));
                }
            }
        }
    }
    for (from, p) in parts.iter().enumerate() {
        if !members.contains(&(from as u32)) && p.edges.iter().any(|(_, to)| members.contains(to)) {
            return Err("ordinary modules cannot import test members".into());
        }
    }
    let dialect = match target {
        SuiteTarget::Wasm => crate::parser::Target::Wasm,
        SuiteTarget::Native => crate::parser::Target::native_host()
            .ok_or("native package tests need a supported native compiler host")?,
    };
    let parse = |text: &str, offsets: &[usize]| {
        crate::parser::parse_target(
            text,
            offsets,
            &members,
            Some(starts.len() as u32 - 1),
            production_module,
            dialect,
        )
        .map_err(|e| files::render(text, parts, &e))
    };
    let discovery = parse(&snapshot.source, &starts)?;
    let edges: Vec<_> = parts
        .iter()
        .enumerate()
        .flat_map(|(i, p)| p.edges.iter().map(move |(n, m)| (i as u32, n.clone(), *m)))
        .collect();
    if edges != discovery.imports {
        return Err("test module imports must come from the resolved package graph".into());
    }
    let mut cases = Vec::new();
    let mut sites = BTreeMap::new();
    let mut groups: BTreeMap<Vec<Slot>, Vec<usize>> = BTreeMap::new();
    let lifted =
        methods::lift(discovery.clone()).map_err(|e| files::render(&snapshot.source, parts, &e))?;
    let diagnostic = |e| files::render(&snapshot.source, parts, &e);
    let declarations = crate::compiler::check::reflect(&lifted).map_err(diagnostic)?;
    let types = &declarations.layouts;
    let reporter = parts.iter().position(|p| p.standard_module("testing"));
    let report = reporter.and_then(|m| declarations.declared(m as u32, "report_result"));
    let result_type = report.and_then(|(_, s)| s.params.first());
    for decl in &discovery.declarations {
        let Declaration::Function(f) = decl else {
            continue;
        };
        let Some(crate::ast::TestCase { provider, always }) = discovery.test_cases.get(&f.name) else {
            continue;
        };
        let signature = &declarations.signatures[&f.name];
        if Some(&signature.result) != result_type {
            return Err(format!(
                "{}: a case must return the result accepted by testing.report_result",
                f.name
            ));
        }
        let factory = provider
            .as_ref()
            .map(|(home, name)| {
                let (key, sig) = declarations
                    .declared(*home, name)
                    .ok_or_else(|| format!("unknown fixture provider {name} in selected module"))?;
                if discovery.test_cases.contains_key(key) || !sig.generics.is_empty() {
                    return Err(format!(
                        "fixture provider {name} must be an ordinary nongeneric function"
                    ));
                }
                if !sig.public && sig.module != f.module && !parts[sig.module as usize].local() {
                    return Err(format!("fixture provider {name} is private to its package"));
                }
                Ok(sig)
            })
            .transpose()?;
        use crate::compiler::logical_body::Ty;
        let layout = if let Some(factory) = factory {
            Some(
                types
                    .get(factory.result)
                    .filter(|r| matches!(r.kind, crate::compiler::semantic_types::Kind::Record(_)))
                    .ok_or_else(|| {
                        format!("{}: the fixture provider must return a record", f.name)
                    })?,
            )
        } else {
            None
        };
        // Moving one field out would consume the wrapper. Open it once in declaration
        // order when any argument takes ownership, then call in parameter order.
        let takes_owner = signature
            .params
            .iter()
            .any(|ty| !matches!(ty, Ty::Borrow { .. }) && !types.properties(*ty).copy);
        let opening = factory
            .filter(|_| takes_owner)
            .zip(layout)
            .map(|(factory, record)| RecordPattern {
                nominal: types
                    .record_name(factory.result)
                    .filter(|_| !types.is_anonymous(factory.result))
                    .map(str::to_owned),
                bindings: record
                    .fields
                    .iter()
                    .enumerate()
                    .map(|(i, field)| (field.name.clone(), format!("part{i}")))
                    .collect(),
            });
        let mut fields = Vec::new();
        for (i, (name, ty)) in signature.names.iter().zip(&signature.params).enumerate() {
            let mut mutable_local = None;
            let mut argument = String::new();
            if let Some(record) = layout {
                let field = record
                    .fields
                    .iter()
                    .position(|field| field.name == *name)
                    .ok_or_else(|| {
                        diagnostic(crate::diagnostic::Diagnostic::new(
                            "W0401",
                            f.span.clone(),
                            format!("the selected fixture has no field `{name}`"),
                        ))
                    })?;
                let field_ty = record.fields[field].ty;
                let place = opening.as_ref().map_or_else(
                    || format!("fixture.{name}"),
                    |o| o.bindings[field].1.clone(),
                );
                argument = match ty {
                    Ty::Borrow { mutable: true, .. }
                        if !matches!(field_ty, Ty::Borrow { .. }) && opening.is_some() =>
                    {
                        mutable_local = Some(place);
                        format!("&mut lent{i}")
                    }
                    Ty::Borrow { mutable, .. } if !matches!(field_ty, Ty::Borrow { .. }) => {
                        format!("&{}{place}", if *mutable { "mut " } else { "" })
                    }
                    Ty::Borrow { .. } => place,
                    _ => place,
                };
            }
            fields.push(Field {
                name: name.clone(),
                ty: types.type_name(*ty).map_err(diagnostic)?,
                argument,
                mutable_local,
            });
        }
        let external = factory.unwrap_or(signature);
        let mut slots = Vec::new();
        for (label, ty) in external.names.iter().zip(&external.params) {
            let Some(slot) = Slot::transport(*ty) else {
                let name = types.type_name(*ty).map_err(diagnostic)?;
                // At the case, by file and line: the case's own parameter, or its fixture's.
                let whose = if factory.is_some() { "the fixture of this case takes" } else { "this case takes" };
                return Err(diagnostic(crate::diagnostic::Diagnostic::new(
                    "W0401",
                    f.span.clone(),
                    format!(
                        "{whose} `{label}: {name}`, which the test host cannot supply. A case, or the fixture function it names with `using`, may take {EXTERNAL}; build any other value in a fixture function from those"
                    ),
                )));
            };
            slots.push((label.clone(), slot));
        }
        if slots.len() > 10
            || slots.iter().filter(|(_, s)| *s == Slot::Input).count() > 1
            || slots.iter().filter(|(_, s)| matches!(s, Slot::Allocator | Slot::OwnedAllocator)).count() > 1
        {
            return Err("case slot limit exceeded".into());
        }
        for kind in [Slot::Clock, Slot::Rand] {
            let count = slots.iter().filter(|(_, s)| *s == kind).count();
            if count < 2 { continue; }
            let why = format!("a case takes one `{}`", kind.label());
            return Err(diagnostic(crate::diagnostic::Diagnostic::new("W0401", f.span.clone(), why)));
        }
        let dirs = slots
            .iter()
            .filter(|(_, s)| s.object())
            .map(|(_, s)| *s)
            .collect();
        let number = cases.len();
        if number >= 255 {
            return Err("at most 255 cases per package".into());
        }
        groups.entry(dirs).or_default().push(number);
        let member = names[f.module as usize].clone();
        let name = f.name.split('@').next().unwrap().to_owned();
        let line = snapshot.source[starts[f.module as usize]..f.span.start]
            .bytes()
            .filter(|&b| b == b'\n')
            .count()
            + 1;
        cases.push(Case {
            declaration: f.name.clone(),
            entry: format!("#test{number}"),
            span: f.span.clone(),
            provider: provider.clone(),
            always: *always,
            fields,
            opening,
            number,
            module: f.module,
            name,
            member,
            line,
            slots,
        });
    }
    let schedule = discovery
        .declarations
        .iter()
        .any(|d| matches!(d, Declaration::Function(f) if f.name == "#package_schedule"));
    let runner = parts.iter().position(|p| p.standard_module("test_runner"));
    if target == SuiteTarget::Native {
        if schedule {
            return Err("native package tests do not yet support a custom case scheduler".into());
        }
        if cases.is_empty() {
            return Err("test.wy imports no package test cases".into());
        }
        if groups.keys().any(|slots| {
            [Slot::ReadDir, Slot::WriteDir].iter()
                .any(|kind| slots.iter().filter(|slot| *slot == kind).count() > 1)
        }) {
            return Err("a native package test can bind one directory of each right".into());
        }
        if groups.len() > 1 && groups.keys().flatten().all(|slot| slot.directory_right().is_none()) {
            // These cases can share one adapter. A case receives only the
            // arguments its signature requests, even when the adapter owns a heap.
            let mut shared = vec![Slot::Allocator];
            shared.extend([Slot::Clock, Slot::Rand].into_iter().filter(|kind| groups.keys().flatten().any(|slot| slot == kind)));
            groups.clear();
            groups.insert(shared, (0..cases.len()).collect());
        }
    }
    if schedule {
        let entry = discovery
            .declarations
            .iter()
            .find_map(|d| match d {
                Declaration::Function(f) if f.name == "#package_schedule" => Some(f),
                _ => None,
            })
            .unwrap();
        let runner = runner.ok_or("a package test main imports test_runner")? as u32;
        let service = |name| {
            declarations
                .declared(runner, name)
                .map(|(_, s)| s.result)
                .ok_or("missing standard test runner service")
        };
        let signature = &declarations.signatures[&entry.name];
        if signature.params != [service("empty_tests")?, service("grant_service")?]
            || signature.result != crate::compiler::logical_body::Ty::Unit
            || !signature.generics.is_empty()
            || entry.suspends
            || entry.defaults.iter().any(Option::is_some)
        {
            return Err(
                "test main takes the Tests and TestGrants provided by test_runner and returns unit"
                    .into(),
            );
        }
    }
    if schedule {
        groups.entry(vec![]).or_default();
    }
    if groups.is_empty() {
        groups.insert(vec![], vec![]);
    }
    let mut native_inputs = if target == SuiteTarget::Native {
        native_case_inputs(&cases, run.as_deref_mut())?
    } else {
        Vec::new()
    };
    let mut catalogs = Vec::new();
    let mut images = Vec::new();
    for (group, (dirs, selected)) in groups.iter().enumerate() {
        let start = Instant::now();
        let code = adapter(
            &cases,
            selected,
            dirs,
            runner.filter(|_| schedule && dirs.is_empty()),
            reporter,
        );
        let mut source = snapshot.source.clone();
        source.push('\n');
        let mut offsets = starts.clone();
        offsets.push(source.len());
        let generated = source.len();
        source.push_str(&code.source);
        let mut syntax = parse(&source, &offsets)?;
        let adapter = starts.len() as u32;
        syntax.test_adapter = Some(adapter);
        syntax.test_reporter = report.map(|(key, _)| key.clone());
        if coverage {
            syntax.coverage_modules = parts
                .iter()
                .enumerate()
                .filter(|(i, p)| p.local() && !members.contains(&(*i as u32)))
                .map(|(i, _)| i as u32)
                .collect();
        }
        for d in &mut syntax.declarations {
            let Declaration::Function(f) = d else {
                continue;
            };
            if let Some(c) = cases
                .iter()
                .find(|c| f.module == c.module && f.name == c.declaration)
            {
                f.name.clone_from(&c.entry);
            }
            if f.module == adapter && f.name == "main" {
                for statement in &mut f.body {
                    if let Statement::If { yes, .. } = statement {
                        for binding in yes.iter_mut() {
                            if let Statement::Bind { value, .. } = binding
                                && let Some(pattern) = value
                                    .span
                                    .start
                                    .checked_sub(generated)
                                    .and_then(|at| code.openings.get(&at))
                                    .and_then(|i| cases[*i].opening.as_ref())
                            {
                                *binding = pattern.bind(value.clone());
                            }
                        }
                    }
                    statement.visit_exprs_mut(&mut |e| {
                        if let Expression::Call(target, _) = &mut e.kind {
                            if let Some(key) = target
                                .span
                                .start
                                .checked_sub(generated)
                                .and_then(|offset| code.callees.get(&offset))
                            {
                                target.kind = Expression::Name(key.clone());
                            }
                        }
                        false
                    });
                }
            }
        }
        for (from, _, to) in &syntax.imports {
            if (*from == adapter || members.contains(from))
                && parts.get(*to as usize).is_some_and(|p| p.local())
            {
                syntax.test_edges.insert((*from, *to));
            }
        }
        let checked = methods::lift(syntax)
            .and_then(|syntax| CheckedSource::from_syntax(syntax, dialect))
            .map_err(|mut e| {
                if let Some(offset) = e.span.start.checked_sub(generated)
                    && let Some((_, i)) =
                        code.cases.iter().find(|(range, _)| range.contains(&offset))
                {
                    e.span = cases[*i].span.clone();
                }
                files::render(&source, parts, &e)
            })?;
        let uses = crate::compiler::caps::file_uses(
            &checked.logical,
            crate::compiler::caps::main_grant(&checked.syntax),
            &names,
        );
        if uses.iter().any(|u| {
            members.iter().any(|m| names[*m as usize] == u.file) && !u.unchecked.is_empty()
        }) {
            return Err("test members cannot use unchecked memory operations".into());
        }
        if let Some(ordinary) = &ordinary
            && let Some(rules) = &ordinary.source.policy
        {
            let release = &ordinary.source;
            let base = ordinary.path.parent().unwrap();
            let policy_names = files::names(parts, base);
            // Apply the production ceiling to the target code and its dependencies.
            // A fixture-only dependency has its own ceiling in the suite's policy.
            let mut todo: Vec<_> = parts
                .iter()
                .enumerate()
                .filter(|(i, p)| {
                    !members.contains(&(*i as u32))
                        && (p.local() || release.parts.iter().any(|r| r.identity == p.identity))
                })
                .map(|(i, _)| i)
                .collect();
            let mut allowed = BTreeSet::new();
            while let Some(i) = todo.pop() {
                if allowed.insert(policy_names[i].clone()) {
                    todo.extend(parts[i].edges.iter().map(|(_, to)| *to as usize));
                }
            }
            let mut target_uses = files::uses(
                &checked.logical,
                crate::compiler::caps::main_grant(&checked.syntax),
                parts,
                base,
            );
            target_uses.retain(|u| allowed.contains(&u.file));
            let mut pins: BTreeMap<_, _> =
                files::digests(&release.parts, base)?.into_iter().collect();
            pins.extend(
                files::digests(parts, base)?
                    .into_iter()
                    .filter(|(n, _)| allowed.contains(n)),
            );
            let mut violations = crate::compiler::caps::check_policy(&target_uses, rules)?;
            let pins = files::merge_release_digests(pins.into_iter().collect(), releases)?;
            violations.extend(crate::compiler::caps::check_digests(&pins, rules)?);
            if !violations.is_empty() {
                return Err(violations.join("\n"));
            }
        }
        if sites.is_empty() && !transient {
            sites = site_catalog(&checked.logical.assertion_sites, &snapshot, &names, &cases)?;
        }
        let mut group_catalog = Vec::new();
        for &index in selected.iter().filter(|_| !transient) {
            let c = &cases[index];
            let id = quoted(&format!("{}::{}", c.member, c.name));
            let slots = c
                .slots
                .iter()
                .map(|(n, s)| format!("{{\"name\":{},\"type\":{}}}", quoted(n), quoted(s.label())))
                .collect::<Vec<_>>()
                .join(",");
            let parameters = c
                .fields
                .iter()
                .map(|f| {
                    format!(
                        "{{\"name\":{},\"type\":{}}}",
                        quoted(&f.name),
                        quoted(&f.ty)
                    )
                })
                .collect::<Vec<_>>()
                .join(",");
            group_catalog.push(format!("{{\"id\":{id},\"line\":{},\"group\":{group},\"number\":{},\"parameters\":[{parameters}],\"slots\":[{slots}]}}",c.line,c.number));
        }
        let catalog = group_catalog.join(",");
        if target == SuiteTarget::Native {
            let inspect = run.as_ref().is_some_and(|run| run.selection.list || run.proofs.is_some());
            if !inspect && let Some(run) = run.as_deref_mut() {
                run.assertions.record(checked.logical.assertion_sites.iter()
                    .filter(|(_, (module, _, _))| (*module as usize) < parts.len())
                    .map(|(&span, _)| span));
            }
            let found = std::cell::RefCell::new(Vec::new());
            if let Some(run) = run.as_deref_mut().filter(|run| run.changes.is_some()) {
                for &index in selected { run.cases[index].trees = changes::trees(&run.cases[index].directories); }
            }
            let sites: BTreeSet<u64> = checked.logical.assertion_sites.keys()
                .map(|&(start, end)| super::source_site::encode(start, end)).collect();
            let (proof_selection, changes, prepared) = match run.as_deref_mut() {
                Some(run) => (run.proofs.as_mut(), run.changes.as_ref(), run.cases.as_slice()),
                None => (None, None, &[][..]),
            };
            // With every case of the image known to pass, there is nothing to generate.
            let wanted = |plan: &super::instances::Plan| {
                let Some(changes) = changes else { return Ok(true) };
                let these: Vec<_> = selected.iter().map(|&index| &cases[index]).collect();
                let runs: Vec<_> = selected.iter().map(|&index| &prepared[index]).collect();
                let inputs: Vec<_> = selected.iter().map(|&index| native_inputs[index].as_deref()).collect();
                let keys = changes.keys(plan, &sites, &these, &runs, &inputs)?;
                let skipped: Vec<_> = keys.iter().zip(&these).map(|(key, case)| changes.mode == ChangeMode::Skip
                    && key.as_ref().is_ok_and(|key| changes.has_passed(&case_id(case), key))).collect();
                let needed = runs.iter().zip(&skipped).any(|(run, skipped)| run.enabled && !skipped);
                *found.borrow_mut() = keys.into_iter().zip(skipped).collect();
                Ok(needed)
            };
            build_native_image(&input, (!inspect).then_some(output), group, &snapshot, &source, checked, dirs, releases, proof_selection, &wanted)?;
            for ((key, cached), &index) in found.into_inner().into_iter().zip(selected) {
                if let Some(run) = run.as_deref_mut() {
                    let prepared = &mut run.cases[index];
                    // Keep always-run cases and calls into foreign code in sequence.
                    prepared.independent = key.is_ok() && cases[index].slots.iter()
                        .all(|(_, slot)| matches!(slot, Slot::Allocator | Slot::OwnedAllocator));
                    (prepared.key, prepared.cached) = (Some(key), cached);
                }
            }
            if inspect { continue; }
            for &index in selected {
                let case = &cases[index];
                let name = format!("{}::{}", case.member, case.name);
                if let Some(run) = &mut run {
                    let prepared = &mut run.cases[index];
                    prepared.name.clone_from(&name);
                    prepared.group = group;
                    if transient {
                        prepared.input = native_inputs[index].take();
                        continue;
                    }
                }
                let prefix = output.join(format!("case-{}", case.number));
                std::fs::create_dir(&prefix).map_err(|error| error.to_string())?;
                std::fs::write(prefix.join("name"), name).map_err(|error| error.to_string())?;
                std::fs::write(prefix.join("group"), group.to_string()).map_err(|error| error.to_string())?;
                if let Some(bytes) = &native_inputs[index] {
                    std::fs::write(prefix.join("input"), bytes).map_err(|error| error.to_string())?;
                }
            }
            catalogs.extend(group_catalog);
            continue;
        }
        let marker = section(&catalog)?;
        catalogs.extend(group_catalog);
        let dest = output.join(format!("{group}.wasm"));
        let mut session =
            proof_session::Session::publishing().map_err(|e| e.message.to_string())?;
        let (receipt, work) = super::wasm::build::build_image(
            &input,
            &dest,
            None,
            session.as_mut(),
            true,
            start,
            &snapshot,
            Some(checked),
            &|| Ok(()),
            &source,
            Some((root, &marker)),
        )?;
        let image_id = proof_digest::bytes(&std::fs::read(&dest).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
        images.push(format!(
            "{{\"sha256\":\"{image_id}\",\"index\":\"{}\",\"receipt\":{receipt},\"work\":{}}}",
            std::str::from_utf8(&marker[15..]).unwrap(),
            work.json()
        ));
    }
    if target == SuiteTarget::Native
        && (read_suite()? != snapshot
            || crate::compiler::compiler_session::optional_text(&direct_path)? != direct
            || match &ordinary { Some(ordinary) => !ordinary.unchanged(root, production_checkouts.map(|(_, packages)| packages))?, None => false })
    {
        return Err("test inputs changed during checking; test images were not published".into());
    }
    if let Some(run) = run && !run.selection.list && run.proofs.is_none() {
        run.assertions.bind(snapshot.source, names, starts);
    }
    let Some(graph) = graph else { return Ok(String::new()); };
    let sites = sites
        .into_iter()
        .map(|(n, site)| format!("\"{n}\":{site}"))
        .collect::<Vec<_>>()
        .join(",");
    let production = ordinary.map_or("null".to_owned(), |ordinary| ordinary.catalog);
    Ok(format!(
        "{{\"v\":1,\"production\":{production},\"graph\":\"{graph}\",\"schedule\":{schedule},\"cases\":[{}],\"modules\":[{}],\"sites\":{{{sites}}}}}",
        catalogs.join(","),
        images.join(",")
    ))
}

fn fixture_bytes(value: &str, slot: &str) -> Result<Vec<u8>, String> {
    if value.len() > MAX_FIXTURE_BYTES * 2 || !value.len().is_multiple_of(2)
        || !value.bytes().all(|byte| byte.is_ascii_hexdigit())
    {
        return Err(format!("{slot} requires bounded whole hex bytes"));
    }
    Ok(value.as_bytes().chunks_exact(2).map(|pair| {
        let pair = std::str::from_utf8(pair).unwrap();
        u8::from_str_radix(pair, 16).unwrap()
    }).collect())
}

fn native_case_inputs(
    cases: &[Case],
    mut run: Option<&mut NativeRun<'_>>,
) -> Result<Vec<Option<Vec<u8>>>, String> {
    let selected = run.as_ref().and_then(|run| run.selection.case);
    let filter = run.as_ref().and_then(|run| run.selection.filter)
        .filter(|pattern| !pattern.is_empty())
        .map(case_glob::CaseGlob::parse);
    let includes = |id: &str| {
        selected.is_none_or(|case| case == id)
            && filter.as_ref().is_none_or(|pattern| pattern.matches(id))
    };
    if let Some(id) = selected && !cases.iter().any(|case| case_id(case) == id) {
        return Err(format!("unknown selected case {id}"));
    }
    if let Some(run) = &mut run && run.selection.list {
        let mut listed: Vec<_> = cases.iter().map(|case| (case_id(case), case)).collect();
        listed.sort_by(|(left, _), (right, _)| left.cmp(right));
        for (id, case) in listed {
            if !includes(&id) { continue; }
            let slots = case.slots.iter().map(|(name, kind)| format!("{name}: {}", kind.label()))
                .collect::<Vec<_>>().join(", ");
            run.listing.push(format!("{id} {slots}"));
        }
        return Ok(vec![None; cases.len()]);
    }
    if run.as_ref().is_some_and(|run| run.proofs.is_some()) {
        return Ok(vec![None; cases.len()]);
    }
    let mut providers: BTreeMap<_, BTreeMap<_, _>> = BTreeMap::new();
    for &binding in run.iter().flat_map(|run| run.bindings) {
        let spec = match binding {
            NativeTestInput::Word(spec) | NativeTestInput::Bytes(spec)
            | NativeTestInput::Fixture(spec) | NativeTestInput::ReadDir(spec)
            | NativeTestInput::WriteDir(spec) | NativeTestInput::Clock(spec) => spec,
        };
        let (target, value) = spec.split_once('=').ok_or("expected CASE:SLOT=VALUE")?;
        let (case, slot) = target.rsplit_once(':').ok_or("expected CASE:SLOT=VALUE")?;
        if case.is_empty() || slot.is_empty() {
            return Err("expected CASE:SLOT=VALUE".into());
        }
        if providers.entry(case).or_default().insert(slot, (binding, value)).is_some() {
            return Err(format!("duplicate provider for {case}:{slot}"));
        }
    }
    let mut inputs = Vec::with_capacity(cases.len());
    for case in cases {
        if run.is_none() && case.slots.iter().any(|(_, kind)| {
            !kind.supplied()
        }) {
            inputs.push(None);
            continue;
        }
        let id = case_id(case);
        let mut provided = providers.remove(id.as_str()).unwrap_or_default();
        if !includes(&id) {
            inputs.push(None);
            if let Some(run) = &mut run { run.cases.push(RunCase::default()); }
            continue;
        }
        let mut input = vec![case.number as u8];
        let mut bytes = Vec::new();
        let mut directories = Vec::new();
        let mut clock = None;
        for (slot, kind) in &case.slots {
            if *kind == Slot::Clock && let Some((binding, value)) = provided.remove(slot.as_str()) {
                if !matches!(binding, NativeTestInput::Clock(_)) {
                    return Err(format!("wrong provider for {id}:{slot}"));
                }
                clock = Some(value.parse::<u64>().ok()
                    .filter(|ms| ms.to_string() == value && *ms <= i64::MAX as u64)
                    .ok_or_else(|| format!("{id}:{slot} starts at a canonical decimal number of milliseconds since the Unix epoch"))?);
            }
            if kind.supplied() {
                continue;
            }
            let key = format!("{id}:{slot}");
            let (binding, value) = provided.remove(slot.as_str())
                .ok_or_else(|| format!("missing provider for {key}"))?;
            match (kind, binding) {
                (Slot::Word, NativeTestInput::Word(_)) => {
                    let number = value.parse::<u64>().ok()
                        .filter(|number| number.to_string() == value)
                        .ok_or_else(|| format!("{key} requires a canonical decimal U64"))?;
                    input.extend(number.to_be_bytes());
                }
                (Slot::Input, NativeTestInput::Bytes(_)) => bytes = fixture_bytes(value, &key)?,
                (Slot::ReadDir | Slot::WriteDir, NativeTestInput::Fixture(_)) => {
                    let (name, contents) = value.split_once(':').ok_or_else(|| format!("invalid fixture for {key}"))?;
                    if !(1..=128).contains(&name.len())
                        || !name.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
                    {
                        return Err(format!("invalid fixture name for {key}"));
                    }
                    directories.push(TestDirectory::Fixture { name: name.into(), bytes: fixture_bytes(contents, &key)? });
                }
                (Slot::ReadDir, NativeTestInput::ReadDir(_)) | (Slot::WriteDir, NativeTestInput::WriteDir(_)) => {
                    let path = Path::new(value);
                    if !path.is_absolute() || path.components().any(|part| part == std::path::Component::ParentDir) {
                        return Err(format!("{key} requires a plain absolute directory path"));
                    }
                    directories.push(TestDirectory::Explicit { path: path.to_owned(), writes: *kind == Slot::WriteDir });
                }
                _ => return Err(format!("wrong provider for {key}")),
            }
        }
        if let Some((slot, _)) = provided.first_key_value() {
            return Err(format!("unexpected provider for {id}:{slot}"));
        }
        input.extend(bytes);
        inputs.push(Some(input));
        if let Some(run) = &mut run {
            run.cases.push(RunCase { directories, clock, enabled: true, ..RunCase::default() });
        }
    }
    if let Some((case, _)) = providers.first_key_value() {
        return Err(format!("provider names unknown case {case}"));
    }
    Ok(inputs)
}

fn case_id(case: &Case) -> String {
    format!("{}::{}", case.member, case.name)
}

#[cfg(witchy_native_host)]
fn build_native_image(
    input: &Path,
    output: Option<&Path>,
    group: usize,
    snapshot: &files::BuildInput,
    source: &str,
    checked: std::sync::Arc<CheckedSource>,
    slots: &[Slot],
    releases: Option<&[(String, String)]>,
    selected: Option<&mut SelectedProofs<'_>>,
    wanted: &dyn Fn(&super::instances::Plan) -> Result<bool, String>,
) -> Result<(), String> {
    // Each invocation starts with a case selector and may carry bound fixture data.
    // It has no ambient I/O. The runner bounds its time, as `cargo test` does.
    let mut manifest = String::from("[launch]\nversion = 1\n[input]\ncontrol = { stdin = true }\n");
    let dirs: Vec<_> = slots.iter().enumerate().filter_map(|(at, slot)| {
        slot.directory_right().map(|right| (at, right))
    }).collect();
    for (kind, section) in [(Slot::Clock, "clock"), (Slot::Rand, "rand")] {
        if let Some(at) = slots.iter().position(|slot| *slot == kind) {
            writeln!(manifest, "[{section}]\nobject{at} = true").unwrap();
        }
    }
    if !dirs.is_empty() {
        manifest.push_str("[flags]\n");
        for index in 0..dirs.len() {
            writeln!(manifest, "fixture-directory-{index} = {{ type = \"fd\" }}").unwrap();
        }
        manifest.push_str("[dirs]\n");
        for (index, (object, right)) in dirs.iter().enumerate() {
            writeln!(manifest, "object{object} = {{ root = {{ from = \"arg\", name = \"fixture-directory-{index}\" }}, rights = [\"{right}\"] }}").unwrap();
        }
    }
    super::native::build::build_test_image(
        input, output.map(|output| output.join(format!("suite-{group}"))).as_deref(),
        source, snapshot, checked, &manifest, releases, selected, wanted,
    )
}

#[cfg(not(witchy_native_host))]
fn build_native_image(
    _: &Path, _: Option<&Path>, _: usize, _: &files::BuildInput, _: &str,
    _: std::sync::Arc<CheckedSource>, _: &[Slot], _: Option<&[(String, String)]>,
    _: Option<&mut SelectedProofs<'_>>, _: &dyn Fn(&super::instances::Plan) -> Result<bool, String>,
) -> Result<(), String> {
    Err("native package tests need a supported native compiler host".into())
}

fn site_catalog(
    checked: &BTreeMap<(usize, usize), (u32, String, String)>,
    snapshot: &files::BuildInput,
    names: &[String],
    cases: &[Case],
) -> Result<BTreeMap<u64, String>, String> {
    let mut sites = BTreeMap::new();
    let mut occurrences = BTreeMap::new();
    let mut keys = BTreeSet::new();
    for (&(start, end), (module, function, label)) in checked {
        let Some(part) = snapshot.parts.get(*module as usize) else {
            continue;
        };
        let Some(before) = snapshot.source.get(part.start..start) else {
            continue;
        };
        let line = before.bytes().filter(|&b| b == b'\n').count() + 1;
        let col = before.rsplit('\n').next().unwrap().chars().count() + 1;
        let declaration = cases
            .iter()
            .find(|c| c.module == *module && c.entry == *function)
            .map_or(function.as_str(), |c| c.name.as_str());
        let member = &names[*module as usize];
        let prefix = format!("{member}::{declaration}");
        let text = snapshot
            .source
            .get(start..end)
            .ok_or("invalid assertion span")?;
        let key = if label.is_empty() {
            let mut frame = Vec::new();
            for t in crate::lexer::lex(text).map_err(|e| e.message.to_string())? {
                use crate::token::Kind;
                if matches!(
                    t.kind,
                    Kind::End | Kind::Indent | Kind::Dedent | Kind::Newline
                ) {
                    continue;
                }
                let word = &text.as_bytes()[t.span];
                frame.extend((word.len() as u32).to_be_bytes());
                frame.extend(word);
            }
            let digest = proof_digest::bytes(&frame).map_err(|e| e.to_string())?;
            let n = occurrences
                .entry((prefix.clone(), digest.clone()))
                .or_insert(0);
            let key = format!("{prefix}@{digest}.{n}");
            *n += 1;
            key
        } else {
            format!("{prefix}@{label}")
        };
        if !keys.insert(key.clone()) {
            return Err(format!("duplicate assertion site {key}"));
        }
        let ordinal = super::source_site::encode(start, end);
        let raw_start = part
            .raw
            .split_inclusive('\n')
            .take(line - 1)
            .map(str::len)
            .sum::<usize>()
            + before.rsplit('\n').next().unwrap().len();
        sites.insert(ordinal,format!("{{\"member\":{},\"line\":{line},\"column\":{col},\"start\":{raw_start},\"end\":{},\"key\":{}}}",quoted(member),raw_start+text.len(),quoted(&key)));
    }
    Ok(sites)
}

/// Compile one negative example in its ordinary consumer context. The supervisor owns
/// the temporary output and compares the primary diagnostic with the expected site.
pub fn check_test_consumer(input: &Path, owner: &Path, output: &Path) -> Result<(), String> {
    let root = owner.canonicalize().map_err(|e| e.to_string())?;
    let entry = source_identity(input)?;
    if !entry.starts_with(root.join("tests/reject")) {
        return Err("invalid rejection entry".into());
    }
    let start = Instant::now();
    let snapshot = files::BuildInput::read_under(&entry, Some(&root))?;
    if snapshot.parts.iter().any(|p| {
        p.identity != entry
            && p.local()
            && (p.identity == root.join("test.wy") || p.identity.starts_with(root.join("tests")))
    }) {
        return Err("a consumer rejection cannot import package test members".into());
    }
    let mut session = proof_session::Session::publishing().map_err(|e| e.message.to_string())?;
    super::wasm::build::build_image(
        &entry,
        output,
        None,
        session.as_mut(),
        true,
        start,
        &snapshot,
        None,
        &|| Ok(()),
        &snapshot.source,
        Some((&root, &[])),
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn rejection_members_cannot_be_collected_by_an_import() {
        let root = std::env::temp_dir().join(format!("witchy-reject-role-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let entry = root.join("test.wy");
        fs::create_dir_all(root.join("tests/reject")).unwrap();
        fs::write(&entry, "import \"tests/reject/example.wy\"\n").unwrap();
        fs::write(root.join("tests/reject/example.wy"), "import testing\ntest fn number() -> Result<(), Failure>:\n    return testing.ok(true)\n").unwrap();
        let result = build_package_tests(&entry, &root.join("images"), false, None);
        fs::remove_dir_all(root).unwrap();
        assert!(result.unwrap_err().contains("rejection fixture"));
    }

    /// A case that takes `&Allocator` is lent a heap the adapter's `main` holds as a parameter
    /// of its own (the test host grants it, fresh in each case's store); a fixture function
    /// that takes `Allocator` is given it to keep. Neither crosses the wire as an input.
    #[test]
    fn a_case_is_lent_a_heap_and_a_fixture_may_own_it() {
        use crate::compiler::logical_body::{Pointee, Ty};
        let lent = Ty::Borrow { mutable: false, pointee: Pointee::Allocator };
        assert!(Slot::transport(lent) == Some(Slot::Allocator));
        assert!(Slot::transport(Ty::Allocator) == Some(Slot::OwnedAllocator));
        assert!(Slot::transport(Ty::Borrow { mutable: true, pointee: Pointee::Allocator }).is_none());
        assert!(Slot::Allocator.object() && Slot::OwnedAllocator.object() && !Slot::Word.object());
        let case = |number: usize, slot: Slot, provider: Option<(u32, String)>| Case {
            declaration: format!("case{number}"),
            entry: format!("#test{number}"),
            span: 0..0,
            provider,
            always: false,
            fields: vec![Field { name: "allocator".into(), ty: "&Allocator".into(), argument: "&fixture.allocator".into(), mutable_local: None }],
            opening: None,
            number,
            module: 0,
            name: format!("case{number}"),
            member: "test.wy".into(),
            line: 1,
            slots: vec![("count".into(), Slot::Word), ("allocator".into(), slot)],
        };
        let cases = [case(0, Slot::Allocator, None), case(1, Slot::OwnedAllocator, Some((1, "owned".into())))];
        let borrowed = adapter(&cases, &[0], &[Slot::Allocator], None, Some(2)).source;
        assert!(borrowed.contains("fn main(control: Console<Read>, report: Console<Write>, object0: Allocator):"), "{borrowed}");
        assert!(borrowed.contains("invoke(word0, &object0), &report)"), "{borrowed}");
        let owned = adapter(&cases, &[1], &[Slot::OwnedAllocator], None, Some(2)).source;
        assert!(owned.contains("object0: Allocator):"), "{owned}");
        assert!(owned.contains("let mut fixture = factory1.owned(word0, object0)"), "{owned}");
        assert!(owned.contains("invoke(&fixture.allocator), &report)"), "{owned}");
        assert!(EXTERNAL.contains("`&Allocator`") && EXTERNAL.contains("`&Dir<Write>`") && EXTERNAL.contains("`U64`"));
    }
}
