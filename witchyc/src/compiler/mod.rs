//! Type checking, proof admission, and native and WebAssembly code generation.
//! The typed program is private to the compiler.
mod package_tests;
pub use package_tests::{is_native_test_request, native_test_request, unchanged_native_tests, slowest_native_tests, split_slowest_native_tests, ChangeMode, NativeTestChanges, NativeTestInput, NativeTestOutcome, NativeTestProduction, NativeTestRejection, NativeTestSelection, NativeTaskOrder, build_package_tests, build_native_package_tests,
    check_test_consumer, native_package_tests, native_package_tests_with_inputs, run_native_package_tests, run_private_native_package_tests};
mod parallel;
pub(crate) mod standard;
pub use standard::{install_standard_library, standard_library_image, standard_library_info};
/// The stack a thread that compiles is given (`witchyc` runs on one). The parser's limits on
/// nesting are what stop a deep program, never the stack; only what is used is touched.
pub const COMPILER_STACK: usize = parallel::STACK;
mod guarded;
mod host;
mod effects;
mod logical_visit;
mod execution;
pub use execution::{effects_file,check_effect,native_effects_file};
mod traps;
mod caps;
mod grant_document;
mod spec;
mod using;
mod spec_expr;
mod spec_resolve;
mod spec_expand;
#[cfg(test)]
mod spec_tests;
mod operations;
mod logical_body;
mod logical_place;
mod semantic_types;
mod extent;
#[cfg(witchy_native_host)]
mod native;
#[cfg(witchy_native_host)]
pub use native::worker::{enable as enable_native_worker, run as native_worker};
mod instances;
mod static_eval;
mod call_graph;
mod tailrec;
mod contract;
mod memory_contract;
mod memory_model;
#[cfg(test)]
mod memory_tests;
#[cfg(test)]
mod any_tests;
#[cfg(test)]
mod anonymous_tests;
#[cfg(test)]
mod sealed_tests;
#[cfg(test)]
mod brand_tests;
#[cfg(test)]
mod early_exit_tests;
#[cfg(test)]
mod inference_tests;
#[cfg(test)]
mod sum_tests;
#[cfg(test)]
mod rearrangement_tests;
#[cfg(test)]
mod union_tests;
#[cfg(test)]
mod methods_tests;
#[cfg(test)]
mod references_tests;
#[cfg(test)]
mod unique_reference_tests;
#[cfg(test)]
mod through_reference_tests;
#[cfg(test)]
mod match_unique_tests;
#[cfg(test)]
mod signed_tests;
#[cfg(test)]
mod view_tests;
#[cfg(test)]
mod borrow_safety_tests;
#[cfg(test)]
mod iteration_tests;
#[cfg(test)]
mod unchecked_read_tests;
#[cfg(test)]
mod traits_tests;
#[cfg(test)]
mod defaults_tests;
#[cfg(test)]
mod signature_tests;
#[cfg(test)]
mod premises_tests;
#[cfg(test)]
mod input_tests;
#[cfg(test)]
mod carry_tests;
#[cfg(test)]
mod equation_tests;
#[cfg(test)]
mod invariant_tests;
#[cfg(test)]
mod tailrec_tests;
mod record_contract;
mod record_value;
mod record_focus;
mod record_caller;
mod record_post;
mod contract_sites;
mod record_state;
mod record_model;
mod record_memory;
mod source_site;
mod source_vc;
pub(crate) mod proof_advice;
mod scalar_vc;
mod properties;
mod flow;
mod rearrangement;
mod methods;
mod refinement;
mod impls;
// The key law from the shape of Eq, HashKey and Equivalent bodies (docs/plan-derive-laws.md).
mod key_law;
mod early_exit;
mod nested_patterns;
mod iteration;
pub(crate) mod inline_generator;
mod later;
mod lending;
pub mod loan_time;
mod check;
mod build_identity;
mod files;
mod observed;
/// Whether a bundled file's text is, line for line, a file the compiler ships.
pub(crate) fn shipped_text(text: &str) -> bool { files::shipped_text(text) }

/// The standard library modules shipped with this compiler, for editor tooling.
pub fn standard_library_sources() -> &'static [(&'static str, &'static str)] {
    files::STANDARD
}
mod vector_object;
pub use vector_object::build_object;
mod compiler_session;
pub use compiler_session::serve;
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
pub use compiler_session::qualification_worker;
macro_rules! compiler_diagnostic {
    ($($arg:tt)*) => { $crate::compiler::compiler_session::diagnostic(format_args!($($arg)*)) };
}
pub(super) use compiler_diagnostic;
mod ready;
mod build;
mod build_signal;
pub use build::{BuildSession, loop_build as build_session, loop_target as build_target_session, watch as watch_build};
mod wasm;
pub use wasm::{Heap, configure_heap, FRAME_PROFILE, MAX_MODULE_BYTES, POINTER_HEAP_PROFILE, PROFILE};
mod proof;
mod proof_module;
mod lean_root;
mod proof_body;
mod proof_reach;
mod proof_cache;
mod proof_session;
mod proof_wire2;
mod proof_measure;
mod proof_deadline;
mod proof_digest;
mod scalar;

use crate::diagnostic::Diagnostic;
use std::time::Instant;

/// The size limit of one generated proof statement and of similar bounded texts.
pub const MAX_SOURCE_BYTES: usize = 65_536;
/// The size limit of a program's source with everything it imports.
pub const MAX_PROGRAM_BYTES: usize = 1 << 20;

/// All declarations are selected and checked, including unused functions and
/// unreachable statements. Pure scalar lemmas are fresh-checked; unsupported
/// proof obligations fail closed.
pub fn compile(source: &str) -> Result<Vec<u8>, Diagnostic> {
    Ok(compile_report(source)?.0)
}

/// This receipt describes the narrow scalar check, not Lean proof admission.
/// Consumers must bind it to trusted compiler bytes and the exact source/module.
pub fn compile_report(source: &str) -> Result<(Vec<u8>, String), Diagnostic> {
    let (bytes, report, _) = compile_measured(source)?;
    Ok((bytes, report))
}

