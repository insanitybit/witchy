use super::*;

impl Checker<'_> {
    /// A slice element is written through the unique reference from `cell`.
    pub(super) fn slice_store(&mut self, statement: &a::Statement) -> Option<a::Statement> {
        let a::Statement::Assign { target, operation, value } = statement else { return None };
        let a::Expression::Index(receiver, index) = &target.kind else { return None };
        // An array behind a reference no name holds is written as its slice (`held_array`).
        let held = self.held_slice(receiver, true);
        if held.is_none() && !matches!(self.hint(receiver).or_else(|| self.call_hint(receiver)), Some(Ty::Borrow { pointee: Pointee::Slice(_), .. })) {
            return None;
        }
        let span = &target.span;
        let callee = a::Expr {
            kind: a::Expression::Field(held.map_or_else(|| receiver.clone(), Box::new), "cell".into()),
            span: span.clone(),
        };
        let cell = a::Expr {
            kind: a::Expression::Call(Box::new(callee), vec![(**index).clone()]),
            span: span.clone(),
        };
        let name = format!("cell#{}", span.start);
        let named = a::Expr { kind: a::Expression::Name(name.clone()), span: span.clone() };
        let mut statements = Vec::new();
        // Read the same slice before taking its unique loan, provided that moving
        // the read ahead of the target does not reorder any effects.
        fn root(e: &a::Expr) -> Option<&str> { match &e.kind { a::Expression::Name(name) => Some(name), a::Expression::Field(v, _) | a::Expression::Unary("*", v) => root(v), _ => None } }
        let value = if root(receiver).is_some_and(|name| crate::compiler::lending::mentions(value, name))
            && self.only_reads(receiver) && self.only_reads(index) && self.only_reads(value)
        {
            let early = format!("value#{}", span.start);
            statements.push(a::Statement::Bind {
                mutable: false, name: early.clone(), ty: None, value: value.clone(), proof: None,
            });
            a::Expr { kind: a::Expression::Name(early), span: value.span.clone() }
        } else {
            value.clone()
        };
        statements.push(a::Statement::Bind {
            mutable: false, name, ty: None, value: cell, proof: None,
        });
        statements.push(a::Statement::Assign {
            target: a::Expr {
                kind: a::Expression::Unary("*", Box::new(named)),
                span: span.clone(),
            },
            operation,
            value,
        });
        Some(a::Statement::Block(statements))
    }

    /// After the value of `place = value`: a value with no name made on the way (a temporary since
    /// `from`) is disposed of where the statement ends, after the write, and one whose disposal
    /// reads what it borrows may not borrow the place.
    fn unread_after_write(&self, place: u32, from: usize) -> Result<()> {
        let held = |holder: u32| self.temporaries.get(from..).unwrap_or(&[]).iter().any(|name| self.scope.get(name).is_some_and(|local| local.id == holder));
        if self.scope_kept.iter().any(|(holder, loan)| held(*holder) && self.overlaps(*loan & !UNIQUE, place)) {
            return Err(error("a value with no name borrows what is assigned, and is disposed of after the write, which reads what it borrows: bind what it gives with `let` first, and assign that"));
        }
        Ok(())
    }
    pub(super) fn assign(&mut self, out: &mut Vec<Stmt>, ending: (&mut Vec<(usize, u32)>, usize), target: &a::Expr, operation: &str, value: &a::Expr) -> Result<()> {
        // A refusal here is about the target (adversarial review round 13).
        self.at = target.span.clone();
        let rebinding = match &target.kind {
            a::Expression::Name(name) if operation == "=" => self.scope.get(name).copied().filter(|local| self.rebinds(local)).map(|local| (name.clone(), local)),
            _ => None,
        };
        if let a::Expression::Name(name) = &target.kind && self.layouts.any_immovable() && let Some(local) = self.scope.get(name).copied() && self.layouts.immovable_type(local.ty) {
            return Err(self.immovable_assigned(local.ty));
        }
        if let Some((name, local)) = rebinding { return self.rebind(out, &name, local, value); }
        self.rebind_here = false;
        let place = self.place(target)?;
        // A `!Move` value is never assigned over: the old one would be moved out of its place.
        if self.layouts.any_immovable() && self.layouts.immovable_type(place.ty) { return Err(self.immovable_assigned(place.ty)); }
        // A field is written beside loans of the value's other fields (adversarial
        // review round 13); the whole value, or a field it is part of, still conflicts.
        let id = self.loan_id(&place);
        // `n = *r + n` with this the last use of `r: &n`: the write is made once the value is
        // worked out, and `r` is read by nothing from there.
        let lent = self.access(id, true);
        let temporaries = self.temporaries.len();
        if !place.mutable {
            // Through a shared reference (`*x = v` where `x: &T`, as `for x in v` lends):
            // no `let mut` mends that.
            let mut root = target;
            while let a::Expression::Field(inner, _) | a::Expression::Index(inner, _) = &root.kind { root = inner; }
            // Written `*x` or by the name alone (`x.field`, read through): the same refusal.
            let named = match &root.kind { a::Expression::Unary("*", inner) => match &inner.kind { a::Expression::Name(n) => Some(n), _ => None }, a::Expression::Name(n) => Some(n), _ => None };
            if let Some(name) = named
                && matches!(self.scope.get(name).map(|l| l.ty), Some(Ty::Borrow { mutable: false, .. })) {
                return Err(error(format!("assignment requires a mutable root or unique referent: `{name}` is a shared reference (`&`), and nothing is written through one; a `for` lends `&mut` elements as `for {name} in &mut container` (`&mut *v` for a `&mut` parameter)")));
            }
            return Err(error("assignment requires a mutable root or unique referent: a `let` is never changed; declare it with `let mut` (or pass `&mut` to change a caller's value)"));
        }
        if operation == "=" && !self.modelled() && self.standing_inline(&place) {
            self.standing_borrowed(&place)?;
            lent?;
            self.available(&place)?;
            let (mark, temporaries) = (self.carried.len(), self.temporaries.len());
            let written = value;
            let value = self.expect(value, place.ty)?;
            self.unread_after_write(id, temporaries)?;
            // What is named last here ends with what it gives.
            let (watch, index) = ending;
            self.finish_operands(watch, index, &[target]);
            self.standing_tied(&place, mark)?;
            self.standing_emptied(target, &place, matches!(&written.kind, a::Expression::Name(n) if n == "None" && !self.scope.contains_key(n)));
            out.push(Stmt::StorePlace(self.check_site(), place, None, value));
            return Ok(());
        }
        // A generator's step puts a local it keeps back in its field (`KEPT`), which no program
        // names: checking the body as written found that what it borrows is outside the
        // generator, given by its caller for as long as the generator lives (OWNERSHIP-DESIGN §8).
        let kept = matches!(&target.kind, a::Expression::Field(_, field) if field.starts_with(crate::parser::generator::KEPT));
        // A whole local that holds `&` references is given new loans in place of its old ones
        // (`rebind`, above). One whose disposal reads what it borrows, or one in a function
        // with a contract, is not: it may be given a new value only one that borrows from what
        // it already borrows, so its loans never change.
        let lends = self.layouts.lends(place.ty);
        let whole = matches!(place.ty, Ty::Aggregate(_)) && place.projections.is_empty() && !place.pointer
            && !self.layouts.lends_unique(place.ty) && operation == "=" && !self.modelled();
        // A part of a value, or a value reached through a reference, that holds references: what
        // is written there joins the loans of what it is written into (`write_into`), and through
        // a reference into what a parameter points at it must be what that place may hold.
        let written_into = lends && !whole && !kept;
        let rebound = lends && whole && !kept;
        if written_into {
            // A value of a generic associated type (`I.Item` of a `LendingIterator`) may be a
            // reference itself.
            if self.layouts.borrowed_parameter(place.ty) { return Err(error("a value of a generic associated type (`I.Item` of a `LendingIterator`) is bound once with `let`, as a reference is; it cannot be assigned")); }
            // A proof reads a reference as the value it points at, so a function with a contract
            // never changes one. A `&mut` given in place of another joins it as a `&` does: what
            // the old one lent stays lent, which is only stricter.
            if self.modelled() || operation != "=" { return Err(error("a reference is bound once with `let`; it cannot be assigned")); }
        }
        self.unsealed_write(&place, false)?;
        if self.layouts.properties(place.ty).copy { self.available(&place)?; }
        let mark = self.carried.len();
        let written = value.span.clone();
        self.parted = None;
        let value = self.expect(value, place.ty)?;
        self.unread_after_write(id, temporaries)?;
        if let Err(refused) = lent {
            if self.modelled() { return Err(refused); }
            let (watch, index) = ending;
            // A number carries none of what was read to work it out. (A value with no name made on
            // the way is disposed of after the write, and may read what it borrows.)
            if !self.layouts.carries(place.ty) && self.temporaries.len() == temporaries {
                let read = self.carried.split_off(mark.min(self.carried.len()));
                self.release(&read);
            }
            self.finish_operands(watch, index, &[target]);
            self.access(id, true).map_err(|_| refused)?;
        }
        if written_into { let written: Vec<u32> = self.carried[mark..].to_vec(); if self.write_into(&place, &value, &written)? { super::super::core_emit::record_grown(&target.span, 0); } }
        // A value of a type parameter (or a record of one) assigned another: the name keeps
        // what either borrowed. (A value that holds references has joined it in `write_into`.)
        if !rebound && !written_into && !kept && !place.pointer && self.layouts.carries(place.ty) && self.carried.len() > mark {
            let added: Vec<u32> = self.carried[mark..].to_vec();
            self.lend_again(&added);
            let held = self.holds.entry(place.root).or_default();
            for root in added { if !held.loans.contains(&root) { held.loans.push(root); } }
            held.positions = None;
            held.through = None;
            held.variants = None;
            // A holder given loans: a join, which branches and loops merge (`joins`).
            self.joins += 1;
        }
        if rebound {
            let held = self.holds.get(&place.root).cloned().unwrap_or_default();
            if self.carried[mark..].iter().any(|root| root & UNIQUE != 0 || !held.loans.iter().any(|kept| kept & !UNIQUE == *root)) {
                return Err(error("a record that holds a reference is assigned only a value that borrows from what it already borrows: bind the new value with `let`"));
            }
            // And of a type with several lifetimes, at each of them (§4.1): a field read later
            // takes only its position's loans.
            if let Some(old) = &held.positions {
                let new = match self.parted.take() { Some((at, h)) if at == written && same_loans(&h.loans, &self.carried[mark..]) => h.positions, _ => None };
                let fits = match new {
                    Some(new) => new.len() == old.len() && new.iter().zip(old).all(|(n, o)| n.iter().all(|loan| o.contains(loan))),
                    None => self.carried[mark..].iter().all(|loan| old.iter().all(|o| o.contains(loan))),
                };
                if !fits { return Err(error("a record with several lifetime parameters is assigned only a value that borrows, at each of them, from what it already borrows there: bind the new value with `let`")); }
            }
        }
        if place.ty == Ty::F64 && matches!(operation, "+=" | "-=") {
            let quiet = place.projections.iter().all(|step| match step { Projection::Field { .. } => true, Projection::Index { value, .. } => matches!(value.kind, Value::U64(_) | Value::ReadPlace(_)) });
            if !quiet { return Err(error("`+=` on an F64 element needs an index that is a name or a number: write `place = place + value`")); }
            let old = Expr { ty: Ty::F64, kind: Value::ReadPlace(place.clone()) };
            let (_, kind) = self.float(if operation == "+=" { crate::compiler::logical_body::Float::Add } else { crate::compiler::logical_body::Float::Sub }, vec![old, value])?;
            out.push(Stmt::StorePlace(self.check_site(), place, None, Expr { ty: Ty::F64, kind }));
            return Ok(());
        }
        if place.ty == Ty::I64 && matches!(operation, "+=" | "-=") {
            // The place is read again for the old value, so reaching it must do nothing else.
            let quiet = place.projections.iter().all(|step| match step { Projection::Field { .. } => true, Projection::Index { value, .. } => matches!(value.kind, Value::U64(_) | Value::ReadPlace(_)) });
            if !quiet { return Err(error("`+=` on an I64 element needs an index that is a name or a number: write `place = place + value`")); }
            let old = Expr { ty: Ty::I64, kind: Value::ReadPlace(place.clone()) };
            let (_, kind) = self.signed(if operation == "+=" { Signed::Add } else { Signed::Sub }, vec![old, value])?;
            out.push(Stmt::StorePlace(self.check_site(), place, None, Expr { ty: Ty::I64, kind }));
            return Ok(());
        }
        // A value that is never copied but may be dropped where it stands (an `Option<&mut T>`) is
        // written over in a part of a value as a `&mut` is: nothing there has to be disposed of.
        let dropped = operation == "=" && (place.pointer || !place.projections.is_empty()) && self.layouts.properties(place.ty).implicit_discard;
        if !self.layouts.properties(place.ty).copy && !matches!(place.ty, Ty::Borrow { .. }) && !dropped {
            if operation == "=" && (place.pointer || !place.projections.is_empty()) {
                out.extend(self.vacant_assign(target, &place, value)?);
                return Ok(());
            }
            if place.pointer || !place.projections.is_empty() || operation != "=" {
                return Err(error("owned replacement requires a mutable local slot"));
            }
            self.flow.reinitialize(place.identity, self.layouts.properties(place.ty).implicit_discard)?; // ONLY after checked RHS succeeds
            out.push(Stmt::Replace(place.identity, place, value));
            return Ok(());
        }
        // RHS evaluation may consume the enclosing owner even when
        // this projected field is Copy. The final store still needs it.
        self.available(&place)?;
        let operation = match operation {
            "=" => None,
            "+=" | "-=" if matches!(place.ty, Ty::Unsigned(_)) => Some(
                if operation == "+=" { Binary::Add } else { Binary::Sub }),
            _ => return Err(error("unsupported place compound assignment")),
        };
        // The step of a counting `for` (iteration.rs): its own counter, by itself.
        if let a::Expression::Name(n) = &target.kind && ((n.starts_with("for#") && n.ends_with(crate::compiler::iteration::STEP)) || self.guarded.contains(n))
            && matches!(operation, Some(Binary::Add)) && place.projections.is_empty() && !place.pointer && matches!(value.kind, Value::U64(1)) {
            self.steps.insert(place.root);
        }
        out.push(Stmt::StorePlace(self.check_site(), place, operation, value));
        Ok(())
    }
    /// `name = value` of a local that `rebinds`: the local's loans become the value's (strong
    /// update). Where the local belongs to the block being checked (`rebind_here`), its old loans
    /// end unless something else holds them; a local of a block around this one, assigned in a
    /// branch or a loop's body, keeps both (the union the paths meet with). Through a local that
    /// holds a reference, what was reborrowed through it (a loan on the local itself) is about
    /// the referent it held before: those loans end, and every holder of one holds the local's
    /// own loans too (`borrow`, `inherit`), which keep that referent lent.
    fn rebind(&mut self, out: &mut Vec<Stmt>, name: &str, local: Local, value: &a::Expr) -> Result<()> {
        let own = std::mem::take(&mut self.rebind_here);
        if !local.mutable {
            return Err(error(format!("assignment requires a mutable root or unique referent: `{name}` is bound with `let`, which is never changed; declare it with `let mut`")));
        }
        let reference = matches!(local.ty, Ty::Borrow { .. });
        // A record's own storage may be lent (`&record`, `&mut record.count`): that conflicts.
        // A reference may also have its own slot lent. Ordinary reborrows
        // through an unaddressed cursor still allow a strong update.
        let place = Place { root: local.id, identity: local.id, root_ty: local.ty, ty: local.ty, pointer: false, mutable: true, projections: Vec::new() };
        if !reference || self.addressed.contains(&local.id) { let id = self.loan_id(&place); self.access(id, true)?; }
        let mark = self.carried.len();
        let written = value.span.clone();
        self.parted = None;
        self.reread = None;
        let temporaries = self.temporaries.len();
        let value = self.expect(value, local.ty)?;
        let inner = if reference { self.reread_of(&written, value.ty) } else { None };
        let id = self.loan_id(&place);
        self.unread_after_write(id, temporaries)?;
        let mark = mark.min(self.carried.len());
        if reference { self.kill_through(local.id); }
        let mark = mark.min(self.carried.len());
        let given: Vec<u32> = self.carried[mark..].to_vec();
        let positions = match self.parted.take() { Some((at, held)) if at == written && same_loans(&held.loans, &given) => held.positions, _ => None };
        let through = inner.map(|inner| self.known_inner(&given, inner));
        let alive = self.holds.contains_key(&local.id);
        if own && !alive {
            // Not in use since its last read: bound afresh, as a `let` is.
            self.bound = Some((name.to_string(), local.id));
            if positions.is_some() { self.pending_parts = Some((local.id, Held { loans: given, variants: None, positions, through: None })); }
            if let Some(through) = through { self.pending_through = Some((local.id, through)); }
        } else if own {
            self.drop_holder(local.id);
            self.lend_again(&given);
            self.holds.insert(local.id, Held { loans: given, variants: None, positions, through });
        } else {
            let held = self.holds.entry(local.id).or_default();
            let added: Vec<u32> = given.into_iter().filter(|loan| !held.loans.contains(loan)).collect();
            held.loans.extend(added.iter().copied());
            held.positions = None;
            held.through = None;
            held.variants = None;
            self.lend_again(&added);
        }
        self.joins += 1;
        let properties = self.layouts.properties(local.ty);
        if !properties.copy && self.flow.held(local.id).is_some() { self.flow.reinitialize(local.id, properties.implicit_discard)?; }
        // A reference local is set as a `let` sets it; a record or sum is stored to its place,
        // as before (an owner one replaced).
        out.push(if reference { Stmt::Set(local.id, value) } else if properties.copy { Stmt::StorePlace(self.check_site(), place, None, value) } else { Stmt::Replace(local.id, place, value) });
        Ok(())
    }
}
