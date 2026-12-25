//! Native lowering starts from selected logical instances after source admission.
use witchy_native_passes::{alias, carry, dispatch, edges, frames, guards, induction, loop_bounds, ranges, reads, regions, scalar};
mod effects;
mod demand;
mod byte_table;
mod code_cache;
mod emit;
pub(super) mod worker;
mod input;
mod output;
mod optimize;
mod overwrites;
mod thresholds;
mod word_loops;
mod late_counts;
mod tail_calls;
mod body;
mod frozen;
pub(super) mod build;
mod inline;
mod layout;

pub(super) fn frozen_layout(types: &crate::compiler::semantic_types::Types, element: crate::compiler::logical_body::Ty)
    -> Result<(usize, Vec<(usize, usize)>)> {
    let layout = layout::Layout::new(types);
    let mut cells = vec![];
    layout.frozen_cells(element, 0, &mut cells)?;
    Ok((layout.storage(element)?.size as usize, cells))
}
/// The arm of `ty` that is a null address, when the other is only that address.
pub(super) fn frozen_zero_arm(types: &crate::compiler::semantic_types::Types, ty: crate::compiler::logical_body::Ty) -> Option<u8> {
    layout::Layout::new(types).zero_arm(ty)
}
mod link;
#[cfg(witchy_native_aws_lc)]
#[path = "../../../runtime/native/crypto_flags.rs"]
mod crypto_flags;
#[cfg(target_os = "macos")]
pub(super) use link::configure_qualification;
#[cfg(witchy_native_aws_lc)]
#[path = "../../../runtime/native/tls_grant.rs"]
mod tls_grant;
#[path = "../../../runtime/native/stderr_grant.rs"]
mod stderr_grant;

pub(super) use link::{LinkSession, link};

use super::{
    Gate, analyze_gated, grant_document::LaunchPlan, instances, proof_measure, proof_session,
    scalar_vc::{INDEX_PROVED, SLICE_PROVED}, source_vc, traps, verify_build,
};
use crate::diagnostic::Diagnostic;
use cranelift_codegen::{
    ir::{AbiParam, Signature, types::I64},
    settings::{self, Configurable},
};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_module::{DataDescription, FuncId, Linkage, Module};
use cranelift_object::{ObjectBuilder, ObjectModule};
use std::{collections::BTreeSet, time::Instant};

/// The native runtime's brokered grants (directories, files, input, network, Exec, ...) exist on
/// macOS and Linux.
pub(super) const BROKERED: bool = cfg!(any(target_os = "macos", target_os = "linux"));

pub(super) const TARGET: &str = if cfg!(target_os = "macos") {
    "macos-arm64"
} else if cfg!(target_arch = "x86_64") {
    "linux-x86-64"
} else {
    "linux-arm64"
};

pub(super) fn matches_target(target: &str) -> bool {
    target == "native" || target == TARGET
}

type Result<T> = std::result::Result<T, Diagnostic>;

fn error(message: impl std::fmt::Display) -> Diagnostic {
    Diagnostic::new(
        "W0401",
        0..0,
        format!("{TARGET} native target: {message}"),
    )
}

#[derive(Default)]
pub(super) struct Times {
    pub read_ns: u128,
    parse_ns: u128,
    check_ns: u128,
    vc_ns: u128,
    pub proof_ns: u128,
    lean_invocations: usize,
    proof: proof_measure::Measurements,
    plan_ns: u128,
    lower_ns: u128,
    codegen_ns: u128,
    object_ns: u128,
    link_ns: u128,
    prelinked: bool,
    pub publish_ns: u128,
    functions: usize,
    reused_functions: usize,
    reused_bodies: usize,
    reused_object: bool,
    worker: u32,
}

impl Times {
    pub fn json(&self) -> String {
        format!(
            concat!(
                "{{\"read_ns\":{},\"parse_ns\":{},\"check_ns\":{},\"vc_ns\":{},",
                "\"proof_ns\":{},\"lean_invocations\":{},\"plan_ns\":{},\"lower_ns\":{},",
                "\"codegen_ns\":{},\"object_ns\":{},\"link_ns\":{},\"prelinked\":{},\"publish_ns\":{},\"functions\":{},\"reused_functions\":{},\"reused_bodies\":{},\"reused_object\":{},\"worker_pid\":{},\"proof_detail\":{}}}"
            ),
            self.read_ns,
            self.parse_ns,
            self.check_ns,
            self.vc_ns,
            self.proof_ns,
            self.lean_invocations,
            self.plan_ns,
            self.lower_ns,
            self.codegen_ns,
            self.object_ns,
            self.link_ns,
            self.prelinked,
            self.publish_ns,
            self.functions,
            self.reused_functions,
            self.reused_bodies,
            self.reused_object,
            self.worker,
            self.proof.json(),
        )
    }
}

/// A launch manifest selected for the build: its text and SHA-256.
pub(super) struct Manifest<'a> { pub text: &'a str, pub digest: &'a str,
    /// The image is a package test's, so a `Clock` it is granted is pinned and
    /// its waits take no time (runtime/native/clock_random.rs).
    ///
    /// It is asked whether the image is wanted once the plan has been checked and proved.
    pub test: Option<&'a dyn Fn(&instances::Plan) -> std::result::Result<bool, String>> }

/// Where a package test's clock starts unless the runner names another
/// instant: 2026-01-01T00:00:00Z.
const TEST_CLOCK_START_MS: u64 = 1_767_225_600_000;

/// A test image's plan: its clock grant pinned, and its leave to tell the runner how long the
/// case took (runtime/native/case_time.rs). No grant document gives either record.
fn test_plan(wire: &[u8]) -> Vec<u8> {
    let mut pinned = Vec::with_capacity(wire.len() + 48);
    for line in wire.split_inclusive(|&byte| byte == b'\n') {
        if line == b"clock\n" {
            pinned.extend(format!("test-clock\t{TEST_CLOCK_START_MS}\n").bytes());
        } else if line == b"end\n" {
            pinned.extend(b"test-time\nend\n");
        } else {
            pinned.extend(line);
        }
    }
    pinned
}

#[test]
fn a_test_plan_pins_its_clock_and_tells_its_time() {
    let wire = b"witchy-launch-plan\t1\t00\nenv\tclock\nclock\nrand\nend\n";
    assert_eq!(test_plan(wire),
        b"witchy-launch-plan\t1\t00\nenv\tclock\ntest-clock\t1767225600000\nrand\ntest-time\nend\n");
    assert_eq!(test_plan(b"rand\nend\n"), b"rand\ntest-time\nend\n");
}

pub(super) struct NativeObject {
    bytes: Vec<u8>,
    requires_aws_lc: bool,
    /// It calls C code of a package (`trusted extern fn`), linked from the package's `c/`.
    foreign: bool,
    /// Source modules whose reached bodies call package C. The linker selects only these
    /// packages' snapshotted C trees; declarations outside the call graph stay data.
    foreign_modules: BTreeSet<u32>,
}

