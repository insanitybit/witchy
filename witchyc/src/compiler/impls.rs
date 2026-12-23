//! Which impl a type has of a trait.
//!
//! An impl is found by its trait, the implementing type and the trait's type arguments: the
//! impls of one trait for one type are listed together, and the one whose arguments are the
//! ones asked for is it. No two impls fit one type and argument list (check/bodies.rs refuses
//! an overlap where the second is declared), so nothing here chooses between impls or tries one
//! to see whether a program checks. The type and the arguments are known before the lookup.
//!
//! An associated type is read the same way: the impl found gives it. Knowing the type gives
//! its associated type, never the other way round.
use super::{logical_body::{FunctionId, Ty}, semantic_types::Types};
use crate::diagnostic::Diagnostic;
use std::collections::BTreeMap;

type Result<T> = std::result::Result<T, Diagnostic>;
fn error(message: String) -> Diagnostic { Diagnostic::new("W0401", 0..0, message) }

/// Whose type parameters an impl's own are, where its trait arguments and bounds are read.
pub(super) const IMPL: FunctionId = FunctionId(u32::MAX);

/// A trait premise scoped to a checked signature. The receiver and inputs
/// are substituted together. Associated outputs remain separate equations.
#[derive(Clone, Debug, PartialEq, witchy_library_image::Image)]
pub(super) struct Predicate {
    /// Requires an implementation valid for an arbitrary step or reborrow.
    pub universal: bool,
    pub interval: Option<Box<ConstInterval>>,
    pub receiver: Ty,
    pub name: String,
    pub arguments: Vec<Ty>,
}

#[derive(Clone, Debug, PartialEq, witchy_library_image::Image)]
pub(super) struct ConstInterval {
    pub item: String,
    pub lo: u64,
    pub hi: u64,
}

impl ConstInterval {
    pub fn split(bound: &str) -> Result<(&str, Option<Box<Self>>)> {
        let Some(spec) = bound.strip_prefix("#range:") else { return Ok((bound, None)) };
        // A qualified trait head may include a type argument with a colon.
        let mut parts = spec.rsplitn(4, ':');
        let invalid = || error("invalid associated constant requirement".into());
        let hi = parts.next().and_then(|n| n.parse().ok()).ok_or_else(invalid)?;
        let lo = parts.next().and_then(|n| n.parse().ok()).ok_or_else(invalid)?;
        let item = parts.next().filter(|s| !s.is_empty()).ok_or_else(invalid)?;
        let head = parts.next().filter(|s| !s.is_empty()).ok_or_else(invalid)?;
        if lo > hi { return Err(invalid()); }
        Ok((head, Some(Box::new(ConstInterval { item: item.into(), lo, hi }))))
    }

    pub fn entails(&self, required: &Self) -> bool {
        self.item == required.item && self.lo >= required.lo && self.hi <= required.hi
    }
}

// Resolved once per impl. Keep a slot open until the impl has been
// selected and its arguments are known, even for a defaulted constant.
#[derive(Clone, Copy, Debug, PartialEq, witchy_library_image::Image)]
pub(super) enum AssociatedValue { Literal(u64), Parameter(usize) }

impl AssociatedValue {
    pub fn read(f: &crate::ast::Function) -> Option<Self> {
        use crate::ast::{Expression as E, Statement};
        let Statement::Return(Some(e), _) = f.body.first()? else { return None };
        match &e.kind {
            E::Integer(n) => Some(Self::Literal(*n)),
            E::Bool(b) => Some(Self::Literal(u64::from(*b))),
            E::Call(c, args) if args.is_empty()
                && let E::Field(root, key) = &c.kind && key == "#const#VALUE"
                && let E::Name(n) = &root.kind =>
                f.generics.iter().position(|p| p == n)
                    .filter(|&slot| crate::parser::const_generics::scalar_bound(&f.bounds[slot]).is_some())
                    .map(Self::Parameter),
            _ => None,
        }
    }
}

