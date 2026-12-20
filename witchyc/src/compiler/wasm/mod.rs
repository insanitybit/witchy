//! WebAssembly lowering, encoding, and publication receipts.

use super::{
    Gate, MAX_PROGRAM_BYTES, Measurements, analyze_gated, check, compiler_session, instances,
    logical_body, parallel, parse_modules, proof, proof_reach, proof_session, scalar, source_vc,
    traps, verify_build,
};
use crate::{diagnostic::Diagnostic, parser::Target};
use std::{sync::Arc, time::Instant};

mod allocator;
mod allocator_code;
pub(super) mod build;
mod borrow;
mod cell;
pub(super) mod concrete;
mod emit;
mod forward;
mod frame;
mod indices;
mod imports;
mod inline;
mod ir;
mod layout;
mod match_arm;
mod pause;
mod place;
mod pointee_layout;
mod sum;
mod vacant_store;

pub use allocator::{Heap, configure as configure_heap};
pub(super) use allocator::with_heap;

pub const PROFILE: &str = "witchy.scalar.v1";
pub const POINTER_HEAP_PROFILE: &str = "witchy.pointer-heap.v1";
pub const FRAME_PROFILE: &str = "witchy.frame.v1";
pub const MAX_MODULE_BYTES: usize = 16 << 20;

const TARGET: Target = Target::Wasm;

pub(super) fn analyze(source: &str, starts: &[usize]) -> Result<(Arc<compiler_session::CheckedSource>, u128), Diagnostic> {
    compiler_session::cached_analysis(source, starts, TARGET)
}

/// A session-local emission result keyed by all inputs to the emitter.
/// Proof review and publication still run for the current build.
pub(super) struct Emission {
    program: ir::Program,
    heap: Heap,
    coverage: std::collections::BTreeSet<u32>,
    bytes: Vec<u8>,
    features: Vec<String>,
}

pub(super) struct Image {
    pub heap: Heap,
    pub wasm: Vec<u8>,
    /// The library functions this image's build did not prove: the same source reaches the same.
    pub unreached: proof_reach::Unreached,
}

pub(super) fn auditing_stores() -> bool { vacant_store::audit() }