fn compile(
    source: &str,
    modules: &[usize],
    mut session: Option<&mut proof_session::Session>,
    gate: Gate,
    manifest: Option<Manifest>,
    mut native: Option<&mut build::Session>,
) -> Result<(NativeObject, Times)> {
    let (checked, measured) = analyze(source, modules, session.as_deref_mut(), gate, native.as_deref_mut())?;
    let reused = native.as_ref().map_or(0, |state| state.bodies.reused());
    let (object, mut times) = compile_checked(source, checked, measured, session, manifest, None, native.map(|state| &mut state.code))?;
    times.reused_bodies = reused;
    Ok((object, times))
}

fn analyze(
    source: &str,
    modules: &[usize],
    session: Option<&mut proof_session::Session>,
    gate: Gate,
    native: Option<&mut build::Session>,
) -> Result<(std::sync::Arc<super::compiler_session::CheckedSource>, super::Measurements)> {
    let target = crate::parser::Target::native_host().expect("supported native backend");
    analyze_gated(source, session, Some(gate), || {
        // A checkpoint holds checked declarations and bodies. Bound the
        // source it may retain and release it on an oversized request.
        let cache = native.and_then(|state| {
            if source.len() > 512 * 1024 {
                state.bodies = Default::default();
                state.parsed = Default::default();
                None
            } else {
                Some((&mut state.bodies, &mut state.parsed))
            }
        });
        match cache {
            Some(_) => super::compiler_session::analyze_with_bodies(source, modules, target, cache),
            None => super::compiler_session::analyze_reached(source, modules, target),
        }
    })
}

fn compile_checked(
    source: &str,
    checked: std::sync::Arc<super::compiler_session::CheckedSource>,
    measured: super::Measurements,
    session: Option<&mut proof_session::Session>,
    manifest: Option<Manifest<'_>>,
    selected: Option<&mut super::proof::SelectedProofs<'_>>,
    cache: Option<&mut code_cache::Cache>,
) -> Result<(NativeObject, Times)> {
    compile_with(source, checked, measured, manifest, cache, |syntax, goals, left_out| {
        let proof = verify_build(syntax, source, goals, session, left_out, selected)?;
        Ok((proof.invocations, proof.measurements))
    })
}

fn compile_with(
    source: &str,
    checked: std::sync::Arc<super::compiler_session::CheckedSource>,
    measured: super::Measurements,
    manifest: Option<Manifest<'_>>,
    cache: Option<&mut code_cache::Cache>,
    verify: impl FnOnce(&crate::ast::Program, super::proof_body::Prepared, &str) -> Result<(usize, proof_measure::Measurements)>,
) -> Result<(NativeObject, Times)> {
    super::later::sweep();
    // The manifest is checked against this exact checked `main`, before any proof work.
    let test = manifest.as_ref().and_then(|manifest| manifest.test);
    let launch = match manifest {
        None => None,
        Some(manifest) => Some({
            let mut plan = super::launch_plan_checked(&checked.syntax, manifest.text, manifest.digest)
                .map_err(|errors| error(format_args!("the launch manifest does not fit main: {}", errors.join("; "))))?;
            // Linux ARM64 grants, in a launch plan, only what its native runtime has at all
            // (docs/native-trusted-executables.md, "Linux: the work list").
            if !cfg!(target_os = "macos") {
                for line in String::from_utf8_lossy(&plan.wire).lines().skip(1) {
                    let tag = line.split('\t').next().unwrap_or("");
                    // What Linux implements, by name (review of round 5: a list of refusals
                    // would admit any record added later). Secrets need the AWS-LC FIPS module,
                    // linked only into a compiler built with it (WITCHY_NATIVE_AWS_LC_ROOT).
                    let secrets = cfg!(witchy_native_aws_lc) && matches!(tag, "secret" | "private-seed" | "private-tls-key" | "private-tls-key-id" | "store" | "object");
                    if !secrets && !matches!(tag, "flag" | "output" | "stderr" | "allocator" | "clock" | "rand" | "env" | "args" | "cli-args" | "grant" | "net" | "net-arg"
                        | "listen" | "listen-loopback-arg" | "listen-loopback-ready-arg" | "dir" | "locked-dir" | "locked-public-dir" | "read-alias" | "locked-link" | "locked-owner-file" | "file" | "input" | "exec" | "write-file" | "write-file-sync" | "limit" | "limit-arg" | "identity" | "local-service" | "sandbox" | "seatbelt" | "end") {
                        return Err(error(format_args!("a launch plan's `{tag}` grant is not implemented for {TARGET} (native secrets need a compiler built with the AWS-LC FIPS module)")));
                    }
                }
            }
            if manifest.test.is_some() { plan.wire = test_plan(&plan.wire); }
            plan
        }),
    };
    let phase = Instant::now();
    let goals = source_vc::prepare_with_sites(&checked.logical)?;
    let mut times = Times {
        parse_ns: measured.parse_ns,
        check_ns: measured.primary_typed_check_ns,
        vc_ns: phase.elapsed().as_nanos(),
        ..Times::default()
    };
    let catalog = super::proof_reach::Catalog::of(source, &checked.syntax, &checked.logical.functions, &checked.logical.effects);
    let (syntax, mut logical) = checked.into_parts();
    let secrets = std::mem::take(&mut logical.secret_slots);
    // Instance planning consumes the source call edges. Use them only to schedule
    // likely leaves first. The finished CLIF determines eligibility.
    let mut source_leaves: Vec<_> = logical.functions.iter().map(|f| f.calls.is_empty()).collect();
    let phase = Instant::now();
    let plan = instances::prepare(logical)?;
    source_leaves.resize(plan.definitions.len(), false);
    if plan.test_streams && test.is_none() {
        return Err(error("only a package test can create or control a scripted stream"));
    }
    if plan.test_directories && test.is_none() {
        return Err(error("only a package test can create or control a virtual directory"));
    }
    if plan.sets_clock && test.is_none() { return Err(error(super::host::TEST_CLOCK_ONLY)); }
    let grants = entry_grants(&plan)?;
    if grants & stderr_grant::GRANT != 0 && launch.is_none() {
        return Err(error("Stderr requires an embedded launch manifest"));
    }
    if grants & (1 << 20) != 0 && launch.is_none() {
        return Err(error("a native LocalService requires an embedded launch manifest"));
    }
    times.plan_ns = phase.elapsed().as_nanos();

    let phase = Instant::now();
    // What the object can run, and the program's own files, are proved (proof_reach.rs).
    let unreached = catalog.unreached_by_plan(&plan);
    let (goals, left_out) = unreached.select(goals);
    let proved_sites = goals.proved_sites.clone();
    let proved = goals.proved_arithmetic.clone();
    (times.lean_invocations, times.proof) = verify(&syntax, goals, &left_out)?;
    super::later::free(syntax);
    times.proof_ns = phase.elapsed().as_nanos();
    let phase = Instant::now();
    traps::check_pure(&plan)?;
    if let Some(promises) = traps::Promises::prepare(&plan) {
        promises.check(&proved, &proved_sites)?;
    }
    times.plan_ns += phase.elapsed().as_nanos();
    if let Some(wanted) = test && !wanted(&plan).map_err(error)? {
        return Ok((NativeObject { bytes: Vec::new(), requires_aws_lc: false, foreign: false, foreign_modules: BTreeSet::new() }, times));
    }
    let object = object(plan, grants, &secrets, launch.as_ref(), &proved, &proved_sites, &source_leaves, &mut times, cache)?;
    Ok((object, times))
}

