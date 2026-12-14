//! Existential sizes of fresh brands, eliminated before instantiation.
//!
//! The only introduction rule chooses the size of a single directly returned
//! sealed value at an opening. A Fresh parameter cannot occur in an input.
//! In any other function use an equality on an incoming value of the *same
//! abstract parameter* as a witness. Read that witness on entry, even when it
//! is the very value being changed. Lower the relations to ordinary scalar
//! invariant assumptions and obligations. No equality follows from layout,
//! the spelling of a type parameter, or the erased brand used in codegen.
use super::{
    logical_body::{FunctionId, Ty},
    semantic_types::Types,
};
use crate::{ast as a, diagnostic::Diagnostic};
use a::Expression as E;
type Result<T> = std::result::Result<T, Diagnostic>;

fn error(e: &a::Expr, why: &'static str) -> Diagnostic {
    Diagnostic::new("W0401", e.span.clone(), why)
}

struct Relation<'a> {
    op: &'static str,
    field: &'a str,
    length: bool,
    parameter: &'a str,
}

fn relation(e: &a::Expr) -> Option<Relation<'_>> {
    let E::Binary(op @ ("==" | "<"), left, right) = &e.kind else {
        return None;
    };
    let E::Call(name, args) = &right.kind else {
        return None;
    };
    if !matches!(&name.kind, E::Name(n) if n == "extent") {
        return None;
    }
    let [
        a::Expr {
            kind: E::Name(parameter),
            ..
        },
    ] = args.as_slice()
    else {
        return None;
    };
    let (field, length) = match &left.kind {
        E::Name(n) => (n, false),
        E::Call(c, args) if args.is_empty() => {
            let E::Field(base, method) = &c.kind else {
                return None;
            };
            let E::Name(n) = &base.kind else { return None };
            if method != "len" || *op != "==" {
                return None;
            }
            (n, true)
        }
        _ => return None,
    };
    Some(Relation {
        op,
        field,
        length,
        parameter,
    })
}

pub(super) fn marked(clauses: &[a::Expr]) -> bool {
    clauses.iter().any(|e| relation(e).is_some())
}

pub(super) fn declaration(clauses: &[a::Expr], generics: &[String]) -> Result<()> {
    for e in clauses {
        if let Some(r) = relation(e) {
            if clauses.len() != 1 || !generics.iter().any(|n| n == r.parameter) {
                return Err(error(
                    e,
                    "a sealed type relates one field to a type parameter in a single invariant, as in `invariant offset < extent(G)`",
                ));
            }
        }
    }
    Ok(())
}

/// A view can carry a size alongside a loan. The proof may read exactly
/// this independent number, never a field reached through that loan.
pub(super) fn scalar_only(clauses: &[a::Expr]) -> bool {
    matches!(clauses, [e] if relation(e).is_some_and(|r| !r.length && r.op == "=="))
}

/// The exact binder, including the index of the record argument in
/// this function. A Fresh bound on some other argument does not count.
pub(super) fn introduces(
    f: &a::Function,
    definition: FunctionId,
    types: &Types,
    result: Ty,
) -> bool {
    let Some((module, [e])) = types.invariants(result) else {
        return false;
    };
    if module != f.module {
        return false;
    }
    let Some(r) = relation(e) else { return false };
    let Some(Ty::Param { owner, index }) = types.record_argument(result, r.parameter) else {
        return false;
    };
    !r.length
        && r.op == "=="
        && owner == definition
        && f.bounds
            .get(index as usize)
            .is_some_and(|bs| bs.iter().any(|b| b == "Fresh"))
}

pub(super) struct Scope<'a> {
    pub f: &'a a::Function,
    pub definition: FunctionId,
    pub types: &'a Types,
    pub length_is_u64: &'a dyn Fn(Ty) -> bool,
}

