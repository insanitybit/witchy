//! A method is a function named `Type.method`. An `impl` block only says which type.
//!
//! A trait method is a function named `Trait.method` over `Self`, the trait's type parameters
//! and its associated types, with no body: a call to it is replaced by the implementing type's
//! own method once those are known. `impl Trait for Type` is an ordinary impl block whose
//! methods must match the trait's signatures.
//!
//! A trait with type parameters may be implemented by one type once for each list of
//! arguments, so each such impl's methods are functions of their own, `Type.method#n`: names no
//! source spells, found by the trait, the type and the arguments (impls.rs).
//!
//! An associated type is written out here. `I.Item` for `I: Seq` is one more type parameter of
//! the function, named `I.Item`, which a call gives the type `I`'s impl gives; where the bound
//! binds it (`I: Seq<Item = U64>`) it is that type. So nothing after this file reads a
//! projection: a generic body sees a type parameter, and an instance its argument.
use crate::{ast as a, diagnostic::Diagnostic};
use std::collections::{BTreeMap, BTreeSet};

fn refuse(span: &std::ops::Range<usize>, message: &'static str) -> Diagnostic { Diagnostic::new("W0401", span.clone(), message) }
fn refused(span: &std::ops::Range<usize>, message: String) -> Diagnostic { Diagnostic::new("W0401", span.clone(), message) }

/// The function a method becomes.
pub(super) fn name(owner: &str, method: &str) -> String { format!("{owner}.{method}") }
/// The function a method of an impl becomes: `number` is which of the type's impls of the
/// trait it is in, for a trait with type parameters.
pub(super) fn lifted(owner: &str, method: &str, number: Option<u32>) -> String {
    match number { Some(number) => format!("{owner}.{method}#{number}"), None => name(owner, method) }
}
/// What the name of each function `owner`'s impls of a trait with type parameters give `method`
/// starts with.
pub(super) fn numbered(owner: &str, method: &str) -> String { format!("{owner}.{method}#") }
/// The functions that are `owner`'s method `method`: `Owner.method`, or each `Owner.method#n`.
pub(super) fn implementations<'m, V>(functions: &'m BTreeMap<String, V>, owner: &str, method: &str) -> impl Iterator<Item = (&'m String, &'m V)> + 'm {
    let (exact, prefix) = (name(owner, method), numbered(owner, method));
    let first = exact.clone();
    functions.range::<str, _>((std::ops::Bound::Included(first.as_str()), std::ops::Bound::Unbounded))
        .take_while(move |(key, _)| **key == exact || key.starts_with(&prefix))
}
/// The type and the method a method's function is of: `Text` and `equivalent` for
/// `Text.equivalent#0`.
pub(super) fn shown_method(function: &str) -> Option<(&str, &str)> {
    let (owner, method) = function.split_once('.')?;
    Some((owner, method.split_once('#').map_or(method, |(method, _)| method)))
}

/// Why an impl is refused beside an earlier one of the same trait, written at `earlier`.
pub(super) fn overlaps(trait_name: &str, earlier: usize) -> String {
    format!("this impl of `{}` overlaps another (⟪at {earlier}⟫): some type would have both, and one impl is never chosen over another; a type takes one impl of a trait for each list of the trait's type arguments", trait_name.split('@').next().unwrap_or(trait_name))
}

/// The language's conversion trait, in every program that names it (the parser writes it):
/// `impl From<E> for F` says how an `F` is made of an `E`, and `?` calls it.
pub(super) const FROM: &str = "From";

/// The trait a bound names: `Equivalent` for `Equivalent<K>`.
pub(crate) fn bound_name(bound: &str) -> &str { bound.split_once('<').map_or(bound, |(name, _)| name) }

/// `Self` replaced by the implementing type, and a trait's own parameters by its arguments.
fn for_type(ty: &a::Type, names: &BTreeMap<String, a::Type>) -> a::Type {
    match ty {
        // `Self.Item<'a>` as `Self.Item`: lifetimes are not types.
        a::Type::Named(name, arguments) if arguments.iter().all(|a| matches!(a, a::Type::Lifetime(_))) && names.contains_key(name) => names[name].clone(),
        a::Type::Named(name, arguments) => a::Type::Named(name.clone(), arguments.iter().map(|t| for_type(t, names)).collect()),
        a::Type::Borrow { mutable, inner, lifetime } => a::Type::Borrow { mutable: *mutable, inner: Box::new(for_type(inner, names)), lifetime: lifetime.clone() },
        a::Type::Array { element, length } => a::Type::Array { element: Box::new(for_type(element, names)), length: *length },
        a::Type::Slice(inner) => a::Type::Slice(Box::new(for_type(inner, names))),
        a::Type::Record(fields) => a::Type::Record(fields.iter().map(|(n, t)| (n.clone(), for_type(t, names))).collect()),
        a::Type::Union(variants) => a::Type::Union(variants.iter().map(|(n, t)| (n.clone(), t.as_ref().map(|t| for_type(t, names)))).collect()),
        a::Type::Unit | a::Type::Lifetime(_) => ty.clone(),
    }
}