// Baseline shared by task adapters and ordinary calls. A private signature
// plan may opt into a wider return when the target and all callers agree.
pub(super) const DIRECT_RESULT_WORDS: u32 = 2;

/// Checked mode (`WITCHY_NATIVE_CHECKED=1` when compiling): the executable keeps every test a
/// proof lets the default one leave out, so the two can be run against each other
/// (scripts/native-checked.py). Arithmetic, array indexes and slice ranges are tested as in an
/// unproved function (an element read that a proved length left untested too,
/// body/expression.rs), and direct array operations are checked against runtime state. A
/// change that removes another proved test adds it here.
pub(super) fn checked() -> bool {
    std::env::var_os("WITCHY_NATIVE_CHECKED").is_some()
}

struct Function {
    passing: inline::loan_reads::Passing,
    word_user: bool,
    arithmetic: Option<body::unroll::Arithmetic>,
    widen: Option<body::scan::fold::Widen>,
    stream: Option<body::scan::stream::Summary>,
    byte_op: Option<Box<body::scan::maps::Recipe>>,
    index: Option<Box<body::scan::index::Index>>,
    byte_table: Option<Box<byte_table::Table>>,
    guard_summary: Option<body::unswitch::GuardSummary>,
    captured_predicate: Option<(cranelift_codegen::ir::condcodes::IntCC, u32)>,
    byte_choice: Option<u8>,
    boolean_table: Option<u8>,
    predicate: Option<cranelift_codegen::ir::condcodes::IntCC>,
    inputs: Vec<demand::Input>,
    allocator_marker: bool,
    input: input::Input,
    id: FuncId,
    signature: Signature,
    output_lanes: u32,
    result_fields: Option<u64>,
    arm_result: bool,
    vector_pair_result: bool,
    bundle_args: bool,
    bundle_result: bool,
    wide_result: bool,
    temporaries: bool,
    result: super::logical_body::Ty,
    shifts: bool,
    divisors: bool,
    proved_arithmetic: bool,
    proved_array_bounds: bool,
    proved_sites: BTreeSet<super::scalar_vc::CheckSite>,
    proved_slice_bounds: bool,
}

impl Function {
    fn small_tagged_slot(&self) -> bool {
        self.indirect_result() && self.output_lanes <= 4
            && matches!(self.result, super::logical_body::Ty::Sum(_))
    }

    fn indirect_result(&self) -> bool {
        self.output_lanes > DIRECT_RESULT_WORDS
            && !self.vector_pair_result
            && !self.bundle_result
            && !self.wide_result
            && self.result_fields.is_none()
    }
}

#[cfg(witchy_native_aws_lc)]
const SIGNER_OR_SECRET_GRANT: u64 = 32768;
#[cfg(witchy_native_aws_lc)]
const SECRET_STORE_GRANT: u64 = 65536;
const RAND_GRANT: u64 = 32;

fn host_grant(host: super::host::Host) -> Option<u64> {
    use super::host::{Host, Right};

    if !BROKERED {
        return None;
    }
    // Native secrets need the AWS-LC FIPS module, linked only into a compiler built with it
    // (the arms below are compiled only then).
    Some(match host {
        Host::Net => 4,
        Host::Listener => 512,
        Host::LocalService => 1 << 20,
        Host::Stderr => stderr_grant::GRANT,
        Host::Dir(Right::Read) => 1024,
        Host::Dir(Right::Write) => 4096,
        Host::Dir(Right::All) => 8192,
        Host::Clock => 16,
        Host::Rand => RAND_GRANT,
        Host::Args => 64,
        Host::Env => 128,
        Host::Grants => 16384,
        #[cfg(witchy_native_aws_lc)]
        Host::Signer | Host::Mldsa87Signer | Host::Secret(Right::Read | Right::Write | Right::All) => SIGNER_OR_SECRET_GRANT,
        #[cfg(witchy_native_aws_lc)]
        Host::TlsSigner => tls_grant::TLS_SIGNER,
        #[cfg(witchy_native_aws_lc)]
        Host::SecretStore => SECRET_STORE_GRANT,
        Host::Exec => 262144,
        Host::File(Right::Read) => 256,
        Host::File(Right::Write) => 2048,
        _ => return None,
    })
}

fn entry_grants(plan: &instances::Plan) -> Result<u64> {
    use super::logical_body::{Stmt, Value};

    let entry = &plan.instances[plan.main as usize].function;
    let mut grants = 0;
    // The front end emits synthetic grant bindings first. A grantable
    // record may expand into one policy handle plus local field lookups.
    for statement in entry.body.iter() {
        let Stmt::Set(_, value) = statement else {
            break;
        };
        grants |= match value.kind {
            Value::EntryConsole => 1,
            Value::EntryInput if BROKERED => 8,
            Value::EntryInput => return Err(error("Console<Read> has no native launch grant")),
            Value::EntryAllocator => 2,
            Value::EntryHost(host, _) => host_grant(host)
                .ok_or_else(|| error(format_args!("{} has no native launch grant", host.name())))?,
            _ => break,
        };
    }
    Ok(grants)
}

/// Tags used by the native slot table and secret runtime.
fn secret_slot_tag(kind: super::host::SlotKind) -> u8 {
    use super::host::SlotKind;
    match kind {
        SlotKind::Reveal => 0,
        SlotKind::Seal => 1,
        SlotKind::Signer => 2,
        SlotKind::TlsSigner => 3,
        SlotKind::Mldsa87Signer => 4,
    }
}

// Keep report identities aligned with local symbols even for named profiles.
fn private_symbol(index: usize, name: &str) -> String {
    if std::env::var_os("WITCHY_NATIVE_NAMES").is_none() {
        return format!("witchy_function_{index}");
    }
    let label: String = name.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
    format!("witchy_function_{index}_{label}")
}

