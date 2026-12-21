//! Scalar arguments have no value layout. Intern them separately from
//! records and brands. Only a closed, kinded value can reach an instance.
//! A term is scoped by the definition of each parameter, not its spelling.
use super::{FunctionId, Result, Ty, Types, error};
use std::collections::BTreeMap;

type Slot = (FunctionId, u32);

// A slot of an opaque output is rigid during checking. Its identity
// includes the receiver and every input of the applied trait. It has
// no source binder, even if its hidden definition uses one.
pub(super) const SEALED: FunctionId = FunctionId(u32::MAX - 2);

#[derive(Clone, Debug, PartialEq, witchy_library_image::Image)]
struct Sealed {
    receiver: Ty,
    head: usize,
    item: String,
    lo: u64,
    hi: u64,
    actual: Ty,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, witchy_library_image::Image)]
pub(in crate::compiler) enum Constant {
    Number(u64),
    Flag(bool),
    SealedFlag(u32),
    // The bounds apply in this call's static arm. They are evidence,
    // not part of the concrete key after substitution.
    Linear {
        base: i128,
        weights: BTreeMap<Slot, i128>,
        lo: u64,
        hi: u64,
    },
}

#[derive(Clone, Default, Debug, PartialEq, witchy_library_image::Image)]
pub(super) struct Constants {
    values: Vec<Constant>,
    by_value: BTreeMap<Constant, u32>,
    sealed: Vec<Sealed>,
    reveal: bool,
}

impl Constant {
    pub(in crate::compiler) fn kind(&self) -> &'static str {
        if matches!(self, Self::Flag(_) | Self::SealedFlag(_)) { "Bool" } else { "U64" }
    }

    pub(in crate::compiler) fn range(&self) -> (u64, u64) {
        match self {
            Self::Number(n) => (*n, *n),
            Self::Flag(b) => (u64::from(*b), u64::from(*b)),
            Self::SealedFlag(_) => (0, 1),
            Self::Linear { lo, hi, .. } => (*lo, *hi),
        }
    }

    pub(in crate::compiler) fn closed(&self) -> bool { matches!(self, Self::Number(_) | Self::Flag(_)) }

    pub(in crate::compiler) fn scoped(&self, owner: FunctionId, count: usize) -> bool {
        match self {
            Self::SealedFlag(_) => false,
            Self::Linear { weights, .. } => weights.keys().all(|&(f, i)| f == owner && (i as usize) < count),
            _ => true,
        }
    }

    pub(super) fn display(&self, types: &Types, scope: FunctionId, names: &[String]) -> String {
        let (base, weights) = match self {
            Self::Number(n) => return n.to_string(),
            Self::Flag(b) => return b.to_string(),
            Self::SealedFlag(_) => return "opaque flag".into(),
            Self::Linear { base, weights, .. } => (*base, weights),
        };
        let mut out = String::new();
        for (&(owner, slot), &k) in weights {
            let param = if owner == scope { names.get(slot as usize) } else { None };
            if k < 0 { out.push_str(if out.is_empty() { "-" } else { " - " }); }
            else if !out.is_empty() { out.push_str(" + "); }
            if k.unsigned_abs() != 1 { out.push_str(&format!("{} * ", k.unsigned_abs())); }
            if owner == SEALED && let Some((receiver, _, item)) = types.sealed_output(slot)
                && let Some((producer, _, _)) = types.opaque_return_parts(receiver)
                && let Some(source) = types.opaque_names.get(&producer.0) {
                out.push_str(source);
                out.push('.');
                out.push_str(item);
                continue;
            }
            let slot = param.map_or("?", String::as_str);
            if let Some((root, name)) = slot.split_once(".#extent#") {
                out.push_str(root);
                out.push('.');
                out.push_str(name.split('#').next().unwrap_or(name));
            } else {
                out.push_str(slot);
            }
        }
        if out.is_empty() { return base.to_string(); }
        if base != 0 {
            out.push_str(if base > 0 { " + " } else { " - " });
            out.push_str(&base.unsigned_abs().to_string());
        }
        out
    }

    pub(in crate::compiler) fn name(&self) -> String {
        match self {
            Self::Number(n) => format!("Witchy#U64#{n}"),
            Self::SealedFlag(i) => format!("Witchy#OpaqueBool#{i}"),
            Self::Flag(b) => format!("Witchy#Bool#{}", if *b { "T" } else { "F" }),
            Self::Linear { base, weights, lo, hi } => {
                use std::fmt::Write;
                let mut key = format!("Witchy#Linear#{lo}#{hi}#{base:x}");
                for ((owner, index), factor) in weights {
                    let _ = write!(key, "#{}#{index}#{factor:x}", owner.0);
                }
                key
            }
        }
    }

    // Lower only a closed scalar term. Trait signature matching has
    // no access to caller bounds or to the program's nominal layouts.
    pub(in crate::compiler) fn length(term: &crate::ast::Type) -> Option<u64> {
        let crate::ast::Type::Named(head, args) = term else { return None };
        if !head.starts_with("Witchy#") || args.iter().any(|t|
            !matches!(t, crate::ast::Type::Named(name, _) if name.starts_with("Witchy#"))) { return None; }
        let mut types = Types::default();
        let id = types.ty(term).ok()?;
        let Self::Number(n) = types.constant(id)? else { return None };
        Some(*n)
    }

    // The parser has checked all intermediates. Read the normalized
    // form once into scoped slots. Internal names cannot occur in source.
    pub(in crate::compiler) fn read(head: &str, inputs: usize, owner: FunctionId) -> Result<Self> {
        let bad = || error("invalid scalar argument or unbound size parameter");
        if inputs == 0 {
            if let Some(n) = head.strip_prefix("U64#") {
                return n.parse().map(Self::Number).map_err(|_| bad());
            }
            if head == "Bool#T" { return Ok(Self::Flag(true)); }
            if head == "Bool#F" { return Ok(Self::Flag(false)); }
        }
        let mut terms = head.strip_prefix("Linear#").ok_or_else(bad)?.split('#');
        let lo = terms.next().ok_or_else(bad)?.parse().map_err(|_| bad())?;
        let hi = terms.next().ok_or_else(bad)?.parse().map_err(|_| bad())?;
        let int = |s: &str| u128::from_str_radix(s, 16).map(|n| n as i128).map_err(|_| bad());
        let base = int(terms.next().ok_or_else(bad)?)?;
        if lo > hi || inputs == 0 || inputs > 64 { return Err(bad()); }
        let mut weights = BTreeMap::new();
        for i in 0..inputs {
            let k = int(terms.next().ok_or_else(bad)?)?;
            if k == 0 { return Err(bad()); }
            weights.insert((owner, i as u32), k);
        }
        if terms.next().is_some() { return Err(bad()); }
        Ok(Self::Linear { base, weights, lo, hi })
    }
}

