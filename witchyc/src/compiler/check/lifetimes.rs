//! Lifetimes (LIFETIMES-DESIGN.md §3 and §4): Rust's surface, read as sets of loans.
//!
//! Each parameter has at most two lifetimes. `Own(p)` is the reference itself: the loan a
//! caller's `&place` or `&mut place` takes on the place it points at (a reference parameter
//! only). `Inner(p)` is what the value given already borrows: the references the referent
//! holds, for a reference, and every loan of a value given whole (a view, a closure, a value
//! of a type parameter).
//!
//! A lifetime parameter `'a` stands for the union of those lifetimes at every parameter
//! position where `'a` is written: `x: &'a T` gives it `Own(x)` (and `Inner(x)`, since what
//! `*x` borrows outlives `'a`), `s: Span<'a>` and `x: &Words<'a>` give it `Inner`. An elided
//! lifetime in a parameter is one of its own. `'a: 'b` adds `'a`'s set to `'b`'s, as does a
//! reference `&'b T` for every lifetime written inside `T`, and `T: 'b` for what a value of
//! `T` carries. A type parameter is a position of its own (§4.6): a result that names `T`
//! (or `T.Item`) carries `Inner` of every parameter whose type names it.
//!
//! The result has one position per variant when it is a sum whose variants name different
//! lifetimes, and otherwise one, the whole. Each position lists the lifetimes a value there
//! may carry. A caller instantiates each to the loans its argument took there, and has every
//! other loan free when the call returns (check/calls/named.rs); a body is held to the same
//! list at each `return` (loan_flow.rs, `returned_sources`).
//!
//! Elided lifetimes in the result follow Rust's rules (§3.3): the receiver's reference
//! lifetime for a method whose first parameter is `self: &...`; else the one lifetime among
//! the parameters, if there is exactly one; else the signature is refused ("missing lifetime
//! specifier"), with the signature to write.
use super::*;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub(super) enum Lifetime {
    Own(usize),
    Inner(usize),
    /// What a parameter given by value, of a type with several lifetime parameters
    /// (`p: Pair<'a, 'b>`), carries at one of them (§4.1). `Inner(p)` is every one of them.
    Part(usize, usize),
}
impl Lifetime {
    pub(super) fn parameter(self) -> usize { match self { Lifetime::Own(p) | Lifetime::Inner(p) | Lifetime::Part(p, _) => p } }
    /// Whether a position listing these lifetimes may carry `self`: `Inner(p)` covers each
    /// `Part(p, k)`.
    pub(super) fn within(self, position: &[Lifetime]) -> bool {
        position.contains(&self) || matches!(self, Lifetime::Part(p, _) if position.contains(&Lifetime::Inner(p)))
    }
}

/// A signature's lifetimes (see the module's comment).
#[derive(Clone, PartialEq, Default, Debug)]
pub(super) struct Reading {
    /// Per position of the result, the lifetimes a value there may carry.
    pub(super) positions: Vec<Vec<Lifetime>>,
    /// The positions are the result's variants, in order; otherwise there is one, the whole.
    pub(super) by_variant: bool,
    /// The positions are the lifetime parameters of the result's type, in order (a record or
    /// sum with several, `Pair<'a, 'b>`, §4.1).
    pub(super) by_lifetime: bool,
    /// Lifetimes that are `'static`: what the argument there carries must be nothing, and the
    /// body may give it anywhere.
    pub(super) statics: Vec<Lifetime>,
    /// How a refusal names each parameter's lifetimes: `Own`, as written (`'a`), or `None`
    /// where elided; and those inside.
    pub(super) own_names: Vec<Option<String>>,
    pub(super) inner_names: Vec<Vec<String>>,
    /// How a refusal names each position: the lifetimes written there.
    pub(super) spoken: Vec<Vec<String>>,
    /// `&mut` parameters whose referent names a lifetime another parameter is given at:
    /// (the `&mut` one, the others). An argument there may carry only what the place it
    /// writes through already borrows (§4.2, invariance).
    pub(super) invariant: Vec<(usize, Vec<usize>)>,
    /// Of those, the `&mut` parameters that are invariant only through a type parameter
    /// (`slot: &mut Holder<T>`): the body's own parameters there carry what its caller gave,
    /// which that caller held to this rule, so only what the body made is held to it.
    pub(super) generic_only: Vec<usize>,
    /// Of `statics`, those a type parameter's `T: 'static` asks for. An impl's own
    /// `impl<R: 'static>` says which types implement the trait, so a generic caller's type
    /// argument met it where the impl was chosen (`satisfies`): no stricter requirement.
    pub(super) bounded: Vec<Lifetime>,
    /// Where they differ from `positions`: what the body may return at each position
    /// (a parameter it holds as one loan set for several lifetimes).
    pub(super) body: Option<Vec<Vec<Lifetime>>>,
    /// Of what `body` leaves out, what a field read through a reference parameter to a record
    /// with several lifetimes may still give: (the parameter, the position) to the record's
    /// lifetime positions whose lifetime outlives one written there (`(*self).left` of `self:
    /// &Pair<'l, 'r>`, at `'l`).
    pub(super) through: BTreeMap<(usize, usize), Vec<usize>>,
}
impl Reading {
    /// Whether some position of the result may carry `lifetime`.
    pub(super) fn allows(&self, lifetime: Lifetime) -> bool { self.statics.contains(&lifetime) || self.positions.iter().any(|position| lifetime.within(position)) }
    /// Every lifetime of every parameter, at one position: what a call carries where the
    /// signature says nothing a caller can rely on.
    pub(super) fn whole(params: &[Ty]) -> Reading {
        Reading { positions: vec![everything(params)], ..Reading::default() }
    }
}
fn everything(params: &[Ty]) -> Vec<Lifetime> {
    params.iter().enumerate().flat_map(|(p, t)| match t { Ty::Borrow { .. } => vec![Lifetime::Own(p), Lifetime::Inner(p)], _ => vec![Lifetime::Inner(p)] }).collect()
}

/// What a declared type says of lifetimes: its lifetime parameters, its type parameters, and
/// what it is made of. A type the compiler writes (a generator's or a closure's record)
/// declares none, and one that holds a reference has one it does not name, `'#`, which every
/// lifetime in it is.
#[derive(Clone, Debug)]
struct Shape {
    lifetimes: Vec<String>,
    generics: Vec<String>,
    body: Body,
    made: bool,
}
#[derive(Clone, Debug)]
enum Body { Fields(Vec<(String, a::Type)>), Variants(Vec<(String, Option<a::Type>)>), Alias(a::Type) }

/// The compiler's own lifetime of a type it wrote.
const MADE: &str = "'#";
/// An elided lifetime of the result, before the rules give it one.
const ELIDED: &str = "'#elided";
/// A lifetime of a compiler-written type in the result: every parameter's (as an `impl Trait`
/// result captures every lifetime in scope).
const CAPTURED: &str = "'#captured";

/// Every declared type's shape, by the name the checker knows it by.
#[derive(Default)]
pub(super) struct Shapes { types: BTreeMap<String, Shape>, positional: std::cell::OnceCell<std::sync::Arc<BTreeMap<String, crate::compiler::semantic_types::Positional>>> }

fn refuse(span: &std::ops::Range<usize>, message: String) -> Diagnostic { Diagnostic::new("W0401", span.clone(), message) }
fn shown(name: &str) -> &str { name.split('@').next().unwrap_or(name) }

