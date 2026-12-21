//! A `gen fn` that keeps a value other than a number between steps is lowered once its body is
//! checked (parser/generator.rs `Lowering::Checked`). Its body, as written, is checked first as a
//! function of its own (`generator::shadow`), and this notes what the lowering needs: at each
//! place a step may begin, which of the body's locals are in scope and whether each owner is
//! held there; and at each `yield`, that no reference kept across it points into what the
//! generator holds itself, which moves with it.
use super::*;
use crate::parser::generator::{ITEM, MARK, STEP};

/// What checking the deferred generators' bodies found: the places, by number, and each body's
/// refusal, by the body's name.
#[derive(Default)]
pub(in crate::compiler) struct Collected {
    pub(in crate::compiler) facts: a::GeneratorFacts,
    pub(in crate::compiler) dependents: a::GeneratorDependents,
    /// Each local that borrows what the generator keeps itself (`GeneratorFound`), and the
    /// places just after a `yield`.
    pub(in crate::compiler) inline: BTreeMap<u32, Vec<(String, String)>>,
    pub(in crate::compiler) after: BTreeSet<u32>,
    /// Those of them that may write it (`&mut pair.left`).
    pub(in crate::compiler) unique: BTreeMap<u32, BTreeSet<String>>,
    /// Those that borrow, and nothing the generator keeps itself.
    pub(in crate::compiler) apart: BTreeMap<u32, BTreeSet<String>>,
    /// Each local's type, at the first place it is in scope at.
    pub(in crate::compiler) types: BTreeMap<u32, Vec<(String, a::Type)>>,
    pub(in crate::compiler) refused: BTreeMap<String, Diagnostic>,
    /// What closures ask of the variables they capture (`captures`): asked for, and told. With
    /// any asked for, the bodies that make those closures are checked, and no generator's.
    asked: Vec<crate::parser::closure::Asked>,
    told: Vec<(crate::parser::closure::Asked, Option<a::Type>)>,
    /// The types told that no source can write.
    hidden: Vec<crate::compiler::semantic_types::Hidden>,
}
thread_local! {
    static COLLECTING: std::cell::RefCell<Option<Collected>> = const { std::cell::RefCell::new(None) };
}

/// Checks the program's deferred generator bodies (the functions named `Record#body`), and only
/// them, noting what `Collected` holds.
pub(in crate::compiler) fn collect(program: &a::Program) -> (Collected, Result<()>) {
    COLLECTING.with(|c| *c.borrow_mut() = Some(Collected::default()));
    let result = super::program(program).map(|_| ());
    let collected = COLLECTING.with(|c| c.borrow_mut().take()).unwrap_or_default();
    (collected, result)
}
/// The type of each captured variable a closure asked for (parser/closure.rs, `Asking`), read
/// where the closure is made, with the type parameters that stand for what no source can write,
/// and what checking the functions that make them found. None: the type has no spelling. One not answered is of a closure the check did not reach.
pub(in crate::compiler) fn captures(program: &a::Program, asked: Vec<crate::parser::closure::Asked>) -> (Vec<(crate::parser::closure::Asked, Option<a::Type>)>, Vec<crate::parser::closure::Parameter>, Result<()>) {
    COLLECTING.with(|c| *c.borrow_mut() = Some(Collected { asked, ..Collected::default() }));
    let result = super::program(program).map(|_| ());
    let found = COLLECTING.with(|c| c.borrow_mut().take()).unwrap_or_default();
    (found.told, found.hidden.into_iter().map(|h| (h.name, h.any, h.bounds)).collect(), result)
}
/// The closure a record is of, by where it starts.
fn closure_at(name: &str) -> Option<usize> { name.strip_prefix("Closure#")?.parse().ok() }
/// The requested closure's result can itself be open. An explicitly
/// unit-valued closure still has an ordinary, known result.
pub(super) fn requested(owner: &str) -> Option<bool> {
    let at = closure_at(owner)?;
    COLLECTING.with(|state| state.borrow().as_ref()?.asked.iter()
        .rev().find(|a| a.closure == at).map(|a| a.open_result))
}
/// Whether this function's body is one being collected from. `opaque`: its result is an `impl
/// Trait`, whose type a caller of it needs, and only its body gives.
pub(super) fn wanted(f: &a::Function, opaque: bool) -> bool {
    COLLECTING.with(|c| {
        let c = c.borrow();
        let Some(c) = c.as_ref() else { return true };
        if c.asked.is_empty() { return f.name.contains(crate::parser::generator::BODY); }
        let mut makes = opaque;
        for statement in &f.body {
            statement.clone().visit_exprs_mut(&mut |e| { e.visit_mut(&mut |e| {
                if let a::Expression::Name(n) = &e.kind && let Some(at) = closure_at(n) && c.asked.iter().any(|a| a.closure == at) { makes = true; }
                false
            }); true });
        }
        makes
    })
}
/// Whether only deferred generator bodies are being checked.
pub(super) fn collecting() -> bool { COLLECTING.with(|c| c.borrow().is_some()) }
/// A body's refusal, kept by its name.
pub(super) fn refused(name: &str, refusal: &Diagnostic) {
    COLLECTING.with(|c| if let Some(c) = c.borrow_mut().as_mut() { c.refused.entry(name.to_string()).or_insert_with(|| refusal.clone()); });
}