impl Predicate {
    /// Transfer a range only to projections of this trait application.
    /// The same receiver may implement another head with the same item.
    pub fn selected_scalars<'a>(
        &'a self,
        projections: &'a [Associated],
        range: &'a ConstInterval,
    ) -> impl Iterator<Item = Ty> + 'a {
        projections.iter().filter_map(move |p| {
            let (item, _) = super::methods::scalar(&p.name)?;
            (item == range.item
                && self.receiver == p.receiver
                && self.name == p.trait_name
                && self.arguments == p.arguments).then_some(p.ty)
        })
    }

    pub fn read(types: &mut Types, owner: FunctionId, names: &[String], receiver: Ty, bound: &str) -> Result<Self> {
        // A range refines one trait application. Preserve its arguments,
        // including scoped parameters, through the ordinary substitution.
        let (bound, interval) = ConstInterval::split(bound)?;
        let name = super::methods::bound_name(bound);
        let arguments = if name == bound { Vec::new() } else {
            let (_, terms, _) = crate::parser::parse_bound(bound)?;
            terms.iter().map(|ty| types.ty_in(ty, owner, names)).collect::<Result<_>>()?
        };
        Ok(Self { interval, universal: false, receiver, name: name.to_owned(), arguments })
    }

    pub fn apply(&self, types: &mut Types, owner: FunctionId, given: &[Ty]) -> Result<(Ty, Vec<Ty>)> {
        let receiver = match self.receiver {
            Ty::Param { owner: scope, index } if owner == scope => *given.get(index as usize)
                .ok_or_else(|| error("missing substitution for a trait premise".into()))?,
            ty => types.substitute(ty, owner, given)?,
        };
        let arguments = self.arguments.iter().map(|ty| types.substitute(*ty, owner, given)).collect::<Result<_>>()?;
        Ok((receiver, arguments))
    }
}

/// The full scoped receiver and trait application determine an output.
/// Its value is an output slot (`I.Item`) or the type bound to it.
#[derive(Clone, Debug, PartialEq)]
#[derive(witchy_library_image::Image)]
pub(super) struct Associated { pub receiver: Ty, pub trait_name: String, pub arguments: Vec<Ty>, pub name: String, pub ty: Ty }

impl Associated {
    pub fn read(types: &mut Types, p: &crate::ast::Projection, owner: FunctionId, names: &[String]) -> Result<Self> {
        let receiver = match &p.receiver {
            crate::ast::ProjectionRoot::Slot(index) => types.parameter_type(owner, *index as usize, names),
            crate::ast::ProjectionRoot::Applied(ty) => types.ty_in(ty, owner, names)?,
        };
        Ok(Self {
            receiver, trait_name: p.trait_name.clone(), name: p.name.clone(),
            arguments: p.arguments.iter().map(|t| types.ty_in(t, owner, names)).collect::<Result<_>>()?,
            ty: types.ty_in(&p.ty, owner, names)?,
        })
    }

    fn apply_receiver(&self, types: &mut Types, owner: FunctionId, given: &[Ty]) -> Result<Ty> {
        match self.receiver {
            Ty::Param { owner: scope, index } if owner == scope => given.get(index as usize).copied()
                .ok_or_else(|| error("an associated type of a type parameter that is not given".into())),
            ty => types.substitute(ty, owner, given),
        }
    }
}

mod family;
mod index;
pub(super) use family::Family;

#[derive(Clone, Debug, PartialEq, witchy_library_image::Image)]
pub(super) struct Output {
    pub name: String,
    pub ty: Ty,
    /// The outer reference uses precisely the equation's sole
    /// lifetime parameter. No nested origin was written.
    pub step: bool,
}

