use super::*;

pub(super) enum ElementIndex<'e> {
    Literal(u64),
    Expression(&'e Expr),
}

impl Context<'_> {
    /// The value of an unsigned or Bool expression.
    pub(super) fn pointer_parts(&mut self, owner: &Expr) -> Result<(Math, Math)> {
        let kind = Ty::U64;
        if matches!(owner.ty, Ty::Boxed(_) | Ty::Pointer(_, _)) && matches!(owner.kind, Value::U64(0)) {
            return Ok((Math::Literal(0), Math::Literal(0)));
        }
        let (address, incarnation) = if let Some(place) = box_place(owner) && let Some(path) = fields(place) {
            self.place(place)?;
            (self.leaf((place.root, join(&path, &[BOX_ADDRESS])), kind),
             self.leaf((place.root, join(&path, &[BOX_ID])), Ty::U64))
        } else {
            self.effects(owner)?;
            (self.fresh(kind), self.fresh(Ty::U64))
        };
        if matches!(owner.ty, Ty::OwnedBox(_) | Ty::Borrow { pointee: Pointee::OwnedBox(_), .. }) {
            self.hypotheses.push(Prop::Compare(">", address.clone(), Math::Literal(0)));
        }
        Ok((address, incarnation))
    }
    /// Recover the live allocation behind an element loan at index zero. Follow
    /// only fixed field projections of matching mutability and transparent returns.
    /// The actual storage borrow has a separate initialization and bounds proof.
    pub(super) fn shared_path(&self, e: &Expr, depth: usize) -> Option<(u32, Vec<u32>)> {
        if depth > 32 || !matches!(e.ty, Ty::Borrow { mutable: false, .. }) { return None; }
        if let Some(p) = box_place(e) {
            return p.projections.iter().all(|v| matches!(v, Projection::Field { .. })).then(|| (p.root, prefix(p)));
        }
        let Value::Call(call) = &e.kind else { return None };
        let [arg] = call.args.as_slice() else { return None };
        let (root, mut path) = self.shared_path(arg, depth + 1)?;
        let f = self.functions.get(call.definition.0 as usize)?;
        if let Some(selected) = view::direct(f) { path.extend(selected); }
        else { view::cases(self.functions, call.definition.0)?; path.push(view::FOLD + call.definition.0); }
        Some((root, path))
    }
    pub(super) fn loan_base(&self, loan: &Expr, depth: usize) -> Option<(u32, Vec<u32>)> {
        let Ty::Borrow { mutable, .. } = loan.ty else { return None };
        if depth > 32 { return None; }
        if !mutable && let Some((root, mut path)) = self.shared_path(loan, depth)
            && path.pop() == Some(BOX_VALUE) {
            return Some((root, path));
        }
        match &loan.kind {
            Value::Storage { op, receiver, index, .. } if matches!((op, mutable), (StorageOp::RefUnchecked, false) | (StorageOp::MutUnchecked, true))
                && matches!(index.kind, Value::U64(0)) => {
                let buffer = box_place(receiver)?;
                buffer.projections.iter().all(|p| matches!(p, Projection::Field { .. })).then(|| (buffer.root, prefix(buffer)))
            }
            Value::Call(call) => self.cell_loan_call(call, mutable, depth),
            _ => None,
        }
    }
    /// A getter that does nothing except reborrow cell zero of a fixed owner field.
    /// Inspect the body at each step so a wrapper that replaces the allocation cannot qualify.
    pub(super) fn cell_loan_call(&self, call: &InstanceCall, mutable: bool, depth: usize) -> Option<Key> {
        if depth > 32 || !matches!(call.result, Ty::Borrow { mutable: m, .. } if m == mutable) { return None; }
        let callee = self.functions.get(call.definition.0 as usize)?;
        let [argument] = call.args.as_slice() else { return None };
        let [Ty::Borrow { mutable: arg_mut, .. }] = callee.params.as_slice() else { return None };
        if *arg_mut != mutable { return None; }
        let [Stmt::Return(result, _, _)] = callee.body.as_slice() else { return None };
        let (0, projection) = self.loan_base(result, depth + 1)? else { return None };
        let base = box_place(argument)?;
        base.projections.iter().all(|p| matches!(p, Projection::Field { .. }))
            .then(|| (base.root, join(&prefix(base), &projection)))
    }
    /// A direct allocation and the index read by an initialized element loan.
    /// Evaluate only literals and fixed reads here: the ordinary walk still visits
    /// the loan, so interpreting an effectful index twice would be unsound.
    pub(super) fn direct_element_loan<'e>(&self, loan: &'e Expr) -> Option<(Key, ElementIndex<'e>)> {
        let Ty::Borrow { mutable, .. } = loan.ty else { return None };
        if let Some((owner, place, index)) = self.direct_element(loan, mutable) {
            return Some(((owner, prefix(place)), ElementIndex::Expression(index)));
        }
        let Value::Call(call) = &loan.kind else { return None };
        self.direct_element_call(call, mutable)
    }

    pub(super) fn direct_element_call<'e>(&self, call: &'e InstanceCall, mutable: bool) -> Option<(Key, ElementIndex<'e>)> {
        if !matches!(call.result, Ty::Borrow { mutable: actual, .. } if actual == mutable) {
            return None;
        }
        let callee = self.functions.get(call.definition.0 as usize)?;
        let [Stmt::Return(result, _, _)] = callee.body.as_slice() else { return None };
        let (0, projection, index) = self.direct_element(result, mutable)? else { return None };
        let (owner_arg, element_index) = match (call.args.as_slice(), callee.params.as_slice(), &index.kind) {
            ([owner], [Ty::Borrow { mutable: arg_mut, .. }], Value::U64(index)) if *arg_mut == mutable =>
                (owner, ElementIndex::Literal(*index)),
            ([owner, argument], [Ty::Borrow { mutable: arg_mut, .. }, Ty::U64], Value::ReadPlace(index))
                if *arg_mut == mutable && index.root == 1 && !index.pointer && index.projections.is_empty()
                    && Self::stable_index(argument) => (owner, ElementIndex::Expression(argument)),
            _ => return None,
        };
        let owner = box_place(owner_arg)?;
        owner.projections.iter().all(|p| matches!(p, Projection::Field { .. }))
            .then(|| ((owner.root, join(&prefix(owner), &prefix(projection))), element_index))
    }

    pub(super) fn element_index(&mut self, index: ElementIndex<'_>) -> Result<Math> {
        match index {
            ElementIndex::Literal(index) => Ok(Math::Literal(index)),
            ElementIndex::Expression(index) => self.number(index),
        }
    }

    fn direct_element<'e>(&self, loan: &'e Expr, mutable: bool) -> Option<(u32, &'e Place, &'e Expr)> {
        let Value::Storage { op, receiver, index, buffer, .. } = &loan.kind else { return None };
        if !self.types.buffers()[*buffer as usize].direct || !Self::stable_index(index)
            || !matches!((op, mutable), (StorageOp::RefUnchecked, false) | (StorageOp::MutUnchecked, true)) { return None; }
        let owner = box_place(receiver)?;
        owner.projections.iter().all(|p| matches!(p, Projection::Field { .. })).then_some((owner.root, owner, index))
    }

    fn stable_index(index: &Expr) -> bool {
        matches!(index.kind, Value::U64(_)) || matches!(&index.kind, Value::ReadPlace(p)
            if p.projections.iter().all(|step| matches!(step, Projection::Field { .. })))
    }

    pub(super) fn raw_index(&self, pointer: &Expr) -> Option<Math> {
        let place = box_place(pointer)?;
        let key = (place.root, join(&fields(place)?, &[RAW_INDEX]));
        if self.unfollowed(&key) { return None; }
        self.state.get(&key).cloned()
    }
    /// The incoming reference binding is immutable. A fixed field stays at the same
    /// offset in its allocation for the duration of that parameter's loan.
    pub(super) fn parameter_pointer(&mut self, loan: &Expr) -> Option<(Math, Math)> {
        let place = box_place(loan)?;
        if !matches!(self.function.params.get(place.root as usize), Some(Ty::Borrow { .. })) { return None; }
        let path = match &loan.kind {
            Value::Address(_) if place.pointer && place.projections.iter().all(|p| matches!(p, Projection::Field { .. })) => prefix(place),
            Value::ReadPlace(_) | Value::Move { .. } if !place.pointer && place.projections.is_empty() => Vec::new(),
            _ => return None,
        };
        let mut entry_word = |fields| {
            let key = (place.root, fields);
            if let Some(value) = self.entry.get(&key) { return value.clone(); }
            let value = self.fresh(Ty::U64);
            self.entry.insert(key, value.clone());
            value
        };
        Some((entry_word(join(&path, &[REFERENCE_ADDRESS])), entry_word(vec![REFERENCE_ID])))
    }
    pub(super) fn box_contents(&self, owner: &Expr) -> Vec<(Vec<u32>, Math)> {
        let Some(place) = box_place(owner) else { return Vec::new() };
        let Some(path) = fields(place) else { return Vec::new() };
        if self.lent.contains(&place.root) { return Vec::new(); }
        let inside = join(&path, &[BOX_VALUE]);
        self.state.iter().filter_map(|((root, path), value)| {
            (*root == place.root).then(|| path.strip_prefix(inside.as_slice())).flatten()
                .map(|rest| (rest.to_vec(), value.clone()))
        }).collect()
    }
    pub(super) fn forget_box_contents(&mut self, owner: &Expr) {
        if let Some(place) = box_place(owner) {
            if let Some(path) = fields(place) { self.forget(place.root, &join(&path, &[BOX_VALUE])); }
            else { self.forget(place.root, &prefix(place)); }
        } else {
            self.state.retain(|(_, path), _| !path.contains(&BOX_VALUE));
        }
    }
    pub(super) fn box_address(&mut self, owner: &Expr) -> Result<Math> { Ok(self.pointer_parts(owner)?.0) }
    pub(super) fn box_variant(&mut self, op: crate::compiler::operations::BoxOp, owner: &Expr) -> Result<Outcome> {
        let word = self.box_address(owner)?;
        let mut out = Outcome::default();
        out.facts.push((0, Prop::Compare(">", word.clone(), Math::Literal(0))));
        out.facts.push((1, equal(word, Math::Literal(0))));
        if matches!(op, crate::compiler::operations::BoxOp::Take) {
            // The emitter loads the complete initialized T before releasing the
            // allocation. Its transferred fields keep their own incarnations.
            for (path, value) in self.box_contents(owner) {
                out.values.insert((Some(0), path), value);
            }
        }
        if !matches!(op, crate::compiler::operations::BoxOp::Ref) { self.forget_box_contents(owner); }
        Ok(out)
    }
    pub(super) fn new_box(&mut self, args: &[Expr]) -> Result<Outcome> {
        self.lend(&args[0])?;
        let input = &args[1];
        let mut fields = Vec::new();
        if tracked(input.ty) {
            fields.push(((RESULT, Vec::new()), self.number(input)?));
        } else {
            self.gather(RESULT, &[], input, &mut fields, &mut None)?;
        }
        let mut out = Outcome::default();
        let word = self.fresh(Ty::U64);
        out.values.insert((Some(0), vec![BOX_ADDRESS]), word.clone());
        out.values.insert((Some(0), vec![BOX_ID]), self.fresh(Ty::U64));
        out.facts.push((0, Prop::Compare(">", word, Math::Literal(0))));
        for ((_, path), value) in fields {
            // Retain the fields of this payload, excluding cached contents of further
            // boxes. Proof state stays bounded for recursively boxed data.
            if path.contains(&BOX_VALUE) { continue; }
            // The actual constructor stores the input on success and hands the
            // whole input back on failure. A mutable loan invalidates this snapshot.
            out.values.insert((Some(0), join(&[BOX_VALUE], &path)), value.clone());
            out.values.insert((Some(1), path), value);
        }
        Ok(out)
    }
}
