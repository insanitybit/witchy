//! Sum matching, including arm bindings, flow joins and borrowed payloads.
use super::*;

impl Checker<'_> {
    pub(super) fn match_statement(
        &mut self,
        value: &a::Expr,
        arms: &[a::MatchArm],
        watch: &mut Vec<(usize, u32)>,
        index: usize,
        around: &[a::Statement],
        tracked: (&[(String, u32)], bool),
        beyond: &dyn Fn(&Self, &str, u32) -> crate::compiler::lending::Beyond,
    ) -> Result<(Stmt, bool)> {
        let matched_at = value.span.clone();
        let try_site = value.span.clone();
        let guarded = self.guard_match.take().map(|(_, copies)| copies).filter(|_| crate::compiler::early_exit::guarded(&matched_at));
        self.split = None;
        self.parted = None;
        // `let name: Type = value?`: the written type says what `value` is a Result of.
        let wanted = arms.iter().find(|arm| arm.variant == "Ok").and_then(|arm| match (arm.binding.as_deref(), arm.body.first()) {
            (Some(held), Some(a::Statement::Bind { ty: Some(ty), value: a::Expr { kind: a::Expression::Unary("move", inner), .. }, .. }))
                if held.starts_with("?try") && matches!(&inner.kind, a::Expression::Name(name) if name == held) => Some(ty),
            _ => None,
        });
        let value = match (wanted, self.layouts.result_sum(self.result).map(|outer| outer.arms[1])) {
            (Some(annotation), Some(error)) => {
                let held = self.layouts.ty_in(annotation, self.definition, &self.generics)?;
                // A call whose own Result fails with another error keeps it: the `?`
                // below then converts it (`F.from`) or says the two differ.
                let mut visits = 0;
                let own = match self.infer_hint(value, None, 0, &mut visits) { Ok(hint) => hint, Err(_) => None }
                    .and_then(|t| self.layouts.result_sum(t).map(|sum| sum.arms))
                    .filter(|arms| arms[0] == held && arms[1] != error).map(|arms| arms[1])
                    // A generic constructor (`Vec.with_capacity(...)`) is typed only by what is
                    // expected of it; its error, when no type parameter is in it, is
                    // read from its signature (review: `using mut v: Vec<U64> =
                    // Vec.with_capacity(...)?:` did not convert).
                    .or_else(|| {
                        let a::Expression::Call(callee, _) = &value.kind else { return None };
                        let a::Expression::Field(owner, method) = &callee.kind else { return None };
                        let a::Expression::Name(type_name) = &owner.kind else { return None };
                        if self.scope.contains_key(type_name) { return None; }
                        let sig = self.signatures.get(&crate::compiler::methods::name(type_name, method))?;
                        let arms = self.layouts.result_sum(sig.result)?.arms;
                        (!matches!(arms[1], Ty::Param { .. }) && self.layouts.nominal(arms[1]).is_some() && arms[1] != error).then_some(arms[1])
                    });
                let expected = self.layouts.result([held, own.unwrap_or(error)])?;
                self.expect(value, expected)?
            }
            _ if let Some(ty) = self.matched_box(value, arms) => self.expect(value, ty)?,
            _ => {
                // `let name: Type = match call(): Variant(x): move x ...` says what `Variant` holds.
                self.held = if matches!(&value.kind, a::Expression::Call(..)) { arms.iter().find_map(|arm| {
                    let (Some(held), None, Some(a::Statement::Yield { name, value })) = (arm.binding.as_deref(), arm.nested.as_ref(), arm.body.last()) else { return None };
                    let given = match &value.kind { a::Expression::Unary("move", inner) => &inner.kind, kind => kind };
                    if !matches!(given, a::Expression::Name(n) if n == held) || arm.body.len() != 1 { return None; }
                    let choice = self.yields.iter().rfind(|choice| choice.0 == *name)?;
                    Some((arm.variant.clone(), choice.3.map(|local| local.ty).or(choice.2)?))
                }) } else { None };
                // Or an equation from a consumer of the arm's binder.
                // A `?` can put the entire continuation in this arm.
                if self.held.is_none() && matches!(&value.kind, a::Expression::Call(..)) {
                    for arm in arms {
                        let (Some(binder), None) = (arm.binding.as_deref(), arm.nested.as_ref()) else { continue };
                        if let Some(t) = self.later_use(binder, value, arm) { self.held = Some((arm.variant.clone(), t)); break; }
                    }
                }
                let value = self.expr(value);
                self.held = None;
                value?
            }
        };
        // What the matched value borrowed passes to the binders that hold a reference:
        // for a call whose function says what each variant borrows, only that variant's.
        let declared = self.declared_value(&value);
        let split = self.split.take();
        let inner = self.reread_of(&matched_at, value.ty);
        let lent = std::mem::take(&mut self.carried);
        let parts = match (&value.kind, split) {
            (Value::Call(call), Some((at, definition, held))) if at == matched_at && call.definition == definition && same_loans(&held.loans, &lent) => held.variants.map(|each| each.into_iter().map(Held::whole).collect::<Vec<_>>()),
            // A local bound to such a call, matched whole.
            (Value::ReadPlace(place) | Value::Move { place, .. }, _) if place.projections.is_empty() && !place.pointer =>
                self.holds.get(&place.root).filter(|held| same_loans(&held.loans, &lent)).and_then(|held| held.variants.clone()).map(|each| each.into_iter().map(Held::whole).collect()),
            _ => None,
        };
        // A sum with several lifetime parameters whose loans are known position by position:
        // each variant's binder takes the positions its payload's type names (§4.1).
        let parted = self.parted.take();
        let parts = parts.or_else(|| {
            let (at, held) = parted?;
            if at != matched_at || !same_loans(&held.loans, &lent) || held.positions.is_none() { return None; }
            let table = self.layouts.nominal(value.ty).and_then(|name| self.layouts.positional.get(name))?;
            Some(table.parts.iter().map(|part| held.part(part)).collect())
        });
        self.release(&lent);
        // As for an `if`: a reference last used in the matched value is in use in no arm.
        // A binder that is a reference into the matched value lends again for itself, below.
        self.finish(watch, index, around, &arms.iter().map(|arm| arm.body.as_slice()).collect::<Vec<_>>());
        let handed_back = arms.iter().any(|arm| arm.binding.as_deref() == Some(crate::compiler::early_exit::ERROR));
        // Through a reference the sum stays where it is: each binder is a reference to its variant's
        // value, `&mut` when the matched reference is. A `&mut` binder keeps the matched value lent
        // uniquely while it is in use, so the variant cannot be replaced under it.
        let (through, unique) = match value.ty { Ty::Borrow { mutable, pointee } if self.layouts.sum(pointee.ty()).is_some() => (Some(pointee.ty()), mutable), _ => (None, false) };
        let matched = through.unwrap_or(value.ty);
        if unique && (!self.sealed_reach(matched) || self.layouts.invariants(matched).is_some()) {
            return Err(error("a match through `&mut` cannot reach inside a sealed type"));
        }
        let levelled = crate::compiler::nested_patterns::rewrite(arms, &a::Expr { kind: a::Expression::Bool(true), span: matched_at }, through.is_some(), unique, self.locals.len())?;
        let arms = levelled.as_deref().unwrap_or(arms);
        if self.layouts.sum(matched).is_none() && !handed_back {
            // Say what the value is (`v.cell_mut(k)` gives the element itself, not a Result).
            let shown = self.layouts.type_name(value.ty).map(|t| format!(": this value is a `{t}`, which has no variants to match")).unwrap_or_default();
            return Err(error(format!("match requires a value of a sum type{shown}")));
        }
        if self.layouts.sum(matched).is_some_and(|s| s.anonymous && s.names[0]=="#row") {
            return Err(error("close the sum row before matching its tags"));
        }
        let mut payloads = self.layouts.sum(matched).ok_or_else(|| error(if handed_back { "`?` follows a Result value" } else { "match requires a value of a sum type" }))?.arms.clone();
        if through.is_some() {
            if handed_back { return Err(error("`?` follows a Result value, not a reference to one")); }
            if self.modelled() { return Err(error("a function with a contract cannot match through a reference yet")); }
            // Named payloads borrow their storage, even when it holds a
            // reference. Wildcards inspect only the discriminant.
            let names = self.layouts.sum(matched).map(|sum| sum.names.clone()).unwrap_or_default();
            let named = |variant: &str| arms.iter().any(|arm| arm.variant == variant && (arm.binding.as_deref().is_some_and(|binding| binding != "_") || arm.nested.is_some() || !arm.open.is_empty()));
            for (variant, payload) in names.iter().zip(&mut payloads) {
                if *payload == Ty::Unit { continue; }
                *payload = if named(variant) { Ty::Borrow { mutable: unique, pointee: Pointee::from_ty(*payload).ok_or_else(|| error("a match through a reference needs variants that can be stored"))? } } else { Ty::Unit };
            }
        }
        if handed_back && self.layouts.result_sum(matched).is_none() { return Err(error("`?` follows a Result value")); }
        // A refutable `let` or a `?`: the values its statement borrowed with no name are gone
        // where the `let` ends, before the rest of the block that the success arm holds. A
        // binder that may borrow one is refused, as a `let` that keeps such a reference is.
        if let Some(copies) = guarded && through.is_none() {
            let made: Vec<u32> = self.lent_copies.get(copies..).map(<[u32]>::to_vec).unwrap_or_default();
            let success = arms.first().and_then(|arm| self.layouts.sum(matched).and_then(|sum| sum.names.iter().position(|n| *n == arm.variant)));
            let lends = success.map_or(true, |k| self.layouts.lends(payloads[k]));
            if lends && lent.iter().any(|root| made.contains(&self.decode(*root).0)) {
                return Err(error("a value with no name is still borrowed where its statement ends: bind it with `let` first, so that it lives as long as what borrows it"));
            }
        }
        let mut converting: Option<String> = None;
        if handed_back {
            // The error leaves as it is, so it must already be the function's own error type.
            let Some(outer) = self.layouts.result_sum(self.result) else { return Err(error("`?` hands the error back: the function must return a Result")); };
            if outer.arms[1] != payloads[1] && self.layouts.widening(payloads[1], outer.arms[1]).is_none() {
                // An `impl From<E> for F` says how the function's error is made of this one,
                // and `?` calls it (docs/decisions.md).
                let Some(conversion) = self.conversion(payloads[1], outer.arms[1])? else {
                    let name = |t: Ty| self.layouts.type_name(t).unwrap_or_else(|_| "?".into());
                    return Err(error(format!("`?` hands the error back as it is: the function must return the same error type, and this fails with a `{}` where the function's errors are `{}`; handle this one where it happens (`match`, or `let Ok(x) = ... else Err(e):`), or say how one is made of the other for `?` to call: `impl From<{}> for {}`", name(payloads[1]), name(outer.arms[1]), name(payloads[1]), name(outer.arms[1]))));
                };
                converting = Some(conversion);
            }
            // A value that owns nothing may be left unused; an owner needs a name so it can be closed.
            if payloads[0] != Ty::Unit && matches!(arms[0].binding.as_deref(), None | Some("_")) && !self.layouts.properties(payloads[0]).copy && !self.droppable(payloads[0]) { return Err(error("`?` on a Result that holds an owner needs a `let` to hold it")); }
        }
        // The tags of an anonymous sum are written with their dot.
        let anonymous = self.layouts.sum(matched).expect("a sum").anonymous;
        let names = self.layouts.sum(matched).expect("a sum").names.iter().map(|name| if anonymous { format!(".{name}") } else { name.clone() }).collect::<Vec<_>>();
        let mut selected = vec![None; names.len()];
        // `_:` is the arm of every variant that has none of its own.
        let rest = arms.iter().position(|arm| arm.variant == "_" || arm.variant == crate::compiler::nested_patterns::REST);
        if let Some(at) = rest {
            if at + 1 != arms.len() { return Err(error("the `_` arm comes last: it takes the variants no other arm names")); }
            if arms[at].binding.is_some() { return Err(error("the `_` arm holds no value: write `_:`")); }
            if handed_back || self.modelled() { return Err(error("a function with a contract gives every variant its own arm")); }
        }
        for arm in &arms[..rest.unwrap_or(arms.len())] {
            // An anonymous union's tags are written with their dot (`.Line:`): say so when
            // the arm is one of them without it.
            let dotted = format!(".{}", arm.variant);
            let hint = if names.iter().any(|name| *name == dotted) { format!("; this type's tags are written with a dot: `{dotted}:`") } else { String::new() };
            let tag = names.iter().position(|name| *name == arm.variant).ok_or_else(|| error(format!(
                "match arm names a variant the type does not have: `{}` is none of {}{hint}", arm.variant.split('@').next().unwrap_or(&arm.variant),
                names.iter().map(|n| format!("`{}`", n.split('@').next().unwrap_or(n))).collect::<Vec<_>>().join(", "))))?;
            if selected[tag].replace(arm).is_some() { return Err(error(format!("duplicate match arm: `{}` has two arms; one arm takes each variant", arm.variant.split('@').next().unwrap_or(&arm.variant)))); }
        }
        // `?` with an error the function's own is made of: the failure arm returns
        // `Err(F.from(error))`, checked as if written so.
        let converted = converting.as_ref().map(|conversion| {
            // Only the `return` changes: what runs before it (a `using` block's discards)
            // stays.
            let mut arm = selected[1].expect("the Err arm of a `?`").clone();
            if let Some(a::Statement::Return(Some(value), _)) = arm.body.last_mut() {
                let at = value.span.clone();
                let expr = |kind| a::Expr { kind, span: at.clone() };
                let error = expr(a::Expression::Unary("move", Box::new(expr(a::Expression::Name(crate::compiler::early_exit::ERROR.into())))));
                // Called by the conversion's own key, which no local can be named
                // (review: a local named `AppError` took a written `AppError.from`).
                let from = expr(a::Expression::Call(Box::new(expr(a::Expression::Name(conversion.clone()))), vec![error]));
                *value = expr(a::Expression::Call(Box::new(expr(a::Expression::Name("Err".into()))), vec![from]));
            }
            arm
        });
        if let Some(arm) = &converted { selected[1] = Some(arm); }
        let mut covered = vec![false; names.len()];
        if let Some(at) = rest {
            if selected.iter().all(Option::is_some) && arms[at].variant == "_" { return Err(error("the `_` arm is never taken: every variant has an arm of its own")); }
            for tag in 0..names.len() {
                if selected[tag].is_some() { continue; }
                if !self.unnamed(payloads[tag]) && !self.droppable(payloads[tag]) {
                    return Err(error(format!("the `_` arm would lose the owner that `{}` holds: give `{}` an arm of its own", names[tag], names[tag])));
                }
                selected[tag] = Some(&arms[at]);
                covered[tag] = true;
            }
        }
        // Every variant has its own arm: a new variant makes each match that must change an error.
        let missing = names.iter().zip(&selected).filter(|(_, arm)| arm.is_none()).map(|(name, _)| name.as_str()).collect::<Vec<_>>();
        if !missing.is_empty() {
            // The message lives as long as the compiler run that reports it.
            // The arms to write, each with a binder when its variant carries a value.
            let written = names.iter().zip(&selected).zip(payloads.iter()).filter(|((_, arm), _)| arm.is_none())
                .map(|((name, _), payload)| if *payload == Ty::Unit { format!("`{name}:`") } else { format!("`{name}(value):`") }).collect::<Vec<_>>();
            return Err(error(format!("match must have an arm for every variant; missing: {}; add {}", missing.join(", "), written.join(" and "))));
        }
        let starting = self.flow.clone();
        let (mut lowered, mut flows, mut all_return) = (Vec::<Arm>::new(), Vec::<(Flow, bool)>::new(), true);
        // Conditional cleanup: per arm, the checked disposal of each `using` owner it still holds.
        let mut cleanups: Vec<Vec<(u32, Vec<Stmt>)>> = Vec::new();
        // Each arm starts from the loans in force before it; what each kept or released
        // is combined after all of them.
        let loans = self.loans.clone();
        let mut changes = Vec::new();
        let holds = self.holds.clone();
        let mut falling: Option<BTreeMap<u32, Held>> = None;
        let mut going: Vec<BTreeMap<u32, Held>> = Vec::new();
        let joins_before = self.joins;
        let killed_before = self.killed.len();
        let jumped_mark = (self.jump_released.len(), self.jump_given.len());
        for (tag, arm) in selected.into_iter().enumerate() {
            self.flow = starting.clone();
            self.loans = loans.clone();
            self.holds = holds.clone();
            // A name last used in this match that this arm never reads holds nothing in
            // it: in a `?`'s failure arm, a span into a `using` value, read only on the
            // success path, no longer keeps that value lent for its discard.
            let body = &arm.expect("checked above").body;
            let unmentioned = |this: &Self, local: u32| {
                let mut names = this.scope.iter().filter(|(_, held)| held.id == local).map(|(name, _)| name);
                names.next().is_some_and(|name| !crate::compiler::lending::held(body, name, this.disposal_reads(local))) && names.next().is_none() && !this.beyond.get(&local).is_some_and(|beyond| beyond.any())
            };
            let mut unread: Vec<u32> = watch.iter().filter(|(at, local)| *at == index && unmentioned(self, *local)).map(|(_, local)| *local).collect();
            // An arm that leaves the function on every path runs nothing after this
            // match: what any holder lends, from this block or one around it, is used
            // there only if the arm itself names the holder.
            let leaves = leaves_function(body);
            // An arm that goes on ends such a name only for its own body: the name's last use is
            // this match, and it is released once where the match ends, whichever arm ran. Its
            // holder is put back after the arm, so the arms' loan changes, added together, do
            // not release it here and again there (generated differential testing, 2026-12-11).
            let restore: Vec<(u32, Held)> = if leaves { Vec::new() } else { unread.iter().filter_map(|local| self.holds.get(local).map(|held| (*local, held.clone()))).collect() };
            if leaves { unread.extend(self.unread_holders(body)); }
            for local in unread { self.drop_holder(local); }
            if leaves { self.adopt_read_holders(body); }
            let mut back = if leaves { Vec::new() } else { self.lend_to_branch(watch, index, body) };
            if !leaves { back.extend(self.lend_to_leaving(body)); }
            let assigned = if leaves { Vec::new() } else { self.lend_assigned(tracked, body, beyond) };
            let own = parts.as_ref().map_or_else(|| Held::whole(lent.clone()), |parts| parts[tag].clone());
            let outer_try = self.try_exit.clone();
            if arm.expect("checked above").binding.as_deref() == Some(crate::compiler::early_exit::ERROR) { self.try_exit = Some(try_site.clone()); }
            let checked = self.match_arm(arm.expect("checked above"), payloads[tag], own, inner.as_ref().filter(|_| through.is_none()), declared.as_ref().and_then(|t| self.declared_payload(t, tag)), covered[tag]);
            self.try_exit = outer_try;
            let (arm, arm_returns) = checked?;
            self.restore_jumped(jumped_mark, arm_returns);
            // (With what was last read in this match ended, as it is where the arm ends.)
            cleanups.push(if arm_returns { Vec::new() } else { self.cleanup_candidates(&starting, None) });
            self.give_back(back);
            self.give_back_assigned(assigned);
            for (local, held) in restore {
                if self.holds.contains_key(&local) { continue; }
                self.lend_again(&held.loans);
                self.holds.insert(local, held);
            }
            let change = self.loan_change(&loans);
            // An arm that leaves the function shapes nothing after the match: its loans
            // and holders are not carried on (they may have been ended early, above).
            // (`leaves`, not `arm_returns`: a `break` or `continue` goes on after the loop.)
            if !leaves { changes.push(change); falling = Some(self.holds.clone()); if self.joins != joins_before { going.push(self.holds.clone()); } }
            lowered.push(arm);
            flows.push((self.flow.clone(), arm_returns));
            all_return &= arm_returns;
        }
        self.loans = loans;
        self.holds = falling.unwrap_or_else(|| holds.clone());
        for change in &changes { self.apply_loan_change(change); }
        // `going` was kept only from an arm after a join: one kept means a later arm joined, and
        // the earlier arms' holds are the base's for the loans they did not join.
        if self.joins != joins_before { self.join_branch_holds(&holds, &going.iter().collect::<Vec<_>>()); }
        // Loans an arm ended through a reference it assigned: a holder keeps each where any arm
        // that goes on still holds it; an arm before the first join holds what it began with.
        if self.killed.len() > killed_before && !changes.is_empty() {
            let mut branches: Vec<&BTreeMap<u32, Held>> = going.iter().collect();
            if going.len() < changes.len() { branches.push(&holds); }
            self.rejoin_killed(killed_before, &branches);
        }
        // An owner some continuing arm handed on is disposed of at the end of each arm that
        // still holds it, so every path reaches the join without it.
        for index in 0..flows.len() {
            if flows[index].1 { continue; }
            for (slot, disposal) in std::mem::take(&mut cleanups[index]) {
                let handed_on = flows.iter().any(|(flow, returned)| !*returned && flow.held(slot) == Some(false));
                if handed_on && flows[index].0.held(slot) == Some(true) {
                    lowered[index].body.extend(disposal);
                    flows[index].0.consume(slot)?;
                }
            }
        }
        let joined = flows.iter().map(|(flow, returned)| (flow, *returned)).collect::<Vec<_>>();
        self.flow = Flow::join(&starting, &joined);
        Ok((Stmt::Match { value, arms: lowered }, all_return))
    }
}