/// Phase observations, not part of deterministic admission/binding data.
#[derive(Default, Debug)]
pub struct Measurements {
    pub read_ns: u128,
    pub parse_ns: u128,
    pub check_ns: u128,
    pub proof_check_ns: u128,
    pub emit_ns: u128,
    pub receipt_ns: u128,
    pub publish_ns: u128,
    pub source_bytes: usize,
    pub wasm_bytes: usize,
    pub lean_invocations: usize,
    primary_typed_check_ns: u128,
    vc_generation_ns: u128,
    concrete_planning_ns: u128,
    proof: proof_measure::Measurements,
}
impl Measurements {
    pub fn json(&self) -> String {
        format!(
            "{{\"schema\":\"witchy.scalar.measure.v1\",\"unit\":\"nanoseconds\",\"read\":{},\"parse\":{},\"static_check\":{},\"fresh_proof_check\":{},\"emit\":{},\"receipt\":{},\"publish\":{},\"source_bytes\":{},\"wasm_bytes\":{},\"lean_invocations\":{},\"debug_assertions\":{},\"phases\":{{\"static_check\":{{\"primary_typed_check\":{},\"vc_generation\":{},\"concrete_planning\":{}}},\"fresh_proof_check\":{}}}}}",
            self.read_ns,
            self.parse_ns,
            self.check_ns,
            self.proof_check_ns,
            self.emit_ns,
            self.receipt_ns,
            self.publish_ns,
            self.source_bytes,
            self.wasm_bytes,
            self.lean_invocations,
            cfg!(debug_assertions),
            self.primary_typed_check_ns, self.vc_generation_ns, self.concrete_planning_ns, self.proof.json()
        )
    }
}

pub fn compile_measured(source: &str) -> Result<(Vec<u8>, String, Measurements), Diagnostic> {
    let mut session = proof_session::Session::publishing()?;
    let result = compile_backend(source, &[], session.as_mut());
    if let Some(session) = session.as_mut() {
        if result.is_err() { session.refuse(); }
        else { session.validate_publication()?; session.finish()?; }
    }
    result
}
/// Parsed source as this backend reads it: methods are already functions.
/// One file's source, with no file bounds: tests and single-file tools.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn parse(source: &str) -> Result<crate::ast::Program, Diagnostic> { parsed(|| crate::parser::parse(source)) }
/// A test library's declarations as they would be written to be imported: types, traits,
/// functions and methods (outside trait blocks) marked `pub`.
#[cfg(test)]
pub(crate) fn exported(text: &str) -> String {
    let mut trait_block = false;
    text.lines().map(|line| {
        if !line.starts_with(' ') && !line.is_empty() { trait_block = line.starts_with("trait ") || (line.starts_with("impl") && line.contains(" for ")); }
        if line.starts_with("fn ") || line.starts_with("type ") || line.starts_with("sealed type ") || line.starts_with("trait ") { format!("pub {line}\n") }
        else if line.starts_with("    fn ") && !trait_block { format!("    pub {}\n", &line[4..]) }
        else { format!("{line}\n") }
    }).collect()
}
pub(crate) const VECTOR_LIBRARY: &str = include_str!("../../library/wasm-vec.wy");

pub(crate) fn parse_modules(source: &str, modules: &[usize]) -> Result<crate::ast::Program, Diagnostic> { parsed(|| crate::parser::parse_modules(source, modules)) }

/// A parsed program as the checker reads it. A closure that captures a variable whose type is not
/// evident where it is bound asks for it (parser/closure.rs, `Asking`): the function that makes
/// the closure is checked as far as that, and the program is parsed again, told the type. Nothing
/// of that check is kept: the program is checked whole afterwards, as any other. Each reading
/// tells the types one closure deeper, so there are as many as closures written inside closures.
pub(super) fn parsed(mut parse: impl FnMut() -> Result<crate::ast::Program, Diagnostic>) -> Result<crate::ast::Program, Diagnostic> {
    use crate::parser::closure::Answering;
    let answering = Answering::begin();
    let mut program = parse()?;
    // All that was asked, each with what it was told last.
    let mut asked = Vec::new();
    loop {
        let more = answering.asked();
        let Some(first) = more.first().cloned() else { break };
        let before = asked.len();
        asked.extend(more);
        let refuse = |asked: &crate::parser::closure::Asked, why: String| {
            let name = &asked.name;
            Err(Diagnostic::new("W0100", asked.closure..asked.closure + 2, format!("`{name}` is captured by a closure: {why}")))
        };
        // A deferred generator's body is read as `lower_generators` reads it.
        let mut read = program.clone();
        let mut next = 0;
        for d in &mut std::mem::take(&mut read.deferred_generators) {
            d.first_mark = next;
            let (body, end) = crate::parser::generator::shadow(d)?;
            next = end;
            read.declarations.push(crate::ast::Declaration::Function(body));
        }
        let (told, parameters, found) = check::generators::captures(&methods::lift(read)?, asked.clone());
        let mut types = Vec::with_capacity(told.len());
        for (asked, ty) in told {
            let Some(ty) = ty else { return refuse(&asked, "its type nests too deeply".into()) };
            types.push((asked, ty));
        }
        // Nothing new was reached: what stopped the check is the refusal.
        if !types.iter().any(|(t, _)| asked[before..].iter().any(|a| a.closure == t.closure && a.name == t.name)) {
            found?;
            return refuse(&first, format!("give it a type where it is declared (`let {}: Type = ...`)", first.name));
        }
        if let Err(twice) = answering.tell(&types, parameters) { return refuse(&twice, format!("it has several types here: give it one where it is declared (`let {}: Type = ...`)", twice.name)); }
        program = parse()?;
    }
    drop(answering);
    methods::lift(lower_generators(program)?)
}