/// A module-only request still checks the program, discharges its proofs and
/// enforces the policy. Only callers that publish a receipt need its JSON.
pub(super) fn compile_gated(
    source: &str, modules: &[usize], mut session: Option<&mut proof_session::Session>,
    gate: Option<Gate>, reviewed: Option<std::sync::Arc<compiler_session::CheckedSource>>,
    report: Option<&mut String>,
) -> Result<(Vec<u8>, Measurements), Diagnostic> {
    let (checked_source, mut measurements) = analyze_gated(source, session.as_deref_mut(), gate, || match reviewed {
        Some(checked) => Ok((checked, 0)),
        None => compiler_session::analyze_reached(source, modules, TARGET),
    })?;
    let (syntax, logical) = (&checked_source.syntax, &checked_source.logical);
    // The captured code has no proof authority. Recheck the current request's
    // obligations and policy before returning even byte-identical machine code.
    // An image holds code and reachability only. A request for a report
    // must also produce fresh layout and coverage information.
    let audit = auditing_stores();
    let cache_image = report.is_none() && syntax.test_adapter.is_none() && !crate::parser::debug_build() && !audit;
    if cache_image && let Some(image) = compiler_session::image(source, modules, TARGET, allocator::heap()) {
        let start = Instant::now();
        let (goals, left_out) = image.unreached.select(checked_source.prepared()?.clone());
        let proofs = verify_build(syntax, source, goals, session, &left_out, None)?;
        measurements.proof_check_ns = start.elapsed().as_nanos();
        measurements.lean_invocations = proofs.invocations;
        measurements.proof = proofs.measurements;
        measurements.wasm_bytes = image.wasm.len();
        return Ok((image.wasm.clone(), measurements));
    }
    let tracked = logical.functions.iter().filter(|f| syntax.coverage_modules.contains(&f.module))
        .map(|f| f.definition.0).collect();
    let emission = if cache_image { compiler_session::emission() } else { None };
    let (syntax, checked, proofs, unreached, (bytes, features, indices)) =
        check_wasm(source, checked_source, session, true, &mut measurements, |checked| {
            if !audit { vacant_store::plain(checked); }
            let indices = indices::Indices::new(checked);
            let (bytes, features) = if let Some(emission) = &emission {
                let heap = allocator::heap();
                let mut saved = emission.lock().unwrap();
                if let Some(hit) = saved.as_ref().filter(|hit|
                    hit.heap == heap && hit.coverage == tracked && &hit.program == checked)
                {
                    (hit.bytes.clone(), hit.features.clone())
                } else {
                    let (bytes, features) = emit::module(checked, &indices, &tracked)?;
                    *saved = Some(Emission {
                        program: checked.clone(), heap, coverage: tracked.clone(),
                        bytes: bytes.clone(), features: features.clone(),
                    });
                    (bytes, features)
                }
            } else {
                emit::module(checked, &indices, &tracked)?
            };
            Ok((bytes, features, indices))
        })?;
    measurements.wasm_bytes = bytes.len();
    if bytes.len() > MAX_MODULE_BYTES {
        return Err(Diagnostic::new(
            "W0400",
            0..source.len(),
            "module exceeds 16 MiB",
        ));
    }
    if cache_image && compiler_session::active() {
        compiler_session::remember(source, modules, TARGET, Image {
            heap: allocator::heap(), wasm: bytes.clone(), unreached,
        });
    }
    let Some(report) = report else {
        measurements.proof = proofs.measurements;
        return Ok((bytes, measurements));
    };
    let start = Instant::now();
    // Inventory completed checker results, rather than treating an empty VC
    // list as evidence of checking. Runtime contracts/unsafe remain refused;
    // every selected pure lemma is checked and inventoried separately below.
    let selected = checked.selected_definitions.iter().map(|(name,_)|format!("\"{name}\"")).collect::<Vec<_>>().join(",");
    let coverage = checked.selected_definitions.iter().map(|(name,nodes)|
        format!("{{\"function\":\"{name}\",\"checked_nodes\":{nodes}}}")).collect::<Vec<_>>().join(",");
    let selected_types = syntax
        .declarations
        .iter()
        .filter_map(|declaration| {
            if let crate::ast::Declaration::Record { name, .. } = declaration {
                Some(format!("\"{name}\""))
            } else {
                None
            }
        })
        .collect::<Vec<_>>()
        .join(",");
    let layouts = scalar::Scalar::ALL.into_iter().chain([scalar::Scalar::Size32]).map(|scalar| {
        let layout = scalar.layout();
        format!("{{\"name\":\"{}\",\"bits\":{},\"storage_bytes\":{},\"alignment\":{},\"carrier\":\"i64\"}}", layout.name, layout.bits, layout.size, layout.alignment)
    }).collect::<Vec<_>>().join(",");
    let templates = checked.layouts.templates_receipt()
        .map(|value| format!(",\"generic_record_templates\":{value}"))
        .unwrap_or_default();
    let heap = checked.layouts.uses_heap();
    let frame_profile = if heap || checked.frame_profile() {
        let profile = if heap { POINTER_HEAP_PROFILE } else { FRAME_PROFILE };
        format!(",\"runtime_profile\":\"{profile}\",\"frame_memory\":{}", frame::memory_receipt(heap))
    } else { String::new() };
    let sums = checked.layouts.sums_receipt().map(|value| format!(",\"sum_types\":{value}"))
        .unwrap_or_default();
    let capabilities = checked.layouts.capabilities_receipt()
        .map(|value| format!(",\"capability_types\":{value}")).unwrap_or_default();
    let pointee_layouts = checked.layouts.pointee_layouts_receipt()
        .map(|value| format!(",\"pointee_layouts\":{value}")).unwrap_or_default();
    let semantic_body = &checked.semantic_receipt;
    let function_instances = &checked.instance_receipt;
    let allocator = if heap { format!(",\"allocator\":{}", allocator::receipt(&checked, &indices)) } else { String::new() };
    let edge_map = if syntax.coverage_modules.is_empty() { String::new() } else {
        format!(",\"guest_edges_v1\":[{}]",features.join(","))
    };
    let (obligations, fresh) = (&proofs.inventory, &proofs.fresh);
    use std::fmt::Write;
    report.clear();
    write!(report,
        "{{\"schema\":\"witchy.scalar.check.v1\",\"selected_functions\":[{selected}],\"selected_types\":[{selected_types}],\
         \"scalar_layouts\":[{layouts}],\"aggregate_layouts\":"
    ).unwrap();
    checked.layouts.write_receipt(report);
    write!(report,
        ",\"all_selected_checked\":true,\"coverage\":[{coverage}],\"obligations\":[{obligations}],\"proof_admission\":false{fresh}\
         {edge_map}{templates}{frame_profile}{sums}{capabilities}{pointee_layouts}{allocator},\
         \"semantic_body\":{semantic_body},\"function_instances\":{function_instances},\"output_required\":{}}}",
        checked.output,
    ).unwrap();
    measurements.receipt_ns = start.elapsed().as_nanos();
    measurements.proof = proofs.measurements;
    Ok((bytes, measurements))
}


fn prepare_wasm(
    mut logical: logical_body::Program, catalog: Option<&proof_reach::Catalog>, test: bool,
) -> Result<(ir::Program, Option<traps::Promises>, proof_reach::Unreached), Diagnostic> {
    let main_parameters = logical.main_parameters;
    let secret_slots = std::mem::take(&mut logical.secret_slots);
    let plan = instances::prepare(logical)?;
    if plan.test_streams {
        return Err(Diagnostic::new("W0401", 0..0, "scripted streams require a native package test"));
    }
    if plan.test_directories {
        return Err(Diagnostic::new("W0401", 0..0, "virtual directories require a native package test"));
    }
    if plan.sets_clock && !test { return Err(Diagnostic::new("W0401", 0..0, crate::compiler::host::TEST_CLOCK_ONLY)); }
    traps::check_pure(&plan)?;
    let promises = traps::Promises::prepare(&plan);
    let unreached = catalog.map(|catalog| catalog.unreached_by_plan(&plan)).unwrap_or_default();
    let wasm = concrete::lower_plan(plan, main_parameters, secret_slots, catalog.is_some())?;
    Ok((wasm, promises, unreached))
}

