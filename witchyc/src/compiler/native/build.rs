//! Load, authorize, and publish a native executable from a checked source snapshot.

use crate::compiler::{
    files::{BuildInput, display, policy_gate, policy_gate_with_releases, render_build_refusal, starts},
    proof::{self, SelectedProofs}, proof_digest, proof_session, read_manifest, read_manifest_bytes,
};
use std::path::Path;

#[derive(Default)]
pub(in crate::compiler) struct Session {
    links: super::LinkSession,
    pub(super) code: super::code_cache::Cache,
    pub(super) parsed: crate::parser::Prefix,
    pub(super) bodies: crate::compiler::check::BodyCache,
}

pub(in crate::compiler) fn build_native(input: &Path, output: &Path, measure: bool, manifest: Option<&Path>, expected_manifest: Option<&str>, frozen_packages: bool, checkouts: Option<&super::super::files::CheckoutReview>) -> Result<(), String> {
    let mut session = proof_session::Session::publishing().map_err(|e| display(&e))?;
    let releases = std::cell::OnceCell::new();
    let current = |snapshot: &BuildInput| {
        if let Some(review) = checkouts {
            review.check_policy_snapshot(snapshot)?;
            review.check_current(input)?;
        }
        if !frozen_packages { return Ok(()); }
        let policy = snapshot.policy.as_deref().ok_or_else(|| {
            format!("{} is required to build frozen packages", input.with_extension("policy").display())
        })?;
        let digests = super::super::files::frozen_release_digests(input)?;
        if let Some(previous) = releases.get() {
            if previous != &digests { return Err("frozen packages changed during checking; output preserved".into()); }
            return Ok(());
        }
        let violations = super::super::caps::check_release_digests(&digests, policy)?;
        if !violations.is_empty() {
            return Err(format!("{} does not pin every file of the locked packages: {}",
                input.with_extension("policy").display(), violations.join("; ")));
        }
        let _ = releases.set(digests);
        Ok(())
    };
    let result = build_native_snapshot(input, output, None, session.as_mut(), true, manifest, expected_manifest, &current, frozen_packages, None);
    if result.is_err() && let Some(checker) = &mut session { checker.refuse(); }
    let times = result?;
    if measure { println!("{}", times.json()); }
    Ok(())
}

pub(in crate::compiler) fn build_native_in(input: &Path, output: &Path, expected: Option<&str>,
    session: Option<&mut proof_session::Session>, native: Option<&mut Session>,
    manifest: Option<&Path>, expected_manifest: Option<&str>,
) -> Result<super::Times, String> {
    build_native_snapshot(input, output, expected, session, false, manifest, expected_manifest, &|_| Ok(()), false, native)
}

/// The resident compiler's manifest-bound native build: `current` checks the request's input
/// key against the snapshot read, and again against the snapshot before publication.
pub(in crate::compiler) fn build_native_checked(input: &Path, output: &Path, session: Option<&mut proof_session::Session>,
    native: &mut Session, manifest: &Path, expected_manifest: &str, current: &dyn Fn(&BuildInput) -> Result<(), String>,
) -> Result<super::Times, String> {
    build_native_snapshot(input, output, None, session, true, Some(manifest), Some(expected_manifest), current, false, Some(native))
}

