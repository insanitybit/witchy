//! Resolution and ownership checks for calls to named functions.
use super::super::invariants::reached_types;
use super::*;
use std::ops::Range;

impl Checker<'_> {
    pub(super) fn named_call(
        &mut self,
        name: &str,
        name_span: &Range<usize>,
        call_span: &Range<usize>,
        args: &[a::Expr],
        expected: Option<Ty>,
    ) -> Result<(Ty, Value)> {
        let sig = self
            .signatures
            .get(&self.function_named(name))
            .ok_or_else(|| self.unknown_function(name, name_span))?
            .clone();
        // In a derived method, by `may_reach`: the target's private methods are the recipe's to
        // call, as when its code was read in the type's file; the `For` type's are not, even
        // in the recipe's own file (review round 3: `For.mk(v)` minted its sealed type).
        let owner = name.rsplit_once('.').map(|(owner, _)| owner);
        // And a private function of the recipe's file whose signature reaches a type the
        // user chose (`For`, the target's fields) is not the recipe's to call there: it
        // could build or write it (review round 5: `set_v(&mut t, 999)`).
        // Only types this file seals or keeps an invariant on matter: an open type's fields are
        // anyone's to write (review round 6: private helpers over an open `Point` were refused).
        let steers = |this: &Self, types: &[Ty]| !sig.public && sig.module == this.module && !this.for_reach.is_empty()
            && types.iter().any(|t| reached_types(this.layouts, *t).into_iter().any(|r| this.layouts.nominal(r).is_some_and(|n| this.for_reach.contains(n))
                && (this.layouts.sealed_in(r) == Some(this.module) || this.layouts.invariants(r).is_some_and(|(m, _)| m == this.module))));
        let written: Vec<Ty> = sig.params.iter().copied().chain(std::iter::once(sig.result)).collect();
        let test_import = owner.is_none() && self.derived.is_none() && self.test_edges.contains(&(self.module, sig.module));
        if let Some(refusal) = self.out_of_reach(name, &sig, name_span) { return Err(refusal); }
        if steers(self, &written) || (!sig.public && !self.may_reach(sig.module, owner) && !test_import) {
            return Err(Diagnostic::new("W0401", name_span.clone(), format!("`{name}` is private to the module that declares it; that module marks what it offers with `pub`")));
        }
        if args.len() != sig.params.len() {
            return Err(Diagnostic::new("W0401", call_span.clone(), format!("call argument count mismatch: `{name}` takes {}, and {} {} given", sig.params.len(), args.len(), if args.len() == 1 { "is" } else { "are" })));
        }
        let this=self.static_self(name,call_span);
        let given=self.written_types(name,call_span);
        let substitutions=self.infer_call(&sig,args,expected,this,given,0,&mut 0)?;
        for (given, wanted) in substitutions.iter().zip(&sig.bounds) {
            for bound in wanted {
                let arguments = self.bound_arguments(bound, sig.definition, &sig.generics, Some(&substitutions))?;
                self.satisfies(*given, crate::compiler::methods::bound_name(bound), &arguments)?;
            }
        }
        let params=sig.params.iter().map(|t|self.layouts.substitute(*t,sig.definition,&substitutions)).collect::<Result<Vec<_>>>()?;
        let result=self.layouts.substitute(sig.result,sig.definition,&substitutions)?;
        // The same with the types inferred: a generic helper given a chosen type (review
        // round 6: `poke_it<X: Poke>(&mut (*self).t)` wrote the sealed `Token`).
        let inferred: Vec<Ty> = params.iter().copied().chain(std::iter::once(result)).collect();
        if steers(self, &inferred) {
            return Err(Diagnostic::new("W0401", name_span.clone(), format!("`{name}` is private to the module that declares it, and here it would be given a type the deriving file chose")));
        }
        let edge=CallEdge{definition:sig.definition,substitutions:substitutions.clone()};
        self.sites.push((edge.clone(),(call_span.start,call_span.end)));
        if !self.calls.contains(&edge){self.calls.push(edge);}
        // Inference changes no ownership. Evaluate/check actual arguments ONCE in source order.
        let (saved, mark) = (self.loans.clone(), self.carried.len());
        // A reference to a place that is there whatever the other arguments do is taken
        // last: `items.push_mut(allocator, items.len())` reads `items` before lending it.
        // The emitted order is the written one; taking the address runs nothing, so no
        // argument can tell the difference. A function proved by a memory or record
        // model keeps the written order: its models read arguments in place.
        let late = |this: &Self, arg: &a::Expr, t: Ty| matches!(t, Ty::Borrow { .. }) && this.still(arg);
        // What each argument borrowed, so that an argument the result cannot point into can be freed.
        let mut borrowed: Vec<Vec<u32>> = args.iter().map(|_| Vec::new()).collect();
        // Whether a `&mut` lent to this call ends with it, judged on the signature as
        // written and as given types here.
        let brief = self.ends_at_return(&sig.params, sig.result) && self.ends_at_return(&params, result);
        // `keeps`: what each kept argument, a named reference, already borrows.
        let mut kept_loans: Vec<(u32, Vec<u32>)> = Vec::new();
        for index in &sig.keeps {
            let named = match &args[*index].kind { a::Expression::Name(name) => self.scope.get(name).copied().filter(|local| matches!(local.ty, Ty::Borrow { mutable: false, .. })), _ => None };
            let Some(local) = named else {
                return Err(Diagnostic::new("W0401", args[*index].span.clone(), format!("what `{name}` keeps lent is a named reference: bind it first, `let shared: &T = &value`, and pass `shared`")));
            };
            let loans = if local.id < self.parameters { vec![local.id] } else { self.holds.get(&local.id).map(|held| held.loans.clone()).unwrap_or_default() };
            kept_loans.push((local.id, loans));
        }
        // A function of a sealed type's own file that takes the value and gives nothing back
        // may end a scope whose work borrows.
        let sink = result == Ty::Unit && params.first().is_some_and(|t| self.layouts.sealed_in(*t) == Some(sig.module));
        let mut lent = |this: &mut Self, index: usize, arg: &a::Expr, t: Ty| {
            let before = this.loans.clone();
            this.brief_lend = brief;
            let was = std::mem::replace(&mut this.kept_sink, index == 0 && sink);
            let value = this.argument(arg, t);
            this.kept_sink = was;
            this.brief_lend = false;
            borrowed[index] = this.loans.iter().flat_map(|(root, (shared, unique))| {
                let had = before.get(root).copied().unwrap_or_default();
                std::iter::repeat_n(*root, shared.saturating_sub(had.0)).chain(std::iter::repeat_n(*root | UNIQUE, unique.saturating_sub(had.1)))
            }).collect();
            value
        };
        let reordered = !self.modelled() && args.iter().zip(&params).all(|(arg, t)| late(self, arg, *t) || !(matches!(t, Ty::Borrow { .. }) || self.layouts.lends(*t)));
        let args = if reordered {
            let mut checked: Vec<Option<Result<Expr>>> = args.iter().map(|_| None).collect();
            for references in [false, true] {
                for (index, (arg, t)) in args.iter().zip(&params).enumerate() {
                    if late(self, arg, *t) == references && !checked.iter().flatten().any(|done| done.is_err()) { checked[index] = Some(lent(self, index, arg, *t)); }
                }
            }
            // The first refusal in the order checked; every argument was reached unless one refused.
            let mut values = Vec::new();
            let mut refusal = None;
            for value in checked { match value { Some(Ok(value)) => values.push(value), Some(Err(e)) => { refusal.get_or_insert(e); } None => {} } }
            match refusal { Some(e) => Err(e), None => Ok(values) }
        } else { args.iter().zip(&params).enumerate().map(|(index,(arg,t))|lent(self,index,arg,*t)).collect::<Result<Vec<_>>>() };
        if args.is_err() { self.loans = saved.clone(); }
        let args=args?;
        // From here to the result: which loans the result keeps (the loan check, measured).
        let loan_time = crate::compiler::loan_time::span();
        if self.layouts.lends_unique(result) {
            for arg in &args { if let (Ty::Borrow { mutable: true, .. }, Value::Address(place)) = (arg.ty, &arg.kind) { self.lasting(place, true)?; } }
        }
        if !sig.keeps.is_empty() { self.keep_for_work(&args[0], &kept_loans)?; }
        self.keep(saved, mark, result);
        // A result whose only references are `&mut` cannot come from anything the call
        // was lent shared: no `&mut` is made from a `&`, and a `&` points at no value
        // that holds a reference. So what the call borrowed shared is free again, as
        // it is after a call that returns no reference: `map.get_mut(&key)` keeps the
        // map, not the key.
        if self.layouts.lends_unique(result) && !self.layouts.lends_shared(result) {
            let (unique, shared): (Vec<u32>, Vec<u32>) = self.carried.split_off(mark).into_iter().partition(|root| root & UNIQUE != 0);
            self.carried.extend(unique);
            self.release(&shared);
        }
        // `'static`: an argument at a `'static` lifetime carries no loan (§4.2).
        for lifetime in &sig.reading.statics {
            let index = lifetime.parameter();
            if borrowed[index].is_empty() { continue; }
            let shown = borrowed[index].iter().find_map(|loan| self.local_name(self.decode(*loan & !UNIQUE).0)).unwrap_or_else(|| sig.names.get(index).cloned().unwrap_or_default());
            return Err(Diagnostic::new("W0401", call_span.clone(), format!("`{shown}` does not live long enough: argument requires that `{shown}` is borrowed for `'static` (`{name}` keeps what it is given there for as long as the program runs); give it a value that borrows nothing")));
        }
        // Invariance: what is written through a `&mut` may borrow only what the place it
        // points at already borrows (§4.2).
        for (place, others) in &sig.reading.invariant {
            let already: Vec<u32> = match &args[*place].kind {
                Value::Address(at) if !at.pointer && at.projections.is_empty() => self.holds.get(&at.root).map(|held| held.loans.clone()).unwrap_or_default(),
                _ => Vec::new(),
            };
            for other in others {
                if let Some(extra) = borrowed[*other].iter().find(|loan| !already.contains(&(**loan & !UNIQUE))) {
                    let lent = self.decode(*extra & !UNIQUE).0;
                    let what = self.local_name(lent).unwrap_or_else(|| "a value".into());
                    let place_name = match &args[*place].kind { Value::Address(at) => self.local_name(at.root), _ => None }.unwrap_or_else(|| sig.names[*place].clone());
                    return Err(Diagnostic::new("W0401", call_span.clone(), format!("lifetime may not live long enough (an invariant position): `{}` borrows `{what}`, which `{place_name}`, written through `&mut` here, does not already borrow: a value written through `&mut` must borrow only what is already there; bind a new value with `let` instead", sig.names[*other])));
                }
            }
        }
        // The result carries, at each of its positions, the loans its arguments took at the
        // lifetimes the signature writes there (`Signature::reading`, lifetimes.rs). An
        // argument's loans at a lifetime no position names are free again: `map.get(&key)`
        // keeps the map and not the key; `words.next()` of `Words<'t>` giving `Span<'t>` keeps
        // what `words` borrows and not `words`.
        // A type parameter given a type that holds a reference without being declared
        // `Borrowed` (`Self` of a trait's method) is no position the signature speaks of, and
        // the call keeps every argument lent.
        let unsaid = self.layouts.parameters_of(sig.result).into_iter().any(|t| !self.layouts.borrowed_parameter(t)
            && matches!(t, Ty::Param { owner, index } if owner == sig.definition && substitutions.get(index as usize).is_some_and(|given| self.layouts.lends(*given))));
        let whole;
        let reading = if unsaid { whole = Reading::whole(&sig.params); &whole } else { &sig.reading };
        if self.layouts.lends(result) {
            // Every loan of an argument no position names; then, of one whose `Own` lifetime
            // alone is left out, the loan on what it points at.
            let mut own = Vec::new();
            for (index, parameter) in sig.params.iter().enumerate() {
                if !reading.allows(Lifetime::Inner(index)) {
                    for root in &borrowed[index] { self.free_carried(mark, *root); }
                } else if matches!(parameter, Ty::Borrow { .. }) && !reading.allows(Lifetime::Own(index)) { own.push(index); }
            }
            for index in own.iter().copied() { self.free_view_storage(&args[index], &mut borrowed[index], mark); }
            for index in own { self.free_past(&args[index], &mut borrowed[index], mark); }
        }
        // What each variant of the result may carry: the loans taken by the arguments its
        // position names. A loan no argument took (none should be) stays with every variant.
        self.split = None;
        if reading.by_variant && self.layouts.sum(result).is_some() {
            let kept = self.carried[mark..].to_vec();
            let parts = reading.positions.iter().map(|position| kept.iter().copied().filter(|root|
                borrowed.iter().enumerate().any(|(index, taken)| taken.contains(root) && Reading::names(position, index)) || !borrowed.iter().any(|taken| taken.contains(root))).collect()).collect();
            self.split = Some((call_span.clone(), sig.definition, Held { loans: kept, variants: Some(parts) }));
        }
        drop(loan_time);
        let contract_site=if sig.contracted {let site=self.contract_sites;self.contract_sites+=1;self.call_spans.push((call_span.start,call_span.end));Some(site)}else{None};
        Ok((result, Value::Call(InstanceCall { definition:sig.definition, instance:None, contract_site, substitutions, args, result, at: (call_span.start as u32, call_span.end as u32) })))
    }
}

