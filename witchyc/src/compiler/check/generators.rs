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
    pub(in crate::compiler) refused: BTreeMap<String, Diagnostic>,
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
/// Whether only deferred generator bodies are being checked.
pub(super) fn collecting() -> bool { COLLECTING.with(|c| c.borrow().is_some()) }
/// A body's refusal, kept by its name.
pub(super) fn refused(name: &str, refusal: &Diagnostic) {
    COLLECTING.with(|c| if let Some(c) = c.borrow_mut().as_mut() { c.refused.entry(name.to_string()).or_insert_with(|| refusal.clone()); });
}

impl Checker<'_> {
    /// `MARK`: each local of the body in scope here, and whether it is held. A number is a copy:
    /// one the lowering keeps in the record as written is not asked for, but one whose type is
    /// written another way (`type Count = U64`) is kept as any other copy. A place checked more
    /// than once (a loop's body, read to a fixed point) keeps what every reading found: an owner
    /// held on one and not another is held on some paths.
    pub(super) fn generator_place(&mut self, name: &str) -> Result<()> {
        let mark: u32 = name[MARK.len()..].parse().map_err(|_| error("a generator's place has a number"))?;
        let mut found = Vec::new();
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
        }
        COLLECTING.with(|c| {
            let mut c = c.borrow_mut();
            let Some(c) = c.as_mut() else { return };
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
    /// by value, would point into the generator, which moves: refused (OWNERSHIP-DESIGN §8,
    /// case 2, which comes later). What it borrows from outside the generator, through a `&`
    /// parameter, stays lent while the generator is in use.
    pub(super) fn generator_step(&mut self, name: &str, value: &a::Expr) -> Result<Vec<Stmt>> {
        let Some(item) = self.scope.get(ITEM).copied() else { return Err(error("a generator's item has a type")) };
        let mut checked = self.expect(value, item.ty)?;
        // What the item borrows goes with it; where it may point is checked where the generator is lowered.
        let given = std::mem::take(&mut self.carried);
        self.release(&given);
        let held: Vec<&str> = name[STEP.len()..].split(',').filter(|n| !n.is_empty()).collect();
        for (local_name, local) in self.scope.clone() {
            if local_name.contains('#') || local.id < self.parameters { continue; }
            let Some(holds) = self.holds.get(&local.id) else { continue };
            for loan in holds.loans.clone() {
                let (root, path) = self.decode(loan);
                if root == local.id { continue; }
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
                let into = parameter.or_else(|| self.local_names.get(&root).cloned()).filter(|n| !n.contains('#'));
                let what = into.map_or_else(|| "a value the generator holds".to_string(), |n| format!("`{n}`"));
                return Err(Diagnostic::new("W0401", value.span.clone(), format!(
                    "`{local_name}` is kept past this `yield` and borrows {what}, which the generator holds itself: the generator moves between steps, and a reference into it would not move with it. A generator keeps references only into what its `&` parameters point at, for now (OWNERSHIP-DESIGN §8); borrow it again after the `yield`")));
            }
        }
        // The item is handed out: nothing of it stays here.
        if !self.layouts.properties(checked.ty).copy { checked = Expr { ty: Ty::Unit, kind: Value::Unit }; }
        let _ = checked;
        Ok(Vec::new())
    }
}
