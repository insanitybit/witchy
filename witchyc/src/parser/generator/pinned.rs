//! Locals a generator keeps in their place because something kept points into them.
//!
//! `let left = &pair.left`, kept past a `yield`, points at the generator's own copy of `pair`,
//! not at an allocation. Such a generator never moves (`impl !Move`, OWNERSHIP-DESIGN §8, case
//! 3), and its lowering never takes `pair` out of its field while anything borrows it: a step
//! that needs `pair` then reads it there, through a shared reference. `left`'s field says what
//! it borrows (`'self.pair`), and the checker holds each step to the rules of any `!Move`
//! record: a reference given to the field is made from its sibling, and the sibling is given a
//! new value only right after every field that borrows it was given `None` (check/standing.rs).
//! Nothing here is trusted: a step this gets wrong is refused.
use super::{EXIT, ITEM};
use crate::ast::*;
use std::collections::{BTreeMap, BTreeSet};

/// The name a step knows a local kept in its place by: a shared reference to it.
pub(super) const AT: &str = "gen#at#";
/// Where a step hands out an item that points into a local kept in its place, before the number
/// of the place just after the `yield`.
pub(super) const DIRECT: &str = "gen#direct#";

/// What a generator keeps in its place, and what borrows it.
#[derive(Default)]
pub(super) struct Pins {
    /// Each local or owned parameter something kept past a `yield` points into, and the kept
    /// locals that may.
    pub owners: BTreeMap<String, Vec<String>>,
    /// Each of those kept locals: what it may borrow so, and whether it borrows from outside the
    /// generator too.
    pub borrowers: BTreeMap<String, (Vec<String>, bool)>,
    /// The fields each is kept in, and what it may borrow where it is in that one. A name given a
    /// reference into one local and then into another is kept in one field and then in another,
    /// so that neither says more than is so.
    pub slots: BTreeMap<String, Vec<(String, Vec<String>)>>,
    /// The locals only an item points into: in their place while the caller has it, which the
    /// next step waits for. The generator may move between steps.
    pub lent: BTreeSet<String>,
    /// The places just after a `yield` of such an item.
    pub direct: BTreeSet<u32>,
}

