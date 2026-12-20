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
                if let Some(owner) = self.local_names.get(&owner).filter(|n| !n.contains('#')) { borrowing.push((name.clone(), owner.clone())); }
            }
        }
        COLLECTING.with(|c| {
            let mut c = c.borrow_mut();
            let Some(c) = c.as_mut() else { return };
            // A place read more than once keeps every pair any reading found.
            let pairs = c.dependents.entry(mark).or_default();
            for pair in borrowing { if !pairs.contains(&pair) { pairs.push(pair); } }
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
        // An item that points into what an owner local keeps on the heap would outlive it: a later
        // step may dispose of the owner while the caller holds the item. (An item that holds no
        // reference borrows nothing, whatever reading it took.)
        if self.layouts.lends(item.ty) && let Some(owner) = given.iter().find_map(|loan| { let (root, _) = self.decode(*loan); (root >= self.parameters && self.on_heap(*loan, root)).then_some(root) }) {
            let owner = self.local_names.get(&owner).cloned().unwrap_or_default();
            return Err(Diagnostic::new("W0401", value.span.clone(), format!("this `yield` hands out what borrows the heap contents of `{owner}`, which the generator owns: a later step may dispose of `{owner}` while the item is in use. Yield a value made from it, or borrow what the generator's `&` parameters point at")));
        }
        self.release(&given);
        let held: Vec<&str> = name[STEP.len()..].split(',').filter(|n| !n.is_empty()).collect();
        for (local_name, local) in self.scope.clone() {
            if local_name.contains('#') || local.id < self.parameters { continue; }
            let Some(holds) = self.holds.get(&local.id) else { continue };
            let heap = self.heap_owners(local.id);
            let mut outside = None;
            for loan in holds.loans.clone() {
                let (root, path) = self.decode(loan);
                if root == local.id { continue; }
                if heap.contains(&root) && self.on_heap(loan, root) { continue; }
                let through = path.first() == Some(&THROUGH);
                let parameter = (root < self.parameters).then(|| self.parameter_names.get(root as usize).cloned().unwrap_or_default());
                // `self` is reached only for the sequences the generator steps where it keeps
                // them (`(*self).source.next()`), each bounded `Iterator`: an item of one does
                // not borrow the sequence, so what it borrows is the caller's.
                let inside = match &parameter {
                    None => true,
                    Some(p) => held.contains(&p.as_str()) || !through && !matches!(self.locals[root as usize].ty, Ty::Borrow { .. }),
                };
                if !inside { outside = outside.or(parameter); continue; }
                let into = parameter.or_else(|| self.local_names.get(&root).cloned()).filter(|n| !n.contains(['#', '?']));
                let what = into.clone().map_or_else(|| "a value the generator holds".to_string(), |n| format!("`{n}`"));
                // Borrowed whole, or not through what it keeps on the heap: say how to borrow that.
                let how = match into {
                    Some(owner) if root >= self.parameters && self.stable_deref(self.locals[root as usize].ty) => format!(". `{owner}` keeps its contents on the heap, where they stay when the generator moves: borrow them with `{owner}.deref()`, and the reference may be kept"),
                    Some(owner) if root >= self.parameters => format!(". A `{}` keeps its contents in itself, not in an allocation of its own (it is not `StableDeref`): a reference into it is kept only by a generator that never moves, which is not built", self.layouts.type_name(self.locals[root as usize].ty).unwrap_or_else(|_| owner.clone())),
                    Some(_) if held.contains(&into.as_deref().unwrap_or_default()) => ". What an owned parameter keeps on the heap is not kept borrowed past a `yield` yet: the generator holds the parameter itself and lends it to each step".to_string(),
                    _ => String::new(),
                };
                return Err(Diagnostic::new("W0401", value.span.clone(), format!(
                    "`{local_name}` is kept past this `yield` and borrows {what}, which the generator holds itself: the generator moves between steps, and a reference into it would not move with it. A generator keeps references into what its `&` parameters point at, and into what an owner local of a `StableDeref` type (`String`, `Vec`, `Box`) keeps on the heap (OWNERSHIP-DESIGN §8){how}; or borrow it again after the `yield`")));
            }
            let owner_name = |id: u32| self.local_names.get(&id).cloned().unwrap_or_default();
            if heap.len() > 1 {
                return Err(Diagnostic::new("W0401", value.span.clone(), format!("`{local_name}` is kept past this `yield` and borrows the heap contents of both `{}` and `{}`: a value the generator keeps borrows those of one owner, not yet several", owner_name(heap[0]), owner_name(heap[1]))));
            }
            if let (Some(owner), Some(parameter)) = (heap.first(), outside) {
                return Err(Diagnostic::new("W0401", value.span.clone(), format!("`{local_name}` is kept past this `yield` and borrows both the heap contents of `{}` and what `{parameter}` points at: a value the generator keeps beside an owner borrows only that owner's heap contents, not yet anything else too", owner_name(*owner))));
            }
        }
        // The item is handed out: nothing of it stays here.
        if !self.layouts.properties(checked.ty).copy { checked = Expr { ty: Ty::Unit, kind: Value::Unit }; }
        let _ = checked;
        Ok(Vec::new())
    }
    /// The owner locals of the body whose heap contents `local` borrows (`text.deref()`), each once.
    fn heap_owners(&self, local: u32) -> Vec<u32> {
        let Some(holds) = self.holds.get(&local) else { return Vec::new() };
        let mut out = Vec::new();
        for loan in &holds.loans {
            let (root, _) = self.decode(*loan);
            if root != local && root >= self.parameters && self.on_heap(*loan, root) && !out.contains(&root) { out.push(root); }
        }
        out
    }
}
