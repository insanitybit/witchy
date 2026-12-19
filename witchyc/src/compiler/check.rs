mod calls;
mod bodies;
use bodies::checked_program;
pub(super) use bodies::BodyCache;
mod declarations;
mod diagnostics;
use declarations::declarations;
mod resolution;
mod locals;
mod destructuring;
mod arguments;
mod loans;
mod traits;
mod loan_flow;
mod lifetimes;
mod declared;
pub(super) mod core_emit;
use lifetimes::{Held, Lifetime, Nest, Reading};
mod inference;
mod contracts;
mod invariants;
mod operators;
mod rewrites;
mod methods;
mod expressions;
mod places;
mod patterns;
mod statements;
mod standing;
pub(super) mod generators;

use super::logical_body::*;
use super::{logical_place::{Place, Projection}, flow::Flow};
use super::semantic_types::{Kind, Types};
use super::scalar::Scalar;
use crate::{ast as a, diagnostic::Diagnostic};
use std::collections::{BTreeMap, BTreeSet};
/// Marks a carried or held loan as unique (`&mut`); the rest of the number is the lent root.
const UNIQUE: u32 = 1 << 31;
/// The path step of a loan on a view's own storage (`&v`), as opposed to what it carries.
const VIEW_ITSELF: u32 = u32::MAX;
/// A field path naming what a reference parameter's references point at, outside this frame:
/// a reference read through the parameter depends on it, while the parameter's own fields stay
/// free to use.
const THROUGH: u32 = u32::MAX - 1;
/// Loan ids from here up stand for a field path of a local (`p.left`): two loans conflict only
/// when they are of one local and one path begins the other (`Checker::paths`).
const FIELD_LOAN: u32 = 1 << 30;
/// The path step of what a parameter given by value carries at one lifetime position of its
/// type (`PART + k`): `Lifetime::Part`.
const PART: u32 = u32::MAX - 64;

