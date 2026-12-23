//! What a place may hold, read from its declared type (LIFETIMES-DESIGN.md §4.2).
//!
//! `&mut T` is invariant in `T`, so a value written into a place must have the place's own type,
//! lifetimes included. A loan set per parameter cannot say that: the union of the sets a type
//! names lets a value of one lifetime into a position of another (`put(p, P(x, x))` of `p: &mut
//! P<'a, 'b>` and `x: &'a U64`), and their intersection refuses a reference at the place's own
//! lifetime (`*slot = next` of `slot: &mut &'a T`). Here the type is walked, and each position is
//! judged by the lifetime or type parameter written there. A value is judged
//!
//! - by its own declared type where it has one (a parameter, a field read from one, a `let` of
//!   either): each lifetime must outlive the one wanted, or be it at an invariant position;
//! - part by part where it is built here (`Some(next)`, `P(x, y)`);
//! - otherwise by the loans it carries. Which position a loan is at is not known then, so each is
//!   held to every position it could be at.
//!
//! A call is judged the same way: matching the callee's type for the place with the place's
//! declared type says what the callee's names stand for, and so what its other arguments must be.
use super::*;
use super::lifetimes::{Body, Shapes, Var};

/// A signature's parameter types with every lifetime named and every alias written out, and
/// what its names stand for. Kept where a parameter is a place (`Reading::invariant`).
#[derive(Clone, PartialEq, Debug, Default)]
#[derive(witchy_library_image::Image)]
pub(super) struct Declared {
    pub(super) params: Vec<a::Type>,
    /// The result's, where it is a `&mut` (`Checker::declared_value`).
    pub(super) result: Option<a::Type>,
    /// A generic holder may contribute independent loans through a
    /// lifetime and through T. Check their positions at each return.
    pub(super) mixed_result: Option<Box<a::Type>>,
    /// `(longer, shorter)`, lifetimes and type parameters (`#T`): declared, implied by the types,
    /// or tied by a bound.
    pub(super) outlives: Vec<(String, String)>,
    pub(super) statics: BTreeSet<String>,
    pub(super) generics: Vec<String>,
    /// The type parameters that are brands: a name, which carries no loan.
    pub(super) brands: Vec<String>,
    /// Per parameter: its type writes two lifetimes one of which outlives the other (or one
    /// twice) in one place, so a callee may move a value from one position to the other.
    pub(super) mixes: Vec<bool>,
}
/// A lifetime nothing is asked of: the callee's own, for the length of the call.
const ANY: &str = "'#any";
/// `#within<T>`: a value made into a `T` by a bound's methods. All it carries must fit in `T`.
const WITHIN: &str = "#within";

