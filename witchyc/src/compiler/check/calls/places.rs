//! What a call, or the building of a record or a variant, is given and may write into the places
//! it is given with it (LIFETIMES-DESIGN.md §4.2).
use super::*;
use std::ops::Range;

/// What is given its arguments: a function, or a type's constructor, whose parameters are its
/// fields.
pub(super) struct Given<'s> {
    /// Each parameter's type as it is written: a field or parameter of a type parameter is no
    /// reference here, whatever it is given.
    pub(super) written: &'s [Ty],
    pub(super) names: &'s [String],
    pub(super) reading: &'s Reading,
}

impl Checker<'_> {
    /// Holds each argument to every place it may be written into: the loans it carries join what
    /// the place's holders hold, or must be what the place's own signature lets it hold.
    pub(super) fn held_to_places(&mut self, name: &str, call_span: &Range<usize>, sig: &Given, params: &[Ty], args: &[Expr], borrowed: &[Vec<u32>]) -> Result<()> {
        // Invariance: what is written through a `&mut` may borrow only what the place it
        // points at already borrows (§4.2), or, of what this function was given, only what its
        // signature lets the place hold: a place this function was given (`s: &mut Slot<&'s
        // U64>`, `'s`'s set, `Reading::places`), or a local of one of its type parameters
        // (`Reading::kinds`). Its caller was held to its signature, not to this call (second
        // review of stage 3: `m22`, `i1`, `c3`, `m17`).
        let mut joined: Vec<(u32, u32)> = Vec::new();
        let mut kept: Vec<u32> = Vec::new();
        for (place, others) in &sig.reading.invariant {
            let generic = sig.reading.generic_only.contains(place);
            // A place given by value (`Some(&mut w)`, `H(&mut w)`, `CellRef(&cell)`, a value of a
            // type parameter): what is written through it lands in what it borrows, so what the
            // others and it itself carry joins every value it reaches (review of 2026-12-11).
            let by_value = !matches!(sig.written[*place], Ty::Borrow { .. });
            // Of a type given here that reaches no invariant position (no `&mut`, no `&` to what
            // changes through `&`: `set(None, ..)` of a `U64`, a `&R` given a `&U64`), nothing is
            // written. Behind `&` (`value: &T`), a type parameter of this function's given there
            // is not looked into: this function's own signature reads its parameter as a place,
            // which its callers hold to the rule.
            if !self.layouts.reaches_invariant(params[*place], false, by_value) { continue; }
            // A place whose type parameter is given here a type that holds no reference has
            // nothing to keep apart.
            // One that is a type parameter of this function's caller is not known to hold nothing,
            // and is held to the rule (review of stage 4).
            if !by_value && generic && !matches!(params[*place], Ty::Borrow { pointee, .. } if self.layouts.carries(pointee.ty()) || matches!(pointee.ty(), Ty::Param { .. })) { continue; }
            let pointee = match params[*place] { Ty::Borrow { pointee, .. } => Some(pointee.ty()), _ => None };
            let own_kinds = |this: &Self| -> Vec<Lifetime> {
                let mut allowed = Vec::new();
                for t in pointee.map(|t| this.layouts.parameters_of(t)).unwrap_or_default() {
                    if let Ty::Param { owner, index } = t && owner == this.definition && let Some(kind) = this.own.kinds.get(index as usize) { allowed.extend(kind.iter().copied()); }
                }
                allowed
            };
            // A place inside a local of this function (`&mut all`, `&mut s.items`) that holds
            // what it carries itself, not behind a reference (`Vec<&'a T>`, not `Aim<'a, 'b>`
            // holding `&'a mut Slot<&'b T>`): a value written there joins the local's loans
            // (stage 5). The local is the place, so its set covers what is written, on every
            // path. Behind a reference the place is another value, which this local's set
            // does not stand for (the Lean model's join counterexample: a holder chosen from
            // two places carries both sets, and a write through it reaches only one).
            // Walked once, and only for a place that is not behind a reference.
            // A local reference that reborrows such a local whole (`let r = &mut all`) is
            // that place (review of stage 5, `b1`).
            let through = match &args[*place].kind { Value::Address(at) | Value::ReadPlace(at) if at.projections.is_empty() => self.reborrowed_local(at.root), _ => None };
            let itself = (through.is_some() || matches!(&args[*place].kind, Value::Address(at) | Value::Stored(at, _) if !at.pointer)) && pointee.is_some_and(|t| self.layouts.holds_loans_itself(t));
            let joins = match &args[*place].kind {
                _ if itself && through.is_some() => through.filter(|q| self.holds.contains_key(q)),
                Value::Address(at) | Value::Stored(at, _) if itself && at.root >= self.parameters && self.holds.contains_key(&at.root) => Some(at.root),
                _ => None,
            };
            // A place behind a value that holds references to others (`&a` of `a: GhostCell<G,
            // Node<'a, G>>` whose node links to `b`), or one changed through `&` (`Types::interior`):
            // what is written may land in any value the place reaches (`write_targets`), so each
            // of those, and each holder that reads one, takes the loans on (`write_readers`). One
            // that reaches what a parameter points at is its caller's: held to its signature.
            // So is a `&mut` to a value that holds such a place itself (`j: &mut Job<'a, G>`
            // holding a `&GhostCell`): what is written may land past the value it points at.
            let shared_place = matches!(sig.written[*place], Ty::Borrow { mutable: false, .. });
            let reaches_past = pointee.is_some_and(|t| self.layouts.reaches_invariant(t, false, false));
            let reached: Option<(Vec<u32>, Vec<usize>, Vec<u32>, Vec<u32>)> = if !(by_value || shared_place || reaches_past || (!itself && pointee.is_some_and(|t| self.layouts.carries(t)))) { None } else {
                let start: Option<Vec<u32>> = match &args[*place].kind {
                    // Given by value: what its `&mut`s point at, what its `&`s point at that
                    // changes through `&`, and a parameter of this function it hands on that
                    // holds either; and so for each value given beside it that may be written
                    // through as well (`value: &T` given a `&GhostCell`).
                    _ if by_value => Some(std::iter::once(place).chain(others.iter()).filter(|q| **q == *place || self.layouts.reaches_invariant(params[**q], false, true))
                        .flat_map(|q| borrowed[*q].iter()).map(|loan| (*loan, self.decode(*loan & !UNIQUE).0))
                        .filter(|(loan, root)| *loan & UNIQUE != 0 || self.written_root(*root))
                        .map(|(_, root)| root).collect()),
                    Value::Address(at) | Value::Stored(at, _) if !at.pointer && at.root >= self.parameters && (matches!(args[*place].kind, Value::Address(_)) || self.holds.contains_key(&at.root)) => Some(vec![at.root]),
                    Value::Address(at) | Value::ReadPlace(at) if at.pointer && self.holds.contains_key(&at.root) => Some(self.holds[&at.root].loans.iter().map(|loan| self.decode(loan & !UNIQUE).0).collect()),
                    // Any other value given there (a reference read out of a local, `poke(jr, t)`
                    // of `let jr = &j`): what it borrows is what it points at.
                    Value::Address(at) | Value::ReadPlace(at) if at.root < self.parameters => None,
                    _ if shared_place || reaches_past => Some(borrowed[*place].iter().map(|loan| self.decode(loan & !UNIQUE).0).collect()),
                    _ => None,
                };
                start.map(|start| {
                    let targets = self.write_targets(start.clone());
                    let parameters: Vec<usize> = targets.iter().copied().filter(|t| *t < self.parameters).map(|t| t as usize)
                        .filter(|p| self.caller_holds(self.locals[*p].ty)).collect();
                    (self.write_readers(&targets), parameters, targets, start)
                })
            };
            // Held at one position of several, a loan may still be written at another: it joins.
            let (already, allowed): (Vec<u32>, Vec<Lifetime>) = match &args[*place].kind {
                _ if itself && let Some(q) = through => (self.holds.get(&q).map(Held::everywhere).unwrap_or_default(), own_kinds(self)),
                Value::Address(at) | Value::Stored(at, _) if itself && at.projections.is_empty() => (self.holds.get(&at.root).map(Held::everywhere).unwrap_or_default(), own_kinds(self)),
                Value::Address(at) if !at.pointer => (Vec::new(), own_kinds(self)),
                // A field of the record a generator's step is given, and nothing past it.
                Value::Address(at) if self.own.step && at.root == 0 && !at.projections.is_empty() && !reaches_past => (Vec::new(), vec![Lifetime::Inner(0)]),
                Value::Address(at) | Value::ReadPlace(at) if at.root < self.parameters => (Vec::new(), self.own.places.get(at.root as usize).cloned().unwrap_or_default()),
                // A local that reborrows a `&mut` parameter whole (`let t = s`) is that place:
                // what the parameter's place may hold (review of stage 4, `q4`).
                Value::Address(at) | Value::ReadPlace(at) if at.projections.is_empty() && let Some(q) = self.reborrowed_parameter(at.root) => (Vec::new(), self.own.places.get(q).cloned().unwrap_or_default()),
                _ => (Vec::new(), own_kinds(self)),
            };
            // A place whose declared type is known: matched with the callee's type for it, it says
            // what each other argument must be, position by position (declared.rs). One of a
            // single lifetime is also held to that one's set, below, which says the same.
            // A value moved there is not one this function can read again: it is held by the loans
            // it carries, which is where what this function's own caller joins is known.
            let typed = Some(&args[*place]).filter(|given| !matches!(given.kind, Value::Move { .. })).and_then(|given| self.declared_value(given)).and_then(|t| if by_value { Some(t) } else { match t { a::Type::Borrow { inner, .. } => Some(*inner), _ => None } });
            let (mut binding, mut apart) = (None, false);
            if let (Some(t), Some(own), Some(theirs)) = (&typed, self.own.declared.clone(), &sig.reading.declared) {
                apart = own.several(t);
                match super::declared::bound_at(theirs, *place, t, by_value, &own) {
                    Ok(found) => binding = Some(found),
                    Err(super::declared::Unbound::Differ(one, two)) if apart => {
                        let shown = |l: &String| if l.starts_with("'#") { "an elided lifetime".to_string() } else { format!("`{}`", l.trim_start_matches('#')) };
                        return Err(Diagnostic::new("W0401", call_span.clone(), format!("lifetime may not live long enough (an invariant position): `{name}` may move what `{}` holds at one lifetime to another, and the place given for it holds {} and {}, which this function's signature does not say outlive each other: give `{name}` a lifetime for each, or the place one lifetime", sig.names[*place], shown(&one), shown(&two), name = name.split('@').next().unwrap_or(name))));
                    }
                    Err(_) => {}
                }
            }
            for other in others {
                // The place itself: what it carries besides the places it reaches (`H(&mut w,
                // &u)` writes `u` into `w`). Behind a reference whose place is what it points at
                // (not `reached`), what that holds is already there.
                let itself_other = other == place;
                if itself_other && !by_value && reached.is_none() { continue; }
                // A reference given beside it (`from: &T`, `hand: &mut T`) is not written there
                // itself: what it points at may be, so that is what is held to the place.
                // Behind a reference, what its referent holds, but the places it reaches itself
                // (`j: &Job<'a, G>` holds the cell written and the value written there).
                let mut inner: Vec<u32> = match (&sig.written[*other], &args[*other].kind) {
                    _ if itself_other && by_value => borrowed[*place].iter().copied().filter(|loan| reached.as_ref().is_some_and(|(_, _, targets, _)| !targets.contains(&self.decode(*loan & !UNIQUE).0))).collect(),
                    _ if itself_other => reached.as_ref().map(|(_, _, _, start)| start.iter().flat_map(|root| self.holds.get(root).map(|held| held.loans.as_slice()).unwrap_or(&[])).chain(&borrowed[*place])
                        .copied().filter(|loan| *loan & UNIQUE == 0 && !self.written_root(self.decode(*loan).0))
                        .fold(Vec::new(), |mut all, loan| { if !all.contains(&loan) { all.push(loan); } all })).unwrap_or_default(),
                    (Ty::Borrow { .. }, Value::Address(at)) if !at.pointer => self.holds.get(&at.root).map(|held| held.loans.clone()).unwrap_or_default(),
                    (Ty::Borrow { mutable: true, .. }, Value::Address(at) | Value::ReadPlace(at)) if at.projections.is_empty() && let Some(held) = self.held_behind(at.root) => held,
                    (Ty::Borrow { .. }, Value::Stored(at, _)) if let Some(held) = self.holds.get(&at.root) => held.loans.clone(),
                    (Ty::Borrow { .. }, Value::ReadPlace(at)) if at.projections.is_empty() && at.root >= self.parameters => self.holds.get(&at.root).map(|held| held.loans.clone()).unwrap_or_default(),
                    // A place in what a parameter points at: what is there borrows what its caller
                    // lent, as a value read out of it does, and not the place.
                    (Ty::Borrow { .. }, Value::Address(at)) if at.root < self.parameters && matches!(self.locals[at.root as usize].ty, Ty::Borrow { .. }) => vec![self.path_loan(at.root, vec![THROUGH])],
                    _ => borrowed[*other].clone(),
                };
                // A place in a record's `'self` field holds what points into the record's own
                // heap contents: a loan on the record (standing.rs).
                if !itself_other && let (Ty::Borrow { .. }, Value::Address(at)) = (&sig.written[*other], &args[*other].kind) { let at = at.clone(); inner.extend(self.standing_loans(&at)); }
                // Unless the reference itself is what is written (`put<'a>(s: &mut Slot<&'a
                // U64>, x: &'a U64)`): then the loan the argument took on its place is written
                // there too. Before stage 5, `put(&mut s, &b)` of a local `b` was held to what
                // `b` borrows (nothing), and `s` kept a reference to `b` that outlived its loan.
                let own_written = !itself_other && matches!(sig.written[*other], Ty::Borrow { .. }) && sig.reading.places.get(*place).is_some_and(|set| set.contains(&Lifetime::Own(*other)));
                let mut inner = inner;
                if own_written { for loan in &borrowed[*other] { if !inner.contains(loan) { inner.push(*loan); } } }
                let pointed = matches!(sig.written[*other], Ty::Borrow { .. }) && !own_written;
                // A reference to a value that holds none (`t: &mut GhostToken<G>`) gives nothing
                // to write there.
                if pointed && matches!(params[*other], Ty::Borrow { pointee, .. } if !self.layouts.carries(pointee.ty()) && !matches!(pointee.ty(), Ty::Param { .. })) { continue; }
                // (A loan the place already holds may be another borrow of the same value, which the
                // model counts apart.)
                let held_already = itself_other && by_value && reached.as_ref().is_some_and(|(_, _, _, start)| borrowed[*place].iter().any(|loan| !start.contains(&self.decode(*loan & !UNIQUE).0)));
                if !inner.is_empty() || held_already { super::super::core_emit::record_grown(call_span, *place); }
                // Written where the caller holds it (`keep_for_caller`). Of a reference given
                // only to be read through, what its referent holds is written, not the reference.
                let callers = match &reached {
                    Some((_, parameters, _, _)) => !parameters.is_empty(),
                    None => match &args[*place].kind {
                        Value::Address(at) | Value::ReadPlace(at) => if at.root < self.parameters { Some(at.root as usize) } else if at.projections.is_empty() { self.reborrowed_parameter(at.root) } else { None }
                            .is_some_and(|p| self.caller_holds(self.locals[p].ty)),
                        _ => false,
                    },
                };
                let itself_given = pointed && !matches!(&args[*other].kind, Value::Address(at) if !at.pointer) && !matches!(&args[*other].kind, Value::ReadPlace(at) if at.projections.is_empty() && at.root >= self.parameters);
                if callers && !itself_given { kept.extend(inner.iter().copied()); }
                let mut fitted = false;
                let mut refused = None;
                if !itself_other && let (Some(t), Some(theirs)) = (&typed, &sig.reading.declared) {
                    match self.fits_place(theirs, binding.as_ref(), t, *other, &args[*other], &inner) {
                        Ok(()) => fitted = true,
                        Err(loan) if apart => { refused = Some(loan); inner = vec![loan]; }
                        Err(_) => {}
                    }
                }
                for loan in &inner {
                    let root = *loan & !UNIQUE;
                    if let Some((readers, parameters, _, _)) = &reached {
                        let place_name = match &args[*place].kind { Value::Address(at) | Value::ReadPlace(at) => self.local_name(at.root), _ => None }.unwrap_or_else(|| sig.names[*place].clone());
                        let lifetime = self.lifetime_of(root).map(|l| match l { Lifetime::Own(q) if pointed => Lifetime::Inner(q), l => l });
                        for p in parameters.iter().filter(|_| !fitted) {
                            let fits = refused.is_none() && lifetime.is_some_and(|l| self.joined_by_caller(*p, l) || self.own.statics.contains(&l) || l.within(self.own.places_all.get(*p).map(Vec::as_slice).unwrap_or(&[])));
                            if fits { continue; }
                            let name = self.parameter_names.get(*p).cloned().unwrap_or_default();
                            let what = match lifetime { Some(l) => { let given = self.parameter_names.get(l.parameter()).cloned().unwrap_or_default(); if matches!(l, Lifetime::Own(_)) { format!("`{given}`") } else { format!("what `{given}` holds") } }, None => self.local_name(self.decode(root).0).map_or_else(|| "a value of this function".to_string(), |n| format!("`{n}`")) };
                            return Err(Diagnostic::new("W0401", call_span.clone(), format!("lifetime may not live long enough (an invariant position): `{}` borrows {what}, and `{place_name}` reaches what `{name}` points at, which is written here and which its caller holds by `{name}`'s signature: give {what} the lifetime that place holds", sig.names[*other])));
                        }
                        for reader in readers { joined.push((*reader, *loan)); }
                        continue;
                    }
                    if fitted || already.contains(&root) { continue; }
                    let place_name = match &args[*place].kind { Value::Address(at) | Value::ReadPlace(at) => self.local_name(at.root), _ => None }.unwrap_or_else(|| sig.names[*place].clone());
                    match self.lifetime_of(root) {
                        Some(lifetime) => {
                            let lifetime = match lifetime { Lifetime::Own(q) if pointed => Lifetime::Inner(q), l => l };
                            if refused.is_none() && (self.own.statics.contains(&lifetime) || lifetime.within(&allowed)) { continue; }
                            // A place that is a parameter of this function's beside one its own
                            // signature lists among the place's others: its caller holds it.
                            let given_place = match &args[*place].kind { Value::Address(at) | Value::ReadPlace(at) if at.root < self.parameters => Some(at.root as usize), Value::Address(at) | Value::ReadPlace(at) if at.projections.is_empty() => self.reborrowed_parameter(at.root), _ => None };
                            if refused.is_none() && given_place.is_some_and(|q| self.joined_by_caller(q, lifetime)) { continue; }
                            // A loan of what this function was given joins a local whose type
                            // shows what it holds (`Vec<&U64>`): handed back, it is held to the
                            // result's lifetimes. A local of a type parameter's type is not read
                            // for them, and is held to the rule (`invariant-trait-method-2`).
                            if let Some(local) = joins && self.layouts.carries(self.locals[local as usize].ty) && self.layouts.parameters_of(self.locals[local as usize].ty).is_empty() { joined.push((local, *loan)); continue; }
                            let q = lifetime.parameter();
                            let given = self.parameter_names.get(q).cloned().unwrap_or_default();
                            let label = |names: Option<String>| names.map_or(String::new(), |n| format!(" (`{n}`)"));
                            let theirs = label(match lifetime { Lifetime::Own(_) => self.own.own_names.get(q).cloned().flatten(), _ => self.own.inner_names.get(q).and_then(|n| n.first().cloned()) });
                            let root = match &args[*place].kind { Value::Address(at) | Value::ReadPlace(at) if at.root < self.parameters => Some(at.root as usize), _ => None };
                            let mine = label(root.and_then(|r| self.own.inner_names.get(r).and_then(|n| n.first().cloned())));
                            let lifetime_word = if matches!(lifetime, Lifetime::Own(_)) { format!("`{given}`") } else { format!("what `{given}` holds") };
                            return Err(Diagnostic::new("W0401", call_span.clone(), format!("lifetime may not live long enough (an invariant position): the value given for `{}` borrows {lifetime_word}{theirs}, and `{place_name}`, written through `&mut` here, holds values of its own lifetime{mine}, which this function's signature does not say {lifetime_word} outlives: give {lifetime_word} the place's lifetime, or declare that its lifetime outlives the place's (`'b: 'a`)", sig.names[*other])));
                        }
                        None => {
                            if let Some(local) = joins { joined.push((local, *loan)); continue; }
                            let lent = self.decode(root).0;
                            let what = self.local_name(lent).unwrap_or_else(|| "a value".into());
                            return Err(Diagnostic::new("W0401", call_span.clone(), format!("lifetime may not live long enough (an invariant position): `{}` borrows `{what}`, which `{place_name}`, written through `&mut` here, does not already borrow: a value written through `&mut` must borrow only what is already there; bind a new value with `let` instead", sig.names[*other])));
                        }
                    }
                }
            }
        }
        for (local, loan) in joined { self.join_held(local, loan); }
        self.keep_for_caller(&kept);
        // A place the callee reads as holding one lifetime twice (`p: &mut P<'a, 'a>`), given a
        // local whose positions stand apart: what it holds at one may now be at the other.
        if let Some(theirs) = &sig.reading.declared {
            for (place, _) in &sig.reading.invariant {
                if theirs.mixes.get(*place) == Some(&true) { let lent = borrowed[*place].clone(); self.mixed(&lent); }
            }
        }
        Ok(())
    }
    /// A record or a variant built of these values is held to its places as a call is: its
    /// constructor is a function of its fields, with the lifetimes its declaration writes
    /// (`Shapes::constructor`). `H(&mut w, &y)` of `m: &'m mut W<'a>, u: &'a U64` has `w` hold
    /// what `y` is lent for from here on, as in Rust.
    pub(super) fn built_places(&mut self, ty: Ty, variant: Option<usize>, at: &Range<usize>, args: &[Expr], borrowed: &[Vec<u32>]) -> Result<()> {
        // A type ties what two of its fields borrow: nearly every value built has no such two. A
        // variant's several fields come as one payload.
        let borrowing = borrowed.iter().filter(|loans| !loans.is_empty()).count();
        let payload = variant.is_some() && args.len() == 1 && matches!(args[0].ty, Ty::Aggregate(_)) && self.layouts.nominal(args[0].ty).is_none();
        if borrowing < if payload { 1 } else { 2 } { return Ok(()); }
        // Nearly every type holds nothing that could be written through.
        if !args.iter().any(|arg| self.layouts.reaches_invariant(arg.ty, false, !matches!(arg.ty, Ty::Borrow { .. }))) { return Ok(()); }
        let Some(name) = self.layouts.nominal(ty).map(str::to_string) else { return Ok(()) };
        let Some(built) = self.shapes.constructor(&name, variant, self.layouts) else { return Ok(()) };
        if built.reading.invariant.is_empty() || built.names.len() != args.len() { return Ok(()); }
        let params: Vec<Ty> = args.iter().map(|arg| arg.ty).collect();
        let written: Vec<Ty> = params.iter().zip(&built.lent).map(|(t, lent)| if *lent { *t } else { Ty::Unit }).collect();
        let shown = name.split('@').next().unwrap_or(&name).to_string();
        self.held_to_places(&shown, at, &Given { written: &written, names: &built.names, reading: &built.reading }, &params, args, borrowed)
    }
}