/// A `gen fn` that keeps a value other than a number between steps is lowered once its body is
/// checked (docs/wasm-generators.md, "What a `gen fn` keeps"): the parser wrote stand-ins for
/// its record and steps (parser/generator.rs `Lowering::Plan`); each such body is checked as
/// written beside them (check/generators.rs), which says what is held where each step may
/// begin; and the generator is written again from that (`Lowering::Checked`). Nothing of that
/// check is kept: the program is checked whole afterwards, as any other, so nothing here is
/// trusted. A program with no such generator is not touched.
pub(super) fn lower_generators(mut parsed: crate::ast::Program) -> Result<crate::ast::Program, Diagnostic> {
    use crate::ast::{Declaration, Expression, Type};
    use crate::parser::generator;
    if parsed.deferred_generators.is_empty() { return Ok(parsed); }
    let mut deferred = std::mem::take(&mut parsed.deferred_generators);
    // A standard library generator nothing names keeps its stand-in, which nothing calls: its
    // body is not checked again for a program that does not use it.
    let wanted: std::collections::BTreeSet<String> = deferred.iter().map(|d| d.function.name.clone()).collect();
    let mut named = std::collections::BTreeSet::new();
    let names = |body: &mut [crate::ast::Statement], named: &mut std::collections::BTreeSet<String>| for statement in body.iter_mut() {
        statement.visit_exprs_mut(&mut |e| { e.visit_mut(&mut |e| {
            if let Expression::Name(n) | Expression::Field(_, n) = &e.kind && wanted.contains(n) { named.insert(n.clone()); }
            false
        }); true });
    };
    for declaration in parsed.declarations.iter_mut() {
        let functions: Vec<&mut crate::ast::Function> = match declaration {
            Declaration::Function(f) => vec![f],
            Declaration::Impl { methods, .. } => methods.iter_mut().map(|(f, _)| f).collect(),
            _ => Vec::new(),
        };
        for f in functions { names(&mut f.body, &mut named); }
    }
    let standard = |module: u32| parsed.packages.get(module as usize).is_some_and(|(_, standard)| *standard);
    // A deferred generator's body among the declarations is a stand-in: the body as written of
    // each one that is lowered is read too, until nothing new is named (review of the lowering:
    // `flatten`, named only inside another deferred generator, kept its stand-in and yielded
    // nothing).
    let mut read = std::collections::BTreeSet::new();
    loop {
        let before = named.len();
        for (index, d) in deferred.iter().enumerate() {
            if read.contains(&index) || !(named.contains(&d.function.name) || !standard(d.function.module)) { continue; }
            read.insert(index);
            names(&mut d.function.body.clone(), &mut named);
        }
        if named.len() == before { break; }
    }
    deferred.retain(|d| named.contains(&d.function.name) || !standard(d.function.module));
    if deferred.is_empty() { return Ok(parsed); }
    let mut refused: Option<Diagnostic> = None;
    let lowered = 'again: loop {
    let mut first = parsed.clone();
    let mut next = 0;
    let mut ends = Vec::with_capacity(deferred.len());
    for d in &mut deferred {
        d.first_mark = next;
        let (body, end) = generator::shadow(d)?;
        next = end;
        ends.push(end);
        first.declarations.push(Declaration::Function(body));
    }
    let lifted = methods::lift(first)?;
    let (collected, checked) = check::generators::collect(&lifted);
    for d in &deferred {
        if let Some(refusal) = collected.refused.get(&format!("{}{}", d.record, generator::BODY)) { return Err(refused.take().unwrap_or_else(|| refusal.clone())); }
    }
    checked?;
    let lifetimes: std::collections::BTreeMap<String, usize> = parsed.declarations.iter().filter_map(|d| match d {
        Declaration::Record { name, lifetimes, .. } | Declaration::Sum { name, lifetimes, .. } | Declaration::Alias { name, lifetimes, .. } if !lifetimes.is_empty() => Some((name.clone(), lifetimes.len())),
        _ => None,
    }).collect();
    let mut lowered = Vec::with_capacity(deferred.len());
    for (index, end) in ends.into_iter().enumerate() {
        let d = &mut deferred[index];
        let found = crate::ast::GeneratorFound {
            facts: collected.facts.range(d.first_mark..end).map(|(at, f)| (*at, f.clone())).collect(),
            dependents: collected.dependents.range(d.first_mark..end).map(|(at, f)| (*at, f.clone())).collect(),
            inline: collected.inline.range(d.first_mark..end).map(|(at, f)| (*at, f.clone())).collect(),
            apart: collected.apart.range(d.first_mark..end).map(|(at, names)| (*at, names.clone())).collect(),
            unique: collected.unique.range(d.first_mark..end).flat_map(|(_, names)| names.iter().cloned()).collect(),
            unique_items: collected.unique.range(d.first_mark..end).filter(|(_, names)| names.contains(generator::ITEM)).map(|(at, _)| *at).collect(),
            after: collected.after.range(d.first_mark..end).copied().collect(),
            types: collected.types.range(d.first_mark..end).flat_map(|(_, t)| t.iter().cloned()).collect(),
            lifetimes: lifetimes.clone(),
        };
        // A record of the generator's own file, not generic, is opened by name: its fields' types
        // are what `let Pair(a, b) = p` binds.
        for declaration in &parsed.declarations {
            if let Declaration::Record { name, generics, fields, module, .. } = declaration && generics.is_empty() && *module == d.function.module {
                d.results.insert(format!("{}{name}", generator::RECORD), Some(Type::Record(fields.clone())));
            }
        }
        match generator::desugar(d.function.clone(), d.at.clone(), d.record.clone(), &d.results, generator::Lowering::Checked(&found, d.first_mark)) {
            Ok(made) => lowered.push(made),
            Err(refusal) => {
                // A local whose parts are used apart is kept as its parts, and every body is
                // checked again. The refusal stands where it is needed whole.
                // (A record that promises something of its fields, or ends by a method of its
                // own, is more than its parts.)
                let ends = |name: &str| parsed.immovable.iter().any(|(n, ..)| n == name) || parsed.declarations.iter().any(|d| matches!(d, Declaration::Impl { target: Type::Named(n, _), implements: Some(_), .. } if n == name));
                let record = |name: &str| parsed.declarations.iter().find_map(|declaration| match declaration {
                    Declaration::Record { name: n, lifetimes, generics, fields, invariants, conditions, module, .. }
                        if n == name && *module == d.function.module && lifetimes.is_empty() && generics.is_empty() && invariants.is_empty() && conditions.is_empty() && !ends(name) => Some(fields.clone()),
                    _ => None,
                });
                let parted = generator::parts::refused(&refusal).and_then(|local| generator::parts::split(&d.function, &local, &record));
                let Some(function) = parted else { return Err(refused.take().unwrap_or(refusal)) };
                d.function = function;
                refused.get_or_insert(refusal);
                continue 'again;
            }
        }
    }
    break lowered;
    };
    for (d, lowered) in deferred.into_iter().zip(lowered) {
        if lowered.stays { parsed.immovable.push((d.record.clone(), d.at.clone(), match &lowered.record { Declaration::Record { generics, lifetimes, .. } => generics.len() + lifetimes.len(), _ => 0 })); }
        let ours = |target: &Type, span: &std::ops::Range<usize>| matches!(target, Type::Named(n, _) if *n == d.record) && *span == d.at;
        // Its `Discard` is the language's trait's, in a program that carries it (parser.rs).
        let discards = parsed.declarations.iter().any(|d| matches!(d, Declaration::Trait { name, .. } if name == "Discard"));
        let mut impls = lowered.impls;
        impls.retain(|d| discards || !matches!(d, Declaration::Impl { implements: Some(implements), .. } if implements == "Discard"));
        let mut impls = Some(impls);
        let mut out = Vec::with_capacity(parsed.declarations.len());
        for declaration in std::mem::take(&mut parsed.declarations) {
            match declaration {
                Declaration::Record { ref name, .. } if *name == d.record => { out.push(lowered.record.clone()); out.extend(lowered.kept.iter().cloned()); }
                Declaration::Impl { ref target, ref span, .. } if ours(target, span) => if let Some(impls) = impls.take() { out.extend(impls); },
                Declaration::Function(mut f) if d.method.is_none() && f.name == d.function.name && f.span == d.function.span && f.module == d.function.module => {
                    f.body = lowered.constructor.body.clone();
                    out.push(Declaration::Function(f));
                }
                Declaration::Impl { predicates, generics, lifetimes, any, bounds, nosuspend, implements, trait_arguments, target, outputs, output_lifetimes, mut methods, span } if d.method.is_some() => {
                    for (f, _) in &mut methods {
                        if f.name != d.function.name || f.span != d.function.span || f.module != d.function.module { continue; }
                        // The method's own receiver is held under a name no source writes (parser.rs).
                        f.body = lowered.constructor.body.clone();
                        for statement in f.body.iter_mut() {
                            statement.visit_exprs_mut(&mut |e| { e.visit_mut(&mut |e| { if let Expression::Name(n) = &mut e.kind && n == "self#held" { *n = "self".into(); } false }); true });
                        }
                    }
                    out.push(Declaration::Impl { predicates, generics, lifetimes, any, bounds, nosuspend, implements, trait_arguments, target, outputs, output_lifetimes, methods, span });
                }
                other => out.push(other),
            }
        }
        parsed.declarations = out;
    }
    Ok(parsed)
}
/// What a build checks of the program once it is typed, before proving: the policy kept beside
/// it (files.rs), given the parsed and checked program the build itself made.
type Gate<'a> = &'a dyn Fn(&crate::ast::Program, &logical_body::Program) -> Result<(), String>;
fn compile_backend(source: &str, modules: &[usize], session: Option<&mut proof_session::Session>) -> Result<(Vec<u8>, String, Measurements), Diagnostic> {
    let mut report = String::new();
    let (bytes, measurements) = wasm::compile_gated(source, modules, session, None, None, Some(&mut report))?;
    Ok((bytes, report, measurements))
}
fn analyze_gated(
    source: &str, session: Option<&mut proof_session::Session>, gate: Option<Gate>,
    analyze: impl FnOnce() -> Result<(std::sync::Arc<compiler_session::CheckedSource>, u128), Diagnostic>,
) -> Result<(std::sync::Arc<compiler_session::CheckedSource>, Measurements), Diagnostic> {
    if source.len() > MAX_PROGRAM_BYTES {
        return Err(Diagnostic::new(
            "W0400",
            0..source.len(),
            "source exceeds 1 MiB",
        ));
    }
    if let Some(checker) = session.filter(|s| s.production()) {
        let identity = proof_digest::bytes(source.as_bytes()).map_err(|_| Diagnostic::new("W0402", 0..0, "build source identity I/O"))?;
        checker.request("build", &identity);
    }
    let mut measurements = Measurements {
        source_bytes: source.len(),
        ..Measurements::default()
    };
    let start = Instant::now();
    let (checked_source, parse_ns) = analyze()?;
    let (syntax, logical) = (&checked_source.syntax, &checked_source.logical);
    measurements.parse_ns = parse_ns;
    let check_ns = start.elapsed().as_nanos().saturating_sub(parse_ns);
    let phase = Instant::now();
    // A policy refusal is reported where the policy is, not in the source.
    if let Some(gate) = gate { gate(syntax, logical).map_err(|message| Diagnostic::new("W0100", 0..0, message))?; }
    measurements.primary_typed_check_ns = check_ns + phase.elapsed().as_nanos();
    Ok((checked_source, measurements))
}

