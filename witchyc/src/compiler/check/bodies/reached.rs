//! Which standard-library bodies a build checks: those its program reaches (docs/decisions.md,
//! "Checking only the library a program reaches", 2026-12-19).
//!
//! The program's own files are checked whole, reached or not. A library file is checked with the
//! compiler that ships it, whole, by the packaging of the library and by the test suite, so what
//! a build needs of one of its functions is the signature, and the body only where something
//! will run it or read it. A body is checked once a checked body calls it or a clause reads it.
//! A call to a trait's method names every function of that method's name, since any may answer
//! it, as `proof_reach.rs` and the capability report read such a call.
//!
//! Fails closed: the functions left are marked `unchecked`, and instance planning, the proofs
//! and the capability report refuse one if they come to it.
use super::*;
use crate::compiler::effects::Facts;

pub(super) struct Waiting {
    /// Per declaration: a library function not checked unless it is named.
    pub(super) slots: Vec<bool>,
    /// The declaration of each definition.
    declared: Vec<Option<usize>>,
    /// The library's functions by method name, for a call to a trait's method.
    methods: BTreeMap<String, Vec<usize>>,
    /// The specializations of a function (`name$case$types`), by its declaration.
    cases: BTreeMap<usize, Vec<usize>>,
    /// The trait methods, by definition: the method's name.
    required: BTreeMap<u32, String>,
    ready: std::collections::BTreeSet<usize>,
}

impl Waiting {
    /// `None` for a program with no library file: there is nothing to leave.
    pub(super) fn new(source: &str, program: &a::Program, signatures: &BTreeMap<String, Signature>,
        opaque: impl Fn(&a::Declaration) -> bool,
    ) -> Option<Self> {
        let standard = crate::compiler::proof_reach::standard_files(source, program);
        if !standard.contains(&true) { return None; }
        let views: BTreeSet<u32> = program.proof_views.keys().copied().collect();
        let mut waiting = Self { slots: vec![false; program.declarations.len()], declared: vec![None; signatures.len()],
            methods: BTreeMap::new(), cases: BTreeMap::new(), required: BTreeMap::new(), ready: Default::default() };
        let mut by_name = BTreeMap::new();
        let mut cases = Vec::new();
        for (slot, declaration) in program.declarations.iter().enumerate() {
            let a::Declaration::Function(f) = declaration else { continue };
            let Some(sig) = signatures.get(&f.name) else { continue };
            let definition = sig.definition.0;
            if let Some(at) = waiting.declared.get_mut(definition as usize) { *at = Some(slot); }
            let method = f.name.split_once('.').map(|(_, method)| method.split('#').next().unwrap_or(method));
            if f.required {
                if let Some(method) = method { waiting.required.insert(definition, method.to_owned()); }
                continue;
            }
            // A constant is evaluated whether or not it is read, a `nopanic fn` is emitted to be
            // held to its promise, and a proof view is read by every type that uses it.
            if !standard.get(f.module as usize).copied().unwrap_or(false) || f.name.starts_with("#constant")
                || f.nopanic.is_some() || f.tailrec.is_some() || views.contains(&definition) || opaque(declaration) { continue; }
            waiting.slots[slot] = true;
            by_name.insert(f.name.as_str(), slot);
            if let Some(method) = method { waiting.methods.entry(method.to_owned()).or_default().push(slot); }
            if let Some((base, _)) = f.name.split_once("$case$") { cases.push((base, slot)); }
        }
        for (base, slot) in cases {
            match by_name.get(base) {
                Some(&base) => waiting.cases.entry(base).or_default().push(slot),
                // Its fallback is checked whatever is reached, so it is too.
                None => waiting.slots[slot] = false,
            }
        }
        Some(waiting)
    }

    /// What a checked body calls, and what its clauses read.
    pub(super) fn named(&mut self, definitions: impl IntoIterator<Item = FunctionId>) {
        for definition in definitions {
            if let Some(method) = self.required.remove(&definition.0) {
                for slot in self.methods.remove(&method).unwrap_or_default() { self.reach(slot); }
            } else if let Some(Some(slot)) = self.declared.get(definition.0 as usize) { self.reach(*slot); }
        }
    }
    fn reach(&mut self, slot: usize) {
        if !std::mem::replace(&mut self.slots[slot], false) { return; }
        self.ready.insert(slot);
        for case in self.cases.remove(&slot).unwrap_or_default() { self.reach(case); }
    }

