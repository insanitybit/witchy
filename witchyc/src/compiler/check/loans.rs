use super::diagnostics::moved_named;
use super::*;

impl Checker<'_> {
    pub(super) fn discardable(&self, ty: Ty) -> Result<()> {
        let p = self.layouts.properties(ty);
        if !p.copy && !p.implicit_discard { return Err(error("a value that holds an owner is dropped here: bind it and hand it on, or close or discard it")); }
        Ok(())
    }
    pub(super) fn available(&self, place: &Place) -> Result<()> {
        // Reference slots are tracked by loans. Only owners have a Flow slot.
        let checked = if !place.pointer && !matches!(place.root_ty, Ty::Borrow { .. }) && !self.layouts.properties(place.root_ty).copy {
            self.flow.require_owned(place.identity)
        } else { self.flow.require(place.identity) };
        // Name the value (Flow knows slots, not names).
        checked.map_err(|d| match self.scope.iter().find(|(_, local)| local.id == place.root) {
            Some((name, _)) => moved_named(d, name, self.moved_at.get(&place.root).copied()),
            None => d,
        })
    }
    pub(super) fn expire_locals(&mut self, locals: &[Local]) -> Result<Vec<u32>> {
        let mut expired = Vec::new();
        for local in locals {
            // What is lent to work outlives the scope that runs the work.
            if let Some((holder, _)) = self.scope_kept.iter().find(|(holder, loan)| *holder != local.id && !self.flow.gone(*holder) && self.decode(*loan).0 == local.id) {
                let scope = self.scope.iter().find(|(_, held)| held.id == *holder).map_or_else(|| "a scope".to_string(), |(name, _)| format!("`{name}`"));
                let what = self.scope.iter().find(|(_, held)| held.id == local.id).map_or_else(|| "a value".to_string(), |(name, _)| format!("`{name}`"));
                let span = local.span.map_or(self.at.clone(), |(start, end)| start..end);
                return Err(Diagnostic::new("W0401", span, format!("{what} is lent to work of {scope}, which is still open when {what} goes out of scope: declare it before the scope is opened")));
            }
            let p = self.layouts.properties(local.ty);
            if p.copy || matches!(local.ty, Ty::Borrow { .. }) { continue; }
            let expiring = self.flow.expire(local.id, p.implicit_discard).map_err(|e| {
                // Say which value is left holding an owner, and where it was made.
                let span = local.span.map_or(self.at.clone(), |(start, end)| start..end);
                // A name that has already left scope (a match arm's binding) is named by where it was bound.
                let what = match self.scope.iter().find(|(_, l)| l.id == local.id).map(|(n, _)| n.clone()) {
                    // An owner with no name is disposed of where its statement ends, and this way
                    // out comes before that.
                    Some(name) if name.starts_with("?temporary") => return Diagnostic::new("W0401", self.at.clone(), "a value with no name owns something, and control leaves here (`return`, `?`, `break` or `continue`) before its statement ends and disposes of it: bind it with `let` first, or bind the statement's result with `let` and leave on the next line"),
                    Some(name) if name.starts_with("_unnamed") => "the value `let _ =` was given".to_string(),
                    Some(name) if !name.contains(['#', '?']) => format!("`{name}`"),
                    Some(_) => "a value with no name of its own".to_string(),
                    None if local.span.is_some() => "the value bound here".to_string(),
                    None => return e,
                };
                // How this type is ended, when it has a method for it: `text.close()`.
                let how = self.layouts.nominal(local.ty).map(|owner| owner.to_string()).and_then(|owner| {
                    let shown = owner.split('@').next().unwrap_or(&owner).to_string();
                    // `close` empties a container of plain values; one of owners is discarded.
                    let ways: &[&str] = if self.layouts.holds_owning_buffer(local.ty) { &["discard"] } else { &["close", "discard", "release"] };
                    ways.iter().copied().find(|m| self.signatures.get(format!("{owner}.{m}").as_str())
                        .is_some_and(|sig| sig.public || sig.module == self.module)).map(|m| (shown, m))
                });
                let call = match (&how, what.strip_prefix('`').and_then(|w| w.strip_suffix('`'))) {
                    (Some((_, m)), Some(name)) => format!(" (`{name}.{m}()`)"),
                    (Some((ty, m)), None) => format!(" (a `{ty}` with `.{m}()`)"),
                    _ => String::new(),
                };
                Diagnostic::new("W0401", span, format!("{what} still holds an owner when it goes out of scope: hand it on, or close or discard it first{call}"))
            })?;
            if expiring { expired.push(local.id); }
        }
        Ok(expired)
    }
    pub(super) fn expire_visible(&mut self) -> Result<Vec<u32>> {
        let locals = self.scope.values().copied().collect::<Vec<_>>();
        self.expire_locals(&locals)
    }
    /// The local and field path a loan id stands for; a plain local is its whole value.
    pub(super) fn decode(&self, id: u32) -> (u32, &[u32]) {
        let id = id & !UNIQUE;
        if id >= FIELD_LOAN && let Some((local, path)) = self.paths.get((id - FIELD_LOAN) as usize) { (*local, path.as_slice()) } else { (id, &[]) }
    }
    /// Whether two loans may reach the same memory: one local, and one path begins the other.
    /// A loan on a whole view's storage (`&v`, `VIEW_ITSELF`) reaches every part of it: a
    /// field lent `&mut` beside it would change what the reference reads, and a view may own
    /// a container whose storage a `&mut` to it moves.
    pub(super) fn overlaps(&self, a: u32, b: u32) -> bool {
        let _loan_time = crate::compiler::loan_time::span();
        let ((la, pa), (lb, pb)) = (self.decode(a), self.decode(b));
        // A part's own storage (`storage_loan`) is where its path leads.
        let place = |path: &'_ [u32]| if path.len() > 1 && path.last() == Some(&VIEW_ITSELF) { path.len() - 1 } else { path.len() };
        let (pa, pb) = (&pa[..place(pa)], &pb[..place(pb)]);
        // What a parameter's referent borrows (`THROUGH`, always a shared loan) is the caller's,
        // beyond the referent: changing the referent, or lending it, never reaches it.
        if (pa.first() == Some(&THROUGH)) != (pb.first() == Some(&THROUGH)) { return false; }
        // A loan on a local's heap contents (`x.deref()`, standing.rs) reaches what any part of
        // the local reaches.
        la == lb && (pa.starts_with(pb) || pb.starts_with(pa) || pa.first() == Some(&VIEW_ITSELF) || pb.first() == Some(&VIEW_ITSELF)
            || pa.first() == Some(&standing::DEREF) || pb.first() == Some(&standing::DEREF))
    }
    /// What borrowing `place` lends: the field path through an owned local, or through a
    /// parameter that is a reference, when there is one (`&p.left` beside `&mut p.right`),
    /// else the place's identity. (A reference held in a local lends what it borrows instead:
    /// `borrow`.)
    pub(super) fn loan_id(&mut self, place: &Place) -> u32 {
        let _loan_time = crate::compiler::loan_time::span();
        if place.identity != place.root { return place.identity; }
        // A literal index is a step of the path too (`cells[0]` and `cells[1]` are different
        // places); any other index ends it, so it overlaps every element.
        const INDEX: u32 = 1 << 31;
        let path: Vec<u32> = place.projections.iter().map_while(|p| match p {
            Projection::Field { ordinal } => Some(*ordinal),
            // The two highest steps are the markers THROUGH and VIEW_ITSELF: a literal index that
            // would encode as one overlaps every element instead (review: no array is that long).
            Projection::Index { value, .. } => match value.kind { Value::U64(n) if n < (INDEX - 128) as u64 => Some(INDEX | n as u32), _ => None },
        }).collect();
        if path.is_empty() { return place.identity; }
        let entry = (place.identity, path);
        let index = match self.paths.iter().position(|known| *known == entry) { Some(i) => i, None => { self.paths.push(entry); self.paths.len() - 1 } };
        FIELD_LOAN + index as u32
    }
    /// The loan `&place` takes on the place itself. A part of a local that holds references is
    /// storage of this frame like any other, and the path alone does not say so: it also stands
    /// for what a `&mut` there points at (`reborrow_field`). `VIEW_ITSELF` ends the path of the
    /// storage, so what the part holds may outlive the frame and a reference to the part may not.
    pub(super) fn storage_loan(&mut self, place: &Place) -> u32 {
        let loan = self.loan_id(place);
        if place.pointer || place.projections.is_empty() || !self.layouts.view(place.root_ty) || !self.layouts.lends(place.ty) { return loan; }
        let mut path = self.decode(loan).1.to_vec();
        path.push(VIEW_ITSELF);
        self.path_loan(place.identity, path)
    }
    /// The loan id of a path of a local, made where it is first asked for.
    pub(super) fn path_loan(&mut self, local: u32, path: Vec<u32>) -> u32 {
        let entry = (local, path);
        let index = match self.paths.iter().position(|known| *known == entry) { Some(i) => i, None => { self.paths.push(entry); self.paths.len() - 1 } };
        FIELD_LOAN + index as u32
    }
    /// How many lifetime positions a value of this type carries apart: a record or sum
    /// declared with several lifetime parameters (§4.1). None for any other type.
    pub(super) fn positional(&self, ty: Ty) -> Option<usize> {
        if !matches!(ty, Ty::Aggregate(_) | Ty::Sum(_)) || self.layouts.positional.is_empty() { return None; }
        self.layouts.positional.get(self.layouts.nominal(ty)?).map(|p| p.count)
    }
    /// The loans now held that reach the same memory as `root`, as (shared, unique) totals.
    pub(super) fn related(&self, root: u32) -> (usize, usize) {
        let _loan_time = crate::compiler::loan_time::span();
        let (shared, unique) = self.loans.iter().filter(|(id, _)| self.overlaps(**id, root)).fold((0, 0), |(s, u), (_, (a, b))| (s + a, u + b));
        (shared + self.scope_kept.iter().filter(|(holder, loan)| !self.flow.gone(*holder) && self.overlaps(*loan, root)).count(), unique)
    }
    /// The owner whose work keeps `root` lent (`keeps`), while that owner is held: its name.
    pub(super) fn lent_to_work(&self, root: u32) -> Option<String> {
        let _loan_time = crate::compiler::loan_time::span();
        let (holder, _) = self.scope_kept.iter().find(|(holder, loan)| !self.flow.gone(*holder) && self.overlaps(*loan, root))?;
        if self.scope.iter().any(|(name, local)| local.id == *holder && name.starts_with("?temporary")) { return None; }
        Some(self.scope.iter().find(|(_, local)| local.id == *holder).map_or_else(|| "a scope".to_string(), |(name, _)| format!("`{name}`")))
    }
    /// After a call to a function that `keeps`: the owner its first argument names takes on
    /// the loans of what was lent, until it is consumed.
    pub(super) fn keep_for_work(&mut self, receiver: &Expr, lent: &[(u32, Vec<u32>)]) -> Result<()> {
        let _loan_time = crate::compiler::loan_time::span();
        let Value::Address(place) = &receiver.kind else { return Err(error("work that borrows is given to a scope held in a variable of this function")); };
        if place.pointer || !place.projections.is_empty() {
            // Handing on: this function's own first parameter keeps what its own kept
            // parameters lend, and its caller accounts for both.
            let forwarded = place.pointer && place.projections.is_empty() && place.root == 0 && !self.own_keeps.is_empty()
                && lent.iter().all(|(local, _)| self.own_keeps.contains(&(*local as usize)));
            if forwarded { return Ok(()); }
            return Err(error("work that borrows is given to a scope held in a variable of this function: a scope reached through a reference keeps nothing lent, unless this function says `keeps` of the same parameters"));
        }
        let holder = place.root;
        // In a loop the scope was opened outside of, what came before this call in the loop
        // runs again while the work started here still borrows. A reference bound before the
        // loop was already lent then.
        if let Some(start) = self.loop_starts.iter().copied().find(|start| *start > holder)
            && lent.iter().any(|(local, _)| *local >= start) {
            return Err(error("this loop starts work that borrows, for a scope opened outside the loop: bind the reference lent to it before the loop, so that what it borrows is lent for the whole loop"));
        }
        for (_, loans) in lent {
            for loan in loans {
                let loan = loan & !UNIQUE;
                if !self.scope_kept.contains(&(holder, loan)) { self.scope_kept.push((holder, loan)); }
            }
        }
        Ok(())
    }
    pub(super) fn loan(&mut self, root: u32, mutable: bool) -> Result<()> {
        let _loan_time = crate::compiler::loan_time::span();
        let loan = self.related(root);
        if loan.1 != 0 || (mutable && loan.0 != 0) {
            if let Some(scope) = self.lent_to_work(root) { return Err(error(format!("this value is lent to work of {scope} until that scope ends: it is not changed, moved or lent `&mut` meanwhile"))); }
            if self.kept_by_caller(root) { return Err(error(format!("this value is lent until this function returns: it, or a reference into it, was written into what a parameter points at, which the caller reads afterwards{}", if mutable { "" } else { "; read it before it is written there" }))); }
            return Err(error(if self.kept(root) { format!("this value is lent: a reference into it is still in use{}", self.lent_to_disposal(root)) } else { "overlapping unique call-argument loans".into() }));
        }
        let loan = self.loans.entry(root).or_default();
        if mutable { loan.1 += 1; } else { loan.0 += 1; }
        super::core_emit::record_loan(if mutable { super::core_emit::Counted::Unique } else { super::core_emit::Counted::Shared });
        Ok(())
    }
}