/// What one whole-program check has read already. Its declarations are read again when a body
/// finds that a function needs a contract (`checked_program`), and only contracts change
/// then: the types, and each signature's lifetimes, are read once.
#[derive(Default)]
struct Memo { shapes: Option<std::rc::Rc<Shapes>>, readings: BTreeMap<String, (std::ops::Range<usize>, Reading)>, conforms: bool }
thread_local! { static MEMO: std::cell::RefCell<Option<Memo>> = const { std::cell::RefCell::new(None) }; }
/// While it is held, readings are remembered (`checked_program`).
pub(super) struct Remembered(Option<Memo>);
impl Remembered {
    pub(super) fn begin() -> Remembered { Remembered(MEMO.with(|m| m.borrow_mut().replace(Memo::default()))) }
}
impl Drop for Remembered {
    fn drop(&mut self) { let before = self.0.take(); MEMO.with(|m| *m.borrow_mut() = before); }
}

impl Shapes {
    /// The program's types (`read_types`), once per check.
    pub(super) fn of(program: &a::Program) -> Result<std::rc::Rc<Shapes>> {
        if let Some(shapes) = MEMO.with(|m| m.borrow().as_ref().and_then(|m| m.shapes.clone())) { return Ok(shapes); }
        let shapes = std::rc::Rc::new(Shapes::read_types(program)?);
        MEMO.with(|m| if let Some(m) = m.borrow_mut().as_mut() { m.shapes = Some(shapes.clone()); });
        Ok(shapes)
    }
    /// Reads the program's types, and holds each written one to Rust's rule: a type that holds
    /// a reference declares its lifetimes, names them on every reference and type that has
    /// them, and declares none it does not use.
    fn read_types(program: &a::Program) -> Result<Shapes> {
        let mut types = BTreeMap::new();
        let mut spans = BTreeMap::new();
        for declaration in &program.declarations {
            let (name, lifetimes, generics, body, span) = match declaration {
                a::Declaration::Record { name, lifetimes, generics, fields, span, .. } => (name, lifetimes, generics, Body::Fields(fields.clone()), span.clone()),
                a::Declaration::Sum { name, lifetimes, generics, variants, span, .. } => (name, lifetimes, generics, Body::Variants(variants.clone()), span.clone()),
                a::Declaration::Alias { name, lifetimes, generics, ty } => (name, lifetimes, generics, Body::Alias(ty.clone()), 0..1),
                _ => continue,
            };
            let made = span == (0..0) || name.contains('#');
            spans.insert(name.clone(), span);
            types.insert(name.clone(), Shape { lifetimes: lifetimes.clone(), generics: generics.clone(), body, made });
        }
        let mut shapes = Shapes { types, ..Shapes::default() };
        // A type the compiler wrote holds a reference when a field is one, or is of a type
        // that has lifetimes: read to a fixed point.
        loop {
            let mut grown = false;
            let names: Vec<String> = shapes.types.keys().cloned().collect();
            for name in names {
                let shape = &shapes.types[&name];
                if !shape.made || !shape.lifetimes.is_empty() { continue; }
                let parts: Vec<a::Type> = shape.parts();
                if parts.iter().any(|t| shapes.borrows(t)) {
                    shapes.types.get_mut(&name).expect("listed").lifetimes = vec![MADE.to_string()];
                    grown = true;
                }
            }
            if !grown { break; }
        }
        for (name, shape) in &shapes.types {
            if shape.made { continue; }
            let span = spans.get(name).cloned().unwrap_or(0..0);
            let span = if span == (0..1) { 0..0 } else { span };
            let mut used = BTreeSet::new();
            for part in shape.parts() { shapes.declared_in(&part, name, shape, &span, &mut used)?; }
            if let Some(unused) = shape.lifetimes.iter().find(|l| !used.contains(*l)) {
                return Err(refuse(&span, format!("lifetime parameter `{unused}` of `{}` is never used: a type declares the lifetimes its references have (`&{unused} T`), and no more", shown(name))));
            }
        }
        Ok(shapes)
    }
    /// Whether a type written in a compiler-made type holds a reference, by what is known so far.
    fn borrows(&self, t: &a::Type) -> bool {
        match t {
            a::Type::Borrow { .. } => true,
            a::Type::Named(name, arguments) => self.types.get(name).is_some_and(|s| !s.lifetimes.is_empty()) || arguments.iter().any(|t| self.borrows(t)),
            a::Type::Array { element: inner, .. } | a::Type::Slice(inner) => self.borrows(inner),
            a::Type::Record(fields) => fields.iter().any(|(_, t)| self.borrows(t)),
            a::Type::Union(variants) => variants.iter().any(|(_, t)| t.as_ref().is_some_and(|t| self.borrows(t))),
            a::Type::Unit | a::Type::Lifetime(_) => false,
        }
    }
    /// A written type's field or variant: every lifetime named, each declared by the type.
    fn declared_in(&self, t: &a::Type, owner: &str, shape: &Shape, span: &std::ops::Range<usize>, used: &mut BTreeSet<String>) -> Result<()> {
        let missing = |what: String| {
            let header = std::iter::once("'a".to_string()).chain(shape.generics.iter().cloned()).collect::<Vec<_>>().join(", ");
            refuse(span, format!("missing lifetime specifier: {what} in `{}`; declare a lifetime on the type and name it there (`type {}<{header}>:` with `&'a T`)", shown(owner), shown(owner)))
        };
        let check = |lifetime: &str, used: &mut BTreeSet<String>| -> Result<()> {
            if lifetime == "'_" { return Err(missing("`'_` stands for no lifetime".into())); }
            if lifetime != "'static" && !shape.lifetimes.iter().any(|l| l == lifetime) { return Err(refuse(span, format!("use of undeclared lifetime name `{lifetime}` in `{}`: declare it, `type {}<{lifetime}>:`", shown(owner), shown(owner)))); }
            used.insert(lifetime.to_string());
            Ok(())
        };
        match t {
            a::Type::Borrow { inner, lifetime, .. } => {
                match lifetime { Some(l) => check(l, used)?, None => return Err(missing(format!("a reference `{}` names no lifetime", t.render()))) }
                self.declared_in(inner, owner, shape, span, used)
            }
            // A function type's lifetimes are its own, at each call.
            a::Type::Named(name, _) if name == "#Fn" || name == "#Once" => Ok(()),
            a::Type::Named(name, arguments) => {
                let given: Vec<&String> = arguments.iter().filter_map(|a| match a { a::Type::Lifetime(l) => Some(l), _ => None }).collect();
                let wanted = self.types.get(name).filter(|s| !s.made).map_or(0, |s| s.lifetimes.len());
                if given.is_empty() && wanted > 0 { return Err(missing(format!("`{}` has {wanted} lifetime parameter{} and names {}", shown(name), if wanted == 1 { "" } else { "s" }, if wanted == 1 { "it" } else { "them" }))); }
                self.arity(name, given.len(), span)?;
                for l in given { check(l, used)?; }
                for argument in arguments { self.declared_in(argument, owner, shape, span, used)?; }
                Ok(())
            }
            a::Type::Array { element: inner, .. } | a::Type::Slice(inner) => self.declared_in(inner, owner, shape, span, used),
            a::Type::Record(fields) => { for (_, t) in fields { self.declared_in(t, owner, shape, span, used)?; } Ok(()) }
            a::Type::Union(variants) => { for t in variants.iter().filter_map(|(_, t)| t.as_ref()) { self.declared_in(t, owner, shape, span, used)?; } Ok(()) }
            a::Type::Unit | a::Type::Lifetime(_) => Ok(()),
        }
    }
    /// A type given lifetime arguments is given none, or all it declares.
    fn arity(&self, name: &str, given: usize, span: &std::ops::Range<usize>) -> Result<()> {
        // A generic associated type (`Self.Item<'a>`) is given its own lifetimes.
        if given == 0 || name.contains('.') { return Ok(()); }
        let wanted = self.types.get(name).filter(|s| !s.made).map_or(0, |s| s.lifetimes.len());
        if given == 0 || given == wanted { return Ok(()); }
        Err(refuse(span, if wanted == 0 { format!("`{}` takes no lifetime arguments, and {given} {} given", shown(name), if given == 1 { "is" } else { "are" }) }
            else { format!("`{}` takes {wanted} lifetime argument{}, and {given} {} given: give all of them, or none where they may be elided", shown(name), if wanted == 1 { "" } else { "s" }, if given == 1 { "is" } else { "are" }) }))
    }
    /// A type with its lifetime and type parameters given these arguments.
    fn applied(&self, name: &str, arguments: &[a::Type], fresh: &mut dyn FnMut() -> String) -> Option<(Body, Vec<String>)> {
        let shape = self.types.get(name)?;
        let given: Vec<String> = arguments.iter().filter_map(|a| match a { a::Type::Lifetime(l) => Some(l.clone()), _ => None }).collect();
        let types: Vec<a::Type> = arguments.iter().filter(|a| !matches!(a, a::Type::Lifetime(_))).cloned().collect();
        let lifetimes: Vec<String> = if given.len() == shape.lifetimes.len() && !shape.made { given } else { shape.lifetimes.iter().map(|_| fresh()).collect() };
        let map: BTreeMap<String, String> = shape.lifetimes.iter().cloned().zip(lifetimes.iter().cloned()).collect();
        let typed: BTreeMap<String, a::Type> = shape.generics.iter().cloned().zip(types).collect();
        let made = if shape.made { lifetimes.first().cloned() } else { None };
        let put = |t: &a::Type| substitute(t, &map, &typed, made.as_deref());
        let body = match &shape.body {
            Body::Fields(fields) => Body::Fields(fields.iter().map(|(n, t)| (n.clone(), put(t))).collect()),
            Body::Variants(variants) => Body::Variants(variants.iter().map(|(n, t)| (n.clone(), t.as_ref().map(put))).collect()),
            Body::Alias(t) => Body::Alias(put(t)),
        };
        Some((body, lifetimes))
    }
}
impl Shapes {
    /// The types with several lifetime parameters, each a position of its own at a holder
    /// (§4.1), with what each field and variant reads (`Positional`).
    pub(super) fn positional(&self) -> std::sync::Arc<BTreeMap<String, crate::compiler::semantic_types::Positional>> {
        self.positional.get_or_init(|| {
            use crate::compiler::semantic_types::{Positional, PositionPart};
            let mut out = BTreeMap::new();
            for (name, shape) in &self.types {
                if shape.made || shape.lifetimes.len() < 2 { continue; }
                let part = |t: Option<&a::Type>| -> PositionPart {
                    let Some(t) = t else { return PositionPart::default() };
                    let (mut named, mut opaque) = (BTreeSet::new(), false);
                    self.named_positions(t, shape, &mut named, &mut opaque, 0);
                    let named = if opaque { (0..shape.lifetimes.len()).collect() } else { named.into_iter().collect() };
                    let inner = match t {
                        a::Type::Named(inner, arguments) if self.types.get(inner).is_some_and(|s| !s.made && s.lifetimes.len() >= 2) => {
                            let given: Vec<&String> = arguments.iter().filter_map(|a| match a { a::Type::Lifetime(l) => Some(l), _ => None }).collect();
                            (given.len() == self.types[inner].lifetimes.len()).then(|| given.iter().map(|l| shape.lifetimes.iter().position(|own| own == *l).into_iter().collect()).collect())
                        }
                        _ => None,
                    };
                    PositionPart { named, inner }
                };
                let parts = match &shape.body {
                    Body::Fields(fields) => fields.iter().map(|(_, t)| part(Some(t))).collect(),
                    Body::Variants(variants) => variants.iter().map(|(_, t)| part(t.as_ref())).collect(),
                    Body::Alias(_) => continue,
                };
                out.insert(name.clone(), Positional { count: shape.lifetimes.len(), parts });
            }
            std::sync::Arc::new(out)
        }).clone()
    }
    /// The positions of `shape` a written type names; `opaque` where it names one of the
    /// shape's type parameters, or a type whose lifetimes it does not write.
    fn named_positions(&self, t: &a::Type, shape: &Shape, named: &mut BTreeSet<usize>, opaque: &mut bool, depth: usize) {
        if depth > 32 { *opaque = true; return; }
        let life = |l: &String, named: &mut BTreeSet<usize>| if let Some(at) = shape.lifetimes.iter().position(|own| own == l) { named.insert(at); };
        match t {
            a::Type::Borrow { inner, lifetime, .. } => {
                match lifetime { Some(l) => life(l, named), None => *opaque = true }
                self.named_positions(inner, shape, named, opaque, depth + 1);
            }
            a::Type::Named(name, _) if name == "#Fn" || name == "#Once" => *opaque = true,
            a::Type::Named(name, arguments) => {
                let root = name.split_once('.').map_or(name.as_str(), |(root, _)| root);
                if arguments.is_empty() && shape.generics.iter().any(|g| g == name || g == root) { *opaque = true; return; }
                let given = arguments.iter().filter(|a| matches!(a, a::Type::Lifetime(_))).count();
                if self.types.get(name).is_some_and(|s| s.made || (given == 0 && !s.lifetimes.is_empty()) || matches!(s.body, Body::Alias(_))) { *opaque = true; }
                for argument in arguments {
                    match argument { a::Type::Lifetime(l) => life(l, named), t => self.named_positions(t, shape, named, opaque, depth + 1) }
                }
            }
            a::Type::Array { element: inner, .. } | a::Type::Slice(inner) => self.named_positions(inner, shape, named, opaque, depth + 1),
            a::Type::Record(fields) => for (_, t) in fields { self.named_positions(t, shape, named, opaque, depth + 1); },
            a::Type::Union(variants) => for t in variants.iter().filter_map(|(_, t)| t.as_ref()) { self.named_positions(t, shape, named, opaque, depth + 1); },
            a::Type::Lifetime(l) => life(l, named),
            a::Type::Unit => {}
        }
    }
}
impl Shape {
    fn parts(&self) -> Vec<a::Type> {
        match &self.body {
            Body::Fields(fields) => fields.iter().map(|(_, t)| t.clone()).collect(),
            Body::Variants(variants) => variants.iter().filter_map(|(_, t)| t.clone()).collect(),
            Body::Alias(t) => vec![t.clone()],
        }
    }
}
/// `t` with lifetimes renamed and type parameters given; in a compiler-written type (`made`),
/// every lifetime, written or elided, is the type's one.
fn substitute(t: &a::Type, lifetimes: &BTreeMap<String, String>, types: &BTreeMap<String, a::Type>, made: Option<&str>) -> a::Type {
    let life = |l: &String| made.map(str::to_string).unwrap_or_else(|| lifetimes.get(l).cloned().unwrap_or_else(|| l.clone()));
    match t {
        a::Type::Named(name, arguments) if arguments.is_empty() && types.contains_key(name) => types[name].clone(),
        a::Type::Named(name, arguments) => a::Type::Named(name.clone(), arguments.iter().map(|t| substitute(t, lifetimes, types, made)).collect()),
        a::Type::Borrow { mutable, inner, lifetime } => a::Type::Borrow { mutable: *mutable, inner: Box::new(substitute(inner, lifetimes, types, made)), lifetime: match (lifetime, made) { (_, Some(m)) => Some(m.to_string()), (Some(l), None) => Some(life(l)), (None, None) => None } },
        a::Type::Lifetime(l) => a::Type::Lifetime(life(l)),
        a::Type::Array { element, length } => a::Type::Array { element: Box::new(substitute(element, lifetimes, types, made)), length: *length },
        a::Type::Slice(inner) => a::Type::Slice(Box::new(substitute(inner, lifetimes, types, made))),
        a::Type::Record(fields) => a::Type::Record(fields.iter().map(|(n, t)| (n.clone(), substitute(t, lifetimes, types, made))).collect()),
        a::Type::Union(variants) => a::Type::Union(variants.iter().map(|(n, t)| (n.clone(), t.as_ref().map(|t| substitute(t, lifetimes, types, made)))).collect()),
        a::Type::Unit => a::Type::Unit,
    }
}