/// Check a package imported by a synthetic entry, including proofs and `nopanic` promises.
pub fn check_package(input: &std::path::Path) -> Result<(), String> {
    wasm::build::check_package(input)
}

pub fn build_native(input: &std::path::Path, output: &std::path::Path, target: &str, measure: bool, manifest: Option<&std::path::Path>) -> Result<(), String> {
    build_native_with_manifest_digest(input, output, target, measure, manifest, None)
}

pub fn build_native_with_manifest_digest(input: &std::path::Path, output: &std::path::Path, target: &str, measure: bool,
    manifest: Option<&std::path::Path>, expected_manifest: Option<&str>,
) -> Result<(), String> {
    build_native_with_review(input, output, target, measure, manifest, expected_manifest, false)
}

/// Derive the identity of the already reviewed launch bytes delivered by a local launcher.
fn native_manifest_review_digest(mut reviewed: impl std::io::Read) -> Result<String, String> {
    use std::io::Read;

    let limit = grant_document::MAX_MANIFEST_BYTES;
    let mut bytes = Vec::new();
    reviewed.by_ref().take(limit as u64 + 1).read_to_end(&mut bytes).map_err(|error| error.to_string())?;
    if bytes.len() > limit {
        return Err("reviewed launch manifest exceeds its byte limit".into());
    }
    proof_digest::bytes(&bytes).map_err(|error| error.to_string())
}

pub fn build_native_with_review(input: &std::path::Path, output: &std::path::Path, target: &str, measure: bool,
    manifest: Option<&std::path::Path>, expected_manifest: Option<&str>, frozen_packages: bool,
) -> Result<(), String> {
    #[cfg(witchy_native_host)]
    if native::matches_target(target) {
        return native::build::build_native(input, output, measure, manifest, expected_manifest, frozen_packages, None);
    }
    let _ = (input, output, measure, manifest, expected_manifest, frozen_packages);
    Err(format!("W0401: {target} requires witchyc built for that host"))
}

/// Build a project admitted by the installed launcher. A local checkout must
/// appear in the consumer's policy even when its code is outside the call graph.
pub fn build_native_reviewed_project(
    input: &std::path::Path, output: &std::path::Path, target: &str, measure: bool,
    manifest: &std::path::Path, reviewed: impl std::io::Read, frozen_packages: bool,
) -> Result<(), String> {
    let digest = native_manifest_review_digest(reviewed)?;
    #[cfg(witchy_native_host)]
    if native::matches_target(target) {
        let checkouts = if frozen_packages { None } else { Some(files::CheckoutReview::read(input)?) };
        return native::build::build_native(
            input, output, measure, Some(manifest), Some(&digest), frozen_packages, checkouts.as_ref(),
        );
    }
    let _ = (input, output, measure, manifest, digest, frozen_packages);
    Err(format!("W0401: {target} requires witchyc built for that host"))
}

