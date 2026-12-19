//! A record field that borrows a sibling's heap contents (OWNERSHIP-DESIGN §8, case 1):
//!
//! ```witchy
//! type Parsed:
//!     text: String
//!     words: Vec<&'self.text str>
//! ```
//!
//! - `x.deref()` of a local of a `StableDeref` type (`String`, `Vec`, `Box`) lends what it keeps
//!   on the heap: a loan on the local's path `DEREF`, which conflicts with everything done to
//!   the local, as a loan on it whole does, but is known to reach no byte of the local itself.
//! - A record literal may move such a local while values borrow it (`Parsed(text, words)`),
//!   where every loan on it is such a loan and every holder of one is moved into a field whose
//!   type names `'self.text` (`standing_literal`). The loans then are the record's own: a
//!   holder carries none of them (semantic_types.rs `loan_fields`).
//! - What is read out of such a field carries a loan on the record (`standing_read`); the
//!   owner field and its dependents are never written, lent `&mut` or moved out of the record
//!   (`standing_write`); taken apart, the dependent borrows the owner's new local
//!   (`standing_opened`); and a scope's end disposes of the dependents first
//!   (statements.rs, `DropWay::Fields`).
use super::*;

/// The path step of a loan on what a `StableDeref` local keeps on the heap (`x.deref()`).
pub(super) const DEREF: u32 = u32::MAX - 2;

