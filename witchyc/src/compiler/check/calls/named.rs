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
            .ok_or_else(|| self.unknown_function(name, name_span))?;
        // In a derived method, by `may_reach`: the target's private methods are the recipe's to
        // call, as when its code was read in the type's file; the `For` type's are not, even
        // in the recipe's own file (review round 3: `For.mk(v)` minted its sealed type).
        let owner = name.rsplit_once('.').map(|(owner, _)| owner);
        // And a private function of the recipe's file whose signature reaches a type the
        // user chose (`For`, the target's fields) is not the recipe's to call there: it
        // could build or write it (review round 5: `set_v(&mut t, 999)`).
        // Only types this file seals or keeps an invariant on matter: an open type's fields are
        // anyone's to write (review round 6: private helpers over an open `Point` were refused).
        let steers = |this: &Self, params: &[Ty], result: Ty| !sig.public && sig.module == this.module && !this.for_reach.is_empty()
            && params.iter().copied().chain(std::iter::once(result)).any(|t| reached_types(this.layouts, t).into_iter().any(|r| this.layouts.nominal(r).is_some_and(|n| this.for_reach.contains(n))
                && (this.layouts.sealed_in(r) == Some(this.module) || this.layouts.invariants(r).is_some_and(|(m, _)| m == this.module))));
        let test_import = owner.is_none() && self.derived.is_none() && self.test_edges.contains(&(self.module, sig.module));
        if let Some(refusal) = self.out_of_reach(name, sig, name_span) { return Err(refusal); }
        if steers(self, &sig.params, sig.result) || (!sig.public && !self.may_reach(sig.module, owner) && !test_import) {
            return Err(Diagnostic::new("W0401", name_span.clone(), format!("`{name}` is private to the module that declares it; that module marks what it offers with `pub`")));
        }
        // `pub sealed fn`: the interface between the files of one package (the runtime's
        // requests between the standard library's scheduler, task groups and exchanges).
        if sig.sealed && !self.reach.same_package(self.module, sig.module) {
            let shown = name.split('@').next().unwrap_or(name);
            return Err(Diagnostic::new("W0401", name_span.clone(), format!("`{shown}` is offered only to the files of its own package (`pub sealed fn`){}: no other file calls it", if self.reach.standard(sig.module) { ", the standard library" } else { "" })));
        }
        if sig.result == Ty::Unit && name.starts_with("#constantI") {
            let message = if sig.definition == self.definition { "cyclic constant initializer" }
                else { "give this constant a result type or declare it before this use" };
            return Err(Diagnostic::new("W0401", name_span.clone(), message));
        }
        let recursive;
        let sig = if !sig.opaque_bounds.is_empty() && sig.result == Ty::Unit {
            if sig.definition == self.definition && let Some(hidden) = self.inferred_opaque_result {
                // A recursive call inside a defining body can use the representation
                // established by an earlier return in that body.
                recursive = Signature { result: hidden, ..sig.clone() };
                &recursive
            } else {
                return Err(Diagnostic::new("W0401", name_span.clone(), OPAQUE_RETURN_PENDING));
            }
        } else {
            sig
        };
        if args.len() != sig.params.len() {
            return Err(Diagnostic::new("W0401", call_span.clone(), format!("call argument count mismatch: `{name}` takes {}, and {} {} given", sig.params.len(), args.len(), if args.len() == 1 { "is" } else { "are" })));
        }
        // A `!Move` value's `discard` runs once, where its scope ends: the language calls it.
        if self.layouts.any_immovable() && !self.dropping && name.rsplit_once('.').is_some_and(|(_, m)| m == "discard")
            && let [Ty::Borrow { mutable: true, pointee }] = sig.params.as_slice() && self.layouts.immovable_type(pointee.ty()) {
            let shown = self.layouts.type_name(pointee.ty()).unwrap_or_default();
            return Err(Diagnostic::new("W0401", call_span.clone(), format!("a `{shown}` is disposed of where its scope ends, in place, and its `discard` runs then: it is not called by name")));
        }
        let this=self.static_self(name,call_span);
        let given=self.written_types(name,call_span);
        let substitutions=self.infer_call(sig,args,expected,this,given,0,&mut 0)?;
        if !substitutions.is_empty() && crate::compiler::check::core_emit::recording() { crate::compiler::check::core_emit::record_arguments(self.layouts, call_span, &self.function_named(name), &substitutions); }
        for (given, wanted) in substitutions.iter().zip(&sig.bounds) {
            // A type parameter is a type whose values move unless it says `?Move` (§8, case 3).
            if self.layouts.any_immovable() && self.layouts.immovable_type(*given) && !wanted.iter().any(|b| b == "?Move") {
                let shown = self.moveless(*given);
                return Err(Diagnostic::new("W0401", call_span.clone(), format!("`{name}` would be given `{shown}` for a type parameter, and `{shown}` is `!Move`: generic code may move a value of its type parameter unless the parameter says `?Move` (`fn {name}<T: ?Move>`)", name = name.split('@').next().unwrap_or(name))));
            }
            for bound in wanted {
                if bound == "?Move" { continue; }
                let arguments = self.bound_arguments(bound, sig.definition, &sig.generics, Some(&substitutions))?;
                self.satisfies(*given, crate::compiler::methods::bound_name(bound), &arguments)?;
            }
        }
        let params=sig.params.iter().map(|t|self.layouts.substitute(*t,sig.definition,&substitutions)).collect::<Result<Vec<_>>>()?;
        let result=self.layouts.substitute(sig.result,sig.definition,&substitutions)?;
        // The same with the types inferred: a generic helper given a chosen type (review
        // round 6: `poke_it<X: Poke>(&mut (*self).t)` wrote the sealed `Token`).
        if steers(self, &params, result) {
            return Err(Diagnostic::new("W0401", name_span.clone(), format!("`{name}` is private to the module that declares it, and here it would be given a type the deriving file chose")));
        }
        let edge=CallEdge{definition:sig.definition,substitutions:substitutions.clone()};
        self.sites.push((edge.clone(),(call_span.start,call_span.end)));
        if !self.calls.contains(&edge){self.calls.push(edge);}
        // Inference changes no ownership. Evaluate/check actual arguments ONCE in source order.
        let (saved, mark) = (self.lent(), self.carried.len());
        // A reference to a place that is there whatever the other arguments do is taken
        // last: `items.push_mut(allocator, items.len())` reads `items` before lending it.
        // The emitted order is the written one; taking the address runs nothing, so no
        // argument can tell the difference. A function proved by a memory or record
        // model keeps the written order: its models read arguments in place.
        let late = |this: &Self, arg: &a::Expr, t: Ty| matches!(t, Ty::Borrow { .. }) && this.still(arg);
        // What each argument borrowed, so that an argument the result cannot point into can be freed.
        let mut borrowed: Vec<Vec<u32>> = args.iter().map(|_| Vec::new()).collect();
        // What an argument of a type with several lifetimes carries at each, where known.
        let mut arg_parts: Vec<Option<Vec<Vec<u32>>>> = args.iter().map(|_| None).collect();
        // What is read out of an argument that is a shared reference carries, where known.
        let mut arg_inner: Vec<Option<Vec<u32>>> = if sig.reading.referent.is_some() { vec![None; args.len()] } else { Vec::new() };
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
            this.parted = None;
            this.reread = None;
            let value = this.argument(arg, t);
            if let Some(inner) = arg_inner.get_mut(index) { *inner = this.reread_of(&arg.span, t); }
            if let Some((at, Held { positions: Some(parts), loans, .. })) = this.parted.take() && at == arg.span {
                arg_parts[index] = Some(parts).filter(|_| !loans.is_empty());
            }
            // `&mut pair` of a local whose positions stand apart, as the call finds them. A
            // reference kept by a `let` has none: a write through it may change them.
            if let Ok(Expr { kind: Value::Address(at), ty: Ty::Borrow { mutable: true, .. } }) = &value && !at.pointer && at.projections.is_empty() && at.root >= this.parameters {
                arg_parts[index] = this.holds.get(&at.root).and_then(|held| held.positions.clone());
            }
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
        if args.is_err() { self.loans = saved.loans.clone(); }
        let args=args?;
        // From here to the result: which loans the result keeps (the loan check, measured).
        let loan_time = crate::compiler::loan_time::span();
        if self.layouts.lends_unique(result) {
            for arg in &args { if let (Ty::Borrow { mutable: true, .. }, Value::Address(place)) = (arg.ty, &arg.kind) { self.lasting(place, true)?; } }
        }
        if !sig.keeps.is_empty() { self.keep_for_work(&args[0], &kept_loans)?; }
        self.keep(saved, mark, result);
        if !self.layouts.lends(result) && self.layouts.carries(result) {
            let free = self.per_call_references(sig, &substitutions, &params);
            self.made_into(sig, &args, &borrowed, &params, &free, result, name, call_span)?;
        }
        // `'static`: an argument at a `'static` lifetime carries no loan (§4.2).
        for lifetime in &sig.reading.statics {
            let index = lifetime.parameter();
            // What a reference given here points at holds no reference: it carries nothing
            // there (`group: &mut TaskGroup<R>` with `R: 'static`, given a `TaskGroup<U64>`).
            if !matches!(lifetime, Lifetime::Own(_)) && matches!(sig.params[index], Ty::Borrow { .. }) && matches!(params[index], Ty::Borrow { pointee, .. } if !self.layouts.lends(pointee.ty())) { continue; }
            let given = match (lifetime, &arg_parts[index]) { (Lifetime::Part(_, k), Some(parts)) => parts.get(*k).cloned().unwrap_or_default(), _ => borrowed[index].clone() };
            if given.is_empty() { continue; }
            let shown = given.iter().find_map(|loan| self.local_name(self.decode(*loan & !UNIQUE).0)).unwrap_or_else(|| sig.names.get(index).cloned().unwrap_or_default());
            return Err(Diagnostic::new("W0401", call_span.clone(), format!("`{shown}` does not live long enough: argument requires that `{shown}` is borrowed for `'static` (`{name}` keeps what it is given there for as long as the program runs); give it a value that borrows nothing")));
        }
        // Invariance: what is written through a `&mut` may borrow only what the place it
        // points at already borrows (§4.2), or, of what this function was given, only what its
        // signature lets the place hold: a place this function was given (`s: &mut Slot<&'s
        // U64>`, `'s`'s set, `Reading::places`), or a local of one of its type parameters
        // (`Reading::kinds`). Its caller was held to its signature, not to this call (second
        // review of stage 3: `m22`, `i1`, `c3`, `m17`).
        let mut joined: Vec<(u32, u32)> = Vec::new();
        for (place, others) in &sig.reading.invariant {
            let generic = sig.reading.generic_only.contains(place);
            // A place given by value (`Some(&mut w)`, `H(&mut w)`, `CellRef(&cell)`, a value of a
            // type parameter): what is written through it lands in what it borrows, so what the
            // others and it itself carry joins every value it reaches (review of 2026-12-11).
            let by_value = !matches!(sig.params[*place], Ty::Borrow { .. });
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
            let itself = (through.is_some() || matches!(&args[*place].kind, Value::Address(at) if !at.pointer)) && pointee.is_some_and(|t| self.layouts.holds_loans_itself(t));
            let joins = match &args[*place].kind {
                _ if itself && through.is_some() => through.filter(|q| self.holds.contains_key(q)),
                Value::Address(at) if itself && at.root >= self.parameters && self.holds.contains_key(&at.root) => Some(at.root),
                _ => None,
            };
            // A place behind a value that holds references to others (`&a` of `a: GhostCell<G,
            // Node<'a, G>>` whose node links to `b`), or one changed through `&` (`Types::interior`):
            // what is written may land in any value the place reaches (`write_targets`), so each
            // of those, and each holder that reads one, takes the loans on (`write_readers`). One
            // that reaches what a parameter points at is its caller's: held to its signature.
            // So is a `&mut` to a value that holds such a place itself (`j: &mut Job<'a, G>`
            // holding a `&GhostCell`): what is written may land past the value it points at.
            let shared_place = matches!(sig.params[*place], Ty::Borrow { mutable: false, .. });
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
                    Value::Address(at) if !at.pointer && at.root >= self.parameters => Some(vec![at.root]),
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
                        .filter(|p| match self.locals[*p].ty { Ty::Borrow { pointee, .. } => self.layouts.carries(pointee.ty()) || matches!(pointee.ty(), Ty::Param { .. }), t => self.layouts.carries(t) }).collect();
                    (self.write_readers(&targets), parameters, targets, start)
                })
            };
            // Held at one position of several, a loan may still be written at another: it joins.
            let (already, allowed): (Vec<u32>, Vec<Lifetime>) = match &args[*place].kind {
                _ if itself && let Some(q) = through => (self.holds.get(&q).map(Held::everywhere).unwrap_or_default(), own_kinds(self)),
                Value::Address(at) if itself && at.projections.is_empty() => (self.holds.get(&at.root).map(Held::everywhere).unwrap_or_default(), own_kinds(self)),
                Value::Address(at) if !at.pointer => (Vec::new(), own_kinds(self)),
                Value::Address(at) | Value::ReadPlace(at) if at.root < self.parameters => (Vec::new(), self.own.places.get(at.root as usize).cloned().unwrap_or_default()),
                // A local that reborrows a `&mut` parameter whole (`let t = s`) is that place:
                // what the parameter's place may hold (review of stage 4, `q4`).
                Value::Address(at) | Value::ReadPlace(at) if at.projections.is_empty() && let Some(q) = self.reborrowed_parameter(at.root) => (Vec::new(), self.own.places.get(q).cloned().unwrap_or_default()),
                _ => (Vec::new(), own_kinds(self)),
            };
            // A place whose declared type is known: matched with the callee's type for it, it says
            // what each other argument must be, position by position (declared.rs). One of a
            // single lifetime is also held to that one's set, below, which says the same.
            let typed = self.declared_value(&args[*place]).and_then(|t| if by_value { Some(t) } else { match t { a::Type::Borrow { inner, .. } => Some(*inner), _ => None } });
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
                let mut inner: Vec<u32> = match (&sig.params[*other], &args[*other].kind) {
                    _ if itself_other && by_value => borrowed[*place].iter().copied().filter(|loan| reached.as_ref().is_some_and(|(_, _, targets, _)| !targets.contains(&self.decode(*loan & !UNIQUE).0))).collect(),
                    _ if itself_other => reached.as_ref().map(|(_, _, _, start)| start.iter().flat_map(|root| self.holds.get(root).map(|held| held.loans.as_slice()).unwrap_or(&[])).chain(&borrowed[*place])
                        .copied().filter(|loan| *loan & UNIQUE == 0 && !self.written_root(self.decode(*loan).0))
                        .fold(Vec::new(), |mut all, loan| { if !all.contains(&loan) { all.push(loan); } all })).unwrap_or_default(),
                    (Ty::Borrow { .. }, Value::Address(at)) if !at.pointer => self.holds.get(&at.root).map(|held| held.loans.clone()).unwrap_or_default(),
                    (Ty::Borrow { .. }, Value::ReadPlace(at)) if at.projections.is_empty() && at.root >= self.parameters => self.holds.get(&at.root).map(|held| held.loans.clone()).unwrap_or_default(),
                    _ => borrowed[*other].clone(),
                };
                // A place in a record's `'self` field holds what points into the record's own
                // heap contents: a loan on the record (standing.rs).
                if !itself_other && let (Ty::Borrow { .. }, Value::Address(at)) = (&sig.params[*other], &args[*other].kind) { let at = at.clone(); inner.extend(self.standing_loans(&at)); }
                // Unless the reference itself is what is written (`put<'a>(s: &mut Slot<&'a
                // U64>, x: &'a U64)`): then the loan the argument took on its place is written
                // there too. Before stage 5, `put(&mut s, &b)` of a local `b` was held to what
                // `b` borrows (nothing), and `s` kept a reference to `b` that outlived its loan.
                let own_written = !itself_other && matches!(sig.params[*other], Ty::Borrow { .. }) && sig.reading.places.get(*place).is_some_and(|set| set.contains(&Lifetime::Own(*other)));
                let mut inner = inner;
                if own_written { for loan in &borrowed[*other] { if !inner.contains(loan) { inner.push(*loan); } } }
                let pointed = matches!(sig.params[*other], Ty::Borrow { .. }) && !own_written;
                // A reference to a value that holds none (`t: &mut GhostToken<G>`) gives nothing
                // to write there.
                if pointed && matches!(params[*other], Ty::Borrow { pointee, .. } if !self.layouts.carries(pointee.ty()) && !matches!(pointee.ty(), Ty::Param { .. })) { continue; }
                // (A loan the place already holds may be another borrow of the same value, which the
                // model counts apart.)
                if !inner.is_empty() { super::super::core_emit::record_grown(call_span, *place); }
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
        // A place the callee reads as holding one lifetime twice (`p: &mut P<'a, 'a>`), given a
        // local whose positions stand apart: what it holds at one may now be at the other.
        if let Some(theirs) = &sig.reading.declared {
            for (place, _) in &sig.reading.invariant {
                if theirs.mixes.get(*place) == Some(&true) { let lent = borrowed[*place].clone(); self.mixed(&lent); }
            }
        }
        // The result carries, at each of its positions, the loans its arguments took at the
        // lifetimes the signature writes there (`Signature::reading`, lifetimes.rs). An
        // argument's loans at a lifetime no position names are free again: `map.get(&key)`
        // keeps the map and not the key; `words.next()` of `Words<'t>` giving `Span<'t>` keeps
        // what `words` borrows and not `words`.
        let reading = &sig.reading;
        if self.layouts.carries(result) {
            // Every loan of an argument no position names; then, of one whose `Own` lifetime
            // alone is left out, the loan on what it points at. Of an argument whose type has
            // several lifetimes, the loans it carries only at positions no position names.
            let mut own = Vec::new();
            for (index, parameter) in sig.params.iter().enumerate() {
                // A reference to a record with several lifetimes, its fields read apart in the
                // body (`Reading::through`): of what the record holds, only the parts the
                // result's lifetimes name stay lent (review of stage 3, `e9`). Behind `&mut` too,
                // where the body's writes were held to the place's declared type, so that no
                // value moved from one of its positions to another.
                let kept_apart = match parameter { Ty::Borrow { mutable: false, .. } => true, Ty::Borrow { .. } => reading.declared.as_ref().is_some_and(|d| d.mixes.get(index) == Some(&false)), _ => false };
                if let Some(parts) = &arg_parts[index] && kept_apart {
                    let at: Vec<usize> = (0..reading.positions.len()).filter(|k| reading.positions[*k].contains(&Lifetime::Inner(index))).collect();
                    let apart: Option<Vec<usize>> = at.iter().map(|k| reading.through.get(&(index, *k)).cloned()).collect::<Option<Vec<Vec<usize>>>>().map(|all| all.concat());
                    if let Some(named) = apart.filter(|_| !at.is_empty() && !reading.statics.contains(&Lifetime::Inner(index))) {
                        let kept: Vec<u32> = named.iter().flat_map(|k| parts.get(*k).cloned().unwrap_or_default()).collect();
                        for root in parts.iter().flatten().copied().collect::<Vec<u32>>() { if !kept.contains(&root) { self.free_carried(mark, root); } }
                    }
                }
                if !reading.allows(Lifetime::Inner(index)) {
                    let named: Vec<usize> = reading.positions.iter().chain(std::iter::once(&reading.statics)).flatten().filter_map(|l| match l { Lifetime::Part(p, k) if *p == index => Some(*k), _ => None }).collect();
                    let kept: Option<Vec<u32>> = if named.is_empty() { Some(Vec::new()) }
                        else { arg_parts[index].as_ref().map(|parts| named.iter().flat_map(|k| parts.get(*k).cloned().unwrap_or_default()).collect()) };
                    if let Some(kept) = kept {
                        for root in borrowed[index].clone() { if !kept.contains(&root) { self.free_carried(mark, root); } }
                    }
                } else if matches!(parameter, Ty::Borrow { .. }) && !reading.allows(Lifetime::Own(index)) { own.push(index); }
            }
            // Through this function's own type parameter bounded by a function type whose
            // result names the call's lifetime (`F: fn(&T) -> &U`): the result borrows only the
            // arguments, not the function value (a type given for `F` is held to it where it
            // is given, `per_call_given`).
            if self.call_lifetime_result(sig, &substitutions) {
                let others: Vec<u32> = borrowed.iter().skip(1).flatten().copied().collect();
                for root in borrowed[0].clone() { if !others.contains(&root) { self.free_carried(mark, root); } }
            }
            for index in own.iter().copied() { self.free_view_storage(&args[index], &mut borrowed[index], mark); }
            for index in own { self.free_past(&args[index], &mut borrowed[index], mark); }
        }
        // What each variant of the result may carry, or each lifetime position of its type: the
        // loans taken by the arguments its position names. A loan no argument took (none
        // should be) stays at every position.
        self.split = None;
        self.parted = None;
        self.reread = None;
        self.declared_call = sig.reading.declared.as_ref().filter(|theirs| theirs.result.is_some())
            .and_then(|theirs| self.declared_result(theirs, &args)).map(|t| (call_span.clone(), t));
        // A result `&'r T`: what its referent carries is what the arguments give at the lifetimes
        // `T` names, not what they give at `'r` alone (`borrow_mut`'s token).
        // Where `T` names what an argument's referent holds and not the argument's own lifetime
        // (`at(self: &Self, ..) -> Result<&T, U64>`), only what is read out of that argument.
        if let Some(referent) = &reading.referent {
            let kept = &self.carried[mark..];
            let own = |index: usize| arg_inner[index].as_ref().filter(|_| !referent.contains(&Lifetime::Own(index)));
            let mut inner: Vec<u32> = kept.iter().copied().filter(|root| !borrowed.iter().any(|taken| taken.contains(root))
                || borrowed.iter().enumerate().any(|(index, taken)| taken.contains(root) && referent.iter().any(|l| l.parameter() == index) && own(index).is_none_or(|read| read.contains(root)))).collect();
            let callers: Vec<u32> = (0..borrowed.len()).filter(|index| referent.iter().any(|l| l.parameter() == *index)).filter_map(own).flatten().copied().filter(|loan| !inner.contains(loan)).collect();
            inner.extend(self.known_inner(&[], callers));
            if inner.len() < kept.len() || inner.iter().any(|loan| !kept.contains(loan)) { self.reread = Some((call_span.clone(), result, inner)); }
        }
        if (reading.by_variant && self.layouts.sum(result).is_some()) || (reading.by_lifetime && self.positional(result) == Some(reading.positions.len())) {
            let kept = self.carried[mark..].to_vec();
            let at = |position: &[Lifetime], root: &u32| borrowed.iter().enumerate().any(|(index, taken)| taken.contains(root) && position.iter().any(|l| l.parameter() == index && match (l, &arg_parts[index]) {
                (Lifetime::Part(_, k), Some(parts)) => parts.get(*k).is_none_or(|part| part.contains(root)),
                _ => true,
            })) || !borrowed.iter().any(|taken| taken.contains(root));
            let parts: Vec<Vec<u32>> = reading.positions.iter().map(|position| kept.iter().copied().filter(|root| at(position, root)).collect()).collect();
            if reading.by_variant { self.split = Some((call_span.clone(), sig.definition, Held { loans: kept, variants: Some(parts), positions: None, through: None })); }
            else { self.parted = Some((call_span.clone(), Held { loans: kept, variants: None, positions: Some(parts), through: None })); }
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
            let entry = (place.identity, if matches!(place.root_ty, Ty::Borrow { .. }) { vec![VIEW_ITSELF, 0] } else { vec![VIEW_ITSELF] });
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
            let place = place.clone();
            self.storage_loan(&place)
        };
        let root = if mutable { own | UNIQUE } else { own };
        if !self.free_carried(mark, root) { return; }
        if let Some(at) = borrowed.iter().position(|taken| *taken == root) { borrowed.remove(at); }
        if place.pointer && self.layouts.carries(place.ty) {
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
    /// A call that makes a value of this function's type parameter (`T.from_ref(r)`, `x.conv()`
    /// of `go<T: Conv<R>, R>`) from what an argument carries: the value is not followed as a
    /// view is, since a value of a type parameter lives as long as its caller's data (Rust's
    /// `T: 'fn`), so what it is made of must be what the type parameter may carry by this
    /// function's signature (`Reading::kinds`): a parameter's, never this function's own
    /// (reviews of stage 3, `j3` to `j15`).
    /// Of a call through this function's own type parameter bounded by a function type whose
    /// result names no lifetime of the call (`F: fn(&mut T) -> R`, `R` fixed outside the call):
    /// the arguments given as references, which the result cannot hold (only what they point
    /// at). A type given for such an `F` is held to it where it is given (`per_call_given`).
    fn per_call_references(&self, sig: &Signature, substitutions: &[Ty], params: &[Ty]) -> Vec<usize> {
        let Some(trait_bound) = sig.bounds.first().and_then(|b| b.first()) else { return Vec::new() };
        let family = crate::compiler::methods::bound_name(trait_bound);
        if !sig.required || sig.generics.first().map(String::as_str) != Some("Self") || !(family.starts_with("WitchyFn") || family.starts_with("WitchyOnce")) { return Vec::new(); }
        let Some(Ty::Param { owner, index }) = substitutions.first() else { return Vec::new() };
        if *owner != self.definition { return Vec::new(); }
        let Some(written) = self.bounds.get(*index as usize).and_then(|bounds| bounds.iter().find(|b| crate::compiler::methods::bound_name(b) == family)) else { return Vec::new() };
        if super::lifetimes::result_names_call_lifetime(written) { return Vec::new(); }
        (1..params.len()).filter(|i| matches!(params[*i], Ty::Borrow { .. })).collect()
    }
    /// A call through this function's own type parameter whose function-type bound's result
    /// names the call's lifetime (`F: fn(&T) -> &U`).
    fn call_lifetime_result(&self, sig: &Signature, substitutions: &[Ty]) -> bool {
        let Some(trait_bound) = sig.bounds.first().and_then(|b| b.first()) else { return false };
        let family = crate::compiler::methods::bound_name(trait_bound);
        if !sig.required || sig.generics.first().map(String::as_str) != Some("Self") || !(family.starts_with("WitchyFn") || family.starts_with("WitchyOnce")) { return false; }
        let Some(Ty::Param { owner, index }) = substitutions.first() else { return false };
        *owner == self.definition && self.bounds.get(*index as usize).is_some_and(|bounds| bounds.iter().any(|b| crate::compiler::methods::bound_name(b) == family && super::lifetimes::result_names_call_lifetime(b)))
    }
    #[allow(clippy::too_many_arguments)]
    fn made_into(&mut self, sig: &Signature, args: &[Expr], borrowed: &[Vec<u32>], params: &[Ty], free: &[usize], result: Ty, name: &str, at: &Range<usize>) -> Result<()> {
        let mut allowed: Vec<Lifetime> = Vec::new();
        let mut shown: Vec<String> = Vec::new();
        for t in self.layouts.parameters_of(result) {
            if let Ty::Param { owner, index } = t && owner == self.definition {
                // An associated type (`I.Item`) is a position of its parameter's (§4.6).
                let root = self.generics.get(index as usize).and_then(|g| g.split_once('.')).and_then(|(root, _)| self.generics.iter().position(|g| g == root));
                if let Some(kind) = root.and_then(|root| self.own.kinds.get(root)) { allowed.extend(kind.iter().copied()); }
                let index = index as usize;
                if let Some(kind) = self.own.kinds.get(index) { allowed.extend(kind.iter().copied()); }
                if let Some(g) = self.generics.get(index) { shown.push(format!("`{}`", g.split('#').next().unwrap_or(g))); }
            }
        }
        if shown.is_empty() && sig.reading.made.is_empty() { return Ok(()); }
        let shown = if shown.is_empty() { "a type parameter".to_string() } else { shown.join(" and ") };
        let callee = name.rsplit('.').next().unwrap_or(name);
        // Every argument the result may carry: one made into it, or one whose type names what
        // the result's does (`helper(Two(T.from_ref(d), v.cell(1)))` gives an `X` of
        // `Two<X, &'a U64>`; second review of stage 3, `m1`).
        let into: Vec<usize> = (0..sig.params.len()).filter(|p| sig.reading.made.contains(p) || sig.reading.positions.iter().flatten().any(|l| l.parameter() == *p)).collect();
        if allowed.is_empty() && into.iter().all(|p| borrowed[*p].is_empty()) { return Ok(()); }
        for &p in &into {
            // At a reference parameter whose own lifetime the result does not name, the place
            // lent is not made into the result; what it holds is.
            let own_free = (matches!(sig.params[p], Ty::Borrow { .. }) && !sig.reading.allows(Lifetime::Own(p))) || free.contains(&p);
            let lent = match &args[p].kind { Value::Address(place) if own_free && !place.pointer => Some(self.storage_loan(&place.clone())), _ => None };
            // What a place lent here holds: nothing to check where its type holds no reference
            // (a value of this function's type parameter there was checked where it was made);
            // else what its local holds, or what a parameter it is reached through holds.
            let content: Option<Vec<u32>> = match (&args[p].kind, params.get(p)) {
                (Value::Address(place) | Value::ReadPlace(place), Some(Ty::Borrow { pointee, .. })) if own_free => {
                    if !self.layouts.lends(pointee.ty()) { Some(Vec::new()) }
                    else if place.root < self.parameters { None }
                    else { let place = place.clone(); Some(self.holds.get(&place.root).map(|held| held.loans.clone()).unwrap_or_default().into_iter().chain(self.standing_loans(&place)).collect()) }
                }
                _ => None,
            };
            for root in content.as_ref().unwrap_or(&borrowed[p]) {
                let lifetime = match self.lifetime_of(*root) {
                    Some(Lifetime::Own(q)) if own_free => Lifetime::Inner(q),
                    Some(lifetime) => lifetime,
                    None if lent == Some(*root & !UNIQUE) || self.decode(*root & !UNIQUE).1.first() == Some(&VIEW_ITSELF) && own_free => continue,
                    None => {
                        let what = self.local_name(self.decode(*root & !UNIQUE).0).unwrap_or_else(|| "a value".into());
                        return Err(Diagnostic::new("W0401", at.clone(), format!("borrowed value does not live long enough: `{what}` is given to `{callee}`, which makes of it a value of {shown}, and a value of a type parameter lives as long as its caller's data: it may hold only what the parameters that name it borrow. Give `{callee}` a value borrowed from a parameter, or one that borrows nothing")));
                    }
                };
                if self.own.statics.contains(&lifetime) || lifetime.within(&allowed) { continue; }
                let parameter = self.parameter_names.get(lifetime.parameter()).cloned().unwrap_or_default();
                return Err(Diagnostic::new("W0401", at.clone(), format!("lifetime may not live long enough: `{parameter}` is given to `{callee}`, which makes of it a value of {shown}, and that holds only what the parameters that name it, or its bounds, borrow: name {shown} in `{parameter}`'s type, or tie their lifetimes with a bound (`T: Trait<&'a U>` beside `{parameter}: &'a U`)")));
            }
        }
        Ok(())
    }
    /// Whether a value lent to a call shared may be written through that loan: one of a type
    /// with an invariant position a `&` reaches (it holds a `GhostCell`, an arena, a `&mut`, at
    /// any depth: `Vec<GhostCell<G, T>>`, a `CellRef` holding a `&GhostCell`); of a parameter
    /// of this function's, what its type reaches so (a value of a type parameter by value may
    /// be either; a `&mut` parameter's referent is its caller's place, read by the signature).
    fn written_root(&self, root: u32) -> bool {
        match self.locals[root as usize].ty {
            Ty::Borrow { mutable: true, .. } if root < self.parameters => false,
            t @ Ty::Borrow { .. } if root < self.parameters => self.layouts.reaches_invariant(t, false, false),
            t => self.layouts.reaches_invariant(t, true, root < self.parameters),
        }
    }
    /// Whether this function's own signature lists, among the others of its parameter `place`
    /// (`Reading::invariant`), the parameter a loan of `lifetime` is of: its caller joins what
    /// that one carries into what `place` reaches, or holds it there, so a write of it here is
    /// accounted for. A reference's own loan is so only where the place's set names it.
    fn joined_by_caller(&self, place: usize, lifetime: Lifetime) -> bool {
        if matches!(lifetime, Lifetime::Own(_)) && !self.own.places.get(place).is_some_and(|set| set.contains(&lifetime)) { return false; }
        self.own.invariant.iter().any(|(q, others)| *q == place && others.contains(&lifetime.parameter()))
    }
    /// The `&mut` parameter a local `&mut` reference holds a whole reborrow of, and nothing else.
    fn reborrowed_parameter(&self, local: u32) -> Option<usize> {
        if local < self.parameters || !matches!(self.locals.get(local as usize).map(|l| l.ty), Some(Ty::Borrow { mutable: true, .. })) { return None; }
        let held = self.holds.get(&local)?;
        let mut found = None;
        for loan in &held.loans {
            let (id, path) = self.decode(*loan & !UNIQUE);
            if id >= self.parameters || !path.is_empty() || !matches!(self.locals[id as usize].ty, Ty::Borrow { mutable: true, .. }) || self.locals[id as usize].ty != self.locals[local as usize].ty { return None; }
            if found.is_some_and(|q| q != id) { return None; }
            found = Some(id);
        }
        found.map(|q| q as usize)
    }
    /// The local of this function a `&mut` local reborrows whole, unique and alone
    /// (`let r = &mut all`): what is written through `r` is written into `all`.
    fn reborrowed_local(&self, local: u32) -> Option<u32> {
        if local < self.parameters { return None; }
        let Some(Ty::Borrow { mutable: true, pointee }) = self.locals.get(local as usize).map(|l| l.ty) else { return None };
        let held = self.holds.get(&local)?;
        let mut found = None;
        for loan in &held.loans {
            if *loan & UNIQUE == 0 { return None; }
            let (id, path) = self.decode(*loan & !UNIQUE);
            // A view's own storage (`VIEW_ITSELF`) is the whole of it too.
            if id < self.parameters || !(path.is_empty() || path == [VIEW_ITSELF] || path == [VIEW_ITSELF, 0]) || self.locals[id as usize].ty != pointee.ty() { return None; }
            if found.is_some_and(|q| q != id) { return None; }
            found = Some(id);
        }
        found
    }
    /// The name a local is in scope under, for a refusal: none for one no source named.
    pub(in super::super) fn local_name(&self, id: u32) -> Option<String> {
        if id < self.parameters { return self.parameter_names.get(id as usize).cloned(); }
        self.scope.iter().find(|(name, local)| local.id == id && !name.starts_with('?')).map(|(name, _)| name.clone())
    }
}