#[derive(Clone, Debug, PartialEq)]
#[derive(witchy_library_image::Image)]
pub(super) struct Impl {
    pub families: Vec<Family>,
    pub trait_name: String,
    /// The name its methods are filed under: the type's, or `#Trait` for an impl for every type.
    pub owner: String,
    /// `impl<T: Bounds> Trait for T`: its one parameter is the implementing type.
    pub blanket: bool,
    /// For a trait with type parameters: which of the type's impls of it this is.
    pub number: Option<u32>,
    /// Its own type parameters, then the associated types its bounds leave unbound.
    pub parameters: Vec<String>,
    /// Number of explicit variables in a non-positional header.
    /// Zero is the common positional or fully concrete case.
    pub mapped: usize,
    pub any: Vec<bool>,
    pub bounds: Vec<Vec<String>>,
    pub predicates: Vec<Predicate>,
    /// The implementing type and the trait's arguments, over the impl's parameters ([`IMPL`]).
    pub this: Ty,
    pub arguments: Vec<Ty>,
    /// The trait's associated types as this impl gives them.
    pub outputs: Vec<Output>,
    pub projections: Vec<Associated>,
    /// The file it is written in, and where.
    pub home: u32,
    pub at: usize,
    /// Its header as a message shows it: `impl Clamp<U64> for Limit`.
    pub header: String,
}
impl Impl {
    /// An impl knows all its outputs, but each method signature takes
    /// only those it uses. Count the leading projection slots of that
    /// signature before transferring method inputs to the impl.
    pub fn method_start(&self, method: &super::logical_body::Function) -> usize {
        let first = 1 + self.arguments.len();
        first + method.type_parameters.iter().skip(first).take_while(|p| p.projected).count()
    }

    /// After Self and the trait's own inputs and outputs come the
    /// method inputs. Projections after these belong to the interface.
    /// A body can need different outputs in a different order.
    pub fn method_arguments<'a>(&self, method: &super::logical_body::Function, after_self: &'a [Ty]) -> Result<&'a [Ty]> {
        let start = self.method_start(method) - 1;
        let extra = method.type_parameters.iter().skip(start + 1).rev().take_while(|p| p.projected).count();
        let end = after_self.len().checked_sub(extra).ok_or_else(|| error("missing family outputs".into()))?;
        after_self.get(start..end)
            .ok_or_else(|| error("missing trait arguments or associated outputs".into()))
    }

    /// The function this impl's `method` is.
    pub fn method(&self, method: &str) -> String { super::methods::lifted(&self.owner, method, self.number) }
    /// Whether it is for one instance of a type with arguments (`&U64`, `Pair<Bool>`), which has
    /// no parameter of the impl's own.
    pub fn instance(&self, types: &Types) -> bool { !self.blanket && self.parameters.is_empty() && !types.impl_arguments(self.this).is_empty() }
    /// What the impl's parameters are for `ty`, a type filed under its owner, before the
    /// associated types of its bounds. None: it is for another instance of that type.
    pub fn given(&self, types: &Types, ty: Ty) -> Option<Vec<Ty>> {
        self.inputs_for(types, ty, &[])
    }

    pub fn inputs_for(&self, types: &Types, ty: Ty, arguments: &[Ty]) -> Option<Vec<Ty>> {
        if self.mapped == 0 {
            if !self.instance(types) { return Some(types.impl_arguments(ty)); }
            return (self.this == ty).then(Vec::new);
        }
        let mut slots = self.receiver_slots(types, ty)?;
        // Fill only missing slots. fits checks every occurrence of
        // the trait arguments after completing associated outputs.
        for (&p, &a) in self.arguments.iter().zip(arguments) {
            if let Ty::Param { owner: IMPL, index } = p && let Some(slot) = slots.get_mut(index as usize) {
                slot.get_or_insert(a);
            }
        }
        slots.into_iter().collect()
    }
    /// The receiver can determine a strict subset of the explicit
    /// inputs. Retain that information while inferring the rest.
    pub fn receiver_slots(&self, types: &Types, ty: Ty) -> Option<Vec<Option<Ty>>> {
        debug_assert_ne!(self.mapped, 0);
        let mut slots = vec![None; self.mapped];
        if let Ty::Borrow { mutable, pointee } = self.this {
            // Matching a header is not a coercion site. The reference
            // kind is exact and its nominal input is matched as a whole.
            let Ty::Borrow { mutable: actual, pointee: inner } = ty else { return None };
            if mutable != actual { return None; }
            slots.resize(self.parameters.len(), None);
            types.unify(pointee.ty(), inner.ty(), IMPL, &mut slots).ok()?;
            slots.truncate(self.mapped);
        } else {
            let pattern = types.impl_arguments(self.this);
            let actual = types.impl_arguments(ty);
            if pattern.len() != actual.len() { return None; }
            for (p, a) in pattern.into_iter().zip(actual) {
                if let Ty::Param { owner: IMPL, index } = p {
                    let entry = slots.get_mut(index as usize)?;
                    if entry.replace(a).is_some_and(|prior| prior != a) { return None; }
                } else if p != a { return None; }
            }
        }
        Some(slots)
    }
}