/// What one written type names: each lifetime (with whether it is a parameter's outermost
/// reference), each type parameter, and what outlives what by the type's own shape.
#[derive(Default)]
struct Named { lifetimes: Vec<(String, bool)>, parts: Vec<Option<usize>>, parameters: Vec<String>, implied: Vec<(String, String)> }
impl Named {
    fn push(&mut self, lifetime: String, top: bool, part: Option<usize>) { self.lifetimes.push((lifetime, top)); self.parts.push(part); }
}

/// A signature being read: its type parameters and how elided lifetimes are named.
struct Walk<'s> { shapes: &'s Shapes, generics: &'s [String], counter: usize, result: bool }
impl Walk<'_> {
    fn fresh(&mut self) -> String {
        if self.result { return ELIDED.to_string(); }
        self.counter += 1;
        format!("'#{}", self.counter)
    }
    /// `top`: the type is a parameter's own, so its outermost reference is `Own`.
    fn walk(&mut self, t: &a::Type, top: bool, out: &mut Named, depth: usize) {
        if depth > 32 { return; }
        match t {
            a::Type::Borrow { inner, lifetime, .. } => {
                let name = match lifetime { Some(l) if l != "'_" => l.clone(), _ => self.fresh() };
                out.push(name.clone(), top, None);
                let mut within = Named::default();
                self.walk(inner, false, &mut within, depth + 1);
                // `&'b T`: everything `T` names outlives `'b`.
                for (l, _) in &within.lifetimes { if *l != name { out.implied.push((l.clone(), name.clone())); } }
                for p in &within.parameters { out.implied.push((format!("#{p}"), name.clone())); }
                out.lifetimes.extend(within.lifetimes);
                out.parts.extend(within.parts);
                out.parameters.extend(within.parameters);
                out.implied.extend(within.implied);
            }
            a::Type::Named(name, _) if name == "#Fn" || name == "#Once" => {}
            a::Type::Named(name, arguments) => {
                let root = name.split_once('.').map_or(name.as_str(), |(root, _)| root);
                // A type parameter, or one's associated type; `Self.Item<'a>` names `'a` too.
                if arguments.iter().all(|a| matches!(a, a::Type::Lifetime(_))) && (self.generics.iter().any(|g| g == name) || self.generics.iter().any(|g| g == root)) {
                    out.parameters.push(root.to_string());
                    for argument in arguments {
                        if let a::Type::Lifetime(l) = argument { let l = if l == "'_" { self.fresh() } else { l.clone() }; out.push(l, false, None); }
                    }
                    return;
                }
                if let Some(shape) = self.shapes.types.get(name) {
                    let given: Vec<String> = arguments.iter().filter_map(|a| match a { a::Type::Lifetime(l) => Some(l.clone()), _ => None }).collect();
                    if let Body::Alias(_) = shape.body {
                        let result = self.result;
                        let mut fresh = || if result { ELIDED.to_string() } else { "'#alias".to_string() };
                        if let Some((Body::Alias(body), _)) = self.shapes.applied(name, arguments, &mut fresh) {
                            let body = if self.result { body } else { let mut counter = self.counter; let b = relabel(&body, &mut || { counter += 1; format!("'#{counter}") }); self.counter = counter; b };
                            self.walk(&body, top, out, depth + 1);
                        }
                        return;
                    }
                    // A parameter's own value of a type with several lifetimes carries a set at each.
                    let part = |k: usize| (top && !shape.made && shape.lifetimes.len() >= 2).then_some(k);
                    if shape.made && !shape.lifetimes.is_empty() {
                        let l = if self.result { CAPTURED.to_string() } else { self.fresh() };
                        out.push(l, false, None);
                    } else if given.len() == shape.lifetimes.len() {
                        for (k, l) in given.into_iter().enumerate() { let l = if l == "'_" { self.fresh() } else { l }; out.push(l, false, part(k)); }
                    } else {
                        for k in 0..shape.lifetimes.len() { let l = self.fresh(); out.push(l, false, part(k)); }
                    }
                }
                for argument in arguments.iter().filter(|a| !matches!(a, a::Type::Lifetime(_))) { self.walk(argument, false, out, depth + 1); }
            }
            a::Type::Array { element: inner, .. } | a::Type::Slice(inner) => self.walk(inner, false, out, depth + 1),
            a::Type::Record(fields) => for (_, t) in fields { self.walk(t, false, out, depth + 1); },
            a::Type::Union(variants) => for t in variants.iter().filter_map(|(_, t)| t.as_ref()) { self.walk(t, false, out, depth + 1); },
            a::Type::Unit | a::Type::Lifetime(_) => {}
        }
    }
}
/// The alias body with its own elided lifetimes made fresh.
fn relabel(t: &a::Type, fresh: &mut dyn FnMut() -> String) -> a::Type {
    match t {
        a::Type::Borrow { mutable, inner, lifetime } => a::Type::Borrow { mutable: *mutable, inner: Box::new(relabel(inner, fresh)), lifetime: Some(match lifetime { Some(l) if l != "'#alias" && l != "'_" => l.clone(), _ => fresh() }) },
        a::Type::Lifetime(l) if l == "'#alias" => a::Type::Lifetime(fresh()),
        a::Type::Named(name, arguments) => a::Type::Named(name.clone(), arguments.iter().map(|t| relabel(t, fresh)).collect()),
        a::Type::Array { element, length } => a::Type::Array { element: Box::new(relabel(element, fresh)), length: *length },
        a::Type::Slice(inner) => a::Type::Slice(Box::new(relabel(inner, fresh))),
        a::Type::Record(fields) => a::Type::Record(fields.iter().map(|(n, t)| (n.clone(), relabel(t, fresh))).collect()),
        a::Type::Union(variants) => a::Type::Union(variants.iter().map(|(n, t)| (n.clone(), t.as_ref().map(|t| relabel(t, fresh)))).collect()),
        other => other.clone(),
    }
}