type Result<T> = std::result::Result<T, Diagnostic>;
fn error(message: impl Into<std::borrow::Cow<'static, str>>) -> Diagnostic {
    Diagnostic::new("W0401", 0..0, message)
}
/// Where a statement is written: its first expression, when it has one of its own.
fn leading(stmt: &a::Statement) -> Option<std::ops::Range<usize>> {
    use a::Statement as S;
    let expr = match stmt {
        S::Assert(e) | S::Expr(e) | S::Return(Some(e), _) => e,
        S::Bind { value, .. } | S::Open { value, .. } | S::OpenFields { value, .. } | S::Guard { value, .. }
        | S::Using { value, .. } | S::Match { value, .. } | S::Yield { value, .. } => value,
        S::Assign { target, .. } => target,
        S::While { condition, .. } | S::If { condition, .. } => condition,
        S::For { start, .. } => start,
        S::Dispose { call, .. } => call,
        S::Choose { inner, .. } => return leading(inner),
        _ => return None,
    };
    (expr.span != (0..0)).then(|| expr.span.clone())
}
#[derive(Clone, PartialEq)]
#[derive(witchy_library_image::Image)]
pub(super) struct Signature {
    definition: FunctionId,
    pub(super) generics: Vec<String>,
    /// How many of them, the first, are its impl block's.
    inherited: usize,
    any: Vec<bool>,
    /// Per type parameter: the traits it must implement.
    bounds: Vec<Vec<String>>,
    contracted: bool,
    /// It has a `requires`: a caller must show it, so it cannot be a task's entry.
    requires: bool,
    pub(super) params: Vec<Ty>,
    pub(super) result: Ty,
    opaque_bounds: Vec<String>,
    /// The file it was written in, and whether other files may call it.
    pub(super) module: u32,
    pub(super) public: bool,
    /// `pub sealed fn`: only the files of its own package call it.
    pub(super) sealed: bool,
    /// The file it is declared in for reach: its own, or for a method a derive wrote, the
    /// deriving file (the recipe's file wrote its code; the type's file asked for it). And where.
    pub(super) home: u32,
    pub(super) at: usize,
    /// The parameters' names, in order: what labels in a call name.
    pub(super) names: Vec<String>,
    /// Per parameter, the literal a call that leaves it out gives it.
    defaults: Vec<Option<a::Expr>>,
    /// A view receiver's fields, in order, with whether each is lent mutably
    /// (`self: Self { &mut count }`, docs/wasm-references.md).
    view: Vec<(String, bool)>,
    /// Its lifetimes, as its signature says them (lifetimes.rs): per position of the result, the
    /// parameters' lifetimes a value there may carry.
    reading: std::rc::Rc<Reading>,
    /// `keeps lent`: the parameters whose loans the first parameter, a `&mut`, keeps until
    /// the value it points at is consumed (docs/wasm-borrowed-tasks.md).
    keeps: Vec<usize>,
    /// `pure fn`: given no capability; a pure trait method is read by contracts as a value.
    pure: bool,
    /// What its source says, read structurally, for `for i in a..v.len(): ... v[i]`
    /// (`counted_container`).
    pub(super) shape: Shape,
    /// The associated types of its type parameters' bounds.
    pub(super) projections: Vec<Associated>,
    /// A trait's method as the trait declares it: a signature, whose `Self` is whatever
    /// implements the trait.
    required: bool,
}
/// Whether a type parameter with these bounds is bounded `'static`: it is given no reference
/// and no value that holds one, so generic code may keep a value of it past the call. Any other
/// type parameter may be given one (LIFETIMES-DESIGN.md §3.2).
fn static_bound(bounds: &[String]) -> bool { bounds.iter().any(|bound| bound == "'static") }
impl Checker<'_> {
    /// The name of a type parameter of the function being checked that `t` holds and that is
    /// not bounded `'static`: a value of it may be a reference.
    pub(super) fn unbounded_parameter(&self, t: Ty) -> Option<String> {
        self.layouts.parameters_of(t).into_iter().find_map(|p| match p {
            Ty::Param { owner, index } if owner == self.definition && self.layouts.may_borrow(p) => Some(self.generics.get(index as usize).cloned().unwrap_or_default()),
            _ => None,
        })
    }
}
/// The kind the compiler gives a generic associated type (`I.Item` of `LendingIterator`): a
/// value of it may borrow what it came from, so generic code holds it as a view.
pub(super) const LENT: &str = "#lent";
/// Facts of a function as written, by structure: its body is one `return` of a field path of
/// its parameter (`projection`), or of an element of a slice a method of its first parameter
/// returns, at its second (`slice_index`: that method's name); an `ensures` says its result is
/// a slice as long as a path of its parameter (`result_length`). A path is field names and
/// `m()`, a method called with no argument: `["length"]`, `["items", "len()"]`, `["len()"]`. None of these trusts the function: the body is
/// what runs, and an `ensures` is proved where the function is.
#[derive(Clone, Debug, Default, PartialEq)]
#[derive(witchy_library_image::Image)]
pub(super) struct Shape {
    pub(super) projection: Option<Vec<String>>,
    pub(super) slice_index: Option<String>,
    pub(super) result_length: Option<Vec<String>>,
    /// Its body is one `return` of names, fields, `*`, `&`, literals and `memory.` operations
    /// on them: no loop, no call of a function, no arithmetic, no index.
    pub(super) straight: bool,
    /// Its body is one `return` of a method called with no argument on a field path of its
    /// parameter (`return (*bag).items.as_slice()`): the fields and the method.
    pub(super) forwards: Option<(Vec<String>, String)>,
}
impl Shape {
    pub(super) fn of(f: &a::Function) -> Self {
        let parameter = |k: usize| f.parameters.get(k).map(|(n, _)| n.clone());
        // `p.f.g` or `(*p).f.g`, as the field names; a method called with no argument on the way
        // (`p.items.len()`) is a step `len()`, read as what it returns.
        let path = |e: &a::Expr, of: &str| -> Option<Vec<String>> {
            let mut steps = Vec::new();
            let mut at = e;
            loop {
                match &at.kind {
                    a::Expression::Field(inner, name) => { steps.push(name.clone()); at = inner; }
                    a::Expression::Call(callee, arguments) if arguments.is_empty() && let a::Expression::Field(inner, method) = &callee.kind => { steps.push(format!("{method}()")); at = inner; }
                    _ => break,
                }
            }
            let root = match &at.kind { a::Expression::Unary("*", inner) => inner, _ => at };
            if !matches!(&root.kind, a::Expression::Name(n) if n == of) || steps.is_empty() { return None; }
            steps.reverse();
            Some(steps)
        };
        // A `proof:` block runs nothing: a body is its other statements.
        let runs: Vec<&a::Statement> = f.body.iter().filter(|statement| !matches!(statement, a::Statement::Proof(_))).collect();
        let returned = match runs.as_slice() { [a::Statement::Return(Some(e), _)] => Some(e), _ => None };
        let first = parameter(0);
        let projection = match (returned, &first) { (Some(e), Some(p)) if f.parameters.len() == 1 => path(e, p), _ => None };
        let slice_index = match (returned, &first, parameter(1)) {
            (Some(e), Some(p), Some(q)) if f.parameters.len() == 2 => match &e.kind {
                a::Expression::Index(sliced, at) if matches!(&at.kind, a::Expression::Name(n) if *n == q) => match &sliced.kind {
                    a::Expression::Call(callee, arguments) if arguments.is_empty() => match &callee.kind {
                        a::Expression::Field(receiver, method) if matches!(&receiver.kind, a::Expression::Name(n) if n == p)
                            || matches!(&receiver.kind, a::Expression::Unary("*", inner) if matches!(&inner.kind, a::Expression::Name(n) if n == p)) => Some(method.clone()),
                        _ => None,
                    },
                    _ => None,
                },
                _ => None,
            },
            _ => None,
        };
        let length = |e: &a::Expr| matches!(&e.kind, a::Expression::Call(callee, arguments) if arguments.is_empty()
            && matches!(&callee.kind, a::Expression::Field(receiver, method) if method == "len" && matches!(&receiver.kind, a::Expression::Name(n) if n == "result")));
        let measured = |e: &a::Expr, p: &str| path(e, p);
        let result_length = match &first {
            Some(p) if f.parameters.len() == 1 && f.requires.is_empty() => f.ensures.iter().find_map(|clause| match &clause.kind {
                a::PostconditionKind::Predicate(e) => match &e.kind {
                    a::Expression::Binary("==", left, right) if length(left) => measured(right, p),
                    a::Expression::Binary("==", left, right) if length(right) => measured(left, p),
                    _ => None,
                },
                _ => None,
            }),
            _ => None,
        };
        fn plain(e: &a::Expr) -> bool {
            match &e.kind {
                a::Expression::Name(_) | a::Expression::Integer(_) | a::Expression::Bool(_) | a::Expression::Unit => true,
                a::Expression::Field(inner, _) | a::Expression::Unary("*" | "&", inner) => plain(inner),
                a::Expression::Call(callee, arguments) => matches!(&callee.kind, a::Expression::Field(namespace, _) if matches!(&namespace.kind, a::Expression::Name(n) if n == "memory"))
                    && arguments.iter().all(plain),
                _ => false,
            }
        }
        let straight = returned.is_some_and(plain);
        let forwards = match (returned, &first) {
            (Some(e), Some(p)) if f.parameters.len() == 1 => path(e, p).and_then(|mut steps| {
                let method = steps.pop()?.strip_suffix("()")?.to_string();
                (!steps.is_empty() && steps.iter().all(|step| !step.ends_with("()"))).then_some((steps, method))
            }),
            _ => None,
        };
        Shape { projection, slice_index, result_length, straight, forwards }
    }
}
/// What each file sees of the others. A file sees its own declarations, what the files it
/// imports itself offer with `pub`, and what the compiler declares for every file. Nothing is
/// in reach because of how it is named, or because some other file imports it.
///
/// A method or an impl is found by a value's type, not by a name in scope, so it has one more
/// way in: declared in the file that declares the type (or the trait), when that file is of the
/// using file's own package or of the standard library. Another package's file is in reach only
/// by importing it, which names its first file: its other files are its own.
#[derive(Clone, Default, PartialEq)]
#[derive(witchy_library_image::Image)]
pub(super) struct Reach {
    /// Per file, the files it imports itself, one bit each (a bundle holds at most 64 files; a
    /// file past that is in no one's reach).
    direct: Vec<u64>,
    /// The file declaring each type, trait and capability, and where.
    homes: BTreeMap<String, (u32, usize)>,
    /// Per file: its package, and whether that is the standard library.
    packages: Vec<(u32, bool)>,
    /// What the compiler declares for every file.
    language: BTreeSet<String>,
    /// (trait, type) -> the file of each impl, and where; an impl for every type is under `#`.
    impls: BTreeMap<(String, String), Vec<(u32, usize)>>,
}
impl Reach {
    fn of(program: &a::Program) -> Reach {
        let files = program.packages.len().max(program.imports.iter().map(|(from, _, to)| (*from).max(*to) as usize + 1).max().unwrap_or(0));
        let mut direct = vec![0u64; files];
        for (from, to) in program.imports.iter().map(|(from, _, to)| (*from, *to)).chain(program.test_edges.iter().copied()) {
            if (from as usize) < files && to < 64 { direct[from as usize] |= 1 << to; }
        }
        let home = |start: usize, module: u32, target: &str| program.derived.iter().find(|d| d.recipe.contains(&start) && d.recipe_module == module && d.target == target).map_or(module, |d| d.module);
        let mut impls: BTreeMap<(String, String), Vec<(u32, usize)>> = BTreeMap::new();
        for i in &program.implements {
            impls.entry((i.trait_name.clone(), if i.target.starts_with('#') { "#".to_string() } else { i.target.clone() })).or_default().push((home(i.at, i.module, &i.target), i.at));
        }
        Reach { direct, homes: program.type_homes.clone(), packages: program.packages.clone(), language: program.language.clone(), impls }
    }
    /// Whether `file` declares or itself imports `home`.
    fn sees(&self, file: u32, home: u32) -> bool {
        file == home || (home < 64 && self.direct.get(file as usize).is_some_and(|mask| mask >> home & 1 == 1))
    }
    /// Whether `file` is one of the standard library's.
    fn standard(&self, file: u32) -> bool {
        self.packages.get(file as usize).is_some_and(|p| p.1)
    }
    /// Whether `file` and `home` are files of one package (the standard library's are one).
    fn same_package(&self, file: u32, home: u32) -> bool {
        if self.packages.is_empty() { return true; }
        match (self.packages.get(file as usize), self.packages.get(home as usize)) { (Some(a), Some(b)) => a.0 == b.0, _ => false }
    }
    /// Whether `home` is a file of `file`'s own package, or of the standard library.
    fn near(&self, file: u32, home: u32) -> bool {
        // A program read with no bundle (one text, no files) is one package.
        if self.packages.is_empty() { return true; }
        match (self.packages.get(file as usize), self.packages.get(home as usize)) { (Some(a), Some(b)) => b.1 || a.0 == b.0, _ => false }
    }
}
/// How to bring a standard library file's declaration into reach: its module's name.
fn standard_import(reach: &Reach, home: u32, module: Option<String>) -> String {
    match module.filter(|_| reach.standard(home)) { Some(module) => format!(" (`import {module}`)"), None => String::new() }
}
use crate::compiler::impls::{Associated, Impl, Impls, Own, IMPL};
type Local = LogicalLocal;
/// The loans before an operation's operands are read, and how many joins (`Checker::joined`)
/// there had been.
#[derive(Clone)]
struct Lent {
    loans: BTreeMap<u32, (usize, usize)>,
    joined: usize,
}

