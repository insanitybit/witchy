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
        let mut sig = self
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
        if !sig.opaque_bounds.is_empty() && sig.result == Ty::Unit {
            if sig.definition == self.definition && let Some(hidden) = self.inferred_opaque_result {
                // A recursive call inside a defining body can use the representation
                // established by an earlier return in that body.
                sig.result = hidden;
            } else {
                return Err(Diagnostic::new("W0401", name_span.clone(), OPAQUE_RETURN_PENDING));
            }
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
            let loans = if local.id < self.parameters { vec![local.id] } else { self.holds.get(&local.id).cloned().unwrap_or_default() };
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
        // A result that holds a reference keeps every argument lent. A reference argument
        // is free again only where it is certain the result cannot point into it: a
        // `borrows` clause leaves its parameter out, or no reference in the result can
        // point into it by type (`map.get(&key)` keeps the map and not the key; a `&mut`
        // cursor is free once `next` has returned). By type is judged twice, and either
        // answer frees the argument:
        // - on the types given at this call, when they name no type parameter: whatever
        //   the function is, a reference to an `A` points only into a value that holds one;
        // - on the signature as written, its type parameters unlike every other type, when
        //   the function has no way into a value of one (`Signature::way_in`) and no type
        //   parameter in its result holds a reference here.
        // A clause is the function's word about type parameters declared `Borrowed`. One
        // given a type that holds a reference without that kind is no part of it.
        let unsaid = self.layouts.parameters_of(sig.result).into_iter().any(|t| !self.layouts.borrowed_parameter(t)
            && matches!(t, Ty::Param { owner, index } if owner == sig.definition && substitutions.get(index as usize).is_some_and(|given| self.layouts.lends(*given))));
        if self.layouts.lends(result) {
            // A type parameter given a type that holds a reference at this call (a
            // `Borrowed` one) may hold one into any argument.
            let held = self.layouts.parameters_of(sig.result).into_iter().any(|t| self.layouts.borrowed_parameter(t)
                || matches!(t, Ty::Param { owner, index } if owner == sig.definition && substitutions.get(index as usize).is_some_and(|given| self.layouts.lends(*given))));
            let as_written = !sig.way_in && !held;
            let as_given = self.layouts.concrete(result);
            for (index, (taken, parameter)) in borrowed.iter().zip(&sig.params).enumerate() {
                // What a clause leaves out is free, a view given by value too: the function
                // is held to its clauses. Otherwise only a reference is judged by type.
                let reference = matches!(parameter, Ty::Borrow { .. });
                let free = (!unsaid && !named_by_borrows(&sig.borrows, index))
                    || (reference && as_written && !self.layouts.may_lend_to(*parameter, sig.result))
                    || (reference && as_given && self.layouts.concrete(params[index]) && !self.layouts.may_lend_to(params[index], result));
                if !free { continue; }
                for root in taken {
                    if let Some(at) = self.carried[mark..].iter().position(|kept| kept == root) {
                        self.carried.remove(mark + at);
                        self.release(std::slice::from_ref(root));
                    }
                }
            }
        }
        // `&v` of a view lends its storage apart from what it carries (`VIEW_ITSELF`).
        // When no reference in the result can reach that storage, by type, the result
        // points only past the references `v` holds, whose loans it keeps: so `v`'s
        // storage is free again. A `Span` from `Words.next(&words, ...)` is part of the
        // String `words` points into, never of `words`, and may be returned.
        // A value of a `Borrowed` type parameter may be a reference to that storage itself.
        if self.layouts.lends(result) && !self.layouts.holds_borrowed_parameter(result) {
            let pointees = self.layouts.references(result);
            for arg in &args {
                let (Ty::Borrow { mutable: false, pointee }, Value::Address(place)) = (arg.ty, &arg.kind) else { continue };
                if place.pointer || !place.projections.is_empty() || self.layouts.lends_unique(pointee.ty()) { continue; }
                if pointees.iter().any(|(_, p)| self.layouts.owns_storage_of(pointee.ty(), *p)) { continue; }
                let entry = (place.identity, vec![VIEW_ITSELF]);
                let Some(index) = self.paths.iter().position(|known| *known == entry) else { continue };
                let root = FIELD_LOAN + index as u32;
                if let Some(at) = self.carried[mark..].iter().position(|kept| *kept == root) {
                    self.carried.remove(mark + at);
                    self.release(std::slice::from_ref(&root));
                }
            }
        }
        // `past p`: the function is held to return nothing that points into the value its
        // argument refers to, only what was read out of that value: copies of the references
        // it holds. So the loan the argument took on the value itself ends with the call, and
        // the loans it repeated, on what the value borrows, stay with the result. Judged where
        // the two are told apart:
        // - `&v` or `&mut v` of a view in a local: its storage (`VIEW_ITSELF`) is free, and
        //   what `v` holds stays lent;
        // - a place reached through a reference parameter of this function (`self`,
        //   `(*self).source`): the place is free, and the result depends on what that
        //   parameter's value borrows (`THROUGH`), which is the caller's to keep lent;
        // - a value that holds no reference: it is free, and nothing of it is kept.
        // A reference held in a local carries both kinds as one list: kept as before. No
        // `&mut` comes from past a value, since a value holds `&` references only: a result
        // that holds one keeps everything.
        if self.layouts.lends(result) && !unsaid && !self.layouts.lends_unique(result) {
            for index in sig.past.iter().copied() {
                // A value with no name lent where it is made (`make(&v).head()`): the loan on
                // the value itself is the whole local's, and ends as a named view's does; what
                // the value borrows was lent as it was made, and stays with the result.
                if let (Ty::Borrow { mutable: false, .. }, Value::Stored(place, _)) = (args[index].ty, &args[index].kind) && !place.pointer && place.projections.is_empty() {
                    let root = place.identity;
                    if let Some(at) = self.carried[mark..].iter().position(|kept| *kept == root) {
                        self.carried.remove(mark + at);
                        self.release(std::slice::from_ref(&root));
                        if let Some(at) = borrowed[index].iter().position(|taken| *taken == root) { borrowed[index].remove(at); }
                    }
                    continue;
                }
                // A reference a call gave (`pass(&make(&v)).head()`), shared: what it took on a
                // value with no name made in this statement, whole, ends as above, where every
                // loan that value keeps itself was repeated by the reference and stays, and no
                // other value this argument lent borrows it (`make(&fill())`: what `make` gave
                // borrows the `fill()`, which stays lent). The result points only where
                // references read out of the referent point: into that value's loans, kept, or
                // into what another loan here reaches, kept too.
                if let (Ty::Borrow { mutable: false, .. }, Value::Call(_)) = (args[index].ty, &args[index].kind) {
                    let lent_on: BTreeSet<u32> = borrowed[index].iter().flat_map(|root| self.temporary_lends.get(&self.decode(*root).0).cloned().unwrap_or_default())
                        .map(|loan| self.decode(loan).0).collect();
                    for root in borrowed[index].clone() {
                        if root & UNIQUE != 0 || root >= FIELD_LOAN || lent_on.contains(&root) { continue; }
                        if !self.scope.iter().any(|(name, local)| local.id == root && name.starts_with("?temporary")) { continue; }
                        let Some(held) = self.temporary_lends.get(&root).cloned() else { continue };
                        if !held.iter().all(|loan| *loan != root && self.carried[mark..].contains(loan)) { continue; }
                        let Some(at) = self.carried[mark..].iter().position(|kept| *kept == root) else { continue };
                        self.carried.remove(mark + at);
                        self.release(std::slice::from_ref(&root));
                        if let Some(at) = borrowed[index].iter().position(|taken| *taken == root) { borrowed[index].remove(at); }
                    }
                    continue;
                }
                let (Ty::Borrow { mutable, .. }, Value::Address(place)) = (args[index].ty, &args[index].kind) else { continue };
                if place.pointer && place.root >= self.parameters { continue; }
                // (A whole view lent on through a reference parameter took the same loan, `places.rs`.)
                let own = if place.projections.is_empty() && self.layouts.view(place.root_ty) {
                    let entry = (place.identity, vec![VIEW_ITSELF]);
                    match self.paths.iter().position(|known| *known == entry) { Some(at) => FIELD_LOAN + at as u32, None => continue }
                } else {
                    // A part of a local that itself holds a reference has no loan of its own to end.
                    if !place.pointer && self.layouts.lends(place.ty) { continue; }
                    let place = place.clone();
                    self.loan_id(&place)
                };
                let root = if mutable { own | UNIQUE } else { own };
                let Some(at) = self.carried[mark..].iter().position(|kept| *kept == root) else { continue };
                self.carried.remove(mark + at);
                self.release(std::slice::from_ref(&root));
                if let Some(at) = borrowed[index].iter().position(|taken| *taken == root) { borrowed[index].remove(at); }
                let (through, reaches) = (place.root, place.pointer && self.layouts.lends(place.ty));
                if reaches {
                    let entry = (through, vec![THROUGH]);
                    let at = match self.paths.iter().position(|known| *known == entry) { Some(at) => at, None => { self.paths.push(entry); self.paths.len() - 1 } };
                    let root = FIELD_LOAN + at as u32;
                    self.lend_again(&[root]);
                    self.carried.push(root);
                    borrowed[index].push(root);
                }
            }
        }
        // What each variant of the result may carry: the loans taken by the arguments its
        // clause names. A loan no argument took (none should be) stays with every variant.
        self.split = None;
        if !sig.borrows.is_empty() && self.layouts.sum(result).is_some() {
            let kept = self.carried[mark..].to_vec();
            let parts = sig.borrows.iter().map(|from| kept.iter().copied().filter(|root| match from {
                None => true,
                Some(from) => from.iter().any(|index| borrowed[*index].contains(root)) || !borrowed.iter().any(|taken| taken.contains(root)),
            }).collect()).collect();
            self.split = Some((call_span.clone(), sig.definition, kept, parts));
        }
        let contract_site=if sig.contracted {let site=self.contract_sites;self.contract_sites+=1;self.call_spans.push((call_span.start,call_span.end));Some(site)}else{None};
        Ok((result, Value::Call(InstanceCall { definition:sig.definition, instance:None, contract_site, substitutions, args, result, at: (call_span.start as u32, call_span.end as u32) })))
    }
}