/// The variants of a result type as written, in the order `names` lists them: the payload of
/// each, with the type's parameters given.
fn variants(shapes: &Shapes, t: &a::Type, names: &[String]) -> Option<Vec<Option<a::Type>>> {
    let listed: Vec<(String, Option<a::Type>)> = match t {
        a::Type::Named(name, arguments) if name == "Result" => {
            let types: Vec<&a::Type> = arguments.iter().filter(|a| !matches!(a, a::Type::Lifetime(_))).collect();
            let [ok, err] = types.as_slice() else { return None };
            vec![("Ok".into(), Some((*ok).clone())), ("Err".into(), Some((*err).clone()))]
        }
        a::Type::Named(name, arguments) => {
            let mut keep = || ELIDED.to_string();
            match shapes.applied(name, arguments, &mut keep)? {
                (Body::Variants(variants), _) => variants,
                (Body::Alias(body), _) => return variants(shapes, &body, names),
                _ => return None,
            }
        }
        a::Type::Union(variants) => variants.clone(),
        _ => return None,
    };
    names.iter().map(|name| listed.iter().find(|(n, _)| shown(n) == shown(name)).map(|(_, t)| t.clone())).collect()
}

/// A function's signature read for its lifetimes: its reading, or the refusal of a result
/// whose elided lifetime no rule gives.
pub(super) fn read(f: &a::Function, params: &[Ty], result: Ty, shapes: &Shapes, layouts: &Types) -> Result<Reading> {
    let _loan_time = crate::compiler::loan_time::span();
    let known = MEMO.with(|m| m.borrow().as_ref().and_then(|m| m.readings.get(&f.name).filter(|(at, _)| *at == f.span).map(|(_, r)| r.clone())));
    if let Some(reading) = known { return Ok(reading); }
    let reading = read_once(f, params, result, shapes, layouts)?;
    MEMO.with(|m| if let Some(m) = m.borrow_mut().as_mut() { m.readings.insert(f.name.clone(), (f.span.clone(), reading.clone())); });
    Ok(reading)
}
/// Whether a written type names one of these type parameters.
fn names_generic(t: &a::Type, generics: &[String]) -> bool {
    match t {
        a::Type::Named(name, arguments) => generics.contains(name) || generics.iter().any(|g| name.strip_prefix(g.as_str()).is_some_and(|rest| rest.starts_with('.'))) || arguments.iter().any(|t| names_generic(t, generics)),
        a::Type::Borrow { inner, .. } | a::Type::Array { element: inner, .. } | a::Type::Slice(inner) => names_generic(inner, generics),
        a::Type::Record(fields) => fields.iter().any(|(_, t)| names_generic(t, generics)),
        a::Type::Union(variants) => variants.iter().any(|(_, t)| t.as_ref().is_some_and(|t| names_generic(t, generics))),
        a::Type::Unit | a::Type::Lifetime(_) => false,
    }
}
fn read_once(f: &a::Function, params: &[Ty], result: Ty, shapes: &Shapes, layouts: &Types) -> Result<Reading> {
    if let Some(a::Made::Step { lent }) = f.made {
        let position = if lent { vec![Lifetime::Own(0), Lifetime::Inner(0)] } else { vec![Lifetime::Inner(0)] };
        return Ok(Reading { positions: vec![position], ..Reading::default() });
    }
    if params.len() != f.parameters.len() { return Ok(Reading::whole(params)); }
    let at = f.span.clone();
    // A result that holds no reference carries nothing, and with no lifetime written, no bound
    // and no `&mut` to a value that holds a lifetime nothing else is read: no `'static`, no
    // invariant position.
    // A type parameter in the result may be given a reference unless it is bounded `'static`.
    let generic_result = layouts.parameters_of(result).into_iter().any(|t| layouts.may_borrow(t));
    if !f.required && !layouts.lends(result) && !generic_result && f.lifetimes.types.is_empty() && f.lifetimes.outlives.is_empty()
        && !f.parameters.iter().any(|(_, t)| t.names_lifetime() || matches!(t, a::Type::Borrow { mutable: true, inner, .. } if shapes.borrows(inner) || names_generic(inner, &f.generics))) {
        for t in f.parameters.iter().map(|(_, t)| t).chain(std::iter::once(&f.result)) { arities(shapes, t, &at)?; }
        let n = params.len();
        return Ok(Reading { positions: vec![Vec::new()], own_names: vec![None; n], inner_names: vec![Vec::new(); n], spoken: vec![Vec::new()], ..Reading::default() });
    }
    let mut walk = Walk { shapes, generics: &f.generics, counter: 0, result: false };
    // Each parameter's lifetimes.
    let mut named: Vec<Named> = Vec::new();
    for (_, t) in &f.parameters {
        let mut out = Named::default();
        walk.walk(t, true, &mut out, 0);
        named.push(out);
    }
    for t in f.parameters.iter().map(|(_, t)| t).chain(std::iter::once(&f.result)) { arities(shapes, t, &at)?; }
    // The lifetimes among the parameters, each once, in order.
    let mut among: Vec<String> = Vec::new();
    for out in &named { for (l, _) in &out.lifetimes { if !among.contains(l) { among.push(l.clone()); } } }
    let mut sets: BTreeMap<String, BTreeSet<Lifetime>> = BTreeMap::new();
    let mut parameters: BTreeMap<String, BTreeSet<Lifetime>> = BTreeMap::new();
    let mut edges: Vec<(String, String)> = f.lifetimes.outlives.clone();
    for (t, l) in &f.lifetimes.types { edges.push((format!("#{t}"), l.clone())); }
    for (p, out) in named.iter().enumerate() {
        for ((l, top), part) in out.lifetimes.iter().zip(&out.parts) {
            let set = sets.entry(l.clone()).or_default();
            if *top { set.insert(Lifetime::Own(p)); }
            set.insert(match part { Some(k) => Lifetime::Part(p, *k), None => Lifetime::Inner(p) });
        }
        for t in &out.parameters { parameters.entry(t.clone()).or_default().insert(Lifetime::Inner(p)); }
        edges.extend(out.implied.iter().cloned());
    }
    // A trait's method: `Self`, the trait's parameters and its associated types are one set.
    // An impl may give them types that share lifetimes (`impl<'a> From<&'a U64> for
    // Wrapped<'a>`), and in Rust the types say so; read here per parameter, a result of `Self`
    // may carry what any of them carries.
    if f.required {
        let family: BTreeSet<Lifetime> = parameters.values().flatten().copied().collect();
        for g in &f.generics { parameters.insert(g.clone(), family.clone()); }
    }
    // A type parameter an associated type is bound to (`R` of `F: Make<T, Out = R>`): its
    // values come from the bound's methods, so it may carry what the bounded parameter and the
    // bound's type arguments carry (review of stage 2, round 4 `i2`).
    let mentions = |written: &str, name: &str| written.split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '#' || c == '.')).any(|word| word == name || word.split('.').next() == Some(name));
    for _ in 0..f.generics.len() {
        let mut grown = false;
        for projection in &f.projections {
            let Some(g) = f.generics.get(projection.parameter as usize) else { continue };
            let (bound, given) = (projection.ty.render(), projection.arguments.iter().map(|a| a.render()).collect::<Vec<_>>().join(" "));
            let mut from: BTreeSet<Lifetime> = parameters.get(g).cloned().unwrap_or_default();
            for h in f.generics.iter().filter(|h| mentions(&given, h)) { from.extend(parameters.get(h).cloned().unwrap_or_default()); }
            for h in f.generics.iter().filter(|h| *h != g && mentions(&bound, h)) {
                let set = parameters.entry(h.clone()).or_default();
                for l in &from { grown |= set.insert(*l); }
            }
        }
        if !grown { break; }
    }
    // A type parameter is a set too, under `#T`, so `T: 'a` and `&'a T` close over it.
    for (t, set) in &parameters { sets.insert(format!("#{t}"), set.clone()); }
    // `'a: 'static`, `T: 'static`: carries nothing.
    let static_names: BTreeSet<String> = std::iter::once("'static".to_string()).chain(edges.iter().filter(|(_, b)| b == "'static").map(|(a, _)| a.clone())).collect();
    for _ in 0..64 {
        let mut grown = false;
        for (longer, shorter) in &edges {
            if shorter == "'static" || static_names.contains(shorter) { continue; }
            let from = sets.get(longer).cloned().unwrap_or_default();
            let to = sets.entry(shorter.clone()).or_default();
            for l in from { grown |= to.insert(l); }
        }
        if !grown { break; }
    }
    for name in &static_names { sets.remove(name); }
    let mut statics: Vec<Lifetime> = Vec::new();
    // Those a type parameter's `T: 'static` asks for.
    let mut bounded: Vec<Lifetime> = Vec::new();
    for (p, out) in named.iter().enumerate() {
        for ((l, top), part) in out.lifetimes.iter().zip(&out.parts) {
            if static_names.contains(l) { statics.push(match (top, part) { (true, _) => Lifetime::Own(p), (false, Some(k)) => Lifetime::Part(p, *k), (false, None) => Lifetime::Inner(p) }); }
        }
        for t in &out.parameters { if static_names.contains(&format!("#{t}")) { statics.push(Lifetime::Inner(p)); bounded.push(Lifetime::Inner(p)); } }
    }
    statics.sort(); statics.dedup();
    // The result's positions, as written.
    walk.result = true;
    let sum = layouts.sum(result).map(|s| s.names.clone());
    let written: Vec<Option<a::Type>> = match sum.as_ref().and_then(|names| variants(shapes, &f.result, names)) {
        Some(each) => each,
        None => vec![Some(f.result.clone())],
    };
    let by_payload: Vec<Named> = written.iter().map(|t| { let mut out = Named::default(); if let Some(t) = t { walk.walk(t, false, &mut out, 0); } out }).collect();
    // Elision (§3.3).
    let elided = by_payload.iter().any(|out| out.lifetimes.iter().any(|(l, _)| l == ELIDED));
    let is_receiver = |name: &str| name == "self" || name.starts_with("self#");
    let receiver: Vec<String> = f.parameters.iter().zip(&named).take_while(|((name, _), _)| is_receiver(name))
        .filter(|((_, t), _)| matches!(t, a::Type::Borrow { .. })).filter_map(|(_, out)| out.lifetimes.iter().find(|(_, top)| *top).map(|(l, _)| l.clone())).collect();
    let given: Vec<String> = if !elided { Vec::new() }
        else if !receiver.is_empty() { receiver }
        else if among.len() == 1 { among.clone() }
        else { return Err(missing(f, &named, &among, shapes)); };
    let everything_set: BTreeSet<Lifetime> = sets.values().flatten().copied().chain(parameters.values().flatten().copied()).collect();
    let mut positions: Vec<Vec<Lifetime>> = Vec::new();
    let mut spoken: Vec<Vec<String>> = Vec::new();
    for out in &by_payload {
        let mut set: BTreeSet<Lifetime> = BTreeSet::new();
        let mut words = Vec::new();
        for (l, _) in &out.lifetimes {
            let ls: Vec<String> = if l == ELIDED { given.clone() } else { vec![l.clone()] };
            for l in ls {
                if l == CAPTURED { set.extend(everything_set.iter().copied()); continue; }
                if let Some(found) = sets.get(&l) { set.extend(found.iter().copied()); }
                if !words.contains(&l) { words.push(l); }
            }
        }
        for t in &out.parameters { if let Some(found) = sets.get(&format!("#{t}")) { set.extend(found.iter().copied()); } }
        positions.push(set.into_iter().collect());
        spoken.push(words);
    }
    // A result of a record with several lifetime parameters has a position for each (§4.1):
    // what it carries at each is what the lifetime written there names, and what its type
    // arguments carry is at every one.
    let mut by_lifetime = false;
    if let a::Type::Named(name, arguments) = &f.result && let Some(shape) = shapes.types.get(name).filter(|s| !s.made && s.lifetimes.len() >= 2 && matches!(s.body, Body::Fields(_))) {
        let written: Vec<String> = arguments.iter().filter_map(|a| match a { a::Type::Lifetime(l) if l != "'_" => Some(l.clone()), a::Type::Lifetime(_) => Some(ELIDED.to_string()), _ => None }).collect();
        let written = if written.len() == shape.lifetimes.len() { written } else { vec![ELIDED.to_string(); shape.lifetimes.len()] };
        let resolve = |l: &String, set: &mut BTreeSet<Lifetime>, words: &mut Vec<String>| {
            let ls: Vec<String> = if l == ELIDED { given.clone() } else { vec![l.clone()] };
            for l in ls {
                if l == CAPTURED { set.extend(everything_set.iter().copied()); continue; }
                if let Some(found) = sets.get(&l) { set.extend(found.iter().copied()); }
                if !words.contains(&l) { words.push(l); }
            }
        };
        let (mut shared, mut shared_words) = (BTreeSet::new(), Vec::new());
        for argument in arguments.iter().filter(|a| !matches!(a, a::Type::Lifetime(_))) {
            let mut out = Named::default();
            walk.walk(argument, false, &mut out, 0);
            for (l, _) in &out.lifetimes { resolve(l, &mut shared, &mut shared_words); }
            for t in &out.parameters { if let Some(found) = sets.get(&format!("#{t}")) { shared.extend(found.iter().copied()); } }
        }
        let mut each = Vec::new();
        let mut said = Vec::new();
        for l in &written {
            let (mut set, mut words) = (shared.clone(), Vec::new());
            resolve(l, &mut set, &mut words);
            for w in &shared_words { if !words.contains(w) { words.push(w.clone()); } }
            each.push(set.into_iter().collect::<Vec<_>>());
            said.push(words);
        }
        if each.iter().any(|p| *p != each[0]) {
            positions = each;
            spoken = said;
            by_lifetime = true;
        }
    }
    let by_variant = !by_lifetime && sum.is_some() && positions.len() > 1 && positions.iter().any(|p| *p != positions[0]);
    if !by_variant && !by_lifetime {
        let all: BTreeSet<Lifetime> = positions.iter().flatten().copied().collect();
        let words: Vec<String> = spoken.iter().flatten().fold(Vec::new(), |mut seen, w| { if !seen.contains(w) { seen.push(w.clone()); } seen });
        positions = vec![all.into_iter().collect()];
        spoken = vec![words];
    }
    // What the body may return at each position. A parameter whose type holds several
    // lifetimes its holder does not keep apart (`p: Pr<'x, 'y>` of an alias, `x: &Holder<'a,
    // 'b>` behind a reference) carries one loan set for all of them in the body, so returning
    // from it at `'y` is allowed only where every one of them outlives `'y` (review of stage 2,
    // `al8`). A caller still reads the result as carrying what it does.
    let reaches = |from: &String, to: &String| {
        let (mut seen, mut pending) = (BTreeSet::from([from.clone()]), vec![from.clone()]);
        while let Some(l) = pending.pop() {
            if &l == to { return true; }
            for (longer, shorter) in &edges { if *longer == l && seen.insert(shorter.clone()) { pending.push(shorter.clone()); } }
        }
        false
    };
    let mut body = positions.clone();
    for (k, position) in body.iter_mut().enumerate() {
        let words = spoken.get(k).cloned().unwrap_or_default();
        position.retain(|l| {
            let Lifetime::Inner(p) = l else { return true };
            let unsplit: BTreeSet<&String> = named[*p].lifetimes.iter().zip(&named[*p].parts).filter(|((_, top), part)| !*top && part.is_none()).map(|((l, _), _)| l).collect();
            unsplit.len() < 2 || unsplit.iter().all(|m| words.iter().any(|w| reaches(m, w)) || static_names.contains(*m))
        });
    }
    // A reference to a record with several lifetimes and no type arguments: a field read
    // through it carries the lifetimes its type names, each of which is judged on its own.
    let mut through = BTreeMap::new();
    for (p, (_, t)) in f.parameters.iter().enumerate() {
        let a::Type::Borrow { inner, .. } = t else { continue };
        let a::Type::Named(name, arguments) = inner.as_ref() else { continue };
        let Some(shape) = shapes.types.get(name).filter(|s| !s.made && s.lifetimes.len() >= 2 && matches!(s.body, Body::Fields(_))) else { continue };
        let given: Vec<&String> = arguments.iter().filter_map(|a| match a { a::Type::Lifetime(l) if l != "'_" => Some(l), _ => None }).collect();
        if given.len() != shape.lifetimes.len() || arguments.len() != given.len() { continue; }
        for (k, position) in body.iter().enumerate() {
            if position.contains(&Lifetime::Inner(p)) || !positions[k].contains(&Lifetime::Inner(p)) { continue; }
            let words = spoken.get(k).cloned().unwrap_or_default();
            let allowed: Vec<usize> = given.iter().enumerate().filter(|(_, m)| words.iter().any(|w| reaches(m, w)) || static_names.contains(**m)).map(|(j, _)| j).collect();
            through.insert((p, k), allowed);
        }
    }
    let body = (body != positions).then_some(body);
    // Invariance: a `&mut` parameter's referent and another parameter at one lifetime.
    let (mut invariant, mut generic_only) = (Vec::new(), Vec::new());
    for (p, out) in named.iter().enumerate() {
        if !matches!(f.parameters[p].1, a::Type::Borrow { mutable: true, .. }) { continue; }
        let inside: BTreeSet<&String> = out.lifetimes.iter().filter(|(_, top)| !*top).map(|(l, _)| l).collect();
        // A type parameter behind the `&mut` (`slot: &mut Holder<T>`) is an invariant position
        // too: a value of `T` given beside it may be written there, so it may carry only what
        // the place's `T` already does (any `T` may be given a reference, LIFETIMES-DESIGN.md
        // §3.2; this is Rust's invariance of `&mut T` in `T`).
        let generic: BTreeSet<&String> = out.parameters.iter().collect();
        if inside.is_empty() && generic.is_empty() { continue; }
        let others: Vec<usize> = named.iter().enumerate().filter(|(q, other)| *q != p && (other.lifetimes.iter().any(|(l, _)| inside.contains(l)
            || inside.iter().any(|i| sets.get(*i).is_some_and(|s| s.iter().any(|l| !matches!(l, Lifetime::Own(_)) && l.parameter() == *q))))
            || other.parameters.iter().any(|t| generic.contains(t)))).map(|(q, _)| q).collect();
        if !others.is_empty() {
            if inside.is_empty() { generic_only.push(p); }
            invariant.push((p, others));
        }
    }
    let label = |l: &String| if l.starts_with("'#") { None } else { Some(l.clone()) };
    let own_names = named.iter().map(|out| out.lifetimes.iter().find(|(_, top)| *top).and_then(|(l, _)| label(l))).collect();
    let inner_names = named.iter().map(|out| out.lifetimes.iter().filter(|(_, top)| !*top).filter_map(|(l, _)| label(l)).collect()).collect();
    let spoken = spoken.into_iter().map(|words| words.iter().filter_map(label).collect()).collect();
    Ok(Reading { positions, by_variant, by_lifetime, statics, own_names, inner_names, spoken, invariant, generic_only, bounded, body, through })
}