impl Pins {
    pub fn any(&self) -> bool { !self.owners.is_empty() || !self.lent.is_empty() }
    /// Whether the local is kept in its place at some time.
    pub fn placed(&self, name: &str) -> bool { self.owners.contains_key(name) || self.lent.contains(name) }
    /// Whether the lowering keeps the local as this file says.
    pub fn keeps(&self, name: &str) -> bool { self.placed(name) || self.borrowers.contains_key(name) }
    /// The fields of the kept locals that borrow `name`, and of what borrows those: the last of a
    /// chain first, the order they are emptied in.
    pub fn around(&self, name: &str) -> Vec<String> {
        let mut out = Vec::new();
        for borrower in self.owners.get(name).into_iter().flatten() {
            let slots = self.slots[borrower].iter().filter(|(_, owners)| owners.iter().any(|o| o == name)).map(|(slot, _)| slot.clone());
            for further in self.around(borrower).into_iter().chain(slots) { if !out.contains(&further) { out.push(further); } }
        }
        out
    }
    /// The kept local a field is of.
    pub fn of<'a>(&'a self, slot: &'a str) -> &'a str {
        self.slots.iter().find(|(_, slots)| slots.iter().any(|(s, _)| s == slot)).map_or(slot, |(name, _)| name)
    }
    /// The field `name` is kept in at a place it may borrow `owners`.
    pub fn slot(&self, name: &str, owners: &BTreeSet<&String>) -> String {
        let slots = self.slots.get(name).map(Vec::as_slice).unwrap_or_default();
        slots.iter().find(|(_, set)| set.iter().collect::<BTreeSet<_>>() == *owners).or(slots.first()).map_or_else(|| name.to_owned(), |(slot, _)| slot.clone())
    }
    /// Reads what checking the body found. `entries`: the places a step may begin.
    /// `parameters`: those the generator owns, which are in their place always.
    pub fn read(found: &GeneratorFound, entries: &BTreeSet<u32>, parameters: &[String]) -> Pins {
        let owned_parameter = |n: &String| parameters.contains(n);
        let moves = |n: &String| !owned_parameter(n) && found.facts.values().flatten().any(|(m, kept)| m == n && *kept != Kept::Copied);
        let heap = |at: u32| found.dependents.get(&at).into_iter().flatten().filter_map(|(d, o)| Some((d, o.as_ref()?)));
        let inline = |at: u32| found.inline.get(&at).into_iter().flatten().map(|(d, o)| (d, o));
        let marks: BTreeSet<u32> = found.dependents.keys().chain(found.inline.keys()).copied().collect();
        // Every pair of a kept local and what it borrows of the generator's own, either way.
        let pairs: BTreeSet<(String, String)> = marks.iter().flat_map(|at| heap(*at).chain(inline(*at))).filter(|(d, _)| *d != ITEM).map(|(d, o)| (d.clone(), o.clone())).collect();
        // Borrowed past a `yield`; or past the end of a step's part, by which a local that is moved
        // would have gone to its field. (A copy stays in the step's frame, where each local has
        // storage of its own until the step returns. One a `&mut` borrows is in its place, so that
        // what is written through that is written there.)
        let mut pinned: BTreeSet<String> = found.inline.iter().flat_map(|(at, pairs)| pairs.iter().map(move |pair| (*at, pair)))
            .filter(|(at, (d, o))| d != ITEM && (found.after.contains(at) || entries.contains(at) && (moves(o) || found.unique.contains(d)))).map(|(_, (_, o))| o.clone()).collect();
        let mut lent = BTreeSet::new();
        let mut direct = BTreeSet::new();
        loop {
            let before = (pinned.len(), lent.len(), direct.len());
            // All that one kept local borrows is kept alike, and so is what a pinned one borrows.
            for (d, o) in &pairs {
                if pinned.contains(d) || pairs.iter().any(|(e, other)| e == d && pinned.contains(other)) { pinned.insert(o.clone()); }
            }
            for at in &marks {
                let own: Vec<String> = inline(*at).filter(|(d, _)| *d == ITEM).map(|(_, o)| o.clone()).collect();
                let on_heap: Vec<String> = heap(*at).filter(|(d, _)| *d == ITEM).map(|(_, o)| o.clone()).collect();
                let all = || own.iter().chain(&on_heap);
                // An item that points into a parameter alone is read where that is, as ever.
                if !own.iter().any(|o| !owned_parameter(o)) && !all().any(|o| pinned.contains(o) || lent.contains(o)) && (own.is_empty() || on_heap.is_empty()) { continue; }
                direct.insert(*at);
                for o in all() {
                    if pairs.iter().any(|(_, other)| other == o) || pairs.iter().any(|(d, _)| d == o) { pinned.insert(o.clone()); lent.remove(o); }
                    else if !owned_parameter(o) && !pinned.contains(o) { lent.insert(o.clone()); }
                }
            }
            if before == (pinned.len(), lent.len(), direct.len()) { break; }
        }
        let outside = |d: &String| found.dependents.values().flatten().any(|(e, o)| e == d && o.is_none());
        let mut owners = BTreeMap::new();
        let mut borrowers = BTreeMap::new();
        for owner in &pinned {
            let by: Vec<String> = pairs.iter().filter(|(_, o)| o == owner).map(|(d, _)| d.clone()).collect();
            for d in &by { borrowers.entry(d.clone()).or_insert_with(|| (Vec::new(), outside(d))).0.push(owner.clone()); }
            owners.insert(owner.clone(), by);
        }
        Pins { owners, borrowers, slots: BTreeMap::new(), lent, direct }
    }
    /// The fields of what borrows, once the body is cut into steps. `begins`: the places read where
    /// each may begin.
    pub fn sort(&mut self, found: &GeneratorFound, begins: &[Vec<u32>]) {
        // What borrows others in its turn is in one place.
        self.slots = self.borrowers.iter().map(|(d, (all, _))| {
            let mut sets: Vec<Vec<String>> = Vec::new();
            if !self.owners.contains_key(d) {
                for marks in begins {
                    let set: Vec<String> = all.iter().filter(|o| marks.iter().any(|at| borrowed_at(found, *at).any(|(e, other)| e == d && other == *o))).cloned().collect();
                    // Where it borrows from outside alone, it is in a field of its own too.
                    let apart = || marks.iter().any(|at| found.apart.get(at).is_some_and(|names| names.contains(d)));
                    if (!set.is_empty() || apart()) && !sets.contains(&set) { sets.push(set); }
                }
            }
            if sets.is_empty() { sets.push(all.clone()); }
            (d.clone(), sets.into_iter().enumerate().map(|(k, set)| (if k == 0 { d.clone() } else { format!("{d}#{k}") }, set)).collect())
        }).collect();
    }
}