/// A loop's ways back to its head and out of it, for the pass being checked (`Checker::edges`).
#[derive(Default)]
struct LoopEdges {
    joins: u32,
    continues: Vec<BTreeMap<u32, Held>>,
    breaks: Vec<BTreeMap<u32, Held>>,
}

struct Checker<'a> {
    /// Number of literal slots through the highest one read by the bodies checked so far.
    literal_prefix: &'a std::cell::Cell<usize>,
    static_initializer: bool,
    infer_constant: bool,
    test_edges: &'a BTreeSet<(u32, u32)>,
    assertion_result: Option<Ty>,
    /// Most recently visited source expression; locates errors raised without a span.
    at: std::ops::Range<usize>,
    /// Where each local name was last bound (a byte offset): a refusal of the same name bound
    /// again says where the first one is.
    bound_at: BTreeMap<String, usize>,
    /// Where each owner slot was last moved (a byte offset): a use after it says where.
    moved_at: BTreeMap<u32, usize>,
    signatures: bodies::library::Signatures<'a>,
    /// For each name, the keys of the functions of that name declared in a file each
    /// (`name@file`), in key order: what `others` gives, without a scan of every signature.
    others: &'a BTreeMap<String, Vec<String>>,
    /// Per method name, the traits that write that method themselves (`Trait#method`), in key
    /// order: what `provided` reads, without a scan of every signature at each method call.
    defaults: &'a BTreeMap<String, Vec<String>>,
    /// `gen fn`s as written that a `for` may run in place (inline_generator.rs).
    inline_generators: &'a BTreeMap<String, Vec<a::Function>>,
    /// The generators being run in place around the code being checked: never again inside.
    inlining: Vec<String>,
    /// Checking a loop over an adapting generator as written, not around its source.
    adapting: bool,
    definition: FunctionId,
    /// The source file this function was written in.
    module: u32,
    /// A method a derive recipe wrote: authority follows each word's origin (`may_reach`).
    derived: Option<a::Derived>,
    /// In a derived method from another file: the named types `For` stands for or reaches
    /// (through references, buffers, slices, type arguments, fields and variants), none of which
    /// the recipe's file's authority covers.
    for_reach: BTreeSet<String>,
    /// And the one it is, past references: of the deriving file's types, only it (and the target)
    /// is the recipe's to reach (review round 3: not a type argument of it).
    for_outer: Option<String>,
    /// Types and traits declared without `pub`, with their files.
    private: &'a BTreeMap<String, u32>,
    /// What each file imports: (importing file, the name it qualifies by, imported file).
    imports: &'a [(u32, String, u32)],
    /// What a file may name and call: see `Reach`.
    reach: &'a Reach,
    /// Set while an operator's call is written (`a + b` is `Add.add(a, b)`): the trait it goes
    /// through is the operator's, not a name this file wrote, and is read once, at that call.
    /// The method it reaches is still found by the operands' type (`finds`).
    operator: bool,
    generics: Vec<String>,
    calls: Vec<CallEdge>,
    /// Every call with where it is written, for the effect check (effects.rs).
    sites: Vec<(CallEdge, (usize, usize))>,
    contract_sites: u32,
    /// Where each call with a contract is written, by its site (`Function::call_spans`).
    call_spans: Vec<(usize, usize)>,
    /// The operand types `method_call` just read for a `+`, `-` or `*` it
    /// left alone, with the expression they belong to. `infer_hint` takes them straight after
    /// asking, instead of reading both operands again: read twice at every level, a chain of
    /// n operators took 2^n steps (`1 + 1 + ...` 24 times, seconds; 40 times, hours).
    operands: Option<(*const a::Expr, Option<Ty>, Option<Ty>)>,
    /// Steps of type inference spent on this function (`infer_hint`), against `HINT_WORK`.
    hint_work: u32,
    /// What `infer_hint` answered in the inference now running (`Hinted`), by span.
    hint_memo: BTreeMap<(usize, usize), Vec<Hinted>>,
    /// How many `infer_hint` and `method_call` calls are open: at none, the next one starts a
    /// new inference and forgets the answers of the last.
    hinting: u32,
    /// The step counter of the `infer_hint` call now open (its address), and the deepest
    /// `depth` reached under it on that counter.
    hint_chain: *const usize,
    hint_reach: usize,
    needs_contract: &'a std::cell::Cell<bool>,
    /// `main`: it has no contract, so nothing in it can be given a proof.
    entry: bool,
    nopanic_body: bool,
    contracted: bool,
    /// The function says `-> T suspends`: it may pause its task (`memory.pause`).
    suspends: bool,
    proof_requests: usize,
    memory_proof: bool,
    /// The value of a `return` is being checked.
    returning: bool,
    /// The contract is over numbers, Bools and fields read through methods: the body may be anything.
    scalar_proof: bool,
    /// The parameters that hold `&` references, by local (`opaque_view`).
    view_parameters: BTreeSet<u32>,
    /// The argument about to be checked is lent to a call whose borrow ends when it returns
    /// (`ends_at_return`). `argument` takes the flag, so nothing inside the argument inherits it.
    brief_lend: bool,
    memory_element: Option<Ty>,
    /// Number of parameters, when the function body is checked by the record model.
    record_proof: Option<(u32, Ty)>,
    /// The disposal call of each `using` name seen so far in this function, for conditional
    /// cleanup at a join where only some paths have handed the owner on.
    disposers: BTreeMap<String, a::Expr>,
    layouts: &'a mut Types,
    scope: BTreeMap<String, Local>,
    /// The source name each named local was bound with (`Function::local_names`).
    local_names: BTreeMap<u32, String>,
    locals: Vec<LogicalLocal>,
    flow: Flow,
    /// The loops being checked, innermost last: ownership before the condition and after it,
    /// and the locals that were in scope when the loop began.
    loops: Vec<(Flow, Flow, Vec<u32>)>,
    /// Beside each of `loops`: the joins counted when the pass began, and the holders at each
    /// `continue` and at each `break` of the pass, where any had grown since (`join_held`,
    /// `rebind`). The head is joined with every `continue`, the exit with every `break`.
    edges: Vec<LoopEdges>,
    /// The `match` and `if` statements being checked whose value a `let` binds, innermost last:
    /// the name, whether it is a `let mut`, its written type, and its local once a path has given a value.
    yields: Vec<(String, bool, Option<Ty>, Option<Local>)>,
    /// Beside each of `yields`: the loans the values given so far depend on. The name keeps them all.
    chosen: Vec<Vec<u32>>,
    /// For the call a `match` is about to take apart: a variant of its result and the type that variant holds.
    held: Option<(String, Ty)>,
    checks: u32,
    element_limits: Vec<Ty>,
    /// Next operation ordinal within this checked definition.
    next_check_site: u32,
    /// Counting-`for` counters (`Function::steps`).
    steps: BTreeSet<u32>,
    /// The hidden locals of owner assignments over a field (`Function::overwrites`).
    overwrites: BTreeSet<u32>,
    /// `while` counters whose every `+= 1` the loop condition bounds (guarded.rs).
    guarded: BTreeSet<String>,
    /// While a call's arguments are read for hints, a call among them leaves a bare number
    /// open instead of making it a U64, so a later argument can settle it (`choose(id(1), byte)`).
    open_numbers: bool,
    result: Ty,
    /// The result type as written, for names a rewrite binds to a value about to be returned.
    written_result: a::Type,
    inferred_opaque_result: Option<Ty>,
    deferred_recursive_return: bool,
    nodes: usize,
    nesting: usize,
    addressed: BTreeSet<u32>,
    /// For each lent root: how many shared loans and how many unique ones. A new unique loan
    /// needs both to be zero; a second unique count arises only when a reference derived from
    /// a `&mut` local keeps what that local already holds.
    loans: BTreeMap<u32, (usize, usize)>,
    /// The local and field path each field loan id stands for (`FIELD_LOAN + index`).
    paths: Vec<(u32, Vec<u32>)>,
    /// Number of parameters: a returned reference may borrow only from these.
    parameters: u32,
    /// Loans the value being checked still depends on, one entry per loan; `UNIQUE` marks a `&mut` one.
    carried: Vec<u32>,
    /// After a call whose signature reads its result's variants apart: where it is written,
    /// the function, and the loans of its result, position by position. A `match` on that
    /// call reads it.
    split: Option<(std::ops::Range<usize>, FunctionId, Held)>,
    /// A `let` bound to such a call, before the statement ends: the local, and what it holds.
    pending_parts: Option<(u32, Held)>,
    /// The value just checked, where it is written and its type, when it is a reference (or a
    /// sum with one in a variant) and what a value read out of its referent carries is known
    /// (`Held::through`), for the `let` binding it; then that binding's local.
    reread: Option<(std::ops::Range<usize>, Ty, Vec<u32>)>,
    pending_through: Option<(u32, Vec<u32>)>,
    /// The value just checked, where it is written, when it is of a type with several lifetime
    /// parameters and what it carries at each is known (a record built here, a holder read
    /// whole, a call whose signature reads the result's lifetimes apart): its loans, position
    /// by position (§4.1).
    parted: Option<(std::ops::Range<usize>, Held)>,
    /// The type of the next `let` of this hidden name, whose value is written before its place
    /// (`held_store`).
    bind_as: Option<(String, Ty)>,
    /// The program's types as written, and the declared type of each local bound to a value that
    /// has one (declared.rs).
    shapes: std::rc::Rc<lifetimes::Shapes>,
    declared_locals: BTreeMap<u32, a::Type>,
    /// The last call's `&mut` result, where it is written, with its declared type.
    declared_call: Option<(std::ops::Range<usize>, a::Type)>,
    /// While a `return`'s value is checked, where the result's lifetimes differ part by part
    /// (`Reading::nest`): each record, literal or variant built there, and the loans each of
    /// its values took, in the order written.
    built: Option<Vec<(std::ops::Range<usize>, Vec<Vec<u32>>)>>,
    /// Where the value a `return` gives is written: a call there whose result's lifetimes differ
    /// by variant is forwarded variant by variant.
    returned_at: std::ops::Range<usize>,
    /// Identity of the exact source node a synthesized result invariant
    /// covers. Used only during the walk of a return expression. A direct
    /// sum constructor may select its immediate payload instead.
    returned_constructor: Option<(usize, Ty)>,
    /// This function's own lifetimes (`Signature::reading`): what each `return` is held to.
    own: std::rc::Rc<Reading>,
    /// This function's own `keeps` clause.
    own_keeps: Vec<usize>,
    /// Loans a local owner keeps for work it was given (`keeps`): the owner's local and the
    /// loan. Each holds, as a shared loan, while the owner is held on some path here. Only
    /// ever added to: a branch or a loop never loses one.
    scope_kept: Vec<(u32, u32)>,
    /// Whether the value being checked is given to a function that may end such an owner.
    kept_sink: bool,
    /// Checking the `discard` a scope's end makes: it is the language's call, so the file
    /// need not import where `discard` is declared.
    dropping: bool,
    /// The local whose disposal is being checked (a scope's end, `using`'s exit, `x.discard()`):
    /// what it holds on itself (an arena's elements that point at each other) does not keep it
    /// lent from its own disposal, where that disposal follows no reference (`access`).
    disposing: Option<u32>,
    /// Disposing of a `!Move` value in place (statements.rs `dispose_in_place`): after its
    /// `discard` has run where it is, its fields are taken out of it to be disposed of.
    in_place: bool,
    /// Owning values borrowed with no name, each in a hidden local: disposed of where the
    /// statement that made them ends.
    temporaries: Vec<String>,
    /// Values borrowed with no name that own nothing (`px(&Point(1, 2))`), each in a hidden
    /// local: gone where the statement that made them ends, so nothing may still hold a
    /// reference to one there.
    lent_copies: Vec<u32>,
    /// The `match` that a refutable `let` or a `?` is checked as (`early_exit`), with where
    /// its statement's values borrowed with no name begin in `lent_copies`: those are gone where
    /// the `let` ends, so the name it binds may not hold a reference to one (Rust E0716; review
    /// of B1, `y7`).
    guard_match: Option<(usize, usize)>,
    /// Checking the statements a leaving statement was written out as (statements.rs).
    hoisting: bool,
    /// For each loop being checked, how many locals there were when it began.
    loop_starts: Vec<u32>,
    /// Its parameters' names, for refusals.
    parameter_names: Vec<String>,
    /// The loans each reference-holding local keeps until its last use, one set per lifetime
    /// position of its type. A later `match` on a whole local bound by `let` to a call split
    /// by variant gives each arm its variant's (reference locals are never assigned again).
    holds: BTreeMap<u32, Held>,
    /// How many values written through `&mut` have joined a holder (`join_held`), or been
    /// assigned to a local holder (`rebind`): while none has, branches and blocks have nothing
    /// of that kind to merge or check.
    joins: u32,
    /// Each loan `join_held` gave a holder, in order. An operation whose result holds no
    /// reference puts the loans back as they were before its operands were read (`keep`,
    /// `unlend`); a loan an operand joined to a holder is the holder's and stays (review of
    /// B1, `q11`: `c.update(W(&v[1])).is_ok()` ended the loan `c` was given).
    joined: Vec<u32>,
    /// The assignment being checked writes a local the block being checked holds (`rebind`).
    rebind_here: bool,
    /// Loans ended because the reference they were taken through was assigned or went out of
    /// scope (`kill_through`), in order: a branch that ended one is merged with the others by
    /// what each still holds (`rejoin_killed`).
    killed: Vec<u32>,
    /// Inside the failure arm a `?` was rewritten into: a value left holding an owner at its
    /// `return` is named with the `?` that leaves, and `using` is suggested.
    try_exit: Option<std::ops::Range<usize>>,
    /// Match binders that take over the loans of the value matched, for the arm's block to release.
    adopt: Vec<(String, u32)>,
    /// A `let` just checked, whose value's loans become the local's.
    bound: Option<(String, u32)>,
    /// The names an opening just bound to parts that hold a reference (`Two(a, b)` of two
    /// Spans): each holds the opened value's loans until its own last use.
    opened_views: Vec<(String, u32)>,
    /// The traits each of this function's type parameters is declared to implement.
    bounds: Vec<Vec<String>>,
    /// The associated types of this function's own type parameters' bounds.
    projections: Vec<Associated>,
    impls: &'a Impls,
    /// The opening being checked (`brand value as name:`): the value's own call, and the brand new
    /// there. `fresh_for` offers the brand to that call alone; `opened` says it took it.
    opening: Option<(*const a::Expr, Ty)>,
    fresh_for: Option<Ty>,
    /// `T.method(args)` on one of this function's type parameters, by where the call is written:
    /// the trait method it is, and `T` (`Checker::static_call`). The call is checked as the
    /// trait's function with `Self` given, not inferred.
    static_selves: BTreeMap<(usize, usize), (String, Ty)>,
    /// A call's written type arguments (`zero<U64>()`), by where the call is written, with the
    /// name called and whether a function took them (`Checker::typed_call`).
    type_arguments: BTreeMap<(usize, usize), (String, Vec<Ty>, bool)>,
    opened: bool,
    /// Why the last method a clause called on a type parameter's value is not read
    /// (`observer`): said in place of "no such method".
    clause_limit: std::cell::RefCell<Option<String>>,
    /// Copied values that gave their loans on a local's heap contents to a record literal in
    /// the statement being checked (`standing_literal`): none is used after it.
    standing_copies: Vec<u32>,
    /// What a copy's scope's end released on a way out of a branch (`break`, `continue`): the
    /// holder and what it held. The path past the branch never ran that end, so the branch ends
    /// holding it again for the join (statements.rs `restore_jumped`).
    jump_released: Vec<(u32, Held)>,
}

