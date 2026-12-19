//! Validate an imported prefix against the actual application's declarations.
//! Headers run for the complete program. Their type numbering, implementation
//! sets and signatures are inputs to body checking even for private imports.
use super::*;
use crate::image::{Section, Shift, Writer};
use crate::{compiler::standard, image::Image};
use std::cell::RefCell;

#[derive(Default, witchy_library_image::Image)]
pub(in crate::compiler::check) struct Reads {
    names: BTreeSet<String>,
    imports: BTreeSet<String>,
}

/// Include *failed* lookups. An extra free function or a module qualifier
/// introduced by the client can change a formerly successful resolution.
pub(in crate::compiler::check) struct Signatures<'a> {
    pub(super) items: &'a BTreeMap<String, Signature>,
    pub(super) reads: Option<&'a RefCell<Reads>>,
}

impl<'a> Signatures<'a> {
    pub(in crate::compiler::check) fn recording(&self) -> bool { self.reads.is_some() }
    pub(in crate::compiler::check) fn observe(&self, key: &str) {
        if let Some(reads) = self.reads {
            reads.borrow_mut().names.insert(key.to_owned());
        }
    }
    pub(in crate::compiler::check) fn qualifier(&self, key: &str) {
        if let Some(reads) = self.reads {
            reads.borrow_mut().imports.insert(key.to_owned());
        }
    }
    pub(in crate::compiler::check) fn get(&self, key: &str) -> Option<&'a Signature> {
        self.observe(key);
        self.items.get(key)
    }
    pub(in crate::compiler::check) fn contains_key(&self, key: &str) -> bool {
        self.get(key).is_some()
    }
    // Bulk reads are by already resolved definition ID, or used to format
    // refusals. Method lookup only considers qualified names, all in the key.
    pub(in crate::compiler::check) fn iter(
        &self,
    ) -> impl Iterator<Item = (&'a String, &'a Signature)> + 'a {
        self.items.iter()
    }
    pub(in crate::compiler::check) fn values(&self) -> impl Iterator<Item = &'a Signature> + 'a {
        self.items.values()
    }
    pub(in crate::compiler::check) fn implementations(
        &self,
        owner: &str,
        method: &str,
    ) -> impl Iterator<Item = (&'a String, &'a Signature)> + 'a {
        crate::compiler::methods::implementations(self.items, owner, method)
    }
}

impl std::ops::Index<&str> for Signatures<'_> {
    type Output = Signature;
    fn index(&self, key: &str) -> &Signature {
        self.observe(key);
        &self.items[key]
    }
}

// Include the complete prefix, with exact spans and every input to a
// Checker. Only plain client functions nobody looked up may vary. Their
// headers, bodies and effects are still checked in the application.
struct Context<'a> {
    program: &'a a::Program,
    layouts: &'a mut Types,
    signatures: &'a BTreeMap<String, Signature>,
    reach: &'a Reach,
    impls: &'a Impls,
}

impl Context<'_> {
    fn key(&mut self, count: usize, reads: &Reads) -> Option<(Vec<String>, Shift)> {
        let program = self.program;
        let home = program.starts.len().checked_sub(1)? as u32;
        if home == 0
            || !program.test_members.is_empty()
            || program.test_adapter.is_some()
            || !program.test_edges.is_empty()
            || program.test_reporter.is_some()
            || !program.coverage_modules.is_empty()
            || !program.test_cases.is_empty()
            || !program.deferred_generators.is_empty()
            || self.reach.standard(home)
            || !(0..home).all(|module| self.reach.standard(module))
        {
            return None;
        }
        let first = program
            .declarations
            .get(..count)?
            .iter()
            .filter(|d| matches!(d, a::Declaration::Function(_)))
            .count() as u32;
        let free = |key: &str, sig: &Signature| {
            let bare = key.split_once('@').map_or(key, |(name, _)| name);
            sig.module == home
                && bare.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
                && !reads.names.contains(key)
                && !reads.names.contains(bare)
        };
        let mut next = first;
        for d in program.declarations.get(count..)? {
            if let a::Declaration::Function(f) = d {
                let sig = self.signatures.get(&f.name)?;
                if !free(&f.name, sig) {
                    break;
                }
                if sig.definition.0 != next || !sig.generics.is_empty() {
                    return None;
                }
                next += 1;
            }
        }
        let extra = (next - first).checked_sub(1)?;
        let shift = Shift {
            first: first + 1,
            extra,
            limit: self.signatures.len() as u32 - extra,
        };
        let mut keys = Vec::new();
        let mut bytes = Writer::default();
        bytes.shift = shift;
        let mut part = |bytes: &mut Writer| -> Option<()> {
            if bytes.invalid {
                return None;
            }
            keys.push(standard::digest(bytes)?);
            bytes.clear();
            Some(())
        };
        for d in program.declarations.get(..count)? {
            d.encode(&mut bytes);
        }
        part(&mut bytes)?;
        program.starts.encode(&mut bytes);
        program.pointer_width.encode(&mut bytes);
        program.packages.encode(&mut bytes);
        program.private.encode(&mut bytes);
        program.proof_views.encode(&mut bytes);
        program.capabilities.encode(&mut bytes);
        program.grantable.encode(&mut bytes);
        program.generators.encode(&mut bytes);
        program.key_roots.encode(&mut bytes);
        program.immovable.encode(&mut bytes);
        program.worker_limits.encode(&mut bytes);
        program.unmoved.encode(&mut bytes);
        program.inline_generators.encode(&mut bytes);
        program.derived.encode(&mut bytes);
        for (file, name, to) in &program.imports {
            if *file != home || reads.imports.contains(name) {
                file.encode(&mut bytes);
                name.encode(&mut bytes);
                to.encode(&mut bytes);
            }
        }
        part(&mut bytes)?;
        self.layouts.library_key(&mut bytes);
        part(&mut bytes)?;
        let mut reach = self.reach.clone();
        // The importing file's direct edges are only used when checking
        // a declaration in it. All library imports are part of the key.
        *reach.direct.get_mut(home as usize)? = 0;
        reach.encode(&mut bytes);
        self.impls.encode(&mut bytes);
        part(&mut bytes)?;
        shift.first.encode(&mut bytes);
        shift.limit.encode(&mut bytes);
        for (key, sig) in self.signatures {
            if (first..next).contains(&sig.definition.0) {
                continue;
            }
            key.encode(&mut bytes);
            // A signature's source position is only used to explain
            // refusals. The actual declaration table is never replaced.
            if sig.definition.0 >= next {
                let mut sig = sig.clone();
                sig.at = 0;
                sig.encode(&mut bytes);
            } else {
                sig.encode(&mut bytes);
            }
        }
        part(&mut bytes)?;
        Some((keys, shift))
    }
}