/// The function whose body is being checked: its own type parameters' associated types are its
/// own to name.
pub(super) struct Own<'a> { pub definition: FunctionId, pub projections: &'a [Associated] }

/// Every impl, by trait and then by the name its type's impls are filed under (`#` for the
/// impls for every type).
#[derive(Clone, Debug, Default, PartialEq)]
#[derive(witchy_library_image::Image)]
pub(super) struct Impls {
    pub constants: BTreeMap<String, AssociatedValue>,
    by_trait: BTreeMap<String, BTreeMap<String, index::Group>>,
    /// Per type, the traits with type parameters it implements: its methods of those are each
    /// impl's own function. Under `#`, every trait with an impl for every type.
    found_by_trait: BTreeMap<String, Vec<String>>,
}
impl Impls {
    pub fn add(&mut self, entry: Impl) {
        let filed = if entry.blanket { "#".to_string() } else { entry.owner.clone() };
        if entry.blanket || entry.number.is_some() {
            let traits = self.found_by_trait.entry(filed.clone()).or_default();
            if !traits.contains(&entry.trait_name) { traits.push(entry.trait_name.clone()); }
        }
        self.by_trait.entry(entry.trait_name.clone()).or_default().entry(filed).or_default().extend([entry]);
    }
    /// Files a type's impls under another name, as its record was renamed (a closure, for a report).
    pub fn rename_owner(&mut self, old: &str, new: &str) {
        for types in self.by_trait.values_mut() {
            if let Some(mut impls) = types.remove(old) {
                for entry in &mut impls.entries { entry.owner = new.to_string(); }
                types.entry(new.to_string()).or_default().extend(impls.entries);
            }
        }
        if let Some(traits) = self.found_by_trait.remove(old) { self.found_by_trait.insert(new.to_string(), traits); }
    }
    pub fn all(&self) -> impl Iterator<Item = &Impl> { self.by_trait.values().flat_map(|types| types.values().flat_map(|group| &group.entries)) }
    pub fn all_mut(&mut self) -> impl Iterator<Item = &mut Impl> { self.by_trait.values_mut().flat_map(|types| types.values_mut().flat_map(|group| &mut group.entries)) }
    /// The impls of a trait, each list one type's (or, under `#`, those for every type).
    pub fn of_trait(&self, trait_name: &str) -> impl Iterator<Item = &[Impl]> { self.by_trait.get(trait_name).into_iter().flat_map(|types| types.values().map(|group| group.entries.as_slice())) }
    /// The traits with type parameters that the type filed under `owner` implements; under `#`,
    /// the traits with an impl for every type.
    pub fn found_by_trait(&self, owner: &str) -> &[String] { self.found_by_trait.get(owner).map_or(&[], Vec::as_slice) }
    /// How many type parameters a trait has, read from an impl of it.
    pub fn inputs(&self, trait_name: &str) -> Option<usize> { self.of_trait(trait_name).find_map(|impls| impls.first()).map(|i| i.arguments.len()) }
    /// A type's own impls of a trait, whatever their arguments.
    pub fn own(&self, trait_name: &str, owner: &str) -> &[Impl] { self.by_trait.get(trait_name).and_then(|types| types.get(owner)).map_or(&[], |group| &group.entries) }
    /// A trait's impls for every type.
    pub fn blankets(&self, trait_name: &str) -> &[Impl] { self.own(trait_name, "#") }
    /// The impl of `trait_name<arguments>` for `ty`, with what its parameters are for that type.
    /// None: the type has none. A refusal: the impl that is for this type and these arguments
    /// asks, in a bound, for an associated type the type's arguments do not have.
    pub fn select(&self, types: &mut Types, trait_name: &str, ty: Ty, arguments: &[Ty], own: Option<&Own>, depth: u32) -> Result<Option<(&Impl, Vec<Ty>)>> {
        if types.opaque_return_parts(ty).is_some() && types.opaque_bound(ty, trait_name, arguments)?.is_none() {
            return Ok(None);
        }
        let Some(ty) = types.opaque_trait_representation(ty, trait_name) else { return Ok(None) };
        let Some(of_trait) = self.by_trait.get(trait_name) else { return Ok(None) };
        if let Some(owner) = types.impl_owner(ty).map(std::borrow::Cow::into_owned) && let Some(candidates) = of_trait.get(owner.as_str()) {
            for candidate in candidates.matching(types, ty, arguments) {
                let Some(given) = candidate.inputs_for(types, ty, arguments) else { continue };
                if let Some(given) = self.fits(types, candidate, given, arguments, own, depth)? { return Ok(Some((candidate, given))); }
            }
        }
        if let Some(candidates) = of_trait.get("#") {
            for candidate in candidates.matching(types, ty, arguments) {
                if let Some(given) = self.fits(types, candidate, vec![ty], arguments, own, depth)? { return Ok(Some((candidate, given))); }
            }
        }
        Ok(None)
    }
    /// Whether `candidate`, with `given` for its own parameters, is the impl with these
    /// arguments: then every parameter of it, its associated types included.
    fn fits(&self, types: &mut Types, candidate: &Impl, mut given: Vec<Ty>, arguments: &[Ty], own: Option<&Own>, depth: u32) -> Result<Option<Vec<Ty>>> {
        if candidate.arguments.len() != arguments.len() || given.len() > candidate.parameters.len() { return Ok(None); }
        // First by the arguments that name no associated type: an impl with other arguments is
        // not this one, whatever its bounds ask.
        if given.len() < candidate.parameters.len() {
            let known: Vec<Option<Ty>> = given.iter().copied().map(Some).chain(std::iter::repeat(None)).take(candidate.parameters.len()).collect();
            for (written, wanted) in candidate.arguments.iter().zip(arguments) {
                if types.partial(*written, IMPL, &known)?.is_some_and(|read| read != *wanted) { return Ok(None); }
            }
            self.complete(types, &candidate.projections, IMPL, &mut given, own, depth)?;
        }
        for (written, wanted) in candidate.arguments.iter().zip(arguments) {
            if types.substitute(*written, IMPL, &given)? != *wanted { return Ok(None); }
        }
        Ok(Some(given))
    }
    /// Complete a selected body in the callee's scope. Effects may
    /// analyze a still-open call. A projection with no witness in the
    /// caller then leaves only the declared effect bound available.
    /// With no open caller, every demanded output must be supplied.
    pub fn method_outputs(&self, types: &mut Types, body: &super::logical_body::Function,
        given: &mut Vec<Ty>, caller: Option<&super::logical_body::Function>) -> Result<bool> {
        if given.len() == body.type_parameters.len() { return Ok(true); }
        let own = caller.map(|f| Own {
            definition: f.definition,
            projections: f.outputs.as_ref().map_or(&[], |ps| ps.as_slice()),
        });
        if let Some(outputs) = &body.outputs {
            for p in outputs.iter() {
                let Ty::Param { owner, index } = p.ty else { continue };
                if owner != body.definition || index as usize != given.len() { continue; }
                if let Some(own) = &own
                    && let receiver @ Ty::Param { owner: scope, .. } = p.apply_receiver(types, owner, given)?
                    && (scope != own.definition || !own.projections.iter().any(|q|
                        q.receiver == receiver && q.trait_name == p.trait_name && q.name == p.name)) {
                    return Ok(false);
                }
                self.complete(types, std::slice::from_ref(p), owner, given, own.as_ref(), 0)?;
            }
        }
        if given.len() != body.type_parameters.len() { return Err(error("incomplete method type arguments".into())); }
        Ok(true)
    }

