//! Infer only from affine equalities. An equation has a column for each
//! missing callee slot, then one constant column and one per caller slot.
//! Substitution and normal argument checking validate the entire solution.
use super::*;
use crate::parser::const_generics::scalar_bound;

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
    // Collect only shape equalities. The ordinary checker still
    // compares all the types, permissions and required predicates.
    fn size_inputs(&self, sig: &Signature, pattern: Ty, actual: Ty, out: &mut Vec<(Ty, Form)>, heads: &mut [Option<Ty>]) -> Result<()> {
        let mut pending = vec![(pattern, actual)];
        let mut seen = Vec::new();
        while let Some((p, a)) = pending.pop() {
            if seen.contains(&(p, a)) { continue; }
            if seen.len() >= 4096 || out.len() >= 128 { return Err(error("generic size inference complexity limit")); }
            seen.push((p,a));
            match (p,a) {
                (Ty::Borrow { pointee: x, .. }, Ty::Borrow { pointee: y, .. }) =>
                    pending.push((x.ty(), y.ty())),
                (Ty::OwnedBox(x), Ty::OwnedBox(y)) | (Ty::Allocation(x), Ty::Allocation(y)) =>
                    pending.push((self.layouts.element_layouts()[x as usize].element, self.layouts.element_layouts()[y as usize].element)),
                (Ty::Const(_) | Ty::Param { .. }, _) => {
                    if self.layouts.scoped_size(p, sig.definition, &sig.bounds).is_some()
                        && let Some(value) = self.size_form(a) { out.push((p, value)); }
                    else if let Ty::Param { owner, index } = p && owner == sig.definition
                        && let Some(slot) = heads.get_mut(index as usize) {
                        slot.get_or_insert(a);
                    }
                }
                _ if let Some(x) = self.layouts.get(p) && let Kind::Array(t, n) = x.kind
                    && let Some(y) = self.layouts.get(a) && let Kind::Array(u, m) = y.kind => {
                    if let Extent::Open(i) = n && let Some(value) = self.extent_form(m) {
                        out.push((Ty::Const(i), value));
                    }
                    pending.push((t,u));
                }
                _ if self.layouts.nominal(p).is_some() && self.layouts.nominal(p) == self.layouts.nominal(a) =>
                    pending.extend(self.layouts.arguments(p).into_iter().zip(self.layouts.arguments(a))),
                _ => {}
            }
        }
        Ok(())
    }

    // A contradictory projection can also be diagnosed as a mismatch
    // against a particular trait item, argument or declared relation.
    // In that case supply the tentative substitution for diagnosis and
    // keep the error pending until those checks have run.
    pub(in crate::compiler::check) fn infer_sizes(
        &mut self, sig: &Signature, args: &[a::Expr], expected: Option<Ty>,
        solved: &mut [Option<Ty>], depth: usize, visits: &mut usize,
    ) -> Result<Option<Diagnostic>> {
        let mut slots: Vec<_> = solved.iter().zip(&sig.bounds).enumerate()
            .filter_map(|(i,(ty,b))| (ty.is_none() && scalar_bound(b) == Some("U64")).then_some(i)).collect();
        let n = slots.len();
        let failed = || error("this function has const parameters. Its bounds and the supplied array lengths do not determine one whole-number solution");
        if n > 64 || self.generics.len() > 256 { return Err(failed()); }
        let row = || vec![0i128; n + 1 + self.generics.len()];
        let mut inputs = Vec::new();
        // A selected associated constant supplies another equation.
        // Read receiver and input hints without committing to any type.
        // Full argument unification still checks them at the call.
        let mut heads = if sig.projections.iter().any(|p| p.name.starts_with("#extent#")) {
            solved.to_vec()
        } else { Vec::new() };
        for (arg, pattern) in args.iter().zip(&sig.params) {
            if self.layouts.names_parameter(*pattern, sig.definition, solved.len())
                && let Some(actual) = self.infer_hint(arg, None, depth + 1, visits)? {
                self.size_inputs(sig, *pattern, actual, &mut inputs, &mut heads)?;
            }
        }
        if let Some(t) = expected { self.size_inputs(sig, sig.result, t, &mut inputs, &mut heads)?; }
        if !heads.is_empty() {
            for p in &sig.projections {
                if !p.name.starts_with("#extent#") { continue; }
                let Some(of) = self.layouts.partial(p.receiver, sig.definition, &heads)? else { continue };
                let mut args = Vec::new();
                for &t in &p.arguments {
                    let Some(t) = self.layouts.partial(t, sig.definition, &heads)? else { break };
                    args.push(t);
                }
                if args.len() == p.arguments.len()
                    && let Ok(ty) = self.project(of, &p.trait_name, &args, &p.name)
                    && let Some(value) = self.size_form(ty) {
                    inputs.push((p.ty, value));
                }
            }
        }
        let term = |r: &mut [i128], k: i128, ty| -> Option<()> {
            let form = self.layouts.scoped_size(ty, sig.definition, &sig.bounds)?;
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
            rhs(&mut r[n..], 1, actual).ok_or_else(failed)?;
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
        // A trait input can instead be fixed by the single bound or
        // implementation of the receiver once that receiver is known.
        if rows.is_empty() && sig.predicates.iter().any(|p| !p.arguments.is_empty()) {
            return Ok(None);
        }
        if rows.len() > 128 { return Err(failed()); }
        // A receiver can determine an associated length even when
        // the caller supplies no shape equation for it. Leave those
        // slots for projection. A length constrained here is also
        // checked against the selected impl once its receiver is known.
        for i in (0..n).rev() {
            let slot = Ty::Param { owner: sig.definition, index: slots[i] as u32 };
            if rows.iter().all(|r| r[i] == 0)
                && (sig.projections.iter().any(|p| p.ty == slot)
                    || sig.predicates.iter().any(|p| p.arguments.contains(&slot))) {
                slots.remove(i);
                for row in &mut rows { row.remove(i); }
            }
        }
        if slots.is_empty() { return Ok(None); }
        let (result, contradiction) = solve_system(rows, slots.len()).ok_or_else(failed)?;
        if contradiction && heads.is_empty() { return Err(failed()); }
        let empty = Domains::default();
        let env = self.sizes.as_deref().unwrap_or(&empty);
        for (slot, answer) in slots.into_iter().zip(result) {
            let base = answer[0];
            let factors = answer[1..].iter().copied().enumerate().filter(|(_,v)|*v != 0).collect();
            let form = Form { base, factors };
            let (lo, hi) = form.range(env).ok_or_else(failed)?;
            // Preserve the defining slot on an identity solution.
            // Trait obligations use that same parameter as their key.
            if base == 0 && form.factors.len() == 1 && let Some((&i, &1)) = form.factors.first_key_value() {
                solved[slot] = Some(Ty::Param { owner: self.definition, index: i as u32 });
                continue;
            }
            let c = if form.factors.is_empty() {
                Constant::Number(lo)
            } else {
                let weights = form.factors.into_iter().map(|(i,k)| ((self.definition, i as u32), k)).collect();
                Constant::Linear { base, weights, lo, hi }
            };
            solved[slot] = Some(self.layouts.intern_constant(c)?);
        }
        Ok(contradiction.then(failed))
    }
}

