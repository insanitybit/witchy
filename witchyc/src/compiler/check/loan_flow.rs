use crate::compiler::lending::Beyond;
use super::*;

impl Checker<'_> {
    /// How each root's loan counts differ from `before`.
    pub(super) fn loan_change(&self, before: &BTreeMap<u32, (usize, usize)>) -> Vec<(u32, i64, i64)> {
        let _loan_time = crate::compiler::loan_time::span();
        let roots = before.keys().chain(self.loans.keys()).copied().collect::<BTreeSet<_>>();
        roots.into_iter().filter_map(|root| {
            let (a, b) = before.get(&root).copied().unwrap_or_default();
            let (c, d) = self.loans.get(&root).copied().unwrap_or_default();
            let change = (c as i64 - a as i64, d as i64 - b as i64);
            (change != (0, 0)).then_some((root, change.0, change.1))
        }).collect()
    }
    pub(super) fn apply_loan_change(&mut self, change: &[(u32, i64, i64)]) {
        let _loan_time = crate::compiler::loan_time::span();
        for (root, shared, unique) in change {
            let loan = self.loans.entry(*root).or_default();
            loan.0 = (loan.0 as i64 + shared).max(0) as usize;
            loan.1 = (loan.1 as i64 + unique).max(0) as usize;
            if *loan == (0, 0) { self.loans.remove(root); }
        }
    }
    pub(super) fn lend_again(&mut self, roots: &[u32]) {
        let _loan_time = crate::compiler::loan_time::span();
        for root in roots {
            let loan = self.loans.entry(root & !UNIQUE).or_default();
            if root & UNIQUE != 0 { loan.1 += 1; } else { loan.0 += 1; }
        }
    }
    pub(super) fn release(&mut self, roots: &[u32]) {
        let _loan_time = crate::compiler::loan_time::span();
        for root in roots {
            let id = root & !UNIQUE;
            if let Some(loan) = self.loans.get_mut(&id) {
                if root & UNIQUE != 0 { loan.1 = loan.1.saturating_sub(1); } else { loan.0 = loan.0.saturating_sub(1); }
                if *loan == (0, 0) { self.loans.remove(&id); }
            }
        }
    }
    /// A value read from a reference-holding local depends on the same loans.
    pub(super) fn inherit(&mut self, local: u32) {
        let _loan_time = crate::compiler::loan_time::span();
        if let Some(held) = self.holds.get(&local).map(|held| held.loans.clone()) {
            self.lend_again(&held);
            self.carried.extend(held);
        }
    }
    /// A value read from a place of a reference-holding local: the whole holder's loans, or of a
    /// type with several lifetimes, those at the positions the field read names (§4.1). Read
    /// whole, or a field that is itself of such a type, the value's positions are known
    /// (`parted`).
    pub(super) fn inherit_place(&mut self, place: &Place, at: &std::ops::Range<usize>) {
        let _loan_time = crate::compiler::loan_time::span();
        let Some(held) = self.holds.get(&place.root) else { return };
        // Read out of a reference's referent: what the referent carries, where that is known.
        if place.pointer && let Some(through) = held.through.clone() {
            self.lend_again(&through);
            self.carried.extend(through);
            return;
        }
        if place.pointer && let Some(given) = self.copied_out(&Expr { ty: place.ty, kind: Value::ReadPlace(place.clone()) }) {
            self.lend_again(&given);
            self.carried.extend(given);
            return;
        }
        let Some(held) = self.holds.get(&place.root) else { return };
        if held.positions.is_some() && !place.pointer {
            if place.projections.is_empty() {
                let held = held.clone();
                self.lend_again(&held.loans);
                self.carried.extend(held.loans.iter().copied());
                self.parted = Some((at.clone(), Held { variants: None, ..held }));
                return;
            }
            let held = held.clone();
            if let Some(Projection::Field { ordinal }) = place.projections.first() && let Some(part) = self.part_at(&held, place.root_ty, *ordinal as usize) {
                let of = held.part(&part);
                self.lend_again(&of.loans);
                self.carried.extend(of.loans.iter().copied());
                if place.projections.len() == 1 && of.positions.is_some() { self.parted = Some((at.clone(), of)); }
                return;
            }
        }
        self.inherit(place.root);
    }
    /// What a field of a value of type `ty` that holds `held` reads of it, where that is known.
    pub(super) fn part_at(&self, held: &Held, ty: Ty, ordinal: usize) -> Option<crate::compiler::semantic_types::PositionPart> {
        held.positions.as_ref()?;
        if let Some(fields) = &held.fields {
            let name = &self.layouts.get(ty)?.fields.get(ordinal)?.name;
            return fields.iter().find(|(field, _)| field == name).map(|(_, part)| part.clone());
        }
        self.layouts.nominal(ty).and_then(|name| self.layouts.positional.get(name))?.parts.get(ordinal).cloned()
    }
    /// The loans of a value given for a field or payload, at each of the `count` positions of the
    /// type it is put in: by what the value itself holds at each, or is made of, where known.
    pub(super) fn given_at(&mut self, count: usize, part: &crate::compiler::semantic_types::PositionPart, value: &Expr, given: &Carries) -> Vec<Vec<u32>> {
        let mut positions: Vec<Vec<u32>> = vec![Vec::new(); count];
        if let Some(at) = self.lent_apart(part, value, &given.loans) {
            for (k, loan) in at { positions[k].push(loan); }
            return positions;
        }
        if let (Value::Aggregate(values), false, true) = (&value.kind, part.fields.is_empty(), given.each.len() == part.fields.len()) {
            let names: Option<Vec<String>> = self.layouts.get(value.ty).map(|layout| layout.fields.iter().map(|field| field.name.clone()).collect());
            let found: Option<Vec<_>> = names.filter(|names| names.len() == values.len()).and_then(|names| names.iter().zip(values).map(|(name, value)| {
                let part = part.fields.iter().find(|(field, _)| field == name)?;
                let given = given.each.iter().find(|(field, _)| field == name)?;
                Some((&part.1, value, &given.1))
            }).collect());
            if let Some(found) = found {
                for (part, value, given) in found {
                    for (k, loans) in self.given_at(count, part, value, given).into_iter().enumerate() { positions[k].extend(loans); }
                }
                return positions;
            }
        }
        match (&given.positions, &part.inner) {
            (Some(inner), Some(map)) if inner.len() == map.len() => for (loans, outer) in inner.iter().zip(map) { for k in outer { positions[*k].extend(loans.iter().copied()); } },
            _ => for k in &part.named { positions[*k].extend(given.loans.iter().copied()); },
        }
        positions
    }
    /// A number given for a part of a value has been read: what it was read from is not held by
    /// the value (`Ref1(&b, s.n)`), as of one read from a name. (A value with no name made on the
    /// way is disposed of where the statement ends, and may read what it borrows.)
    pub(super) fn read_out(&mut self, mark: usize, ty: Ty, temporaries: usize) {
        if self.layouts.carries(ty) || self.temporaries.len() != temporaries { return; }
        let read = self.carried.split_off(mark.min(self.carried.len()));
        self.release(&read);
    }
    /// A variant built here, of a sum whose variants are told apart by no lifetime: it holds what it
    /// carries at its own variant alone (`Held::variants`), as a call's result read by variant does.
    pub(super) fn variant_built(&mut self, at: &std::ops::Range<usize>, mark: usize, (arm, count): (usize, usize)) {
        let loans = self.carried[mark.min(self.carried.len())..].to_vec();
        if loans.is_empty() { return; }
        let variants = (0..count).map(|k| if k == arm { loans.clone() } else { Vec::new() }).collect();
        self.parted = Some((at.clone(), Held { loans, variants: Some(variants), ..Held::default() }));
    }
    /// What the value just checked, written at `at`, carries past `mark`.
    pub(super) fn given_since(&mut self, mark: usize, at: &std::ops::Range<usize>) -> Carries {
        let loans = self.carried[mark.min(self.carried.len())..].to_vec();
        let positions = match self.parted.take() { Some((span, held)) if span == *at && held.fields.is_none() && same_loans(&held.loans, &loans) => held.positions, _ => None };
        let each = match self.recorded.take() { Some((span, each)) if span == *at => each, _ => Vec::new() };
        Carries { loans, positions, each }
    }
    /// What a value read out of the reference just checked carries, where that is known: the
    /// reference is the one written at `at`, of type `ty` (a rewriting may give two expressions
    /// one place).
    pub(super) fn reread_of(&mut self, at: &std::ops::Range<usize>, ty: Ty) -> Option<Vec<u32>> {
        self.reread.take().filter(|(span, t, _)| span == at && *t == ty).map(|(_, _, inner)| inner)
    }
    /// Record it. Only of a shared reference to something that holds references: what is written
    /// through a `&mut` is the holder's from then on.
    pub(super) fn note_reread(&mut self, at: &std::ops::Range<usize>, ty: Ty, inner: Option<Vec<u32>>) {
        self.reread = inner.filter(|_| self.rereads(ty)).map(|inner| (at.clone(), ty, inner));
    }
    pub(super) fn rereads(&self, ty: Ty) -> bool {
        let one = |t: Ty| matches!(t, Ty::Borrow { mutable: false, pointee } if match pointee.ty() { Ty::Slice(id) => self.layouts.lends(self.layouts.slice_element(id)), t => self.layouts.lends(t) && !self.layouts.lends_unique(t) });
        one(ty) || self.layouts.sum(ty).is_some_and(|sum| sum.arms.iter().any(|t| one(*t)))
    }
    /// Those of `inner` a holder of `loans` still has, and the caller's own, which a loan on a
    /// parameter never ends.
    pub(super) fn known_inner(&self, loans: &[u32], inner: Vec<u32>) -> Vec<u32> {
        inner.into_iter().filter(|loan| loans.contains(loan) || self.callers(*loan)).collect()
    }
    /// A loan on what a parameter's referent borrows: the caller's data.
    fn callers(&self, loan: u32) -> bool {
        let (id, path) = self.decode(loan);
        loan & UNIQUE == 0 && id < self.parameters && path.first() == Some(&THROUGH)
    }
    /// What a value read out of the referent of a reference held in this local carries.
    pub(super) fn inner_of(&mut self, local: u32) -> Option<Vec<u32>> {
        if let Some(held) = self.holds.get(&local) { return held.through.clone(); }
        (local < self.parameters && matches!(self.locals[local as usize].ty, Ty::Borrow { .. })).then(|| vec![self.path_loan(local, vec![THROUGH])])
    }
    /// The reference parameter a value is, or lends on all of what it points at, where `loans` are
    /// on nothing else.
    pub(super) fn whole_parameter(&self, value: &Expr, loans: &[u32]) -> Option<u32> {
        let (Value::Address(at) | Value::ReadPlace(at) | Value::Move { place: at, .. }) = &value.kind else { return None };
        if !at.projections.is_empty() || at.pointer != matches!(value.kind, Value::Address(_)) { return None; }
        let parameter = if at.root < self.parameters { at.root } else { self.reborrowed_parameter(at.root)? as u32 };
        (matches!(self.locals[parameter as usize].ty, Ty::Borrow { .. }) && loans.iter().all(|loan| self.decode(*loan & !UNIQUE).0 == parameter)).then_some(parameter)
    }
    /// Where a field or payload is a reference with its lifetime written (`PositionPart::lent`),
    /// the position each loan of the value given for it is at: what the reference points at is
    /// lent for the reference's own lifetime, and what is there borrows for those its type names.
    /// Known of `&mut w`, and of a parameter given whole, whose referent's own loan (`THROUGH`)
    /// the value then carries too. None where the two are not told apart.
    pub(super) fn lent_apart(&mut self, part: &crate::compiler::semantic_types::PositionPart, value: &Expr, loans: &[u32]) -> Option<Vec<(usize, u32)>> {
        let (own, inside) = part.lent.as_ref()?;
        let (Value::Address(at) | Value::ReadPlace(at) | Value::Move { place: at, .. }) = &value.kind else { return None };
        if matches!(value.kind, Value::Address(_)) && !at.pointer {
            if at.root < self.parameters { return None; }
            let held = self.holds.get(&at.root).map(Held::everywhere).unwrap_or_default();
            return Some(loans.iter().flat_map(|loan| if held.iter().any(|h| h & !UNIQUE == loan & !UNIQUE) { inside.iter().map(|k| (*k, *loan)).collect() } else { vec![(*own, *loan)] }).collect());
        }
        if inside.is_empty() { return None; }
        let parameter = self.whole_parameter(value, loans)?;
        let through = self.path_loan(parameter, vec![THROUGH]);
        self.lend_again(&[through]);
        self.carried.push(through);
        Some(loans.iter().map(|loan| (*own, *loan)).chain(inside.iter().map(|k| (*k, through))).collect())
    }
    /// The same of a reference in a field of a local whose lifetimes are told apart: what the
    /// record holds at the positions the type it points at names (`PositionPart::lent`).
    pub(super) fn inner_of_field(&self, place: &Place) -> Option<Vec<u32>> {
        let [Projection::Field { ordinal }] = place.projections.as_slice() else { return None };
        if place.pointer { return None; }
        let held = self.holds.get(&place.root).filter(|held| held.positions.is_some())?;
        let table = self.layouts.nominal(place.root_ty).and_then(|name| self.layouts.positional.get(name))?;
        let (_, inside) = table.parts.get(*ordinal as usize)?.lent.as_ref()?;
        Some(held.at(inside))
    }
    /// What the statement carries past `mark` becomes `inner`: a reference read out of a slot,
    /// in place of the loan on the slot.
    pub(super) fn carry_inner(&mut self, mark: usize, inner: &[u32]) {
        let taken = self.carried.split_off(mark.min(self.carried.len()));
        self.lend_again(inner);
        self.release(&taken);
        self.carried.extend_from_slice(inner);
    }
    /// The lifetime of this function's a loan on a parameter stands for: what the argument
    /// itself is (`Own`), or what the value given borrows (`Inner`): a reference read out of
    /// the referent (`THROUGH`), or any loan of a parameter given whole. None for a loan on
    /// anything else.
    pub(super) fn lifetime_of(&self, root: u32) -> Option<Lifetime> {
        let (id, path) = self.decode(root);
        if id >= self.parameters { return None; }
        let p = id as usize;
        // What a parameter of a type with several lifetimes carries at one of them.
        if let [step] = path && (PART..PART + 32).contains(step) { return Some(Lifetime::Part(p, (step - PART) as usize)); }
        let by_value = !matches!(self.locals[p].ty, Ty::Borrow { .. });
        Some(if by_value || (path.first() == Some(&THROUGH) && root & UNIQUE == 0) { Lifetime::Inner(p) } else { Lifetime::Own(p) })
    }
    /// Of a loan read through a reference parameter to a record with several lifetimes, the
    /// record's lifetime position it was read at.
    fn through_part(&self, root: u32) -> Option<usize> {
        match self.decode(root).1 { [THROUGH, step] if (PART..PART + 32).contains(step) => Some((step - PART) as usize), _ => None }
    }
    /// The lifetime positions a field read through a reference parameter names: None unless the
    /// parameter is one the signature reads apart (`Reading::through`).
    pub(super) fn through_parts(&self, place: &Place) -> Option<Vec<usize>> {
        let p = place.root as usize;
        if !self.own.through.keys().any(|(q, _)| *q == p) { return None; }
        let Ty::Borrow { pointee: Pointee::Aggregate(index), .. } = self.locals[p].ty else { return None };
        let pointee = Ty::Aggregate(index);
        let table = self.layouts.nominal(pointee).and_then(|name| self.layouts.positional.get(name))?;
        // The whole record, read out (`*pair`): every position, each apart.
        if place.projections.is_empty() { return Some((0..table.count).collect()); }
        let Some(Projection::Field { ordinal }) = place.projections.first() else { return None };
        table.parts.get(*ordinal as usize).map(|part| part.named.clone())
    }
    /// A `return`: what is returned is held to this function's lifetimes (`Checker::own`).
    /// Each loan it carries on a parameter must be a lifetime the position it is returned at
    /// may carry. A value built here (`return Ok(r)`) is at its variant's position; a call
    /// whose result is split by variant, of this function's own result type, forwarded
    /// (`return choose(x, y, flag)`), is judged part by part; so is a value of a type with
    /// several lifetimes whose loans are known position by position (`return Pair(x, y)`, a
    /// holder, a call); any other value may be at any position that can hold a reference, and
    /// is held to all of them.
    pub(super) fn returned_sources(&self, value: &Expr) -> Result<()> {
        let _loan_time = crate::compiler::loan_time::span();
        self.returned_invariant(value)?;
        self.returned_referent()?;
        if let Some(wanted) = self.own.declared.as_ref().and_then(|d| d.mixed_result.as_deref())
            && let Err(root) = self.fits(self.forwarded_field(value), wanted, &self.carried)
            && let Some(lifetime) = self.lifetime_of(root & !UNIQUE) {
            let name = self.parameter_names.get(lifetime.parameter()).map_or("the argument", String::as_str);
            return Err(error(format!("lifetime may not live long enough: a loan from `{name}` does not fit the lifetime at its position in the result; sharing a type parameter with the result does not extend that loan")));
        }
        // For a direct read with a proven declared type, fields behind
        // a reference can be told apart. Keep every caller-side tie.
        let positions = self.own.body.as_ref().filter(|_| !self.declared_return(value)).unwrap_or(&self.own.positions);
        if positions.is_empty() || !self.layouts.lends(self.result) { return Ok(()); }
        let known: Option<&Vec<Vec<u32>>> = if self.own.by_variant && let (Value::Call(call), Some((at, definition, Held { variants: Some(parts), .. }))) = (&value.kind, &self.split)
            && *at == self.returned_at && call.definition == *definition && call.result == self.result { Some(parts) }
            else if self.own.by_lifetime && let Some((at, Held { positions: Some(parts), loans, .. })) = &self.parted
            && *at == self.returned_at && value.ty == self.result && same_loans(loans, &self.carried) { Some(parts) }
            // A local of the result's type whose variants are known (`let picked = Ok(left)`).
            else if self.own.by_variant && value.ty == self.result && let Value::ReadPlace(place) | Value::Move { place, .. } = &value.kind && place.projections.is_empty() && !place.pointer
                && let Some(Held { variants: Some(parts), loans, .. }) = self.holds.get(&place.root) && same_loans(loans, &self.carried) { Some(parts) }
            else { None };
        if let Some(parts) = known && parts.len() == positions.len() {
            for (tag, part) in parts.iter().enumerate() {
                if let Some(lifetime) = part.iter().filter_map(|root| self.lifetime_of(*root)).find(|lifetime| !self.own.statics.contains(lifetime) && !lifetime.within(&positions[tag])) {
                    return Err(error(self.outlived(lifetime, tag, false)));
                }
            }
            return Ok(());
        }
        let held_to: Vec<usize> = if self.own.by_lifetime { (0..positions.len()).collect() } else if !self.own.by_variant { vec![0] } else {
            match &value.kind {
                Value::Sum { arm, .. } => vec![*arm as usize],
                _ => {
                    let arms = self.layouts.sum(self.result).map(|sum| sum.arms.clone()).unwrap_or_default();
                    (0..positions.len()).filter(|tag| arms.get(*tag).is_none_or(|arm| self.layouts.lends(*arm))).collect()
                }
            }
        };
        let lifetimes = self.carried.iter().filter_map(|root| self.lifetime_of(*root).map(|l| (l, self.through_part(*root)))).collect::<Vec<_>>();
        for (lifetime, part) in lifetimes {
            if self.own.statics.contains(&lifetime) { continue; }
            let read_apart = |tag: usize| part.is_some_and(|k| self.own.through.get(&(lifetime.parameter(), tag)).is_some_and(|allowed| allowed.contains(&k)));
            if let Some(tag) = held_to.iter().copied().find(|tag| !lifetime.within(&positions[*tag]) && !read_apart(*tag)) {
                if self.own.by_lifetime && positions.iter().any(|position| lifetime.within(position)) {
                    let name = self.parameter_names.get(lifetime.parameter()).cloned().unwrap_or_default();
                    let shown = self.layouts.type_name(self.result).unwrap_or_default();
                    return Err(error(format!("lifetime may not live long enough: this returns a `{shown}` that borrows from `{name}`, and what it holds at each of its lifetime parameters is not known here, while not every one of them names `{name}`'s lifetime: build it at the `return` (`return {}(...)`), or bind it with `let` from a value whose parts are known", shown.split('<').next().unwrap_or(&shown))));
                }
                let any = held_to.len() > 1 && !matches!(value.kind, Value::Sum { .. }) && positions.iter().any(|position| lifetime.within(position));
                // Read apart, it is named by the lifetime its field's type writes.
                let named = match (lifetime, part) { (Lifetime::Inner(p), Some(k)) => Lifetime::Part(p, k), _ => lifetime };
                return Err(error(self.outlived(named, tag, any)));
            }
        }
        Ok(())
    }
    /// A `return` at a result `&'r T` whose `T` holds references: a caller reads through the
    /// result only the loans at the lifetimes `T` names (`Reading::referent`, `Held::through`),
    /// so what the returned value borrows from what a parameter holds (its `Inner` and `Part`
    /// loans, and the `Inner` of one whose referent it points into) must be within those. Without
    /// this, `fn widen<'r, 'b, 'c>(x: &'r Slot<&'c U64>, y: &'b U64) -> &'r Slot<&'b U64>:
    /// return x` let a caller read `'c`'s value as `'b`'s (review of 2026-12-11).
    fn returned_referent(&self) -> Result<()> {
        let Some(referent) = &self.own.referent else { return Ok(()) };
        let Ty::Borrow { pointee, .. } = self.result else { return Ok(()) };
        if !self.layouts.lends(pointee.ty()) { return Ok(()); }
        for root in &self.carried {
            let Some(found) = self.lifetime_of(*root) else { continue };
            // A reference into what a parameter points at points at what that holds too.
            let lifetime = match found {
                Lifetime::Own(p) => match self.locals[p].ty {
                    Ty::Borrow { pointee: held, .. } if self.layouts.lends(held.ty()) => Lifetime::Inner(p),
                    _ => continue,
                },
                other => other,
            };
            if self.own.statics.contains(&lifetime) || lifetime.within(referent) { continue; }
            let p = lifetime.parameter();
            let name = self.parameter_names.get(p).cloned().unwrap_or_default();
            let held = self.own.inner_names.get(p).filter(|names| !names.is_empty()).map(|names| format!(" (`{}`)", names.join("`, `"))).unwrap_or_default();
            return Err(error(format!("lifetime may not live long enough: this returns a reference to a value that may hold what `{name}` borrows{held}, where the signature says the value the result points at holds only what its own type names, and a caller reads through the result only those loans: give the result's referent the lifetimes of what `{name}` holds, or write that they outlive the ones it names")));
        }
        Ok(())
    }
    /// A single rigid type passed through unchanged carries exactly
    /// the input type's origins. Check the formal signature, since
    /// matching machine types at the call alone would be insufficient.
    fn forwarded_field<'e>(&self, mut value: &'e Expr) -> &'e Expr {
        while let Value::Call(call) = &value.kind
            && let [argument] = call.args.as_slice()
            && call.substitutions.as_slice() == [value.ty] && argument.ty == value.ty {
            let Some(sig) = self.signatures.values().find(|s| s.definition == call.definition) else { break };
            let rigid = Ty::Param { owner: call.definition, index: 0 };
            if sig.generics.len() != 1 || !sig.bounds.iter().all(Vec::is_empty)
                || !sig.predicates.is_empty() || !sig.projections.is_empty()
                || sig.params.as_slice() != [rigid] || sig.result != rigid { break; }
            value = argument;
        }
        value
    }

    /// A `return` at a result that holds a `&mut` to a value naming lifetimes (`Tied`): a value
    /// that points into what a parameter points at, at a field path read from the signature,
    /// keeps the lifetimes written there, which must be the result's; from any other place of
    /// the parameter, or read through it, every lifetime inside it must be every one under the
    /// result's `&mut`s (Rust: "mutable references are invariant over their type parameter").
    fn returned_invariant(&self, value: &Expr) -> Result<()> {
        let Some(tied) = self.own.tied.clone() else { return Ok(()) };
        let fields = if !tied.families.is_empty() && let Value::Aggregate(values) = &value.kind
            && let Some((at, fields)) = self.built.as_ref().and_then(|built| built.last())
            && *at == self.returned_at && fields.len() == values.len()
            && same_loans(&fields.concat(), &self.carried) { Some((values, fields)) } else { None };
        for root in &self.carried {
            let Some(lifetime) = self.lifetime_of(*root) else { continue };
            let p = lifetime.parameter();
            if let Some(failure) = tied.families.get(p).and_then(|checks| checks.iter().find(|check| {
                let source = if let (Some(k), Some((values, loans))) = (check.field, fields)
                    && let (Some(member), Some(taken)) = (values.get(k), loans.get(k)) {
                    if !taken.contains(root) { return false; }
                    member
                } else { value };
                if check.compatible.is_empty() { return true; }
                // A direct read or move out of the immutable parameter,
                // or returning that parameter intact. A write through
                // a pointer cannot justify a field correspondence.
                let source = self.forwarded_field(source);
                let (Value::ReadPlace(at) | Value::Move { place: at, .. }) = &source.kind else { return true };
                if at.root as usize != p || at.pointer || at.mutable { return true; }
                let field = match at.projections.as_slice() {
                    [Projection::Field { ordinal }] => Some(*ordinal as usize),
                    [] if fields.is_none() && at.root_ty == self.result => check.field,
                    _ => None,
                };
                field.is_none_or(|k| !check.compatible.contains(&k))
            })) {
                let (want, have) = (&failure.want, &failure.have);
                let name = self.parameter_names.get(p).cloned().unwrap_or_default();
                return Err(error(format!("lifetime may not live long enough: this returns a value borrowed from `{name}`: the lending family result requires `{want}` where it supplies `{have}`: keep the step and each borrowed element at their declared lifetimes")));
            }
            let path = self.decode(*root).1;
            let known = (matches!(lifetime, Lifetime::Own(_)) && path.iter().all(|step| *step < PART))
                .then(|| tied.paths.get(p).and_then(|paths| paths.iter().find(|(at, _)| at.as_slice() == path)).map(|(_, differs)| differs)).flatten();
            let differs = match known { Some(differs) => differs.as_ref(), None => tied.whole.get(p).and_then(Option::as_ref) };
            let Some((wanted, held)) = differs else { continue };
            let name = self.parameter_names.get(p).cloned().unwrap_or_default();
            let shown = |l: &String| if l.starts_with("'#") { "an elided lifetime".to_string() } else { format!("`{l}`") };
            return Err(error(format!("lifetime may not live long enough (an invariant position): this returns a `&mut` that points into what `{name}` points at, whose type holds {} where the result's `&mut` points at a type that holds {}; a `&mut` makes the type it points at invariant, so those must be one lifetime, not one that outlives the other: a caller could write a value of the result's lifetime there, where `{name}`'s holds longer ones. Write the same lifetime in both places", shown(held), shown(wanted))));
        }
        Ok(())
    }
    /// A value built at a `return`, where the result's parts name different lifetimes below
    /// its top (`Reading::nest`): each variant, record or literal written there is held to the
    /// part of the result's type it is built as, field by field (review of stage 3: `q4`, `q10`,
    /// `s7`, `Some(Pair(y, x))` for `Option<Pair<'a, 'b>>` passed while held as one set).
    pub(super) fn nested_sources(&self, expr: &a::Expr, nest: &Nest, built: &[(std::ops::Range<usize>, Vec<Vec<u32>>)]) -> Result<()> {
        let _loan_time = crate::compiler::loan_time::span();
        let loans_of = |at: &std::ops::Range<usize>| built.iter().rev().find(|(span, _)| span == at).map(|(_, each)| each);
        let mut pending: Vec<(&a::Expr, &Nest, Option<Vec<u32>>)> = vec![(expr, nest, None)];
        while let Some((expr, nest, given)) = pending.pop() {
            // A record literal or a variant written here is looked into below; any other value
            // given for a part with parts of its own (a local, a call's result) is held to the
            // part as it is held (second review of stage 3: `q2`, `q5`, `q8`).
            let built_here = match &expr.kind {
                a::Expression::Record(_) => loans_of(&expr.span).is_some(),
                // `Variant(a, b)` records its values together, at the first's span.
                a::Expression::Call(_, args) => loans_of(&expr.span).is_some() || (args.len() > 1 && loans_of(&args[0].span).is_some()),
                _ => false,
            };
            if !built_here {
                if let Some(loans) = &given { self.held_to_nest(expr, nest, loans)?; }
                continue;
            }
            let a::Expression::Call(callee, args) = &expr.kind else {
                // A literal `.{l: b, r: a}` of a record part.
                if let (a::Expression::Record(fields), Nest::Fields(parts)) = (&expr.kind, nest) && let Some(each) = loans_of(&expr.span) {
                    for (index, (label, value)) in fields.iter().enumerate() {
                        let Some((_, part)) = parts.iter().find(|(name, _)| name == label) else { continue };
                        self.part_sources(value, part, each.get(index), &mut pending)?;
                    }
                }
                continue;
            };
            let name = match &callee.kind { a::Expression::Name(n) => n.as_str(), a::Expression::Field(_, n) => n.as_str(), _ => continue };
            let name = name.split('@').next().unwrap_or(name);
            let empty = Vec::new();
            let each = loans_of(&expr.span).unwrap_or(&empty);
            match nest {
                Nest::Variants(variants) => {
                    let Some((_, Some(payload))) = variants.iter().find(|(v, _)| v.split('@').next().unwrap_or(v) == name) else { continue };
                    match (args.as_slice(), payload) {
                        ([one], _) => self.part_sources(one, payload, each.first(), &mut pending)?,
                        // `Variant(a, b)`: built as a record of its values (calls.rs).
                        (many, Nest::Fields(parts)) => if let Some(together) = loans_of(&many[0].span) {
                            for (index, (value, (_, part))) in many.iter().zip(parts).enumerate() { self.part_sources(value, part, together.get(index), &mut pending)?; }
                        },
                        _ => {}
                    }
                }
                Nest::Fields(parts) => for (index, (value, (_, part))) in args.iter().zip(parts).enumerate() { self.part_sources(value, part, each.get(index), &mut pending)?; },
                Nest::Leaf(..) => {}
            }
        }
        Ok(())
    }
    /// `nested_sources`, one value built into a part: a leaf is held to its lifetimes, and a part
    /// with parts of its own is looked into.
    fn part_sources<'e>(&self, value: &'e a::Expr, part: &'e Nest, loans: Option<&Vec<u32>>, pending: &mut Vec<(&'e a::Expr, &'e Nest, Option<Vec<u32>>)>) -> Result<()> {
        let Nest::Leaf(held) = part else { pending.push((value, part, loans.cloned())); return Ok(()) };
        let Some((allowed, words)) = held else { return Ok(()) };
        self.leaf_sources(loans.map(Vec::as_slice).unwrap_or(&[]), allowed, words)
    }
    /// A value not built here, given for a part with parts of its own: a local of a record with
    /// several lifetimes, field by field by what it holds at each (`Held::positions`); any other
    /// value, every loan it carries at every part.
    fn held_to_nest(&self, value: &a::Expr, nest: &Nest, loans: &[u32]) -> Result<()> {
        if let (a::Expression::Name(name), Nest::Fields(parts)) = (&value.kind, nest)
            && let Some(local) = self.scope.get(name)
            && let Some(held) = self.holds.get(&local.id).filter(|held| held.positions.is_some())
            && let Some(table) = self.layouts.nominal(local.ty).and_then(|n| self.layouts.positional.get(n))
            && table.parts.len() == parts.len() {
            for (part, (_, nested)) in table.parts.iter().zip(parts) {
                let at: Vec<u32> = held.at(&part.named).into_iter().filter(|loan| loans.contains(loan)).collect();
                self.whole_to_nest(&at, nested)?;
            }
            return Ok(());
        }
        self.whole_to_nest(loans, nest)
    }
    /// Every loan held to every leaf of a part.
    fn whole_to_nest(&self, loans: &[u32], nest: &Nest) -> Result<()> {
        match nest {
            Nest::Leaf(Some((allowed, words))) => self.leaf_sources(loans, allowed, words),
            Nest::Leaf(None) => Ok(()),
            Nest::Fields(parts) => { for (_, part) in parts { self.whole_to_nest(loans, part)?; } Ok(()) }
            Nest::Variants(variants) => { for part in variants.iter().filter_map(|(_, part)| part.as_ref()) { self.whole_to_nest(loans, part)?; } Ok(()) }
        }
    }
    fn leaf_sources(&self, loans: &[u32], allowed: &[Lifetime], words: &[String]) -> Result<()> {
        for root in loans {
            let Some(lifetime) = self.lifetime_of(*root) else { continue };
            if self.own.statics.contains(&lifetime) || lifetime.within(allowed) { continue; }
            let p = lifetime.parameter();
            let name = self.parameter_names.get(p).cloned().unwrap_or_default();
            let own = match lifetime { Lifetime::Own(_) => self.own.own_names.get(p).cloned().flatten(), _ => self.own.inner_names.get(p).and_then(|names| names.first().cloned()) };
            let what = match &own { Some(own) => format!("`{name}` (`{own}`)"), None => format!("`{name}`") };
            let promise = if words.is_empty() { "a part of the result that names no lifetime of it".to_string() } else { format!("a part of the result where the signature promises {}", words.iter().map(|w| format!("`{w}`")).collect::<Vec<_>>().join(", ")) };
            // A part below the depth the result is read to (`Reading::nest`) is held to every
            // lifetime it names: a value there must outlive each of them (review of stage 4).
            let deep = words.len() >= 2 && own.as_ref().is_some_and(|own| words.contains(own));
            let others: Vec<&String> = words.iter().filter(|w| Some(*w) != own.as_ref()).collect();
            let fix = match (&own, words.first()) {
                (Some(own), Some(_)) if deep => format!("this part is nested deeper than the result's lifetimes are read apart, so a value in it outlives every lifetime it names: write {}, or return it at a shallower part", others.iter().map(|w| format!("`{own}: {w}`")).collect::<Vec<_>>().join(" and ")),
                (Some(own), Some(wanted)) => format!("write `{own}: {wanted}`, or give `{name}` the lifetime `{wanted}`"),
                (None, Some(wanted)) => format!("give `{name}` the lifetime `{wanted}`"),
                _ => format!("build this part from what its type names"),
            };
            return Err(error(format!("lifetime may not live long enough: this returns a value borrowed from {what} in {promise}: {fix}, and a caller keeps it lent while the result is in use")));
        }
        Ok(())
    }
    /// "lifetime may not live long enough": a returned value carries `lifetime`, which the
    /// result's position `tag` does not name. `any`: some other variant names it, and the
    /// value could be any of them.
    fn outlived(&self, lifetime: Lifetime, tag: usize, any: bool) -> String {
        let p = lifetime.parameter();
        let name = self.parameter_names.get(p).cloned().unwrap_or_default();
        let promised = self.own.spoken.get(tag).filter(|words| !words.is_empty()).map(|words| words.iter().map(|w| format!("`{w}`")).collect::<Vec<_>>().join(", "));
        // An elided lifetime in the result is promised by the parameters elision took it from.
        let elided_from: Vec<String> = self.own.positions.get(tag).map(|position| {
            let mut from: Vec<String> = Vec::new();
            for lifetime in position { if let Some(n) = self.parameter_names.get(lifetime.parameter()) && !from.contains(n) { from.push(n.clone()); } }
            from
        }).unwrap_or_default();
        let promise = match &promised {
            Some(words) => format!("where the signature promises {words}"),
            None if !elided_from.is_empty() => format!("where the result's elided lifetime is {}'s", elided_from.iter().map(|n| format!("`{n}`")).collect::<Vec<_>>().join(" and ")),
            None => "where the signature's result names no lifetime this could be".to_string(),
        };
        // A closure's body: `self` is what it captured.
        let closure = name == "self" && self.scope.get("self").is_some_and(|local| {
            let ty = match local.ty { Ty::Borrow { pointee, .. } => pointee.ty(), t => t };
            self.layouts.nominal(ty).is_some_and(|n| n.starts_with("Closure#"))
        });
        if closure && !elided_from.is_empty() && !elided_from.iter().any(|n| n == "self") {
            let from = elided_from.iter().map(|n| format!("`{n}`")).collect::<Vec<_>>().join(" and ");
            return format!("lifetime may not live long enough: this closure gives back what it captured, and its result's elided lifetime is its argument's ({from}): return what the argument lends, pass what was captured as an argument instead, or take no reference argument, so that the result is what the closure holds");
        }
        if any {
            return format!("lifetime may not live long enough: this returns a value that borrows from `{name}` and is not built here, so it could be any variant, and not every variant names `{name}`'s lifetime: write the variant at the `return` (`return Ok(...)`), or give each variant that lifetime");
        }
        let inside_allowed = matches!(lifetime, Lifetime::Own(_)) && self.own.positions.get(tag).is_some_and(|position| position.contains(&Lifetime::Inner(p)));
        if inside_allowed {
            let inner = self.own.inner_names.get(p).and_then(|names| names.first().cloned()).map_or(String::new(), |n| format!(" (`{n}`)"));
            return format!("lifetime may not live long enough: this returns a value that may point into what `{name}` refers to, {promise}, which is only what that value borrows{inner}: return what is read out of it (a field that is a reference or holds one), or name `{name}`'s own lifetime in the result (`{name}: &'a T` and `'a` there), and a caller keeps it lent while the result is in use");
        }
        // A value that holds several lifetimes as one set (a sum or alias of a record with
        // several, a record behind a reference read whole): it may borrow for any of them.
        let several = self.own.inner_names.get(p).filter(|names| names.len() >= 2);
        if let (Lifetime::Inner(_), Some(names)) = (lifetime, several) {
            let listed = names.iter().map(|n| format!("`{n}`")).collect::<Vec<_>>().join(" and ");
            return format!("lifetime may not live long enough: this returns a value borrowed from `{name}`, which holds {listed} as one set of loans here, so what is returned may borrow for any of them, {promise}: return a field read from `{name}` itself, whose lifetime is its own (`(*{name}).field`, or a field of a value given by value), or give `{name}`'s lifetimes the one the result names, and a caller keeps it lent while the result is in use");
        }
        let own = match lifetime {
            Lifetime::Own(_) => self.own.own_names.get(p).cloned().flatten(),
            Lifetime::Inner(_) => self.own.inner_names.get(p).and_then(|names| names.first().cloned()),
            Lifetime::Part(_, k) => self.own.inner_names.get(p).and_then(|names| names.get(k).or(names.first()).cloned()),
        };
        let wanted = promised.as_ref().and_then(|_| self.own.spoken.get(tag).and_then(|words| words.first().cloned()));
        // Nothing at `'a` is refused at `'a`: the lifetime it is at was left out, and has no name.
        let own = if matches!(lifetime, Lifetime::Part(..)) { own.filter(|own| Some(own) != wanted.as_ref()) } else { own };
        let fix = match (&own, &wanted) {
            (Some(own), Some(wanted)) if own != wanted => format!("write `{own}: {wanted}`, or give `{name}` the lifetime `{wanted}`"),
            (Some(own), _) => format!("name `{own}` in the result where this is returned"),
            (None, Some(wanted)) => format!("give `{name}` the lifetime `{wanted}`"),
            (None, None) if !elided_from.is_empty() => format!("give `{name}` and the result one lifetime (`{name}: &'a T` and `-> &'a U`), and `{}` too if the result may be either", elided_from[0]),
            (None, None) => format!("give `{name}` a lifetime and name it in the result (`fn f<'a>({name}: &'a T) -> &'a U`)"),
        };
        let what = match &own { Some(own) => format!("`{name}` (`{own}`)"), None => format!("`{name}`") };
        format!("lifetime may not live long enough: this returns a value borrowed from {what}, {promise}: {fix}, and a caller keeps it lent while the result is in use")
    }
    pub(super) fn external_origin(&self, root: u32) -> bool {
        let _loan_time = crate::compiler::loan_time::span();
        // `&v` of a view: it points into this frame, which ends with the call (adversarial
        // review round 15: `return &s` of a view parameter). A plain loan on a view's id
        // stands for the references it carries instead.
        // Of a `&` parameter, the view it points at is the caller's (`&*nodes` of
        // `nodes: &'a Arena<Node<'a>>`), judged by the parameter's own lifetime. (Of a `&mut`
        // one, `return` says what the result must name, below.)
        if self.decode(root).1 == [VIEW_ITSELF, 0] { return false; }
        // `&w.s` of a part that holds references (`storage_loan`): this frame's, as `&w` is.
        if let [_, .., VIEW_ITSELF] = self.decode(root).1 { return false; }
        if self.decode(root).1 == [VIEW_ITSELF] { let id = self.decode(root).0; return id < self.parameters && matches!(self.locals[id as usize].ty, Ty::Borrow { mutable: false, .. }); }
        // What a reference parameter points through is the caller's, and so is what a
        // parameter given by value carries at a lifetime position of its type.
        if self.decode(root).1.first() == Some(&THROUGH) { return self.decode(root).0 < self.parameters; }
        if let [step] = self.decode(root).1 && (PART..PART + 32).contains(step) { return self.decode(root).0 < self.parameters; }
        let (id, path) = self.decode(root);
        // A part of a local or parameter (`&m.data`) is judged by the part's own type: a part
        // that holds no reference is storage of this frame however much the whole holds
        // (review: `return m.data.slice()` of a view `m` pointed into a dead frame).
        // A reference held by the root (`(*value).data` of `value: &Vec<T>`) is a path into the
        // caller's memory and is judged as before, by the root.
        let whole = self.locals[id as usize].ty;
        let by_value = !path.is_empty() && !matches!(whole, Ty::Borrow { .. });
        let ty = if by_value { match self.part_type(whole, path) { Some(part) => part, None => return false } } else { whole };
        if by_value && !self.layouts.lends(ty) { return false; }
        // Read through a `'self` field, it points into the record itself, and nothing beside the
        // loan says so: this frame's, as the record is.
        if by_value && self.standing_path(whole, path) { return false; }
        if id >= self.parameters {
            // A local that holds a reference is not where the reference points: what it
            // borrows is carried beside it and is judged on its own.
            return self.layouts.lends(ty);
        }
        if root & UNIQUE != 0 { self.layouts.lends_unique(ty) }
        else { self.layouts.lends(ty) && !matches!(ty, Ty::Borrow { mutable: true, .. }) }
    }
    /// Whether `root` points into storage owned by the current stack frame rather than
    /// external memory passed through an entry borrow/view parameter.
    pub(super) fn tail_borrows_frame(&self, root: u32) -> bool {
        let (id, path) = self.decode(root);
        if path == [VIEW_ITSELF, 0] { return true; }
        if let [_, .., VIEW_ITSELF] = path { return true; }
        if path == [VIEW_ITSELF] {
            return !(id < self.parameters && matches!(self.locals[id as usize].ty, Ty::Borrow { .. }));
        }
        if path.first() == Some(&THROUGH) { return id >= self.parameters; }
        if let [step] = path && (PART..PART + 32).contains(step) { return id >= self.parameters; }
        let whole = self.locals[id as usize].ty;
        let by_value = !path.is_empty() && !matches!(whole, Ty::Borrow { .. });
        let ty = if by_value {
            match self.part_type(whole, path) { Some(part) => part, None => return true }
        } else { whole };
        if by_value && !self.layouts.lends(ty) { return true; }
        if by_value && self.standing_path(whole, path) { return true; }
        !self.layouts.lends(ty)
    }
    /// The type of the part a loan path reaches in a value of type `ty`: field ordinals, and
    /// array elements at a literal index (`INDEX | k`). `None` when the path says no more than
    /// that (a marker, a reference on the way, a step this cannot follow).
    fn part_type(&self, mut ty: Ty, path: &[u32]) -> Option<Ty> {
        let _loan_time = crate::compiler::loan_time::span();
        const INDEX: u32 = 1 << 31;
        for step in path {
            if *step == THROUGH || *step == VIEW_ITSELF || *step >= PART { return None; }
            let layout = self.layouts.get(ty)?;
            ty = if step & INDEX != 0 {
                let Kind::Array(element, _) = layout.kind else { return None };
                element
            } else {
                if !matches!(layout.kind, Kind::Record(_)) { return None; }
                layout.fields.get(*step as usize)?.ty
            };
        }
        Some(ty)
    }
    /// After an operation whose result holds no reference: the loans as they were before its
    /// operands were read, and nothing its operands left to be settled. An operand that read a
    /// view's field (`console.print_int(view.at)`) repeated the view's loans; ending the
    /// loans without their entries let the statement's end release them a second time, and
    /// the view's own count with them (until 2026-12-09: the source of a view could then be
    /// closed while the view was in use).
    pub(super) fn unlend(&mut self, (lent, unsettled): (Lent, usize)) {
        let _loan_time = crate::compiler::loan_time::span();
        self.put_back(lent);
        self.carried.truncate(unsettled);
    }
    /// The loans before an operation's operands are read: `keep` and `unlend` put them back.
    pub(super) fn lent(&self) -> Lent { Lent { loans: self.loans.clone(), joined: self.joined.len() } }
    /// The loans as they were, with those the operands joined to a holder since (`join_held`).
    pub(super) fn put_back(&mut self, lent: Lent) {
        self.loans = lent.loans;
        if self.joined.len() > lent.joined {
            let joined = self.joined[lent.joined..].to_vec();
            self.lend_again(&joined);
        }
    }
    /// After a call: a result that holds a reference keeps every loan its arguments took;
    /// any other result ends them.
    pub(super) fn keep(&mut self, saved: Lent, mark: usize, result: Ty) {
        let _loan_time = crate::compiler::loan_time::span();
        if !self.layouts.lends(result) { self.put_back(saved); self.carried.truncate(mark); return; }
        self.carried.truncate(mark);
        // A loan joined to a holder is the holder's, not the result's.
        let mut before = saved.loans;
        for loan in &self.joined[saved.joined..] {
            let count = before.entry(loan & !UNIQUE).or_default();
            if loan & UNIQUE != 0 { count.1 += 1; } else { count.0 += 1; }
        }
        let saved = before;
        let taken = self.loans.iter().flat_map(|(root, (shared, unique))| {
            let before = saved.get(root).copied().unwrap_or_default();
            std::iter::repeat_n(*root, shared.saturating_sub(before.0)).chain(std::iter::repeat_n(*root | UNIQUE, unique.saturating_sub(before.1)))
        }).collect::<Vec<_>>();
        self.carried.extend(taken);
    }
    /// Holders, from this block or one around it, that `body` never names. For a branch that
    /// leaves the function: nothing after the branch runs on its path, so their loans end there.
    pub(super) fn unread_holders(&self, body: &[a::Statement]) -> Vec<u32> {
        let _loan_time = crate::compiler::loan_time::span();
        self.holds.keys().copied().filter(|local| {
            let disposed = self.disposal_reads(*local);
            let mut names = self.scope.iter().filter(|(_, held)| held.id == *local).map(|(name, _)| name);
            names.next().is_some_and(|name| !crate::compiler::lending::held(body, name, disposed)) && names.next().is_none()
        }).collect()
    }
    /// For a branch that leaves the function: holders from a block around it that `body`
    /// names lend to their last use in the branch, as a name bound there does. Nothing after
    /// the branch runs on its path, and the branch's loans and holders are not carried on
    /// (`If`, `match_statement`), so what the holder borrows is free in the rest of the branch
    /// once nothing there reads it: `c.discard()` or a disposal its scope's end makes, then
    /// `return shut(b)` of what `c` borrowed (review round 3, `g13`).
    pub(super) fn adopt_read_holders(&mut self, body: &[a::Statement]) {
        let _loan_time = crate::compiler::loan_time::span();
        for local in self.holds.keys().copied().collect::<Vec<_>>() {
            let disposed = self.disposal_reads(local);
            let mut names = self.scope.iter().filter(|(_, held)| held.id == local).map(|(name, _)| name.clone());
            let (Some(name), None) = (names.next(), names.next()) else { continue };
            if crate::compiler::lending::held(body, &name, disposed) && !self.adopt.iter().any(|(_, adopted, _)| *adopted == local) { self.adopt.push((name, local, Default::default())); }
        }
    }
    /// What a refusal of a use of `root` adds where a holder that its scope's end discards,
    /// reading what it borrows, keeps `root` lent: which, and what to write.
    pub(super) fn lent_to_disposal(&self, root: u32) -> String {
        let _loan_time = crate::compiler::loan_time::span();
        let holder = self.holds.iter().find(|(local, held)| self.disposal_reads(**local) && held.loans.iter().any(|loan| self.overlaps(*loan & !UNIQUE, root)));
        let Some((local, _)) = holder else { return String::new() };
        let Some((name, _)) = self.scope.iter().find(|(name, held)|
            held.id == *local && !name.contains(['?', '#']) && !name.starts_with("_unnamed")) else {
            return ": a temporary owner holds a reference into it, and its scope's end discards it, which reads what it borrows".into();
        };
        format!(": `{name}` holds a reference into it, and its scope's end discards it, which reads what it borrows; end `{name}` before this (`{name}.discard()`), or hand it on")
    }
    /// Whether the end of this local's scope runs a disposal that may read what the value
    /// borrows: a value that is moved, not copied, that holds a reference and is not ended by
    /// doing nothing. Its loans last to that disposal on every path that makes it, as a
    /// `using` owner's do, and not only to its last written use.
    pub(super) fn disposal_reads(&self, local: u32) -> bool {
        let _loan_time = crate::compiler::loan_time::span();
        let Some(ty) = self.locals.get(local as usize).map(|local| local.ty) else { return false };
        let p = self.layouts.properties(ty);
        !p.copy && !p.implicit_discard && self.layouts.lends(ty)
    }
    /// Whether the local is an owner that borrows, held on no path here, that no statement of
    /// `body` after `index` names: it was moved away, so its scope's end has nothing of it
    /// to dispose of, and nothing assigns it again.
    pub(super) fn moved_away(&self, local: u32, body: &[a::Statement], index: usize) -> bool {
        let _loan_time = crate::compiler::loan_time::span();
        self.disposal_reads(local) && self.flow.gone(local) && {
            let mut names = self.scope.iter().filter(|(_, held)| held.id == local).map(|(name, _)| name);
            names.next().is_some_and(|name| crate::compiler::lending::last(body, index + 1, name).is_none()) && names.next().is_none()
        }
    }
    /// Whether `name = value` gives the local a new value whose loans replace the old ones
    /// (strong update, OWNERSHIP-DESIGN §4): a local that holds a reference, or a record or sum
    /// that holds references and whose scope's end reads nothing of them. An owner that borrows
    /// keeps the rule that what it is given borrows only what it already borrows.
    pub(super) fn rebinds(&self, local: &Local) -> bool {
        if self.modelled() { return false; }
        match local.ty {
            Ty::Borrow { .. } => true,
            Ty::Aggregate(_) | Ty::Sum(_) => self.layouts.lends(local.ty) && !self.disposal_reads(local.id) && !self.layouts.borrowed_parameter(local.ty),
            _ => false,
        }
    }
    /// The last statement of `body` at or after `from` that uses the local `name` is: a
    /// written use, or the disposal its scope's end makes where that reads what it borrows.
    pub(super) fn last_use(&self, body: &[a::Statement], from: usize, name: &str, local: u32) -> Option<usize> {
        let _loan_time = crate::compiler::loan_time::span();
        if self.locals.get(local as usize).is_some_and(|held| (held.mutable || self.beyond.contains_key(&local)) && self.rebinds(held)) { return crate::compiler::lending::last_live(body, from, name, self.beyond.get(&local).copied().unwrap_or_default()); }
        crate::compiler::lending::last_held(body, from, name, self.disposal_reads(local))
    }
    /// A value written through `&mut` into a place this local holds itself (`all.push_mut(&a)`
    /// of `all: Vec<&U64>`): the local carries its loan too, at every position of its type,
    /// until the local's last use (stage 5).
    pub(super) fn join_held(&mut self, local: u32, loan: u32) {
        let _loan_time = crate::compiler::loan_time::span();
        let Some(held) = self.holds.get_mut(&local) else { return };
        if held.loans.contains(&loan) {
            // Held already, but at some position or variant only: what was written may be at any.
            let mut grown = false;
            for at in held.positions.iter_mut().flatten().chain(held.variants.iter_mut().flatten()) { if !at.contains(&loan) { at.push(loan); grown = true; } }
            // As what is read out of its referent does: a cell that comes to point at the value
            // it is in (`r.next.set(r)`) holds the loan `r` had on that value.
            if held.through.as_ref().is_some_and(|through| !through.contains(&loan)) { held.through = None; grown = true; }
            if grown { held.through = None; self.joins += 1; }
            return;
        }
        self.joins += 1;
        self.joined.push(loan);
        held.loans.push(loan);
        held.through = None;
        for position in held.positions.iter_mut().flatten() { position.push(loan); }
        for variant in held.variants.iter_mut().flatten() { variant.push(loan); }
        self.lend_again(&[loan]);
    }
    /// Whether a parameter of this type gives a place its caller holds that may hold a reference.
    pub(super) fn caller_holds(&self, ty: Ty) -> bool {
        match ty { Ty::Borrow { pointee, .. } => self.layouts.carries(pointee.ty()) || matches!(pointee.ty(), Ty::Param { .. }), t => self.layouts.carries(t) }
    }
    /// Loans a value carries that is written into what a parameter points at: the caller reads it
    /// there after this function returns, so each lasts to the end of the function, on every path
    /// from here (`KEPT`, a holder no name has). `(*d).q = v` and then `(*d).s = v` would leave
    /// two `&mut` to one place; `put(d, &*v)` and then `*v = 3` would change what `d` reads
    /// through `&`. Only loans taken here: what a parameter was given (`THROUGH`, a position of
    /// a record given by value) is lent by the caller already.
    pub(super) fn keep_for_caller(&mut self, loans: &[u32]) {
        for loan in loans {
            let (root, path) = self.decode(*loan & !UNIQUE);
            // Behind a `&` nothing is written, so there is nothing to keep it from.
            if *loan & UNIQUE == 0 && self.locals.get(root as usize).is_some_and(|local| matches!(local.ty, Ty::Borrow { mutable: false, .. })) { continue; }
            let taken = match path.first() {
                // Through a name of this function (`let w = v`, `(*d).q = w`): what `w` points at.
                // (Storage of this frame written there is refused before this.)
                _ if root >= self.parameters => true,
                Some(step) => *step != THROUGH && !(PART..PART + 32).contains(step),
                None => *loan & UNIQUE != 0 || matches!(self.locals[root as usize].ty, Ty::Borrow { mutable: true, .. }),
            };
            if !taken { continue; }
            if super::core_emit::recording() && let Some(name) = self.local_name(root) { super::core_emit::record_kept(&name, *loan & !UNIQUE); }
            // Made where something is first kept: one missing holds nothing.
            self.holds.entry(KEPT).or_default();
            self.join_held(KEPT, *loan);
        }
    }
    /// Whether what `root` names was written where the caller keeps it (`keep_for_caller`).
    pub(super) fn kept_by_caller(&self, root: u32) -> bool {
        self.holds.get(&KEPT).is_some_and(|held| held.loans.iter().any(|loan| self.overlaps(*loan & !UNIQUE, root)))
    }
    /// A value that holds references, written into `place` (a part of a local, or anything
    /// reached through a reference), carrying `written`. Invariance, read as sets of loans
    /// (LIFETIMES-DESIGN.md §4.2): the place's value must go on holding only what its holders
    /// account for. Which value the place is in is known only as what the reference written
    /// through borrows, so every one of those values (`targets`) and every holder that borrows
    /// one of them takes the loans on (`join_held`): a holder that reads the place later keeps
    /// what was put there. Where a target is what a parameter points at, its caller holds it,
    /// so what is written must be what that place may hold by the signature (`places_all`), and
    /// nothing of this function's own. A place whose declared type is known is held to that
    /// type instead, position by position (`Checker::fits`). Gives whether it is written through a
    /// reference into a local of this function.
    pub(super) fn write_into(&mut self, place: &Place, value: &Expr, written: &[u32]) -> Result<bool> {
        if written.is_empty() { return Ok(false); }
        super::core_emit::record_loan(super::core_emit::Counted::Write);
        let _loan_time = crate::compiler::loan_time::span();
        let start: Vec<u32> = if place.pointer && self.holds.contains_key(&place.root) { self.holds[&place.root].loans.iter().map(|loan| self.decode(loan & !UNIQUE).0).collect() } else { vec![place.root] };
        // Written into a local itself, and not through what it holds, it is in that local alone.
        let targets = if place.pointer { self.write_targets(start) } else { start };
        // A parameter reached: what it points at is its caller's. One whose referent holds no
        // reference is never what a value that holds one is written into (`token: &mut GhostToken<G>`).
        let parameters: Vec<usize> = targets.iter().copied().filter(|t| *t < self.parameters && (place.pointer || *t != place.root)).map(|t| t as usize)
            .filter(|p| self.caller_holds(self.locals[*p].ty)).collect();
        let fits = self.declared_place(place).is_some_and(|wanted| self.fits(value, &wanted, written).is_ok());
        for loan in written.iter().filter(|_| !fits) {
            match self.lifetime_of(*loan) {
                Some(lifetime) => for p in &parameters {
                    let allowed = self.own.places_all.get(*p).map(Vec::as_slice).unwrap_or(&[]);
                    if self.own.statics.contains(&lifetime) || lifetime.within(allowed) { continue; }
                    let name = |q: usize| self.parameter_names.get(q).cloned().unwrap_or_default();
                    let given = name(lifetime.parameter());
                    let what = if matches!(lifetime, Lifetime::Own(_)) { format!("`{given}`") } else { format!("what `{given}` holds") };
                    return Err(error(format!("lifetime may not live long enough (an invariant position): this writes a value that borrows {what} into what `{}` points at, through `&mut`, and the signature does not say that {what} outlives every lifetime `{}` holds there: a value written through `&mut` must borrow only what the place may already hold; give {what} the lifetime the place holds", name(*p), name(*p))));
                },
                None => if let Some(p) = parameters.first() {
                    let lent = self.decode(*loan & !UNIQUE).0;
                    let what = self.local_name(lent).map_or_else(|| "a value of this function".to_string(), |n| format!("`{n}`"));
                    let name = self.parameter_names.get(*p).cloned().unwrap_or_default();
                    return Err(error(format!("borrowed value does not live long enough: this writes a reference to {what} into what `{name}` points at, which its caller holds after this function returns: write there only what `{name}`'s signature lets it hold")));
                },
            }
        }
        let holders = self.write_readers(&targets);
        if holders.is_empty() && parameters.is_empty() {
            return Err(error("a value that holds a reference is written here through a reference whose place is not known: write it through a reference to a local, or a parameter, or in a function whose signature names the place's lifetimes"));
        }
        // A holder with several lifetimes takes each loan on at all of them: which one the place
        // is at is not followed, and holding more is only stricter.
        for local in holders { for loan in written { self.join_held(local, *loan); } }
        if !parameters.is_empty() { self.keep_for_caller(written); }
        Ok(place.pointer && targets.iter().any(|t| *t >= self.parameters))
    }
    /// The values a write through a reference into one of `start` may land in: each, and what
    /// each holds a loan on, transitively (a `GhostCell` reached through a reference read out of
    /// another one's node). A reference's place is known only as what it borrows.
    pub(super) fn write_targets(&self, start: Vec<u32>) -> Vec<u32> {
        let mut targets = start;
        let mut at = 0;
        while at < targets.len() {
            let local = targets[at];
            at += 1;
            for loan in self.holds.get(&local).map(|held| held.loans.as_slice()).unwrap_or(&[]) {
                let lent = self.decode(*loan & !UNIQUE).0;
                if !targets.contains(&lent) { targets.push(lent); }
            }
        }
        targets.sort_unstable();
        targets
    }
    /// The holders that may read what is written into one of `targets`: each target's own, and
    /// every holder of a reference into one (it may be read through after the target's own name
    /// is last used).
    pub(super) fn write_readers(&self, targets: &[u32]) -> Vec<u32> {
        self.holds.iter().filter(|(local, held)| targets.contains(local) || held.loans.iter().any(|loan| targets.contains(&self.decode(*loan & !UNIQUE).0))).map(|(local, _)| *local).collect()
    }
    /// After branches that go on (an `if`'s, a `match`'s): a holder held before them carries
    /// every loan a value written into it joined on any of those paths (`join_held`), the
    /// union. Each path lent its own once; the holder ends one.
    pub(super) fn join_branch_holds(&mut self, base: &BTreeMap<u32, Held>, branches: &[&BTreeMap<u32, Held>]) {
        let _loan_time = crate::compiler::loan_time::span();
        let mut added: BTreeMap<(u32, u32), usize> = BTreeMap::new();
        for branch in branches {
            for (local, held) in branch.iter() {
                let nothing = Held::default();
                let Some(before) = base.get(local).or((*local == KEPT).then_some(&nothing)) else { continue };
                // A holder a branch gave its loans at other positions (`r = Pair(&b, &a)` in
                // place of `Pair(&a, &b)`, a weak update) holds them at every position after the
                // join (review of stage B1, `o4`).
                if blurs(before, held) && let Some(now) = self.holds.get_mut(local) { now.positions = None; now.variants = None; now.through = None; }
                for loan in &held.loans { if !before.loans.contains(loan) { *added.entry((*local, *loan)).or_default() += 1; } }
            }
        }
        for ((local, loan), times) in added {
            if local == KEPT { self.holds.entry(KEPT).or_default(); }
            let Some(held) = self.holds.get_mut(&local) else { continue };
            let had = held.loans.contains(&loan);
            if !had {
                held.loans.push(loan);
                held.through = None;
                for position in held.positions.iter_mut().flatten() { position.push(loan); }
                for variant in held.variants.iter_mut().flatten() { variant.push(loan); }
            }
            if times > 1 { self.release(&vec![loan; times - 1]); }
        }
    }
    /// Where a block ends: no holder from outside it may still carry a loan on a local of the
    /// block. Only a value written into a container of an outer local (`join_held`) can make
    /// one, as `all.push_mut(&x)` of an `x` declared inside a loop does.
    pub(super) fn outlived_by_holder(&self, ending: &[Local]) -> Result<()> {
        if ending.is_empty() || self.joins == 0 { return Ok(()); }
        let _loan_time = crate::compiler::loan_time::span();
        for (holder, held) in &self.holds {
            // (`KEPT` holds only what a reference among them pointed at.)
            if *holder == KEPT || ending.iter().any(|local| local.id == *holder) { continue; }
            for loan in &held.loans {
                let lent = self.decode(*loan & !UNIQUE).0;
                let Some(local) = ending.iter().find(|local| local.id == lent) else { continue };
                let name = |id: u32| self.local_name(id).map_or_else(|| "a value".to_string(), |n| format!("`{n}`"));
                let span = local.span.map_or(self.at.clone(), |(start, end)| start..end);
                return Err(Diagnostic::new("W0401", span, format!("borrowed value does not live long enough: {} is declared in a block that ends here, and {}, declared outside it, still holds a reference into it (a value put into it through `&mut`, or assigned to it): declare {} before {}, or give it a value that lives as long", name(lent), name(*holder), name(lent), name(*holder))));
            }
        }
        Ok(())
    }
    /// Locals whose scope ends here: what was reborrowed through a reference among them ends
    /// with it (the reborrow's holder keeps what the reference itself held), and no holder from
    /// outside may still borrow one of them (`outlived_by_holder`).
    pub(super) fn ending(&mut self, locals: &[Local]) -> Result<()> {
        if locals.is_empty() || self.joins == 0 { return Ok(()); }
        for local in locals { if matches!(local.ty, Ty::Borrow { .. }) { self.kill_through(local.id); } }
        self.outlived_by_holder(locals)
    }
    /// After a branch: what a scope's end in it released of a holder in scope after the branch
    /// (statements.rs, `Dispose`), where the branch then left for the loop around it (`break`,
    /// `continue`, `returns`), is held again. The branch's loop edge was taken with it ended;
    /// the join after the branch is of paths that did not run that end, and goes on with the
    /// holder to its last use there.
    pub(super) fn restore_jumped(&mut self, (mark, given): (usize, usize), returns: bool) {
        let _loan_time = crate::compiler::loan_time::span();
        // The last given first: a holder that gave twice is as it was before the first.
        // A branch that goes on leaves them to the one around it.
        for (holder, before) in if returns { self.jump_given.split_off(given) } else { Vec::new() }.into_iter().rev() {
            if !self.scope.values().any(|local| local.id == holder) { continue; }
            let mut now = self.holds.get(&holder).map(|held| held.loans.clone()).unwrap_or_default();
            let missing: Vec<u32> = before.loans.iter().copied().filter(|loan| match now.iter().position(|n| n == loan) { Some(at) => { now.swap_remove(at); false } None => true }).collect();
            self.lend_again(&missing);
            self.release(&now);
            self.holds.insert(holder, before);
        }
        for (holder, held) in self.jump_released.drain(mark..).collect::<Vec<_>>() {
            if !returns || !self.scope.values().any(|local| local.id == holder) || self.holds.contains_key(&holder) { continue; }
            self.lend_again(&held.loans);
            self.holds.insert(holder, held);
        }
    }
    pub(super) fn drop_holder(&mut self, local: u32) {
        let _loan_time = crate::compiler::loan_time::span();
        if let Some(held) = self.holds.remove(&local) { self.release(&held.loans); }
    }
    /// End of a statement: a `let` takes over its value's loans until the name's last use
    /// in this block; every other loan the statement took ends here.
    pub(super) fn settle(&mut self, watch: &mut Vec<(usize, u32)>, index: usize, body: &[a::Statement]) {
        let _loan_time = crate::compiler::loan_time::span();
        let rest = std::mem::take(&mut self.carried);
        if let Some((name, local)) = self.bound.take() {
            let held = match self.pending_parts.take() {
                Some((bound, held)) if bound == local && same_loans(&held.loans, &rest) => Held { loans: rest, variants: held.variants, positions: held.positions, through: None, fields: held.fields },
                _ => Held::whole(rest),
            };
            let mut held = held;
            if let Some((bound, inner)) = self.pending_through.take() && bound == local { held.through = Some(self.known_inner(&held.loans, inner)); }
            self.holds.insert(local, held);
            match self.last_use(body, index + 1, &name, local) {
                Some(last) => watch.push((last, local)),
                None => self.drop_holder(local),
            }
        } else { self.release(&rest); }
        // The names an opening gave references to: each took the value's loans for itself.
        for (name, local) in std::mem::take(&mut self.opened_views) {
            match self.last_use(body, index + 1, &name, local) {
                Some(last) => watch.push((last, local)),
                None => self.drop_holder(local),
            }
        }
        // An owner that borrows, kept lent to its scope's end, and moved away on every path:
        // no disposal of it is left to run, so its loans end with its last written use.
        let due = watch.iter().filter(|(at, local)| *at == index || (*at > index && self.moved_away(*local, body, index))).map(|(_, local)| *local).collect::<Vec<_>>();
        watch.retain(|(_, local)| !due.contains(local));
        for local in due { self.drop_holder(local); }
    }
    /// Ends the loans of every name whose last use in its block is the statement at `index`
    /// and which none of that statement's inner `blocks` mentions: the part of the statement
    /// that used it has been evaluated, and nothing reads it again. And of an owner that
    /// borrows which that part moved away (`moved_away`).
    pub(super) fn finish(&mut self, watch: &mut Vec<(usize, u32)>, index: usize, body: &[a::Statement], blocks: &[&[a::Statement]]) {
        let _loan_time = crate::compiler::loan_time::span();
        let finished: Vec<u32> = watch.iter().filter(|(at, local)| (*at == index && {
            let disposed = self.disposal_reads(*local);
            let mut names = self.scope.iter().filter(|(_, held)| held.id == *local).map(|(name, _)| name);
            names.next().is_some_and(|name| !blocks.iter().any(|block| crate::compiler::lending::held(block, name, disposed))) && names.next().is_none()
        } && !self.beyond.get(local).is_some_and(|beyond| beyond.any())) || (*at > index && self.moved_away(*local, body, index))).map(|(_, local)| *local).collect();
        watch.retain(|(_, local)| !finished.contains(local));
        for local in finished { self.drop_holder(local); }
    }
    /// Holders of this block whose last use is the statement at `index`, by their one name. Not
    /// one its scope's end disposes of, whose disposal may read what it borrows.
    pub(super) fn last_here(&self, watch: &[(usize, u32)], index: usize) -> Vec<(String, u32)> {
        watch.iter().filter(|(at, local)| *at == index && !self.disposal_reads(*local)).filter_map(|(_, local)| {
            let mut names = self.scope.iter().filter(|(_, held)| held.id == *local).map(|(name, _)| name);
            match (names.next(), names.next()) { (Some(name), None) => Some((name.clone(), *local)), _ => None }
        }).collect()
    }
    /// Before a branch that goes on (`if`, `else`, an arm, a block of its own) of the statement at
    /// `index`: a holder whose last use is this statement is read by nothing after it, so in the
    /// branch it lends to its last use there, as a name bound there does, and nothing where the
    /// branch never names it. The other branches and the end of the statement still count its
    /// loans, so `give_back` gives it back after this one: the branches' loan changes are added
    /// together, and the holder is released once, where the statement ends.
    pub(super) fn lend_to_branch(&mut self, watch: &[(usize, u32)], index: usize, branch: &[a::Statement]) -> Vec<(u32, Held)> {
        let _loan_time = crate::compiler::loan_time::span();
        let mut back = Vec::new();
        for (name, local) in self.last_here(watch, index) {
            let Some(held) = self.holds.get(&local).cloned() else { continue };
            if self.adopt.iter().any(|(_, adopted, _)| *adopted == local) { continue; }
            back.push((local, held));
            // (Read where a jump out of the branch goes, it is in use until there.)
            let beyond = Beyond { after: false, ..self.beyond.get(&local).copied().unwrap_or_default() };
            if beyond.any() || crate::compiler::lending::held(branch, &name, false) { self.adopt.push((name, local, beyond)); } else { self.drop_holder(local); }
        }
        back
    }
    /// Before a branch or a loop's body: each name of the block being checked (`tracked`) that it
    /// gives a new value, or every one where `all` (a loop there may not go round: `loop_leaves`), lends in it only while the value it has there may be read, and from then
    /// what the new one borrows. `beyond`: where the name is read once the branch is left. What each
    /// held is given back after (`give_back_assigned`), so past the branch it holds both.
    pub(super) fn lend_assigned(&mut self, (tracked, all): (&[(String, u32)], bool), branch: &[a::Statement], beyond: &dyn Fn(&Self, &str, u32) -> Beyond) -> Vec<(u32, Held)> {
        let mut back = Vec::new();
        for (name, local) in tracked {
            if !all && !crate::compiler::lending::assigns(branch, name) || self.adopt.iter().any(|(_, adopted, _)| adopted == local) { continue; }
            let Some(held) = self.holds.get(local).cloned() else { continue };
            let beyond = beyond(self, name, *local);
            back.push((*local, held));
            self.adopt.push((name.clone(), *local, beyond));
        }
        back
    }
    pub(super) fn give_back_assigned(&mut self, back: Vec<(u32, Held)>) {
        for (local, before) in back {
            let Some(now) = self.holds.get_mut(&local) else {
                self.lend_again(&before.loans);
                self.holds.insert(local, before);
                continue;
            };
            let missing: Vec<u32> = before.loans.iter().copied().filter(|loan| !now.loans.contains(loan)).collect();
            now.loans.extend(missing.iter().copied());
            (now.positions, now.variants, now.through) = (None, None, None);
            self.lend_again(&missing);
            self.joins += 1;
        }
    }
    /// The names `lend_assigned` may lend: those of the block being checked that a new value
    /// gives new loans, and those it took over. `fixed`: those bound once as well.
    pub(super) fn tracked(&self, watch: &[(usize, u32)], adopted: &[u32], outside: &BTreeMap<String, Local>, fixed: bool) -> Vec<(String, u32)> {
        self.scope.iter().filter(|(name, local)| (local.mutable || fixed) && (adopted.contains(&local.id) || !outside.contains_key(*name) || watch.iter().any(|(_, held)| *held == local.id)) && self.rebinds(local))
            .map(|(name, local)| (name.clone(), local.id)).collect()
    }
    /// What the value a kept `&mut v` points at holds (`whole_lent`): what the reference does, but
    /// the loans it took on `v` (a loan `v` holds on itself is repeated, and stays).
    pub(super) fn held_behind(&self, reference: u32) -> Option<Vec<u32>> {
        let (_, own) = self.whole_lent.get(&reference)?;
        let mut own = own.clone();
        Some(self.holds.get(&reference)?.loans.iter().copied().filter(|loan| match own.iter().position(|o| o == loan) { Some(i) => { own.remove(i); false } None => true }).collect())
    }
    /// After the branch `lend_to_branch` lent to.
    pub(super) fn give_back(&mut self, back: Vec<(u32, Held)>) {
        let _loan_time = crate::compiler::loan_time::span();
        for (local, held) in back {
            if self.holds.contains_key(&local) { continue; }
            self.lend_again(&held.loans);
            self.holds.insert(local, held);
        }
    }
    /// Ends the holders whose last use is the statement at `index` and which none of `left`, what
    /// of the statement is still to run, names.
    pub(super) fn finish_operands(&mut self, watch: &mut Vec<(usize, u32)>, index: usize, left: &[&a::Expr]) {
        let _loan_time = crate::compiler::loan_time::span();
        for (name, local) in self.last_here(watch, index) {
            if left.iter().any(|e| crate::compiler::lending::mentions(e, &name)) { continue; }
            watch.retain(|(_, held)| *held != local);
            self.drop_holder(local);
        }
    }
    /// `v.push_mut(&a, *r)`, where this is the last use of `r`, which borrows from `v`: the
    /// arguments that read `r` are worked out first, in statements of their own, and `r` ends
    /// before `v` is lent. Only where a holder that ends here borrows from what the call lends,
    /// and only where nothing can tell the order: each argument written before one worked out
    /// early is worked out early too, or is an address, a literal or a name never bound again.
    pub(super) fn early_operands(&mut self, out: &mut Vec<Stmt>, watch: &mut Vec<(usize, u32)>, index: usize, stmt: &a::Statement) -> Result<Option<a::Statement>> {
        if self.modelled() || !watch.iter().any(|(at, _)| *at == index) { return Ok(None); }
        let Some(mut call) = first_value(stmt) else { return Ok(None) };
        // Of `a && b`, what `a` reads: `b` may not be worked out at all.
        let mut after = Vec::new();
        while let a::Expression::Binary("&&" | "||", left, right) = &call.kind { after.push(&**right); call = &**left; }
        let leaves = vec![call.clone()];
        let arithmetic = matches!(&call.kind, a::Expression::Binary(op, ..) if !matches!(*op, "&&" | "||"));
        let nothing = a::Expr { kind: a::Expression::Unit, span: call.span.clone() };
        let (callee, args) = match &call.kind {
            a::Expression::Call(callee, args) => (&**callee, args),
            a::Expression::Binary(..) if arithmetic => (&nothing, &leaves),
            _ => return Ok(None),
        };
        // What the call may be lent: the receiver, and each `&mut place`.
        let mut lent: Vec<&a::Expr> = args.iter().filter(|arg| matches!(arg.kind, a::Expression::Unary("&mut", _)) && self.still(arg)).collect();
        match &callee.kind {
            a::Expression::Name(name) if !self.scope.contains_key(name) => {}
            a::Expression::Field(receiver, _) if matches!(receiver.kind, a::Expression::Name(_) | a::Expression::Field(..)) => lent.push(receiver),
            _ if arithmetic => {}
            _ => return Ok(None),
        }
        let mut roots = std::collections::BTreeSet::new();
        for place in lent {
            for (name, local) in &self.scope {
                if !crate::compiler::lending::mentions(place, name) { continue; }
                roots.insert(local.id);
                if let Some(held) = self.holds.get(&local.id) { roots.extend(held.loans.iter().map(|loan| self.decode(*loan & !UNIQUE).0)); }
            }
        }
        // And what a `&mut` that ends here lends, where an argument reads it by its own name
        // (`Pair(*m, n)` of `m = &mut n`).
        for (_, local) in self.last_here(watch, index) {
            for loan in self.holds.get(&local).map(|held| held.loans.as_slice()).unwrap_or(&[]).iter().filter(|loan| **loan & UNIQUE != 0) {
                let lent = self.decode(*loan & !UNIQUE).0;
                if self.scope.iter().any(|(name, held)| held.id == lent && args.iter().chain(after.iter().copied()).any(|arg| crate::compiler::lending::mentions(arg, name))) { roots.insert(lent); }
            }
        }
        let ending: Vec<(String, u32)> = self.last_here(watch, index).into_iter().filter(|(name, local)| {
            self.holds.get(local).is_some_and(|held| held.loans.iter().any(|loan| roots.contains(&self.decode(*loan & !UNIQUE).0)))
                && !crate::compiler::lending::mentions(callee, name)
                && !after.iter().any(|e| crate::compiler::lending::mentions(e, name))
                && !match stmt {
                    a::Statement::Match { arms, .. } => arms.iter().any(|arm| crate::compiler::lending::held(&arm.body, name, false)),
                    a::Statement::If { yes, no, .. } => [yes, no].into_iter().any(|body| crate::compiler::lending::held(body, name, false)),
                    a::Statement::Assign { target, .. } => crate::compiler::lending::mentions(target, name),
                    _ => false,
                }
        }).collect();
        // Of arithmetic, what is worked out up to the last operand that names one of them, each
        // operation whole.
        let named = |e: &a::Expr| ending.iter().any(|(name, _)| crate::compiler::lending::mentions(e, name));
        let parts: Vec<a::Expr> = if arithmetic { let mut parts = Vec::new(); worked_out(call, &named, &mut |e| { parts.push(e.clone()); None }); parts } else { Vec::new() };
        let args = if arithmetic { &parts } else { args };
        let Some(last) = args.iter().rposition(|arg| ending.iter().any(|(name, _)| crate::compiler::lending::mentions(arg, name))) else { return Ok(None) };
        let mut early = Vec::new();
        for (at, arg) in args[..=last].iter().enumerate() {
            let address = matches!(arg.kind, a::Expression::Unary("&" | "&mut", _)) && self.still(arg) && !ending.iter().any(|(name, _)| crate::compiler::lending::mentions(arg, name));
            // A name never bound again reads the same whenever it is read.
            let fixed = matches!(&arg.kind, a::Expression::Name(name) if self.scope.get(name).is_some_and(|local| !local.mutable && self.layouts.properties(local.ty).copy) && !ending.iter().any(|(ended, _)| ended == name));
            if address || fixed || matches!(arg.kind, a::Expression::Integer(_) | a::Expression::Float(_) | a::Expression::Bool(_) | a::Expression::Unit) { continue; }
            // A number or another copied value that borrows nothing.
            let Ok(Some(ty)) = self.infer_hint(arg, None, 0, &mut 0) else { return Ok(None) };
            if ty == Ty::Unit || !self.layouts.properties(ty).copy || self.layouts.carries(ty) || matches!(ty, Ty::Borrow { .. }) { return Ok(None); }
            // A literal's type is what it is beside: left where it is.
            if arithmetic && !crate::compiler::lending::any(arg, &mut |e| matches!(e.kind, a::Expression::Name(_))) { return Ok(None); }
            early.push((at, ty));
        }
        let mut given = args.clone();
        for (at, ty) in early {
            let span = args[at].span.clone();
            super::core_emit::record_early(&span);
            let value = self.expect(&args[at], ty)?;
            let ended = std::mem::take(&mut self.carried); self.release(&ended);
            let local = self.new_local(ty, false, Some((span.start, span.end)))?;
            let name = format!("?early{}.{}", span.start, span.end);
            self.scope.insert(name.clone(), local);
            out.push(Stmt::Set(local.id, value));
            given[at] = a::Expr { kind: a::Expression::Name(name), span };
        }
        let mut made = call.clone();
        if arithmetic { let mut given = given.into_iter(); made = worked_out(call, &named, &mut |_| given.next()).unwrap_or(made); } else { made.kind = a::Expression::Call(Box::new(callee.clone()), given); }
        let mut rest = stmt.clone();
        for (name, local) in ending {
            if crate::compiler::lending::mentions(&made, &name) { continue; }
            watch.retain(|(_, held)| *held != local);
            self.drop_holder(local);
        }
        if let Some(mut value) = first_value_mut(&mut rest) {
            for _ in &after { let a::Expression::Binary(_, left, _) = &mut value.kind else { unreachable!("read above") }; value = &mut **left; }
            *value = made;
        }
        Ok(Some(rest))
    }
    /// Assigning a local that holds a reference: every loan taken through it (on the local, or
    /// a path of it) is about the referent it held, and ends, in the counts, in every holder and
    /// in what the statement carries.
    pub(super) fn kill_through(&mut self, local: u32) {
        let through = |this: &Self, root: u32| this.decode(root & !UNIQUE).0 == local;
        let mut killed: Vec<u32> = self.loans.keys().copied().filter(|root| through(self, *root)).collect();
        for held in self.holds.values() { for loan in &held.loans { let root = loan & !UNIQUE; if through(self, root) && !killed.contains(&root) { killed.push(root); } } }
        for root in &killed { self.loans.remove(root); }
        self.killed.extend(killed);
        let carried = std::mem::take(&mut self.carried);
        self.carried = carried.into_iter().filter(|root| !through(self, *root)).collect();
        let mut holds = std::mem::take(&mut self.holds);
        for held in holds.values_mut() {
            held.loans.retain(|loan| !through(self, *loan));
            for loan in held.through.iter_mut() { loan.retain(|loan| !through(self, *loan)); }
            for position in held.positions.iter_mut().flatten() { position.retain(|loan| !through(self, *loan)); }
            for variant in held.variants.iter_mut().flatten() { variant.retain(|loan| !through(self, *loan)); }
        }
        self.holds = holds;
    }
    /// After branches that go on, where one of them ended loans through a reference it assigned
    /// (`kill_through` since `from` in the log): a holder keeps each such loan if it still holds it
    /// at the end of any of the branches (`branches`, every one that goes on), the union, and the
    /// count of each is what the holders hold.
    pub(super) fn rejoin_killed(&mut self, from: usize, branches: &[&BTreeMap<u32, Held>]) {
        let _loan_time = crate::compiler::loan_time::span();
        let mut roots: Vec<u32> = self.killed[from..].to_vec();
        roots.sort_unstable();
        roots.dedup();
        for root in roots {
            let mut count = (0usize, 0usize);
            for (local, held) in self.holds.iter_mut() {
                let mut kept: Vec<u32> = Vec::new();
                for branch in branches {
                    let Some(there) = branch.get(local) else { continue };
                    let occurring: Vec<u32> = there.loans.iter().copied().filter(|loan| loan & !UNIQUE == root).collect();
                    if occurring.len() > kept.len() { kept = occurring; }
                }
                held.loans.retain(|loan| loan & !UNIQUE != root);
                held.through = None;
                for position in held.positions.iter_mut().flatten() { position.retain(|loan| loan & !UNIQUE != root); }
                for variant in held.variants.iter_mut().flatten() { variant.retain(|loan| loan & !UNIQUE != root); }
                for loan in &kept {
                    held.loans.push(*loan);
                    if loan & UNIQUE != 0 { count.1 += 1; } else { count.0 += 1; }
                }
                if let Some(first) = kept.first() {
                    for position in held.positions.iter_mut().flatten() { position.push(*first); }
                    for variant in held.variants.iter_mut().flatten() { variant.push(*first); }
                }
            }
            if count == (0, 0) { self.loans.remove(&root); } else { self.loans.insert(root, count); }
        }
    }
    /// What a loop's body added to the holders the loop began with: each holder's loans at the
    /// end of the body that it did not hold at the head, and holders of locals from before the
    /// loop (`outer`) that the body gave loans to afresh.
    /// The loop's head for another pass: each holder also holds what the body added to it, and
    /// one the body gave loans at other positions than it had holds them at every position.
    pub(super) fn widen(&mut self, grown: &[(u32, Vec<u32>, bool)]) {
        let _loan_time = crate::compiler::loan_time::span();
        for (local, added, blurred) in grown {
            let held = self.holds.entry(*local).or_default();
            if *blurred { held.positions = None; held.variants = None; }
            held.through = None;
            for loan in added {
                held.loans.push(*loan);
                for position in held.positions.iter_mut().flatten() { position.push(*loan); }
                for variant in held.variants.iter_mut().flatten() { variant.push(*loan); }
            }
            self.lend_again(added);
        }
    }
}

