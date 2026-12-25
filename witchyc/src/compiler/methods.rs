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

pub(super) fn missing_projection(ty: &a::Type, at: &std::ops::Range<usize>) -> Diagnostic {
    let shown = defaults::shown(ty).replace(".#extent#", ".").replace(".#flag#", ".");
    refused(at, format!("no bound gives `{shown}` here"))
}

/// The function a method becomes.
pub(super) fn name(owner: &str, method: &str) -> String { format!("{owner}.{method}") }

/// Recover the source name of a lifted default body (`parser::default_function`).
/// The forwarding method of a blanket impl is instead `#Trait.method`.
pub(super) fn default_name(function: &str) -> Option<String> {
    let (owner, method) = function.split_once('#')?;
    if owner.is_empty() || owner.contains('.') || method.contains(['.', '#'])
        || !method.starts_with(|c: char| c == '_' || c.is_alphabetic())
    {
        return None;
    }
    Some(name(owner.split('@').next()?, method.split('@').next()?))
}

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
    let region = |l: &String| match names.get(l) {
        Some(a::Type::Lifetime(actual)) => actual.clone(),
        _ => l.clone(),
    };
    match ty {
        a::Type::Named(name, arguments) if name == "Witchy#Array" && arguments.len() == 2 => {
            let element = for_type(&arguments[0], names);
            let term = for_type(&arguments[1], names);
            // Compare the trait's length after applying the selected
            // arguments. A closed term has the ordinary array spelling.
            if let Some(length) = super::semantic_types::Constant::length(&term) {
                return a::Type::Array { element: Box::new(element), length };
            }
            a::Type::Named(name.clone(), vec![element, term])
        }
        a::Type::Named(name, arguments) if !arguments.is_empty() && name.contains('.')
            && arguments.iter().all(|a| matches!(a, a::Type::Lifetime(_)))
            && matches!(names.get(name), Some(a::Type::Named(path, args)) if path.contains('.') && args.is_empty()) => {
            let mut path = names[name].clone();
            if let a::Type::Named(_, args) = &mut path {
                args.extend(arguments.iter().map(|t| for_type(t, names)));
            }
            path
        }
        a::Type::Named(name, arguments) if arguments.iter().all(|a| matches!(a, a::Type::Lifetime(_)))
            && names.contains_key(name) && !matches!(&names[name], a::Type::Named(marker, _) if marker == "#Family") =>
            names[name].clone(),
        a::Type::Named(name, arguments) if name.contains('.') => {
            if let Some(a::Type::Named(marker, parts)) = names.get(name) && marker == "#Family" {
                let args = arguments.iter().map(|t| for_type(t, names)).collect::<Vec<_>>();
                if let Some(result) = families::instantiate(parts, &args) { return result; }
            } else if let Some(a::Type::Named(head, inputs)) = names.get(name)
                && let Some(item) = head.strip_prefix("#FamilyHead:") {
                // A method's own family belongs to its declaring trait.
                // Only substitute the method arguments here. The head
                // and receiver already came from the caller's scope.
                let mut args = inputs.clone();
                args.extend(arguments.iter().map(|t| for_type(t, names)));
                return a::Type::Named(format!("#as:{item}"), args);
            }
            let (root, tail) = name.split_once('.').unwrap();
            let path = match names.get(root) {
                Some(a::Type::Named(new, args)) if args.is_empty() => format!("{new}.{tail}"),
                _ => name.clone(),
            };
            a::Type::Named(path, arguments.iter().map(|t| for_type(t, names)).collect())
        }
        a::Type::Named(name, arguments) => a::Type::Named(name.clone(), arguments.iter().map(|t| for_type(t, names)).collect()),
        a::Type::Borrow { mutable, inner, lifetime } => a::Type::Borrow { mutable: *mutable, inner: Box::new(for_type(inner, names)), lifetime: lifetime.as_ref().map(region) },
        a::Type::Array { element, length } => a::Type::Array { element: Box::new(for_type(element, names)), length: *length },
        a::Type::Slice(inner) => a::Type::Slice(Box::new(for_type(inner, names))),
        a::Type::Record(fields) => a::Type::Record(fields.iter().map(|(n, t)| (n.clone(), for_type(t, names))).collect()),
        a::Type::Union(variants) => a::Type::Union(variants.iter().map(|(n, t)| (n.clone(), t.as_ref().map(|t| for_type(t, names)))).collect()),
        a::Type::Lifetime(l) => a::Type::Lifetime(region(l)),
        a::Type::Unit => ty.clone(),
    }
}

struct Trait {
    interfaces: BTreeMap<String, BTreeSet<String>>,
    input_bounds: Vec<Vec<String>>, constraints: Vec<(a::Type, Vec<String>)>, alias: bool, type_defaults: Vec<a::Type>, generics: Vec<String>, supers: Vec<String>, outputs: Vec<a::AssociatedType>, methods: Vec<a::Function>, defaults: Vec<String> }

mod premises;
mod synonyms;
use synonyms::Keep;

#[derive(Default)]
struct Traits {
    declared: BTreeMap<String, Trait>,
    synonyms: synonyms::Synonyms,
}

impl std::ops::Deref for Traits {
    type Target = BTreeMap<String, Trait>;
    fn deref(&self) -> &Self::Target { &self.declared }
}

impl std::ops::DerefMut for Traits {
    fn deref_mut(&mut self) -> &mut Self::Target { &mut self.declared }
}

/// A supertrait's arguments are written over the trait's own inputs and
/// Self. Substitute them before combining equations on the same head.
fn widen(parameter: &str, bounds: &mut Vec<String>, traits: &Traits, at: &std::ops::Range<usize>) -> Result<(), Diagnostic> {
    if bounds.is_empty() { return Ok(()); }
    premises::widen_on(&a::Type::Named(parameter.to_owned(), vec![]), bounds, traits, at)
}
/// `widen` for each type parameter of a list.
fn widen_all(generics: &[String], bounds: &mut [Vec<String>], traits: &Traits, at: &std::ops::Range<usize>) -> Result<(), Diagnostic> {
    for (parameter, bounds) in generics.iter().zip(bounds.iter_mut()) { widen(parameter, bounds, traits, at)?; }
    Ok(())
}
/// `widen` for an opaque result (`-> impl Ordered`): what the caller has is an `Eq` too.
fn widen_opaque(f: &mut a::Function, traits: &Traits) -> Result<(), Diagnostic> {
    let a::Type::Named(name, written) = &mut f.result else { return Ok(()) };
    if name != "#OpaqueResult" { return Ok(()); }
    let at = &f.span;
    let mut bounds: Vec<String> = written.iter().filter(|t| !matches!(t, a::Type::Lifetime(_))).map(a::Type::render).collect();
    widen("Self", &mut bounds, traits, at)?;
    // A parent can complete or merge an earlier bound. Preserve lifetime
    // captures and rebuild all the trait applications, including the prefix.
    written.retain(|t| matches!(t, a::Type::Lifetime(_)));
    if bounds.iter().any(|b| b.starts_with(constants::ALIAS)) {
        let receiver = a::Type::Named("Self".into(), vec![]);
        let mut clauses = Vec::new();
        constants::attach(&receiver, &mut bounds, &mut clauses, at, traits)?;
        for (subject, tests) in clauses {
            if tests.is_empty() {
                f.predicates.push((subject, tests));
                continue;
            }
            let [test] = tests.as_slice() else { return Err(refuse(at, "invalid opaque result constraint")); };
            if test.starts_with("#range:") && subject == receiver {
                written.push(a::Type::Named(test.clone(), vec![]));
            } else if test.starts_with("Witchy#Compare#")
                && let a::Type::Named(operands, mut args) = subject && operands == "Witchy#Operands" {
                // Self is the hidden result, never the surrounding method
                // receiver. Keep this path until the producer is checked.
                let mut pending = args.iter_mut().collect::<Vec<_>>();
                while let Some(t) = pending.pop() {
                    if let a::Type::Named(n, children) = t {
                        if n.starts_with("#as:#extent#") && children.first() == Some(&receiver) {
                            n.replace_range(..4, "#result:");
                        }
                        pending.extend(children);
                    }
                }
                written.push(a::Type::Named(test.clone(), args));
            } else {
                return Err(refuse(at, "invalid opaque result predicate"));
            }
        }
    }
    for added in &bounds {
        let (name, arguments, bindings) = crate::parser::parse_bound(added).map_err(|e| Diagnostic::new("W0401", at.clone(), e.message))?;
        written.push(a::Type::Named(name, arguments.into_iter().chain(bindings.into_iter().map(|(bound, t)| a::Type::Named(format!("={bound}"), vec![t]))).collect()));
    }
    Ok(())
}
/// The function that is given a type to say it implements a trait's supertraits.
/// Keep the witness disjoint from a default method named `supertraits`.
fn supertraits(trait_name: &str) -> String { format!("{trait_name}#witness#supertraits") }
fn written(name: String, module: u32, span: &std::ops::Range<usize>, body: Vec<a::Statement>) -> a::Function {
    a::Function::generated(name, module, span, body)
}

/// The method an impl has by leaving a default method out: the trait's signature with the
/// impl's types put in, and a body that calls the function holding the default's body
/// (`parser::default_function`) with `Self` and the trait's parameters given. So the type has
/// the method as it has its others, and whatever finds a type's methods finds it.
fn defaulted(trait_name: &str, signature: &a::Function, header: &Header, target: &a::Type, trait_arguments: &[a::Type], module: u32, span: &std::ops::Range<usize>) -> Result<a::Function, Diagnostic> {
    let mut method = signature.clone();
    // Like a written implementation, the forwarding method receives
    // the trait clauses once from inherit, in its own scalar scope.
    method.requires.clear();
    method.ensures.clear();
    method.required = false;
    method.module = module;
    method.public = true;
    method.span = span.clone();
    for (_, ty) in &mut method.parameters { *ty = for_type(ty, &header.names); }
    method.result = for_type(&method.result, &header.names);
    for bs in &mut method.bounds { instantiate_bounds(bs, &header.names)?; }
    instantiate_predicates(&mut method.predicates, &header.names)?;
    let given = std::iter::once(target).chain(trait_arguments).map(a::Type::render).chain(signature.generics.iter().filter(|g| !g.contains('#')).cloned()).collect::<Vec<_>>().join(", ");
    let at = |kind: a::Expression| a::Expr { kind, span: span.clone() };
    let callee = at(a::Expression::Name(format!("{}<{given}>", crate::parser::default_function(trait_name, &signature.name))));
    let call = at(a::Expression::Call(Box::new(callee), method.parameters.iter().map(|(name, _)| at(a::Expression::Name(name.clone()))).collect()));
    method.body = vec![if method.result == a::Type::Unit { a::Statement::Expr(call) } else { a::Statement::Return(Some(call), span.clone()) }];
    Ok(method)
}

mod closed;
mod defaults;
mod families;
mod opaque;
mod dynamic;
mod constants;
pub(super) use constants::scalar;
mod projections;
use projections::Written;

/// The bounds of the type parameter an associated type becomes: a generic associated type
/// (`type Item<'a>`) is held as a view, its value borrowing what gave it. (`Any` is kept beside
/// the bounds.)
fn kinds(output: &a::AssociatedType) -> Vec<String> {
    if let Some((_, kind)) = constants::scalar(&output.name) {
        return vec![format!("Witchy#Const{kind}")];
    }
    let mut bounds = output.bounds.clone();
    if !output.lifetimes.is_empty() { bounds.push(crate::compiler::check::LENT.to_string()); }
    bounds
}

/// Read the output guarantee in the receiver's scope. Trait arguments
/// and equality bindings must be substituted together.
fn instantiate_bounds(bounds: &mut [String], names: &BTreeMap<String, a::Type>) -> Result<(), Diagnostic> {
    for bound in bounds.iter_mut().filter(|b| b.contains('<')) {
        let (head, inputs, bindings) = crate::parser::parse_bound(bound)?;
        let terms = inputs.iter().map(|t| for_type(t, names)).chain(bindings.into_iter().map(|(key, ty)|
            a::Type::Named(format!("={key}"), vec![for_type(&ty, names)]))).collect();
        *bound = a::Type::Named(head, terms).render();
    }
    Ok(())
}