struct Trait { generics: Vec<String>, outputs: Vec<a::AssociatedType>, methods: Vec<a::Function> }

/// What a projection written in one declaration means: the type each stands for, and those
/// that two bounds give.
#[derive(Default, Clone)]
struct Written { types: BTreeMap<String, a::Type>, ambiguous: BTreeSet<String> }
impl Written {
    fn is_empty(&self) -> bool { self.types.is_empty() && self.ambiguous.is_empty() }
    /// `ty` with each projection replaced by what it stands for.
    fn read(&self, ty: &mut a::Type, at: &std::ops::Range<usize>) -> Result<(), Diagnostic> {
        match ty {
            a::Type::Named(name, arguments) => {
                if arguments.is_empty() && name.contains('.') {
                    if self.ambiguous.contains(name.as_str()) {
                        let (parameter, associated) = name.split_once('.').unwrap_or((name, ""));
                        return Err(refused(at, format!("`{name}` is the associated type of two of `{parameter}`'s bounds: bind it in the bound meant, `{parameter}: Trait<{associated} = T>`, and write `T`")));
                    }
                    if let Some(found) = self.types.get(name.as_str()) { *ty = found.clone(); }
                    return Ok(());
                }
                for argument in arguments { self.read(argument, at)?; }
            }
            a::Type::Borrow { inner, .. } | a::Type::Slice(inner) => self.read(inner, at)?,
            a::Type::Array { element, .. } => self.read(element, at)?,
            a::Type::Record(fields) => for (_, field) in fields { self.read(field, at)?; },
            a::Type::Union(variants) => for (_, held) in variants { if let Some(held) = held { self.read(held, at)?; } },
            a::Type::Unit | a::Type::Lifetime(_) => {}
        }
        Ok(())
    }
    /// Every type a function writes: its parameters, its result, and its body's annotations.
    fn function(&self, f: &mut a::Function) -> Result<(), Diagnostic> {
        if self.is_empty() { return Ok(()); }
        let at = f.span.clone();
        for (_, ty) in &mut f.parameters { self.read(ty, &at)?; }
        self.read(&mut f.result, &at)?;
        self.block(&mut f.body, &at)
    }
    fn block(&self, body: &mut [a::Statement], at: &std::ops::Range<usize>) -> Result<(), Diagnostic> {
        for statement in body {
            match statement {
                a::Statement::Bind { ty, .. } | a::Statement::OpenFields { ty, .. } => if let Some(ty) = ty { self.read(ty, at)?; },
                a::Statement::Guard { ty, failure, .. } => { if let Some(ty) = ty { self.read(ty, at)?; } self.block(&mut failure.body, at)?; }
                a::Statement::Using { ty, body, .. } => { if let Some(ty) = ty { self.read(ty, at)?; } self.block(body, at)?; }
                a::Statement::Choose { ty, inner, .. } => { if let Some(ty) = ty { self.read(ty, at)?; } self.block(std::slice::from_mut(&mut **inner), at)?; }
                a::Statement::While { body, .. } | a::Statement::For { body, .. } | a::Statement::Block(body) => self.block(body, at)?,
                a::Statement::If { yes, no, .. } => { self.block(yes, at)?; self.block(no, at)?; }
                a::Statement::Match { arms, .. } => for arm in arms { self.block(&mut arm.body, at)?; },
                _ => {}
            }
        }
        Ok(())
    }
}

/// The bounds of the type parameter an associated type becomes: a generic associated type
/// (`type Item<'a>`) is held as a view, its value borrowing what gave it. (`Any` is kept beside
/// the bounds.)
fn kinds(output: &a::AssociatedType) -> Vec<String> { if output.lifetimes.is_empty() { Vec::new() } else { vec![crate::compiler::check::LENT.to_string()] } }

/// Whether any bound here may give or bind an associated type.
fn projects(bounds: &[Vec<String>], traits: &BTreeMap<String, Trait>) -> bool {
    bounds.iter().flatten().any(|bound| bound.contains(" = ") || traits.get(bound_name(bound)).is_some_and(|t| !t.outputs.is_empty()))
}

