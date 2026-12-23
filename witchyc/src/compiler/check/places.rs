use super::invariants::{invariant_free_field, invariant_observes_field};
use super::diagnostics::{distance, unknown_field};
use super::*;

impl Checker<'_> {
    /// A `&mut` reference that outlives the expression must not reach inside a sealed type:
    /// the writes made through it later are not seen by the proof that keeps the invariant.
    ///
    /// One case is no such write. In the type's own file, in a function whose proof over numbers
    /// covers the invariant (`scalar_invariant`), a reference into a field that no invariant of
    /// the type reads (`invariant_free_field`) can change nothing an invariant reads: a reference
    /// to a field reaches that field's storage and what it owns, never a sibling field. So the
    /// invariant holds whenever it held before, however long the reference lives and whoever
    /// holds it. The function's proof forgets what is under that field from the lend on, and
    /// nothing else (scalar_vc `lend_under`).
    ///
    /// A second case, for a reference a call keeps (`called`): `(*ring).slots.at_mut(i)` where
    /// the invariants read `slots` only through methods that answer a number (`slots.len()`),
    /// the field being one step from the value. The proof over numbers reads such a method as
    /// the field its body returns, and at the call it forgets, for good, every field of
    /// `slots` the result's references can reach by the callee's signature (scalar_vc `call`,
    /// `Types::unreachable_scalar_fields`). What it keeps is what the callee's `ensures` said
    /// and no later write through the result can change. So an invariant over `slots.len()`
    /// is shown at each return from facts that are still true, or not shown at all.
    pub(super) fn lasting(&self, place: &Place, called: bool) -> Result<()> {
        let mut ty = match place.root_ty { Ty::Borrow { pointee, .. } => pointee.ty(), ty => ty };
        let direct = place.projections.len() == 1;
        for projection in &place.projections {
            // In the type's own file, with no invariant to keep, the fields are the file's to write
            // and to lend.
            if !self.sealed_reach(ty) {
                return Err(error("a `&mut` reference into a field of a sealed type cannot be kept or returned outside its file, or at all if the type has an invariant"));
            }
            if let Some((_, clauses)) = self.layouts.invariants(ty) {
                let free = match projection {
                    Projection::Field { ordinal } => self.scalar_invariant(ty)
                        && self.layouts.get(ty).and_then(|layout| layout.fields.get(*ordinal as usize)).is_some_and(|field| invariant_free_field(clauses, &field.name)
                            || (called && direct && invariant_observes_field(clauses, &field.name))),
                    Projection::Index { .. } => false,
                };
                if !free {
                    return Err(error("a `&mut` reference into a field of a sealed type cannot be kept or returned outside its file, or at all if the type has an invariant: unless, in the type's own file and in a function proved over numbers, no invariant of the type reads that field"));
                }
            }
            let Some(layout) = self.layouts.get(ty) else { break };
            ty = projection.result_type(layout);
        }
        Ok(())
    }
    /// `access` to write a place whole, of loan `root`. A reference in a part of a local is given
    /// another beside what was lent through the old one (`let r = &mut c.item.n`, `c.item = &mut
    /// o`): that is about what the old one pointed at, which its holder keeps lent for itself.
    pub(super) fn access_replacing(&self, place: &Place, root: u32) -> Result<()> {
        if matches!(place.ty, Ty::Borrow { .. }) && !place.pointer && place.identity == place.root && place.root >= self.parameters
            && place.projections.iter().all(|step| matches!(step, Projection::Field { .. })) && self.layouts.view(place.root_ty) {
            let path = self.decode(root).1;
            let behind = |loan: u32| { let (_, at) = self.decode(loan); at.starts_with(path) && at.get(path.len()) != Some(&VIEW_ITSELF) };
            let kept = self.scope_kept.iter().any(|(holder, loan)| !self.flow.gone(*holder) && self.overlaps(*loan, root));
            if !kept && self.loans.iter().all(|(loan, count)| *count == (0, 0) || !self.overlaps(*loan, root) || behind(*loan)) { return Ok(()); }
        }
        self.access(root, true)
    }
    pub(super) fn access(&self, root: u32, write: bool) -> Result<()> {
        let (mut shared, mut unique) = self.related(root);
        // Its own disposal: the loans it holds on itself (elements of an arena that point at one
        // another, joined into it by `alloc`) end with it, where the disposal follows no
        // reference. One that may is refused: it could read an element already disposed of.
        // (A parameter's loan on itself stands for what its caller's value borrows: a value
        // that holds loans on itself is never handed on, which takes it whole.)
        if self.disposing == Some(root) && root >= self.parameters && let Some(held) = self.holds.get(&root) {
            let own: Vec<u32> = held.loans.iter().copied().filter(|loan| self.overlaps(*loan & !UNIQUE, root)).collect();
            if !own.is_empty() {
                let ty = self.locals[root as usize].ty;
                if let Some(path) = self.layouts.disposal_follows(ty) {
                    let name = self.local_name(root).unwrap_or_else(|| "this value".into());
                    let shown = self.layouts.type_name(ty).unwrap_or_else(|_| name.clone());
                    let path = path.iter().map(|step| format!("`{step}`")).collect::<Vec<_>>().join(" to ");
                    return Err(error(format!("`{name}` holds references into itself, and disposing of it may follow one: the disposal of `{shown}` reaches {path}, whose `discard` is written by hand (or not known here) and may read a reference into `{name}`, to a value already disposed of. Give that type a derived disposal, which never follows a reference, or keep what its references point at outside `{name}`")));
                }
                for loan in own { if loan & UNIQUE != 0 { unique = unique.saturating_sub(1); } else { shared = shared.saturating_sub(1); } }
            }
        }
        {
            if unique != 0 || (write && shared != 0) {
                if let Some(scope) = self.lent_to_work(root) { return Err(error(format!("this value is lent to work of {scope} until that scope ends: it is not changed, moved or lent `&mut` meanwhile"))); }
                let held = self.kept(root);
                return Err(error(if held { format!("this value is lent: a reference into it is still in use{}", self.lent_to_disposal(root)) } else { "root access conflicts with an active call-argument loan".into() }));
            }
        }
        Ok(())
    }
    pub(super) fn borrowed(&self, expr: &a::Expr) -> Result<Local> {
        if let a::Expression::Name(name) = &expr.kind {
            if let Some(local) = self.scope.get(name) {
                if matches!(local.ty, Ty::Borrow { .. }) { return Ok(*local); }
            }
        }
        Err(error(match &expr.kind {
            // `*(&n)`: written through, only `&mut` lends a place to write; read, it is `n`.
            a::Expression::Unary("&", _) => "`*(&place)` is the place itself, and nothing is written through `&`: write the place, or lend it with `&mut`",
            a::Expression::Name(name) if self.scope.contains_key(name) => "`*` reads through a reference, and this local holds a value, not a reference: use the name itself",
            _ => "`*` reads through a reference held in a name or parameter: bind the reference first (`let r = ...`), then `*r`",
        }))
    }
    pub(super) fn buffer_argument(&self, expr: &a::Expr) -> Result<u32> {
        let ty = match &expr.kind {
            a::Expression::Name(name) => match self.scope.get(name).map(|local| local.ty) {
                Some(Ty::Borrow { pointee: Pointee::Allocation(id), .. }) => Some(Ty::Allocation(id)), _ => None },
            a::Expression::Unary("&" | "&mut", value) => self.hint(value), _ => None,
        };
        if let Some(Ty::Allocation(id)) = ty { Ok(id) } else { Err(error("typed storage requires an Allocation reference")) }
    }
    /// Only a fixed interface can introduce erasure. Keep the source
    /// expression intact as the payload, so its loans and effects are
    /// checked exactly once in operand order.
    fn dynamic_argument(&mut self, expr: &a::Expr, expected: Ty) -> Result<Option<a::Expr>> {
        let Ty::Borrow { mutable, pointee } = expected else { return Ok(None); };
        let ty = pointee.ty();
        if !matches!(ty, Ty::Sum(_)) || !self.layouts.nominal(ty).is_some_and(|n| n.starts_with("Dyn#")) { return Ok(None); }
        let owner = match &expr.kind {
            a::Expression::Unary("&" | "&mut", place) => self.hint(place).or_else(|| self.call_hint(place)),
            _ => match self.hint(expr) {
                Some(Ty::Borrow { pointee, .. }) => Some(pointee.ty()),
                _ => None,
            },
        };
        let Some(owner) = owner else { return Ok(None); };
        if owner == ty { return Ok(None); }
        if self.layouts.authority_in(owner, 0) || self.layouts.mentions_brand(owner, 0) || self.layouts.immovable_type(owner) {
            return Err(error("a dynamic view cannot hide authority, a scoped brand or a self loan"));
        }
        let sum = self.layouts.sum(ty).unwrap();
        let Some(i) = sum.arms.iter().position(|t| matches!(t, Ty::Borrow { pointee, .. } if pointee.ty() == owner)) else {
            return Err(error("the borrowed type has no matching implementation of this dynamic interface"));
        };
        let at = |kind| a::Expr { kind, span: expr.span.clone() };
        let tag = at(a::Expression::Name(sum.names[i].clone()));
        let payload = at(a::Expression::Call(Box::new(tag), vec![expr.clone()]));
        Ok(Some(at(a::Expression::Unary(if mutable { "&mut" } else { "&" }, Box::new(payload)))))
    }

    /// A named view needs storage for its tag throughout the binding's
    /// lifetime. Keep the payload loans on the binding itself, together
    /// with the loan of the tag. A return cannot carry the local slot.
    pub(super) fn view_binding(&mut self, expr: &a::Expr, expected: Ty, out: &mut Vec<Stmt>) -> Result<Option<Expr>> {
        let Ty::Borrow { mutable, pointee } = expected else { return Ok(None); };
        let Some(view) = self.dynamic_argument(expr, expected)? else { return Ok(None); };
        let a::Expression::Unary(_, payload) = view.kind else { unreachable!() };
        let ty = pointee.ty();
        let init = self.expect(&payload, ty)?;
        if !self.layouts.properties(ty).implicit_discard {
            return Err(error("a dynamic view holds only a borrow"));
        }
        let local = self.new_local(ty, mutable, None)?;
        out.push(Stmt::Set(local.id, init));
        self.addressed.insert(local.id);
        self.loan(local.id, mutable)?;
        self.carried.push(if mutable { local.id | UNIQUE } else { local.id });
        let place = Place { root: local.id, identity: local.id, root_ty: ty, ty, pointer: false, mutable, projections: Vec::new() };
        Ok(Some(Expr { ty: expected, kind: Value::Address(place) }))
    }

    pub(super) fn argument(&mut self, expr: &a::Expr, expected: Ty) -> Result<Expr> {
        let view = self.dynamic_argument(expr, expected)?;
        let expr = view.as_ref().unwrap_or(expr);
        if let Some(inner) = self.collapsed(expr, Some(expected)) { return self.argument(inner, expected); }
        if Self::past_index(expr) && let Some(lent) = self.lent_through_element(expr)? { return self.argument(&lent, expected); }
        // `see(all[i])` of an element that is a `&mut`: lent on, as a field that is one is.
        if matches!(expr.kind, a::Expression::Index(..)) && let Ty::Borrow { mutable, pointee } = expected && !matches!(pointee.ty(), Ty::Borrow { .. }) {
            let at = |kind| a::Expr { kind, span: expr.span.clone() };
            let lent = at(a::Expression::Unary(if mutable { "&mut" } else { "&" }, Box::new(at(a::Expression::Unary("*", Box::new(expr.clone()))))));
            if let Some(lent) = self.lent_through_element(&lent)? { return self.argument(&lent, expected); }
        }
        if let Some(text) = self.text_as_str(expr, expected) { return self.expr_inner(&text, Some(expected)); }
        // `console.line("x ${n}")`: a format where a `&str` is expected; said as `expect` says it.
        if Some(expected) == self.layouts.known_str_borrow() && matches!(&expr.kind, a::Expression::Call(callee, _) if matches!(&callee.kind, a::Expression::Name(n) if n.starts_with("Format#"))) {
            return self.expect(expr, expected);
        }
        let brief = std::mem::take(&mut self.brief_lend);
        let Ty::Borrow { mutable, pointee } = expected else { return self.expect(expr, expected); };
        self.count()?;
        // Only a fixed shared target can request a projection. No
        // conversion participates in generic inference or impl selection.
        let projection = match &expr.kind {
            a::Expression::Unary("&", receiver) if !mutable => match &receiver.kind {
                a::Expression::Name(n) => self.scope.get(n).map(|l| (receiver.as_ref(), l.ty)),
                _ => None,
            },
            a::Expression::Name(name) if !mutable => self.scope.get(name).and_then(|local| match local.ty {
                Ty::Borrow { pointee: from, .. } if from != pointee => Some((expr, from.ty())),
                _ => None,
            }),
            _ => None,
        };
        if let Some((receiver, owner)) = projection
            && owner != pointee.ty()
        {
            let fits = match owner {
                Ty::OwnedBox(id) => self.layouts.element_layouts()[id as usize].element == pointee.ty(),
                _ if self.layouts.nominal(owner) == Some("String") => Some(expected) == self.layouts.known_str_borrow(),
                _ if self.layouts.nominal(owner) == Some("Vec") => matches!(pointee, Pointee::Slice(id)
                    if !self.layouts.is_str(id) && self.layouts.record_argument(owner, "T") == Some(self.layouts.slice_element(id))),
                _ => false,
            };
            if fits && self.stable_deref(owner) {
                let method = a::Expr { kind: a::Expression::Field(Box::new(receiver.clone()), "deref".into()), span: expr.span.clone() };
                let call = a::Expr { kind: a::Expression::Call(Box::new(method), Vec::new()), span: expr.span.clone() };
                if let Some(value) = self.deref_call(&call, Some(expected))? {
                    if value.ty != expected { return Err(error("incompatible shared projection")); }
                    return Ok(value);
                }
            }
        }
        if !mutable && matches!(expr.kind, a::Expression::Unary("*", _)) && self.hint(expr) == Some(expected) {
            return self.expr_expected(expr, Some(expected));
        }
        // A shared reference copied from a record or fixed array keeps
        // the aggregate's loans. Check the read (and its index) once.
        if !mutable && matches!(expr.kind, a::Expression::Field(..) | a::Expression::Index(..))
            && self.hint(expr) == Some(expected) {
            return self.expect(expr, expected);
        }
        // A `&mut` held in a record, given where a reference is expected (`self.buffer.len()`,
        // `&mut *cursor.buffer`): reborrowed, not moved out (stage 5).
        if let Some(field) = self.held_unique(expr) { return self.reborrow_field(field, expected, mutable, &[]); }
        // A slice is passed as the two-word value it is (a slice local, or `all.part(1, 4)`),
        // keeping the loans it carries (docs/design-slices.md).
        if let Pointee::Slice(id) = pointee {
            // `&*s` or `&mut *s` of a slice is `s` itself, lent again (it re-entered here forever:
            // a review found it, a compiler stack overflow). `&` of any other slice place is
            // not a way to make one.
            // `&array` or `&mut array` where a slice is expected is the whole array's slice,
            // `array.slice()` or `array.slice_mut()`: its length is the array's.
            let whole;
            let expr = match &expr.kind {
                a::Expression::Unary(lend @ ("&" | "&mut"), inner) => match &inner.kind {
                    a::Expression::Unary("*", slice) => slice.as_ref(),
                    _ if self.infer_hint(inner, None, 0, &mut 0).ok().flatten().and_then(|t| self.layouts.get(t)).is_some_and(|layout| matches!(layout.kind, Kind::Array(..))) => {
                        let method = if *lend == "&mut" { "slice_mut" } else { "slice" };
                        whole = a::Expr { kind: a::Expression::Call(Box::new(a::Expr { kind: a::Expression::Field(inner.clone(), method.into()), span: expr.span.clone() }), Vec::new()), span: expr.span.clone() };
                        &whole
                    }
                    _ => return Err(error("a slice is made with `.slice()` of an array, `.as_slice()` of a Vec or `.part(from, to)` of a slice, not with `&`")),
                },
                _ => expr,
            };
            // A `&mut [T]` given where a `&[T]` is wanted is lent shared, so it may be given twice.
            if !mutable && let a::Expression::Name(name) = &expr.kind && let Some(local) = self.scope.get(name).copied()
                && local.ty == (Ty::Borrow { mutable: true, pointee }) && !self.modelled() {
                self.loan(local.id, false)?;
                self.carried.push(local.id);
                if local.id >= self.parameters { self.inherit(local.id); }
                return Ok(Expr { ty: expected, kind: Value::ReadPlace(Place { root: local.id, identity: local.id, root_ty: local.ty, ty: local.ty, pointer: false, mutable: false, projections: Vec::new() }) });
            }
            let value = self.expr_expected(expr, self.layouts.is_str(id).then_some(expected))?;
            if value.ty != expected && !(value.ty == Ty::Borrow { mutable: true, pointee } && !mutable) && !self.same_array(value.ty, expected) {
                let given = match value.ty { Ty::Borrow { pointee, .. } => pointee.ty(), other => other };
                return Err(self.borrow_mismatch(given, pointee.ty(), mutable, given == pointee.ty()));
            }
            return Ok(Expr { ty: expected, kind: value.kind });
        }
        // `&v[i]` of a container: its `cell` call, lent as any call's reference is.
        let celled = self.celled(expr)?;
        let expr = celled.as_ref().unwrap_or(expr);
        // So is a reference a call makes (`tasks.cell(i)`), keeping the loans it carries until
        // the call it is given to ends. A function proved by a model borrows named values only.
        if matches!(expr.kind, a::Expression::Call(..)) && !self.modelled() {
            let value = self.expr(expr)?;
            if value.ty != expected && !(value.ty == Ty::Borrow { mutable: true, pointee } && !mutable) && !self.same_array(value.ty, expected) {
                let given = match value.ty { Ty::Borrow { pointee, .. } => pointee.ty(), other => other };
                return Err(self.borrow_mismatch(given, pointee.ty(), mutable, given == pointee.ty()));
            }
            return Ok(Expr { ty: expected, kind: value.kind });
        }
        if let a::Expression::Unary(op @ ("&" | "&mut"), target) = &expr.kind && (*op == "&mut") == mutable && matches!(target.kind, a::Expression::Field(..))
            && let Some(part) = self.lent_part(target, expected, &expr.span)? { return Ok(part); }
        // An argument bound ahead of an `if` or `?` in a later one (early_exit's `spill`) is read
        // as `move ?spill...`: a reference given on by its hidden name, as the name it was.
        let unspilled;
        let expr = match &expr.kind {
            a::Expression::Unary("move", inner) if matches!(&inner.kind, a::Expression::Name(n) if n.starts_with("?spill")) => { unspilled = (**inner).clone(); &unspilled }
            _ => expr,
        };
        let place = match &expr.kind {
            a::Expression::Name(_) => self.borrowed_place(expr)?,
            // A variant that holds nothing is a value, though it is written as a name.
            a::Expression::Unary(op @ ("&" | "&mut"), target) if (*op == "&mut") == mutable && (!Self::place_syntax(target)
                || matches!(&target.kind, a::Expression::Name(name) if !self.scope.contains_key(name) && self.layouts.has_variant(name))) => {
                // A temporary: it gets a local of its own for the reference to point at.
                if self.modelled() { return Err(error("a function with a contract borrows named values only: bind the value with `let` first")); }
                let mark = self.carried.len();
                let value = self.expect(target, pointee.ty())?;
                let properties = self.layouts.properties(value.ty);
                let owner = !properties.copy && !(view.is_some() && properties.implicit_discard);
                if owner && !self.droppable(value.ty) {
                    return Err(error("a borrowed temporary that must be ended by a call is bound with `let` first, so that it can be"));
                }
                let local = self.new_local(value.ty, mutable, None)?;
                // What a call writes there is held by no name. Nothing reads it again but a
                // disposal, after the statement's other parts may have written what it borrows.
                if mutable && self.disposal_reads(local.id) {
                    return Err(error("a value with no name whose disposal reads what it borrows is not lent `&mut`, which could give it something else to borrow: bind it with `let mut` first"));
                }
                if owner {
                    let name = format!("?temporary{}", local.id);
                    self.scope.insert(name.clone(), local);
                    self.temporaries.push(name);
                    // An owner that borrows is disposed of where its statement ends, after any
                    // block the statement holds has run, and the disposal reads what it
                    // borrows: that stays lent while the temporary is held.
                    if self.disposal_reads(local.id) {
                        let lent = self.carried[mark.min(self.carried.len())..].to_vec();
                        if lent.iter().any(|root| root & UNIQUE != 0) {
                            return Err(error("a borrowed temporary that keeps a `&mut` loan is bound with `let` first"));
                        }
                        for root in lent { if !self.scope_kept.contains(&(local.id, root)) { self.scope_kept.push((local.id, root)); } }
                    }
                } else { self.lent_copies.push(local.id); }
                self.addressed.insert(local.id);
                // One that a call may write holds what it is made of and what is written there, as
                // a name would (`held_to_places`), until its statement ends.
                if mutable && self.layouts.lends(value.ty) {
                    let lent = self.carried[mark.min(self.carried.len())..].to_vec();
                    self.lend_again(&lent);
                    // The holder's, past the end of the call they were taken for (`keep`).
                    self.joined.extend(&lent);
                    self.holds.insert(local.id, Held::whole(lent));
                }
                self.loan(local.id, mutable)?;
                let place = Place { root: local.id, identity: local.id, root_ty: value.ty, ty: value.ty, pointer: false, mutable, projections: Vec::new() };
                return Ok(Expr { ty: expected, kind: Value::Stored(place, Box::new(value)) });
            }
            a::Expression::Unary(op @ ("&" | "&mut"), target) => {
                if (*op == "&mut") != mutable { return Err(error("borrow argument mutability mismatch")); }
                // Address the binding itself only for an explicit borrow of a slot.
                // Ordinary parameter forwarding still reborrows the target.
                if let a::Expression::Name(name) = &target.kind
                    && let Some(local) = self.scope.get(name)
                    && matches!(local.ty, Ty::Borrow { .. }) && pointee.ty() == local.ty
                {
                    Place { root: local.id, identity: local.id, root_ty: local.ty,
                        ty: local.ty, pointer: false, mutable: local.mutable, projections: Vec::new() }
                } else { self.place(target)? }
            }
            _ => return Err(error("borrow arguments require temporary references or parameter reborrows")),
        };
        // A full `Dir` lent where a `Dir<Read>` or `Dir<Write>` is wanted: the same handle, fewer rights.
        let narrowed = !mutable && crate::compiler::host::narrows(place.ty, pointee.ty());
        if let (Ty::Host(given), Ty::Host(wanted)) = (place.ty, pointee.ty()) && given != wanted && !narrowed {
            return Err(Diagnostic::new("W0401", expr.span.clone(), format!("a {} is not a {}: a capability gives up rights, never gains them", given.name(), wanted.name())));
        }
        if (place.ty != pointee.ty() && !narrowed && !self.same_array(place.ty, pointee.ty())) || (mutable && !place.mutable) {
            return Err(self.borrow_mismatch(place.ty, pointee.ty(), mutable, place.ty == pointee.ty() || narrowed));
        }
        // A record that holds a reference lives in locals; no part of it has an address.
        // A whole view may be lent: the reference keeps the view's own loans
        // (docs/design-references-to-views.md, step 1). A value of a type parameter
        // held as a view is one.
        // A sum that holds references (`Option<&'a Node<'a>>`) is lent whole as a view is.
        let whole_view = place.projections.is_empty() && ((!place.pointer && matches!(place.root_ty, Ty::Borrow { .. })) || self.layouts.view(place.root_ty) || (!place.pointer && matches!(place.root_ty, Ty::Sum(_)) && self.layouts.lends(place.root_ty)));
        // A part that holds no reference (`&mut w.pos`) is lent like any field: the view has a
        // place in the frame, and the loan covers that field's path (adversarial review round 23).
        let plain_part = !place.projections.is_empty() && self.layouts.view(place.root_ty) && !self.layouts.lends(place.ty);
        // A part that holds references itself, not behind one (`&mut w.s` of `w: Wr<&U64>`,
        // stage 5): lent on its path, and what it carries is what the whole holds (review of
        // stage 4, `q1`). A field or element that is a `&` itself is such a part: what is lent is
        // its slot. What it points at is reached through it.
        let view_part = !place.projections.is_empty() && self.layouts.view(place.root_ty) && self.layouts.lends(place.ty)
            && self.layouts.holds_one_layer(place.ty);
        if !place.pointer && self.layouts.lends(place.root_ty) && !matches!(place.root_ty, Ty::Borrow { .. }) && !whole_view && !plain_part && !view_part {
            return Err(error("a part of a value that holds a reference is read, not borrowed: bind it with `let` first"));
        }
        if self.modelled() && view_part && matches!(place.ty, Ty::Borrow { .. }) && (mutable || self.layouts.changing_views(place.root_ty)) { return Err(error("a proof about an `Allocation` or a record's buffers follows a record of `&` references, and this one holds a `&mut`, or a reference to what changes through `&`: pass that reference as its own parameter")); }
        // Granting mutable access delegates the same write authority as a store.
        // Whole-value reborrows still reach public APIs; projections must have
        // permission from every enclosing sealed/invariant-bearing record.
        if mutable { self.unsealed_lend(&place, true, brief)?; }
        if !place.pointer { self.addressed.insert(place.root); }
        self.available(&place)?;
        // What is read out of the reference, apart from the loan on what it points at.
        let mut inner = None;
        let rereads = !mutable && self.rereads(expected);
        if rereads && place.pointer && self.standing_loans(&place).is_empty() { inner = self.inner_of(place.root); }
        if place.pointer && place.root >= self.parameters {
            // A reference held in a local lends what the local already borrows. A `&mut` local
            // is itself lent meanwhile, so it cannot be handed on twice or used beside the loan.
            // The loan is the part reached (`(*r).x` beside `(*r).y`), as through a parameter;
            // the whole local overlaps every part, so `r` itself still cannot be used meanwhile.
            if matches!(self.locals[place.root as usize].ty, Ty::Borrow { mutable: true, .. }) { let id = self.loan_id(&place); self.loan(id, mutable)?; }
            self.inherit(place.root);
        } else if whole_view {
            // `&v` of a view: a loan on its storage, kept apart from what it carries.
            // A reference parameter has two storage locations. Its binding
            // lives here even when its referent is in the caller's frame.
            let entry = (place.identity, if !place.pointer && matches!(place.root_ty, Ty::Borrow { .. }) {
                vec![VIEW_ITSELF, 0]
            } else { vec![VIEW_ITSELF] });
            let index = match self.paths.iter().position(|known| *known == entry) { Some(i) => i, None => { self.paths.push(entry); self.paths.len() - 1 } };
            self.loan(FIELD_LOAN + index as u32, mutable)?;
            let mark = self.carried.len();
            self.inherit(place.root);
            if rereads && place.root >= self.parameters && self.layouts.standing(place.root_ty).is_empty() { inner = Some(self.carried[mark..].to_vec()); }
            // Of a record with several lifetimes, what it holds at each is known (review of
            // stage 3, `e9`: `right(&pair)` giving `&'l U64` kept what `'r` borrows too).
            if !mutable && let Some(held) = self.holds.get(&place.root).filter(|held| held.positions.is_some()) {
                self.parted = Some((expr.span.clone(), Held { variants: None, ..held.clone() }));
            }
        } else {
            let id = self.storage_loan(&place);
            self.loan(id, mutable)?;
            // `&x` of a value of a type parameter (or a part of one that is): the reference
            // points into this frame, and what it reaches holds what `x` carries, the caller's
            // (`THROUGH`), kept apart so a result may hold one and not the other (review of
            // stage 3, `l15`: `it.peek()` of `it: I` gave a `Holder<'z>` that carried nothing).
            if !place.pointer && !self.layouts.lends(place.root_ty) && self.layouts.carries(place.ty) && self.holds.contains_key(&place.root) { self.inherit(place.root); }
            let mark = self.carried.len();
            if view_part { self.inherit_place(&place, &expr.span); }
            if rereads && view_part && place.root >= self.parameters && self.standing_loans(&place).is_empty() { inner = Some(self.carried[mark..].to_vec()); }
        }
        self.reread = inner.map(|inner| (expr.span.clone(), expected, inner));
        Ok(Expr { ty: expected, kind: Value::Address(place) })
    }
    /// A `&mut` reference held in a record field, an array's element or behind another reference, written as the
    /// place (`cursor.buffer`, `self.buffer`, `*slot` of a `slot: &&mut T`) or reborrowed in full (`&mut *cursor.buffer`, `&*cursor.buffer`): the field.
    pub(super) fn held_unique<'e>(&self, expr: &'e a::Expr) -> Option<&'e a::Expr> {
        let field = match &expr.kind {
            a::Expression::Field(..) | a::Expression::Index(..) | a::Expression::Unary("*", _) => expr,
            a::Expression::Unary("&" | "&mut", inner) => match &inner.kind {
                a::Expression::Unary("*", field) if matches!(field.kind, a::Expression::Field(..) | a::Expression::Index(..) | a::Expression::Unary("*", _)) => field,
                _ => return None,
            },
            _ => return None,
        };
        let element = matches!(&field.kind, a::Expression::Unary("*", call) if self.element_lent(call).is_some());
        ((element || Self::place_syntax(field)) && matches!(self.hint(field), Some(Ty::Borrow { mutable: true, .. }))).then_some(field)
    }
    /// A reborrow of a `&mut` held in a record field: `&mut *r.f`, or `&*r.f` where only a
    /// shared reference is wanted. The field's path is lent (`mutable` decides how), so the
    /// record cannot reach what the field points at while the reborrow is in use; and the
    /// reborrow carries what the record holds, as a value read out of it does. Through a
    /// reference parameter the reborrow lives no longer than that reference: its loan is on
    /// the parameter (`Own`), not on what the record points at (Rust's `&'s mut &'a mut T`
    /// gives `&'s mut T`). A `&mut` reborrow needs a place that may be written: a record held
    /// through `&` reaches what its field points at for reading only.
    /// `beyond`: the fields of what it points at that are used, where only those are
    /// (`&mut view.item.x`): the loan's path goes on through them, so `view.item.y` is apart.
    pub(super) fn reborrow_field(&mut self, field: &a::Expr, expected: Ty, mutable: bool, beyond: &[u32]) -> Result<Expr> {
        // `d.view.item`, where the field `view` is a reference too: lent on through that one.
        if let Some((outer, fields)) = self.held_reference(field) { return self.reborrow_beyond(outer, &fields, expected, mutable, beyond); }
        let place = self.place(field)?;
        let Ty::Borrow { pointee: held, .. } = place.ty else { return Err(error("a reborrow reads a `&mut` held in a record")); };
        let Ty::Borrow { pointee, .. } = expected else { return Err(error("a reborrow reads a `&mut` held in a record")); };
        if held != pointee && !self.same_array(held.ty(), pointee.ty()) { return Err(self.borrow_mismatch(held.ty(), pointee.ty(), mutable, false)); }
        // (A value held by name needs no `mut`, as a name that is a `&mut` needs none: what is
        // written is what it points at.)
        if mutable && place.pointer && !place.mutable {
            if place.projections.is_empty() {
                return Err(error("cannot reborrow this `&mut` as mutable: it is reached through `&`, which permits only shared access"));
            }
            return Err(error("cannot borrow what this field points at as mutable: the record that holds the `&mut` is reached through a shared reference (`&`), and nothing is written through one"));
        }
        self.available(&place)?;
        if mutable { self.unsealed_through(&place, true, false)?; }
        if !place.pointer { self.addressed.insert(place.root); }
        let mut lent = place.clone();
        lent.projections.extend(beyond.iter().map(|ordinal| Projection::Field { ordinal: *ordinal }));
        let id = self.loan_id(&lent);
        self.loan(id, mutable)?;
        if place.pointer && place.root >= self.parameters {
            self.inherit(place.root);
        } else if !place.pointer {
            self.inherit_place(&place, &field.span);
        }
        Ok(Expr { ty: expected, kind: Value::ReadPlace(place) })
    }
    /// `reborrow_field` of a `&mut` that is itself reached through a reference no name holds
    /// (`&mut *d.view.item`): `outer` is lent on, and the `&mut` is read out of what it points at,
    /// so the result lasts no longer than that loan.
    fn reborrow_beyond(&mut self, outer: &a::Expr, fields: &[&str], expected: Ty, mutable: bool, beyond: &[u32]) -> Result<Expr> {
        if self.modelled() { return Err(error("a function with a contract borrows named values only: bind the value with `let` first")); }
        let Some(Ty::Borrow { pointee, .. }) = self.hint(outer).or_else(|| self.call_hint(outer)) else { return Err(error("a reborrow reads a `&mut` held in a record")) };
        let (ty, path) = self.field_path(pointee.ty(), fields)?;
        let (Ty::Borrow { mutable: true, pointee: held }, Ty::Borrow { pointee: wanted, .. }) = (ty, expected) else { return Err(error("a reborrow reads a `&mut` held in a record")) };
        if held != wanted && !self.same_array(held.ty(), wanted.ty()) { return Err(self.borrow_mismatch(held.ty(), wanted.ty(), mutable, false)); }
        let given = self.given(outer, mutable, &[&path, beyond].concat())?;
        if mutable && !matches!(given.ty, Ty::Borrow { mutable: true, .. }) {
            return Err(error("cannot borrow what this field points at as mutable: the record that holds the `&mut` is reached through `&`"));
        }
        if mutable { self.part_written(pointee.ty(), ty, &path)?; }
        Ok(Expr { ty: expected, kind: Value::Deref(Box::new(given), path) })
    }
    /// A field reached through a reference no name holds, lent `&mut`: the same write authority
    /// as a store through it. Every sealed type on the way says whether its field may be written
    /// from here, and for how long (no proof covers it).
    fn part_written(&self, root_ty: Ty, ty: Ty, path: &[u32]) -> Result<()> {
        let part = Place { root: 0, identity: 0, root_ty, ty, pointer: false, mutable: true,
            projections: path.iter().map(|ordinal| Projection::Field { ordinal: *ordinal }).collect() };
        self.unsealed_lend(&part, true, false)?;
        self.lasting(&part, false)
    }
    /// `&mut *cursor.buffer` or `&*cursor.buffer`, as a value that is kept: `reborrow_field`'s,
    /// with its loans.
    pub(super) fn held_reborrow(&mut self, field: &a::Expr, ty: Ty, beyond: &[u32]) -> Result<Expr> {
        let mutable = matches!(ty, Ty::Borrow { mutable: true, .. });
        let (saved, mark) = (self.lent(), self.carried.len());
        let reborrow = self.reborrow_field(field, ty, mutable, beyond);
        if reborrow.is_err() { self.loans = saved.loans.clone(); }
        let reborrow = reborrow?;
        if mutable && let Value::ReadPlace(place) = &reborrow.kind { self.lasting(place, false)?; }
        self.keep(saved, mark, ty);
        Ok(reborrow)
    }
    /// A borrow argument whose evaluation runs nothing: a reference passed on, or `&`/`&mut` of a
    /// place written with names, fields, one dereference and indexes that are names or literals.
    pub(super) fn still(&self, expr: &a::Expr) -> bool {
        fn place(expr: &a::Expr) -> bool {
            match &expr.kind {
                a::Expression::Name(_) => true,
                a::Expression::Unary("*", value) => matches!(&value.kind, a::Expression::Name(_)),
                a::Expression::Field(value, _) => place(value),
                a::Expression::Index(value, index) => place(value) && matches!(&index.kind, a::Expression::Name(_) | a::Expression::Integer(_)),
                _ => false,
            }
        }
        match &expr.kind {
            a::Expression::Name(name) => self.scope.contains_key(name),
            a::Expression::Unary("&" | "&mut", target) => place(target) && !matches!(&target.kind, a::Expression::Name(name) if !self.scope.contains_key(name)),
            _ => false,
        }
    }
    pub(super) fn place_syntax(expr: &a::Expr) -> bool {
        match &expr.kind {
            a::Expression::Name(_) => true,
            a::Expression::Unary("*", value) => matches!(&value.kind, a::Expression::Name(_)),
            a::Expression::Field(value, _) | a::Expression::Index(value, _) => Self::place_syntax(value),
            _ => false,
        }
    }
    pub(super) fn borrowed_place(&self, expr: &a::Expr) -> Result<Place> {
        let local = self.borrowed(expr)?;
        let Ty::Borrow { mutable, pointee } = local.ty else { unreachable!() };
        Ok(Place { root: local.id, identity: local.id, root_ty: pointee.ty(), ty: pointee.ty(), pointer: true,
            mutable, projections: Vec::new() })
    }
    pub(super) fn place(&mut self, expr: &a::Expr) -> Result<Place> {
        self.nested(|this| { this.count()?; this.place_inner(expr) })
    }
    /// A field or element reached through a reference by its name alone, `r.field` or `r[i]`,
    /// written out as `(*r).field` or `(*r)[i]`. Everything after this sees only the long form.
    /// `&text` of a `text: &str` (or of any shared slice reference): that reference itself, as a
    /// shared reference is copied. So a `for` over an array of `&str` binds each one, and
    /// `map.get(&name)` of a `name: &str` looks it up.
    /// `&"pen"` lends the literal's `Text` (`map.get(&"pen")`, a `&F` with `F: Format`), unless a
    /// `&str` is what is expected: then it is the literal itself.
    pub(super) fn collapsed<'e>(&self, expr: &'e a::Expr, expected: Option<Ty>) -> Option<&'e a::Expr> {
        let a::Expression::Unary("&", inner) = &expr.kind else { return None };
        // A fixed slot parameter needs the descriptor's address. Keep the
        // existing slice reborrow shorthand only where a single view is wanted.
        if matches!(expected, Some(Ty::Borrow { pointee: Pointee::Slot(..), .. })) { return None; }
        if self.literal(inner) { return (expected.is_some() && expected == self.layouts.known_str_borrow()).then_some(&**inner); }
        matches!(self.hint(inner), Some(Ty::Borrow { mutable: false, pointee: Pointee::Slice(_) })).then_some(&**inner)
    }
    /// `&"pen"`, lent as its `Text` (`collapsed`).
    pub(super) fn lent_literal(&self, expr: &a::Expr) -> Option<Ty> {
        let a::Expression::Unary("&", inner) = &expr.kind else { return None };
        if !self.literal(inner) { return None; }
        let text = self.layouts.named_record("Text")?;
        Some(Ty::Borrow { mutable: false, pointee: Pointee::from_ty(text)? })
    }
    /// What an array holds for a value of type `t`: a literal's `&str` is stored as its `Text`.
    /// So is one inside a tuple or anonymous record (`[("/home", 120), ...]`).
    pub(super) fn stored_text(&mut self, t: Ty) -> Ty {
        if Some(t) == self.layouts.known_str_borrow() && let Some(text) = self.layouts.named_record("Text") { return text; }
        let Some(layout) = self.layouts.get(t) else { return t };
        if layout.origin.is_some() || !matches!(layout.kind, Kind::Record(_)) || !layout.fields.iter().any(|f| Some(f.ty) == self.layouts.known_str_borrow()) { return t; }
        let fields: Vec<(String, Ty)> = layout.fields.iter().map(|f| (f.name.clone(), f.ty)).collect();
        let fields = fields.into_iter().map(|(name, ty)| (name, self.stored_text(ty))).collect();
        self.layouts.anonymous(fields).unwrap_or(t)
    }
    /// A text literal as the parser writes it, `Text(index)` (parser/expression.rs).
    pub(super) fn literal(&self, expr: &a::Expr) -> bool {
        matches!(&expr.kind, a::Expression::Call(callee, args) if matches!(&callee.kind, a::Expression::Name(name) if name == "Text") && !self.scope.contains_key("Text")
            && matches!(args.as_slice(), [a::Expr { kind: a::Expression::Integer(index), .. }] if self.layouts.literal_bytes(*index, self.literal_prefix).is_some()))
    }
    /// A `Text` (or `&Text`) where a `&str` is expected: its `as_str()`.
    pub(super) fn text_as_str(&self, expr: &a::Expr, expected: Ty) -> Option<a::Expr> {
        if Some(expected) != self.layouts.known_str_borrow() || self.literal(expr) { return None; }
        let given = self.hint(expr).or_else(|| matches!(&expr.kind, a::Expression::Unary("&", _)).then_some(Ty::Unit))?;
        let at = |kind| a::Expr { kind, span: expr.span.clone() };
        let value = match given {
            // `&t` of a `t: Text`: `t` itself.
            _ if let a::Expression::Unary("&", inner) = &expr.kind && self.hint(inner).is_some_and(|t| self.layouts.nominal(t) == Some("Text")) => (**inner).clone(),
            Ty::Borrow { pointee, .. } if self.layouts.nominal(pointee.ty()) == Some("Text") => at(a::Expression::Unary("*", Box::new(expr.clone()))),
            t if self.layouts.nominal(t) == Some("Text") => expr.clone(),
            _ => return None,
        };
        Some(at(a::Expression::Call(Box::new(at(a::Expression::Field(Box::new(value), "as_str".into()))), vec![])))
    }
    /// One `*` for each reference the name leads through: `q.id` of `q: &&Point` is `(**q).id`.
    pub(super) fn through(&self, expr: &a::Expr) -> Option<a::Expr> {
        fn root(scope: &BTreeMap<String, Local>, expr: &a::Expr) -> Option<a::Expr> {
            let kind = match &expr.kind {
                a::Expression::Name(name) if let Some(Ty::Borrow { mut pointee, .. }) = scope.get(name).map(|local| local.ty) => {
                    let mut read = expr.clone();
                    while let Ty::Borrow { pointee: inner, .. } = pointee.ty() {
                        read = a::Expr { kind: a::Expression::Unary("*", Box::new(read)), span: expr.span.clone() };
                        pointee = inner;
                    }
                    a::Expression::Unary("*", Box::new(read))
                }
                a::Expression::Field(base, name) => a::Expression::Field(Box::new(root(scope, base)?), name.clone()),
                a::Expression::Index(base, index) => a::Expression::Index(Box::new(root(scope, base)?), index.clone()),
                _ => return None,
            };
            Some(a::Expr { kind, span: expr.span.clone() })
        }
        if !matches!(expr.kind, a::Expression::Field(..) | a::Expression::Index(..)) { return None; }
        root(&self.scope, expr)
    }
    /// The reference a read or write goes through when no name holds it, and the fields from what
    /// it points at to the place meant: `*view.item`, `(*v.cell(0)).size`, and `view.item.size`,
    /// where the field `item` is itself a reference. `None` where a name alone reaches the place.
    /// A method's result (`view.item().size`) has its type from inference. Without it the field
    /// would be taken for a value's own, and what is written through it lost with the copy.
    pub(super) fn held_reference<'e>(&mut self, expr: &'e a::Expr) -> Option<(&'e a::Expr, Vec<&'e str>)> {
        let mut fields = Vec::new();
        let mut at = expr;
        loop {
            match &at.kind {
                a::Expression::Unary("*", reference) if !matches!(reference.kind, a::Expression::Name(_)) => { fields.reverse(); return Some((reference, fields)); }
                a::Expression::Field(inner, name) => {
                    fields.push(name.as_str());
                    if matches!(inner.kind, a::Expression::Field(..) | a::Expression::Index(..) | a::Expression::Call(..)) && matches!(self.hint(inner).or_else(|| self.call_hint(inner)), Some(Ty::Borrow { .. })) { fields.reverse(); return Some((inner, fields)); }
                    at = inner;
                }
                _ => return None,
            }
        }
    }
    /// The reference a fixed array is reached through where no name holds it, and whether it is a
    /// `&mut`: `view.cells` of a `cells: &[T; N]`, or `*view.cells`. Such an array is read, lent
    /// and written as its slice (`view.cells.slice()[i]`), so one rule covers both.
    pub(super) fn held_array(&mut self, array: &a::Expr) -> Option<(a::Expr, bool)> {
        if matches!(array.kind, a::Expression::Name(_)) { return None; }
        let explicit = self.through(array);
        let array = explicit.as_ref().unwrap_or(array);
        let reference = match &array.kind {
            a::Expression::Unary("*", reference) if !matches!(reference.kind, a::Expression::Name(_)) => &**reference,
            a::Expression::Field(..) | a::Expression::Index(..) | a::Expression::Call(..) => array,
            _ => return None,
        };
        let Some(Ty::Borrow { mutable, pointee }) = self.hint(reference).or_else(|| self.call_hint(reference)) else { return None };
        self.layouts.get(pointee.ty()).is_some_and(|layout| matches!(layout.kind, Kind::Array(..))).then(|| (reference.clone(), mutable))
    }
    /// The type of a place that is lent: what names say, or the type of a slice's element's field.
    pub(super) fn part_hint(&mut self, target: &a::Expr) -> Option<Ty> {
        self.hint(target).or_else(|| if matches!(target.kind, a::Expression::Field(..)) { self.infer_hint(target, None, 0, &mut 0).ok().flatten() } else { None })
    }
    /// `view.cells.slice()`, or `.slice_mut()` where the elements are written: `held_array`'s.
    pub(super) fn held_slice(&mut self, array: &a::Expr, mutable: bool) -> Option<a::Expr> {
        let (reference, unique) = self.held_array(array)?;
        let at = |kind| a::Expr { kind, span: array.span.clone() };
        let method = if mutable && unique { "slice_mut" } else { "slice" };
        let whole = at(a::Expression::Unary("*", Box::new(reference)));
        Some(at(a::Expression::Call(Box::new(at(a::Expression::Field(Box::new(whole), method.into()))), Vec::new())))
    }
    /// `view.cells[i].n`, `s[i].n`: the element lent (`&view.cells[i]`) and the fields from there,
    /// where the element is one of a slice, or of an array no name holds (`held_array`).
    pub(super) fn element_part<'e>(&mut self, part: &'e a::Expr, mutable: bool, slices: bool) -> Option<(a::Expr, Vec<&'e str>)> {
        let mut fields = Vec::new();
        let mut at = part;
        while let a::Expression::Field(inner, name) = &at.kind { fields.push(name.as_str()); at = inner; }
        let a::Expression::Index(array, _) = &at.kind else { return None };
        if fields.is_empty() || self.held_array(array).is_none()
            && !(slices && matches!(self.hint(array).or_else(|| self.call_hint(array)), Some(Ty::Borrow { pointee: Pointee::Slice(_), .. }))) { return None; }
        fields.reverse();
        Some((a::Expr { kind: a::Expression::Unary(if mutable { "&mut" } else { "&" }, Box::new(at.clone())), span: at.span.clone() }, fields))
    }
    /// The type a path of fields leads to from `from`, and their ordinals.
    fn field_path(&self, from: Ty, fields: &[&str]) -> Result<(Ty, Vec<u32>)> {
        let mut ty = from;
        let mut path = Vec::with_capacity(fields.len());
        for name in fields {
            let layout = self.layouts.get(ty).filter(|layout| matches!(layout.kind, Kind::Record(_))).ok_or_else(|| error("field access requires a record"))?;
            let (ordinal, field) = layout.fields.iter().enumerate().find(|(_, f)| f.name == *name).ok_or_else(|| unknown_field(&layout.fields, name))?;
            self.field_reached(None, ty, ordinal, field.ty)?;
            path.push(ordinal as u32);
            ty = field.ty;
        }
        Ok((ty, path))
    }
    /// A read through a reference no name holds (`held_reference`). The reference is made where
    /// the read is written, so it sees what ran before it, and its loans end with the read unless
    /// what is read holds a reference itself.
    pub(super) fn read_through(&mut self, reference: &a::Expr, fields: &[&str]) -> Result<(Ty, Value)> {
        let (saved, mark) = (self.lent(), self.carried.len());
        let beyond = self.beyond(reference, fields);
        let given = self.given(reference, false, &beyond);
        if given.is_err() { self.loans = saved.loans.clone(); }
        let given = given?;
        let inner = self.reread_of(&reference.span, given.ty);
        let read = self.read_given(given, fields, saved, mark)?;
        if !self.layouts.lends(read.0) { return Ok(read); }
        let read = Expr { ty: read.0, kind: read.1 };
        if let Some(inner) = inner.or_else(|| self.copied_out(&read)) { self.carry_inner(mark, &inner); }
        Ok((read.ty, read.kind))
    }
    /// The reference a read or a lend goes through, as a value. A `&mut` held in a record is lent
    /// from where it is (shared, unless it is lent on as `&mut`), not moved out of it.
    /// `beyond` are the fields of what it points at that are used (`reborrow_field`).
    pub(super) fn given(&mut self, reference: &a::Expr, mutable: bool, beyond: &[u32]) -> Result<Expr> {
        // Written `&*r` or `&mut *r`, it says how itself.
        let written = matches!(reference.kind, a::Expression::Unary("&" | "&mut", _));
        let held = self.held_unique(reference).filter(|_| !written).and_then(|field| self.hint(field).map(|ty| (field, ty)));
        let Some((field, Ty::Borrow { pointee, .. })) = held else { return self.expr(reference) };
        let ty = Ty::Borrow { mutable, pointee };
        let given = self.held_reborrow(field, ty, beyond)?;
        let inner = match &given.kind { Value::ReadPlace(place) if self.rereads(ty) => self.inner_of_field(place), _ => None };
        self.note_reread(&reference.span, ty, inner);
        self.finish_expression(ty, given.kind)
    }
    /// The type of `&*r` or `&mut *r`.
    pub(super) fn reborrow_hint(&self, reborrow: &a::Expr) -> Option<Ty> {
        let a::Expression::Unary(op @ ("&" | "&mut"), target) = &reborrow.kind else { return None };
        let a::Expression::Unary("*", reference) = &target.kind else { return None };
        let Ty::Borrow { pointee, .. } = self.hint(reference)? else { return None };
        Some(Ty::Borrow { mutable: *op == "&mut", pointee })
    }
    /// The fields a path of names leads through, from what `reference` points at.
    fn beyond(&self, reference: &a::Expr, fields: &[&str]) -> Vec<u32> {
        let Some(Ty::Borrow { pointee, .. }) = self.hint(reference) else { return Vec::new() };
        self.field_path(pointee.ty(), fields).map(|(_, path)| path).unwrap_or_default()
    }
    /// `&view.item.size`, `&(*v.cell(0)).name`: a part of what a reference no name holds points
    /// at (`held_reference`), lent shared; and `&mut view.item.size`, where that reference is a
    /// `&mut` lent on. It is reached through that reference, so it carries every loan the
    /// reference does, and lasts no longer.
    fn lent_part(&mut self, target: &a::Expr, expected: Ty, at: &std::ops::Range<usize>) -> Result<Option<Expr>> {
        let Ty::Borrow { mutable, pointee: wanted } = expected else { return Ok(None) };
        let explicit = self.through(target);
        let target = explicit.as_ref().unwrap_or(target);
        let element = self.element_part(target, mutable, true);
        let (reference, fields) = match &element {
            Some((element, fields)) => (element, fields.clone()),
            None => match self.held_reference(target) { Some(found) => found, None => return Ok(None) },
        };
        if fields.is_empty() { return Ok(None); }
        if self.modelled() { return Err(error("a function with a contract borrows named values only: bind the value with `let` first")); }
        let beyond = self.beyond(reference, &fields);
        let given = self.given(reference, mutable, &beyond)?;
        let inner = self.reread_of(&reference.span, given.ty);
        let Ty::Borrow { mutable: unique, pointee } = given.ty else { return Err(error("a part is lent through a reference, and this value is none")) };
        if mutable && !unique { return Err(error("cannot borrow this part as mutable: it is reached through a shared reference (`&`), and nothing is written through one")); }
        let (ty, path) = self.field_path(pointee.ty(), &fields)?;
        if self.layouts.lends_unique(ty) { return Err(error("this part holds a `&mut` reference: bind the reference it is reached through with `let` first")); }
        if ty != wanted.ty() && !self.same_array(ty, wanted.ty()) { return Err(self.borrow_mismatch(ty, wanted.ty(), mutable, false)); }
        if mutable { self.part_written(pointee.ty(), ty, &path)?; }
        self.note_reread(at, expected, inner);
        Ok(Some(Expr { ty: expected, kind: Value::Part(Box::new(given), path) }))
    }
    /// The copy `read_through` makes of what a reference, already made, points at. `saved` and
    /// `mark` are from before the reference was made.
    pub(super) fn read_given(&mut self, given: Expr, fields: &[&str], saved: Lent, mark: usize) -> Result<(Ty, Value)> {
        let Ty::Borrow { pointee, .. } = given.ty else { return Err(error("`*` reads through a reference, and this value is none")) };
        let (ty, path) = self.field_path(pointee.ty(), fields)?;
        if matches!(ty, Ty::Slice(_)) || !self.layouts.properties(ty).copy {
            return Err(error("a read through a reference copies what it reads, and this type is not Copy: bind the reference with `let` and use it there, or move the value out of its owner"));
        }
        self.keep(saved, mark, ty);
        Ok((ty, Value::Deref(Box::new(given), path)))
    }
    /// `*cursor.count = v` (or `cursor.at.x = v`) through a `&mut` held in a record: the value
    /// first, then the write through a reborrow of the field, as by hand:
    /// `let value# = v`, `let through# = &mut *cursor.count`, `*through# = value#`. So is
    /// `*f(&mut a) = v`, whose call runs once the value is there (`let through# = f(&mut a)`).
    pub(super) fn held_store(&mut self, statement: &a::Statement) -> Result<Option<a::Statement>> {
        let a::Statement::Assign { target, operation, value } = statement else { return Ok(None) };
        // `p.n = v` of a `p: &mut &mut Point`, written out.
        let explicit = self.through(target);
        let target = explicit.as_ref().unwrap_or(target);
        if let Some(store) = self.element_store(target, operation, value)? { return Ok(Some(store)); }
        let Some((reference, fields)) = self.held_reference(target) else { return Ok(None) };
        let Some(Ty::Borrow { mutable, pointee }) = self.hint(reference) else { return Ok(None) };
        if !mutable { return Err(error("assignment requires a unique referent: this field is a shared reference (`&`), and nothing is written through one")); }
        let (ty, _) = self.field_path(pointee.ty(), &fields)?;
        let span = target.span.clone();
        let at = |kind| a::Expr { kind, span: span.clone() };
        let (early, through) = (format!("value#{}", span.start), format!("through#{}", span.start));
        self.bind_as = Some((early.clone(), ty));
        // Only the field written is lent, where it may be (`&mut view.item.n`, so `view.item.m`
        // stays apart); a sealed type's field, or one that holds a `&mut`, is written as a place.
        let mut owner = pointee.ty();
        let part = !fields.is_empty() && self.held_unique(reference).is_some() && !self.layouts.lends_unique(ty) && fields.iter().all(|name| {
            let open = self.layouts.sealed_in(owner).is_none() && self.layouts.invariants(owner).is_none();
            owner = self.layouts.get(owner).and_then(|layout| layout.fields.iter().find(|f| f.name == *name)).map_or(owner, |f| f.ty);
            open
        });
        let mut place = at(a::Expression::Unary("*", Box::new(at(a::Expression::Name(through.clone())))));
        if !part { for name in fields { place = at(a::Expression::Field(Box::new(place), name.to_string())); } }
        // A `&mut` a record holds is lent on from there; one a call gives is held as it is.
        let reference = if part {
            at(a::Expression::Unary("&mut", Box::new(target.clone())))
        } else if self.held_unique(reference).is_some() {
            at(a::Expression::Unary("&mut", Box::new(at(a::Expression::Unary("*", Box::new(reference.clone()))))))
        } else { reference.clone() };
        Ok(Some(a::Statement::Block(vec![
            a::Statement::Bind { mutable: false, name: early.clone(), ty: None, value: value.clone(), proof: None },
            a::Statement::Bind { mutable: false, name: through, ty: None, value: reference, proof: None },
            a::Statement::Assign { target: place, operation, value: a::Expr { kind: a::Expression::Name(early), span: value.span.clone() } },
        ])))
    }
    /// What `part` reaches through a `&mut` that a container holds (`*all[i]`, `all[i].x`), with the
    /// element lent where it is (`**all.cell(i)`): a `&mut` is not copied out to be read through.
    /// None where no such element is on the way. An array's element is a place already.
    pub(super) fn through_element(&mut self, part: &a::Expr, lend: &'static str) -> Result<Option<a::Expr>> {
        let Some(call) = self.held_element(part, lend)? else { return Ok(None) };
        if super::core_emit::recording() { super::core_emit::record_call(&call.span, true, &call); }
        Ok(Some(with_element(part, &call)))
    }
    fn held_element(&mut self, part: &a::Expr, lend: &'static str) -> Result<Option<a::Expr>> {
        Ok(self.element_reached(part, lend)?.filter(|(_, mutable)| *mutable).map(|(call, _)| call))
    }
    /// The call that lends the element, which holds a reference, and whether that is a `&mut`.
    fn element_reached(&mut self, part: &a::Expr, lend: &'static str) -> Result<Option<(a::Expr, bool)>> {
        let mut at = part;
        while let a::Expression::Unary("*", inner) | a::Expression::Field(inner, _) = &at.kind { at = inner; }
        let a::Expression::Index(container, _) = &at.kind else { return Ok(None) };
        if std::ptr::eq(at, part) { return Ok(None); }
        // Most containers hold no `&mut` (a write asks of any reference, to say why it is refused),
        // which their type says at once.
        let held = self.hint(container).map(|ty| match ty { Ty::Borrow { pointee, .. } => pointee.ty(), ty => ty });
        let held = held.map(|ty| match ty { Ty::Slice(id) => self.layouts.slice_element(id), ty => ty });
        if held.is_some_and(|ty| if lend == "&" { !self.layouts.lends_unique(ty) } else { !self.layouts.lends(ty) }) { return Ok(None); }
        let lent = a::Expr { kind: a::Expression::Unary(lend, Box::new(at.clone())), span: at.span.clone() };
        let Some(call) = self.celled(&lent)? else { return Ok(None) };
        let Some(Ty::Borrow { pointee, .. }) = self.call_hint(&call) else { return Ok(None) };
        let Ty::Borrow { mutable, .. } = pointee.ty() else { return Ok(None) };
        self.lent_elements.insert((call.span.start, call.span.end, lend == "&mut"), Ty::Borrow { mutable: lend == "&mut", pointee });
        Ok(Some((call, mutable)))
    }
    /// Whether a call takes the position a store worked out first (`position#`).
    pub(super) fn at_position(call: &a::Expr) -> bool {
        matches!(&call.kind, a::Expression::Call(_, arguments) if matches!(arguments.as_slice(), [a::Expr { kind: a::Expression::Name(name), .. }] if name.starts_with("position#")))
    }
    /// What a call that lends such an element gives.
    pub(super) fn element_lent(&self, call: &a::Expr) -> Option<Ty> {
        let a::Expression::Call(callee, _) = &call.kind else { return None };
        let a::Expression::Field(_, method) = &callee.kind else { return None };
        [true, false].into_iter().filter(|mutable| method == if *mutable { "cell_mut" } else { "cell" } || method == "cell")
            .find_map(|mutable| self.lent_elements.get(&(call.span.start, call.span.end, mutable)).copied())
    }
    /// Whether an expression leads through an index: every expression is asked, and few do.
    #[inline(always)]
    pub(super) fn past_index(expr: &a::Expr) -> bool {
        let (a::Expression::Unary(_, at) | a::Expression::Field(at, _)) = &expr.kind else { return false };
        let mut at = at;
        while let a::Expression::Unary(_, inner) | a::Expression::Field(inner, _) = &at.kind { at = inner; }
        matches!(at.kind, a::Expression::Index(..))
    }
    /// What `expr` reads or lends through such an element, written out.
    pub(super) fn past_element(&mut self, expr: &a::Expr) -> Result<Option<a::Expr>> {
        if matches!(expr.kind, a::Expression::Unary("*", _) | a::Expression::Field(..)) { self.through_element(expr, "&") } else { self.lent_through_element(expr) }
    }
    /// The same of `&*all[i]` and `&mut all[i].x`.
    fn lent_through_element(&mut self, expr: &a::Expr) -> Result<Option<a::Expr>> {
        let a::Expression::Unary(lend @ ("&" | "&mut"), part) = &expr.kind else { return Ok(None) };
        Ok(self.through_element(part, lend)?.map(|part| a::Expr { kind: a::Expression::Unary(lend, Box::new(part)), span: expr.span.clone() }))
    }
    /// `*all[i] = v`, of such an element, in the order written: `let position# = i`,
    /// `let given# = v`, `let element# = &mut all[position#]`, `**element# = given#`.
    fn element_store(&mut self, target: &a::Expr, operation: &'static str, value: &a::Expr) -> Result<Option<a::Statement>> {
        if !Self::past_index(target) { return Ok(None); }
        let mut call = match self.element_reached(target, "&mut")? {
            Some((call, true)) => call,
            Some((_, false)) => return Err(error("assignment requires a unique referent: this element is a shared reference (`&`), and nothing is written through one")),
            None if self.element_reached(target, "&")?.is_some() =>
                return Err(error("assignment requires a unique referent: this element is a `&mut`, and its container is reached through a shared reference (`&`)")),
            None => return Ok(None),
        };
        let ty = self.infer_hint(&with_element(target, &call), None, 0, &mut 0)?.ok_or_else(|| error("a write through a reference needs a place whose type is known"))?;
        let span = target.span.clone();
        let at = |kind| a::Expr { kind, span: span.clone() };
        // (For the model, which reads the program as written.)
        if super::core_emit::recording() { super::core_emit::record_call(&call.span, true, &call); }
        let (position, early, element) = (format!("position#{}", span.start), format!("given#{}", span.start), format!("element#{}", span.start));
        let a::Expression::Call(_, arguments) = &mut call.kind else { return Ok(None) };
        let [index] = arguments.as_mut_slice() else { return Ok(None) };
        let index = std::mem::replace(index, at(a::Expression::Name(position.clone())));
        let place = with_element(target, &at(a::Expression::Name(element.clone())));
        self.bind_as = Some((early.clone(), ty));
        Ok(Some(a::Statement::Block(vec![
            a::Statement::Bind { mutable: false, name: position, ty: Some(a::Type::Named("U64".into(), Vec::new())), value: index, proof: None },
            a::Statement::Bind { mutable: false, name: early.clone(), ty: None, value: value.clone(), proof: None },
            a::Statement::Bind { mutable: false, name: element, ty: None, value: call, proof: None },
            a::Statement::Assign { target: place, operation, value: a::Expr { kind: a::Expression::Name(early), span: value.span.clone() } },
        ])))
    }
    /// What may be read out of a type by naming its field, wherever the value is reached from.
    /// `within`: the value, where it has a place.
    pub(super) fn field_reached(&self, within: Option<&Place>, owner: Ty, ordinal: usize, field: Ty) -> Result<()> {
        if let Some(by) = self.standing_unique(owner, ordinal as u32) && !within.is_some_and(|place| self.standing_free(place, owner, ordinal as u32)) {
            let fields = &self.layouts.get(owner).expect("a record").fields;
            let (by, name) = (&fields[by as usize].name, &fields[ordinal].name);
            if self.layouts.immovable_type(owner) {
                return Err(error(format!("`{name}` is lent to `{by}`, which may write it (`&'self.{name} mut`): it is reached only in the statement right after `c.{by} = None`, which names the record nowhere else, or through what `memory.exchange(&mut c.{by}, &mut held)` takes out")));
            }
            return Err(error(format!("`{name}` is lent to `{by}`, which may write what it keeps on the heap (`&'self.{name} mut`): while the record exists, reach it through `{by}`, or take the record apart")));
        }
        // Another file may read a sealed type's data, but never the authority it holds:
        // that is what makes a sealed record a narrower capability.
        if !self.sealed_reach(owner) && self.layouts.holds_capability(field) {
            return Err(error("a capability inside a sealed type is reached only in the type's own file"));
        }
        // Nor a `Cell<T>`'s value, which changes through `&`: a read of it here could be
        // taken for one that a shared loan keeps (library/wasm-interior.wy).
        if !self.sealed_reach(owner) && self.layouts.record_called(owner, "Cell") && self.layouts.sealed_in(owner).is_some_and(|home| self.reach.standard(home)) {
            return Err(error("a `Cell<T>`'s value is read with `cell.get()` and written with `cell.set(value)`: its field is reached only in its own file"));
        }
        // Nor a `GhostCell<G, T>`'s, which changes through `&` while its brand's token is
        // lent `&mut` (library/wasm-ghost.wy).
        if !self.sealed_reach(owner) && self.layouts.record_called(owner, "GhostCell") && self.layouts.sealed_in(owner).is_some_and(|home| self.reach.standard(home)) {
            return Err(error("a `GhostCell<G, T>`'s value is reached with `cell.borrow(&token)` and `cell.borrow_mut(&mut token)`: its field is reached only in its own file"));
        }
        Ok(())
    }
    pub(super) fn place_inner(&mut self, expr: &a::Expr) -> Result<Place> {
        super::core_emit::record_place(&expr.span);
        if let Some(explicit) = self.through(expr) { return self.place_inner(&explicit); }
        match &expr.kind {
            a::Expression::Name(name) => {
                let local = self.scope.get(name).ok_or_else(|| {
                    // The nearest names written in scope (not the hidden ones the compiler makes).
                    let mut near: Vec<(usize, &String)> = self.scope.keys()
                        .filter(|n| n.chars().all(|c| c.is_alphanumeric() || c == '_'))
                        .map(|n| (distance(n, name), n)).filter(|(d, _)| *d <= 2.max(name.len() / 4)).collect();
                    near.sort();
                    match near.first() {
                        Some((_, n)) => error(format!("unknown name `{name}`: no variable or parameter of this name is in scope here; the nearest is `{n}`")),
                        None => error(format!("unknown name `{name}`: no variable or parameter of this name is in scope here")),
                    }
                })?;
                if matches!(local.ty, Ty::Borrow { .. } | Ty::Unit) {
                    return Err(error("reference/Unit bindings are not addressable places; references require dereference"));
                }
                Ok(Place { root: local.id, identity: local.id, root_ty: local.ty, ty: local.ty, pointer: false,
                    mutable: local.mutable, projections: Vec::new() })
            }
            a::Expression::Unary("*", value) if matches!(value.kind, a::Expression::Field(..)) && matches!(self.hint(value), Some(Ty::Borrow { .. })) =>
                Err(error("a reference held in a record is used by name: bind it with `let` first, as in `let items = view.items`")),
            a::Expression::Unary("*", value) => self.borrowed_place(value),
            a::Expression::Field(base, name) => {
                let mut place = self.place(base)?;
                if matches!(place.ty, Ty::Borrow { .. }) { return Err(error("a reference held in a record is used by name: bind it with `let` first, as in `let items = view.items`")); }
                let layout = self.layouts.get(place.ty).ok_or_else(|| error("field place requires a record"))?;
                if !matches!(layout.kind, Kind::Record(_)) { return Err(error("field place requires a record")); }
                let (ordinal, field) = layout.fields.iter().enumerate().find(|(_,f)| f.name == *name).ok_or_else(|| unknown_field(&layout.fields, name))?;
                self.field_reached(Some(&place), place.ty, ordinal, field.ty)?;
                place.projections.push(Projection::Field { ordinal: ordinal as u32 });
                place.ty = field.ty;
                Ok(place)
            }
            a::Expression::Index(base, index) => {
                let mut place = self.place(base)?;
                if matches!(place.ty, Ty::Borrow { pointee, .. } if self.layouts.get(pointee.ty()).is_some_and(|l| matches!(l.kind, Kind::Array(..)))) {
                    return Err(error("an array behind a reference held in a record is indexed by name: bind the reference with `let` first, as in `let cells = view.cells`"));
                }
                // Only a fixed array's element is a place; a container's is lent by its method.
                const NOT_A_PLACE: &str = "indexed place requires an array: `v[i]` of a Vec or another container is a copy of the element, not a place; lend one with `v.at(i)` (or `v.at_mut(i)`) and match its `Ok`";
                let layout = self.layouts.get(place.ty).ok_or_else(|| error(NOT_A_PLACE))?;
                let Kind::Array(element, length) = layout.kind else { return Err(error(NOT_A_PLACE)); };
                let value = self.expect(index, Ty::U64)?;
                if super::core_emit::recording() { super::core_emit::record_index(self.definition, index); }
                place.projections.push(Projection::Index { value, length, site: self.check_site() });
                place.ty = element;
                Ok(place)
            }
            _ => Err(error("unsupported place; requires a local root or borrowed parameter")),
        }
    }
}

/// `part` with the element it reaches through (`Checker::through_element`) read from `lent`, a
/// reference to it: `all[i].x` is `(**lent).x`.
fn with_element(part: &a::Expr, lent: &a::Expr) -> a::Expr {
    let read = |e| a::Expr { kind: a::Expression::Unary("*", Box::new(e)), span: part.span.clone() };
    match &part.kind {
        a::Expression::Unary(op, inner) => a::Expr { kind: a::Expression::Unary(op, Box::new(with_element(inner, lent))), span: part.span.clone() },
        a::Expression::Field(inner, name) => {
            let within = with_element(inner, lent);
            let within = if matches!(inner.kind, a::Expression::Index(..)) { read(within) } else { within };
            a::Expr { kind: a::Expression::Field(Box::new(within), name.clone()), span: part.span.clone() }
        }
        _ => read(lent.clone()),
    }
}