impl Declared {
    pub(super) fn reaches(&self, from: &str, to: &str) -> bool {
        if from == to || to == ANY { return true; }
        if from == ANY { return false; }
        if from == "'static" || self.statics.contains(from) { return true; }
        let (mut seen, mut pending) = (BTreeSet::from([from]), vec![from]);
        while let Some(l) = pending.pop() {
            for (longer, shorter) in &self.outlives {
                if longer == l && seen.insert(shorter.as_str()) { if shorter == to { return true; } pending.push(shorter); }
            }
        }
        false
    }
    fn same(&self, a: &str, b: &str) -> bool { self.reaches(a, b) && self.reaches(b, a) }
    fn generic(&self, name: &str) -> bool { self.generics.iter().any(|g| g == name || name.strip_prefix(g.as_str()).is_some_and(|rest| rest.starts_with('.'))) }
    fn root<'n>(&self, name: &'n str) -> &'n str { if self.generics.iter().any(|g| g == name) { name } else { name.split_once('.').map_or(name, |(root, _)| root) } }
    fn brand(&self, name: &str) -> bool { self.brands.iter().any(|b| b == name) }
    /// Whether what `lifetime` stands for may be at a lifetime or type parameter (`#T`). A loan of
    /// what a parameter holds may be at any name its type writes inside, so every one of those
    /// must outlive `name`: `x: Option<&'b T>` is not given where `&'a T` is for `T: 'a` alone.
    pub(super) fn allows(&self, name: &str, lifetime: Lifetime) -> bool {
        let Some(t) = self.params.get(lifetime.parameter()) else { return false };
        match (lifetime, t) {
            (Lifetime::Own(_), a::Type::Borrow { lifetime: Some(own), .. }) => self.reaches(own, name),
            (Lifetime::Own(_), _) => false,
            (Lifetime::Part(_, k), a::Type::Named(_, arguments)) => {
                let at = arguments.iter().filter_map(|a| match a { a::Type::Lifetime(l) => Some(l), _ => None }).nth(k);
                at.is_some_and(|l| self.reaches(l, name)) && self.names_of(t).iter().filter(|n| n.starts_with('#')).all(|n| self.reaches(n, name))
            }
            (_, t) => {
                let inside = match t { a::Type::Borrow { inner, .. } => inner, t => t };
                self.names_of(inside).iter().all(|n| self.reaches(n, name))
            }
        }
    }
    /// The lifetimes and `#T`s a type names, each once. `ANY` and brands are none.
    fn names(&self, t: &a::Type, out: &mut BTreeSet<String>) {
        match t {
            a::Type::Borrow { inner, lifetime, .. } => { if let Some(l) = lifetime && l != ANY { out.insert(l.clone()); } self.names(inner, out); }
            a::Type::Lifetime(l) => if l != ANY { out.insert(l.clone()); },
            a::Type::Named(name, _) if name == "#Fn" || name == "#Once" => {}
            a::Type::Named(name, arguments) => {
                if self.generic(name) && !self.brand(name) {
                    out.insert(format!("#{}", self.root(name)));
                }
                for t in arguments { self.names(t, out); }
            }
            a::Type::Array { element: inner, .. } | a::Type::Slice(inner) => self.names(inner, out),
            a::Type::Record(fields) => for (_, t) in fields { self.names(t, out); },
            a::Type::Union(variants) => for t in variants.iter().filter_map(|(_, t)| t.as_ref()) { self.names(t, out); },
            a::Type::Unit => {}
        }
    }
    /// Whether a type names more than one lifetime or type parameter: its positions differ.
    pub(super) fn several(&self, t: &a::Type) -> bool { self.names_of(t).len() > 1 }
    fn names_of(&self, t: &a::Type) -> BTreeSet<String> { let mut out = BTreeSet::new(); self.names(t, &mut out); out }
    /// Whether a value of type `given` may be where one of type `wanted` is (Rust's subtyping).
    fn subtype(&self, given: &a::Type, wanted: &a::Type, v: Var, shapes: &Shapes, depth: usize) -> bool {
        if depth > 32 { return false; }
        let life = |a: &str, b: &str, v: Var| match v { Var::Bi => true, Var::Co => self.reaches(a, b), Var::Contra => self.reaches(b, a), Var::Inv => b == ANY || self.same(a, b) };
        match (given, wanted) {
            (_, a::Type::Named(name, inner)) if name == WITHIN => inner.iter().all(|t| self.names_of(t).iter().all(|to| self.names_of(given).iter().all(|from| self.reaches(from, to)))),
            (a::Type::Borrow { mutable: gm, inner: g, lifetime: Some(gl) }, a::Type::Borrow { mutable: wm, inner: w, lifetime: Some(wl) }) =>
                // A `&mut` lent on as `&` is read, not written.
                (gm == wm || *gm && v == Var::Co) && life(gl, wl, v) && self.subtype(g, w, if *wm { v.then(Var::Inv) } else { v }, shapes, depth + 1),
            (a::Type::Named(g, gs), a::Type::Named(w, ws)) => {
                if g != w || gs.len() != ws.len() { return false; }
                if g == "#Fn" || g == "#Once" { return gs == ws; }
                gs.iter().zip(ws).enumerate().all(|(k, (g_, w_))| { let v = v.then(shapes.var(g, k)); match (g_, w_) {
                    (a::Type::Lifetime(a), a::Type::Lifetime(b)) => life(a, b, v),
                    _ => self.subtype(g_, w_, v, shapes, depth + 1),
                } })
            }
            (a::Type::Slice(g), a::Type::Slice(w)) => self.subtype(g, w, v, shapes, depth + 1),
            (a::Type::Array { element: g, length: a }, a::Type::Array { element: w, length: b }) => a == b && self.subtype(g, w, v, shapes, depth + 1),
            (a::Type::Record(g), a::Type::Record(w)) => g.len() == w.len() && g.iter().zip(w).all(|((a, g), (b, w))| a == b && self.subtype(g, w, v, shapes, depth + 1)),
            (a::Type::Union(g), a::Type::Union(w)) => g.len() == w.len() && g.iter().zip(w).all(|((a, g), (b, w))| a == b && match (g, w) { (Some(g), Some(w)) => self.subtype(g, w, v, shapes, depth + 1), (None, None) => true, _ => false }),
            (a::Type::Unit, a::Type::Unit) => true,
            _ => false,
        }
    }
}