/// The associated types of these type parameters' bounds, written out: each bound loses what it
/// binds (`Seq<Item = U64>` is `Seq`), and each associated type left unbound becomes one more
/// type parameter, after the others, named `Parameter.Name`.
fn project(generics: &mut Vec<String>, any: &mut Vec<bool>, bounds: &mut Vec<Vec<String>>, traits: &BTreeMap<String, Trait>, at: &std::ops::Range<usize>) -> Result<(Vec<a::Projection>, Written), Diagnostic> {
    let mut written = Written::default();
    if !projects(bounds, traits) { return Ok((Vec::new(), written)); }
    // Each associated type in reach: the parameter, its bound's trait and arguments, the name,
    // and the type the bound binds it to.
    let mut found: Vec<(usize, String, Vec<a::Type>, &a::AssociatedType, Option<a::Type>)> = Vec::new();
    for (parameter, bounds) in bounds.iter_mut().enumerate() {
        for bound in bounds.iter_mut() {
            let Some(declared) = traits.get(bound_name(bound)) else { continue };
            if declared.outputs.is_empty() && !bound.contains(" = ") { continue; }
            let (trait_name, arguments, mut bindings) = crate::parser::parse_bound(bound).map_err(|e| Diagnostic::new("W0401", at.clone(), e.message))?;
            for output in &declared.outputs {
                let bound_to = bindings.iter().position(|(name, _)| *name == output.name).map(|index| bindings.remove(index).1);
                // A generic associated type (`type Item<'a>`) gives a type per lifetime: bound to
                // one type parameter, that parameter would stand for every item and borrow from
                // none of the steps (review of stage 3, `g6`). Rust: E0107.
                if bound_to.is_some() && !output.lifetimes.is_empty() {
                    let shown = trait_name.split('@').next().unwrap_or(&trait_name);
                    return Err(refused(at, format!("missing generics for associated type `{shown}.{}`: it is a generic associated type (`type {}<{}>`), whose type depends on the step that gives it, so a bound cannot bind it to one type: name it where it is used, `{}.{}<'a>`, with the lifetime of the `&'a mut` it is given by", output.name, output.name, output.lifetimes.join(", "), generics[parameter], output.name)));
                }
                if bindings.iter().any(|(name, _)| *name == output.name) { return Err(refused(at, format!("a bound binds each associated type once: `{}` is bound twice in `{bound}`", output.name))); }
                found.push((parameter, trait_name.clone(), arguments.clone(), output, bound_to));
            }
            if let Some((name, _)) = bindings.first() {
                let shown = trait_name.split('@').next().unwrap_or(&trait_name);
                return Err(refused(at, format!("`{shown}` has no associated type `{name}`: a bound binds the types its trait declares with `type Name`")));
            }
            *bound = if arguments.is_empty() { trait_name } else { a::Type::Named(trait_name, arguments).render() };
        }
    }
    let mut projections = Vec::new();
    for (index, (parameter, trait_name, arguments, output, bound_to)) in found.iter().enumerate() {
        let spelled = format!("{}.{}", generics[*parameter], output.name);
        let shared = found.iter().enumerate().any(|(other, (p, _, _, o, _))| other != index && p == parameter && o.name == output.name);
        let ty = match bound_to {
            Some(ty) => ty.clone(),
            None => {
                // Two bounds each give one: neither takes the plain name.
                let name = if shared { format!("{spelled}#{index}") } else { spelled.clone() };
                generics.push(name.clone());
                any.push(output.any);
                bounds.push(kinds(output));
                a::Type::Named(name, Vec::new())
            }
        };
        if shared { written.ambiguous.insert(spelled); } else if bound_to.is_some() { written.types.insert(spelled, ty.clone()); }
        projections.push(a::Projection { parameter: *parameter as u32, trait_name: trait_name.clone(), arguments: arguments.clone(), name: output.name.clone(), ty });
    }
    // A bound type may itself be written as a projection (`J: Seq<Item = I.Item>`).
    for _ in 0..4 {
        for projection in &mut projections {
            written.read(&mut projection.ty, at)?;
            for argument in &mut projection.arguments { written.read(argument, at)?; }
            let spelled = format!("{}.{}", generics[projection.parameter as usize], projection.name);
            if let Some(known) = written.types.get_mut(&spelled) { *known = projection.ty.clone(); }
        }
    }
    Ok((projections, written))
}

/// A function's own associated types, written out (`project`).
fn project_function(f: &mut a::Function, traits: &BTreeMap<String, Trait>) -> Result<(), Diagnostic> {
    if !projects(&f.bounds, traits) { return Ok(()); }
    let at = f.span.clone();
    let before = f.generics.len();
    let (projections, written) = project(&mut f.generics, &mut f.any, &mut f.bounds, traits, &at)?;
    f.nosuspend.extend(std::iter::repeat_n(false, f.generics.len() - before));
    f.projections = projections;
    written.function(f)
}

