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
#[derive(witchy_library_image::Image)]
pub(super) enum Lifetime {
    Own(usize),
    Inner(usize),
    /// What a parameter given by value, of a type with several lifetime parameters
    /// (`p: Pair<'a, 'b>`), carries at one of them (§4.1). `Inner(p)` is every one of them.
    /// A static requirement on the element of a lending projection
    /// uses part 1, leaving the outer step with its own lifetime.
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

/// Rust's variance (the Rustonomicon's "Subtyping and Variance"): how a type's lifetime or type
/// parameter may change where a value of the type is used. `Bi`: not used at all. `Co`: a
/// longer lifetime may stand for a shorter one (`&'a T` in `'a` and `T`). `Contra`: the other
/// way (a function type's arguments). `Inv`: neither, a place that may be written (`&'a mut T`
/// in `T`; `GhostCell<G, T>`, `Cell<T>`, `Shared<T>`, `Arena<T>` in `T`; `*mut T`). What is
/// written at an invariant position must already be what it holds: the call rule
/// (`Reading::invariant`) is read from these alone.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Var { Bi, Co, Contra, Inv }
impl Var {
    /// A position of variance `inner` inside one of variance `self`.
    pub(super) fn then(self, inner: Var) -> Var {
        match (self, inner) {
            (Var::Bi, _) | (_, Var::Bi) => Var::Bi,
            (Var::Inv, _) | (_, Var::Inv) => Var::Inv,
            (Var::Co, v) => v,
            (Var::Contra, Var::Co) => Var::Contra,
            (Var::Contra, Var::Contra) => Var::Co,
        }
    }
    /// A parameter used at both.
    fn join(self, other: Var) -> Var {
        match (self, other) {
            (Var::Bi, v) | (v, Var::Bi) => v,
            (a, b) if a == b => a,
            _ => Var::Inv,
        }
    }
}

/// A signature's lifetimes (see the module's comment).
#[derive(Clone, PartialEq, Default, Debug)]
#[derive(witchy_library_image::Image)]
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
    /// The places: each parameter whose type names a lifetime or type parameter at an
    /// invariant position (`Var::Inv`, at any depth, behind a reference or by value), with the
    /// parameters that name one of those (or are tied to one by an outlives or a bound): (the
    /// place, the others, itself among them for what it carries besides the place). An
    /// argument of one of those may carry only what the place it is written into already
    /// borrows, or its caller joins what it carries into every value the place reaches (§4.2,
    /// invariance; calls/named.rs).
    pub(super) invariant: Vec<(usize, Vec<usize>)>,
    /// Of those, the places invariant only through a type parameter (`slot: &mut Holder<T>`):
    /// the body's own parameters there carry what its caller gave, which that caller held to
    /// this rule, so only what the body made is held to it.
    pub(super) generic_only: Vec<usize>,
    /// Parameters subject to a type parameter's `T: 'static`. A holder with another,
    /// shorter lifetime is checked at a call but has no exemption in the body.
    /// An impl's own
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
    /// Parameters whose lifetimes reach the result only through a bound (`x: T` of `go<T:
    /// Conv<R>, R>(x: T) -> R`, `r: X` of `FromRef<X>.from_ref(r: X) -> Self`): what the
    /// argument there carries is made into a value of a type parameter the result names, not
    /// handed on as one. A caller whose own type parameter that is checks it (`made_into`).
    pub(super) made: Vec<usize>,
    /// Per type parameter of the function, the lifetimes a value of it may carry (`#T`, closed
    /// over its bounds): what its caller gave at every parameter that names it, or names what
    /// a bound ties it to.
    pub(super) kinds: Vec<Vec<Lifetime>>,
    /// The result's type, part by part, where its parts name different lifetimes inside a sum
    /// or an alias (`Option<Pair<'a, 'b>>`, `Either<'a, 'b>`'s `Both(Pair<'a, 'b>)`): a value
    /// built at a `return` is held to it field by field (`Checker::nested_sources`).
    pub(super) nest: Option<std::rc::Rc<Nest>>,
    /// Per parameter, what a value written into what it points at may carry: the sets of the
    /// lifetimes and type parameters named inside its type (`s: &mut Slot<&'s U64>`: `'s`,
    /// closed under outlives). A body that writes through it, itself or by a call at an
    /// invariant position, gives only values whose loans are within (§4.2; second review of
    /// stage 3, `m22`, `i1`, `c3`).
    pub(super) places: Vec<Vec<Lifetime>>,
    /// A generator's step, whose record has one lifetime that everything it holds has: what a
    /// step takes out of one of the record's own fields it may put in another. Not through a
    /// `&mut` the record holds: that place is the caller's (`slot: &mut &U64`).
    pub(super) step: bool,
    /// Per parameter, what a value written through it may carry where the place written is not
    /// known among the lifetimes and type parameters named inside its type: what every one of
    /// them allows, the intersection (`'static` among them allows nothing). A brand names no
    /// loans and is left out. Used for a write through a reference read out of the parameter
    /// (`Checker::write_into`): which part of the referent it lands in is not known.
    pub(super) places_all: Vec<Vec<Lifetime>>,
    /// Of a result that is a reference (`&'r T`), or a sum with one in a variant (`Result<&'r
    /// T, U64>`), what that reference's referent may carry: the lifetimes and type parameters
    /// named inside `T`. None for any other result.
    pub(super) referent: Option<Vec<Lifetime>>,
    /// Where the result holds a `&mut` to a value that names lifetimes (`-> &'r mut Slot<&'b
    /// U64>`): what a value returned there that points into a parameter must be (`Tied`).
    pub(super) tied: Option<std::rc::Rc<Tied>>,
    /// The parameters' types as declared, where one is a place (`invariant`): what may be
    /// written there is read from its type, position by position (declared.rs).
    pub(super) declared: Option<crate::image::Deferred<super::declared::Declared>>,
}

/// A `&mut T` is invariant in `T`: a value returned at a `&mut` of the result that points into
/// what a parameter points at keeps that parameter's lifetimes inside it, which must be the ones
/// the result writes there, not lifetimes that merely outlive them (`&'r mut Slot<&'c U64>` is
/// no `&'r mut Slot<&'b U64>` for `'c: 'b`: a caller could write a `&'b` value into a place that
/// holds `&'c` ones). Read from the signature (`read_once`), held at each `return`
/// (`Checker::returned_invariant`).
#[derive(Clone, PartialEq, Debug, Default)]
#[derive(witchy_library_image::Image)]
pub(super) struct Tied {
    /// Ordered origins inside a projected reference. A single set of
    /// loans cannot distinguish exchanging a step and its element.
    pub(super) families: Vec<Vec<FamilyMismatch>>,
    /// Per parameter that is a reference: field paths into its referent whose part has the type
    /// of a `&mut` of the result's, each with the first lifetime written there that is not the
    /// result's (none where every one is).
    pub(super) paths: Vec<Vec<(Vec<u32>, Option<(String, String)>)>>,
    /// Per parameter, for a value from it whose place is not known: a lifetime under a `&mut` of
    /// the result and one inside the parameter's type that are not the same lifetime (none where
    /// every one of each is).
    pub(super) whole: Vec<Option<(String, String)>>,
}