/// `keeps a, b`: the parameters whose loans the first parameter keeps. The first is a `&mut`,
/// and each named one is a `&`.
fn kept_parameters(f: &a::Function, params: &[Ty]) -> Result<Vec<usize>> {
    let mut kept = Vec::new();
    for clause in &f.keeps {
        let refuse = |message: String| Diagnostic::new("W0401", clause.span.clone(), message);
        if !matches!(params.first(), Some(Ty::Borrow { mutable: true, .. })) { return Err(refuse("`keeps` says what the first parameter keeps lent, and it is a `&mut`".into())); }
        for name in &clause.from {
            let Some(index) = f.parameters.iter().position(|(parameter, _)| parameter == name) else { return Err(refuse(format!("`{name}` is not a parameter"))); };
            if index == 0 || !matches!(params[index], Ty::Borrow { mutable: false, .. }) { return Err(refuse(format!("`{name}` is kept lent: it is a `&` reference, and not the first parameter"))); }
            if !kept.contains(&index) { kept.push(index); }
        }
    }
    Ok(kept)
}
/// Whether two lists hold the same loans, in any order.
fn same_loans(a: &[u32], b: &[u32]) -> bool {
    let (mut a, mut b) = (a.to_vec(), b.to_vec());
    a.sort();
    b.sort();
    a == b
}
thread_local! {
    /// The refusals found in functions after the first one refused, in order (`later_refusals`).
    static LATER: std::cell::RefCell<Vec<Diagnostic>> = const { std::cell::RefCell::new(Vec::new()) };
}
/// What the last `program` refused after its first refusal: one for each function after the first
/// that has one, at most 20. The build prints them after the first.
pub(super) fn later_refusals() -> Vec<Diagnostic> { LATER.with(|later| std::mem::take(&mut *later.borrow_mut())) }
pub(super) fn program(program: &a::Program) -> Result<Program> {
    program_for_target(program, crate::parser::Target::Wasm, None)
}