impl Types {
    pub(in crate::compiler) fn has_constants(&self) -> bool { self.constants.is_some() }

    pub(in crate::compiler) fn constant(&self, ty: Ty) -> Option<&Constant> {
        let Ty::Const(id) = ty else { return None };
        self.constants.as_ref()?.values.get(id as usize)
    }

    pub(in crate::compiler) fn intern_constant(&mut self, c: Constant) -> Result<Ty> {
        let table = self.constants.get_or_insert_with(Default::default);
        if let Some(&id) = table.by_value.get(&c) { return Ok(Ty::Const(id)); }
        let id = u32::try_from(table.values.len()).map_err(|_| error("too many scalar arguments"))?;
        table.by_value.insert(c.clone(), id);
        table.values.push(c);
        Ok(Ty::Const(id))
    }

    /// Discard branch-local range evidence from nominal keys. An
    /// identity map denotes its original binder, including when the
    /// caller wrote it as a sum with zero.
    pub(super) fn nominal_arguments(&mut self, args: &[Ty]) -> Result<Option<Vec<Ty>>> {
        if !self.has_constants() { return Ok(None); }
        let mut normalized = None;
        for (i, &t) in args.iter().enumerate() {
            let Some(Constant::Linear { base, weights, lo, hi }) = self.constant(t) else { continue };
            let key = if *base == 0 && weights.len() == 1
                && let Some((&(owner, index), &1)) = weights.first_key_value() {
                if owner == SEALED { continue; }
                Ty::Param { owner, index }
            } else if *lo != 0 || *hi != u64::MAX {
                self.intern_constant(Constant::Linear {
                    base: *base, weights: weights.clone(), lo: 0, hi: u64::MAX,
                })?
            } else { continue };
            normalized.get_or_insert_with(|| args.to_vec())[i] = key;
        }
        Ok(normalized)
    }

    pub(in crate::compiler) fn sealed_scalar(&mut self, receiver: Ty, bound: super::OpaqueBound,
        item: &str, flag: bool, actual: Ty) -> Result<Ty> {
        let (lo, hi) = bound.range(item);
        if lo == hi {
            return self.intern_constant(if flag { Constant::Flag(lo != 0) } else { Constant::Number(lo) });
        }
        let table = self.constants.get_or_insert_with(Default::default);
        if table.reveal { return Ok(actual); }
        let index = match table.sealed.iter().position(|s| s.receiver == receiver && s.head == bound.index
            && s.item == item) {
            Some(i) => i,
            None => {
                table.sealed.push(Sealed { receiver, head: bound.index, item: item.to_owned(), lo, hi, actual });
                table.sealed.len() - 1
            }
        };
        let i = u32::try_from(index).map_err(|_| error("too many opaque constants"))?;
        self.intern_constant(if flag { Constant::SealedFlag(i) } else {
            Constant::Linear { base: 0, weights: BTreeMap::from([((SEALED, i), 1)]), lo, hi }
        })
    }

