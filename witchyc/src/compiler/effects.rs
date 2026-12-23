//! Fixed effect summaries. The `suspend` effect (docs/design-async.md): which functions may pause their task.
//!
//! Each function gets a summary: whether it may pause whatever its type arguments are, and
//! which methods of its own type parameters it calls that may (`(parameter, trait method)`).
//! A generic body is summarized once, against its bounds: `fn copy<R: Read>(r: &mut R)`
//! pauses exactly when `R`'s `read_some` does, and the summary says so without looking at any
//! type `copy` is later used with. A call substitutes the callee's summary; a call of a trait
//! method on a known type is a call of that type's method. Recursion is a fixed point, from
//! "pauses nowhere" up.
//!
//! Where a summary comes from: a function declared `-> T suspends` may pause. A trait method
//! declared `suspends` lets its implementations pause; one that is not refuses an
//! implementation that may. Checked here:
//! - a `pub` function that may pause whatever its type arguments says `suspends`;
//! - an implementation pauses only where its trait method allows;
//! - a type parameter bound `nosuspend` is given only a type whose methods never pause;
//! - no call in a `nosuspend:` block may pause.
//!
//! Allocation, blocking and reentry use the same dependencies when their
//! source promises are present. Recheck the concrete call graph after selection.
use super::logical_body::*;
use crate::diagnostic::Diagnostic;
use std::collections::{BTreeMap, BTreeSet};

#[cfg(test)]
mod schedule_evidence;

type Result<T> = std::result::Result<T, Diagnostic>;

/// What the check reads of each function, from its source.
#[derive(Clone, Debug, Default)]
#[derive(witchy_library_image::Image)]
pub(super) struct Facts {
    pub suspends: bool,
    pub excludes: u8,
    pub callbacks: Vec<(u32, u8, String, Vec<Ty>)>,
    pub public: bool,
    pub nosuspend: Vec<bool>,
    pub quiet: Vec<(usize, usize)>,
    /// The function states a contract (`requires`, `ensures`).
    pub contracted: bool,
    pub sites: Vec<(CallEdge, (usize, usize))>,
}

impl Facts {
    /// The generated view method copies the trait signature. Its body
    /// enumerates today's implementers, which cannot strengthen the
    /// promise to a caller of the interface. Associated constants have
    /// no receiver and static extension helpers have their own owner.
    pub(super) fn interface_flags(&self, f: &Function) -> Option<u8> {
        (f.name.starts_with("Dyn#") && matches!(f.params.first(), Some(Ty::Borrow { .. })))
            .then_some(!self.excludes & 7)
    }