fn instantiate_predicates(predicates: &mut [(a::Type, Vec<String>)], names: &BTreeMap<String, a::Type>) -> Result<(), Diagnostic> {
    for (receiver, bounds) in predicates {
        *receiver = for_type(receiver, names);
        if let [test] = bounds.as_mut_slice() && test.starts_with("#test:") {
            // Only the optional qualifying trait head can mention types.
            if let Some(head) = test.splitn(6, ':').nth(5) && head.contains('<') {
                let mut head = head.to_owned();
                test.truncate(test.len() - head.len());
                instantiate_bounds(std::slice::from_mut(&mut head), names)?;
                test.push_str(&head);
            }
        } else if let [test] = bounds.as_mut_slice() && test.starts_with("#range:") {
            if test.contains('<') {
                let (head, range) = super::impls::ConstInterval::split(test)?;
                let mut head = head.to_owned();
                instantiate_bounds(std::slice::from_mut(&mut head), names)?;
                if let Some(r) = range {
                    *test = format!("#range:{head}:{}:{}:{}", r.item, r.lo, r.hi);
                }
            }
        } else {
            instantiate_bounds(bounds, names)?;
        }
    }
    Ok(())
}

/// Whether any bound here may give or bind an associated type.
fn projects(bounds: &[Vec<String>], traits: &Traits) -> bool {
    bounds.iter().flatten().any(|bound| bound.contains(" = ") || bound.starts_with('.') || traits.get(bound_name(bound)).is_some_and(|t| !t.outputs.is_empty()))
}

// A where predicate contributes the same evidence as a direct bound,
// but stays on its complete receiver under every substitution. Its
// spelling is only used for demand collection and diagnostics.
fn projection_subject<'a>(root: &a::ProjectionRoot, names: &'a [String]) -> std::borrow::Cow<'a,str> {
    match root {
        a::ProjectionRoot::Slot(i) => std::borrow::Cow::Borrowed(&names[*i as usize]),
        a::ProjectionRoot::Applied(ty) => std::borrow::Cow::Owned(projections::subject(ty)),
    }
}

/// The associated types of these type parameters' bounds, written out: each bound loses what it
/// binds (`Seq<Item = U64>` is `Seq`), and each associated type left unbound becomes one more
/// type parameter, after the others, named `Parameter.Name`.
fn project(demand: Option<&BTreeSet<String>>, generics: &mut Vec<String>, any: &mut Vec<bool>, bounds: &mut Vec<Vec<String>>, predicates: &mut Vec<(a::Type, Vec<String>)>, traits: &Traits, data: &[a::DataBounds], at: &std::ops::Range<usize>) -> Result<(Vec<a::Projection>, Written), Diagnostic> {
    let mut written = Written::default();
    if predicates.is_empty() && !projects(bounds, traits) { return Ok((Vec::new(), written)); }
    written.synonyms = traits.synonyms.clone();
    // `where` clauses on associated types (`.Item: Show`, parser.rs `where_clauses`), taken
    // out of the bounds: each is for the type parameter its associated type becomes.
    let mut clauses = Vec::new();
    let mut equations = Vec::new();
    for (parameter, bounds) in bounds.iter_mut().enumerate() {
        bounds.retain(|bound| {
            if let Some((output, value)) = bound.strip_prefix('.').and_then(|rest| rest.split_once(" = "))
                && !output.contains(": ") {
                equations.push((format!("{}.{output}", generics[parameter]), value.to_owned()));
                return false;
            }
            let Some((output, listed)) = bound.strip_prefix('.').and_then(|rest| rest.split_once(": ")) else { return true };
            let (path, arity) = output.split_once('<').map_or((output, None), |(path, args)| (path, Some(args.split(',').count())));
            clauses.push((format!("{}.{path}", generics[parameter]), None, arity, listed.split(crate::parser::WHERE_BETWEEN).map(str::to_string).collect::<Vec<_>>()));
            false
        });
    }
    let mut projections: Vec<a::Projection> = Vec::new();
    // The parameters written, then those made here, whose own bounds may give more
    // (`where I.Item: Seq`).
    // A qualified lifetime-only clause selects one of the ordinary
    // outputs. Resolve families with fixed inputs after their surrounding
    // scope, so a projected input has the same meaning as in the body.
    let mut ranked = Vec::new();
    let mut formation = Vec::new();
    for (mut receiver, requirements) in predicates.extract_if(.., |(ty, _)| ty.quantified_family()) {
        traits.synonyms.ranked_head(&mut receiver, |term| formation.push((term, Vec::new())));
        if let a::Type::Named(name, args) = &receiver && let Some(item) = name.strip_prefix("#as:")
            && let [a::Type::Named(owner, _), head, inputs @ ..] = args.as_slice()
            && inputs.iter().all(|t| matches!(t, a::Type::Lifetime(_))) {
            clauses.push((format!("{owner}.{item}"), Some(head.clone()), Some(inputs.len()), requirements));
        } else {
            ranked.push((receiver, requirements));
        }
    }
    predicates.extend(formation);
    let mut attached_paths = BTreeSet::new();
    let mut from = 0;
    let mut processed = 0;
    while processed < predicates.len() || from < generics.len() || !ranked.is_empty() {
        let end = generics.len();
        // Each associated type in reach: the parameter, its bound's trait and arguments, the name,
        // and the type the bound binds it to.
        let mut found: Vec<projections::Source<'_>> = Vec::new();
        let direct = bounds.iter_mut().enumerate().skip(from)
            .map(|(i, bs)| (a::ProjectionRoot::Slot(i as u32), bs));
        // A solved projection can introduce a new premise whose subject
        // has outputs of its own. Consume each premise just once.
        let start = processed;
        processed = predicates.len();
        let applied = predicates[start..].iter_mut().filter(|(_, bs)| {
            bs.iter().any(|b| b.contains(" = ") || traits.get(bound_name(b)).is_some_and(|t| !t.outputs.is_empty()))
        }).map(|(ty, bs)| {
            let root = match ty {
                a::Type::Named(n, args) if args.is_empty() => generics.iter().position(|g| g == n)
                    .map(|i| a::ProjectionRoot::Slot(i as u32)),
                _ => None,
            };
            (root.unwrap_or_else(|| a::ProjectionRoot::Applied(Box::new(ty.clone()))), bs)
        });
        for (parameter, bounds) in direct.chain(applied) {
            for bound in bounds.iter_mut() {
                let Some(declared) = traits.get(bound_name(bound)) else { continue };
                if declared.outputs.is_empty() && !bound.contains(" = ") { continue; }
                let (trait_name, arguments, mut bindings) = crate::parser::parse_bound(bound).map_err(|e| Diagnostic::new("W0401", at.clone(), e.message))?;
                for output in declared.outputs.iter().filter(|o| o.parameters.is_empty()) {
                    let bound_to = bindings.iter().position(|(name, _)| *name == output.name).map(|index| bindings.remove(index).1);
                    // A generic associated type (`type Item<'a>`) gives a type per lifetime: bound to
                    // one type parameter, that parameter would stand for every item and borrow from
                    // none of the steps (review of stage 3, `g6`). Rust: E0107.
                    if bound_to.is_some() && !output.lifetimes.is_empty() {
                        let shown = trait_name.split('@').next().unwrap_or(&trait_name);
                        return Err(refused(at, format!("missing generics for associated type `{shown}.{}`: it is a generic associated type (`type {}<{}>`), whose type depends on the step that gives it, so a bound cannot bind it to one type: name it where it is used, `{}.{}<'a>`, with the lifetime of the `&'a mut` it is given by", output.name, output.name, output.lifetimes.join(", "), projection_subject(&parameter, generics), output.name)));
                    }
                    if bindings.iter().any(|(name, _)| *name == output.name) { return Err(refused(at, format!("a bound binds each associated type once: `{}` is bound twice in `{bound}`", output.name))); }
                    if bound_to.is_none() && let Some(paths) = demand {
                        let key = format!("{}.{}", projection_subject(&parameter, generics), output.name);
                        if !paths.contains(&key) && !attached_paths.contains(&key)
                            && !matches!(&parameter, a::ProjectionRoot::Applied(t)
                                if projections::applied_demand(paths, t, &output.name, &traits.synonyms)) { continue; }
                    }
                    found.push((parameter.clone(), trait_name.clone(), arguments.clone(), output, bound_to));
                }
                if let Some((name, _)) = bindings.first() {
                    let shown = trait_name.split('@').next().unwrap_or(&trait_name);
                    return Err(refused(at, format!("`{shown}` has no associated type `{name}`: a bound binds the types its trait declares with `type Name`")));
                }
                *bound = if arguments.is_empty() { trait_name } else { a::Type::Named(trait_name, arguments).render() };
            }
        }
        // Several paths through supertraits can reach one output. One equation
        // supplies the evidence for them all. Never choose by declaration order.
        let mut unique: Vec<projections::Source<'_>> = Vec::new();
        for (parameter, head, inputs, output, binding) in found {
            if let Some(i) = unique.iter().position(|(p, t, args, o, _)| *p == parameter && *t == head && o.name == output.name && traits.synonyms.same_inputs(args, &inputs)) {
                let prior = &mut unique[i].4;
                if let Some(value) = binding {
                    if let Some(other) = prior.as_ref() {
                        match traits.synonyms.keep(other, &value) {
                            Some(Keep::Left) => continue,
                            Some(Keep::Right) => {}
                            Some(Keep::Both) => {
                                // Form this alias as well. An empty list
                                // introduces no further trait premise.
                                predicates.push((value, Vec::new()));
                                continue;
                            }
                            None => return Err(refused(at, format!("conflicting bindings for `({} as {}).{}`", projection_subject(&parameter, generics), a::Type::Named(head, inputs).render(), output.name))),
                        }
                    }
                    *prior = Some(value);
                }
            } else {
                unique.push((parameter, head, inputs, output, binding));
            }
        }
        // An equality on a short name selects a unique bound. Keep a nested
        // path pending until its receiver has been introduced.
        let mut i = 0;
        while i < equations.len() {
            projections::redirect(&mut equations[i].0, &unique, generics, at)?;
            let (path, value) = &equations[i];
            let mut matches = unique.iter_mut().filter(|(p, _, _, item, _)| {
                path.rsplit_once('.').is_some_and(|(root, name)| root == projection_subject(p, generics) && name == item.name)
            });
            let Some((_, _, _, item, binding)) = matches.next() else {
                i += 1;
                continue;
            };
            if matches.next().is_some() { return Err(refused(at, format!("ambiguous associated type `{path}` in equality"))); }
            if !item.lifetimes.is_empty() { return Err(refused(at, format!("missing generics for associated type `{path}`"))); }
            let ty = crate::parser::parse_type(value).map_err(|e| refused(at, e.message.to_string()))?;
            match binding.as_ref().map_or(Some(Keep::Right), |prior| traits.synonyms.keep(prior, &ty)) {
                Some(Keep::Left) => {}
                Some(Keep::Right) => *binding = Some(ty),
                Some(Keep::Both) => predicates.push((ty, Vec::new())),
                None => return Err(refused(at, format!("conflicting bindings for `{path}`"))),
            }
            // An earlier equation may now have a known receiver.
            let revisit = equations[..i].iter().position(|(earlier, _)|
                earlier.strip_prefix(path).is_some_and(|rest| rest.starts_with('.')));
            equations.swap_remove(i);
            if let Some(index) = revisit { i = index; }
        }
        for (path, ..) in &mut clauses { projections::redirect(path, &unique, generics, at)?; }
        // Prefer a universally quantified receiver as the representative
        // for elided uses when the same head also has named premises.
        if unique.iter().any(|(p, ..)| projections::universal(p)) {
            unique.sort_by_key(|(p, ..)| match p {
                a::ProjectionRoot::Slot(_) => 0,
                _ if projections::universal(p) => 1,
                _ => 2,
            });
        }
        projections::order_inputs(&mut unique, generics, data);
        let found = unique;
        for (index, (parameter, trait_name, arguments, output, bound_to)) in found.iter().enumerate() {
            let spelled = format!("{}.{}", projection_subject(parameter, generics), output.name);
            let head = a::Type::Named(trait_name.clone(), arguments.clone());
            let universal = projections::universal(parameter);
            if !universal && let a::ProjectionRoot::Applied(t) = parameter
                && let a::Type::Borrow { lifetime: Some(l), mutable, inner } = t.as_ref() {
                // A reference implementation covers every receiver
                // lifetime. Reuse its rigid layout for the same trait
                // inputs, retaining the lifetime at each written use.
                if bound_to.is_none() && let Some(slot) = projections.iter().find_map(|p| {
                    if p.trait_name != *trait_name || p.arguments != *arguments || p.name != output.name { return None; }
                    let a::ProjectionRoot::Applied(s) = &p.receiver else { return None };
                    let a::Type::Borrow { mutable: m, inner: i, .. } = s.as_ref() else { return None };
                    let a::Type::Named(n, args) = &p.ty else { return None };
                    (m == mutable && i == inner && args.is_empty() && n.contains("#subject#")).then_some(n)
                }) {
                    let args = vec![a::Type::Lifetime(l.clone())];
                    written.add(spelled, head, a::Type::Named(slot.clone(), args), false, false, output.lifetimes.len());
                    continue;
                }
            }
            let shared = found.iter().enumerate().any(|(other, (p, _, _, o, _))| other != index && p == parameter && o.name == output.name);
            let mut asked = if bound_to.is_some() { output.bounds.clone() } else { kinds(output) };
            if asked.iter().any(|bound| bound.contains('<')) {
                let receiver = match parameter {
                    a::ProjectionRoot::Slot(i) => a::Type::Named(generics[*i as usize].clone(), Vec::new()),
                    a::ProjectionRoot::Applied(ty) => ty.as_ref().clone(),
                };
                let mut names = BTreeMap::from([("Self".to_owned(), receiver)]);
                names.extend(traits[trait_name].generics.iter().cloned().zip(arguments.iter().cloned()));
                instantiate_bounds(&mut asked, &names)?;
            }
            // A where clause follows the output whether it is open or
            // equated to an existing type.
            let applies = |of: &String, selected: &Option<a::Type>| {
                of == &spelled && selected.as_ref().map_or(!shared, |target| traits.synonyms.covers(&head, target))
            };
            if clauses.iter().any(|(of, selected, arity, _)| applies(of, selected) && arity.is_some_and(|n| n != output.lifetimes.len())) {
                return Err(refused(at, format!("higher-ranked bound on `{spelled}` needs {} lifetime arguments", output.lifetimes.len())));
            }
            clauses.retain(|(of, selected, _, traits)| {
                if !applies(of, selected) { return true; }
                for bound in traits { if !asked.contains(bound) { asked.push(bound.clone()); } }
                false
            });
            let ty = match bound_to {
                Some(ty) => {
                    // A solved projection keeps the same guarantees as
                    // an open slot. The declaration checker discharges
                    // closed requirements without assuming them.
                    if !asked.is_empty() {
                        premises::widen_on(ty, &mut asked, traits, at)?;
                        if asked.iter().any(|b| b.starts_with(constants::ALIAS)) {
                            constants::attach(ty, &mut asked, predicates, at, traits)?;
                        }
                        let slot = match ty {
                            a::Type::Named(n, args) if args.is_empty() => generics.iter().position(|g| g == n),
                            _ => None,
                        };
                        asked.retain(|b| !slot.is_some_and(|i| bounds[i].contains(b))
                            && !predicates.iter().any(|(subject, bs)| subject == ty && bs.contains(b)));
                        if !asked.is_empty() {
                            if predicates.len() >= 4096 { return Err(refuse(at, "associated type expansion exceeds 4096 predicates")); }
                            predicates.push((ty.clone(), asked));
                        }
                    }
                    ty.clone()
                }
                None => {
                    // Two bounds each give one: neither takes the plain name.
                    let name = match parameter {
                        a::ProjectionRoot::Applied(_) => format!("{}#subject#{}", output.name, generics.len()),
                        _ if shared || generics.contains(&spelled) => format!("{spelled}#{index}"),
                        _ => spelled.clone(),
                    };
                    if generics.len() >= 4096 { return Err(refuse(at, "associated type expansion exceeds 4096 parameters")); }
                    generics.push(name.clone());
                    any.push(output.any);
                    widen(&name, &mut asked, traits, at)?;
                    if asked.iter().any(|b| b.starts_with(constants::ALIAS)) {
                        let mut attached = Vec::new();
                        constants::requirements(std::slice::from_ref(&name), std::slice::from_mut(&mut asked),
                            &mut attached, at, traits)?;
                        if demand.is_some() {
                            constants::needs(&attached, &mut attached_paths);
                        }
                        predicates.extend(attached);
                    }
                    bounds.push(asked);
                    a::Type::Named(name, Vec::new())
                }
            };
            if let a::ProjectionRoot::Applied(t) = parameter && matches!(t.as_ref(), a::Type::Named(..)) {
                written.applied(t, &spelled);
            }
            written.add(spelled, head, ty.clone(), bound_to.is_some(), universal, output.lifetimes.len());
            projections.push(a::Projection { receiver: parameter.clone(), trait_name: trait_name.clone(), arguments: arguments.clone(), name: output.name.clone(), ty });
        }
        from = end;
        if !ranked.is_empty() && processed == predicates.len() && from == generics.len() {
            let mut apps = families::Applications { data, traits, generics, any, bounds, projections: &mut projections, at };
            apps.quantified(&written, std::mem::take(&mut ranked), predicates)?;
        }
    }
    if let Some((path, _)) = equations.first() {
        return Err(refused(at, format!("no bound declares `{path}` in this equality")));
    }
    if let Some((spelled, ..)) = clauses.first() {
        return Err(refused(at, format!("a `where` clause bounds an associated type that a bound of the parameter gives and leaves open: `{spelled}` is not one (no bound gives it, a bound binds it to a type, or two bounds each give one)")));
    }
    // A bound type may itself be written as a projection (`J: Seq<Item = I.Item>`).
    for projection in &mut projections {
        if let a::ProjectionRoot::Applied(receiver) = &mut projection.receiver {
            written.form(receiver, at, predicates)?;
        }
        // An open lending slot denotes the family itself. A source
        // occurrence supplies its own lifetimes when it reads that slot.
        if !written.open_lending_slot(&projection.ty) {
            written.form(&mut projection.ty, at, predicates)?;
        }
        for argument in &mut projection.arguments { written.form(argument, at, predicates)?; }
    }
    constants::applied(predicates, &written, &mut projections, generics, any, bounds, traits, at)?;
    Ok((projections, written))
}