    /// The next body to check, in the order the library declares them.
    pub(super) fn next(&mut self) -> Option<usize> { self.ready.pop_first() }

    /// The functions nothing named: their signatures, with no body.
    pub(super) fn left<'a>(&'a self, program: &'a a::Program, signatures: &'a BTreeMap<String, Signature>) -> impl Iterator<Item = (Function, Facts)> + 'a {
        program.declarations.iter().zip(&self.slots).filter(|(_, waiting)| **waiting).filter_map(|(declaration, _)| {
            let a::Declaration::Function(f) = declaration else { return None };
            let sig = &signatures[&f.name];
            let function = Function {
                const_fn: f.const_fn, derived: f.derived, definition: sig.definition, type_parameters: type_parameters(sig), outputs: outputs(sig), scalar_premises: None, calls: Vec::new(), contract: None,
                name: f.name.clone(), checked_nodes: 0, checks: 0, params: sig.params.clone(), result: sig.result,
                locals: Vec::new(), local_names: BTreeMap::new(), body: Vec::new().into(), addressed: BTreeSet::new(), element_limits: Vec::new(), layout_arms: None,
                steps: BTreeSet::new(), overwrites: BTreeSet::new(), call_spans: Vec::new(), span: (f.span.start, f.span.end),
                required: false, unchecked: true, nopanic: None, tailrec: None, module: f.module, pure: f.pure, suspends: f.suspends,
            };
            let facts = Facts::of(f, &sig.predicates);
            Some((function, facts))
        })
    }
}

/// A function's type parameters, as its checked form lists them.
pub(super) fn outputs(sig: &Signature) -> Option<std::sync::Arc<Vec<crate::compiler::impls::Associated>>> {
    (!sig.projections.is_empty()).then(|| sig.projections.clone().into())
}

pub(super) fn type_parameters(sig: &Signature) -> Vec<TypeParameter> {
    sig.generics.iter().enumerate().map(|(index, name)| TypeParameter {
        projected: name.contains('.'),
        ty: Ty::Param { owner: sig.definition, index: index as u32 }, name: name.clone(),
        family: match crate::parser::const_generics::scalar_bound(&sig.bounds[index]) {
            Some("U64") => ParameterFamily::ConstU64,
            Some("Bool") => ParameterFamily::ConstBool,
            _ if sig.any[index] => ParameterFamily::AnyStorage,
            _ => ParameterFamily::CopyStorage,
        },
        work: sig.bounds[index].iter().any(|b| crate::compiler::methods::once_bound(b)),
        bounded: !sig.bounds[index].is_empty(),
        calls: sig.bounds[index].iter().any(|b| crate::compiler::methods::call_bound(b)),
    }).collect()
}

/// Something came to a library function whose body this build did not check.
pub(in crate::compiler) fn unchecked_body(f: &Function) -> Diagnostic {
    error(format!("`{}` was not checked, though this program reaches it: this is a fault in the compiler", f.name))
}

#[cfg(test)]
mod tests {
    use crate::{compiler::{compiler_session, files, instances, source_vc, parse_modules}, parser::Target};

    fn bundle(name: &str, program: &str) -> (String, Vec<usize>) {
        let root = std::env::temp_dir().join(format!("witchy-reached-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("main.wy"), program).unwrap();
        let bundle = files::read_bundle(&root.join("main.wy"));
        let _ = std::fs::remove_dir_all(&root);
        let (source, parts) = bundle.unwrap();
        let starts = files::starts(&parts);
        (source, starts)
    }

    /// A build leaves library bodies unchecked because they are checked here: every function of
    /// every shipped module, for both targets, with its goals formed and its instances planned.
    #[test]
    fn every_library_body_is_checked_whole() {
        let targets: Vec<Target> = [Some(Target::Wasm), Target::native_host()].into_iter().flatten().collect();
        // The widest closures first, and none whose modules those have: a module is checked in
        // its own scope, whoever imports it.
        let mut clients: Vec<_> = files::STANDARD.iter().map(|(file, _)| (*file, files::standard_client(file).unwrap())).collect();
        clients.sort_by_key(|(_, (_, starts))| std::cmp::Reverse(starts.len()));
        let mut seen = std::collections::BTreeSet::new();
        clients.retain(|(_, (source, starts))| {
            let body = |text: &str| text.lines().filter(|l| !l.starts_with("import ")).collect::<Vec<_>>().join("\n");
            starts.windows(2).fold(false, |new, at| seen.insert(body(&source[at[0]..at[1]])) | new)
        });
        let next = std::sync::atomic::AtomicUsize::new(0);
        std::thread::scope(|scope| for _ in 0..4 {
            std::thread::Builder::new().stack_size(64 << 20).spawn_scoped(scope, || loop {
                let Some((file, (source, starts))) = clients.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed)) else { break };
                for &target in &targets {
                    let (checked, _) = compiler_session::analyze_target(source, starts, target).unwrap_or_else(|e| panic!("{file}: {e:?}"));
                    let (_, logical) = checked.into_parts();
                    assert!(logical.functions.iter().all(|f| !f.unchecked), "{file}");
                    source_vc::prepare_with_sites(&logical).unwrap_or_else(|e| panic!("{file}: {e:?}"));
                    instances::prepare(logical).unwrap_or_else(|e| panic!("{file}: {e:?}"));
                }
            }).unwrap();
        });
    }

