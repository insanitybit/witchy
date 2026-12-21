//! One projection slot per requested application in a declaration. The
//! receiver and trait inputs select an impl. The remaining inputs
//! instantiate that impl's universally checked equation.
use super::*;
use a::FamilyKind;
use std::ops::Range;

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
        ([_], [a::Type::Lifetime(step), rest @ ..]) => {
            if !matches!(value, a::Type::Borrow { lifetime: Some(origin), mutable:false, inner }
                if origin == step && !inner.names_lifetime()) {
                return Err(refuse(at, "a lending family must return a shared reference tied to its own lifetime"));
            }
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
            _ => return Err(refuse(at, "invalid family kind")),
        };
        if *any != kind {
            return Err(refuse(at, "impl family parameter kinds must match the trait"));
        }
        names.push((name.clone(), *any));
    }
    Ok((names, value))
}

pub(super) struct Applications<'a> {
    pub data: &'a [a::DataBounds],
    pub traits: &'a BTreeMap<String, Trait>,
    pub generics: &'a mut Vec<String>,
    pub any: &'a mut Vec<bool>,
    pub bounds: &'a mut Vec<Vec<String>>,
    pub projections: &'a mut Vec<a::Projection>,
    pub at: &'a Range<usize>,
}

impl Applications<'_> {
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
                        if projection.arguments.len() <= decl.generics.len() && projection.lengths.is_empty() {
                            continue;
                        }
                        let Some(a::Type::Named(root, inner)) =
                            map.get(&data.parameters[projection.parameter as usize])
                        else {
                            continue;
                        };
                        if !inner.is_empty() || !self.generics.contains(root) {
                            continue;
                        }
                        let item = decl
                            .outputs
                            .iter()
                            .find(|o| o.name == projection.name)
                            .ok_or_else(|| refuse(self.at, "unknown family"))?;
                        let mut types = projection.arguments[decl.generics.len()..].iter();
                        let mut lengths = projection.lengths.iter();
                        let mut inputs = Vec::new();
                        for (_, kind) in &item.parameters {
                            inputs.push(match kind {
                                FamilyKind::Length => a::Type::Named(
                                    format!(
                                        "#length#{}",
                                        lengths.next().ok_or_else(|| refuse(self.at, "missing length"))?
                                    ),
                                    vec![],
                                ),
                                _ => {
                                    for_type(types.next().ok_or_else(|| refuse(self.at, "missing family input"))?, &map)
                                }
                            });
                        }
                        // The declaration retains each field's lifetime.
                        // Here we only need its type and length substitution.
                        self.application(&mut a::Type::Named(format!("{root}.{}", projection.name), inputs), true)?;
                    }
                }
                self.application(ty, false)?;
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

    fn application(&mut self, ty: &mut a::Type, layout_only: bool) -> Result<(), Diagnostic> {
        let a::Type::Named(path, args) = ty else { return Ok(()) };
        let Some((root, name)) = path.rsplit_once('.') else { return Ok(()) };
        let Some(i) = self.generics.iter().position(|n| n == root) else { return Ok(()) };
        let mut found = None;
        for bound in &self.bounds[i] {
            let Some(decl) = self.traits.get(bound_name(bound)) else { continue };
            let Some(item) = decl.outputs.iter().find(|o| o.name == name && !o.parameters.is_empty()) else { continue };
            if found.replace((bound, decl, item)).is_some() {
                return Err(refused(self.at, format!("ambiguous associated family `{path}`")));
            }
        }
        let Some((bound, decl, item)) = found else { return Ok(()) };
        let region_count = if layout_only { 0 } else { item.lifetimes.len() };
        let (regions, args) = args.split_at_checked(region_count)
            .filter(|(ls,_)| ls.iter().all(|l| matches!(l, a::Type::Lifetime(_))))
            .ok_or_else(|| refuse(self.at, "missing lifetime argument for lending family"))?;
        if args.len() != item.parameters.len() || args.iter().any(|t| matches!(t, a::Type::Lifetime(_))) {
            return Err(refused(self.at, format!("`{path}` needs {} arguments", item.parameters.len())));
        }
        let (head, mut inputs, _) = crate::parser::parse_bound(bound)?;
        let mut required = item.bounds.clone();
        if !item.lifetimes.is_empty() { required.push(crate::compiler::check::LENT.to_string()); }
        if required.iter().any(|b| b.contains('<')) {
            let mut map = BTreeMap::from([("Self".to_string(), a::Type::Named(root.to_string(), vec![]))]);
            map.extend(decl.generics.iter().cloned().zip(inputs.iter().cloned()));
            map.extend(item.parameters.iter().map(|(n, _)| n.clone()).zip(args.iter().cloned()));
            instantiate_bounds(&mut required, &map)?;
        }
        let mut lengths = Vec::new();
        for (arg, (_, kind)) in args.iter().zip(&item.parameters) {
            let length = match arg {
                a::Type::Named(n, _) => n.strip_prefix("#length#").and_then(|s| s.parse::<u64>().ok()),
                _ => None,
            };
            match (kind, length) {
                (FamilyKind::Length, Some(n)) => lengths.push(n),
                (FamilyKind::Length, None) => {
                    return Err(refused(self.at, format!("`{path}` requires a U64 length here")));
                }
                (_, Some(_)) => return Err(refused(self.at, format!("`{path}` requires a type here"))),
                (_, None) => {
                    if matches!(arg, a::Type::Borrow { .. }) || arg.names_lifetime() {
                        return Err(refuse(self.at, "a borrowed family argument needs a lifetime origin"));
                    }
                    if *kind == FamilyKind::Copy && let a::Type::Named(n, _) = arg
                        && self.generics.iter().position(|p| n == p).is_some_and(|slot| self.any[slot]) {
                        return Err(refused(self.at, format!("`{path}` requires a copied element type")));
                    }
                    inputs.push(arg.clone());
                }
            }
        }
        if let Some(prior) = self.projections.iter().find(|p| {
            p.parameter == i as u32
                && p.trait_name == head
                && p.name == name
                && p.arguments == inputs
                && p.lengths == lengths
        }) {
            let mut result = prior.ty.clone();
            if let a::Type::Named(_, args) = &mut result { args.extend_from_slice(regions); }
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
            lengths,
            parameter: i as u32,
            trait_name: head,
            arguments: inputs,
            name: name.to_string(),
            ty: result.clone(),
        });
        let mut applied = result;
        if let a::Type::Named(_, args) = &mut applied { args.extend_from_slice(regions); }
        *ty = applied;
        Ok(())
    }
}