// A premise on a constructed type stays on that complete receiver.
// Alias expansion and missing input defaults apply in all scopes.
fn expand_predicates(
    predicates: &mut Vec<(a::Type, Vec<String>)>,
    traits: &Traits,
    at: &std::ops::Range<usize>,
) -> Result<(), Diagnostic> {
    let mut additional = Vec::new();
    for (receiver, bounds) in predicates.iter_mut() {
        if bounds.first().is_some_and(|s|s.starts_with("#range:") || s.starts_with("Witchy#Compare#")) { continue; }
        premises::widen_on(receiver, bounds, traits, at)?;
        if bounds.iter().any(|b| b.starts_with(constants::ALIAS)) {
            constants::attach(receiver, bounds, &mut additional, at, traits)?;
        }
        for bound in bounds {
            let (name, args, _) = crate::parser::parse_bound(bound)?;
            let Some(decl) = traits.get(&name) else { return Err(refused(at, format!("unknown trait `{name}` in where clause"))); };
            if args.len() != decl.generics.len() {
                return Err(refused(at, format!("expected {} trait inputs for `{name}`", decl.generics.len())));
            }
        }
    }
    predicates.extend(additional);
    Ok(())
}

/// A function's own associated types, written out (`project`).
fn project_function(f: &mut a::Function, traits: &Traits, data: &[a::DataBounds]) -> Result<(), Diagnostic> {
    project_method(f, traits, data, None)
}

fn project_method(f: &mut a::Function, traits: &Traits, data: &[a::DataBounds],
    forwarded: Option<&BTreeSet<String>>) -> Result<(), Diagnostic> {
    constants::requirements(&f.generics, &mut f.bounds, &mut f.predicates, &f.span, traits)?;
    expand_predicates(&mut f.predicates, traits, &f.span)?;
    if f.predicates.is_empty() && !projects(&f.bounds, traits) { return Ok(()); }
    let demand = if let Some(used) = forwarded {
        // Only the method's own binders are left here. Self and the
        // enclosing arguments have been applied by defaulted().
        let call = std::mem::take(&mut f.body);
        let mut demand = projections::leaf_paths(f, data, traits);
        f.body = call;
        if let Some(requested) = &mut demand.paths {
            for p in used {
                if p.split_once('.').is_some_and(|(root, _)| f.generics.iter().any(|n| n == root)) {
                    requested.insert(p.clone());
                }
            }
        }
        demand
    } else {
        projections::leaf_paths(f, data, traits)
    };
    project_body(f, traits, data, demand)
}

fn project_body(f: &mut a::Function, traits: &Traits, data: &[a::DataBounds],
    demand: projections::Demand) -> Result<(), Diagnostic> {
    let at = f.span.clone();
    let before = f.generics.len();
    let (projections, written) = project(demand.paths.as_ref(), &mut f.generics, &mut f.any, &mut f.bounds, &mut f.predicates, traits, data, &at)?;
    f.projections = projections;
    written.function(f)?;
    if families::requested_by(&f.bounds, traits) {
        let start = f.generics.len();
        let mut apps = families::Applications { data, traits, generics:&mut f.generics, any:&mut f.any, bounds:&mut f.bounds, projections:&mut f.projections, at:&at };
        for (_,ty) in &mut f.parameters { apps.read(ty)?; }
        apps.read(&mut f.result)?;
        for (ty, _) in &mut f.predicates { apps.read(ty)?; }
        projections::annotations(&mut f.body, &mut |ty| apps.read(ty))?;
        if demand.applications.len() > 4096 { return Err(refuse(&at, "associated family application limit")); }
        for mut application in demand.applications {
            written.read(&mut application, &at)?;
            apps.read(&mut application)?;
        }
        constants::outputs(&f.generics[start..], &mut f.bounds[start..], &mut f.predicates, &at, traits)?;
    }
    f.nosuspend.extend(std::iter::repeat_n(false, f.generics.len() - before));
    Ok(())
}

fn requirement(item: &a::AssociatedType, trait_name: &str, output: &a::Type, receiver: &a::Type, args: &[a::Type], parameters: &[(String,a::FamilyKind)]) -> String {
    let mut given = vec![output.render()];
    if item.bounds.iter().any(|b| b.contains('<')) {
        given.push(receiver.render());
        given.extend(args.iter().map(a::Type::render));
        given.extend(parameters.iter().map(|(n,_)| n.clone()));
    }
    format!("{trait_name}#requires#{}<{}>", item.name, given.join(", "))
}