#[allow(clippy::too_many_arguments)]
fn build_native_snapshot(input: &Path, output: &Path, expected: Option<&str>,
    mut session: Option<&mut proof_session::Session>, finish: bool,
    manifest: Option<&Path>, expected_manifest: Option<&str>, current: &dyn Fn(&BuildInput) -> Result<(), String>,
    frozen_packages: bool, mut native: Option<&mut Session>,
) -> Result<super::Times, String> {
    let start = std::time::Instant::now();
    let read_input = if frozen_packages { BuildInput::read_frozen } else { BuildInput::read };
    let snapshot = read_input(input)?;
    current(&snapshot)?;
    if let Some(expected) = expected {
        let actual = proof_digest::bytes(snapshot.source.as_bytes()).map_err(|e| e.to_string())?;
        if actual != expected { return Err("build request source identity mismatch".into()); }
    }
    // The launch manifest is build input: read once, its bytes compared again before
    // publication, and its digest embedded in the plan (docs/native-trusted-executables.md).
    let launch = manifest.map(read_manifest).transpose()?;
    if let Some(expected) = expected_manifest && launch.as_ref().map(|(_, digest)| digest.as_str()) != Some(expected) {
        return Err("build request manifest identity mismatch".into());
    }
    // Refuse replacement of any input file, including an imported source.
    let existing = output.canonicalize();
    if let Ok(target) = &existing
        && (snapshot.parts.iter().any(|part| &part.identity == target)
            || input.with_extension("policy").canonicalize().ok().as_ref() == Some(target)
            || manifest.and_then(|m| m.canonicalize().ok()).as_ref() == Some(target))
    {
        return Err("source, policy, manifest and executable output must be different files".into());
    }
    let read = start.elapsed();
    let remote = if native.is_none() && finish {
        super::worker::request(input, existing.is_ok(), &snapshot, launch.as_ref(), session.as_deref_mut())
    } else { None };
    let (object, mut times) = match remote {
        Some(compiled) => compiled,
        None => super::compile(
            &snapshot.source, &starts(&snapshot.parts), session.as_deref_mut(), &policy_gate(input, &snapshot),
            launch.as_ref().map(|(text, digest)| super::Manifest { text, digest, test: None }),
            native.as_deref_mut(),
        ).map_err(|error| render_build_refusal(&snapshot.source, &snapshot.parts, &error))?,
    };
    times.read_ns = read.as_nanos();
    let c = super::super::files::c_sources(&snapshot.parts, &object.foreign_modules)?;
    // Only an explicit build-session pins the external linker. Independent
    // requests must each resolve their own driver and SDK.
    let links = native.filter(|_| !finish).map(|state| &state.links);
    let image = super::link(output, &object, &c, &mut times, links)?;
    let start = std::time::Instant::now();
    if let Some(checker) = &mut session {
        checker.validate_publication().map_err(|e| display(&e))?;
        if finish { checker.finish().map_err(|e| display(&e))?; }
    }
    times.proof_ns += start.elapsed().as_nanos();

    let start = std::time::Instant::now();
    let reread = read_input(input)?;
    if reread != snapshot {
        return Err("source or policy changed during checking; output preserved".into());
    }
    current(&reread)?;
    // Exact equality with the admitted manifest also preserves its UTF-8 and digest.
    if let (Some(path), Some((text, _))) = (manifest, &launch)
        && !read_manifest_bytes(path).is_ok_and(|now| now == text.as_bytes())
    {
        return Err("launch manifest changed during checking; output preserved".into());
    }
    image.publish(output)?;
    times.publish_ns = start.elapsed().as_nanos();
    Ok(times)
}

/// Check an adapter and optionally link an image. The enclosing private
/// suite directory is published only after the complete source snapshot is rechecked.
pub(in crate::compiler) fn build_test_image(
    input: &Path,
    output: Option<&Path>,
    source: &str,
    snapshot: &BuildInput,
    reviewed: std::sync::Arc<crate::compiler::compiler_session::CheckedSource>,
    manifest: &str,
    releases: Option<&[(String, String)]>,
    selected: Option<&mut SelectedProofs<'_>>,
    wanted: &dyn Fn(&crate::compiler::instances::Plan) -> Result<bool, String>,
) -> Result<(), String> {
    let digest = proof_digest::bytes(manifest.as_bytes()).map_err(|error| error.to_string())?;
    let gate = policy_gate_with_releases(input, snapshot, releases);
    let mut session = proof_session::Session::publishing().map_err(|error| display(&error))?;
    let result = (|| {
        let (checked, measured) =
            super::super::analyze_gated(source, session.as_mut(), Some(&gate), || Ok((reviewed, 0)))
                .map_err(|error| render_build_refusal(source, &snapshot.parts, &error))?;
        let (object, mut times) = super::compile_checked(
            source,
            checked,
            measured,
            session.as_mut(),
            Some(super::Manifest { text: manifest, digest: digest.as_str(), test: Some(wanted) }),
            selected, None,
        )
        .map_err(|error| render_build_refusal(source, &snapshot.parts, &error))?;
        let c = super::super::files::c_sources(&snapshot.parts, &object.foreign_modules)?;
        let output = output.filter(|_| !object.bytes.is_empty());
        let image = output.map(|output| super::link(output, &object, &c, &mut times, None)).transpose()?;
        if let Some(checker) = &mut session {
            checker.validate_publication().map_err(|error| display(&error))?;
            checker.finish().map_err(|error| display(&error))?;
        }
        if let Some((image, output)) = image.zip(output) { image.publish(output)?; }
        Ok(())
    })();
    if result.is_err() && let Some(checker) = &mut session {
        checker.refuse();
    }
    result
}

