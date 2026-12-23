//! One projection slot per requested application in a declaration. The
//! receiver and trait inputs select an impl. The remaining inputs
//! instantiate that impl's universally checked equation.
use super::*;
use a::FamilyKind;
use std::ops::Range;

// The alias for a method's opaque result already carries its captures.
// Only a source-level lending family introduces equation binders here.
pub(super) fn equation_regions(item: &a::AssociatedType) -> &[String] {
    if item.name.starts_with("#return#") { &[] } else { &item.lifetimes }
}

/// A lending equation has one explicit result origin. A unique
/// reference also requires a result kind that does not permit copies.
fn lending(item: &a::AssociatedType, value: &a::Type, step: &str, at: &Range<usize>)
    -> Result<(), Diagnostic> {
    if matches!(value, a::Type::Borrow { lifetime: Some(origin), mutable, inner }
        if origin == step && (!mutable || item.any) && !inner.names_lifetime()) {
        return Ok(());
    }
    let message = if item.any { "a lending family must return a reference tied to its own lifetime" }
        else { "a lending family must return a shared reference tied to its own lifetime" };
    Err(refuse(at, message))
}

pub(super) fn equation<'a>(
    item: &a::AssociatedType,
    given: &'a a::Type,
    at: &Range<usize>,
) -> Result<(Vec<(String, FamilyKind)>, &'a a::Type), Diagnostic> {
    let parts = match given {
        a::Type::Named(marker, parts) if marker == "#Family" => parts,
        _ if item.parameters.is_empty() => return Ok((vec![], given)),
        _ => return Err(refuse(at, "missing family parameters in impl")),
    };
    let Some((value, params)) = parts.split_first() else {
        return Err(refuse(at, "missing family equation"));
    };
    let params = match (item.lifetimes.as_slice(), params) {
        // The method result names its captured lifetimes directly on
        // the hidden alias. They are checked by the producer's signature.
        (regions, rest) if item.name.starts_with("#return#")
            && matches!(value, a::Type::Named(key, args) if key.starts_with("#Opaque") &&
                args.iter().take_while(|t| matches!(t,a::Type::Lifetime(_))).count() == regions.len())
            => rest,
        ([_], [a::Type::Lifetime(step), rest @ ..]) => {
            lending(item, value, step, at)?;
            rest
        }
        ([], _) if matches!(value, a::Type::Borrow { .. }) => {
            return Err(refuse(at, "a borrowing family output needs a lifetime origin"));
        }
        ([], _) => params,
        _ => return Err(refuse(at, "missing family lifetime in impl")),
    };
    if params.len() != item.parameters.len() {
        return Err(refuse(at, "impl family arity must match its trait"));
    }
    let mut names = Vec::new();
    for (p, (_, any)) in params.iter().zip(&item.parameters) {
        let a::Type::Named(name, flags) = p else {
            return Err(refuse(at, "invalid family parameter"));
        };
        let kind = match flags.as_slice() {
            [] => FamilyKind::Copy,
            [a::Type::Named(n, _)] if n == "Any" => FamilyKind::Any,
            [a::Type::Named(n, _)] if n == "U64" => FamilyKind::Length,
            [a::Type::Named(n, _)] if n == "Bool" => FamilyKind::Flag,
            _ => return Err(refuse(at, "invalid family kind")),
        };
        if *any != kind {
            return Err(refuse(at, "impl family parameter kinds must match the trait"));
        }
        names.push((name.clone(), *any));
    }
    Ok((names, value))
}

pub(super) fn requested_by(bounds: &[Vec<String>], traits: &Traits) -> bool {
    bounds.iter().flatten().any(|b| traits.get(bound_name(b))
        .is_some_and(|t| t.outputs.iter().any(|o| !o.parameters.is_empty())))
}