/// A trait method's contract is every implementation's: `method` proves the trait's clauses (and
/// any `ensures` of its own), which generic callers rely on.
fn inherit(method: &mut a::Function, trait_name: &str, declared: &Trait, given: &[a::Type],
    outputs: &[(String, a::Type, std::ops::Range<usize>)], at: &std::ops::Range<usize>) -> Result<(), Diagnostic> {
    let Some(signature) = declared.methods.iter().find(|m| m.name == method.name) else { return Ok(()) };
    // A pure trait method is read by contracts as a value of its receiver: each implementation
    // must be pure too, so two calls on an unchanged receiver agree.
    if signature.pure && !method.pure { return Err(refuse(at, "the trait's method is `pure`: so is every implementation of it (`pure fn`)")); }
    if signature.requires.is_empty() && signature.ensures.is_empty() { return Ok(()); }
    if signature.parameters.iter().zip(&method.parameters).any(|((wanted, _), (given, _))| wanted != given) {
        return Err(refuse(at, "an implementation of a trait method with a contract names its parameters as the trait does"));
    }
    method.requires = signature.requires.clone();
    let mut clauses = signature.ensures.clone();
    // A method may rename the trait's scalar slots. Apply that
    // substitution simultaneously, only to the inherited clauses.
    let inputs = constants::inputs(&declared.generics, &declared.input_bounds);
    if method.generics != signature.generics || !inputs.is_empty() || !outputs.is_empty() {
        let rename = |expr: &mut a::Expr| -> Result<(), Diagnostic> {
            let mut failure = None;
            expr.visit_mut(&mut |e| {
                if let a::Expression::Field(base, field) = &mut e.kind
                    && matches!(field.as_str(), "VALUE" | "#const#VALUE")
                    && let a::Expression::Name(name) = &mut base.kind
                    && let Some(i) = signature.generics.iter().position(|n| n == name)
                    && crate::parser::const_generics::scalar_bound(&signature.bounds[i]).is_some() {
                    name.clone_from(&method.generics[i]);
                    return true;
                }
                match constants::inherited(e, outputs, trait_name, &declared.generics).and_then(|done|
                    if done { Ok(true) } else { constants::input(e, &inputs, given) }) {
                    Ok(done) => done,
                    Err(why) => { failure = Some(why); true }
                }
            });
            failure.map_or(Ok(()), Err)
        };
        fn posts(clauses: &mut [a::Postcondition], rename: &dyn Fn(&mut a::Expr) -> Result<(), Diagnostic>) -> Result<(), Diagnostic> {
            for clause in clauses {
                match &mut clause.kind {
                    a::PostconditionKind::Predicate(p) => rename(p)?,
                    a::PostconditionKind::Match { value, arms } => {
                        rename(value)?;
                        for arm in arms { posts(&mut arm.clauses, rename)?; }
                    }
                }
            }
            Ok(())
        }
        method.requires.iter_mut().try_for_each(&rename)?;
        posts(&mut clauses, &rename)?;
    }
    clauses.append(&mut method.ensures);
    method.ensures = clauses;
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

pub(super) const WRONG_SIGNATURE: &str = "this method's parameters and result must match the trait's, with `Self` as the implementing type";

// Keep constructor, reference and array structure in the early check.
// A transparent alias may depend on a bounded projection whose equation
// is available only after we have collected all impl headers.
fn signature_part(left: &a::Type, right: &a::Type, aliases: &BTreeSet<String>,
    pending: &mut Vec<(a::Type, a::Type)>) -> bool {
    if left == right { return true; }
    let alias = |t: &a::Type| matches!(t, a::Type::Named(name, _) if aliases.contains(name));
    if alias(left) || alias(right) {
        // Identically spelled constructors already go through the ordinary
        // lifetime conformance check. Keep the actual regions on an equation
        // requiring alias expansion as well.
        if left.erased() != right.erased() { pending.push((left.clone(), right.clone())); }
        return true;
    }
    match (left, right) {
        (a::Type::Named(n, xs), a::Type::Named(m, ys)) if n == m => {
            let input = |t: &&a::Type| !matches!(t, a::Type::Lifetime(_));
            let mut other = ys.iter().filter(input);
            xs.iter().filter(input).all(|x| other.next().is_some_and(|y| signature_part(x, y, aliases, pending)))
                && other.next().is_none()
        }
        (a::Type::Borrow { mutable: a, inner: x, .. }, a::Type::Borrow { mutable: b, inner: y, .. }) if a == b =>
            signature_part(x, y, aliases, pending),
        (a::Type::Array { element: x, length: n }, a::Type::Array { element: y, length: m }) if n == m =>
            signature_part(x, y, aliases, pending),
        (a::Type::Slice(x), a::Type::Slice(y)) => signature_part(x, y, aliases, pending),
        _ => left.erased() == right.erased(),
    }
}

/// An impl's methods against its trait's: each one of the trait's, with the trait's signature
/// once `Self`, the trait's parameters and its associated types are put in, and none missing.
fn matches_trait(header: &Header, traits: &Traits, methods: &mut [(a::Function, std::ops::Range<usize>)],
    span: &std::ops::Range<usize>, aliases: &BTreeSet<String>, equations: &mut BTreeMap<usize, Vec<(a::Type, a::Type)>>) -> Result<(), Diagnostic> {
    for (index, (method, at)) in methods.iter_mut().enumerate() {
        let Some(signature) = header.declared.methods.iter().find(|m| m.name == method.name) else { return Err(refuse(at, "this method is not one of the trait's")); };
        if method.generics.len() != signature.generics.len() || signature.any != method.any || signature.nosuspend != method.nosuspend || signature.callback_effects != method.callback_effects {
            return Err(refuse(at, "the method's generic parameters must match the trait's"));
        }
        let mut names = std::borrow::Cow::Borrowed(&header.names);
        for (wanted, actual) in signature.generics.iter().zip(&method.generics) {
            names.to_mut().insert(wanted.clone(), a::Type::Named(actual.clone(), Vec::new()));
        }
        // Rename only the method's binders. Replacements from the impl
        // header already live in the caller's scope.
        let regions = signature.lifetimes.names.len() == method.lifetimes.names.len();
        if regions && signature.lifetimes.names != method.lifetimes.names {
            for (declared, given) in signature.lifetimes.names.iter().zip(&method.lifetimes.names) {
                names.to_mut().insert(declared.clone(), a::Type::Lifetime(given.clone()));
            }
        }
        let mut required = signature.predicates.clone();
        instantiate_predicates(&mut required, &names)?;
        for ((wanted, actual), param) in signature.bounds.iter().zip(&mut method.bounds).zip(&method.generics) {
            let mut expected = wanted.clone();
            instantiate_bounds(&mut expected, &names)?;
            widen(param, &mut expected, traits, at)?;
            if expected.iter().chain(actual.iter()).any(|b| b.starts_with(constants::ALIAS)) {
                let receiver = a::Type::Named(param.clone(), Vec::new());
                constants::attach(&receiver, &mut expected, &mut required, at, traits)?;
                constants::attach(&receiver, actual, &mut method.predicates, at, traits)?;
            }
            if !premises::same_bounds(&expected, actual, traits)? {
                return Err(refuse(at, "the method's generic bounds must match the trait's"));
            }
            // Slot order follows the signature even when bounds were reordered.
            *actual = expected;
        }
        if !method.predicates.is_empty() || !required.is_empty() {
            // A caller only has the signature premises. Match the entire
            // conjunction, preserving qualified heads and lifetime binders.
            if !premises::same_predicates(&mut required, &mut method.predicates, traits, at)? {
                return Err(refuse(at, "a constructed method predicate needs a matching trait contract"));
            }
            // Both spellings must form. This establishes no extra fact
            // for the body and adds no requirement at a call.
            for premise in method.predicates.drain(..) {
                if premise.1.is_empty() && !required.contains(&premise) { required.push(premise); }
            }
            method.predicates = required;
        }
        // Callers see only the trait's signature, so they could not be asked to establish more.
        if !method.requires.is_empty() { return Err(refuse(at, "an implementation of a trait method cannot add `requires`")); }
        let mut pending = Vec::new();
        let mut same = |wanted: &a::Type, given: &a::Type, result: bool| {
            let applied = for_type(wanted, &names);
            if applied != *given && defaults::mentions(wanted, &|key|
                matches!(names.get(key), Some(a::Type::Named(marker, parts))
                    if marker == "#Family" && matches!(parts.get(1), Some(a::Type::Lifetime(_))))) {
                // Compare the chosen equation after renaming the method binders.
                // A trait method alone cannot witness a stronger result such
                // as a static reference promised by this implementation.
                let receiver = match (signature.parameters.first(), method.parameters.first()) {
                    (Some((_, a::Type::Borrow { lifetime: Some(t), .. })),
                     Some((n, a::Type::Borrow { lifetime: v, .. }))) if result && n == "self" =>
                        match v {
                            Some(l) => Some(l.as_str()),
                            None if signature.lifetimes.names.contains(t) && !regions => Some(t.as_str()),
                            None => None,
                        },
                    _ => None,
                };
                if !families::same_origins(&applied, given, aliases, receiver, result) { return false; }
            }
            if regions {
                signature_part(&applied, given, aliases, &mut pending)
            } else {
                signature_part(&applied.erased(), &given.erased(), aliases, &mut pending)
            }
        };
        if signature.parameters.len() != method.parameters.len()
            || !signature.parameters.iter().zip(&method.parameters).all(|((_, wanted), (_, given))| same(wanted, given, false))
            || !same(&signature.result, &method.result, true) { return Err(refuse(at, WRONG_SIGNATURE)); }
        if !pending.is_empty() { equations.insert(index, pending); }
    }
    if header.declared.methods.iter().any(|m| !header.declared.defaults.contains(&m.name) && !methods.iter().any(|(given, _)| given.name == m.name)) { return Err(refuse(span, "an impl of a trait provides every method of the trait that has no default")); }
    Ok(())
}

/// Read defaults in the trait scope. An explicit equation wins even when
/// another default refers to it. Never add a default to a caller's bounds.
fn fill_defaults(
    generics: &[String],
    items: &[a::AssociatedType],
    target: &a::Type,
    blanket: bool,
    arguments: &[a::Type],
    outputs: &mut Vec<(String, a::Type, std::ops::Range<usize>)>,
    output_lifetimes: &mut Vec<(String, Vec<String>)>,
) -> Result<(), Diagnostic> {
    if items.iter().all(|item| item.default.is_none())
        && !outputs.iter().any(|(_, t, _)| defaults::mentions(t, &|n| n.contains('.'))) {
        return Ok(());
    }
    let mut rename: BTreeMap<_, _> = generics
        .iter()
        .cloned()
        .zip(arguments.iter().cloned())
        .collect();
    rename.insert("Self".into(), target.clone());
    // Substitute trait parameters only in default terms. An override is
    // already in the impl scope and may shadow a trait parameter's name.
    let mut equations = Written::default();
    let bare = match target { a::Type::Named(name, _) if !blanket => name.as_str(), _ => "Self" };
    if blanket {
        for item in items {
            let path = format!("Self.{}", item.name);
            rename.insert(path.clone(), a::Type::Named(path, vec![]));
        }
    }
    for (index, item) in items.iter().enumerate() {
        let Some(default) = item.default.as_ref() else { continue };
        if outputs.iter().any(|(name, ..)| *name == item.name) { continue; }
        // Freshen the binders before inserting the impl's receiver and
        // inputs. A lifetime in an input can have the default's spelling.
        let mut slots = std::borrow::Cow::Borrowed(&rename);
        let params = item.parameters.iter().enumerate().map(|(i, (n, kind))| {
            let key = format!("#family{i}");
            slots.to_mut().insert(n.clone(), a::Type::Named(key.clone(), vec![]));
            (key, *kind)
        }).collect::<Vec<_>>();
        // Lifetime-only equations, including opaque method defaults,
        // store their binders separately. A typed opaque equation
        // instead passes its captures through the generated alias.
        let binders = if item.parameters.is_empty() { &item.lifetimes[..] } else { families::equation_regions(item) };
        let regions = binders.iter().enumerate().map(|(i, n)| {
            let key = format!("'#family{index}_{i}");
            slots.to_mut().insert(n.clone(), a::Type::Lifetime(key.clone()));
            key
        }).collect::<Vec<_>>();
        let value = a::family_equation(for_type(default, &slots), &regions, params);
        if item.parameters.is_empty() && !regions.is_empty() {
            output_lifetimes.push((item.name.clone(), regions));
        }
        outputs.push((item.name.clone(), value, item.span.clone()));
    }
    // Resolve dependencies only after inserting every override. Inside
    // another equation a lifetime application still needs its own slots.
    for (name, ty, _) in outputs.iter() {
        let value = families::scoped(name, ty, output_lifetimes);
        equations.bind(format!("Self.{name}"), value.clone());
        if bare != "Self" { equations.bind(format!("{bare}.{name}"), value); }
    }
    for (_, value, at) in outputs.iter_mut() { equations.read(value, at)?; }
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

/// `impl<T> Trait for &T` and for `&mut T`: the name the reference's methods are filed under,
/// and what it points at, its one type argument. `&str` and `&[T]` are not of this form.
fn reference(target: &a::Type) -> Option<(&'static str, &a::Type)> {
    let a::Type::Borrow { mutable, inner, .. } = target else { return None };
    matches!(&**inner, a::Type::Named(name, _) if name != "str").then_some((if *mutable { "&mut" } else { "&" }, &**inner))
}

/// The name a type's methods are filed under, as an impl's header gives it: the type's, a
/// shape's for an anonymous record, `#Trait` for an impl for every type. None: no such type.
fn filed(implements: Option<&str>, generics: &[String], target: &a::Type) -> Option<String> {
    let blanket = implements.is_some() && generics.len() == 1 && matches!(target, a::Type::Named(name, inner) if *name == generics[0] && inner.is_empty());
    let str_borrow = implements.is_some() && matches!(target, a::Type::Borrow { mutable: false, inner, .. } if matches!(&**inner, a::Type::Named(n, inner) if n == "str" && inner.is_empty()));
    let owner = match target {
        _ if blanket => format!("#{}", implements.unwrap_or_default()),
        a::Type::Record(fields) if implements == Some("Discard") => {
            let mut kept: Vec<&(String, a::Type)> = fields.iter().collect();
            kept.sort_by(|a, b| a.0.cmp(&b.0));
            a::shape_name(kept.iter().map(|(label, _)| label.as_str()))
        }
        a::Type::Named(owner, _) => owner.clone(),
        _ if str_borrow => "&str".to_string(),
        _ if implements.is_some() && reference(target).is_some() => reference(target)?.0.to_string(),
        a::Type::Unit if implements.is_some() => "()".to_string(),
        _ => return None,
    };
    Some(if matches!(owner.as_str(), "Dir" | "File" | "Secret") { target.render() } else { owner })
}

/// A trait whose methods the compiler calls on a value by name (`next`, `discard`, `eq`): its
/// impl keeps the plain `Type.method`, whatever other trait gives the type a method of that
/// name. (An operator's trait is called through the trait, `Add.add(a, b)`, so it is not one.)
fn keeps_name(trait_name: &str) -> bool {
    matches!(trait_name.split('@').next().unwrap_or(trait_name), "Discard" | "Iterator" | "LendingIterator" | "Walk" | "WalkMut" | "StableDeref" | "Eq" | "Before" | "Hash" | "HashKey" | "Show")
        || call_bound(trait_name) || once_bound(trait_name)
}

/// An input of a well-formed nominal type carries its formation premises.
/// Only propagate a constraint directly on a parameter. A constraint on
/// Wrapper<T> does not entail the same constraint on T.
fn implied(function: &mut a::Function, declarations: &[a::DataBounds]) -> Result<(), Diagnostic> {
    if declarations.is_empty() || function.generics.is_empty() { return Ok(()); }
    let mut pending: Vec<_> = function.parameters.iter().map(|(_, ty)| ty).collect();
    while let Some(ty) = pending.pop() {
        match ty {
            a::Type::Named(name, args) => {
                if let Some(data) = declarations.iter().find(|data| data.name == *name) {
                    let names = data.parameters.iter().cloned().zip(args.iter().filter(|a| !matches!(a, a::Type::Lifetime(_))).cloned()).collect();
                    if !data.predicates.is_empty() {
                        let mut implied = data.predicates.clone();
                        instantiate_predicates(&mut implied, &names)?;
                        for p in implied {
                            if !function.predicates.contains(&p) { function.predicates.push(p); }
                        }
                    }
                    for (arg, required) in args.iter().filter(|a| !matches!(a, a::Type::Lifetime(_))).zip(&data.bounds) {
                        let a::Type::Named(parameter, inner) = arg else { continue };
                        if !inner.is_empty() { continue; }
                        let Some(i) = function.generics.iter().position(|p| p == parameter) else { continue };
                        for bound in required {
                            let mut applied = bound.clone();
                            if let Some((path, rhs)) = bound.split_once(" = ")
                                && path.starts_with('.') && !path.contains(": ") {
                                let rhs = for_type(&crate::parser::parse_type(rhs)?, &names);
                                applied = format!("{path} = {}", rhs.render());
                            } else if let Some((path, list)) = bound.split_once(": ") && path.starts_with('.') {
                                let mut list: Vec<_> = list.split(crate::parser::WHERE_BETWEEN).map(str::to_owned).collect();
                                instantiate_bounds(&mut list, &names)?;
                                applied = format!("{path}: {}", list.join(crate::parser::WHERE_BETWEEN));
                            } else if bound.contains('<') {
                                instantiate_bounds(std::slice::from_mut(&mut applied), &names)?;
                            }
                            if !function.bounds[i].contains(&applied) { function.bounds[i].push(applied); }
                        }
                    }
                }
                pending.extend(args);
            }
            a::Type::Borrow { inner, .. } | a::Type::Slice(inner) | a::Type::Array { element: inner, .. } => pending.push(inner),
            a::Type::Record(fields) => pending.extend(fields.iter().map(|(_, ty)| ty)),
            a::Type::Union(variants) => pending.extend(variants.iter().filter_map(|(_, ty)| ty.as_ref())),
            a::Type::Unit | a::Type::Lifetime(_) => {}
        }
    }
    Ok(())
}

/// Replaces every `impl` block and trait by functions, in place.
pub(super) fn lift(mut program: a::Program) -> Result<a::Program, Diagnostic> {
    super::refinement::prepare(&mut program);
    constants::prepare(&mut program)?;
    dynamic::validate(&program)?;
    let named_opaque = opaque::lower(&mut program)?;
    defaults::data(&mut program)?;
    closed::prepare(&mut program)?;
    let synonyms = synonyms::Synonyms::new(&program);
    dynamic::prepare(&mut program, &synonyms)?;
    let mut receiver_aliases = synonyms.receivers(&mut program)?;
    program.key_roots = super::key_law::check(&program)?;
    if program.data_bounds.is_empty() && !program.declarations.iter().any(|d| matches!(d, a::Declaration::Impl { .. } | a::Declaration::Trait { .. })) {
        if named_opaque { opaque::prepare(&mut program, &Traits::default())?; }
        check_cases(&mut program.declarations)?;
        return Ok(program);
    }
    // Where each type is declared: an impl `derive` wrote there carries the declaration's place.
    let declared_at: std::collections::BTreeSet<usize> = program.declarations.iter().filter_map(|d| match d { a::Declaration::Record { span, .. } | a::Declaration::Sum { span, .. } => Some(span.start), _ => None }).collect();
    let mut traits = Traits { declared: BTreeMap::new(), synonyms };
    for declaration in &mut program.declarations {
        let a::Declaration::Trait { dynamic: _, input_bounds, constraints, alias, name, type_defaults, generics, supers, outputs, methods, defaults, span } = declaration else { continue; };
        if !outputs.is_empty() {
            for (method, at) in methods.iter_mut() {
                let check = |ty: &mut a::Type| projections::self_items(name, generics, outputs, ty, at);
                for (_, ty) in &mut method.parameters { check(ty)?; }
                check(&mut method.result)?;
                for (subject, _) in &mut method.predicates { check(subject)?; }
            }
            for i in 0..outputs.len() {
                if let Some(mut term) = outputs[i].default.take() {
                    projections::self_items(name, generics, outputs, &mut term, &outputs[i].span)?;
                    outputs[i].default = Some(term);
                }
            }
        }
        defaults::validate(generics, type_defaults, span)?;
        if generics.iter().any(|g| g == "Self") { return Err(refuse(span, "`Self` is the implementing type, not a parameter of the trait")); }
        let mut listed = Vec::new();
        for (method, at) in methods {
            if method.generics.iter().any(|p| p == "Self" || generics.contains(p)) {
                return Err(refuse(at, "a method parameter repeats one of its trait"));
            }
            if listed.iter().any(|m: &a::Function| m.name == method.name) { return Err(refuse(at, "a trait lists each method once")); }
            listed.push(method.clone());
        }
        for (index, output) in outputs.iter().enumerate() {
            if !output.parameters.is_empty() && !output.lifetimes.is_empty() && !output.name.starts_with("#return#")
                && output.lifetimes.len() != 1 {
                return Err(refuse(&output.span, "a lending typed family needs one lifetime"));
            }
            if outputs[..index].iter().any(|other| other.name == output.name) || generics.contains(&output.name) { return Err(refuse(&output.span, "a trait declares each associated type once, under a name none of its type parameters has")); }
        }
        if traits.insert(name.clone(), Trait { interfaces: BTreeMap::new(), input_bounds: input_bounds.clone(), constraints: constraints.clone(), alias: *alias, type_defaults: type_defaults.clone(), generics: generics.clone(), supers: supers.clone(), outputs: outputs.clone(), methods: listed, defaults: defaults.clone() }).is_some() { return Err(refuse(span, "a trait is declared once")); }
    }
    // A supertrait is a declared trait, and no trait is its own, however far up.
    for declaration in &program.declarations {
        let a::Declaration::Trait { name, supers, span, .. } = declaration else { continue; };
        let shown = |name: &str| name.split('@').next().unwrap_or(name).to_string();
        let mut pending: Vec<&str> = supers.iter().map(|bound| bound_name(bound)).collect();
        let mut seen: BTreeSet<&str> = BTreeSet::new();
        while let Some(above) = pending.pop() {
            if above == name && traits[name].alias { return Err(refused(span, format!("cyclic trait alias `{name}`"))); }
            if above == name { return Err(refused(span, format!("`{}` is its own supertrait: a trait's supertraits are other traits, none of which has it above", shown(name)))); }
            if !seen.insert(above) { continue; }
            let Some(declared) = traits.get(above) else { return Err(refused(span, format!("a supertrait names a declared trait: `{}` is not a trait this program has", shown(above)))) };
            pending.extend(declared.supers.iter().map(|bound| bound_name(bound)));
        }
    }
    constants::qualify_aliases(&program, &mut traits)?;
    // A requirement on an output must be available for every impl. As for
    // supertraits, reject cyclic derivations before expanding any signatures.
    for (name, declared) in &traits.declared {
        for item in declared.outputs.iter().filter(|o| !o.bounds.is_empty()) {
            for bound in &item.bounds {
                let (head, args, _) = crate::parser::parse_bound(bound)?;
                if let Some(parent) = traits.get(&head) && (args.len() > parent.generics.len()
                    || args.len() + parent.type_defaults.len() < parent.generics.len()) {
                    return Err(refused(&item.span, format!("associated bound `{head}` needs {} trait arguments", parent.generics.len())));
                }
            }
            let mut pending: Vec<&str> = item.bounds.iter().map(|b| bound_name(b)).collect();
            let mut seen = BTreeSet::new();
            while let Some(next) = pending.pop() {
                if next == name { return Err(refused(&item.span, format!("cyclic associated bound through `{name}.{}`", item.name))); }
                if !seen.insert(next) { continue; }
                let Some(parent) = traits.get(next) else { return Err(refused(&item.span, format!("unknown trait `{next}` on associated type `{}`", item.name))); };
                pending.extend(parent.supers.iter().map(|s| bound_name(s)));
                pending.extend(parent.outputs.iter().flat_map(|o| o.bounds.iter().map(|b| bound_name(b))));
            }
        }
    }
    // Keep the obligations in the declaration's own parameter scope.
    // Projecting fields below replaces equations by private output
    // slots which are not visible at a caller of a generic reader.
    let mut inputs = Vec::with_capacity(program.data_bounds.len());
    for data in &mut program.data_bounds {
        widen_all(&data.parameters, &mut data.bounds, &traits, &data.span)?;
        constants::requirements(&data.parameters, &mut data.bounds, &mut data.predicates, &data.span, &traits)?;
        expand_predicates(&mut data.predicates, &traits, &data.span)?;
        if !data.predicates.is_empty() || data.bounds.iter().any(|b| !b.is_empty()) {
            inputs.push(data.clone());
        }
    }
    let paths = projections::data_paths(&program.data_bounds, &program.declarations);
    for (data, demand) in program.data_bounds.iter_mut().zip(paths) {
        let (projections, written) = project(demand.as_ref(), &mut data.parameters, &mut data.any, &mut data.bounds, &mut data.predicates, &traits, &inputs, &data.span)?;
        data.projections = projections;
        let mut additional = Vec::new();
        for (receiver, _) in &mut data.predicates { written.form(receiver, &data.span, &mut additional)?; }
        data.predicates.extend(additional);
        for bound in data.bounds.iter().flatten() {
            // A lending projection records a lifetime origin beside
            // its trait bounds. The marker has no trait declaration.
            if bound == crate::compiler::check::LENT { continue; }
            let Some(declared) = traits.get(bound_name(bound)) else {
                return Err(refused(&data.span, format!("unknown data bound `{bound}`")));
            };
            if crate::parser::parse_bound(bound)?.1.len() != declared.generics.len() {
                return Err(refused(&data.span, format!("wrong number of arguments for data bound `{bound}`")));
            }
        }
        let start = data.parameters.len();
        let mut apps = families::Applications { data:&[], traits:&traits, generics:&mut data.parameters, any:&mut data.any, bounds:&mut data.bounds, projections:&mut data.projections, at:&data.span };
        for term in &mut data.type_defaults {
            written.form(term, &data.span, &mut data.predicates)?;
            apps.read(term)?;
        }
        for declaration in &mut program.declarations {
            match declaration {
                a::Declaration::Record { name, fields, .. } if *name == data.name =>
                    for (_, field) in fields { written.form(field, &data.span, &mut data.predicates)?; apps.read(field)?; },
                a::Declaration::Sum { name, variants, .. } if *name == data.name =>
                    for (_, field) in variants { if let Some(field) = field { written.form(field, &data.span, &mut data.predicates)?; apps.read(field)?; } },
                a::Declaration::Alias { name, ty, .. } if *name == data.name => { written.form(ty, &data.span, &mut data.predicates)?; apps.read(ty)?; },
                _ => {}
            }
        }
        constants::outputs(&data.parameters[start..], &mut data.bounds[start..], &mut data.predicates, &data.span, &traits)?;
    }
    // Copy a record's field descriptions only for a receiver that
    // explicitly borrows fields. The declaration list is drained below.
    let mut views = BTreeSet::new();
    for d in &program.declarations {
        if let a::Declaration::Impl { target: a::Type::Named(owner, _), implements: None, methods, .. } = d
            && methods.iter().any(|(m, _)| m.parameters.iter().any(|(p, _)| p.starts_with("self#"))) {
            views.insert(owner.as_str());
        }
    }
    let mut records = BTreeMap::new();
    if !views.is_empty() {
        for d in &program.declarations {
            if let a::Declaration::Record { name, generics, fields, invariants, conditions, .. } = d
                && views.contains(name.as_str()) {
                records.insert(name.clone(), (generics.clone(), fields.clone(), !invariants.is_empty() || !conditions.is_empty()));
            }
        }
    }
    for owner in traits.values_mut().filter(|t| !t.outputs.is_empty()) {
        for method in &owner.methods {
            if let Some(items) = projections::interface(method, owner, &program.data_bounds) {
                owner.interfaces.insert(method.name.clone(), items);
            }
        }
    }
    // The file an impl is written in: its methods', or for one with none, by where it starts.
    let starts = &program.starts;
    let file = |methods: &[(a::Function, std::ops::Range<usize>)], span: &std::ops::Range<usize>| methods.first().map_or_else(
        || starts.partition_point(|first| *first <= span.start).saturating_sub(1) as u32, |(method, _)| method.module);
    let mut out = Vec::with_capacity(program.declarations.len());
    // The plain name `Type.method` is one function's: the type's own method, or that of the
    // one trait that gives the type a method of that name. Where another gives one too, a
    // trait's methods are each impl's own functions (`Type.method#n`), found by the trait.
    let mut namespace: BTreeMap<String, Option<String>> = BTreeMap::new();
    // Per type, the method names each of its blocks gives it: its own (`None`), or a trait's.
    let mut given: BTreeMap<String, Vec<(Option<String>, BTreeSet<String>)>> = BTreeMap::new();
    let mut aliases = BTreeSet::new();
    for declaration in &program.declarations {
        if let a::Declaration::Alias { name, ty, .. } = declaration
            && !matches!(ty, a::Type::Named(marker, _) if marker.starts_with("#Opaque")) {
            aliases.insert(name.clone());
        }
        let a::Declaration::Impl { generics, implements, target, methods, .. } = declaration else { continue };
        let Some(owner) = filed(implements.as_deref(), generics, target) else { continue };
        let names = match implements.as_ref().and_then(|trait_name| traits.get(trait_name)) {
            Some(declared) => declared.methods.iter().map(|m| m.name.clone()).collect(),
            None => methods.iter().map(|(m, _)| m.name.clone()).collect(),
        };
        given.entry(owner).or_default().push((implements.clone(), names));
    }
    // Whether something else gives `owner` a method named as one of this trait's: its own
    // block, or another trait.
    let shared = |owner: &str, trait_name: &str| traits.get(trait_name).is_some_and(|declared| given.get(owner).is_some_and(|blocks|
        blocks.iter().any(|(by, names)| by.as_deref() != Some(trait_name) && declared.methods.iter().any(|m| names.contains(&m.name)))));
    // Whether two traits have a method of one name.
    let alike = |first: &str, second: &str| traits.get(first).zip(traits.get(second)).is_some_and(|(first, second)| first.methods.iter().any(|m| second.methods.iter().any(|other| other.name == m.name)));
    // A call can refer to a function later in the file. Collect each
    // header before following projection demands between declarations.
    for declaration in &mut program.declarations {
        if let a::Declaration::Function(f) = declaration {
            implied(f, &inputs)?;
            widen_all(&f.generics, &mut f.bounds, &traits, &f.span)?;
            widen_opaque(f, &traits)?;
            constants::requirements(&f.generics, &mut f.bounds, &mut f.predicates, &f.span, &traits)?;
            expand_predicates(&mut f.predicates, &traits, &f.span)?;
        } else if let a::Declaration::Impl { generics, bounds, predicates, methods, span, .. } = declaration {
            widen_all(generics, bounds, &traits, span)?;
            constants::requirements(generics, bounds, predicates, span, &traits)?;
            expand_predicates(predicates, &traits, span)?;
            for (method, at) in methods {
                widen_all(&method.generics, &mut method.bounds, &traits, at)?;
                widen_opaque(method, &traits)?;
            }
        }
    }
    let paths = projections::functions(&program.declarations, &program.data_bounds, &traits);
    // An omitted generic method forwards to the separately checked
    // default body. Carry its demands on method parameters across that
    // synthetic call, including outputs used only inside the body.
    let mut provided = BTreeMap::new();
    for (declaration, demand) in program.declarations.iter().zip(&paths) {
        if let a::Declaration::Function(f) = declaration
            && f.generics.first().is_some_and(|n| n == crate::parser::DEFAULT_SELF)
            && f.name.contains('#') && demand.applications.is_empty()
            && let Some(uses) = &demand.paths {
            provided.insert(f.name.clone(), uses.clone());
        }
    }
    for (index, (declaration, demand)) in program.declarations.drain(..).zip(paths).enumerate() {
        match declaration {
            a::Declaration::Trait { name: trait_name, generics, type_defaults, supers, mut outputs, methods, span, .. } => {
                let types = defaults::trait_types(&generics, &traits[&trait_name].input_bounds, type_defaults, &span)?;
                defaults::remember(&mut program.default_scopes, &generics, types, true, &span);
                if traits[&trait_name].alias {
                    // Check even an unused conjunction in its own parameter scope.
                    let mut parameters = vec!["Self".to_string()];
                    parameters.extend(generics);
                    let mut any = vec![true; parameters.len()];
                    let mut requirements = vec![Vec::new()];
                    requirements.extend(traits[&trait_name].input_bounds.iter().cloned());
                    requirements[0] = supers;
                    widen("Self", &mut requirements[0], &traits, &span)?;
                    let mut clauses = traits[&trait_name].constraints.clone();
                    constants::requirements(&parameters, &mut requirements, &mut clauses, &span, &traits)?;
                    for bound in &requirements[0] {
                        let (head, args, _) = crate::parser::parse_bound(bound)?;
                        if traits[&head].generics.len() != args.len() {
                            return Err(refused(&span, format!("wrong number of arguments for `{bound}` in trait alias `{trait_name}`")));
                        }
                    }
                    if requirements[0].iter().any(|b| b.contains('<'))
                        || clauses.iter().any(|(ty, bounds)| bounds.is_empty() || matches!(ty, a::Type::Named(n, _) if n == "Witchy#Operands")) {
                        // Even unused aliases must form erased inputs
                        // and establish the definedness of arithmetic.
                        let mut check = written(format!("{trait_name}#conditions"), file(&methods, &span),
                            &span, vec![a::Statement::Return(None, span.clone())]);
                        check.nosuspend = vec![false; parameters.len()];
                        check.generics = parameters;
                        check.any = any;
                        check.bounds = requirements;
                        check.predicates = clauses;
                        project_function(&mut check, &traits, &program.data_bounds)?;
                        out.push(a::Declaration::Function(check));
                    } else {
                        let demand = projections::alias(&parameters, &requirements, &program.data_bounds);
                        project(demand.as_ref(), &mut parameters, &mut any, &mut requirements, &mut clauses, &traits, &program.data_bounds, &span)?;
                    }
                    continue;
                }
                // A trait may have neither methods nor implementations.
                program.declared_traits.push(trait_name.clone());
                // `Self` must implement the trait, with the trait's own parameters as its arguments.
                let arguments: Vec<a::Type> = generics.iter().map(|g| a::Type::Named(g.clone(), Vec::new())).collect();
                let bound = if generics.is_empty() { trait_name.clone() } else { a::Type::Named(trait_name.clone(), arguments.clone()).render() };
                // And its supertraits, which a method's contract and callers may rely on.
                let mut of_self = vec![bound.clone()];
                widen("Self", &mut of_self, &traits, &span)?;
                let mut inherited = Vec::new();
                if of_self.len() > 1 {
                    constants::outputs(&["Self".into()], std::slice::from_mut(&mut of_self), &mut inherited, &span, &traits)?;
                }
                // What an impl gives its type to: a function whose `Self` is bound by the
                // supertraits, so the impl is refused where its type does not implement one.
                if !supers.is_empty() {
                    let this = crate::parser::DEFAULT_SELF;
                    let module = methods.first().map_or_else(|| starts.partition_point(|first| *first <= span.start).saturating_sub(1) as u32, |(method, _)| method.module);
                    let mut witness = written(supertraits(&trait_name), module, &span, vec![a::Statement::Return(None, span.clone())]);
                    witness.generics = std::iter::once(this.to_string()).chain(generics.iter().cloned()).collect();
                    witness.any = vec![true; witness.generics.len()];
                    witness.nosuspend = vec![false; witness.generics.len()];
                    let mut above = vec![bound.clone()];
                    widen(this, &mut above, &traits, &span)?;
                    above.remove(0);
                    witness.bounds = std::iter::once(above).chain(std::iter::repeat_n(Vec::new(), generics.len())).collect();
                    project_function(&mut witness, &traits, &program.data_bounds)?;
                    out.push(a::Declaration::Function(witness));
                }
                // Detect cycles without relying on which defaults an impl overrides.
                if outputs.iter().any(|item| item.default.is_some()) {
                    let declared = &traits[&trait_name];
                    fill_defaults(
                        &declared.generics,
                        &declared.outputs,
                        &a::Type::Named("Self".into(), vec![]),
                        false,
                        &arguments,
                        &mut Vec::new(),
                        &mut Vec::new(),
                    )?;
                }
                // A call of this witness checks the actual output using the
                // ordinary trait solver, including the selected impl's premises.
                for item in outputs.iter().filter(|o| families::needs_witness(o) || o.default.is_some()) {
                    let mut witness = written(format!("{trait_name}#requires#{}", item.name), file(&methods, &span), &item.span, vec![a::Statement::Return(None, item.span.clone())]);
                    witness.generics.push("__witchy_Output".into());
                    witness.any.push(item.any);
                    witness.nosuspend.push(false);
                    witness.bounds.push(item.bounds.clone());
                    if item.bounds.iter().any(|b| b.contains('<')) {
                        let this = crate::parser::DEFAULT_SELF;
                        let names = BTreeMap::from([("Self".to_string(), a::Type::Named(this.to_string(), vec![]))]);
                        instantiate_bounds(&mut witness.bounds[0], &names)?;
                        witness.generics.push(this.to_string());
                        witness.generics.extend(generics.iter().cloned());
                        witness.any.resize(witness.generics.len(), true);
                        witness.nosuspend.resize(witness.generics.len(), false);
                        witness.bounds.push(Vec::new());
                        witness.bounds.extend(traits[&trait_name].input_bounds.iter().cloned());
                        families::add_parameters(&mut witness, &item.parameters);
                    }
                    widen_all(&witness.generics, &mut witness.bounds, &traits, &item.span)?;
                    project_function(&mut witness, &traits, &program.data_bounds)?;
                    out.push(a::Declaration::Function(witness));
                    if let Some(value) = &item.default {
                        if !item.parameters.is_empty() { families::validate_storage(item, value)?; }
                        let this = crate::parser::DEFAULT_SELF;
                        let mut rename = BTreeMap::from([("Self".to_string(), a::Type::Named(this.to_string(), Vec::new()))]);
                        for other in &outputs {
                            rename.insert(format!("Self.{}", other.name), a::Type::Named(format!("{this}.{}", other.name), Vec::new()));
                        }
                        let ty = for_type(value, &rename);
                        let callee = a::Expr { kind: a::Expression::Name(requirement(item, &trait_name, &ty, &a::Type::Named(this.to_string(), Vec::new()), &arguments, &item.parameters)), span: item.span.clone() };
                        let call = a::Expr { kind: a::Expression::Call(Box::new(callee), Vec::new()), span: item.span.clone() };
                        let mut check = written(format!("{trait_name}#default#{}", item.name), file(&methods, &span), &item.span, vec![a::Statement::Expr(call)]);
                        check.generics = std::iter::once(this.to_string()).chain(generics.iter().cloned()).collect();
                        check.any = vec![true; check.generics.len()];
                        check.bounds = std::iter::once(vec![bound.clone()])
                            .chain(traits[&trait_name].input_bounds.iter().cloned()).collect();
                        check.nosuspend = vec![false; check.generics.len()];
                        families::add_parameters(&mut check, &item.parameters);
                        widen_all(&check.generics, &mut check.bounds, &traits, &item.span)?;
                        project_function(&mut check, &traits, &program.data_bounds)?;
                        out.push(a::Declaration::Function(check));
                    }
                }
                let has_families = outputs.iter().any(|o| !o.parameters.is_empty());
                outputs.retain(|o| o.parameters.is_empty());
                // After `Self` and the trait's parameters, its associated types: `Self.Item`.
                let associated = |output: &a::AssociatedType| format!("Self.{}", output.name);
                for (mut method, _) in methods {
                    let needed = traits[&trait_name].interfaces.get(&method.name);
                    let outputs = outputs.iter().filter(|item| needed.is_none_or(|set| set.contains(&item.name))).collect::<Vec<_>>();
                    method.name = name(&trait_name, &method.name);
                    let prefix = 1 + generics.len() + outputs.len();
                    if !method.generics.is_empty() || !method.predicates.is_empty() {
                        widen_all(&method.generics, &mut method.bounds, &traits, &method.span)?;
                        project_function(&mut method, &traits, &program.data_bounds)?;
                        for p in &mut method.projections { p.receiver.prepend(prefix); }
                        method.inherited = prefix;
                        method.nosuspend.splice(..0, std::iter::repeat_n(false, prefix));
                    }
                    method.generics.splice(..0, std::iter::once("Self".to_string()).chain(generics.iter().cloned()).chain(outputs.iter().copied().map(associated)));
                    method.any.splice(..0, std::iter::repeat_n(true, 1 + generics.len()).chain(outputs.iter().map(|o| o.any)));
                    method.bounds.splice(..0, std::iter::once(of_self.clone()).chain(traits[&trait_name].input_bounds.iter().cloned()).chain(outputs.iter().copied().map(kinds)));
                    method.predicates.extend(inherited.iter().cloned());
                    if !outputs.is_empty() {
                        let slots = 1 + generics.len()..prefix;
                        let names = &method.generics[slots.clone()];
                        let bounds = &mut method.bounds[slots];
                        widen_all(names, bounds, &traits, &method.span)?;
                        constants::outputs(names, bounds, &mut method.predicates, &method.span, &traits)?;
                    }
                    method.projections.splice(..0, outputs.iter().map(|output| a::Projection { receiver: a::ProjectionRoot::Slot(0), trait_name: trait_name.clone(), arguments: arguments.clone(), name: output.name.clone(), ty: a::Type::Named(associated(output), Vec::new()) }));
                    projections::parent_inputs(&mut method, &of_self[1..], &program.data_bounds, &traits)?;
                    if has_families {
                        let start = method.generics.len();
                        let mut apps = families::Applications { data: &program.data_bounds, traits: &traits,
                            generics: &mut method.generics, any: &mut method.any, bounds: &mut method.bounds,
                            projections: &mut method.projections, at: &method.span };
                        for (_, ty) in &mut method.parameters { apps.read(ty)?; }
                        apps.read(&mut method.result)?;
                        constants::outputs(&method.generics[start..], &mut method.bounds[start..], &mut method.predicates, &method.span, &traits)?;
                        method.nosuspend.resize(method.generics.len(), false);
                    }
                    out.push(a::Declaration::Function(method));
                }
            }
            a::Declaration::Impl { mut predicates, mut generics, lifetimes, mut any, mut bounds, nosuspend, implements, mut trait_arguments, target, mut outputs, mut output_lifetimes, mut methods, span } => {
                let source = receiver_aliases.remove(&index);
                // The selection key erases lifetimes. Reject a receiver
                // restricted to a particular lifetime even if no method
                // happens to mention the restriction.
                if implements.is_some() {
                    let mut named = Vec::new();
                    target.lifetimes_written(&mut named);
                    // Erasure also loses equality between two otherwise
                    // independent positions, including through an alias.
                    let repeated = named.iter().enumerate().any(|(i, n)| named[..i].contains(n));
                    if let Some(alias) = &source { alias.lifetimes_written(&mut named); }
                    if repeated || named.iter().any(|l| l == "'static")
                        || lifetimes.outlives.iter().any(|(a, b)| a != b && named.contains(a)) {
                        return Err(refuse(&span, "impl has stricter requirements than trait: a trait impl must cover every receiver lifetime. A fixed, repeated or restricted lifetime cannot select an impl"));
                    }
                }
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
                    _ if implements.is_some() && let Some((owner, inner)) = reference(&target) => { shape = vec![inner.clone()]; (owner.to_string(), &shape) }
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
                // type's one namespace of methods. `impl Area for &U64`, `impl Area for
                // Pair<U64>`: a trait for one instance, each such impl's methods its own functions.
                // The full key determines the impl. A slot can repeat
                // or come from a trait argument alone, even for a
                // receiver with no parameters. Neither an output nor
                // a bound can determine an otherwise missing input.
                // A reference to a nominal application determines its
                // parameters through that application. The owner stays
                // & or &mut for coherence and method lookup.
                let borrowed = match reference(&target) {
                    Some((_, a::Type::Named(_, inner))) if !inner.is_empty() => Some(inner),
                    _ => None,
                };
                let determining = borrowed.unwrap_or(arguments);
                let partial = !own && !blanket && !generics.is_empty() && implements.is_some()
                    && !generics.contains(owner)
                    && determining.iter().all(|a| matches!(a, a::Type::Lifetime(_))
                        || matches!(a, a::Type::Named(n, v) if v.is_empty() && !n.contains('.')));
                if partial {
                    for g in &generics {
                        if !determining.iter().chain(&trait_arguments).any(|t|
                            matches!(t, a::Type::Named(n, v) if n == g && v.is_empty())) {
                            if borrowed.is_some() && source.is_some() {
                                return Err(refused(&span, format!("a generic reference impl needs a named pointee that determines its parameters: the alias erases `{g}`")));
                            }
                            return Err(refused(&span, format!("the impl header leaves `{g}` undetermined: use it as a direct input of the receiver or the trait")));
                        }
                    }
                }
                let one = partial || generics.is_empty() && !arguments.is_empty();
                if !blanket && !own && !one { return Err(refuse(&span, "an impl block is for every instance of its type, `impl<T> Name<T>`, or for one, `impl Name<U64>`")); }
                if one && let Some(trait_name) = &implements {
                    // A capability is never a type argument, so no bound is met by one.
                    if matches!(owner.as_str(), "Console") || owner == &rendered && owner.contains('<') { return Err(refuse(&span, "a capability implements no trait of the program's: a trait is for data")); }
                    // A generic body ends a `Pair<T>` by what every `Pair` does: it cannot know
                    // that a `Pair<U64>` ends another way, and would not call it. `StableDeref`
                    // is a promise about a type's storage, proved for the type.
                    let shown = trait_name.split('@').next().unwrap_or(trait_name);
                    if matches!(shown, "Discard" | "StableDeref") {
                        return Err(refused(&span, format!("`{shown}` is implemented for every instance of a type, `impl<T> {shown} for Name<T>`: code generic in `T` ends a `Name<T>`, or moves one while its contents are lent, without knowing which instance it is")));
                    }
                }
                if implements.is_none() && !trait_arguments.is_empty() { return Err(refuse(&span, "an impl block names a declared type")); }
                // Which of the type's impls of the trait this is, for a trait with type parameters.
                let mut number = None;
                let in_place = implements.as_deref() == Some("Discard") && matches!(&target, a::Type::Named(name, _) if program.immovable.iter().any(|(n, ..)| n == name));
                // Selection uses the complete head. The written target
                // must still prove its own bounds, even on a marker impl.
                let target = source.unwrap_or(target);
                let explicit_methods = methods.len();
                let mut equations = BTreeMap::new();
                if let Some(trait_name) = &implements {
                    let declared = traits.get(trait_name).ok_or_else(|| refuse(&span, "`impl Trait for Type` names a declared trait"))?;
                    if declared.alias { return Err(refused(&span, format!("cannot implement trait alias `{trait_name}` directly: implement its constituent traits"))); }
                    defaults::complete(&declared.generics, &declared.type_defaults, &mut trait_arguments, Some(&target), &span)?;
                    if declared.generics.len() != trait_arguments.len() { return Err(refuse(&span, "an impl gives the trait one type argument for each of its parameters")); }
                    // `?` hands an error of the function's own type back without a call, so this
                    // impl would say what is never asked.
                    if blanket && trait_name == FROM && trait_arguments.first() == Some(&target) { return Err(refuse(&span, "every type is made of itself already: `?` hands an error of the function's own type back as it is")); }
                    fill_defaults(&declared.generics, &declared.outputs, &target, blanket, &trait_arguments,
                        &mut outputs, &mut output_lifetimes)?;
                    given_outputs(trait_name, declared, &outputs, &span)?;
                    let mut families = Vec::new();
                    for (name, value, at) in &outputs {
                        let item = declared.outputs.iter().find(|o| o.name == *name).expect("checked output");
                        if item.parameters.is_empty() && !matches!(value, a::Type::Named(m,_) if m == "#Family") {
                            let arity = output_lifetimes.iter().find(|(n, _)| n == name).map_or(0, |(_, ls)| ls.len());
                            // The generator's item is checked by its step.
                            if arity != item.lifetimes.len()
                                && !methods.iter().any(|(f,_)| matches!(f.made, Some(a::Made::Step { .. }))) {
                                return Err(refused(at, format!("lifetime parameter count for associated type `{name}` must match the trait (expected {}, found {arity})", item.lifetimes.len())));
                            }
                            continue;
                        }
                        let (params, body) = families::equation(item,value,at)?;
                        families.push((name.clone(),params,body.clone(),item.any));
                    }
                    // The type implements the trait's supertraits: asked here, of this impl's
                    // own type parameters as it bounds them.
                    if !declared.supers.is_empty() && matches!(&target, a::Type::Named(..) | a::Type::Borrow { .. }) {
                        let given = std::iter::once(&target).chain(&trait_arguments).map(a::Type::render).collect::<Vec<_>>().join(", ");
                        let callee = a::Expr { kind: a::Expression::Name(format!("{}<{given}>", supertraits(trait_name))), span: span.clone() };
                        let call = a::Expr { kind: a::Expression::Call(Box::new(callee), Vec::new()), span: span.clone() };
                        let mut witness = written(format!("{}#{}", supertraits(trait_name), span.start), file(&methods, &span), &span, vec![a::Statement::Expr(call)]);
                        witness.public = false;
                        witness.generics = generics.clone();
                        witness.any = any.clone();
                        witness.bounds = bounds.clone();
                        witness.predicates = predicates.clone();
                        witness.nosuspend = vec![false; generics.len()];
                        witness.lifetimes = lifetimes.clone();
                        project_method(&mut witness, &traits, &program.data_bounds, demand.paths.as_ref())?;
                        out.push(a::Declaration::Function(witness));
                    }
                    for item in declared.outputs.iter().filter(|o| families::needs_witness(o)) {
                        let (_, actual, at) = outputs.iter().find(|(n, ..)| n == &item.name).expect("given_outputs checked completeness");
                        let (params, actual) = families::equation(item,actual,at)?;
                        let callee = a::Expr { kind: a::Expression::Name(requirement(item, trait_name, actual, &target, &trait_arguments, &params)), span: at.clone() };
                        let call = a::Expr { kind: a::Expression::Call(Box::new(callee), Vec::new()), span: at.clone() };
                        let mut witness = written(format!("{trait_name}#checks#{}#{}", item.name, span.start), file(&methods, &span), at, vec![a::Statement::Expr(call)]);
                        witness.public = false;
                        witness.generics = generics.clone();
                        witness.any = any.clone();
                        witness.bounds = bounds.clone();
                        witness.predicates = predicates.clone();
                        witness.nosuspend = vec![false; generics.len()];
                        witness.lifetimes = lifetimes.clone();
                        families::add_parameters(&mut witness, &params);
                        project_function(&mut witness, &traits, &program.data_bounds)?;
                        out.push(a::Declaration::Function(witness));
                    }
                    // The impl's own associated types (`impl<I: Seq> Seq for Skip<I>` has `I.Item`),
                    // written out in its header, its trait arguments and what it gives.
                    let (projections, written) = project(demand.paths.as_ref(), &mut generics, &mut any, &mut bounds, &mut predicates, &traits, &program.data_bounds, &span)?;
                    for argument in &mut trait_arguments { written.read(argument, &span)?; }
                    for (receiver, _) in &mut predicates { written.read(receiver, &span)?; }
                    for (_, given, at) in &mut outputs { written.read(given, at)?; }
                    // `Self.Item` in the block reads `Type.Item` (the parser's `Self`), and is what
                    // the impl gives.
                    let bare = match &target { a::Type::Named(name, _) if !blanket => name.as_str(), _ => "Self" };
                    let mut inside = written.clone();
                    let equation = |key: &str, given: &a::Type| families::scoped(key, given, &output_lifetimes);
                    for (output, given, _) in &outputs { inside.bind(format!("{bare}.{output}"), equation(output, given)); }
                    for (method, _) in &mut methods { inside.function(method)?; }
                    // The arguments may name the block's own parameters (`impl<T> Walk<T> for
                    // Vec<T>`); the methods are compared with the trait's as written, the
                    // parameters as names.
                    let names = std::iter::once(("Self".to_string(), target.clone())).chain(declared.generics.iter().cloned().zip(trait_arguments.iter().cloned()))
                        .chain(outputs.iter().map(|(output, given, _)| (format!("Self.{output}"), equation(output, given)))).collect::<BTreeMap<_, _>>();
                    // A `!Move` record is disposed of in place: its `discard` takes it `&mut`
                    // (OWNERSHIP-DESIGN §8, case 3).
                    if in_place {
                        for (method, at) in &methods {
                            let lent = matches!(method.parameters.as_slice(), [(_, a::Type::Borrow { mutable: true, inner, .. })] if **inner == target) && method.result == a::Type::Unit && method.name == "discard" && method.generics.is_empty();
                            if !lent { let shown = bare.split('@').next().unwrap_or(bare); return Err(refused(at, format!("`{shown}` is `!Move`, so it is disposed of in place: its `discard` is `fn discard(self: &mut {shown})`, and its fields are disposed of after it"))); }
                        }
                    } else {
                        let header = Header { declared, names };
                        matches_trait(&header, &traits, &mut methods, &span, &aliases, &mut equations)?;
                        // Each default method the impl leaves out, as a method of the type.
                        let module = file(&methods, &span);
                        for signature in declared.methods.iter().filter(|m| declared.defaults.contains(&m.name)) {
                            if methods.iter().any(|(given, _)| given.name == signature.name) { continue; }
                            methods.push((defaulted(trait_name, signature, &header, &target, &trait_arguments, module, &span)?, span.clone()));
                        }
                    }
                    // A trait with type parameters, or one of two that give the type a method
                    // of one name (or the one that gives a name the type has of its own).
                    // So has each impl for one instance of a type, which may have others beside it.
                    if one || !declared.generics.is_empty() || (!blanket && !keeps_name(trait_name) && shared(owner, trait_name)) {
                        // The call traits (`fn(A) -> R`, one for each number of arguments) all give
                        // `call`, and the call-once traits `call_once`: one count for the type's
                        // impls of any of them, and of any traits with a method of one name, so
                        // each method has a name of its own.
                        let same = |other: &str| other == trait_name || (call_bound(trait_name) && call_bound(other)) || (once_bound(trait_name) && once_bound(other)) || alike(other, trait_name);
                        number = Some(program.implements.iter().filter(|i| i.number.is_some() && same(&i.trait_name) && i.target.starts_with('#') == blanket && (blanket || i.target == *owner)).count() as u32);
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
                    outputs.retain(|(name,..)| !families.iter().any(|(n,..)| n == name));
                    program.implements.push(a::Implements {
                        predicates: predicates.clone(),
                        families,
                        header, trait_name: trait_name.clone(), arguments: trait_arguments.clone(), target: if blanket { format!("#{}", generics[0]) } else { owner.clone() }, self_type: target.clone(),
                        number, outputs: outputs.iter().map(|(output, given, _)| {
                            let any = declared.outputs.iter().any(|o| o.name == *output && o.any);
                            let regions = output_lifetimes.iter().find(|(n, _)| n == output)
                                .map(|(_, ls)| ls.clone()).unwrap_or_default();
                            (output.clone(), given.clone(), any, regions)
                        }).collect(), projections: projections.clone(),
                        bounds: bounds.clone(), module: file(&methods, &span), at: span.start, derived: declared_at.contains(&span.start), parameters: generics.clone(), any: any.clone(),
                    });
                    for (method, _) in &mut methods { method.projections = projections.clone(); }
                }
                let record_name = match &target { a::Type::Named(n, _) => n.as_str(), _ => "" };
                for (index, (mut method, at)) in methods.into_iter().enumerate() {
                    if let Some(trait_name) = &implements && let Some(declared) = traits.get(trait_name) { inherit(&mut method, trait_name, declared, &trait_arguments, &outputs, &at)?; }
                    if method.generics.iter().any(|g| generics.contains(g)) { return Err(refuse(&at, "a method type parameter repeats one of its impl block")); }
                    // A view receiver's fields take their types from the record, as this impl applies it.
                    if method.parameters.iter().any(|(n, _)| n.starts_with("self#")) {
                        if implements.is_some() { return Err(refuse(&at, "a trait method's receiver is the whole value: a view receiver is for a type's own methods")); }
                        let Some((parameters, fields, kept)) = records.get(record_name) else { return Err(refuse(&at, "a view receiver is for the methods of a record type")) };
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
                    if let Some(trait_name) = &implements && program.private.contains_key(trait_name) { method.public = false; }
                    // One name for each method of a type, whichever block gives it; a trait with
                    // type parameters gives it once for each of the type's impls of that trait.
                    // An impl whose methods are its own functions takes no plain name.
                    if number.is_none() {
                        match namespace.entry(name(owner, &method.name)) {
                            std::collections::btree_map::Entry::Vacant(free) => { free.insert(implements.clone()); }
                            std::collections::btree_map::Entry::Occupied(taken) => match (taken.get(), &implements) {
                                // The same trait twice, with no type arguments to tell the impls apart.
                                (Some(first), Some(trait_name)) if first == trait_name => {
                                    let earlier = program.implements.iter().find(|i| i.trait_name == *trait_name && (if blanket { i.target.starts_with('#') } else { i.target == *owner })).map_or(0, |i| i.at);
                                    return Err(refused(&span, overlaps(trait_name, earlier)));
                                }
                                (None, None) => return Err(refuse(&at, "this type already has a method of this name: a type has one method of each name of its own; a trait may give it another")),
                                (first, _) => {
                                    let language = first.iter().chain(&implements).find(|trait_name| keeps_name(trait_name)).map_or("a trait the language reads", |trait_name| trait_name.split('@').next().unwrap_or(trait_name));
                                    return Err(refused(&at, format!("this type already has a method of this name: `{language}` is a trait whose methods the language calls by name, so a type that implements it has no other method named as one of its")));
                                }
                            },
                        }
                    }
                    if implements.is_some() && (!method.generics.is_empty() || !method.predicates.is_empty()) {
                        let inherited = std::mem::take(&mut method.projections);
                        let forwarded = implements.as_ref().filter(|_| index >= explicit_methods)
                            .and_then(|head| provided.get(&crate::parser::default_function(head, &method.name)));
                        project_method(&mut method, &traits, &program.data_bounds, forwarded)?;
                        for item in &mut method.projections { item.receiver.prepend(generics.len()); }
                        method.projections.splice(..0, inherited);
                    }
                    method.name = lifted(owner, &method.name, number);
                    if let Some(pairs) = equations.remove(&index) {
                        program.signature_equations.insert(method.name.clone(), pairs);
                    }
                    // An impl's own parameters come first, with the block's `nosuspend` flags
                    // (its associated types, added after them, have none); the method's flags
                    // stay beside its own parameters.
                    method.nosuspend = generics.iter().enumerate().map(|(index, _)| nosuspend.get(index).copied().unwrap_or(false)).chain(method.nosuspend).collect();
                    method.inherited = generics.len();
                    method.generics = generics.iter().cloned().chain(method.generics).collect();
                    method.any = any.iter().copied().chain(method.any).collect();
                    method.bounds = bounds.iter().cloned().chain(method.bounds).collect();
                    method.predicates.extend(predicates.iter().cloned());
                    // And the block's lifetimes, before the method's own.
                    method.lifetimes = a::Lifetimes {
                        names: lifetimes.names.iter().cloned().chain(method.lifetimes.names).collect(),
                        inherited: lifetimes.names.len(),
                        outlives: lifetimes.outlives.iter().cloned().chain(method.lifetimes.outlives).collect(),
                        types: lifetimes.types.iter().cloned().chain(method.lifetimes.types).collect(),
                    };
                    // A type's own method may have associated types of its own bounds, and of its block's.
                    if implements.is_none() {
                        implied(&mut method, &inputs)?;
                        if demand.paths.is_some() && method.generics.len() == generics.len()
                            && method.bounds == bounds && method.predicates == predicates
                            && !families::requested_by(&bounds, &traits)
                        {
                            project_body(&mut method, &traits, &program.data_bounds, demand.clone())?;
                        } else {
                            project_function(&mut method, &traits, &program.data_bounds)?;
                        }
                    }
                    out.push(a::Declaration::Function(method));
                }
            }
            a::Declaration::Function(mut function) => {
                if !function.predicates.is_empty() || projects(&function.bounds, &traits) {
                    project_body(&mut function, &traits, &program.data_bounds, demand)?;
                }
                out.push(a::Declaration::Function(function));
            }
            other => out.push(other),
        }
    }
    check_cases(&mut out)?;
    program.declarations = out;
    if named_opaque { opaque::prepare(&mut program, &traits)?; }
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

pub(super) fn case_keys(args: &str) -> Result<Vec<a::Type>, Diagnostic> {
    Ok(crate::parser::parse_bound(&format!("Case<{args}>"))?.1)
}

/// Validate the written lifetime relations before erasing region names.
fn check_cases(declarations: &mut [a::Declaration]) -> Result<(), Diagnostic> {
    if !declarations.iter().any(|d| matches!(d, a::Declaration::Function(f)
        if f.name.as_bytes().contains(&b'$') && f.name.contains("$case$"))) { return Ok(()); }
    let functions: BTreeMap<_, _> = declarations.iter().enumerate().filter_map(|(i,d)| match d {
        a::Declaration::Function(f) => Some((f.name.clone(), i)),
        _ => None,
    }).collect();
    let mut inherited = Vec::new();
    let mut seen = BTreeSet::new();
    for (slot, d) in declarations.iter().enumerate() {
        let a::Declaration::Function(case) = d else { continue };
        let Some((name, args)) = case.name.split_once("$case$") else { continue };
        if !seen.insert(case.name.as_str()) {
            return Err(refuse(&case.span, "duplicate specialization for these type arguments"));
        }
        let Some(a::Declaration::Function(base)) = functions.get(name).map(|&i| &declarations[i]) else {
            return Err(refuse(&case.span, "a specialization needs a generic fallback in this module"));
        };
        let keys = case_keys(args)?;
        if base.module != case.module || base.required || base.generics.iter().filter(|n| !n.contains('.')).count() != keys.len() {
            return Err(refuse(&case.span, "specialize all parameters of a generic fallback in this module"));
        }
        if case.bounds.iter().take(case.inherited).any(|b| !b.is_empty())
            || (case.inherited != 0 && !case.predicates.is_empty()) || case.nosuspend.contains(&true) {
            return Err(refuse(&case.span, "structural case parameters cannot add requirements"));
        }
        if base.bounds.iter().flatten().any(|b| matches!(b.as_str(), "Brand" | "Fresh")) {
            return Err(refuse(&case.span, "a specialization cannot select a scoped identity"));
        }
        if base.suspends || case.suspends {
            return Err(refuse(&case.span, "a specialization requires a synchronous fallback and case"));
        }
        if !base.keeps.is_empty() || !case.keeps.is_empty()
            || base.made.is_some() || base.const_fn || case.const_fn
            || !case.requires.is_empty() || base.pure != case.pure
            || base.nopanic.is_some() != case.nopanic.is_some()
            || base.tailrec.is_some() != case.tailrec.is_some()
        {
            return Err(refuse(&case.span, "a specialization must preserve a synchronous runtime signature and its guarantees"));
        }
        let names: BTreeMap<_, _> = base.generics.iter().cloned().zip(keys).collect();
        if base.lifetimes != case.lifetimes || base.parameters.len() != case.parameters.len()
            || base.parameters.iter().zip(&case.parameters).any(|((n,t),(m,u))| n != m || (base.projections.is_empty() && for_type(t, &names) != *u))
            || (base.projections.is_empty() && for_type(&base.result, &names) != case.result)
        {
            return Err(refuse(&case.span, "a specialization must have the fallback signature with its type arguments substituted"));
        }
        if !base.requires.is_empty() || !base.ensures.is_empty() {
            inherited.push((slot, base.requires.clone(), base.ensures.clone()));
        }
    }
    for (slot, requires, mut ensures) in inherited {
        let a::Declaration::Function(case) = &mut declarations[slot] else { unreachable!() };
        case.requires = requires;
        ensures.append(&mut case.ensures);
        case.ensures = ensures;
        if !case.body.iter().any(|s| matches!(s, a::Statement::Proof(_))) {
            case.body.insert(0, a::Statement::Proof(vec![a::ProofStep::Auto]));
        }
    }
    Ok(())
}