impl Checker<'_> {
    /// Whether an owner keeps its contents in an allocation of its own that stays where it is
    /// when the owner moves: a `Box`, or a type the standard library says `StableDeref` of.
    pub(super) fn stable_deref(&mut self, ty: Ty) -> bool {
        matches!(ty, Ty::OwnedBox(_)) || (self.layouts.nominal(ty).is_some() && self.satisfies(ty, "StableDeref", &[]).is_ok())
    }
    /// `x.deref()` of a local that owns a `StableDeref` value: the standard library's `deref`
    /// (`memory.box_ref(&x)` for a `Box`), whose loan on `x` is on its heap contents.
    pub(super) fn deref_call(&mut self, expr: &a::Expr, expected: Option<Ty>) -> Result<Option<Expr>> {
        let a::Expression::Call(callee, arguments) = &expr.kind else { return Ok(None) };
        let a::Expression::Field(receiver, method) = &callee.kind else { return Ok(None) };
        if method != "deref" || !arguments.is_empty() { return Ok(None); }
        let a::Expression::Name(name) = &receiver.kind else { return Ok(None) };
        let Some(local) = self.scope.get(name).copied() else { return Ok(None) };
        let (owner, borrowed) = match local.ty {
            Ty::Borrow { pointee, .. } => (pointee.ty(), true),
            ty => (ty, false),
        };
        if !self.stable_deref(owner) { return Ok(None); }
        let boxed = matches!(owner, Ty::OwnedBox(_));
        // The method is the standard library's, not one a program wrote under the name.
        if !boxed {
            let Some(owner) = self.layouts.nominal(owner).map(str::to_string) else { return Ok(None) };
            let key = crate::compiler::methods::name(&owner, "deref");
            if !self.signatures.get(&key).is_some_and(|sig| self.reach.packages.is_empty() || self.reach.standard(sig.module)) { return Ok(None); }
        }
        let call = if boxed {
            let lent = if borrowed { (**receiver).clone() } else { a::Expr { kind: a::Expression::Unary("&", receiver.clone()), span: receiver.span.clone() } };
            let function = a::Expr { kind: a::Expression::Field(Box::new(a::Expr { kind: a::Expression::Name("memory".into()), span: callee.span.clone() }), "box_ref".into()), span: callee.span.clone() };
            a::Expr { kind: a::Expression::Call(Box::new(function), vec![lent]), span: expr.span.clone() }
        } else {
            let Some(written) = self.method_call(expr)? else { return Ok(None) };
            written
        };
        let mark = self.carried.len();
        let value = self.expr_inner(&call, expected)?;
        if borrowed { return Ok(Some(value)); }
        let heap = self.path_loan(local.id, vec![DEREF]);
        let mut moved = Vec::new();
        for loan in &mut self.carried[mark..] {
            if *loan == local.id { *loan = heap; moved.push(local.id); }
        }
        self.release(&moved);
        self.lend_again(&vec![heap; moved.len()]);
        Ok(Some(value))
    }
    /// Whether a loan is on what `local` keeps on the heap, and nothing else of it.
    pub(super) fn on_heap(&self, loan: u32, local: u32) -> bool { loan & UNIQUE == 0 && self.decode(loan) == (local, &[DEREF][..]) }
    /// Before the values of a literal of a record with `'self` fields are checked: each owner
    /// field given a local that values borrow takes it only where every loan on it is on its
    /// heap contents and every holder of one is moved into a field that names `'self` of that
    /// field. Those loans then are the record's: the holders give them up here.
    pub(super) fn standing_literal(&mut self, ty: Ty, args: &[a::Expr]) -> Result<()> {
        let standing = self.layouts.standing(ty).to_vec();
        let fields: Vec<String> = self.layouts.get(ty).map(|r| r.fields.iter().map(|f| f.name.clone()).collect()).unwrap_or_default();
        let record = self.layouts.record_name(ty).unwrap_or_default().split('@').next().unwrap_or_default().to_string();
        let mut owners: Vec<u32> = standing.iter().map(|(_, owner)| *owner).collect();
        owners.dedup();
        for owner in owners {
            let Some(arg) = args.get(owner as usize) else { continue };
            let a::Expression::Name(name) = &arg.kind else { continue };
            let Some(local) = self.scope.get(name).copied() else { continue };
            if matches!(local.ty, Ty::Borrow { .. }) || !self.kept(local.id) { continue; }
            let field = &fields[owner as usize];
            let dependents: Vec<(usize, &a::Expr)> = standing.iter().filter(|(_, o)| *o == owner).filter_map(|(d, _)| args.get(*d as usize).map(|a| (*d as usize, a))).collect();
            let holders: Vec<u32> = self.holds.iter().filter(|(_, held)| held.loans.iter().any(|loan| self.overlaps(*loan, local.id))).map(|(holder, _)| *holder).collect();
            let mut count = 0;
            for holder in &holders {
                let shown = self.local_name(*holder).map_or_else(|| "a value with no name".to_string(), |n| format!("`{n}`"));
                for loan in self.holds[holder].loans.iter().copied().filter(|loan| self.overlaps(*loan, local.id)) {
                    if !self.on_heap(loan, local.id) {
                        return Err(Diagnostic::new("W0401", arg.span.clone(), format!("`{name}` is moved into `{record}` while {shown} borrows `{name}` itself, not only what it keeps on the heap: a field of `{record}` may borrow `{field}`'s heap contents, which stay where they are when `{name}` moves, and nothing else of it. Borrow them with `{name}.deref()`")));
                    }
                    count += 1;
                }
                let moved_in = dependents.iter().any(|(_, a)| matches!(&a.kind, a::Expression::Name(n) if self.scope.get(n).is_some_and(|l| l.id == *holder)));
                if !moved_in {
                    let others: Vec<String> = dependents.iter().map(|(d, _)| format!("`{}`", fields[*d])).collect();
                    return Err(Diagnostic::new("W0401", arg.span.clone(), format!("`{name}` is moved into `{record}` while {shown} borrows its heap contents, and {shown} is not given to a field of `{record}` that names `'self.{field}` ({}): every value that borrows `{name}` moves into the record with it, or ends before", others.join(", "))));
                }
            }
            let (shared, unique) = self.related(local.id);
            if unique != 0 || shared != count || self.carried.iter().any(|loan| self.overlaps(*loan, local.id)) {
                // The lowering's own record (parser/generator.rs), which no source names.
                if record.contains(crate::parser::generator::KEPT_RECORD) {
                    let held: Vec<String> = dependents.iter().filter_map(|(_, a)| match &a.kind { a::Expression::Name(n) => Some(format!("`{n}`")), _ => None }).collect();
                    return Err(Diagnostic::new("W0401", arg.span.clone(), format!("the generator keeps `{name}` and {} (borrowing its heap contents) between steps, and on a way out of a step here `{name}` is still lent to something else as well (a `break` or `continue` leaving a loop that yields, for one): not built yet. Borrow `{name}.deref()` again after that loop, or keep the loop's `yield`s apart from its `break`", if held.is_empty() { "what borrows it".to_string() } else { held.join(", ") })));
                }
                return Err(Diagnostic::new("W0401", arg.span.clone(), format!("`{name}` is moved into `{record}` while it is lent elsewhere than to values given to the record's `'self.{field}` fields: end that loan first")));
            }
            for holder in holders {
                let ended: Vec<u32> = self.holds[&holder].loans.iter().copied().filter(|loan| self.on_heap(*loan, local.id)).collect();
                let held = self.holds.get_mut(&holder).expect("listed");
                held.loans.retain(|loan| !ended.contains(loan));
                for position in held.positions.iter_mut().flatten() { position.retain(|loan| !ended.contains(loan)); }
                for variant in held.variants.iter_mut().flatten() { variant.retain(|loan| !ended.contains(loan)); }
                self.release(&ended);
                // A copied holder (a `&str`) is still there after the literal: it may not be used
                // again (`standing_settled`).
                // A generator's lowering builds its kept record (`Record#kept#owner#n`, which no
                // source names) where a step leaves: nothing of the step runs after it, and the
                // next step takes the record apart into names of its own (parser/generator.rs
                // `Flattener::slot`).
                let lowered = record.contains(crate::parser::generator::KEPT_RECORD);
                if self.layouts.properties(self.locals[holder as usize].ty).copy && !lowered { self.standing_copies.push(holder); }
            }
        }
        Ok(())
    }
    /// After the values of such a literal are checked: a value given to a `'self` field carries
    /// no loan of its own (the record's loans are on its own field), and neither does a value
    /// given to a field others borrow.
    pub(super) fn standing_values(&self, ty: Ty, args: &[a::Expr], each: &[Vec<u32>]) -> Result<()> {
        let standing = self.layouts.standing(ty);
        let fields: Vec<String> = self.layouts.get(ty).map(|r| r.fields.iter().map(|f| f.name.clone()).collect()).unwrap_or_default();
        let record = self.layouts.record_name(ty).unwrap_or_default().split('@').next().unwrap_or_default().to_string();
        for (dependent, owner) in standing {
            for (at, what) in [(*dependent, "borrows only the heap contents of"), (*owner, "is borrowed by a sibling: it owns what it holds and borrows nothing beside")] {
                let Some(loan) = each.get(at as usize).and_then(|loans| loans.first()) else { continue };
                let lent = self.local_name(self.decode(*loan & !UNIQUE).0).map_or_else(|| "a value".to_string(), |n| format!("`{n}`"));
                return Err(Diagnostic::new("W0401", args[at as usize].span.clone(), format!("the value given for `{}` borrows {lent}: the field `{}` of `{record}` {what} `{}`, given in the same literal (`{}.deref()`)", fields[at as usize], fields[at as usize], fields[*owner as usize], fields[*owner as usize])));
            }
        }
        Ok(())
    }
    /// Before the statement at `index` of a block is settled: a copied holder that gave its
    /// loans to a record literal there is not used after it.
    pub(super) fn standing_settled(&mut self, watch: &[(usize, u32)], index: usize) -> Result<()> {
        for holder in std::mem::take(&mut self.standing_copies) {
            if watch.iter().any(|(at, local)| *local == holder && *at == index) { continue; }
            let name = self.local_name(holder).unwrap_or_else(|| "a value".into());
            return Err(error(format!("`{name}` borrows the heap contents of a value moved into a record that borrows them as its own (`'self.field`), and it is used after the record is built: the record holds those loans now, so read them through it")));
        }
        Ok(())
    }
    /// The field reached by each step of `place` that is a `'self` field, or one others borrow:
    /// the record type and the ordinal, first first.
    pub(super) fn standing_step(&self, place: &Place) -> Option<(usize, Ty, u32, bool)> {
        let mut ty = match place.root_ty { Ty::Borrow { pointee, .. } => pointee.ty(), ty => ty };
        for (level, projection) in place.projections.iter().enumerate() {
            let layout = self.layouts.get(ty)?;
            if let Projection::Field { ordinal } = projection {
                let standing = self.layouts.standing(ty);
                if let Some((_, _)) = standing.iter().find(|(d, _)| d == ordinal) { return Some((level, ty, *ordinal, true)); }
                if standing.iter().any(|(_, o)| o == ordinal) { return Some((level, ty, *ordinal, false)); }
            }
            ty = match projection { Projection::Field { ordinal } => layout.fields[*ordinal as usize].ty, Projection::Index { .. } => layout.fields[0].ty };
        }
        None
    }
    /// A write into, a `&mut` lend of, or a move out of a place: refused where it reaches a
    /// `'self` field or a field others borrow. Moving or replacing the whole record is not.
    pub(super) fn standing_write(&self, place: &Place, what: &str) -> Result<()> {
        let Some((_, ty, ordinal, dependent)) = self.standing_step(place) else { return Ok(()) };
        let record = self.layouts.record_name(ty).unwrap_or_default().split('@').next().unwrap_or_default().to_string();
        let fields: Vec<String> = self.layouts.get(ty).map(|r| r.fields.iter().map(|f| f.name.clone()).collect()).unwrap_or_default();
        let standing = self.layouts.standing(ty);
        let field = &fields[ordinal as usize];
        Err(error(if dependent {
            let owner = &fields[standing.iter().find(|(d, _)| *d == ordinal).map_or(0, |(_, o)| *o) as usize];
            format!("`{field}` of `{record}` borrows the heap contents of `{owner}` (`'self.{owner}`): it is not {what} while the record exists; take the record apart to change it (`let {record}(...) = value`)")
        } else {
            let by: Vec<String> = standing.iter().filter(|(_, o)| *o == ordinal).map(|(d, _)| format!("`{}`", fields[*d as usize])).collect();
            format!("`{field}` of `{record}` is borrowed by the record's own {} (`'self.{field}`): it is read only while the record exists, never {what}; take the record apart to change it (`let {record}(...) = value`)", by.join(", "))
        }))
    }
    /// A value read out of a place that passes through a `'self` field (`p.first`, `p.words`
    /// lent): it points into the record's own heap contents, so it borrows the record. A
    /// record in a local is lent on its path to that field; one behind a reference held in a
    /// local, what that reference borrows; one behind a reference parameter, that parameter.
    pub(super) fn standing_read(&mut self, place: &Place) {
        let loans = self.standing_loans(place);
        self.lend_again(&loans);
        self.carried.extend(loans);
    }
    /// What a place that passes through a `'self` field holds, beside what its root holds: the
    /// loans `standing_read` gives a value read out of it. None for any other place.
    pub(super) fn standing_loans(&mut self, place: &Place) -> Vec<u32> {
        let Some((level, _, _, true)) = self.standing_step(place) else { return Vec::new() };
        if place.pointer {
            if place.root >= self.parameters { return self.holds.get(&place.root).map(|held| held.loans.iter().map(|loan| loan & !UNIQUE).collect()).unwrap_or_default(); }
            return vec![place.root];
        }
        let fields: Option<Vec<u32>> = place.projections[..=level].iter().map(|p| match p { Projection::Field { ordinal } => Some(*ordinal), _ => None }).collect();
        vec![match fields { Some(path) => self.path_loan(place.identity, path), None => place.identity }]
    }
    /// A record with `'self` fields taken apart (`let Parsed(text, words) = p`): each name bound
    /// to a `'self` field borrows the heap contents of the name bound to the field it names.
    pub(super) fn standing_opened(&mut self, ty: Ty, bound: &[(u32, u32, String)]) {
        for (dependent, owner) in self.layouts.standing(ty).to_vec() {
            let Some((_, held, name)) = bound.iter().find(|(ordinal, _, _)| *ordinal == dependent) else { continue };
            let Some((_, owned, _)) = bound.iter().find(|(ordinal, _, _)| *ordinal == owner) else { continue };
            if !self.layouts.carries(self.locals[*held as usize].ty) { continue; }
            let heap = self.path_loan(*owned, vec![DEREF]);
            self.lend_again(&[heap]);
            let held_loans = self.holds.entry(*held).or_insert_with(|| Held::whole(Vec::new()));
            held_loans.loans.push(heap);
            if !self.opened_views.iter().any(|(_, local)| local == held) { self.opened_views.push((name.clone(), *held)); }
        }
    }
}