/// `explicit` of a parameter's type: itself where it writes every lifetime and no alias.
pub(super) fn explicit_parameter<'t>(t: &'t a::Type, shapes: &Shapes, counter: &mut usize) -> std::borrow::Cow<'t, a::Type> {
    if written_out(t, shapes) { std::borrow::Cow::Borrowed(t) } else { std::borrow::Cow::Owned(explicit(t, shapes, counter, 0)) }
}
fn written_out(t: &a::Type, shapes: &Shapes) -> bool {
    match t {
        a::Type::Unit => true,
        a::Type::Lifetime(l) => l != "'_",
        a::Type::Borrow { inner, lifetime, .. } => lifetime.as_ref().is_some_and(|l| l != "'_") && written_out(inner, shapes),
        a::Type::Named(name, _) if name == "#Fn" || name == "#Once" => true,
        a::Type::Named(name, arguments) => {
            !shapes.is_alias(name) && (shapes.lifetimes_of(name) == 0 || arguments.iter().any(|a| matches!(a, a::Type::Lifetime(_)))) && arguments.iter().all(|t| written_out(t, shapes))
        }
        a::Type::Array { element: t, .. } | a::Type::Slice(t) => written_out(t, shapes),
        a::Type::Record(fields) => fields.iter().all(|(_, t)| written_out(t, shapes)),
        a::Type::Union(variants) => variants.iter().filter_map(|(_, t)| t.as_ref()).all(|t| written_out(t, shapes)),
    }
}
/// A transparent equation at a method binder. Require an exact expansion
/// at explicit method lifetimes. A fresh elision or an impl's own region
/// cannot serve as evidence for a loan in the trait signature.
pub(super) fn same_lending_alias(left: &a::Type, right: &a::Type, shapes: &Shapes,
    regions: &a::Lifetimes, layouts: &Types, layout: Ty) -> bool {
    // Formation of a closed read with exactly one step and no
    // other family arguments has already checked the equation's
    // origin (project_step). The caller also checked equal layouts.
    // Compare that step before alias expansion replaces the family
    // by its private projection slot.
    fn step(t: &a::Type) -> Option<(&String, bool)> {
        match t {
            a::Type::Named(n, args) if n.starts_with("#Read#") => match args.as_slice() {
                [a::Type::Lifetime(l), receiver] if !receiver.names_lifetime() => Some((l, true)),
                _ => None,
            },
            a::Type::Borrow { lifetime: Some(l), inner, .. } if !inner.names_lifetime() => Some((l, false)),
            _ => None,
        }
    }
    if let Ty::Borrow { pointee, .. } = layout
        && let (Some((a, x)), Some((b, y))) = (step(left), step(right))
        && (x || y) && !layouts.carries(pointee.ty()) {
        return a == b && regions.names[regions.inherited..].contains(a);
    }
    let mut fresh = 0;
    let a = explicit_parameter(left, shapes, &mut fresh);
    let b = explicit_parameter(right, shapes, &mut fresh);
    if fresh != 0 || a != b || !written_out(&a, shapes) { return false; }
    let mut written = Vec::new();
    a.lifetimes_written(&mut written);
    // A bare generic argument can itself carry loans. In that case
    // equality above checks the same type slot on both sides.
    let local = &regions.names[regions.inherited..];
    written.iter().all(|l| local.contains(l))
}

/// A type with every alias written out and every elided lifetime given a name of its own, as
/// `Walk` names them.
pub(super) fn explicit(t: &a::Type, shapes: &Shapes, counter: &mut usize, depth: usize) -> a::Type {
    let mut fresh = || { *counter += 1; format!("'#{counter}") };
    if depth > 32 { return t.clone(); }
    match t {
        a::Type::Borrow { mutable, inner, lifetime } => {
            let lifetime = match lifetime { Some(l) if l != "'_" => l.clone(), _ => fresh() };
            a::Type::Borrow { mutable: *mutable, inner: Box::new(explicit(inner, shapes, counter, depth + 1)), lifetime: Some(lifetime) }
        }
        a::Type::Named(name, _) if name == "#Fn" || name == "#Once" => t.clone(),
        a::Type::Named(name, arguments) => {
            if let Some(body) = shapes.alias(name, arguments, &mut fresh) { return explicit(&body, shapes, counter, depth + 1); }
            let mut given: Vec<a::Type> = arguments.iter().filter_map(|a| match a { a::Type::Lifetime(l) => Some(a::Type::Lifetime(if l == "'_" { fresh() } else { l.clone() })), _ => None }).collect();
            if given.is_empty() { given.extend((0..shapes.lifetimes_of(name)).map(|_| a::Type::Lifetime(fresh()))); }
            given.extend(arguments.iter().filter(|a| !matches!(a, a::Type::Lifetime(_))).map(|t| explicit(t, shapes, counter, depth + 1)));
            a::Type::Named(name.clone(), given)
        }
        a::Type::Array { element, length } => a::Type::Array { element: Box::new(explicit(element, shapes, counter, depth + 1)), length: *length },
        a::Type::Slice(inner) => a::Type::Slice(Box::new(explicit(inner, shapes, counter, depth + 1))),
        a::Type::Record(fields) => a::Type::Record(fields.iter().map(|(n, t)| (n.clone(), explicit(t, shapes, counter, depth + 1))).collect()),
        a::Type::Union(variants) => a::Type::Union(variants.iter().map(|(n, t)| (n.clone(), t.as_ref().map(|t| explicit(t, shapes, counter, depth + 1)))).collect()),
        a::Type::Unit | a::Type::Lifetime(_) => t.clone(),
    }
}
/// `Declared::mixes` for one type.
pub(super) fn mixes(t: &a::Type, declared: &Declared, shapes: &Shapes, depth: usize) -> bool {
    if depth > 32 { return true; }
    match t {
        a::Type::Named(name, _) if name == "#Fn" || name == "#Once" => false,
        a::Type::Named(_, arguments) => {
            let lifetimes: Vec<&String> = arguments.iter().filter_map(|a| match a { a::Type::Lifetime(l) => Some(l), _ => None }).collect();
            lifetimes.iter().enumerate().any(|(i, a)| lifetimes.iter().enumerate().any(|(j, b)| i != j && declared.reaches(a, b)))
                || arguments.iter().any(|t| mixes(t, declared, shapes, depth + 1))
        }
        a::Type::Borrow { inner, .. } | a::Type::Array { element: inner, .. } | a::Type::Slice(inner) => mixes(inner, declared, shapes, depth + 1),
        a::Type::Record(fields) => fields.iter().any(|(_, t)| mixes(t, declared, shapes, depth + 1)),
        a::Type::Union(variants) => variants.iter().filter_map(|(_, t)| t.as_ref()).any(|t| mixes(t, declared, shapes, depth + 1)),
        a::Type::Unit | a::Type::Lifetime(_) => false,
    }
}