/// Lifetime arguments given to a type are none, or all it has.
fn arities(shapes: &Shapes, t: &a::Type, at: &std::ops::Range<usize>) -> Result<()> {
    match t {
        a::Type::Named(name, arguments) => {
            shapes.arity(name, arguments.iter().filter(|a| matches!(a, a::Type::Lifetime(_))).count(), at)?;
            for t in arguments { arities(shapes, t, at)?; }
            Ok(())
        }
        a::Type::Borrow { inner, .. } | a::Type::Slice(inner) | a::Type::Array { element: inner, .. } => arities(shapes, inner, at),
        a::Type::Record(fields) => { for (_, t) in fields { arities(shapes, t, at)?; } Ok(()) }
        a::Type::Union(variants) => { for t in variants.iter().filter_map(|(_, t)| t.as_ref()) { arities(shapes, t, at)?; } Ok(()) }
        a::Type::Unit | a::Type::Lifetime(_) => Ok(()),
    }
}

/// "missing lifetime specifier", with the signature to write: one lifetime `'a` for every
/// parameter that has one, and for the result.
fn missing(f: &a::Function, named: &[Named], among: &[String], shapes: &Shapes) -> Diagnostic {
    let name = f.name.rsplit('.').next().unwrap_or(&f.name);
    let name = name.split('#').next().unwrap_or(name);
    let carrying: Vec<&str> = f.parameters.iter().zip(named).filter(|(_, out)| !out.lifetimes.is_empty()).map(|((n, _), _)| n.as_str()).collect();
    let fresh = (0..).map(|i| if i == 0 { "'a".to_string() } else { format!("'a{i}") }).find(|l| !f.lifetimes.names.contains(l)).unwrap_or_else(|| "'a".into());
    let fill = |t: &a::Type| fill_elided(t, &fresh, shapes);
    let declared: Vec<String> = f.lifetimes.names[f.lifetimes.inherited.min(f.lifetimes.names.len())..].iter().cloned().chain(std::iter::once(fresh.clone())).collect();
    let generics: Vec<String> = f.generics[f.inherited.min(f.generics.len())..].iter().filter(|g| !g.contains('#') && !g.contains('.')).cloned().collect();
    let list: Vec<String> = declared.into_iter().chain(generics).collect();
    let suggested = format!("fn {name}<{}>({}) -> {}", list.join(", "), f.parameters.iter().map(|(n, t)| format!("{n}: {}", fill(t).render())).collect::<Vec<_>>().join(", "), fill(&f.result).render());
    let span = f.span.clone();
    if among.is_empty() {
        return refuse(&span, format!("missing lifetime specifier: this function's result holds a reference, but no parameter has one for it to be borrowed from: return an owned value, or `&'static T` for a value that lives as long as the program (`-> {}`)", fill_elided(&f.result, "'static", shapes).render()));
    }
    let names = match carrying.as_slice() {
        [one] => format!("from which of `{one}`'s {} lifetimes", among.len()),
        [rest @ .., last] => format!("from {} or `{last}`", rest.iter().map(|n| format!("`{n}`")).collect::<Vec<_>>().join(", ")),
        [] => "from".into(),
    };
    refuse(&span, format!("missing lifetime specifier: this function's result holds a reference, but the signature does not say whether it is borrowed {names}. Write `{suggested}` if it may be any of them, or give the result the lifetime of the one it is borrowed from"))
}
/// The type with every elided lifetime given `lifetime`.
fn fill_elided(t: &a::Type, lifetime: &str, shapes: &Shapes) -> a::Type {
    match t {
        a::Type::Borrow { mutable, inner, lifetime: written } => a::Type::Borrow { mutable: *mutable, inner: Box::new(fill_elided(inner, lifetime, shapes)), lifetime: Some(match written { Some(l) if l != "'_" => l.clone(), _ => lifetime.to_string() }) },
        a::Type::Named(name, arguments) => {
            let wanted = shapes.types.get(name).filter(|s| !s.made).map_or(0, |s| s.lifetimes.len());
            let given = arguments.iter().filter(|a| matches!(a, a::Type::Lifetime(_))).count();
            let mut out: Vec<a::Type> = if given == 0 { (0..wanted).map(|_| a::Type::Lifetime(lifetime.to_string())).collect() } else { Vec::new() };
            out.extend(arguments.iter().map(|t| match t { a::Type::Lifetime(l) if l == "'_" => a::Type::Lifetime(lifetime.to_string()), t => fill_elided(t, lifetime, shapes) }));
            a::Type::Named(shown(name).to_string(), out)
        }
        a::Type::Array { element, length } => a::Type::Array { element: Box::new(fill_elided(element, lifetime, shapes)), length: *length },
        a::Type::Slice(inner) => a::Type::Slice(Box::new(fill_elided(inner, lifetime, shapes))),
        a::Type::Record(fields) => a::Type::Record(fields.iter().map(|(n, t)| (n.clone(), fill_elided(t, lifetime, shapes))).collect()),
        a::Type::Union(variants) => a::Type::Union(variants.iter().map(|(n, t)| (n.clone(), t.as_ref().map(|t| fill_elided(t, lifetime, shapes)))).collect()),
        other => other.clone(),
    }
}