    pub(super) fn of(f: &crate::ast::Function, predicates: &[super::impls::Predicate]) -> Self {
        let callbacks = f.callback_effects.iter().map(|(name, flags)| {
            let i = f.generics.iter().position(|n| n == name).expect("lifted callback parameter");
            let bound = predicates.iter().find(|p| {
                matches!(p.receiver, Ty::Param { index, .. } if index as usize == i)
                    && (p.name.starts_with("WitchyFn") || p.name.starts_with("WitchyOnce"))
            }).expect("function parameter has a call bound");
            let method = if bound.name.starts_with("WitchyOnce") { "call_once" } else { "call" };
            (i as u32, *flags, format!("{}.{method}", bound.name), bound.arguments.clone())
        }).collect();
        Self {
            excludes: f.excludes, callbacks, suspends: f.suspends, public: f.public,
            // Absent positions are unrestricted. Keep explicit positions
            // when any callback carries a suspension restriction.
            nosuspend: if f.nosuspend.contains(&true) { f.nosuspend.clone() } else { Vec::new() },
            quiet: f.quiet.clone(),
            contracted: !f.requires.is_empty() || !f.ensures.is_empty(), sites: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Summary {
    /// Pauses whatever the type arguments.
    always: bool,
    /// Pauses when this type parameter's method does: `(parameter index, trait method)`, and
    /// the trait's type arguments there, which say which impl of the type given runs.
    via: Vec<(u32, u32, Vec<Ty>)>,
}
impl Summary {
    fn join(&mut self, other: Summary) { self.always |= other.always; for way in other.via { if !self.via.contains(&way) { self.via.push(way); } } }
    /// The same effect, in whatever order its ways were met.
    fn same(&self, other: &Summary) -> bool { self.always == other.always && self.via.len() == other.via.len() && self.via.iter().all(|way| other.via.contains(way)) }
    fn possible(&self) -> bool { self.always || !self.via.is_empty() }
}

struct Analysis<'a> {
    program: &'a mut Program,
    by_name: BTreeMap<String, u32>,
    summaries: Vec<Summary>,
    /// Whether `nosuspend` bounds drop what passes through them (the effect), or keep it (to
    /// check what a caller gives such a parameter).
    filter: bool,
    // Zero selects suspension. Each execution promise uses the same
    // substitution and fixed point with its own independent dependencies.
    bit: u8,
    direct: Vec<u8>,
    cases: BTreeMap<usize, Vec<usize>>,
    // During one solve, callers that have consulted each summary.
    readers: Vec<Vec<usize>>,
}

// The initial pass adds callers in order. A later substitution may
// discover another implementation, including one earlier in the file.
fn observe(readers: &mut [Vec<usize>], callee: usize, caller: usize) {
    let Some(list) = readers.get_mut(callee) else { return };
    if list.last().is_none_or(|&last| last < caller) {
        list.push(caller);
    } else if let Err(index) = list.binary_search(&caller) {
        list.insert(index, caller);
    }
}

fn refuse(at: (usize, usize), message: String) -> Diagnostic { Diagnostic::new("W0401", at.0..at.1, message) }
/// A function's name for a refusal; which impl a method is of (`#n`) is left for the
/// diagnostic to spell.
fn shown(name: &str) -> String {
    let (name, number) = match name.rsplit_once('#') { Some((head, n)) if head.contains('.') && !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) => (head, Some(n)), _ => (name, None) };
    if let Some(method) = super::methods::default_name(name) { return method; }
    let bare = name.split('@').next().unwrap_or(name).replace('#', "");
    match number { Some(n) => format!("{bare}#{n}"), None => bare }
}

impl Analysis<'_> {
    fn allowed(&self, m: u32) -> bool {
        let facts = &self.program.effects[m as usize];
        if self.bit == 0 { facts.suspends } else { facts.excludes & self.bit == 0 }
    }
    fn bounded(&self, f: u32, index: u32) -> bool {
        let facts = &self.program.effects[f as usize];
        if self.bit == 0 { facts.nosuspend.get(index as usize).copied().unwrap_or(false) }
        else { facts.callbacks.iter().any(|&(i, bits, ..)| i == index && bits & self.bit != 0) }
    }