/// A trait method's contract is every implementation's: `method` proves the trait's clauses (and
/// any `ensures` of its own), which generic callers rely on.
fn inherit(method: &mut a::Function, wanted: &[a::Function], at: &std::ops::Range<usize>) -> Result<(), Diagnostic> {
    let Some(signature) = wanted.iter().find(|m| m.name == method.name) else { return Ok(()) };
    // A pure trait method is read by contracts as a value of its receiver: each implementation
    // must be pure too, so two calls on an unchanged receiver agree.
    if signature.pure && !method.pure { return Err(refuse(at, "the trait's method is `pure`: so is every implementation of it (`pure fn`)")); }
    if signature.requires.is_empty() && signature.ensures.is_empty() { return Ok(()); }
    if signature.parameters.iter().zip(&method.parameters).any(|((wanted, _), (given, _))| wanted != given) {
        return Err(refuse(at, "an implementation of a trait method with a contract names its parameters as the trait does"));
    }
    method.requires = signature.requires.clone();
    let own = std::mem::take(&mut method.ensures);
    method.ensures = signature.ensures.iter().cloned().chain(own).collect();
    if !method.body.iter().any(|s| matches!(s, a::Statement::Proof(_))) {
        method.body.insert(0, a::Statement::Proof(vec![a::ProofStep::Auto]));
    }
    Ok(())
}

/// What an impl's methods are checked against and written out with.
struct Header<'t> {
    declared: &'t Trait,
    /// `Self`, the trait's parameters and its associated types, as this impl gives them.
    names: BTreeMap<String, a::Type>,
}

/// An impl's methods against its trait's: each one of the trait's, with the trait's signature
/// once `Self`, the trait's parameters and its associated types are put in, and none missing.
fn matches_trait(header: &Header, methods: &[(a::Function, std::ops::Range<usize>)], span: &std::ops::Range<usize>) -> Result<(), Diagnostic> {
    for (method, at) in methods {
        let Some(signature) = header.declared.methods.iter().find(|m| m.name == method.name) else { return Err(refuse(at, "this method is not one of the trait's")); };
        if !method.generics.is_empty() { return Err(refuse(at, "a trait method has no type parameters of its own")); }
        // Callers see only the trait's signature, so they could not be asked to establish more.
        if !method.requires.is_empty() { return Err(refuse(at, "an implementation of a trait method cannot add `requires`")); }
        let same = signature.parameters.len() == method.parameters.len()
            && signature.parameters.iter().zip(&method.parameters).all(|((_, wanted), (_, given))| for_type(wanted, &header.names).erased() == given.erased())
            && for_type(&signature.result, &header.names).erased() == method.result.erased();
        if !same { return Err(refuse(at, "this method's parameters and result must match the trait's, with `Self` as the implementing type")); }
    }
    if header.declared.methods.iter().any(|m| !methods.iter().any(|(given, _)| given.name == m.name)) { return Err(refuse(span, "an impl of a trait provides every method of the trait")); }
    Ok(())
}

/// The associated types an impl gives against those its trait declares: each exactly once.
fn given_outputs(trait_name: &str, declared: &Trait, outputs: &[(String, a::Type, std::ops::Range<usize>)], span: &std::ops::Range<usize>) -> Result<(), Diagnostic> {
    let shown = trait_name.split('@').next().unwrap_or(trait_name);
    for (index, (name, _, at)) in outputs.iter().enumerate() {
        if !declared.outputs.iter().any(|o| o.name == *name) { return Err(refused(at, format!("`{shown}` has no associated type `{name}`: an impl gives the types its trait declares with `type Name`"))); }
        if outputs[..index].iter().any(|(other, _, _)| other == name) { return Err(refused(at, format!("an impl gives each associated type once: `{name}` is given twice"))); }
    }
    if let Some(missing) = declared.outputs.iter().find(|o| !outputs.iter().any(|(name, _, _)| *name == o.name)) {
        return Err(refused(span, format!("an impl of `{shown}` gives its associated type `{}`: write `type {} = Type` in the impl", missing.name, missing.name)));
    }
    Ok(())
}