pub(super) fn program_for_target(program: &a::Program, target: crate::parser::Target, cache: Option<&mut BodyCache>) -> Result<Program> {
    with_library(program, target, cache, None, None)
}

pub(super) fn with_library(
    program: &a::Program, target: crate::parser::Target, cache: Option<&mut BodyCache>,
    library: Option<&crate::compiler::standard::Library>, source: Option<&str>,
) -> Result<Program> {
    // A refusal with no place of its own, made while checking one function, is placed at it.
    let mut at = None;
    let mut logical = checked_program(program, &mut at, target, cache, library).map_err(|mut e| {
        if e.span == (0..0) && let Some(span) = at { e.span = span; }
        e
    })?;
    super::static_eval::evaluate(program, &mut logical, target, source)?;
    Ok(logical)
}
/// The same declaration pass feeds body checking and clients which reflect a signature.
pub(super) struct CheckedDeclarations {
    pub(super) layouts: Types,
    pub(super) signatures: BTreeMap<String, Signature>,
    main: Option<FunctionId>,
    secret_slots: Vec<(String, crate::compiler::host::SlotKind)>,
}
impl CheckedDeclarations {
    /// Resolve a free declaration in one specific module, including a name shared by several files.
    pub(super) fn declared(&self, module: u32, name: &str) -> Option<(&String, &Signature)> {
        self.signatures.get_key_value(&format!("{name}@{module}")).or_else(||
            self.signatures.get_key_value(name).filter(|(_, s)| s.module == module))
    }
}
pub(super) fn reflect(program: &a::Program) -> Result<CheckedDeclarations> {
    let expanded = prepare(program)?;
    let mut at = None;
    declarations(&expanded, &mut at, crate::parser::Target::Wasm).map_err(|mut e| {
        if e.span == (0..0) && let Some(span) = at { e.span = span; }
        e
    })
}
fn prepare(program: &a::Program) -> Result<std::borrow::Cow<'_, a::Program>> {
    if program.declarations.len() > 4096 { return Err(error("at most 4096 declarations")); }
    // `memory.` and `provider.` are the compiler's own operations wherever they are written,
    // the library's files included: a declaration of either name would be found first there
    // (a user's `fn memory` once made `Vec` unable to allocate). Refused before anything is
    // expanded or resolved. A local or a parameter of the name is its own function's alone.
    for declaration in &program.declarations {
        let (name, span) = match declaration {
            a::Declaration::Function(f) => (&f.name, f.span.clone()),
            a::Declaration::Record { name, span, .. } | a::Declaration::Sum { name, span, .. } | a::Declaration::Trait { name, span, .. } => (name, span.clone()),
            a::Declaration::Alias { name, .. } | a::Declaration::Predicate { name, .. } => (name, 0..0),
            a::Declaration::Lemma(lemma) => (&lemma.name, 0..0),
            _ => continue,
        };
        if matches!(name.as_str(), "memory" | "provider") {
            return Err(Diagnostic::new("W0401", span, format!("`{name}` cannot be declared: it names the compiler's own operations (`{name}.…`) in every file of the program; choose another name")));
        }
    }
    super::spec::prepare(program)
}
/// Steps of type inference one function may take: a backstop. The largest function of the
/// fixtures and the library takes 1856. What used to reach this was a chain of operators on a
/// program's own type, read again at every level (about 3 times the steps for each operator
/// more: 16 took 2 s, 20 took 92 s). `infer_hint` now recalls what it answered within one
/// inference, so such a chain takes steps in proportion to its length (20 operators: 0.08 s),
/// and is bounded first by the depth of one inference (41 operators).
const HINT_WORK: u32 = 1 << 21;
/// An answer `infer_hint` gave in the inference now running: for this expression (compared
/// whole: two expressions the checker wrote may share a span) with this expected type, the
/// type, the steps it added to its counter and how far below its own `depth` it went.
struct Hinted { expr: a::Expr, expected: Option<Ty>, result: Option<Ty>, steps: usize, reach: usize }
const OPAQUE_RETURN_PENDING: &str = "this opaque return has not been resolved for callers";

