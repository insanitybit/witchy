//! Dispatch on concrete types after substitution. A structural case can
//! only inspect nominal constructors. A slot captures the whole argument.
use super::{error, Diagnostic, FunctionId, Program, Result, Ty, Types};
use std::collections::{BTreeMap, HashMap};

struct Pattern {
    keys: Vec<Ty>,
    body: FunctionId,
    slots: usize,
}

#[derive(Default)]
pub(super) struct Cases {
    arities: HashMap<FunctionId, usize>,
    exact: HashMap<(FunctionId, Vec<Ty>), FunctionId>,
    patterns: HashMap<FunctionId, Vec<Pattern>>,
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

fn validate(types: &Types, term: Ty, seen: &mut [bool], depth: usize, budget: &mut usize) -> Result<()> {
    if depth > 64 || *budget == 0 { return Err(error("specialization pattern exceeds the type complexity limit")); }
    *budget -= 1;
    if let Ty::Param { index, .. } = term {
        if seen[index as usize] { return Err(error("a structural case parameter must occur only once in the key")); }
        seen[index as usize] = true;
        return Ok(());
    }
    if matches!(term, Ty::Borrow { .. }) || types.lends(term) || types.authority_in(term, 0) || types.brand_origin(term).is_some() {
        return Err(error("a specialization key must be a concrete type without loans, brands or authority"));
    }
    if !types.concrete(term) && types.nominal(term).is_none() {
        return Err(error("a structural specialization needs a nominal type constructor"));
    }
    for input in types.impl_arguments(term) { validate(types, input, seen, depth + 1, budget)?; }
    Ok(())
}

impl Cases {
    pub(super) fn collect(p: &mut Program, names: &BTreeMap<String, FunctionId>) -> Result<Self> {
        let mut cases = Self::default();
        for case in &p.functions {
            let Some((base, args)) = case.name.split_once("$case$") else { continue };
            let Some(&definition) = names.get(base) else { return Err(error("missing specialization fallback")) };
            let binders = case.type_parameters.iter().map(|p| p.name.clone()).collect::<Vec<_>>();
            let mut seen = vec![false; binders.len()];
            let mut keys = Vec::new();
            for key in super::super::methods::case_keys(args)? {
                let ty = p.types.ty_in(&key, case.definition, &binders)?;
                validate(&p.types, ty, &mut seen, 0, &mut 4096)?;
                keys.push(ty);
            }
            cases.arities.insert(definition, keys.len());
            if binders.is_empty() {
                if cases.exact.insert((definition, keys), case.definition).is_some() {
                    return Err(error("duplicate specialization for these type arguments"));
                }
                continue;
            }
            if seen.contains(&false) || keys.iter().all(|ty| matches!(ty, Ty::Param { .. })) {
                return Err(error("a structural case must determine all its parameters from a constructor pattern"));
            }
            let patterns = cases.patterns.entry(definition).or_default();
            if patterns.iter().any(|other| keys.iter().zip(&other.keys).all(|(&a,&b)| intersects(&p.types, a, b))) {
                return Err(Diagnostic::new("W0401", case.span.0..case.span.1,
                    format!("overlapping structural specializations for `{base}`")));

            }
            patterns.push(Pattern { keys, body: case.definition, slots: binders.len() });
        }
        Ok(cases)
    }

    pub(super) fn select(&self, types: &Types, definition: FunctionId, args: &[Ty]) -> Option<(FunctionId, Vec<Ty>)> {
        let args = args.get(..*self.arities.get(&definition)?)?;
        if !self.exact.is_empty() && let Some(&body) = self.exact.get(&(definition, args.to_vec())) {
            return Some((body, Vec::new()));
        }
        for pattern in self.patterns.get(&definition)? {
            let mut slots = vec![None; pattern.slots];
            if args.len() == pattern.keys.len() && pattern.keys.iter().zip(args).all(|(&pat, &ty)|
                capture(types, pat, ty, &mut slots)) {
                return Some((pattern.body, slots.into_iter().collect::<Option<Vec<_>>>()?));
            }
        }
        None
    }
}