/// `source_goals` are those `proof_reach` selected; `left_out` is its account of the rest, for the report.
fn verify_build(syntax: &crate::ast::Program, source: &str, source_goals: proof_body::Prepared,
    session: Option<&mut proof_session::Session>, left_out: &str, selected: Option<&mut proof::SelectedProofs<'_>>) -> Result<proof::Checked, Diagnostic> {
    let mut refusal = proof::Refusal::default();
    // A refused build's explanation probes take helpers started beside the refused one.
    let _spares = proof_session::Spares::open();
    match proof::check_prepared(syntax, source, source_goals, session, &mut refusal, selected) {
        Ok(mut proofs) => { proofs.fresh.push_str(left_out); Ok(proofs) }
        Err(mut error) => {
            // Placed at the first function whose proof failed, which the explanation names.
            if let Some((at, message)) = proof::explain(syntax, source, refusal) && error.span == (0..0) {
                error.span = at;
                error.message = message;
            }
            Err(error)
        }
    }
}

/// Inspect actual checked operations. This private debug representation is not
/// an interchange format, bytecode input, or proof-admission evidence.
pub fn inspect(source: &str) -> Result<String, Diagnostic> { wasm::inspect_modules(source, &[]) }
/// Compile a bounded source file, then atomically replace the output module.
/// Refusal never changes the old output. This does not publish proof admission.
pub fn build(input: &std::path::Path, output: &std::path::Path) -> Result<(), String> {
    wasm::build::build(input, output, wasm::build::Request::Module).map(|_| ())
}

/// Atomically publish a module and return its scalar checker coverage receipt.
pub fn build_report(input: &std::path::Path, output: &std::path::Path) -> Result<String, String> {
    let mut report = String::new();
    wasm::build::build(input, output, wasm::build::Request::Report(&mut report))?;
    Ok(report)
}

pub fn build_with_reviewed_input_key(input: &std::path::Path, output: &std::path::Path, key: &str) -> Result<(), String> {
    wasm::build::build(input, output, wasm::build::Request::Reviewed(key)).map(|_| ())
}

pub fn build_measured(
    input: &std::path::Path,
    output: &std::path::Path,
) -> Result<Measurements, String> {
    // wasm-measure includes the cost of generating the full checker receipt.
    wasm::build::build(input, output, wasm::build::Request::Report(&mut String::new()))
}

/// Each reachable function's capabilities, from the checked source (src/compiler/caps.rs).
/// `wasm-caps --by-file`: the same, per file of the program (caps.rs `by_file`).
pub fn caps_by_file(input: &std::path::Path) -> Result<String, String> {
    let (source, parts) = files::read_bundle(input)?;
    let (logical, main_parameters) = checked_bundle(&source, &parts)?;
    Ok(caps::by_file(&files::uses(&logical, main_parameters, &parts, &here())))
}
/// `wasm-caps --policy POLICY PROGRAM`: the violations of a per-file authority policy (caps.rs
/// `check_policy`); an empty list means the program fits it.
pub fn caps_policy(policy: &std::path::Path, input: &std::path::Path) -> Result<Vec<String>, String> {
    let (source, parts) = files::read_bundle(input)?;
    caps_policy_of(policy, &source, &parts)
}
/// `caps_policy` for a bundle already read.
fn caps_policy_of(policy: &std::path::Path, source: &str, parts: &[files::Part]) -> Result<Vec<String>, String> {
    let text = std::fs::read_to_string(policy).map_err(|e| format!("{}: {e}", policy.display()))?;
    let (logical, main_parameters) = checked_bundle(source, parts)?;
    // A policy names files from where it is kept, wherever the check runs from.
    let base = beside(policy);
    let mut violations = caps::check_policy(&files::uses(&logical, main_parameters, &parts, &base), &text)?;
    violations.extend(caps::check_digests(&files::digests(parts, &base)?, &text)?);
    Ok(violations)
}
/// What `witchyc review` is asked for.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Review { Show, Draft, Accept }

/// `witchyc review`: a native program against the policy beside it, judged as its build judges
/// it, and with `frozen` every file of each locked package, imported or not. `Show` is what each
/// file uses and what does not fit; `Draft` a policy the program fits now; `Accept` the policy
/// with its digests set to this code, and only if the program then fits. Returns the text and the
/// violations. Nothing is written: the caller owns the policy.
pub fn review(input: &std::path::Path, mode: Review, frozen: bool) -> Result<(String, Vec<String>), String> {
    let target = crate::parser::Target::native_host().ok_or("review needs a supported native compiler host")?;
    let read = if frozen { files::BuildInput::read_frozen } else { files::BuildInput::read };
    let snapshot = read(input)?;
    let (source, parts) = (&snapshot.source, &snapshot.parts);
    let (checked, _) = compiler_session::analyze_target(source, &files::starts(parts), target)
        .map_err(|e| files::render(source, parts, &e))?;
    let (logical, main_parameters) = for_caps(checked, source, parts);
    let base = beside(input);
    let uses = files::uses(&logical, main_parameters, parts, &base);
    let releases = if frozen { Some(files::frozen_release_digests(input)?) } else { None };
    let digests = files::merge_release_digests(files::digests(parts, &base)?, releases.as_deref())?;
    if mode == Review::Draft { return Ok((caps::draft_for_author(&uses, &digests)?, Vec::new())); }
    let path = input.with_extension("policy");
    let Some(policy) = &snapshot.policy else {
        return Ok((caps::by_file(&uses), vec![format!("{} is missing", path.display())]));
    };
    if mode == Review::Accept { return caps::accept(&uses, &digests, policy); }
    let mut violations = caps::check_policy(&uses, policy)?;
    violations.extend(caps::check_digests(&digests, policy)?);
    if let Some(releases) = &releases {
        for found in caps::check_release_digests(releases, policy)? { if !violations.contains(&found) { violations.push(found); } }
    }
    Ok((caps::by_file(&uses), violations))
}
/// `program-key FILE`: a name for the native program this compiler would build here from FILE,
/// and the target. It covers this compiler and all that the build reads.
pub fn program_key(input: &std::path::Path) -> Result<(String, &'static str), String> {
    let snapshot = files::BuildInput::read(input)?;
    let sources = files::input_key(&snapshot.parts, snapshot.policy.as_deref(), None)?;
    let compiler = build_identity::build_identity().map_err(|e| e.to_string())?;
    let named = format!("witchy.program.v1\n{compiler}\n{}\n{sources}\n", native::TARGET);
    Ok((proof_digest::pin(named.as_bytes()).map_err(|e| e.to_string())?, native::TARGET))
}
/// The directory a file is in (`.` for a bare name).
fn beside(path: &std::path::Path) -> std::path::PathBuf {
    match path.parent() { Some(dir) if !dir.as_os_str().is_empty() => dir.to_path_buf(), _ => std::path::PathBuf::from(".") }
}
fn here() -> std::path::PathBuf { std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from(".")) }
/// `wasm-caps --repin POLICY PROGRAM`: each `; digest` of the policy set to the code its line
/// covers now, written back; the lines that changed.
pub fn caps_repin(policy: &std::path::Path, input: &std::path::Path) -> Result<Vec<String>, String> {
    let text = std::fs::read_to_string(policy).map_err(|e| format!("{}: {e}", policy.display()))?;
    let (_, parts) = files::read_bundle(input)?;
    let (pinned, changed) = caps::repin(&files::digests(&parts, &beside(policy))?, &files::legacy_digests(&parts, &beside(policy))?, &text)?;
    if !changed.is_empty() { std::fs::write(policy, pinned).map_err(|e| format!("{}: {e}", policy.display()))?; }
    Ok(changed)
}
/// `wasm-caps --draft-policy PROGRAM`: a policy the program fits now (caps.rs `draft_policy`).
pub fn caps_draft_policy(input: &std::path::Path) -> Result<String, String> {
    let (source, parts) = files::read_bundle(input)?;
    let (logical, main_parameters) = checked_bundle(&source, &parts)?;
    // Drafted to be kept beside the program, as `PROGRAM.policy`, which every build then applies.
    let base = beside(input);
    caps::draft_policy(&files::uses(&logical, main_parameters, &parts, &base), &files::digests(&parts, &base)?)
}
pub fn caps_file(input: &std::path::Path) -> Result<String, String> {
    let (logical, main_parameters) = checked_for_caps(input)?;
    Ok(caps::report(&logical, main_parameters))
}