fn check_wasm<T: Send>(source: &str, checked_source: std::sync::Arc<compiler_session::CheckedSource>,
    session: Option<&mut proof_session::Session>, executable: bool, measurements: &mut Measurements,
    emit: impl FnOnce(&mut ir::Program) -> Result<T, Diagnostic> + Send,
) -> Result<(std::sync::Arc<crate::ast::Program>, ir::Program, proof::Checked, proof_reach::Unreached, T), Diagnostic> {
    let logical = &checked_source.logical;
    let check_ns = measurements.primary_typed_check_ns;
    let test = checked_source.syntax.test_adapter.is_some();
    let start = Instant::now();
    // The goals and concrete plan both read the typed body. Keep lowering on
    // this lane, where the build's heap configuration is installed.
    let catalog = executable.then(|| proof_reach::Catalog::of(source, &checked_source.syntax, &logical.functions, &logical.effects));
    let (source_goals, syntax, (mut checked, promises, unreached)) = if compiler_session::active() {
        let prepared = checked_source.clone();
        let (goals, planned) = std::thread::scope(|scope| {
            let goals = parallel::spawn(scope, || {
                let started = Instant::now();
                (prepared.prepared().cloned(), started.elapsed().as_nanos())
            });
            let planning = Instant::now();
            let (syntax, logical) = checked_source.into_parts();
            let checked = prepare_wasm(logical, catalog.as_ref(), test);
            measurements.concrete_planning_ns = planning.elapsed().as_nanos();
            (goals.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic)), (syntax, checked))
        });
        measurements.vc_generation_ns = goals.1;
        (goals.0?, planned.0, planned.1?)
    } else {
        let phase = Instant::now();
        let goals = source_vc::prepare_with_sites(logical)?;
        measurements.vc_generation_ns = phase.elapsed().as_nanos();
        let planning = Instant::now();
        let (syntax, logical) = checked_source.into_parts();
        let checked = prepare_wasm(logical, catalog.as_ref(), test)?;
        measurements.concrete_planning_ns = planning.elapsed().as_nanos();
        (goals, syntax, checked)
    };
    measurements.check_ns = check_ns + start.elapsed().as_nanos();
    let start = Instant::now();
    let (source_goals, left_out) = unreached.select(source_goals);
    let proved_sites = source_goals.proved_sites.clone();
    let proved = source_goals.proved_arithmetic.clone();
    let heap = allocator::heap();
    let lower = move || {
        let start = Instant::now();
        let result = allocator::with_heap(heap, || {
            if let Some(promises) = promises { promises.check(&proved, &proved_sites)?; }
            checked.proved_sites = proved_sites;
            concrete::apply_proofs(&mut checked, &proved);
            let artifact = emit(&mut checked)?;
            Ok::<_, Diagnostic>((checked, artifact))
        });
        (result, start.elapsed().as_nanos())
    };
    let verify = || {
        let result = verify_build(&syntax, source, source_goals, session, &left_out, None);
        measurements.proof_check_ns = start.elapsed().as_nanos();
        result
    };
    let (proofs, (artifact, emit_ns)) = if executable && compiler_session::active() {
        // These bytes stay private until the current proofs succeed.
        std::thread::scope(|scope| {
            let artifact = parallel::spawn(scope, lower);
            let proofs = verify();
            (proofs, artifact.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic)))
        })
    } else {
        let proofs = verify()?;
        (Ok(proofs), lower())
    };
    let proofs = proofs?;
    let (checked, artifact) = artifact?;
    measurements.lean_invocations = proofs.invocations;
    measurements.emit_ns = emit_ns;
    Ok((syntax, checked, proofs, unreached, artifact))
}

pub(super) fn check_package_bundle(source: &str, modules: &[usize], mut session: Option<&mut proof_session::Session>,
    gate: Gate,
) -> Result<(), Diagnostic> {
    let (checked, mut measurements) = analyze_gated(source, session.as_deref_mut(), Some(gate), || analyze(source, modules))?;
    check_wasm(source, checked, session, false, &mut measurements, |_| Ok(())).map(|_| ())
}

pub(super) fn inspect_modules(source: &str, modules: &[usize]) -> Result<String, Diagnostic> {
    if source.len() > MAX_PROGRAM_BYTES {
        return Err(Diagnostic::new(
            "W0400",
            0..source.len(),
            "source exceeds 1 MiB",
        ));
    }
    let syntax = parse_modules(source, modules)?;
    let logical = check::program(&syntax)?;
    let source_goals = source_vc::prepare(&logical)?;
    let checked = concrete::program(logical)?;
    proof::check(&syntax, source, source_goals)?;
    Ok(format!("{checked:#?}"))
}