const HINT_WORK_MESSAGE: &str = "type inference work limit: this function's expressions take too many steps to type; give the parts of a long chain of operators names with `let`";
/// Whether `statement` could change `counter`: assigns it (or through it), lends it uniquely,
/// calls a method on it (unless `methods` is false: a slice's `len` changes nothing), or binds
/// the name, anywhere inside.
fn touches(statement: &a::Statement, counter: &str) -> bool { touches_name(statement, counter, true) }
fn touches_name(statement: &a::Statement, counter: &str, methods: bool) -> bool {
    fn rooted(e: &a::Expr, name: &str) -> bool {
        match &e.kind {
            a::Expression::Name(n) => n == name,
            a::Expression::Field(inner, _) | a::Expression::Index(inner, _) | a::Expression::Unary("*", inner) => rooted(inner, name),
            _ => false,
        }
    }
    let mut found = false;
    let mut walk = statement.clone();
    let mut check = |e: &mut a::Expr| {
        match &e.kind {
            a::Expression::Unary("&mut", inner) if rooted(inner, counter) => found = true,
            a::Expression::Call(callee, _) if methods && matches!(&callee.kind, a::Expression::Field(receiver, _) if rooted(receiver, counter)) => found = true,
            _ => {}
        }
        false
    };
    walk.visit_exprs_mut(&mut check);
    fn writes(statements: &[a::Statement], counter: &str) -> bool {
        statements.iter().any(|s| match s {
            a::Statement::Assign { target, .. } => rooted(target, counter),
            a::Statement::Bind { name, .. } | a::Statement::Using { name, .. } | a::Statement::Choose { name, .. } if name == counter => true,
            a::Statement::Open { names, .. } if names.iter().any(|n| n == counter) => true,
            a::Statement::OpenFields { fields, .. } if fields.iter().any(|(_, n)| n == counter) => true,
            a::Statement::Guard { binding, failure, .. } => binding == counter || writes(&failure.body, counter),
            a::Statement::If { yes, no, .. } => writes(yes, counter) || writes(no, counter),
            a::Statement::While { body, .. } | a::Statement::For { body, .. } | a::Statement::Using { body, .. } | a::Statement::Block(body) => writes(body, counter),
            a::Statement::Match { arms, .. } => arms.iter().any(|arm| writes(&arm.body, counter)),
            a::Statement::Choose { inner, .. } => writes(std::slice::from_ref(&**inner), counter),
            // Anything else this does not know is taken to change it.
            a::Statement::Expr(_) | a::Statement::Return(_, _) | a::Statement::Break(_) | a::Statement::Continue(_) | a::Statement::Unreachable(_)
            | a::Statement::Assert(_) | a::Statement::Bind { .. } | a::Statement::Open { .. } | a::Statement::OpenFields { .. } => false,
            _ => true,
        })
    }
    found || writes(std::slice::from_ref(statement), counter)
}