/// `wasm-grants`: the engine's flags for a grant document checked against `main`
/// (grant_document.rs); with the review and warnings, or why the document does not fit.
pub fn grants_file(input: &std::path::Path, document: &std::path::Path) -> Result<(Vec<String>, Vec<String>, Vec<String>), Vec<String>> {
    grants_file_with_pin(input, document, None, None)
}

#[derive(PartialEq, Eq)]
struct GrantDocumentInput {
    text: String,
    base: std::path::PathBuf,
}

const MAX_GRANT_DOCUMENT_BYTES: usize = 32 << 20;

fn read_grant_document(document: &std::path::Path) -> Result<GrantDocumentInput, String> {
    let failure = |error| format!("{}: {error}", document.display());
    let resolved = std::fs::canonicalize(document).map_err(failure)?;
    let bytes = read_control_bytes(&resolved, MAX_GRANT_DOCUMENT_BYTES, "a grant document", true)?;
    let text = String::from_utf8(bytes).map_err(|error| format!("{}: {error}", document.display()))?;
    Ok(GrantDocumentInput { text, base: beside(&resolved) })
}

/// Check the same bytes and relative-path base the launcher captured.
pub fn grants_file_with_pin(input: &std::path::Path, document: &std::path::Path, pin: Option<&str>,
    expected_base: Option<&std::path::Path>,
) -> Result<(Vec<String>, Vec<String>, Vec<String>), Vec<String>> {
    grants_file_review(input, document, pin, expected_base, false).map(|(flags, review, warnings, _)| (flags, review, warnings))
}

pub fn grants_file_review(input: &std::path::Path, document: &std::path::Path, pin: Option<&str>,
    expected_base: Option<&std::path::Path>, include_key: bool,
) -> Result<(Vec<String>, Vec<String>, Vec<String>, Option<String>), Vec<String>> {
    let (source, parts) = files::read_bundle(input).map_err(|e| vec![e])?;
    let (checked, _) = wasm::analyze(&source, &files::starts(&parts))
        .map_err(|e| vec![files::render(&source, &parts, &e)])?;
    let grant = read_grant_document(document).map_err(|e| vec![e])?;
    if let Some(base) = expected_base && base != grant.base {
        return Err(vec![format!("{}: grant document directory changed before review", document.display())]);
    }
    if let Some(expected) = pin {
        if !proof_digest::is_pin(expected) {
            return Err(vec!["invalid grant document SHA-384 pin".into()]);
        }
        let actual = proof_digest::pin(grant.text.as_bytes()).map_err(|e| vec![e.to_string()])?;
        if actual != expected {
            return Err(vec![format!("{}: grant document changed before review", document.display())]);
        }
    }
    let (flags, review, warnings) = grants_checked(&checked.syntax, document, &grant.text, &grant.base)?;
    let key = if include_key {
        let policy = compiler_session::optional_text(&input.with_extension("policy")).map_err(|e| vec![e])?;
        let binding = compiler_session::binding().map_err(|e| vec![e])?;
        Some(files::input_key(&parts, policy.as_deref(), binding.as_deref()).map_err(|e| vec![e])?)
    } else { None };
    Ok((flags, review, warnings, key))
}
fn grants_checked(syntax: &crate::ast::Program, document: &std::path::Path, text: &str, base: &std::path::Path) -> Result<(Vec<String>, Vec<String>, Vec<String>), Vec<String>> {
    let parsed = grant_document::parse(text).map_err(|e| vec![format!("{}: {e}", document.display())])?;
    let parameters = grant_parameters(syntax)?;
    let granted = grant_document::check(&parsed, &parameters, base)?;
    Ok((granted.flags, granted.review, granted.warnings))
}

/// A launch manifest checked against the checked program's `main`: the plan a native
/// executable embeds (grant_document/launch.rs). `digest` is the manifest's SHA-256.
pub(super) fn launch_plan_checked(syntax: &crate::ast::Program, text: &str, digest: &str) -> Result<grant_document::LaunchPlan, Vec<String>> {
    let parsed = grant_document::parse(text).map_err(|e| vec![format!("launch manifest: {e}")])?;
    grant_document::launch_plan(&parsed, &grant_parameters(syntax)?, digest)
}

/// The manifest's UTF-8 text and its digest, from one bounded regular-file read.
pub(super) fn read_manifest(path: &std::path::Path) -> Result<(String, String), String> {
    let text = String::from_utf8(read_manifest_bytes(path)?)
        .map_err(|_| format!("{}: a launch manifest is UTF-8", path.display()))?;
    let digest = proof_digest::bytes(text.as_bytes()).map_err(|e| e.to_string())?;
    Ok((text, digest))
}

fn read_manifest_bytes(path: &std::path::Path) -> Result<Vec<u8>, String> {
    read_control_bytes(path, grant_document::MAX_MANIFEST_BYTES, "a launch manifest", false)
}

