//! Field indices and sum tags in a checked template use the open shape.
//! Resolve them by label when the residual row acquires a layout.
use super::*;

impl Builder {
    pub(super) fn has_rows(&self, owner: FunctionId) -> bool {
        self.functions[owner.0 as usize]
            .type_parameters
            .iter()
            .any(|p| p.name.starts_with("Row#"))
    }
    pub(super) fn field_step(&self, pair: &mut (Ty, Ty), ordinal: &mut u32) -> Result<()> {
        let bad = || error("invalid field in a row instance");
        let before = self.types.get(pair.0).ok_or_else(bad)?;
        let after = self.types.get(pair.1).ok_or_else(bad)?;
        let field = before.fields.get(*ordinal as usize).ok_or_else(bad)?;
        if self.types.is_anonymous(pair.0) {
            *ordinal = after
                .fields
                .iter()
                .position(|f| f.name == field.name)
                .ok_or_else(bad)? as u32;
        }
        *pair = (
            field.ty,
            after.fields.get(*ordinal as usize).ok_or_else(bad)?.ty,
        );
        Ok(())
    }
    pub(super) fn row_expr(&mut self, old: Ty, e: &mut Expr, owner: FunctionId, args: &[Ty]) -> Result<()> {
        match &mut e.kind {
            Value::Retag(v, tags) => {
                let source = self.types.substitute(v.ty, owner, args)?;
                *tags = self
                    .types
                    .widening(source, e.ty)
                    .ok_or_else(|| error("cannot lose tags when closing a row"))?;
            }
            Value::Sum { arm, .. } if self.types.sum(old).is_some_and(|s| s.anonymous) => {
                let name = &self.types.sum(old).unwrap().names[*arm as usize];
                *arm = self
                    .types
                    .sum(e.ty)
                    .unwrap()
                    .names
                    .iter()
                    .position(|n| n == name)
                    .ok_or_else(|| error("missing tag after row substitution"))?
                    as u8;
            }
            Value::Project(v, n) => {
                let mut pair = (v.ty, self.types.substitute(v.ty, owner, args)?);
                self.field_step(&mut pair, n)?;
            }
            Value::Part(v, path) | Value::Deref(v, path) => {
                let root = match v.ty {
                    Ty::Borrow { pointee, .. } => pointee.ty(),
                    t => t,
                };
                let mut pair = (root, self.types.substitute(root, owner, args)?);
                for n in path {
                    self.field_step(&mut pair, n)?;
                }
            }
            _ => {}
        }
        Ok(())
    }
}