    pub(in crate::compiler) fn reveal_constants(&mut self) {
        if let Some(table) = &mut self.constants && !table.sealed.is_empty() { table.reveal = true; }
    }

    pub(super) fn sealed_output(&self, index: u32) -> Option<(Ty, usize, &str)> {
        let s = self.constants.as_ref()?.sealed.get(index as usize)?;
        Some((s.receiver, s.head, &s.item))
    }

    pub(super) fn sealed_range(&self, index: u32) -> Option<(u64, u64)> {
        let s = self.constants.as_ref()?.sealed.get(index as usize)?;
        Some((s.lo, s.hi))
    }

    pub(super) fn sub_constant(&mut self, mut ty: Ty, owner: FunctionId, args: &[Ty]) -> Result<Ty> {
        if self.constants.as_ref().is_some_and(|t| t.reveal) {
            // A second opaque producer can return the first one's result.
            // Each saved representation predates the slot that hides it.
            loop {
                let actual = |i: usize| self.constants.as_ref()?.sealed.get(i).map(|s| s.actual);
                match self.constant(ty) {
                    Some(Constant::SealedFlag(i)) => ty = actual(*i as usize).ok_or_else(|| error("invalid opaque flag"))?,
                    Some(Constant::Linear { weights, .. }) if weights.keys().any(|(f, _)| *f == SEALED) => {
                        let next = self.compose(ty, SEALED, &actual)?.ok_or_else(|| error("invalid opaque length"))?;
                        ty = self.intern_constant(next)?;
                    }
                    _ => break,
                }
            }
            if let Ty::Param { .. } = ty { return self.substitute(ty, owner, args); }
        }
        let Some(next) = self.compose(ty, owner, &|i| args.get(i).copied())? else { return Ok(ty) };
        self.intern_constant(next)
    }

    // Compare an already determined argument without reconstructing its
    // enclosing type. This does not solve for a missing coefficient.
    pub(super) fn applied_form(&self, term: Ty, owner: FunctionId, args: &[Option<Ty>]) -> Result<Option<Constant>> {
        self.compose(term, owner, &|i| args.get(i).map(|t|
            t.unwrap_or(Ty::Param { owner, index: i as u32 })))
    }

    pub(super) fn matches_term(&self, term: Ty, owner: FunctionId, args: &[Option<Ty>], actual: Ty) -> Result<bool> {
        let Some(next) = self.applied_form(term, owner, args)? else { return Ok(term == actual); };
        Ok(match (&next, self.constant(actual)) {
            (Constant::Linear { base, weights, .. }, Some(Constant::Linear { base: b, weights: w, .. })) =>
                base == b && weights == w,
            (Constant::Linear { base: 0, weights, .. }, None) if weights.len() == 1 =>
                matches!(actual, Ty::Param { owner, index } if weights.get(&(owner, index)) == Some(&1)),
            _ => Some(&next) == self.constant(actual),
        })
    }

