//! Local equations for an open initializer. This pass reads syntax,
//! signatures and types only. Flow, effects, proofs and the choice of
//! implementation belong to the ordered check. No integer default here.
use super::*;

type Id = usize;

#[derive(Default)]
struct Slot {
    ty: Option<Ty>,
    made: Option<usize>,
    bare: bool,
    readers: Vec<usize>,
}

enum Rule<'a> {
    Equal(Id, Id),
    Scalar(Id, Id),
    Reference(Id, bool, Id),
    // The optional result is present for try_box. Unboxing relates
    // the same two slots without constructing a result sum.
    Boxed(Option<Id>, Id, Id),
    Array(Id, Id, Extent),
    Record(Id, &'a str, Vec<Id>),
    Field(Id, &'a str, Id),
    Element(Id, Id),
    Payload(Id, &'a str, Id),
    Variant(Id, Option<&'a str>, &'a str, Id),
    Call(FunctionId, Vec<(Ty, Id)>, Vec<Option<Ty>>),
}

#[derive(Default)]
struct Equations<'a> {
    slots: Vec<Slot>,
    rules: Vec<Rule<'a>>,
    defaults: Vec<Id>,
    // Shadowing in generated syntax must not leak across sibling blocks.
    locals: BTreeMap<&'a str, Id>,
    trail: Vec<(&'a str, Option<Id>)>,
    closures: &'a [(&'a str, &'a a::Function, bool)],
    // A provisional closure whose result depends on a capture shares
    // one position with every call of this particular lifted record.
    open_results: Vec<(&'a str, Id)>,
    returning: Option<Id>,
    result: Option<Ty>,
    depth: usize,
    choices: Vec<(&'a str, Id)>,
}

impl<'a> Equations<'a> {
    fn slot(&mut self, ty: Option<Ty>) -> Id {
        let id = self.slots.len();
        self.slots.push(Slot { ty, ..Slot::default() });
        id
    }

    fn rule(&mut self, rule: Rule<'a>) {
        let index = self.rules.len();
        let mut watch = |id: Id| self.slots[id].readers.push(index);
        match &rule {
            Rule::Call(_, terms, _) => for &(_, id) in terms { watch(id); },
            Rule::Boxed(sum, owner, item) => {
                if let Some(id) = sum { watch(*id); }
                watch(*owner);
                watch(*item);
            }
            Rule::Record(id, _, fields) => {
                watch(*id);
                for &i in fields { watch(i); }
            }
            Rule::Field(id, _, _) | Rule::Payload(id, _, _) | Rule::Element(id, _) => watch(*id),
            Rule::Variant(x, _, _, y) | Rule::Array(x, y, _) | Rule::Reference(x, _, y)
            | Rule::Equal(x, y) | Rule::Scalar(x, y) => { watch(*x); watch(*y); }
        }
        self.rules.push(rule);
    }

    fn tie(&mut self, x: Id, y: Id) {
        if x != y { self.rule(Rule::Equal(x, y)); }
    }

    fn state(&mut self, x: Id, ty: Option<Ty>) {
        if self.slots[x].ty.is_none() { self.slots[x].ty = ty; }
    }

    // A slot receives a scoped type at most once. A second, conflicting
    // demand must still pass the ordinary check at its own source site.
    fn solve(&mut self, layouts: &mut Types) {
        let mut pending: Vec<_> = (0..self.rules.len()).rev().collect();
        let mut queued = vec![true; self.rules.len()];
        let mut defaults = self.defaults.drain(..);
        loop {
            // Every concrete demand, including both arms of a branch,
            // gets a turn before the first optional literal default.
            if pending.is_empty() {
                let Some(x) = defaults.find(|&x| self.slots[x].ty.is_none()) else { break };
                self.slots[x].ty = Some(Ty::U64);
                for &reader in &self.slots[x].readers {
                    if !queued[reader] {
                        queued[reader] = true;
                        pending.push(reader);
                    }
                }
                continue;
            }
            let i = pending.pop().unwrap();
            queued[i] = false;
            let revisit = matches!(self.rules[i], Rule::Record(..));
            let mut supply = |slots: &mut [Slot], x: Id, ty: Option<Ty>| {
                if slots[x].ty.is_some() || ty.is_none() { return; }
                slots[x].ty = ty;
                for &reader in &slots[x].readers {
                    if (reader != i || revisit) && !queued[reader] {
                        queued[reader] = true;
                        pending.push(reader);
                    }
                }
            };
            let s = &mut self.slots;
            let same = matches!(self.rules[i], Rule::Equal(..));
            match &mut self.rules[i] {
                Rule::Equal(x, y) | Rule::Scalar(x, y) => {
                    let ty = s[*x].ty.or(s[*y].ty);
                    if same ||
                        matches!(ty, Some(Ty::Unsigned(_) | Ty::I64)) {
                        supply(s, *x, ty);
                        supply(s, *y, ty);
                    }
                }
                Rule::Reference(x, mutable, y) => {
                    if let Some(Ty::Borrow { pointee, .. }) = s[*x].ty {
                        supply(s, *y, Some(pointee.ty()));
                    } else if let Some(pointee) = s[*y].ty.and_then(Pointee::from_ty) {
                        supply(s, *x, Some(Ty::Borrow { mutable: *mutable, pointee }));
                    }
                }
                Rule::Boxed(sum, owner, item) => {
                    if let Some(ty) = sum.and_then(|id| s[id].ty)
                        && let Some(result) = layouts.result_sum(ty) {
                        supply(s, *owner, Some(result.arms[0]));
                        supply(s, *item, Some(result.arms[1]));
                    }
                    if let Some(Ty::OwnedBox(id)) = s[*owner].ty {
                        supply(s, *item, Some(layouts.element_layouts()[id as usize].element));
                    } else if let Some(t) = s[*item].ty {
                        supply(s, *owner, layouts.boxed_value(t).ok());
                    }
                    if let (Some(id), Some(Ty::OwnedBox(b)), Some(t)) = (*sum, s[*owner].ty, s[*item].ty)
                        && s[id].ty.is_none() && layouts.element_layouts()[b as usize].element == t {
                        supply(s, id, layouts.result([Ty::OwnedBox(b), t]).ok());
                    }
                }
                Rule::Array(x, y, n) => {
                    if let Some(Kind::Array(t, _)) = s[*x].ty.and_then(|t| layouts.get(t)).map(|r| &r.kind) {
                        supply(s, *y, Some(*t));
                    } else if let Some(ty) = s[*y].ty {
                        supply(s, *x, layouts.array_by(ty, *n).ok());
                    }
                }
                Rule::Record(x, name, fields) => {
                    if let Some(ty) = s[*x].ty {
                        if layouts.record_name(ty) == Some(*name) && let Some(record) = layouts.get(ty) {
                            for (&id, f) in fields.iter().zip(&record.fields) {
                                supply(s, id, Some(f.ty));
                            }
                        }
                    } else {
                        let actual: Vec<_> = fields.iter().map(|&id| s[id].ty).collect();
                        supply(s, *x, layouts.constructed_from(name, &actual, &[]).ok().flatten());
                    }
                }
                Rule::Variant(x, owner, name, y) => {
                    if let Some(sum) = s[*x].ty.and_then(|t| layouts.sum(t)) {
                        if let Some(index) = sum.names.iter().position(|n| n == *name) {
                            supply(s, *y, Some(sum.arms[index]));
                        }
                    } else if let Some(ty) = s[*y].ty {
                        supply(s, *x, layouts.variant_from(*owner, name, ty));
                    }
                }
                Rule::Payload(x, name, y) => {
                    if let Some(sum) = s[*x].ty.and_then(|t| layouts.sum(t))
                        && let Some(i) = sum.names.iter().position(|n| n == name.trim_start_matches('.')) {
                        supply(s, *y, Some(sum.arms[i]));
                    }
                }
                Rule::Field(x, name, y) => {
                    if let Some(f) = s[*x].ty.and_then(|t| layouts.get(t))
                        .and_then(|r| r.fields.iter().find(|f| f.name == *name)) {
                        supply(s, *y, Some(f.ty));
                    }
                }
                Rule::Element(x, y) => {
                    if let Some(Kind::Array(t, _)) = s[*x].ty.and_then(|t| layouts.get(t)).map(|r| &r.kind) {
                        supply(s, *y, Some(*t));
                    }
                }
                Rule::Call(owner, terms, solved) => {
                    let mut conflict = false;
                    for &(pattern, id) in terms.iter() {
                        if let Some(ty) = s[id].ty && layouts.unify(pattern, ty, *owner, solved).is_err() {
                            conflict = true;
                            break;
                        }
                    }
                    if conflict { continue; }
                    for &(pattern, id) in terms.iter() {
                        if s[id].ty.is_none() {
                            supply(s, id, layouts.partial(pattern, *owner, solved).ok().flatten());
                        }
                    }
                }
            }
        }
    }

    fn lookup(&self, name: &str) -> Option<Id> {
        self.locals.get(name).copied()
    }

    fn bind(&mut self, name: &'a str, id: Id) {
        let old = self.locals.insert(name, id);
        self.trail.push((name, old));
    }

    fn restore(&mut self, level: usize) {
        while self.trail.len() > level {
            let (name, old) = self.trail.pop().unwrap();
            if let Some(x) = old { self.locals.insert(name, x); }
            else { self.locals.remove(name); }
        }
    }

    fn component(&mut self, layouts: &Types, x: Id, field: Option<&'a str>) -> Id {
        if let Some(made) = self.slots[x].made {
            match (&self.rules[made], field) {
                (Rule::Array(_, item, _), None) => return *item,
                (Rule::Record(_, owner, fields), Some(name)) => {
                    if let Some(slot) = layouts.record_field_names(owner)
                        .and_then(|names| names.iter().position(|n| n == name))
                        && let Some(&id) = fields.get(slot) { return id; }
                }
                (Rule::Call(_, terms, _), _) => {
                    // The field of a generic result is a pattern in the
                    // same signature. It need not wait for unrelated slots.
                    if let Some((pattern, _)) = terms.iter().find(|(_, id)| *id == x)
                        && let Some(record) = layouts.get(*pattern) {
                        let part = match field {
                            Some(name) => record.fields.iter().find(|f| f.name == name).map(|f| f.ty),
                            None => match record.kind { Kind::Array(t, _) => Some(t), _ => None },
                        };
                        if let Some(p) = part {
                            return self.term(x, p);
                        }
                    }
                }
                _ => {}
            }
        }
        let id = self.slot(None);
        match field {
            Some(name) => self.rule(Rule::Field(x, name, id)),
            None => self.rule(Rule::Element(x, id)),
        }
        id
    }


    fn pattern(&self, x: Id) -> Option<Ty> {
        if self.slots[x].ty.is_some() { return self.slots[x].ty; }
        let Rule::Call(_, terms, _) = &self.rules[self.slots[x].made?] else { return None };
        terms.iter().find(|(_, id)| *id == x).map(|p| p.0)
    }

    fn term(&mut self, source: Id, pattern: Ty) -> Id {
        let made = self.slots[source].made.expect("a pattern comes from a signature");
        if let Rule::Call(_, terms, _) = &self.rules[made]
            && let Some(&(_, id)) = terms.iter().find(|(t, _)| *t == pattern) { return id; }
        let id = self.slot(None);
        if let Rule::Call(_, terms, _) = &mut self.rules[made] { terms.push((pattern, id)); }
        self.slots[id].readers.push(made);
        self.slots[id].made = Some(made);
        id
    }

    fn payload(&mut self, layouts: &Types, value: Id, tag: &'a str) -> Id {
        if let Some(made) = self.slots[value].made
            && let Rule::Boxed(Some(id), owner, item) = self.rules[made] && id == value {
            if tag == "Ok" { return owner; }
            if tag == "Err" { return item; }
        }
        if let Some(made) = self.slots[value].made
            && let Rule::Variant(_, _, name, item) = self.rules[made] && name == tag {
            return item;
        }
        if let Some(sum) = self.pattern(value).and_then(|t| layouts.sum(t))
            && let Some(index) = sum.names.iter().position(|n| n == tag.trim_start_matches('.')) {
            let arm = sum.arms[index];
            if self.slots[value].ty.is_some() { return self.slot(Some(arm)); }
            return self.term(value, arm);
        }
        let id = self.slot(None);
        self.rule(Rule::Payload(value, tag, id));
        id
    }

    fn owner<'b>(&'b self, layouts: &'b Types, id: Id) -> Option<&'b str> {
        let mut base = id;
        loop {
            if let Some(ty) = self.pattern(base) {
                return layouts.nominal(match ty { Ty::Borrow { pointee, .. } => pointee.ty(), other => other });
            }
            match self.rules.get(self.slots[base].made?)? {
                Rule::Record(_, name, _) => return Some(name),
                Rule::Reference(_, _, value) => base = *value,
                _ => return None,
            }
        }
    }

    fn method(&mut self, c: &mut Checker<'_>, id: Id, name: &str, args: &mut Vec<Id>, given: Option<Vec<Ty>>) -> Option<Id> {
        let owner = self.owner(c.layouts, id)?;
        if owner.starts_with("Closure#") && matches!(name, "call" | "call_once") {
            // The closure declaration was lifted before checking. Its
            // signature constrains the caller without running its body.
            for kind in ["WitchyFn", "WitchyOnce"] {
                let head = format!("{kind}{}", args.len());
                if let [implementation] = c.impls.own(&head, owner) {
                    let open = self.open_results.iter().find(|(record, _)| *record == owner).map(|p| p.1);
                    let unknown = vec![None; implementation.parameters.len()];
                    let (result, parameters) = implementation.arguments.split_last()?;
                    let result = c.layouts.partial(*result,
                        crate::compiler::impls::IMPL, &unknown).ok().flatten();
                    for (&id, &pattern) in args.iter().zip(parameters) {
                        self.state(id, c.layouts.partial(pattern, crate::compiler::impls::IMPL, &unknown).ok().flatten());
                    }
                    if result == Some(Ty::Unit) && open.is_some() { return open; }
                    return Some(self.slot(result));
                }
            }
        }
        let mut candidates = c.signatures.implementations(owner, name);
        let (_, sig) = candidates.next()?;
        if candidates.next().is_some() || sig.params.len() != args.len() + 1 { return None; }
        drop(candidates);
        let receiver = match sig.params[0] {
            Ty::Borrow { mutable, .. } if !matches!(self.pattern(id), Some(Ty::Borrow { .. }))
                && !self.slots[id].made.is_some_and(|i| matches!(self.rules[i], Rule::Reference(..))) => {
                let lent = self.slot(None);
                self.slots[lent].made = Some(self.rules.len());
                self.rule(Rule::Reference(lent, mutable, id));
                lent
            }
            _ => id,
        };
        args.insert(0, receiver);
        Some(self.signature(c, sig, args, given))
    }

    fn signature(&mut self, c: &mut Checker<'_>, sig: &Signature, inputs: &[Id], given: Option<Vec<Ty>>) -> Id {
        if inputs.len() != sig.params.len() { return self.slot(None); }
        if sig.generics.is_empty() {
            for (&id, &ty) in inputs.iter().zip(&sig.params) { self.state(id, Some(ty)); }
            return self.slot(Some(sig.result));
        }
        for (&pattern, &id) in sig.params.iter().zip(inputs) {
            if matches!(pattern, Ty::Param { owner, .. } if owner == sig.definition) && self.slots[id].bare {
                self.defaults.push(id);
            }
        }
        let mut solved = vec![None; sig.generics.len()];
        if let Some(given) = given {
            let Ok(slots) = c.written_slots(sig, Some(&given)) else { return self.slot(None) };
            for (slot, ty) in slots.into_iter().zip(given) { solved[slot] = Some(ty); }
        }
        let layouts = &*c.layouts;
        let mut terms: Vec<_> = sig.params.iter().copied().zip(inputs.iter().copied()).collect();
        // A callback bound gives the result of an unannotated closure
        // even when it is passed inline and never called by name here.
        // Keep the result pattern under the callee's substitution.
        if !self.open_results.is_empty() {
            for (&pattern, &id) in sig.params.iter().zip(inputs) {
                let Some(owner) = self.owner(layouts, id) else { continue };
                let Some(&(_, result)) = self.open_results.iter().find(|(name, _)| *name == owner) else { continue };
                for p in &sig.predicates {
                    if p.receiver == pattern && (crate::compiler::methods::call_bound(&p.name)
                        || crate::compiler::methods::once_bound(&p.name))
                        && let Some(&output) = p.arguments.last() {
                        terms.push((output, result));
                    }
                }
            }
        }
        let same = terms.iter().find(|(t, _)| *t == sig.result).map(|p| p.1);
        // Match the visible components too. For &[U8; N] the element
        // is available while N is still unknown. Descend only through
        // constructors in this block, with the matching outer shape.
        let mut expanded = std::collections::HashSet::new();
        let mut next = 0;
        while next < terms.len() {
            let (pattern, id) = terms[next];
            next += 1;
            let Some(made) = self.slots[id].made else { continue };
            if self.slots[id].ty.is_some() { continue; }
            match &self.rules[made] {
                Rule::Reference(_, _, input) => {
                    if let Ty::Borrow { pointee, .. } = pattern {
                        terms.push((pointee.ty(), *input));
                    }
                }
                Rule::Array(_, item, _) => {
                    if let Some(Kind::Array(element, _)) = layouts.get(pattern).map(|r| &r.kind) {
                        terms.push((*element, *item));
                    }
                }
                Rule::Record(_, name, fields) if layouts.record_name(pattern) == Some(*name) => {
                    // A copied record may occur down both arms of a
                    // diamond. Expand the same pattern and source once.
                    if !expanded.insert((id, pattern)) { continue; }
                    if let Some(r) = layouts.get(pattern) {
                        for (field, &id) in r.fields.iter().zip(fields) {
                            terms.push((field.ty, id));
                        }
                    }
                }
                _ => {}
            }
        }
        if let Some(id) = same {
            self.rule(Rule::Call(sig.definition, terms, solved));
            return id;
        }
        let id = self.slot(None);
        terms.push((sig.result, id));
        self.slots[id].made = Some(self.rules.len());
        self.rule(Rule::Call(sig.definition, terms, solved));
        id
    }

    fn call(&mut self, c: &mut Checker<'_>, callee: &'a a::Expr, args: &'a [a::Expr]) -> Id {
        use a::Expression as E;
        let mut inputs: Vec<_> = args.iter().map(|e| self.expr(c, e)).collect();
        if let E::Field(on, method) = &callee.kind
            && let E::Name(owner) = &on.kind && !c.scope.contains_key(owner) && self.lookup(owner).is_none()
            && method == "to_u64" && let Some(width) = c.layouts.unsigned(owner) && inputs.len() == 1 {
            self.state(inputs[0], Some(Ty::Unsigned(width)));
            return self.slot(Some(Ty::U64));
        }
        let labels = args.iter().any(|arg| matches!(arg.kind, E::Labelled(..)));
        if let [item] = inputs.as_slice() && let Some((owner, tag)) = c.constructor(callee) {
            let sum = self.slot(None);
            self.slots[sum].made = Some(self.rules.len());
            self.rule(Rule::Variant(sum, owner, tag, *item));
            return sum;
        }
        if let [item] = inputs.as_slice() && let E::Name(tag) = &callee.kind && matches!(tag.as_str(), "Ok" | "Err") {
            let sum = self.slot(None);
            self.rule(Rule::Payload(sum, tag, *item));
            return sum;
        }
        let (written, given) = match &callee.kind {
            E::Name(n) | E::Field(_, n) => match c.applied_name(n) {
                Ok(Some((base, types))) => (base, Some(types)),
                Ok(None) => (n.as_str(), None),
                Err(_) => return self.slot(None),
            },
            _ => return self.slot(None),
        };
        if let E::Field(on, _) = &callee.kind && !labels {
            let method = written;
            if let E::Name(owner) = &on.kind && !c.scope.contains_key(owner) && self.lookup(owner).is_none() {
                if owner == "memory" && given.is_none() {
                    match (method, inputs.as_slice()) {
                        ("try_box", [_, item]) => {
                            let sum = self.slot(None);
                            let boxed = self.slot(None);
                            self.slots[sum].made = Some(self.rules.len());
                            self.rule(Rule::Boxed(Some(sum), boxed, *item));
                            return sum;
                        }
                        ("unbox", [boxed]) => {
                            let item = self.slot(None);
                            self.rule(Rule::Boxed(None, *boxed, item));
                            return item;
                        }
                        _ => {}
                    }
                }
                let mut candidates = c.signatures.implementations(owner, method);
                if let Some((_, sig)) = candidates.next() && candidates.next().is_none() {
                    return self.signature(c, sig, &inputs, given);
                }
                return self.slot(None);
            }
            let base = self.expr(c, on);
            return self.method(c, base, method, &mut inputs, given).unwrap_or_else(|| self.slot(None));
        }
        if !matches!(callee.kind, E::Name(_)) { return self.slot(None); }
        let name = written;
        if let Some(id) = self.lookup(name) {
            return self.method(c, id, "call", &mut inputs, None).unwrap_or_else(|| self.slot(None));
        }
        if let Some(local) = c.scope.get(name) {
            let id = self.slot(Some(local.ty));
            return self.method(c, id, "call", &mut inputs, None).unwrap_or_else(|| self.slot(None));
        }
        if let Some(sig) = c.signatures.get(&c.function_named(name)) && !labels {
            return self.signature(c, sig, &inputs, given);
        }
        if given.is_some() { return self.slot(None); }
        if name.starts_with("Closure#") { self.capture(c, name); }
        if let Some(ty) = c.layouts.named_record(name) {
            if let Some(record) = c.layouts.get(ty) {
                for (index, (arg, &id)) in args.iter().zip(&inputs).enumerate() {
                    let field = match &arg.kind {
                        E::Labelled(label, _) => record.fields.iter().find(|f| &f.name == label),
                        _ => record.fields.get(index),
                    };
                    self.state(id, field.map(|f| f.ty));
                }
            }
            return self.slot(Some(ty));
        }
        if let Some(names) = c.layouts.record_field_names(name) && names.len() == inputs.len() {
            if labels {
                let mut fields = vec![None; inputs.len()];
                for (i, arg) in args.iter().enumerate() {
                    let index = match &arg.kind {
                        E::Labelled(label, _) => names.iter().position(|n| n == label),
                        _ => Some(i),
                    };
                    let Some(index) = index else { return self.slot(None) };
                    if fields[index].replace(inputs[i]).is_some() { return self.slot(None); }
                }
                inputs = fields.into_iter().flatten().collect();
            }
            let x = self.slot(None);
            self.slots[x].made = Some(self.rules.len());
            self.rule(Rule::Record(x, name, inputs));
            return x;
        }
        self.slot(None)
    }

    // Only a closure written at this point shares the lexical scope.
    // Its unresolved captures have no bindings in the preliminary body.
    fn capture(&mut self, c: &mut Checker<'_>, name: &str) {
        let Some(&(record, f, open)) = self.closures.iter().find(|(record, ..)| *record == name) else { return };
        let level = self.trail.len();
        for (n, ty) in &f.parameters {
            let id = self.slot(c.layouts.ty_in(ty, c.definition, &c.generics).ok());
            self.bind(n, id);
        }
        let outer = (self.result, self.returning);
        self.result = c.layouts.ty_in(&f.result, c.definition, &c.generics).ok().filter(|t| *t != Ty::Unit);
        self.returning = if open {
            let id = self.slot(None);
            self.open_results.push((record, id));
            Some(id)
        } else { None };
        self.block(c, &f.body);
        (self.result, self.returning) = outer;
        self.restore(level);
    }

    fn expr(&mut self, c: &mut Checker<'_>, e: &'a a::Expr) -> Id {
        if self.depth >= super::super::patterns::MAX_CHECK_DEPTH { return self.slot(None); }
        self.depth += 1;
        let id = self.expression(c, e);
        self.depth -= 1;
        id
    }

    fn expression(&mut self, c: &mut Checker<'_>, e: &'a a::Expr) -> Id {
        use a::Expression as E;
        match &e.kind {
            E::Name(n) => self.lookup(n).unwrap_or_else(|| self.slot(c.scope.get(n).map(|l| l.ty))),
            E::Labelled(_, x) | E::Unary("move", x) => self.expr(c, x),
            E::Unary("*", x) => {
                let address = self.expr(c, x);
                if let Some(i) = self.slots[address].made
                    && let Rule::Reference(_, _, value) = self.rules[i] { return value; }
                let ty = match self.slots[address].ty {
                    Some(Ty::Borrow { pointee, .. }) => Some(pointee.ty()),
                    _ => None,
                };
                self.slot(ty)
            }
            E::Unary(op @ ("&" | "&mut"), x) => {
                let value = self.expr(c, x);
                let id = self.slot(None);
                self.slots[id].made = Some(self.rules.len());
                self.rule(Rule::Reference(id, *op == "&mut", value));
                id
            }
            E::Call(..) if c.literal(e) => self.slot(None),
            E::Inject(tag, payload) => {
                let sum = self.slot(None);
                if let Some(e) = payload {
                    let item = self.expr(c, e);
                    self.rule(Rule::Payload(sum, tag, item));
                }
                sum
            }
            E::Try(inner) => {
                let sum = self.expr(c, inner);
                self.payload(c.layouts, sum, "Ok")
            }
            E::Call(callee, args) => self.call(c, callee, args),
            E::Field(base, name) => {
                let record = self.expr(c, base);
                self.component(c.layouts, record, Some(name))
            }
            E::Index(base, index) => {
                let array = self.expr(c, base);
                let at = self.expr(c, index);
                self.state(at, Some(Ty::U64));
                self.component(c.layouts, array, None)
            }
            E::Array(_) | E::Repeat(..) => {
                let item = self.slot(None);
                let count = match &e.kind {
                    E::Array(items) => {
                        for value in items {
                            let other = self.expr(c, value);
                            self.tie(item, other);
                        }
                        Some(Extent::Fixed(items.len() as u32))
                    }
                    E::Repeat(value, count) => {
                        let other = self.expr(c, value);
                        self.tie(item, other);
                        c.layouts.repetition(count, c.definition, c.generics).ok()
                    }
                    _ => unreachable!(),
                };
                let id = self.slot(None);
                if let Some(count) = count {
                    self.slots[id].made = Some(self.rules.len());
                    self.rule(Rule::Array(id, item, count));
                }
                id
            }
            E::Conditional(test, yes, no) => {
                self.expr(c, test);
                let x = self.expr(c, yes);
                let y = self.expr(c, no);
                self.tie(x, y);
                x
            }
            E::Binary(op, a, b) => {
                let x = self.expr(c, a);
                let y = self.expr(c, b);
                if matches!(*op, "<<" | ">>") { self.state(y, Some(Ty::U64)); }
                else { self.rule(Rule::Scalar(x, y)); }
                if matches!(*op, "+" | "-" | "*" | "/" | "%" | "<<" | ">>" | "&" | "|" | "^") {
                    let id = self.slot(None);
                    self.rule(Rule::Scalar(x, id));
                    id
                } else { self.slot(Some(Ty::Bool)) }
            }
            E::Unary("-", x) if matches!(x.kind, E::Float(_)) => self.slot(Some(Ty::F64)),
            E::Integer(_) => {
                let id = self.slot(None);
                self.slots[id].bare = true;
                id
            }
            _ => self.slot(c.hint(e)),
        }
    }

    fn hide(&mut self, name: &'a str) {
        let id = self.slot(None);
        self.bind(name, id);
    }

    fn block(&mut self, c: &mut Checker<'_>, body: &'a [a::Statement]) {
        if self.depth >= super::super::patterns::MAX_CHECK_DEPTH { return; }
        self.depth += 1;
        let start = self.trail.len();
        for stmt in body { self.stmt(c, stmt); }
        self.restore(start);
        self.depth -= 1;
    }

    fn arm(&mut self, c: &mut Checker<'_>, value: Id, arm: &'a a::MatchArm) {
        let start = self.trail.len();
        if let Some(name) = &arm.binding {
            let item = self.payload(c.layouts, value, &arm.variant);
            self.bind(name, item);
        }
        for name in &arm.open { self.hide(name); }
        let mut nested = arm.nested.as_deref();
        while let Some(p) = nested {
            for name in p.binding.iter().chain(&p.open) { self.hide(name); }
            nested = p.nested.as_deref();
        }
        self.block(c, &arm.body);
        self.restore(start);
    }

    fn stmt(&mut self, c: &mut Checker<'_>, stmt: &'a a::Statement) -> Option<Id> {
        use a::Statement as S;
        match stmt {
            S::Bind { name, ty, value, .. } => {
                let id = self.expr(c, value);
                if let Some(ty) = ty {
                    self.state(id, c.layouts.ty_in(ty, c.definition, &c.generics).ok());
                }
                if self.slots[id].bare { self.defaults.push(id); }
                self.bind(name, id);
                return Some(id);
            }
            S::Choose { name, ty, inner, .. } => {
                let id = self.slot(ty.as_ref().and_then(|t| c.layouts.ty_in(t, c.definition, &c.generics).ok()));
                self.choices.push((name, id));
                self.block(c, std::slice::from_ref(inner.as_ref()));
                self.choices.pop();
                self.bind(name, id);
                return Some(id);
            }
            S::Yield { name, value } => {
                let id = self.expr(c, value);
                if let Some(&(_, target)) = self.choices.iter().rev().find(|(n, _)| *n == name) {
                    if self.slots[target].made.is_none() { self.slots[target].made = self.slots[id].made; }
                    self.tie(id, target);
                } else if let Some(choice) = c.yields.iter().rfind(|p| &p.0 == name) {
                    self.state(id, choice.3.map(|local| local.ty).or(choice.2));
                }
            }
            S::Expr(e) | S::Assert(e) => { self.expr(c, e); }
            S::Return(Some(e), _) => {
                let id = self.expr(c, e);
                if let Some(out) = self.returning { self.tie(id, out); }
                else { self.state(id, self.result); }
            }
            S::Assign { target, value, .. } => {
                let x = self.expr(c, target);
                let y = self.expr(c, value);
                self.tie(x, y);
            }
            S::If { condition, yes, no } => {
                self.expr(c, condition);
                self.block(c, yes);
                self.block(c, no);
            }
            S::While { condition, body, .. } => {
                self.expr(c, condition);
                self.block(c, body);
            }
            S::Block(body) => self.block(c, body),
            S::For { binding, index, start, end, body, .. } => {
                self.expr(c, start);
                if let Some(end) = end { self.expr(c, end); }
                let level = self.trail.len();
                self.hide(binding);
                if let Some(index) = index { self.hide(index); }
                self.block(c, body);
                self.restore(level);
            }
            S::Match { value, arms } => {
                let id = self.expr(c, value);
                for arm in arms { self.arm(c, id, arm); }
            }
            S::Using { name, value, body, .. } => {
                self.expr(c, value);
                self.hide(name);
                self.block(c, body);
                self.restore(self.trail.len() - 1);
            }
            S::Guard { binding, value, failure, .. } => {
                let id = self.expr(c, value);
                self.arm(c, id, failure);
                self.hide(binding);
            }
            S::Open { names, value, .. } => {
                self.expr(c, value);
                for n in names { self.hide(n); }
            }
            S::OpenFields { fields, value, .. } => {
                self.expr(c, value);
                for (_, n) in fields { self.hide(n); }
            }
            _ => {}
        }
        None
    }
}

pub(super) fn collect(c: &mut Checker<'_>, body: &[a::Statement], start: usize) -> Vec<Option<Ty>> {
    let mut equations = Equations { closures: c.capture_bodies, result: Some(c.result), ..Equations::default() };
    let mut results = vec![None; start];
    for stmt in &body[start..] { results.push(equations.stmt(c, stmt)); }
    equations.solve(c.layouts);
    results.into_iter().map(|slot| slot.and_then(|i| equations.slots[i].ty)).collect()
}

// The result of an intrinsic can depend on both of its arms. Collect
// them together before giving a literal its fallback width.
pub(super) fn matched(c: &mut Checker<'_>, value: &a::Expr, arms: &[a::MatchArm]) -> Option<Ty> {
    let mut equations = Equations { closures: c.capture_bodies, result: Some(c.result), ..Equations::default() };
    let sum = equations.expr(c, value);
    for arm in arms { equations.arm(c, sum, arm); }
    equations.solve(c.layouts);
    equations.slots[sum].ty
}

pub(super) fn arm(c: &mut Checker<'_>, name: &str, value: &a::Expr, arm: &a::MatchArm) -> Option<Ty> {
    let mut equations = Equations { closures: c.capture_bodies, result: Some(c.result), ..Equations::default() };
    let sum = equations.expr(c, value);
    let item = equations.payload(c.layouts, sum, &arm.variant);
    equations.bind(name, item);
    equations.block(c, &arm.body);
    equations.solve(c.layouts);
    equations.slots[item].ty
}
