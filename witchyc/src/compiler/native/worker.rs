//! The optional resident compiler receives a bounded source bundle. It
//! has no request to open a path, prove a theorem, run a linker or publish.
//! The invoking CLI checks the resolved imports and each current proof
//! journal entry. Incomplete exchanges fall back to a full local build.
mod transport;
mod wire;

use super::{Manifest, NativeObject, Times, build, error};
use crate::compiler::{
    caps, check, compiler_session, files, proof, proof_cache, proof_digest, proof_measure,
    proof_session,
};
use std::{io, os::unix::net::UnixStream, path::Path, time::Instant};
use wire::{Frame, REQUEST, RESPONSE, check as require};

pub use transport::{enable, run};

const MAX_SOURCE: usize = 512 * 1024;
const MAX_MODULES: usize = 64;
const MAX_KEYS: usize = 8192;

fn unavailable<T>(_: T) -> io::Error {
    io::Error::other("build needs the local compiler")
}

pub(super) fn request(
    input: &Path,
    rebuilding: bool,
    snapshot: &files::BuildInput,
    launch: Option<&(String, String)>,
    mut checker: Option<&mut proof_session::Session>,
) -> Option<(NativeObject, Times)> {
    if snapshot.source.len() > MAX_SOURCE || snapshot.parts.len() > MAX_MODULES {
        return None;
    }
    let client = transport::client(rebuilding, snapshot.source.len())?;
    let stream = &client.stream;
    let mut request = Frame::new(b'B');
    request.text(&snapshot.source).ok()?;
    request.count(snapshot.parts.len()).ok()?;
    for part in &snapshot.parts {
        request.count(part.start).ok()?;
    }
    let binding = checker
        .as_deref()
        .and_then(proof_session::Session::cache_identity);
    request.text(binding.unwrap_or("")).ok()?;
    request.put(u32::from(launch.is_some()));
    if let Some((text, _)) = launch {
        request.text(text).ok()?;
    }
    request.put(u32::from(snapshot.policy.is_some()));
    if let Some(policy) = snapshot.policy.as_deref() {
        let parent = input
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        // The worker is told names, not which packages have C code: judge those here.
        if snapshot.parts.iter().any(files::Part::may_have_c) {
            return None;
        }
        let pins = files::digests(&snapshot.parts, parent).ok()?;
        if !caps::check_digests(&pins, policy).ok()?.is_empty() {
            return None;
        }
        request.text(policy).ok()?;
        for (name, _) in pins {
            request.text(&name).ok()?;
        }
    }
    request.send(stream, REQUEST).ok()?;
    authorize_modules(stream, snapshot).ok()?;
    let goals = authorize_proofs(stream, binding).ok()?;
    let (object, times) = receive_object(stream, client.pid, goals).ok()?;
    if goals != 0 {
        let checker = checker.as_mut()?;
        let identity = proof_digest::bytes(snapshot.source.as_bytes()).ok()?;
        checker.request("build", &identity);
        checker.note_cached_proofs();
    }
    Some((object, times))
}

fn authorize_modules(stream: &UnixStream, snapshot: &files::BuildInput) -> io::Result<()> {
    let frame = Frame::receive(stream, REQUEST)?;
    let mut fields = frame.open(b'I')?;
    let mut imports = Vec::new();
    for _ in 0..fields.count(65536)? {
        imports.push((
            fields.number()?,
            fields.text()?.to_owned(),
            fields.number()?,
        ));
    }
    let mut roots = Vec::new();
    for _ in 0..fields.count(65536)? {
        roots.push((fields.text()?.to_owned(), fields.number()?));
    }
    fields.end()?;
    files::check_modules(&snapshot.parts, &imports, &roots).map_err(unavailable)?;
    Frame::new(b'G').send(stream, 1)
}

fn authorize_proofs(stream: &UnixStream, binding: Option<&str>) -> io::Result<usize> {
    let frame = Frame::receive(stream, REQUEST)?;
    let mut fields = frame.open(b'P')?;
    let goals = fields.count(MAX_KEYS)?;
    if goals != 0 {
        let cache = proof_cache::Cache::configured(binding)
            .map_err(unavailable)?
            .ok_or_else(|| unavailable("no proof cache"))?;
        for _ in 0..goals {
            let key = fields.text()?;
            require(matches!(
                cache.find_key(key.to_owned()).map_err(unavailable)?,
                proof_cache::Found::Accepted(_)
            ))?;
        }
    }
    fields.end()?;
    Frame::new(b'V').send(stream, 1)?;
    Ok(goals)
}