// Summarize maps once, before their stream producers. A helper may
// consume a relation established only by the private CLIF inliner.
fn summarize_consumers(
    optimizer: &optimize::Pipeline,
    plan: &crate::compiler::instances::Plan,
    functions: &mut [Function],
    deferred_filters: &mut Vec<(usize, body::scan::stream::PendingFilter)>,
) {
    if optimizer.mapcall_budget != 0 {
        body::scan::maps::summarize(plan, functions, optimizer.mapcall_budget, optimizer.conditions);
    }
    if optimizer.stream {
        // Producer closures can compose the completed byte helper summaries.
        for (i, instance) in plan.instances.iter().enumerate() {
            let mut pending = None;
            let defer = optimizer.conditions && optimizer.stream_conditions && deferred_filters.len() < 128;
            functions[i].stream = body::scan::stream::summary(
                &instance.function, plan, functions, optimizer.mapcall_budget != 0,
                defer.then_some(&mut pending),
            );
            if let Some(filter) = pending {
                deferred_filters.push((i, filter));
            }
        }
    }
}

fn object(
    plan: instances::Plan,
    grants: u64,
    secrets: &[(String, super::host::SlotKind)],
    launch: Option<&LaunchPlan>,
    proved: &BTreeSet<u32>,
    proved_sites: &super::scalar_vc::SiteMap,
    source_leaves: &[bool],
    times: &mut Times,
    cache: Option<&mut code_cache::Cache>,
) -> Result<NativeObject> {
    let mut requires_aws_lc = !secrets.is_empty() || launch.is_some_and(|plan| plan.requires_aws_lc);
    let mut foreign = false;
    let mut foreign_modules = BTreeSet::new();
    #[cfg(witchy_native_aws_lc)]
    {
        let provider_grants = SIGNER_OR_SECRET_GRANT | SECRET_STORE_GRANT | tls_grant::TLS_SIGNER | RAND_GRANT;
        requires_aws_lc |= grants & provider_grants != 0;
    }
    let phase = Instant::now();
    let mut flags = settings::builder();
    flags.set("is_pic", "true").map_err(error)?;
    // Cranelift's default is no mid-end at all: constants unfolded, loads repeated.
    flags.set("opt_level", "speed").map_err(error)?;
    flags.set("enable_probestack", "true").map_err(error)?;
    flags.set("probestack_strategy", "inline").map_err(error)?;
    // The default 4 KiB probe interval also works with larger host pages.
    let isa = cranelift_codegen::isa::lookup(target_lexicon::Triple::host())
        .map_err(error)?
        .finish(settings::Flags::new(flags))
        .map_err(error)?;
    let builder = ObjectBuilder::new(isa.clone(), "witchy", cranelift_module::default_libcall_names())
        .map_err(error)?;
    let mut module = ObjectModule::new(builder);
    let grant = module
        .declare_data("witchy_entry_grants", Linkage::Export, false, false)
        .map_err(error)?;
    let mut data = DataDescription::new();
    data.set_align(8);
    data.define(Box::new(grants.to_le_bytes()));
    module.define_data(grant, &data).map_err(error)?;

    {
        // The checked launch plan, read-only and NUL-terminated; a lone NUL is a development
        // build, whose launch reads the raw grant flags instead.
        let plan = module
            .declare_data("witchy_launch_plan", Linkage::Export, false, false)
            .map_err(error)?;
        let mut bytes = launch.map(|plan| plan.wire.clone()).unwrap_or_default();
        if bytes.contains(&0) {
            return Err(error("a launch plan holds no NUL byte"));
        }
        bytes.push(0);
        let mut data = DataDescription::new();
        data.define(bytes.into_boxed_slice());
        module.define_data(plan, &data).map_err(error)?;
    }
    {
        let slots = module
            .declare_data("witchy_secret_slots", Linkage::Export, false, false)
            .map_err(error)?;
        // Zero terminates the table; each other tag is the checked kind plus one,
        // followed by the NUL-terminated parameter name.
        let mut bytes = Vec::new();
        for (name, kind) in secrets {
            bytes.push(secret_slot_tag(*kind) + 1);
            bytes.extend_from_slice(name.as_bytes());
            bytes.push(0);
        }
        bytes.push(0);
        let mut data = DataDescription::new();
        data.define(bytes.into_boxed_slice());
        module.define_data(slots, &data).map_err(error)?;
    }

    let mut optimizer = optimize::Pipeline::new(&plan)?;
    let local_input = optimizer.local_streams && !plan.shared_streams.input;
    let local_output = optimizer.local_streams && !plan.shared_streams.output;
    let mut candidates = inline::Candidates::default();
    candidates.vector_wrappers = optimizer.vector_wrappers;
    let input = if !local_input {
        input::Input::Shared
    } else if plan.byte_input_only && optimizer.buffer_input && candidates.enabled() && grants & 8 != 0 {
        input::reader(&mut module, &mut candidates)?
    } else {
        input::Input::Local
    };
    optimizer.report_streams(plan.main as usize, grants, input, local_output)?;
    let mut print = module.make_signature();
    print.params.resize(4, AbiParam::new(I64));
    let print = module
        .declare_function(if local_output { "witchy_print_local" } else { "witchy_print" }, Linkage::Import, &print)
        .map_err(error)?;
    let layout = layout::Layout::new(&plan.types);
    let checked_mode = checked();
    let check_allocations = checked_mode || std::env::var_os("WITCHY_NATIVE_OBSERVED").is_some();
    let allocator_marker = grants & 2 != 0 && !checked_mode
        && !std::env::var_os("WITCHY_NATIVE_ARGUMENTS").is_some_and(|s| s == "off");
    let mut demanded = optimizer.demand(&plan, allocator_marker, &layout, candidates.selective())?;
    let range_mode = std::env::var("WITCHY_NATIVE_RANGES").unwrap_or_default();
    let infer_ranges = !checked_mode && range_mode != "off";
    let table_inputs = if infer_ranges && range_mode != "no-guards" && optimizer.shared_tables > 0 {
        body::contents::shared::incoming(&plan, &layout, &mut demanded, optimizer.shared_tables, optimizer.linked_tables)
    } else {
        Default::default()
    };
    if optimizer.record_addresses {
        demand::by_address(&plan, &layout, &mut demanded)?;
    }
    let mut indexes = body::scan::index::plan(&plan, &demanded, &layout, optimizer.index_budget, optimizer.byte_path_budget, optimizer.prefix_keys);
    let mut functions = plan
        .instances
        .iter()
        .enumerate()
        .map(|(i, instance)| {
            let function = &instance.function;
            let index = indexes.remove(&i);
            let mut signature = module.make_signature();
            let mut inputs = 0;
            for ty in &function.params {
                inputs += layout.lanes(*ty)?;
            }
            let output_lanes = layout.lanes(function.result)?;
            let result_fields = demanded.results[i];
            let carriers = result_fields.map_or(output_lanes, u64::count_ones);
            if inputs > body::MAX_FRAME_BYTES / body::LANE_BYTES {
                return Err(error(
                    "function arguments exceed the 64 KiB native frame limit",
                ));
            }
            let pair = layout.vector_pair(function.result)?;
            let vector_pair_result = pair.is_some();
            // Only ordinary private numeric interfaces. Task adapters and
            // foreign programs retain their word-by-word payload layout.
            let bundle_args = optimizer.array_abi
                && i != plan.main as usize
                && demanded.adapters.as_ref().is_some_and(|a| !a.contains(&i))
                && body::lanes::interface(&layout, function);
            let bundle_return = if bundle_args && result_fields.is_none() {
                body::lanes::carrier(&layout, function.result).filter(|&(_, n)| n <= 4)
            } else {
                None
            };
            let bundle_result = bundle_return.is_some();
            let wide_result = optimizer.wide_returns
                && demanded.register_result(&plan, i, output_lanes);
            debug_assert!(!wide_result || (!bundle_result && !vector_pair_result));
            let (name, linkage) = if i == plan.main as usize {
                // The runtime provides one mask of checked launch grants.
                signature.params.push(AbiParam::new(I64));
                signature.returns.push(AbiParam::new(I64));
                ("witchy_entry_status".into(), Linkage::Export)
            } else {
                if carriers > DIRECT_RESULT_WORDS && !vector_pair_result && !bundle_result && !wide_result {
                    signature.params.push(AbiParam::new(I64));
                }
                for (index, ty) in function.params.iter().enumerate() {
                    // A full field mask is the same demand as All. Preserve
                    // partial masks, but pass complete numeric records in
                    // the same carriers as other full arguments.
                    if bundle_args
                        && let demand::Input::Fields(mask) = demanded.inputs[i][index]
                        && let Some((_, n)) = body::lanes::carrier(&layout, *ty)
                        && mask == (1 << n) - 1
                    {
                        demanded.inputs[i][index] = demand::Input::All;
                    }
                    match demanded.inputs[i][index] {
                        demand::Input::Omit | demand::Input::Constant(_) => continue,
                        demand::Input::Fields(bits) => {
                            signature.params.extend(demand::fields(bits).map(|_| AbiParam::new(I64)));
                            continue;
                        }
                        demand::Input::Address => {
                            signature.params.push(AbiParam::new(I64));
                            continue;
                        }
                        demand::Input::All => {}
                    }
                    if bundle_args && let Some((carrier, n)) = body::lanes::carrier(&layout, *ty) {
                        signature.params.extend((0..n / 2).map(|_| AbiParam::new(carrier)));
                    } else if let Some(carrier) = layout.vector_pair(*ty)? {
                        signature.params.push(AbiParam::new(carrier));
                    } else {
                        signature.params.extend((0..layout.lanes(*ty)?).map(|_| AbiParam::new(I64)));
                    }
                }
                if let Some(index) = &index {
                    if index.uses_index() { signature.params.push(AbiParam::new(I64)); }
                    if index.takes_path_mask() { signature.params.push(AbiParam::new(I64)); }
                }
                (private_symbol(i, &function.name), Linkage::Local)
            };
            if i != plan.main as usize {
                if let Some((carrier, n)) = bundle_return {
                    signature.returns.resize((n / 2) as usize, AbiParam::new(carrier));
                } else if let Some(carrier) = pair {
                    signature.returns.push(AbiParam::new(carrier));
                } else if wide_result || carriers <= DIRECT_RESULT_WORDS {
                    signature.returns.resize(carriers as usize, AbiParam::new(I64));
                }
            }
            let id = module
                .declare_function(&name, linkage, &signature)
                .map_err(error)?;
            Ok(Function {
                passing: inline::loan_reads::Passing::Pending,
                word_user: false,
                index,
                arithmetic: if function.result == super::logical_body::Ty::U64 && function.params.len() <= 4 {
                    optimizer.summarize_arithmetic(&plan, i)?
                } else {
                    None
                },
                widen: if function.params.len() == 1 && function.result == super::logical_body::Ty::U64 {
                    optimizer.summarize_widen(&plan, i)?
                } else {
                    None
                },
                stream: None,
                byte_op: None,
                byte_table: None,
                guard_summary: None,
                captured_predicate: if optimizer.rangescan && optimizer.predicates { body::scan::captured(function) } else { None },
                byte_choice: None,
                boolean_table: None,
                predicate: if optimizer.predicates { body::scan::predicate(function) } else { None },
                allocator_marker,
                input,
                inputs: std::mem::take(&mut demanded.inputs[i]),
                id,
                signature,
                output_lanes,
                result_fields,
                vector_pair_result,
                arm_result: demanded.arm_results.get(i) == Some(&true),
                bundle_args,
                bundle_result,
                wide_result,
                temporaries: optimizer.temporaries,
                result: function.result,
                shifts: optimizer.shifts,
                divisors: optimizer.divisors && proved_sites.get(&instance.definition.0).is_some_and(|sites| {
                    use super::scalar_vc::CheckSite;
                    sites.iter().any(|s| matches!(s, CheckSite::Quotient(_) | CheckSite::Remainder(_)))
                }),
                proved_arithmetic: !checked_mode && proved.contains(&instance.definition.0),
                proved_array_bounds: !checked_mode && proved.contains(&(instance.definition.0 | INDEX_PROVED)),
                proved_sites: if checked_mode { BTreeSet::new() } else { proved_sites.get(&instance.definition.0).cloned().unwrap_or_default() },
                proved_slice_bounds: !checked_mode && proved.contains(&(instance.definition.0 | SLICE_PROVED)),
            })
        })
        .collect::<Result<Vec<_>>>()?;
    if optimizer.guard_budget_calls != 0 {
        body::unswitch::summarize(&plan, &mut functions, optimizer.guard_budget_calls);
    }
    // Predicate summaries feed byte maps, which in turn feed stream producers.
    if optimizer.conditions {
        optimizer.summarize_conditions(&plan, &mut functions)?;
    }
    times.lower_ns = phase.elapsed().as_nanos();

    let mut builder = FunctionBuilderContext::new();
    let mut literals = std::collections::BTreeMap::new();
    let mut frozen = frozen::Data::default();
    let mut context = module.make_context();
    let alias_enabled = alias::enabled();
    let alias_report = std::env::var_os("WITCHY_NATIVE_ALIAS_REPORT").is_some();
    let dump_clif = std::env::var("WITCHY_NATIVE_CLIF").ok();
    optimizer.guard_checks &= infer_ranges;
    let mut tables = ranges::Tables::default();
    if infer_ranges && range_mode != "no-guards" { tables.remaining = optimizer.lookup_budget; }
    let (first, rest): (Vec<_>, Vec<_>) = plan.instances
        .iter()
        .enumerate()
        .partition(|(_, instance)| source_leaves[instance.definition.0 as usize]);
    // A shared predicate or its dependencies may have been discovered
    // before a later caller. Schedule just that slice after source leaves.
    let mut rest = rest;
    let mut predicates = Vec::new();
    if optimizer.conditions {
        rest.retain(|&(i, instance)| {
            if optimizer.pending_condition(&instance.function, &functions[i]) {
                predicates.push(i);
                false
            } else {
                true
            }
        });
    }
    predicates.reverse();
    if !predicates.is_empty() && candidates.enabled()
        && let Some(order) = optimizer.helper_order(&plan, source_leaves, &predicates)?
    {
        if order.len() > predicates.len() {
            let promoted: BTreeSet<_> = order.iter().copied().collect();
            rest.retain(|(i, _)| !promoted.contains(i));
        }
        predicates = order;
    }
    if optimizer.schedule_writers() {
        let promoted = optimizer.early_writers(&plan, source_leaves, rest.iter().map(|r| r.0), &mut predicates)?;
        rest.retain(|(i, _)| !promoted.contains(i));
    }
    let summary_producers = predicates.len();
    if optimizer.partial_budget != 0 && demanded.reuse_stack && candidates.enabled() {
        let guards = demanded.guard_order(&plan, source_leaves, &functions);
        if !guards.is_empty() {
            rest.retain(|&(i, _)| {
                if guards.contains(&i) {
                    predicates.push(i);
                    false
                } else {
                    true
                }
            });
        }
    }
    let wrappers = demanded.tag_order(&plan, source_leaves, &functions);
    if !wrappers.is_empty() {
        rest.retain(|&(i, _)| {
            if wrappers.contains(&i) {
                predicates.push(i);
                false
            } else {
                true
            }
        });
    }
    drop(wrappers);
    if demanded.reuse_stack && !demanded.word_sites.is_empty() {
        inline::loan_reads::order(&mut rest, &demanded.word_sites, &functions);
    }
    // Early guard and result wrappers have a scheduling preference, but
    // they can themselves call a shared reader. Keep their preference
    // among peers without putting them ahead of their dependencies.
    if !demanded.ordinary_calls.is_empty() {
        rest.extend(predicates.drain(summary_producers..).rev().map(|i| (i, &plan.instances[i])));
        optimizer.order_callees(plan.main as usize, plan.instances.len(), &mut rest, demanded.ordinary_calls)?;
    }
    let mut deferred_filters = Vec::new();
    let ready = first.len() + predicates.len();
    // Source leaves cannot call a map helper. The early dependency
    // group supplies predicates for ordinary callers. Keep the original
    // schedule when that consumer path is disabled.
    let summaries_at = if optimizer.late_maps && optimizer.conditions && optimizer.mapcall_budget != 0
        && !rest.is_empty() { ready } else { 0 };
    let phase = Instant::now();
    let mut pipeline = emit::Pipeline::new(isa, plan.instances.len(), cache);
    let mut resumptions = std::collections::BTreeMap::new();
    times.codegen_ns += phase.elapsed().as_nanos();
    let early = predicates.into_iter().map(|i| (i, &plan.instances[i]));
    for (position, (i, instance)) in first.into_iter().chain(early).chain(rest.into_iter().rev()).enumerate() {
        let phase = Instant::now();
        if position == summaries_at {
            summarize_consumers(&optimizer, &plan, &mut functions, &mut deferred_filters);
        }
        if position == ready {
            for (index, pending) in deferred_filters.drain(..) {
                optimizer.resolve_filter(index, pending, &plan.instances[index].function, &mut functions)?;
            }
        }
        let function = &functions[i];
        context.func.signature = function.signature.clone();
        let builder = FunctionBuilder::new(&mut context.func, &mut builder);
        let normalized = if optimizer.arrays != 0 {
            body::lanes::normalize(
                &instance.function,
                &plan,
                &layout,
                candidates.selective() && optimizer.array_inline,
                &mut optimizer.arrays,
            )
        } else {
            None
        };
        let mut extra = 0;
        let source = if let Some((derived, stats)) = &normalized {
            optimizer.array_report(i, stats)?;
            extra = stats.charge;
            derived
        } else {
            &instance.function
        };
        let contents = if infer_ranges && range_mode != "no-guards"
            && !(function.proved_array_bounds && function.proved_slice_bounds)
        {
            optimizer.contents(i, source, &plan, &layout, table_inputs.get(&i).map_or(&[], Vec::as_slice))?
        } else {
            Default::default()
        };
        let mut choices = optimizer.aggregates(i, source, &layout, !function.indirect_result())?;
        choices.extra = extra;
        choices.bundles |= normalized.is_some();
        let mut pairs = optimizer.pairs(source.checked_nodes);
        let mut loops = optimizer.loops(demanded.short_slices.get(i).copied().unwrap_or_default());
        let price_guards = optimizer.partial_budget != 0 && demanded.reuse_stack
            && !function.indirect_result() && !instance.function.suspends && i != plan.main as usize;
        let mut lowered = body::lower(
            builder,
            &mut module,
            &mut literals,
            &mut frozen,
            &mut tables,
            &functions,
            print,
            &layout,
            source,
            &plan,
            function,
            i == plan.main as usize,
            check_allocations,
            price_guards,
            price_guards && optimizer.resume,
            optimizer.field_cycle_budget != 0 && !source.suspends,
            optimizer.state_words_budget != 0 && !source.suspends,
            &choices,
            &contents,
            demanded.bounds.get(&i).map(Vec::as_slice).unwrap_or_default(),
            &mut pairs,
            &mut loops,
        )?;
        optimizer.field_loads(i, lowered.accessible_cells)?;
        optimizer.payloads(i, &mut context.func, Some(&lowered.takes))?;
        optimizer.finish_divisions(i, lowered.divisions)?;
        optimizer.charge_pairs(&pairs);
        let lane_count = loops.lane_counts != 0;
        let short_scan = loops.scan_short != 0;
        let stream = loops.streams != 0;
        let takes = loops.takes;
        optimizer.finish_loops(i, loops)?;
        requires_aws_lc |= lowered.requires_aws_lc;
        foreign |= lowered.foreign;
        if lowered.foreign { foreign_modules.insert(instance.function.module); }
        let frame = lowered.frame_bytes;
        let folded = candidates.selective()
            && !function.indirect_result()
            && demanded.reuse_stack
            && optimizer.tail_calls(function.id, &mut context.func, &lowered.argument_slots, i)?;
        optimizer.repeated(&plan, &functions, &mut context.func, &lowered.roots, i)?;
        let early = candidates.enabled() && i != plan.main as usize
            && optimizer.early_fields(&context.func, &lowered.roots);
        if early {
            let flow = optimizer.flow(&context.func, None);
            optimizer.regions(function.id, &mut context.func, Some(&flow), &lowered.roots, i, "pre-inline")?;
        }
        let revisit = optimizer.needs_condition_revisit(&instance.function, function, &context.func);
        let mut calls = optimizer.prepare_calls(&candidates, &mut context.func);
        calls.stream = stream;
        calls.takes = takes;
        calls.moved_input = choices.moved_input;
        // A tag-only return can strand a private copy of the consumed
        // record even when the function contained no inlinable calls.
        calls.projected = function.result_fields == Some(1) && matches!(function.result, super::logical_body::Ty::Sum(_));
        calls.word_user = function.word_user;
        if i != plan.main as usize {
            let before = optimizer.special_leaf_budget;
            // Static dispatch needs literal forwarding. A tagged slot
            // needs a private frame and the post-inline join analysis.
            let mut disabled = 0;
            let admit = if function.indirect_result() {
                function.small_tagged_slot() && optimizer.tag_calls
                    && demanded.reuse_stack && !instance.function.suspends
            } else {
                optimizer.literals || context.func.global_values.is_empty()
            };
            let large_leaf = if admit {
                &mut optimizer.special_leaf_budget
            } else {
                &mut disabled
            };
            let hints = inline::Hints {
                lane_count,
                forwards_lanes: !function.indirect_result() && candidates.selective()
                    && inline::small_after_forwarding(&context.func, &mut optimizer.lane_leaf_budget),
                verified: instance.function.nopanic.is_some() && function.proved_arithmetic
                    && function.proved_array_bounds && function.proved_slice_bounds,
                word_pairs: pairs.word_pairs,
            };
            candidates.consider(function.id, &context.func, frame, function.indirect_result(), hints, large_leaf);
            if calls.special.measure && before != optimizer.special_leaf_budget {
                let kind = if function.indirect_result() { "wrapper" } else { "leaf" };
                calls.special.decisions = format!("{kind}-reserve={}", before - optimizer.special_leaf_budget);
            }
        }
        times.lower_ns += phase.elapsed().as_nanos();

        let phase = Instant::now();
        let before_inline = context.func.dfg.num_insts();
        let mut control = optimizer.inline(&candidates, &mut context, frame, function.id, &mut calls, i)?;
        if calls.fields_forwarded && optimizer.promoted_leaf_budget != 0 && demanded.reuse_stack
            && i != plan.main as usize && function.indirect_result() && !instance.function.suspends
        {
            // The private result slot can disappear in the caller. Use
            // the smaller body before annotating any callee-local regions.
            candidates.consider_promoted(function.id, &context.func, frame, &mut optimizer.promoted_leaf_budget);
        }
        pairs.word_pairs |= calls.word_pairs;
        let expanded = context.func.dfg.num_insts() > before_inline;
        if expanded && optimizer.wrapper_budget != 0 && i != plan.main as usize
            && !function.indirect_result() && !instance.function.suspends
        {
            if price_guards && optimizer.tag_calls && context.func.signature.returns.len() == 2 {
                candidates.returned_call(function.id, &context.func, frame + calls.copied_frame,
                    pairs.word_pairs, &mut optimizer.wrapper_budget);
            } else {
                candidates.consider_resolved(function.id, &context.func, frame + calls.copied_frame,
                    pairs.word_pairs, &mut optimizer.wrapper_budget);
            }
        }
        if let input::Input::Buffered(_, state) = input
            && optimizer.input_runs(state, i, &mut context.func)?
        {
            control = None;
        }
        let mut flow = (alias_enabled || infer_ranges).then(|| optimizer.flow(&context.func, control));
        if demanded.reuse_stack && optimizer.loan_reads.remaining != 0 && let Some(flow) = &flow {
            optimizer.loan_reads.observe(&context.func, flow, function, &instance.function.params);
        }
        if let Some(flow) = &mut flow
            && optimizer.word_state(&mut context.func, flow, &lowered.views, print, i)?
        {
            flow.refresh_arguments(&context.func);
        }
        // An inlined helper can introduce the comparison as well as
        // the quotient. Check the expanded body in either case.
        if (expanded || lowered.comparisons.candidate())
            && let Some(flow) = &mut flow
            && optimizer.thresholds(&mut context.func, flow, &mut lowered.comparisons, lowered.frame_bytes, i)?
        {
            flow.refresh(&context.func, true, false);
        }
        let (merged, mut placement) = optimizer.induction(&mut context.func, flow.as_ref(), i, optimize::LoopStage::PostInline)?;
        if merged {
            // Edges remain, but the header argument equivalences changed.
            flow.as_mut().expect("argument edit requires flow").refresh_arguments(&context.func);
        }
        // Removing a conditional trap preserves the CFG and block arguments.
        if infer_ranges {
            ranges::eliminate_with_tables(&mut context.func, flow.as_ref().unwrap(), &range_mode,
                &mut optimizer.descending_budget, &mut optimizer.choice_budget, &mut optimizer.join_budget,
                &lowered.bounds, optimizer.call_ranges, &tables, &lowered.lookups, &lowered.relations);
        }
        if alias_enabled {
            let outcome = alias::annotate_fields(&mut context.func, &lowered.roots, &lowered.views,
                lowered.numbers, flow.as_ref().unwrap(), optimizer.owner_fields(), function.indirect_result());
            if alias_report {
                eprintln!("alias regions\t{}\t{outcome:?}", instance.function.name);
            }
        }
        if !early && optimizer.regions(function.id, &mut context.func, flow.as_ref(), &lowered.roots, i, "memory")? {
            flow.as_mut().expect("argument edit requires flow").refresh_arguments(&context.func);
        }
        let state = regions::cycle::state::Loans {
            roots: &lowered.roots, views: &lowered.views, numbers: lowered.numbers,
            words: &lowered.state_words,
            descriptors: optimizer.descriptors,
            publish: optimizer.publish && layout.is_plain_data(function.result),
            // Only a checked synchronous call returning plain data can
            // end an exclusive reborrow and permit an immediate refresh.
            synchronous: &|id| functions.binary_search_by_key(resumptions.get(&id).unwrap_or(&id), |func| func.id)
                .is_ok_and(|j| !plan.instances[j].function.suspends
                    && layout.is_plain_data(functions[j].result)),
        };
        if let Some(flow) = &mut flow
            && optimizer.motion(&mut context.func, flow, &state, i)?
        {
            flow.refresh_arguments(&context.func);
        }
        optimizer.simplify(&mut context.func, flow, i, function.result_fields.is_some(),
            &mut placement, function.id, &lowered.mutable_words, print, state)?;
        optimizer.place(&mut context.func, i, placement)?;
        optimizer.linear(&mut context.func, i, "post-simplify", false)?;
        if let Some(site) = lowered.filtered {
            optimizer.filtered(&mut context.func, site, i)?;
        }
        optimizer.table_search(&mut context.func, &lowered.comparisons, &lowered.bounds, i)?;
        optimizer.quotients(&mut context.func, i)?;
        optimizer.carries(&mut context.func, i)?;
        if expanded && !short_scan {
            optimizer.late_counts(&mut context.func, i)?;
        }
        optimizer.word_loops(&mut context.func, i)?;
        if expanded || !lowered.takes.is_empty() {
            optimizer.traversals(i, &mut context.func)?;
            optimizer.payloads(i, &mut context.func, None)?;
        }
        optimizer.schedule_reads(&mut context.func, &lowered.roots, i)?;
        if expanded {
            optimizer.reloads(&mut context.func, i)?;
        }
        optimizer.frames(&mut context.func, i)?;
        optimizer.finish_pairs(i, pairs, &mut context.func, expanded)?;
        let function_id = function.id;
        functions[i].passing = if demanded.reuse_stack && i != plan.main as usize
            && let Some(site) = demanded.word_sites.get(&i)
            && let Some(callers) = site.pending(i, &functions)
            && demanded.adapters.as_ref().is_some_and(|a| !a.contains(&i))
        {
            let passing = optimizer.loan_argument(i, callers, site.slot, function, &candidates, &mut context.func, &lowered.roots)?;
            if let inline::loan_reads::Passing::Word(_) = passing {
                // The last use of a local's address may have disappeared.
                for &caller in callers { functions[caller].word_user = true; }
            }
            passing
        } else {
            inline::loan_reads::Passing::Address
        };
        if price_guards && !optimizer.resume {
            candidates.partial(function_id, &mut context.func, frame, &lowered.roots,
                &lowered.entry_words, &mut optimizer.partial_budget, &mut module, false, &mut optimizer.expansion)?;
        }
        optimizer.publish_byte_table(i, &instance.function, &mut functions[i], &context.func, &literals)?;
        optimizer.publish_condition(i, &instance.function, &mut functions, &context.func, revisit)?;
        if local_output && grants & 1 != 0 {
            optimizer.output_bytes(&mut context.func, &mut module, print, i, plan.shared_streams.workers)?;
        }
        optimizer.entry_loads(&mut context.func, i, &lowered.roots, &lowered.entry_words)?;
        if expanded && !folded && candidates.selective() && frame <= body::MAX_FRAME_BYTES / 3 {
            optimizer.branch_base(function_id, &mut context, i)?;
        }
        let mut continuation = if folded && frame <= body::MAX_FRAME_BYTES / 2 {
            optimizer.recursive_entry(function_id, &mut context.func, i, &mut module)?
        } else {
            None
        };
        if continuation.is_none() {
            optimizer.loop_bounds(&mut context.func, i)?;
        }
        // Loop versioning and field promotion still need the table.
        optimizer.dispatch(&mut context.func, i)?;
        if continuation.is_none() && !instance.function.suspends {
            optimizer.returned_guards(function_id, &mut context.func, i, &lowered.roots)?;
        }
        // Split only after the private convention, all late edits and
        // their analyses are final. Never split a recursive entry twice.
        let mut suffix = "nonleaf";
        if price_guards && optimizer.resume && continuation.is_none() {
            continuation = candidates.partial(function_id, &mut context.func, frame, &lowered.roots,
                &lowered.entry_words, &mut optimizer.partial_budget, &mut module, true, &mut optimizer.expansion)?;
            if let Some((id, _)) = &continuation {
                resumptions.insert(*id, function_id);
            }
            suffix = "resume";
        }
        // WITCHY_NATIVE_CLIF=<part of a name>: print that function's CLIF as Cranelift gets it
        // and after Cranelift's mid-end, for codegen experiments.
        if let Some(want) = dump_clif.as_deref().filter(|&want| instance.function.name.contains(want)) {
            eprintln!("; witchy-instance {i}\n; {want}: {} as lowered\n{}", instance.function.name, context.func.display());
            let mut optimized = cranelift_codegen::Context::for_function(context.func.clone());
            optimized.optimize(module.isa(), &mut Default::default()).map_err(error)?;
            eprintln!("; {} after Cranelift's mid-end\n{}", instance.function.name, optimized.func.display());
            if let Some((_, work)) = &continuation {
                let name = &instance.function.name;
                eprintln!("; {want}: {name}.{suffix} as lowered\n{}", work.func.display());
                let mut optimized = cranelift_codegen::Context::for_function(work.func.clone());
                optimized.optimize(module.isa(), &mut Default::default()).map_err(error)?;
                eprintln!("; {name}.{suffix} after Cranelift's mid-end\n{}", optimized.func.display());
            }
        }
        if let Some((id, mut work)) = continuation {
            pipeline.define(&mut module, id, &mut work, times)?;
            times.functions += 1;
        }
        pipeline.define(&mut module, function_id, &mut context, times)?;
        module.clear_context(&mut context);
        times.codegen_ns += phase.elapsed().as_nanos();
        times.functions += 1;
    }
    let phase = Instant::now();
    pipeline.finish(&mut module)?;
    frozen.define_reads(&mut module)?;
    times.codegen_ns += phase.elapsed().as_nanos();
    let phase = Instant::now();
    {
        let flag = module
            .declare_data("witchy_foreign_code", Linkage::Export, false, false)
            .map_err(error)?;
        let mut data = DataDescription::new();
        data.define(Box::new([u8::from(foreign)]));
        module.define_data(flag, &data).map_err(error)?;
    }
    #[cfg(witchy_native_aws_lc)]
    {
        use crypto_flags::{HMAC_SHA384, ML_DSA_VERIFY, PUBLIC_VERIFY, TLS_AEAD};
        let requirements = [
            ("witchy_tls13_aead", TLS_AEAD),
            ("witchy_public_rsa_pkcs1_sha256_verify", PUBLIC_VERIFY),
            ("witchy_public_p256_verify", PUBLIC_VERIFY),
            ("witchy_public_mldsa_verify", PUBLIC_VERIFY | ML_DSA_VERIFY),
            ("witchy_pkix_verify", PUBLIC_VERIFY),
            ("witchy_secret_hmac_sha384", HMAC_SHA384),
        ].into_iter().filter_map(|(name, flag)| module.get_name(name).map(|_| flag))
            .fold(0, |flags, flag| flags | flag);
        let flag = module
            .declare_data("witchy_crypto_requirements", Linkage::Export, false, false)
            .map_err(error)?;
        let mut data = DataDescription::new();
        data.define(Box::new([requirements]));
        module.define_data(flag, &data).map_err(error)?;
    }
    let bytes = module.finish().emit().map_err(error)?;
    times.object_ns = phase.elapsed().as_nanos();
    super::later::free(plan);
    Ok(NativeObject { bytes, requires_aws_lc, foreign, foreign_modules })
}

#[cfg(test)]
#[path = "../../../runtime/native/signer_binding.rs"]
mod signer_binding;

#[cfg(test)]
#[path = "../../../runtime/native/env_names.rs"]
mod env_names;

#[cfg(test)]
mod cranelift_tests;
