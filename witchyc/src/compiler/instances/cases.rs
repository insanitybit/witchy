//! Dispatch on concrete types after substitution. A structural case can
//! only inspect nominal constructors. A slot captures the whole argument.
use super::{error, Diagnostic, Function, FunctionId, ParameterFamily, Program, Result, Ty, Types};
use std::collections::{BTreeMap, HashMap, HashSet};

#[cfg(test)]
mod evidence;
#[cfg(test)]
mod multiple;

struct Pattern {
    keys: Vec<Ty>,
    body: FunctionId,
    slots: usize,
}

#[derive(Default)]
pub(super) struct Cases(HashMap<FunctionId, Alternatives>);

#[derive(Default)]
struct Alternatives {
    arity: usize,
    exact: HashMap<Vec<Ty>, FunctionId>,
    patterns: Vec<Pattern>,
    columns: Vec<Column>,
}

#[derive(Default)]
struct Column {
    named: HashMap<String, Vec<usize>>,
    open: Vec<usize>,
}

impl Alternatives {
    /// Different nominal heads cannot intersect or match. Use the narrowest
    /// such test, keeping every slot and every unindexed key in that column.
    /// A slot in the query imposes no restriction on the other patterns.
    fn candidates<'a>(&'a self, types: &Types, keys: &[Ty]) -> impl Iterator<Item = &'a Pattern> {
        let mut scan = self.patterns.len();
        let mut named = &[][..];
        let mut open = &[][..];
        for (column, &key) in self.columns.iter().zip(keys) {
            let Some(name) = types.nominal(key) else { continue };
            let same = column.named.get(name).map_or(&[][..], Vec::as_slice);
            let count = same.len() + column.open.len();
            if count < scan + named.len() + open.len() {
                scan = 0;
                named = same;
                open = &column.open;
                if count == 0 { break; }
            }
        }
        self.patterns.iter().take(scan).chain(named.iter().chain(open).map(|&i| &self.patterns[i]))
    }

    fn insert(&mut self, types: &Types, pattern: Pattern) {
        self.columns.resize_with(self.arity, Column::default);
        for (column, &key) in self.columns.iter_mut().zip(&pattern.keys) {
            let indices = match types.nominal(key) {
                Some(name) => column.named.entry(name.to_owned()).or_default(),
                None => &mut column.open,
            };
            indices.push(self.patterns.len());
        }
        self.patterns.push(pattern);
    }
}

fn intersects(types: &Types, left: Ty, right: Ty) -> bool {
    if left == right || matches!(left, Ty::Param { .. }) || matches!(right, Ty::Param { .. }) { return true; }
    if types.concrete(left) && types.concrete(right) { return false; }
    if types.nominal(left) != types.nominal(right) { return false; }
    let xs = types.impl_arguments(left);
    let ys = types.impl_arguments(right);
    xs.len() == ys.len() && xs.into_iter().zip(ys).all(|(a,b)| intersects(types, a, b))
}

fn capture(types: &Types, term: Ty, actual: Ty, slots: &mut [Option<Ty>]) -> bool {
    if let Ty::Param { index, .. } = term {
        slots[index as usize] = Some(actual);
        return true;
    }
    if types.concrete(term) { return term == actual; }
    if types.nominal(term) != types.nominal(actual) { return false; }
    let left = types.impl_arguments(term);
    let right = types.impl_arguments(actual);
    left.len() == right.len() && left.into_iter().zip(right).all(|(t, a)| capture(types, t, a, slots))
}

struct Captures<'a> {
    case: &'a Function,
    seen: Vec<bool>,
    copied: Vec<Ty>,
}

fn validate(types: &Types, term: Ty, slots: &mut Captures<'_>, unmoved: bool, depth: usize, budget: &mut usize) -> Result<()> {
    if depth > 64 || *budget == 0 { return Err(error("specialization pattern exceeds the type complexity limit")); }
    *budget -= 1;
    if let Ty::Param { index, .. } = term {
        let seen = slots.seen.get_mut(index as usize).ok_or_else(|| error("unknown structural case parameter"))?;
        if *seen { return Err(error("a structural case parameter must occur only once in the key")); }
        if unmoved && !types.immovable_type(term) {
            let name = &slots.case.type_parameters[index as usize].name;
            return Err(Diagnostic::new("W0401", slots.case.span.0..slots.case.span.1,
                format!("a structural case cannot assume that `{name}` moves: admit immovable arguments with `{name}: Any + ?Move`")));
        }
        *seen = true;
        return Ok(());
    }
    if matches!(term, Ty::Borrow { .. }) || types.lends(term) || types.authority_in(term, 0) || types.brand_origin(term).is_some() {
        return Err(error("a specialization key must be a concrete type without loans, brands or authority"));
    }
    if !types.concrete(term) && types.nominal(term).is_none() {
        return Err(error("a structural specialization needs a nominal type constructor"));
    }
    for (i, input) in types.impl_arguments(term).into_iter().enumerate() {
        let mut unmoved = false;
        if let Some(name) = types.nominal(term) {
            if types.data_requires_copy(name, i) { slots.copied.push(input); }
            unmoved = !types.unmoved.is_empty() && types.unmoved.contains(&(name.to_owned(), i));
        }
        validate(types, input, slots, unmoved, depth + 1, budget)?;
    }
    Ok(())
}

