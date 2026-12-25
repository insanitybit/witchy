//! Syntax only: parsing a program does not certify ownership or authorize execution.
use std::ops::Range;

#[derive(Clone, Debug, PartialEq, Eq)]
#[derive(witchy_library_image::Image)]
pub enum Type {
    Unit,
    Named(String, Vec<Type>),
    /// `&T`, `&'a mut T`: the lifetime as written (`'a`, `'_`, `'static`), or none where elided.
    Borrow { mutable: bool, inner: Box<Type>, lifetime: Option<String> },
    Array { element: Box<Type>, length: u64 },
    Slice(Box<Type>),
    /// `.{label: Type, ...}`: a record identified by its labelled fields alone.
    Record(Vec<(String, Type)>),
    /// `.[Tag | Tag(Type)]`: a closed sum identified by its tags and what they hold.
    Union(Vec<(String, Option<Type>)>),
    /// `'a` as an argument of a named type (`Span<'a>`), before its type arguments. Valid there
    /// only; erased with every other lifetime before types are resolved.
    Lifetime(String),
}

impl Type {
    /// A reference with no lifetime written.
    pub fn borrow(mutable: bool, inner: Type) -> Type { Type::Borrow { mutable, inner: Box::new(inner), lifetime: None } }
    /// The type with every lifetime taken out: what everything after the lifetime check reads.
    pub fn erased(&self) -> Type {
        match self {
            Type::Named(name, arguments) => Type::Named(name.clone(), arguments.iter().filter(|a| !matches!(a, Type::Lifetime(_))).map(Type::erased).collect()),
            Type::Borrow { mutable, inner, .. } => Type::Borrow { mutable: *mutable, inner: Box::new(inner.erased()), lifetime: None },
            Type::Array { element, length } => Type::Array { element: Box::new(element.erased()), length: *length },
            Type::Slice(inner) => Type::Slice(Box::new(inner.erased())),
            Type::Record(fields) => Type::Record(fields.iter().map(|(n, t)| (n.clone(), t.erased())).collect()),
            Type::Union(variants) => Type::Union(variants.iter().map(|(n, t)| (n.clone(), t.as_ref().map(Type::erased))).collect()),
            Type::Unit | Type::Lifetime(_) => self.clone(),
        }
    }
    /// The rigid lifetime prefix is internal syntax. It survives
    /// qualification, substitution and projection to a family slot.
    pub fn quantified_family(&self) -> bool {
        let Type::Named(name, args) = self else { return false };
        let first = if name.starts_with("#as:") { 2 } else { 0 };
        matches!(args.get(first), Some(Type::Lifetime(l)) if l == "'#bound#0")
    }