/// What borrows what of the generator's own at a place, in itself or on the heap.
fn borrowed_at(found: &GeneratorFound, at: u32) -> impl Iterator<Item = (&String, &String)> {
    found.dependents.get(&at).into_iter().flatten().filter_map(|(d, o)| Some((d, o.as_ref()?))).chain(found.inline.get(&at).into_iter().flatten().map(|(d, o)| (d, o)))
}
/// Each name a block's expressions read or assign.
pub(super) fn named(block: &[Statement]) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    for statement in block { statement.clone().visit_exprs_mut(&mut |e| { if let Expression::Name(n) = &e.kind { names.insert(n.clone()); } false }); }
    names
}
/// The states a block leaves for, and the places of the items it hands out of their place.
pub(super) fn leaves_for(block: &[Statement]) -> (BTreeSet<usize>, BTreeSet<u32>) {
    let (mut states, mut items) = (BTreeSet::new(), BTreeSet::new());
    super::rewrite(block.to_vec(), &mut |statement| {
        if let Statement::Yield { name, .. } = &statement {
            if let Some(state) = name.strip_prefix(EXIT) { states.extend(state.parse::<usize>()); }
            if let Some(place) = name.strip_prefix(DIRECT) { items.extend(place.parse::<u32>()); }
        }
        vec![statement]
    });
    (states, items)
}
/// `name` in a block becomes what the reference `to` points at.
pub(super) fn read_in_place(block: &mut [Statement], name: &str, to: &str) {
    for statement in block {
        statement.visit_exprs_mut(&mut |e| {
            if !matches!(&e.kind, Expression::Name(n) if n == name) { return false; }
            let span = e.span.clone();
            e.kind = Expression::Unary("*", Box::new(Expr { kind: Expression::Name(to.to_owned()), span }));
            true
        });
    }
}
/// `name = value` at the start of a block, where `value` does not read `name`: a binding, since
/// the step begins without it.
pub(super) fn bound_by_assignment(block: &mut [Statement], name: &str, ty: &Type) -> bool {
    let Some(first) = block.first_mut() else { return false };
    let Statement::Assign { target, operation: "=", value } = &*first else { return false };
    if !matches!(&target.kind, Expression::Name(n) if n == name) || named(&[Statement::Expr(value.clone())]).contains(name) { return false; }
    *first = Statement::Bind { mutable: true, name: name.to_owned(), ty: Some(ty.clone()), value: value.clone(), proof: None };
    true
}
/// The names a block's statements bind: each use of one in the block follows its binding.
pub(super) fn binds(block: &[Statement]) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    super::rewrite(block.to_vec(), &mut |statement| {
        match &statement {
            Statement::Bind { name, .. } | Statement::Choose { name, .. } => { names.insert(name.clone()); }
            Statement::Open { names: all, .. } => names.extend(all.iter().map(|n| n.trim_start_matches("mut ").to_owned())),
            Statement::OpenFields { fields, .. } => names.extend(fields.iter().map(|(_, n)| n.clone())),
            Statement::Guard { binding, .. } => { names.insert(binding.trim_start_matches("mut ").to_owned()); }
            _ => {}
        }
        vec![statement]
    });
    names
}
/// The local a place is in, where finding the place runs nothing: `all[0]`, `pair.left`, `*x`.
fn root(target: &Expr) -> Option<&str> {
    match &target.kind {
        Expression::Name(name) => Some(name),
        Expression::Field(inner, _) | Expression::Unary("*", inner) => root(inner),
        Expression::Index(inner, at) if matches!(at.kind, Expression::Integer(_)) => root(inner),
        _ => None,
    }
}
/// Where a block writes into `name` or lends it `&mut`, as far as the source shows it.
fn written_in(block: &[Statement], name: &str) -> Option<std::ops::Range<usize>> {
    let mut found = None;
    super::rewrite(block.to_vec(), &mut |statement| {
        if let Statement::Assign { target, .. } = &statement && within(target) == Some(name) { found.get_or_insert(target.span.clone()); }
        let mut one = statement.clone();
        one.visit_exprs_mut(&mut |e| {
            if let Expression::Unary("&mut", inner) = &e.kind && within(inner) == Some(name) { found.get_or_insert(inner.span.clone()); }
            false
        });
        vec![statement]
    });
    found
}
fn within(place: &Expr) -> Option<&str> {
    match &place.kind { Expression::Name(name) => Some(name), Expression::Field(inner, _) | Expression::Index(inner, _) => within(inner), _ => None }
}
/// Whether each of `names` may be read in a state or after it before it is given a new value.
/// `uses`, `gives`: the names each state reads and those it begins by giving a value.
pub(super) fn live(targets: &[BTreeSet<usize>], uses: &[BTreeSet<String>], gives: &[BTreeSet<String>]) -> Vec<BTreeSet<String>> {
    let mut live = uses.to_vec();
    loop {
        let mut changed = false;
        for state in 0..live.len() {
            let after: BTreeSet<String> = targets[state].iter().flat_map(|t| live[*t].iter()).filter(|n| !gives[state].contains(*n)).cloned().collect();
            let before = live[state].len();
            live[state].extend(after);
            changed |= live[state].len() != before;
        }
        if !changed { return live; }
    }
}

