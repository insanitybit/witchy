//! Lifetime positions, read from today's signatures (LIFETIMES-DESIGN.md §4, stage 1: no
//! surface yet). A lifetime names a set of loans.
//!
//! Each parameter has at most two lifetimes. `Own(p)` is the reference itself: the loan a
//! caller's `&place` or `&mut place` takes on the place it points at (a reference parameter
//! only). `Inner(p)` is what the value given already borrows: the references the referent
//! holds, for a reference to a view, and every loan of a value given whole (a view, a
//! closure, a value of a type parameter that may hold a reference).
//!
//! The result has one position per variant when its clauses speak of variants
//! (`borrows Ok from left`), and otherwise one, the whole. Each position lists the lifetimes
//! a value there may carry. A caller instantiates each to the loans its argument took there,
//! and has every other loan free when the call returns (check/calls/named.rs); a body is held
//! to the same list at each `return` (statements.rs, `returned_sources`).
//!
//! Today's signatures are read as if annotated:
//! - no clause: the union of every parameter's lifetimes, less those no reference in the
//!   result's type can carry (`carries`): `map.get(&key)` keeps the map and not the key;
//! - `borrows [Variant] from p`: `Own(p)` and `Inner(p)` at that variant, or at every one;
//! - `borrows [Variant] from past p`: `Inner(p)` only;
//! - a type parameter is a position of its own: a result of type `T` carries what the
//!   arguments whose types mention `T` carry there, and nothing of an argument whose type
//!   does not (§4.6).
use super::*;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Lifetime {
    Own(usize),
    Inner(usize),
}
impl Lifetime {
    pub(super) fn parameter(self) -> usize { match self { Lifetime::Own(p) | Lifetime::Inner(p) => p } }
}

/// A signature's lifetimes as stage 1 reads them (see the module's comment).
#[derive(Clone, PartialEq, Default, Debug)]
pub(super) struct Reading {
    /// Per position of the result, the lifetimes a value there may carry.
    pub(super) positions: Vec<Vec<Lifetime>>,
    /// The positions are the result's variants, in order; otherwise there is one, the whole.
    pub(super) by_variant: bool,
    /// The clauses as written, per variant (`None`: the clause says nothing of it): what a
    /// refusal names.
    pub(super) clauses: Vec<Option<Vec<usize>>>,
    /// The parameters the clauses name `past`.
    pub(super) past: Vec<usize>,
    /// The reference parameters no position carries by the types alone: a refusal at a
    /// `return` says so.
    pub(super) unreachable: Vec<usize>,
}
impl Reading {
    /// Whether some position of the result may carry `lifetime`.
    pub(super) fn allows(&self, lifetime: Lifetime) -> bool { self.positions.iter().any(|position| position.contains(&lifetime)) }
    /// Whether no clause leaves parameter `p` out: there is none, or one that names it, or a
    /// variant one says nothing of.
    pub(super) fn unclaused(&self, p: usize) -> bool { self.clauses.is_empty() || self.clauses.iter().any(|from| from.as_ref().is_none_or(|from| from.contains(&p))) }
    /// Whether the position may carry some lifetime of parameter `p`.
    pub(super) fn names(position: &[Lifetime], p: usize) -> bool { position.iter().any(|lifetime| lifetime.parameter() == p) }
    /// Every lifetime of every parameter, at one position: what a call carries where the
    /// signature says nothing a caller can rely on.
    pub(super) fn whole(params: &[Ty]) -> Reading {
        Reading { positions: vec![everything(params)], ..Reading::default() }
    }
}
fn everything(params: &[Ty]) -> Vec<Lifetime> {
    params.iter().enumerate().flat_map(|(p, t)| match t { Ty::Borrow { .. } => vec![Lifetime::Own(p), Lifetime::Inner(p)], _ => vec![Lifetime::Inner(p)] }).collect()
}

/// Reads every signature's lifetimes, once all are declared (a trait's methods say whether
/// the trait gives a way into a value of a type parameter bounded by it).
pub(super) fn read_lifetimes(signatures: &mut BTreeMap<String, Signature>, layouts: &Types) {
    // A trait is closed when each of its methods gives back a value of a fixed type that holds
    // no reference (`Hash.hash`, `Eq.eq`, `Discard.discard`): calling one gives a function
    // nothing it could return a reference to. Any other trait, a call trait
    // (`F: fn(&K) -> &V`) and a name that is no trait here open a way into a value of the
    // parameter it bounds.
    let mut closed: BTreeMap<String, bool> = BTreeMap::new();
    for (name, sig) in signatures.iter() {
        if !sig.required { continue; }
        let Some((owner, _)) = name.split_once('.') else { continue };
        let gives = !layouts.parameters_of(sig.result).is_empty() || layouts.lends(sig.result);
        *closed.entry(owner.to_string()).or_insert(true) &= !gives;
    }
    for sig in signatures.values_mut() {
        // A trait's own method is whatever each implementation makes it; a function with a way
        // into a value of a type parameter may make one value of another. Either reads its
        // type parameters as any type at all, and so as able to hold anything.
        let open = sig.required || sig.bounds.iter().flatten().any(|bound| !matches!(bound.as_str(), "Any" | "Borrowed" | "Brand" | "Fresh")
            && closed.get(crate::compiler::methods::bound_name(bound)).copied() != Some(true));
        let clauses = std::mem::take(&mut sig.reading.clauses);
        let past = std::mem::take(&mut sig.reading.past);
        sig.reading = read(&sig.params, sig.result, clauses, past, open, layouts);
    }
}