fn read_control_bytes(path: &std::path::Path, limit: usize, kind: &str, nofollow: bool) -> Result<Vec<u8>, String> {
    use std::io::Read;
    let report = |error| format!("{}: {error}", path.display());
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // Inspect the object only after opening it, without waiting for a writer.
        let flags = libc::O_NONBLOCK | if nofollow { libc::O_NOFOLLOW } else { 0 };
        options.custom_flags(flags);
    }
    #[cfg(not(unix))]
    let _ = nofollow;
    observed::kind(path);
    let file = options.open(path).map_err(report)?;
    let before = file.metadata().map_err(report)?;
    if !before.is_file() {
        return Err(format!("{}: {kind} is a regular file", path.display()));
    }
    if before.len() > limit as u64 {
        return Err(format!("{}: {kind} is at most {} KiB", path.display(), limit / 1024));
    }
    let mut bytes = Vec::new();
    (&file).take(before.len() + 1).read_to_end(&mut bytes).map_err(report)?;
    let after = file.metadata().map_err(report)?;
    if bytes.len() as u64 != before.len() || before.modified().ok() != after.modified().ok() {
        return Err(format!("{}: {kind} changed while being read", path.display()));
    }
    observed::contents(path, Some(&bytes));
    Ok(bytes)
}

/// `witchyc native-plan FILE MANIFEST`: the launch plan a manifest-bound native executable of
/// FILE would embed, as review lines (sources and limits, never a resolved value).
pub fn native_plan_file(input: &std::path::Path, manifest: &std::path::Path) -> Result<Vec<String>, Vec<String>> {
    native_plan_file_with_digest(input, manifest, None)
}

pub fn native_plan_file_with_digest(input: &std::path::Path, manifest: &std::path::Path, expected_manifest: Option<&str>) -> Result<Vec<String>, Vec<String>> {
    let target = crate::parser::Target::native_host()
        .ok_or_else(|| vec!["native-plan requires a macOS or Linux target".into()])?;
    let (source, parts) = files::read_bundle(input).map_err(|e| vec![e])?;
    let (checked, _) = compiler_session::analyze_target(&source, &files::starts(&parts), target)
        .map_err(|e| vec![files::render(&source, &parts, &e)])?;
    let (text, digest) = read_manifest(manifest).map_err(|e| vec![e])?;
    if let Some(expected) = expected_manifest && digest != expected {
        return Err(vec!["launch manifest changed before review".into()]);
    }
    Ok(launch_plan_checked(&checked.syntax, &text, &digest)?.review)
}

/// `main`'s grantable parameters, by name and rendered type, with the grantable capabilities
/// built at its top.
fn grant_parameters(syntax: &crate::ast::Program) -> Result<Vec<grant_document::Parameter>, Vec<String>> {
    use crate::ast::{Declaration, Expression, Statement};
    let main = syntax.declarations.iter().find_map(|d| match d { Declaration::Function(f) if f.name == "main" => Some(f), _ => None }).ok_or_else(|| vec!["the program has no main".to_string()])?;
    let mut parameters: Vec<grant_document::Parameter> = main.parameters.iter().filter(|(n, _)| n != "#grants")
        .map(|(name, ty)| grant_document::Parameter { name: name.clone(), ty: ty.render(), grantable: false }).collect();
    // The grantable capabilities, built at main's top (parser/grants.rs).
    for statement in &main.body {
        let Statement::Bind { name, value, .. } = statement else { break };
        let Expression::Call(callee, _) = &value.kind else { break };
        let Expression::Name(called) = &callee.kind else { break };
        let Some(ty) = called.strip_prefix("#grant_") else { break };
        parameters.push(grant_document::Parameter { name: name.clone(), ty: ty.split('@').next().unwrap_or(ty).to_string(), grantable: true });
    }
    Ok(parameters)
}

/// Report the traps of each reachable function from the specialized logical program.
/// The report does not run the proof checker.
pub fn traps_file(input: &std::path::Path) -> Result<String, String> {
    let (source, parts) = files::read_bundle(input)?;
    let render = |e: Diagnostic| files::render(&source, &parts, &e);
    let syntax = parse_modules(&source, &files::starts(&parts)).map_err(render)?;
    let logical = check::program(&syntax).map_err(render)?;
    // As `wasm-checked` would emit it, which it does only once these goals are proved.
    let prepared = source_vc::prepare_with_sites(&logical).map_err(render)?;
    let mut proved = prepared.proved_arithmetic;
    proved.retain(|d| d & scalar_vc::UNREACHABLE_PROVED == 0);
    let plan = instances::prepare(logical).map_err(render)?;
    Ok(traps::report(&plan, &proved, &prepared.proved_sites, |name| {
        if let Some(rest) = name.strip_prefix("Closure") && let Some((offset, method)) = rest.split_once('.')
            && let Ok(at) = offset.parse::<usize>() && let Some(line) = files::line_of(&source, &parts, at) {
            return format!("a closure at {line}.{method}");
        }
        name
    }))
}

/// `caps_file` as JSON, for tools.
pub fn caps_json_file(input: &std::path::Path) -> Result<String, String> {
    let (logical, main_parameters) = checked_for_caps(input)?;
    Ok(caps::json(&logical, main_parameters))
}

/// How the authority of `new` differs from `old`, and whether it widened.
pub fn caps_diff_files(old: &std::path::Path, new: &std::path::Path) -> Result<(String, bool), String> {
    let (before, before_main) = checked_for_caps(old)?;
    let (after, after_main) = checked_for_caps(new)?;
    Ok(caps::diff(&caps::footprint(&before, before_main), &caps::footprint(&after, after_main)))
}