    /// What calling trait method `m` of the trait with these type `arguments` on a value of
    /// type `this` may do, from function `f`.
    fn method(&mut self, f: u32, m: u32, this: Ty, arguments: &[Ty]) -> Result<Summary> {
        // Reading a compiler-bound scalar becomes a literal. It can
        // neither suspend nor call an operation supplied by the user.
        if matches!(self.program.functions[m as usize].name.as_str(),
            "Witchy#ConstU64.#const#VALUE" | "Witchy#ConstBool.#const#VALUE") {
            return Ok(Summary::default());
        }
        if let Ty::Param { owner, index } = this {
            // One of `f`'s own parameters: its bound decides, and the trait method's permission.
            if owner.0 != f || !self.allowed(m) { return Ok(Summary::default()); }
            if self.filter && self.bounded(f, index) { return Ok(Summary::default()); }
            return Ok(Summary { always: false, via: vec![(index, m, arguments.to_vec())] });
        }
        let mut out = Summary::default();
        let selected = self.implementations(f, m, this, arguments)?;
        if selected.is_empty() {
            // A where premise can be known before any impl matches the rigid
            // receiver. Only the trait contract is available in that scope.
            out.always = self.allowed(m);
        }
        for (implementation, substitutions) in selected { out.join(self.apply(f, implementation, &substitutions)?); }
        Ok(out)
    }
    /// The methods of `this` that a call of trait method `m` may run, each with what the impl's
    /// parameters are for that type. One: the impl the trait's arguments name
    /// (`instances.rs` calls the same). Where an argument is still a type parameter of the
    /// caller, each of the type's impls of the trait: what any may do is what the call may.
    fn implementations(&mut self, f: u32, m: u32, this: Ty, arguments: &[Ty]) -> Result<Vec<(u32, Vec<Ty>)>> {
        let name = self.program.functions[m as usize].name.clone();
        let (trait_name, method) = name.split_once('.').expect("a trait method name");
        let none = || Diagnostic::new("W0401", 0..0, "a trait method was called on a type with no implementation");
        let program = &mut *self.program;
        let inputs = arguments.get(..program.impls.inputs(trait_name).unwrap_or(0)).ok_or_else(none)?;
        if inputs.iter().all(|t| program.types.concrete(*t)) {
            let Some((found, mut given)) = program.impls.select(&mut program.types, trait_name, this, inputs, None, 0)? else {
                if !program.types.concrete(this) { return Ok(Vec::new()); }
                return Err(none());
            };
            given.extend_from_slice(found.method_arguments(&program.functions[m as usize], arguments)?);
            let g = *self.by_name.get(&found.method(method)).ok_or_else(none)?;
            if !program.impls.method_outputs(&mut program.types, &program.functions[g as usize], &mut given,
                Some(&program.functions[f as usize]))? { return Ok(Vec::new()); }
            return Ok(vec![(g, given)]);
        }
        let this = program.types.opaque_trait_representation(this, trait_name).ok_or_else(none)?;
        let owner = program.types.impl_owner(this).map(std::borrow::Cow::into_owned).unwrap_or_default();
        let (own, blankets) = (program.impls.own(trait_name, &owner), program.impls.blankets(trait_name));
        let mut out = Vec::new();
        for (found, of) in own.iter().filter_map(|i| Some((i, i.inputs_for(&program.types, this, inputs)?))).collect::<Vec<_>>().into_iter().chain(blankets.iter().map(|i| (i, vec![this]))) {
            let Some(&g) = self.by_name.get(&found.method(method)) else { continue };
            let mut given = of;
            // The impl's associated types, where its bounds are met; one whose are not is never called.
            if given.len() < found.parameters.len() && program.impls.complete(&mut program.types, &found.projections, super::impls::IMPL, &mut given, None, 0).is_err() { continue; }
            given.extend_from_slice(found.method_arguments(&program.functions[m as usize], arguments)?);
            if !program.impls.method_outputs(&mut program.types, &program.functions[g as usize], &mut given,
                Some(&program.functions[f as usize]))? { return Ok(Vec::new()); }
            out.push((g, given));
        }
        if out.is_empty() && program.types.concrete(this) { return Err(none()); }
        Ok(out)
    }
    /// Function `g` called from `f` with these type arguments, in terms of `f`'s parameters.
    fn apply(&mut self, f: u32, g: u32, substitutions: &[Ty]) -> Result<Summary> {
        // An empty summary can grow. Record the read even when the
        // selected method has no known effects on this pass.
        observe(&mut self.readers, g as usize, f as usize);
        let summary = self.summaries[g as usize].clone();
        let mut out = Summary { always: summary.always, via: Vec::new() };
        for (index, m, arguments) in summary.via {
            let this = substitutions.get(index as usize).copied().ok_or_else(|| Diagnostic::new("W0401", 0..0, "a call gives a generic function too few type arguments"))?;
            let arguments = self.given(g, &arguments, substitutions)?;
            out.join(self.method(f, m, this, &arguments)?);
        }
        Ok(out)
    }
    /// Trait arguments written over `g`'s type parameters, with these types for them.
    fn given(&mut self, g: u32, arguments: &[Ty], substitutions: &[Ty]) -> Result<Vec<Ty>> {
        arguments.iter().map(|t| self.program.types.substitute(*t, FunctionId(g), substitutions)).collect()
    }
    fn call(&mut self, f: u32, edge: &CallEdge) -> Result<Summary> {
        let g = edge.definition.0;
        if self.program.functions[g as usize].required {
            return self.method(f, g, edge.substitutions[0], &edge.substitutions[1..]);
        }
        self.apply(f, g, &edge.substitutions)
    }
    /// Every function's summary, from "pauses nowhere" up to the least fixed point.
    fn solve(&mut self) -> Result<()> {
        let n = self.program.functions.len();
        self.summaries = vec![Summary::default(); n];
        self.readers = vec![Vec::new(); n];
        if self.bit != 0 {
            for (&base, cases) in &self.cases {
                for &case in cases { observe(&mut self.readers, case, base); }
            }
        }
        // Visit every definition once. Thereafter a change can affect
        // only functions that read the old summary. A reader still due
        // this round will see it immediately. Revisit earlier readers
        // in source order, including the definition itself on a back edge.
        let mut pending: Vec<_> = (0..n).collect();
        let mut queued = vec![true; n];
        let mut next = Vec::new();
        while !pending.is_empty() {
            for f in pending.drain(..) {
                queued[f] = false;
                if self.program.functions[f].required { continue; }
                let mut summary = Summary { always: if self.bit == 0 { self.program.effects[f].suspends } else { self.direct[f] & self.bit != 0 }, via: Vec::new() };
                // Substitution needs mutable type interning, but never
                // consults the edge list. Restore it even on a diagnostic.
                let sites = std::mem::take(&mut self.program.effects[f].sites);
                let result = sites.iter().try_for_each(|(edge, _)| {
                    self.call(f as u32, edge).map(|effect| summary.join(effect))
                });
                self.program.effects[f].sites = sites;
                result?;
                // A generic caller cannot rely on the fallback alone. A
                // structural case may bind different parameters from the
                // fallback, so conservatively include any unresolved effect.
                if self.bit != 0 && self.cases.get(&f).is_some_and(|ids| ids.iter().any(|&i| self.summaries[i].possible())) {
                    summary.always = true;
                }
                if !summary.same(&self.summaries[f]) {
                    self.summaries[f] = summary;
                    for &reader in &self.readers[f] {
                        if !std::mem::replace(&mut queued[reader], true) { next.push(reader); }
                    }
                }
            }
            next.sort_unstable();
            std::mem::swap(&mut pending, &mut next);
        }
        self.readers.clear();
        Ok(())
    }
}