/// What a loop's body added to the holders the loop began with (`head`), at one way back to the
/// head or out of the loop (`after`): each holder's loans there that it did not hold at the head,
/// and holders of locals from before the loop (`outer`) that the body gave loans to afresh.
pub(super) fn grown_between(head: &BTreeMap<u32, Held>, after: &BTreeMap<u32, Held>, outer: u32) -> Vec<(u32, Vec<u32>, bool)> {
    let _loan_time = crate::compiler::loan_time::span();
    after.iter().filter_map(|(local, held)| {
        let (added, blurred): (Vec<u32>, bool) = match head.get(local) {
            Some(before) => (held.loans.iter().copied().filter(|loan| !before.loans.contains(loan)).collect(), blurs(before, held)),
            None if *local < outer || *local == KEPT => (held.loans.clone(), false),
            None => (Vec::new(), false),
        };
        (!added.is_empty() || blurred).then_some((*local, added, blurred))
    }).collect()
}
/// Two of `grown_between`'s lists as one: per holder, the loans either added, and blurred if
/// either blurred it.
pub(super) fn merge_grown(mut into: Vec<(u32, Vec<u32>, bool)>, from: Vec<(u32, Vec<u32>, bool)>) -> Vec<(u32, Vec<u32>, bool)> {
    for (local, added, blurred) in from {
        match into.iter_mut().find(|(held, _, _)| *held == local) {
            Some((_, loans, was)) => { for loan in added { if !loans.contains(&loan) { loans.push(loan); } } *was |= blurred; }
            None => into.push((local, added, blurred)),
        }
    }
    into
}

