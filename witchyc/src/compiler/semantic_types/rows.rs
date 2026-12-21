//! Open structural types have one rigid residual row. At application,
//! remove the required labels and unify the exact remainder, including
//! payload types. Substitution restores a canonical closed shape.
use super::*;

impl Types {
    fn labels(&self, ty: Ty, sum: bool) -> Result<Vec<(String, Ty)>> {
        if sum {
            if let Some(s) = self.sum(ty).filter(|s| s.anonymous) {
                return Ok(s
                    .names
                    .iter()
                    .cloned()
                    .zip(s.arms.iter().copied())
                    .collect());
            }
            Err(error("a sum row needs an anonymous sum"))
        } else {
            if self.is_anonymous(ty) {
                return Ok(self
                    .get(ty)
                    .unwrap()
                    .fields
                    .iter()
                    .map(|f| (f.name.clone(), f.ty))
                    .collect());
            }
            Err(error("a record row needs an anonymous record"))
        }
    }

    pub(super) fn splice_row(&self, fields: &mut Vec<(String, Ty)>, sum: bool) -> Result<()> {
        let row = fields[0].1;
        if matches!(row, Ty::Param { .. }) {
            return Ok(());
        }
        fields.remove(0);
        if row != Ty::Unit {
            fields.extend(self.labels(row, sum)?);
        }
        Ok(())
    }

    pub(in crate::compiler) fn unify_input(
        &mut self,
        pattern: Ty,
        actual: Ty,
        owner: FunctionId,
        names: &[String],
        solved: &mut [Option<Ty>],
    ) -> Result<()> {
        if !names.iter().any(|n| n.starts_with("Row#")) {
            return self.unify_terms(pattern, actual, owner, solved, true);
        }
        let mut todo = vec![(pattern, actual)];
        let mut seen = Vec::new();
        while let Some((p, a)) = todo.pop() {
            if seen.contains(&(p, a)) {
                continue;
            }
            if seen.len() >= 4096 {
                return Err(error("generic inference complexity limit"));
            }
            seen.push((p, a));
            if let (
                Ty::Borrow {
                    mutable: x,
                    pointee: l,
                },
                Ty::Borrow {
                    mutable: y,
                    pointee: r,
                },
            ) = (p, a)
                && x == y
            {
                todo.push((l.ty(), r.ty()));
                continue;
            }
            if self.is_anonymous(p) || self.sum(p).is_some_and(|s| s.anonymous) {
                let sum = matches!(p, Ty::Sum(_));
                let required = self.labels(p, sum)?;
                let mut residual = self.labels(a, sum)?;
                let mut tail = None;
                for (label, t) in required {
                    if label == "#row" {
                        tail = Some(t);
                        continue;
                    }
                    let Ok(i) = residual.binary_search_by(|(n, _)| n.cmp(&label)) else {
                        return Err(error(format!("row is missing required label `{label}`")));
                    };
                    todo.push((t, residual.remove(i).1));
                }
                if let Some(t) = tail {
                    let rest = if residual.is_empty() {
                        Ty::Unit
                    } else if residual.len() == 1 && residual[0].0 == "#row" {
                        residual[0].1
                    } else if sum {
                        self.union(residual)?
                    } else {
                        self.anonymous(residual)?
                    };
                    todo.push((t, rest));
                } else if !residual.is_empty() {
                    return Err(error("a closed shape cannot lose fields or tags"));
                }
                continue;
            }
            if let (Some(l), Some(r)) = (self.result_sum(p), self.result_sum(a)) {
                todo.extend(l.arms.into_iter().zip(r.arms));
                continue;
            }
            self.unify_terms(p, a, owner, solved, true)?;
        }
        Ok(())
    }
}