impl Checker<'_> {
    /// The closure `name` is made here: tells the types of what it asked for.
    pub(super) fn captured_types(&mut self, name: &str) {
        let Some(at) = closure_at(name) else { return };
        COLLECTING.with(|c| {
            let mut c = c.borrow_mut();
            let Some(c) = c.as_mut() else { return };
            for asked in c.asked.clone().iter().filter(|a| a.closure == at) {
                if c.told.iter().any(|(t, _)| t.closure == at && t.name == asked.name) { continue; }
                let Some(local) = self.scope.get(&asked.name) else { continue };
                c.told.push((asked.clone(), self.layouts.spelled(local.ty, &self.generics, &mut c.hidden, 0)));
            }
        });
    }
    /// `MARK`: each local of the body in scope here, and whether it is held. A number is a copy:
    /// one the lowering keeps in the record as written is not asked for, but one whose type is
    /// written another way (`type Count = U64`) is kept as any other copy. A place checked more
    /// than once (a loop's body, read to a fixed point) keeps what every reading found: an owner
    /// held on one and not another is held on some paths.
    pub(super) fn generator_place(&mut self, name: &str) -> Result<()> {
        let mark: u32 = name[MARK.len()..].parse().map_err(|_| error("a generator's place has a number"))?;
        let mut found = Vec::new();
        let mut borrowing = Vec::new();
        let mut inline = Vec::new();
        let mut unique = BTreeSet::new();
        let mut apart = BTreeSet::new();
        for (name, local) in &self.scope {
            if name.contains('#') || local.id < self.parameters { continue; }
            let copied = self.layouts.properties(local.ty).copy || matches!(local.ty, Ty::Borrow { .. });
            let kept = if copied { a::Kept::Copied } else {
                match self.flow.held(local.id) {
                    Some(true) if self.layouts.lends(local.ty) => a::Kept::Lending,
                    Some(true) => a::Kept::Held,
                    Some(false) => a::Kept::Gone,
                    None => a::Kept::Maybe,
                }
            };
            found.push((name.clone(), kept));
            // What it borrows of an owner local's heap contents (`text.deref()`): the lowering
            // keeps it beside that owner, in a record that borrows its own field (§8, case 2).
            for owner in self.heap_owners(local.id) {
                if let Some(owner) = self.named_owner(owner) { borrowing.push((name.clone(), Some(owner))); }
            }
            // And what it borrows where the generator keeps it itself (`&pair.left`).
            for owner in self.inline_owners(local.id) {
                if let Some(owner) = self.named_owner(owner) { inline.push((name.clone(), owner)); }
            }
            if self.layouts.lends_unique(local.ty) && self.kept_inline(local.ty) { unique.insert(name.clone()); }
            if self.holds.get(&local.id).is_some_and(|held| !held.loans.is_empty()) && !inline.iter().any(|(n, _)| n == name) && !borrowing.iter().any(|(n, _)| n == name) { apart.insert(name.clone()); }
            if borrowing.iter().any(|(n, _)| n == name) && self.borrows_outside(local.id) { borrowing.push((name.clone(), None)); }
        }
        COLLECTING.with(|c| {
            let mut c = c.borrow_mut();
            let Some(c) = c.as_mut() else { return };
            // A place read more than once keeps every pair any reading found.
            let pairs = c.dependents.entry(mark).or_default();
            for pair in borrowing { if !pairs.contains(&pair) { pairs.push(pair); } }
            if !inline.is_empty() {
                let pairs = c.inline.entry(mark).or_default();
                for pair in inline { if !pairs.contains(&pair) { pairs.push(pair); } }
            }
            if !apart.is_empty() { c.apart.entry(mark).or_default().extend(apart); }
            if !unique.is_empty() { c.unique.entry(mark).or_default().extend(unique); }
            // A type no source can write is found missing where the local is kept.
            for (name, _) in &found {
                if c.types.range(self.first_place..).any(|(_, t)| t.iter().any(|(n, _)| n == name)) { continue; }
                let Some(local) = self.scope.get(name) else { continue };
                let mut hidden = Vec::new();
                if let Some(ty) = self.layouts.spelled(local.ty, &self.generics, &mut hidden, 0).filter(|_| hidden.is_empty()) { c.types.entry(mark).or_default().push((name.clone(), ty)); }
            }
            let known = c.facts.entry(mark).or_default();
            for (name, kept) in found {
                match known.iter_mut().find(|(n, _)| *n == name) {
                    Some((_, was)) if *was != kept => *was = if *was == a::Kept::Copied || kept == a::Kept::Copied { a::Kept::Copied } else { a::Kept::Maybe },
                    Some(_) => {}
                    None => known.push((name, kept)),
                }
            }
        });
        Ok(())
    }
    /// `HOLDS`: the parameters the generator holds by value, each lent to the body checked as
    /// written: what one keeps on the heap is borrowed as an owner local's is (`deref_call`).
    pub(super) fn generator_holds(&mut self, name: &str) {
        let held: Vec<&str> = name[crate::parser::generator::HOLDS.len()..].split(',').collect();
        self.generator_held = self.parameter_names.iter().enumerate().filter(|(_, n)| held.contains(&n.as_str())).map(|(p, _)| p as u32).collect();
        self.first_place = COLLECTING.with(|c| c.borrow().as_ref().and_then(|c| c.facts.last_key_value().map(|(at, _)| at + 1)).unwrap_or(0));
    }
    /// The name of an owner local of the body, or of a parameter the generator holds by value.
    fn named_owner(&self, owner: u32) -> Option<String> {
        if self.generator_held.contains(&owner) { return self.parameter_names.get(owner as usize).cloned(); }
        self.local_names.get(&owner).filter(|n| !n.contains(['#', '?'])).cloned()
    }
    /// Whether a local borrows something besides its owners' heap contents.
    fn borrows_outside(&self, local: u32) -> bool {
        let heap = self.heap_owners(local);
        self.holds.get(&local).is_some_and(|held| held.loans.iter().any(|loan| { let root = self.decode(*loan).0; root != local && !heap.contains(&root) }))
    }
    /// `STEP`: the value is checked as an item, and handed out. A local kept past this point
    /// that holds a reference into a local of the body, or into a parameter the generator holds
    /// by value, would point into the generator, which moves: refused. One that borrows only
    /// what an owner local of a `StableDeref` type keeps on the heap (`text.deref()`) points at
    /// an allocation that stays where it is when the generator moves, and the owner is held
    /// still as long as the loan lives: the lowering keeps the two in one record that borrows
    /// its own field (OWNERSHIP-DESIGN §8, case 2). What it borrows from outside the generator,
    /// through a `&` parameter, stays lent while the generator is in use.
    pub(super) fn generator_step(&mut self, name: &str, value: &a::Expr) -> Result<Vec<Stmt>> {
        let Some(item) = self.scope.get(ITEM).copied() else { return Err(error("a generator's item has a type")) };
        let mut checked = self.expect(value, item.ty)?;
        // What the item borrows goes with it; where it may point is checked where the generator is lowered.
        let given = std::mem::take(&mut self.carried);
        // An item that points into what the generator owns keeps on the heap would outlive it: a
        // later step may dispose of the owner while the caller holds the item. The lowering
        // keeps such an item beside its owners and hands out a read of it there, which borrows
        // the generator (parser/generator.rs, `handing`). (An item that holds no reference
        // borrows nothing, whatever reading it took.)
        let (after, names) = name[STEP.len()..].split_once(':').ok_or_else(|| error("a generator's step has a number"))?;
        let place: u32 = after.parse().map_err(|_| error("a generator's place has a number"))?;
        let mut owners: Vec<String> = Vec::new();
        let mut inline: Vec<(String, String)> = Vec::new();
        if self.layouts.lends(item.ty) {
            for loan in &given {
                if let Some(owner) = self.inline_owner(*loan).and_then(|root| self.named_owner(root)) && !inline.iter().any(|(_, o)| *o == owner) { inline.push((ITEM.to_string(), owner)); }
                let (root, _) = self.decode(*loan);
                if self.owns(root) && self.in_heap(*loan, root) && let Some(owner) = self.named_owner(root) && !owners.contains(&owner) { owners.push(owner); }
            }
        }
        COLLECTING.with(|c| if let Some(c) = c.borrow_mut().as_mut() {
            c.after.insert(place);
            if !inline.is_empty() {
                if self.layouts.lends_unique(item.ty) { c.unique.entry(place).or_default().insert(ITEM.to_string()); }
                let known = c.inline.entry(place).or_default();
                for pair in inline { if !known.contains(&pair) { known.push(pair); } }
            }
        });
        if let Some(owner) = owners.first() {
            if !self.layouts.properties(item.ty).copy && !matches!(item.ty, Ty::Borrow { .. }) {
                return Err(Diagnostic::new("W0401", value.span.clone(), format!("this `yield` hands out a value that owns something and borrows the heap contents of `{owner}`, which the generator owns: the generator keeps what borrows `{owner}` until its next step, so it lends it and cannot give it away. Yield a reference, or a value that only borrows")));
            }
            let after = place;
            let outside = given.iter().any(|loan| { let (root, _) = self.decode(*loan); !(self.owns(root) && self.in_heap(*loan, root)) });
            let pairs: Vec<(String, Option<String>)> = owners.into_iter().map(|o| (ITEM.to_string(), Some(o))).chain(outside.then(|| (ITEM.to_string(), None))).collect();
            COLLECTING.with(|c| if let Some(c) = c.borrow_mut().as_mut() {
                let facts = c.facts.entry(after).or_default();
                if !facts.iter().any(|(n, _)| n == ITEM) { facts.push((ITEM.to_string(), a::Kept::Copied)); }
                let known = c.dependents.entry(after).or_default();
                for pair in pairs { if !known.contains(&pair) { known.push(pair); } }
            });
        }
        self.release(&given);
        let held: Vec<&str> = names.split(',').filter(|n| !n.is_empty()).collect();
        for (local_name, local) in self.scope.clone() {
            if local_name.contains('#') || local.id < self.parameters { continue; }
            let Some(holds) = self.holds.get(&local.id) else { continue };
            let heap = self.heap_owners(local.id);
            for loan in holds.loans.clone() {
                let (root, path) = self.decode(loan);
                if root == local.id { continue; }
                if heap.contains(&root) && self.in_heap(loan, root) { continue; }
                // Lent on through a local: what that one borrows is beside it here, and is
                // looked at for itself.
                if self.lent_through(loan) { continue; }
                // The lowering keeps that one in its place in a generator that never moves.
                if self.kept_inline(local.ty) && self.inline_owner(loan).is_some_and(|root| self.named_owner(root).is_some()) { continue; }
                let through = path.first() == Some(&THROUGH);
                let parameter = (root < self.parameters).then(|| self.parameter_names.get(root as usize).cloned().unwrap_or_default());
                // `self` is reached only for the sequences the generator steps where it keeps
                // them (`(*self).source.next()`), each bounded `Iterator`: an item of one does
                // not borrow the sequence, so what it borrows is the caller's.
                let inside = match &parameter {
                    None => true,
                    Some(p) => held.contains(&p.as_str()) || !through && !matches!(self.locals[root as usize].ty, Ty::Borrow { .. }),
                };
                if !inside { continue; }
                let into = parameter.or_else(|| self.local_names.get(&root).cloned()).filter(|n| !n.contains(['#', '?']));
                let what = into.clone().map_or_else(|| "a value the generator holds".to_string(), |n| format!("`{n}`"));
                // Borrowed whole, or not through what it keeps on the heap: say how to borrow that.
                let how = match into {
                    Some(owner) if root >= self.parameters && self.stable_deref(self.locals[root as usize].ty) => format!(". `{owner}` keeps its contents on the heap, where they stay when the generator moves: borrow them with `{owner}.deref()`, and the reference may be kept"),
                    Some(owner) if root >= self.parameters => format!(". A `{}` keeps its contents in itself, not in an allocation of its own (it is not `StableDeref`): a reference into it is kept only by a generator that never moves, which is not built", self.layouts.type_name(self.locals[root as usize].ty).unwrap_or_else(|_| owner.clone())),
                    Some(owner) if held.contains(&owner.as_str()) => format!(". Where `{owner}` keeps its contents on the heap (a `String`, a `Vec`, a `Box`), they stay when the generator moves: borrow them with `{owner}.deref()`, and the reference may be kept"),
                    _ => String::new(),
                };
                return Err(Diagnostic::new("W0401", value.span.clone(), format!(
                    "`{local_name}` is kept past this `yield` and borrows {what}, which the generator holds itself: the generator moves between steps, and a reference into it would not move with it. A generator keeps references into what its `&` parameters point at, and into what an owner local of a `StableDeref` type (`String`, `Vec`, `Box`) keeps on the heap (OWNERSHIP-DESIGN §8){how}; or borrow it again after the `yield`")));
            }
        }
        // The item is handed out: nothing of it stays here.
        if !self.layouts.properties(checked.ty).copy { checked = Expr { ty: Ty::Unit, kind: Value::Unit }; }
        let _ = checked;
        Ok(Vec::new())
    }
    /// Whether the generator owns this local or parameter of its body.
    fn owns(&self, root: u32) -> bool { root >= self.parameters || self.generator_held.contains(&root) }
    /// Whether a value of this type that borrows what the generator keeps itself is kept past a
    /// `yield`: one that ends by doing nothing, so its field may be emptied.
    fn kept_inline(&self, ty: Ty) -> bool {
        let properties = self.layouts.properties(ty);
        properties.copy || self.layouts.lends_unique(ty) && properties.implicit_discard
    }
    /// The local or held parameter this loan is on where the generator keeps it, and not on what it keeps on the heap or on what a reference it holds points at.
    ///
    /// So is a `&mut` local that a reference was made from through it and that is still read later:
    /// the reference borrows that one where it is kept, as it would any local. (One that itself
    /// borrows what the generator keeps is in a field that is not lent `&mut`, only `&`.)
    fn inline_owner(&self, loan: u32) -> Option<u32> {
        let (root, _) = self.decode(loan);
        if self.lent_through(loan) && matches!(self.locals[root as usize].ty, Ty::Borrow { mutable: true, .. }) && self.named_owner(root).is_some() {
            // (One into an owner's heap contents is kept beside that owner: `heap_owners`.)
            return self.holds.get(&root).is_some_and(|held| self.heap_owners(root).is_empty() && (loan & UNIQUE == 0 || !held.loans.iter().any(|loan| self.inline_itself(*loan).is_some()))).then_some(root);
        }
        self.inline_itself(loan)
    }
    fn inline_itself(&self, loan: u32) -> Option<u32> {
        let (root, path) = self.decode(loan);
        if !self.owns(root) || self.in_heap(loan, root) { return None; }
        if self.generator_held.contains(&root) { return Some(root); }
        (!path.contains(&THROUGH) && !matches!(self.locals[root as usize].ty, Ty::Borrow { .. })).then_some(root)
    }
    /// Those `local` borrows so, each once.
    fn inline_owners(&self, local: u32) -> Vec<u32> {
        let mut out = Vec::new();
        let Some(holds) = self.holds.get(&local).filter(|_| self.kept_inline(self.locals[local as usize].ty)) else { return out };
        for loan in &holds.loans {
            if let Some(root) = self.inline_owner(*loan).filter(|root| *root != local) && !out.contains(&root) { out.push(root); }
        }
        out
    }
    /// The owners of the body whose heap contents `local` borrows (`text.deref()`), each once.
    fn heap_owners(&self, local: u32) -> Vec<u32> {
        let Some(holds) = self.holds.get(&local) else { return Vec::new() };
        let mut out = Vec::new();
        for loan in &holds.loans {
            let (root, _) = self.decode(*loan);
            if root != local && self.owns(root) && self.in_heap(*loan, root) && !out.contains(&root) { out.push(root); }
        }
        out
    }
}