/// A result type's shape for the body's check (`Reading::nest`): what each part may carry.
#[derive(Clone, PartialEq, Debug)]
#[derive(witchy_library_image::Image)]
pub(super) enum Nest {
    /// The lifetimes a value here may carry, and how the signature names them; `None` for a
    /// part that holds no reference.
    Leaf(Option<(Vec<Lifetime>, Vec<String>)>),
    Variants(Vec<(String, Option<Nest>)>),
    Fields(Vec<(String, Nest)>),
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
pub(super) enum Body { Fields(Vec<(String, a::Type)>), Variants(Vec<(String, Option<a::Type>)>), Alias(a::Type) }

/// The compiler's own lifetime of a type it wrote.
const MADE: &str = "'#";
/// An elided lifetime of the result, before the rules give it one.
const ELIDED: &str = "'#elided";
/// A lifetime of a compiler-written type in the result: every parameter's (as an `impl Trait`
/// result captures every lifetime in scope).
const CAPTURED: &str = "'#captured";

/// Every declared type's shape, by the name the checker knows it by.
#[derive(Default)]
pub(super) struct Shapes { types: BTreeMap<String, Shape>, positional: std::cell::OnceCell<std::sync::Arc<BTreeMap<String, crate::compiler::semantic_types::Positional>>>, ties: BTreeMap<String, Ties>,
    /// Origins contributed by substituting type arguments in a data
    /// declaration which contains a lending associated family.
    lending: family_origins::Applications,
    /// The constructors read so far: most types hold nothing that is written through.
    constructors: std::cell::RefCell<BTreeMap<(String, Option<usize>), Option<std::rc::Rc<Constructor>>>>,
    /// Each type's variance in its lifetime parameters, then its type parameters (`read_variance`).
    variance: BTreeMap<String, Vec<Var>>,
    /// Each type's implied bounds: `(longer, shorter)` among its parameters (lifetimes, then type
    /// parameters) that its fields' references say (`map: &'a Map<K>` has `K` outlive `'a`), as
    /// Rust infers them.
    implied: BTreeMap<String, Vec<(usize, usize)>> }

/// What a trait's methods may make of what: its type parameters, in order, and pairs `(from,
/// to)` of its names (`Self`, a type parameter, `Self.Item`) where some method is given a value
/// naming `from` and gives, or writes through a `&mut`, one naming `to` (`Conv<R>.conv(self:
/// Self) -> R`: `Self` to `R`; `Iterator.next`: `Self` to `Self.Item`).
#[derive(Default, Debug)]
struct Ties { parameters: Vec<String>, made: BTreeSet<(String, String)> }

fn refuse(span: &std::ops::Range<usize>, message: String) -> Diagnostic { Diagnostic::new("W0401", span.clone(), message) }
fn shown(name: &str) -> &str { name.split('@').next().unwrap_or(name) }

/// What one whole-program check has read already. Its declarations are read again when a body
/// finds that a function needs a contract (`checked_program`), and only contracts change
/// then: the types, and each signature's lifetimes, are read once.
#[derive(Default)]
struct Memo { shapes: Option<std::rc::Rc<Shapes>>, readings: BTreeMap<String, (std::ops::Range<usize>, std::rc::Rc<Reading>)>, conforms: bool }
thread_local! { static MEMO: std::cell::RefCell<Option<Memo>> = const { std::cell::RefCell::new(None) }; }
/// While it is held, readings are remembered (`checked_program`).
pub(super) struct Remembered(Option<Memo>);
impl Remembered {
    pub(super) fn begin() -> Remembered { Remembered(MEMO.with(|m| m.borrow_mut().replace(Memo::default()))) }
}
impl Drop for Remembered {
    fn drop(&mut self) { let before = self.0.take(); MEMO.with(|m| *m.borrow_mut() = before); }
}

/// A record's or a variant's constructor, as a function of its fields (`Shapes::constructor`).
#[derive(Debug)]
pub(super) struct Constructor {
    pub(super) names: Vec<String>,
    /// Which fields are written as references.
    pub(super) lent: Vec<bool>,
    pub(super) reading: Reading,
}

impl Shapes {
    /// The program's types (`read_types`), once per check. `interior`: the records changed
    /// through `&` (`semantic_types::changed_through_shared`), as `Types` read them.
    pub(super) fn of(program: &a::Program, interior: &BTreeSet<String>) -> Result<std::rc::Rc<Shapes>> {
        if let Some(shapes) = MEMO.with(|m| m.borrow().as_ref().and_then(|m| m.shapes.clone())) { return Ok(shapes); }
        let shapes = std::rc::Rc::new(Shapes::read_types(program, interior)?);
        MEMO.with(|m| if let Some(m) = m.borrow_mut().as_mut() { m.shapes = Some(shapes.clone()); });
        Ok(shapes)
    }
    /// Reads the program's types, and holds each written one to Rust's rule: a type that holds
    /// a reference declares its lifetimes, names them on every reference and type that has
    /// them, and declares none it does not use.
    fn read_types(program: &a::Program, interior: &BTreeSet<String>) -> Result<Shapes> {
        let mut types = BTreeMap::new();
        let mut spans = BTreeMap::new();
        for declaration in &program.declarations {
            let (name, lifetimes, generics, body, span) = match declaration {
                a::Declaration::Record { name, lifetimes, generics, fields, span, .. } => (name, lifetimes, generics, Body::Fields(fields.clone()), span.clone()),
                a::Declaration::Sum { name, lifetimes, generics, variants, span, .. } => (name, lifetimes, generics, Body::Variants(variants.clone()), span.clone()),
                a::Declaration::Alias { name, lifetimes, generics, ty } => {
                    let seen = if let a::Type::Named(marker, parts) = ty && marker == "#OpaqueAlias" {
                        parts.get(1).and_then(|bounds| opaque_captures(bounds, generics)).ok_or_else(|| refuse(&(0..1), "missing opaque captures".to_string()))?
                    } else { ty.clone() };
                    (name, lifetimes, generics, Body::Alias(seen), 0..1)
                },
                _ => continue,
            };
            // Opaque families and transparent aliases for projected
            // defaults keep the declaration's explicit lifetime arguments.
            // A generated closure instead obtains fresh capture regions.
            let made = span == (0..0) || (name.contains('#') && !name.starts_with("#Opaque")
                && !name.starts_with("Dyn#") && !name.starts_with("#Default#") && !name.starts_with("#Read#"));
            spans.insert(name.clone(), span);
            types.insert(name.clone(), Shape { lifetimes: lifetimes.clone(), generics: generics.clone(), body, made });
        }
        let lending = family_origins::applications(program, &types)?;
        let mut shapes = Shapes { types, ties: trait_ties(program), lending, ..Shapes::default() };
        // An overridden or unused default still has to name the right
        // number of regions. Layout formation has erased these names.
        for scope in &program.default_scopes {
            for term in &scope.terms { arities(&shapes, term, &scope.span)?; }
        }
        for data in &program.data_bounds {
            for term in &data.type_defaults { arities(&shapes, term, &data.span)?; }
        }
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
        // Variance is read from the whole shape, `'self` fields included: a type parameter
        // named only there still has the variance its use there gives it.
        shapes.read_variance(interior);
        shapes.read_implied();
        // A field that borrows a sibling's heap contents names `'self.field` only where it is
        // read, never where it may be written (`Shared<Slot<'self.text>>`, `Arena<..>`,
        // `GhostCell<G, ..>`): the record holds no loan of its own for a value written there,
        // so nothing would hold what it borrows to the record's life.
        for (name, shape) in &shapes.types {
            let Body::Fields(fields) = &shape.body else { continue };
            for (field, t) in fields {
                let Some(owner) = t.self_owners().first().cloned() else { continue };
                if shapes.has_invariant(t, Var::Co, &[], &|_| false, 0) {
                    let span = spans.get(name).cloned().filter(|s| *s != (0..1)).unwrap_or(0..0);
                    return Err(refuse(&span, format!("the field `{field}` of `{}` names `'self.{owner}` where a value may be written through it (an invariant position: inside a `Shared`, `GhostCell`, `Arena`, `Cell` or behind `&mut`): a value written there could borrow anything, and the record would hold it as `{owner}`'s; such a field names `'self.{owner}` only where it is read (`&'self.{owner} T`, `Vec<&'self.{owner} T>`)", shown(name))));
                }
            }
        }
        // A field that borrows a sibling's heap contents (`words: Vec<&'self.text str>`) is the
        // record's own, held to the record (§8): a signature's lifetimes never reach it. One that
        // also names the record's own lifetimes or type parameters is read as any field is, for
        // those; `'self.text` in it is no lifetime of a signature, and what is read there carries
        // a loan on the record (standing.rs, `standing_read`).
        let hidden: BTreeMap<String, Shape> = shapes.types.iter().filter_map(|(name, shape)| match &shape.body {
            Body::Fields(fields) if fields.iter().any(|(_, t)| own_only(t, &shape.generics)) => Some((name.clone(), Shape {
                body: Body::Fields(fields.iter().map(|(n, t)| (n.clone(), if own_only(t, &shape.generics) { a::Type::Unit } else { t.clone() })).collect()),
                ..shape.clone() })),
            _ => None,
        }).collect();
        for (name, shape) in &shapes.types {
            if shape.made { continue; }
            let span = spans.get(name).cloned().unwrap_or(0..0);
            let span = if span == (0..1) { 0..0 } else { span };
            let mut used = BTreeSet::new();
            for part in shape.parts() { shapes.declared_in(&part, name, shape, &span, &mut used)?; }
            for part in shape.parts().iter().filter(|_| !shape.lifetimes.is_empty()) {
                if shapes.has_invariant(part, Var::Co, &[], &|_| false, 0) && let Some(held) = lends_itself(part, &shapes, &|_, _| false) {
                    return Err(refuse_itself(&span, &format!("`{}` holds", shown(name)), &held));
                }
            }
            if let Some(unused) = shape.lifetimes.iter().find(|l| !used.contains(*l)) {
                return Err(refuse(&span, format!("lifetime parameter `{unused}` of `{}` is never used: a type declares the lifetimes its references have (`&{unused} T`), and no more", shown(name))));
            }
        }
        shapes.types.extend(hidden);
        Ok(shapes)
    }
    /// `Shapes::implied`, to a fixed point (a type may hold itself).
    fn read_implied(&mut self) {
        let mut implied: BTreeMap<String, Vec<(usize, usize)>> = BTreeMap::new();
        // A bound is between two parameters, one a lifetime.
        let types: Vec<(&String, &Shape, Vec<a::Type>)> = self.types.iter().filter(|(_, s)| !s.made && !s.lifetimes.is_empty() && s.lifetimes.len() + s.generics.len() > 1).map(|(name, s)| (name, s, s.parts())).collect();
        for _ in 0..64 {
            let mut grown = false;
            for (name, shape, parts) in &types {
                let at = |n: &str| shape.lifetimes.iter().position(|l| l == n).or_else(|| shape.generics.iter().position(|g| n.strip_prefix('#') == Some(g)).map(|k| shape.lifetimes.len() + k));
                let mut edges = BTreeSet::new();
                for part in parts { implied_in(part, self, &implied, &shape.generics, &mut edges, 0); }
                let found: Vec<(usize, usize)> = edges.iter().filter_map(|(a, b)| Some((at(a)?, at(b)?))).filter(|(a, b)| a != b).collect::<BTreeSet<_>>().into_iter().collect();
                if !found.is_empty() && implied.get(*name) != Some(&found) { implied.insert((*name).clone(), found); grown = true; }
            }
            if !grown { break; }
        }
        self.implied = implied;
    }
    /// The outlives a written type implies among the names in it.
    pub(super) fn implied_by(&self, t: &a::Type, generics: &[String], out: &mut BTreeSet<(String, String)>) { implied_in(t, self, &self.implied, generics, out, 0); }
    /// Each type's variance (`Var`), read from what it is made of to a fixed point (a type may
    /// hold itself): a sealed type its own file changes through `&` (`interior`,
    /// `changed_through_shared`) is invariant in every parameter, as Rust's `UnsafeCell<T>` is.
    fn read_variance(&mut self, interior: &BTreeSet<String>) {
        let mut variance: BTreeMap<String, Vec<Var>> = self.types.iter().map(|(name, shape)| {
            let each = if interior.contains(name) { Var::Inv } else { Var::Bi };
            (name.clone(), vec![each; shape.lifetimes.len() + shape.generics.len()])
        }).collect();
        // A type with no parameters has no variance to read; each other one's parts are
        // written out once.
        let read: Vec<(&String, &Shape, Vec<a::Type>)> = self.types.iter()
            .filter(|(name, shape)| !interior.contains(*name) && shape.lifetimes.len() + shape.generics.len() > 0)
            .map(|(name, shape)| (name, shape, self.lending.get(name).unwrap_or(shape).parts())).collect();
        for _ in 0..64 {
            let mut grown = false;
            for (name, shape, parts) in &read {
                let mut each = variance[*name].clone();
                for part in parts { self.vary(part, Var::Co, shape, &variance, &mut each, false, 0); }
                if each != variance[*name] { variance.insert((*name).clone(), each); grown = true; }
            }
            if !grown { break; }
        }
        drop(read);
        self.variance = variance;
    }
    /// `read_variance`: what one part of `shape` makes of its parameters, at variance `v`.
    /// `call`: inside a function type, whose lifetimes are each call's.
    #[allow(clippy::too_many_arguments)]
    fn vary(&self, t: &a::Type, v: Var, shape: &Shape, variance: &BTreeMap<String, Vec<Var>>, each: &mut [Var], call: bool, depth: usize) {
        if v == Var::Bi || depth > 32 { return; }
        let lifetime = |l: Option<&String>, each: &mut [Var], v: Var| {
            if call { return; }
            let at = if shape.made { (!shape.lifetimes.is_empty()).then_some(0) } else { l.and_then(|l| shape.lifetimes.iter().position(|own| own == l)) };
            if let Some(k) = at { each[k] = each[k].join(v); }
        };
        match t {
            a::Type::Borrow { mutable, inner, lifetime: l } => {
                lifetime(l.as_ref(), each, v);
                self.vary(inner, if *mutable { v.then(Var::Inv) } else { v }, shape, variance, each, call, depth + 1);
            }
            a::Type::Named(name, arguments) => {
                let root = name.split_once('.').map_or(name.as_str(), |(root, _)| root);
                if let Some(k) = shape.generics.iter().position(|g| g == name || g == root) {
                    let k = shape.lifetimes.len() + k;
                    each[k] = each[k].join(v);
                    if name.contains("#familyL") {
                        // Only the outer loan is covariant. A selected
                        // equation may put its argument behind &mut.
                        each[k] = each[k].join(v.then(Var::Inv));
                        for (i, arg) in arguments.iter().enumerate() {
                            if let a::Type::Lifetime(l) = arg {
                                lifetime(Some(l), each, if i == 0 { v } else { v.then(Var::Inv) });
                            } else {
                                self.vary(arg, v.then(Var::Inv), shape, variance, each, call, depth + 1);
                            }
                        }
                    }
                    return;
                }
                let types: Vec<&a::Type> = arguments.iter().filter(|a| !matches!(a, a::Type::Lifetime(_))).collect();
                if name == "#Fn" || name == "#Once" {
                    for (j, t) in types.iter().enumerate() { self.vary(t, if j + 1 == types.len() { v } else { v.then(Var::Contra) }, shape, variance, each, true, depth + 1); }
                    return;
                }
                let Some(declared) = variance.get(name) else {
                    let inner = if builtin_invariant(name) { v.then(Var::Inv) } else { v };
                    for t in types { self.vary(t, inner, shape, variance, each, call, depth + 1); }
                    return;
                };
                let count = self.types.get(name).map_or(0, |s| s.lifetimes.len());
                let given: Vec<&String> = arguments.iter().filter_map(|a| match a { a::Type::Lifetime(l) => Some(l), _ => None }).collect();
                for k in 0..count {
                    let at = v.then(declared.get(k).copied().unwrap_or(Var::Inv));
                    if shape.made { lifetime(None, each, at); } else if let Some(l) = given.get(k) { lifetime(Some(l), each, at); }
                }
                for (j, t) in types.iter().enumerate() { self.vary(t, v.then(declared.get(count + j).copied().unwrap_or(Var::Inv)), shape, variance, each, call, depth + 1); }
            }
            a::Type::Array { element: inner, .. } | a::Type::Slice(inner) => self.vary(inner, v, shape, variance, each, call, depth + 1),
            a::Type::Record(fields) => for (_, t) in fields { self.vary(t, v, shape, variance, each, call, depth + 1); },
            a::Type::Union(variants) => for t in variants.iter().filter_map(|(_, t)| t.as_ref()) { self.vary(t, v, shape, variance, each, call, depth + 1); },
            a::Type::Lifetime(l) => lifetime(Some(l), each, v),
            a::Type::Unit => {}
        }
    }
    /// A declared type's variance in its `k`th parameter (lifetimes first): a type not declared
    /// (`Box<T>`, `Allocation<T>`, `Result<T, E>`) owns what it holds, and is covariant, unless it
    /// is one that is written through (`builtin_invariant`).
    pub(super) fn var(&self, name: &str, k: usize) -> Var {
        if k > 0 && name.contains("#familyL") { return Var::Inv; }
        match self.variance.get(name) { Some(each) => each.get(k).copied().unwrap_or(Var::Inv), None if builtin_invariant(name) => Var::Inv, None => Var::Co }
    }
    /// Whether a written type names, at an invariant position, a lifetime (written or elided) or
    /// a type parameter among `generics`; or, at any position, one for which `acted` holds (a
    /// type parameter whose bounds give the body something to do with its value, which may be
    /// given a type that is written through `&`).
    fn has_invariant(&self, t: &a::Type, v: Var, generics: &[String], acted: &dyn Fn(&str) -> bool, depth: usize) -> bool {
        if v == Var::Bi || depth > 32 { return false; }
        match t {
            a::Type::Borrow { mutable, inner, .. } => v == Var::Inv || self.has_invariant(inner, if *mutable { v.then(Var::Inv) } else { v }, generics, acted, depth + 1),
            a::Type::Named(name, _) if name == "#Fn" || name == "#Once" => false,
            a::Type::Named(name, arguments) => {
                let root = name.split_once('.').map_or(name.as_str(), |(root, _)| root);
                if arguments.len() > 1 && name.contains("#familyL") { return true; }
                if let Some(g) = generics.iter().find(|g| *g == name || *g == root) { return v == Var::Inv || acted(g); }
                let count = self.types.get(name).map_or(0, |s| s.lifetimes.len());
                if (0..count).any(|k| v.then(self.var(name, k)) == Var::Inv) { return true; }
                arguments.iter().filter(|a| !matches!(a, a::Type::Lifetime(_))).enumerate().any(|(j, t)| self.has_invariant(t, v.then(self.var(name, count + j)), generics, acted, depth + 1))
            }
            a::Type::Array { element: inner, .. } | a::Type::Slice(inner) => self.has_invariant(inner, v, generics, acted, depth + 1),
            a::Type::Record(fields) => fields.iter().any(|(_, t)| self.has_invariant(t, v, generics, acted, depth + 1)),
            a::Type::Union(variants) => variants.iter().filter_map(|(_, t)| t.as_ref()).any(|t| self.has_invariant(t, v, generics, acted, depth + 1)),
            a::Type::Unit | a::Type::Lifetime(_) => false,
        }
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
            // `'self.text`: a sibling field's heap contents, held to its own rules where the
            // record's fields are resolved (semantic_types.rs, `standing`).
            if lifetime.starts_with("'self.") { return Ok(()); }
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
    /// The type an alias stands for, with its parameters given these arguments.
    pub(super) fn alias(&self, name: &str, arguments: &[a::Type], fresh: &mut dyn FnMut() -> String) -> Option<a::Type> {
        if !matches!(self.types.get(name)?.body, Body::Alias(_)) { return None; }
        match self.applied(name, arguments, fresh)? { (Body::Alias(t), _) => Some(relabel(&t, fresh)), _ => None }
    }
    /// How many lifetimes a type written without them leaves out.
    pub(super) fn is_alias(&self, name: &str) -> bool { self.types.get(name).is_some_and(|s| matches!(s.body, Body::Alias(_))) }
    pub(super) fn lifetimes_of(&self, name: &str) -> usize { self.types.get(name).map_or(0, |s| s.lifetimes.len()) }
    /// A record's fields or a sum's variants, given the type's arguments, every one written.
    pub(super) fn parts_of(&self, name: &str, arguments: &[a::Type]) -> Option<Body> {
        if name == "Result" && !self.types.contains_key(name) {
            let [ok, err] = arguments else { return None };
            return Some(Body::Variants(vec![("Ok".into(), Some(ok.clone())), ("Err".into(), Some(err.clone()))]));
        }
        let shape = self.types.get(name)?;
        // The part of a record that borrows a sibling is its own: not a lifetime of the signature.
        if shape.made && !shape.lifetimes.is_empty() || shape.parts().iter().any(|t| !t.self_owners().is_empty()) { return None; }
        Some(self.applied(name, arguments, &mut || ELIDED.to_string())?.0)
    }
    /// What building a value of the type `name` asks of its fields (or of `variant`'s payload):
    /// read as the signature of a function given them, with the type's own parameters. None for
    /// a type the compiler wrote.
    pub(super) fn constructor(&self, name: &str, variant: Option<usize>, layouts: &Types) -> Option<std::rc::Rc<Constructor>> {
        let key = (name.to_string(), variant);
        if let Some(known) = self.constructors.borrow().get(&key) { return known.clone(); }
        let read = || -> Option<std::rc::Rc<Constructor>> {
            let shape = self.types.get(name)?;
            if shape.made { return None; }
            let parameters: Vec<(String, a::Type)> = match (&shape.body, variant) {
                (Body::Fields(fields), None) => fields.clone(),
                (Body::Variants(variants), Some(tag)) => vec![(variants.get(tag)?.0.clone(), variants.get(tag)?.1.clone()?)],
                _ => return None,
            };
            // `'self.text` is a lifetime of its own here: what is lent of the value given for `text`.
            let mut written = Vec::new();
            for (_, t) in &parameters { t.lifetimes_written(&mut written); }
            let mut names = shape.lifetimes.clone();
            for l in written { if l.starts_with("'self.") && !names.contains(&l) { names.push(l); } }
            let f = a::Function { name: format!("{name}#constructor"), generics: shape.generics.clone(), any: vec![true; shape.generics.len()], bounds: vec![Vec::new(); shape.generics.len()],
                nosuspend: vec![false; shape.generics.len()], lifetimes: a::Lifetimes { names: names.clone(), ..Default::default() }, defaults: vec![None; parameters.len()], parameters, predicates: Vec::new(), const_fn: false, derived: false, inherited: 0, required: false, module: 0, public: false, sealed: false, pure: false, nopanic: None, span: 0..0,
                suspends: false, excludes: 0, callback_effects: Vec::new(), quiet: Vec::new(), result: a::Type::Unit, body: Vec::new(), requires: Vec::new(), ensures: Vec::new(), keeps: Vec::new(), projections: Vec::new(), made: None };
            let reading = read_once(&f, &vec![Ty::Unit; f.parameters.len()], Ty::Unit, self, layouts, false).ok()?;
            let lent = f.parameters.iter().enumerate().map(|(p, (_, t))| match reading.declared.as_ref().and_then(|d| d.params.get(p)) { Some(t) => matches!(t, a::Type::Borrow { .. }), None => matches!(t, a::Type::Borrow { .. }) }).collect();
            Some(std::rc::Rc::new(Constructor { names: f.parameters.into_iter().map(|(n, _)| n).collect(), lent, reading }))
        };
        let made = read();
        self.constructors.borrow_mut().insert(key, made.clone());
        made
    }
    /// A type with its lifetime and type parameters given these arguments.
    fn applied(&self, name: &str, arguments: &[a::Type], fresh: &mut dyn FnMut() -> String) -> Option<(Body, Vec<String>)> {
        let shape = self.types.get(name)?;
        // Both explicit parameter expansion and the signature walk
        // must substitute the same ordered element origins in an alias.
        let form = if matches!(shape.body, Body::Alias(_)) {
            self.lending.get(name).unwrap_or(shape)
        } else { shape };
        Some(Self::apply_shape(form, arguments, fresh))
    }
    fn apply_shape(shape: &Shape, arguments: &[a::Type], fresh: &mut dyn FnMut() -> String) -> (Body, Vec<String>) {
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
        (body, lifetimes)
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
                fn part_of(shapes: &Shapes, shape: &Shape, t: &a::Type, depth: usize) -> PositionPart {
                    let (mut named, mut opaque) = (BTreeSet::new(), false);
                    shapes.named_positions(t, shape, &mut named, &mut opaque, 0);
                    let named = if opaque { (0..shape.lifetimes.len()).collect() } else { named.into_iter().collect() };
                    let inner = match t {
                        a::Type::Named(inner, arguments) if shapes.types.get(inner).is_some_and(|s| !s.made && s.lifetimes.len() >= 2) => {
                            let given: Vec<&String> = arguments.iter().filter_map(|a| match a { a::Type::Lifetime(l) => Some(l), _ => None }).collect();
                            (given.len() == shapes.types[inner].lifetimes.len()).then(|| given.iter().map(|l| shape.lifetimes.iter().position(|own| own == *l).into_iter().collect()).collect())
                        }
                        _ => None,
                    };
                    let lent = match t {
                        a::Type::Borrow { lifetime: Some(l), inner, .. } => shape.lifetimes.iter().position(|own| own == l).map(|own| {
                            let (mut inside, mut opaque) = (BTreeSet::new(), false);
                            shapes.named_positions(inner, shape, &mut inside, &mut opaque, 0);
                            (own, if opaque { (0..shape.lifetimes.len()).collect() } else { inside.into_iter().collect() })
                        }),
                        _ => None,
                    };
                    let fields = match t {
                        a::Type::Record(fields) if depth < 8 => fields.iter().map(|(n, t)| (n.clone(), part_of(shapes, shape, t, depth + 1))).collect(),
                        _ => Vec::new(),
                    };
                    PositionPart { named, inner, lent, fields }
                }
                let part = |t: Option<&a::Type>| t.map(|t| part_of(self, shape, t, 0)).unwrap_or_default();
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
/// `Shapes::implied_by`; what it returns through `out` is closed only over one type's names.
fn implied_in(t: &a::Type, shapes: &Shapes, implied: &BTreeMap<String, Vec<(usize, usize)>>, generics: &[String], out: &mut BTreeSet<(String, String)>, depth: usize) {
    fn names(t: &a::Type, generics: &[String], out: &mut BTreeSet<String>) {
        let mut types = BTreeSet::new();
        generics_in(t, generics, &mut types);
        out.extend(types.into_iter().map(|g| format!("#{g}")));
        lifetimes_in(t, out);
    }
    fn lifetimes_in(t: &a::Type, out: &mut BTreeSet<String>) {
        match t {
            a::Type::Lifetime(l) => { out.insert(l.clone()); }
            a::Type::Borrow { inner, lifetime, .. } => { out.extend(lifetime.clone()); lifetimes_in(inner, out); }
            a::Type::Named(name, _) if name == "#Fn" || name == "#Once" => {}
            a::Type::Named(_, arguments) => for t in arguments { lifetimes_in(t, out); },
            a::Type::Array { element: inner, .. } | a::Type::Slice(inner) => lifetimes_in(inner, out),
            a::Type::Record(fields) => for (_, t) in fields { lifetimes_in(t, out); },
            a::Type::Union(variants) => for t in variants.iter().filter_map(|(_, t)| t.as_ref()) { lifetimes_in(t, out); },
            a::Type::Unit => {}
        }
    }
    if depth > 32 { return; }
    let inner = |t: &a::Type, out: &mut BTreeSet<(String, String)>| implied_in(t, shapes, implied, generics, out, depth + 1);
    match t {
        a::Type::Borrow { inner: at, lifetime, .. } => {
            if let Some(l) = lifetime { let mut named = BTreeSet::new(); names(at, generics, &mut named); out.extend(named.into_iter().filter(|n| n != l).map(|n| (n, l.clone()))); }
            inner(at, out);
        }
        a::Type::Named(name, _) if name == "#Fn" || name == "#Once" => {}
        a::Type::Named(name, arguments) => {
            if let Some(edges) = implied.get(name) && shapes.types.get(name).is_some_and(|s| s.lifetimes.len() + s.generics.len() == arguments.len()) {
                for (a, b) in edges {
                    let (mut from, mut to) = (BTreeSet::new(), BTreeSet::new());
                    names(&arguments[*a], generics, &mut from);
                    names(&arguments[*b], generics, &mut to);
                    for a in &from { for b in &to { if a != b { out.insert((a.clone(), b.clone())); } } }
                }
            }
            for t in arguments { inner(t, out); }
        }
        a::Type::Array { element: t, .. } | a::Type::Slice(t) => inner(t, out),
        a::Type::Record(fields) => for (_, t) in fields { inner(t, out); },
        a::Type::Union(variants) => for t in variants.iter().filter_map(|(_, t)| t.as_ref()) { inner(t, out); },
        a::Type::Unit | a::Type::Lifetime(_) => {}
    }
}
/// Whether a field's type borrows siblings of its record (`'self.text`) and names nothing of the
/// record's own lifetimes and type parameters besides.
fn own_only(t: &a::Type, generics: &[String]) -> bool {
    if t.self_owners().is_empty() { return false; }
    let mut written = Vec::new();
    t.lifetimes_written(&mut written);
    written.iter().all(|l| l.starts_with("'self.") || l == "'static") && !generics.iter().any(|g| type_mentions(t, g))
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
struct Named { lifetimes: Vec<(String, bool)>, parts: Vec<Option<usize>>, parameters: Vec<String>, implied: Vec<(String, String)>, spelled: Vec<String>,
    /// The variance of each lifetime, and of each type parameter, where it is written (`Var`).
    vars: Vec<Var>, parameter_vars: Vec<Var> }
impl Named {
    fn push(&mut self, lifetime: String, top: bool, part: Option<usize>, v: Var) { self.lifetimes.push((lifetime, top)); self.parts.push(part); self.vars.push(v); }
}

/// A signature being read: its type parameters and how elided lifetimes are named.
struct Walk<'s> { shapes: &'s Shapes, generics: &'s [String], counter: usize, result: bool,
    signature: Option<&'s a::Function>,
    /// The variance of the position being walked.
    v: Var }
impl Walk<'_> {
    /// Only the family's own type arguments determine the referent.
    /// A scalar never carries a loan. A static type argument contributes
    /// no local origin and does not require the outer loan to be static.
    fn family_parameters(&self, slot: &str, out: &mut Named) {
        let Some(f) = self.signature else { return };
        let Some(p) = f.projections.iter().find(|p| matches!(&p.ty, a::Type::Named(n, _) if n == slot)) else { return };
        if p.name.starts_with("#return#") { return; }
        let mut names = BTreeSet::new();
        let skip = family_origins::trait_inputs(p, &f.bounds);
        for arg in p.arguments.iter().skip(skip) { generics_in(arg, &f.generics, &mut names); }
        for name in names {
            let Some(i) = f.generics.iter().position(|n| *n == name) else { continue };
            if super::static_bound(&f.bounds[i]) || crate::parser::const_generics::scalar_bound(&f.bounds[i]).is_some() { continue; }
            out.parameters.push(name.clone());
            out.parameter_vars.push(self.v.then(Var::Inv));
            out.spelled.push(name);
        }
    }

    fn fresh(&mut self) -> String {
        if self.result { return ELIDED.to_string(); }
        self.counter += 1;
        format!("'#{}", self.counter)
    }
    /// `top`: the type is a parameter's own, so its outermost reference is `Own`.
    fn walk(&mut self, t: &a::Type, top: bool, out: &mut Named, depth: usize) {
        if depth > 32 { return; }
        match t {
            a::Type::Borrow { mutable, inner, lifetime } => {
                let name = match lifetime { Some(l) if l != "'_" => l.clone(), _ => self.fresh() };
                out.push(name.clone(), top, None, self.v);
                // What `T` names is walked onto the end of `out`: from these lengths on.
                let (lifetimes, parameters, implied) = (out.lifetimes.len(), out.parameters.len(), out.implied.len());
                let around = self.v;
                if *mutable { self.v = around.then(Var::Inv); }
                self.walk(inner, false, out, depth + 1);
                self.v = around;
                // `&'b T`: everything `T` names outlives `'b`, said before what `T` implies itself.
                let within = out.implied.split_off(implied);
                for k in lifetimes..out.lifetimes.len() { if out.lifetimes[k].0 != name { let l = out.lifetimes[k].0.clone(); out.implied.push((l, name.clone())); } }
                for k in parameters..out.parameters.len() { let p = format!("#{}", out.parameters[k]); out.implied.push((p, name.clone())); }
                out.implied.extend(within);
            }
            a::Type::Named(name, _) if name == "#Fn" || name == "#Once" => {}
            a::Type::Named(name, arguments) => {
                let root = name.split_once('.').map_or(name.as_str(), |(root, _)| root);
                // A lending projection from an alias gives the outer loan first. Walk each
                // substituted element invariantly in the saved order.
                if name.ends_with(family_origins::IN_DATA)
                    && let [a::Type::Lifetime(step), rest @ ..] = arguments.as_slice() {
                    let step = if step == "'_" { self.fresh() } else { step.clone() };
                    out.push(step, top, None, self.v);
                    let around = self.v;
                    self.v = around.then(Var::Inv);
                    for t in rest {
                        if let a::Type::Lifetime(l) = t {
                            let l = if l == "'_" { self.fresh() } else { l.clone() };
                            out.push(l, false, None, self.v);
                        } else {
                            self.walk(t, false, out, depth + 1);
                        }
                    }
                    self.v = around;
                    return;
                }
                // A type parameter, or one's associated type; `Self.Item<'a>` names `'a` too.
                if arguments.iter().all(|a| matches!(a, a::Type::Lifetime(_))) && (self.generics.iter().any(|g| g == name) || self.generics.iter().any(|g| g == root)) {
                    let lending = !arguments.is_empty() && name.contains("#familyL");
                    if lending {
                        self.family_parameters(name, out);
                    } else {
                        out.parameters.push(root.to_string());
                        out.parameter_vars.push(self.v);
                        out.spelled.push(name.clone());
                    }
                    for (i, argument) in arguments.iter().enumerate() {
                        let v = if lending && i > 0 { self.v.then(Var::Inv) } else { self.v };
                        if let a::Type::Lifetime(l) = argument { let l = if l == "'_" { self.fresh() } else { l.clone() }; out.push(l, false, None, v); }
                    }
                    return;
                }
                let found = self.shapes.types.get(name);
                if let Some(shape) = found {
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
                        let given = arguments.iter().find_map(|a| match a { a::Type::Lifetime(l) => Some(l.clone()), _ => None });
                        let l = if self.result { CAPTURED.to_string() } else { given.unwrap_or_else(|| self.fresh()) };
                        out.push(l, false, None, self.v.then(self.shapes.var(name, 0)));
                    } else if arguments.iter().filter(|a| matches!(a, a::Type::Lifetime(_))).count() == shape.lifetimes.len() {
                        let given = arguments.iter().filter_map(|a| match a { a::Type::Lifetime(l) => Some(l), _ => None });
                        for (k, l) in given.enumerate() { let l = if l == "'_" { self.fresh() } else { l.clone() }; out.push(l, false, part(k), self.v.then(self.shapes.var(name, k))); }
                    } else {
                        for k in 0..shape.lifetimes.len() { let l = self.fresh(); out.push(l, false, part(k), self.v.then(self.shapes.var(name, k))); }
                    }
                }
                let count = found.map_or(0, |s| s.lifetimes.len());
                let around = self.v;
                for (j, argument) in arguments.iter().filter(|a| !matches!(a, a::Type::Lifetime(_))).enumerate() {
                    self.v = around.then(self.shapes.var(name, count + j));
                    self.walk(argument, false, out, depth + 1);
                }
                self.v = around;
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
pub(super) fn read(f: &a::Function, params: &[Ty], result: Ty, shapes: &Shapes, layouts: &Types) -> Result<std::rc::Rc<Reading>> {
    let _loan_time = crate::compiler::loan_time::span();
    let known = MEMO.with(|m| m.borrow().as_ref().and_then(|m| m.readings.get(&f.name).filter(|(at, _)| *at == f.span).map(|(_, r)| r.clone())));
    if let Some(reading) = known { return Ok(reading); }
    // The signature's hidden output is a projection after trait
    // lowering. It can still retain each method input type, including
    // borrowed data inside a generic argument the receiver did not fix.
    let projected = if f.required && let a::Type::Named(key, regions) = &f.result
        && f.projections.iter().any(|p| p.name.starts_with("#return#")
            && matches!(&p.ty, a::Type::Named(slot, _) if slot == key)) {
        Some(a::Type::Named("#OpaqueResult".into(), regions.clone()))
    } else { None };
    let reading = match opaque_captures(projected.as_ref().unwrap_or(&f.result), &f.generics) {
        Some(captures) => { let mut seen = f.clone(); seen.result = captures; std::rc::Rc::new(read_once(&seen, params, result, shapes, layouts, true)?) }
        None => std::rc::Rc::new(read_once(f, params, result, shapes, layouts, false)?),
    };
    MEMO.with(|m| if let Some(m) = m.borrow_mut().as_mut() { m.readings.insert(f.name.clone(), (f.span.clone(), reading.clone())); });
    Ok(reading)
}
/// The entry of `map` for the type parameter `t`, which is kept under `#t`.
fn hashed<'m, V>(map: &'m BTreeMap<String, V>, t: &str) -> Option<&'m V> { HASHED.with(|key| { let mut key = key.borrow_mut(); key.clear(); key.push('#'); key.push_str(t); map.get(key.as_str()) }) }
/// Whether `set` holds the type parameter `t`, kept as `#t`.
fn hashed_in(set: &BTreeSet<String>, t: &str) -> bool { HASHED.with(|key| { let mut key = key.borrow_mut(); key.clear(); key.push('#'); key.push_str(t); set.contains(key.as_str()) }) }
thread_local! { static HASHED: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) }; }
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
/// An opaque result (`-> impl Trait<Item = &'b U64> + 'a`) read as what it may hold: a value
/// that borrows at each lifetime its bounds name (`'a`, `'b`; `'_` elided as any result is), and a
/// value of each of the function's type parameters, which the hidden type may hold whether or not
/// a bound names them (Rust's rule: type parameters are captured, lifetimes only where named).
fn opaque_captures(result: &a::Type, generics: &[String]) -> Option<a::Type> {
    let a::Type::Named(marker, bounds) = result else { return None };
    if marker != "#OpaqueResult" { return None; }
    let mut fields: Vec<(String, a::Type)> = Vec::new();
    for bound in bounds {
        let held = match bound {
            a::Type::Lifetime(l) => a::Type::Borrow { mutable: false, inner: Box::new(a::Type::Unit), lifetime: Some(l.clone()) },
            // A bound's arguments and bindings (`Iterator<Item = &'b U64>`), as a record holds them.
            a::Type::Named(_, arguments) => a::Type::Record(arguments.iter().enumerate().map(|(k, t)| (format!("#{k}"), match t {
                a::Type::Named(name, values) if name.starts_with('=') && values.len() == 1 => values[0].clone(),
                t => t.clone(),
            })).collect()),
            t => t.clone(),
        };
        fields.push((format!("#{}", fields.len()), held));
    }
    for g in generics { fields.push((format!("#{}", fields.len()), a::Type::Named(g.clone(), Vec::new()))); }
    Some(a::Type::Record(fields))
}
// Two applications of the same reference implementation have one
// representation. Its output can still borrow from different inputs.
// Give each named use its own vertex in the ordinary projection graph,
// keeping the extra vertices local to the signature's lifetime reading.
fn reference_uses(f: &a::Function) -> Result<Option<(Box<a::Function>, Vec<usize>)>> {
    use a::Type as T;
    if !f.projections.iter().any(|p| matches!(&p.receiver, a::ProjectionRoot::Applied(t)
        if matches!(t.as_ref(), T::Borrow { .. }))) { return Ok(None); }

    fn visit(t: &mut T, uses: &mut Vec<(String, String, String)>) {
        match t {
            T::Named(n, args) if n.contains("#subject#") && matches!(args.as_slice(), [T::Lifetime(_)]) => {
                let T::Lifetime(l) = &args[0] else { unreachable!() };
                let key = format!("{n}#at{l}");
                if !uses.iter().any(|(_, _, k)| *k == key) {
                    uses.push((n.clone(), l.clone(), key.clone()));
                }
                *t = T::Named(key, Vec::new());
            }
            T::Named(_, args) => for arg in args { visit(arg, uses); },
            T::Borrow { inner, .. } | T::Slice(inner) | T::Array { element: inner, .. } => visit(inner, uses),
            T::Record(fields) => for (_, t) in fields { visit(t, uses); },
            T::Union(cases) => for (_, t) in cases { if let Some(t) = t { visit(t, uses); } },
            T::Lifetime(_) | T::Unit => {}
        }
    }
    let mut parameters = f.parameters.clone();
    let mut result = f.result.clone();
    let mut uses = Vec::new();
    for (_, t) in &mut parameters { visit(t, &mut uses); }
    visit(&mut result, &mut uses);
    if uses.is_empty() { return Ok(None); }
    let mut view = Box::new(a::Function { parameters, result, body: Vec::new(), ..f.clone() });
    let mut slots = Vec::new();
    let missing = || refuse(&f.span, "a reference projection needs a receiver in this signature".into());
    for (name, region, key) in uses {
        let index = f.generics.iter().position(|n| *n == name).ok_or_else(missing)?;
        let mut projection = f.projections.iter().find(|p| matches!(&p.ty, T::Named(n, _) if *n == name)
            && matches!(&p.receiver, a::ProjectionRoot::Applied(t) if matches!(t.as_ref(), T::Borrow { .. })))
            .ok_or_else(missing)?.clone();
        let a::ProjectionRoot::Applied(receiver) = &mut projection.receiver else { unreachable!() };
        let T::Borrow { lifetime, .. } = receiver.as_mut() else { unreachable!() };
        *lifetime = Some(region);
        projection.ty = T::Named(key.clone(), Vec::new());
        view.projections.push(projection);
        view.generics.push(key);
        view.bounds.push(f.bounds.get(index).ok_or_else(missing)?.clone());
        view.any.push(*f.any.get(index).ok_or_else(missing)?);
        slots.push(index);
    }
    Ok(Some((view, slots)))
}

fn read_once(f: &a::Function, params: &[Ty], result: Ty, shapes: &Shapes, layouts: &Types, opaque: bool) -> Result<Reading> {
    let uses = reference_uses(f)?;
    let signature = uses.as_ref().map_or(f, |(view, _)| view.as_ref());
    let mut read = read_as(signature, params, result, shapes, layouts, opaque, false)?;
    if !read.invariant.is_empty() && read.declared.is_none() {
        read = read_as(signature, params, result, shapes, layouts, opaque, true)?;
    }
    if let Some((view, slots)) = uses && read.kinds.len() == view.generics.len() {
        // A caller substituting the shared type slot must satisfy the
        // union of what its uses can carry. Each result position already
        // uses its own receiver lifetime.
        for (i, extra) in slots.into_iter().zip(read.kinds.split_off(f.generics.len())) {
            read.kinds[i].extend(extra);
            read.kinds[i].sort_unstable();
            read.kinds[i].dedup();
        }
    }
    Ok(read)
}
/// `full`: write the parameters' types out though none looks like a place.
fn read_as(f: &a::Function, params: &[Ty], result: Ty, shapes: &Shapes, layouts: &Types, opaque: bool, full: bool) -> Result<Reading> {
    if let Some(a::Made::Step { lent }) = f.made {
        let position = if lent { vec![Lifetime::Own(0), Lifetime::Inner(0)] } else { vec![Lifetime::Inner(0)] };
        // A record with lifetimes of its own (parser/generator.rs): a step may write through one
        // of its fields, which is judged as in any method. Only the item is read otherwise.
        if !f.lifetimes.names.is_empty() {
            let method = a::Function { made: None, result: a::Type::Unit, ..f.clone() };
            let written = read_as(&method, params, Ty::Unit, shapes, layouts, opaque, full)?;
            return Ok(Reading { kinds: vec![position.clone(); f.generics.len()], positions: vec![position], ..written });
        }
        // A generator's record holds what it was given: a value of any of its type parameters
        // may carry what the record does.
        return Ok(Reading { kinds: vec![position.clone(); f.generics.len()], positions: vec![position], step: true, ..Reading::default() });
    }
    if params.len() != f.parameters.len() { return Ok(Reading::whole(params)); }
    let at = f.span.clone();
    bound_lifetimes(f, shapes)?;
    // A result that holds no reference carries nothing, and with no lifetime written, no bound
    // and no `&mut` to a value that holds a lifetime nothing else is read: no `'static`, no
    // invariant position.
    // A type parameter in the result may be given a reference unless it is bounded `'static`.
    // A bound that ties type parameters (`T: FromRef<X>`) lets the body make a value of one from
    // another: what each may carry is read (`kinds`).
    let ties = bound_ties(f, shapes);
    // The written tests come first: the walk of the result's type is the dearest.
    if !f.required && !opaque && ties.is_empty() && f.lifetimes.types.is_empty()
        && !f.projections.iter().any(|p| matches!(p.receiver, a::ProjectionRoot::Applied(_))) && f.lifetimes.outlives.is_empty()
        && !f.parameters.iter().any(|(_, t)| t.names_lifetime() || (!f.bounds.iter().all(Vec::is_empty) && names_generic(t, &f.generics))
            || shapes.has_invariant(t, Var::Co, &f.generics, &|_| false, 0))
        && !layouts.lends(result) && !layouts.mentions_lending_parameter(result) {
        for t in f.parameters.iter().map(|(_, t)| t).chain(std::iter::once(&f.result)) { arities(shapes, t, &at)?; }
        let n = params.len();
        // A value of a type parameter may carry what the parameters whose types name it do.
        // Whether parameter `p`'s type names type parameter `g`: `names[p][g]`.
        let names: Vec<Vec<bool>> = f.parameters.iter().map(|(_, t)| f.generics.iter().map(|g| names_generic(t, std::slice::from_ref(g))).collect()).collect();
        let kinds = (0..f.generics.len()).map(|g| (0..names.len()).filter(|p| names[*p][g]).map(Lifetime::Inner).collect()).collect();
        // A parameter may be given what every parameter naming one of its type parameters carries.
        let places: Vec<Vec<Lifetime>> = names.iter().map(|named| (0..names.len()).filter(|q| named.iter().zip(&names[*q]).any(|(a, b)| *a && *b)).map(Lifetime::Inner).collect()).collect();
        return Ok(Reading { positions: vec![Vec::new()], own_names: vec![None; n], inner_names: vec![Vec::new(); n], spoken: vec![Vec::new()], kinds, places_all: places.clone(), places, ..Reading::default() });
    }
    let mut walk = Walk { shapes, generics: &f.generics, signature: Some(f), counter: 0, result: false, v: Var::Co };
    // Each parameter's lifetimes.
    let mut named: Vec<Named> = Vec::new();
    let mut counter = 0;
    // Written out in full only where a parameter may be a place (`declared`): most are not.
    let bounded = !f.bounds.iter().all(Vec::is_empty);
    let place = full || f.parameters.iter().any(|(_, t)| shapes.has_invariant(t, Var::Co, &f.generics, &|_| bounded, 0));
    let explicit: Vec<std::borrow::Cow<a::Type>> = f.parameters.iter().map(|(_, t)| if place { super::declared::explicit_parameter(t, shapes, &mut counter) } else { std::borrow::Cow::Borrowed(t) }).collect();
    walk.counter = counter;
    for t in &explicit {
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
        // A method parameter is universally quantified inside each impl.
        // Only the parameters fixed by selecting the impl can alias Self
        // implicitly. Explicit lifetime and bound ties still apply below.
        let inherited = if f.inherited == 0 { &f.generics[..] } else { &f.generics[..f.inherited] };
        let family: BTreeSet<Lifetime> = inherited.iter().filter_map(|g| parameters.get(g)).flatten().copied().collect();
        for g in inherited { parameters.insert(g.clone(), family.clone()); }
    }
    // A type parameter is a set too, under `#T`, so `T: 'a` and `&'a T` close over it.
    for (t, set) in &parameters { sets.insert(format!("#{t}"), set.clone()); }
    // A brand (`G: Brand`) is a name, never a value that borrows: `&'a GhostCell<G, ..>` beside
    // `token: &mut GhostToken<G>` does not tie what the token is lent for to `'a`.
    for g in f.generics.iter().filter(|g| branded(f, g)) { sets.insert(format!("#{g}"), BTreeSet::new()); }
    // A bound ties the type parameter it bounds to the type parameters and lifetimes its
    // arguments and bindings name (`T: Conv<R>`, `T: FromRef<&'a U64>`, `F: Make<T, Out = R>`):
    // the trait's methods make a value of one from values of others (`x.conv()` an `R` from a
    // `T`, `T.from_ref(r)` a `T` from an `&'a U64`), so what is made may carry what it is made
    // from (`bound_ties`; reviews of stages 2 and 3: `i2`, `a1`, `j3`, `f2`). `'static` adds
    // nothing to a set.
    edges.extend(ties);
    applied_ties(f, shapes, &named, &mut sets, &mut edges);
    // Each once: nested references say the same of the same names again.
    let mut kept: Vec<(String, String)> = Vec::with_capacity(edges.len());
    for edge in edges { if edge.0 != edge.1 && !kept.contains(&edge) { kept.push(edge); } }
    let edges = kept;
    // `'a: 'static`, `T: 'static`: carries nothing.
    let static_names: BTreeSet<String> = std::iter::once("'static".to_string()).chain(edges.iter().filter(|(_, b)| b == "'static").map(|(a, _)| a.clone())).collect();
    let mut carried: Vec<Lifetime> = Vec::new();
    for _ in 0..64 {
        let mut grown = false;
        for (longer, shorter) in &edges {
            if shorter == "'static" || static_names.contains(shorter) { continue; }
            if !sets.contains_key(shorter) { sets.insert(shorter.clone(), BTreeSet::new()); }
            carried.clear();
            if let Some(from) = sets.get(longer) { carried.extend(from.iter().copied()); }
            let to = sets.get_mut(shorter).expect("made above");
            for l in &carried { grown |= to.insert(*l); }
        }
        if !grown { break; }
    }
    for name in &static_names { sets.remove(name); }
    let mut statics: Vec<Lifetime> = Vec::new();
    // Those a type parameter's `T: 'static` asks for.
    let mut bounded: Vec<Lifetime> = Vec::new();
    for (p, out) in named.iter().enumerate() {
        for ((l, top), part) in out.lifetimes.iter().zip(&out.parts) {
            if static_names.contains(l) {
                statics.push(match (top, part) {
                    (true, _) => Lifetime::Own(p),
                    (false, Some(k)) => Lifetime::Part(p, *k),
                    // A projected loan whose element is static may still
                    // refer to a local slot. Never grant a static exemption
                    // to the entire parameter in its body.
                    (false, None) if matches!(&f.parameters[p].1, a::Type::Named(n, args)
                        if n.contains("#familyL") && matches!(args.first(), Some(a::Type::Lifetime(step))
                            if !static_names.contains(step))) => Lifetime::Part(p, 1),
                    (false, None) => Lifetime::Inner(p),
                });
            }
        }
        for t in &out.parameters {
            if !hashed_in(&static_names, t) { continue; }
            // T: 'static says nothing about the loan on a slot of T. For
            // View<'b, T> the body still has to account for 'b, even when
            // a caller gives T a type which carries no loans at all.
            let mixed = out.lifetimes.iter().any(|(l, top)| !top && !static_names.contains(l))
                && f.generics.iter().zip(&f.bounds).any(|(g, bounds)| g == t && super::static_bound(bounds));
            if !mixed { statics.push(Lifetime::Inner(p)); }
            bounded.push(Lifetime::Inner(p));
        }
    }
    statics.sort(); statics.dedup();
    // The result's positions, as written.
    walk.result = true;
    let sum = layouts.sum(result).map(|s| &s.names);
    let written: Vec<Option<a::Type>> = match sum.and_then(|names| variants(shapes, &f.result, names)) {
        Some(each) => each,
        None => vec![Some(f.result.clone())],
    };
    let by_payload: Vec<Named> = written.iter().map(|t| { let mut out = Named::default(); if let Some(t) = t { walk.walk(t, false, &mut out, 0); } out }).collect();
    // Elision (§3.3).
    let elided = by_payload.iter().any(|out| out.lifetimes.iter().any(|(l, _)| l == ELIDED));
    let is_receiver = |name: &str| name == "self" || name.starts_with("self#");
    let receiver: Vec<String> = f.parameters.iter().zip(&named).take_while(|((name, _), _)| is_receiver(name))
        .filter(|((_, t), _)| matches!(t, a::Type::Borrow { .. })).filter_map(|(_, out)| out.lifetimes.iter().find(|(_, top)| *top).map(|(l, _)| l.clone())).collect();
    let call = matches!(f.made, Some(a::Made::Call));
    let given: Vec<String> = if !elided { Vec::new() }
        else if call { call_elided(f, &named)? }
        else if !receiver.is_empty() { receiver }
        else if among.len() == 1 { among.clone() }
        else { return Err(missing(f, &named, &among, shapes)); };
    // Every lifetime of every parameter: what a value the compiler wrote may carry (`CAPTURED`).
    let everything_set = std::cell::OnceCell::new();
    let everything = || everything_set.get_or_init(|| sets.values().flatten().copied().chain(parameters.values().flatten().copied()).collect::<BTreeSet<Lifetime>>());
    let mut positions: Vec<Vec<Lifetime>> = Vec::new();
    let mut spoken: Vec<Vec<String>> = Vec::new();
    for out in &by_payload {
        let mut set: BTreeSet<Lifetime> = BTreeSet::new();
        let mut words = Vec::new();
        for (l, _) in &out.lifetimes {
            let ls: &[String] = if l == ELIDED { &given } else { std::slice::from_ref(l) };
            for l in ls {
                if l == CAPTURED { set.extend(everything().iter().copied()); continue; }
                if let Some(found) = sets.get(l) { set.extend(found.iter().copied()); }
                if !words.contains(l) { words.push(l.clone()); }
            }
        }
        for t in &out.parameters { if let Some(found) = hashed(&sets, t) { set.extend(found.iter().copied()); } } for t in out.spelled.iter().filter(|t| t.contains('.')) { if let Some(found) = hashed(&sets, t) { set.extend(found.iter().copied()); } }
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
            let ls: &[String] = if l == ELIDED { &given } else { std::slice::from_ref(l) };
            for l in ls {
                if l == CAPTURED { set.extend(everything().iter().copied()); continue; }
                if let Some(found) = sets.get(l) { set.extend(found.iter().copied()); }
                if !words.contains(l) { words.push(l.clone()); }
            }
        };
        let (mut shared, mut shared_words) = (BTreeSet::new(), Vec::new());
        for argument in arguments.iter().filter(|a| !matches!(a, a::Type::Lifetime(_))) {
            let mut out = Named::default();
            walk.walk(argument, false, &mut out, 0);
            for (l, _) in &out.lifetimes { resolve(l, &mut shared, &mut shared_words); }
            for t in &out.parameters { if let Some(found) = hashed(&sets, t) { shared.extend(found.iter().copied()); } } for t in out.spelled.iter().filter(|t| t.contains('.')) { if let Some(found) = hashed(&sets, t) { shared.extend(found.iter().copied()); } }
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
    // A result that is a reference: what its referent may carry.
    // Or a sum with one in a variant (`Result<&T, U64>` of `at`): what that reference's may.
    let referents: Vec<&a::Type> = if by_lifetime { Vec::new() } else { written.iter().flatten().filter_map(|t| match t { a::Type::Borrow { inner, .. } => Some(&**inner), _ => None }).collect() };
    let referent = match referents.as_slice() {
        // One lifetime named in each, the reference's own: what it points at holds none.
        [_, ..] if by_payload.iter().all(|out| out.parameters.is_empty() && out.spelled.is_empty() && out.lifetimes.iter().all(|(_, top)| *top)) => Some(Vec::new()),
        [_, ..] => {
            let mut out = Named::default();
            for inner in referents { walk.walk(inner, false, &mut out, 0); }
            let mut set: BTreeSet<Lifetime> = BTreeSet::new();
            let mut unknown = false;
            for (l, _) in &out.lifetimes {
                let ls: &[String] = if l == ELIDED { &given } else { std::slice::from_ref(l) };
                for l in ls {
                    if l == CAPTURED { set.extend(everything().iter().copied()); continue; }
                    match sets.get(l) { Some(found) => set.extend(found.iter().copied()), None => unknown |= !static_names.contains(l) }
                }
            }
            for t in out.parameters.iter().chain(out.spelled.iter().filter(|t| t.contains('.'))) {
                match hashed(&sets, t) { Some(found) => set.extend(found.iter().copied()), None => unknown = true }
            }
            (!unknown).then(|| set.into_iter().collect())
        }
        _ => None,
    };
    // The residual tag can stand for zero or more concrete variants.
    // Keep their loans together until the caller has a closed tag set.
    let open_sum = sum.is_some_and(|names| names.first().is_some_and(|n| n=="#row"));
    let referent = if open_sum { None } else { referent };
    let by_variant = !by_lifetime && !open_sum && sum.is_some() && positions.len() > 1 && positions.iter().any(|p| *p != positions[0]);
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
    fn reaches_by<'e>(edges: &'e [(String, String)], from: &'e str, to: &str) -> bool {
        let (mut seen, mut pending) = (BTreeSet::from([from]), vec![from]);
        while let Some(l) = pending.pop() {
            if l == to { return true; }
            for (longer, shorter) in edges { if longer == l && seen.insert(shorter.as_str()) { pending.push(shorter); } }
        }
        false
    }
    let reaches = |from: &String, to: &String| reaches_by(&edges, from, to);
    // Two of one lifetime are written: an elided one is the parameter's alone.
    let names_one = !f.lifetimes.names.is_empty();
    if place && names_one {
        for (t, (name, _)) in explicit.iter().zip(&f.parameters) {
            if let Some(held) = lends_itself(t, shapes, &reaches) { return Err(refuse_itself(&at, &format!("`{name}` is, or holds,"), &held)); }
        }
    }
    if names_one && shapes.has_invariant(&f.result, Var::Co, &[], &|_| false, 0) && let Some(held) = lends_itself(&f.result, shapes, &reaches) {
        return Err(refuse_itself(&at, "the result is, or holds,", &held));
    }
    // Per parameter, the lifetimes it holds as one set. An inner loan can
    // also enter a result via a type parameter shared with the result.
    // In View<'b, T> -> &'c T, T alone cannot justify the loan at 'c.
    let unsplit: Vec<Vec<&String>> = named.iter().map(|out| {
        let mut each: Vec<&String> = out.lifetimes.iter().zip(&out.parts).filter(|((_, top), part)| !*top && part.is_none()).map(|((l, _), _)| l).collect();
        each.sort(); each.dedup(); each
    }).collect();
    let (mut body, mut through) = (None, BTreeMap::new());
    // At a generic result a holder can supply one part as T and another
    // as &'b T. Checking the union can accept a longer loan, and removing
    // it from the union can forbid moving T unchanged. In this case
    // retain the written types for a position-by-position return check.
    let mixed_result = !opaque && !f.required && by_payload.iter().any(|out| !out.parameters.is_empty())
        && positions.iter().zip(&spoken).any(|(position, words)| position.iter().any(|l| {
            let Lifetime::Inner(p) = l else { return false };
            !named[*p].parameters.is_empty() && named[*p].lifetimes.iter().any(|(m, top)|
                !top && !static_names.contains(m) && words.iter().any(|w| !reaches(m, w)))
        }));
    if unsplit.iter().any(|each| each.len() >= 2) {
        let mut each = positions.clone();
        for (k, position) in each.iter_mut().enumerate() {
            let words: &[String] = spoken.get(k).map_or(&[], Vec::as_slice);
            position.retain(|l| {
                let Lifetime::Inner(p) = l else { return true };
                unsplit[*p].len() < 2 || unsplit[*p].iter().all(|m| words.iter().any(|w| reaches(m, w)) || static_names.contains(*m))
            });
        }
        // A reference to a record with several lifetimes and no type arguments: a field read
        // through it carries the lifetimes its type names, each of which is judged on its own.
        for (p, (_, t)) in f.parameters.iter().enumerate() {
            let a::Type::Borrow { inner, .. } = t else { continue };
            let a::Type::Named(name, arguments) = inner.as_ref() else { continue };
            let Some(shape) = shapes.types.get(name).filter(|s| !s.made && s.lifetimes.len() >= 2 && matches!(s.body, Body::Fields(_))) else { continue };
            let given: Vec<&String> = arguments.iter().filter_map(|a| match a { a::Type::Lifetime(l) => Some(l), _ => None }).collect();
            if given.len() != shape.lifetimes.len() || arguments.len() != given.len() { continue; }
            // What the record's fields say of its lifetimes: `view: &'m View<'a>` has `'a: 'm`.
            let mut implied: BTreeSet<(String, String)> = edges.iter().cloned().collect();
            shapes.implied_by(inner, &f.generics, &mut implied);
            let implied: Vec<(String, String)> = implied.into_iter().collect();
            for (k, position) in each.iter().enumerate() {
                if position.contains(&Lifetime::Inner(p)) || !positions[k].contains(&Lifetime::Inner(p)) { continue; }
                let words: &[String] = spoken.get(k).map_or(&[], Vec::as_slice);
                let allowed: Vec<usize> = given.iter().enumerate().filter(|(_, m)| **m != "'_" && (words.iter().any(|w| reaches_by(&implied, m, w)) || static_names.contains(**m))).map(|(j, _)| j).collect();
                through.insert((p, k), allowed);
            }
        }
        body = (each != positions).then_some(each);
    }
    // Invariance, by Rust's variance (`Var`): a parameter whose type names a lifetime or a type
    // parameter at an invariant position, at any depth (`&'x mut W<'a>` names `'a` so;
    // `&'a GhostCell<G, O<'a>>`, `&Shared<T>`, `Option<&'a mut W<'a>>`, `Sl<'a, G>` holding
    // `&'a [GhostCell<G, O<'a>>]`, by-value `self`), is a place: what is written there lands in
    // what its caller lent it. The parameters that name one of those, or are tied to one, are
    // its others, and so is itself (`H(&mut w, &u)`, `j: &Job<'a, G>` holding the cell and the
    // value, write what they carry into what they reach).
    // A type parameter the body can do something with is not known not to be written through
    // `&` (a `CellRef` given for `R` of `R: Poke<X, G>`, a closure given for `F`): read as
    // invariant wherever it is named, with the type parameters its bounds' arguments name (a
    // bound's family: Rust's trait parameters are invariant). A brand names no loans.
    // A function type's own `call` and `call_once` (`WitchyFn1.call`, `WitchyOnce1.call_once`)
    // have none: their arguments' lifetimes are each call's, so a function value given for a
    // bound writes none of them into another or into what it holds (an impl that would is
    // refused where it is chosen, "implementation is not general enough"). Reading them so
    // refused `fn g<R, W: once fn(&Vec<U64>) -> R>(w: W)` calling `w(&v)` of a local `v`, which
    // Rust accepts; the caller of `g` is the one that joins what `g` was given into what `w` holds.
    let call_trait = f.required && f.name.split_once('.').is_some_and(|(owner, _)| crate::compiler::methods::call_bound(owner) || crate::compiler::methods::once_bound(owner));
    let function_bound = |b: &String| crate::compiler::methods::call_bound(crate::compiler::methods::bound_name(b)) || crate::compiler::methods::once_bound(crate::compiler::methods::bound_name(b));
    // Read only where a parameter names a type parameter: nothing below asks otherwise.
    let families: Vec<BTreeSet<&String>> = if call_trait || named.iter().all(|out| out.parameters.is_empty()) { Vec::new() } else {
        f.generics.iter().zip(&f.bounds).flat_map(|(g, bounds)| bounds.iter().map(move |b| (g, b))).map(|(g, b)| {
            let mut named = BTreeSet::new();
            for argument in arguments_of(b) { if let Ok(t) = crate::parser::parse_type(&argument) { generics_in(&t, &f.generics, &mut named); } }
            f.generics.iter().filter(|h| (*h == g || named.contains(*h)) && !branded(f, h)).collect()
        }).collect()
    };
    let acted: BTreeSet<&String> = families.iter().flatten().copied().collect();
    // A function value (`F: fn(&U64) -> U64`) is given its arguments at lifetimes its bound
    // leaves to each call, which may be any one its type holds: what is written through it may
    // come from any parameter.
    let callable: BTreeSet<&String> = if call_trait { BTreeSet::new() } else { f.generics.iter().zip(&f.bounds).filter(|(_, bounds)| bounds.iter().any(function_bound)).map(|(g, _)| g).collect() };
    let (mut invariant, mut generic_only) = (Vec::new(), Vec::new());
    // Per parameter, the lifetimes and type parameters named at an invariant position.
    let mut invariant_names: Vec<(BTreeSet<&String>, BTreeSet<&String>)> = Vec::new();
    for (p, out) in named.iter().enumerate() {
        let lifetimes: BTreeSet<&String> = out.lifetimes.iter().zip(&out.vars).filter(|((l, _), v)| **v == Var::Inv && !static_names.contains(l)).map(|((l, _), _)| l).collect();
        let mut generic: BTreeSet<&String> = out.parameters.iter().zip(&out.parameter_vars).filter(|(g, v)| !branded(f, g) && (**v == Var::Inv || (**v != Var::Bi && acted.contains(*g)))).map(|(g, _)| g).collect();
        let family: Vec<&String> = families.iter().filter(|family| family.iter().any(|g| generic.contains(g))).flatten().copied().collect();
        generic.extend(family);
        invariant_names.push((lifetimes, generic));
        let (lifetimes, generic) = invariant_names.last().expect("just pushed");
        if lifetimes.is_empty() && generic.is_empty() { continue; }
        let called = generic.iter().any(|g| callable.contains(g));
        // A parameter tied to one of them through a bound (`u: U` with `U: Conv<T>` beside
        // `slot: &mut Slot<T>`) is one too: `u.conv()` may be written there (review of stage 3,
        // `f2`).
        let tied: Vec<&BTreeSet<Lifetime>> = generic.iter().filter_map(|g| hashed(&sets, g)).collect();
        let others: Vec<usize> = named.iter().enumerate().filter(|(q, other)| called || *q == p
            || other.lifetimes.iter().any(|(l, _)| lifetimes.contains(l))
            || lifetimes.iter().any(|i| sets.get(*i).is_some_and(|s| s.iter().any(|l| !matches!(l, Lifetime::Own(_)) && l.parameter() == *q)))
            || other.parameters.iter().any(|t| generic.contains(t))
            || tied.iter().any(|s| s.contains(&Lifetime::Inner(*q)))).map(|(q, _)| q).collect();
        if lifetimes.is_empty() { generic_only.push(p); }
        invariant.push((p, others));
    }
    // The result part by part, where its parts name different lifetimes below the top.
    // An opaque result is one position. The synthetic fields made by
    // opaque_captures enumerate the allowed inputs, not the fields of
    // the hidden representation. Check every loan against that position.
    let nest = if opaque { None } else {
        // `narrow`: a part not looked into (below the depth `nest_of` reads to) may carry only
        // what every lifetime it names allows, not any of them (second review of stage 3, `v5`).
        let resolve = |t: &a::Type, walk: &mut Walk, narrow: bool| -> Option<(Vec<Lifetime>, Vec<String>)> {
            let mut out = Named::default();
            walk.walk(t, false, &mut out, 0);
            let (mut each, mut words): (Vec<BTreeSet<Lifetime>>, Vec<String>) = (Vec::new(), Vec::new());
            for (l, _) in &out.lifetimes {
                let ls: Vec<String> = if l == ELIDED { given.clone() } else { vec![l.clone()] };
                for l in ls {
                    if l == CAPTURED { each.push(everything().clone()); continue; }
                    each.push(sets.get(&l).cloned().unwrap_or_default());
                    if !l.starts_with("'#") && !words.contains(&l) { words.push(l); }
                }
            }
            for t in out.parameters.iter().map(|t| t.as_str()).chain(out.spelled.iter().filter(|t| t.contains('.')).map(|t| t.as_str())) { if let Some(found) = hashed(&sets, t) { each.push(found.clone()); } }
            // A part that names no lifetime and no type parameter holds no reference: what was
            // read to make it (`slice.from + 1`) is not held to anything.
            if out.lifetimes.is_empty() && out.parameters.is_empty() { return None; }
            let set: BTreeSet<Lifetime> = if narrow { each.iter().skip(1).fold(each.first().cloned().unwrap_or_default(), |all, one| all.intersection(one).copied().collect()) } else { each.into_iter().flatten().collect() };
            Some((set.into_iter().collect(), words))
        };
        let mut distinct: BTreeSet<&String> = BTreeSet::new();
        for out in &by_payload { distinct.extend(out.lifetimes.iter().map(|(l, _)| l)); distinct.extend(out.parameters.iter()); }
        if distinct.len() < 2 { None } else {
            let built = nest_of(&f.result, shapes, &mut walk, &resolve, 0);
            (!matches!(built, Nest::Leaf(..))).then(|| std::rc::Rc::new(built))
        }
    };
    // A call trait's `call` gives what its arguments or the function value hold, never a
    // reference to the function value: a generic caller reads the trait's `call`, whose result
    // carries what the value holds (`Inner`), and has the value itself free again.
    if call && matches!(f.parameters.first().map(|(_, t)| t), Some(a::Type::Borrow { .. })) && positions.iter().flatten().any(|l| *l == Lifetime::Own(0)) {
        return Err(refuse(&at, format!("lifetime may not live long enough: this `call` gives a result that may borrow `self` itself, and a function value's result borrows only its arguments and what the value holds (its captures): give the result {}", if named[0].lifetimes.iter().any(|(_, top)| !*top) { "a lifetime of what `self` holds (`impl<'a> fn(..) -> &'a T for Holder<'a>`)" } else { "a lifetime of an argument, or return an owned value" })));
    }
    // What each type parameter may carry, and the parameters made into the result's.
    let kinds: Vec<Vec<Lifetime>> = f.generics.iter().map(|g| hashed(&sets, g).map(|s| s.iter().copied().collect()).unwrap_or_default()).collect();
    // An associated type is told from its parameter here (`Self.In` from `Self`): a value of
    // one is made from the other by the bound's methods.
    let result_named: BTreeSet<&String> = by_payload.iter().flat_map(|out| out.spelled.iter()).collect();
    let made: Vec<usize> = if result_named.is_empty() { Vec::new() } else {
        named.iter().enumerate().filter(|(p, out)| !out.spelled.iter().any(|t| result_named.contains(t))
            && positions.iter().flatten().any(|l| l.parameter() == *p)).map(|(p, _)| p).collect()
    };
    let label = |l: &String| if l.starts_with("'#") { None } else { Some(l.clone()) };
    let own_names = named.iter().map(|out| out.lifetimes.iter().find(|(_, top)| *top).and_then(|(l, _)| label(l))).collect();
    // A value of a type parameter is named by the lifetimes its bounds tie it to (`it: I` of
    // `I: Peek<Item = Holder<'z>>` carries `'z`).
    let inner_names = named.iter().enumerate().map(|(p, out)| {
        let written: Vec<String> = out.lifetimes.iter().filter(|(_, top)| !*top).filter_map(|(l, _)| label(l)).collect();
        if !written.is_empty() || out.parameters.is_empty() { return written; }
        f.lifetimes.names.iter().filter(|l| sets.get(*l).is_some_and(|set| set.contains(&Lifetime::Inner(p)))).cloned().collect()
    }).collect();
    let spoken = spoken.into_iter().map(|words| words.iter().filter_map(label).collect()).collect();
    let places = named.iter().map(|out| {
        let mut set: BTreeSet<Lifetime> = BTreeSet::new();
        for (l, top) in &out.lifetimes { if !*top && let Some(found) = sets.get(l) { set.extend(found.iter().copied()); } }
        for t in &out.parameters { if let Some(found) = hashed(&sets, t) { set.extend(found.iter().copied()); } }
        set.into_iter().collect()
    }).collect();
    let bounds: Vec<(String, String)> = {
        // Read only where a parameter is a place, as `declared` and what `places_all` is for are.
        let mut out: BTreeSet<(String, String)> = if invariant.is_empty() { BTreeSet::new() } else { edges.iter().cloned().collect() };
        if !invariant.is_empty() { for t in &explicit { shapes.implied_by(t, &f.generics, &mut out); } }
        out.into_iter().collect()
    };
    // A value written through a reference read out of the parameter lands at one of its
    // invariant positions, the only ones written through: where it has any, what every one of
    // those allows (`H2<'x, 'a>` holding `&'x mut W<'a>` is written at `'a`, not `'x`).
    let places_all = named.iter().zip(&invariant_names).map(|(out, (lifetimes, generic))| {
        let some = !lifetimes.is_empty() || !generic.is_empty();
        // What a parameter holds under several names is there only where each outlives this one.
        let whole = |name: &str, l: &Lifetime| -> bool {
            let Lifetime::Inner(p) = l else { return true };
            let Some(held) = named.get(*p).filter(|_| !invariant.is_empty()) else { return true };
            held.lifetimes.iter().filter(|(_, top)| !*top).all(|(l, _)| l == name || static_names.contains(l) || reaches_by(&bounds, l, name))
                && held.parameters.iter().filter(|g| !branded(f, g)).all(|g| name.strip_prefix('#') == Some(g) || hashed_in(&static_names, g) || reaches_by(&bounds, &format!("#{g}"), name))
        };
        // What every position allows: the first's, less what another does not.
        let mut all: Option<Vec<Lifetime>> = None;
        let mut allow = |name: &str, set: Option<&BTreeSet<Lifetime>>| match (&mut all, set) {
            (Some(all), Some(set)) => all.retain(|l| set.contains(l) && whole(name, l)),
            (Some(all), None) => all.clear(),
            (None, set) => all = Some(set.into_iter().flatten().copied().filter(|l| whole(name, l)).collect()),
        };
        for (l, top) in out.lifetimes.iter().filter(|(l, _)| !some || lifetimes.contains(l)) { if !*top || some { allow(l, sets.get(l).filter(|_| !static_names.contains(l))); } }
        for t in out.parameters.iter().filter(|t| !branded(f, t) && (!some || generic.contains(t))) { allow(&format!("#{t}"), hashed(&sets, t)); }
        all.unwrap_or_default()
    }).collect();
    let unique = !opaque && !invariant.is_empty() && matches!(f.result, a::Type::Borrow { mutable: true, .. });
    let written_result = || {
        let mut counter = 1 << 21;
        let t = super::declared::explicit(&f.result, shapes, &mut counter, 0);
        let elided: BTreeMap<String, String> = ((1 << 21) + 1..=counter).filter_map(|k| Some((format!("'#{k}"), given.first()?.clone()))).collect();
        (given.len() == 1 || counter == 1 << 21).then(|| substitute(&t, &elided, &BTreeMap::new(), None))
    };
    let declare = |params, bounds| {
        let brands = f.generics.iter().filter(|g| branded(f, g)).cloned().collect();
        let result = unique.then(written_result).flatten();
        let mut d = super::declared::declared(f, params, result, bounds, &static_names, brands, shapes);
        if mixed_result { d.mixed_result = written_result().map(Box::new); }
        crate::image::Deferred::new(d)
    };
    let declared = (place && !invariant.is_empty()).then(|| {
        declare(explicit.into_iter().map(std::borrow::Cow::into_owned).collect(), bounds)
    });
    // A parameter whose lifetimes are read apart may hold a reference behind another, which is
    // copied out for its own lifetime (`Checker::copied_out`): that takes its type in full.
    let declared = declared.or_else(|| ((!through.is_empty() || mixed_result) && invariant.is_empty()).then(|| {
        let mut counter = 0;
        let explicit: Vec<a::Type> = f.parameters.iter().map(|(_, t)| super::declared::explicit_parameter(t, shapes, &mut counter).into_owned()).collect();
        let mut outlives: BTreeSet<(String, String)> = edges.iter().cloned().collect();
        for t in &explicit { shapes.implied_by(t, &f.generics, &mut outlives); }
        declare(explicit, outlives.into_iter().collect())
    }));
    let family = family_origins::compare(f, shapes, &named, &given, &reaches)?;
    let tied = tied(f, shapes, &named, &given, family, &|a: &String, b: &String| a == b || (reaches(a, b) && reaches(b, a)));
    Ok(Reading { positions, by_variant, by_lifetime, statics, own_names, inner_names, spoken, invariant, generic_only, bounded, body, through, made, kinds, nest, places, places_all, referent, tied, declared, step: false })
}

/// The `&mut`s of a type that point at what borrows, each its lifetime and what it points at, at
/// any depth, in the fields and variants of a declared type too (`R<'r, 'b>`'s `Has(&'r
/// mut Slot<&'b U64>)`, review of 2026-12-11).
fn unique(t: &a::Type, shapes: &Shapes, out: &mut Vec<(Option<String>, a::Type)>, depth: usize) {
    if depth > 16 { return; }
    match t {
        a::Type::Borrow { mutable, inner, lifetime } => { if *mutable && shapes.borrows(inner) { out.push((lifetime.clone(), (**inner).clone())); } unique(inner, shapes, out, depth + 1); }
        a::Type::Named(name, arguments) => {
            for argument in arguments { unique(argument, shapes, out, depth + 1); }
            if shapes.types.get(name).is_some_and(|shape| !shape.made) && shapes.has_invariant(t, Var::Co, &[], &|_| false, 0)
                && let Some((body, _)) = shapes.applied(name, arguments, &mut || ELIDED.to_string()) {
                let parts = match body { Body::Fields(fields) => fields.into_iter().map(|(_, t)| t).collect(), Body::Variants(variants) => variants.into_iter().filter_map(|(_, t)| t).collect(), Body::Alias(t) => vec![t] };
                for part in &parts { unique(part, shapes, out, depth + 1); }
            }
        }
        a::Type::Array { element: inner, .. } | a::Type::Slice(inner) => unique(inner, shapes, out, depth + 1),
        a::Type::Record(fields) => for (_, t) in fields { unique(t, shapes, out, depth + 1); },
        a::Type::Union(variants) => for t in variants.iter().filter_map(|(_, t)| t.as_ref()) { unique(t, shapes, out, depth + 1); },
        a::Type::Unit | a::Type::Lifetime(_) => {}
    }
}
/// Every lifetime of a type, in order; `'_` and none written (a reference's, or a declared
/// type's written without its lifetimes), elided.
fn lifetimes(t: &a::Type, shapes: &Shapes, out: &mut Vec<Option<String>>, depth: usize) {
    if depth > 16 { return; }
    match t {
        a::Type::Borrow { inner, lifetime, .. } => { out.push(lifetime.clone().filter(|l| l != "'_")); lifetimes(inner, shapes, out, depth + 1); }
        a::Type::Named(name, arguments) => {
            let written = arguments.iter().filter(|a| matches!(a, a::Type::Lifetime(_))).count();
            if written == 0 && let Some(shape) = shapes.types.get(name) { out.extend(std::iter::repeat_n(None, shape.lifetimes.len())); }
            for argument in arguments { lifetimes(argument, shapes, out, depth + 1); }
        }
        a::Type::Lifetime(l) => out.push(Some(l.clone()).filter(|l| l != "'_")),
        a::Type::Array { element: inner, .. } | a::Type::Slice(inner) => lifetimes(inner, shapes, out, depth + 1),
        a::Type::Record(fields) => for (_, t) in fields { lifetimes(t, shapes, out, depth + 1); },
        a::Type::Union(variants) => for t in variants.iter().filter_map(|(_, t)| t.as_ref()) { lifetimes(t, shapes, out, depth + 1); },
        a::Type::Unit => {}
    }
}
/// A `&'a mut X` in this type where `X` borrows for `'a` itself, or for a lifetime `'a` outlives:
/// what it points at. Whoever holds one may keep in the value a reference into the value, so the
/// value would stay lent for as long as it is used, and no caller could use it again.
fn lends_itself(t: &a::Type, shapes: &Shapes, outlives: &dyn Fn(&String, &String) -> bool) -> Option<a::Type> {
    let mut held = Vec::new();
    unique(t, shapes, &mut held, 0);
    held.into_iter().find(|(own, inner)| {
        let mut inside = Vec::new();
        lifetimes(inner, shapes, &mut inside, 0);
        own.as_ref().is_some_and(|own| own != "'static" && own != ELIDED && inside.iter().flatten().any(|l| l == own || outlives(own, l)))
    }).map(|(_, inner)| inner)
}
fn refuse_itself(span: &std::ops::Range<usize>, whose: &str, held: &a::Type) -> Diagnostic {
    refuse(span, format!("{whose} a `&'a mut {0}` where `{0}` borrows for that same lifetime: a reference into the value could be kept in the value, so it would stay lent for good; give the `&mut` a lifetime of its own (`<'m, 'a>` and `&'m mut T<'a>`)", shown(&held.render())))
}

/// The result's invariance (`Tied`): `None` where no `&mut` of the result points at a value that
/// names a lifetime. `same`: whether two lifetimes are one, named alike or each outliving the other.
#[derive(Clone, PartialEq, Debug, witchy_library_image::Image)]
pub(super) struct FamilyMismatch {
    /// Field ordinal of an immediately constructed nominal record.
    /// When the contents are unknown the check applies to the whole.
    pub(super) field: Option<usize>,
    /// Source fields whose complete origin lists meet this obligation.
    /// Only a direct read of a known field can use this information.
    pub(super) compatible: Vec<usize>,
    pub(super) want: String,
    pub(super) have: String,
}

fn tied(f: &a::Function, shapes: &Shapes, named: &[Named], given: &[String],
    families: Vec<Vec<FamilyMismatch>>, same: &dyn Fn(&String, &String) -> bool) -> Option<std::rc::Rc<Tied>> {
    let mut pointees = Vec::new();
    unique(&f.result, shapes, &mut pointees, 0);
    // An elided lifetime is the one elision gives.
    let pointees: Vec<a::Type> = pointees.into_iter().map(|(_, t)| t).collect();
    if pointees.is_empty() && families.is_empty() { return None; }
    // In the result, an elided lifetime is the one elision gives; one elided in a parameter is
    // its own, the same as no other.
    let resolved = |t: &a::Type, result: bool| -> Vec<String> {
        let mut out = Vec::new();
        lifetimes(t, shapes, &mut out, 0);
        out.into_iter().map(|l| match l { Some(l) => l, None if result && given.len() == 1 => given[0].clone(), None => ELIDED.to_string() }).collect()
    };
    let wanted: Vec<Vec<String>> = pointees.iter().map(|t| resolved(t, true)).collect();
    let differ = |have: &[String], want: &[String]| -> Option<(String, String)> {
        let elided = |l: &String| l == ELIDED;
        have.iter().zip(want).find(|(h, w)| elided(h) || elided(w) || !same(h, w)).map(|(h, w)| (w.clone(), h.clone()))
    };
    let mut tied = Tied { families, ..Tied::default() };
    for ((_, t), out) in f.parameters.iter().zip(named) {
        // A value whose place is not known: every lifetime inside the parameter must be every
        // one under the result's `&mut`s.
        let inside: Vec<&String> = out.lifetimes.iter().filter(|(_, top)| !*top).map(|(l, _)| l).collect();
        let all: Vec<&String> = wanted.iter().flatten().collect();
        tied.whole.push(all.iter().find_map(|w| inside.iter().find(|h| h.starts_with("'#") || w.starts_with("'#") || !same(h, w)).map(|h| ((*w).clone(), (*h).clone()))));
        // Field paths into a reference parameter's referent, to the depth a loan names them.
        let mut paths = Vec::new();
        if let a::Type::Borrow { inner, .. } = t {
            let mut pending: Vec<(Vec<u32>, a::Type)> = vec![(Vec::new(), (**inner).clone())];
            while let Some((path, part)) = pending.pop() {
                let erased = part.erased();
                for (pointee, want) in pointees.iter().zip(&wanted) {
                    if pointee.erased() != erased { continue; }
                    let have = resolved(&part, false);
                    let found = if have.len() == want.len() { differ(&have, want) } else { Some((want.first().cloned().unwrap_or_default(), have.first().cloned().unwrap_or_default())) };
                    match paths.iter_mut().find(|(p, _): &&mut (Vec<u32>, Option<(String, String)>)| *p == path) {
                        Some((_, worst)) => { if worst.is_none() { *worst = found; } }
                        None => paths.push((path.clone(), found)),
                    }
                }
                if path.len() >= 4 { continue; }
                let a::Type::Named(name, arguments) = &part else { continue };
                let Some((Body::Fields(fields), _)) = shapes.applied(name, arguments, &mut || ELIDED.to_string()) else { continue };
                for (k, (_, field)) in fields.into_iter().enumerate() {
                    if matches!(field, a::Type::Borrow { .. }) { continue; }
                    let mut deeper = path.clone();
                    deeper.push(k as u32);
                    pending.push((deeper, field));
                }
            }
        }
        tied.paths.push(paths);
    }
    Some(std::rc::Rc::new(tied))
}

mod family_origins;

/// Each trait's `Ties`, read from its methods (written as functions `Trait.method` whose first
/// type parameter is `Self`, bounded by the trait).
fn trait_ties(program: &a::Program) -> BTreeMap<String, Ties> {
    let mut out: BTreeMap<String, Ties> = BTreeMap::new();
    for declaration in &program.declarations {
        let a::Declaration::Function(f) = declaration else { continue };
        if f.generics.first().map(String::as_str) != Some("Self") { continue; }
        let Some(bound) = f.bounds.first().and_then(|b| b.first()) else { continue };
        let name = crate::compiler::methods::bound_name(bound);
        if !f.name.strip_prefix(name).is_some_and(|rest| rest.starts_with('.')) { continue; }
        let ties = out.entry(name.to_string()).or_default();
        if ties.parameters.is_empty() { ties.parameters = arguments_of(bound); }
        let mut from = BTreeSet::new();
        let mut to = BTreeSet::new();
        for (_, t) in &f.parameters {
            generics_in(t, &f.generics, &mut from);
            if let a::Type::Borrow { mutable: true, inner, .. } = t { generics_in(inner, &f.generics, &mut to); }
        }
        generics_in(&f.result, &f.generics, &mut to);
        for a in &from { for b in &to { if a != b { ties.made.insert((a.clone(), b.clone())); } } }
    }
    out
}
/// The type parameters among `generics` a written type names.
/// Whether a type parameter is a brand (`G: Brand`, `G: Fresh`), which names no loans.
fn branded(f: &a::Function, t: &str) -> bool {
    f.generics.iter().zip(&f.bounds).any(|(g, bounds)| g == t && bounds.iter().any(|b| b == "Brand" || b == "Fresh"))
}
/// A type the program does not declare that is written through what holds it: a `*mut T`, and
/// a pool's or an arena's chunks' token (`GhostPool<T>`, `GhostChunks<H>`), which `memory.claim`
/// and `memory.chunk_claim` change through `&`.
fn builtin_invariant(name: &str) -> bool { matches!(name, "*mut" | "GhostPool" | "GhostChunks") }
fn generics_in(t: &a::Type, generics: &[String], out: &mut BTreeSet<String>) {
    match t {
        a::Type::Named(name, arguments) => {
            if generics.contains(name) { out.insert(name.clone()); }
            for t in arguments { generics_in(t, generics, out); }
        }
        a::Type::Borrow { inner, .. } | a::Type::Array { element: inner, .. } | a::Type::Slice(inner) => generics_in(inner, generics, out),
        a::Type::Record(fields) => for (_, t) in fields { generics_in(t, generics, out); },
        a::Type::Union(variants) => for t in variants.iter().filter_map(|(_, t)| t.as_ref()) { generics_in(t, generics, out); },
        a::Type::Unit | a::Type::Lifetime(_) => {}
    }
}
/// A bound's type arguments as written (`Make<T, &'a U64>`: `T` and `&'a U64`).
fn arguments_of(bound: &str) -> Vec<String> {
    let Some((_, rest)) = bound.split_once('<') else { return Vec::new() };
    let rest = rest.strip_suffix('>').unwrap_or(rest);
    let (mut out, mut depth, mut current, mut last) = (Vec::new(), 0i32, String::new(), ' ');
    for c in rest.chars() {
        match c {
            '<' | '(' | '[' => depth += 1,
            '>' if last != '-' => depth -= 1,
            ')' | ']' => depth -= 1,
            ',' if depth == 0 => { out.push(current.trim().to_string()); current.clear(); last = c; continue; }
            _ => {}
        }
        current.push(c);
        last = c;
    }
    if !current.trim().is_empty() { out.push(current.trim().to_string()); }
    out
}

/// The lifetimes a rendered type names, but `'static` and `'_`.
/// Whether a function-type bound's result names this argument's written reference lifetime
/// (`fn(&'a U64) -> &'a U64` of a function's own `'a`): a call through it keeps that argument
/// lent, so a function value that gives it back is the function type's meaning.
pub(super) fn result_names_argument_lifetime(argument: &a::Type, result: &a::Type) -> bool {
    let a::Type::Borrow { lifetime: Some(lifetime), .. } = argument else { return false };
    if lifetime == "'_" { return false; }
    let mut named = BTreeSet::new();
    lifetimes_named(&result.render(), &mut named);
    named.contains(lifetime) || lifetime == "'static"
}
fn lifetimes_named(written: &str, out: &mut BTreeSet<String>) {
    for word in words(written) { if word.starts_with('\'') && word != "'static" && word != "'_" { out.insert(word.to_string()); } }
}
/// The words of a written type or bound: its type parameter and lifetime names.
fn words(written: &str) -> impl Iterator<Item = &str> {
    written.split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '#' || c == '.' || c == '\'')).filter(|w| !w.is_empty())
}
/// `bound_ties`: what one bound names, beside the parameter it bounds.
fn tied_in(f: &a::Function, written: &str, out: &mut BTreeSet<String>) {
    for word in words(written) {
        if let Some(lifetime) = word.strip_prefix('\'') {
            if lifetime != "static" && lifetime != "_" { out.insert(word.to_string()); }
            continue;
        }
        let root = word.split('.').next().unwrap_or(word);
        if let Some(g) = f.generics.iter().find(|g| *g == word).or_else(|| f.generics.iter().find(|g| *g == root)) { out.insert(format!("#{g}")); }
    }
}
/// A bound names every lifetime it holds: `T: FromRef<&'a U64>`, `I: Iterator<Item = Span<'a>>`.
/// Rust elides none there (E0637, E0106), and an elided one would tie the type parameter to no
/// lifetime of the signature, so its values would carry nothing a caller could see (review of
/// stage 3, `j3`, `l15`). A function type's own lifetimes are its own, at each call, and may be
/// elided (`F: fn(&T) -> &U`).
fn bound_lifetimes(f: &a::Function, shapes: &Shapes) -> Result<()> {
    if f.projections.is_empty() && !f.bounds.iter().flatten().any(|bound| bound.contains('<')) { return Ok(()); }
    // Only a reference or a type with lifetimes can leave one out: other bounds are not parsed.
    let may_elide = |written: &str| written.contains('&') || written.split(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '#' | '@'))).any(|w| shapes.types.get(w).is_some_and(|s| !s.lifetimes.is_empty()));
    let mut written: Vec<(Option<&a::Projection>, &String, a::Type)> = Vec::new();
    for bound in f.bounds.iter().flatten() {
        let name = crate::compiler::methods::bound_name(bound);
        if !bound.contains('<') || name.starts_with("WitchyFn") || name.starts_with("WitchyOnce") || name.contains('#') || !may_elide(bound) { continue; }
        if let Ok(a::Type::Named(_, arguments)) = crate::parser::parse_type(bound) {
            for t in arguments { written.push((None, bound, t)); }
        }
    }
    for projection in &f.projections {
        if projection.trait_name.starts_with("WitchyFn") || projection.trait_name.starts_with("WitchyOnce") { continue; }
        written.push((Some(projection), &projection.trait_name, projection.ty.clone()));
        for t in &projection.arguments { written.push((None, &projection.trait_name, t.clone())); }
    }
    for (projection, bound, t) in written {
        let mut walk = Walk { shapes, generics: &f.generics, signature: None, counter: 0, result: true, v: Var::Co };
        let mut out = Named::default();
        walk.walk(&t, false, &mut out, 0);
        if out.lifetimes.iter().any(|(l, _)| l == ELIDED || l == CAPTURED) {
            let bound = match projection {
                Some(projection) => format!("{}<{} = {}>", shown(&projection.trait_name), projection.name, projection.ty.render()),
                None => shown(bound).to_string(),
            };
            let fresh = (0..).map(|i| if i == 0 { "'a".to_string() } else { format!("'a{i}") }).find(|l| !f.lifetimes.names.contains(l)).unwrap_or_else(|| "'a".into());
            return Err(refuse(&f.span, format!("missing lifetime specifier: `{}` in the bound `{}` names no lifetime, and a bound's lifetimes are not elided: declare one where the bound is written (the function's or the impl's `<'a>`) and name it there (`{}`), or `'static` for data that lives as long as the program", t.render(), bound, fill_elided(&t, &fresh, shapes).render())));
        }
    }
    Ok(())
}