/// An implementation of a trait's method promises no more than the trait does: each position
/// of its result carries only lifetimes the trait's carries there, so a generic caller, which
/// reads the trait's, is right about every implementation.
pub(super) fn conforms(program: &a::Program, signatures: &BTreeMap<String, Signature>, shapes: &Shapes) -> Result<()> {
    if MEMO.with(|m| m.borrow().as_ref().is_some_and(|m| m.conforms)) { return Ok(()); }
    // An impl's associated type names every lifetime it holds: the impl's own (`impl<'a> Seq
    // for Holder<'a>: type Item = Peek<'a>`) or, for a generic one, its own (`type Item<'s> =
    // &'s U64`). An elided one would be no lifetime at all (Rust's E0106).
    // A generator's record is the compiler's: its items are read from its step (`Made::Step`).
    let made: BTreeSet<&str> = program.declarations.iter().filter_map(|d| match d {
        a::Declaration::Function(f) if matches!(f.made, Some(a::Made::Step { .. })) => f.name.split('.').next(),
        _ => None,
    }).collect();
    for implements in program.implements.iter().filter(|i| !made.contains(i.target.as_str())) {
        for (name, ty, _, _) in &implements.outputs {
            let mut walk = Walk { shapes, generics: &[], counter: 0, result: true };
            let mut out = Named::default();
            walk.walk(ty, false, &mut out, 0);
            if out.lifetimes.iter().any(|(l, _)| l == ELIDED) {
                return Err(Diagnostic::new("W0401", implements.at..implements.at + 1, format!("missing lifetime specifier: `type {name} = {}` holds a reference, and an associated type names the lifetime it borrows for: the impl's own, `impl<'a> {} for Name<'a>` with `type {name} = ...<'a>`, or a lifetime of its own in the trait, `type {name}<'s>`", ty.render(), implements.trait_name.split('@').next().unwrap_or(&implements.trait_name))));
            }
        }
    }
    conforms_once(program, signatures)?;
    MEMO.with(|m| if let Some(m) = m.borrow_mut().as_mut() { m.conforms = true; });
    Ok(())
}
fn conforms_once(program: &a::Program, signatures: &BTreeMap<String, Signature>) -> Result<()> {
    for implements in &program.implements {
        // A closure's call methods are checked against the callable's own rule (its result holds
        // no reference, until stage 4).
        if implements.target.contains('#') || implements.trait_name.contains('#') || implements.trait_name.starts_with("WitchyFn") || implements.trait_name.starts_with("WitchyOnce") { continue; }
        let prefix = format!("{}.", implements.trait_name);
        for (name, sig) in signatures.range::<str, _>((std::ops::Bound::Included(prefix.as_str()), std::ops::Bound::Unbounded)) {
            let Some(method) = name.strip_prefix(&prefix) else { break };
            if !sig.required || method.contains('.') { continue; }
            let Some(own) = signatures.get(&crate::compiler::methods::lifted(&implements.target, method, implements.number)) else { continue };
            let (wanted, given) = (&sig.reading, &own.reading);
            // An implementation asks no more of its arguments than the trait does: a generic
            // caller reads the trait's signature, and would give a `'static` the implementation
            // asks for a value that borrows (review of stage 2: `x: &'static U64` returned from a
            // trait method whose `x` is any `&U64`). Rust: "impl has stricter requirements than
            // trait".
            if let Some(extra) = given.statics.iter().filter(|l| !given.bounded.contains(l)).find(|l| !wanted.statics.contains(l) && !matches!(l, Lifetime::Part(p, _) if wanted.statics.contains(&Lifetime::Inner(*p)))) {
                let parameter = own.names.get(extra.parameter()).cloned().unwrap_or_default();
                return Err(Diagnostic::new("W0401", own.at..own.at + 1, format!("impl has stricter requirements than trait: this implementation of `{}` asks that `{parameter}` borrow nothing but `'static` data, which the trait's signature does not ask, so a generic caller could give it a value that borrows: write the trait's lifetimes in this signature", method.split('#').next().unwrap_or(method))));
            }
            if wanted.positions.len() == 1 && wanted.positions[0] == everything(&sig.params) { continue; }
            let at = |reading: &Reading, tag: usize| if reading.positions.len() == 1 { 0 } else { tag.min(reading.positions.len() - 1) };
            let count = wanted.positions.len().max(given.positions.len());
            for tag in 0..count {
                let (w, g) = (&wanted.positions[at(wanted, tag)], &given.positions[at(given, tag)]);
                // A variant whose type names no lifetime and no type parameter holds no reference
                // in the trait, and so none in the implementation, whose type there is the same.
                if w.is_empty() && wanted.positions.len() > 1 && given.positions.len() == 1 { continue; }
                if let Some(extra) = g.iter().find(|l| !l.within(w) && !wanted.statics.contains(l)) {
                    let parameter = own.names.get(extra.parameter()).cloned().unwrap_or_default();
                    let what = match extra { Lifetime::Own(_) => format!("`{parameter}` itself"), Lifetime::Inner(_) | Lifetime::Part(..) => format!("what `{parameter}` borrows") };
                    return Err(Diagnostic::new("W0401", own.at..own.at + 1, format!("lifetime may not live long enough: this implementation of `{}` gives a result that may borrow {what}, which the trait's signature does not name, so a generic caller has it free again when the call returns: write the trait's lifetimes in this signature", method.split('#').next().unwrap_or(method))));
                }
            }
        }
    }
    Ok(())
}