impl Checker<'_> {
    /// A value given to a `'self` field of a record literal by name moves into the record with
    /// the owner it borrows, and its loans become the record's: the name appears nowhere else in
    /// the statement, in the literal or around it (review of S1: a copied `&str` given twice,
    /// to a second owner's field, to a field that names no `'self`, or to a call beside the
    /// literal, kept reading the owner's heap after the record and its owner were gone).
    pub(super) fn standing_once(&self, stmt: &a::Statement) -> Result<()> {
        let mut statement = stmt.clone();
        let mut given: Vec<(String, std::ops::Range<usize>, String)> = Vec::new();
        let mut counts: BTreeMap<String, usize> = BTreeMap::new();
        statement.visit_exprs_mut(&mut |e| {
            match &e.kind {
                a::Expression::Name(name) => { *counts.entry(name.clone()).or_default() += 1; }
                // A generator's lowering builds its kept record where a step leaves, from the
                // names the step holds (parser/generator.rs): checked by `standing_literal`.
                a::Expression::Call(callee, args) => if let a::Expression::Name(record) = &callee.kind && !self.scope.contains_key(record) && !record.contains(crate::parser::generator::KEPT_RECORD) {
                    for (dependent, _) in self.layouts.standing_named(record) {
                        if let Some(arg) = args.get(*dependent as usize) && let a::Expression::Name(held) = &arg.kind && self.scope.contains_key(held) {
                            given.push((held.clone(), arg.span.clone(), record.split('@').next().unwrap_or(record).to_string()));
                        }
                    }
                },
                _ => {}
            }
            false
        });
        for (held, at, record) in given {
            if counts.get(&held).copied().unwrap_or(0) > 1 {
                return Err(Diagnostic::new("W0401", at, format!("`{held}` is given to a `'self` field of `{record}`, and is named again in this statement: a value that borrows an owner's heap contents moves into the record with its owner, once, and the record holds its loans from then on; name it nowhere else here")));
            }
        }
        Ok(())
    }
    /// A `!Move` place written whole: refused.
    /// A type as a `!Move` refusal names it: a type parameter of this function by its name.
    pub(super) fn moveless(&self, ty: Ty) -> String {
        match ty {
            Ty::Param { owner, index } if owner == self.definition => self.generics.get(index as usize).cloned().unwrap_or_else(|| "T".into()),
            _ => self.layouts.type_name(ty).ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "T".into()),
        }
    }
    pub(super) fn immovable_assigned(&self, ty: Ty) -> Diagnostic {
        let shown = self.moveless(ty);
        error(format!("a `{shown}` is `!Move`, and it is not assigned over: the one there would be moved out of its place, which something may point at. Change its fields, or make a new one in a place of its own (OWNERSHIP-DESIGN §8)"))
    }
    /// A `!Move` value used by value: refused, saying how it is reached instead.
    pub(super) fn immovable_moved(&self, name: &str, ty: Ty) -> Diagnostic {
        let shown = self.moveless(ty);
        let name = if name.starts_with('?') { "this value".to_string() } else { format!("`{name}`") };
        error(format!("{name} is a `{shown}`, which is `!Move`: it stays where it was made, so it is not passed, returned, stored, taken apart or assigned by value; lend it (`&`, `&mut`). A function that makes one gives `return {shown}(...)`, built in its caller's place (OWNERSHIP-DESIGN §8)"))
    }
}
