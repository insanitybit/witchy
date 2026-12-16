//! Prepare the compiler's own library using normal checking and admission.
//! Each root is checked with its real imports. Combining all the modules into
//! a single program could alter name resolution and exceed the bundle limits.
mod archive;
mod pack;
pub(super) use archive::proof;
pub(crate) use archive::{Library, select, trace};
pub use archive::{install_standard_library, standard_library_image, standard_library_info};

use super::{
    compiler_session, files, proof, proof_cache, proof_digest, proof_session, source_vc,
    verify_build,
};
use crate::{diagnostic::Diagnostic, parser::Target};
use std::collections::BTreeMap;

pub(crate) fn digest(input: &[u8]) -> Option<String> {
    proof_digest::bytes(input).ok()
}

fn checker() -> Result<proof_session::Session, String> {
    let display = |e| files::display(&e);
    let session = proof_session::Session::publishing()
        .map_err(display)?
        .ok_or("precompile-stdlib requires WITCHY_WASM_READY_BINDING")?;
    if std::env::var_os("WITCHY_PROOF_CACHE").is_none()
        || proof_cache::Cache::configured(session.cache_identity())
            .map_err(display)?
            .is_none()
    {
        return Err("precompile-stdlib requires a private WITCHY_PROOF_CACHE".into());
    }
    Ok(session)
}

fn verify(
    checked: &compiler_session::CheckedSource,
    source: &str,
    session: &mut proof_session::Session,
    records: &mut BTreeMap<String, String>,
) -> Result<usize, Diagnostic> {
    // No executable reachability filter. Clients still resolve their complete
    // obligations and select matches by audited Lean text and checker identity.
    let goals = source_vc::prepare_with_sites(&checked.logical)?;
    let selected = proof::resolve(
        &checked.syntax,
        goals.goals.clone(),
        &mut Default::default(),
    )?;
    let proofs = verify_build(&checked.syntax, source, goals, Some(session), "", None)?;
    session.validate_publication()?;
    session.finish()?;
    if let Some(cache) = proof_cache::Cache::configured(session.cache_identity())? {
        cache.export_library(&selected, records)?;
    }
    Ok(proofs.invocations)
}