/// A pattern slot ranges over every substitution admitted by the
/// fallback. Copying a wrapper entails copying its inline fields and
/// payloads. It says nothing about phantom or indirect type arguments.
fn check_captures(types: &Types, case: &Function, mut pending: Vec<Ty>) -> Result<()> {
    if !case.type_parameters.iter().any(|p| matches!(p.family, ParameterFamily::CopyStorage)) {
        return Ok(());
    }
    let mut copied = HashSet::new();
    while let Some(t) = pending.pop() {
        if types.concrete(t) || !copied.insert(t) { continue; }
        if let Some(record) = types.get(t) { pending.extend(record.components()); }
        if let Some(sum) = types.sum(t) { pending.extend(sum.arms.iter().copied()); }
    }
    for p in &case.type_parameters {
        if matches!(p.family, ParameterFamily::CopyStorage) && !copied.contains(&p.ty) {
            let bound = if types.immovable_type(p.ty) { "Any + ?Move" } else { "Any" };
            return Err(Diagnostic::new("W0401", case.span.0..case.span.1,
                format!("the fallback does not guarantee that `{}` can be copied: write `{}: {bound}` in the structural case", p.name, p.name)));
        }
    }
    Ok(())
}

impl Cases {
    pub(super) fn collect(p: &mut Program, names: &BTreeMap<String, FunctionId>) -> Result<Self> {
        let mut cases = Self::default();
        for case in &p.functions {
            let Some((base, args)) = case.name.split_once("$case$") else { continue };
            let Some(&definition) = names.get(base) else { return Err(error("missing specialization fallback")) };
            let binders = case.type_parameters.iter().map(|p| p.name.clone()).collect::<Vec<_>>();
            let mut slots = Captures { case, seen: vec![false; binders.len()], copied: Vec::new() };
            let fallback = &p.functions[definition.0 as usize];
            let mut keys = Vec::new();
            for key in super::super::methods::case_keys(args)? {
                let ty = p.types.ty_in(&key, case.definition, &binders)?;
                let param = fallback.type_parameters.get(keys.len()).ok_or_else(|| error("missing fallback parameter"))?;
                let unmoved = p.types.immovable_type(param.ty);
                validate(&p.types, ty, &mut slots, unmoved, 0, &mut 4096)?;
                // A ?Move slot may also hold an immovable wrapper whose
                // fields need not be copyable. A bare slot passes its
                // complete family (copy when movable) through unchanged.
                if matches!(param.family, ParameterFamily::CopyStorage)
                    && (!unmoved || !p.types.immovable_type(ty) || matches!(ty, Ty::Param { .. })) {
                    slots.copied.push(ty);
                }
                keys.push(ty);
            }
            let group = cases.0.entry(definition).or_default();
            group.arity = keys.len();
            if binders.is_empty() {
                if group.exact.insert(keys, case.definition).is_some() {
                    return Err(error("duplicate specialization for these type arguments"));
                }
                continue;
            }
            if slots.seen.contains(&false) || keys.iter().all(|ty| matches!(ty, Ty::Param { .. })) {
                return Err(error("a structural case must determine all its parameters from a constructor pattern"));
            }
            check_captures(&p.types, case, slots.copied)?;
            if group.candidates(&p.types, &keys).any(|other|
                keys.iter().zip(&other.keys).all(|(&a,&b)| intersects(&p.types, a, b))) {
                return Err(Diagnostic::new("W0401", case.span.0..case.span.1,
                    format!("overlapping structural specializations for `{base}`")));
            }
            group.insert(&p.types, Pattern { keys, body: case.definition, slots: binders.len() });
        }
        Ok(cases)
    }

    pub(super) fn select(&self, types: &Types, definition: FunctionId, args: &[Ty]) -> Option<(FunctionId, Vec<Ty>)> {
        let group = self.0.get(&definition)?;
        let args = args.get(..group.arity)?;
        if let Some(&body) = group.exact.get(args) {
            return Some((body, Vec::new()));
        }
        for pattern in group.candidates(types, args) {
            let mut slots = vec![None; pattern.slots];
            if args.len() == pattern.keys.len() && pattern.keys.iter().zip(args).all(|(&pat, &ty)|
                capture(types, pat, ty, &mut slots)) {
                return Some((pattern.body, slots.into_iter().collect::<Option<Vec<_>>>()?));
            }
        }
        None
    }
}
