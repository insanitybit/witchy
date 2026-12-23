//! A generic lending result can be a unique reference. Check its
//! element origins in order, before the layout erases the distinction.
use super::{a::{Function, Type}, Body, Shape, FamilyMismatch, Named, Result, Shapes, ELIDED, refuse};

use crate::ast::{Program, Projection, ProjectionRoot};
use std::collections::BTreeMap;

pub(super) fn trait_inputs(p: &Projection, bounds: &[Vec<String>]) -> usize {
    let ProjectionRoot::Slot(slot) = p.receiver else { return 0 };
    bounds[slot as usize].iter().find_map(|bound| {
        if crate::compiler::methods::bound_name(bound) != p.trait_name { return None; }
        let (_, args, _) = crate::parser::parse_bound(bound).ok()?;
        Some(args.len())
    }).unwrap_or(0)
}

/// In a record field, lifetime arguments are supplied by that occurrence
/// of the projection. A type parameter may introduce further lifetimes
/// on substitution. Remember their positions in the original argument
/// list, even when two fields share a layout slot.
pub(super) type Applications = BTreeMap<String, Shape>;
type Slots = BTreeMap<String, Vec<Option<usize>>>;

// A slot in this copy of a data declaration belongs to that declaration.
// Expansion into a signature must not capture a same-named function slot.
// Preserve the root for variance and distinguish each original path.
pub(super) const IN_DATA: &str = "#familyL#data";

pub(super) fn applications(program: &Program, shapes: &BTreeMap<String, Shape>) -> Result<Applications> {
    fn pattern(t: &Type, params: &[String], out: &mut Vec<Option<usize>>) {
        match t {
            Type::Named(name, args) => {
                if args.is_empty() && let Some(i) = params.iter().position(|p| p == name) { out.push(Some(i)); }
                for t in args { pattern(t, params, out); }
            }
            Type::Borrow { lifetime, inner, .. } => {
                if let Some(l) = lifetime { out.extend(l.split('+').map(|_| None)); }
                pattern(inner, params, out);
            }
            Type::Lifetime(_) => out.push(None),
            Type::Slice(t) | Type::Array { element: t, .. } => pattern(t, params, out),
            Type::Record(fields) => for (_, t) in fields { pattern(t, params, out); },
            Type::Union(variants) => for t in variants.iter().filter_map(|(_, t)| t.as_ref()) { pattern(t, params, out); },
            Type::Unit => {}
        }
    }
    // Insert the formal type arguments before applying the containing
    // type. Ordinary substitution then carries them through intermediate
    // constructors (for example Option<S.Item<'a, T>>) without confusing
    // a similarly named slot in another declaration.
    fn expand(t: &mut Type, slots: &Slots, params: &[String]) -> bool {
        match t {
            Type::Named(name, args) => {
                let Some(parts) = slots.get(name) else {
                    return args.iter_mut().all(|t| expand(t, slots, params));
                };
                if args.is_empty() { return false; }
                name.push_str(IN_DATA);
                let mut inside = args.split_off(1).into_iter();
                for part in parts {
                    if let Some(i) = part {
                        args.push(Type::Named(params[*i].clone(), vec![]));
                    } else if let Some(l) = inside.next() {
                        args.push(l);
                    } else { return false; }
                }
                inside.next().is_none()
            }
            Type::Borrow { inner, .. } | Type::Slice(inner) | Type::Array { element: inner, .. } =>
                expand(inner, slots, params),
            Type::Record(fields) => fields.iter_mut().all(|(_, t)| expand(t, slots, params)),
            Type::Union(variants) => variants.iter_mut().filter_map(|(_, t)| t.as_mut())
                .all(|t| expand(t, slots, params)),
            Type::Unit | Type::Lifetime(_) => true,
        }
    }
    let mut all = Applications::new();
    for d in &program.data_bounds {
        let mut slots = Slots::new();
        for p in &d.projections {
            let Type::Named(slot, _) = &p.ty else { continue };
            if !slot.contains("#familyL") || p.name.starts_with("#return#") { continue; }
            let mut parts = Vec::new();
            for arg in p.arguments.iter().skip(trait_inputs(p, &d.bounds)) {
                pattern(arg, &d.parameters[..d.arity], &mut parts);
            }
            slots.insert(slot.clone(), parts);
        }
        if slots.is_empty() { continue; }
        let Some(mut shape) = shapes.get(&d.name).cloned() else { continue };
        let check = |t: &mut Type| expand(t, &slots, &d.parameters);
        let valid = match &mut shape.body {
            Body::Fields(fields) => fields.iter_mut().map(|(_, t)| t).all(check),
            Body::Variants(variants) => variants.iter_mut().filter_map(|(_, t)| t.as_mut()).all(check),
            Body::Alias(t) => check(t),
        };
        if !valid { return Err(refuse(&d.span, "missing argument for lending family origins".into())); }
        all.insert(d.name.clone(), shape);
    }
    Ok(all)
}

type Positions = Vec<(Option<usize>, Vec<String>)>;