/// How one state keeps the locals kept in their place.
#[derive(Default)]
pub(super) struct Placed {
    /// What it begins with: a reference to each it reads there, each it holds itself taken out,
    /// and the borrowers it reads.
    pub begin: Vec<Statement>,
    /// The locals it reads in their place.
    pub read: Vec<String>,
    /// Where it begins by writing into one something borrowed until then: what takes that one
    /// out of its place, between working out what is written and writing it.
    pub written: Vec<Statement>,
    /// The borrowers it begins by giving a value.
    pub bound: Vec<(String, Type)>,
    /// What it puts back, or gives up, where it leaves for a state.
    pub leaving: BTreeMap<usize, Vec<Statement>>,
}

impl super::Flattener {
    /// The places read where a state begins: its own, and those a loop's steps come back from.
    pub(super) fn begins(&self, state: usize) -> Vec<u32> {
        self.entries[state].iter().copied().chain(self.again.get(&(state as u64)).into_iter().flatten().copied()).collect()
    }
    /// For each state, how it keeps the locals of `pins` (`kept`, with their types). A state
    /// reads one in its place where something borrows it as the state begins, or will where it
    /// leaves; holds it itself where the state names it otherwise; and leaves it alone where it
    /// does not name it.
    pub(super) fn in_place(&self, pins: &Pins, kept: &[(String, Type, bool)], found: &GeneratorFound) -> Result<Vec<Placed>, crate::diagnostic::Diagnostic> {
        let states = self.blocks.len();
        if !pins.any() { return Ok((0..states).map(|_| Placed::default()).collect()); }
        let span = self.span.clone();
        let e = |kind: Expression| Expr { kind, span: span.clone() };
        let name = |n: &str| e(Expression::Name(n.to_owned()));
        let field = |n: &str| self.field(&super::kept_field(n));
        let option = |ty: &Type| Type::Named("Option".into(), vec![ty.clone()]);
        let never = || vec![Statement::Unreachable(Site { span: span.clone(), why: Why::Lowered })];
        let some = |value: Expr, binding: String, ty: Option<Type>| Statement::Guard { value, variant: "Some".into(), binding, ty,
            failure: MatchArm { variant: "None".into(), binding: None, body: never(), nested: None, open: Vec::new() } };
        let unique = |n: &str| found.unique.contains(n);
        // What ends by doing nothing: its field may be emptied, and it is not put back when
        // nothing reads it again.
        let copied = |n: &str| unique(n) || found.facts.values().flatten().filter(|(m, _)| m == n).all(|(_, state)| *state == Kept::Copied);
        let borrower = |n: &str| pins.borrowers.contains_key(n);
        // The fields that borrow it are emptied just before anything is done with its own.
        let none = |slot: &str| Statement::Assign { target: field(slot), operation: "=", value: name("None") };
        let empty = |n: &str| pins.around(n).into_iter().map(|d| none(&d));
        // The field a local is kept in where a state begins.
        let slot = |state: usize, n: &str| -> String {
            let marks = self.begins(state);
            pins.slot(n, &marks.iter().flat_map(|at| borrowed_at(found, *at)).filter(|(d, o)| *d == n && pins.owners.contains_key(*o)).map(|(_, o)| o).collect())
        };
        // The other fields that borrow what this one of `n` does, where one of the two may write it.
        let beside = |n: &str, slot: &str| -> Vec<Statement> {
            let Some((_, owners)) = pins.slots.get(n).into_iter().flatten().find(|(s, _)| s == slot) else { return Vec::new() };
            pins.slots.iter().filter(|(d, _)| unique(n) || unique(d)).flat_map(|(_, slots)| slots).filter(|(s, set)| s != slot && set.iter().any(|o| owners.contains(o))).map(|(s, _)| none(s)).collect()
        };
        let exchange = |local: &str, n: &str| Statement::Expr(e(Expression::Call(Box::new(e(Expression::Field(Box::new(name(super::MEMORY)), "exchange".into()))),
            vec![e(Expression::Unary("&mut", Box::new(field(n)))), e(Expression::Unary("&mut", Box::new(name(local))))])));
        let take = |n: &str, ty: &Type, mutable: bool, state: usize| -> Vec<Statement> {
            let kept = slot(state, n);
            let (took, got) = (format!("gen#took#{n}"), format!("gen#got#{n}"));
            // A copy of what a `&mut` borrowed until now: that one's field is empty as it is read.
            if copied(n) && !unique(n) && pins.around(n).iter().any(|d| unique(pins.of(d))) {
                let mut out: Vec<Statement> = pins.around(n).into_iter().filter(|d| unique(pins.of(d))).map(|d| none(&d)).collect();
                out.push(Statement::Bind { mutable: false, name: took.clone(), ty: Some(option(ty)), value: field(n), proof: None });
                out.extend([some(name(&took), got.clone(), Some(ty.clone())), Statement::Bind { mutable, name: n.to_owned(), ty: Some(ty.clone()), value: name(&got), proof: None }]);
                return out;
            }
            if copied(n) && !unique(n) { return vec![some(field(&kept), got.clone(), Some(ty.clone())), Statement::Bind { mutable, name: n.to_owned(), ty: Some(ty.clone()), value: name(&got), proof: None }]; }
            let mut out = vec![Statement::Bind { mutable: true, name: took.clone(), ty: Some(option(ty)), value: name("None"), proof: None }];
            out.extend(empty(n));
            out.extend([exchange(&took, &kept), some(name(&took), got.clone(), Some(ty.clone())), Statement::Bind { mutable, name: n.to_owned(), ty: Some(ty.clone()), value: name(&got), proof: None }]);
            out
        };
        let put = |n: &str, ty: &Type, state: usize| -> Statement {
            let kept = slot(state, n);
            let back = format!("gen#put#{n}");
            let value = e(Expression::Call(Box::new(name("Some")), vec![name(n)]));
            if copied(n) { return Statement::Block(empty(n).chain(beside(n, &kept)).chain([Statement::Assign { target: field(&kept), operation: "=", value }]).collect()); }
            let mut out = vec![Statement::Bind { mutable: true, name: back.clone(), ty: Some(option(ty)), value, proof: None }];
            out.extend(empty(n));
            out.extend([exchange(&back, &kept), Statement::Match { value: name(&back), arms: vec![
                MatchArm { variant: "Some".into(), binding: Some(format!("gen#stale#{n}")), body: never(), nested: None, open: Vec::new() },
                MatchArm { variant: "None".into(), binding: None, body: vec![Statement::Block(Vec::new())], nested: None, open: Vec::new() },
            ] }]);
            Statement::Block(out)
        };
        // One that ended in its place: out of its field, and disposed of where the block ends.
        let gone = |n: &str, ty: &Type| -> Statement {
            let last = format!("gen#gone#{n}");
            let mut out = vec![Statement::Bind { mutable: true, name: last.clone(), ty: Some(option(ty)), value: name("None"), proof: None }];
            out.extend(empty(n));
            out.push(exchange(&last, n));
            Statement::Block(out)
        };
        let here = |state: usize, n: &str| self.entries[state].and_then(|mark| found.facts.get(&mark)).into_iter().flatten().find(|(m, _)| m == n).map(|(_, kept)| *kept).filter(|kept| *kept != Kept::Gone);
        let mut targets = Vec::with_capacity(states);
        let mut items = Vec::with_capacity(states);
        let mut names = Vec::with_capacity(states);
        let mut gives: Vec<BTreeSet<String>> = vec![BTreeSet::new(); states];
        for (state, block) in self.blocks.iter().enumerate() {
            let (to, out) = leaves_for(block);
            targets.push(to);
            items.push(out);
            let mut block = block.clone();
            for (n, ty, _) in kept.iter().filter(|(n, _, _)| borrower(n) && here(state, n).is_some()) {
                if bound_by_assignment(&mut block, n, ty) { gives[state].insert(n.clone()); }
            }
            names.push(named(&block));
        }
        let uses: Vec<BTreeSet<String>> = self.blocks.iter().zip(&names).map(|(block, names)| names - &binds(block)).collect();
        let kills: Vec<BTreeSet<String>> = self.blocks.iter().zip(&gives).map(|(block, gives)| gives | &binds(block)).collect();
        let live = live(&targets, &uses, &kills);
        // Whether a borrower is read again from where a state begins, itself or through one that
        // borrows it in its turn.
        fn read_again(pins: &Pins, live: &BTreeSet<String>, name: &str) -> bool {
            live.contains(name) || pins.owners.get(name).is_some_and(|by| by.iter().any(|d| read_again(pins, live, d)))
        }
        // Whether a local kept where a state begins, and read from there, borrows `n` there.
        let borrowed = |state: usize, n: &str| {
            let at = |mark: &u32| {
                let holds = |d: &str| borrower(d) && here(state, d).is_some() && (!copied(d) || read_again(pins, &live[state], d));
                found.dependents.get(mark).into_iter().flatten().any(|(d, o)| o.as_deref() == Some(n) && holds(d))
                    || found.inline.get(mark).into_iter().flatten().any(|(d, o)| o == n && holds(d))
            };
            self.entries[state].iter().any(at) || self.again.get(&(state as u64)).is_some_and(|marks| marks.iter().any(at))
        };
        let mut out = Vec::with_capacity(states);
        for state in 0..states {
            let mut placed = Placed::default();
            // Kept in another field where this state leaves for, so it is moved there.
            let moves = |n: &str| borrower(n) && here(state, n).is_some() && !gives[state].contains(n) && targets[state].iter().any(|to| here(*to, n).is_some() && read_again(pins, &live[*to], n) && slot(*to, n) != slot(state, n));
            // Two that are read again where this state begins, and one of them may write what both borrow.
            for (n, by) in &pins.owners {
                let held: Vec<&String> = by.iter().filter(|d| here(state, d).is_some() && read_again(pins, &live[state], d) && pins.slots[*d].iter().any(|(s, set)| *s == slot(state, d) && set.contains(n))).collect();
                if let Some(d) = held.iter().find(|d| unique(d)) && let Some(other) = held.iter().find(|other| other != &d) {
                    return Err(super::refuse(&self.span, &format!("`{d}` and `{other}` both borrow `{n}`, `{d}` may write it, and both are read after a `yield`: the generator keeps the two side by side, where one that may write is the only borrow. Keep one of them, and make the other from it after the `yield`")));
                }
            }
            let lends = |n: &str| items[state].iter().any(|at| found.dependents.get(at).into_iter().flatten().any(|(d, o)| d == ITEM && o.as_deref() == Some(n)) || found.inline.get(at).into_iter().flatten().any(|(d, o)| d == ITEM && o == n));
            // Whether each is read in its place, and whether the step has it in a local.
            let (mut in_place, mut local) = (BTreeSet::new(), BTreeSet::new());
            let mut emptied = BTreeSet::new();
            for (n, ty, mutable) in kept {
                let state_here = here(state, n);
                if state_here == Some(Kept::Maybe) {
                    return Err(super::refuse(&self.span, &format!("`{n}` is moved away on some paths to a place this generator may stop and kept on others, and a reference into it is kept past a `yield`: move it on every path, or on none")));
                }
                let after = targets[state].iter().any(|to| borrowed(*to, n)) || lends(n);
                let wanted = borrowed(state, n) || after;
                // Whether what borrows it where this state leaves may write it.
                let changes = |n: &str| targets[state].iter().any(|to| self.entries[*to].iter().any(|mark| found.inline.get(mark).into_iter().flatten().any(|(d, o)| o == n && unique(d) && read_again(pins, &live[*to], d))))
                    || lends(n) && items[state].iter().any(|at| found.unique_items.contains(at));
                if pins.placed(n) && wanted {
                    if state_here.is_none() {
                        return Err(super::refuse(&self.span, &format!("`{n}` is made and borrowed in one statement, and the reference is kept past a `yield`, so `{n}` has to be in its place first: bind it by a statement of its own in the list that yields, and borrow it after")));
                    }
                    if borrower(n) && changes(n) {
                        return Err(super::refuse(&self.span, &format!("`{n}` borrows another local, and a `&mut` into `{n}` is kept past a `yield`: the generator keeps `{n}` beside what it borrows, where it is not lent `&mut`. Take the `&mut` again after the `yield`")));
                    }
                    in_place.insert(n.clone());
                    // `pair.left = *left + 1`, the last use of what borrows `pair`: what is written is
                    // worked out first, and `pair` is then out of its place for the write.
                    let written = matches!(self.blocks[state].first(), Some(Statement::Assign { target, .. }) if root(target) == Some(n));
                    if written && !after && pins.placed(n) && !self.parameters.contains(n) {
                        in_place.remove(n);
                        placed.written = take(n, ty, *mutable, state);
                        if pins.owners.contains_key(n) { emptied.extend(pins.around(n)); }
                        local.insert(n.clone());
                    }
                    else if let Some(at) = written_in(&self.blocks[state], n).filter(|_| borrowed(state, n) || !changes(n)) {
                        let by: Vec<String> = pins.around(n).iter().map(|d| pins.of(d)).filter(|d| !d.contains('#')).collect::<BTreeSet<_>>().into_iter().map(|d| format!("`{d}`")).collect();
                        let by = if by.is_empty() { "an item it hands out".to_string() } else { by.join(", ") };
                        return Err(super::refuse(&at, &format!("`{n}` is changed here while a reference into it is kept past a `yield` ({by}): the generator keeps which local a reference borrows, not which part of it, so no part of `{n}` is changed meanwhile. Keep the parts in locals of their own, or change `{n}` after the reference's last use, in a statement of its own")));
                    }
                    // (Written whole or in part above, only what is written reads it here.)
                    let reads = match self.blocks[state].first() {
                        Some(Statement::Assign { value, .. }) if local.contains(n) => named(&[Statement::Expr(value.clone())]).contains(n),
                        _ => names[state].contains(n),
                    };
                    // Read here beside a `&mut` into it that is still in use: they are two parts of it.
                    if borrowed(state, n) && reads && let Some(d) = pins.owners.get(n).into_iter().flatten().find(|d| unique(d) && uses[state].contains(*d) && here(state, d).is_some()) {
                        return Err(super::refuse(&self.span, &format!("`{d}` and `{n}` both borrow `{n}`, one part of it and another, in one step, and `{d}` may write it: the generator keeps the two side by side, where one that may write is the only borrow. Keep the parts in locals of their own")));
                    }
                    // What borrows it may hold a `&mut` by the end of this state: it is reached in its
                    // place as that is made, and nothing else borrows it then.
                    if reads && pins.owners.get(n).is_some_and(|by| changes(n) || by.iter().any(|d| unique(d))) {
                        let makes = changes(n) && !borrowed(state, n);
                        let around: Vec<String> = pins.around(n).into_iter().filter(|d| makes || unique(pins.of(d))).collect();
                        placed.begin.extend(around.iter().map(|d| none(d)));
                        emptied.extend(around);
                        let lent = format!("gen#lent#{n}");
                        placed.begin.push(Statement::Bind { mutable: false, name: lent.clone(), ty: None, value: e(Expression::Unary(if makes { "&mut" } else { "&" }, Box::new(field(n)))), proof: None });
                        placed.begin.push(some(name(&lent), format!("{AT}{n}"), None));
                        placed.read.push(n.clone());
                    }
                    else if reads {
                        placed.begin.push(some(e(Expression::Unary(if changes(n) { "&mut" } else { "&" }, Box::new(field(n)))), format!("{AT}{n}"), None));
                        placed.read.push(n.clone());
                    }
                    continue;
                }
                let Some(_) = state_here else { continue };
                if gives[state].contains(n) { placed.bound.push((n.clone(), ty.clone())); local.insert(n.clone()); continue; }
                if !names[state].contains(n) && !moves(n) { continue; }
                if pins.owners.contains_key(n) { emptied.extend(pins.around(n)); }
                placed.begin.extend(take(n, ty, *mutable, state));
                local.insert(n.clone());
            }
            // Borrowers last: what each points at is in its place by then.
            placed.begin.sort_by_key(|statement| matches!(statement, Statement::Guard { binding, .. } if binding.starts_with(AT)));
            for to in &targets[state] {
                let mut leaving = Vec::new();
                let mut empties = emptied.clone();
                // What borrows others ends, or is put back, after what it borrows is back.
                for (n, ty, _) in kept.iter().filter(|(n, _, _)| pins.placed(n)).chain(kept.iter().filter(|(n, _, _)| !pins.placed(n))) {
                    let was = here(state, n).is_some();
                    let stays = here(*to, n).is_some();
                    // A copy that nothing reads again is not put back: what it borrows may be
                    // given a new value from here.
                    if borrower(n) && copied(n) && !read_again(pins, &live[*to], n) { continue; }
                    if in_place.contains(n) || was && !local.contains(n) {
                        if !stays && !copied(n) { empties.extend(pins.around(n)); leaving.push(gone(n, ty)); }
                        continue;
                    }
                    if stays { if pins.owners.contains_key(n) { empties.extend(pins.around(n)); } leaving.push(put(n, ty, *to)); }
                }
                // A borrower whose field was emptied and that is read later all the same holds
                // something else by now, which is lost with it.
                for emptied in &empties {
                    let d = pins.of(emptied);
                    if slot(*to, d) != *emptied { continue; }
                    let back = !in_place.contains(d) && local.contains(d) || here(state, d).is_none();
                    if !back && here(*to, d).is_some() && live[*to].contains(d) {
                        let (owners, _) = &pins.borrowers[d];
                        return Err(super::refuse(&self.span, &format!("`{d}` is kept past a `yield` and borrows `{}`, and `{}` is used here while `{d}` holds something else that is still read later: keep the two references in names of their own", owners.join("` or `"), owners.join("` or `"))));
                    }
                }
                placed.leaving.insert(*to, leaving);
            }
            out.push(placed);
        }
        Ok(out)
    }
}