/// What a holder carries: one set of loans per lifetime position of its type (§4.1). Every
/// holder has the whole (`loans`). A sum value a call gave, whose signature reads its variants
/// apart, has one more per variant (`variants`): a `match` on it gives each arm only its
/// variant's. A value of a type with several lifetime parameters (`Pair<'a, 'b>`) has one per
/// parameter (`positions`): a field, or a variant's payload, reads those its type names.
/// Every loan of a position is in `loans`, and a loan may be at several positions.
#[derive(Clone, PartialEq, Default, Debug)]
pub(super) struct Held {
    pub(super) loans: Vec<u32>,
    pub(super) variants: Option<Vec<Vec<u32>>>,
    pub(super) positions: Option<Vec<Vec<u32>>>,
}
impl Held {
    pub(super) fn whole(loans: Vec<u32>) -> Held { Held { loans, variants: None, positions: None } }
    /// The loans at the positions listed (each once, as many times as the whole has it).
    pub(super) fn at(&self, named: &[usize]) -> Vec<u32> {
        let Some(positions) = &self.positions else { return self.loans.clone() };
        let mut wanted: Vec<u32> = Vec::new();
        for k in named { for loan in positions.get(*k).into_iter().flatten() { if !wanted.contains(loan) { wanted.push(*loan); } } }
        self.loans.iter().copied().filter(|loan| wanted.contains(loan)).collect()
    }
}