fn receive_object(
    stream: &UnixStream,
    pid: u32,
    goals: usize,
) -> io::Result<(NativeObject, Times)> {
    let frame = Frame::receive(stream, RESPONSE)?;
    let mut fields = frame.open(b'O')?;
    let object = NativeObject {
        requires_aws_lc: fields.count(1)? != 0,
        foreign: fields.count(1)? != 0,
        foreign_modules: (0..fields.count(MAX_MODULES)?).map(|_| fields.number()).collect::<io::Result<_>>()?,
        bytes: fields.field()?.to_vec(),
    };
    let times = Times {
        worker: pid,
        parse_ns: fields.time()?,
        check_ns: fields.time()?,
        vc_ns: fields.time()?,
        proof_ns: fields.time()?,
        plan_ns: fields.time()?,
        lower_ns: fields.time()?,
        codegen_ns: fields.time()?,
        object_ns: fields.time()?,
        functions: fields.number()? as usize,
        reused_functions: fields.number()? as usize,
        reused_bodies: fields.number()? as usize,
        reused_object: fields.count(1)? != 0,
        proof: proof_measure::Measurements {
            selected_goals: goals,
            goal_resolution_ns: fields.time()?,
            module_build_ns: fields.time()?,
            statement_bytes: fields.number()? as usize,
            checked_nodes: fields.number()? as usize,
            ..Default::default()
        },
        ..Default::default()
    };
    fields.end()?;
    Ok((object, times))
}

#[derive(Default)]
struct State {
    native: build::Session,
    keys: proof_cache::KeyMemo,
    last: Option<Box<Previous>>,
}

// A single byte-exact input, object and the questions the client must
// answer on every invocation. No permission or proof answers are saved.
// Keep manifest and policy checks on the full path even for repeat builds.
struct Previous {
    request: Frame,
    imports: Frame,
    goals: Frame,
    object: NativeObject,
    bodies: usize,
    functions: usize,
    statement_bytes: usize,
    nodes: usize,
}

fn ask(stream: &UnixStream, query: &Frame, answer: u8) -> io::Result<()> {
    query.send(stream, REQUEST)?;
    Frame::receive(stream, 1)?.open(answer)?.end()
}

impl Previous {
    fn repeat(&self, stream: &UnixStream) -> io::Result<()> {
        let phase = Instant::now();
        ask(stream, &self.imports, b'G')?;
        let check_ns = phase.elapsed().as_nanos();
        let phase = Instant::now();
        ask(stream, &self.goals, b'V')?;
        let proof_ns = phase.elapsed().as_nanos();
        send_object(
            stream,
            &self.object,
            &Times {
                check_ns,
                proof_ns,
                functions: self.functions,
                reused_functions: self.functions,
                reused_bodies: self.bodies,
                reused_object: true,
                proof: proof_measure::Measurements {
                    statement_bytes: self.statement_bytes,
                    checked_nodes: self.nodes,
                    ..Default::default()
                },
                ..Default::default()
            },
        )
    }
}

impl State {
    /// Work the last caller need not wait for, and the next would: free the last build's
    /// values, and copy what is saved of the parsed library for the next build to use up.
    fn prepare(&mut self) {
        crate::compiler::later::sweep();
        crate::lexer::copy_prefix();
        self.native.parsed.copy();
    }