fn both(named: BTreeSet<String>, edges: &mut Vec<(String, String)>) {
    for a in &named { for b in &named { if a != b { edges.push((a.clone(), b.clone())); } } }
}

fn applied_ties(f: &a::Function, shapes: &Shapes, named: &[Named], sets: &mut BTreeMap<String, BTreeSet<Lifetime>>, edges: &mut Vec<(String, String)>) {
    // Associated outputs of constructed subjects do not have a
    // parameter slot for Self. Substitute the complete subject and
    // trait inputs into the same method flows as a direct bound.
    // In particular, an implementation for &'a T can give an output
    // borrowing for 'a. A locally bound lifetime is not a lifetime of
    // the caller. Tie its elided use to the matching input reference.
    for (i, p) in f.projections.iter().enumerate() {
        let a::ProjectionRoot::Applied(receiver) = &p.receiver else { continue };
        let same = |q: &a::Projection| q.receiver == p.receiver && q.trait_name == p.trait_name && q.arguments == p.arguments;
        if f.projections[..i].iter().any(same) { continue; }
        let mut subject = BTreeSet::new();
        if let a::Type::Borrow { lifetime, .. } = receiver.as_ref() {
            let key = format!("#applied-receiver-{i}");
            let mut origins = BTreeSet::new();
            let erased = receiver.erased();
            for (p, ((_, ty), input)) in f.parameters.iter().zip(named).enumerate() {
                if matches!(ty, a::Type::Borrow { .. }) && ty.erased() == erased
                    && input.lifetimes.iter().any(|(l, top)| *top && lifetime.as_deref().is_none_or(|at| matches!(at, "'_" | "'#bound") || at == l)) {
                    origins.insert(Lifetime::Own(p));
                    origins.insert(Lifetime::Inner(p));
                }
            }
            // A generated closure with one matching captured reference
            // carries that reference in `self`. Its call reads the capture
            // through the closure record. If several fields could match,
            // their distinct origins cannot be recovered from the erased
            // record layout here.
            if f.name.starts_with("Closure#") && lifetime.as_deref().is_none_or(|l| matches!(l, "'_" | "'#bound")) {
                for (p, (_, ty)) in f.parameters.iter().enumerate() {
                    let a::Type::Borrow { inner, .. } = ty else { continue };
                    let a::Type::Named(record, _) = inner.as_ref() else { continue };
                    let Some(Shape { body: Body::Fields(fields), .. }) = shapes.types.get(record) else { continue };
                    if fields.iter().filter(|(_, field)| field.erased() == erased).count() == 1 {
                        origins.insert(Lifetime::Inner(p));
                    }
                }
            }
            sets.insert(key.clone(), origins);
            subject.insert(key);
        } else {
            tied_in(f, &receiver.render(), &mut subject);
        }
        let Some(ties) = shapes.ties.get(&p.trait_name) else {
            for t in &p.arguments { tied_in(f, &t.render(), &mut subject); }
            for q in f.projections.iter().filter(|q| same(q)) { tied_in(f, &q.ty.render(), &mut subject); }
            both(subject, edges);
            continue;
        };
        let at = |local: &str| -> BTreeSet<String> {
            if local == "Self" { return subject.clone(); }
            let mut names = BTreeSet::new();
            if let Some(k) = ties.parameters.iter().position(|s| s == local) {
                if let Some(arg) = p.arguments.get(k) { tied_in(f, &arg.render(), &mut names); }
            } else if let Some(output) = local.strip_prefix("Self.") {
                if let Some(q) = f.projections.iter().find(|q| same(q) && q.name == output) {
                    tied_in(f, &q.ty.render(), &mut names);
                } else { return subject.clone(); }
            }
            names
        };
        for (from, to) in &ties.made {
            let (from, to) = (at(from), at(to));
            for a in &from { for b in &to { if a != b { edges.push((a.clone(), b.clone())); } } }
        }
    }
}