/// `let x = *call(...)`: the reference the call gives is bound first, then read, as
/// `let deref#N = call(...)` and `let x = *deref#N`, which is how it is written by hand; the call
/// runs where it did, and its loan ends at that read. Only a whole `let` value: inside a larger
/// expression the call would move ahead of what runs before it.
fn deref_lets(body: &mut Vec<a::Statement>, scope: &BTreeMap<String, Local>) {
    deref_block(body, scope, &mut BTreeMap::new());
}

/// Track the shared layers introduced by named lets within this lexical
/// block. Each projected read is still checked against its actual type.
fn deref_block(body: &mut Vec<a::Statement>, scope: &BTreeMap<String, Local>, layers: &mut BTreeMap<String, usize>) {
    fn shared(ty: Ty) -> usize {
        match ty {
            Ty::Borrow { mutable: false, pointee } => 1 + shared(pointee.ty()),
            _ => 0,
        }
    }
    let mut out = Vec::with_capacity(body.len());
    let mut restore = Vec::new();
    for mut statement in std::mem::take(body) {
        match &mut statement {
            a::Statement::Using { body, .. } | a::Statement::Block(body) | a::Statement::While { body, .. } | a::Statement::For { body, .. } => deref_block(body, scope, layers),
            a::Statement::If { yes, no, .. } => { deref_block(yes, scope, layers); deref_block(no, scope, layers); }
            a::Statement::Match { arms, .. } => for arm in arms { deref_block(&mut arm.body, scope, layers); },
            a::Statement::Guard { failure, .. } => deref_block(&mut failure.body, scope, layers),
            _ => {}
        }
        let depth = |name: &str| layers.get(name).copied().unwrap_or_else(|| scope.get(name).map_or(0, |l| shared(l.ty)));
        let binding = match &statement {
            a::Statement::Bind { name, ty, value, .. } => {
                let levels = match (&value.kind, ty) {
                    (_, Some(t)) => {
                        let mut t = t;
                        let mut n = 0;
                        while let a::Type::Borrow { mutable: false, inner, .. } = t { n += 1; t = inner; }
                        n
                    }
                    (a::Expression::Unary("&", inner), _) => match &inner.kind {
                        a::Expression::Name(n) => 1 + depth(n),
                        _ => 1,
                    },
                    (a::Expression::Name(n), _) => depth(n),
                    _ => 0,
                };
                (levels > 0 || layers.contains_key(name)).then(|| (name.clone(), levels))
            }
            _ => None,
        };
        // Never move a unique reference out of a slot. Reborrow its
        // target, using exactly the permission the access needs.
        if let a::Statement::Assign { target, .. } = &mut statement
            && let a::Expression::Unary("*", field) = &target.kind
            && matches!(field.kind, a::Expression::Unary("*", _))
        {
            let name = format!("slot#{}.{}", target.span.start, out.len());
            let value = a::Expr { kind: a::Expression::Unary("&mut", Box::new(target.clone())), span: target.span.clone() };
            out.push(a::Statement::Bind { mutable: false, name: name.clone(), ty: None, value, proof: None });
            let base = a::Expr { kind: a::Expression::Name(name), span: target.span.clone() };
            target.kind = a::Expression::Unary("*", Box::new(base));
        }
        // A core place crosses a single reference. Give each intermediate
        // shared read its own checked binding. Do not lift calls, indexed
        // expressions or loop tests out of their evaluation point.
        let read = match &mut statement {
            a::Statement::Bind { value, .. } | a::Statement::Return(Some(value), _)
            | a::Statement::Expr(value) | a::Statement::If { condition: value, .. }
            | a::Statement::Match { value, .. } => Some(value),
            _ => None,
        };
        if let Some(read) = read {
            read.visit_mut(&mut |e| {
                if let a::Expression::Unary("&" | "&mut", target) = &e.kind
                    && let a::Expression::Unary("*", field) = &target.kind
                    && matches!(field.kind, a::Expression::Unary("*", _)) { return true; }
                // Resolve a named parameter's shared receiver through the
                // same checked reads as an explicit sequence of bindings.
                if let a::Expression::Field(base, _) | a::Expression::Index(base, _) = &mut e.kind
                    && let a::Expression::Name(name) = &base.kind
                {
                    let n = if let Some(Local { ty: Ty::Borrow { pointee, .. }, .. }) = scope.get(name) {
                        shared(pointee.ty())
                    } else { depth(name).saturating_sub(1) };
                    for _ in 0..n.min(31) {
                        let name = format!("slot#{}.{}", e.span.start, out.len());
                        let value = a::Expr { kind: a::Expression::Unary("*", base.clone()), span: base.span.clone() };
                        out.push(a::Statement::Bind { mutable: false, name: name.clone(), ty: None, value, proof: None });
                        base.kind = a::Expression::Name(name);
                    }
                }
                let a::Expression::Unary("*", inner) = &mut e.kind else { return false };
                let mut leaf = inner.as_ref();
                let mut levels = 0;
                while let a::Expression::Unary("*", v) = &leaf.kind { levels += 1; leaf = v; }
                if levels == 0 || !matches!(leaf.kind, a::Expression::Name(_)) { return false; }
                let mut ty = if let a::Expression::Name(name) = &leaf.kind { scope.get(name).map(|local| local.ty) } else { None };
                let mut source = leaf.clone();
                for _ in 0..levels {
                    let name = format!("slot#{}.{}", e.span.start, out.len());
                    let mut value = a::Expr { kind: a::Expression::Unary("*", Box::new(source)), span: e.span.clone() };
                    ty = match ty { Some(Ty::Borrow { pointee, .. }) => Some(pointee.ty()), _ => None };
                    if matches!(ty, Some(Ty::Borrow { mutable: true, .. })) {
                        let target = a::Expr { kind: a::Expression::Unary("*", Box::new(value)), span: e.span.clone() };
                        value = a::Expr { kind: a::Expression::Unary("&", Box::new(target)), span: e.span.clone() };
                    }
                    out.push(a::Statement::Bind { mutable: false, name: name.clone(), ty: None, value, proof: None });
                    source = a::Expr { kind: a::Expression::Name(name), span: e.span.clone() };
                }
                **inner = source;
                true
            });
        }
        if let Some((name, n)) = binding {
            let old = layers.insert(name.clone(), n);
            restore.push((name, old));
        }
        if let a::Statement::Bind { mutable, name, ty, value, proof } = &statement
            && let a::Expression::Unary("*", inner) = &value.kind && matches!(inner.kind, a::Expression::Call(..)) {
            let hidden = format!("deref#{}", value.span.start);
            out.push(a::Statement::Bind { mutable: false, name: hidden.clone(), ty: None, value: (**inner).clone(), proof: None });
            let read = a::Expr { kind: a::Expression::Unary("*", Box::new(a::Expr { kind: a::Expression::Name(hidden), span: inner.span.clone() })), span: value.span.clone() };
            out.push(a::Statement::Bind { mutable: *mutable, name: name.clone(), ty: ty.clone(), value: read, proof: proof.clone() });
            continue;
        }
        out.push(statement);
    }
    for (name, old) in restore.into_iter().rev() {
        if let Some(n) = old { layers.insert(name, n); } else { layers.remove(&name); }
    }
    *body = out;
}

