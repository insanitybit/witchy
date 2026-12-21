mod assignments;
mod matches;

use super::diagnostics::shadowed;
use crate::compiler::lending::{BEYOND, Beyond};
use super::loan_flow::{grown_between, merge_grown};
use super::*;

/// The value checked for a compound write. The source span also identifies
/// the proof-bearing conversion when exporting a loan comparison.
pub(super) fn combined_value(target: &a::Expr, operation: &str, value: &a::Expr) -> a::Expr {
    let binary = match operation { "+=" => "+", "-=" => "-", "*=" => "*", _ => unreachable!() };
    let span = target.span.start..value.span.end;
    a::Expr { kind: a::Expression::Binary(binary, Box::new(target.clone()), Box::new(value.clone())), span }
}

/// The most passes a loop's body is checked in before its loans must be stable (OWNERSHIP-DESIGN §4).
const LOOP_PASSES: u32 = 8;

/// How a scope's end disposes of a value: nothing to do, its `Discard`, its fields in turn,
/// or not at all (the rules for owners then say what the program owes).
#[derive(Clone, Copy, PartialEq, Eq)]
enum DropWay { Nothing, Discard, Fields, Variants, Cannot }

/// A refusal of an owner with no name left behind by a `return`, `break` or `continue`: at
/// that statement, where it is written.
fn leaving_here(e: Diagnostic, at: Option<&std::ops::Range<usize>>) -> Diagnostic {
    match at {
        Some(at) if e.message.starts_with("a value with no name owns something, and control leaves here") => Diagnostic::new(e.code, at.clone(), e.message),
        _ => e,
    }
}
/// Whether an expression's own words lend a value with no name: `&make()`, or a method
/// called on what a call gave (`make().len()`).
fn lends_unnamed(value: &a::Expr) -> bool {
    value.any(&|e| match &e.kind {
        a::Expression::Unary("&", inner) => matches!(inner.kind, a::Expression::Call(..)),
        a::Expression::Call(callee, _) => matches!(&callee.kind, a::Expression::Field(receiver, _) if matches!(receiver.kind, a::Expression::Call(..))),
        _ => false,
    })
}
/// Whether control may leave these statements for outside them: a `return`, or a `break` or
/// `continue` of a loop that holds them.
fn leaves(body: &[a::Statement], looped: bool) -> bool {
    body.iter().any(|statement| match statement {
        a::Statement::Return(_, _) => true,
        a::Statement::Break(_) | a::Statement::Continue(_) => !looped,
        a::Statement::If { yes, no, .. } => leaves(yes, looped) || leaves(no, looped),
        a::Statement::While { body, .. } | a::Statement::For { body, .. } => leaves(body, true),
        a::Statement::Match { arms, .. } => arms.iter().any(|arm| leaves(&arm.body, looped)),
        a::Statement::Guard { failure, .. } => leaves(&failure.body, looped),
        a::Statement::Using { body, .. } | a::Statement::Block(body) => leaves(body, looped),
        // `let x = match ...:` whose arm breaks (review round 5, `hc1`).
        a::Statement::Choose { inner, .. } => leaves(std::slice::from_ref(&**inner), looped),
        _ => false,
    })
}
/// Whether `body` leaves the innermost loop around it on every path and never goes round again:
/// each path ends in a `break`, a `return` or a trap, and no `continue` in it is that loop's.
fn leaves_loop(body: &[a::Statement]) -> bool {
    fn ends(body: &[a::Statement]) -> bool {
        match body.last() {
            Some(a::Statement::Return(..) | a::Statement::Break(_) | a::Statement::Unreachable(_)) => true,
            Some(a::Statement::If { yes, no, .. }) => ends(yes) && ends(no),
            Some(a::Statement::Match { arms, .. }) => !arms.is_empty() && arms.iter().all(|arm| ends(&arm.body)),
            Some(a::Statement::Block(inner)) => ends(inner),
            _ => false,
        }
    }
    fn again(body: &[a::Statement]) -> bool {
        body.iter().any(|s| match s {
            a::Statement::Continue(_) => true,
            a::Statement::If { yes, no, .. } => again(yes) || again(no),
            a::Statement::Match { arms, .. } => arms.iter().any(|arm| again(&arm.body)),
            a::Statement::Guard { failure, .. } => again(&failure.body),
            a::Statement::Using { body, .. } | a::Statement::Block(body) => again(body),
            a::Statement::Choose { inner, .. } => again(std::slice::from_ref(&**inner)),
            _ => false,
        })
    }
    ends(body) && !again(body)
}
impl Checker<'_> {
    /// For a branch that leaves the loop around it: what is read last in that loop, and the
    /// loop's own names, lend to their last use in the branch, as in a branch that leaves the
    /// function. They are given back after it (`give_back`), for the paths that go on.
    pub(super) fn lend_to_leaving(&mut self, branch: &[a::Statement]) -> Vec<(u32, Held)> {
        let (Some((_, _, outer)), Some(edges)) = (self.loops.last(), self.edges.last()) else { return Vec::new() };
        if !leaves_loop(branch) { return Vec::new(); }
        let mut ending: Vec<(u32, String)> = Vec::new();
        for (name, local) in &self.scope {
            if edges.over.contains(&local.id) || !outer.contains(&local.id) && !self.disposal_reads(local.id) { ending.push((local.id, name.clone())); }
        }
        let mut back = Vec::new();
        for (at, (local, name)) in ending.iter().enumerate() {
            if ending.iter().enumerate().any(|(k, (other, _))| k != at && other == local) || self.adopt.iter().any(|(_, adopted, _)| adopted == local) { continue; }
            let Some(held) = self.holds.get(local).cloned() else { continue };
            back.push((*local, held));
            if crate::compiler::lending::held(branch, name, false) { self.adopt.push((name.clone(), *local, Default::default())); } else { self.drop_holder(*local); }
        }
        back
    }
    /// Records the disposal call of each `using` name in an expanded block.
    pub(super) fn note_disposers(&mut self, body: &[a::Statement]) {
        for statement in body {
            match statement {
                a::Statement::Dispose { name, call } => { self.disposers.entry(name.clone()).or_insert_with(|| Self::disposed_now(call)); }
                a::Statement::If { yes, no, .. } => { self.note_disposers(yes); self.note_disposers(no); }
                a::Statement::While { body, .. } | a::Statement::For { body, .. } | a::Statement::Using { body, .. } | a::Statement::Block(body) => self.note_disposers(body),
                a::Statement::Match { arms, .. } => for arm in arms { self.note_disposers(&arm.body); },
                _ => {}
            }
        }
    }
    /// The method a disposal is written with.
    fn method(call: &a::Expr) -> Option<&str> {
        let a::Expression::Call(callee, _) = &call.kind else { return None };
        let a::Expression::Field(_, method) = &callee.kind else { return None };
        Some(method)
    }
    /// The method a scope-end disposal is written with, if `call` is one.
    fn scope_end(call: &a::Expr) -> Option<&str> {
        Self::method(call).filter(|m| [crate::compiler::using::DROP, crate::compiler::using::DROP_LATE].contains(m))
    }
    /// A disposal asked for once a value is worked out, as one made where it stands.
    fn disposed_now(call: &a::Expr) -> a::Expr {
        use crate::compiler::using::{DISCARD_LATE, DROP, DROP_LATE};
        let mut now = call.clone();
        if let a::Expression::Call(callee, _) = &mut now.kind && let a::Expression::Field(_, method) = &mut callee.kind {
            match method.as_str() { DROP_LATE => *method = DROP.into(), DISCARD_LATE => *method = "discard".into(), _ => {} }
        }
        now
    }
    /// `name.discard()` for a scope-end disposal of `name`.
    fn discard_call(call: &a::Expr) -> a::Expr {
        let mut real = call.clone();
        if let a::Expression::Call(callee, _) = &mut real.kind && let a::Expression::Field(_, method) = &mut callee.kind { *method = "discard".into(); }
        real
    }
    /// Whether the end of `name`'s scope disposes of it here: an owner with a `Discard`,
    /// still held on every path to this point.
    /// A scope's end can dispose of a value of this type.
    /// Why a `for` does not walk a value of type `ty` (none: not known here), as `start` writes
    /// it: the trait to implement, by what the type has.
    pub(super) fn not_walked(&mut self, start: &a::Expr, ty: Option<Ty>, iterator: bool) -> Diagnostic {
        let Some(ty) = ty else { return error("the type of what this `for` walks is not known here: bind it with `let` and its type first") };
        let shown = match ty { Ty::Param { owner, index } if owner == self.definition => self.generics.get(index as usize).cloned().unwrap_or_default(),
            _ => self.layouts.type_name(ty).ok().or_else(|| self.layouts.nominal(ty).map(|n| format!("{n}<...>"))).unwrap_or_else(|| "this type".to_string()) };
        let has = |method: &str| self.layouts.nominal(ty).is_some_and(|owner| self.method_named(owner, method).is_some());
        let unique = matches!(start.kind, a::Expression::Unary("&mut", _));
        let (written, wanted, method) = if unique { ("for item in &mut c", "WalkMut", "at_mut") } else { ("for item in &c", "Walk", "at") };
        if iterator { return error(format!("`{shown}` is an `Iterator`, which a `for` takes and steps: write `for item in sequence`; `{written}` walks a container that implements `{wanted}`")); }
        if has(method) { return error(format!("`{shown}` has `{method}` and does not implement `{wanted}`: `{written}` walks a type by that trait; write `impl {wanted} for {shown}:` with `type Item` and this `{method}`")); }
        if !unique && has("next") { return error(format!("`{shown}` has `next` and does not implement `Iterator`: `for item in sequence` steps a type by that trait, whose `next(self: &mut Self) -> Option<Self.Item>` takes no cursor; write `impl Iterator for {shown}:` with `type Item` and that `next`")); }
        error(format!("`{shown}` is not walked by `for`: `{written}` walks an array, a slice or a type that implements `{wanted}`, and `for item in sequence` steps a type that implements `Iterator`"))
    }
    pub(super) fn droppable(&mut self, ty: Ty) -> bool { matches!(self.drop_way(ty, 0), DropWay::Discard | DropWay::Fields | DropWay::Variants) }
    fn to_drop(&mut self, name: &str) -> bool {
        let Some(local) = self.scope.get(name).copied() else { return false };
        if self.flow.held(local.id) != Some(true) { return false; }
        matches!(self.drop_way(local.ty, 0), DropWay::Discard | DropWay::Fields | DropWay::Variants)
    }
    /// A `!Move` value's disposal, in place (OWNERSHIP-DESIGN §8, case 3): its `discard`, which
    /// takes it `&mut`, runs where it is, then that of each `!Move` field (dependents first, the
    /// last first), all before anything is moved; then the value is taken apart and each field
    /// that needs it disposed of, as a record that names no `discard` is.
    fn dispose_in_place(&mut self, out: &mut Vec<Stmt>, name: &str, at: &std::ops::Range<usize>) -> Result<()> {
        let local = self.scope[name];
        let named = |n: &str| a::Expr { kind: a::Expression::Name(n.to_string()), span: at.clone() };
        if !self.in_place {
            let mut hooks = Vec::new();
            self.hooks(named(name), local.ty, &mut hooks, at, 0);
            if !hooks.is_empty() {
                // Lent `&mut` for its own end, whether or not it was bound `let mut`.
                let mutable = (self.locals[local.id as usize].mutable, local.mutable);
                self.locals[local.id as usize].mutable = true;
                self.scope.get_mut(name).expect("in scope").mutable = true;
                self.dropping = true;
                let checked = self.block(&hooks);
                self.dropping = false;
                self.locals[local.id as usize].mutable = mutable.0;
                self.scope.get_mut(name).expect("in scope").mutable = mutable.1;
                out.extend(checked?.0);
            }
        }
        let record = self.layouts.record_name(local.ty).unwrap_or_default().to_string();
        let fields: Vec<(String, Ty)> = self.layouts.get(local.ty).map(|r| r.fields.iter().map(|f| (f.name.clone(), f.ty)).collect()).unwrap_or_default();
        let names: Vec<String> = (0..fields.len()).map(|k| format!("?field{}.{k}", local.id)).collect();
        let whole = a::Expr { kind: a::Expression::Unary("move", Box::new(named(name))), span: at.clone() };
        let mut apart = vec![a::Statement::Open { record, names: names.clone(), value: whole }];
        for field in self.layouts.disposal_order(local.ty).into_iter().map(|k| &names[k]) {
            let callee = a::Expr { kind: a::Expression::Field(Box::new(named(field)), crate::compiler::using::DROP.into()), span: at.clone() };
            apart.push(a::Statement::Dispose { name: field.clone(), call: a::Expr { kind: a::Expression::Call(Box::new(callee), Vec::new()), span: at.clone() } });
        }
        let was = self.in_place;
        self.in_place = true;
        let checked = self.block(&apart);
        self.in_place = was;
        out.extend(checked?.0);
        Ok(())
    }
    /// A `Box` of a `!Move` value, at its scope's end: the value's `discard` and its fields' run
    /// where it is, in the box; then it is taken out, its fields disposed of, and the box freed.
    fn dispose_box_in_place(&mut self, out: &mut Vec<Stmt>, name: &str, at: &std::ops::Range<usize>) -> Result<()> {
        let local = self.scope[name];
        let Ty::OwnedBox(id) = local.ty else { return Ok(()) };
        let element = self.layouts.element_layouts()[id as usize].element;
        let named = |n: &str| a::Expr { kind: a::Expression::Name(n.to_string()), span: at.clone() };
        let memory = |method: &str, args: Vec<a::Expr>| a::Expr { kind: a::Expression::Call(Box::new(a::Expr { kind: a::Expression::Field(Box::new(named("memory")), method.into()), span: at.clone() }), args), span: at.clone() };
        let lent = format!("?boxed{}", local.id);
        let inner = format!("?unboxed{}", local.id);
        let mut hooks = Vec::new();
        let place = a::Expr { kind: a::Expression::Unary("*", Box::new(named(&lent))), span: at.clone() };
        self.hooks(place, element, &mut hooks, at, 0);
        let mut steps = Vec::new();
        if !hooks.is_empty() {
            steps.push(a::Statement::Bind { mutable: false, name: lent.clone(), ty: None, value: memory("box_mut", vec![a::Expr { kind: a::Expression::Unary("&mut", Box::new(named(name))), span: at.clone() }]), proof: None });
            steps.extend(hooks);
        }
        steps.push(a::Statement::Bind { mutable: false, name: inner.clone(), ty: None, value: memory("unbox", vec![named(name)]), proof: None });
        let callee = a::Expr { kind: a::Expression::Field(Box::new(named(&inner)), crate::compiler::using::DROP.into()), span: at.clone() };
        steps.push(a::Statement::Dispose { name: inner.clone(), call: a::Expr { kind: a::Expression::Call(Box::new(callee), Vec::new()), span: at.clone() } });
        let mutable = (self.locals[local.id as usize].mutable, local.mutable);
        self.locals[local.id as usize].mutable = true;
        self.scope.get_mut(name).expect("in scope").mutable = true;
        let was = (self.in_place, self.dropping);
        self.dropping = true;
        self.in_place = true;
        let checked = self.block(&[a::Statement::Block(steps)]);
        (self.in_place, self.dropping) = was;
        if let Some(local) = self.scope.get_mut(name) { local.mutable = mutable.1; }
        self.locals[local.id as usize].mutable = mutable.0;
        out.extend(checked?.0);
        Ok(())
    }
    /// The `discard` calls of a `!Move` value at `place` and of its `!Move` fields, outermost
    /// first.
    fn hooks(&mut self, place: a::Expr, ty: Ty, out: &mut Vec<a::Statement>, at: &std::ops::Range<usize>, depth: u32) {
        if depth > 8 { return; }
        if self.layouts.discards_itself(ty) && let Some(owner) = self.layouts.nominal(ty).map(str::to_string) {
            let lent = a::Expr { kind: a::Expression::Unary("&mut", Box::new(place.clone())), span: at.clone() };
            let callee = a::Expr { kind: a::Expression::Field(Box::new(a::Expr { kind: a::Expression::Name(owner), span: at.clone() }), "discard".into()), span: at.clone() };
            out.push(a::Statement::Expr(a::Expr { kind: a::Expression::Call(Box::new(callee), vec![lent]), span: at.clone() }));
        }
        let fields: Vec<(String, Ty)> = self.layouts.get(ty).map(|r| r.fields.iter().map(|f| (f.name.clone(), f.ty)).collect()).unwrap_or_default();
        for k in self.layouts.disposal_order(ty) {
            let (field, field_ty) = fields[k].clone();
            if !self.layouts.immovable_type(field_ty) { continue; }
            let inner = a::Expr { kind: a::Expression::Field(Box::new(place.clone()), field), span: at.clone() };
            self.hooks(inner, field_ty, out, at, depth + 1);
        }
    }
    /// How a scope's end disposes of a value of this type. A record that does not say how
    /// it is discarded, and that this file may take apart, is disposed of field by field,
    /// as a destructor is made for a struct.
    fn drop_way(&mut self, ty: Ty, depth: u32) -> DropWay {
        if matches!(ty, Ty::Borrow { .. }) { return DropWay::Cannot; }
        let p = self.layouts.properties(ty);
        if p.copy || p.implicit_discard { return DropWay::Nothing; }
        // A tuple or an anonymous record that holds a capability is no type argument of its
        // generic `Discard`: it is taken apart, below (review round 5, `caps/g2`).
        let held_authority = self.layouts.is_anonymous(ty) && self.layouts.authority_in(ty, 0);
        if !held_authority && self.satisfies(ty, "Discard", &[]).is_ok() { return DropWay::Discard; }
        // A type with a `discard` written for it, which does not hold for these type
        // arguments: nothing else ends it in that one's place.
        if self.layouts.nominal(ty).is_some_and(|name| self.layouts.own_discard.contains(name)) { return DropWay::Cannot; }
        if depth >= 6 { return DropWay::Cannot; }
        // A sum is disposed of by the variant it holds.
        if let Some(arms) = self.layouts.sum(ty).filter(|sum| !sum.anonymous).map(|sum| sum.arms.clone()) {
            // A variant that holds a shared reference ends by doing nothing, as the reference
            // does (`Result<Counted, &Vec<U64>>`, review round 5).
            return if arms.into_iter().all(|arm| arm == Ty::Unit || matches!(arm, Ty::Borrow { mutable: false, .. }) || self.drop_way(arm, depth + 1) != DropWay::Cannot) { DropWay::Variants } else { DropWay::Cannot };
        }
        if self.layouts.record_name(ty).is_none() { return DropWay::Cannot; }
        // A tuple or an anonymous record whose fields have no `Discard` of their own to ask a
        // type parameter for (one that holds a capability beside what it owns) is its fields.
        let anonymous = self.layouts.is_anonymous(ty);
        // A type another file seals, or one with an invariant, is taken apart only by its own
        // file under a proof: it says how it is discarded itself. Asked without `unsealed`,
        // which notes that the function owes a proof.
        // A generator's record is its arguments and counters, whichever file's `gen fn` made
        // it: disposed of as what it holds is, wherever it ends.
        if !anonymous && ((!self.sealed_reach(ty) && !self.layouts.generator(ty) && !self.layouts.record_name(ty).is_some_and(|n| n.contains(crate::parser::generator::KEPT_RECORD))) || self.layouts.invariants(ty).is_some()) { return DropWay::Cannot; }
        let fields: Vec<Ty> = self.layouts.get(ty).map(|record| record.fields.iter().map(|field| field.ty).collect()).unwrap_or_default();
        // A reference in it ends by doing nothing, as a local that holds one does.
        if fields.into_iter().all(|field| matches!(field, Ty::Borrow { .. }) || self.drop_way(field, depth + 1) != DropWay::Cannot) { DropWay::Fields } else { DropWay::Cannot }
    }
    /// At `index`: scope-end disposals, one at least of them asked for after the value that
    /// leaves and that would be made, then the `return`, or the value given to a `let x =
    /// match`. Its place in `body`, and the owners to dispose of before the value all the same.
    fn late_disposals(&mut self, body: &[a::Statement], index: usize, ordinary_end: &mut usize) -> Option<(usize, BTreeSet<String>)> {
        if index < *ordinary_end { return None; }
        let mut end = index;
        let mut late = false;
        let mut ordinary = true;
        while let Some(a::Statement::Dispose { name, call }) = body.get(end) {
            match Self::method(call) {
                Some(crate::compiler::using::DROP_LATE) => { ordinary = false; late |= self.to_drop(name); }
                // A `using` owner's: refused, as ever, where it cannot be made.
                Some(crate::compiler::using::DISCARD_LATE) => { ordinary = false; late = true; }
                _ => {}
            }
            end += 1;
        }
        // Presence of a late marker is syntactic. The ownership test for
        // such a marker must still run with the current flow at each point.
        if ordinary { *ordinary_end = end; }
        if !late || end == index { return None; }
        let value = match body.get(end) {
            Some(a::Statement::Return(Some(value), _)) => value,
            Some(a::Statement::Yield { name, value }) if !crate::parser::generator::placed(name) => value,
            _ => return None,
        };
        // `return shut(b)` with `c` borrowing `b`: the value takes `b` over, so `c` ends first.
        let mut first = BTreeSet::new();
        for disposal in &body[index..end] {
            let a::Statement::Dispose { name, .. } = disposal else { continue };
            let Some(holds) = self.scope.get(name).and_then(|local| self.holds.get(&local.id)) else { continue };
            let lent: BTreeSet<u32> = holds.loans.iter().map(|loan| self.decode(*loan).0).collect();
            let taken = lent.iter().any(|root| self.local_names.get(root).is_some_and(|owner| owner != name && crate::compiler::using::moves(value, owner))
                && self.locals.get(*root as usize).is_some_and(|local| !self.layouts.properties(local.ty).copy));
            if taken { first.insert(name.clone()); super::core_emit::disposed_first(&value.span, name); }
        }
        Some((end, first))
    }
    /// The owners in scope that were there when a branching statement began, held or handed on.
    fn cleanup_names(&self, starting: &Flow, needed: impl Fn(u32) -> bool) -> Vec<(u32, String)> {
        self.disposers.keys().filter_map(|name| {
            let local = self.scope.get(name)?;
            (needed(local.id) && starting.held(local.id).is_some()).then(|| (local.id, name.clone()))
        }).collect()
    }
    /// Checks the disposal of a `using` owner at this point. With `keep`, the checked state
    /// stays (the owner is consumed here); without, it is put back, and the statements are
    /// only what would be emitted. `None`: it cannot be disposed of here (it is lent, say),
    /// and the state is as it was.
    fn checked_disposal(&mut self, name: String, keep: bool) -> Option<Vec<Stmt>> {
        let saved = (self.flow.clone(), self.loans.clone(), self.holds.clone(), self.carried.clone());
        // A disposal tried and put back is not work the function does.
        let counted = self.nodes;
        // The first disposer for a name is stable. Copy its expression
        // only when a branch actually needs the trial.
        let call = self.disposers[&name].clone();
        let checked = self.block(&[a::Statement::Dispose { name, call }]);
        match checked {
            Ok((statements, _)) if keep => Some(statements),
            Ok((statements, _)) => { (self.flow, self.loans, self.holds, self.carried) = saved; self.nodes = counted; Some(statements) }
            Err(_) => { (self.flow, self.loans, self.holds, self.carried) = saved; self.nodes = counted; None }
        }
    }
    /// The disposal of an owner on a way out of a loop that holds it, where a `break` does not.
    fn ended_leaving(&mut self, slot: u32, name: &str) -> Result<Vec<Stmt>> {
        if Self::scope_end(&self.disposers[name]).is_none() || self.to_drop(name) {
            if let Some(disposal) = self.checked_disposal(name.to_string(), true) && self.flow.held(slot) == Some(false) { return Ok(disposal); }
        }
        Err(error(format!("a `break` leaves this loop with `{name}` handed on, and another way out of it has `{name}` still held, where it is not disposed of by itself: hand it on, or close or discard it, on every way out of the loop")))
    }
    /// Where a loop goes round again: the disposals of the names that had no value at its head and
    /// were given one in this round. The next round gives them another.
    fn ended_going_round(&mut self, head: &Flow) -> Vec<Stmt> {
        let mut out = Vec::new();
        for (slot, name) in self.cleanup_names(head, |slot| head.held(slot) == Some(false)) {
            if self.flow.held(slot) != Some(true) || Self::scope_end(&self.disposers[&name]).is_some() && !self.to_drop(&name) { continue; }
            out.extend(self.checked_disposal(name, true).into_iter().flatten());
        }
        out
    }
    /// For each `using` owner still held at the end of a branch: its checked disposal, not
    /// applied. `only`: restrict to these slots.
    fn cleanup_candidates(&mut self, starting: &Flow, only: Option<&[u32]>) -> Vec<(u32, Vec<Stmt>)> {
        let mut out = Vec::new();
        for (slot, name) in self.cleanup_names(starting, |slot| only.is_none_or(|slots| slots.contains(&slot))) {
            if self.flow.held(slot) != Some(true) { continue; }
            if Self::scope_end(&self.disposers[&name]).is_some() && !self.to_drop(&name) { continue; }
            if let Some(disposal) = self.checked_disposal(name, false) { out.push((slot, disposal)); }
        }
        out
    }
    pub(super) fn block(&mut self, body: &[a::Statement]) -> Result<(Vec<Stmt>, bool)> {
        let looping = self.loop_starts.len();
        let beyond = self.beyond.clone();
        let checked = self.nested(|this| this.block_inner(body));
        self.beyond = beyond;
        self.loop_starts.truncate(looping);
        checked.map_err(|mut e| {
            // Statement-level refusals name the nearest expression already visited.
            if e.span == (0..0) { e.span = self.at.clone(); }
            e
        })
    }
    fn block_inner(&mut self, body: &[a::Statement]) -> Result<(Vec<Stmt>, bool)> {
        let expanded = crate::compiler::using::expand(body, &self.written_result)?;
        if let Some(expanded) = &expanded { self.note_disposers(expanded); }
        let body = expanded.as_deref().unwrap_or(body);
        let counted = crate::compiler::iteration::rewrite(body);
        let body = counted.as_deref().unwrap_or(body);
        let rewritten = crate::compiler::early_exit::rewrite(body)?;
        let body = rewritten.as_deref().unwrap_or(body);
        let saved = self.scope.clone();
        let first = self.locals.len() as u32;
        let mut out = Vec::new();
        let mut returns = false;
        let mut watch: Vec<(usize, u32)> = Vec::new();
        // Holders from around a branch that leaves the function, which this block, the branch,
        // takes over: nothing after it runs on its path, so one assigned here is given new loans
        // in place of its old ones, as a local of the block is (review of stage B1, `r3`).
        let adopted: Vec<u32> = self.adopt.iter().map(|(_, local, _)| *local).collect();
        for (name, local, beyond) in std::mem::take(&mut self.adopt) {
            if beyond.any() { self.beyond.insert(local, beyond); } else { self.beyond.remove(&local); }
            match self.last_use(body, 0, &name, local) {
                Some(last) => watch.push((last, local)),
                None => self.drop_holder(local),
            }
        }
        let looping = self.loop_starts.len();
        let mut skip = 0;
        let mut ordinary_end = 0;
        let mut uses = None;
        for (index, stmt) in body.iter().enumerate() {
            if index < skip { continue; }
            if self.layouts.any_immovable() { self.emptied_for(index.checked_sub(1).map(|k| &body[k]), stmt); }
            if self.layouts.any_standing { self.standing_once(stmt)?; }
            let temporaries = self.temporaries.len();
            let lent_copies = self.lent_copies.len();
            // `return make().len()`, `if make().len() > n: break`: a value with no name that owns
            // something is disposed of where its statement ends, and control would leave before
            // that. The value (one that holds no reference, so it borrows nothing of the
            // temporary) is worked out first, in a statement of its own, whose end disposes of
            // the temporary; then control leaves. Only where the value's own words lend a value
            // with no name, and only where control leaves: any other statement is as written.
            if !self.modelled() && !self.hoisting {
                let hidden = |value: &a::Expr| format!("?leave{}.{}", value.span.start, value.span.end);
                let named = |value: &a::Expr| a::Expr { kind: a::Expression::Name(hidden(value)), span: value.span.clone() };
                let ordered = match stmt {
                    a::Statement::Return(Some(value), _) if !self.layouts.lends(self.result) && lends_unnamed(value) => Some(vec![
                        a::Statement::Bind { mutable: false, name: hidden(value), ty: (!self.infer_constant).then(|| self.written_result.clone()), value: value.clone(), proof: None },
                        a::Statement::Return(Some(a::Expr { kind: a::Expression::Unary("move", Box::new(named(value))), span: value.span.clone() }), value.span.clone())]),
                    a::Statement::If { condition, yes, no } if lends_unnamed(condition) && (leaves(yes, false) || leaves(no, false)) => Some(vec![
                        a::Statement::Bind { mutable: false, name: hidden(condition), ty: Some(a::Type::Named("Bool".into(), Vec::new())), value: condition.clone(), proof: None },
                        a::Statement::If { condition: named(condition), yes: yes.clone(), no: no.clone() }]),
                    _ => None,
                };
                if let Some(ordered) = ordered {
                    if index > 0 { self.standing_settled(&watch, index - 1)?; self.settle(&mut watch, index - 1, body); }
                    self.hoisting = true;
                    let checked = self.block(&ordered);
                    self.hoisting = false;
                    let (inner, inner_returns) = checked?;
                    out.extend(inner);
                    returns |= inner_returns;
                    continue;
                }
            }
            self.hoisting = false;
            // A loop's condition, header and body run again after what the body did.
            self.loop_starts.truncate(looping);
            if matches!(stmt, a::Statement::While { .. } | a::Statement::For { .. }) { self.loop_starts.push(self.locals.len() as u32); }
            if index > 0 { self.standing_settled(&watch, index - 1)?; self.settle(&mut watch, index - 1, body); }
            // The names a branch or a loop's body in this statement may give a new value. One whose
            // old value is read no more holds nothing here, and what the paths give it after.
            let all = crate::compiler::lending::loop_leaves(stmt);
            let tracked = if matches!(stmt, a::Statement::If { .. } | a::Statement::While { .. } | a::Statement::For { .. } | a::Statement::Match { .. } | a::Statement::Choose { .. } | a::Statement::Block(_)) { self.tracked(&watch, &adopted, &saved, all) } else { Vec::new() };
            let tracked = (tracked.as_slice(), all);
            let beyond = |this: &Self, name: &str, local: u32| {
                let own = this.beyond.get(&local).copied().unwrap_or_default();
                Beyond { after: crate::compiler::lending::live_before(&body[index + 1..], name, own), ..own }
            };
            for (name, local) in tracked.0 {
                if self.holds.contains_key(local) || !crate::compiler::lending::assigns_inside(stmt, name) { continue; }
                self.holds.insert(*local, Held::default());
                watch.push((self.last_use(body, index + 1, name, *local).unwrap_or(index), *local));
            }
            // Disposals a scope's end asks for, then a value that leaves, which may read one of
            // the owners: where one is to be made, the value is worked out first.
            if let Some((end, first)) = self.late_disposals(body, index, &mut ordinary_end) {
                let (before, after): (Vec<&a::Statement>, Vec<&a::Statement>) = body[index..end].iter().partition(|s| matches!(s, a::Statement::Dispose { name, .. } if first.contains(name)));
                let now = |disposal: &a::Statement| match disposal {
                    a::Statement::Dispose { name, call } => a::Statement::Dispose { name: name.clone(), call: Self::disposed_now(call) },
                    other => other.clone(),
                };
                let (before, disposals) = (before.into_iter().map(now), after.into_iter().map(now));
                let ordered: Vec<a::Statement> = match &body[end] {
                    // A value of no kind is work alone (`return list.close()`).
                    a::Statement::Return(Some(value), span) if self.result == Ty::Unit && !self.infer_constant =>
                        before.chain([a::Statement::Expr(value.clone())]).chain(disposals).chain([a::Statement::Return(None, span.clone())]).collect(),
                    a::Statement::Return(Some(value), _) => {
                        let hidden = format!("?using{}.{}", value.span.start, value.span.end);
                        let held = a::Expr { kind: a::Expression::Name(hidden.clone()), span: value.span.clone() };
                        let first = a::Statement::Bind { mutable: false, name: hidden, ty: (!self.infer_constant).then(|| self.written_result.clone()), value: value.clone(), proof: None };
                        let last = a::Statement::Return(Some(a::Expr { kind: a::Expression::Unary("move", Box::new(held)), span: value.span.clone() }), value.span.clone());
                        before.chain([first]).chain(disposals).chain([last]).collect()
                    }
                    // The chosen name is outside the blocks that end here: it is given its value,
                    // whose loans stay taken, and then the owners are disposed of.
                    given => before.chain([given.clone()]).chain(disposals).collect(),
                };
                // What these statements read last ends in them, as in a branch that leaves.
                self.adopt_read_holders(&ordered);
                let (inner, inner_returns) = self.block(&ordered)?;
                out.extend(inner);
                returns |= inner_returns;
                skip = end + 1;
                continue;
            }
            // A scope's end where there is nothing to dispose of is no work of the function's.
            if !matches!(stmt, a::Statement::Dispose { name, call } if Self::scope_end(call).is_some() && !self.to_drop(name)) { self.count()?; }
            // A type the statement before wrote that no value may have is refused at it.
            self.layouts.made_at(&self.at)?;
            // A refusal of the statement itself (a type, a name) is placed at its own first
            // expression, not at the last one checked before it.
            if let Some(span) = leading(stmt) { self.at = span; }
            let assigned;
            // `*(&mut v[i]) = x`: a unique borrow taken and dereferenced at once is the place itself
            // (a shared one stays refused: nothing is written through `&`).
            let unwrapped;
            let stmt = match stmt {
                a::Statement::Assign { target, operation, value } if matches!(&target.kind, a::Expression::Unary("*", inner) if matches!(&inner.kind, a::Expression::Unary("&mut", _))) => {
                    let a::Expression::Unary(_, inner) = &target.kind else { unreachable!() };
                    let a::Expression::Unary(_, place) = &inner.kind else { unreachable!() };
                    unwrapped = a::Statement::Assign { target: (**place).clone(), operation, value: value.clone() };
                    &unwrapped
                }
                other => other,
            };
            // `total += price` on a record or sum: `total = total + price`, so the `+` is the type's
            // `add` (library/wasm-ops.wy). The target is a name or fields of one, read and then
            // written, which runs nothing twice.
            let combined;
            let stmt = match stmt {
                a::Statement::Assign { target, operation: op @ ("+=" | "-=" | "*="), value }
                    if Self::place_syntax(target) && !matches!(target.kind, a::Expression::Index(..))
                    && matches!(self.hint(target), Some(Ty::Aggregate(_) | Ty::Sum(_) | Ty::Param { .. })) => {
                    combined = a::Statement::Assign { target: target.clone(), operation: "=", value: combined_value(target, op, value) };
                    &combined
                }
                _ => stmt,
            };
            // The operator's `Output` is what is assigned back: refused here, by name, where it
            // is another type than the target's (`x *= y` is written out by the parser, its
            // target one expression used twice).
            if let a::Statement::Assign { target, operation: "=", value } = stmt
                && let a::Expression::Binary(op @ ("+" | "-" | "*" | "/" | "%"), left, _) = &value.kind && **left == *target
                && let Some(held) = self.hint(target).filter(|ty| matches!(ty, Ty::Aggregate(_) | Ty::Sum(_) | Ty::Param { .. }))
                && let Ok(Some(given)) = self.infer_hint(value, None, 0, &mut 0) && given != held
                && !self.layouts.refinement(held).is_some_and(|(_, base)| base == given) {
                let shown = |this: &Self, ty: Ty| match ty { Ty::Param { index, .. } => this.generics.get(index as usize).cloned().unwrap_or_default(), _ => this.layouts.type_name(ty).unwrap_or_else(|_| "another type".into()) };
                let (held, given) = (shown(self, held), shown(self, given));
                return Err(Diagnostic::new("W0401", value.span.clone(), format!("`{op}=` assigns the result of `{op}` back to its left operand, a `{held}`, and here `{op}` gives a `{given}` (its impl's `Output`): bind the result instead, `let result = left {op} right`")));
            }
            // `points[i].x = v` (any field chain) on a Vec, not a fixed array: the value first, then
            // the field written through the element's `&mut`, as by hand:
            // `let v# = v; match points.at_mut(i): Ok(e): (*e).x = v#; Err: unreachable`.
            let fielded;
            let stmt = match stmt {
                a::Statement::Assign { target, operation, value } if matches!(target.kind, a::Expression::Field(..)) => {
                    let mut root = target;
                    let mut path = Vec::new();
                    while let a::Expression::Field(inner, name) = &root.kind { path.push(name.clone()); root = inner; }
                    match &root.kind {
                        // Of a slice, or of an array behind a reference no name holds: the element is
                        // lent `&mut` and the field written through it, in the same order.
                        a::Expression::Index(receiver, at) if self.element_part(target, true, true).is_some() => {
                            let span = target.span.clone();
                            let named = |kind| a::Expr { kind, span: span.clone() };
                            let (position, early, element) = (format!("position#{}", span.start), format!("written#{}", span.start), format!("element#{}", span.start));
                            let cell = named(a::Expression::Index(receiver.clone(), Box::new(a::Expr { kind: a::Expression::Name(position.clone()), span: at.span.clone() })));
                            let mut place = named(a::Expression::Name(element.clone()));
                            for name in path.into_iter().rev() { place = named(a::Expression::Field(Box::new(place), name)); }
                            fielded = a::Statement::Block(vec![
                                a::Statement::Bind { mutable: false, name: position, ty: Some(a::Type::Named("U64".into(), Vec::new())), value: (**at).clone(), proof: None },
                                a::Statement::Bind { mutable: false, name: early.clone(), ty: None, value: value.clone(), proof: None },
                                a::Statement::Bind { mutable: false, name: element, ty: None, value: named(a::Expression::Unary("&mut", Box::new(cell))), proof: None },
                                a::Statement::Assign { target: place, operation, value: a::Expr { kind: a::Expression::Name(early), span: value.span.clone() } },
                            ]);
                            &fielded
                        }
                        a::Expression::Index(receiver, at) if !self.array_receiver(receiver)? => {
                            let span = target.span.clone();
                            // Written order: the Vec (a place, which runs nothing), the position,
                            // then the value (red-team review: the value ran first).
                            fn place(e: &a::Expr) -> bool { match &e.kind { a::Expression::Name(_) => true, a::Expression::Field(inner, _) => place(inner), _ => false } }
                            if !place(receiver) { return Err(Diagnostic::new("W0401", span, "a field of a Vec element is written through a name or a field of one: bind the Vec with `let` first")); }
                            // (For the model, which reads the program as written.)
                            if super::core_emit::recording() {
                                let lent = a::Expr { kind: a::Expression::Unary("&mut", Box::new(root.clone())), span: root.span.clone() };
                                if let Some(call) = self.celled(&lent)? { super::core_emit::record_call(&root.span, true, &call); }
                            }
                            let position = format!("position#{}", span.start);
                            let early = format!("written#{}", span.start);
                            let element = format!("element#{}", span.start);
                            // (By name: an element that is itself a `&mut` is read through as well.)
                            let mut place = a::Expr { kind: a::Expression::Name(element.clone()), span: span.clone() };
                            for name in path.into_iter().rev() { place = a::Expr { kind: a::Expression::Field(Box::new(place), name), span: span.clone() }; }
                            let callee = a::Expr { kind: a::Expression::Field(receiver.clone(), "at_mut".into()), span: span.clone() };
                            let cell = a::Expr { kind: a::Expression::Call(Box::new(callee), vec![a::Expr { kind: a::Expression::Name(position.clone()), span: at.span.clone() }]), span: span.clone() };
                            let arms = vec![
                                a::MatchArm { variant: "Ok".into(), binding: Some(element), nested: None, open: vec![],
                                    body: vec![a::Statement::Assign { target: place, operation, value: a::Expr { kind: a::Expression::Name(early.clone()), span: value.span.clone() } }] },
                                a::MatchArm { variant: "Err".into(), binding: Some("_".into()), nested: None, open: vec![], body: vec![a::Statement::Unreachable(a::Site { span: span.clone(), why: a::Why::Lowered })] },
                            ];
                            fielded = a::Statement::Block(vec![
                                a::Statement::Bind { mutable: false, name: position, ty: Some(a::Type::Named("U64".into(), Vec::new())), value: (**at).clone(), proof: None },
                                a::Statement::Bind { mutable: false, name: early, ty: None, value: value.clone(), proof: None },
                                a::Statement::Match { value: cell, arms },
                            ]);
                            &fielded
                        }
                        _ => stmt,
                    }
                }
                _ => stmt,
            };
            let held_store = if matches!(stmt, a::Statement::Assign { .. }) { self.held_store(stmt)? } else { None };
            let stmt = held_store.as_ref().unwrap_or(stmt);
            let rewritten;
            let stmt = if let Some(slice_store) = self.slice_store(stmt) {
                rewritten = slice_store;
                &rewritten
            } else {
                stmt
            };
            let stmt = match stmt {
                a::Statement::Assign { target, operation, value } => match self.index_assignment(target, operation, value)? {
                    Some(call) => { assigned = a::Statement::Expr(call); &assigned }
                    None => stmt,
                },
                _ => stmt,
            };
            let early = self.early_operands(&mut out, &mut watch, index, stmt)?;
            let stmt = early.as_ref().unwrap_or(stmt);
            match stmt {
                a::Statement::Proof(steps)=>{
                    if self.proof_requests!=0 || steps.as_slice()!=[a::ProofStep::Auto] {
                        return Err(error("an explicit function proof takes one auto step and may appear only once"));
                    }
                    if !self.contracted {
                        return Err(self.proof_required("a proof block requires a checkable function body"));
                    }
                    self.proof_requests+=1;
                }
                a::Statement::Bind {
                    mutable,
                    name,
                    ty: annotation,
                    value,
                    proof,
                } => {
                    if proof.is_some() {
                        return Err(error("binding proof obligations are unsupported"));
                    }
                    // `let _ = value` names nothing: the value is evaluated and dropped, said
                    // outright (a dropped `Result` is otherwise refused). What holds an owner
                    // cannot be dropped this way either.
                    let ignored = name == "_";
                    if ignored && *mutable { return Err(error("`let _ = ...` drops a value; `let mut _` would name a variable nothing can read")); }
                    if !ignored && self.scope.contains_key(name) {
                        return Err(error(shadowed(name, self.bound_at.get(name.as_str()).copied())));
                    }
                    // `let Name(mut items, view) = value`, where `view` borrows the heap contents of
                    // `items`: the hidden name the pattern bound (`using::mutable_patterns`) is
                    // the one value, which becomes `items` where it is. Nothing is moved.
                    if *mutable && annotation.is_none() && let a::Expression::Unary("move", inner) = &value.kind && let a::Expression::Name(hidden) = &inner.kind
                        && hidden.strip_prefix("?mut.") == Some(name.as_str()) && let Some(mut local) = self.scope.get(hidden).copied()
                        && !matches!(local.ty, Ty::Borrow { .. }) && self.heap_lent(local.id) {
                        self.scope.remove(hidden);
                        local.mutable = true;
                        self.locals[local.id as usize].mutable = true;
                        self.scope.insert(name.clone(), local);
                        self.local_names.insert(local.id, name.clone());
                        watch.retain(|(_, held)| *held != local.id);
                        if self.holds.contains_key(&local.id) { self.opened_views.push((name.clone(), local.id)); }
                        continue;
                    }
                    let span = Some((value.span.start, value.span.end));
                    let written = value.span.clone();
                    self.split = None;
                    self.pending_parts = None;
                    self.parted = None;
                    self.reread = None;
                    self.declared_call = None;
                    let value = if let Some(annotation) = annotation {
                        {
                            let expected = self.layouts.ty_in(annotation,self.definition,&self.generics)?;
                            if let Some(view) = self.view_binding(value, expected, &mut out)? { view }
                            else { self.expect(value, expected)? }
                        }
                    } else if let Some((_, expected)) = self.bind_as.take_if(|(bound, _)| bound == name) {
                        self.expect(value, expected)?
                    } else if let Some(expected) = self.number_binding(name, value, body, index + 1, &mut uses)? {
                        self.expect(value, expected)?
                    } else {
                        match self.expr(value) {
                            Ok(value) => value,
                            // `let mut names = Vec.with_capacity(&allocator, 4)` with `names.push_mut(&allocator, 7)`
                            // later: use the constraints on the result to settle the type arguments.
                            Err(e) if super::inference::needs_context(&e) => match self.later_binding(name, value, body, index + 1, &mut uses, None)? {
                                Some(expected) => self.expect(value, expected)?,
                                None => return Err(e),
                            },
                            Err(e) => return Err(e),
                        }
                    };
                    if value.ty == Ty::Unit {
                        return Err(error(if ignored { "this value is `()`: there is nothing to ignore, so write the call as a statement, without `let _ =`" } else { "unit locals are unsupported" }));
                    }
                    if ignored {
                        if !self.unnamed(value.ty) { return Err(error("`let _ = ...` would lose the owner this value holds: name it and hand it on, or close or discard it")); }
                        self.split = None;
                        out.push(Stmt::Eval(value));
                    } else {
                    let local = self.new_local(value.ty, *mutable, span)?;
                    self.local_names.insert(local.id, name.clone()); if self.at.start > 0 { self.bound_at.insert(name.clone(), self.at.start); } self.scope.insert(name.clone(), local);
                    if self.layouts.carries(value.ty) { self.bound = Some((name.clone(), local.id)); }
                    if let (false, Ty::Borrow { mutable: true, .. }, Value::Address(at)) = (*mutable, value.ty, &value.kind) && !at.pointer && at.projections.is_empty() {
                        let mut repeated = self.holds.get(&at.root).map(|held| held.loans.clone()).unwrap_or_default();
                        let own: Vec<u32> = self.carried.iter().copied().filter(|loan| match repeated.iter().position(|r| r == loan) { Some(i) => { repeated.remove(i); false } None => true }).collect();
                        self.whole_lent.insert(local.id, (at.root, own));
                    }
                    // `let got = choose(&a, &b, flag)`: what each variant borrows, for a later `match got`.
                    if let (false, Value::Call(call), Some((at, definition, held))) = (*mutable, &value.kind, self.split.take())
                        && at == written && call.definition == definition { self.pending_parts = Some((local.id, held)); }
                    // `let pair = Pair(&a, &b)`: what it holds at each lifetime position.
                    if let Some((at, held)) = self.parted.take() && at == written && (held.positions.is_some() || held.variants.is_some() && !*mutable) && value.ty == local.ty { self.pending_parts = Some((local.id, held)); }
                    if let Some(inner) = self.reread_of(&written, value.ty) && matches!(value.ty, Ty::Borrow { .. }) { self.pending_through = Some((local.id, inner)); }
                    self.declare_local(&local, &value, &written);
                    out.push(Stmt::Set(local.id, value));
                    }
                }
                a::Statement::Open { record, names, value } => {
                    let span = Some((value.span.start, value.span.end));
                    let value = self.expr(value)?;
                    if self.layouts.record_name(value.ty) != Some(record.as_str()) || self.layouts.is_anonymous(value.ty) {
                        return Err(error("opening a record requires a value of the named record type"));
                    }
                    // Taking a value apart reads it: nothing to show. The disposal of a
                    // generator's record (`drop_way`) opens it wherever it ends.
                    let disposal = (self.layouts.generator(value.ty) || self.in_place) && names.iter().all(|name| name.starts_with("?field"));
                    if !disposal { self.unsealed_covered(value.ty, true)?; }
                    if self.layouts.get(value.ty).unwrap().fields.len() != names.len() { return Err(error("opening a record binds every field, in declaration order")); }
                    self.open(&mut out, value, names.iter().cloned().enumerate().collect(), span, false)?;
                }
                a::Statement::OpenFields { fields: bound, value, mutable, ty: annotation } => {
                    let span = Some((value.span.start, value.span.end));
                    // `for (a, b) in pairs` walks the array by reference: a reference to a tuple
                    // of copies is opened by reading it (`*item`).
                    let read;
                    let value = match self.hint(value) {
                        // A `let` through a shared reference only: `let mut (a, b) = r` or a `&mut`
                        // would look as if it changed `*r` (review).
                        Some(Ty::Borrow { pointee, mutable: false }) if annotation.is_none() && !*mutable && self.layouts.is_anonymous(pointee.ty()) && self.layouts.properties(pointee.ty()).copy => {
                            read = a::Expr { kind: a::Expression::Unary("*", Box::new(value.clone())), span: value.span.clone() };
                            &read
                        }
                        _ => value,
                    };
                    let value = match annotation {
                        Some(annotation) => { let expected = self.layouts.ty_in(annotation, self.definition, &self.generics)?; self.expect(value, expected)? }
                        None => self.expr(value)?,
                    };
                    let mutable = *mutable;
                    if matches!(value.ty, Ty::Borrow { .. }) { return Err(error("opening by label requires an anonymous record, and this is a reference to one: read it first, `let mut (a, b) = *r`, so the copies are plainly copies")); }
                    if !self.layouts.is_anonymous(value.ty) { return Err(error("opening by label requires an anonymous record; a named record is opened with `let Name(a, b) = value`")); }
                    let fields = self.layouts.get(value.ty).unwrap().fields.clone();
                    if fields.len() != bound.len() {
                        // Labels that are positions come from `Variant(a, b)`, which no `let` can write.
                        let positional = bound.first().is_some_and(|(label, _)| label.starts_with(|c: char| c.is_ascii_digit()));
                        return Err(error(if positional { "a pattern names each value its variant holds, or `_`" } else { "opening a record binds every field" }));
                    }
                    let mut names = Vec::new();
                    for (label, name) in bound {
                        let ordinal = fields.iter().position(|field| field.name == *label).ok_or_else(|| error("opening a record names a field it does not have"))?;
                        if names.iter().any(|(seen, _)| *seen == ordinal) { return Err(error("opening a record binds every field once")); }
                        names.push((ordinal, name.clone()));
                    }
                    self.open(&mut out, value, names, span, mutable)?;
                }
                a::Statement::Assign { target, operation, value } => {
                    // A local this block holds is given new loans in place of its old ones.
                    self.rebind_here = match &target.kind {
                        a::Expression::Name(name) => self.scope.get(name).is_some_and(|local| watch.iter().any(|(_, held)| *held == local.id) || adopted.contains(&local.id) || !saved.contains_key(name)),
                        _ => false,
                    };
                    self.assign(&mut out, (&mut watch, index), target, operation, value)?;
                }
                a::Statement::Return(value, keyword) => {
                    // Infer from a concrete return even when a direct recursive return
                    // is written first. This provisional body is never emitted.
                    if self.inferred_opaque_result.is_none()
                        && matches!(&self.written_result, a::Type::Named(name, _) if name == "#OpaqueResult")
                        && let Some(a::Expr { kind: a::Expression::Call(callee, _), .. }) = value
                        && let a::Expression::Name(name) = &callee.kind
                        && !self.scope.contains_key(name)
                        && self.signatures.get(&self.function_named(name))
                            .is_some_and(|signature| signature.definition == self.definition)
                    {
                        self.deferred_recursive_return = true;
                        returns = true;
                        continue;
                    }
                    // Where the `return` is written, as far as its value says.
                    let written_at = value.as_ref().map(|value| value.span.clone()).filter(|span| *span != (0..0));
                    let leaving_at = written_at.clone().or_else(|| Some(keyword.clone()).filter(|span| *span != (0..0)));
                    let value = match value {
                        Some(value) => { self.split = None; self.parted = None; self.returned_at = value.span.clone();
                            self.built = self.own.nest.is_some().then(Vec::new);
                            self.returned_constructor = Some((value as *const a::Expr as usize, self.result));
                            self.returning = true;
                            let first_opaque_return = self.inferred_opaque_result.is_none()
                                && (self.infer_constant || matches!(&self.written_result, a::Type::Named(name, _) if name == "#OpaqueResult"));
                            let checked = if first_opaque_return {
                                self.expr_expected(value, None)
                            } else {
                                self.expect(value, self.result)
                            };
                            self.returning = false;
                            self.returned_constructor = None;
                            let checked = checked?;
                            if first_opaque_return {
                                self.inferred_opaque_result = Some(checked.ty);
                                self.result = checked.ty;
                            }
                            checked
                        }
                        None if self.infer_constant => return Err(error("a constant initializer must return a value")),
                        None if matches!(&self.written_result, a::Type::Named(name, _) if name == "#OpaqueResult") => {
                            return Err(error("an opaque return requires a value"));
                        }
                        None if self.result == Ty::Unit => Expr {
                            ty: Ty::Unit,
                            kind: Value::Unit,
                        },
                        None => return Err(error("missing return value")),
                    };
                    // A position that names a `&mut` parameter's own lifetime may hand out a `&` into
                    // what it points at (`return Decoded(&*scratch)`): its caller keeps that
                    // parameter's argument lent uniquely while the reference is in use.
                    let held_to: Vec<usize> = match &value.kind {
                        Value::Sum { arm, .. } if self.own.by_variant => vec![*arm as usize],
                        _ => (0..self.own.positions.len()).filter(|tag| !self.own.positions[*tag].is_empty()).collect(),
                    };
                    let named_mut: Vec<usize> = (0..self.parameters as usize)
                        .filter(|index| matches!(self.locals[*index].ty, Ty::Borrow { mutable: true, .. })
                            && !held_to.is_empty() && held_to.iter().all(|tag| self.own.positions[*tag].contains(&Lifetime::Own(*index)))).collect();
                    let through_named = |this: &Self, root: u32| named_mut.contains(&(this.decode(root).0 as usize));
                    if self.layouts.lends(self.result) && let Some(root) = self.carried.iter().copied().find(|root| !self.external_origin(*root) && !through_named(self, *root)) {
                        // A `&` made from what a `&mut` parameter points at.
                        let (id, _) = self.decode(root);
                        if root & UNIQUE == 0 && id < self.parameters && matches!(self.locals[id as usize].ty, Ty::Borrow { mutable: true, .. }) {
                            let name = self.parameter_names.get(id as usize).cloned().unwrap_or_default();
                            return Err(error(format!("lifetime may not live long enough: this returns a `&` reference into what the `&mut` parameter `{name}` points at, and the result does not name `{name}`'s lifetime: write `{name}: &'a mut T` and `'a` in the result, and a caller keeps its argument lent while the result is in use")));
                        }
                        // What a `&mut` parameter gave (`lines.next()` of `lines: &mut I`): the
                        // result borrows from it, and only its lifetime in the result says so.
                        if id < self.parameters && matches!(self.locals[id as usize].ty, Ty::Borrow { mutable: true, .. }) {
                            let name = self.parameter_names.get(id as usize).cloned().unwrap_or_default();
                            return Err(error(format!("lifetime may not live long enough: this returns a value that borrows from what the `&mut` parameter `{name}` gave, and the result does not name `{name}`'s lifetime: write `{name}: &'a mut T` and `'a` in the result (or the lifetime of what `{name}` borrows, when it only reads references the value holds), and a caller keeps its argument lent while the result is in use")));
                        }
                        return Err(error("borrowed value does not live long enough: a returned reference must borrow from a reference parameter or a reference carried by a value parameter, not from a value this function owns"));
                    }
                    self.returned_sources(&value)?;
                    if let (Some(built), Some(nest), a::Statement::Return(Some(written), _)) = (self.built.take(), self.own.nest.clone(), stmt) { self.nested_sources(written, &nest, &built)?; }
                    returns = true;
                    let expired = self.expire_visible().map_err(|e| match &self.try_exit {
                        Some(at) if e.message.contains("still holds an owner when it goes out of scope") => {
                            let what = e.message.split(" still holds").next().unwrap_or("a value");
                            Diagnostic::new(e.code, at.clone(), format!("this `?` returns early while {what} still holds an owner: bind it with `using mut name: Type = value:` so it is discarded on every way out, or match the error and close it first"))
                        }
                        // A `return` the author wrote: the refusal is at it, and says where the owner was bound.
                        None if e.message.contains("still holds an owner when it goes out of scope") && e.span != (0..0) => match &written_at {
                            Some(at) if *at != e.span && e.message.starts_with('`') => {
                                let what = e.message.split(" still holds").next().unwrap_or("a value");
                                Diagnostic::new(e.code, at.clone(), format!("this `return` leaves while {what} (bound at ⟪at {}⟫) still holds an owner: hand it on, or close or discard it before returning, or bind it with `using mut name: Type = value:` so it is discarded on every way out", e.span.start))
                            }
                            _ => e,
                        },
                        _ => leaving_here(e, leaving_at.as_ref()),
                    })?;
                    out.push(Stmt::Return(value, expired, written_at.map(|at| (at.start, at.end))));
                }
                leave @ (a::Statement::Break(written) | a::Statement::Continue(written)) => {
                    let leaving = matches!(leave, a::Statement::Break(_));
                    let written = Some(written.clone()).filter(|span| *span != (0..0));
                    let Some((before, exit, outer)) = self.loops.last().cloned() else {
                        return Err(error(if leaving { "`break` is written inside a loop" } else { "`continue` is written inside a loop" }));
                    };
                    if self.modelled() { return Err(error("a function with a contract cannot use `break` or `continue` yet: its loops are proved by their conditions")); }
                    // What the loop body made must be consumed, as at the body's end.
                    let inside = self.scope.values().filter(|local| !outer.contains(&local.id)).copied().collect::<Vec<_>>();
                    let expired = self.expire_locals(&inside).map_err(|e| leaving_here(e, written.as_ref()))?;
                    if !expired.is_empty() { out.push(Stmt::Expire(expired)); }
                    // And what was there before must be as the loop expects to find it.
                    let expected = if leaving { exit } else { before };
                    // An owner a `break` has handed on is held on no way out of the loop: each
                    // other way out disposes of it, as the branches of an `if` do.
                    if leaving {
                        // (The loop's own names, and those last read in it, have ended here.)
                        let saved = (self.loans.clone(), self.holds.clone());
                        let over = self.edges.last().expect("the loop left").over.clone();
                        for local in inside.iter().map(|local| local.id).chain(over) { self.drop_holder(local); }
                        for (slot, name) in self.cleanup_names(&expected, |_| true) {
                            let edges = self.edges.last_mut().expect("the loop left");
                            let ended = edges.ended.contains(&slot);
                            match (self.flow.held(slot), expected.held(slot)) {
                                (Some(false), Some(true)) => { edges.handed.insert(slot); }
                                // (Or one given a value in the loop, under a name with none after it.)
                                (Some(true), wanted) if ended || wanted == Some(false) => out.extend(self.ended_leaving(slot, &name)?),
                                _ => {}
                            }
                        }
                        (self.loans, self.holds) = saved;
                    }
                    if !leaving { out.extend(self.ended_going_round(&expected)); }
                    let mut found = self.flow.within(&expected);
                    if leaving { let edges = self.edges.last().expect("the loop left"); for slot in edges.handed.union(&edges.ended) { if found.held(*slot) == Some(false) { found.introduce(*slot); } } }
                    if found != expected {
                        return Err(error("loop backedge changes outer ownership availability"));
                    }
                    // The holders here reach the loop's head again, or its exit: kept where any
                    // grew since the pass began, for the loop to join.
                    if let Some(edges) = self.edges.last_mut() && self.joins != edges.joins {
                        let holds = self.holds.clone();
                        if leaving { edges.breaks.push(holds); } else { edges.continues.push(holds); }
                    }
                    returns = true; // nothing after it in this block runs
                    out.push(if leaving { Stmt::Break } else { Stmt::Continue });
                }
                a::Statement::Block(inner) => {
                    let back = self.lend_to_branch(&watch, index, inner);
                    let assigned = self.lend_assigned(tracked, inner, &beyond);
                    let (inner, inner_returns) = self.block(inner)?;
                    self.give_back(back);
                    self.give_back_assigned(assigned);
                    out.extend(inner);
                    returns |= inner_returns;
                }
                a::Statement::Using { .. } => unreachable!("expanded at the start of the block"),
                a::Statement::Dispose { name, call } if matches!(&call.kind, a::Expression::Call(callee, _) if matches!(&callee.kind, a::Expression::Field(_, method) if method == a::GIVE_UP)) => {
                    // A closure given up unstarted (parser/closure.rs): what it took over is
                    // disposed of as the end of a scope would dispose of it (a number or a record
                    // of numbers by nothing, an owner by its `Discard`, a record that names none
                    // field by field), and where a scope's end has no way, by the type's own
                    // method `discard` (a `Socket`'s, a `File<Write>`'s).
                    let local = *self.scope.get(name).ok_or_else(|| error("what a closure took over is in scope where it gives it up"))?;
                    let way = self.drop_way(local.ty, 0);
                    let mut real = call.clone();
                    if let a::Expression::Call(callee, _) = &mut real.kind && let a::Expression::Field(_, method) = &mut callee.kind {
                        *method = if way == DropWay::Cannot { "discard".into() } else { crate::compiler::using::DROP.into() };
                    }
                    let given_up = if way == DropWay::Cannot { a::Statement::Expr(real) } else { a::Statement::Dispose { name: name.clone(), call: real } };
                    let (made, _) = self.block(&[given_up]).map_err(|e| if way == DropWay::Cannot {
                        Diagnostic::new("W0401", call.span.clone(), format!("`{name}` is taken over by this closure, which gives up what it holds if it is never run, and a value of this type has no way to be given up: implement `Discard` for its type (`T: Discard` for a type parameter), or lend it to the closure instead"))
                    } else { e })?;
                    out.extend(made);
                }
                a::Statement::Dispose { name, call } if Self::scope_end(call).is_some() => {
                    // A scope's end: `discard` where the value has one and is still held on
                    // every path here. Anything else is left to the rules for owners.
                    // A local copy that holds loans (a reference, a view) ends here on this path,
                    // and with it what it borrows: the walk that wrote this disposal disposes of
                    // names in the order bound, the last first, so an owner it borrows is
                    // disposed of after it (stage S2: a generator's step that leaves through a
                    // branch, with a reference into an owner's heap contents still in scope).
                    if Self::scope_end(call) == Some(crate::compiler::using::DROP) && let Some(local) = self.scope.get(name).copied() && local.id >= self.parameters
                        && (self.layouts.properties(local.ty).copy || matches!(local.ty, Ty::Borrow { .. })) && let Some(held) = self.holds.get(&local.id) {
                        self.jump_released.push((local.id, held.clone()));
                        self.drop_holder(local.id);
                    }
                    let boxed_immovable = |this: &Self, ty: Ty| matches!(ty, Ty::OwnedBox(id) if this.layouts.immovable_type(this.layouts.element_layouts()[id as usize].element));
                    if self.layouts.any_immovable() && self.scope.get(name).is_some_and(|local| self.layouts.immovable_type(local.ty)) {
                        if self.to_drop(name) { super::core_emit::record_loan(super::core_emit::Counted::Dispose); self.dispose_in_place(&mut out, name, &call.span)?; }
                    } else if self.layouts.any_immovable() && self.scope.get(name).is_some_and(|local| boxed_immovable(self, local.ty) && self.flow.held(local.id) == Some(true)) {
                        super::core_emit::record_loan(super::core_emit::Counted::Dispose);
                        self.dispose_box_in_place(&mut out, name, &call.span)?;
                    } else if self.to_drop(name) {
                        super::core_emit::record_loan(super::core_emit::Counted::Dispose);
                        let saved = (self.flow.clone(), self.loans.clone(), self.holds.clone(), self.carried.clone());
                        let local = self.scope[name];
                        let way = self.drop_way(local.ty, 0);
                        if way == DropWay::Variants {
                            // Matched, and what the variant holds disposed of.
                            let at = call.span.clone();
                            let (variants, holds): (Vec<String>, Vec<Ty>) = self.layouts.sum(local.ty).map(|sum| (sum.names.clone(), sum.arms.clone())).unwrap_or_default();
                            let whole = a::Expr { kind: a::Expression::Unary("move", Box::new(a::Expr { kind: a::Expression::Name(name.clone()), span: at.clone() })), span: at.clone() };
                            let arms = variants.iter().zip(&holds).enumerate().map(|(index, (variant, held))| {
                                let bound = format!("?variant{}.{index}", local.id);
                                let receiver = a::Expr { kind: a::Expression::Name(bound.clone()), span: at.clone() };
                                let callee = a::Expr { kind: a::Expression::Field(Box::new(receiver), crate::compiler::using::DROP.into()), span: at.clone() };
                                let disposal = a::Statement::Dispose { name: bound.clone(), call: a::Expr { kind: a::Expression::Call(Box::new(callee), Vec::new()), span: at.clone() } };
                                if *held == Ty::Unit { a::MatchArm { variant: variant.clone(), binding: None, body: vec![a::Statement::Block(Vec::new())], nested: None, open: vec![] } }
                                else if matches!(held, Ty::Borrow { mutable: false, .. }) { a::MatchArm { variant: variant.clone(), binding: Some(bound), body: vec![a::Statement::Block(Vec::new())], nested: None, open: vec![] } }
                                else { a::MatchArm { variant: variant.clone(), binding: Some(bound), body: vec![disposal], nested: None, open: vec![] } }
                            }).collect();
                            match self.block(&[a::Statement::Match { value: whole, arms }]) {
                                Ok((made, _)) => out.extend(made),
                                Err(_) => (self.flow, self.loans, self.holds, self.carried) = saved,
                            }
                        } else if way == DropWay::Fields {
                            // Taken apart, and each field disposed of in turn, the last first.
                            let record = self.layouts.record_name(local.ty).unwrap_or_default().to_string();
                            let count = self.layouts.get(local.ty).map_or(0, |record| record.fields.len());
                            let names: Vec<String> = (0..count).map(|field| format!("?field{}.{field}", local.id)).collect();
                            let at = call.span.clone();
                            let whole = a::Expr { kind: a::Expression::Unary("move", Box::new(a::Expr { kind: a::Expression::Name(name.clone()), span: at.clone() })), span: at.clone() };
                            let labels: Vec<String> = self.layouts.get(local.ty).map(|record| record.fields.iter().map(|field| field.name.clone()).collect()).unwrap_or_default();
                            let mut apart = vec![if self.layouts.is_anonymous(local.ty) { a::Statement::OpenFields { fields: labels.into_iter().zip(names.iter().cloned()).collect(), value: whole, mutable: false, ty: None } }
                                else { a::Statement::Open { record, names: names.clone(), value: whole } }];
                            // A field that borrows a sibling's heap contents goes before the
                            // fields it borrows (`'self.field`, standing.rs): its disposal may
                            // read them.
                            for field in self.layouts.disposal_order(local.ty).into_iter().map(|k| &names[k]) {
                                let receiver = a::Expr { kind: a::Expression::Name(field.clone()), span: at.clone() };
                                let callee = a::Expr { kind: a::Expression::Field(Box::new(receiver), crate::compiler::using::DROP.into()), span: at.clone() };
                                apart.push(a::Statement::Dispose { name: field.clone(), call: a::Expr { kind: a::Expression::Call(Box::new(callee), Vec::new()), span: at.clone() } });
                            }
                            match self.block(&apart) {
                                Ok((made, _)) => out.extend(made),
                                Err(_) => (self.flow, self.loans, self.holds, self.carried) = saved,
                            }
                        } else {
                            let real = Self::discard_call(call);
                            self.dropping = true;
                            self.disposing = Some(local.id);
                            let checked = self.expr(&real);
                            self.disposing = None;
                            self.dropping = false;
                            match checked {
                                Ok(value) => out.push(Stmt::Eval(value)),
                                Err(_) => (self.flow, self.loans, self.holds, self.carried) = saved,
                            }
                        }
                    }
                }
                a::Statement::Dispose { name, call } => {
                    let local = *self.scope.get(name).ok_or_else(|| error("a `using` name is not in scope at its exit"))?;
                    if self.layouts.any_immovable() && self.layouts.immovable_type(local.ty) {
                        let shown = self.moveless(local.ty);
                        return Err(Diagnostic::new("W0401", call.span.clone(), format!("`using` hands its value to `discard` or `drain` at every exit, and a `{shown}` is `!Move`: it is disposed of in place where its scope ends, its `discard` included. Bind it with `let`")));
                    }
                    let held =if self.layouts.properties(local.ty).copy { Some(true) } else { self.flow.held(local.id) };
                    match held {
                        Some(true) => {
                            // A scope is disposed of by `drain`, which may pause: the call is
                            // checked like any other, so the effect pass sees each exit of
                            // the block as a place the function may pause.
                            let drained = match (&call.kind, self.satisfies(local.ty, "Drain", &[]).is_ok()) {
                                (a::Expression::Call(callee, arguments), true) => match &callee.kind {
                                    a::Expression::Field(receiver, _) => Some(a::Expr { kind: a::Expression::Call(Box::new(a::Expr { kind: a::Expression::Field(receiver.clone(), "drain".into()), span: callee.span.clone() }), arguments.clone()), span: call.span.clone() }),
                                    _ => None,
                                },
                                _ => None,
                            };
                            self.disposing = Some(local.id);
                            let value = self.expr(drained.as_ref().unwrap_or(call));
                            self.disposing = None;
                            let value = value?;
                            self.discardable(value.ty)?;
                            out.push(Stmt::Eval(value));
                        }
                        // Handed on before this exit: nothing to discard.
                        Some(false) => {}
                        None => return Err(Diagnostic::new("W0401", call.span.clone(),
                            "a `using` value is moved away on some paths to this exit and not on others: it would be discarded on some and not others")),
                    }
                }
                a::Statement::Unreachable(site) => {
                    if self.nopanic_body && !self.contracted { self.needs_contract.set(true); }
                    // On this path no owner is released. A scalar or record body must
                    // discharge False under the actual branch conditions.
                    if self.modelled() && self.record_proof.is_none() { return Err(error("this memory contract model cannot prove an unreachable path")); }
                    // Every owner in sight ends here as if discarded; no code is emitted for it.
                    for local in self.scope.values().copied().collect::<Vec<_>>() {
                        if self.layouts.properties(local.ty).copy || matches!(local.ty, Ty::Borrow { .. }) { continue; }
                        self.flow.expire(local.id, true)?;
                    }
                    returns = true;
                    out.push(Stmt::Trap(site.clone()));
                }
                // `memory.vacant(value)`: a statement, written out as the match it stands for.
                a::Statement::Expr(a::Expr { kind: a::Expression::Call(callee, args), span })
                    if matches!(&callee.kind, a::Expression::Field(receiver, method) if method == "vacant" && matches!(&receiver.kind, a::Expression::Name(name) if name == "memory"))
                        && !self.scope.contains_key("memory") && !self.signatures.contains_key("memory") && !self.layouts.has_record("memory") => {
                    let [value] = args.as_slice() else { return Err(Diagnostic::new("W0401", span.clone(), "`memory.vacant` takes one value: the one that is proved to hold no owner")); };
                    out.extend(self.vacant_discard(&a::Expr { kind: a::Expression::Unit, span: span.clone() }, value)?);
                }
                a::Statement::Expr(expression) => {
                    // A value nobody binds that owns something is disposed of where its statement
                    // ends, as a temporary is. Tried, and put back where the guess at its type
                    // was wrong.
                    if self.hint(expression).is_some_and(|ty| ty != Ty::Unit && self.layouts.result_sum(ty).is_none() && self.discardable(ty).is_err()) && self.hint(expression).is_some_and(|ty| self.droppable(ty)) {
                        let at = expression.span.clone();
                        let name = format!("_unnamed{}_{}", at.start, at.end);
                        let receiver = a::Expr { kind: a::Expression::Name(name.clone()), span: at.clone() };
                        let callee = a::Expr { kind: a::Expression::Field(Box::new(receiver), crate::compiler::using::DROP.into()), span: at.clone() };
                        let saved = (self.flow.clone(), self.loans.clone(), self.holds.clone(), self.carried.clone(), self.scope.clone(), self.locals.len(), self.nodes, self.temporaries.len(), self.scope_kept.len(), self.lent_copies.len());
                        let tried = self.block(&[
                            a::Statement::Bind { mutable: false, name: name.clone(), ty: None, value: expression.clone(), proof: None },
                            a::Statement::Dispose { name, call: a::Expr { kind: a::Expression::Call(Box::new(callee), Vec::new()), span: at } },
                        ]);
                        match tried {
                            Ok((made, _)) => { out.extend(made); continue; }
                            Err(_) => {
                                (self.flow, self.loans, self.holds, self.carried, self.scope) = (saved.0, saved.1, saved.2, saved.3, saved.4);
                                self.locals.truncate(saved.5); self.nodes = saved.6; self.temporaries.truncate(saved.7); self.scope_kept.truncate(saved.8); self.lent_copies.truncate(saved.9);
                            }
                        }
                    }
                    // `name.discard()`: the value's own disposal.
                    self.disposing = match &expression.kind {
                        a::Expression::Call(callee, args) if args.is_empty() => match &callee.kind {
                            a::Expression::Field(receiver, method) if method == "discard" => match &receiver.kind { a::Expression::Name(name) => self.scope.get(name).map(|local| local.id), _ => None },
                            _ => None,
                        },
                        _ => None,
                    };
                    let value = self.expr(expression);
                    self.disposing = None;
                    let value = value?;
                    if self.assertion_result == Some(value.ty) {
                        return Err(Diagnostic::new("W0401", expression.span.clone(), "an assertion result must be returned, propagated or handled"));
                    }
                    self.discardable(value.ty)?;
                    // A Result left as a statement loses whether the call failed, silently
                    // (docs/decisions.md, 2026-11-22). `let _ = ...` says that is meant.
                    if self.layouts.result_sum(value.ty).is_some() {
                        return Err(Diagnostic::new("W0401", expression.span.clone(), "this `Result` is dropped, and with it whether the call failed: handle it (`match`, or `let Ok(value): T = ... else Err(e):`), pass it on with `?`, or write `let _ = ...` to say it is ignored"));
                    }
                    out.push(Stmt::Eval(value));
                }
                a::Statement::If { condition, yes, no } => {
                    let condition = self.expect(condition, Ty::Bool)?;
                    let ended = std::mem::take(&mut self.carried); self.release(&ended);
                    // A reference last used in the condition is in use in neither branch: what it
                    // borrowed is free there, so a branch may close the container and leave.
                    self.finish(&mut watch, index, body, &[yes, no]);
                    let starting = self.flow.clone();
                    // Each branch starts from the loans in force before it; what each kept or
                    // released is combined after both.
                    // A branch that leaves the function ends the loans of holders it never names
                    // and shapes nothing after the `if` (as for a `match` arm).
                    let loans = self.loans.clone();
                    let holds = self.holds.clone(); let joins_before = self.joins; let killed_before = self.killed.len();
                    let (yes_leaves, no_leaves) = (leaves_function(yes), leaves_function(no));
                    if yes_leaves { for local in self.unread_holders(yes) { self.drop_holder(local); } self.adopt_read_holders(yes); }
                    let mut back = if yes_leaves { Vec::new() } else { self.lend_to_branch(&watch, index, yes) };
                    if !yes_leaves { back.extend(self.lend_to_leaving(yes)); }
                    let assigned = if yes_leaves { Vec::new() } else { self.lend_assigned(tracked, yes, &beyond) };
                    let jumped_mark = (self.jump_released.len(), self.jump_given.len());
                    let (mut yes, yes_returns) = self.size_arm(&condition, true, yes)?;
                    self.restore_jumped(jumped_mark, yes_returns);
                    // Conditional cleanup: a `using` owner this branch still holds is disposed of
                    // here if the other branch turns out to have handed it on. The disposal is
                    // checked now, where this branch ends, and kept only if it is needed. (What
                    // was last read in this `if` has ended by here, so it is given back after.)
                    let yes_cleanup = if yes_returns { Vec::new() } else { self.cleanup_candidates(&starting, None) };
                    self.give_back(back);
                    self.give_back_assigned(assigned);
                    let yes_loans = self.loan_change(&loans);
                    let yes_holds = self.holds.clone();
                    self.loans = loans.clone();
                    self.holds = holds.clone();
                    let mut yes_flow = self.flow.clone();
                    self.flow = starting.clone();
                    if no_leaves { for local in self.unread_holders(no) { self.drop_holder(local); } self.adopt_read_holders(no); }
                    let mut back = if no_leaves { Vec::new() } else { self.lend_to_branch(&watch, index, no) };
                    if !no_leaves { back.extend(self.lend_to_leaving(no)); }
                    let assigned = if no_leaves { Vec::new() } else { self.lend_assigned(tracked, no, &beyond) };
                    let (mut no, no_returns) = self.size_arm(&condition, false, no)?;
                    self.restore_jumped(jumped_mark, no_returns);
                    if !yes_returns && !no_returns {
                        // What the first branch handed on and this one holds is disposed of here.
                        for (slot, name) in self.cleanup_names(&starting, |slot| yes_flow.held(slot) == Some(false)) {
                            if self.flow.held(slot) == Some(true) {
                                if let Some(disposal) = self.checked_disposal(name, true) { no.extend(disposal); }
                            }
                        }
                        // What this branch handed on and the first one held is disposed of there.
                        for (slot, disposal) in yes_cleanup {
                            if self.flow.held(slot) == Some(false) && yes_flow.held(slot) == Some(true) {
                                yes.extend(disposal);
                                yes_flow.consume(slot)?;
                            }
                        }
                    }
                    self.give_back(back);
                    self.give_back_assigned(assigned);
                    let no_loans = self.loan_change(&loans);
                    let no_holds = self.holds.clone();
                    self.loans = loans;
                    if !yes_leaves { self.apply_loan_change(&yes_loans); }
                    if !no_leaves { self.apply_loan_change(&no_loans); }
                    if self.joins == joins_before {
                        self.holds = if !no_leaves { no_holds } else if !yes_leaves { yes_holds } else { holds };
                    } else {
                        self.holds = if !no_leaves { no_holds.clone() } else if !yes_leaves { yes_holds.clone() } else { holds.clone() };
                        let going: Vec<&BTreeMap<u32, Held>> = [(!yes_leaves).then_some(&yes_holds), (!no_leaves).then_some(&no_holds)].into_iter().flatten().collect();
                        self.join_branch_holds(&holds, &going);
                        if self.killed.len() > killed_before && !going.is_empty() { self.rejoin_killed(killed_before, &going); }
                    }
                    self.flow = Flow::join(&starting, &[(&yes_flow, yes_returns), (&self.flow, no_returns)]);
                    returns |= yes_returns && no_returns;
                    out.push(Stmt::If(condition, yes, no));
                }
                a::Statement::Choose { mutable, name, ty, inner } => {
                    if self.modelled() { return Err(error("a function whose contract speaks of memory cannot bind a `match` or `if` as a value yet")); }
                    // `let _ = if ...:` and `let Ok(_): T = ... else ...:` name nothing, as the
                    // plain `let _ = value` does: the value is computed and nothing can read it.
                    let ignored = name == "_";
                    if ignored && *mutable { return Err(error("`let _ = ...` drops a value; `let mut _` would name a variable nothing can read")); }
                    if !ignored && self.scope.contains_key(name) { return Err(error(shadowed(name, self.bound_at.get(name.as_str()).copied()))); }
                    let ty = match ty { Some(ty) => Some(self.layouts.ty_in(ty, self.definition, &self.generics)?), None => None };
                    self.yields.push((name.clone(), *mutable, ty, None));
                    self.chosen.push(Vec::new());
                    let outside = self.locals.len() as u32;
                    let back = self.lend_to_branch(&watch, index, std::slice::from_ref(&**inner));
                    let assigned = self.lend_assigned(tracked, std::slice::from_ref(&**inner), &beyond);
                    let checked = self.block(std::slice::from_ref(&**inner));
                    self.give_back(back);
                    self.give_back_assigned(assigned);
                    let (_, _, _, local) = self.yields.pop().expect("the choice being checked");
                    let lent = self.chosen.pop().expect("the choice being checked");
                    let (inner, inner_returns) = checked?;
                    out.extend(inner);
                    returns |= inner_returns;
                    let Some(local) = local else { return Err(error("no path of this `match` or `if` gives a value")); };
                    if ignored {
                        // Only what is copied freely and owns nothing: no flow state to settle,
                        // and what the paths borrowed is given back here (`lent` is dropped).
                        if !self.unnamed(local.ty) || !self.layouts.properties(local.ty).copy { return Err(error("`let _ = ...` would lose the owner this value holds: name it and hand it on, or close or discard it")); }
                        continue;
                    }
                    // Every path that reaches here went through a `Yield`: the parser made each one end in it or leave.
                    if !self.layouts.properties(local.ty).copy { self.flow.introduce(local.id); }
                    // A value that holds a reference: whichever path gave it, the name keeps what
                    // every path borrowed, to its last use, as a plain `let` keeps its value's loans.
                    if self.layouts.lends(local.ty) {
                        // A local of one path is gone when the path ends; the name would point at nothing.
                        if lent.iter().any(|root| self.decode(*root).0 >= outside) { return Err(error("a `match` or `if` gives a reference only into what was there before it, not into a local of one of its paths")); }
                        self.carried.extend(lent);
                        self.bound = Some((name.clone(), local.id));
                    }
                    self.local_names.insert(local.id, name.clone()); if self.at.start > 0 { self.bound_at.insert(name.clone(), self.at.start); } self.scope.insert(name.clone(), local);
                }
                // A deferred generator's body as written (check/generators.rs).
                a::Statement::Yield { name, .. } if name.starts_with(crate::parser::generator::HOLDS) => self.generator_holds(name),
                a::Statement::Yield { name, .. } if name.starts_with(crate::parser::generator::MARK) => self.generator_place(name)?,
                a::Statement::Yield { name, value } if name.starts_with(crate::parser::generator::STEP) => out.extend(self.generator_step(name, value)?),
                a::Statement::Yield { name, value } => {
                    let at = self.yields.iter().rposition(|choice| choice.0 == *name).expect("a yield inside its choice");
                    let span = Some((value.span.start, value.span.end));
                    let wanted = self.yields[at].3.map(|local| local.ty).or(self.yields[at].2);
                    let value = match wanted { Some(ty) => self.expect(value, ty)?, None => self.expr(value)? };
                    if value.ty == Ty::Unit { return Err(error("this path gives no value: end it with the value, or leave with `return`, `break` or `continue`")); }
                    // The loans this value depends on stay taken: the chosen name will hold them.
                    if self.layouts.lends(value.ty) { let taken = std::mem::take(&mut self.carried); self.chosen[at].extend(taken); }
                    let local = match self.yields[at].3 {
                        Some(local) => { if !self.layouts.properties(local.ty).copy { self.flow.introduce(local.id); } local }
                        None => { let local = self.new_local(value.ty, self.yields[at].1, span)?; self.yields[at].3 = Some(local); local }
                    };
                    out.push(Stmt::Set(local.id, value));
                }
                a::Statement::Match { value, arms } => {
                    self.guard_match = Some((index, lent_copies));
                    let (matched, all_return) = self.match_statement(value, arms, &mut watch, index, body, tracked, &beyond)?;
                    returns |= all_return;
                    out.push(matched);
                }
                // A `for` over a container or a sequence: an array and a slice by index, a type's
                // elements through its `Walk` or `WalkMut`, a sequence through its `Iterator`.
                // Over an adapting generator (`map`, `filter`): the loop around its source's,
                // where the loop as written, with nothing in its body, is accepted (the call
                // meets its bounds); and as written whole where the rewritten one is not.
                a::Statement::For { index: None, binding, start, end: None, invariants, body } if let Some(statements) = self.adapted_loop(binding, start, invariants, body) => {
                    let saved = self.snapshot();
                    self.adapting = true;
                    let empty = a::Statement::For { index: None, binding: binding.clone(), start: start.clone(), end: None, invariants: Vec::new(), body: Vec::new() };
                    let fits = self.block(std::slice::from_ref(&empty)).is_ok();
                    self.adapting = false;
                    // The calls it makes are kept: the adapter's `nosuspend` and what `wasm-caps`
                    // follows are judged on the loop as written.
                    if fits { self.restore_keeping_calls(saved); } else { self.restore(saved); }
                    let saved = fits.then(|| self.snapshot());
                    let rewritten = match saved {
                        Some(saved) => match self.block(&statements) {
                            Ok((made, _)) => Some(made),
                            Err(_) => { self.restore(saved); None }
                        },
                        None => None,
                    };
                    match rewritten {
                        Some(made) => out.extend(made),
                        None => {
                            self.adapting = true;
                            let written = self.block(std::slice::from_ref(stmt));
                            self.adapting = false;
                            out.extend(written?.0);
                        }
                    }
                }
                a::Statement::For { index, binding, start, end: None, invariants, body } if let Some((key, statements)) = self.inlined_generator(index.as_deref(), binding, start, invariants, body) => {
                    self.inlining.push(key);
                    let checked = self.block(&statements);
                    self.inlining.pop();
                    out.extend(checked?.0);
                }
                a::Statement::For { index, binding, start, end: None, invariants, body } => 'walk: {
                    let walked = crate::compiler::iteration::walked(start);
                    // An array written out has its length on the page, whatever its elements are.
                    let written = match &walked.kind { a::Expression::Array(values) => Some(Extent::Fixed(values.len() as u32)), _ => None };
                    // An element that owns something, reached through its container's `index`
                    // (`for x in &grid[0]`, a `Vec` in a `Vec`): lent once, and the loop walks
                    // through that reference. Read again each step it would be copied out.
                    // The container is read as lent (`&deep[0]` of `for x in &deep[0][1]`): read
                    // as a value it would be copied out (review round 5, `p5`).
                    let owned_element = |this: &mut Self, base: &a::Expr| -> Result<bool> {
                        let lent = match base.kind {
                            a::Expression::Index(..) => this.celled(&a::Expr { kind: a::Expression::Unary("&", Box::new(base.clone())), span: base.span.clone() })?.unwrap_or_else(|| base.clone()),
                            _ => base.clone(),
                        };
                        let Some(mut base) = this.infer_hint(&lent, None, 0, &mut 0)? else { return Ok(false) };
                        while let Ty::Borrow { pointee, .. } = base { base = pointee.ty(); }
                        let Some(sig) = this.layouts.nominal(base).and_then(|owner| this.signatures.get(&crate::compiler::methods::name(owner, "index"))).cloned() else { return Ok(false) };
                        let [Ty::Borrow { mutable: false, pointee }, Ty::Unsigned(Scalar::U64)] = sig.params.as_slice() else { return Ok(false) };
                        let mut bindings = vec![None; sig.generics.len()];
                        if this.layouts.unify(pointee.ty(), base, sig.definition, &mut bindings).is_err() { return Ok(false); }
                        let Some(bindings) = bindings.into_iter().collect::<Option<Vec<_>>>() else { return Ok(false) };
                        let Ok(element) = this.layouts.substitute(sig.result, sig.definition, &bindings) else { return Ok(false) };
                        // An `index` that gives a reference is asked again each step, as before.
                        Ok(!matches!(element, Ty::Borrow { .. }) && !this.layouts.properties(element).copy)
                    };
                    if let (a::Expression::Unary(op @ ("&" | "&mut"), _), a::Expression::Index(base, _)) = (&start.kind, &walked.kind)
                        && owned_element(self, base)? {
                        let held = format!("for#{}.element", start.span.start);
                        let named = a::Expr { kind: a::Expression::Unary("*", Box::new(a::Expr { kind: a::Expression::Name(held.clone()), span: start.span.clone() })), span: start.span.clone() };
                        let over = a::Expr { kind: a::Expression::Unary(op, Box::new(named)), span: start.span.clone() };
                        let statements = [a::Statement::Bind { mutable: false, name: held, ty: None, value: start.clone(), proof: None },
                            a::Statement::For { index: index.clone(), binding: binding.clone(), start: over, end: None, invariants: invariants.clone(), body: body.clone() }];
                        let assigned = self.lend_assigned(tracked, &statements, &beyond);
                        let checked = self.block(&statements);
                        self.give_back_assigned(assigned);
                        let (inner, _) = checked?;
                        out.extend(inner);
                        break 'walk;
                    }
                    let ty = if written.is_some() { None } else { self.infer_hint(walked, None, 0, &mut 0)?.map(|ty| match ty { Ty::Borrow { pointee, .. } => pointee.ty(), other => other }) };
                    let array = if written.is_some() { written } else { ty.and_then(|ty| self.layouts.get(ty)).and_then(|layout| if let Kind::Array(_, length) = layout.kind { Some(length) } else { None }) };
                    // A shared slice, not walked through `&mut`: reached at a counter below its length.
                    let walked_ty = self.infer_hint(walked, None, 0, &mut 0)?;
                    let shared_slice = written.is_none() && !matches!(start.kind, a::Expression::Unary("&mut", _))
                        && matches!(walked_ty, Some(Ty::Borrow { pointee: Pointee::Slice(_), mutable: false }));
                    // What the type implements decides the way, never the names of its methods.
                    let unique = matches!(start.kind, a::Expression::Unary("&mut", _));
                    // A value whose type is not read off as written (`make()?`) is bound first,
                    // and the loop is over that binding, whose type is then known.
                    if written.is_none() && ty.is_none() && !matches!(walked.kind, a::Expression::Name(_)) {
                        let held = format!("for#{}.taken", start.span.start);
                        let named = a::Expr { kind: a::Expression::Name(held.clone()), span: start.span.clone() };
                        let over = match &start.kind { a::Expression::Unary(op @ ("&" | "&mut"), _) => a::Expr { kind: a::Expression::Unary(op, Box::new(named)), span: start.span.clone() }, _ => named };
                        let statements = [a::Statement::Bind { mutable: unique, name: held, ty: None, value: walked.clone(), proof: None },
                            a::Statement::For { index: index.clone(), binding: binding.clone(), start: over, end: None, invariants: invariants.clone(), body: body.clone() }];
                        let assigned = self.lend_assigned(tracked, &statements, &beyond);
                        let checked = self.block(&statements);
                        self.give_back_assigned(assigned);
                        let (inner, _) = checked?;
                        out.extend(inner);
                        break 'walk;
                    }
                    let slice = matches!(walked_ty, Some(Ty::Borrow { pointee: Pointee::Slice(_), .. }));
                    let plain = written.is_none() && array.is_none() && !slice;
                    let mut implements = |name: &str| plain && ty.is_some_and(|ty| self.satisfies(ty, name, &[]).is_ok());
                    let (walk, walk_mut, iterator) = (implements("Walk"), implements("WalkMut"), implements("Iterator") || implements("LendingIterator"));
                    // By value (docs/wasm-iteration.md): `for item in move c`, and `for item in c`
                    // of a type that is neither stepped nor walked, take the container and step
                    // what its `IntoIterator.into_iter` makes of it.
                    let moved = matches!(start.kind, a::Expression::Unary("move", _));
                    let lent = unique || matches!(start.kind, a::Expression::Unary("&", _));
                    let taken = !lent && !iterator && (moved || !walk) && implements("IntoIterator");
                    if taken {
                        if index.is_some() { return Err(error("`for index, item in` walks a container by position; `IntoIterator` gives items only: count them in a `let mut` of the loop's own")); }
                        let given = match &start.kind { a::Expression::Unary("move", inner) => (**inner).clone(), _ => start.clone() };
                        let at = start.span.clone();
                        let callee = a::Expr { kind: a::Expression::Field(Box::new(a::Expr { kind: a::Expression::Name("IntoIterator".into()), span: at.clone() }), "into_iter".into()), span: at.clone() };
                        let over = a::Expr { kind: a::Expression::Call(Box::new(callee), vec![given]), span: at };
                        let statements = [a::Statement::For { index: None, binding: binding.clone(), start: over, end: None, invariants: invariants.clone(), body: body.clone() }];
                        let assigned = self.lend_assigned(tracked, &statements, &beyond);
                        let checked = self.block(&statements);
                        self.give_back_assigned(assigned);
                        let (inner, _) = checked?;
                        out.extend(inner);
                        break 'walk;
                    }
                    if moved && plain && !iterator {
                        let shown = ty.and_then(|ty| self.layouts.type_name(ty).ok()).unwrap_or_else(|| "this type".to_string());
                        return Err(error(format!("`for item in move c` takes the container and gives its items by value, which `{shown}` does by implementing `IntoIterator`: write `impl IntoIterator for {shown}:` with `type Iter` and `into_iter(self: Self) -> Self.Iter`, or walk it with `for item in &c`")));
                    }
                    // Taken as a sequence: written with no `&`, by a type that is one.
                    let stepped = iterator && !unique && !matches!(start.kind, a::Expression::Unary("&", _));
                    if plain && !stepped && !(if unique { walk_mut } else { walk }) { return Err(self.not_walked(start, ty, iterator)); }
                    if stepped && index.is_some() { return Err(error("`for index, item in` walks a container by position; an `Iterator` gives items only: count them in a `let mut` of the loop's own")); }
                    // A type with `elements(&self) -> &[T]`, its elements in order as one slice, walked
                    // shared: the walk of that slice (the type is lent while the loop holds it).
                    // Only when re-reading the container each step would read the same thing: the body
                    // names none of the names in it (review: `for x in &arr[i]` with `i` written in the
                    // body, `for x in w.s` with `w` reassigned, were re-read before). A body that names
                    // the container may also change it once done with the element, as `at` asked again
                    // each step allows (decisions: "`for` re-asks the container").
                    let named = {
                        let names = std::cell::RefCell::new(std::collections::BTreeSet::new());
                        walked.any(&|e| { if let a::Expression::Name(n) = &e.kind { names.borrow_mut().insert(n.clone()); } false });
                        let names = names.into_inner();
                        body.iter().any(|statement| statement.any_expr(&|e| matches!(&e.kind, a::Expression::Name(n) if names.contains(n))))
                    };
                    let shared_slice = shared_slice && !named;
                    // A type with `elements(&self) -> &[T]`, its elements in order as one slice, walked
                    // shared where it would be walked by `at`: the walk of that slice (the type is lent
                    // while the loop holds it). The receiver is the type itself; a type walked by
                    // `next` keeps `next` (review).
                    let sliced = if array.is_none() && !shared_slice && !named && walk && !stepped && !unique {
                        let owner = ty.and_then(|ty| self.layouts.nominal(ty));
                        owner.and_then(|owner| self.signatures.get(&crate::compiler::methods::name(owner, "elements")))
                            .is_some_and(|sig| sig.params.len() == 1
                                && matches!(sig.params[0], Ty::Borrow { mutable: false, pointee } if self.layouts.nominal(pointee.ty()) == owner)
                                && matches!(sig.result, Ty::Borrow { pointee: Pointee::Slice(_), mutable: false }))
                    } else { false };
                    // The same through `&mut`: `elements_mut(&mut self) -> &mut [T]` where `at_mut` walks it.
                    let sliced_mut = array.is_none() && !named && walk_mut && unique && {
                        let owner = ty.and_then(|ty| self.layouts.nominal(ty));
                        owner.and_then(|owner| self.signatures.get(&crate::compiler::methods::name(owner, "elements_mut")))
                            .is_some_and(|sig| sig.params.len() == 1
                                && matches!(sig.params[0], Ty::Borrow { mutable: true, pointee } if self.layouts.nominal(pointee.ty()) == owner)
                                && matches!(sig.result, Ty::Borrow { pointee: Pointee::Slice(_), mutable: true }))
                    };
                    // A unique slice walked by name (`for x in s` with `s: &mut [T]`): the unique
                    // walk of `s.part(0, s.len())`, a reborrow, so `s` serves again after the loop;
                    // it was walked by `at_mut`, an `Err` test each step (2x slower measured).
                    let unique_slice = written.is_none() && array.is_none() && !named && matches!(walked.kind, a::Expression::Name(_))
                        && matches!(walked_ty, Some(Ty::Borrow { pointee: Pointee::Slice(_), mutable: true }));
                    // Its length read first, into a local of its own: `s.part(0, s.len())` would read
                    // `s` while lending it.
                    let whole = format!("for#{}.whole", start.span.start);
                    let measured = unique_slice.then(|| a::Statement::Bind { mutable: false, name: whole.clone(), ty: Some(a::Type::Named("U64".into(), Vec::new())),
                        value: a::Expr { kind: a::Expression::Call(Box::new(a::Expr { kind: a::Expression::Field(Box::new(walked.clone()), "len".into()), span: start.span.clone() }), vec![]), span: start.span.clone() }, proof: None });
                    let start = &if unique_slice {
                        let len = a::Expr { kind: a::Expression::Name(whole.clone()), span: start.span.clone() };
                        let zero = a::Expr { kind: a::Expression::Integer(0), span: start.span.clone() };
                        let callee = a::Expr { kind: a::Expression::Field(Box::new(walked.clone()), "part".into()), span: start.span.clone() };
                        a::Expr { kind: a::Expression::Call(Box::new(callee), vec![zero, len]), span: start.span.clone() }
                    } else if sliced || sliced_mut {
                        let callee = a::Expr { kind: a::Expression::Field(Box::new(walked.clone()), (if sliced_mut { "elements_mut" } else { "elements" }).into()), span: start.span.clone() };
                        a::Expr { kind: a::Expression::Call(Box::new(callee), vec![]), span: start.span.clone() }
                    } else { start.clone() };
                    let way = match array { Some(length) => crate::compiler::iteration::Way::Array(length), None if shared_slice || sliced => crate::compiler::iteration::Way::Slice(false), None if sliced_mut || unique_slice => crate::compiler::iteration::Way::Slice(true),
                        None if stepped => crate::compiler::iteration::Way::Iterator, None => crate::compiler::iteration::Way::At };
                    let statements = measured.into_iter().chain(crate::compiler::iteration::walk(index.as_deref(), binding, start, invariants, body, way)).collect::<Vec<_>>();
                    if super::core_emit::recording() { super::core_emit::record_loop(&start.span, &statements); }
                    let assigned = self.lend_assigned(tracked, &statements, &beyond);
                    let checked = self.block(&statements);
                    self.give_back_assigned(assigned);
                    let (inner, _) = checked.map_err(|mut e| {
                        // The sequence the loop took is ended with the loop: say so of one that cannot be.
                        if stepped && e.span == start.span && e.message.starts_with("a value with no name of its own still holds an owner") {
                            e.message = "the sequence this `for` takes holds an owner and has no `Discard`, so the end of the loop cannot dispose of it: give its type `Discard`, or bind it with `let mut` and step it with `next()`, then end it yourself".into();
                        }
                        e
                    })?;
                    out.extend(inner);
                }
                a::Statement::While {
                    condition,
                    invariants,
                    body,
                } => {
                    let at = (condition.span != (0..0)).then(|| (condition.span.start, condition.span.end));
                    let (written_test, written_invariants) = (condition, invariants);
                    let mut invariants = if invariants.is_empty() { Invariants::default() } else {
                        let scope=self.scope.iter().map(|(n,l)|(n.clone(),(l.id,l.ty))).collect();
                        if let Some((parameters,element))=self.record_proof {
                            Invariants { memory: Vec::new(), record: crate::compiler::record_contract::resolve_loop(invariants,&scope,self.layouts,element,parameters)?, scalar: Vec::new(), at: None }
                        } else if self.memory_proof {
                            Invariants { memory: crate::compiler::memory_contract::resolve_loop(invariants,&scope,self.layouts,self.result,self.memory_element.expect("memory contract element"))?, record: Vec::new(), scalar: Vec::new(), at: None }
                        } else if self.contracted {
                            // A scalar contract: the invariants are clauses over the scalar locals in scope here.
                            let names=self.scope.iter().map(|(n,l)|(n.clone(),l.id)).collect();
                            let integers=self.scope.values().filter(|l|l.ty==Ty::I64).map(|l|l.id).collect();
                            let scalars=self.scope.values().filter(|l|matches!(l.ty,Ty::Unsigned(_)|Ty::Bool|Ty::I64)).map(|l|l.id).collect();
                            let bools=self.scope.values().filter(|l|l.ty==Ty::Bool).map(|l|l.id).collect();
                            Invariants { memory: Vec::new(), record: Vec::new(), scalar: crate::compiler::contract::resolve_loop(invariants,self.generics,self.bounds,&names,&bools,&scalars,&integers,&|local,method|self.observer(local,method),&|local,fields,starred|self.clause_field(local,fields,starred)).map_err(|e|self.clause_refusal(e))?, at: None }
                        } else { return Err(error("loop invariants require a function with a contract and proof auto")); }
                    };
                    invariants.at = at;
                    // `while i < s.len() ...:`: reads `s[i]` in the body's first statements, before any
                    // that could change `i`, come right after the test held, so they have no test
                    // (iteration.rs `COUNTED`; docs/wasm-iteration.md).
                    let mut marked_body = None;
                    let mut changed = false;
                    for (counter, slice) in self.slice_guards(condition) {
                        if Self::lends_counter(condition, &counter) { continue; }
                        let prefix = marked_body.get_or_insert_with(|| body.clone());
                        // Stop before a statement that could change the counter or bind or assign
                        // the slice's name (review 34).
                        let until = prefix.iter().position(|s| touches(s, &counter) || touches_name(s, &slice, false)).unwrap_or(prefix.len());
                        changed |= crate::compiler::iteration::counted(&mut prefix[..until], &slice, &counter);
                    }
                    let body = marked_body.as_deref().filter(|_| changed).unwrap_or(body);
                    // Loops to a fixpoint (OWNERSHIP-DESIGN §4): where the body gave a holder from
                    // before the loop loans it did not hold at the head (a value written into it
                    // through `&mut`, or assigned to it), the loop is checked again from a head
                    // where each holder also holds those, until the body adds nothing. Loans only
                    // grow, so this ends; a loop not stable after `LOOP_PASSES` is refused.
                    let entry = self.snapshot();
                    let joins_at_entry = self.joins;
                    let outer = self.locals.len() as u32;
                    let mut passes = 0u32;
                    // What every pass so far gave a holder from before the loop: the next pass
                    // starts from the loop's entry with all of it (one pass's alone would lose
                    // what an earlier one gave, where two holders feed each other: an arena and
                    // the reference to its newest element).
                    let mut widened: Vec<(u32, Vec<u32>, bool)> = Vec::new();
                    let mut lost = BTreeSet::new();
                    let (condition, body, body_returns, before, exit, tested, breaks) = loop {
                        passes += 1;
                        // The head is before the condition: the condition runs every time round,
                        // and a loan it gives a holder is one the pass gave it.
                        let head = (self.loans.clone(), self.holds.clone());
                        let joins_at_head = self.joins;
                        let before = self.flow.clone();
                        let unnamed = self.temporaries.len();
                        let condition_span = condition.span.clone();
                        let condition = self.expect(condition, Ty::Bool)?;
                        // The condition runs each time round, and what a statement makes with no
                        // name is disposed of once, where the statement ends.
                        if self.temporaries.len() > unnamed {
                            return Err(Diagnostic::new("W0401", condition_span, "the condition of a `while` runs each time round, and this makes a value with no name that owns something: write `while true:`, bind the value with `let` inside, and `break` when the test fails"));
                        }
                        let ended = std::mem::take(&mut self.carried); self.release(&ended);
                        let exit = self.flow.clone(); // includes condition effects even at zero iterations
                        // Where the condition is found false: what it gave a holder is held there.
                        let tested = (self.loans.clone(), self.holds.clone());
                        self.loops.push((before.clone(), exit.clone(), self.scope.values().map(|local| local.id).collect()));
                        // A join in the condition counts for the pass: a `break` or `continue`
                        // after it keeps what it gave (review of B1: a condition's loan was lost
                        // at the exit when the body only broke out).
                        self.edges.push(LoopEdges { joins: joins_at_head, ended: lost.clone(), over: self.last_here(&watch, index).into_iter().map(|(_, local)| local).collect(), ..LoopEdges::default() });
                        let assigned = self.lend_assigned(tracked, body, &|this, name, local| {
                            let after = beyond(this, name, local).after;
                            let round = crate::compiler::lending::live_at_head(Some(written_test), written_invariants, body, name, after);
                            Beyond { after: round, at_break: after, at_continue: round }
                        });
                        let checked = self.block(body);
                        self.give_back_assigned(assigned);
                        self.loops.pop();
                        let edges = self.edges.pop().expect("the loop being checked");
                        let (mut body, body_returns) = checked?;
                        if !body_returns { body.extend(self.ended_going_round(&before)); }
                        // The head is reached again from the body's end, where it can be reached,
                        // and from every `continue`: what any of them gave a holder from before
                        // the loop is held at the head the next time round.
                        let grown = if self.joins == joins_at_entry { Vec::new() } else {
                            let ends = (!body_returns).then_some(&self.holds).into_iter().chain(edges.continues.iter());
                            ends.fold(Vec::new(), |grown, holds| merge_grown(grown, grown_between(&head.1, holds, outer)))
                        };
                        // Checked again where a `break` handed an owner on: the other ways out
                        // dispose of it.
                        let handed = edges.handed.difference(&lost).copied().collect::<Vec<_>>();
                        if grown.is_empty() && handed.is_empty() { break (condition, body, body_returns, before, exit, tested, edges.breaks); }
                        lost.extend(handed);
                        if passes >= LOOP_PASSES && !grown.is_empty() {
                            let (local, _, _) = &grown[0];
                            let name = self.local_name(*local).map_or_else(|| "a value".to_string(), |n| format!("`{n}`"));
                            return Err(Diagnostic::new("W0401", condition_span, format!("this loop's loans are not stable after {LOOP_PASSES} passes: each time round, {name} holds loans it did not hold before; bind what it is given inside the loop, or give it its value before the loop")));
                        }
                        // Field paths named by the loans carried round are kept: a loan id names one.
                        let paths = std::mem::take(&mut self.paths);
                        self.restore(entry.clone());
                        self.paths = paths;
                        widened = merge_grown(widened, grown);
                        self.widen(&widened);
                    };
                    crate::compiler::loan_time::loop_passes(passes);
                    // Leaving, the loop is at its condition found false (the head, then the
                    // condition) or at a `break`: what any pass round it gave a holder is held
                    // after it, as on the way in, and so is what any `break` left a holder holding.
                    if self.joins != joins_at_entry {
                        (self.loans, self.holds) = tested;
                        let grown = breaks.iter().fold(Vec::new(), |grown, holds| merge_grown(grown, grown_between(&self.holds, holds, outer)));
                        self.widen(&grown);
                    }
                    // A value the body made and no name holds (a record it opened, whole) is
                    // gone by here: the next time round finds the owners this one found.
                    if !body_returns && !self.flow.as_before(&before) {
                        return Err(error("loop backedge changes outer ownership availability"));
                    }
                    self.flow = exit;
                    if lost.is_empty() {
                        out.push(Stmt::While(condition, body, invariants));
                    } else {
                        // `while true:` with the test inside, and what is disposed of where it fails.
                        let back = self.lend_to_branch(&watch, index, &[]);
                        let mut last = Vec::new();
                        for (slot, name) in self.cleanup_names(&before, |slot| lost.contains(&slot)) {
                            if self.flow.held(slot) == Some(true) { last.extend(self.ended_leaving(slot, &name)?); }
                        }
                        self.give_back(back);
                        last.push(Stmt::Break);
                        out.push(Stmt::While(Expr { ty: Ty::Bool, kind: Value::Bool(true) }, vec![Stmt::If(condition, body, last)], invariants));
                    }
                }
                _ => {
                    return Err(error(
                        "proofs, assertions and guards require unsupported checking; refusing even unreachable code",
                    ));
                }
            }
            // What the statement borrowed with no name is disposed of now that it has ended:
            // the last made first, so one that borrows another (`both(&fill(..))`) is disposed
            // of, by a `discard` that may read it, before what it borrows. `disposed`: the ones
            // this statement's end has disposed of, whose loans on the rest are over.
            let mut disposed: Vec<u32> = Vec::new();
            // One that owns nothing is gone with no disposal: a name that would keep a reference
            // to it is refused, as for one that owns (Rust: "temporary value dropped while
            // borrowed"; review of stage B1, `j11`).
            let copies = self.lent_copies.split_off(lent_copies);
            for held in &copies { self.drop_holder(*held); }
            for held in copies {
                let bound_later = self.bound.is_some() || !self.opened_views.is_empty();
                if (bound_later && self.carried.iter().any(|root| self.decode(*root).0 == held)) || self.holds.values().any(|kept| kept.loans.iter().any(|root| self.decode(*root).0 == held)) {
                    return Err(error("a value with no name is still borrowed where its statement ends: bind it with `let` first, so that it lives as long as what borrows it"));
                }
            }
            for name in self.temporaries.split_off(temporaries).into_iter().rev() {
                if let Some(local) = self.scope.get(&name).copied() { self.drop_holder(local.id); }
                if !self.to_drop(&name) { self.scope.remove(&name); continue; }
                // The statement's own loans are not settled yet (`settle` runs when the next
                // statement begins): what a `let` here is about to hold stays as it is. Only a
                // loan on the temporary itself ends, and a name that would keep one is refused:
                // the temporary is gone where the statement ends. (Until 2026-12-09 every loan
                // the statement carried was ended here, so a `let` beside an owner temporary
                // held nothing: `let s = pick(&numbers, fill(..).len())` left `numbers` free.)
                let held = self.scope[&name].id;
                let (on_temporary, kept): (Vec<u32>, Vec<u32>) = std::mem::take(&mut self.carried).into_iter().partition(|root| self.decode(*root).0 == held);
                let names_it = |this: &Self, loans: &[u32]| loans.iter().any(|root| this.decode(*root).0 == held);
                let bound_later = self.bound.is_some() || !self.opened_views.is_empty();
                if (!on_temporary.is_empty() && bound_later) || self.holds.values().any(|held| names_it(self, &held.loans)) || self.scope_kept.iter().any(|(holder, loan)| *holder != held && !disposed.contains(holder) && self.decode(*loan).0 == held) {
                    self.carried = kept;
                    return Err(error("a value with no name is still borrowed where its statement ends: bind it with `let` first, so that it lives as long as what borrows it"));
                }
                self.release(&on_temporary);
                // The disposal is checked as a block of its own, which settles what it finds
                // pending: the statement's pending binding is put aside meanwhile.
                let pending = (self.bound.take(), self.pending_parts.take(), std::mem::take(&mut self.opened_views));
                let at = self.at.clone();
                let receiver = a::Expr { kind: a::Expression::Name(name.clone()), span: at.clone() };
                let callee = a::Expr { kind: a::Expression::Field(Box::new(receiver), crate::compiler::using::DROP.into()), span: at.clone() };
                let made = self.block(&[a::Statement::Dispose { name: name.clone(), call: a::Expr { kind: a::Expression::Call(Box::new(callee), Vec::new()), span: at } }]);
                let ended = std::mem::replace(&mut self.carried, kept); self.release(&ended);
                (self.bound, self.pending_parts, self.opened_views) = pending;
                let (made, _) = made?;
                if self.flow.held(held) == Some(true) {
                    return Err(error("a value with no name is still borrowed where its statement ends: bind it with `let` first, so that it lives as long as what borrows it"));
                }
                out.extend(made);
                // Gone with its statement, as a name is with its block: a loop whose body made
                // it finds the same values each time round.
                self.flow.remove(held);
                self.scope.remove(&name);
                disposed.push(held);
            }
        }
        if !body.is_empty() { self.standing_settled(&watch, body.len() - 1)?; self.settle(&mut watch, body.len() - 1, body); }
        for (at, local) in watch { if at != BEYOND { self.drop_holder(local); } }
        // The slots made since the block began. Names from the outer scope normally still
        // point to the same slots in the same order; a renamed one is looked for.
        let mut outer = saved.values().map(|outer| outer.id).peekable();
        let fresh = self.scope.values().filter(|local| local.id >= first
            || outer.next_if_eq(&local.id).is_none() && !saved.values().any(|outer| outer.id == local.id)).copied().collect::<Vec<_>>();
        self.ending(&fresh)?;
        let expired = self.expire_locals(&fresh)?;
        if !expired.is_empty() { out.push(Stmt::Expire(expired)); }
        for local in fresh { self.flow.remove(local.id); }
        self.scope = saved; // restore NAMES only; outer ownership effects survive
        Ok((out, returns))
    }
}