/// Edges between a bounded type parameter and what its bounds name (`read_once`): `(from, to)`
/// where the bound's trait may make a value naming `to` from one naming `from` (`Ties`). A bound
/// of a trait not read gives edges both ways.
fn bound_ties(f: &a::Function, shapes: &Shapes) -> Vec<(String, String)> {
    let mut edges = Vec::new();
    if f.projections.is_empty() && !f.bounds.iter().flatten().any(|bound| bound.contains('<')) { return edges; }
    // A method's private result family can contain its actual type
    // arguments. Flow is toward this application only. In particular
    // two applications to independent argument types need not alias.
    for p in &f.projections {
        if !p.name.starts_with("#return#") || p.arguments.is_empty() { continue; }
        let a::Type::Named(slot, _) = &p.ty else { continue };
        if !f.generics.contains(slot) { continue; }
        let mut sources = BTreeSet::new();
        for arg in &p.arguments { tied_in(f, &arg.render(), &mut sources); }
        for source in sources { edges.push((source, format!("#{slot}"))); }
    }
    for (index, (g, bounds)) in f.generics.iter().zip(&f.bounds).enumerate() {
        for bound in bounds {
            let name = crate::compiler::methods::bound_name(bound);
            let projections: Vec<&a::Projection> = f.projections.iter().filter(|p| p.receiver == a::ProjectionRoot::Slot(index as u32) && p.trait_name == name).collect();
            if !bound.contains('<') && projections.is_empty() { continue; }
            // A function type that takes `&mut` (`F: fn(&mut T) -> R`): a call through it may
            // write what the function value holds into what that argument points at, so the
            // value's loans flow into every type parameter and lifetime named there (review of
            // stage 5, `j4`: a written call impl putting what it holds into its argument).
            if crate::compiler::methods::call_bound(name) || crate::compiler::methods::once_bound(name) {
                let arguments = arguments_of(bound);
                // So may one that takes `&` to a value with an invariant position (`GhostCell`,
                // `Arena`: `Var`), or to a value of a type parameter, which may be given one: `F:
                // once fn(&T, &Allocator)` may put what it holds into an arena given for `T`,
                // which the body may hand back as a `T` (review of 2026-12-11).
                for argument in arguments.iter().take(arguments.len().saturating_sub(1)) {
                    let Ok(a::Type::Borrow { mutable, inner, .. }) = crate::parser::parse_type(argument) else { continue };
                    if !mutable && !shapes.has_invariant(&inner, Var::Co, &f.generics, &|_| true, 0) { continue; }
                    let mut named = BTreeSet::new();
                    tied_in(f, &inner.render(), &mut named);
                    for b in named { if b != format!("#{g}") { edges.push((format!("#{g}"), b)); } }
                }
            }
            let Some(ties) = shapes.ties.get(name) else {
                let mut named = BTreeSet::from([format!("#{g}")]);
                tied_in(f, bound.split_once('<').map_or("", |(_, rest)| rest), &mut named);
                for projection in &projections { tied_in(f, &projection.ty.render(), &mut named); }
                both(named, &mut edges);
                continue;
            };
            let arguments = arguments_of(bound);
            let at = |local: &str| -> BTreeSet<String> {
                let mut named = BTreeSet::new();
                if local == "Self" { named.insert(format!("#{g}")); }
                else if let Some(k) = ties.parameters.iter().position(|p| p == local) { if let Some(given) = arguments.get(k) { tied_in(f, given, &mut named); } }
                else if let Some(output) = local.strip_prefix("Self.") {
                    let bound: Vec<&&a::Projection> = projections.iter().filter(|p| p.name == output).collect();
                    for projection in &bound { tied_in(f, &projection.ty.render(), &mut named); }
                    // Not bound to a type: `C.Out` is a position of `C`'s (second review of
                    // stage 3: `C.Out` of `C: Conv<T>` made from a `T` borrowed nothing).
                    if bound.is_empty() { named.insert(format!("#{g}")); }
                }
                named
            };
            for (from, to) in &ties.made {
                let (from, to) = (at(from), at(to));
                for a in &from { for b in &to { if a != b { edges.push((a.clone(), b.clone())); } } }
            }
        }
    }
    edges
}