/// What `nosuspend` type parameters ask of the types they are given, kept for the check of
/// each concrete instance (instances.rs). A call is held to its callee's `nosuspend`
/// parameters where it is written (`check`); a method of an impl whose block bounds a
/// parameter `nosuspend` is also reached through its trait, from code that names no impl, so
/// every instance made of such a function is held to them too.
#[derive(Default)]
pub(super) struct Quiet {
    /// Per function with such a parameter: the parameter, the trait method called through it
    /// (by the function or what it calls) that the trait lets pause, and that trait's arguments.
    asks: BTreeMap<u32, Vec<(u32, u32, Vec<Ty>)>>,
    /// Each function's effect, `nosuspend` parameters taken as never pausing.
    summaries: Vec<Summary>,
}
/// What a concrete instance check reads of the program, as the planner holds it.
pub(super) struct Concrete<'a> {
    pub functions: &'a [Function],
    pub types: &'a mut super::semantic_types::Types,
    pub impls: &'a super::impls::Impls,
    pub by_name: &'a BTreeMap<String, FunctionId>,
}
pub(super) const NEVER_PAUSES: &str = " needs a type whose methods never pause (`nosuspend`), and this one's `";
impl Quiet {
    pub(super) fn asked(&self, definition: FunctionId) -> bool { self.asks.contains_key(&definition.0) }
    /// An instance of `definition` with these concrete type arguments: refused where a
    /// `nosuspend` parameter is given a type whose method may pause.
    pub(super) fn instance(&self, program: &mut Concrete, definition: FunctionId, arguments: &[Ty]) -> Result<()> {
        let Some(asks) = self.asks.get(&definition.0) else { return Ok(()) };
        for (index, m, trait_arguments) in asks {
            let Some(&this) = arguments.get(*index as usize) else { continue };
            let given = trait_arguments.iter().map(|t| program.types.substitute(*t, definition, arguments)).collect::<Result<Vec<_>>>()?;
            if self.pauses(program, *m, this, &given, &mut Vec::new())? {
                let method = shown(&program.functions[*m as usize].name);
                return Err(Diagnostic::new("W0401", 0..0, format!("`{}`{NEVER_PAUSES}{method}` may", shown(&program.functions[definition.0 as usize].name))));
            }
        }
        Ok(())
    }
    /// Whether trait method `m`, called on a value of the concrete type `this`, may pause.
    fn pauses(&self, program: &mut Concrete, m: u32, this: Ty, arguments: &[Ty], active: &mut Vec<(u32, Vec<Ty>)>) -> Result<bool> {
        let name = program.functions[m as usize].name.clone();
        if matches!(name.as_str(), "Witchy#ConstU64.#const#VALUE" | "Witchy#ConstBool.#const#VALUE") {
            return Ok(false);
        }
        let Some((trait_name, method)) = name.split_once('.') else { return Ok(false) };
        let none = || Diagnostic::new("W0401", 0..0, "a trait method was called on a type with no implementation");
        let inputs = arguments.get(..program.impls.inputs(trait_name).unwrap_or(0)).ok_or_else(none)?;
        let Some((found, mut given)) = program.impls.select(program.types, trait_name, this, inputs, None, 0)? else { return Err(none()) };
        given.extend_from_slice(found.method_arguments(&program.functions[m as usize], arguments)?);
        let h = program.by_name.get(&found.method(method)).ok_or_else(none)?.0;
        program.impls.method_outputs(program.types, &program.functions[h as usize], &mut given, None)?;
        self.runs(program, h, &given, active)
    }
    /// Whether function `h`, with these concrete type arguments, may pause.
    fn runs(&self, program: &mut Concrete, h: u32, given: &[Ty], active: &mut Vec<(u32, Vec<Ty>)>) -> Result<bool> {
        let summary = &self.summaries[h as usize];
        if summary.always { return Ok(true); }
        // Met again on the way: it pauses only if something else on the way does.
        let key = (h, given.to_vec());
        if active.contains(&key) { return Ok(false); }
        active.push(key);
        let mut pauses = false;
        for (index, m, arguments) in &summary.via {
            let Some(&this) = given.get(*index as usize) else { continue };
            let arguments = arguments.iter().map(|t| program.types.substitute(*t, FunctionId(h), given)).collect::<Result<Vec<_>>>()?;
            if self.pauses(program, *m, this, &arguments, active)? { pauses = true; break; }
        }
        active.pop();
        Ok(pauses)
    }
}

