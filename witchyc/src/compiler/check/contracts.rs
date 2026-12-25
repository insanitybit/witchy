use super::*;

impl Checker<'_> {
    /// A clause over a named type gets the same selected scalar as a
    /// read in the body. Do not infer a constant from an overridable
    /// default. The call checker validates the application first.
    pub(super) fn contract_constants(&mut self, f: &a::Function) -> Result<Option<a::Function>> {
        use a::{Expression as E, PostconditionKind as Post};
        fn mentions(e: &a::Expr) -> bool {
            e.any(&|e| matches!(&e.kind, E::Field(_, key) if key.starts_with("#from#")))
        }
        fn posts(list: &[a::Postcondition]) -> bool {
            list.iter().any(|clause| match &clause.kind {
                Post::Predicate(e) => mentions(e),
                Post::Match { value, arms } => mentions(value) || arms.iter().any(|arm| posts(&arm.clauses)),
            })
        }
        if !self.contracted || !(f.requires.iter().any(mentions) || f.tail_invariants.iter().any(mentions) || posts(&f.ensures)) { return Ok(None); }
        let mut resolved = f.clone();
        let mut result = Ok(());
        resolved.clauses(&mut |clause, binder| clause.visit_mut(&mut |e| {
            if result.is_err() { return true; }
            let E::Field(base, key) = &e.kind else { return false };
            let E::Name(root) = &base.kind else { return false };
            let Some((head, item)) = key.strip_prefix("#from#").and_then(|s| s.rsplit_once('#')) else { return false };
            // Parameter reads are symbolic and use the scoped equation
            // table in contract::Resolve. A local hides a type name.
            if f.generics.contains(root) || f.parameters.iter().any(|(n, _)| n == root)
                || binder == Some(root) || root == "result" { return true; }
            result = self.contract_constant(&e.span, root, head, item).map(|value| e.kind = value);
            true
        }));
        result.map(|()| Some(resolved))
    }

    fn contract_constant(&mut self, at: &std::ops::Range<usize>, owner: &str, head: &str, item: &str) -> Result<a::Expression> {
        use a::Expression as E;
        use crate::compiler::semantic_types::Constant;
        let missing = || Diagnostic::new("W0401", at.clone(),
            format!("no scalar value for `{head}.{item}` in this contract"));
        let (name, this) = self.constant_target(owner, head, item, at)?;
        let inputs = self.bound_arguments(head, self.definition, self.generics, None)?;
        let ty = self.clause_scalar(&name, at, this, inputs)?.ok_or_else(missing)?;
        match self.layouts.constant(ty) {
            Some(Constant::Flag(b)) => Ok(E::Bool(*b)),
            Some(Constant::Number(n)) => Ok(E::Integer(*n)),
            _ if let Ty::Param { owner, index } = ty && owner == self.definition => {
                let name = self.generics.get(index as usize).ok_or_else(missing)?;
                let receiver = a::Expr { kind: E::Name(name.clone()), span: at.clone() };
                Ok(E::Field(Box::new(receiver), "VALUE".to_owned()))
            }
            _ => Err(missing()),
        }
    }

    /// The one-parameter method of this name on a local's type, for a clause that reads a field through it.
    pub(super) fn observer(&self, local: u32, method: &str) -> Option<(FunctionId, bool)> {
        let owner = match self.locals.get(local as usize)?.ty { Ty::Borrow { pointee, .. } => pointee.ty(), owner => owner };
        // A type parameter's: a pure method of a trait it is bounded by, read as a value of it.
        if let Ty::Param { index, .. } = owner {
            let bounds = self.signatures.values().find(|sig| sig.definition == self.definition)?.bounds.get(index as usize)?.clone();
            return bounds.iter().find_map(|bound| {
                let signature = self.signatures.get(&format!("{}.{method}", bound.split('<').next().unwrap_or(bound)))?;
                let read = signature.pure && signature.params.len() == 1 && matches!(signature.result, Ty::Unsigned(_));
                if !read {
                    let why = if !signature.pure { "the trait does not declare it `pure fn`".to_string() }
                        else if signature.params.len() != 1 { "it takes more than its receiver".to_string() }
                        else if matches!(signature.result, Ty::Param { .. }) { "it gives a value of an associated type or of a type parameter, which no clause reads yet".to_string() }
                        else { "it gives no unsigned number".to_string() };
                    *self.clause_limit.borrow_mut() = Some(format!("function contracts clause reads a type parameter's value through a `pure fn` of its trait that takes the receiver alone and gives an unsigned number: `{method}` is not one, since {why}"));
                }
                read.then(|| (self.reads_body(signature), false))
            });
        }
        let signature = self.signatures.get(&crate::compiler::methods::name(self.layouts.nominal(owner)?, method))?;
        (signature.params.len() == 1).then(|| (self.reads_body(signature), signature.result == Ty::I64))
    }
    /// The function a clause reads a value through: its body is what the proof reads.
    fn reads_body(&self, signature: &Signature) -> FunctionId {
        self.observed.borrow_mut().push(signature.definition);
        signature.definition
    }
    /// A clause's refusal for a method it could not read, with why where `observer` said.
    pub(super) fn clause_refusal(&self, refused: Diagnostic) -> Diagnostic {
        match self.clause_limit.borrow_mut().take() {
            Some(why) if refused.message.starts_with("function contracts clause calls a method the value's type does not have") => Diagnostic::new(refused.code, refused.span, why),
            _ => refused,
        }
    }
    /// The number a clause names directly: the field at these names of a local, or of what the
    /// local refers to. With no names it is `*local`, a reference to a number. A sealed type's
    /// fields are named only in its own file, as its methods are the way to read it elsewhere.
    pub(super) fn clause_field(&self, local: u32, names: &[&str], starred: bool) -> Option<(Vec<u32>, Ty)> {
        let mut ty = if local == crate::compiler::contract::RESULT { self.result } else { self.locals.get(local as usize)?.ty };
        if names == ["#refinement"] && !starred {
            return self.layouts.refinement(ty).map(|(_,base)| (vec![0], base));
        }
        let mut shared = matches!(ty, Ty::Borrow { mutable: false, .. });
        match ty { Ty::Borrow { pointee, .. } if local != crate::compiler::contract::RESULT => ty = pointee.ty(), _ if starred || names.is_empty() => return None, _ => {} }
        let mut path = Vec::new();
        // `#armK` first: the value the result's variant K holds (a `match result:` arm's binder).
        let names = match names.split_first() {
            Some((first, rest)) if local == crate::compiler::contract::RESULT && first.starts_with("#arm") => {
                let k: u32 = first.strip_prefix("#arm")?.parse().ok()?;
                ty = *self.layouts.sum(ty)?.arms.get(k as usize)?;
                shared = matches!(ty, Ty::Borrow { mutable: false, .. });
                path.push(crate::compiler::scalar_vc::ARM | k);
                rest
            }
            _ => names,
        };
        // `xs.len()` of a slice: the length the prover follows for the slice's reads (`SLICE_LENGTH`).
        if let [only] = names && *only == "#len" && path.is_empty() && matches!(ty, Ty::Slice(_)) && local != crate::compiler::contract::RESULT {
            return Some((vec![crate::compiler::scalar_vc::SLICE_LENGTH], Ty::Unsigned(crate::compiler::scalar::Scalar::U64)));
        }
        // The length of a returned shared or mutable slice, keyed as a slice local's is.
        if let [only] = names && *only == "#len" && path.is_empty() && local == crate::compiler::contract::RESULT
            && matches!(ty, Ty::Borrow { pointee, .. } if matches!(pointee.ty(), Ty::Slice(_))) {
            return Some((vec![crate::compiler::scalar_vc::SLICE_LENGTH], Ty::Unsigned(crate::compiler::scalar::Scalar::U64)));
        }
        for name in names {
            if *name == "#shared_projection" {
                if let Ty::Borrow { mutable: false, pointee } = ty { return Some((path, pointee.ty())); }
                return shared.then_some((path, ty));
            }
            shared = false;
            // Through an `&` held in a record: a number there stays what it is for as long as the
            // reference is in use, so its path is the field's own (scalar_vc `Context::referent`).
            if let Ty::Borrow { pointee, .. } = ty && local != crate::compiler::contract::RESULT && !path.is_empty() {
                ty = pointee.ty();
                if self.layouts.changes_through_shared(ty) || !matches!(ty, Ty::Aggregate(_) | Ty::Unsigned(_) | Ty::I64 | Ty::Bool) { return None; }
                if *name == "#referent" { continue; }
            }
            if *name == "#referent" { return None; }
            // The cells of a buffer, for an `elements.` clause: the path to the buffer itself.
            if *name == "#buffer" { return matches!(ty, Ty::Allocation(_)).then_some((path, Ty::U64)); }
            // `v[i]` in an invariant over a container's elements: any one element, as the
            // container's `index` method reads it (scalar_vc `ELEMENT_METHOD`, resolved there to
            // the buffer that method's body reads).
            if *name == "#element" {
                let owner = self.layouts.nominal(ty)?;
                let sig = self.signatures.get(&crate::compiler::methods::name(owner, "index"))?;
                let [Ty::Borrow { mutable: false, pointee }, Ty::Unsigned(Scalar::U64)] = sig.params.as_slice() else { return None };
                let mut bindings = vec![None; sig.generics.len()];
                self.layouts.unify(pointee.ty(), ty, sig.definition, &mut bindings).ok()?;
                ty = self.layouts.view_type(sig.result, sig.definition, &bindings, 0)?;
                path.push(crate::compiler::scalar_vc::ELEMENT_METHOD | self.reads_body(sig).0);
                continue;
            }
            if let Some(index) = name.strip_prefix("#payload") {
                let index: usize = index.parse().ok()?;
                ty = *self.layouts.sum(ty)?.arms.get(index)?;
                path.push(crate::compiler::scalar_vc::ARM + index as u32);
                continue;
            }
            if let Some(method) = name.strip_prefix("#view") {
                let (home,method)=crate::compiler::spec_expand::member_scope(method);
                let owner = self.layouts.nominal(ty)?;
                let sig = self.signatures.get(&crate::compiler::methods::name(owner, method))?;
                if !sig.public && home!=Some(sig.module) && !self.may_reach(sig.module, Some(owner)) { return None; }
                let [Ty::Borrow { mutable: false, pointee }] = sig.params.as_slice() else { return None };
                let mut bindings = vec![None; sig.generics.len()];
                self.layouts.unify(pointee.ty(), ty, sig.definition, &mut bindings).ok()?;
                let substitute = |t| self.layouts.view_type(t, sig.definition, &bindings, 0);
                // A method that answers a number (`items.len()`): the number it returns, which
                // the proof reads as the field its body returns (scalar_vc `read`, `projection`).
                // It is the last step: nothing is read past a number.
                if matches!(sig.result, Ty::Unsigned(_) | Ty::I64 | Ty::Bool) {
                    path.push(crate::compiler::scalar_vc::OBSERVE_METHOD | self.reads_body(sig).0);
                    ty = sig.result;
                    continue;
                }
                ty = match sig.result {
                    Ty::Borrow { mutable: false, pointee } => { shared = true; substitute(pointee.ty())? }
                    Ty::Pointer(kind, id) => {
                        let item = substitute(self.layouts.element_layouts()[id as usize].element)?;
                        Ty::Pointer(kind, self.layouts.element_layouts().iter().position(|b| b.element == item)? as u32)
                    }
                    _ => return None,
                };
                path.push(crate::compiler::scalar_vc::VIEW_METHOD | self.reads_body(sig).0);
                continue;
            }
            if *name == "#variant" && self.layouts.sum(ty).is_some() {
                path.push(crate::compiler::scalar_vc::SUM_TAG);
                ty = Ty::U64;
                continue;
            }
            // A permission token's parts, and the cell a raw pointer designates (scalar_vc/tokens.rs).
            if name.starts_with("#token_") || *name == "#raw_index" {
                use crate::compiler::scalar_vc::{TOKEN_ID, TOKEN_START, TOKEN_LEN, TOKEN_FULL, TOKEN_CAP, TOKEN_VALUE, RAW_INDEX};
                if let Ty::Borrow { pointee: crate::compiler::logical_body::Pointee::Token(..), .. } = ty { ty = match ty { Ty::Borrow { pointee, .. } => pointee.ty(), _ => unreachable!() }; }
                let (step, part) = match (*name, ty) {
                    ("#raw_index", Ty::Pointer(..)) => (RAW_INDEX, Ty::U64),
                    ("#token_value", Ty::Token(crate::compiler::logical_body::Ghost::PointsTo, id)) => (TOKEN_VALUE, self.layouts.element_layouts()[id as usize].element),
                    ("#token_capacity", Ty::Token(crate::compiler::logical_body::Ghost::Allocation, _)) => (TOKEN_CAP, Ty::U64),
                    ("#token_id", Ty::Token(..)) => (TOKEN_ID, Ty::U64),
                    ("#token_start" | "#token_full", Ty::Token(crate::compiler::logical_body::Ghost::PointsTo | crate::compiler::logical_body::Ghost::Range | crate::compiler::logical_body::Ghost::Pool, _)) => (if *name == "#token_start" { TOKEN_START } else { TOKEN_FULL }, Ty::U64),
                    ("#token_len", Ty::Token(crate::compiler::logical_body::Ghost::Range | crate::compiler::logical_body::Ghost::Pool, _)) => (TOKEN_LEN, Ty::U64),
                    _ => return None,
                };
                path.push(step);
                ty = part;
                continue;
            }
            // An arena's chunks (scalar_vc `CHUNK_COUNT`), and the value a `Cell` holds: its
            // one field, read by name in no other way outside its file.
            if let Some(step) = match (*name, ty) {
                (_, Ty::Token(crate::compiler::logical_body::Ghost::Chunks, _)) => match *name {
                    "#chunk_count" => Some(crate::compiler::scalar_vc::CHUNK_COUNT), "#chunk_address" => Some(crate::compiler::scalar_vc::CHUNK_ADDRESS),
                    "#chunk_id" => Some(crate::compiler::scalar_vc::CHUNK_ID),
                    "#chunk_slots_id" => Some(crate::compiler::scalar_vc::CHUNK_SLOTS), "#chunk_capacity" => Some(crate::compiler::scalar_vc::CHUNK_CAP),
                    "#chunk_claimed" => Some(crate::compiler::scalar_vc::CHUNK_CLAIMED), "#chunk_used" => Some(crate::compiler::scalar_vc::CHUNK_USED), "#chunk_bound" => Some(crate::compiler::scalar_vc::CHUNK_BOUND), _ => None },
                _ => None,
            } { path.push(step); ty = Ty::U64; continue; }
            if *name == "#cell_value" {
                if !self.layouts.record_called(ty, "Cell") || self.layouts.sealed_in(ty).is_none_or(|home| !self.reach.standard(home)) { return None; }
                path.push(0);
                ty = self.layouts.get(ty)?.fields.first()?.ty;
                continue;
            }
            if matches!(*name, "#incarnation" | "#address") && matches!(ty, Ty::OwnedBox(_) | Ty::Pointer(_, _) | Ty::Allocation(_)) {
                let identity = *name == "#incarnation";
                path.push(if identity { crate::compiler::scalar_vc::BOX_ID } else { crate::compiler::scalar_vc::BOX_ADDRESS });
                ty = Ty::U64;
                continue;
            }
            let (home,name)=crate::compiler::spec_expand::member_scope(name);
            if name == "#scalar" && let Some((_,base)) = self.layouts.refinement(ty) {
                path.push(0);
                ty = base;
                continue;
            }
            if !self.sealed_reach(ty) && (home.is_none() || self.layouts.sealed_in(ty)!=home) { return None; }
            // `xs[k]`, a literal index into a fixed array, is a step of its own (scalar_vc's
            // `ELEMENT`), below the array's length.
            if let Some(k) = name.strip_prefix('[').and_then(|n| n.strip_suffix(']')).and_then(|n| n.parse::<u32>().ok()) {
                let Some(Kind::Array(element, length)) = self.layouts.get(ty).map(|a| a.kind.clone()) else { return None };
                if !length.contains(k.into()) || k >= crate::compiler::scalar_vc::ELEMENT { return None; }
                path.push(crate::compiler::scalar_vc::ELEMENT | k);
                ty = element;
                continue;
            }
            let layout = self.layouts.get(ty)?;
            if !matches!(layout.kind, Kind::Record(_)) { return None; }
            let (ordinal, field) = layout.fields.iter().enumerate().find(|(_, field)| field.name == name)?;
            path.push(ordinal as u32);
            ty = field.ty;
        }
        // A named scalar remains a record until the complete path is
        // resolved. Access to each enclosing field has already been checked.
        if let Some((_, base)) = self.layouts.refinement(ty) {
            path.push(0);
            ty = base;
        }
        matches!(ty, Ty::Unsigned(_) | Ty::I64 | Ty::Bool).then_some((path, ty))
    }
}