    /// `given`, the types of `owner`'s own type parameters, followed by its associated types:
    /// each from the impl of the type given for the parameter it is of. One a bound binds is
    /// checked to be the type bound.
    pub fn complete(&self, types: &mut Types, projections: &[Associated], owner: FunctionId, given: &mut Vec<Ty>, own: Option<&Own>, depth: u32) -> Result<()> {
        for projection in projections {
            let of = projection.apply_receiver(types, owner, given)?;
            let mut arguments = Vec::with_capacity(projection.arguments.len());
            for argument in &projection.arguments { arguments.push(types.substitute(*argument, owner, given)?); }
            let actual = self.project(types, of, &projection.trait_name, &arguments, &projection.name, own, depth + 1)?;
            match projection.ty {
                Ty::Param { owner: whose, index } if whose == owner && index as usize == given.len() => given.push(actual),
                written => {
                    let bound = types.substitute(written, owner, given)?;
                    if bound != actual { return Err(error(bound_mismatch(types, of, &projection.name, actual, bound))); }
                }
            }
        }
        Ok(())
    }
    /// A concrete lending read must justify its loan from this
    /// implementation. Merely having a reference layout would lose
    /// which lifetime was selected before erasure.
    pub fn project_step(&self, types: &mut Types, ty: Ty, head: &str, inputs: &[Ty], name: &str,
        own: Option<&Own>) -> Result<Ty> {
        let Some((found, given)) = self.select(types, head, ty, inputs, own, 0)? else {
            return Err(error("a concrete lending read needs a selected implementation".into()));
        };
        if let Some(output) = found.outputs.iter().find(|o| o.name == name && o.step) {
            let actual = types.substitute(output.ty, IMPL, &given)?;
            if matches!(actual, Ty::Borrow { pointee, .. } if !types.carries(pointee.ty())) {
                return Ok(actual);
            }
        }
        Err(error(format!("a concrete read of `{name}` needs a reference tied only to the family's own lifetime")))
    }