// Read only explicit arguments and the rigid parameters that correspond
// directly to known operand paths. Never capture an identically spelled
// name in the caller when an argument is unknown.
pub(super) fn arguments(f: &a::Function, written: &str, skip: usize, actual: &[Option<a::Type>])
    -> Option<BTreeMap<String, a::Type>> {
    let mut names = BTreeMap::new();
    if f.generics.is_empty() { return Some(names); }
    if written.contains('<') {
        let (_, given, _) = crate::parser::parse_bound(written).ok()?;
        if given.len() == f.generics.len() {
            names.extend(f.generics.iter().cloned().zip(given));
        } else {
            let scalar = f.generics.iter().zip(&f.bounds)
                .filter(|(_, b)| crate::parser::const_generics::scalar_bound(b).is_some());
            if scalar.clone().count() != given.len() { return None; }
            names.extend(scalar.map(|(n, _)| n.clone()).zip(given));
        }
    }
    for ((_, formal), path) in f.parameters.iter().skip(skip).zip(actual) {
        let Some(mut actual) = path.as_ref() else { continue };
        let mut inner = formal;
        while let a::Type::Borrow { inner: next, .. } = inner {
            inner = next;
            if let a::Type::Borrow { inner: referent, .. } = actual { actual = referent; }
        }
        if let a::Type::Named(n, args) = inner && args.is_empty()
            && f.generics.contains(n) && !names.contains_key(n) {
            let mut arg = actual.clone();
            // A local reference requests a layout, with no lifetime
            // supplied by the caller's signature. Only private method
            // results may use it. The actual origin is checked at each
            // call, independent of layout reuse.
            if let a::Type::Borrow { lifetime: slot @ None, .. } = &mut arg {
                // The parser reserves bare 'self. In particular it can
                // never alias a declared lifetime or a 'self.field loan.
                *slot = Some("'self".into());
            }
            names.insert(n.clone(), arg);
        }
    }
    (names.len() == f.generics.len()).then_some(names)
}

/// Carry the family selected in the callee's scope through a call.
/// A second trait on the caller must neither hide it nor supply it.
pub(super) fn forward(ty: &a::Type, f: &a::Function, traits: &Traits,
    map: &BTreeMap<String, a::Type>) -> a::Type {
    let applied = for_type(ty, map);
    let a::Type::Named(original, _) = ty else { return applied };
    let Some((root, item)) = original.split_once('.') else { return applied };
    let Some(slot) = f.generics.iter().position(|n| n == root) else { return applied };
    let mut candidates = f.bounds[slot].iter().filter(|b| traits.get(bound_name(b))
        .is_some_and(|t| t.outputs.iter().any(|o| o.name == item && !o.parameters.is_empty())));
    let Some(bound) = candidates.next() else { return applied };
    if candidates.any(|other| other != bound) { return applied; }
    let Ok((head, inputs, _)) = crate::parser::parse_bound(bound) else { return applied };
    let Some(receiver) = map.get(root) else { return applied };
    let a::Type::Named(_, terms) = applied else { return applied };
    let inputs = inputs.iter().map(|t| for_type(t, map)).collect();
    let mut args = vec![receiver.clone(), a::Type::Named(head, inputs)];
    args.extend(terms);
    a::Type::Named(format!("#as:{item}"), args)
}

pub(super) fn collect(requested: &mut Vec<a::Type>, ty: &a::Type) {
    if requested.len() > 4096 { return; }
    match ty {
        a::Type::Named(n, args) if !args.is_empty() => {
            if n.contains('.') || n.starts_with("#as:") {
                if !requested.contains(ty) { requested.push(ty.clone()); }
            } else {
                for arg in args { collect(requested, arg); }
            }
        }
        a::Type::Borrow { inner, .. } | a::Type::Slice(inner) | a::Type::Array { element: inner, .. } =>
            collect(requested, inner),
        a::Type::Record(fields) => for (_, t) in fields { collect(requested, t); },
        a::Type::Union(tags) => for (_, t) in tags { if let Some(t) = t { collect(requested, t); } },
        _ => {}
    }
}

pub(super) struct Applications<'a> {
    pub data: &'a [a::DataBounds],
    pub traits: &'a Traits,
    pub generics: &'a mut Vec<String>,
    pub any: &'a mut Vec<bool>,
    pub bounds: &'a mut Vec<Vec<String>>,
    pub projections: &'a mut Vec<a::Projection>,
    pub at: &'a Range<usize>,
}