/// What a callee's names stand for in its caller's signature, read from one place.
#[derive(Default, Debug)]
pub(super) struct Binding { lifetimes: BTreeMap<String, String>, types: BTreeMap<String, a::Type> }
/// Why a callee's type for a place does not say what may be written there.
pub(super) enum Unbound {
    /// The types are written differently (an associated type, a projection of an owner).
    Unknown,
    /// The callee's type makes two lifetimes of the place's one, or one outlive the other,
    /// where they are not: (the place's, the place's).
    Differ(String, String),
}
impl Binding {
    /// Matches `callee` (in `theirs`' names) with the place's type `place` (in `ours`').
    fn bind(&mut self, callee: &a::Type, place: &a::Type, theirs: &Declared, ours: &Declared, depth: usize) -> std::result::Result<(), Unbound> {
        if depth > 32 { return Err(Unbound::Unknown); }
        let life = |this: &mut Self, l: &String, to: &String| match this.lifetimes.get(l) {
            Some(had) if !ours.same(had, to) => Err(Unbound::Differ(had.clone(), to.clone())),
            Some(_) => Ok(()),
            None => { this.lifetimes.insert(l.clone(), to.clone()); Ok(()) }
        };
        match (callee, place) {
            (a::Type::Named(name, arguments), _) if theirs.generic(name) => {
                if !arguments.is_empty() || !theirs.generics.contains(name) { return Err(Unbound::Unknown); }
                match self.types.get(name) {
                    Some(had) if had != place => {
                        let (a, b) = (ours.names_of(had), ours.names_of(place));
                        match a.iter().flat_map(|a| b.iter().map(move |b| (a, b))).find(|(a, b)| !ours.same(a, b)) { Some((a, b)) => Err(Unbound::Differ(a.clone(), b.clone())), None => Ok(()) }
                    }
                    Some(_) => Ok(()),
                    None => { self.types.insert(name.clone(), place.clone()); Ok(()) }
                }
            }
            (a::Type::Borrow { mutable: cm, inner: c, lifetime: Some(cl) }, a::Type::Borrow { mutable: pm, inner: p, lifetime: Some(pl) }) if cm == pm => {
                life(self, cl, pl)?;
                self.bind(c, p, theirs, ours, depth + 1)
            }
            (a::Type::Named(c, _), a::Type::Named(p, _)) if c == p && (c == "#Fn" || c == "#Once") => Ok(()),
            (a::Type::Named(c, cs), a::Type::Named(p, ps)) if c == p && cs.len() == ps.len() => {
                for (c, p) in cs.iter().zip(ps) { match (c, p) { (a::Type::Lifetime(c), a::Type::Lifetime(p)) => life(self, c, p)?, _ => self.bind(c, p, theirs, ours, depth + 1)? } }
                Ok(())
            }
            (a::Type::Slice(c), a::Type::Slice(p)) => self.bind(c, p, theirs, ours, depth + 1),
            (a::Type::Array { element: c, .. }, a::Type::Array { element: p, .. }) => self.bind(c, p, theirs, ours, depth + 1),
            (a::Type::Record(c), a::Type::Record(p)) if c.len() == p.len() => { for ((_, c), (_, p)) in c.iter().zip(p) { self.bind(c, p, theirs, ours, depth + 1)?; } Ok(()) }
            (a::Type::Union(c), a::Type::Union(p)) if c.len() == p.len() => { for ((_, c), (_, p)) in c.iter().zip(p) { if let (Some(c), Some(p)) = (c, p) { self.bind(c, p, theirs, ours, depth + 1)?; } } Ok(()) }
            (a::Type::Unit, a::Type::Unit) => Ok(()),
            _ => Err(Unbound::Unknown),
        }
    }
    /// A callee's outlives that the caller must have between the same lifetimes of the place.
    fn held(&self, theirs: &Declared, ours: &Declared) -> std::result::Result<(), Unbound> {
        for (a, to_a) in &self.lifetimes { for (b, to_b) in &self.lifetimes {
            if a != b && theirs.reaches(a, b) && !ours.reaches(to_a, to_b) { return Err(Unbound::Differ(to_a.clone(), to_b.clone())); }
        } }
        Ok(())
    }
    /// Whether every name of a callee's type is bound.
    fn binds(&self, t: &a::Type, theirs: &Declared) -> bool {
        theirs.names_of(t).iter().all(|name| name == "'static" || name.strip_prefix('#').map_or_else(|| self.lifetimes.contains_key(name), |g| self.types.contains_key(g)))
    }
    /// What the callee's type `t` for another parameter asks for, in the caller's names. A name
    /// the place does not bind asks for what it is said to outlive, the `pick`th (`most`: how
    /// many the widest has), or nothing.
    fn wanted(&self, t: &a::Type, theirs: &Declared, pick: usize, most: &mut usize) -> a::Type {
        let life = |l: &String, most: &mut usize| -> String {
            if let Some(to) = self.lifetimes.get(l) { return to.clone(); }
            let held: Vec<&String> = self.lifetimes.iter().filter(|(b, _)| theirs.reaches(l, b)).map(|(_, to)| to).collect();
            *most = (*most).max(held.len());
            if held.is_empty() { ANY.to_string() } else { held[pick % held.len()].clone() }
        };
        match t {
            a::Type::Borrow { mutable, inner, lifetime } => {
                let l = lifetime.as_ref().map(|l| life(l, most));
                a::Type::Borrow { mutable: *mutable, inner: Box::new(self.wanted(inner, theirs, pick, most)), lifetime: l }
            }
            a::Type::Lifetime(l) => a::Type::Lifetime(life(l, most)),
            a::Type::Named(name, arguments) if arguments.is_empty() && self.types.contains_key(name) => self.types[name].clone(),
            a::Type::Named(name, _) if theirs.generic(name) => {
                let from = format!("#{}", theirs.root(name));
                let held: Vec<a::Type> = self.types.iter().filter(|(g, _)| theirs.reaches(&from, &format!("#{g}"))).map(|(_, t)| t.clone())
                    .chain(self.lifetimes.iter().filter(|(l, _)| theirs.reaches(&from, l)).map(|(_, to)| a::Type::Lifetime(to.clone()))).collect();
                a::Type::Named(WITHIN.into(), held)
            }
            a::Type::Named(name, arguments) => a::Type::Named(name.clone(), arguments.iter().map(|t| self.wanted(t, theirs, pick, most)).collect()),
            a::Type::Slice(inner) => a::Type::Slice(Box::new(self.wanted(inner, theirs, pick, most))),
            a::Type::Array { element, length } => a::Type::Array { element: Box::new(self.wanted(element, theirs, pick, most)), length: *length },
            a::Type::Record(fields) => a::Type::Record(fields.iter().map(|(n, t)| (n.clone(), self.wanted(t, theirs, pick, most))).collect()),
            a::Type::Union(variants) => a::Type::Union(variants.iter().map(|(n, t)| (n.clone(), t.as_ref().map(|t| self.wanted(t, theirs, pick, most)))).collect()),
            a::Type::Unit => a::Type::Unit,
        }
    }
}
/// What a callee's signature asks of its other arguments, given the place's type.
pub(super) fn bound_at(theirs: &Declared, place: usize, ty: &a::Type, whole: bool, ours: &Declared) -> std::result::Result<Binding, Unbound> {
    let mut binding = Binding::default();
    let Some(callee) = theirs.params.get(place) else { return Err(Unbound::Unknown) };
    let callee = if whole { callee } else { match callee { a::Type::Borrow { inner, .. } => inner, _ => return Err(Unbound::Unknown) } };
    binding.bind(callee, ty, theirs, ours, 0)?;
    binding.held(theirs, ours)?;
    Ok(binding)
}
/// Each type the callee's parameter `other` must have under `binding` (`Binding::wanted`).
pub(super) fn asked(binding: &Binding, theirs: &Declared, other: usize) -> Vec<a::Type> {
    let Some(t) = theirs.params.get(other) else { return Vec::new() };
    let mut most = 1;
    let mut out = vec![binding.wanted(t, theirs, 0, &mut most)];
    for pick in 1..most { out.push(binding.wanted(t, theirs, pick, &mut 1)); }
    out
}