fn checked_for_caps(input: &std::path::Path) -> Result<(logical_body::Program, usize), String> {
    let (source, parts) = files::read_bundle(input)?;
    checked_bundle(&source, &parts)
}
/// `checked_for_caps` of a bundle already read: a build checks its policy against the very
/// text it compiles (automated review: reading the files again could judge other bytes).
fn checked_bundle(source: &str, parts: &[files::Part]) -> Result<(logical_body::Program, usize), String> {
    // With each file's bounds, as a build parses it: privacy and qualified names depend on them.
    let (checked, _) = wasm::analyze(source, &files::starts(parts)).map_err(|e| files::render(source, parts, &e))?;
    Ok(for_caps(checked, source, parts))
}
/// A checked program and its grant, with each closure named by where it is written.
fn for_caps(checked: std::sync::Arc<compiler_session::CheckedSource>, source: &str, parts: &[files::Part]) -> (logical_body::Program, usize) {
    let (syntax,mut logical) = checked.into_parts();
    let main_parameters = caps::main_grant(&syntax);
    // A closure is reported by where it is written (`a closure (at main.wy:12:9)`), not by the
    // byte offset its record is named by.
    // Its record is renamed the same way, so a method reached through it (`WitchyOnce0.call_once`
    // given that record) is found by name (review: closures run by `race` were missing).
    let mut records = Vec::new();
    for f in &mut logical.functions {
        if let Some(rest) = f.name.strip_prefix("Closure#") && let Some((offset, method)) = rest.split_once('.')
            && let Ok(at) = offset.parse::<usize>() && let Some(line) = files::line_of(&source, &parts, at) {
            // With its column: two closures on one line are two records.
            let column = source.get(..at).map_or(0, |before| at - before.rfind('\n').map_or(0, |newline| newline + 1)) + 1;
            let line = format!("{line}:{column}");
            records.push((format!("Closure#{offset}"), format!("Closure#{line}")));
            f.name = format!("Closure#{line}.{method}");
        }
    }
    // And its impls, which are found by the record's name: the closure's own `call` holds what
    // the type parameters of the function it is written in are given (until 2026-12-09 the
    // impls kept the old name, and a closure generic over such a parameter reported nothing).
    for (old, new) in records { logical.types.rename_record(&old, &new); logical.impls.rename_owner(&old, &new); }
    (logical, main_parameters)
}

/// `witchyc emit-core FILE`: each function of the program's own files in the core language of
/// the Lean reference model, with the compiler's loan verdict (check/core_emit.rs).
pub fn emit_core_file(input: &std::path::Path) -> Result<String, String> {
    let (source, parts) = files::read_bundle(input)?;
    Ok(check::core_emit::emit(&source, &files::starts(&parts), &files::standard_files(&parts)))
}

pub fn inspect_file(input: &std::path::Path) -> Result<String, String> {
    let (source, parts) = files::read_bundle(input)?;
    wasm::inspect_modules(&source, &files::starts(&parts)).map_err(|e| files::render(&source, &parts, &e))
}

#[cfg(test)]
mod record_tests;
#[cfg(test)]
mod record_post_tests;
#[cfg(test)]
mod record_take_tests;

/// Explicit nonpublishing experiment. The default compiler never constructs this backend.
/// Bounded input lines: check REQUEST_ID EXPECTED_SOURCE_SHA256. First refusal stops the session.
pub fn diagnostic_loop(path: &std::path::Path) -> Result<(), String> {
    diagnostic_session_loop(path, proof_session::Session::default())
}
/// Explicit owner-disciplined private-generation experiment; never portable publication.
pub fn diagnostic_trusted_generation_loop(path: &std::path::Path, expected: &str) -> Result<(), String> {
    let session = proof_session::Session::trusted_generation(expected).map_err(|e| format!("{}: {}", e.code, e.message))?;
    diagnostic_session_loop(path, session)
}
/// Isolated nonpublishing body-interface reuse; current caller and unused proofs remain fresh.
pub fn diagnostic_body_interface_loop(path: &std::path::Path, expected: &str) -> Result<(), String> {
    let session = proof_session::Session::body_generation(expected).map_err(|e| format!("{}: {}", e.code, e.message))?;
    diagnostic_session_loop(path, session)
}
fn diagnostic_session_loop(path: &std::path::Path, mut session: proof_session::Session) -> Result<(), String> {
    use std::io::{BufRead, Read, Write};
    let mut input = std::io::stdin().lock();
    let mut output = std::io::stdout().lock();
    loop {
        let mut line = String::new();
        let count = input.by_ref().take(257).read_line(&mut line).map_err(|_| "diagnostic input I/O")?;
        if count == 0 { return session.finish().map_err(|e| format!("{}: {}", e.code, e.message)); }
        if count > 256 || !line.ends_with('\n') { return Err("diagnostic request line exceeds bound or is truncated".into()); }
        let parts = line.split_whitespace().collect::<Vec<_>>();
        let ["check", id, expected] = parts.as_slice() else { return Err("expected check REQUEST_ID SOURCE_SHA256".into()); };
        if id.is_empty() || id.len() > 64 || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
            || expected.len() != 64 || !expected.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
            return Err("diagnostic request identity refused".into());
        }
        let read_start = Instant::now();
        let (source, parts) = files::read_bundle(path)?;
        let read_ns = read_start.elapsed().as_nanos();
        let source_id = proof_digest::bytes(source.as_bytes()).map_err(|_| "diagnostic source identity I/O")?;
        if source_id != *expected { return Err("diagnostic source differs from expected identity".into()); }
        session.request(id, &source_id);
        let (wasm, report, mut measurements) = compile_backend(&source, &files::starts(&parts), Some(&mut session))
            .map_err(|e| format!("{} {:?}: {}", e.code, e.span, e.message))?;
        measurements.read_ns = read_ns;
        let after = files::read_source(path)?;
        if proof_digest::bytes(after.as_bytes()).map_err(|_| "diagnostic source recheck I/O")? != source_id {
            return Err("diagnostic source changed during check".into());
        }
        let wasm_id = proof_digest::bytes(&wasm).map_err(|_| "diagnostic Wasm identity I/O")?;
        session.validate_idle().map_err(|e| format!("{}: {}", e.code, e.message))?;
        let mode = session.mode();
        let trust = session.trust_fields();
        writeln!(output, "{{\"schema\":\"witchy.compiler.session.diagnostic.v1\",\"mode\":\"{mode}\"{trust},\"request_id\":\"{id}\",\"source_sha256\":\"{source_id}\",\"wasm_sha256\":\"{wasm_id}\",\"native_helper_used\":{},\"check\":{report},\"measurements\":{}}}", measurements.lean_invocations != 0, measurements.json())
            .map_err(|_| "diagnostic output I/O")?;
        output.flush().map_err(|_| "diagnostic output flush I/O")?;
    }
}

/// Read-only content identity; this grants no proof or immutability authority.
pub fn toolchain_identity(root: &std::path::Path, bootstrap_source: bool) -> Result<String, String> {
    if !root.is_absolute() { return Err("toolchain identity requires an absolute SDK root".into()); }
    let root = root.canonicalize().map_err(|_| "toolchain root identity I/O refused")?;
    let (domain, identity) = if bootstrap_source {
        proof_digest::tree_identity(&root, true)
    } else {
        proof_digest::installation_identity(&root)
    }.map_err(|_| "toolchain content identity I/O refused")?;
    Ok(format!("{{\"algorithm\":\"sha256\",\"domain\":\"{domain}\",\"hex\":\"{identity}\"}}"))
}

#[cfg(test)]
mod record_ownership_tests;


pub(crate) fn resident_analysis_active() -> bool {
    compiler_session::active()
}