    const CLIENT: &str = "import vec
import hashmap

fn unused(allocator: &Allocator):
    let Ok(made): Vec<U64> = Vec.with_capacity(allocator, 4) else Err(e):
        return
    made.close()

fn main(console: Console<Write>):
    console.print_int(1)
";

    #[test]
    fn a_build_checks_what_the_program_names_and_nothing_else() {
        let (source, starts) = bundle("names", CLIENT);
        let (checked, _) = compiler_session::analyze_reached(&source, &starts, Target::Wasm).unwrap();
        let unchecked = |name: &str| checked.logical.functions.iter().find(|f| f.name == name).unwrap_or_else(|| panic!("{name}")).unchecked;
        // The program's own functions are checked whether or not `main` calls them, with what they call.
        for name in ["main", "unused", "Vec.with_capacity", "Vec.close"] { assert!(!unchecked(name), "{name}"); }
        for name in ["Vec.reserve_mut", "HashMap.insert"] { assert!(unchecked(name), "{name}"); }
        // Everything is in its place: a definition is its function's position.
        assert!(checked.logical.functions.iter().enumerate().all(|(i, f)| f.definition.0 as usize == i));
    }

    #[test]
    fn demand_order_keeps_effects_with_the_declaring_function() {
        let client = CLIENT.replace("fn unused", "fn quiet_value() -> U64 noalloc noblock noreentry:\n    return 42\n\nfn unused");
        let (source, starts) = bundle("ordering", &client);
        let (checked, _) = compiler_session::analyze_reached(&source, &starts, Target::Wasm).unwrap();
        let program = &checked.logical;
        assert_eq!(program.functions.len(), program.effects.len());
        for name in ["quiet_value", "unused", "main"] {
            let f = program.functions.iter().find(|f| f.name == name).unwrap();
            assert_eq!(program.effects[f.definition.0 as usize].excludes != 0, name == "quiet_value");
        }
    }

    #[test]
    fn a_refusal_in_the_programs_own_code_does_not_wait_for_a_call() {
        let (source, starts) = bundle("own", &CLIENT.replace("    made.close()\n", "    made.close()\n    made.close()\n"));
        let reached = compiler_session::analyze_reached(&source, &starts, Target::Wasm).err().expect("a vector closed twice");
        assert_eq!(Some(reached), compiler_session::analyze_target(&source, &starts, Target::Wasm).err());
    }

    /// Nothing can run a body that was not checked: planning refuses it.
    #[test]
    fn planning_refuses_an_unchecked_body() {
        let (source, starts) = bundle("plan", CLIENT);
        let logical = |name: Option<&str>| {
            let mut logical = crate::compiler::check::program(&parse_modules(&source, &starts).unwrap()).unwrap();
            for f in &mut logical.functions { if Some(f.name.as_str()) == name { f.unchecked = true; } }
            logical
        };
        assert!(instances::prepare(logical(None)).is_ok());
        assert!(instances::prepare(logical(Some("HashMap.insert"))).is_ok());
        let refused = instances::prepare(logical(Some("Vec.with_capacity"))).err().expect("reached");
        assert!(refused.message.contains("`Vec.with_capacity` was not checked"), "{}", refused.message);
    }
}