/// Whether an implementation's signature `given` takes every call its trait's `wanted` allows,
/// where a parameter is a place: `Err` names the parameter written and the one written there.
/// What the trait leaves to a type parameter of its own (`Self`) is not compared here.
pub(super) fn general(given: &Declared, wanted: &Declared, places: &[(usize, Vec<usize>)], shapes: &Shapes) -> std::result::Result<(), (usize, usize)> {
    for (place, others) in places {
        let Some(a::Type::Borrow { inner: at, .. }) = wanted.params.get(*place) else { continue };
        if wanted.names_of(at).iter().any(|n| n.starts_with('#')) { continue; }
        let binding = match bound_at(given, *place, at, false, wanted) {
            Ok(binding) => binding,
            Err(Unbound::Differ(..)) => return Err((*place, *place)),
            Err(Unbound::Unknown) => continue,
        };
        for other in others {
            if other == place { continue; }
            let Some(have) = wanted.params.get(*other) else { continue };
            if wanted.names_of(have).iter().any(|n| n.starts_with('#')) { continue; }
            if asked(&binding, given, *other).iter().any(|want| !wanted.subtype(have, want, Var::Co, shapes, 0)) { return Err((*place, *other)); }
        }
    }
    Ok(())
}

impl Checker<'_> {
    /// The declared type of a place reached from a parameter, or from a local bound to a value
    /// that has one, in this function's own lifetimes.
    pub(super) fn declared_place(&self, place: &Place) -> Option<a::Type> {
        let own = self.own.declared.as_ref()?;
        let mut t = if place.root < self.parameters { own.params.get(place.root as usize)? } else { self.declared_locals.get(&place.root)? }.clone();
        if place.pointer { let a::Type::Borrow { inner, .. } = t else { return None }; t = *inner; }
        for step in &place.projections {
            t = match (step, t) {
                (Projection::Index { .. }, a::Type::Array { element, .. }) => *element,
                (Projection::Field { ordinal }, t) => self.declared_field(t, *ordinal)?,
                _ => return None,
            };
        }
        Some(t)
    }
    /// What a `&` copied out from behind several references (`f.cur.r`) borrows, where its
    /// declared type names only lifetimes of one parameter's referent: what that parameter was
    /// given at those, as a field read from the parameter itself carries. The references on the
    /// way are read through and not kept.
    pub(super) fn copied_out(&mut self, value: &Expr) -> Option<Vec<u32>> {
        if self.own.through.is_empty() || !matches!(value.ty, Ty::Borrow { mutable: false, .. }) { return None; }
        let t = self.declared_value(value)?;
        let a::Type::Borrow { mutable: false, .. } = t else { return None };
        let own = self.own.declared.as_ref()?;
        let names = own.names_of(&t);
        if names.is_empty() || names.iter().any(|n| n.starts_with(['#', '?']) || n.starts_with("'#")) { return None; }
        let found = own.params.iter().enumerate().find_map(|(p, t)| {
            let a::Type::Borrow { inner, .. } = t else { return None };
            let a::Type::Named(_, arguments) = &**inner else { return None };
            if !self.own.through.keys().any(|(q, _)| *q == p) { return None; }
            let lifetimes: Vec<&String> = arguments.iter().filter_map(|t| match t { a::Type::Lifetime(l) => Some(l), _ => None }).collect();
            names.iter().map(|n| lifetimes.iter().position(|l| *l == n)).collect::<Option<Vec<_>>>().map(|at| (p as u32, at))
        });
        let (p, at) = found?;
        Some(at.into_iter().map(|k| self.path_loan(p, vec![THROUGH, PART + k as u32])).collect())
    }
    fn declared_field(&self, t: a::Type, ordinal: u32) -> Option<a::Type> {
        match t {
            a::Type::Record(fields) => Some(fields.into_iter().nth(ordinal as usize)?.1),
            a::Type::Named(name, arguments) => match self.shapes.parts_of(&name, &arguments)? {
                Body::Fields(fields) => Some(explicit(&fields.into_iter().nth(ordinal as usize)?.1, &self.shapes, &mut { 1 << 20 }, 0)),
                _ => None,
            },
            _ => None,
        }
    }
    /// The declared type of what a match arm names: the value of variant `tag` of a sum of the
    /// declared type `t`, or a reference to it where the sum is matched through one.
    pub(super) fn declared_payload(&self, t: &a::Type, tag: usize) -> Option<a::Type> {
        let part = |variants: &[(String, Option<a::Type>)]| variants.get(tag)?.1.clone();
        match t {
            a::Type::Borrow { mutable, lifetime, inner } if !matches!(**inner, a::Type::Borrow { .. }) => Some(a::Type::Borrow { mutable: *mutable, lifetime: lifetime.clone(), inner: Box::new(self.declared_payload(inner, tag)?) }),
            a::Type::Union(variants) => part(variants),
            a::Type::Named(name, arguments) => match self.shapes.parts_of(name, arguments)? {
                Body::Variants(variants) => Some(explicit(&part(&variants)?, &self.shapes, &mut { 1 << 20 }, 0)),
                _ => None,
            },
            _ => None,
        }
    }
    /// The declared type of a value, where it has one.
    pub(super) fn declared_value(&self, value: &Expr) -> Option<a::Type> {
        match &value.kind {
            Value::ReadPlace(place) | Value::Move { place, .. } => match self.declared_place(place)? {
                // A `&mut` reached through a reference is not copied out but lent on, so it lasts
                // no longer than that reference (`&*(*d).q` of `d: &'m mut D<'a>`).
                a::Type::Borrow { mutable: true, inner, .. } if place.pointer => {
                    let own = self.own.declared.as_ref()?;
                    let root = if place.root < self.parameters { own.params.get(place.root as usize)? } else { self.declared_locals.get(&place.root)? };
                    let a::Type::Borrow { lifetime, .. } = root else { return None };
                    Some(a::Type::Borrow { mutable: matches!(value.ty, Ty::Borrow { mutable: true, .. }), lifetime: lifetime.clone(), inner })
                }
                t => Some(t),
            },
            Value::Address(place) if place.pointer => {
                let Ty::Borrow { mutable, .. } = value.ty else { return None };
                let own = self.own.declared.as_ref()?;
                let root = if place.root < self.parameters { own.params.get(place.root as usize)? } else { self.declared_locals.get(&place.root)? };
                let a::Type::Borrow { lifetime, .. } = root else { return None };
                Some(a::Type::Borrow { mutable, lifetime: lifetime.clone(), inner: Box::new(self.declared_place(place)?) })
            }
            // What fields lead to from a reference no name holds: lent for that reference's
            // lifetime, as is a `&mut` found there; a `&` found there is copied out.
            Value::Part(reference, path) | Value::Deref(reference, path) => {
                let a::Type::Borrow { mutable, lifetime, inner } = self.declared_value(reference)? else { return None };
                let found = path.iter().try_fold(*inner, |t, ordinal| self.declared_field(t, *ordinal))?;
                match (&value.kind, found) {
                    (Value::Part(..), t) => Some(a::Type::Borrow { mutable, lifetime, inner: Box::new(t) }),
                    (_, a::Type::Borrow { mutable: true, inner, .. }) => Some(a::Type::Borrow { mutable: mutable && matches!(value.ty, Ty::Borrow { mutable: true, .. }), lifetime, inner }),
                    (_, t) => Some(t),
                }
            }
            Value::SliceWhole(reference, _) => match self.declared_value(reference)? {
                a::Type::Borrow { mutable, lifetime, inner } => match *inner { a::Type::Array { element, .. } => Some(a::Type::Borrow { mutable, lifetime, inner: Box::new(a::Type::Slice(element)) }), _ => None },
                _ => None,
            },
            Value::SliceAt(slice, ..) => match self.declared_value(slice)? {
                a::Type::Borrow { mutable, lifetime, inner } => match *inner { a::Type::Slice(element) => Some(a::Type::Borrow { mutable, lifetime, inner: element }), _ => None },
                _ => None,
            },
            _ => None,
        }
    }
    /// The declared type of a call's `&mut` result, which points at a place of exactly the type
    /// its signature writes (`returned_invariant`), under what its arguments' types say its names
    /// are. Any other result is read by the loans it carries.
    pub(super) fn declared_result(&self, theirs: &Declared, args: &[Expr]) -> Option<a::Type> {
        let (own, result) = (self.own.declared.as_ref()?, theirs.result.as_ref()?);
        let mut binding = Binding::default();
        for (argument, t) in args.iter().zip(&theirs.params) {
            if let Some(given) = self.declared_value(argument) { binding.bind(t, &given, theirs, own, 0).ok()?; }
        }
        binding.binds(result, theirs).then(|| binding.wanted(result, theirs, 0, &mut 0))
    }
    /// Whether a value carrying `loans` may be where one of the declared type `wanted` is: the
    /// first loan that may not (a loan of the value, where its declared type does not fit).
    pub(super) fn fits(&self, value: &Expr, wanted: &a::Type, loans: &[u32]) -> std::result::Result<(), u32> {
        let Some(own) = self.own.declared.as_ref() else { return loans.first().map_or(Ok(()), |loan| Err(*loan)) };
        if loans.is_empty() || own.names_of(wanted).is_empty() && !matches!(wanted, a::Type::Named(name, _) if name == WITHIN) { return Ok(()); }
        if self.declared_value(value).is_some_and(|given| own.subtype(&given, wanted, Var::Co, &self.shapes, 0)) { return Ok(()); }
        let whole = self.loans_fit(own, wanted, loans);
        if whole.is_ok() { return whole; }
        // Built here: each part is held to its own type.
        let parts: Option<Vec<(&Expr, a::Type)>> = match (&value.kind, wanted) {
            (Value::Aggregate(values), a::Type::Record(fields)) if values.len() == fields.len() => Some(values.iter().zip(fields.iter().map(|(_, t)| t.clone())).collect()),
            (Value::Aggregate(values), a::Type::Named(name, arguments)) => match self.shapes.parts_of(name, arguments) {
                Some(Body::Fields(fields)) if fields.len() == values.len() => Some(values.iter().zip(fields.into_iter().map(|(_, t)| t)).collect()),
                _ => None,
            },
            (Value::Sum { arm, payload }, a::Type::Union(variants)) => variants.get(*arm as usize).map(|(_, t)| t.iter().map(|t| (&**payload, t.clone())).collect()),
            (Value::Sum { arm, payload }, a::Type::Named(name, arguments)) => match self.shapes.parts_of(name, arguments) {
                Some(Body::Variants(variants)) => variants.into_iter().nth(*arm as usize).map(|(_, t)| t.into_iter().map(|t| (&**payload, t)).collect()),
                _ => None,
            },
            _ => None,
        };
        let Some(parts) = parts else { return whole };
        for (part, t) in parts { if self.layouts.carries(part.ty) { self.fits(part, &explicit(&t, &self.shapes, &mut { 1 << 20 }, 0), loans)?; } }
        Ok(())
    }
    /// A call's argument `other` beside a place of declared type `place` (`bound_at`).
    pub(super) fn fits_place(&self, theirs: &Declared, binding: Option<&Binding>, place: &a::Type, other: usize, value: &Expr, loans: &[u32]) -> std::result::Result<(), u32> {
        let Some(own) = self.own.declared.as_ref() else { return loans.first().map_or(Ok(()), |loan| Err(*loan)) };
        let anywhere = || vec![a::Type::Named(WITHIN.into(), vec![place.clone()])];
        let mut asks = binding.map_or_else(anywhere, |binding| asked(binding, theirs, other));
        // Listed beside the place for what it may do, not for a name it shares with it (a
        // function value): what it carries may land anywhere there.
        if asks.iter().all(|t| own.names_of(t).is_empty()) { asks = anywhere(); }
        for wanted in &asks {
            match (&value.kind, wanted) {
                // `&local`: what is written is what the local holds, not its address.
                (Value::Address(at), a::Type::Borrow { lifetime: Some(l), inner, .. }) if !at.pointer && l == ANY => {
                    let held = Expr { ty: at.ty, kind: Value::ReadPlace(at.clone()) };
                    self.fits(&held, inner, loans)?;
                }
                _ => self.fits(value, wanted, loans)?,
            }
        }
        Ok(())
    }
    /// `fits`, by the loans alone: at a reference, each must be within the reference's own
    /// lifetime, and what may be inside its referent within every lifetime written there. A
    /// type parameter written inside asks nothing: it is one type in this function, lifetimes
    /// included, so a value of it is one whatever loans stand for it. Only a value made into one
    /// (`WITHIN`) is held to it.
    fn loans_fit(&self, own: &Declared, wanted: &a::Type, loans: &[u32]) -> std::result::Result<(), u32> {
        let (outer, inside) = match wanted {
            a::Type::Borrow { lifetime: Some(l), inner, .. } => (Some(l.as_str()), own.names_of(inner)),
            t => (None, own.names_of(t)),
        };
        let made = matches!(wanted, a::Type::Named(name, _) if name == WITHIN);
        let inside: Vec<&String> = inside.iter().filter(|name| made || !name.starts_with('#')).collect();
        for loan in loans {
            let Some(lifetime) = self.lifetime_of(*loan & !UNIQUE) else { return Err(*loan) };
            if self.own.statics.contains(&lifetime) { continue; }
            // A reference into what `p` points at reaches what `p`'s referent holds too.
            let reached = match lifetime {
                Lifetime::Own(p) if outer.is_some() && matches!(self.locals[p].ty, Ty::Borrow { pointee, .. } if self.layouts.carries(pointee.ty()) || matches!(pointee.ty(), Ty::Param { .. })) => Some(Lifetime::Inner(p)),
                _ => None,
            };
            let fits = outer.is_none_or(|l| l == ANY || own.allows(l, lifetime))
                && inside.iter().all(|name| own.allows(name, lifetime) && reached.is_none_or(|reached| own.allows(name, reached)));
            if !fits { return Err(*loan); }
        }
        Ok(())
    }
    /// After a call given a place whose type for the callee mixes its lifetimes (`Declared::mixes`):
    /// what each value there holds at one position may be at another.
    pub(super) fn mixed(&mut self, loans: &[u32]) {
        let start = loans.iter().map(|loan| self.decode(loan & !UNIQUE).0).collect();
        for local in self.write_targets(start) {
            if let Some(held) = self.holds.get_mut(&local) && (held.positions.is_some() || held.through.is_some()) { held.positions = None; held.through = None; self.joins += 1; }
        }
    }
    /// A `let` of a value with a declared type keeps it: a reference bound once is never given
    /// another value, and what it points at keeps its type.
    pub(super) fn declare_local(&mut self, local: &Local, value: &Expr, written: &std::ops::Range<usize>) {
        let called = self.declared_call.take().filter(|(at, _)| at == written).map(|(_, t)| t);
        if local.mutable { return; }
        // An immutable holder built one field at a time keeps the same
        // declared origins when returned by name. Only record the result
        // type on direct evidence for each borrowing field.
        if !matches!(local.ty, Ty::Borrow { .. }) {
            if local.ty == self.result && let Some(d) = self.own.declared.as_ref()
                && let Some(result) = d.mixed_result.as_deref()
                && let Some(actual) = self.declared_value(value).or_else(|| {
                    let Value::Aggregate(fields) = &value.kind else { return None };
                    for (i, field) in fields.iter().enumerate() {
                        if !self.layouts.carries(field.ty) { continue; }
                        let wanted = self.declared_field(result.clone(), i as u32)?;
                        let have = self.declared_value(field)?;
                        if !d.subtype(&have, &wanted, Var::Co, &self.shapes, 0) { return None; }
                    }
                    Some(result.clone())
                }) {
                self.declared_locals.insert(local.id, actual);
            }
            return;
        }
        if let Some(t) = self.declared_value(value).or(called.filter(|_| matches!(value.kind, Value::Call(_)))) { self.declared_locals.insert(local.id, t); }
    }

    pub(super) fn declared_return(&self, value: &Expr) -> bool {
        self.own.declared.as_ref().is_some_and(|d| d.mixed_result.as_deref().is_some_and(|wanted|
            self.declared_value(value).is_some_and(|given| d.subtype(&given, wanted, Var::Co, &self.shapes, 0))))
    }
}
/// The signature's declared types, for `Reading::declared`.
pub(super) fn declared(f: &a::Function, params: Vec<a::Type>, result: Option<a::Type>, outlives: Vec<(String, String)>, statics: &BTreeSet<String>, brands: Vec<String>, shapes: &Shapes) -> Declared {
    let mut out = Declared { params, result, mixed_result: None, outlives, statics: statics.clone(), generics: f.generics.clone(), brands, mixes: Vec::new() };
    out.mixes = out.params.iter().map(|t| mixes(t, &out, shapes, 0)).collect();
    out
}