/// `Reading::nest` of a written type: its variants and fields where it has them, each part
/// what its own type names. A part whose parts all carry the same is one leaf.
fn nest_of(t: &a::Type, shapes: &Shapes, walk: &mut Walk, resolve: &dyn Fn(&a::Type, &mut Walk, bool) -> Option<(Vec<Lifetime>, Vec<String>)>, depth: usize) -> Nest {
    let leaf = |walk: &mut Walk| Nest::Leaf(resolve(t, walk, false));
    if depth > 8 { return Nest::Leaf(resolve(t, walk, true)); }
    // Whether the parts are all leaves holding the same: one leaf may then stand for them.
    let collapses = |parts: &[&Nest]| -> bool {
        let leaves: Vec<Option<&Vec<Lifetime>>> = parts.iter().filter_map(|n| match n { Nest::Leaf(held) => Some(held.as_ref().map(|(set, _)| set)), _ => None }).collect();
        let holding: Vec<&Vec<Lifetime>> = leaves.iter().flatten().copied().collect();
        leaves.len() == parts.len() && holding.windows(2).all(|w| w[0] == w[1])
    };
    let shaped = match t {
        a::Type::Named(name, arguments) if name == "Result" => {
            let types: Vec<&a::Type> = arguments.iter().filter(|a| !matches!(a, a::Type::Lifetime(_))).collect();
            let [ok, err] = types.as_slice() else { return leaf(walk) };
            Nest::Variants(vec![("Ok".into(), Some(nest_of(ok, shapes, walk, resolve, depth + 1))), ("Err".into(), Some(nest_of(err, shapes, walk, resolve, depth + 1)))])
        }
        a::Type::Named(name, arguments) => {
            // A type the compiler wrote (a generator's record) captures every lifetime: one part.
            if shapes.types.get(name).is_none_or(|shape| shape.made && !shape.lifetimes.is_empty()) { return leaf(walk); }
            let mut keep = || ELIDED.to_string();
            match shapes.applied(name, arguments, &mut keep) {
                Some((Body::Fields(fields), _)) => Nest::Fields(fields.iter().map(|(n, t)| (n.clone(), nest_of(t, shapes, walk, resolve, depth + 1))).collect()),
                Some((Body::Variants(variants), _)) => Nest::Variants(variants.iter().map(|(n, t)| (n.clone(), t.as_ref().map(|t| nest_of(t, shapes, walk, resolve, depth + 1)))).collect()),
                Some((Body::Alias(body), _)) => return nest_of(&body, shapes, walk, resolve, depth + 1),
                None => return leaf(walk),
            }
        }
        a::Type::Record(fields) => Nest::Fields(fields.iter().map(|(n, t)| (n.clone(), nest_of(t, shapes, walk, resolve, depth + 1))).collect()),
        a::Type::Union(variants) => Nest::Variants(variants.iter().map(|(n, t)| (n.clone(), t.as_ref().map(|t| nest_of(t, shapes, walk, resolve, depth + 1)))).collect()),
        _ => return leaf(walk),
    };
    let parts: Vec<&Nest> = match &shaped {
        Nest::Fields(fields) => fields.iter().map(|(_, n)| n).collect(),
        Nest::Variants(variants) => variants.iter().filter_map(|(_, n)| n.as_ref()).collect(),
        Nest::Leaf(..) => Vec::new(),
    };
    // One leaf for the whole only where it allows no more than each part does (a part read
    // narrowly, below the depth, allows less than the whole's union).
    let common: Option<Vec<Lifetime>> = parts.iter().find_map(|n| match n { Nest::Leaf(Some((set, _))) => Some(set.clone()), _ => None });
    if !collapses(&parts) { return shaped; }
    match leaf(walk) {
        Nest::Leaf(Some((set, words))) if common.as_ref().is_some_and(|c| *c != set) => { let _ = words; shaped }
        whole => whole,
    }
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

/// The lifetimes an elided one in a call trait's `call` stands for (`Made::Call`): the one
/// lifetime among the arguments, `self` aside, as a function type elides (`fn(&T) -> &U` is
/// `for<'a> fn(&'a T) -> &'a U`); where they have none, the one lifetime of what `self` holds
/// (a closure's captures, the record's own lifetime); otherwise refused.
fn call_elided(f: &a::Function, named: &[Named]) -> Result<Vec<String>> {
    let receiver = f.parameters.first().is_some_and(|(name, _)| name == "self");
    let skip = usize::from(receiver);
    let mut among: Vec<String> = Vec::new();
    for out in &named[skip.min(named.len())..] { for (l, _) in &out.lifetimes { if !among.contains(l) { among.push(l.clone()); } } }
    if among.len() == 1 { return Ok(among); }
    let closure = f.name.starts_with("Closure#");
    if among.is_empty() && receiver {
        let mut held: Vec<String> = Vec::new();
        for (l, top) in &named[0].lifetimes { if !*top && !held.contains(l) { held.push(l.clone()); } }
        if held.len() == 1 { return Ok(held); }
        if held.is_empty() {
            return Err(refuse(&f.span, if closure { "missing lifetime specifier: this closure's result holds a reference, and it takes none and captures none for it to be borrowed from: return an owned value, or capture the reference it gives".to_string() }
                else { "missing lifetime specifier: this `call` gives a reference, and its arguments have none and `self` holds none for it to be borrowed from: return an owned value, or take the reference as an argument".to_string() }));
        }
    }
    Err(refuse(&f.span, if closure { "missing lifetime specifier: this closure's result holds a reference, and its parameters have several lifetimes: name the one it is borrowed from on that parameter and on the result".to_string() }
        else { "missing lifetime specifier: this `call` gives a reference, and does not say which of its arguments' lifetimes, or of what `self` holds, it is borrowed from: name it on that argument and on the result".to_string() }))
}

/// Whether a function type written as a bound (`WitchyFn1<&T, &U>`) gives a result that names a
/// lifetime of the call itself: an elided one, taken from the one elided lifetime among its
/// arguments. A named lifetime is read as the function's own, which may be wider.
pub(super) fn result_names_call_lifetime(bound: &str) -> bool {
    let Ok(a::Type::Named(_, arguments)) = crate::parser::parse_type(bound) else { return true };
    let Some((result, inputs)) = arguments.split_last() else { return false };
    let mut out = Named::default();
    let shapes = Shapes::default();
    let mut walk = Walk { shapes: &shapes, generics: &[], signature: None, counter: 0, result: true, v: Var::Co };
    walk.walk(result, false, &mut out, 0);
    if !out.lifetimes.iter().any(|(l, _)| l == ELIDED) { return false; }
    let (mut elided, mut named) = (0, 0);
    for t in inputs {
        let mut within = Named::default();
        walk.walk(t, false, &mut within, 0);
        for (l, _) in &within.lifetimes { if l == ELIDED { elided += 1 } else { named += 1 } }
    }
    elided == 1 && named == 0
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
pub(super) fn conforms(program: &a::Program, signatures: &BTreeMap<String, Signature>, shapes: &Shapes, layouts: &Types) -> Result<()> {
    if MEMO.with(|m| m.borrow().as_ref().is_some_and(|m| m.conforms)) { return Ok(()); }
    // An impl's associated type names every lifetime it holds: the impl's own (`impl<'a> Seq
    // for Holder<'a>: type Item = Peek<'a>`) or, for a generic one, its own (`type Item<'s> =
    // &'s U64`). An elided one would be no lifetime at all (Rust's E0106).
    // A generator's record is the compiler's: its items are read from its step (`Made::Step`).
    let made: BTreeSet<&str> = program.declarations.iter().filter_map(|d| match d {
        a::Declaration::Function(f) if matches!(f.made, Some(a::Made::Step { .. })) => f.name.split('.').next(),
        _ => None,
    }).collect();
    // The generic associated types (`type Item<'a>`): bounded as lent in their trait's methods.
    // Read only where an impl's associated type names a lifetime.
    let generic_outputs = std::cell::OnceCell::new();
    let generic_outputs = || generic_outputs.get_or_init(|| program.declarations.iter().filter_map(|d| match d {
        a::Declaration::Function(f) if f.generics.first().map(String::as_str) == Some("Self") => Some(f),
        _ => None,
    }).flat_map(|f| {
        let owner = f.name.split('.').next().unwrap_or_default().to_string();
        f.generics.iter().zip(&f.bounds).filter(|(g, b)| g.starts_with("Self.") && b.iter().any(|b| b == super::LENT)).map(move |(g, _)| (owner.clone(), g["Self.".len()..].to_string()))
    }).collect::<BTreeSet<(String, String)>>());
    for implements in program.implements.iter().filter(|i| !made.contains(i.target.as_str())) {
        // A lifetime an associated type names is one the implementing type or the trait's
        // arguments name: otherwise one value of the type could give items of any lifetime
        // (Rust's E0207; review of stage 3, `h3`). A generic associated type names its own.
        let mut constrained = None;
        for (name, ty, _, _) in implements.outputs.iter().filter(|(_, ty, _, _)| ty.names_lifetime()) {
            let constrained = constrained.get_or_insert_with(|| {
                let mut constrained = BTreeSet::new();
                lifetimes_named(&implements.self_type.render(), &mut constrained);
                for argument in &implements.arguments { lifetimes_named(&argument.render(), &mut constrained); }
                constrained
            });
            if generic_outputs().iter().any(|(t, o)| *t == implements.trait_name && o == name) { continue; }
            let mut named = BTreeSet::new();
            lifetimes_named(&ty.render(), &mut named);
            if let Some(free) = named.difference(constrained).next() {
                let target = implements.self_type.render();
                return Err(Diagnostic::new("W0401", implements.at..implements.at + 1, format!("the lifetime parameter `{free}` is not constrained by the impl trait, self type, or predicates: `type {name} = {}` names it, and `{}` and the trait's arguments do not, so one value of `{}` could give a `{name}` of any lifetime: name it in the type (`impl<{free}> {} for {}<{free}>`), or give `type {name}` the lifetime `'static`", ty.render(), shown(&target), shown(&target), shown(&implements.trait_name), shown(&target))));
            }
        }
        for (name, ty, _, _) in &implements.outputs {
            let mut walk = Walk { shapes, generics: &[], signature: None, counter: 0, result: true, v: Var::Co };
            let mut out = Named::default();
            walk.walk(ty, false, &mut out, 0);
            if out.lifetimes.iter().any(|(l, _)| l == ELIDED) {
                return Err(Diagnostic::new("W0401", implements.at..implements.at + 1, format!("missing lifetime specifier: `type {name} = {}` holds a reference, and an associated type names the lifetime it borrows for: the impl's own, `impl<'a> {} for Name<'a>` with `type {name} = ...<'a>`, or a lifetime of its own in the trait, `type {name}<'s>`", ty.render(), implements.trait_name.split('@').next().unwrap_or(&implements.trait_name))));
            }
        }
    }
    conforms_once(program, signatures, shapes, layouts)?;
    MEMO.with(|m| if let Some(m) = m.borrow_mut().as_mut() { m.conforms = true; });
    Ok(())
}
fn conforms_once(program: &a::Program, signatures: &BTreeMap<String, Signature>, shapes: &Shapes, layouts: &Types) -> Result<()> {
    for implements in &program.implements {
        // A closure's call methods are the compiler's, read from the closure as written.
        if (implements.target.contains('#') && !implements.target.starts_with("Dyn#")) || implements.trait_name.contains('#') { continue; }
        let call_trait = crate::compiler::methods::call_bound(&implements.trait_name) || crate::compiler::methods::once_bound(&implements.trait_name)
            || implements.trait_name.starts_with("WitchyFn") || implements.trait_name.starts_with("WitchyOnce");
        let prefix = format!("{}.", implements.trait_name);
        for (name, sig) in signatures.range::<str, _>((std::ops::Bound::Included(prefix.as_str()), std::ops::Bound::Unbounded)) {
            let Some(method) = name.strip_prefix(&prefix) else { break };
            if !sig.required || method.contains('.') { continue; }
            let lifted = crate::compiler::methods::lifted(&implements.target, method, implements.number);
            let Some(own) = signatures.get(&lifted) else { continue };
            // A written `impl fn(A) -> R for T` promises what the function type says, per call
            // (§4.5): its `call` is held to that signature, read with the impl's own lifetimes
            // and none of the method's (review of stage 4: `call<'a>` tying an argument to a
            // place, a `'static` argument).
            let header;
            let (wanted, trait_params): (&Reading, &[Ty]) = if call_trait {
                let Some(written) = program.declarations.iter().find_map(|d| match d { a::Declaration::Function(f) if f.name == lifted => Some(f), _ => None }) else { continue };
                let Some(as_header) = call_header(written, implements) else { continue };
                header = read(&as_header, &own.params, own.result, shapes, layouts)?;
                (&header, &own.params)
            } else { (&sig.reading, &sig.params) };
            let given = &own.reading;
            let shown_method = method.split('#').next().unwrap_or(method);
            let theirs = if call_trait { "the function type the impl is for" } else { "the trait's signature" };
            // A parameter the trait takes by value as a type parameter (`a: A`, given `&'a U64`
            // here): its `Inner` is all the argument carries, the reference too.
            let whole = |l: &Lifetime, w: &[Lifetime]| matches!(l, Lifetime::Own(p) if !matches!(trait_params.get(*p), Some(Ty::Borrow { .. })) && w.contains(&Lifetime::Inner(*p)));
            // An implementation asks no more of its arguments than the trait does: a generic
            // caller reads the trait's signature, and would give a `'static` the implementation
            // asks for a value that borrows (review of stage 2: `x: &'static U64` returned from a
            // trait method whose `x` is any `&U64`). Rust: "impl has stricter requirements than
            // trait".
            if let Some(extra) = given.statics.iter().filter(|l| !given.bounded.contains(l)).find(|l| !wanted.statics.contains(l) && !matches!(l, Lifetime::Part(p, _) if wanted.statics.contains(&Lifetime::Inner(*p)))) {
                let parameter = own.names.get(extra.parameter()).cloned().unwrap_or_default();
                return Err(Diagnostic::new("W0401", own.at..own.at + 1, format!("impl has stricter requirements than trait: this implementation of `{shown_method}` asks that `{parameter}` borrow nothing but `'static` data, which {theirs} does not ask, so a generic caller could give it a value that borrows: write the trait's lifetimes in this signature")));
            }
            if call_trait || !(wanted.positions.len() == 1 && wanted.positions[0] == everything(&sig.params)) {
                let at = |reading: &Reading, tag: usize| if reading.positions.len() == 1 { 0 } else { tag.min(reading.positions.len() - 1) };
                let count = wanted.positions.len().max(given.positions.len());
                for tag in 0..count {
                    let (w, g) = (&wanted.positions[at(wanted, tag)], &given.positions[at(given, tag)]);
                    // A variant whose type names no lifetime and no type parameter holds no reference
                    // in the trait, and so none in the implementation, whose type there is the same.
                    if w.is_empty() && wanted.positions.len() > 1 && given.positions.len() == 1 { continue; }
                    if let Some(extra) = g.iter().find(|l| !l.within(w) && !wanted.statics.contains(l) && !whole(l, w)) {
                        let parameter = own.names.get(extra.parameter()).cloned().unwrap_or_default();
                        let what = match extra { Lifetime::Own(_) => format!("`{parameter}` itself"), Lifetime::Inner(_) | Lifetime::Part(..) => format!("what `{parameter}` borrows") };
                        return Err(Diagnostic::new("W0401", own.at..own.at + 1, format!("lifetime may not live long enough: this implementation of `{shown_method}` gives a result that may borrow {what}, which {theirs} does not name, so a generic caller has it free again when the call returns: write the trait's lifetimes in this signature")));
                    }
                }
            }
            // Nor does it let one argument be written into what another points at where the
            // trait keeps them apart: a caller through the trait holds the arguments to the
            // trait's invariant positions only, and has the rest free when the call returns
            // (Rust's E0195, "lifetime parameters or bounds on method do not match the trait
            // declaration"; review of stage 4: `keep(self: &mut RS<'a>, x: &'a U64)` for a
            // trait's `keep(self: &mut Self, x: &U64)`).
            // A place is any parameter its type makes invariant (`Reading::invariant`, read by
            // variance): a `&mut`, and also a `&self` that reaches a value changed through `&`
            // (a `GhostCell`, a `Shared`) or a `self` given by value that holds a `&mut`
            // (review of the variance stage: an impl's `&self` narrowing an argument to its
            // cell's lifetime, which the trait leaves each call's).
            for (p, place) in given.places.iter().enumerate() {
                let written_mut = matches!(own.params.get(p), Some(Ty::Borrow { mutable: true, .. }));
                if !written_mut && (!given.invariant.iter().any(|(q, _)| *q == p) || given.generic_only.contains(&p)) { continue; }
                let w = wanted.places.get(p).map(Vec::as_slice).unwrap_or(&[]);
                if let Some(extra) = place.iter().find(|l| l.parameter() != p && !l.within(w) && !whole(l, w) && !wanted.statics.contains(l)) {
                    let (written, from) = (own.names.get(p).cloned().unwrap_or_default(), own.names.get(extra.parameter()).cloned().unwrap_or_default());
                    return Err(Diagnostic::new("W0401", own.at..own.at + 1, format!("lifetime parameters or bounds on method `{shown_method}` do not match the trait declaration: this implementation may write what `{from}` borrows into what `{written}` points at, which {theirs} keeps apart, so a generic caller has `{from}` free again when the call returns while `{written}` still holds it: write the trait's lifetimes in this signature")));
                }
            }
            if let (Some(ours), Some(declared)) = (&given.declared, &wanted.declared)
                && let Err((p, q)) = super::declared::general(ours, declared, &given.invariant, shapes) {
                let (written, from) = (own.names.get(p).cloned().unwrap_or_default(), own.names.get(q).cloned().unwrap_or_default());
                return Err(Diagnostic::new("W0401", own.at..own.at + 1, format!("lifetime parameters or bounds on method `{shown_method}` do not match the trait declaration: this implementation may write what `{from}` borrows into what `{written}` points at, at a lifetime where {theirs} does not let it be: write the trait's lifetimes in this signature")));
            }
        }
    }
    Ok(())
}
/// A written call trait's `call` (`impl fn(&Vec<U64>) -> &U64 for Id`) as the function type in
/// its header says it: the method with its arguments' and result's types replaced by the
/// header's, and only the impl's own lifetimes in scope, so that each elided one is the call's.
fn call_header(written: &a::Function, implements: &a::Implements) -> Option<a::Function> {
    let (result, arguments) = implements.arguments.split_last()?;
    if written.parameters.len() != arguments.len() + 1 { return None; }
    let mut header = written.clone();
    header.name = format!("{}#header", written.name);
    for ((_, t), given) in header.parameters.iter_mut().skip(1).zip(arguments) { *t = given.clone(); }
    header.result = result.clone();
    let kept: Vec<String> = header.lifetimes.names.iter().take(header.lifetimes.inherited).cloned().collect();
    header.lifetimes.outlives.retain(|(a, b)| kept.contains(a) && kept.contains(b));
    header.lifetimes.types.retain(|(_, l)| kept.contains(l) || l == "'static");
    header.lifetimes.names = kept;
    header.made = Some(a::Made::Call);
    Some(header)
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
    /// Of a reference, what a value read out of its referent carries, where that is known to be
    /// less than `loans`: the result of a call `-> &'r T` carries at `'r` the loans of every
    /// argument `'r` names (the `&mut GhostToken<G>` of `borrow_mut`), and its referent only
    /// those of the lifetimes `T` names. A reference made here (`&w.slot`) carries the loan of
    /// the slot too, and one into a parameter's referent that parameter's own: what is read
    /// out carries neither. None where not known; a holder given a loan later forgets it. Each
    /// loan here is in `loans`, but for the caller's own (`THROUGH` of a parameter).
    pub(super) through: Option<Vec<u32>>,
    /// Of a record with no name read out of a type with several lifetimes (the values of a
    /// variant): `positions` are those of that type, and this is which each field reads.
    pub(super) fields: Option<std::rc::Rc<Vec<(String, crate::compiler::semantic_types::PositionPart)>>>,
}
impl Held {
    /// The loans it holds at every position and variant.
    pub(super) fn everywhere(&self) -> Vec<u32> {
        self.loans.iter().copied().filter(|loan| self.positions.iter().flatten().chain(self.variants.iter().flatten()).all(|at| at.contains(loan))).collect()
    }
    pub(super) fn whole(loans: Vec<u32>) -> Held { Held { loans, ..Held::default() } }
    /// What a field or payload of this value carries, at each position where that is known.
    pub(super) fn part(&self, part: &crate::compiler::semantic_types::PositionPart) -> Held {
        let loans = self.at(&part.named);
        let Some(outer) = &self.positions else { return Held::whole(loans) };
        if !part.fields.is_empty() {
            let positions = outer.iter().enumerate().map(|(k, at)| if part.named.contains(&k) { at.clone() } else { Vec::new() }).collect();
            return Held { loans, positions: Some(positions), fields: Some(std::rc::Rc::new(part.fields.clone())), ..Held::default() };
        }
        Held { loans, positions: part.inner.as_ref().map(|map| map.iter().map(|outer| self.at(outer)).collect()), ..Held::default() }
    }
    /// The loans at the positions listed (each once, as many times as the whole has it).
    pub(super) fn at(&self, named: &[usize]) -> Vec<u32> {
        let Some(positions) = &self.positions else { return self.loans.clone() };
        let mut wanted: Vec<u32> = Vec::new();
        for k in named { for loan in positions.get(*k).into_iter().flatten() { if !wanted.contains(loan) { wanted.push(*loan); } } }
        self.loans.iter().copied().filter(|loan| wanted.contains(loan)).collect()
    }
}