/// The effect check; it changes nothing. Returns what is left to ask of each instance.
pub(super) fn check(program: &mut Program) -> Result<Quiet> {
    if program.effects.len() != program.functions.len() { return Err(Diagnostic::new("W0401", 0..0, "effect facts do not match the functions")); }
    let by_name = program.functions.iter().enumerate().map(|(i, f)| (f.name.clone(), i as u32)).collect();
    let mut analysis = Analysis { program, by_name, summaries: Vec::new(), filter: true, bit: 0, direct: Vec::new(), cases: BTreeMap::new(), readers: Vec::new() };
    analysis.solve()?;
    // Without a nosuspend parameter the filtered and raw transfer
    // functions coincide, and there are no instance obligations to retain.
    let raw = if analysis.program.effects.iter().any(|f| f.nosuspend.contains(&true)) {
        let filtered = std::mem::take(&mut analysis.summaries);
        analysis.filter = false;
        analysis.solve()?;
        analysis.filter = true;
        std::mem::replace(&mut analysis.summaries, filtered)
    } else { Vec::new() };
    let n = analysis.program.functions.len();
    // Each trait's required methods, in function order: looked up per implementation below,
    // rather than every function scanned for each implementation (a profile's hot spot).
    let mut required: std::collections::BTreeMap<String, Vec<(usize, String)>> = std::collections::BTreeMap::new();
    for m in 0..n {
        let function = &analysis.program.functions[m];
        if let Some((owner, method)) = function.name.split_once('.') && function.required {
            required.entry(owner.to_string()).or_default().push((m, method.to_string()));
        }
    }
    let methods_of = |trait_name: &str| required.get(trait_name).map(Vec::as_slice).unwrap_or(&[]);
    // The implementations of trait methods: their trait's permission governs them, below.
    let mut implementing = vec![false; n];
    // Link the same method pairs once for all effects. Keep the impl's
    // ordinal for diagnostics without copying its predicates and types.
    let mut pairs = Vec::new();
    for (index, found) in analysis.program.impls.all().enumerate() {
        for (m, method) in methods_of(&found.trait_name) {
            if let Some(&h) = analysis.by_name.get(&found.method(method)) {
                implementing[h as usize] = true;
                pairs.push((index, *m, h as usize));
            }
        }
    }
    // The disposers of scopes: `Drain.drain` (library/wasm-tasks.wy) and each implementation.
    let draining: BTreeSet<usize> = (0..n).filter(|&m| {
        let name = &analysis.program.functions[m].name;
        name.split('@').next().is_some_and(|bare| bare.ends_with(".drain")) && (name.starts_with("Drain.") || analysis.program.impls.all().any(|i| i.trait_name.split('@').next() == Some("Drain") && name.starts_with(&format!("{}.", i.owner.split('<').next().unwrap_or(&i.owner)))))
    }).collect();
    for f in 0..n {
        if analysis.program.functions[f].required { continue; }
        let facts = analysis.program.effects[f].clone();
        let specialized = analysis.program.functions[f].name.contains("$case$");
        for (edge, at) in &facts.sites {
            let effect = analysis.call(f as u32, edge)?;
            // Callers were checked against the fallback before case
            // selection. A hidden private case must not add suspension.
            if specialized && effect.possible() {
                return Err(refuse(*at, "a specialization cannot call a function that may pause".to_string()));
            }
            // Names as the source wrote them, made for a refusal only.
            let callee = |program: &Program| shown(&program.functions[edge.definition.0 as usize].name);
            // A `nosuspend:` block: nothing in it may pause.
            if effect.possible() && facts.quiet.iter().any(|(start, end)| *start <= at.0 && at.1 <= *end) {
                let why = if effect.always { format!("`{}` may pause", callee(analysis.program)) } else { format!("`{}` may pause through a type parameter's method: bound it `nosuspend`", callee(analysis.program)) };
                return Err(refuse(*at, format!("a call inside `nosuspend:` that may pause its task: {why}")));
            }
            // A scope's exit drains it: other tasks run meanwhile, and a contract says
            // nothing of what they do, so a function with one holds no scope.
            if facts.contracted && draining.contains(&(edge.definition.0 as usize)) {
                return Err(refuse(*at, format!("a function with a contract cannot hold a scope: leaving its block drains it (`{}`), which may pause while other tasks run", callee(analysis.program))));
            }
            // A `pub` function says it may pause.
            if effect.always && facts.public && !facts.suspends && !implementing[f] {
                return Err(refuse(*at, format!("`{}` is public and may pause here (`{}` may): its signature says so, `-> T suspends`", shown(&analysis.program.functions[f].name), callee(analysis.program))));
            }
            // A `nosuspend` parameter of the callee gets a type whose methods never pause.
            let g = edge.definition.0 as usize;
            if raw.is_empty() || analysis.program.functions[g].required { continue; }
            let quiet = analysis.program.effects[g].nosuspend.clone();
            for (index, is_quiet) in quiet.iter().enumerate() {
                if !is_quiet { continue; }
                let Some(&given) = edge.substitutions.get(index) else { continue };
                for (_, m, arguments) in raw[g].via.iter().filter(|(p, _, _)| *p as usize == index) {
                    let arguments = analysis.given(g as u32, arguments, &edge.substitutions)?;
                    if analysis.method(f as u32, *m, given, &arguments)?.possible() {
                        let method = shown(&analysis.program.functions[*m as usize].name);
                        return Err(refuse(*at, format!("`{}`{NEVER_PAUSES}{method}` may", callee(analysis.program))));
                    }
                }
            }
        }
    }
    // An implementation pauses only where its trait allows.
    for &(index, m, h) in &pairs {
        if !analysis.program.effects[m].suspends && analysis.summaries[h].possible() {
            let target = &analysis.program.impls.all().nth(index).expect("linked impl").owner;
            let method_name = &analysis.program.functions[m].name;
            let method = method_name.split_once('.').expect("trait method").1;
            let at = analysis.program.effects[h].sites.first().map(|(_, at)| *at).unwrap_or((0, 0));
            return Err(refuse(at, format!("`{}` may pause, but `{}` does not allow its implementations to: declare it `suspends` in the trait", shown(&format!("{target}.{method}")), shown(method_name))));
        }
    }
    // Last, so a more specific refusal comes first. `main` runs on no task, so nothing could resume it: pausing code runs in a task
    // (`Task.spawn`), and `step` is not a pause of whatever calls it.
    let main = analysis.program.main.0 as usize;
    for (edge, at) in &analysis.program.effects[main].sites.clone() {
        if analysis.call(main as u32, edge)?.possible() {
            let callee = shown(&analysis.program.functions[edge.definition.0 as usize].name);
            return Err(refuse(*at, format!("`main` may pause here (`{callee}` may), but nothing would resume it: run pausing code in a task, `Task.spawn`")));
        }
    }
    let mut asks: BTreeMap<u32, Vec<(u32, u32, Vec<Ty>)>> = BTreeMap::new();
    for (g, summary) in raw.iter().enumerate() {
        let quiet = &analysis.program.effects[g].nosuspend;
        let through: Vec<(u32, u32, Vec<Ty>)> = summary.via.iter().filter(|(p, _, _)| quiet.get(*p as usize).copied().unwrap_or(false)).cloned().collect();
        if !through.is_empty() { asks.insert(g as u32, through); }
    }
    let quiet = if asks.is_empty() { Quiet::default() } else { Quiet { asks, summaries: std::mem::take(&mut analysis.summaries) } };
    let used = analysis.program.effects.iter().fold(0, |bits, f|
        f.callbacks.iter().fold(bits | f.excludes, |mask, (_, b, ..)| mask | b));
    if used != 0 {
        for &(_, m, h) in &pairs {
            let inherited = analysis.program.effects[m].excludes;
            analysis.program.effects[h].excludes |= inherited;
        }
        analysis.direct = analysis.program.functions.iter().zip(&analysis.program.effects).map(|(f, facts)|
            super::execution::direct_flags(&analysis.program.types, &f.body)
                | facts.interface_flags(f).unwrap_or(0)).collect();
        for (i, f) in analysis.program.functions.iter().enumerate() {
            if let Some((base, _)) = f.name.split_once("$case$") && let Some(&id) = analysis.by_name.get(base) {
                let inherited = analysis.program.effects[id as usize].excludes;
                analysis.program.effects[i].excludes |= inherited;
                analysis.cases.entry(id as usize).or_default().push(i);
            }
        }
        for (bit, name) in [(1, "noalloc"), (2, "noblock"), (4, "noreentry")] {
            if used & bit == 0 { continue; }
            analysis.bit = bit;
            analysis.solve()?;
            for f in 0..n {
                let facts = &analysis.program.effects[f];
                if facts.excludes & bit != 0 && analysis.summaries[f].possible() {
                    let at = analysis.program.functions[f].span;
                    return Err(refuse(at, format!("`{}` violates `{name}`", shown(&analysis.program.functions[f].name))));
                }
                for (edge, at) in facts.sites.clone() {
                    let g = edge.definition.0 as usize;
                    // Use the declared callback type even for a required
                    // method or a body that never calls its argument.
                    for (index, flags, method, args) in analysis.program.effects[g].callbacks.clone() {
                        if flags & bit == 0 { continue; }
                        let m = *analysis.by_name.get(&method).ok_or_else(|| refuse(at, "missing call trait method".into()))?;
                        let given = *edge.substitutions.get(index as usize).ok_or_else(|| refuse(at, "missing callback argument".into()))?;
                        let args = analysis.given(g as u32, &args, &edge.substitutions)?;
                        if analysis.method(f as u32, m, given, &args)?.possible() {
                            return Err(refuse(at, format!("callback to `{}` violates `{name}`", shown(&analysis.program.functions[g].name))));
                        }
                    }
                }
            }

        }
    }
    Ok(quiet)
}