/// Share the representation of two lending applications only when
/// they supply the same positions. A bare erasure would hide a second
/// occurrence which leaves out a lifetime the first one supplied.
fn same_element(a: &a::Type, b: &a::Type) -> bool {
    use a::Type::*;
    if a == b { return true; }
    let named = |l: &str| l != "'_" && !l.contains('+');
    match (a, b) {
        (Lifetime(x), Lifetime(y)) => named(x) && named(y),
        (Borrow { mutable: m, lifetime: Some(x), inner: t },
         Borrow { mutable: n, lifetime: Some(y), inner: u }) =>
            m == n && named(x) && named(y) && same_element(t, u),
        (Named(x, xs), Named(y, ys)) =>
            x == y && xs.len() == ys.len() && xs.iter().zip(ys).all(|(t,u)| same_element(t, u)),
        (Array { element: x, length: m }, Array { element: y, length: n }) =>
            m == n && same_element(x, y),
        (Slice(x), Slice(y)) => same_element(x, y),
        (Record(xs), Record(ys)) => xs.len() == ys.len() && xs.iter().zip(ys)
            .all(|((x, t), (y, u))| x == y && same_element(t, u)),
        (Union(xs), Union(ys)) => xs.len() == ys.len() && xs.iter().zip(ys)
            .all(|((x, t), (y, u))| x == y && match (t,u) {
                (Some(t), Some(u)) => same_element(t,u),
                (None, None) => true,
                _ => false,
            }),
        _ => false,
    }
}