// Fraction-free elimination. Refuse overflow, missing pivots and
// fractional roots. A constant column and one column per caller slot
// share the same elimination. A residual equation between caller
// parameters can hold under its premises. Substitution and ordinary
// argument checking establish these equations at the use.
fn solve_system(mut rows: Vec<Vec<i128>>, n: usize) -> Option<(Vec<Vec<i128>>, bool)> {
    if rows.len() < n { return None; }
    let width = rows.first()?.len();
    if n == 0 || width <= n || rows.iter().any(|r|r.len()!=width) { return None; }
    for col in 0..n {
        let pivot = (col..rows.len()).find(|&i| rows[i][col] != 0)?;
        rows.swap(col, pivot);
        for i in col + 1..rows.len() {
            let factor = rows[i][col];
            if factor == 0 { continue; }
            for j in col+1..width {
                rows[i][j] = rows[i][j].checked_mul(rows[col][col])?
                    .checked_sub(factor.checked_mul(rows[col][j])?)?;
            }
        }
    }
    let contradiction = rows[n..].iter().any(|r| r[n] != 0 && r[n+1..].iter().all(|&x| x == 0));
    let mut result = vec![vec![0i128; width - n]; n];
    for i in (0..n).rev() {
        for k in 0..width - n {
            let mut rhs = rows[i][n+k];
            for j in i+1..n {
                rhs = rhs.checked_sub(rows[i][j].checked_mul(result[j][k])?)?;
            }
            if rhs.checked_rem(rows[i][i])? != 0 { return None; }
            result[i][k] = rhs.checked_div(rows[i][i])?;
        }
    }
    Some((result, contradiction))
}

#[cfg(test)]
mod tests {
    use super::solve_system;

    fn solve(rows: Vec<Vec<i128>>, n: usize) -> Option<Vec<u64>> {
        let (answers, false) = solve_system(rows, n)? else { return None; };
        answers.into_iter().map(|r| r[0].try_into().ok()).collect()
    }

    #[test]
    fn caller_constraints_can_explain_only_symbolic_residuals() {
        let known = vec![1, 4, 2];
        let mismatch = vec![1, 3, 2];
        let depends = vec![1, 3, 3];
        assert_eq!(solve_system(vec![known.clone(), mismatch], 1), Some((vec![vec![4, 2]], true)));
        assert_eq!(solve_system(vec![known, depends], 1), Some((vec![vec![4, 2]], false)));
    }

    #[test]
    fn equations_require_a_unique_nonnegative_integer_solution_in_either_order() {
        for a in -2..=2 {
            for b in -2..=2 {
                for c in -2..=2 {
                    for d in -2..=2 {
                        let x = vec![a, b, a * 3 + b * 7];
                        let y = vec![c, d, c * 3 + d * 7];
                        let want = (a*d != b*c).then(|| vec![3, 7]);
                        assert_eq!(solve(vec![x.clone(), y.clone()], 2), want);
                        assert_eq!(solve(vec![y, x], 2), want);
                    }
                }
            }
        }
        assert_eq!(solve(vec![vec![2, 3]], 1), None);
        assert_eq!(solve(vec![vec![1, -1]], 1), None);
        assert_eq!(solve(vec![vec![2, 4], vec![1, 1]], 1), None);
    }
}