/// Check and lower the ordinary production program without linking an image.
/// The suite driver binds this exact snapshot to publication of the test image.
pub(in crate::compiler) fn check_test_production(
    input: &Path,
    snapshot: &BuildInput,
    library: bool,
    launch: Option<(&str, &str)>,
    releases: Option<&[(String, String)]>,
    selected: Option<&mut proof::SelectedProofs<'_>>,
) -> Result<(), String> {
    let mut offsets = starts(&snapshot.parts);
    let mut synthetic = String::new();
    let source = if library {
        // Keep the original modules, including the library's own import
        // edges and package list. The entry grants no synthetic authority.
        synthetic.push_str(&snapshot.source);
        synthetic.push('\n');
        offsets.push(synthetic.len());
        synthetic.push_str("fn main():\n    return\n");
        &synthetic
    } else {
        &snapshot.source
    };
    let target = crate::parser::Target::native_host().expect("supported native backend");
    let gate = policy_gate_with_releases(input, snapshot, releases);
    let mut session = proof_session::Session::publishing().map_err(|error| display(&error))?;
    let result = (|| {
        let (checked, measured) = super::super::analyze_gated(source, session.as_mut(), Some(&gate), || {
            super::super::compiler_session::analyze_target(source, &offsets, target)
        }).map_err(|error| render_build_refusal(source, &snapshot.parts, &error))?;
        super::compile_checked(source, checked, measured, session.as_mut(),
            launch.map(|(text, digest)| super::Manifest { text, digest, test: None }), selected, None)
            .map_err(|error| render_build_refusal(source, &snapshot.parts, &error))?;
        if let Some(checker) = &mut session {
            checker.validate_publication().map_err(|error| display(&error))?;
            checker.finish().map_err(|error| display(&error))?;
        }
        Ok(())
    })();
    if result.is_err() && let Some(checker) = &mut session { checker.refuse(); }
    result
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn native_publication_refuses_a_manifest_changed_after_linking() {
        use std::cell::Cell;

        let root = std::env::temp_dir().join(format!("witchy-native-manifest-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let input = root.join("main.wy");
        let manifest = root.join("main.grants.toml");
        let output = root.join("app");
        let original = b"[launch]\nversion = 1\n# a\n";
        fs::write(&input, "fn main(out: Console<Write>):\n    out.print_int(7)\n").unwrap();
        fs::write(&manifest, original).unwrap();
        fs::write(&output, b"prior executable").unwrap();
        let identity = proof_digest::bytes(original).unwrap();
        let rechecking = Cell::new(false);
        let result = build_native_checked(&input, &output, None, &mut Default::default(), &manifest, &identity, &|_| {
            if rechecking.replace(true) {
                fs::write(&manifest, b"[launch]\nversion = 1\n# b\n").map_err(|e| e.to_string())?;
            }
            Ok(())
        });
        let preserved = fs::read(&output).unwrap();
        fs::remove_dir_all(&root).unwrap();
        assert_eq!(result.err().as_deref(), Some("launch manifest changed during checking; output preserved"));
        assert_eq!(preserved, b"prior executable");
    }
}
