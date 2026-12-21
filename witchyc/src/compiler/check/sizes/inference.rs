//! Infer only from affine equalities. An equation has a column for each
//! missing callee slot, then one constant column and one per caller slot.
//! Substitution and normal argument checking validate the entire solution.
use super::*;
use crate::parser::const_generics::sizes::infer::solve_system;

fn add(x: &mut i128, k: i128, v: i128) -> Option<()> {
    *x = x.checked_add(k.checked_mul(v)?)?;
    Some(())
}

fn rhs(cols: &mut [i128], k: i128, form: Form) -> Option<()> {
    add(cols.first_mut()?, k, form.base)?;
    for (i, v) in form.factors { add(cols.get_mut(i + 1)?, k, v)?; }
    Some(())
}

impl Checker<'_> {
    fn array_length(&self, ty: Ty) -> Option<Extent> {
        let value = match ty { Ty::Borrow { pointee, .. } => pointee.ty(), other => other };
        let Kind::Array(_, length) = self.layouts.get(value)?.kind else { return None; };
        Some(length)
    }

    pub(in crate::compiler::check) fn infer_sizes(
        &mut self, sig: &Signature, args: &[a::Expr], expected: Option<Ty>,
        solved: &mut [Option<Ty>], depth: usize, visits: &mut usize,
    ) -> Result<()> {
        let slots: Vec<_> = solved.iter().zip(&sig.bounds).enumerate()
            .filter_map(|(i,(ty,b))| (ty.is_none() && scalar_bound(b) == Some("U64")).then_some(i)).collect();
        let n = slots.len();
        let failed = || error("this function has const parameters and the array lengths do not determine one whole-number solution");
        if n > 64 || self.generics.len() > 256 { return Err(failed()); }
        let row = || vec![0i128; n + 1 + self.generics.len()];
        let mut inputs = Vec::new();
        for (arg, pattern) in args.iter().zip(&sig.params) {
            if let Some(Extent::Open(i)) = self.array_length(*pattern)
                && let Some(actual) = self.infer_hint(arg, None, depth + 1, visits)?
                && let Some(length) = self.array_length(actual) {
                inputs.push((Ty::Const(i), length));
            }
        }
        if let (Some(Extent::Open(i)), Some(length)) = (
            self.array_length(sig.result), expected.and_then(|t| self.array_length(t))
        ) {
            inputs.push((Ty::Const(i), length));
        }
        let term = |r: &mut [i128], k: i128, ty| -> Option<()> {
            let form = self.scoped_size(ty, sig.definition, &sig.bounds)?;
            add(&mut r[n], -k, form.base)?;
            for (i, v) in form.factors {
                if let Some(given) = solved[i] {
                    rhs(&mut r[n..], v.checked_mul(-k)?, self.size_form(given)?)?;
                } else {
                    add(&mut r[slots.binary_search(&i).ok()?], k, v)?;
                }
            }
            Some(())
        };
        let mut rows = Vec::new();
        for (pattern, actual) in inputs {
            let mut r = row();
            term(&mut r, 1, pattern).ok_or_else(failed)?;
            rhs(&mut r[n..], 1, self.extent_form(actual).ok_or_else(failed)?).ok_or_else(failed)?;
            rows.push(r);
        }
        for p in &sig.predicates {
            if p.name == "Witchy#Compare#eq" {
                let mut r = row();
                term(&mut r, 1, p.receiver).ok_or_else(failed)?;
                term(&mut r, -1, p.arguments[0]).ok_or_else(failed)?;
                rows.push(r);
            } else if p.name == "Witchy#ConstU64" && let Some(d) = &p.interval && d.lo == d.hi {
                let mut r = row();
                term(&mut r, 1, p.receiver).ok_or_else(failed)?;
                r[n] = r[n].checked_add(d.lo.into()).ok_or_else(failed)?;
                rows.push(r);
            }
        }
        if rows.len() > 128 { return Err(failed()); }
        let result = solve_system(rows, n, false).ok_or_else(failed)?;
        let empty = Domains::default();
        let env = self.sizes.as_deref().unwrap_or(&empty);
        for (slot, answer) in slots.into_iter().zip(result) {
            let base = answer[0];
            let factors = answer[1..].iter().copied().enumerate().filter(|(_,v)|*v != 0).collect();
            let form = Form { base, factors };
            let (lo, hi) = form.range(env).ok_or_else(failed)?;
            let c = if form.factors.is_empty() {
                Constant::Number(lo)
            } else {
                let weights = form.factors.into_iter().map(|(i,k)| ((self.definition, i as u32), k)).collect();
                Constant::Linear { base, weights, lo, hi }
            };
            solved[slot] = Some(self.layouts.intern_constant(c)?);
        }
        Ok(())
    }
}