    /// `ty`'s associated type `name` of `trait_name<arguments>`.
    pub fn project(&self, types: &mut Types, ty: Ty, trait_name: &str, arguments: &[Ty], name: &str, own: Option<&Own>, depth: u32) -> Result<Ty> {
        let shown = trait_name.split('@').next().unwrap_or(trait_name);
        if depth > 32 { return Err(error(format!("the associated type `{name}` of `{shown}` is nested too deep to read here"))); }
        if let Some(here) = own && let Some(output) = here.projections.iter().find(|p|
            p.receiver == ty && p.trait_name == trait_name && p.name == name && p.arguments == arguments) {
            // A nominal receiver may determine an open output slot. A written
            // equation can also restrict the permitted instantiations, e.g.
            // Container<T>: Family<Item = Entry<U64>> where the impl gives
            // Entry<T>. Use that fact for this application only. Every caller
            // must still discharge it against the selected implementation.
            if !matches!(ty, Ty::Param { .. }) && types.impl_owner(ty).is_some()
                && let Ok(actual) = self.project(types, ty, trait_name, arguments, name, None, depth + 1) {
                if actual != output.ty && (!types.concrete(actual) || !types.concrete(output.ty))
                    && types.nominal(ty).is_some() && !name.starts_with('#')
                    && types.written_output(here.definition, output.ty) {
                    return Ok(output.ty);
                }
                if !matches!(output.ty, Ty::Param { .. }) && output.ty != actual {
                    return Err(error(bound_mismatch(types, ty, name, actual, output.ty)));
                }
                return Ok(actual);
            }
            return Ok(output.ty);
        }
        if let Ty::Param { owner, .. } = ty {
            if own.is_some_and(|o| o.definition == owner && o.projections.iter().any(|p|
                p.receiver == ty && p.trait_name == trait_name && p.name == name && p.arguments != arguments)) {
                return Err(error(format!("the arguments of the associated output `{shown}.{name}` do not match this bound")));
            }
            return Err(error(format!("this type parameter is not bound by `{shown}`, so it has no `{name}`: bound it, `T: {shown}`")));
        }
        if let Some((_, _, hidden)) = types.opaque_return_parts(ty) {
            if let Some(bound) = types.opaque_bound(ty, trait_name, arguments)? {
                if let Some((_, result)) = bound.outputs.iter().find(|(item, _)| item == name) {
                    return Ok(*result);
                }
                if let Some(item) = name.strip_prefix("#extent#").or_else(|| name.strip_prefix("#flag#")) {
                    let actual = self.project(types, hidden, trait_name, arguments, name, own, depth + 1)?;
                    return types.sealed_scalar(ty, bound, item, name.starts_with("#flag#"), actual);
                }
            }
            return Err(error(format!("the opaque return does not bind associated type `{shown}.{name}`")));
        }
        let arity = if arguments.is_empty() { 0 } else { self.inputs(trait_name).unwrap_or(arguments.len()) };
        let Some((arguments, family)) = arguments.split_at_checked(arity) else { return Err(error("missing trait inputs".into())); };
        let Some((found, given)) = self.select(types, trait_name, ty, arguments, own, depth)? else {
            let written = types.type_name(ty).unwrap_or_else(|_| "this type".into());
            return Err(error(format!("`{written}` does not implement `{shown}`")));
        };
        if let Some(equation) = found.families.iter().find(|f| f.name == name) {
            return equation.instantiate(types, given, family);
        }
        if !family.is_empty() { return Err(error(format!("unexpected arguments for associated type `{name}`"))); }
        let Some(output) = found.outputs.iter().find(|o| o.name == name) else {
            if let Some((item, kind)) = super::methods::scalar(name) {
                return Err(error(format!("this application of `{shown}` needs a declaration of `const {item}: {kind}`")));
            }
            return Err(error(format!("`{shown}` has no associated type `{name}`")));
        };
        types.substitute(output.ty, IMPL, &given)
    }
}

