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
        let unique = method == "deref_mut";
        if !(unique || method == "deref") || !arguments.is_empty() { return Ok(None); }
        let a::Expression::Name(name) = &receiver.kind else { return Ok(None) };
        let Some(local) = self.scope.get(name).copied() else { return Ok(None) };
        let (owner, borrowed) = match local.ty {
            Ty::Borrow { pointee, .. } => (pointee.ty(), true),
            ty => (ty, false),
        };
        if !self.stable_deref(owner) { return Ok(None); }
        let boxed = matches!(owner, Ty::OwnedBox(_));
        // `x.deref_mut()` is what `for item in &mut x` walks (`elements_mut`).
        let method = if unique { "elements_mut" } else { "deref" };
        // The method is the standard library's, not one a program wrote under the name.
        if !boxed {
            let Some(owner) = self.layouts.nominal(owner).map(str::to_string) else { return Ok(None) };
            let key = crate::compiler::methods::name(&owner, method);
            if !self.signatures.get(&key).is_some_and(|sig| self.reach.packages.is_empty() || self.reach.standard(sig.module)) {
                return if unique { Err(error(format!("a `{}` lends what it keeps on the heap for reading only (`.deref()`)", owner.split('@').next().unwrap_or(&owner)))) } else { Ok(None) };
            }
        }
        let call = if boxed {
            let lent = if borrowed { (**receiver).clone() } else { a::Expr { kind: a::Expression::Unary(if unique { "&mut" } else { "&" }, receiver.clone()), span: receiver.span.clone() } };
            let function = a::Expr { kind: a::Expression::Field(Box::new(a::Expr { kind: a::Expression::Name("memory".into()), span: callee.span.clone() }), (if unique { "box_mut" } else { "box_ref" }).into()), span: callee.span.clone() };
            a::Expr { kind: a::Expression::Call(Box::new(function), vec![lent]), span: expr.span.clone() }
        } else {
            let named = a::Expr { kind: a::Expression::Call(Box::new(a::Expr { kind: a::Expression::Field(receiver.clone(), method.into()), span: callee.span.clone() }), Vec::new()), span: expr.span.clone() };
            let Some(written) = self.method_call(&named)? else { return Ok(None) };
            written
        };
        let mark = self.carried.len();
        let value = self.expr_inner(&call, expected)?;
        // Through a reference to a local that is itself such a value (`let text = &line`), it is
        // that local's heap contents: nothing else there has its type. And through one a generator
        // lends its body to a parameter it holds (check/generators.rs), the parameter's.
        if borrowed {
            if self.generator_held.contains(&local.id) { return self.heap_of(local.id, mark).map(|()| Some(value)); }
            let roots: BTreeSet<u32> = self.carried[mark..].iter().map(|loan| self.decode(*loan).0).filter(|root| *root >= self.parameters && self.locals[*root as usize].ty == owner).collect();
            for root in roots { self.heap_of(root, mark)?; }
            return Ok(Some(value));
        }
        self.heap_of(local.id, mark)?;
        Ok(Some(value))
    }
    /// Each loan carried past `mark` on the whole of a local that keeps its contents on the heap,
    /// made by its `deref`, is a loan on those.
    fn heap_of(&mut self, local: u32, mark: usize) -> Result<()> {
        let heap = self.path_loan(local, vec![DEREF]);
        let mut moved = Vec::new();
        // A value that holds references is lent as itself, apart from what they point at.
        let whole: Vec<bool> = self.carried[mark..].iter().map(|loan| { let (root, path) = self.decode(*loan); root == local && (path.is_empty() || path == [VIEW_ITSELF]) }).collect();
        for (loan, _) in self.carried[mark..].iter_mut().zip(whole).filter(|(_, whole)| *whole) { moved.push(*loan); *loan = heap | (*loan & UNIQUE); }
        self.release(&moved);
        self.lend_again(&moved.iter().map(|loan| heap | (loan & UNIQUE)).collect::<Vec<_>>());
        Ok(())
    }
    /// Whether a loan, shared or unique (`x.deref_mut()`), is on what `local` keeps on the heap,
    /// and nothing else of it.
    pub(super) fn in_heap(&self, loan: u32, local: u32) -> bool { self.decode(loan) == (local, &[DEREF][..]) }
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
        // A value lent through a `&mut` of this function (`let (left, right) =
        // all.split_at_mut(n)`) holds a loan on that name, so that it is not used meanwhile. One
        // never used again holds nothing any more, and that loan stands for nothing.
        for (dependent, _) in &standing {
            let Some(a::Expression::Name(name)) = args.get(*dependent as usize).map(|arg| &arg.kind) else { continue };
            let Some(local) = self.scope.get(name).copied() else { continue };
            self.ended_relent(local.id);
        }
        for owner in owners {
            let Some(arg) = args.get(owner as usize) else { continue };
            let a::Expression::Name(name) = &arg.kind else { continue };
            let Some(local) = self.scope.get(name).copied() else { continue };
            if matches!(local.ty, Ty::Borrow { .. }) || !self.kept(local.id) { continue; }
            // Kept in the record itself: nothing borrows it before it is there.
            if !self.stable_deref(local.ty) { continue; }
            let field = &fields[owner as usize];
            let dependents: Vec<(usize, &a::Expr)> = standing.iter().filter(|(_, o)| *o == owner).filter_map(|(d, _)| args.get(*d as usize).map(|a| (*d as usize, a))).collect();
            // A parameter that holds references holds its caller's as a loan on itself: they move with it.
            let holders: Vec<u32> = self.holds.iter().filter(|(holder, held)| **holder != local.id && held.loans.iter().any(|loan| self.overlaps(*loan, local.id))).map(|(holder, _)| *holder).collect();
            let mut count = (0, 0);
            for holder in &holders {
                let shown = self.local_name(*holder).map_or_else(|| "a value with no name".to_string(), |n| format!("`{n}`"));
                for loan in self.holds[holder].loans.iter().copied().filter(|loan| self.overlaps(*loan, local.id)) {
                    if !self.in_heap(loan, local.id) {
                        return Err(Diagnostic::new("W0401", arg.span.clone(), format!("`{name}` is moved into `{record}` while {shown} borrows `{name}` itself, not only what it keeps on the heap: a field of `{record}` may borrow `{field}`'s heap contents, which stay where they are when `{name}` moves, and nothing else of it. Borrow them with `{name}.deref()`")));
                    }
                    if loan & UNIQUE == 0 { count.0 += 1 } else { count.1 += 1 }
                }
                let moved_in = dependents.iter().any(|(_, a)| matches!(&a.kind, a::Expression::Name(n) if self.scope.get(n).is_some_and(|l| l.id == *holder)));
                if !moved_in {
                    let others: Vec<String> = dependents.iter().map(|(d, _)| format!("`{}`", fields[*d])).collect();
                    return Err(Diagnostic::new("W0401", arg.span.clone(), format!("`{name}` is moved into `{record}` while {shown} borrows its heap contents, and {shown} is not given to a field of `{record}` that names `'self.{field}` ({}): every value that borrows `{name}` moves into the record with it, or ends before", others.join(", "))));
                }
            }
            let (shared, unique) = self.related(local.id);
            if (shared, unique) != count || self.carried.iter().any(|loan| self.overlaps(*loan, local.id)) {
                // The lowering's own record (parser/generator.rs), which no source names.
                if record.contains(crate::parser::generator::KEPT_RECORD) {
                    let held: Vec<String> = dependents.iter().filter_map(|(_, a)| match &a.kind { a::Expression::Name(n) => Some(format!("`{n}`")), _ => None }).collect();
                    return Err(Diagnostic::new("W0401", arg.span.clone(), format!("the generator keeps `{name}` and {} (borrowing its heap contents) between steps, and on a way out of a step here `{name}` is still lent to something else as well (a `break` or `continue` leaving a loop that yields, for one): not built yet. Borrow `{name}.deref()` again after that loop, or keep the loop's `yield`s apart from its `break`", if held.is_empty() { "what borrows it".to_string() } else { held.join(", ") })));
                }
                return Err(Diagnostic::new("W0401", arg.span.clone(), format!("`{name}` is moved into `{record}` while it is lent elsewhere than to values given to the record's `'self.{field}` fields: end that loan first")));
            }
            for holder in holders {
                let ended: Vec<u32> = self.holds[&holder].loans.iter().copied().filter(|loan| self.in_heap(*loan, local.id)).collect();
                // Where this branch leaves for the loop around it, the paths that did not build the
                // record go on with the holder (`restore_jumped`).
                self.jump_given.push((holder, self.holds[&holder].clone()));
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
                if (self.layouts.properties(self.locals[holder as usize].ty).copy || matches!(self.locals[holder as usize].ty, Ty::Borrow { .. })) && !lowered { self.standing_copies.push(holder); }
            }
        }
        Ok(())
    }
    /// Whether a loan is on what a reference in a local points at (`&mut *r`, `r` given by name), which
    /// says only that the name is not used meanwhile. One on the name's own storage (`&r`) points
    /// into this function.
    pub(super) fn lent_through(&self, loan: u32) -> bool {
        let (root, path) = self.decode(loan);
        root >= self.parameters && path.first() != Some(&VIEW_ITSELF) && matches!(self.locals[root as usize].ty, Ty::Borrow { .. })
    }
    /// Ends each loan `holder` has on a `&mut` local that is in use nowhere any more.
    fn ended_relent(&mut self, holder: u32) {
        let Some(held) = self.holds.get(&holder) else { return };
        let ended: Vec<u32> = held.loans.iter().copied().filter(|loan| {
            let (root, _) = self.decode(*loan);
            root != holder && self.lent_through(*loan) && !self.holds.contains_key(&root)
        }).collect();
        if ended.is_empty() { return; }
        let held = self.holds.get_mut(&holder).expect("read");
        held.loans.retain(|loan| !ended.contains(loan));
        for position in held.positions.iter_mut().flatten() { position.retain(|loan| !ended.contains(loan)); }
        for variant in held.variants.iter_mut().flatten() { variant.retain(|loan| !ended.contains(loan)); }
        self.release(&ended);
    }
    /// A `&mut` local given by name to a `'self` field is lent on, as any is, which puts a loan on
    /// the local itself. Where the local gave its loans to this literal (`standing_literal`) it is
    /// used up here (`standing_settled`), and that loan ends. A parameter's stays: it stands for
    /// what the caller lent.
    pub(super) fn standing_given(&mut self, ty: Ty, args: &[a::Expr], mark: usize, each: &mut [super::loan_flow::Carries]) {
        let lowered = self.layouts.record_name(ty).is_some_and(|name| name.contains(crate::parser::generator::KEPT_RECORD));
        for (dependent, _) in self.layouts.standing(ty).to_vec() {
            let Some(a::Expression::Name(name)) = args.get(dependent as usize).map(|arg| &arg.kind) else { continue };
            let Some(local) = self.scope.get(name).copied() else { continue };
            if local.id < self.parameters || !matches!(local.ty, Ty::Borrow { mutable: true, .. }) || !(self.standing_copies.contains(&local.id) || lowered && self.jump_given.iter().any(|(given, _)| *given == local.id)) { continue; }
            let own: Vec<u32> = self.carried[mark..].iter().copied().filter(|loan| self.decode(*loan).0 == local.id).collect();
            let mut at = 0;
            let carried = std::mem::take(&mut self.carried);
            self.carried = carried.into_iter().filter(|loan| { at += 1; at <= mark || !own.contains(loan) }).collect();
            self.release(&own);
            each[dependent as usize].loans.retain(|loan| !own.contains(loan));
            each[dependent as usize].positions = None;
        }
    }
    /// After the values of such a literal are checked: a value given to a `'self` field carries
    /// no loan of its own (the record's loans are on its own field), unless the field names a
    /// lifetime or a type parameter of the record: what is left is then the holder's, as any
    /// field's is, held to the signature where the record leaves.
    pub(super) fn standing_values(&self, ty: Ty, args: &[a::Expr], each: &[Vec<u32>]) -> Result<()> {
        let standing = self.layouts.standing(ty);
        let fields: Vec<String> = self.layouts.get(ty).map(|r| r.fields.iter().map(|f| f.name.clone()).collect()).unwrap_or_default();
        let record = self.layouts.record_name(ty).unwrap_or_default().split('@').next().unwrap_or_default().to_string();
        for (dependent, owner) in standing {
            for (at, what) in [(*dependent, "borrows only the heap contents of"), (*owner, "is borrowed by a sibling: it owns what it holds and borrows nothing beside")] {
                // What a field others borrow holds is its holder's, as any field's.
                if at == *owner && !standing.iter().any(|(d, _)| d == owner) && self.layouts.get(ty).is_some_and(|r| self.layouts.lends(r.fields[at as usize].ty)) { continue; }
                if standing.iter().any(|(d, _)| *d == at) && self.layouts.standing_outer(ty, at) { continue; }
                let Some(loan) = each.get(at as usize).and_then(|loans| loans.first()) else { continue };
                let lent = self.local_name(self.decode(*loan & !UNIQUE).0).map_or_else(|| "a value".to_string(), |n| format!("`{n}`"));
                return Err(Diagnostic::new("W0401", args[at as usize].span.clone(), format!("the value given for `{}` borrows {lent}: the field `{}` of `{record}` {what} `{}`, given in the same literal (`{}.deref()`)", fields[at as usize], fields[at as usize], fields[*owner as usize], fields[*owner as usize])));
            }
        }
        Ok(())
    }
    /// Whether `place` is a `'self` field of a `!Move` record that borrows a sibling kept in the
    /// record itself. No value made before the record can borrow that, so the field is made
    /// empty and assigned (`c.at = Some(&c.value)`, `standing_tied`).
    pub(super) fn standing_inline(&self, place: &Place) -> bool {
        let properties = self.layouts.properties(place.ty);
        if !self.layouts.any_immovable() || !properties.copy && !(self.layouts.lends_unique(place.ty) && properties.implicit_discard) { return false; }
        let Some((level, ty, _, true)) = self.standing_steps(place).pop() else { return false };
        if level + 1 != place.projections.len() || !self.layouts.immovable_type(ty) { return false; }
        let fields: Vec<Ty> = self.layouts.get(ty).map(|r| r.fields.iter().map(|f| f.ty).collect()).unwrap_or_default();
        // (A sibling that keeps its contents on the heap may be borrowed there or in the record:
        // neither place changes.)
        !fields.is_empty()
    }
    /// What such a field is given borrows the sibling it names, of the same record, and nothing
    /// else: shared, or uniquely where the field's type says `&mut`. The record stays where it is
    /// and that sibling is not written while the field may hold this, so the loans are the
    /// record's own from here: what is read out of the field borrows the record.
    ///
    /// Where the sibling may be written through one of the fields that borrow it, nothing else
    /// may borrow it beside that one: no value in use still does, which would have kept the
    /// loans just given up, and each other such field was given `None` right before.
    pub(super) fn standing_tied(&mut self, place: &Place, mark: usize) -> Result<()> {
        // A loan on a reference nothing uses any more stands for nothing: what that borrowed is
        // listed beside it.
        let ended = |this: &Self, loan: u32| { let root = this.decode(loan).0; root != place.root && this.lent_through(loan) && !this.holds.contains_key(&root) };
        let given = self.carried.split_off(mark);
        let (over, given): (Vec<u32>, Vec<u32>) = given.into_iter().partition(|loan| ended(self, *loan));
        self.release(&over);
        self.carried.extend(given);
        let Some((_, ty, ordinal, _)) = self.standing_steps(place).pop() else { return Ok(()) };
        let at = self.loan_id(place);
        let (root, path) = { let (root, path) = self.decode(at); (root, path.to_vec()) };
        let within = path.len().saturating_sub(1);
        let unique = self.layouts.lends_unique(place.ty);
        let owners: Vec<u32> = self.layouts.standing(ty).iter().filter(|(d, _)| *d == ordinal).map(|(_, o)| *o).collect();
        for loan in &self.carried[mark..] {
            let (of, reached) = self.decode(*loan);
            let own = path.last() == Some(&ordinal) && of == root && reached.len() > within && reached[..within] == path[..within] && owners.contains(&reached[within]);
            if !own {
                let fields = &self.layouts.get(ty).expect("a record").fields;
                let named: Vec<String> = owners.iter().map(|o| format!("`{}`", fields[*o as usize].name)).collect();
                return Err(error(format!("`{}` borrows {} of its own record and nothing else: a reference given to it is made from that field of the same value (`c.{} = Some({}c.{})`)", fields[ordinal as usize].name, named.join(" or "), fields[ordinal as usize].name, if unique { "&mut " } else { "&" }, fields[owners[0] as usize].name)));
            }
        }
        let own = self.carried.split_off(mark);
        self.release(&own);
        // (`Some(&*r)` of a `&mut` is shared, and what `r` borrowed is borrowed by `r` too.)
        let written = owners.iter().any(|owner| self.standing_unique(ty, *owner).is_some());
        if own.is_empty() || !written && own.iter().all(|loan| loan & UNIQUE == 0) { return Ok(()); }
        let level = place.projections.len() - 1;
        let fields = &self.layouts.get(ty).expect("a record").fields;
        for (beside, owner) in self.layouts.standing(ty) {
            if *beside == ordinal || !owners.contains(owner) || !unique && !self.layouts.lends_unique(fields[*beside as usize].ty) || self.emptied_field(place, level, *beside) { continue; }
            let (name, beside, owner) = (&fields[ordinal as usize].name, &fields[*beside as usize].name, &fields[*owner as usize].name);
            return Err(error(format!("`{name}` and `{beside}` both borrow `{owner}`, and one of them may write it: `{name}` is given a reference only right after `c.{beside} = None`")));
        }
        let holders = self.holds.iter().filter(|(holder, _)| **holder != place.root).map(|(holder, held)| (*holder, &held.loans)).chain(std::iter::once((u32::MAX, &self.carried)));
        for (holder, loans) in holders {
            if !loans.iter().any(|loan| own.iter().any(|given| self.overlaps(*loan & !UNIQUE, *given & !UNIQUE))) { continue; }
            let name = self.local_name(holder).map_or_else(|| "another value in use".to_string(), |name| format!("`{name}`"));
            return Err(error(format!("{name} still borrows what `{}` is given here, and the record holds it alone from now on, since it may be written through there: use it before", fields[ordinal as usize].name)));
        }
        Ok(())
    }
    /// `c.at = None`, of a `!Move` record: until something else runs, nothing in the record borrows
    /// what `at` did, so the next statement may give that sibling a new value
    /// (`standing_write`). Not where another statement stands between, or the next one names `c`
    /// again (`emptied_for`).
    pub(super) fn standing_emptied(&mut self, target: &a::Expr, place: &Place, none: bool) {
        if !none { return; }
        let mut root = target;
        while let a::Expression::Field(inner, _) | a::Expression::Unary("*", inner) = &root.kind { root = inner; }
        let a::Expression::Name(name) = &root.kind else { return };
        let path: Option<Vec<u32>> = place.projections.iter().map(|p| match p { Projection::Field { ordinal } => Some(*ordinal), _ => None }).collect();
        if let Some(path) = path { self.emptied.push((name.clone(), place.identity, path)); }
    }
    /// Before a statement of a block: the fields the ones just before it emptied stay empty while
    /// it runs only where it is another such, or names their record once, for the sibling it
    /// writes. (Anything that could fill one again reaches the record by that name: a reference
    /// taken from it earlier and still in use would have refused the emptying.)
    pub(super) fn emptied_for(&mut self, before: Option<&a::Statement>, stmt: &a::Statement) {
        if self.emptied.is_empty() { return; }
        // Fields of a name and nothing worked out (`f(c).at = None` runs `f`).
        fn plain(e: &a::Expr) -> bool { match &e.kind { a::Expression::Name(_) => true, a::Expression::Field(inner, _) | a::Expression::Unary("*", inner) => plain(inner), _ => false } }
        let empties = |s: &a::Statement| matches!(s, a::Statement::Assign { target, operation, value } if *operation == "=" && plain(target) && matches!(&value.kind, a::Expression::Name(n) if n == "None"));
        if !before.is_some_and(empties) { self.emptied.clear(); return; }
        if empties(stmt) { return; }
        // `c.at = Some(&c.value)`: nothing runs but the store.
        fn inert(e: &a::Expr) -> bool {
            match &e.kind {
                a::Expression::Name(_) | a::Expression::Integer(_) | a::Expression::Bool(_) => true,
                a::Expression::Field(inner, _) | a::Expression::Unary("*" | "&" | "&mut", inner) => inert(inner),
                a::Expression::Call(callee, args) => matches!(&callee.kind, a::Expression::Name(n) if n == "Some") && args.iter().all(inert),
                _ => false,
            }
        }
        if matches!(stmt, a::Statement::Assign { target, value, .. } if plain(target) && inert(value)) { return; }
        let mut names: BTreeMap<String, usize> = BTreeMap::new();
        stmt.clone().visit_exprs_mut(&mut |e| { if let a::Expression::Name(n) = &e.kind { *names.entry(n.clone()).or_default() += 1; } false });
        let inside = matches!(stmt, a::Statement::If { .. } | a::Statement::While { .. } | a::Statement::For { .. } | a::Statement::Match { .. } | a::Statement::Using { .. } | a::Statement::Block(_) | a::Statement::Guard { .. } | a::Statement::Choose { .. });
        self.emptied.retain(|(name, _, _)| !inside && names.get(name) == Some(&1));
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
    /// Each step of `place` that reaches a `'self` field, or one others borrow: its level, the
    /// record type, the ordinal and whether it is a `'self` field, the outermost first. A `!Move`
    /// record may be a field of another, so there may be several, and each has its own rule.
    pub(super) fn standing_steps(&self, place: &Place) -> Vec<(usize, Ty, u32, bool)> {
        let mut steps = Vec::new();
        if !self.layouts.any_standing { return steps; }
        let mut ty = match place.root_ty { Ty::Borrow { pointee, .. } => pointee.ty(), ty => ty };
        for (level, projection) in place.projections.iter().enumerate() {
            let Some(layout) = self.layouts.get(ty) else { break };
            if let Projection::Field { ordinal } = projection {
                let standing = self.layouts.standing(ty);
                if standing.iter().any(|(d, _)| d == ordinal) { steps.push((level, ty, *ordinal, true)); }
                else if standing.iter().any(|(_, o)| o == ordinal) { steps.push((level, ty, *ordinal, false)); }
            }
            ty = match projection { Projection::Field { ordinal } => layout.fields[*ordinal as usize].ty, Projection::Index { .. } => layout.fields[0].ty };
        }
        steps
    }
    /// The outermost `'self` field the place passes through. What is inside it borrows that record.
    fn standing_through(&self, place: &Place) -> Option<(usize, Ty, u32)> {
        self.standing_steps(place).into_iter().find(|(.., dependent)| *dependent).map(|(level, ty, ordinal, _)| (level, ty, ordinal))
    }
    /// The field that borrows `ordinal` of `ty` uniquely (`&'self.items mut [T]`), if one does:
    /// while the record exists its owner is reached through that field alone.
    pub(super) fn standing_unique(&self, ty: Ty, ordinal: u32) -> Option<u32> {
        let fields = &self.layouts.get(ty)?.fields;
        self.layouts.standing(ty).iter().find(|(d, o)| *o == ordinal && self.layouts.lends_unique(fields[*d as usize].ty)).map(|(d, _)| *d)
    }
    /// Whether a loan path by fields passes through a `'self` field of a value of type `ty`.
    pub(super) fn standing_path(&self, mut ty: Ty, path: &[u32]) -> bool {
        if !self.layouts.any_standing { return false; }
        for step in path {
            if self.layouts.standing(ty).iter().any(|(d, _)| d == step) { return true; }
            let Some(field) = self.layouts.get(ty).and_then(|r| r.fields.get(*step as usize)) else { return false };
            ty = field.ty;
        }
        false
    }
    /// Whether the place reaches `ordinal` of a `!Move` record of type `ty`, at `level` of its
    /// steps, and every field that borrows that one was just given `None`.
    fn emptied_around(&self, place: &Place, level: usize, ty: Ty, ordinal: u32) -> bool {
        if !self.layouts.immovable_type(ty) || self.emptied.is_empty() { return false; }
        let path: Option<Vec<u32>> = place.projections[..level].iter().map(|p| match p { Projection::Field { ordinal } => Some(*ordinal), _ => None }).collect();
        path.is_some() && self.layouts.standing(ty).iter().filter(|(_, o)| *o == ordinal).all(|(d, _)| self.emptied_field(place, level, *d))
    }
    /// Whether `field` of the record the place is in, at `level` of its steps, was just given `None`.
    fn emptied_field(&self, place: &Place, level: usize, field: u32) -> bool {
        let path: Option<Vec<u32>> = place.projections[..level].iter().map(|p| match p { Projection::Field { ordinal } => Some(*ordinal), _ => None }).collect();
        path.is_some_and(|path| self.emptied.iter().any(|(_, identity, at)| *identity == place.identity && at.split_last() == Some((&field, path.as_slice()))))
    }
    /// Whether nothing in the record at `place`, of type `ty`, may write its field `ordinal`: each
    /// field that borrows it uniquely was just given `None`.
    pub(super) fn standing_free(&self, place: &Place, ty: Ty, ordinal: u32) -> bool {
        if self.standing_taking { return true; }
        let fields = &self.layouts.get(ty).expect("a record").fields;
        self.layouts.immovable_type(ty) && self.layouts.standing(ty).iter().filter(|(d, o)| *o == ordinal && self.layouts.lends_unique(fields[*d as usize].ty))
            .all(|(d, _)| self.emptied_field(place, place.projections.len(), *d))
    }
    /// `memory.exchange(&mut c.at, &mut held)` of a field that borrows a sibling kept in its
    /// `!Move` record: what comes out borrows that sibling as a reference made from it now would,
    /// and what goes in is held to what an assignment to the field is (`standing_tied`). This is
    /// how a `&mut` is taken out of such a field, since it is never copied.
    pub(super) fn standing_exchange(&mut self, left: &a::Expr, right: &a::Expr) -> Result<Option<Expr>> {
        if !self.layouts.any_immovable() || self.modelled() { return Ok(None); }
        let (a::Expression::Unary("&mut", target), a::Expression::Unary("&mut", held)) = (&left.kind, &right.kind) else { return Ok(None) };
        let (a::Expression::Field(record, _), a::Expression::Name(name)) = (&target.kind, &held.kind) else { return Ok(None) };
        if !Self::place_syntax(target) { return Ok(None); }
        let Some(local) = self.scope.get(name).copied() else { return Ok(None) };
        let place = self.place(target)?;
        if !self.standing_inline(&place) { return Ok(None); }
        let other = self.place(held)?;
        if other.ty != place.ty { return Err(error("memory.exchange takes two values of one type")); }
        if !place.mutable || !other.mutable { return Err(error("memory.exchange needs two values that can change: a `let mut`, or what a `&mut` reference points at")); }
        if local.id < self.parameters { return Err(error("what a field that borrows its own record holds is exchanged with a `let mut` of this function")); }
        self.standing_borrowed(&place)?;
        for one in [&place, &other] {
            let id = self.loan_id(one);
            self.access(id, true)?;
            self.available(one)?;
        }
        // What goes in: the local gives up what it held.
        let mark = self.carried.len();
        let given = self.holds.remove(&local.id).map(|held| held.loans).unwrap_or_default();
        self.carried.extend(given);
        self.standing_tied(&place, mark)?;
        // What comes out.
        let Some((_, ty, ordinal, _)) = self.standing_steps(&place).pop() else { return Ok(None) };
        let lend = if self.layouts.lends_unique(place.ty) { "&mut" } else { "&" };
        let owners: Vec<String> = self.layouts.standing(ty).iter().filter(|(d, _)| *d == ordinal).map(|(_, o)| self.layouts.get(ty).expect("a record").fields[*o as usize].name.clone()).collect();
        for owner in owners {
            let sibling = a::Expr { kind: a::Expression::Field(record.clone(), owner), span: target.span.clone() };
            let was = std::mem::replace(&mut self.standing_taking, true);
            let lent = self.expr(&a::Expr { kind: a::Expression::Unary(lend, Box::new(sibling)), span: target.span.clone() });
            self.standing_taking = was;
            lent?;
        }
        let taken = self.carried.split_off(mark);
        self.holds.insert(local.id, Held::whole(taken));
        self.joins += 1;
        Ok(Some(Expr { ty: Ty::Unit, kind: Value::Exchange(place, Box::new(other)) }))
    }
    /// A `'self` field that is given a new value (`standing_inline`) and that another borrows in
    /// its turn, or that is in a record another field borrows: as any field others borrow, only
    /// where those were just given `None`.
    pub(super) fn standing_borrowed(&self, place: &Place) -> Result<()> {
        for (level, ty, ordinal, _) in self.standing_steps(place) {
            if !self.layouts.standing(ty).iter().any(|(_, o)| *o == ordinal) || self.emptied_around(place, level, ty, ordinal) { continue; }
            let fields = &self.layouts.get(ty).expect("a record").fields;
            let empty: Vec<String> = self.layouts.standing(ty).iter().filter(|(_, o)| *o == ordinal).map(|(d, _)| format!("`c.{} = None`", fields[*d as usize].name)).collect();
            return Err(error(format!("`{}` is borrowed by a field of its own record: it is written only in the statement right after {}, which names the record nowhere else, so that nothing borrows it", fields[ordinal as usize].name, empty.join(" and "))));
        }
        Ok(())
    }
    /// A write into, a `&mut` lend of, or a move out of a place: refused where it reaches a
    /// `'self` field or a field others borrow. Moving or replacing the whole record is not.
    pub(super) fn standing_write(&self, place: &Place, what: &str) -> Result<()> {
        if self.standing_taking { return Ok(()); }
        for step in self.standing_steps(place) { self.standing_write_step(place, step, what)?; }
        Ok(())
    }
    fn standing_write_step(&self, place: &Place, (level, ty, ordinal, dependent): (usize, Ty, u32, bool), what: &str) -> Result<()> {
        if !dependent && self.emptied_around(place, level, ty, ordinal) { return Ok(()); }
        // A part of a `'self` field that holds no reference (a cursor's index): nothing written
        // there borrows anything. A field others borrow is never written, in any part.
        let lent_on = dependent && self.layouts.standing(ty).iter().any(|(_, o)| *o == ordinal);
        if dependent && !self.layouts.carries(place.ty) && self.layouts.properties(place.ty).copy && (!lent_on || self.emptied_around(place, level, ty, ordinal)) { return Ok(()); }
        let record = self.layouts.record_name(ty).unwrap_or_default().split('@').next().unwrap_or_default().to_string();
        let fields: Vec<String> = self.layouts.get(ty).map(|r| r.fields.iter().map(|f| f.name.clone()).collect()).unwrap_or_default();
        let standing = self.layouts.standing(ty);
        let field = &fields[ordinal as usize];
        Err(error(if dependent {
            let owner = &fields[standing.iter().find(|(d, _)| *d == ordinal).map_or(0, |(_, o)| *o) as usize];
            if self.layouts.immovable_type(ty) {
                return Err(error(format!("`{field}` of `{record}` borrows `{owner}` of the same value (`'self.{owner}`): it is not {what}, which could put a reference to something else in it. Give it a new value (`c.{field} = ...`), or take the one it holds out (`memory.exchange(&mut c.{field}, &mut held)`)")));
            }
            format!("`{field}` of `{record}` borrows the heap contents of `{owner}` (`'self.{owner}`): it is not {what} while the record exists; take the record apart to change it (`let {record}(...) = value`)")
        } else {
            let by: Vec<String> = standing.iter().filter(|(_, o)| *o == ordinal).map(|(d, _)| format!("`{}`", fields[*d as usize])).collect();
            if self.layouts.immovable_type(ty) {
                let empty: Vec<String> = standing.iter().filter(|(_, o)| *o == ordinal).map(|(d, _)| format!("`c.{} = None`", fields[*d as usize])).collect();
                return Err(error(format!("`{field}` of `{record}` is borrowed by the record's own {} (`'self.{field}`): it is {what} only in the statement right after {}, which names the record nowhere else, so that nothing borrows it", by.join(", "), empty.join(" and "))));
            }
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
    /// Whether the place is in a field that borrows siblings of its own record, shared, and
    /// nothing from outside it.
    pub(super) fn standing_alone(&self, place: &Place) -> bool {
        matches!(self.standing_through(place), Some((level, ty, ordinal))
            if !self.layouts.standing_outer(ty, ordinal) && !self.layouts.lends_unique(place.ty)
                && place.projections[..level].iter().all(|p| matches!(p, Projection::Field { .. })))
    }
    /// What a place that passes through a `'self` field holds, beside what its root holds: the
    /// loans `standing_read` gives a value read out of it. None for any other place.
    pub(super) fn standing_loans(&mut self, place: &Place) -> Vec<u32> {
        let Some((level, ty, ordinal)) = self.standing_through(place) else { return Vec::new() };
        if place.pointer {
            // What a reference held in a local borrows; and of a `&mut`, the local too, as any
            // reborrow through it: the record is not changed through that name meanwhile.
            let local = place.root >= self.parameters;
            let mut loans: Vec<u32> = if local { self.holds.get(&place.root).map(|held| held.loans.iter().map(|loan| loan & !UNIQUE).collect()).unwrap_or_default() } else { Vec::new() };
            if local && !matches!(self.locals[place.root as usize].ty, Ty::Borrow { mutable: true, .. }) { return loans; }
            // Of the record it points at, the fields it names: another field may still be
            // written. One that borrows uniquely keeps the whole record lent.
            let path: Option<Vec<u32>> = place.projections[..level].iter().map(|p| match p { Projection::Field { ordinal } => Some(*ordinal), _ => None }).collect();
            match path.filter(|_| !self.layouts.lends_unique(place.ty)) {
                Some(path) => {
                    let owners: Vec<u32> = self.layouts.standing(ty).iter().filter(|(d, _)| *d == ordinal).map(|(_, o)| *o).collect();
                    loans.extend(owners.into_iter().map(|owner| self.path_loan(place.identity, path.iter().copied().chain([owner]).collect())));
                }
                None => loans.push(place.root),
            }
            return loans;
        }
        let fields: Option<Vec<u32>> = place.projections[..=level].iter().map(|p| match p { Projection::Field { ordinal } => Some(*ordinal), _ => None }).collect();
        vec![match fields { Some(path) => self.path_loan(place.identity, path), None if place.identity == place.root => self.path_loan(place.root, vec![VIEW_ITSELF]), None => place.identity }]
    }
    /// Whether another value borrows this local's heap contents.
    pub(super) fn heap_lent(&self, local: u32) -> bool {
        self.holds.iter().any(|(holder, held)| *holder != local && held.loans.iter().any(|loan| { let (root, path) = self.decode(*loan & !UNIQUE); root == local && path.first() == Some(&DEREF) }))
    }
    /// A record with `'self` fields taken apart (`let Parsed(text, words) = p`): each name bound
    /// to a `'self` field borrows the heap contents of the name bound to the field it names.
    pub(super) fn standing_opened(&mut self, ty: Ty, bound: &[(u32, u32, String)]) {
        for (dependent, owner) in self.layouts.standing(ty).to_vec() {
            let Some((_, held, name)) = bound.iter().find(|(ordinal, _, _)| *ordinal == dependent) else { continue };
            let Some((_, owned, _)) = bound.iter().find(|(ordinal, _, _)| *ordinal == owner) else { continue };
            if !self.layouts.carries(self.locals[*held as usize].ty) { continue; }
            let heap = self.path_loan(*owned, vec![DEREF]) | if self.layouts.lends_unique(self.locals[*held as usize].ty) { UNIQUE } else { 0 };
            self.lend_again(&[heap]);
            let held_loans = self.holds.entry(*held).or_insert_with(|| Held::whole(Vec::new()));
            held_loans.loans.push(heap);
            // At which of its type's lifetimes is not told apart.
            for position in held_loans.positions.iter_mut().flatten() { position.push(heap); }
            for variant in held_loans.variants.iter_mut().flatten() { variant.push(heap); }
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