/// Whether `after` holds a loan at a position or variant, or in its referent, where `before` did
/// not, or holds it whole where `before` held it part by part.
fn blurs(before: &Held, after: &Held) -> bool {
    let apart = |b: &Option<Vec<Vec<u32>>>, a: &Option<Vec<Vec<u32>>>| match (b, a) {
        (None, _) => false,
        (Some(_), None) => true,
        (Some(b), Some(a)) => a.len() != b.len() || a.iter().zip(b).any(|(a, b)| a.iter().any(|loan| !b.contains(loan))),
    };
    let read = match (&before.through, &after.through) {
        (None, _) => false,
        (Some(_), None) => true,
        (Some(before), Some(after)) => after.iter().any(|loan| !before.contains(loan)),
    };
    read || apart(&before.positions, &after.positions) || apart(&before.variants, &after.variants)
}
/// What a value given for a field or payload carries: its loans, those at each position of its
/// own type where known, and those of each value a record with no name was written with.
#[derive(Clone, Default, Debug)]
pub(super) struct Carries {
    pub(super) loans: Vec<u32>,
    pub(super) positions: Option<Vec<Vec<u32>>>,
    pub(super) each: Vec<(String, Carries)>,
}
/// The value a statement works out first, before anything else it does.
fn first_value(stmt: &a::Statement) -> Option<&a::Expr> {
    match stmt {
        a::Statement::Expr(value) | a::Statement::Bind { value, .. } | a::Statement::Match { value, .. } | a::Statement::Return(Some(value), _)
            | a::Statement::If { condition: value, .. } | a::Statement::Assign { operation: "=", value, .. } => Some(value),
        _ => None,
    }
}
fn first_value_mut(stmt: &mut a::Statement) -> Option<&mut a::Expr> {
    match stmt {
        a::Statement::Expr(value) | a::Statement::Bind { value, .. } | a::Statement::Match { value, .. } | a::Statement::Return(Some(value), _)
            | a::Statement::If { condition: value, .. } | a::Statement::Assign { operation: "=", value, .. } => Some(value),
        _ => None,
    }
}
/// Gives `part`, in the order they are worked out, the operands of arithmetic up to the last one
/// that is `named`, each operation that is done before it whole: `a + b`, then `f(m)`, of
/// `a + b + f(m) + c`. The arithmetic again, with what `part` gives in place of each.
fn worked_out(e: &a::Expr, named: &dyn Fn(&a::Expr) -> bool, part: &mut dyn FnMut(&a::Expr) -> Option<a::Expr>) -> Option<a::Expr> {
    let a::Expression::Binary(op, left, right) = &e.kind else { return part(e) };
    if matches!(*op, "&&" | "||") { return part(e); }
    let (left, right) = if named(right) { let left = part(left); (left, worked_out(right, named, part)) } else { (worked_out(left, named, part), None) };
    let (a::Expression::Binary(_, was, beside), mut made) = (&e.kind, e.clone()) else { unreachable!("arithmetic") };
    made.kind = a::Expression::Binary(op, Box::new(left.unwrap_or_else(|| (**was).clone())), Box::new(right.unwrap_or_else(|| (**beside).clone())));
    Some(made)
}
