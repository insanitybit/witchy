//! Load, authorize, and publish a WebAssembly build from a checked source snapshot.

use crate::compiler::{
    Measurements, compiler_session, proof_digest, proof_session,
    files::{BuildInput, display, input_key, policy_gate, publish, render_build_refusal, starts},
};
use std::{fs, path::Path};

pub(in crate::compiler) enum Request<'a> {
    Module,
    Reviewed(&'a str),
    Report(&'a mut String),
}

pub(in crate::compiler) fn build(input: &Path, output: &Path, request: Request) -> Result<Measurements, String> {
    let mut session = proof_session::Session::publishing().map_err(|e| display(&e))?;
    let result = match request {
        Request::Reviewed(key) => build_reviewed(input, output, key, session.as_mut()),
        Request::Module => build_in(input, output, None, session.as_mut(), true, None),
        Request::Report(report) => build_in(input, output, None, session.as_mut(), true, Some(report)),
    };
    if result.is_err() { if let Some(session) = &mut session { session.refuse(); } }
    result
}

pub(in crate::compiler) fn check_package(input: &Path) -> Result<(), String> {
    let snapshot = BuildInput::read(input)?;
    let gate = policy_gate(input, &snapshot);
    let mut session = proof_session::Session::publishing().map_err(|e| display(&e))?;
    let result = (|| {
        super::check_package_bundle(&snapshot.source, &starts(&snapshot.parts), session.as_mut(), &gate)
            .map_err(|e| render_build_refusal(&snapshot.source, &snapshot.parts, &e))?;
        if let Some(checker) = &mut session {
            checker.validate_publication().map_err(|e| display(&e))?;
            checker.finish().map_err(|e| display(&e))?;
        }
        if BuildInput::read(input)? != snapshot {
            return Err("source or policy changed during package checking".into());
        }
        Ok(())
    })();
    if result.is_err() { if let Some(session) = &mut session { session.refuse(); } }
    result
}

fn build_reviewed(input: &Path, output: &Path, key: &str, session: Option<&mut proof_session::Session>) -> Result<Measurements, String> {
    let start = std::time::Instant::now();
    let snapshot = BuildInput::read(input)?;
    let binding = compiler_session::binding()?;
    if input_key(&snapshot.parts, snapshot.policy.as_deref(), binding.as_deref())? != key {
        return Err("compiler inputs changed after grant review; output preserved".into());
    }
    build_loaded(input, output, None, session, true, start, &snapshot, None, &|| {
        if compiler_session::binding()? != binding {
            return Err("proof toolchain changed after grant review; output preserved".into());
        }
        Ok(())
    })
}
pub(in crate::compiler) fn build_in(input: &Path, output: &Path, expected: Option<&str>, session: Option<&mut proof_session::Session>, finish: bool,
    report: Option<&mut String>) -> Result<Measurements, String> {
    let start = std::time::Instant::now();
    let snapshot = BuildInput::read(input)?;
    publish_image(input, output, expected, session, finish, start, &snapshot, None, &|| Ok(()), &snapshot.source, None, report)
}

pub(in crate::compiler) fn build_loaded(input: &Path, output: &Path, expected: Option<&str>, session: Option<&mut proof_session::Session>, finish: bool,
    start: std::time::Instant, snapshot: &BuildInput, reviewed: Option<std::sync::Arc<compiler_session::CheckedSource>>, validate: &dyn Fn() -> Result<(), String>) -> Result<Measurements, String> {
    publish_image(input, output, expected, session, finish, start, snapshot, reviewed, validate, &snapshot.source, None, None)
}

pub(in crate::compiler) fn build_image(input: &Path, output: &Path, expected: Option<&str>, session: Option<&mut proof_session::Session>, finish: bool,
    start: std::time::Instant, snapshot: &BuildInput, reviewed: Option<std::sync::Arc<compiler_session::CheckedSource>>, validate: &dyn Fn() -> Result<(), String>,
    source: &str, test: Option<(&Path, &[u8])>) -> Result<(String, Measurements), String> {
    let mut report = String::new();
    let measurements = publish_image(input, output, expected, session, finish, start, snapshot, reviewed, validate, source, test, Some(&mut report))?;
    Ok((report, measurements))
}

fn publish_image(input: &Path, output: &Path, expected: Option<&str>, mut session: Option<&mut proof_session::Session>, finish: bool,
    start: std::time::Instant, snapshot: &BuildInput, reviewed: Option<std::sync::Arc<compiler_session::CheckedSource>>, validate: &dyn Fn() -> Result<(), String>,
    source: &str, test: Option<(&Path, &[u8])>, mut report: Option<&mut String>) -> Result<Measurements, String> {
    let parts = &snapshot.parts;
    let gate = policy_gate(input, snapshot);
    if let (Ok(input), Ok(output)) = (fs::canonicalize(input), fs::canonicalize(output)) {
        if input == output { return Err("source and module output must be different files".into()); }
    }
    // Keep the existing proof-free ordinary build independent of the platform SHA provider.
    let source_id = if test.is_some() || expected.is_some() || session.as_ref().is_some_and(|s| s.production()) {
        Some(proof_digest::bytes(source.as_bytes()).map_err(|e| e.to_string())?)
    } else { None };
    if expected.is_some() && expected != source_id.as_deref() { return Err("source differs from requested identity".into()); }
    let read_ns = start.elapsed().as_nanos();
    let (mut bytes, mut measurements) = super::compile_gated(source, &starts(parts), session.as_deref_mut(), Some(&gate), reviewed, report.as_deref_mut()).map_err(|e| render_build_refusal(source, parts, &e))?;
    measurements.read_ns = read_ns;
    if let Some(checker) = session.as_deref_mut() {
        checker.validate_publication().map_err(|e| display(&e))?;
        if finish { checker.finish().map_err(|e| display(&e))?; }
    }
    // Compare full source bytes, not mtime; publication describes this exact snapshot.

    if let Some((_, section)) = test { bytes.extend_from_slice(section); }
    if let Some(source_id) = source_id {
        let wasm_id = proof_digest::bytes(&bytes).map_err(|e| e.to_string())?;
        if let Some(report) = report {
            use std::fmt::Write;
            assert_eq!(report.pop(), Some('}'), "checker JSON");
            write!(report, ",\"source_sha256\":\"{source_id}\",\"wasm_sha256\":\"{wasm_id}\"}}").unwrap();
        }
    }
    let start = std::time::Instant::now();
    if &BuildInput::read_under(input, test.map(|(root, _)| root))? != snapshot { return Err("source or policy changed during checking; output preserved".into()); }
    validate()?;
    publish(output, &bytes).map_err(|e| format!("{}: {e}", output.display()))?;
    measurements.publish_ns = start.elapsed().as_nanos();
    Ok(measurements)
}