/// Replaces every `impl` block and trait by functions, in place.
pub(super) fn lift(mut program: a::Program) -> Result<a::Program, Diagnostic> {
    program.key_roots = super::key_law::check(&program)?;
    if !program.declarations.iter().any(|d| matches!(d, a::Declaration::Impl { .. } | a::Declaration::Trait { .. })) { return Ok(program); }
    // Where each type is declared: an impl `derive` wrote there carries the declaration's place.
    let declared_at: std::collections::BTreeSet<usize> = program.declarations.iter().filter_map(|d| match d { a::Declaration::Record { span, .. } | a::Declaration::Sum { span, .. } => Some(span.start), _ => None }).collect();
    let mut traits: BTreeMap<String, Trait> = BTreeMap::new();
    for declaration in &program.declarations {
        let a::Declaration::Trait { name, generics, outputs, methods, span } = declaration else { continue; };
        if generics.iter().any(|g| g == "Self") { return Err(refuse(span, "`Self` is the implementing type, not a parameter of the trait")); }
        let mut listed = Vec::new();
        for (method, at) in methods {
            if !method.generics.is_empty() { return Err(refuse(at, "a trait method has no type parameters of its own")); }
            if listed.iter().any(|m: &a::Function| m.name == method.name) { return Err(refuse(at, "a trait lists each method once")); }
            listed.push(method.clone());
        }
        for (index, output) in outputs.iter().enumerate() {
            if outputs[..index].iter().any(|other| other.name == output.name) || generics.contains(&output.name) { return Err(refuse(&output.span, "a trait declares each associated type once, under a name none of its type parameters has")); }
        }
        if traits.insert(name.clone(), Trait { generics: generics.clone(), outputs: outputs.clone(), methods: listed }).is_some() { return Err(refuse(span, "a trait is declared once")); }
    }
    // Each record's type parameters and fields, for view receivers (`self: Self { &mut count }`).
    let records: BTreeMap<String, (Vec<String>, Vec<(String, a::Type)>, bool)> = program.declarations.iter().filter_map(|d| match d {
        a::Declaration::Record { name, generics, fields, invariants, conditions, .. } => Some((name.clone(), (generics.clone(), fields.clone(), !invariants.is_empty() || !conditions.is_empty()))),
        _ => None,
    }).collect();
    let private_traits: std::collections::BTreeSet<String> = program.declarations.iter().filter_map(|d| match d {
        a::Declaration::Trait { name, .. } if program.private.contains_key(name) => Some(name.clone()),
        _ => None,
    }).collect();
    // The file an impl is written in: its methods', or for one with none, by where it starts.
    let starts = program.starts.clone();
    let file = |methods: &[(a::Function, std::ops::Range<usize>)], span: &std::ops::Range<usize>| methods.first().map_or_else(
        || starts.partition_point(|first| *first <= span.start).saturating_sub(1) as u32, |(method, _)| method.module);
    let mut out = Vec::new();
    // A type's methods share one namespace, its own and every trait's: each `Type.method`, with
    // the trait it is of when that trait has type parameters (its impls each give one).
    let mut namespace: BTreeMap<String, Option<String>> = BTreeMap::new();
    for declaration in program.declarations.drain(..) {
        match declaration {
            a::Declaration::Trait { name: trait_name, generics, outputs, methods, .. } => {
                // `Self` must implement the trait, with the trait's own parameters as its arguments.
                let arguments: Vec<a::Type> = generics.iter().map(|g| a::Type::Named(g.clone(), Vec::new())).collect();
                let bound = if generics.is_empty() { trait_name.clone() } else { a::Type::Named(trait_name.clone(), arguments.clone()).render() };
                // After `Self` and the trait's parameters, its associated types: `Self.Item`.
                let associated = |output: &a::AssociatedType| format!("Self.{}", output.name);
                for (mut method, _) in methods {
                    method.name = name(&trait_name, &method.name);
                    method.generics = std::iter::once("Self".to_string()).chain(generics.iter().cloned()).chain(outputs.iter().map(associated)).collect();
                    // `Self` and the trait's parameters may be owners; an associated type as it is declared.
                    method.any = std::iter::repeat_n(true, 1 + generics.len()).chain(outputs.iter().map(|o| o.any)).collect();
                    method.bounds = std::iter::once(vec![bound.clone()]).chain(std::iter::repeat_n(Vec::new(), generics.len())).chain(outputs.iter().map(kinds)).collect();
                    method.projections = outputs.iter().map(|output| a::Projection { parameter: 0, trait_name: trait_name.clone(), arguments: arguments.clone(), name: output.name.clone(), ty: a::Type::Named(associated(output), Vec::new()) }).collect();
                    out.push(a::Declaration::Function(method));
                }
            }
            a::Declaration::Impl { mut generics, lifetimes, mut any, mut bounds, nosuspend, implements, mut trait_arguments, target, mut outputs, mut methods, span } => {
                if implements.is_none() && let Some((_, _, at)) = outputs.first() { return Err(refuse(at, "an associated type is given in an impl of a trait: `impl Trait for Type`")); }
                // `impl<K: Eq> Equivalent<K> for K`: a trait for every type that meets the bounds.
                // Its methods are one generic function per method, under a name no source spells.
                let blanket = implements.is_some() && generics.len() == 1 && matches!(&target, a::Type::Named(name, inner) if *name == generics[0] && inner.is_empty());
                // `impl<T> Vec<T>`: the type applied to exactly the block's own parameters.
                // `impl Show for &str`: a trait whose `Self` is taken by value, for borrowed UTF-8.
                // Its methods are `&str.name`; `impl Hash for str` (`self: &Self`) gives `str.name`.
                let no_arguments: Vec<a::Type> = Vec::new();
                let str_borrow = implements.is_some() && matches!(&target, a::Type::Borrow { mutable: false, inner, .. } if matches!(&**inner, a::Type::Named(n, inner) if n == "str" && inner.is_empty()));
                // `impl<A: Discard, B: Discard> Discard for (A, B)`: the compiler's own, for every
                // anonymous record of one shape; its methods are `{0,1}.name`.
                let shape: Vec<a::Type>;
                let (owner, arguments) = match &target {
                    _ if blanket => (format!("#{}", implements.as_deref().unwrap_or_default()), &no_arguments),
                    a::Type::Record(fields) if implements.as_deref() == Some("Discard") => {
                        let mut kept: Vec<&(String, a::Type)> = fields.iter().collect();
                        kept.sort_by(|a, b| a.0.cmp(&b.0));
                        shape = kept.iter().map(|(_, ty)| ty.clone()).collect();
                        (a::shape_name(kept.iter().map(|(label, _)| label.as_str())), &shape)
                    }
                    a::Type::Named(owner, arguments) => { shape = arguments.iter().filter(|a| !matches!(a, a::Type::Lifetime(_))).cloned().collect(); (owner.clone(), &shape) }
                    _ if str_borrow => ("&str".to_string(), &no_arguments),
                    // `impl Discard for ()`: a trait for the unit type, whose methods are `().name`.
                    a::Type::Unit if implements.is_some() => ("()".to_string(), &no_arguments),
                    _ => return Err(refuse(&span, "an impl block names a declared type")),
                };
                let owner = &owner;
                // A directory, file or secret with one right is its own namespace: `Dir<Read>.open`.
                let rendered = target.render();
                let owner = if matches!(owner.as_str(), "Dir" | "File" | "Secret") { &rendered } else { owner };
                let own = arguments.len() == generics.len() && arguments.iter().zip(&generics).all(|(argument, parameter)|
                    matches!(argument, a::Type::Named(name, inner) if name == parameter && inner.is_empty()));
                // `impl Console<Write>`: methods of one instance, written with no parameters of
                // the block's own. They are ordinary functions on that instance's type, in the
                // type's one namespace of methods; a trait is implemented for every instance.
                let one = generics.is_empty() && implements.is_none() && !arguments.is_empty();
                if !blanket && !own && !one { return Err(refuse(&span, "an impl block is for every instance of its type, `impl<T> Name<T>`, or for one, `impl Name<U64>`; a trait is implemented for every instance")); }
                if implements.is_none() && !trait_arguments.is_empty() { return Err(refuse(&span, "an impl block names a declared type")); }
                // Which of the type's impls of the trait this is, for a trait with type parameters.
                let mut number = None;
                if let Some(trait_name) = &implements {
                    let declared = traits.get(trait_name).ok_or_else(|| refuse(&span, "`impl Trait for Type` names a declared trait"))?;
                    if declared.generics.len() != trait_arguments.len() { return Err(refuse(&span, "an impl gives the trait one type argument for each of its parameters")); }
                    // `?` hands an error of the function's own type back without a call, so this
                    // impl would say what is never asked.
                    if blanket && trait_name == FROM && trait_arguments.first() == Some(&target) { return Err(refuse(&span, "every type is made of itself already: `?` hands an error of the function's own type back as it is")); }
                    given_outputs(trait_name, declared, &outputs, &span)?;
                    // The impl's own associated types (`impl<I: Seq> Seq for Skip<I>` has `I.Item`),
                    // written out in its header, its trait arguments and what it gives.
                    let (projections, written) = project(&mut generics, &mut any, &mut bounds, &traits, &span)?;
                    for argument in &mut trait_arguments { written.read(argument, &span)?; }
                    for (_, given, at) in &mut outputs { written.read(given, at)?; }
                    // `Self.Item` in the block reads `Type.Item` (the parser's `Self`), and is what
                    // the impl gives.
                    let bare = match &target { a::Type::Named(name, _) => name.as_str(), _ => "Self" };
                    let mut inside = written.clone();
                    for (output, given, _) in &outputs { inside.types.insert(format!("{bare}.{output}"), given.clone()); }
                    for (method, _) in &mut methods { inside.function(method)?; }
                    // The arguments may name the block's own parameters (`impl<T> Walk<T> for
                    // Vec<T>`); the methods are compared with the trait's as written, the
                    // parameters as names.
                    let names = std::iter::once(("Self".to_string(), target.clone())).chain(declared.generics.iter().cloned().zip(trait_arguments.iter().cloned()))
                        .chain(outputs.iter().map(|(output, given, _)| (format!("Self.{output}"), given.clone()))).collect::<BTreeMap<_, _>>();
                    // A `!Move` record is disposed of in place: its `discard` takes it `&mut`
                    // (OWNERSHIP-DESIGN §8, case 3).
                    let in_place = trait_name == "Discard" && matches!(&target, a::Type::Named(name, arguments) if arguments.is_empty() && program.immovable.iter().any(|(n, _)| n == name));
                    if in_place {
                        for (method, at) in &methods {
                            let lent = matches!(method.parameters.as_slice(), [(_, a::Type::Borrow { mutable: true, inner, .. })] if **inner == target) && method.result == a::Type::Unit && method.name == "discard" && method.generics.is_empty();
                            if !lent { let shown = bare.split('@').next().unwrap_or(bare); return Err(refused(at, format!("`{shown}` is `!Move`, so it is disposed of in place: its `discard` is `fn discard(self: &mut {shown})`, and its fields are disposed of after it"))); }
                        }
                    } else {
                        matches_trait(&Header { declared, names }, &methods, &span)?;
                    }
                    if !declared.generics.is_empty() {
                        // The call traits (`fn(A) -> R`, one for each number of arguments) all give
                        // `call`, and the call-once traits `call_once`: one count for the type's
                        // impls of any of them, so each method has a name of its own.
                        let same = |other: &str| other == trait_name || (call_bound(trait_name) && call_bound(other)) || (once_bound(trait_name) && once_bound(other));
                        number = Some(program.implements.iter().filter(|i| same(&i.trait_name) && i.target.starts_with('#') == blanket && (blanket || i.target == *owner)).count() as u32);
                    }
                    let bare_name = |name: &str| name.split('@').next().unwrap_or(name).to_string();
                    let header = if trait_arguments.is_empty() { format!("impl {} for {}", bare_name(trait_name), target.render()) }
                        else { format!("impl {}<{}> for {}", bare_name(trait_name), trait_arguments.iter().map(a::Type::render).collect::<Vec<_>>().join(", "), target.render()) };
                    // What a message calls each of this impl's methods (`diagnostic::source_spelling`).
                    if number.is_some() && !owner.starts_with("Closure#") {
                        let filed = if blanket { format!("#{trait_name}") } else { owner.clone() };
                        for (method, _) in &methods {
                            let method = method.name.rsplit('.').next().unwrap_or(&method.name);
                            crate::diagnostic::name_impl_method(&lifted(&filed, method, number), &header);
                        }
                    }
                    program.implements.push(a::Implements {
                        header, trait_name: trait_name.clone(), arguments: trait_arguments.clone(), target: if blanket { format!("#{}", generics[0]) } else { owner.clone() }, self_type: target.clone(),
                        number, outputs: outputs.iter().map(|(output, given, _)| (output.clone(), given.clone(), declared.outputs.iter().any(|o| o.name == *output && o.any), true)).collect(), projections: projections.clone(),
                        bounds: bounds.clone(), module: file(&methods, &span), at: span.start, derived: declared_at.contains(&span.start), parameters: generics.clone(), any: any.clone(),
                    });
                    for (method, _) in &mut methods { method.projections = projections.clone(); }
                }
                let record_name = match &target { a::Type::Named(n, _) => n.clone(), _ => String::new() };
                for (mut method, at) in methods {
                    if let Some(trait_name) = &implements && let Some(declared) = traits.get(trait_name) { inherit(&mut method, &declared.methods, &at)?; }
                    if method.generics.iter().any(|g| generics.contains(g)) { return Err(refuse(&at, "a method type parameter repeats one of its impl block")); }
                    // A view receiver's fields take their types from the record, as this impl applies it.
                    if method.parameters.iter().any(|(n, _)| n.starts_with("self#")) {
                        if implements.is_some() { return Err(refuse(&at, "a trait method's receiver is the whole value: a view receiver is for a type's own methods")); }
                        let Some((parameters, fields, kept)) = records.get(&record_name) else { return Err(refuse(&at, "a view receiver is for the methods of a record type")) };
                        // A field written alone could break what the type keeps true of all its
                        // fields; such a type is changed only where a proof covers the whole
                        // (found by adversarial review round 13).
                        if *kept && method.parameters.iter().any(|(n, t)| n.starts_with("self#") && matches!(t, a::Type::Borrow { mutable: true, .. })) {
                            return Err(refuse(&at, "a type with an invariant is changed only in a function whose proof covers it: a view receiver may lend its fields shared (`&field`), not `&mut`"));
                        }
                        let names: BTreeMap<String, a::Type> = parameters.iter().cloned().zip(arguments.iter().cloned()).collect();
                        // A field that is itself a shared reference is passed as it is, and the body
                        // reads it without a dereference (adversarial review round 23).
                        let mut passed = Vec::new();
                        for (parameter, ty) in method.parameters.iter_mut() {
                            let a::Type::Borrow { inner, mutable, .. } = ty else { continue };
                            let a::Type::Named(marker, field) = inner.as_ref() else { continue };
                            if marker != "#FieldOf" { continue; }
                            let [a::Type::Named(field, _)] = field.as_slice() else { continue };
                            let Some((_, field_ty)) = fields.iter().find(|(n, _)| n == field) else {
                                return Err(Diagnostic::new("W0401", at.clone(), format!("`{record_name}` has no field `{field}` for this view receiver to borrow")));
                            };
                            let field_ty = for_type(field_ty, &names);
                            if matches!(field_ty, a::Type::Borrow { .. }) {
                                if *mutable { return Err(Diagnostic::new("W0401", at.clone(), format!("`{field}` holds a reference: a view receiver lends it shared (`&{field}`); a reference field is never changed through `&mut`"))); }
                                *ty = field_ty;
                                passed.push(parameter.clone());
                            } else { **inner = field_ty; }
                        }
                        for statement in &mut method.body {
                            statement.visit_exprs_mut(&mut |e| {
                                if let a::Expression::Unary("*", inner) = &e.kind && let a::Expression::Name(n) = &inner.kind && passed.contains(n) {
                                    e.kind = a::Expression::Name(n.clone());
                                    return true;
                                }
                                false
                            });
                        }
                    }
                    // A private trait's methods are private to its file, as the trait is: the parser
                    // marks every trait impl's methods public, before it knows the trait (review round
                    // 6 of recipes: another file called `pt.Token.make()` of a private `Mk` and minted
                    // the sealed `Token`; round 7: `n.z()` of a private blanket `Z` from another file
                    // minted a sealed type).
                    if let Some(trait_name) = &implements && private_traits.contains(trait_name.as_str()) { method.public = false; }
                    // One name for each method of a type, whichever block gives it; a trait with
                    // type parameters gives it once for each of the type's impls of that trait.
                    match namespace.entry(name(owner, &method.name)) {
                        std::collections::btree_map::Entry::Vacant(free) => { free.insert(implements.clone()); }
                        std::collections::btree_map::Entry::Occupied(taken) => match (taken.get(), &implements) {
                            (Some(first), Some(trait_name)) if first == trait_name && number.is_some() => {}
                            // `fn(U64) -> U64` beside `fn(U64, U64) -> U64`: two call traits.
                            (Some(first), Some(trait_name)) if (call_bound(first) && call_bound(trait_name)) || (once_bound(first) && once_bound(trait_name)) => {}
                            // A closure's `Discard` beside its call-once trait's own `discard`:
                            // the compiler wrote both, and they do the same.
                            (Some(first), Some(trait_name)) if owner.starts_with("Closure#") && once_bound(first) && trait_name.split('@').next() == Some("Discard") => {}
                            // The same trait twice, with no type arguments to tell the impls apart.
                            (Some(first), Some(trait_name)) if first == trait_name => {
                                let earlier = program.implements.iter().find(|i| i.trait_name == *trait_name && (if blanket { i.target.starts_with('#') } else { i.target == *owner })).map_or(0, |i| i.at);
                                return Err(refused(&span, overlaps(trait_name, earlier)));
                            }
                            _ => return Err(refuse(&at, "this type already has a method of this name: a type's own methods and those of the traits it implements share one namespace")),
                        },
                    }
                    method.name = lifted(owner, &method.name, number);
                    // An impl's own parameters come first, with the block's `nosuspend` flags
                    // (its associated types, added after them, have none); the method's flags
                    // stay beside its own parameters.
                    method.nosuspend = generics.iter().enumerate().map(|(index, _)| nosuspend.get(index).copied().unwrap_or(false)).chain(method.nosuspend).collect();
                    method.inherited = generics.len();
                    method.generics = generics.iter().cloned().chain(method.generics).collect();
                    method.any = any.iter().copied().chain(method.any).collect();
                    method.bounds = bounds.iter().cloned().chain(method.bounds).collect();
                    // And the block's lifetimes, before the method's own.
                    method.lifetimes = a::Lifetimes {
                        names: lifetimes.names.iter().cloned().chain(method.lifetimes.names).collect(),
                        inherited: lifetimes.names.len(),
                        outlives: lifetimes.outlives.iter().cloned().chain(method.lifetimes.outlives).collect(),
                        types: lifetimes.types.iter().cloned().chain(method.lifetimes.types).collect(),
                    };
                    // A type's own method may have associated types of its own bounds, and of its block's.
                    if implements.is_none() { project_function(&mut method, &traits)?; }
                    out.push(a::Declaration::Function(method));
                }
            }
            a::Declaration::Function(mut function) => {
                project_function(&mut function, &traits)?;
                out.push(a::Declaration::Function(function));
            }
            other => out.push(other),
        }
    }
    program.declarations = out;
    Ok(program)
}

/// Whether a bound is a call-once trait (`WitchyOnce0<()>`, `WitchyOnce1<U64, ()>`): work run
/// once, which takes over what it holds (closure.rs writes these traits).
/// A function type as a bound (`F: fn(U64) -> U64`, closure.rs `WitchyFn<n>`).
pub(super) fn call_bound(bound: &str) -> bool {
    bound.strip_prefix("WitchyFn").and_then(|rest| rest.split('<').next()).is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}
pub(super) fn once_bound(bound: &str) -> bool {
    bound.strip_prefix("WitchyOnce").and_then(|rest| rest.split('<').next()).is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}