/// Why a type does not meet a bound that binds an associated type.
pub(super) fn bound_mismatch(types: &Types, of: Ty, name: &str, actual: Ty, bound: Ty) -> String {
    bound_mismatch_in(types, of, name, actual, bound, None)
}

/// A known output can still mention the enclosing declaration's
/// binders. At a forwarding call these names belong to the caller.
pub(super) fn bound_mismatch_in(types: &Types, of: Ty, name: &str, actual: Ty, bound: Ty,
    scope: Option<(FunctionId, &[String])>) -> String {
    let shown = |t: Ty| {
        if let Some((owner, names)) = scope && !types.concrete(t)
            && let Ok(text) = types.display_type(t, owner, names) && !text.contains(['#', '?']) {
            return text;
        }
        types.type_name(t).unwrap_or_else(|_| "a type parameter".into())
    };
    if let Some(item) = name.strip_prefix("#extent#") {
        if matches!(actual, Ty::Param { .. }) || types.constant(actual).is_some_and(|v| !v.closed()) {
            return format!("the associated constant `{item}` is still symbolic where length {} is required", shown(bound));
        }
        return format!("the associated constant `{item}` gives length {} where {} is required", shown(actual), shown(bound));
    }
    format!("`{}` gives `{}` as its `{name}`, and a `{}` is asked for here", shown(of), shown(actual), shown(bound))
}