    fn compose(&self, ty: Ty, owner: FunctionId, arg: &dyn Fn(usize) -> Option<Ty>) -> Result<Option<Constant>> {
        let Some(Constant::Linear { base, weights, lo, hi }) = self.constant(ty) else { return Ok(None) };
        let invalid = || error("invalid or overflowing scalar substitution");
        let mut value = *base;
        let mut terms = BTreeMap::<Slot, i128>::new();
        let mut add = |slot, k| -> Result<()> {
            let v = terms.entry(slot).or_default();
            *v = v.checked_add(k).ok_or_else(invalid)?;
            Ok(())
        };
        for (&(f, i), &k) in weights {
            if f != owner { add((f, i), k)?; continue; }
            let t = arg(i as usize).ok_or_else(invalid)?;
            if let Ty::Param { owner, index } = t {
                add((owner, index), k)?;
                continue;
            }
            let b = match self.constant(t) {
                Some(Constant::Number(n)) => i128::from(*n),
                Some(Constant::Linear { base, weights, .. }) => {
                    for (&slot, &factor) in weights {
                        add(slot, k.checked_mul(factor).ok_or_else(invalid)?)?;
                    }
                    *base
                }
                _ => return Err(invalid()),
            };
            value = value.checked_add(k.checked_mul(b).ok_or_else(invalid)?).ok_or_else(invalid)?;
        }
        terms.retain(|_, k| *k != 0);
        let next = if terms.is_empty() {
            let n = u64::try_from(value).map_err(|_| invalid())?;
            if !(*lo..=*hi).contains(&n) { return Err(invalid()); }
            Constant::Number(n)
        } else {
            if terms.len() > 64 { return Err(error("scalar substitution exceeds 64 parameters")); }
            Constant::Linear { base: value, weights: terms, lo: *lo, hi: *hi }
        };
        Ok(Some(next))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::image::{Image, Reader, Writer};

    fn linear() -> Constant {
        Constant::Linear {
            base: 3,
            weights: BTreeMap::from([((FunctionId(7), 0), 2), ((FunctionId(9), 0), -1)]),
            lo: 0, hi: u64::MAX,
        }
    }

    #[test]
    fn scalar_arguments_have_distinct_kinds_and_scopes() {
        let mut types = Types::default();
        let n = types.intern_constant(Constant::Number(1)).unwrap();
        let t = types.intern_constant(Constant::Flag(true)).unwrap();
        let zero = types.intern_constant(Constant::Number(0)).unwrap();
        let term = types.intern_constant(linear()).unwrap();
        assert_ne!(n, t);
        assert!(types.substitute(term, FunctionId(7), &[t]).is_err());
        assert_eq!(types.substitute(term, FunctionId(8), &[n]).unwrap(), term);
        let once = types.substitute(term, FunctionId(7), &[n]).unwrap();
        assert!(!types.concrete(once));
        assert_eq!(types.partial(once, FunctionId(9), &[None]).unwrap(), None);
        let five = types.intern_constant(Constant::Number(5)).unwrap();
        assert_eq!(types.substitute(once, FunctionId(9), &[zero]).unwrap(), five);
        // The same two supplied values in the opposite order converge
        // to the same instance, including after image decoding.
        let mut image = Writer::default();
        types.constants.encode(&mut image);
        let mut restored = Types::default();
        restored.constants = Option::decode(&mut Reader::new(&image)).unwrap();
        let other = restored.substitute(term, FunctionId(9), &[zero]).unwrap();
        assert_eq!(restored.substitute(other, FunctionId(7), &[n]).unwrap(), five);
        assert_eq!(restored.constant(term), Some(&linear()));
        assert_eq!(restored.constant(t), Some(&Constant::Flag(true)));
    }

    #[test]
    fn composition_combines_repeated_slots_and_rechecks_bounds() {
        let mut types = Types::default();
        let term = types.intern_constant(linear()).unwrap();
        let same = Ty::Param { owner: FunctionId(9), index: 0 };
        let once = types.substitute(term, FunctionId(7), &[same]).unwrap();
        let Constant::Linear { weights, .. } = types.constant(once).unwrap() else { panic!() };
        assert_eq!(weights, &BTreeMap::from([((FunctionId(9),0), 1)]));
        let three = types.intern_constant(Constant::Number(3)).unwrap();
        let guarded = types.intern_constant(Constant::Linear {
            base: -4, weights: BTreeMap::from([((FunctionId(7), 0), 1)]), lo: 0, hi: 1,
        }).unwrap();
        assert!(types.substitute(guarded, FunctionId(7), &[three]).is_err());
        let six = types.intern_constant(Constant::Number(6)).unwrap();
        assert!(types.substitute(guarded, FunctionId(7), &[six]).is_err());
        let four = types.intern_constant(Constant::Number(4)).unwrap();
        let result = types.substitute(guarded, FunctionId(7), &[four]).unwrap();
        assert_eq!(types.constant(result), Some(&Constant::Number(0)));
    }

    #[test]
    #[ignore = "offline scalar substitution comparison"]
    fn scalar_grid() {
        let values = [0, 1, 2, 3, 4, 42, u64::MAX / 2, u64::MAX];
        let mut types = Types::default();
        let term = types.intern_constant(linear()).unwrap();
        for x in values {
            let first = types.intern_constant(Constant::Number(x)).unwrap();
            let partial = types.substitute(term, FunctionId(7), &[first]).unwrap();
            for y in values {
                let second = types.intern_constant(Constant::Number(y)).unwrap();
                match types.substitute(partial, FunctionId(9), &[second]) {
                    Ok(t) => {
                        let Some(Constant::Number(n)) = types.constant(t) else { panic!() };
                        println!("scalar-v1 {x} {y} {n}");
                    }
                    Err(_) => println!("scalar-v1 {x} {y} reject"),
                }
            }
        }
    }
}