impl Checker<'_> {
    /// Ends one of the loans a call's arguments took (`root`), when the result keeps it.
    fn free_carried(&mut self, mark: usize, root: u32) -> bool {
        let Some(at) = self.carried[mark..].iter().position(|kept| *kept == root) else { return false };
        self.carried.remove(mark + at);
        self.release(std::slice::from_ref(&root));
        true
    }
    /// An argument at a reference parameter whose `Own` lifetime no position of the result
    /// names, and whose `Inner` one some does: the loan the argument took on the
    /// value it points at ends with the call, and the loans it repeated, on what that value
    /// borrows, stay with the result. Told apart where the two can be:
    /// - `&v` or `&mut v` of a view in a local: its storage (`VIEW_ITSELF`) is free, and what
    ///   `v` holds stays lent;
    /// and, the body being held to the same reading (`returned_sources`), also:
    /// - a place reached through a reference parameter of this function (`self`,
    ///   `(*self).source`): the place is free, and the result depends on what that parameter's
    ///   value borrows (`THROUGH`), which is the caller's to keep lent;
    /// - a value with no name lent where it is made;
    /// - a value that holds no reference: it is free, and nothing of it is kept.
    /// A reference held in a local, or one a call gave, carries both kinds as one list: kept
    /// whole. (They were once told apart for a reference a call gave to a value with no name,
    /// by what that value was recorded to hold; a view with no name records nothing, and a `Vec`
    /// with no name that it pointed into was freed while the result was in use. One set of
    /// loans per lifetime position would tell them apart everywhere.)
    fn free_view_storage(&mut self, arg: &Expr, borrowed: &mut Vec<u32>, mark: usize) {
        if let (Ty::Borrow { mutable: false, pointee }, Value::Address(place)) = (arg.ty, &arg.kind)
            && !place.pointer && place.projections.is_empty() && !self.layouts.lends_unique(pointee.ty()) {
            let entry = (place.identity, vec![VIEW_ITSELF]);
            if let Some(index) = self.paths.iter().position(|known| *known == entry) {
                let root = FIELD_LOAN + index as u32;
                if self.free_carried(mark, root) && let Some(at) = borrowed.iter().position(|taken| *taken == root) { borrowed.remove(at); }
            }
        }
    }
    /// The cases of `free_view_storage`'s list past the first.
    fn free_past(&mut self, arg: &Expr, borrowed: &mut Vec<u32>, mark: usize) {
        let ended = |this: &mut Self, root: u32, borrowed: &mut Vec<u32>| if this.free_carried(mark, root) && let Some(at) = borrowed.iter().position(|taken| *taken == root) { borrowed.remove(at); };
        // A value with no name lent where it is made (`make(&v).head()`): the loan on the
        // value itself is the whole local's, and ends as a named view's does; what the value
        // borrows was lent as it was made, and stays with the result.
        if let (Ty::Borrow { mutable: false, .. }, Value::Stored(place, _)) = (arg.ty, &arg.kind) && !place.pointer && place.projections.is_empty() {
            ended(self, place.identity, borrowed);
            return;
        }
        let (Ty::Borrow { mutable, .. }, Value::Address(place)) = (arg.ty, &arg.kind) else { return };
        if place.pointer && place.root >= self.parameters { return; }
        // (A whole view lent on through a reference parameter took the same loan, `places.rs`.)
        let own = if place.projections.is_empty() && self.layouts.view(place.root_ty) {
            let entry = (place.identity, vec![VIEW_ITSELF]);
            match self.paths.iter().position(|known| *known == entry) { Some(at) => FIELD_LOAN + at as u32, None => return }
        } else {
            // A part of a local that itself holds a reference has no loan of its own to end.
            if !place.pointer && self.layouts.lends(place.ty) { return; }
            let place = place.clone();
            self.loan_id(&place)
        };
        let root = if mutable { own | UNIQUE } else { own };
        if !self.free_carried(mark, root) { return; }
        if let Some(at) = borrowed.iter().position(|taken| *taken == root) { borrowed.remove(at); }
        if place.pointer && self.layouts.lends(place.ty) {
            let entry = (place.root, vec![THROUGH]);
            let at = match self.paths.iter().position(|known| *known == entry) { Some(at) => at, None => { self.paths.push(entry); self.paths.len() - 1 } };
            let root = FIELD_LOAN + at as u32;
            self.lend_again(&[root]);
            self.carried.push(root);
            borrowed.push(root);
        }
    }
}

impl Checker<'_> {
    /// The name a local is in scope under, for a refusal: none for one no source named.
    fn local_name(&self, id: u32) -> Option<String> {
        if id < self.parameters { return self.parameter_names.get(id as usize).cloned(); }
        self.scope.iter().find(|(name, local)| local.id == id && !name.starts_with('?')).map(|(name, _)| name.clone())
    }
}