struct Origins<'a> {
    shapes: &'a Shapes,
    function: &'a Function,
    budget: usize,
    visited: Vec<(Option<usize>, Type)>,
}

impl Origins<'_> {
    fn collect(&mut self, t: &Type, field: Option<usize>, positions: &mut Positions, depth: usize) -> Result<()> {
        if self.budget == 0 || depth > 32 {
            return Err(refuse(&self.function.span, "lending family origins exceed the type complexity limit".into()));
        }
        self.budget -= 1;
        match t {
            Type::Named(name, args) if name.contains("#familyL") => {
                if !args.is_empty() {
                    let mut origins = Vec::new();
                    t.lifetimes_written(&mut origins);
                    positions.push((field, origins));
                }
            }
            Type::Named(name, args) if !args.is_empty() => {
                if self.visited.iter().any(|(k, seen)| *k == field && seen == t) { return Ok(()); }
                self.visited.push((field, t.clone()));
                if let Some(shape) = self.shapes.lending.get(name).or_else(|| self.shapes.types.get(name)) {
                    let (body, _) = Shapes::apply_shape(shape, args, &mut || ELIDED.to_owned());
                    match body {
                        Body::Fields(fields) => for (k, (_, t)) in fields.iter().enumerate() {
                            let place = if depth == 0 { Some(k) } else { field };
                            self.collect(t, place, positions, depth + 1)?;
                        },
                        Body::Variants(variants) => for (_, t) in variants {
                            if let Some(t) = t { self.collect(&t, field, positions, depth + 1)?; }
                        },
                        Body::Alias(t) => self.collect(&t, field, positions, depth + 1)?,
                    }
                } else {
                    for arg in args { self.collect(arg, field, positions, depth + 1)?; }
                }
            }
            Type::Borrow { inner, .. } | Type::Slice(inner) | Type::Array { element: inner, .. } =>
                self.collect(inner, field, positions, depth + 1)?,
            Type::Record(fields) => for (_, t) in fields { self.collect(t, field, positions, depth + 1)?; },
            Type::Union(variants) => for (_, t) in variants {
                if let Some(t) = t { self.collect(t, field, positions, depth + 1)?; }
            },
            Type::Unit | Type::Lifetime(_) | Type::Named(..) => {}
        }
        Ok(())
    }

    fn positions(&mut self, t: &Type) -> Result<Positions> {
        let mut positions = Vec::new();
        self.visited.clear();
        self.collect(t, None, &mut positions, 0)?;
        Ok(positions)
    }
}

pub(super) fn compare(
    f: &Function, shapes: &Shapes, inputs: &[Named], elided: &[String],
    reaches: &dyn Fn(&String, &String) -> bool,
) -> Result<Vec<Vec<FamilyMismatch>>> {
    if (shapes.lending.is_empty() || !f.result.names_lifetime()) && !f.projections.iter().any(|p| !p.name.starts_with("#return#")
        && matches!(&p.ty, Type::Named(n, _) if n.contains("#familyL"))) {
        return Ok(Vec::new());
    }
    let mut origins = Origins { shapes, function: f, budget: 4096, visited: Vec::new() };
    let required = origins.positions(&f.result)?;
    if required.is_empty() { return Ok(Vec::new()); }
    let differ = |want: &[String], have: &[String]| {
        if want.len() != have.len() {
            let show = |ls: &[String]| if ls.is_empty() { "no declared origin".to_owned() } else { ls.join(", ") };
            return Some((show(want), show(have)));
        }
        want.iter().zip(have).enumerate().find_map(|(i, (w, h))| {
            let w = if (w == "'_" || w == ELIDED) && elided.len() == 1 { &elided[0] } else { w };
            let known = |l: &String| l != "'_" && l != ELIDED;
            let fits = known(w) && known(h) && (w == h || if i == 0 { h == "'static" || reaches(h, w) }
                else { reaches(h, w) && reaches(w, h) });
            (!fits).then(|| (w.clone(), h.clone()))
        })
    };
    let mut failures = Vec::new();
    for ((_, t), named) in f.parameters.iter().zip(inputs) {
        let mut supplied = origins.positions(t)?;
        if supplied.is_empty() {
            supplied.push((None, named.lifetimes.iter().map(|(l, _)| l.clone()).collect()));
        }
        // The ordinary loan check determines which parameters
        // contribute to a result, or to one of its fields, at a return.
        let mut checks = Vec::new();
        for (field, want) in &required {
            if let Some((wanted, have)) = supplied.iter().find_map(|(_, have)| differ(want, have)) {
                let mut fields = BTreeMap::new();
                if supplied.len() > 1 {
                    for (input, actual) in &supplied {
                        if let Some(k) = input {
                            *fields.entry(*k).or_insert(true) &= differ(want, actual).is_none();
                        }
                    }
                }
                let compatible = fields.into_iter().filter_map(|(k, ok)| ok.then_some(k)).collect();
                checks.push(FamilyMismatch { field: *field, compatible, want: wanted, have });
            }
        }
        failures.push(checks);
    }
    if failures.iter().all(Vec::is_empty) { failures.clear(); }
    Ok(failures)
}
