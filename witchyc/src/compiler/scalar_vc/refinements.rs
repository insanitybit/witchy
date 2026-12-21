//! A function without a written contract still checks the preconditions
//! of its calls. For a received refinement, use the very predicate that
//! every scalar producer must prove, applied to the input's entry value.
use super::*;
use super::super::{contract::Clause, refinement};

pub(super) struct Inputs<'a>(BTreeMap<u32, &'a [Clause]>);

impl<'a> Inputs<'a> {
    pub(super) fn new(program: &'a Program) -> Result<Self> {
        let mut inputs = BTreeMap::new();
        for f in &program.functions {
            let Some(name) = f.name.strip_prefix(refinement::PREFIX) else { continue };
            let (Ty::Aggregate(id), Some((owner, base)), Some(contract)) =
                (f.result, program.types.refinement(f.result), scalar_contract(f)) else {
                return Err(error("missing checked refinement predicate"));
            };
            if name != owner || f.params != [base] || contract.requires.is_empty()
                || f.required || f.unchecked || inputs.insert(id, contract.requires.as_slice()).is_some() {
                return Err(error("inconsistent refinement conversion"));
            }
        }
        Ok(Self(inputs))
    }

    pub(super) fn introduce(&self, context: &mut Context<'_>) -> Result<()> {
        if self.0.is_empty() { return Ok(()) }
        let mut empty = BTreeSet::new();
        for local in context.function.locals.iter().take(context.function.params.len()) {
            let ty = match local.ty { Ty::Borrow { pointee, .. } => pointee.ty(), ty => ty };
            // Explicit scalar contracts already carry the top-level input invariant.
            if scalar_contract(context.function).is_some() && context.types.refinement(ty).is_some() { continue; }
            self.fields(context, local.id, ty, &mut Vec::new(), &mut empty)?;
        }
        Ok(())
    }

    fn fields(&self, cx: &mut Context<'_>, root: u32, ty: Ty, path: &mut Vec<u32>,
              empty: &mut BTreeSet<u32>) -> Result<bool> {
        let Ty::Aggregate(id) = ty else { return Ok(false) };
        if empty.contains(&id) { return Ok(false); }
        if let Some(clauses) = self.0.get(&id) {
            let (_, base) = cx.types.refinement(ty).expect("checked scalar input");
            path.push(0);
            let value = cx.leaf((root, path.clone()), base);
            path.pop();
            for clause in *clauses {
                cx.count()?;
                let fact = clause.value.rewrite(&mut |m| match m {
                    Math::Binding(0) => Ok(value.clone()),
                    _ => Err(error("a refinement predicate must name only its scalar input")),
                })?;
                cx.hypotheses.push(fact);
            }
            return Ok(true);
        }
        // Only ordinary inline fields are always present. Never infer a
        // predicate for an absent variant, a dormant generator slot, a
        // reference held inside the record or a hidden representation.
        let types = cx.types;
        let Some(record) = types.get(ty) else { return Ok(false) };
        if record.origin.is_none() || types.generator(ty)
            || types.sealed_in(ty).is_some_and(|home| home != cx.function.module) { return Ok(false); }
        let mut found = false;
        for (ordinal, field) in record.fields.iter().enumerate() {
            if !matches!(field.ty, Ty::Aggregate(_)) { continue; }
            path.push(ordinal as u32);
            found |= self.fields(cx, root, field.ty, path, empty)?;
            path.pop();
        }
        if !found { empty.insert(id); }
        Ok(found)
    }
}