impl Applications<'_> {
    /// A quantified clause contributes guarantees to just this trait
    /// application. Process its outputs in the next projection round.
    pub fn quantified(&mut self, written: &super::Written,
        clauses: Vec<(a::Type, Vec<String>)>, predicates: &mut Vec<(a::Type, Vec<String>)>) -> Result<(), Diagnostic> {
        let start = self.generics.len();
        for (mut receiver, requirements) in clauses {
            written.form(&mut receiver, self.at, predicates)?;
            self.read(&mut receiver)?;
            let slot = match &receiver {
                a::Type::Named(name, _) if name.contains("#familyL") =>
                    self.generics.iter().position(|n| n == name),
                _ => None,
            };
            let Some(index) = slot else {
                return Err(refuse(self.at, "a higher-ranked family needs a bound declaring a lending associated type with these arguments"));
            };
            for bound in requirements {
                if !self.bounds[index].contains(&bound) { self.bounds[index].push(bound); }
            }
        }
        super::constants::outputs(&self.generics[start..], &mut self.bounds[start..], predicates, self.at, self.traits)
    }

    pub fn read(&mut self, ty: &mut a::Type) -> Result<(), Diagnostic> {
        match ty {
            a::Type::Named(path, args) => {
                for arg in args.iter_mut() {
                    self.read(arg)?;
                }
                // A nominal parameter also requests the projections its
                // fields use, in the substitution of this application.
                if !args.is_empty()
                    && let Some(data) = self.data.iter().find(|d| d.name == *path)
                {
                    let map: BTreeMap<_, _> = data
                        .parameters
                        .iter()
                        .cloned()
                        .zip(args.iter().filter(|a| !matches!(a, a::Type::Lifetime(_))).cloned())
                        .collect();
                    for projection in &data.projections {
                        let decl = &self.traits[&projection.trait_name];
                        if projection.arguments.len() <= decl.generics.len() {
                            continue;
                        }
                        let a::ProjectionRoot::Slot(index) = projection.receiver else { continue };
                        let Some(a::Type::Named(root, inner)) =
                            map.get(&data.parameters[index as usize])
                        else {
                            continue;
                        };
                        if !inner.is_empty() || !self.generics.contains(root) {
                            continue;
                        }
                        let inputs = projection.arguments[decl.generics.len()..].iter()
                            .map(|arg| for_type(arg, &map)).collect();
                        // The declaration retains each field's lifetime.
                        // Here we only need its type and length substitution.
                        let head = a::Type::Named(projection.trait_name.clone(),
                            projection.arguments[..decl.generics.len()].iter().map(|t| for_type(t, &map)).collect());
                        self.application(&mut a::Type::Named(format!("{root}.{}", projection.name), inputs), Some(&head), true)?;
                    }
                }
                if let Some(item) = path.strip_prefix("#as:") {
                    let [a::Type::Named(root, inner), head, rest @ ..] = args.as_slice() else {
                        return Err(refuse(self.at, "a qualified family needs a type parameter"));
                    };
                    if !inner.is_empty() || !self.generics.contains(root) {
                        return Err(refuse(self.at, "a qualified family needs a type parameter"));
                    }
                    let mut applied = a::Type::Named(format!("{root}.{item}"), rest.to_vec());
                    self.application(&mut applied, Some(head), false)?;
                    *ty = applied;
                } else {
                    self.application(ty, None, false)?;
                }
            }
            a::Type::Borrow { inner, .. } | a::Type::Slice(inner) | a::Type::Array { element: inner, .. } => {
                self.read(inner)?
            }
            a::Type::Record(fields) => {
                for (_, t) in fields {
                    self.read(t)?;
                }
            }
            a::Type::Union(variants) => {
                for t in variants.iter_mut().filter_map(|(_, t)| t.as_mut()) {
                    self.read(t)?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn application(&mut self, ty: &mut a::Type, selected: Option<&a::Type>, layout_only: bool) -> Result<(), Diagnostic> {
        let a::Type::Named(path, args) = ty else { return Ok(()) };
        // The ordinary projection pass has already chosen this
        // lifetime-only slot. A second bound may offer a family with
        // the same name and additional inputs.
        if selected.is_none() && !args.is_empty() && args.iter().all(|t| matches!(t, a::Type::Lifetime(_)))
            && self.generics.iter().any(|n| n == path) {
            return Ok(());
        }
        let Some((root, name)) = path.rsplit_once('.') else { return Ok(()) };
        let Some(i) = self.generics.iter().position(|n| n == root) else { return Ok(()) };
        let mut found = None;
        for bound in &self.bounds[i] {
            let Some(decl) = self.traits.get(bound_name(bound)) else { continue };
            let Some(item) = decl.outputs.iter().find(|o| o.name == name &&
                (!o.parameters.is_empty() || root == "Read#Receiver" && o.lifetimes.len() == 1)) else { continue };
            let (head, inputs, _) = crate::parser::parse_bound(bound)?;
            if let Some(a::Type::Named(want, args)) = selected {
                if head != *want || !self.traits.synonyms.covers_inputs(&inputs, args) { continue; }
            } else if selected.is_some() {
                return Err(refuse(self.at, "a family qualification must name a trait"));
            }
            if let Some((earlier, _, _, _, _)) = &found {
                if *earlier == bound { continue; }
                return Err(refused(self.at, format!("ambiguous associated family `{path}`: write `({root} as {earlier}).{name}` or `({root} as {bound}).{name}` with its arguments")));
            }
            found = Some((bound, decl, item, head, inputs));
        }
        let Some((_, decl, item, head, mut inputs)) = found else {
            if let Some(head) = selected {
                return Err(refused(self.at, format!("no bound gives `({root} as {}).{name}` here", head.render())));
            }
            return Ok(());
        };
        let region_count = if layout_only { 0 } else { item.lifetimes.len() };
        let (regions, args) = args.split_at_checked(region_count)
            .filter(|(ls,_)| ls.iter().all(|l| matches!(l, a::Type::Lifetime(_))))
            .ok_or_else(|| refuse(self.at, "missing lifetime argument for lending family"))?;
        if args.len() != item.parameters.len() || args.iter().any(|t| matches!(t, a::Type::Lifetime(_))) {
            return Err(refused(self.at, format!("`{path}` needs {} arguments", item.parameters.len())));
        }
        let trait_inputs = inputs.len();
        let mut regions = regions.to_vec();
        let mut required = item.bounds.clone();
        let hidden = item.name.starts_with("#return#");
        if !item.lifetimes.is_empty() || (hidden && args.iter().any(|a| matches!(a, a::Type::Borrow { .. }) || a.names_lifetime())) {
            required.push(crate::compiler::check::LENT.to_string());
        }
        if required.iter().any(|b| b.contains('<')) {
            let mut map = BTreeMap::from([("Self".to_string(), a::Type::Named(root.to_string(), vec![]))]);
            map.extend(decl.generics.iter().cloned().zip(inputs.iter().cloned()));
            map.extend(item.parameters.iter().map(|(n, _)| n.clone()).zip(args.iter().cloned()));
            instantiate_bounds(&mut required, &map)?;
        }
        for (arg, (_, kind)) in args.iter().zip(&item.parameters) {
            let slot = match arg {
                a::Type::Named(n, inner) if inner.is_empty() => self.generics.iter().position(|p| n == p),
                _ => None,
            };
            let scalar = match arg {
                a::Type::Named(n, _) if n.starts_with("Witchy#U64#") || n.starts_with("Witchy#Linear#") => Some("U64"),
                a::Type::Named(n, _) if n.starts_with("Witchy#Bool#") => Some("Bool"),
                _ => slot.and_then(|i| crate::parser::const_generics::scalar_bound(&self.bounds[i])),
            };
            if let Some(needed) = kind.scalar() {
                if scalar != Some(needed) {
                    let wanted = if *kind == FamilyKind::Length { "U64 length" } else { "Bool constant" };
                    return Err(refused(self.at, format!("`{path}` requires a {wanted} here")));
                }
            } else {
                if scalar.is_some() { return Err(refused(self.at, format!("`{path}` requires a type here"))); }
                if !hidden && item.lifetimes.is_empty() && (matches!(arg, a::Type::Borrow { .. }) || arg.names_lifetime()) {
                    return Err(refuse(self.at, "a borrowed family argument needs a lifetime origin"));
                }
                // A lending application has a fresh outer loan at each
                // occurrence. Retain the origins inside the argument too,
                // even if a previous occurrence supplied its layout.
                if !hidden && region_count != 0 && arg.names_lifetime() {
                    let mut inner = Vec::new();
                    arg.lifetimes_written(&mut inner);
                    regions.extend(inner.into_iter().map(a::Type::Lifetime));
                }
                if *kind == FamilyKind::Copy && slot.is_some_and(|index| self.any[index]) {
                    return Err(refused(self.at, format!("`{path}` requires a copied element type")));
                }
            }
            inputs.push(arg.clone());
        }
        if let Some(prior) = self.projections.iter().find(|p| {
            p.receiver == a::ProjectionRoot::Slot(i as u32)
                && p.trait_name == head
                && p.name == name
                && (p.arguments == inputs || (!hidden && !item.lifetimes.is_empty()
                    && p.arguments.len() == inputs.len()
                    && p.arguments[..trait_inputs] == inputs[..trait_inputs]
                    && p.arguments[trait_inputs..].iter().zip(&inputs[trait_inputs..])
                        .all(|(a, b)| same_element(a, b))))
        }) {
            let mut result = prior.ty.clone();
            if let a::Type::Named(_, args) = &mut result { args.extend(regions); }
            *ty = result;
            return Ok(());
        }
        let kind = if item.lifetimes.is_empty() { "#family" } else { "#familyL" };
        let slot = format!("{path}{kind}{}", self.projections.len());
        widen(&slot, &mut required, self.traits, self.at)?;
        self.generics.push(slot.clone());
        self.any.push(item.any);
        self.bounds.push(required);
        let result = a::Type::Named(slot, vec![]);
        self.projections.push(a::Projection {
            receiver: a::ProjectionRoot::Slot(i as u32),
            trait_name: head,
            arguments: inputs,
            name: name.to_string(),
            ty: result.clone(),
        });
        let mut applied = result;
        if let a::Type::Named(_, args) = &mut applied { args.extend(regions); }
        *ty = applied;
        Ok(())
    }
}

/// Check every non-lending equation before selection, including an
/// otherwise unused equation with no explicit trait guarantee.
/// Lending equations additionally check the declared origin directly.
pub(super) fn needs_witness(item: &a::AssociatedType) -> bool {
    !item.bounds.is_empty() || (!item.parameters.is_empty() && item.lifetimes.is_empty())
}

/// A family parameter is rigid in both the default and each impl.
/// The bound witness must quantify over all its allowed values.
pub(super) fn add_parameters(f: &mut a::Function, params: &[(String, FamilyKind)]) {
    for (param, kind) in params {
        f.generics.push(param.clone());
        f.any.push(*kind != FamilyKind::Copy);
        f.bounds.push(kind.bounds());
        f.nosuspend.push(false);
    }
}

pub(super) fn validate_storage(item: &a::AssociatedType, value: &a::Type) -> Result<(), Diagnostic> {
    if let [step] = equation_regions(item) {
        lending(item, value, step, &item.span)?;
        let a::Type::Borrow { inner, .. } = value else { unreachable!() };
        return crate::compiler::impls::Family::check_lent_element(inner, &item.parameters)
            .map_err(|mut e| { e.span = item.span.clone(); e });
    }
    let array = match value {
        a::Type::Named(n, args) if n == "Box" && args.len() == 1 => {
            if !item.any { return Err(refuse(&item.span, "a boxed family requires an Any output")); }
            &args[0]
        }
        _ => value,
    };
    if let a::Type::Named(n, args) = array
        && n == "Witchy#Array"
        && let Some(a::Type::Named(elem, _)) = args.first()
        && item.parameters.iter().any(|(name, kind)| name == elem && *kind == FamilyKind::Any)
    {
        return Err(refuse(&item.span, "a storage default needs an array of a copied parameter and a family length"));
    }
    Ok(())
}

/// Keep the formals separate from the body until a use supplies actual
/// lifetimes. The concrete layout still receives the unwrapped equation.
pub(super) fn scoped(key: &str, value: &a::Type, binders: &[(String, Vec<String>)]) -> a::Type {
    let Some((_, names)) = binders.iter().find(|(n, _)| n == key) else { return value.clone(); };
    let mut parts = Vec::with_capacity(names.len() + 1);
    parts.push(value.clone());
    parts.extend(names.iter().cloned().map(a::Type::Lifetime));
    a::Type::Named("#Family".into(), parts)
}

pub(super) fn same_origins(wanted: &a::Type, given: &a::Type, aliases: &BTreeSet<String>,
    receiver: Option<&str>, result: bool) -> bool {
    if wanted == given { return true; }
    let alias = |t: &a::Type| matches!(t, a::Type::Named(n, _) if aliases.contains(n));
    // A different spelling is checked with the expanded alias and
    // explicit origins in the deferred signature equations.
    if (alias(wanted) || alias(given)) && wanted.erased() != given.erased() { return true; }
    let child = |x, y| same_origins(x, y, aliases, receiver, false);
    match (wanted, given) {
        (a::Type::Borrow { lifetime: a, inner: x, .. }, a::Type::Borrow { lifetime: b, inner: y, .. }) => {
            let actual = b.as_deref().filter(|l| *l != "'_").or(receiver);
            // The receiver supplies an elided result. A static borrow
            // outlives any requested outer lifetime of a result.
            (a.as_deref() == actual || result && actual == Some("'static")) && child(x, y)
        }
        (a::Type::Named(_, xs), a::Type::Named(_, ys)) =>
            xs.len() == ys.len() && xs.iter().zip(ys).all(|(x, y)| child(x, y)),
        (a::Type::Array { element: x, .. }, a::Type::Array { element: y, .. }) |
        (a::Type::Slice(x), a::Type::Slice(y)) => child(x, y),
        _ => !wanted.names_lifetime() && !given.names_lifetime(),
    }
}

/// Apply a selected equation when comparing an implementation with
/// its method signature. The caller's generic names must already be
/// substituted in the arguments. Never bind an impl parameter here.
pub(super) fn instantiate(parts: &[a::Type], args: &[a::Type]) -> Option<a::Type> {
    let (body, binders) = parts.split_first()?;
    if !binders.is_empty() && binders.iter().all(|t| matches!(t, a::Type::Lifetime(_))) {
        if args.len() != binders.len() { return None; }
        let mut slots = BTreeMap::new();
        for (binder, arg) in binders.iter().zip(args) {
            let (a::Type::Lifetime(name), a::Type::Lifetime(_)) = (binder, arg) else { return None };
            slots.insert(name.clone(), arg.clone());
        }
        return Some(for_type(body, &slots));
    }
    let captures = match body {
        a::Type::Named(key, ts) if key.starts_with("#Opaque") =>
            ts.iter().take_while(|t| matches!(t, a::Type::Lifetime(_))).count(),
        _ => 0,
    };
    let (regions, args) = args.split_at_checked(captures)?;
    if args.len() != binders.len() || regions.iter().any(|t| !matches!(t, a::Type::Lifetime(_))) {
        return None;
    }
    let mut slots = BTreeMap::new();
    let mut origin = None;
    for (binder, arg) in binders.iter().zip(args) {
        if let (a::Type::Lifetime(_), a::Type::Lifetime(region)) = (binder, arg) {
            origin = Some(region.clone());
            continue;
        }
        let a::Type::Named(name, _) = binder else { return None };
        slots.insert(name.clone(), arg.clone());
    }
    let mut result = for_type(body, &slots);
    if captures != 0 {
        let a::Type::Named(_, applied) = &mut result else { return None; };
        applied[..captures].clone_from_slice(regions);
    }
    if let Some(region) = origin {
        let a::Type::Borrow { lifetime, .. } = &mut result else { return None };
        *lifetime = Some(region);
    }
    Some(result)
}
