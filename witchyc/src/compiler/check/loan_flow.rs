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
    /// The lifetime of this function's a loan on a parameter stands for: what the argument
    /// itself is (`Own`), or what the value given borrows (`Inner`): a reference read out of
    /// the referent (`THROUGH`), or any loan of a parameter given whole. None for a loan on
    /// anything else.
    pub(super) fn lifetime_of(&self, root: u32) -> Option<Lifetime> {
        let (id, path) = self.decode(root);
        if id >= self.parameters { return None; }
        let p = id as usize;
        let by_value = !matches!(self.locals[p].ty, Ty::Borrow { .. });
        Some(if by_value || (path == [THROUGH] && root & UNIQUE == 0) { Lifetime::Inner(p) } else { Lifetime::Own(p) })
    }
    /// A `return`: what is returned is held to this function's lifetimes (`Checker::own`).
    /// Each loan it carries on a parameter must be a lifetime the position it is returned at
    /// may carry. A value built here (`return Ok(r)`) is at its variant's position; a call
    /// whose result is split by variant, of this function's own result type, forwarded
    /// (`return choose(x, y, flag)`), is judged part by part; any other value may be at any
    /// position that can hold a reference, and is held to all of them.
    pub(super) fn returned_sources(&self, value: &Expr) -> Result<()> {
        let _loan_time = crate::compiler::loan_time::span();
        let positions = &self.own.positions;
        if positions.is_empty() || !self.layouts.lends(self.result) { return Ok(()); }
        if self.own.by_variant && let (Value::Call(call), Some((at, definition, Held { variants: Some(parts), .. }))) = (&value.kind, &self.split)
            && *at == self.returned_at && call.definition == *definition && call.result == self.result && parts.len() == positions.len() {
            for (tag, part) in parts.iter().enumerate() {
                if let Some(lifetime) = part.iter().filter_map(|root| self.lifetime_of(*root)).find(|lifetime| !self.own.statics.contains(lifetime) && !positions[tag].contains(lifetime)) {
                    return Err(error(self.outlived(lifetime, tag, false)));
                }
            }
            return Ok(());
        }
        let held_to: Vec<usize> = if !self.own.by_variant { vec![0] } else {
            match &value.kind {
                Value::Sum { arm, .. } => vec![*arm as usize],
                _ => {
                    let arms = self.layouts.sum(self.result).map(|sum| sum.arms.clone()).unwrap_or_default();
                    (0..positions.len()).filter(|tag| arms.get(*tag).is_none_or(|arm| self.layouts.lends(*arm))).collect()
                }
            }
        };
        let lifetimes = self.carried.iter().filter_map(|root| self.lifetime_of(*root)).collect::<Vec<_>>();
        for lifetime in lifetimes {
            if self.own.statics.contains(&lifetime) { continue; }
            if let Some(tag) = held_to.iter().copied().find(|tag| !positions[*tag].contains(&lifetime)) {
                let any = held_to.len() > 1 && !matches!(value.kind, Value::Sum { .. }) && positions.iter().any(|position| position.contains(&lifetime));
                return Err(error(self.outlived(lifetime, tag, any)));
            }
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
        if any {
            return format!("lifetime may not live long enough: this returns a value that borrows from `{name}` and is not built here, so it could be any variant, and not every variant names `{name}`'s lifetime: write the variant at the `return` (`return Ok(...)`), or give each variant that lifetime");
        }
        let inside_allowed = matches!(lifetime, Lifetime::Own(_)) && self.own.positions.get(tag).is_some_and(|position| position.contains(&Lifetime::Inner(p)));
        if inside_allowed {
            let inner = self.own.inner_names.get(p).and_then(|names| names.first().cloned()).map_or(String::new(), |n| format!(" (`{n}`)"));
            return format!("lifetime may not live long enough: this returns a value that may point into what `{name}` refers to, {promise}, which is only what that value borrows{inner}: return what is read out of it (a field that is a reference or holds one), or name `{name}`'s own lifetime in the result (`{name}: &'a T` and `'a` there), and a caller keeps it lent while the result is in use");
        }
        let own = match lifetime {
            Lifetime::Own(_) => self.own.own_names.get(p).cloned().flatten(),
            Lifetime::Inner(_) => self.own.inner_names.get(p).and_then(|names| names.first().cloned()),
        };
        let wanted = promised.as_ref().and_then(|_| self.own.spoken.get(tag).and_then(|words| words.first().cloned()));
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
        if self.decode(root).1 == [VIEW_ITSELF] { return false; }
        // What a reference parameter points through is the caller's.
        if self.decode(root).1 == [THROUGH] { return self.decode(root).0 < self.parameters; }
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
        if id >= self.parameters {
            // A local that holds a reference is not where the reference points: what it
            // borrows is carried beside it and is judged on its own.
            return self.layouts.lends(ty);
        }
        if root & UNIQUE != 0 { self.layouts.lends_unique(ty) }
        else { self.layouts.lends(ty) && !matches!(ty, Ty::Borrow { mutable: true, .. }) }
    }
    /// The type of the part a loan path reaches in a value of type `ty`: field ordinals, and
    /// array elements at a literal index (`INDEX | k`). `None` when the path says no more than
    /// that (a marker, a reference on the way, a step this cannot follow).
    fn part_type(&self, mut ty: Ty, path: &[u32]) -> Option<Ty> {
        let _loan_time = crate::compiler::loan_time::span();
        const INDEX: u32 = 1 << 31;
        for step in path {
            if *step == THROUGH || *step == VIEW_ITSELF { return None; }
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
    pub(super) fn unlend(&mut self, (loans, unsettled): (BTreeMap<u32, (usize, usize)>, usize)) {
        let _loan_time = crate::compiler::loan_time::span();
        self.loans = loans;
        self.carried.truncate(unsettled);
    }
    /// After a call: a result that holds a reference keeps every loan its arguments took;
    /// any other result ends them.
    pub(super) fn keep(&mut self, saved: BTreeMap<u32, (usize, usize)>, mark: usize, result: Ty) {
        let _loan_time = crate::compiler::loan_time::span();
        if !self.layouts.lends(result) { self.loans = saved; self.carried.truncate(mark); return; }
        self.carried.truncate(mark);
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
            if crate::compiler::lending::held(body, &name, disposed) && !self.adopt.iter().any(|(_, adopted)| *adopted == local) { self.adopt.push((name, local)); }
        }
    }
    /// What a refusal of a use of `root` adds where a holder that its scope's end discards,
    /// reading what it borrows, keeps `root` lent: which, and what to write.
    pub(super) fn lent_to_disposal(&self, root: u32) -> String {
        let _loan_time = crate::compiler::loan_time::span();
        let holder = self.holds.iter().find(|(local, held)| self.disposal_reads(**local) && held.loans.iter().any(|loan| self.overlaps(*loan & !UNIQUE, root)));
        let Some(name) = holder.and_then(|(local, _)| self.scope.iter().find(|(name, held)| held.id == *local && !name.contains(['?', '#']) && !name.starts_with("_unnamed"))).map(|(name, _)| name) else { return String::new() };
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
    /// The last statement of `body` at or after `from` that uses the local `name` is: a
    /// written use, or the disposal its scope's end makes where that reads what it borrows.
    pub(super) fn last_use(&self, body: &[a::Statement], from: usize, name: &str, local: u32) -> Option<usize> {
        let _loan_time = crate::compiler::loan_time::span();
        crate::compiler::lending::last_held(body, from, name, self.disposal_reads(local))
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
                Some((bound, held)) if bound == local && same_loans(&held.loans, &rest) => Held { loans: rest, variants: held.variants },
                _ => Held::whole(rest),
            };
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
        }) || (*at > index && self.moved_away(*local, body, index))).map(|(_, local)| *local).collect();
        watch.retain(|(_, local)| !finished.contains(local));
        for local in finished { self.drop_holder(local); }
    }
}