impl BodyCache {
    pub(in crate::compiler) fn preparing() -> Self {
        Self {
            library_reads: Some(RefCell::default()),
            ..Self::default()
        }
    }
    pub(in crate::compiler) fn image(&mut self) -> Option<(Vec<u8>, Section)> {
        let saved = self.saved.as_deref_mut()?;
        let env = saved.environment.as_mut()?;
        let index = saved.entry.index;
        let context = &mut Context {
            program: &saved.input,
            layouts: &mut env.layouts,
            signatures: &env.signatures,
            reach: &env.reach,
            impls: &env.impls,
        };
        let reads = self.library_reads.as_ref()?.borrow();
        let (key, shift) = context.key(index, &reads)?;
        if shift.extra != 0 {
            return None;
        }
        let mut guard = Writer::default();
        env.layouts.library_shape().encode(&mut guard);
        index.encode(&mut guard);
        reads.encode(&mut guard);
        key.encode(&mut guard);
        let mut out = Writer::section();
        saved.entry.encode(&mut out);
        saved.functions.encode(&mut out);
        saved.effects.encode(&mut out);
        Some((guard.bytes(), out.finish()))
    }
}

pub(super) struct Restored {
    pub(super) literal_prefix: usize,
    pub(super) boundary: Boundary,
    pub(super) functions: Vec<Function>,
    pub(super) effects: Vec<crate::compiler::effects::Facts>,
}

pub(super) fn restore(
    library: &standard::Library,
    program: &a::Program,
    layouts: &mut Types,
    signatures: &BTreeMap<String, Signature>,
    reach: &Reach,
    impls: &Impls,
) -> Option<Restored> {
    if program.starts.last() != Some(&library.end) {
        return None;
    }
    let mut bytes = library.guard()?;
    if <[usize; 8]>::decode(&mut bytes)? != layouts.library_shape() {
        standard::trace(|| "body miss (different layout counts)".into());
        return None;
    }
    let index = usize::decode(&mut bytes)?;
    let reads = Reads::decode(&mut bytes)?;
    let expected = Vec::<String>::decode(&mut bytes)?;
    let (key, shift) = Context {
        program,
        layouts,
        signatures,
        reach,
        impls,
    }
    .key(index, &reads)?;
    if key != expected {
        standard::trace(|| {
            format!(
                "body miss {:?}",
                ["declarations", "metadata", "layouts", "reach", "signatures"]
                    .into_iter()
                    .enumerate()
                    .filter_map(|(i, label)| (key.get(i) != expected.get(i)).then_some(label))
                    .collect::<Vec<_>>()
            )
        });
        return None;
    }
    if !bytes.is_empty() {
        return None;
    }
    let section = library.checked()?;
    let mut bytes = section.reader();
    bytes.shift = shift;
    let mut boundary = Boundary::decode(&mut bytes)?;
    let functions = Vec::<Function>::decode(&mut bytes)?;
    let effects = Vec::<crate::compiler::effects::Facts>::decode(&mut bytes)?;
    if !bytes.is_empty()
        || index != boundary.index
        || functions.len() != boundary.functions
        || effects.len() != functions.len()
    {
        return None;
    }
    let literal_prefix = boundary.layouts.use_header_positions(layouts)?;
    standard::trace(|| format!("restored {} checked bodies", functions.len()));
    Some(Restored {
        literal_prefix,
        boundary,
        functions,
        effects,
    })
}