/// The last statement of a body that yields the function's result: an expression becomes its
/// `return`, and an `if` with an `else`, a `match`, a `using` or a block passes the rule on to
/// each of its own last statements.
fn tail(mut body: Vec<a::Statement>) -> Vec<a::Statement> {
    match body.pop() {
        Some(a::Statement::Expr(value)) => { let at = value.span.clone(); body.push(a::Statement::Return(Some(value), at)) },
        Some(a::Statement::If { condition, yes, no }) if !no.is_empty() => body.push(a::Statement::If { condition, yes: tail(yes), no: tail(no) }),
        Some(a::Statement::Match { value, arms }) => body.push(a::Statement::Match { value, arms: arms.into_iter().map(|mut arm| { arm.body = tail(arm.body); arm }).collect() }),
        Some(a::Statement::Using { mutable, name, ty, value, body: inner }) => body.push(a::Statement::Using { mutable, name, ty, value, body: tail(inner) }),
        Some(a::Statement::Block(inner)) => body.push(a::Statement::Block(tail(inner))),
        Some(other) => body.push(other),
        None => {}
    }
    body
}

/// Whether a written type names the type parameter `name` anywhere in it.
fn type_mentions(t: &crate::ast::Type, name: &str) -> bool {
    use crate::ast::Type as T;
    match t {
        T::Unit => false,
        T::Named(n, args) => n == name || args.iter().any(|a| type_mentions(a, name)),
        T::Borrow { inner, .. } | T::Slice(inner) => type_mentions(inner, name),
        T::Array { element, .. } => type_mentions(element, name),
        T::Record(fields) => fields.iter().any(|(_, t)| type_mentions(t, name)),
        T::Union(tags) => tags.iter().any(|(_, t)| t.as_ref().is_some_and(|t| type_mentions(t, name))),
        T::Lifetime(_) => false,
    }
}

/// Whether every path through `body` ends by leaving the function: `return`, or a trap, and
/// no `break` or `continue` in it reaches a loop around it (review: a branch ending in `return`
/// that could `break` first was taken as leaving, and the loop went on with its loans ended).
fn leaves_function(body: &[a::Statement]) -> bool {
    ends_in_return(body) && !escapes(body)
}
/// Whether a `break` or `continue` in `body`, outside any loop within it, leaves it for a loop
/// around it.
fn escapes(body: &[a::Statement]) -> bool {
    body.iter().any(|statement| match statement {
        a::Statement::Break(_) | a::Statement::Continue(_) => true,
        a::Statement::If { yes, no, .. } => escapes(yes) || escapes(no),
        a::Statement::Match { arms, .. } => arms.iter().any(|arm| escapes(&arm.body)),
        a::Statement::Block(inner) | a::Statement::Using { body: inner, .. } => escapes(inner),
        a::Statement::Guard { failure, .. } => escapes(&failure.body),
        a::Statement::Choose { inner, .. } => escapes(std::slice::from_ref(&**inner)),
        // A loop's own `break` and `continue` stay in it.
        a::Statement::While { .. } | a::Statement::For { .. } => false,
        _ => false,
    })
}
fn ends_in_return(body: &[a::Statement]) -> bool {
    match body.last() {
        Some(a::Statement::Return(_, _) | a::Statement::Unreachable(_)) => true,
        Some(a::Statement::If { yes, no, .. }) => !no.is_empty() && ends_in_return(yes) && ends_in_return(no),
        Some(a::Statement::Match { arms, .. }) => !arms.is_empty() && arms.iter().all(|arm| ends_in_return(&arm.body)),
        Some(a::Statement::Block(inner)) => ends_in_return(inner),
        _ => false,
    }
}

/// The hidden local an owner assignment over a field exchanges the old value into (`vacant_assign`).
pub(super) const OVERWRITTEN: &str = "overwritten#";
/// The binder of an owner arm of `memory.vacant` (`vacant_discard`): no source can name it.
const VACANT: &str = "vacant#";