/// One signature's reading, from its types and its clauses (already checked against them).
fn read(params: &[Ty], result: Ty, clauses: Vec<Option<Vec<usize>>>, past: Vec<usize>, open: bool, layouts: &Types) -> Reading {
    let _loan_time = crate::compiler::loan_time::span();
    let lends = layouts.lends(result);
    let unreachable: Vec<usize> = if !lends { Vec::new() } else {
        params.iter().enumerate().filter(|(_, parameter)| matches!(parameter, Ty::Borrow { .. }) && !carries(layouts, **parameter, result, open)).map(|(p, _)| p).collect()
    };
    let own = |p: usize| -> bool {
        let Ty::Borrow { mutable, pointee } = params[p] else { return false };
        // `past p`: what the referent holds, not the referent. A `&mut` comes from no value's
        // references, so a result that holds one is read whole.
        if past.contains(&p) && !layouts.lends_unique(result) { return false; }
        // A reference to a view, when no reference in the result can point into the view's
        // own storage (its fields, not what they point at): `Words.next(&words)` gives a
        // `Span` of the text `words` borrows, never a part of `words`. A reference to a type
        // parameter's value could be one to the view itself.
        !(lends && !mutable && layouts.lends(pointee.ty()) && !layouts.lends_unique(pointee.ty()) && !layouts.holds_borrowed_parameter(result)
            && !layouts.references(result).iter().any(|(_, part)| layouts.owns_storage_of(pointee.ty(), *part) || !layouts.parameters_of(*part).is_empty()))
    };
    let lifetimes = |p: usize| -> Vec<Lifetime> {
        if unreachable.contains(&p) { return Vec::new(); }
        match params[p] {
            Ty::Borrow { .. } if own(p) => vec![Lifetime::Own(p), Lifetime::Inner(p)],
            _ => vec![Lifetime::Inner(p)],
        }
    };
    let all: Vec<Lifetime> = (0..params.len()).flat_map(lifetimes).collect();
    let (positions, by_variant) = if clauses.is_empty() { (vec![all], false) } else {
        (clauses.iter().map(|from| match from { None => all.clone(), Some(from) => from.iter().flat_map(|p| lifetimes(*p)).collect() }).collect(), true)
    };
    Reading { positions, by_variant, clauses, past, unreachable }
}

/// Whether a reference in `result` may carry what the reference parameter `parameter` lends,
/// by the two types alone: a `&mut` comes only from a `&mut`, a reference to an `A` points
/// only into a value that can hold an `A`, and a value of a type parameter declared
/// `Borrowed` carries what the parameters whose types mention it carry. Read `open`, a type
/// parameter is any type, so one in either type may hold the other.
fn carries(layouts: &Types, parameter: Ty, result: Ty, open: bool) -> bool {
    let Ty::Borrow { mutable, pointee } = parameter else { return true };
    if open && (!layouts.parameters_of(parameter).is_empty() || !layouts.parameters_of(result).is_empty()) { return true; }
    let given = layouts.parameters_of(parameter);
    layouts.parameters_of(result).into_iter().any(|t| layouts.borrowed_parameter(t) && given.contains(&t))
        || layouts.references(result).into_iter().any(|(unique, part)| (mutable || !unique) && layouts.can_hold(pointee.ty(), part))
}

/// What a holder carries: one set of loans per lifetime position of its type (§4.1). Stage 1
/// gives a type one position, the whole (`loans`), and a sum value a call gave, whose
/// signature reads its variants apart, one more per variant (`variants`): a `match` on it
/// gives each arm only its variant's. A view, a reference and a value of a type parameter
/// are each one position.
#[derive(Clone, PartialEq, Default, Debug)]
pub(super) struct Held {
    pub(super) loans: Vec<u32>,
    pub(super) variants: Option<Vec<Vec<u32>>>,
}
impl Held {
    pub(super) fn whole(loans: Vec<u32>) -> Held { Held { loans, variants: None } }
}