impl Scope<'_> {
    fn key(&self, ty: Ty, e: &a::Expr, r: &Relation<'_>) -> Result<(u32, bool)> {
        let Some(brand) = self.types.record_argument(ty, r.parameter) else {
            return Err(error(
                e,
                "`extent` names a type parameter of the sealed type",
            ));
        };
        let bad = || {
            error(
                e,
                "a proof using `extent(G)` needs the corresponding parameter bounded `Brand` or `Fresh`",
            )
        };
        let Ty::Param { owner, index } = brand else {
            return Err(bad());
        };
        if owner != self.definition {
            return Err(bad());
        }
        let bounds = self.f.bounds.get(index as usize).ok_or_else(bad)?;
        let fresh = bounds.iter().any(|b| b == "Fresh");
        if !fresh && !bounds.iter().any(|b| b == "Brand") {
            return Err(bad());
        }
        let field = self
            .types
            .get(ty)
            .and_then(|a| a.fields.iter().find(|x| x.name == r.field));
        if !field.is_some_and(|field| {
            if r.length {
                !self.types.changes_through_shared(field.ty) && (self.length_is_u64)(field.ty)
            } else {
                field.ty == Ty::U64
            }
        }) {
            return Err(error(
                e,
                "a brand extent relates a U64 field or its U64 length",
            ));
        }
        Ok((index, fresh))
    }

    /// The first incoming equality for this exact parameter. An incoming
    /// strict bound on its own gives no concrete size to compare against.
    pub(super) fn witnesses(&self, params: &[Ty]) -> Result<Vec<(u32, a::Expr)>> {
        let mut entries = Vec::new();
        if !self
            .f
            .bounds
            .iter()
            .flatten()
            .any(|b| b == "Brand" || b == "Fresh")
        {
            return Ok(entries);
        }
        for ((name, _), &input) in self.f.parameters.iter().zip(params) {
            let ty = match input {
                Ty::Borrow { pointee, .. } => pointee.ty(),
                t => t,
            };
            let Some((module, [e])) = self.types.invariants(ty) else {
                continue;
            };
            if module != self.f.module {
                continue;
            }
            let Some(r) = relation(e) else { continue };
            let (key, fresh) = self.key(ty, e, &r)?;
            if fresh {
                return Err(error(e, "a fresh size cannot be supplied as an input"));
            }
            if r.op == "==" && !entries.iter().any(|(k, _)| *k == key) {
                entries.push((key, r.read(name, e)));
            }
        }
        Ok(entries)
    }

    /// Return None for a conventional invariant.
    pub(super) fn expand(
        &self,
        entries: &[(u32, a::Expr)],
        ty: Ty,
        holder: &str,
        e: &a::Expr,
        post: bool,
    ) -> Result<Option<a::Expr>> {
        let Some(r) = relation(e) else {
            return Ok(None);
        };
        let (key, fresh) = self.key(ty, e, &r)?;
        let expr = |kind| a::Expr {
            kind,
            span: e.span.clone(),
        };
        if fresh {
            // Only a direct constructor may introduce a size. Check the
            // resolved return after body checking, not source-level names.
            if post && holder == "result" && introduces(self.f, self.definition, self.types, ty) {
                // Instantiate the existential with the chosen size itself.
                let size = r.read(holder, e);
                return Ok(Some(expr(E::Binary(
                    "==",
                    Box::new(size.clone()),
                    Box::new(size),
                ))));
            }
            return Err(error(
                e,
                "bind a fresh extent once by directly returning a sealed record with a U64 size equal to `extent(G)`",
            ));
        }
        let Some((_, witness)) = entries.iter().find(|(k, _)| *k == key) else {
            if post {
                return Err(error(
                    e,
                    "returning or changing this value needs an input that witnesses the same brand's extent",
                ));
            }
            // No size witness, no assumption.
            return Ok(Some(expr(E::Bool(true))));
        };
        let size = if post {
            expr(E::Call(
                Box::new(expr(E::Name("old".into()))),
                vec![witness.clone()],
            ))
        } else {
            witness.clone()
        };
        Ok(Some(expr(E::Binary(
            r.op,
            Box::new(r.read(holder, e)),
            Box::new(size),
        ))))
    }
}

impl Relation<'_> {
    fn read(&self, holder: &str, e: &a::Expr) -> a::Expr {
        let expr = |kind| a::Expr {
            kind,
            span: e.span.clone(),
        };
        let field = expr(E::Field(
            Box::new(expr(E::Name(holder.into()))),
            self.field.into(),
        ));
        if self.length {
            expr(E::Call(
                Box::new(expr(E::Field(Box::new(field), "len".into()))),
                vec![],
            ))
        } else {
            field
        }
    }
}