/// The two storage equations have a structural kind check, independent
/// of any particular layout. Check the trait even when every impl
/// overrides the default. Lengths live in a separate namespace.
pub(super) fn storage_default(item: &a::AssociatedType, value: &a::Type) -> Result<(), Diagnostic> {
    if !item.bounds.is_empty() {
        return Err(refuse(&item.span, "a length-dependent guarantee needs a symbolic trait witness"));
    }
    let array = match value {
        a::Type::Named(n, args) if n == "Box" && args.len() == 1 => {
            if !item.any {
                return Err(refuse(&item.span, "a boxed family requires an Any output"));
            }
            &args[0]
        }
        _ => value,
    };
    if let a::Type::Named(marker, args) = array
        && let Some(length) = marker.strip_prefix("#counted#")
        && let [a::Type::Named(element, inner)] = args.as_slice()
        && inner.is_empty()
        && item.parameters.iter().any(|(n,k)| n == length && *k == FamilyKind::Length)
        && item.parameters.iter().any(|(n,k)| n == element && *k == FamilyKind::Copy)
    {
        return Ok(());
    }
    Err(refuse(&item.span, "a storage default needs an array of a copied parameter and a family length"))
}

/// Apply a selected equation when comparing an implementation with
/// its method signature. The caller's generic names must already be
/// substituted in the arguments. Never bind an impl parameter here.
pub(super) fn instantiate(parts: &[a::Type], args: &[a::Type]) -> Option<a::Type> {
    let (body, binders) = parts.split_first()?;
    if args.len() != binders.len() { return None; }
    let mut slots = BTreeMap::new();
    let mut origin = None;
    for (binder, arg) in binders.iter().zip(args) {
        if let (a::Type::Lifetime(_), a::Type::Lifetime(region)) = (binder, arg) {
            origin = Some(region.clone());
            continue;
        }
        let a::Type::Named(name, flags) = binder else { return None };
        if matches!(flags.as_slice(), [a::Type::Named(kind, _)] if kind == "U64") {
            let a::Type::Named(n, _) = arg else { return None };
            n.strip_prefix("#length#")?.parse::<u64>().ok()?;
            slots.insert(format!("#counted#{name}"), arg.clone());
        } else {
            slots.insert(name.clone(), arg.clone());
        }
    }
    let mut result = for_type(body, &slots);
    if let Some(region) = origin {
        let a::Type::Borrow { lifetime, .. } = &mut result else { return None };
        *lifetime = Some(region);
    }
    Some(result)
}