    fn build(&mut self, stream: &UnixStream) -> io::Result<()> {
        let frame = Frame::receive(stream, REQUEST)?;
        if let Some(last) = &self.last
            && last.request == frame
        {
            return last.repeat(stream);
        }
        self.last = None;
        let mut fields = frame.open(b'B')?;
        let source = fields.text()?;
        require(source.len() <= MAX_SOURCE)?;
        let mut modules = Vec::new();
        for _ in 0..fields.count(MAX_MODULES)? {
            let start = fields.count(source.len())?;
            require(
                source.is_char_boundary(start) && modules.last().is_none_or(|&prev| prev <= start),
            )?;
            modules.push(start);
        }
        require(modules.first() == Some(&0))?;
        let binding = fields.text()?;
        let digest;
        let manifest = if fields.count(1)? != 0 {
            let text = fields.text()?;
            digest = proof_digest::bytes(text.as_bytes())?;
            Some(Manifest {
                text,
                digest: &digest,
                test: None,
            })
        } else {
            None
        };
        let policy = if fields.count(1)? != 0 {
            let policy = fields.text()?;
            let mut names = Vec::with_capacity(modules.len());
            for _ in &modules {
                names.push(fields.text()?.to_owned());
            }
            Some((policy, names))
        } else {
            None
        };
        fields.end()?;
        let keep = manifest.is_none() && policy.is_none();
        let imports = std::cell::OnceCell::new();
        let mut questions = None;
        let mut bodies = 0;
        let _ = check::later_refusals();
        let (result, diagnostics) = compiler_session::capture_diagnostics(|| {
            let gate = |syntax: &crate::ast::Program,
                        logical: &crate::compiler::logical_body::Program| {
                if let Some((policy, names)) = &policy {
                    let uses = caps::file_uses(logical, caps::main_grant(syntax), names);
                    if !caps::check_policy(&uses, policy)?.is_empty() {
                        return Err("policy refusal".to_owned());
                    }
                }
                let query = module_query(syntax).map_err(|e| e.to_string())?;
                ask(stream, &query, b'G').map_err(|e| e.to_string())?;
                let _ = imports.set(query);
                Ok(())
            };
            let (checked, measured) =
                super::analyze(source, &modules, None, &gate, Some(&mut self.native))?;
            bodies = checked.logical.functions.len();
            super::compile_with(
                source,
                checked,
                measured,
                manifest,
                Some(&mut self.native.code),
                |syntax, prepared, _| {
                    let start = Instant::now();
                    let mut times = proof_measure::Measurements::default();
                    let goals = proof::resolve(syntax, prepared.goals, &mut times)?;
                    times.goal_resolution_ns = start.elapsed().as_nanos();
                    let start = Instant::now();
                    let mut keys = Frame::new(b'P');
                    if goals.len() > MAX_KEYS || (!goals.is_empty() && binding.len() != 64) {
                        return Err(error("requires a local proof check"));
                    }
                    keys.count(goals.len()).map_err(error)?;
                    for goal in &goals {
                        let key = proof_cache::Cache::worker_key(binding, goal, &mut self.keys)?;
                        keys.text(&key).map_err(error)?;
                    }
                    // The client looks these up while the code is generated. Its answer is
                    // read before the object is sent, and it takes no object until it has
                    // found every one.
                    keys.send(stream, REQUEST).map_err(error)?;
                    questions = Some(keys);
                    times.module_build_ns = start.elapsed().as_nanos();
                    Ok((0, times))
                },
            )
        });
        // A diagnostic must be rendered by the caller against its live paths.
        require(diagnostics.is_empty())?;
        let (object, mut times) = result.map_err(|_| unavailable("refused"))?;
        Frame::receive(stream, 1)?.open(b'V')?.end()?;
        times.reused_bodies = self.native.bodies.reused();
        send_object(stream, &object, &times)?;
        if keep
            && object.bytes.len() <= 1024 * 1024
            && let (Some(imports), Some(goals)) = (imports.into_inner(), questions)
        {
            self.last = Some(Box::new(Previous {
                request: frame,
                imports,
                goals,
                object,
                bodies,
                functions: times.functions,
                statement_bytes: times.proof.statement_bytes,
                nodes: times.proof.checked_nodes,
            }));
        }
        Ok(())
    }
}

fn module_query(syntax: &crate::ast::Program) -> io::Result<Frame> {
    let mut message = Frame::new(b'I');
    message.count(syntax.imports.len())?;
    for (from, name, to) in &syntax.imports {
        message.put(*from);
        message.text(name)?;
        message.put(*to);
    }
    message.count(syntax.key_roots.len())?;
    for (name, module) in &syntax.key_roots {
        message.text(name)?;
        message.put(*module);
    }
    Ok(message)
}

fn send_object(stream: &UnixStream, object: &NativeObject, times: &Times) -> io::Result<()> {
    require(object.bytes.len() <= RESPONSE)?;
    let mut message = Frame::new(b'O');
    message.put(u32::from(object.requires_aws_lc));
    message.put(u32::from(object.foreign));
    message.count(object.foreign_modules.len())?;
    for module in &object.foreign_modules { message.put(*module); }
    message.field(&object.bytes)?;
    for ns in [
        times.parse_ns,
        times.check_ns,
        times.vc_ns,
        times.proof_ns,
        times.plan_ns,
        times.lower_ns,
        times.codegen_ns,
        times.object_ns,
    ] {
        message.time(ns)?;
    }
    message.count(times.functions)?;
    message.count(times.reused_functions)?;
    message.count(times.reused_bodies)?;
    message.put(u32::from(times.reused_object));
    message.time(times.proof.goal_resolution_ns)?;
    message.time(times.proof.module_build_ns)?;
    message.count(times.proof.statement_bytes)?;
    message.count(times.proof.checked_nodes)?;
    message.send(stream, RESPONSE)
}

#[cfg(test)]
mod tests;