    /// Every lifetime written in it, in order (`'a`, `'self.text`), repeats kept. One the
    /// compiler writes for what borrows several things names each (`'self.one+'self.other`).
    pub fn lifetimes_written(&self, out: &mut Vec<String>) {
        match self {
            Type::Named(_, arguments) => for a in arguments { a.lifetimes_written(out) },
            Type::Borrow { inner, lifetime, .. } => { if let Some(l) = lifetime { out.extend(l.split('+').map(str::to_string)); } inner.lifetimes_written(out) }
            Type::Array { element: inner, .. } | Type::Slice(inner) => inner.lifetimes_written(out),
            Type::Record(fields) => for (_, t) in fields { t.lifetimes_written(out) },
            Type::Union(variants) => for t in variants.iter().filter_map(|(_, t)| t.as_ref()) { t.lifetimes_written(out) },
            Type::Lifetime(l) => out.extend(l.split('+').map(str::to_string)),
            Type::Unit => {}
        }
    }
    /// The sibling fields whose heap contents this field type borrows (`'self.text` names
    /// `text`), each once, in order (OWNERSHIP-DESIGN §8).
    pub fn self_owners(&self) -> Vec<String> {
        let mut written = Vec::new();
        self.lifetimes_written(&mut written);
        let mut out: Vec<String> = Vec::new();
        for l in written { if let Some(field) = l.strip_prefix("'self.") && !out.iter().any(|o| o == field) { out.push(field.to_string()); } }
        out
    }
    /// Whether a lifetime is written anywhere in it.
    pub fn names_lifetime(&self) -> bool {
        match self {
            Type::Named(_, arguments) => arguments.iter().any(Type::names_lifetime),
            Type::Borrow { inner, lifetime, .. } => lifetime.is_some() || inner.names_lifetime(),
            Type::Array { element: inner, .. } | Type::Slice(inner) => inner.names_lifetime(),
            Type::Record(fields) => fields.iter().any(|(_, t)| t.names_lifetime()),
            Type::Union(variants) => variants.iter().any(|(_, t)| t.as_ref().is_some_and(Type::names_lifetime)),
            Type::Lifetime(_) => true,
            Type::Unit => false,
        }
    }
    /// The type as written. A bound with a trait argument (`Q: Equivalent<K>`) is kept as this text.
    pub fn render(&self) -> String {
        let list = |types: &[Type]| types.iter().map(Type::render).collect::<Vec<_>>().join(", ");
        match self {
            Type::Unit => "()".into(),
            Type::Named(name, arguments) if matches!(name.as_str(), "*const" | "*mut") && arguments.len() == 1 =>
                format!("{name} {}", arguments[0].render()),
            Type::Named(name, bounds) if name == "#OpaqueResult" =>
                format!("impl {}", bounds.iter().map(Type::render).collect::<Vec<_>>().join(" + ")),
            Type::Named(name, args) if name.starts_with("#as:") && args.len() >= 2 => {
                let mut path = format!("({} as {}).{}", args[0].render(), args[1].render(), &name[4..]);
                if args.len() > 2 {
                    path.push('<');
                    path.push_str(&list(&args[2..]));
                    path.push('>');
                }
                path
            }
            // An associated type a bound binds: `Seq<Item = U64>`.
            Type::Named(name, arguments) if name.starts_with('=') && arguments.len() == 1 => format!("{} = {}", &name[1..], arguments[0].render()),
            Type::Named(name, arguments) if arguments.is_empty() => name.clone(),
            Type::Named(name, arguments) => format!("{name}<{}>", list(arguments)),
            Type::Borrow { mutable, inner, lifetime } => format!("&{}{}{}", lifetime.as_ref().map_or(String::new(), |l| format!("{l} ")), if *mutable { "mut " } else { "" }, inner.render()),
            Type::Lifetime(name) => name.clone(),
            Type::Array { element, length } => format!("[{}; {length}]", element.render()),
            Type::Slice(inner) => format!("[{}]", inner.render()),
            // A tuple as it is written, so the text reads back as the type (a closure's result
            // is kept as text in its bound: `WitchyOnce0<(U64, Bool)>`).
            Type::Record(fields) if fields.len() > 1 && fields.iter().enumerate().all(|(index, (label, _))| *label == index.to_string()) =>
                format!("({})", fields.iter().map(|(_, t)| t.render()).collect::<Vec<_>>().join(", ")),
            Type::Record(fields) => format!(".{{{}}}", fields.iter().map(|(n, t)| format!("{n}: {}", t.render())).collect::<Vec<_>>().join(", ")),
            Type::Union(variants) => format!(".[{}]", variants.iter().map(|(n, t)| match t { Some(t) => format!("{n}({})", t.render()), None => n.clone() }).collect::<Vec<_>>().join(" | ")),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[derive(witchy_library_image::Image)]
pub struct Expr {
    pub kind: Expression,
    pub span: Range<usize>,
}

/// The method name of a [`Statement::Dispose`] that gives up what a closure took over.
pub const GIVE_UP: &str = "?give-up";

/// A repetition can depend on the enclosing scalar arguments. Keep
/// the normalized term until checking attaches its parameter slots.
#[derive(Clone, Debug, PartialEq, Eq, witchy_library_image::Image)]
pub enum Count { Fixed(u64), Open(Box<Type>) }

#[derive(Clone, Debug, PartialEq, Eq)]
#[derive(witchy_library_image::Image)]
pub enum Expression {
    Unit,
    Integer(u64),
    /// `1.5`: the 64 bits of an F64.
    Float(u64),
    Bool(bool),
    /// Caller position, resolved when checking a direct call to a source-site parameter.
    SourceSite(String),
    Name(String),
    /// Ghost-only bounded universal quantification; never a runtime iterator.
    Forall { variable: String, lower: Box<Expr>, upper: Box<Expr>, body: Box<Expr> },
    /// A specification-only match; a guarded clause has one arm and is vacuous elsewhere.
    SpecCase { value: Box<Expr>, arms: Vec<(String, Option<String>, Expr)>, guarded: bool },
    Array(Vec<Expr>),
    Repeat(Box<Expr>, Count),
    Unary(&'static str, Box<Expr>),
    Binary(&'static str, Box<Expr>, Box<Expr>),
    Call(Box<Expr>, Vec<Expr>),
    /// `name: value` as a call's argument: the parameter (or record field) it is given to. The
    /// checker verifies it and takes it away before anything else reads the call.
    Labelled(String, Box<Expr>),
    /// `if let Variant(x) = value: a else: b` on one line: the condition of that `Conditional`,
    /// the value and the one arm (with no body). Taken out with the `Conditional` before its
    /// statement and made a `match` (wasm/early_exit.rs); valid nowhere else.
    Matches(Box<Expr>, Box<MatchArm>),
    Field(Box<Expr>, String),
    Index(Box<Expr>, Box<Expr>),
    Try(Box<Expr>),
    /// `if condition: yes else: no` on one line: a value. Lowered to a `Choose` before the
    /// statement that holds it (wasm/early_exit.rs).
    Conditional(Box<Expr>, Box<Expr>, Box<Expr>),
    /// `.{label: value, ...}`.
    Record(Vec<(String, Expr)>),
    /// `.Tag` or `.Tag(value)`: a value of an anonymous sum, whose type comes from the context.
    Inject(String, Option<Box<Expr>>),
}

/// A proof justification attached to a binding. Parsing records it; only the
/// lowering decides whether a rule binds to emitted operations.
#[derive(Clone, Debug, PartialEq, Eq)]
#[derive(witchy_library_image::Image)]
pub enum Justification {
    /// A named checked rule that Lean must discharge against the emitted code.
    Rule(String),
}

/// A declared representation invariant naming record fields.
#[derive(Clone, Debug, PartialEq, Eq)]
#[derive(witchy_library_image::Image)]
pub struct Invariant {
    pub predicate: String,
    pub fields: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[derive(witchy_library_image::Image)]
pub enum ProofStep {
    Auto,
    Have(Expr),
    NamedHave { name: String, claim: Expr },
    Apply(Expr),
    ApplyUsing { application: Expr, facts: Option<Vec<String>>, binding: Option<String> },
    Exact { name: String, span: Range<usize> },
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[derive(witchy_library_image::Image)]
pub struct Lemma {
    pub name: String,
    pub parameters: Vec<(String, Type)>,
    pub requires: Vec<Expr>,
    pub ensures: Expr,
    pub proof: Vec<ProofStep>,
}

/// Where a path that must not be taken was written, and what wrote it: a refusal of its proof
/// points here. Only the parser makes `Written`; the others are the checker's own lowerings.
#[derive(Clone, Debug, PartialEq, Eq)]
#[derive(witchy_library_image::Image)]
pub struct Site { #[image_location] pub span: std::ops::Range<usize>, pub why: Why }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[derive(witchy_library_image::Image)]
pub enum Why {
    /// `unreachable`, as written.
    Written,
    /// The owner arm of `place = value` over a field (check.rs `vacant_assign`): the span is the place's.
    Overwrite,
    /// The owner arm of `memory.vacant(value)` (check.rs `vacant_discard`): the span is the value's.
    Discard,
    /// A step the checker wrote out for another statement (an element assignment's missing index).
    Lowered,
}
#[derive(Clone, Debug, PartialEq, Eq)]
#[derive(witchy_library_image::Image)]
pub enum Statement {
    Proof(Vec<ProofStep>),
    Assert(Expr),
    Bind {
        mutable: bool,
        name: String,
        ty: Option<Type>,
        value: Expr,
        proof: Option<Justification>,
    },
    /// `let Record(a, b) = value`: take a whole record apart, binding every field.
    Open { record: String, names: Vec<String>, value: Expr },
    /// `let .{label: name, ...} = value`: the same for an anonymous record, by label.
    /// `let .{a, b} = v`, `let (a, b) = v`, `let mut (a, b): (U64, U64) = v`: each label's value
    /// bound to its name, mutable for `let mut`, the value checked against the type when one is given.
    OpenFields { fields: Vec<(String, String)>, value: Expr, mutable: bool, ty: Option<Type> },
    /// Refutable binding; the failure arm must exit with explicit disposition.
    /// `let Ok(name): Type = value else Err(e): ...`; the written type says what `name` is.
    Guard { value: Expr, variant: String, binding: String, ty: Option<Type>, failure: MatchArm },
    Assign {
        target: Expr,
        operation: &'static str,
        value: Expr,
    },
    /// With where it is written (`0..0` for one the compiler wrote).
    Return(Option<Expr>, std::ops::Range<usize>),
    /// Leave the innermost loop.
    Break(std::ops::Range<usize>),
    /// Go on to the innermost loop's next step.
    Continue(std::ops::Range<usize>),
    /// Stop the run with a trap: a path the program holds cannot be taken.
    Unreachable(Site),
    /// `using name = value:` an owner discarded on every way out of the block (`src/compiler/using.rs`).
    Using { mutable: bool, name: String, ty: Option<Type>, value: Expr, body: Vec<Statement> },
    /// A scope: its names end with it. Only made by rewrites, never written.
    Block(Vec<Statement>),
    /// `call` (a `name.discard()`) if `name` is still held here, nothing if it has been moved
    /// away. Made by the `using` rewrite; the checker decides from what it knows of `name`.
    /// With the method [`GIVE_UP`], made for a closure's own `discard`: what the closure took over
    /// is disposed of as the end of a scope would dispose of it, and where that has no way, by
    /// the type's own `discard`.
    Dispose { name: String, call: Expr },
    While {
        condition: Expr,
        invariants: Vec<Expr>,
        body: Vec<Statement>,
    },
    /// `for name in start..end:` counts; `for name in container:` walks by reference.
    /// `index` names the position of each element in a `for index, item in container:`.
    For { index: Option<String>, binding: String, start: Expr, end: Option<Expr>, invariants: Vec<Expr>, body: Vec<Statement> },
    If {
        condition: Expr,
        yes: Vec<Statement>,
        no: Vec<Statement>,
    },
    Match {
        value: Expr,
        arms: Vec<MatchArm>,
    },
    /// `let name = match ...:` and `let name = if ...:`. `inner` is that `match` or `if`;
    /// every path through it ends in a `Yield` of the name or leaves.
    Choose { mutable: bool, name: String, ty: Option<Type>, inner: Box<Statement> },
    /// The value the enclosing `Choose` of `name` takes on this path.
    Yield { name: String, value: Expr },
    Expr(Expr),
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[derive(witchy_library_image::Image)]
pub struct MatchArm {
    pub variant: String,
    pub binding: Option<String>,
    pub body: Vec<Statement>,
    /// `Variant(Inner(x))`: the pattern the variant's own value must match in turn.
    pub nested: Option<Box<Pattern>>,
    /// `Variant(a, b)`: a name for each of the values the variant holds; empty otherwise.
    pub open: Vec<String>,
}

/// A pattern inside a match arm's parentheses.
#[derive(Clone, Debug, PartialEq, Eq)]
#[derive(witchy_library_image::Image)]
pub struct Pattern {
    pub variant: String,
    pub binding: Option<String>,
    pub nested: Option<Box<Pattern>>,
    pub open: Vec<String>,
}

/// Pure postconditions have their own pattern scopes and never emit runtime code.
#[derive(Clone, Debug, PartialEq, Eq)]
#[derive(witchy_library_image::Image)]
pub struct Postcondition {
    pub kind: PostconditionKind,
    pub span: Range<usize>,
}

impl Postcondition {
    pub(crate) fn truth(span: Range<usize>) -> Self {
        Self {
            kind: PostconditionKind::Predicate(Expr { kind: Expression::Bool(true), span: span.clone() }),
            span,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[derive(witchy_library_image::Image)]
pub enum PostconditionKind {
    Predicate(Expr),
    Match { value: Expr, arms: Vec<PostconditionArm> },
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[derive(witchy_library_image::Image)]
pub struct PostconditionArm {
    pub variant: String,
    pub binding: Option<String>,
    pub clauses: Vec<Postcondition>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[derive(witchy_library_image::Image)]
pub struct Function {
    /// Additional trait premises on constructed types and references.
    pub predicates: Vec<(Type, Vec<String>)>,
    /// A body checked for both ordinary calls and compile-time evaluation.
    pub const_fn: bool,
    /// Written by the compiler (by `derive`, or for text literals): it may run at compile time if
    /// all it calls may, which is looked at only when a constant reaches it.
    pub derived: bool,
    pub name: String,
    pub generics: Vec<String>,
    /// How many of them, the first, are its impl block's and not its own.
    pub inherited: usize,
    /// Per type parameter: declared `T: Any`, so the body may not copy or drop a `T`.
    pub any: Vec<bool>,
    /// Per type parameter: the traits it must implement.
    pub bounds: Vec<Vec<String>>,
    /// A trait's method: a signature for implementations to match, with no body.
    pub required: bool,
    /// Index of the source file the declaration was written in.
    pub module: u32,
    /// `pub fn`: callable from other modules. Trait methods are public with their trait.
    pub public: bool,
    /// `pub sealed fn`: callable from the other files of its own package only.
    pub sealed: bool,
    /// `pure fn`: checked to be given no capability, so calling it has no effect.
    pub pure: bool,
    /// `nopanic fn`: checked, once its proofs are accepted, to have no way to trap in what is
    /// emitted, through what it calls too (src/compiler/traps.rs). The keyword's place.
    pub nopanic: Option<std::ops::Range<usize>>,
    /// `tailrec fn`: checked and lowered to guarantee constant-stack recursion (src/compiler/tailrec.rs).
    /// The keyword's place.
    pub tailrec: Option<std::ops::Range<usize>>,
    /// Where its name is written: refusals of the function as a whole are placed there.
    pub span: std::ops::Range<usize>,
    /// `-> T suspends`: it may pause its task (docs/design-async.md). On a trait method, its
    /// implementations may.
    pub suspends: bool,
    pub excludes: u8,
    /// Hidden callback parameter name and its execution promises. Trait
    /// lifting may prepend parameters, so resolve indices after lifting.
    pub callback_effects: Vec<(String, u8)>,
    /// Per type parameter: `T: Read nosuspend`, so no method of `T` the body calls may pause.
    pub nosuspend: Vec<bool>,
    /// The source ranges of the body's `nosuspend:` blocks: no call inside may pause.
    pub quiet: Vec<(usize, usize)>,
    pub parameters: Vec<(String, Type)>,
    /// Per parameter: `by: U64 = 10`, the literal a call that leaves it out gives it.
    pub defaults: Vec<Option<Expr>>,
    pub result: Type,
    pub body: Vec<Statement>,
    pub requires: Vec<Expr>,
    /// `invariant <expr>` clauses on a `tailrec fn` header: checked as loop invariants when lowered.
    pub tail_invariants: Vec<Expr>,
    pub ensures: Vec<Postcondition>,
    /// `keeps lent`: the parameters whose loans the first parameter keeps.
    pub keeps: Vec<Keeps>,
    /// The associated types of its type parameters' bounds (methods.rs writes them).
    pub projections: Vec<Projection>,
    /// `<'a, 'b: 'a, T: 'a>`: its lifetime parameters and what is said of them.
    pub lifetimes: Lifetimes,
    /// Written by the compiler with no lifetimes of its own to say what its result borrows.
    pub made: Option<Made>,
}

/// A function's or impl's lifetime parameters (LIFETIMES-DESIGN.md §3): names with their
/// quote (`'a`), the impl's first in a method, and the bounds written on them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[derive(witchy_library_image::Image)]
pub struct Lifetimes {
    pub names: Vec<String>,
    /// How many of them, the first, are its impl block's.
    pub inherited: usize,
    /// `'a: 'b`: `'a` outlives `'b`, so a value carrying `'a` may be given where `'b` is.
    pub outlives: Vec<(String, String)>,
    /// `T: 'a` and `T: 'static`: a type parameter and the lifetime it outlives.
    pub types: Vec<(String, String)>,
}

impl Function {
    /// Walk the clauses with the binder of the result arm in scope.
    pub(crate) fn clauses(&mut self, visit: &mut dyn FnMut(&mut Expr, Option<&str>)) {
        fn posts(list: &mut [Postcondition], binder: Option<&str>, visit: &mut dyn FnMut(&mut Expr, Option<&str>)) {
            for clause in list {
                match &mut clause.kind {
                    PostconditionKind::Predicate(p) => visit(p, binder),
                    PostconditionKind::Match { value, arms } => {
                        visit(value, binder);
                        for arm in arms { posts(&mut arm.clauses, arm.binding.as_deref(), visit); }
                    }
                }
            }
        }
        for clause in &mut self.requires { visit(clause, None); }
        for clause in &mut self.tail_invariants { visit(clause, None); }
        posts(&mut self.ensures, None, visit);
    }

/// A function the compiler writes, with no parameters and no result.
pub(crate) fn generated(name: String, module: u32, span: &std::ops::Range<usize>, body: Vec<Statement>) -> Function {
    Function { predicates: Vec::new(), const_fn: false, derived: false, name, generics: Vec::new(), inherited: 0, any: Vec::new(), bounds: Vec::new(), required: false, module, public: true, sealed: false, pure: false, nopanic: None, tailrec: None, span: span.clone(), suspends: false, excludes: 0, callback_effects: Vec::new(), nosuspend: Vec::new(), quiet: Vec::new(),
        parameters: Vec::new(), defaults: Vec::new(), result: Type::Unit, body, requires: Vec::new(), tail_invariants: Vec::new(), ensures: Vec::new(), keeps: Vec::new(), projections: Vec::new(), lifetimes: Lifetimes::default(), made: None }
}

}

/// What a function the compiler writes reads its result as, where its types do not say.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[derive(witchy_library_image::Image)]
pub enum Made {
    /// A generator's step: its item borrows what the generator borrows (`Inner` of `self`),
    /// and, when `lent`, what the generator holds itself (`self` too).
    Step { lent: bool },
    /// A call trait's `call` or `call_once`, of a closure or a written `impl fn(A) -> R`: its
    /// result's elided lifetimes are the call's (the one lifetime among its arguments, `self`
    /// aside), or, where the arguments have none, what the function value holds; never the
    /// function value itself (LIFETIMES-DESIGN.md §4.5).
    Call,
}

/// A direct input or an entire receiver from a where clause. The
/// latter must be substituted as a unit before instance selection.
#[derive(Clone, Debug, PartialEq, Eq, witchy_library_image::Image)]
pub enum ProjectionRoot {
    Slot(u32),
    Applied(Box<Type>),
}

impl ProjectionRoot {
    pub fn prepend(&mut self, count: usize) {
        if let Self::Slot(index) = self { *index += count as u32; }
    }
}

/// `I.Item` for a type parameter `I: Seq`: the type `Seq`'s impl for `I` gives as `Item`. It is
/// a type parameter no source names (`I.Item`), or the type the bound binds it to
/// (`I: Seq<Item = U64>`).
#[derive(Clone, Debug, PartialEq, Eq)]
#[derive(witchy_library_image::Image)]
pub struct Projection {
    pub receiver: ProjectionRoot,
    pub trait_name: String,
    /// Trait inputs followed by the family's type and scalar arguments in binder order.
    pub arguments: Vec<Type>,
    pub name: String,
    pub ty: Type,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, witchy_library_image::Image)]
pub enum FamilyKind { Copy, Any, Length, Flag }

impl FamilyKind {
    pub fn scalar(self) -> Option<&'static str> {
        match self {
            Self::Length => Some("U64"),
            Self::Flag => Some("Bool"),
            Self::Copy | Self::Any => None,
        }
    }

    pub fn bounds(self) -> Vec<String> {
        match self.scalar() {
            Some(kind) => vec![format!("Witchy#Const{kind}")],
            None => Vec::new(),
        }
    }
}

/// Keep the equation and its own binders together until the implementing
/// trait is known. The internal marker cannot be written in source.
pub(crate) fn family_equation(body: Type, regions: &[String], params: Vec<(String, FamilyKind)>) -> Type {
    if params.is_empty() { return body; }
    let mut terms = vec![body];
    terms.extend(regions.iter().cloned().map(Type::Lifetime));
    terms.extend(params.into_iter().map(|(n, kind)| Type::Named(n, match kind {
        FamilyKind::Copy => vec![],
        FamilyKind::Any => vec![Type::Named("Any".into(), vec![])],
        FamilyKind::Length => vec![Type::Named("U64".into(), vec![])],
        FamilyKind::Flag => vec![Type::Named("Bool".into(), vec![])],
    })));
    Type::Named("#Family".into(), terms)
}

/// `type Item`, `type Item: Any` or `type Item<'a>` in a trait: a type each impl gives.
#[derive(Clone, Debug, PartialEq, Eq)]
#[derive(witchy_library_image::Image)]
pub struct AssociatedType {
    /// Rigid inputs, each with its own type or length kind.
    pub parameters: Vec<(String, FamilyKind)>,
    pub name: String,
    /// Used only when the selected implementation omits the equation.
    pub default: Option<Type>,
    /// Declared `: Any`, so an impl may give an owner.
    pub any: bool,
    /// Predicates every implementation must establish for this output.
    pub bounds: Vec<String>,
    /// `type Item<'a>`: its lifetime parameters, a generic associated type's
    /// (`Self.Item<'a>`).
    pub lifetimes: Vec<String>,
    pub span: Range<usize>,
}

/// `keeps a, b`: the parameters whose loans the first parameter, a `&mut`, keeps until the
/// value it points at is consumed (docs/wasm-borrowed-tasks.md).
#[derive(Clone, Debug, PartialEq, Eq)]
#[derive(witchy_library_image::Image)]
pub struct Keeps {
    pub from: Vec<String>,
    pub span: std::ops::Range<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[derive(witchy_library_image::Image)]
pub enum Declaration {
    Lemma(Lemma),
    Predicate { module: u32, public: bool, name: String, generics: Vec<String>, parameters: Vec<(String, Type)>, body: Expr },
    Function(Function),
    Impl {
        predicates: Vec<(Type, Vec<String>)>,
        generics: Vec<String>,
        /// `impl<'a> Span<'a>`: its lifetime parameters, with those an elided target's
        /// lifetimes became, and their bounds.
        lifetimes: Lifetimes,
        /// Per type parameter: declared `T: Any`.
        any: Vec<bool>,
        /// Per type parameter: the traits it must implement.
        bounds: Vec<Vec<String>>,
        /// Per type parameter: bound `nosuspend`, so no method of it that these methods call
        /// may pause (empty: none is).
        nosuspend: Vec<bool>,
        /// `impl Trait for Type`: the trait these methods implement.
        implements: Option<String>,
        /// `impl Equivalent<String> for Text`: the trait's type arguments.
        trait_arguments: Vec<Type>,
        target: Type,
        /// `type Item = U64`: the trait's associated types, as this impl gives them.
        outputs: Vec<(String, Type, Range<usize>)>,
        /// Explicit lifetime binders on equations without type or
        /// const arguments. A typed family keeps them in its equation.
        output_lifetimes: Vec<(String, Vec<String>)>,
        methods: Vec<(Function, Range<usize>)>,
        span: Range<usize>,
    },
    /// `trait Name:` followed by method signatures. `Self` is the implementing type.
    /// `defaults` names the methods written with a body: an impl that leaves one out has it.
    /// `supers` are the traits written after its name (`trait Ordered: Eq + Before:`), each as
    /// a bound's text: a type that implements this one implements those.
    Trait { dynamic: bool, constraints: Vec<(Type, Vec<String>)>, alias: bool, name: String, input_bounds: Vec<Vec<String>>, type_defaults: Vec<Type>, generics: Vec<String>, supers: Vec<String>, outputs: Vec<AssociatedType>, methods: Vec<(Function, Range<usize>)>, defaults: Vec<String>, span: Range<usize> },
    /// `type Name<T> = Type`: another spelling of a type, not a new one.
    Alias { name: String, lifetimes: Vec<String>, generics: Vec<String>, ty: Type },
    /// `type Name<T>:` followed by variants: a value is exactly one of them.
    Sum {
        name: String,
        /// `type Parsed<'i, 's>:`: its lifetime parameters, before its type parameters.
        lifetimes: Vec<String>,
        generics: Vec<String>,
        /// Each variant carries one value or nothing.
        variants: Vec<(String, Option<Type>)>,
        /// Where its name is written (0..0 for a type the compiler makes).
        span: Range<usize>,
        /// Index of the source file it was written in.
        module: u32,
    },
    Record {
        name: String,
        /// `type Span<'a>:`: its lifetime parameters, before its type parameters.
        lifetimes: Vec<String>,
        generics: Vec<String>,
        fields: Vec<(String, Type)>,
        invariants: Vec<Invariant>,
        /// `invariant <expression over the fields>`: what every value of a sealed type satisfies.
        conditions: Vec<Expr>,
        /// Only the defining file may construct the type, write its fields or take its owner.
        sealed: bool,
        module: u32,
        /// Where its name is written (0..0 for a type the compiler makes).
        span: Range<usize>,
    },
}

/// Methods a derive recipe wrote for a type: they belong to the recipe's file (its names are
/// the recipe's), and the words the derive put in carry the derive site's span.
#[derive(Debug, Clone, PartialEq, Eq)]
#[derive(witchy_library_image::Image)]
pub struct Derived {
    /// Where the recipe is (header to the end of its body: every token it wrote carries a span
    /// in it, the line it was written from) and its file.
    pub recipe: std::ops::Range<usize>,
    pub recipe_module: u32,
    /// The derive site (the span the derive's words carry), its file, and the type's name.
    pub site: std::ops::Range<usize>,
    pub module: u32,
    pub target: String,
    /// The `for:` type as the derive wrote it, its names as the program's types are named
    /// (`Name@file` where shared): the type a recipe's `For` stands for.
    pub for_type: Option<Type>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[derive(witchy_library_image::Image)]
pub(crate) enum PointerWidth {
    Bits32,
    #[default]
    Bits64,
}

/// What a `test fn` is declared with.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[derive(witchy_library_image::Image)]
pub struct TestCase {
    /// The module and name of the fixture function after `using`.
    pub provider: Option<(u32, String)>,
    /// `always test fn`: an earlier pass never stands for a run of it.
    pub always: bool,
}

/// A record, sum or alias with formation requirements. The written parameters
/// precede the slots for associated outputs. Only the former identify a type.
#[derive(Clone, Debug, PartialEq, Eq, witchy_library_image::Image)]
pub struct DataBounds {
    pub predicates: Vec<(Type, Vec<String>)>,
    pub type_defaults: Vec<Type>,
    pub name: String,
    pub arity: usize,
    pub parameters: Vec<String>,
    pub any: Vec<bool>,
    pub bounds: Vec<Vec<String>>,
    pub projections: Vec<Projection>,
    pub span: Range<usize>,
}

/// Input defaults outlive trait lifting and expansion at use sites.
/// Resolve them once with the type names in the declaring scope.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DefaultScope {
    pub names: Vec<String>,
    pub terms: Vec<Type>,
    pub span: Range<usize>,
}

/// A borrowed interface has a closed argument list. Keep that list
/// until defaults, transparent aliases and their bounds can be checked
/// together. The spelling identifies the type as written in the AST.
#[derive(Clone, Debug, PartialEq, Eq, witchy_library_image::Image)]
pub(crate) struct ViewUse {
    pub name: String,
    pub mutable: bool,
    pub spelling: String,
    pub arguments: Vec<Type>,
    pub span: Range<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Program {
    pub(crate) pointer_width: PointerWidth,
    pub(crate) text_literals: Vec<String>,
    /// Resolved function keys of marked declarations and their explicitly selected providers.
    pub test_cases: std::collections::BTreeMap<String, TestCase>,
    /// Checked reporter declaration whose first parameter must be handled by test members.
    pub test_reporter: Option<String>,
    pub test_members: std::collections::BTreeSet<u32>,
    pub test_edges: std::collections::BTreeSet<(u32, u32)>,
    pub test_adapter: Option<u32>,
    pub coverage_modules: std::collections::BTreeSet<u32>,
    pub declarations: Vec<Declaration>,
    /// Shared projection methods a predicate mentions, including unused definitions.
    pub proof_views: std::collections::BTreeMap<u32, Range<usize>>,
    /// Each derive's expansion (`Derived`).
    pub derived: Vec<Derived>,
    /// Which types implement which traits, once impl blocks have been lifted.
    pub implements: Vec<Implements>,
    /// Types and traits declared without `pub`, with the file of each.
    pub private: std::collections::BTreeMap<String, u32>,
    /// What each file imports: (importing file, the name it qualifies by, imported file). The
    /// name is empty for a file that cannot be qualified (its stem is not a plain name).
    pub imports: Vec<(u32, String, u32)>,
    /// The file that declares each type, trait and capability, `pub` or not.
    pub type_homes: std::collections::BTreeMap<String, (u32, usize)>,
    /// Where each bundled file starts.
    pub starts: Vec<usize>,
    /// Per file: a number the files of one package share, and whether it is the standard library.
    pub packages: Vec<(u32, bool)>,
    /// Declarations the compiler itself writes for every file (`Text`'s methods, the call traits).
    pub language: std::collections::BTreeSet<String>,
    /// Each name written where only a type or trait can be (annotations, parameters, results,
    /// bounds, `impl Trait for Type`, type arguments), with where: each must be in its file's reach.
    pub type_uses: Vec<(String, std::ops::Range<usize>)>,
    /// `capability X from U`: each such X, which must hold authority.
    pub capabilities: Vec<String>,
    /// `grantable capability` names: policy data the run grants to `main` (parser/grants.rs).
    pub grantable: Vec<String>,
    /// The records `gen fn`s became, with where each was declared: checked to hold no
    /// authority (parser/generator.rs).
    pub generators: Vec<(String, std::ops::Range<usize>)>,
    /// `gen fn`s as written, by their function's name (`Owner.method` for a method), that a `for`
    /// over a call of one may run in place of stepping a record (generator.rs `inlinable`); and
    /// under `name#adapter`, those that adapt another sequence (inline_generator.rs `adapter`).
    pub inline_generators: std::collections::BTreeMap<String, Vec<Function>>,
    /// The library types the key law trusted (wasm/key_law.rs), with the file declaring each:
    /// a build refuses one not declared in a standard file (wasm/files.rs).
    pub key_roots: Vec<(String, u32)>,
    /// `gen fn`s that keep a value other than a number between steps: lowered once their body
    /// has been checked, from what the checker found at each place a step can stop
    /// (parser/generator.rs `lower`, compiler/mod.rs `lower_generators`). Empty once lowered.
    pub deferred_generators: Vec<DeferredGenerator>,
    /// `impl !Move for Name`: records whose values are made in their final place and never
    /// moved (OWNERSHIP-DESIGN §8, case 3), with where each was said.
    pub immovable: Vec<(String, Range<usize>, usize)>,
    /// Type families which opt out of copying, transfer or concurrent reads.
    pub type_limits: Vec<(String, TypeLimit, Range<usize>)>,
    /// `type Links<T: ?Move>`: each record's type parameters that may be given a `!Move` type.
    pub unmoved: Vec<(String, usize)>,
    /// Trait declarations after lifting, including traits with only associated items.
    pub declared_traits: Vec<String>,
    pub data_bounds: Vec<DataBounds>,
    pub(crate) view_uses: Vec<ViewUse>,
    pub(crate) default_scopes: Vec<DefaultScope>,
    /// Alias equations in method signatures, keyed by the lifted method.
    /// Keep corresponding method regions until formation supplies the
    /// relevant associated types and the checker compares their origins.
    pub(crate) signature_equations: std::collections::BTreeMap<String, Vec<(Type, Type)>>,
}

/// A `gen fn` whose record is written after its body is checked: the function as the parser
/// read it (a method's with its impl's type parameters), where its `gen` is, the record's name,
/// what plain functions' calls showed as their result types there, and for a method, the type
/// parameters its own function keeps (the impl's are the impl's).
#[derive(Clone, Debug, PartialEq, Eq)]
#[derive(witchy_library_image::Image)]
pub struct DeferredGenerator {
    pub function: Function,
    pub at: Range<usize>,
    pub record: String,
    pub results: std::collections::BTreeMap<String, Option<Type>>,
    pub method: Option<(Vec<String>, Vec<bool>, Vec<Vec<String>>)>,
    /// The first number its stopping places are counted from (`GeneratorFacts`).
    pub first_mark: u32,
}

/// What checking a deferred generator's body found at each place a step may begin, by
/// number: each local of the body in scope there, and whether it is held there (a number is
/// a copy).
pub type GeneratorFacts = std::collections::BTreeMap<u32, Vec<(String, Kept)>>;
/// At each such place, by number: each local of the body that borrows what an owner the
/// generator holds (a local, or a parameter given whole) keeps on the heap (`text.deref()`),
/// and that owner; `None` where such a local also borrows from outside the generator
/// (OWNERSHIP-DESIGN §8, case 2). The lowering keeps the two together in a record whose field
/// names `'self.owner`.
pub type GeneratorDependents = std::collections::BTreeMap<u32, Vec<(String, Option<String>)>>;
/// What lowering a checked generator needs of its check and of the program.
#[derive(Default)]
pub(crate) struct GeneratorFound {
    /// The locals that hold a `&mut` into what the generator keeps itself.
    pub unique: std::collections::BTreeSet<String>,
    /// At each place, the locals that borrow there, and nothing of the generator's own.
    pub apart: std::collections::BTreeMap<u32, std::collections::BTreeSet<String>>,
    /// The places just after a `yield` of such a `&mut`.
    pub unique_items: std::collections::BTreeSet<u32>,
    pub(crate) facts: GeneratorFacts,
    pub(crate) dependents: GeneratorDependents,
    /// Each local that borrows an owner, or any local, where the generator keeps it itself
    /// (`&pair.left`) and not what it keeps on the heap, per place: the local and the one it
    /// borrows. An item handed out that does is listed at the place just after its `yield`.
    pub(crate) inline: std::collections::BTreeMap<u32, Vec<(String, String)>>,
    /// The places just after a `yield`.
    pub(crate) after: std::collections::BTreeSet<u32>,
    /// The type of each of its locals, as a source would write it, without lifetimes.
    pub(crate) types: std::collections::BTreeMap<String, Type>,
    /// How many lifetime parameters each declared type has, of those that have any.
    pub(crate) lifetimes: std::collections::BTreeMap<String, usize>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[derive(witchy_library_image::Image)]
pub enum Kept {
    /// A copied value (a reference, a view): in scope, so it has a value.
    Copied,
    /// An owner held on every path here.
    Held,
    /// An owner that holds a reference (`Counted<'a>`), held on every path here.
    Lending,
    /// An owner moved away on every path here.
    Gone,
    /// An owner moved away on some paths here and not on others.
    Maybe,
}

// A new AST field requires an explicit equality decision.
macro_rules! equal_fields_except {
    ($value:expr, $other:expr, $ty:ident, [$($omitted:ident),+], $($field:ident),+ $(,)?) => {{
        let $ty { $($omitted: _,)+ $($field),+ } = $value;
        true $(&& $field == &$other.$field)+
    }};
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[derive(witchy_library_image::Image)]
pub enum TypeLimit { Local, Exclusive, NoCopy }

impl Program {
    // These metadata affect the checked program outside the imported prefix.
    // The remaining fields are either checked afresh before restoration or
    // represented structurally by the body checker's resolved environment.
    pub(crate) fn same_checkpoint_metadata(&self, other: &Self) -> bool {
        let Program {
            declarations: _, implements: _, type_homes: _, type_uses: _,
            pointer_width, text_literals, test_cases, test_reporter, test_members, test_edges, test_adapter,
            coverage_modules, proof_views, derived, private, imports, starts, packages, language,
            capabilities, grantable, generators, inline_generators, key_roots, deferred_generators, type_limits, immovable, unmoved, declared_traits, data_bounds, view_uses, default_scopes, signature_equations,
        } = self;
        *pointer_width == other.pointer_width && *text_literals == other.text_literals
            && *test_cases == other.test_cases && *test_reporter == other.test_reporter
            && *test_members == other.test_members && *test_edges == other.test_edges
            && *test_adapter == other.test_adapter && *coverage_modules == other.coverage_modules
            && *proof_views == other.proof_views && *derived == other.derived
            && *private == other.private && *imports == other.imports && *starts == other.starts
            && *packages == other.packages && *language == other.language
            && *capabilities == other.capabilities && *grantable == other.grantable
            && *generators == other.generators && *inline_generators == other.inline_generators
            && *key_roots == other.key_roots && *deferred_generators == other.deferred_generators
            && *type_limits == other.type_limits
            && *immovable == other.immovable && *unmoved == other.unmoved && *declared_traits == other.declared_traits && *data_bounds == other.data_bounds
            && *view_uses == other.view_uses && *default_scopes == other.default_scopes
            && *signature_equations == other.signature_equations
    }

    // The checkpoint compares the literal table separately. A literal in the syntax
    // names a slot, so equal syntax alone cannot establish that its bytes still match.
    pub(crate) fn same_except_body_and_literals(&self, other: &Self, index: usize) -> bool {
        if !equal_fields_except!(self, other, Program, [declarations, text_literals], pointer_width, test_cases, test_reporter, test_members, test_edges, test_adapter, coverage_modules, proof_views, derived, implements, private, imports, type_homes, starts, packages, language, type_uses, capabilities, grantable, generators, inline_generators, key_roots, deferred_generators, type_limits, immovable, unmoved, declared_traits, data_bounds, view_uses, default_scopes, signature_equations)
            || self.declarations.len() != other.declarations.len()
        {
            return false;
        }
        // A longer edit can shift the spans of later declarations. Check the end
        // first so a shifted span rules out reuse before we compare the imports.
        self.declarations.iter().zip(&other.declarations).enumerate().rev().all(|(at, (left, right))| {
            if at != index {
                return left == right;
            }
            match (left, right) {
                (Declaration::Function(left), Declaration::Function(right)) =>
                    equal_fields_except!(left, right, Function, [body], const_fn, derived, name, generics, inherited, any, bounds, required, module, public, sealed, pure, nopanic, tailrec, span, suspends, excludes, callback_effects, nosuspend, quiet, parameters, defaults, result, requires, tail_invariants, ensures, keeps, predicates, projections, lifetimes, made),
                _ => false,
            }
        })
    }
}

/// The name an anonymous record's impls are filed under: its labels, in the order a type keeps
/// them (`{0,1}` for a pair). No source spells it, and every record of the shape has it.
pub fn shape_name<'a>(labels: impl Iterator<Item = &'a str>) -> String {
    format!("{{{}}}", labels.collect::<Vec<_>>().join(","))
}

/// `impl Trait for Type`, after its methods became functions.
#[derive(Clone, Debug, PartialEq, Eq)]
#[derive(witchy_library_image::Image)]
pub struct Implements {
    pub predicates: Vec<(Type, Vec<String>)>,
    /// The equation body is scoped under the impl binders followed by
    /// the family's own binders. It is never a single output of the impl.
    pub families: Vec<(String, Vec<(String, FamilyKind)>, Type, bool)>,
    /// The impl's header as a message shows it: `impl Clamp<U64> for Limit`.
    pub header: String,
    pub trait_name: String,
    /// The trait's type arguments, for a trait that has type parameters.
    pub arguments: Vec<Type>,
    /// The name its methods are filed under: the type's, or `#T` for an impl for every type
    /// `T` that meets its bounds.
    pub target: String,
    /// The implementing type as the impl writes it.
    pub self_type: Type,
    /// For a trait with type parameters: which of the type's impls of it this is. Its methods
    /// are the functions `Type.method#n` (methods.rs).
    pub number: Option<u32>,
    /// The impl's equation, whether the trait permits owners, and
    /// the local lifetime binders in the equation's scope.
    pub outputs: Vec<(String, Type, bool, Vec<String>)>,
    /// The associated types of its own type parameters' bounds.
    pub projections: Vec<Projection>,
    /// The traits each of the type's own parameters must implement for this to hold.
    pub bounds: Vec<Vec<String>>,
    /// The file the impl is written in, and where.
    pub module: u32,
    pub at: usize,
    /// Written by `derive` on the type's declaration, not by hand.
    pub derived: bool,
    /// Its own type parameters (`impl<T> Walk<T> for Vec<T>`), none for most: its trait arguments
    /// may name them, so they are not types the checker can read on their own. After them, the
    /// associated types its bounds leave unbound (`I.Item`), each a parameter no source names.
    pub parameters: Vec<String>,
    /// Per parameter: declared `Any`.
    pub any: Vec<bool>,
}

impl Expr {
    /// Every expression in this one, outermost first; `visit` returning true stops the descent
    /// below the one it was given.
    pub fn visit_mut(&mut self, visit: &mut dyn FnMut(&mut Expr) -> bool) {
        if visit(self) { return; }
        match &mut self.kind {
            Expression::Forall { lower, upper, body, .. } => { lower.visit_mut(visit); upper.visit_mut(visit); body.visit_mut(visit); }
            Expression::SpecCase { value, arms, .. } => { value.visit_mut(visit); for (_, _, e) in arms { e.visit_mut(visit); } }
            Expression::Array(items) => for item in items { item.visit_mut(visit); },
            Expression::Repeat(inner, _) | Expression::Unary(_, inner) | Expression::Field(inner, _) | Expression::Try(inner) | Expression::Labelled(_, inner) | Expression::Matches(inner, _) => inner.visit_mut(visit),
            Expression::Binary(_, a, b) | Expression::Index(a, b) => { a.visit_mut(visit); b.visit_mut(visit); }
            Expression::Call(callee, arguments) => { callee.visit_mut(visit); for a in arguments { a.visit_mut(visit); } }
            Expression::Conditional(c, a, b) => { c.visit_mut(visit); a.visit_mut(visit); b.visit_mut(visit); }
            Expression::Record(fields) => for (_, value) in fields { value.visit_mut(visit); },
            Expression::Inject(_, Some(inner)) => inner.visit_mut(visit),
            _ => {}
        }
    }
}

impl Expr {
    /// Whether `found` holds of this expression or one inside it, at any depth (as `visit_mut`
    /// reaches them).
    pub fn any(&self, found: &dyn Fn(&Expr) -> bool) -> bool {
        if found(self) { return true; }
        match &self.kind {
            Expression::Forall { lower, upper, body, .. } => lower.any(found) || upper.any(found) || body.any(found),
            Expression::SpecCase { value, arms, .. } => value.any(found) || arms.iter().any(|(_, _, e)| e.any(found)),
            Expression::Array(items) => items.iter().any(|item| item.any(found)),
            Expression::Repeat(inner, _) | Expression::Unary(_, inner) | Expression::Field(inner, _) | Expression::Try(inner) | Expression::Labelled(_, inner) | Expression::Matches(inner, _) => inner.any(found),
            Expression::Binary(_, a, b) | Expression::Index(a, b) => a.any(found) || b.any(found),
            Expression::Call(callee, arguments) => callee.any(found) || arguments.iter().any(|a| a.any(found)),
            Expression::Conditional(c, a, b) => c.any(found) || a.any(found) || b.any(found),
            Expression::Record(fields) => fields.iter().any(|(_, value)| value.any(found)),
            Expression::Inject(_, Some(inner)) => inner.any(found),
            _ => false,
        }
    }
}

impl Statement {
    /// `Expr::any` over every expression of this statement, at any depth (as `visit_exprs_mut`
    /// reaches them).
    pub fn any_expr(&self, found: &dyn Fn(&Expr) -> bool) -> bool {
        let all = |statements: &Vec<Statement>| statements.iter().any(|s| s.any_expr(found));
        match self {
            Statement::Expr(e) | Statement::Assert(e) | Statement::Return(Some(e), _) | Statement::Yield { value: e, .. } => e.any(found),
            Statement::Bind { value, .. } | Statement::Open { value, .. } | Statement::OpenFields { value, .. } => value.any(found),
            Statement::Assign { target, value, .. } => target.any(found) || value.any(found),
            Statement::Guard { value, failure, .. } => value.any(found) || all(&failure.body),
            Statement::If { condition, yes, no } => condition.any(found) || all(yes) || all(no),
            Statement::While { condition, body, .. } => condition.any(found) || all(body),
            Statement::For { start, end, body, .. } => start.any(found) || end.as_ref().is_some_and(|end| end.any(found)) || all(body),
            Statement::Match { value, arms } => value.any(found) || arms.iter().any(|arm| all(&arm.body)),
            Statement::Using { value, body, .. } => value.any(found) || all(body),
            Statement::Block(body) => all(body),
            Statement::Choose { inner, .. } => inner.any_expr(found),
            _ => false,
        }
    }
    /// `Expr::visit_mut` over every expression of this statement, at any depth.
    pub fn visit_exprs_mut(&mut self, visit: &mut dyn FnMut(&mut Expr) -> bool) {
        let all = |statements: &mut Vec<Statement>, visit: &mut dyn FnMut(&mut Expr) -> bool| for s in statements { s.visit_exprs_mut(visit); };
        match self {
            Statement::Expr(e) | Statement::Assert(e) | Statement::Return(Some(e), _) | Statement::Yield { value: e, .. } => e.visit_mut(visit),
            Statement::Bind { value, .. } | Statement::Open { value, .. } | Statement::OpenFields { value, .. } => value.visit_mut(visit),
            Statement::Assign { target, value, .. } => { target.visit_mut(visit); value.visit_mut(visit); }
            Statement::Guard { value, failure, .. } => { value.visit_mut(visit); all(&mut failure.body, visit); }
            Statement::If { condition, yes, no } => { condition.visit_mut(visit); all(yes, visit); all(no, visit); }
            Statement::While { condition, body, .. } => { condition.visit_mut(visit); all(body, visit); }
            Statement::For { start, end, body, .. } => { start.visit_mut(visit); if let Some(end) = end { end.visit_mut(visit); } all(body, visit); }
            Statement::Match { value, arms } => { value.visit_mut(visit); for arm in arms { all(&mut arm.body, visit); } }
            Statement::Using { value, body, .. } => { value.visit_mut(visit); all(body, visit); }
            Statement::Block(body) => all(body, visit),
            Statement::Choose { inner, .. } => inner.visit_exprs_mut(visit),
            _ => {}
        }
    }
}

/// Visit executable expressions in lexical order, carrying the local names introduced
/// by the containing blocks. Used before lowering when resolving labelled calls.
pub(crate) fn visit_scoped(body: &mut [Statement], names: &mut Vec<String>,
    visit: &mut impl FnMut(&mut Expr, &[String]) -> bool) {
    fn arm(arm: &mut MatchArm, names: &mut Vec<String>, visit: &mut impl FnMut(&mut Expr, &[String]) -> bool) {
        let start=names.len();
        names.extend(arm.binding.iter().chain(&arm.open).cloned());
        let mut nested=arm.nested.as_deref();
        while let Some(pattern)=nested {
            names.extend(pattern.binding.iter().chain(&pattern.open).cloned());
            nested=pattern.nested.as_deref();
        }
        visit_scoped(&mut arm.body,names,visit);
        names.truncate(start);
    }
    let outer=names.len();
    for statement in body {
        let mut value=|e: &mut Expr|e.visit_mut(&mut |e| visit(e,names));
        match statement {
            Statement::Bind { name,value:e,.. } => { value(e); names.push(name.clone()); }
            Statement::Open { names:bound,value:e,.. } => { value(e); names.extend(bound.iter().cloned()); }
            Statement::OpenFields { fields,value:e,.. } => { value(e); names.extend(fields.iter().map(|(_,n)|n.clone())); }
            Statement::Guard { value:e,binding,failure,.. } => { value(e); arm(failure,names,visit); names.push(binding.clone()); }
            Statement::Using { value:e,name,body,.. } => { value(e); names.push(name.clone()); visit_scoped(body,names,visit); names.pop(); }
            Statement::For { index,binding,start,end,body,.. } => {
                value(start);
                if let Some(end)=end { value(end); }
                let n=names.len();
                names.extend(index.iter().cloned());
                names.push(binding.clone());
                visit_scoped(body,names,visit);
                names.truncate(n);
            }
            Statement::While { condition,body,.. } => { value(condition); visit_scoped(body,names,visit); }
            Statement::If { condition,yes,no } => { value(condition); visit_scoped(yes,names,visit); visit_scoped(no,names,visit); }
            Statement::Match { value:e,arms } => { value(e); for a in arms {arm(a,names,visit);} }
            Statement::Block(inner) => visit_scoped(inner,names,visit),
            Statement::Choose { name,inner,.. } => {visit_scoped(std::slice::from_mut(inner),names,visit);names.push(name.clone());}
            stmt => stmt.visit_exprs_mut(&mut |e|visit(e,names)),
        }
    }
    names.truncate(outer);
}

/// The order `count` fields are disposed of in, where each `(field, sibling)` borrows the sibling's
/// heap contents: the last first, but a field before every one it borrows, since its disposal
/// may read them. Fields that borrow each other in a circle are left out.
pub fn disposal_order(count: usize, borrows: &[(u32, u32)]) -> Vec<usize> {
    let mut out: Vec<usize> = Vec::with_capacity(count);
    // Those that borrow something first, where they may be, as before there were chains.
    loop {
        let ready = |k: &usize| !out.contains(k) && borrows.iter().all(|(d, o)| *o as usize != *k || out.contains(&(*d as usize)));
        let borrower = |k: &usize| borrows.iter().any(|(d, _)| *d as usize == *k);
        let Some(next) = (0..count).rev().filter(borrower).find(ready).or_else(|| (0..count).rev().find(ready)) else { return out };
        out.push(next);
    }
}

/// A fixed input may include a concrete scalar. Resolving an associated
/// projection requires evidence beyond the name of its declaration.
pub(crate) fn fixed_view_head(name: &str) -> bool {
    name != "Self"
        && (!name.contains(['.', '#'])
            || name.starts_with("Witchy#U64#")
            || name.starts_with("Witchy#Bool#"))
}

/// Encode fixed view arguments in the private sum name. Constructor,
/// arity and lengths delimit each component. Preserve private module
/// identity without making its suffix part of the sum's own module.
/// Structural labels and output equations are independent of order.
pub(crate) fn view_suffix(args: &[Type], scope: &[String]) -> Result<String, &'static str> {
    const OPEN: &str =
        "a dynamic view needs fixed types without open parameters or lifetime arguments";
    fn labels(
        out: &mut String,
        kind: char,
        mut entries: Vec<(&str, Option<&Type>)>,
        scope: &[String],
    ) -> Result<(), &'static str> {
        use std::fmt::Write;
        entries.sort_unstable_by_key(|(name, _)| *name);
        let _ = write!(out, "{kind}{}_", entries.len());
        let mut previous = None;
        for (name, item) in entries {
            if name.contains('#') {
                return Err(OPEN);
            }
            if previous == Some(name) {
                return Err("a dynamic view cannot repeat a field or tag");
            }
            previous = Some(name);
            let _ = write!(out, "{}_{name}", name.len());
            if let Some(t) = item {
                key(out, t, scope)?;
            } else {
                out.push('v');
            }
        }
        Ok(())
    }
    fn key(out: &mut String, ty: &Type, scope: &[String]) -> Result<(), &'static str> {
        use std::fmt::Write;
        match ty {
            Type::Unit => out.push('u'),
            Type::Named(name, parts)
                if !scope.contains(name) && fixed_view_head(name) =>
            {
                let _ = write!(out, "t{}_{}_", parts.len(), name.len());
                for c in name.chars() {
                    match c {
                        '@' => out.push(':'),
                        '#' => out.push('!'),
                        ':' | '!' => return Err(OPEN),
                        _ => out.push(c),
                    }
                }
                for t in parts {
                    key(out, t, scope)?;
                }
            }
            Type::Array { element, length } => {
                let _ = write!(out, "a{length}_");
                key(out, element, scope)?;
            }
            Type::Record(fields) => labels(
                out,
                'r',
                fields.iter().map(|(n, t)| (n.as_str(), Some(t))).collect(),
                scope,
            )?,
            Type::Union(tags) => labels(
                out,
                's',
                tags.iter().map(|(n, t)| (n.as_str(), t.as_ref())).collect(),
                scope,
            )?,
            _ => return Err(OPEN),
        }
        Ok(())
    }
    let mut suffix = String::new();
    let mut outputs = std::collections::BTreeMap::new();
    for arg in args {
        if let Type::Named(label, parts) = arg
            && let Some(name) = label.strip_prefix('=')
        {
            let [term] = parts.as_slice() else {
                return Err(OPEN);
            };
            if outputs.insert(name, term).is_some() {
                return Err("a dynamic view cannot bind an output twice");
            }
        } else {
            if !outputs.is_empty() {
                return Err("write the dynamic interface inputs before its output bindings");
            }
            suffix.push_str("#in#");
            key(&mut suffix, arg, scope)?;
        }
    }
    for (label, term) in outputs {
        suffix.push_str("#out#");
        suffix.push_str(label);
        suffix.push('#');
        key(&mut suffix, term, scope)?;
    }
    Ok(suffix)
}
