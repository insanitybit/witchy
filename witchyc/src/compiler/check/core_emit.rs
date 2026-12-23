//! `witchyc emit-core FILE`: the functions of a program's own files in the core language of the
//! Lean reference model (`borrowck/README.md`, OWNERSHIP-DESIGN §9), each beside the verdict the
//! compiler's loan check gave it. `loans` (tools/dev) runs the model on the output and compares.
//!
//! A function is lowered only as far as the core can say it. Anything else (a construct the core
//! has no form for, a type it cannot hold) leaves the whole function out, with a reason from a
//! fixed list (`Out::reason`): a function is never given a translation that might be wrong.
//!
//! The lowering reads the body the checker reads (recorded by `check_bodies` while this runs,
//! `record_body`), expands it as `block_inner` does, and types it with the program's declarations.
//! Recording and lowering are confined to this command. Ordinary builds skip them.
use super::*;
use std::cell::RefCell;
use std::fmt::Write as _;

thread_local! {
    static RECORD: RefCell<Option<Recorded>> = const { RefCell::new(None) };
}

#[derive(Default)]
struct Recorded {
    declarations: Option<(Types, BTreeMap<String, Signature>, std::rc::Rc<super::lifetimes::Shapes>)>,
    bodies: BTreeMap<String, Vec<a::Statement>>,
    outcomes: BTreeMap<String, std::result::Result<(), Diagnostic>>,
    /// The values of the matches a refutable `let` or a `?` became (`early_exit::guarded`).
    guards: BTreeSet<(usize, usize)>,
    /// The calls that may write loans into a place passed `&mut`, and which argument each place
    /// was: a local lent there has its lifetime made short enough for them (`Body::grow`).
    grown: BTreeMap<(usize, usize), BTreeSet<usize>>,
    /// Where an operand worked out before the rest of its statement is written (`early_operands`).
    early: BTreeSet<(usize, usize)>,
    settled: Settled,
    /// The loans taken (shared, unique), the reference writes judged, and the owners moved and
    /// disposed of in the body being checked, and those of each function whose outcome is known
    /// (`;; loans`).
    counting: [u32; 5],
    counted: BTreeMap<String, [u32; 5]>,
    /// Where the places the checker judged in the body being checked are written, and those of
    /// each function whose outcome is known: the lowering must have read every one (`visit`).
    judging: BTreeSet<(usize, usize)>,
    /// The names in the body being checked of what was written where the caller keeps it
    /// (`Checker::keep_for_caller`), each with the parts of it kept, and those of each function.
    keeping: BTreeMap<String, BTreeSet<u32>>,
    kept: BTreeMap<String, BTreeMap<String, BTreeSet<u32>>>,
    judged: BTreeMap<String, BTreeSet<(usize, usize)>>,
}
pub(super) fn record_place(at: &std::ops::Range<usize>) {
    RECORD.with(|r| if let Some(r) = r.borrow_mut().as_mut() { r.judging.insert((at.start, at.end)); });
}
pub(super) fn record_kept(name: &str, part: u32) {
    RECORD.with(|r| if let Some(r) = r.borrow_mut().as_mut() { r.keeping.entry(name.to_string()).or_default().insert(part); });
}
thread_local! {
    /// Where the places the checker judged in the function being lowered are written, and then
    /// those among them the lowering has not read.
    static UNVISITED: RefCell<BTreeSet<(usize, usize)>> = const { RefCell::new(BTreeSet::new()) };
}
const UNLOWERED: &str = "unlowered borrow operation";
/// The lowering read the expression written here.
fn visit(at: &std::ops::Range<usize>) { UNVISITED.with(|u| { u.borrow_mut().remove(&(at.start, at.end)); }); }
/// A place the checker judged and the lowering never read would be a borrow, a read or a write the
/// model is not shown: the function is left out, not guessed. The detail is where it is written.
fn all_visited() -> R<()> {
    match UNVISITED.with(|u| u.borrow().first().copied()) {
        Some((start, end)) => out(UNLOWERED, format!("{start}..{end}")),
        None => Ok(()),
    }
}
/// What the checker counts for the comparison's report: the loans a function takes, the
/// reference writes judged in it, and the owners it moves away or disposes of.
#[derive(Clone, Copy)]
pub(super) enum Counted { Shared, Unique, Write, Move, Dispose }
pub(super) fn record_loan(what: Counted) {
    RECORD.with(|r| if let Some(r) = r.borrow_mut().as_mut() { r.counting[what as usize] += 1; });
}
#[derive(Clone, PartialEq)]
enum Argument {
    Constant(crate::compiler::semantic_types::Constant),
    Concrete(String),
    // The spelling Box can name a user record. Preserve the built-in
    // constructor independently of the name visible at the call.
    Owned(Box<Argument>),
    BoxResult(Box<Argument>),
    // An index has a meaning only within the calling definition.
    Parameter(u32),
}

impl Argument {
    fn checked(layouts: &Types, owner: FunctionId, ty: Ty, depth: usize) -> Option<Self> {
        if depth > 16 { return None; }
        let inner = |t| Self::checked(layouts, owner, t, depth + 1).map(Box::new);
        match ty {
            Ty::Param { owner: f, index } if f == owner => Some(Self::Parameter(index)),
            Ty::Const(_) => layouts.constant(ty).cloned().map(Self::Constant),
            Ty::OwnedBox(i) => inner(layouts.element_layouts()[i as usize].element).map(Self::Owned),
            _ => {
                if let Some([Ty::OwnedBox(i), t]) = layouts.result_sum(ty).map(|s| s.arms)
                    && layouts.element_layouts()[i as usize].element == t {
                    return inner(t).map(Self::BoxResult);
                }
                layouts.type_name(ty).ok().map(Self::Concrete)
            }
        }
    }
}

/// What the checker settled, as types are written (a type's number may differ in the copy of the
/// declarations the emitter reads): the type of each call and variant, by where it is written,
/// and the type arguments of each call of a generic function, by that and the function's name.
/// `None` where two readings of one place gave two answers.
#[derive(Default)]
struct Settled {
    // A lifted expression may share its span with the original or with
    // another instance. Identify the expression within its function.
    conversions: Vec<(FunctionId, a::Expr, Option<Conversion>)>,
    indices: BTreeMap<Subscript, Option<a::Expr>>,
    snapshots: BTreeSet<Subscript>,
    unmatched_reads: BTreeSet<FunctionId>,
    types: BTreeMap<ResultSite, Option<Argument>>,
    arguments: BTreeMap<(FunctionId, (usize, usize), String), Option<Vec<Argument>>>,
    direct: BTreeMap<(FunctionId, (usize, usize)), Option<String>>,
    /// The call the checker read a method call, `v[i]`, `&v[i]` or an operator as.
    calls: BTreeMap<((usize, usize), bool), Option<a::Expr>>,
    /// The statements the checker read a `for` over a container or a sequence as.
    loops: BTreeMap<(usize, usize), Option<Vec<a::Statement>>>,
    /// The owners disposed of before the value that leaves, by the value and the owner's name.
    first: BTreeSet<((usize, usize), String)>,
}

/// From where `name` is written at `at` in `body`, whether some path names it again, and whether
/// every path leaves the function. None where it is not written there.
fn after(body: &[a::Statement], name: &str, at: usize) -> Option<(bool, bool)> {
    let here = |e: &a::Expr| matches!(&e.kind, a::Expression::Name(n) if n == name) && e.span.start == at;
    let (i, s) = body.iter().enumerate().find(|(_, s)| s.any_expr(&here))?;
    let inner: Vec<&[a::Statement]> = match s {
        a::Statement::If { yes, no, .. } => vec![yes, no],
        a::Statement::While { body, .. } | a::Statement::For { body, .. } | a::Statement::Using { body, .. } | a::Statement::Block(body) => vec![body],
        a::Statement::Match { arms, .. } => arms.iter().map(|arm| arm.body.as_slice()).collect(),
        a::Statement::Guard { failure, .. } => vec![&failure.body],
        a::Statement::Choose { inner, .. } => vec![std::slice::from_ref(&**inner)],
        _ => Vec::new(),
    };
    let (mut again, mut leaves) = match inner.into_iter().find_map(|body| after(body, name, at)) {
        Some(found) => found,
        None => (s.any_expr(&|e| matches!(&e.kind, a::Expression::Name(n) if n == name) && e.span.start > at), matches!(s, a::Statement::Return(..))),
    };
    // Round again, a loop names it here, unless it is a name of the loop's body.
    if let a::Statement::While { body, .. } | a::Statement::For { body, .. } = s {
        let bound = body.iter().any(|s| matches!(s, a::Statement::Bind { name: n, .. } if n == name));
        if !leaves && !bound { again = true; }
    }
    if !again && !leaves {
        let rest = &body[i + 1..];
        again = crate::compiler::lending::held(rest, name, false);
        leaves = rest.iter().any(|s| matches!(s, a::Statement::Return(..)));
    }
    Some((again, leaves))
}

/// Whether `emit-core` is collecting the checker's bodies and verdicts.
pub(super) fn recording() -> bool { RECORD.with(|r| r.borrow().is_some()) }
// Keep the first pass's declarations, before body checks refine them or
// infer proof requirements. These are the types of the expanded source.
pub(super) fn record_declarations(layouts: &Types, signatures: &BTreeMap<String, Signature>, shapes: std::rc::Rc<super::lifetimes::Shapes>) {
    RECORD.with(|r| if let Some(r) = r.borrow_mut().as_mut() {
        r.declarations.get_or_insert_with(|| (layouts.clone(), signatures.clone(), shapes));
    });
}
pub(super) fn record_body(name: &str, body: Vec<a::Statement>) {
    RECORD.with(|r| if let Some(r) = r.borrow_mut().as_mut() { r.bodies.insert(name.to_string(), body); });
}
pub(super) fn record_grown(call: &std::ops::Range<usize>, place: usize) {
    RECORD.with(|r| if let Some(r) = r.borrow_mut().as_mut() { r.grown.entry((call.start, call.end)).or_default().insert(place); });
}
pub(super) fn record_early(at: &std::ops::Range<usize>) {
    RECORD.with(|r| if let Some(r) = r.borrow_mut().as_mut() { r.early.insert((at.start, at.end)); });
}
fn settle<K: Ord, V: PartialEq>(known: &mut BTreeMap<K, Option<V>>, key: K, given: V) {
    match known.entry(key) {
        std::collections::btree_map::Entry::Vacant(e) => { e.insert(Some(given)); }
        std::collections::btree_map::Entry::Occupied(mut e) => if e.get().as_ref() != Some(&given) { e.insert(None); },
    }
}
/// Checked steps of a scalar conversion. Only the scalar type is
/// independent of the checker's layout table. Name records by the
/// keys of the constructors whose result types identify them.
#[derive(Clone, PartialEq)]
struct Conversion {
    read: Option<String>,
    base: Ty,
    build: Option<String>,
}

pub(super) fn record_conversion(owner: FunctionId, expr: &a::Expr, layouts: &Types, from: Ty, base: Ty, build: Option<String>) {
    RECORD.with(|r| if let Some(r) = r.borrow_mut().as_mut() {
        let read = layouts.refinement(from).map(|(name, _)| crate::compiler::refinement::constructor(name));
        let conversion = Conversion { read, base, build };
        let entries = &mut r.settled.conversions;
        if let Some((_, _, known)) = entries.iter_mut().find(|(f, e, _)| *f == owner && e.span == expr.span && e == expr) {
            if known.as_ref() != Some(&conversion) { *known = None; }
        } else {
            entries.push((owner, expr.clone(), Some(conversion)));
        }
    });
}
// A generated call and each of its arguments can have the same span.
// The only bare names that consume a result hint are nullary variants.
// Keep those distinct from calls even when both appear at one location.
type ResultSite = (FunctionId, (usize, usize), Option<String>);

type Subscript = (FunctionId, usize, usize);

fn subscript(owner: FunctionId, index: &a::Expr) -> Subscript {
    (owner, index.span.start, index.span.end)
}

/// Only the checker knows whether the brackets select a fixed array,
/// call a container method or lend a slice. The receiver may have gained
/// an implicit dereference. The written index is unchanged.
pub(super) fn record_index(owner: FunctionId, index: &a::Expr) {
    if matches!(index.kind, a::Expression::Integer(_)) { return; }
    RECORD.with(|r| if let Some(r) = r.borrow_mut().as_mut() {
        settle(&mut r.settled.indices, subscript(owner, index), index.clone());
    });
}

/// The backends take one snapshot, just before the first possibly
/// effectful index. Match that step from the end, ignoring field steps
/// and implicit dereferences. A borrow or write is never a snapshot.
pub(super) fn record_array_read(owner: FunctionId, written: &a::Expr, place: &Place) {
    let Some(first) = place.first_effectful_index() else { return };
    let mut later = place.projections[first+1..].iter().filter(|p| matches!(p, Projection::Index { .. })).count();
    let mut at = written;
    let found = loop {
        match &at.kind {
            a::Expression::Index(_, index) if later == 0 => break Some(index.as_ref()),
            a::Expression::Index(base, _) => { later -= 1; at = base; }
            a::Expression::Field(base, _) | a::Expression::Unary("*", base) => at = base,
            _ => break None,
        }
    };
    RECORD.with(|r| if let Some(r) = r.borrow_mut().as_mut() {
        if let Some(index) = found
            && let site = subscript(owner, index)
            && matches!(r.settled.indices.get(&site), Some(Some(given)) if given == index)
        {
            r.settled.snapshots.insert(site);
        } else {
            r.settled.unmatched_reads.insert(owner);
        }
    });
}

fn result_site(owner: FunctionId, expr: &a::Expr) -> ResultSite {
    let variant = match &expr.kind {
        a::Expression::Name(n) => Some(n.clone()),
        _ => None,
    };
    (owner, (expr.span.start, expr.span.end), variant)
}

pub(super) fn record_type(layouts: &Types, owner: FunctionId, expr: &a::Expr, ty: Ty) {
    if matches!(&expr.kind, a::Expression::Name(n) if !layouts.is_variant(n)) { return; }
    let site = result_site(owner, expr);
    let written = Argument::checked(layouts, owner, ty, 0);
    RECORD.with(|r| if let Some(r) = r.borrow_mut().as_mut() {
        if let Some(value) = written { settle(&mut r.settled.types, site, value); }
        else { r.settled.types.insert(site, None); }
    });
}
pub(super) fn record_arguments(layouts: &Types, owner: FunctionId, call: &std::ops::Range<usize>, name: &str, given: &[Ty], direct: bool) {
    let at = (call.start, call.end);
    let written = given.iter().map(|t| Argument::checked(layouts, owner, *t, 0)).collect::<Option<Vec<_>>>();
    RECORD.with(|r| if let Some(r) = r.borrow_mut().as_mut() {
        if direct { settle(&mut r.settled.direct, (owner, at), name.to_string()); }
        let key = (owner, at, name.to_string());
        if let Some(written) = written { settle(&mut r.settled.arguments, key, written); }
        else { r.settled.arguments.insert(key, None); }
    });
}
/// `lent`: the reading of `&v[i]` or `&mut v[i]`, which some messages place where `v[i]` is.
pub(super) fn record_call(at: &std::ops::Range<usize>, lent: bool, call: &a::Expr) {
    RECORD.with(|r| if let Some(r) = r.borrow_mut().as_mut() { settle(&mut r.settled.calls, ((at.start, at.end), lent), call.clone()); });
}
pub(super) fn disposed_first(value: &std::ops::Range<usize>, name: &str) {
    RECORD.with(|r| if let Some(r) = r.borrow_mut().as_mut() { r.settled.first.insert(((value.start, value.end), name.to_string())); });
}
pub(super) fn record_loop(start: &std::ops::Range<usize>, body: &[a::Statement]) {
    RECORD.with(|r| if let Some(r) = r.borrow_mut().as_mut() { settle(&mut r.settled.loops, (start.start, start.end), body.to_vec()); });
}
pub(super) fn record_outcome(name: &str, outcome: &Result<()>) {
    RECORD.with(|r| if let Some(r) = r.borrow_mut().as_mut() {
        r.outcomes.insert(name.to_string(), outcome.clone());
        let counted = std::mem::take(&mut r.counting);
        r.counted.insert(name.to_string(), counted);
        let judged = std::mem::take(&mut r.judging);
        r.judged.insert(name.to_string(), judged);
        let kept = std::mem::take(&mut r.keeping);
        r.kept.insert(name.to_string(), kept);
        r.guards.extend(crate::compiler::early_exit::guards());
    });
}

/// Why a function is outside the model: a stable reason (counted by the comparison) and a detail.
#[derive(Debug)]
struct Out { reason: &'static str, detail: String }
fn out<T>(reason: &'static str, detail: impl Into<String>) -> std::result::Result<T, Out> { Err(Out { reason, detail: detail.into() }) }
type R<T> = std::result::Result<T, Out>;

fn one_line(text: &str) -> String { text.lines().next().unwrap_or("").replace(';', ",") }

/// The one field of a record that holds a reference in addressable storage (`make_adt`). No
/// source field can have this name: a record's own field `value` was once taken for it.
const SLOT: &str = "slot~";

/// An atom of the core's s-expressions: no space, parenthesis, `;` or `"`.
fn atom(text: &str) -> String {
    text.chars().filter(|c| !c.is_whitespace()).map(|c| match c { '(' => '[', ')' => ']', ';' | '"' => '_', c => c }).collect()
}

/// The whole output of `emit-core` for one bundled program; `standard` marks the compiler's own
/// modules (`import vec`), whose functions are not written.
pub(crate) fn emit(source: &str, modules: &[usize], standard: &[bool]) -> String {
    let mut text = String::from(";; witchyc emit-core: the core form of each function of the program's own files\n");
    let syntax = match crate::compiler::parse_modules(source, modules) {
        Ok(syntax) => syntax,
        Err(e) => { let _ = writeln!(text, ";; program refused before checking: {} {}", e.code, one_line(&e.message)); return text; }
    };
    RECORD.with(|r| *r.borrow_mut() = Some(Recorded::default()));
    let checked = program(&syntax);
    let recorded = RECORD.with(|r| r.borrow_mut().take()).unwrap_or_default();
    let early = match &checked {
        Err(e) if recorded.outcomes.is_empty() => Some(e.clone()),
        _ => None,
    };
    if let Err(e) = &checked && recorded.outcomes.values().all(|o| o.is_ok()) {
        let _ = writeln!(text, ";; program refused outside any function: {} {}", e.code, one_line(&e.message));
    }
    let expanded = match prepare(&syntax) { Ok(p) => p, Err(e) => { let _ = writeln!(text, ";; program refused before checking: {} {}", e.code, one_line(&e.message)); return text; } };
    let user = |module: u32| syntax.packages.get(module as usize).is_none_or(|p| !p.1) && !standard.get(module as usize).copied().unwrap_or(false);
    let (counted, judged, kept) = (recorded.counted, recorded.judged, recorded.kept);
    let mut emitter = recorded.declarations.map(|(layouts, signatures, shapes)|
        Emitter::new(&expanded, layouts, signatures, shapes, recorded.guards, recorded.grown, recorded.early, recorded.settled));
    let mut lines = Vec::new();
    // Check the generated constructors before their users, so conversion
    // calls refer to bodies in this core program and need no assumed callee.
    let functions = expanded.declarations.iter().filter_map(|d| match d {
        a::Declaration::Function(f) => Some(f),
        _ => None,
    });
    for f in functions.clone().filter(|f| f.name.starts_with(crate::compiler::refinement::PREFIX))
        .chain(functions.filter(|f| !f.name.starts_with(crate::compiler::refinement::PREFIX))) {
        if f.required || !user(f.module) { continue; }
        let verdict = match (recorded.outcomes.get(&f.name), &early) {
            (Some(Ok(())), _) => "accepted".to_string(),
            (Some(Err(e)), _) => format!("refused {} {}", e.code, one_line(&e.message)),
            (None, Some(e)) => format!("refused-before-bodies {} {}", e.code, one_line(&e.message)),
            (None, None) => "unchecked".to_string(),
        };
        let lowered = match (&mut emitter, recorded.bodies.get(&f.name)) {
            (None, _) => out("declarations refused", ""),
            (_, None) => out("body not checked", "the checker stopped before this function's body"),
            (Some(emitter), Some(body)) => {
                // Only what is written in the source: the checker also judges places of its own making.
                let written = judged.get(&f.name).into_iter().flatten().filter(|(start, end)| start < end && source.get(*start..*end).is_some()).copied().collect();
                UNVISITED.with(|u| *u.borrow_mut() = written);
                emitter.kept = kept.get(&f.name).cloned().unwrap_or_default();
                emitter.handed.borrow_mut().clear();
                emitter.accepted = verdict == "accepted";
                emitter.function(f, body).map_err(|o| match o.detail.split_once("..").and_then(|(start, end)| source.get(start.parse().ok()?..end.parse().ok()?)) {
                    Some(text) if o.reason == UNLOWERED => Out { reason: UNLOWERED, detail: one_line(text) },
                    _ => o,
                })
            }
        };
        match lowered {
            Ok(core) => lines.push((f.name.clone(), verdict, Ok(core))),
            Err(o) => lines.push((f.name.clone(), verdict, Err(o))),
        }
    }
    // What each function's check took, for the report of how far the comparison reaches.
    for (name, _, _) in &lines {
        if let Some([shared, unique, writes, moves, disposals]) = counted.get(name) { let _ = writeln!(text, ";; loans {} {shared} {unique} {writes} {moves} {disposals}", atom(name)); }
    }
    for (name, verdict, lowered) in &lines {
        match lowered {
            Ok(core) => { let _ = writeln!(text, ";; function {} core={} compiler={}", atom(name), core.0, verdict); }
            Err(o) => { let _ = writeln!(text, ";; function {} outside={} ({}) compiler={}", atom(name), o.reason.replace(' ', "-"), one_line(&o.detail), verdict); }
        }
    }
    if let Some(emitter) = emitter {
        for decl in &emitter.adt_text { text.push_str(decl); text.push('\n'); }
        for decl in emitter.externs.values() { text.push_str(&decl.1); text.push('\n'); }
    }
    for (_, _, lowered) in &lines { if let Ok(core) = lowered { text.push_str(&core.1); text.push('\n'); } }
    text
}

fn text_or_skip(lines: &[String]) -> String { if lines.is_empty() { "(skip)".into() } else { lines.join(" ") } }

/// Which of a signature's lifetimes a core type of it names, in order.
fn lifetimes_in(ty: &str, lts: &[String]) -> Vec<String> {
    ty.split(['(', ')', ' ']).filter(|w| lts.iter().any(|l| l == w)).map(str::to_string).collect()
}
/// Whether an argument of this core type is a `&mut` whose own lifetime the place's type names.
fn stored_whole(ty: &str, held: &str, lts: &[String]) -> bool {
    ty.strip_prefix("(&mut ").and_then(|t| t.split_once(' ')).is_some_and(|(l, _)| lifetimes_in(held, lts).iter().any(|h| h == l))
}

/// `(lt ..)` and `(outlives ..)` of a core signature, where there are any.
fn lifetimes_text(lts: &[String], outlives: &[(String, String)]) -> String {
    let mut text = String::new();
    if !lts.is_empty() { let _ = write!(text, " (lt {})", lts.join(" ")); }
    if !outlives.is_empty() { let _ = write!(text, " (outlives {})", outlives.iter().map(|(a, b)| format!("({a} {b})")).collect::<Vec<_>>().join(" ")); }
    text
}

/// What is given its arguments, as its signature in the core: a function, or a constructor, whose
/// parameters are its fields.
#[derive(Clone)]
struct Asked { name: String, id: String, lts: Vec<String>, outlives: Vec<(String, String)>, params: Vec<String> }

/// What a type is in the core.
#[derive(Clone, Debug, PartialEq)]
enum Shape {
    /// A number, or a value whose parts the core does not see and which holds no reference.
    Int,
    Ref { mutable: bool, pointee: Option<(String, usize)> },
    /// A declared record or sum: its core name and number of lifetime slots.
    Adt(String, usize),
}

/// A record or sum given to the core.
#[derive(Clone, Debug)]
struct Adt {
    name: String,
    nlts: usize,
    record: bool,
    /// Per variant (one for a record): its name and its fields, with the Witchy type each holds
    /// and whether the core sees that type as it is (`false`: folded to `int`).
    variants: Vec<(String, Vec<(String, Ty, bool)>)>,
    /// The declaration's lifetimes, and which of them each field holds, per variant.
    lts: Vec<String>,
    within: Vec<Vec<Vec<String>>>,
}

/// Lifetimes and type parameters in scope while a declaration's or a signature's types are read.
#[derive(Default, Clone)]
struct LtEnv {
    names: BTreeMap<String, String>,
    types: BTreeMap<String, (Ty, Vec<String>)>,
    /// Elided lifetimes take fresh names (a signature's parameters); none may be elided otherwise.
    fresh: Option<Vec<String>>,
}
/// A function-type bound as the parser writes it (`WitchyFn1<&mut T, R>`, `WitchyOnce0<R>`): the
/// type parameters its call may write the function value's loans into or give them back as (those
/// behind a `&mut` argument, and the result), when its arguments and result are type parameters or
/// numbers. `None` for another bound, `Some(None)` for a function type not of that form.
fn function_bound(bound: &str, generics: &[String]) -> Option<Option<Vec<String>>> {
    let rest = bound.strip_prefix("WitchyFn").or_else(|| bound.strip_prefix("WitchyOnce"))?;
    let rest = rest.trim_start_matches(|c: char| c.is_ascii_digit());
    let Some(inside) = rest.strip_prefix('<').and_then(|r| r.strip_suffix('>')) else { return Some(None) };
    if inside.contains(['<', '\'', '[', '(']) && inside != "()" && !inside.ends_with(", ()") && !inside.ends_with(",()") { return Some(None); }
    let number = |t: &str| matches!(t, "U8" | "U16" | "U32" | "U64" | "I64" | "F64" | "Bool" | "()");
    let parameter = |t: &str| generics.iter().any(|g| g == t);
    let mut parts: Vec<&str> = inside.split(',').map(str::trim).collect();
    let result = parts.pop()?;
    let mut into = Vec::new();
    if parameter(result) { into.push(result.to_string()); } else if !number(result) { return Some(None); }
    for argument in parts {
        if let Some(behind) = argument.strip_prefix("&mut ") {
            if parameter(behind) { into.push(behind.to_string()); } else if !number(behind) { return Some(None); }
        } else {
            let plain = argument.strip_prefix('&').unwrap_or(argument).trim();
            if !parameter(plain) && !number(plain) { return Some(None); }
        }
    }
    Some(Some(into))
}

/// The type parameters a trait bound with type arguments names (`From<T>`), when its arguments
/// are type parameters or numbers. `None` for a bound of another form.
fn trait_bound(bound: &str, generics: &[String]) -> Option<Vec<String>> {
    let (name, rest) = bound.split_once('<')?;
    let inside = rest.strip_suffix('>')?;
    if !name.chars().all(|c| c.is_alphanumeric() || c == '_') || inside.contains(['<', '[', '(', '=']) { return None; }
    let number = |t: &str| matches!(t, "U8" | "U16" | "U32" | "U64" | "I64" | "F64" | "Bool");
    let mut named = Vec::new();
    for argument in inside.split(',').map(str::trim) {
        if generics.iter().any(|g| g == argument) { named.push(argument.to_string()); }
        // A shared reference to a number for a named lifetime (`&'a U64`): that lifetime.
        else if let Some((lifetime, to)) = argument.strip_prefix("&'").and_then(|rest| rest.split_once(' ')) {
            if !number(to.trim()) || !lifetime.chars().all(|c| c.is_alphanumeric() || c == '_') { return None; }
            named.push(format!("'{lifetime}"));
        }
        else if argument.contains(['&', '\'']) || !number(argument) { return None; }
    }
    Some(named)
}

impl LtEnv {
    fn lt(&mut self, written: Option<&str>) -> R<String> {
        match written {
            Some("'static") => Ok("static".into()),
            // A field that borrows its record's own field (`'self.text`, OWNERSHIP-DESIGN §8):
            // the core has no lifetime that is a record's own.
            Some(name) if name.starts_with("'self.") => out("field borrowing its own record", name.to_string()),
            Some(name) if name != "'_" => match self.names.get(name) {
                Some(core) => Ok(core.clone()),
                None => out("lifetime", format!("lifetime `{name}` not in scope")),
            },
            _ => match &mut self.fresh {
                Some(fresh) => { let name = format!("e{}", fresh.len()); fresh.push(name.clone()); Ok(name) }
                None => out("elided lifetime", "an elided lifetime where none can be"),
            },
        }
    }
}

struct Emitter<'p> {
    layouts: Types,
    /// The brands the checker made in the bodies, each by the name it is shown with: made
    /// again here, as these types are the ones read before any body was.
    brands: BTreeMap<String, Ty>,
    /// The checker's reading of the declared types, for the bounds their fields imply.
    shapes: std::rc::Rc<super::lifetimes::Shapes>,
    signatures: BTreeMap<String, Signature>,
    functions: BTreeMap<&'p str, &'p a::Function>,
    records: BTreeMap<&'p str, (&'p [String], &'p [String], &'p [(String, a::Type)])>,
    sums: BTreeMap<&'p str, (&'p [String], &'p [String], &'p [(String, Option<a::Type>)])>,
    aliases: BTreeSet<&'p str>,
    adts: std::collections::HashMap<Ty, std::result::Result<Adt, (&'static str, String)>>,
    building: std::collections::HashSet<Ty>,
    adt_text: Vec<String>,
    used: BTreeSet<String>,
    /// Callees known by their signature, by key and type arguments: core name and declaration.
    externs: BTreeMap<String, (String, String)>,
    /// Core names of the functions emitted with bodies, by Witchy name.
    bodies: BTreeMap<String, String>,
    guards: BTreeSet<(usize, usize)>,
    grown: BTreeMap<(usize, usize), BTreeSet<usize>>,
    /// Where an operand worked out before the rest of its statement is written (`early_operands`).
    early: BTreeSet<(usize, usize)>,
    /// Of the function being written: the names of what the caller keeps (`record_kept`), and
    /// those among them handed over where they were last named.
    kept: BTreeMap<String, BTreeSet<u32>>,
    handed: std::cell::RefCell<BTreeSet<String>>,
    accepted: bool,
    settled: Settled,
    /// The record each `packer` gives its two values back in.
    packed: BTreeMap<String, String>,
}

impl<'p> Emitter<'p> {
    fn new(program: &'p a::Program, layouts: Types, signatures: BTreeMap<String, Signature>, shapes: std::rc::Rc<super::lifetimes::Shapes>, guards: BTreeSet<(usize, usize)>, grown: BTreeMap<(usize, usize), BTreeSet<usize>>, early: BTreeSet<(usize, usize)>, settled: Settled) -> Self {
        let mut functions = BTreeMap::new();
        let mut records = BTreeMap::new();
        let mut sums = BTreeMap::new();
        let mut aliases = BTreeSet::new();
        for declaration in &program.declarations {
            match declaration {
                a::Declaration::Function(f) => { functions.insert(f.name.as_str(), f); }
                a::Declaration::Record { name, lifetimes, generics, fields, .. } => { records.insert(name.as_str(), (lifetimes.as_slice(), generics.as_slice(), fields.as_slice())); }
                a::Declaration::Sum { name, lifetimes, generics, variants, .. } => { sums.insert(name.as_str(), (lifetimes.as_slice(), generics.as_slice(), variants.as_slice())); }
                a::Declaration::Alias { name, .. } => { aliases.insert(name.as_str()); }
                _ => {}
            }
        }
        let used = ["int", "raw", "pt", "range", "atok", "alloc", "counted", "node", "Parts", "Halves", "CellSplit", "Contents", "static"].iter().map(|s| s.to_string()).collect();
        Emitter { layouts, brands: BTreeMap::new(), shapes, signatures, functions, records, sums, aliases, adts: Default::default(), building: Default::default(), adt_text: Vec::new(), used, kept: BTreeMap::new(), handed: Default::default(), accepted: false, externs: BTreeMap::new(), bodies: BTreeMap::new(), guards, grown, early, settled, packed: BTreeMap::new() }
    }

    fn fresh_name(&mut self, wanted: &str) -> String {
        let base = atom(wanted);
        let mut name = base.clone();
        let mut n = 1;
        while self.used.contains(&name) || name.parse::<i64>().is_ok() { name = format!("{base}~{n}"); n += 1; }
        self.used.insert(name.clone());
        name
    }

    /// Whether a value of `t` may hold a reference.
    fn lends(&self, t: Ty) -> bool { self.layouts.carries(t) }

    fn shape(&mut self, t: Ty) -> R<Shape> {
        match t {
            Ty::Unit | Ty::Unsigned(_) | Ty::I64 | Ty::F64 | Ty::Bool => Ok(Shape::Int),
            Ty::Borrow { mutable, pointee } => {
                let p = pointee.ty();
                match self.shape(p)? {
                    Shape::Int => Ok(Shape::Ref { mutable, pointee: None }),
                    Shape::Adt(name, n) => Ok(Shape::Ref { mutable, pointee: Some((name, n)) }),
                    Shape::Ref { .. } => {
                        let slot = self.adt(p)?;
                        Ok(Shape::Ref { mutable, pointee: Some((slot.name, slot.nlts)) })
                    }
                }
            }
            // A type parameter is a lifetime of its own (wasm-references.md, "Lifetimes"): in a
            // generic body its value is a shared reference with that lifetime, which the body
            // can only move, copy (when it is `Copy`), store and hand on.
            Ty::Const(_) => out("type", "a const argument is not a value"),
            Ty::Param { .. } => Ok(Shape::Ref { mutable: false, pointee: None }),
            Ty::Token(..) => out("permission token", self.show(t)),
            Ty::Aggregate(_) | Ty::Sum(_) => match self.adt(t) {
                Ok(adt) => Ok(Shape::Adt(adt.name, adt.nlts)),
                Err(o) if o.reason != "symbolic array" && !self.lends(t) && !self.layouts.holds_token(t) => { let _ = o; Ok(Shape::Int) }
                Err(o) => Err(o),
            },
            // What holds its elements in memory holds what they hold: one element stands for all,
            // as the checker keeps one set of loans for them.
            Ty::Slice(_) | Ty::OwnedBox(_) | Ty::Allocation(_) if self.stored(t).is_some_and(|element| self.lends(element)) => {
                let adt = self.adt(t)?;
                Ok(Shape::Adt(adt.name, adt.nlts))
            }
            Ty::Slice(_) | Ty::OwnedBox(_) | Ty::Allocation(_) | Ty::Pointer(..) | Ty::Console | Ty::Input | Ty::Allocator | Ty::Host(_) => {
                if self.lends(t) { return out("container holding references", self.show(t)); }
                if self.layouts.holds_token(t) { return out("permission token", self.show(t)); }
                Ok(Shape::Int)
            }
        }
    }

    /// The type of the elements a slice, a box or an allocation holds in memory.
    fn stored(&self, t: Ty) -> Option<Ty> {
        match t {
            Ty::Slice(id) if !self.layouts.is_str(id) => Some(self.layouts.slice_element(id)),
            Ty::OwnedBox(id) | Ty::Allocation(id) => Some(self.layouts.element_layouts()[id as usize].element),
            _ => None,
        }
    }

    fn show(&self, t: Ty) -> String { self.layouts.type_name(t).unwrap_or_else(|_| format!("{t:?}")) }

    /// How many lifetime slots a value of `t` has in the core, in the order `walk` reads them.
    fn slots(&mut self, t: Ty) -> R<usize> {
        // A scalar argument has no value and carries no lifetime.
        if matches!(t, Ty::Const(_)) { return Ok(0); }
        Ok(match self.shape(t)? {
            Shape::Int => 0,
            Shape::Ref { pointee, .. } => 1 + pointee.map_or(0, |p| p.1),
            Shape::Adt(_, n) => n,
        })
    }

    /// Whether the compiler made this record and so wrote no lifetimes on it: a closure's, or a
    /// generator's (the record whose `next` is the generator's step).
    fn compiler_made(&self, record: &str) -> bool {
        record.starts_with("Closure#") || self.functions.get(format!("{record}.next").as_str()).is_some_and(|f| matches!(f.made, Some(a::Made::Step { .. })))
    }

    /// The core declaration of a record or sum, made once.
    fn adt(&mut self, t: Ty) -> R<Adt> {
        if let Some(done) = self.adts.get(&t) {
            return done.clone().map_err(|(reason, detail)| Out { reason, detail });
        }
        if self.building.contains(&t) { return out("recursive type", self.show(t)); }
        // Written through a `&` to it (`Shared<T>`, `Cell<T>`): its lifetimes are invariant and a
        // `&` to it is a place, neither of which the core's shared reference is.
        if self.lends(t) && self.layouts.interior(t) { return out("value changed through a shared reference", self.show(t)); }
        self.building.insert(t);
        let made = self.make_adt(t);
        self.building.remove(&t);
        self.adts.insert(t, made.as_ref().map(|a| a.clone()).map_err(|o| (o.reason, o.detail.clone())));
        made
    }

    fn make_adt(&mut self, t: Ty) -> R<Adt> {
        // A reference in addressable storage is a one-field record in
        // the core. Its field has exactly the inner reference's origins.
        if matches!(t, Ty::Borrow { .. } | Ty::Param { .. }) {
            let n = self.slots(t)?;
            let names: Vec<String> = (0..n).map(|i| format!("r{i}")).collect();
            let field = self.with_names(t, &names);
            let name = self.fresh_name("ReferenceSlot");
            self.adt_text.push(format!("(struct {name} (lt {}) ({SLOT} {field}))", names.join(" ")));
            return Ok(Adt { name: name.clone(), nlts: n, record: true,
                variants: vec![(name, vec![(SLOT.into(), t, true)])], within: vec![vec![names.clone()]], lts: names });
        }
        if let Some(element) = self.stored(t) {
            let n = self.slots(element)?;
            let names: Vec<String> = (0..n).map(|i| format!("p{i}")).collect();
            let field = self.with_names(element, &names);
            let field = if self.held(element)? { format!("(& static {field})") } else { field };
            let name = self.fresh_name("Elements");
            self.adt_text.push(format!("(struct {name} (lt {}) (each {field}))", names.join(" ")));
            return Ok(Adt { name: name.clone(), nlts: n, record: true,
                variants: vec![(name, vec![("each".into(), element, true)])], within: vec![vec![names.clone()]], lts: names });
        }
        // The core uses one numbered field per element. An open length
        // has no such list, and is never a record with zero fields.
        if self.layouts.get(t).is_some_and(|a| matches!(a.kind, Kind::Array(_, Extent::Open(_)))) {
            return out("symbolic array", "the loan core requires a concrete array length");
        }
        // A fixed array is a flat record in the core. Its elements share the lifetimes of the
        // one element type, as `[&'a mut T; 2]` says and as the checker keeps one set of loans
        // for the array: what one element holds, every element may.
        if let Ty::Aggregate(i) = t
            && let Some((element, fields)) = self.layouts.get(t).and_then(|a| match a.kind { super::super::semantic_types::Kind::Array(element, _) => Some((element, a.fields.clone())), _ => None })
        {
            let one = self.slots(element)?;
            let mut variants = Vec::new();
            let mut core_fields = Vec::new();
            for field in fields {
                let names: Vec<String> = (0..one).map(|k| format!("p{k}")).collect();
                let leaf = self.with_names(field.ty, &names);
                let leaf = if self.held(field.ty)? { format!("(& static {leaf})") } else { leaf };
                core_fields.push((field.name, field.ty, true, leaf));
            }
            let name = self.fresh_name(&format!("Array{}", i));
            let lts: Vec<String> = (0..one).map(|k| format!("p{k}")).collect();
            let mut decl = format!("(struct {name}");
            if !lts.is_empty() { let _ = write!(decl, " (lt {})", lts.join(" ")); }
            for (fname, _, _, leaf) in &core_fields { let _ = write!(decl, " ({} {leaf})", atom(fname)); }
            decl.push(')');
            self.adt_text.push(decl);
            variants.push((name.clone(), core_fields.into_iter().map(|(n, t, s, _)| (n, t, s)).collect::<Vec<_>>()));
            let within = vec![vec![lts.clone(); variants[0].1.len()]];
            return Ok(Adt { name, nlts: lts.len(), record: true, variants, within, lts });
        }
        // A tuple or a record with no name ties nothing: each field has lifetimes of its own.
        if self.layouts.nominal(t).is_none() && let Some(fields) = self.layouts.get(t).map(|a| a.fields.clone()) {
            let (mut made, mut within, mut lts) = (Vec::new(), Vec::new(), Vec::new());
            let name = self.fresh_name("Tuple");
            let mut decl = String::new();
            for field in fields {
                let seen = match self.shape(field.ty)? {
                    Shape::Int => matches!(field.ty, Ty::Unit | Ty::Unsigned(_) | Ty::I64 | Ty::F64 | Ty::Bool),
                    Shape::Adt(..) if self.layouts.holds_token(field.ty) => return out("permission token", format!("{} in a field", self.show(field.ty))),
                    _ => true,
                };
                let names: Vec<String> = (0..self.slots(field.ty)?).map(|k| format!("p{}_{k}", made.len())).collect();
                let leaf = self.with_names(field.ty, &names);
                let leaf = if self.held(field.ty)? { format!("(& static {leaf})") } else { leaf };
                let _ = write!(decl, " ({} {leaf})", atom(&field.name));
                made.push((field.name, field.ty, seen));
                lts.extend(names.iter().cloned());
                within.push(names);
            }
            self.adt_text.push(format!("(struct {name}{}{decl})", if lts.is_empty() { String::new() } else { format!(" (lt {})", lts.join(" ")) }));
            return Ok(Adt { name: name.clone(), nlts: lts.len(), record: true, variants: vec![(name, made)], within: vec![within], lts });
        }
        let shown = self.show(t);
        let Some(nominal) = self.layouts.nominal(t).map(str::to_string) else { return out("anonymous record or sum", shown) };
        let args = self.layouts.arguments(t);
        // Declaration lifetimes, then the slots of each type argument.
        let (decl_lts, generics): (Vec<String>, Vec<String>) = if let Some((l, g, _)) = self.records.get(nominal.as_str()) { (l.to_vec(), g.to_vec()) }
            else if let Some((l, g, _)) = self.sums.get(nominal.as_str()) { (l.to_vec(), g.to_vec()) }
            else if nominal == "Result" { (Vec::new(), vec!["T".into(), "E".into()]) }
            else { return out("type without a declaration", shown) };
        if generics.len() != args.len() { return out("type without a declaration", format!("{shown}: arguments")); }
        let mut env = LtEnv::default();
        // A closure's record is made by the compiler and declares no lifetimes: each reference
        // it captured has one of its own. A generator's that names its lifetimes is read as any.
        if self.compiler_made(&nominal) && decl_lts.iter().all(|l| l.contains('#')) { env.fresh = Some(Vec::new()); }
        let mut lts = Vec::new();
        for (i, l) in decl_lts.iter().enumerate() { let core = format!("d{i}"); env.names.insert(l.clone(), core.clone()); lts.push(core); }
        for (g, arg) in generics.iter().zip(&args) {
            let n = self.slots(*arg)?;
            let mine: Vec<String> = (0..n).map(|k| format!("p{}_{k}", lts.len())).collect();
            lts.extend(mine.iter().cloned());
            env.types.insert(g.clone(), (*arg, mine));
        }
        let mut variants = Vec::new();
        let mut within = Vec::new();
        let record;
        if let Some(agg) = self.layouts.get(t).cloned() {
            record = true;
            let written = self.records.get(nominal.as_str()).map(|r| r.2.to_vec()).unwrap_or_default();
            let mut fields = Vec::new();
            let mut inner = Vec::new();
            for field in &agg.fields {
                let Some((_, ast)) = written.iter().find(|(n, _)| *n == field.name) else { return out("type without a declaration", format!("{shown}.{}", field.name)) };
                let (leaf, seen, names) = self.leaf(ast, field.ty, &mut env)?;
                fields.push((field.name.clone(), field.ty, seen, leaf));
                inner.push(names);
            }
            within.push(inner);
            variants.push((String::new(), fields));
        } else if let Some(sum) = self.layouts.sum(t).cloned() {
            record = false;
            let written: Vec<(String, Option<a::Type>)> = match self.sums.get(nominal.as_str()) {
                Some(s) => s.2.to_vec(),
                None => vec![("Ok".into(), Some(a::Type::Named("T".into(), vec![]))), ("Err".into(), Some(a::Type::Named("E".into(), vec![])))],
            };
            for (name, arm) in sum.names.iter().zip(&sum.arms) {
                let Some((_, ast)) = written.iter().find(|(n, _)| n == name) else { return out("type without a declaration", format!("{shown}.{name}")) };
                let mut fields = Vec::new();
                let mut inner = Vec::new();
                match ast {
                    None => {}
                    Some(_) if *arm == Ty::Unit => {}
                    // `Both(&'m mut W<'a>, &'a U64)`: a variant of the core has the fields itself.
                    Some(a::Type::Record(several)) if self.layouts.nominal(*arm).is_none() && let Some(payload) = self.layouts.get(*arm).map(|a| a.fields.clone()) => {
                        for (label, ast) in several {
                            let Some(field) = payload.iter().find(|f| f.name == *label) else { return out("type without a declaration", format!("{shown}.{name}.{label}")) };
                            let (leaf, seen, names) = self.leaf(ast, field.ty, &mut env)?;
                            fields.push((label.clone(), field.ty, seen, leaf));
                            inner.push(names);
                        }
                    }
                    Some(ast) => { let (leaf, seen, names) = self.leaf(ast, *arm, &mut env)?; fields.push(("0".to_string(), *arm, seen, leaf)); inner.push(names); }
                }
                within.push(inner);
                variants.push((name.clone(), fields));
            }
        } else {
            return out("anonymous record or sum", shown);
        }
        if let Some(fresh) = env.fresh.take() {
            // The body was checked where the references were captured, with what was known there
            // of how their lifetimes compare. A lifetime of its own for each loses that, which is
            // felt only where a `&mut` to references is held: what is written through it must
            // live as long as what was there.
            for (_, ty, _, _) in variants.iter().flat_map(|(_, fields)| fields.iter()) {
                if matches!(ty, Ty::Borrow { mutable: true, .. }) && self.slots(*ty)? > 1 { return out("elided lifetime", format!("{shown} holds a `&mut` to references")); }
            }
            lts.extend(fresh);
        }
        // A type argument's lifetime that no field holds (`Vec<T>`, whose `T`s are in memory the
        // core does not see): its loans are the container's, which the core cannot follow.
        for l in &lts {
            let held = variants.iter().flat_map(|(_, fs)| fs.iter()).any(|(_, _, _, leaf)| leaf.split(|c: char| c == ' ' || c == '(' || c == ')').any(|w| w == l));
            if !held { return out("container holding references", shown); }
        }
        let name = self.fresh_name(&shown);
        if record { variants[0].0 = name.clone(); }
        let mut decl = String::new();
        let lt_decl = if lts.is_empty() { String::new() } else { format!(" (lt {})", lts.join(" ")) };
        if record {
            let _ = write!(decl, "(struct {name}{lt_decl}");
            for (fname, _, _, leaf) in &variants[0].1 { let _ = write!(decl, " ({} {leaf})", atom(fname)); }
            decl.push(')');
        } else {
            let _ = write!(decl, "(type {name}{lt_decl}");
            for (vname, fields) in &variants {
                let _ = write!(decl, " ({}", atom(vname));
                for (_, _, _, leaf) in fields { let _ = write!(decl, " {leaf}"); }
                decl.push(')');
            }
            decl.push(')');
        }
        self.adt_text.push(decl);
        Ok(Adt { name, nlts: lts.len(), record, within, lts, variants: variants.into_iter().map(|(v, f)| (v, f.into_iter().map(|(n, t, s, _)| (n, t, s)).collect())).collect() })
    }

    /// Whether a field or element of this type is a record or sum the core sees into. The core's
    /// fields are numbers and references, so such a value is kept behind a `&'static` of its own,
    /// made by an extern that borrows nothing (`Body::store`, `Body::take`): the field holds what
    /// the value holds, at the same lifetimes with the same variance, and lends nothing else.
    fn held(&mut self, t: Ty) -> R<bool> { Ok(matches!(self.shape(t)?, Shape::Adt(..)) && !self.layouts.holds_token(t)) }

    /// A field's core type, whether the core sees into the field, and its lifetimes as the
    /// declaration names them: a number or a reference; a record or sum behind `&'static`
    /// (`held`); or `int` for a value the core does not see into, which holds no reference
    /// (`false`).
    fn leaf(&mut self, ast: &a::Type, t: Ty, env: &mut LtEnv) -> R<(String, bool, Vec<String>)> {
        let mut names = Vec::new();
        match self.shape(t)? {
            Shape::Int => {
                let seen = matches!(t, Ty::Unit | Ty::Unsigned(_) | Ty::I64 | Ty::F64 | Ty::Bool);
                Ok(("int".into(), seen, names))
            }
            Shape::Ref { .. } => { self.walk(ast, t, env, &mut names)?; Ok((self.with_names(t, &names), true, names)) }
            Shape::Adt(..) if self.held(t)? => { self.walk(ast, t, env, &mut names)?; Ok((format!("(& static {})", self.with_names(t, &names)), true, names)) }
            Shape::Adt(..) => out("permission token", format!("{} in a field", self.show(t))),
        }
    }

    /// A type's lifetime slots as written (`walk` order: a reference's own, then its pointee's; a
    /// record's or sum's declared ones, then each type argument's).
    fn walk(&mut self, ast: &a::Type, t: Ty, env: &mut LtEnv, names: &mut Vec<String>) -> R<()> {
        let n = self.slots(t)?;
        if n == 0 { return Ok(()); }
        if let a::Type::Named(g, args) = ast && args.is_empty() && let Some((_, given)) = env.types.get(g) {
            names.extend(given.iter().cloned());
            return Ok(());
        }
        match (ast, self.shape(t)?) {
            (a::Type::Borrow { lifetime, inner, .. }, Shape::Ref { .. }) => {
                names.push(env.lt(lifetime.as_deref())?);
                let Ty::Borrow { pointee, .. } = t else { unreachable!() };
                self.walk(inner, pointee.ty(), env, names)
            }
            (a::Type::Named(name, args), Shape::Adt(..)) => {
                if self.aliases.contains(name.as_str()) { return out("type alias", name.clone()); }
                // A closure's or generator's record: after its type arguments' lifetimes, one for
                // each reference it holds (`make_adt`).
                let (made, start) = (self.compiler_made(name), names.len());
                let rest = |names: &mut Vec<String>, env: &mut LtEnv| -> R<()> { if made { while names.len() < start + n { names.push(env.lt(None)?); } } Ok(()) };
                let declared = self.records.get(name.as_str()).map(|r| r.0.len()).or_else(|| self.sums.get(name.as_str()).map(|s| s.0.len())).unwrap_or(0);
                let written: Vec<&a::Type> = args.iter().filter(|a| matches!(a, a::Type::Lifetime(_))).collect();
                if written.is_empty() { for _ in 0..declared { names.push(env.lt(None)?); } }
                else if written.len() == declared { for l in written { let a::Type::Lifetime(l) = l else { unreachable!() }; names.push(env.lt(Some(l))?); } }
                else { return out("lifetime", format!("{} lifetime arguments", ast.render())); }
                let type_args: Vec<&a::Type> = args.iter().filter(|a| !matches!(a, a::Type::Lifetime(_))).collect();
                let sem_args = match self.stored(t) { Some(element) => vec![element], None => self.layouts.arguments(t) };
                if type_args.len() != sem_args.len() {
                    if sem_args.iter().all(|s| self.slots(*s).ok() == Some(0)) { return rest(names, env); }
                    return out("type written another way", ast.render());
                }
                for (ast_arg, sem) in type_args.into_iter().zip(sem_args) { self.walk(ast_arg, sem, env, names)?; }
                rest(names, env)
            }
            (a::Type::Record(written), Shape::Adt(..)) if self.layouts.nominal(t).is_none() && let Some(fields) = self.layouts.get(t).map(|a| a.fields.clone()) => {
                for field in fields {
                    let Some((_, ast)) = written.iter().find(|(label, _)| *label == field.name) else { return out("type written another way", ast.render()) };
                    self.walk(ast, field.ty, env, names)?;
                }
                Ok(())
            }
            (a::Type::Slice(inner), Shape::Adt(..)) if let Some(element) = self.stored(t) => self.walk(inner, element, env, names),
            (a::Type::Array { element, .. }, Shape::Adt(..)) if matches!(t, Ty::Aggregate(_)) => {
                let element_ty = self.layouts.get(t).and_then(|a| match a.kind { super::super::semantic_types::Kind::Array(e, _) => Some(e), _ => None })
                    .ok_or_else(|| Out { reason: "array", detail: self.show(t) })?;
                self.walk(element, element_ty, env, names)
            }
            _ => out("type written another way", format!("{} for {}", ast.render(), self.show(t))),
        }
    }

    /// A core type for `t` with these lifetime names in `walk` order.
    fn with_names(&mut self, t: Ty, names: &[String]) -> String {
        match self.shape(t) {
            Ok(Shape::Int) | Err(_) => "int".into(),
            Ok(Shape::Ref { mutable, pointee }) => {
                let kw = if mutable { "&mut" } else { "&" };
                match pointee {
                    None => format!("({kw} {} int)", names[0]),
                    Some((name, 0)) => format!("({kw} {} {name})", names[0]),
                    Some((name, _)) => format!("({kw} {} ({name} {}))", names[0], names[1..].join(" ")),
                }
            }
            Ok(Shape::Adt(name, 0)) => name,
            Ok(Shape::Adt(name, _)) => format!("({name} {})", names.join(" ")),
        }
    }

    /// A local's core type: its own lifetime names.
    fn local_ty(&mut self, t: Ty) -> R<String> {
        let n = self.slots(t)?;
        let names: Vec<String> = (0..n).map(|i| format!("l{i}")).collect();
        Ok(self.with_names(t, &names))
    }

    /// A function's signature in the core: lifetime names, outlives pairs, parameter types and
    /// result, for these type arguments.
    fn signature_with(&mut self, f: &a::Function, sig_params: &[Ty], sig_result: Ty, generics: &[(String, Ty, Vec<String>)]) -> R<(Vec<String>, Vec<(String, String)>, Vec<String>, String)> {
        // A bound that names a lifetime (`I: Peek<Item = Holder<'z>>`) ties a type parameter's
        // loans to it in a way the core's `outlives` does not say.
        // A bound that is a lifetime alone (`W: 'static`) is read below, as `T: 'a` is.
        let lifetime_alone = |b: &str| b.starts_with('\'') && b[1..].chars().all(|c| c.is_alphanumeric() || c == '_');
        if f.bounds.iter().flatten().any(|b| b.contains('\'') && !lifetime_alone(b) && trait_bound(b, &f.generics).is_none()) || f.projections.iter().any(|p| p.ty.names_lifetime()) {
            return out("bound naming a lifetime", f.name.clone());
        }
        // A constructed predicate can introduce lifetime ties outside
        // a type parameter's own bounds. The core has no binder for an
        // arbitrary reborrow or syntax for these receiver constraints.
        for (receiver, bounds) in &f.predicates {
            if receiver.names_lifetime() || bounds.iter().any(|b| b.contains('\'')) {
                return out("bound naming a lifetime", format!("{} where {}", f.name, receiver.render()));
            }
            if bounds.iter().any(|b| b.contains('<') && !b.starts_with("#range:")) {
                return out("bound with type arguments", format!("{} where {}", f.name, receiver.render()));
            }
        }
        // A function type's `call` may write what the function value holds into what its `&mut`
        // arguments point at (wasm-references.md, "Flow-sensitive loans").
        // And a function type's result that is a reference borrows from the function value or
        // from its argument, by a rule of the checker's own. A function type with no `&mut` and
        // no reference in its result has neither: nothing to write through, nothing lent back.
        let plain = |b: &str| !b.contains("&mut") && !b.contains("for<") && !b.split_once("->").is_some_and(|(_, result)| result.contains('&'));
        // A function type whose arguments and result are type parameters or numbers is read: what
        // the function value borrows outlives what a `&mut` argument's type or the result's type
        // can hold (`function_bound`), which is those two rules said as `outlives`.
        // A function value given a type that carries no loans has nothing to write or give back.
        let holds = |i: usize| f.generics.get(i).and_then(|g| generics.iter().find(|(name, ..)| name == g)).is_none_or(|(_, _, names)| !names.is_empty());
        if f.bounds.iter().enumerate().any(|(i, bounds)| holds(i) && bounds.iter().any(|b| matches!(function_bound(b, &f.generics), Some(None)) || ((b.contains("fn(") || b.contains("fn (")) && !plain(b)))) {
            return out("function type bound", f.name.clone());
        }
        // A brand (`G: Brand`, `Fresh`) is a type, not a value with loans, and ties nothing: what a
        // cell and its token lend is in their methods' lifetimes (docs/library-ghost.md).
        // A bound with type arguments (`U: From<T>`) may tie one type parameter's loans to
        // another's, which the core's signature does not say. One given a type that carries none
        // (the key `&Q` of `get_mut<Q: Equivalent<K>>`) ties nothing.
        let mut tied = !f.projections.is_empty();
        for (i, bounds) in f.bounds.iter().enumerate() {
            let carries = f.generics.get(i).and_then(|g| generics.iter().find(|(name, ..)| name == g)).is_none_or(|(_, _, names)| !names.is_empty());
            tied |= carries && bounds.iter().any(|b| b.contains('<') && function_bound(b, &f.generics).is_none() && trait_bound(b, &f.generics).is_none());
        }
        if tied {
            return out("bound with type arguments", f.name.clone());
        }
        let mut env = LtEnv { fresh: Some(Vec::new()), ..Default::default() };
        let mut lts = Vec::new();
        for (i, l) in f.lifetimes.names.iter().enumerate() { let core = format!("a{i}"); env.names.insert(l.clone(), core.clone()); lts.push(core); }
        for (g, t, names) in generics {
            env.types.insert(g.clone(), (*t, names.clone()));
            lts.extend(names.iter().cloned());
        }
        let mut outlives: Vec<(String, String)> = Vec::new();
        for (x, y) in &f.lifetimes.outlives {
            let (x, y) = (env.lt(Some(x))?, env.lt(Some(y))?);
            if x == "static" || y == "static" { if y != "static" { continue; } return out("static bound", "an outlives bound naming `'static`"); }
            outlives.push((x, y));
        }
        // `T: 'a`: what a `T` carries outlives `'a`.
        for (g, l) in &f.lifetimes.types {
            let Some((_, names)) = env.types.get(g).cloned() else { continue };
            let l = env.lt(Some(l))?;
            if l == "static" { if !names.is_empty() { return out("static bound", format!("{g}: 'static given a value that borrows")); } continue; }
            for n in names { outlives.push((n, l.clone())); }
        }
        // `U: From<T>`: a `U` and a `T` carry the same loans, the most a bound can tie them.
        for (i, bounds) in f.bounds.iter().enumerate() {
            let Some((_, held)) = f.generics.get(i).and_then(|g| env.types.get(g)).cloned() else { continue };
            for other in bounds.iter().filter(|b| function_bound(b, &f.generics).is_none()).filter_map(|b| trait_bound(b, &f.generics)).flatten() {
                let carried = match env.names.get(&other) { Some(lifetime) => vec![lifetime.clone()], None => { let Some((_, carried)) = env.types.get(&other).cloned() else { continue }; carried } };
                for x in &held { for y in &carried { for pair in [(x.clone(), y.clone()), (y.clone(), x.clone())] { if x != y && !outlives.contains(&pair) { outlives.push(pair); } } } }
            }
        }
        // `W: fn(&mut T) -> R`: what a `W` borrows outlives what a `T` and an `R` carry.
        for (i, bounds) in f.bounds.iter().enumerate() {
            let Some((_, held)) = f.generics.get(i).and_then(|g| env.types.get(g)).cloned() else { continue };
            for into in bounds.iter().filter_map(|b| function_bound(b, &f.generics)).flatten().flatten() {
                let Some((_, carried)) = env.types.get(&into).cloned() else { continue };
                for x in &held { for y in &carried { let pair = (x.clone(), y.clone()); if x != y && !outlives.contains(&pair) { outlives.push(pair); } } }
            }
        }
        let mut params = Vec::new();
        let mut own: Vec<Vec<String>> = Vec::new();
        for ((_, ast), t) in f.parameters.iter().zip(sig_params) {
            let mut names = Vec::new();
            self.walk(ast, *t, &mut env, &mut names)?;
            params.push(self.with_names(*t, &names));
            own.push(names);
        }
        let elided = env.fresh.take().unwrap_or_default();
        lts.extend(elided.iter().cloned());
        // Implied bounds: in `&'a T`, every lifetime of `T` outlives `'a`.
        for (names, t) in own.iter().zip(sig_params) {
            if let Ty::Borrow { .. } = t && names.len() > 1 && names[0] != "static" {
                for inner in &names[1..] { if inner != &names[0] && inner != "static" && !outlives.contains(&(inner.clone(), names[0].clone())) { outlives.push((inner.clone(), names[0].clone())); } }
            }
        }
        // The same inside a record or sum given by value, whose lifetimes may be left out where
        // it is written (`slice: Slice<T>` with `items: &'a Vec<T>`): a field `&'a X` says every
        // lifetime of `X` outlives `'a`.
        for (names, t) in own.iter().zip(sig_params) {
            if matches!(t, Ty::Borrow { .. } | Ty::Param { .. }) || names.is_empty() { continue; }
            let Ok(adt) = self.adt(*t) else { continue };
            if adt.lts.len() != names.len() { continue; }
            let given = |l: &String| adt.lts.iter().position(|own| own == l).map(|at| names[at].clone());
            for ((_, fields), within) in adt.variants.iter().zip(&adt.within) {
                for ((_, ft, _), held) in fields.iter().zip(within) {
                    let (Ty::Borrow { .. }, Some((outer, inner))) = (*ft, held.split_first()) else { continue };
                    let Some(outer) = given(outer) else { continue };
                    for l in inner { if let Some(l) = given(l) { let pair = (l, outer.clone()); if pair.0 != pair.1 && pair.0 != "static" && pair.1 != "static" && !outlives.contains(&pair) { outlives.push(pair); } } }
                }
            }
        }
        // And those the fields of a declared type say (`Shapes::implied`): in `Deep<'a, 'b>` with a
        // field `&'b &'a U64`, `'a` outlives `'b`. One left out is a bound the callee is not given.
        let mut implied = BTreeSet::new();
        for (_, t) in &f.parameters { self.shapes.implied_by(t, &f.generics, &mut implied); }
        let core = |name: &String| -> Vec<String> {
            match name.strip_prefix('#') { Some(g) => env.types.get(g).map(|(_, names)| names.clone()).unwrap_or_default(), None => env.names.get(name).cloned().into_iter().collect() }
        };
        for (longer, shorter) in &implied {
            for x in core(longer) { for y in core(shorter) { let pair = (x.clone(), y); if pair.0 != pair.1 && !outlives.contains(&pair) { outlives.push(pair); } } }
        }
        // The result's elided lifetimes: the one lifetime among the parameters, or a `&self`
        // receiver's.
        let mut distinct: Vec<String> = Vec::new();
        // A call trait's `call` the compiler wrote: the one lifetime among its arguments, `self`
        // aside (LIFETIMES-DESIGN §4.5).
        let skip = usize::from(f.made == Some(a::Made::Call) && f.parameters.first().is_some_and(|(n, _)| n == "self"));
        // A generator's step: an item that borrows does so from what the generator holds, by a
        // rule of its own (`Made::Step`). One that borrows nothing has no lifetime to read.
        // Nor is one lowered whose generator holds several `&mut`: the step lends them on side by
        // side, which the core's loan of the whole of `*self` does not allow.
        if matches!(f.made, Some(a::Made::Step { .. })) {
            let unique = sig_params.first().and_then(|t| match t { Ty::Borrow { pointee, .. } => self.layouts.get(pointee.ty()), _ => None })
                .is_some_and(|record| record.fields.iter().filter(|field| matches!(field.ty, Ty::Borrow { mutable: true, .. })).count() > 1);
            if unique || self.slots(sig_result)? > 0 { return out("generator step", f.name.clone()); }
        }
        // `-> impl Trait + 'a`: the core has no type whose lifetimes are a set the hidden type's
        // own do not show.
        if matches!(&f.result, a::Type::Named(marker, _) if marker == "#OpaqueResult") { return out("opaque return", f.name.clone()); }
        // Only a lifetime the signature writes or leaves out: what a `T` carries is the `T`'s.
        let carried = |n: &String| generics.iter().any(|(_, _, names)| names.contains(n));
        for n in own.iter().skip(skip).flatten() { if n != "static" && !carried(n) && !distinct.contains(n) { distinct.push(n.clone()); } }
        // A receiver lent in parts is several parameters, `self#…` (lifetimes.rs, "Elision").
        let receivers: BTreeSet<String> = f.parameters.iter().zip(&own).take_while(|((n, _), _)| skip == 0 && (n == "self" || n.starts_with("self#")))
            .filter(|((_, t), _)| matches!(t, a::Type::Borrow { .. })).filter_map(|(_, names)| names.first().cloned()).collect();
        let elide = match receivers.len() {
            0 => (distinct.len() == 1).then(|| distinct[0].clone()),
            1 => receivers.into_iter().next(),
            _ => None,
        };
        let mut renv = env.clone();
        renv.fresh = None;
        let result = self.lower_result(&f.result, sig_result, &mut renv, elide.as_deref())
            .map_err(|o| if o.reason == "elided lifetime" { Out { detail: format!("{} of `{}`", o.detail, f.name), ..o } } else { o })?;
        Ok((lts, outlives, params, result))
    }

    fn lower_result(&mut self, ast: &a::Type, t: Ty, env: &mut LtEnv, elide: Option<&str>) -> R<String> {
        let mut names = Vec::new();
        let mut env2 = env.clone();
        env2.fresh = Some(Vec::new());
        self.walk(ast, t, &mut env2, &mut names)?;
        let made = env2.fresh.unwrap_or_default();
        if !made.is_empty() && elide.is_none() { return out("elided lifetime", "an elided lifetime in a result with no one lifetime to take"); }
        let names: Vec<String> = names.into_iter().map(|n| if made.contains(&n) { elide.unwrap_or("static").to_string() } else { n }).collect();
        Ok(self.with_names(t, &names))
    }

    /// The core name of a callee with these type arguments, declared `extern` once.
    fn callee(&mut self, key: &str, targs: &[Ty]) -> R<String> {
        if targs.is_empty() && let Some(name) = self.bodies.get(key) { return Ok(name.clone()); }
        let shown: Vec<String> = targs.iter().map(|t| self.show(*t)).collect();
        let wanted = if shown.is_empty() { key.to_string() } else { format!("{key}<{}>", shown.join(",")) };
        // Apart from the steps of this translation's own, which are kept by their core names: a
        // program may have a function called `take`.
        let id = format!("fn {wanted}");
        if let Some((name, _)) = self.externs.get(&id) { return Ok(name.clone()); }
        let (lts, outlives, ptys, rty) = self.callee_signature(key, targs)?;
        let name = self.fresh_name(&wanted);
        let decl = format!("(extern {name}{} (params {}) (result {rty}))", lifetimes_text(&lts, &outlives), ptys.iter().enumerate().map(|(i, t)| format!("(x{i} {t})")).collect::<Vec<_>>().join(" "));
        self.externs.insert(id, (name.clone(), decl));
        Ok(name)
    }

    /// A callee's signature in the core with these type arguments, as `signature_with` gives it.
    fn callee_signature(&mut self, key: &str, targs: &[Ty]) -> R<(Vec<String>, Vec<(String, String)>, Vec<String>, String)> {
        let Some(sig) = self.signatures.get(key).cloned() else { return out("callee without a signature", key) };
        let Some(f) = self.functions.get(key).copied() else { return out("callee without a signature", key) };
        let mut params = Vec::new();
        for p in &sig.params { params.push(if targs.is_empty() { *p } else { self.layouts.substitute(*p, sig.definition, targs).map_err(|e| Out { reason: "generic callee", detail: e.message.to_string() })? }); }
        let result = if targs.is_empty() { sig.result } else { self.layouts.substitute(sig.result, sig.definition, targs).map_err(|e| Out { reason: "generic callee", detail: e.message.to_string() })? };
        // Each type parameter is a lifetime of its own (wasm-references.md, "Lifetimes"): the slots
        // of its argument, after the written lifetimes.
        let mut generics = Vec::new();
        for (i, (g, t)) in sig.generics.iter().zip(targs).enumerate() {
            let n = if crate::parser::const_generics::scalar_bound(&sig.bounds[i]).is_some() { 0 }
                else { self.slots(*t)? };
            generics.push((g.clone(), *t, (0..n).map(|k| format!("g{}_{k}", generics.len())).collect::<Vec<_>>()));
        }
        self.signature_with(f, &params, result, &generics)
    }

    /// What a call of this function asks of its arguments (`Asked`).
    fn asked(&mut self, key: &str, targs: &[Ty]) -> R<Asked> {
        let shown: Vec<String> = targs.iter().map(|t| self.show(*t)).collect();
        let (lts, outlives, params, _) = self.callee_signature(key, targs)?;
        Ok(Asked { name: key.to_string(), id: format!("{key}<{}>", shown.join(",")), lts, outlives, params })
    }

    /// The identity function that lets the local passed `&mut` at `place` live as short as the
    /// callee's signature needs (`Body::grow`): it takes the local's value and, beside it, each
    /// other argument that may borrow, and gives the value back. It has a body, which the model
    /// checks, so it is no assumption. Gives its name and the arguments it takes.
    fn grower(&mut self, to: &Asked, place: usize) -> R<Option<(String, Vec<usize>)>> {
        let (key, mut lts, outlives, ptys) = (&to.name, to.lts.clone(), to.outlives.clone(), to.params.clone());
        // `(& L T)` or `(&mut L T)`, as its lifetime and `T`.
        let parts = |text: &str| text.strip_prefix("(&mut ").or_else(|| text.strip_prefix("(& ")).and_then(|t| t.strip_suffix(')')).and_then(|t| t.split_once(' ')).map(|(l, t)| (l.to_string(), t.to_string()));
        let Some((_, held)) = ptys.get(place).filter(|t| t.starts_with("(&mut ")).and_then(|t| parts(t)) else { return Ok(None) };
        if held == "int" { return Ok(None); }
        let mut params = format!("(x {held})");
        let mut taken = Vec::new();
        for (i, ty) in ptys.iter().enumerate() {
            if i == place || ty == "int" { continue; }
            // A `&mut` that may itself be stored there is given and handed back (`Emitter::packer`).
            if stored_whole(ty, &held, &lts) { continue; }
            // A shared reference is given as it is; anything else is lent for the call.
            let lent = if ty.starts_with("(& ") { ty.clone() } else {
                let inner = if ty.starts_with("(&mut ") { parts(ty).map(|p| p.1).unwrap_or_default() } else { ty.clone() };
                let own = format!("w{i}");
                lts.push(own.clone());
                format!("(& {own} {inner})")
            };
            let _ = write!(params, " (x{i} {lent})");
            taken.push(i);
        }
        let id = format!("{} grows {place}", to.id);
        if let Some((name, _)) = self.externs.get(&id) { return Ok(Some((name.clone(), taken))); }
        let name = self.fresh_name(&format!("grow-{key}"));
        let decl = format!("(fn {name}{} (params {params}) (result {held}) (locals ) (body (return (move x))))", lifetimes_text(&lts, &outlives));
        self.externs.insert(id, (name.clone(), decl));
        Ok(Some((name, taken)))
    }

    /// The same for an argument that is a `&mut` the callee may store in the place: a function
    /// takes the local's value and the reference and gives both back, in a record whose lifetimes
    /// they share. Gives its name, the record's, and the two types.
    fn packer(&mut self, to: &Asked, place: usize, given: usize) -> R<Option<(String, String, Vec<String>, String)>> {
        let (key, known, ptys) = (&to.name, &to.lts, &to.params);
        let Some(held) = ptys.get(place).and_then(|t| t.strip_prefix("(&mut ")).and_then(|t| t.strip_suffix(')')).and_then(|t| t.split_once(' ')).map(|(_, t)| t.to_string()) else { return Ok(None) };
        let Some(ty) = ptys.get(given).filter(|t| stored_whole(t, &held, known)).cloned() else { return Ok(None) };
        let mut lts: Vec<String> = Vec::new();
        for l in lifetimes_in(&held, known).into_iter().chain(lifetimes_in(&ty, known)) { if !lts.contains(&l) { lts.push(l); } }
        let id = format!("{} packs {place} {given}", to.id);
        let take = format!("{id} take");
        let names = lts.join(" ");
        if !self.externs.contains_key(&id) {
            let (record, name, store, out) = (self.fresh_name("Packed"), self.fresh_name(&format!("pack-{key}")), self.fresh_name("store"), self.fresh_name("take"));
            self.adt_text.push(format!("(type {record} (lt {names}) (Both (& static {held}) {ty}))"));
            self.externs.insert(format!("{id} store"), (store.clone(), format!("(extern {store} (lt {names}) (params (x {held})) (result (& static {held})))")));
            self.externs.insert(take.clone(), (out.clone(), format!("(extern {out} (lt {names}) (params (x (& static {held}))) (result {held}))")));
            self.externs.insert(id.clone(), (name.clone(), format!("(fn {name} (lt {names}) (params (x {held}) (y {ty})) (result ({record} {names})) (locals (k (& static {held})) (both ({record} {names}))) (body (let k (call {store} (move x))) (let both (con Both (move k) (move y))) (return (move both))))")));
            self.packed.insert(id.clone(), record);
        }
        Ok(Some((self.externs[&id].0.clone(), self.packed[&id].clone(), lts, self.externs[&take].0.clone())))
    }

    /// One function: its core name and text.
    fn function(&mut self, f: &a::Function, body: &[a::Statement]) -> R<(String, String)> {
        let Some(sig) = self.signatures.get(&f.name).cloned() else { return out("callee without a signature", f.name.clone()) };
        // `main`'s parameters are what the run grants it, made by the entry, not given by a caller.
        let mut params = sig.params.clone();
        if params.len() != f.parameters.len() {
            params.clear();
            for (_, t) in &f.parameters { params.push(self.layouts.ty(t).map_err(|e| Out { reason: "type", detail: e.message.to_string() })?); }
        }
        let generics: Vec<(String, Ty, Vec<String>)> = sig.generics.iter().enumerate()
            .map(|(i, g)| {
                let names = if crate::parser::const_generics::scalar_bound(&sig.bounds[i]).is_some() { vec![] }
                    else { vec![format!("g{i}_0")] };
                (g.clone(), Ty::Param { owner: sig.definition, index: i as u32 }, names)
            }).collect();
        let (lts, outlives, ptys, rty) = self.signature_with(f, &params, sig.result, &generics)?;
        let name = self.fresh_name(&f.name);
        self.bodies.insert(f.name.clone(), name.clone());
        let lowered = (|| -> R<String> {
            if self.settled.unmatched_reads.contains(&sig.definition) {
                return out("array snapshot", "cannot match a checked index to its source");
            }
            let mut b = Body::new(self, f, &sig);
            for ((pname, _), t) in f.parameters.iter().zip(&params) {
                let local = b.locals.len();
                let unique = b.unique(pname);
                b.locals.push((unique, String::new(), *t));
                b.scope.last_mut().unwrap().push((pname.clone(), local));
            }
            let addressed = std::cell::RefCell::new(BTreeSet::new());
            for stmt in body {
                stmt.any_expr(&|expr| {
                    if let a::Expression::Unary("&" | "&mut", inner) = &expr.kind
                        && let a::Expression::Name(name) = &inner.kind {
                        addressed.borrow_mut().insert(name.clone());
                    }
                    false
                });
            }
            b.slot_names = addressed.into_inner();
            let mut stmts = Vec::new();
            for (i, ((pname, _), &ty)) in f.parameters.iter().zip(&params).enumerate() {
                if b.slot_names.contains(pname) && matches!(ty, Ty::Borrow { .. } | Ty::Param { .. }) {
                    let slot = b.wrap_slot(pname, i, ty)?;
                    b.scope[0][i].1 = slot;
                }
            }
            stmts.append(&mut b.pending);
            stmts.extend(b.block_inner(body, false)?.0);
            // A part is lent with its whole record, where the compiler lends the part alone. The
            // two differ only for another field used beside it, so such a function is not said.
            let beside = |t: Ty, f: &str, w: bool| b.reached.iter().any(|(u, g, v, _)| *u == t && g != f && (w || *v));
            let apart = |(t, f, w, part): &&(Ty, String, bool, Option<Ty>)| part.is_some_and(|part| beside(*t, f, *w)
                || b.reached.iter().any(|(u, g, v, _)| *u == part && beside(part, g, *v)));
            if let Some((t, f, ..)) = b.reached.iter().find(apart).cloned() { return out("a part lent beside another field", format!("{}.{f}", b.e.show(t))); }
            let beside = |((t, f, w, part), from): &&((Ty, String, bool, Ty), usize)| {
                let (before, since) = b.reached.split_at((*from).min(b.reached.len()));
                // Another field of the record; or two fields of what the one field points at.
                since.iter().any(|(u, g, v, _)| (*w || *v) && (u == t && atom(g) != *f
                    || u == part && before.iter().chain(since).any(|(o, h, ..)| o == part && h != g)))
            };
            if b.e.accepted && let Some(((t, f, ..), _)) = b.holding.iter().find(beside).cloned() { return out("a part lent beside another field", format!("{}.{f}", b.e.show(t))); }
            all_visited()?;
            // The model ends no loan on what a parameter points at where the function returns into:
            // what is lent there is handed over (`Body::handed_over`). A name still used after has
            // no such form, and neither do two parts of one name.
            if b.e.accepted && let Some((name, _)) = b.e.kept.iter().find(|(name, parts)| parts.len() > 1 || !b.e.handed.borrow().contains(*name)) {
                return out("value the caller keeps, named again", name.clone());
            }
            let mut text = format!("(fn {name}");
            if !lts.is_empty() { let _ = write!(text, " (lt {})", lts.join(" ")); }
            if !outlives.is_empty() { let _ = write!(text, " (outlives {})", outlives.iter().map(|(a, b)| format!("({a} {b})")).collect::<Vec<_>>().join(" ")); }
            let _ = write!(text, "\n  (params {})", b.locals.iter().zip(&ptys).map(|((n, _, _), t)| format!("({n} {t})")).collect::<Vec<_>>().join(" "));
            let _ = write!(text, "\n  (result {rty})");
            let n = ptys.len();
            let _ = write!(text, "\n  (locals {})", b.locals[n..].iter().map(|(n, t, _)| format!("({n} {t})")).collect::<Vec<_>>().join(" "));
            let _ = write!(text, "\n  (body\n{}))", stmts.iter().map(|s| format!("    {s}")).collect::<Vec<_>>().join("\n"));
            Ok(text)
        })();
        match lowered {
            Ok(text) => Ok((name, text)),
            Err(o) => { self.bodies.remove(&f.name); Err(o) }
        }
    }
}

/// A place in the core: a local, a field of it, through a reference, a field of the referent.
#[derive(Clone, Debug)]
struct CPlace { root: usize, pf: Option<String>, deref: bool, qf: Option<String> }

/// What an expression gave.
#[derive(Clone, Debug)]
enum Val {
    Place(CPlace, Ty),
    Const(i128, Ty),
    /// A local of the function's own holding a value made for this expression.
    Temp(usize, Ty),
}

/// How a value is handed on.
#[derive(Clone, Copy, PartialEq)]
enum Use {
    /// Copied, moved, or (a `&mut`) lent on: a call's argument, a `let`.
    Pass,
    /// Moved out for good: a `return`.
    Give,
}

#[derive(Clone, Copy, PartialEq)]
enum Access { Write, Address, Value }

struct Body<'e, 'p> {
    e: &'e mut Emitter<'p>,
    f: &'e a::Function,
    result: Ty,
    /// The function and its type parameters, for a type written in the body (`let x: T`).
    owner: FunctionId,
    generics: Vec<String>,
    /// The core locals: name, type text (empty for a parameter), Witchy type.
    locals: Vec<(String, String, Ty)>,
    slot_names: BTreeSet<String>,
    slots: BTreeSet<usize>,
    names: BTreeSet<String>,
    scope: Vec<Vec<(String, usize)>>,
    /// Statements of the statement being lowered: temporaries made for it come first.
    pending: Vec<String>,
    /// Temporaries a `&` of a value with no name made: their storage ends with the statement.
    stored: Vec<usize>,
    /// The place being read is written, or lent `&mut`: one behind a `&mut` in a slot is then
    /// reached by a unique reborrow of it (`reborrow_slot`), else by a shared one.
    writes: bool,
    /// The place being read is the field itself, to write a whole new value there.
    whole_field: bool,
    /// Each field reached: its record, its name, whether it is written or lent `&mut`, and
    /// the type of the part where the record was lent whole to reach it.
    reached: Vec<(Ty, String, bool, Option<Ty>)>,
    /// The fields lent by lending their record whole (`lent_field`), `&mut` or not, and those
    /// among them a name goes on borrowing, with how many fields had been reached by then. Last,
    /// what the field points at.
    lent_whole: Vec<(Ty, String, bool, Ty)>,
    holding: Vec<((Ty, String, bool, Ty), usize)>,
    /// The scope depth each enclosing loop's body starts at.
    loops: Vec<usize>,
    /// `let x = match`: the local of each name being chosen, innermost last.
    chosen: Vec<(String, Option<a::Type>, Option<usize>)>,
    /// Where each call being lowered was written, innermost last.
    calls: Vec<(usize, usize)>,
    /// The receiver of the method about to be called, and where its statements begin.
    receiver: Option<(a::Expr, usize)>,
    /// What each `?` of the statement being lowered gave, a value with no name.
    tried: Vec<usize>,
    /// Locals whose whole value was moved somewhere before this point in the text.
    gone: BTreeSet<usize>,
    /// What each `let m = &mut w` or `let m = &mut *n` points at: the local, or the reference.
    origins: BTreeMap<usize, usize>,
    /// The `&mut` locals named by an arm of a match on what a call returned.
    returned: BTreeSet<usize>,
    /// The references some part of what they point at is lent through, by name.
    parted: BTreeSet<usize>,
    /// Where the body names each local, and the last name read as a place.
    mentions: std::cell::OnceCell<BTreeMap<String, Vec<usize>>>,
    named: Option<(usize, usize)>,
    /// Where each local was last read by name.
    named_at: BTreeMap<usize, usize>,
    /// Roots still needed by indexed destinations and the saved indices in scope.
    retained: Vec<usize>,
    coordinates: Vec<(Subscript, usize)>,
    index_holders: Vec<(CPlace, Ty)>,
    /// The references taken again so far (`grow`).
    widened: Vec<usize>,
    /// Inside the statements a `for` was read as, which name things the source names once.
    rewritten: usize,
}

impl<'e, 'p> Body<'e, 'p> {
    fn new(e: &'e mut Emitter<'p>, f: &'e a::Function, sig: &Signature) -> Self {
        Body { e, f, slot_names: BTreeSet::new(), slots: BTreeSet::new(), result: sig.result, owner: sig.definition, generics: sig.generics.clone(), locals: Vec::new(), names: BTreeSet::new(), scope: vec![Vec::new()], pending: Vec::new(), stored: Vec::new(), writes: false, whole_field: false, reached: Vec::new(), lent_whole: Vec::new(), holding: Vec::new(), loops: Vec::new(), chosen: Vec::new(), calls: Vec::new(), receiver: None, tried: Vec::new(), gone: BTreeSet::new(), origins: BTreeMap::new(), returned: BTreeSet::new(), parted: BTreeSet::new(), mentions: Default::default(), named: None, named_at: BTreeMap::new(), retained: Vec::new(), coordinates: Vec::new(), index_holders: Vec::new(), widened: Vec::new(), rewritten: 0 }
    }
    fn unique(&mut self, wanted: &str) -> String {
        let base = atom(wanted);
        let base = if base.is_empty() || base.parse::<i64>().is_ok() { format!("v{base}") } else { base };
        let mut name = base.clone();
        let mut n = 1;
        while self.names.contains(&name) || matches!(name.as_str(), "int" | "raw" | "pt" | "range" | "atok" | "alloc" | "static") { name = format!("{base}~{n}"); n += 1; }
        self.names.insert(name.clone());
        name
    }
    fn new_local(&mut self, wanted: &str, t: Ty) -> R<usize> {
        let ty = self.e.local_ty(t)?;
        let name = self.unique(wanted);
        self.locals.push((name, ty, t));
        Ok(self.locals.len() - 1)
    }
    fn bind(&mut self, name: &str, local: usize) {
        if name.starts_with("?try") { self.tried.push(local); }
        self.scope.last_mut().unwrap().push((name.to_string(), local));
    }
    fn lookup(&self, name: &str) -> Option<usize> {
        self.scope.iter().rev().flat_map(|s| s.iter().rev()).find(|(n, _)| n == name).map(|(_, l)| *l)
    }
    fn lname(&self, l: usize) -> &str { &self.locals[l].0 }

    fn place_text(&self, p: &CPlace) -> String {
        let mut s = self.lname(p.root).to_string();
        if self.slots.contains(&p.root) { s = format!("(. {s} {SLOT})"); }
        if let Some(f) = &p.pf { s = format!("(. {s} {f})"); }
        if p.deref { s = format!("(* {s})"); }
        if let Some(f) = &p.qf { s = format!("(. {s} {f})"); }
        s
    }

    fn ty(&mut self, written: &a::Type) -> R<Ty> {
        self.e.layouts.ty_in(written, self.owner, &self.generics).map_err(|e| Out { reason: "type", detail: e.message.to_string() })
    }

    /// The type the checker gave the call or variant written here.
    fn settled(&mut self, expr: &a::Expr) -> Option<Ty> {
        let written = self.e.settled.types.get(&result_site(self.owner, expr))?.clone()?;
        self.recover_type(&written)
    }
    /// The type arguments the checker gave the call being lowered.
    fn settled_arguments(&mut self, key: &str) -> Option<Vec<Ty>> {
        let at = *self.calls.last()?;
        let written = self.e.settled.arguments.get(&(self.owner, at, key.to_string()))?.clone()?;
        written.iter().map(|arg| self.recover_type(arg)).collect()
    }

    fn recover_type(&mut self, arg: &Argument) -> Option<Ty> {
        match arg {
            Argument::Parameter(index) => {
                self.generics.get(*index as usize)?;
                Some(Ty::Param { owner: self.owner, index: *index })
            }
            Argument::Constant(c) => {
                if !c.scoped(self.owner, self.generics.len()) { return None; }
                self.e.layouts.intern_constant(c.clone()).ok()
            }
            Argument::Owned(item) => {
                let t = self.recover_type(item)?;
                self.e.layouts.boxed_value(t).ok()
            }
            Argument::BoxResult(item) => {
                let t = self.recover_type(item)?;
                self.e.layouts.box_result(t).ok()
            }
            // A brand is a type no source can write, equal only to itself.
            Argument::Concrete(t) if t.starts_with("Brand#") => {
                if let Some(brand) = self.e.brands.get(t) { return Some(*brand); }
                let brand = self.e.layouts.brand(t.clone());
                self.e.brands.insert(t.clone(), brand);
                Some(brand)
            }
            Argument::Concrete(t) => self.ty(&crate::parser::parse_type(t).ok()?).ok(),
        }
    }

    /// The call the checker read this expression as.
    fn read_as(&self, e: &a::Expr, lent: bool) -> Option<a::Expr> { self.e.settled.calls.get(&((e.span.start, e.span.end), lent))?.clone() }

    /// A whole block: its statements, then the end of the locals it bound where control reaches
    /// its end. `expand`, `rewrite` and `early_exit` as `block_inner` applies them.
    fn block(&mut self, body: &[a::Statement]) -> R<(Vec<String>, bool)> { self.block_inner(body, true) }
    fn block_inner(&mut self, body: &[a::Statement], scoped: bool) -> R<(Vec<String>, bool)> {
        let written = self.f.result.clone();
        let expanded = crate::compiler::using::expand(body, &written).map_err(|e| Out { reason: "rewrite refused", detail: e.message.to_string() })?;
        let body = expanded.as_deref().unwrap_or(body);
        let counted = crate::compiler::iteration::rewrite(body);
        let body = counted.as_deref().unwrap_or(body);
        let rewritten = crate::compiler::early_exit::rewrite(body).map_err(|e| Out { reason: "rewrite refused", detail: e.message.to_string() })?;
        let body = rewritten.as_deref().unwrap_or(body);
        let gone = self.gone.clone();
        self.scope.push(Vec::new());
        let mut out = Vec::new();
        let mut leaves = false;
        for (at, stmt) in body.iter().enumerate() {
            if leaves { break; }
            // A value that leaves, worked out before the disposals it is written after, as the
            // checker does (check/statements.rs, `late_disposals`).
            if let a::Statement::Dispose { .. } = stmt
                && let run = body[at..].iter().take_while(|s| matches!(s, a::Statement::Dispose { .. })).count()
                && let Some(leaving) = body.get(at + run)
                && body[at..at + run].iter().any(|s| matches!(s, a::Statement::Dispose { call: a::Expr { kind: a::Expression::Call(callee, _), .. }, .. }
                    if matches!(&callee.kind, a::Expression::Field(_, method) if [crate::compiler::using::DROP_LATE, crate::compiler::using::DISCARD_LATE].contains(&method.as_str()))))
            {
                let (a::Statement::Return(Some(value), _) | a::Statement::Yield { value, .. }) = leaving else { return self::out("disposal order", "") };
                let (before, after): (Vec<&a::Statement>, Vec<&a::Statement>) = body[at..at + run].iter()
                    .partition(|s| matches!(s, a::Statement::Dispose { name, .. } if self.e.settled.first.contains(&((value.span.start, value.span.end), name.clone()))));
                for disposal in before { out.append(&mut self.statement(disposal)?.0); }
                let given = match leaving {
                    a::Statement::Return(Some(value), _) if self.result == Ty::Unit => {
                        out.append(&mut self.statement(&a::Statement::Expr(value.clone()))?.0);
                        out.extend(after.iter().map(|s| self.statement(s)).collect::<R<Vec<_>>>()?.into_iter().flat_map(|(lines, _)| lines));
                        out.append(&mut self.statement(&a::Statement::Return(None, value.span.clone()))?.0);
                        leaves = true;
                        break;
                    }
                    a::Statement::Return(Some(value), _) => {
                        let result = self.result;
                        let v = self.expr(value, Some(result))?;
                        let t = self.val_ty(&v);
                        let o = self.operand(v, Use::Give)?;
                        let v = self.temp(o, t)?;
                        Some(self.operand(v, Use::Give)?)
                    }
                    a::Statement::Yield { name, .. } if !crate::parser::generator::placed(name) => {
                        out.append(&mut self.statement(leaving)?.0);
                        None
                    }
                    _ => return self::out("disposal order", ""),
                };
                let mut ready = std::mem::take(&mut self.pending);
                for disposal in after { ready.append(&mut self.statement(disposal)?.0); }
                if let Some(o) = given { ready.push(format!("(return {o})")); leaves = true; }
                out.append(&mut ready);
                break;
            }
            let mut lowered = self.statement(stmt)?;
            leaves = lowered.1;
            out.append(&mut lowered.0);
            // It ends with the statement the `?` was written in, which the `match` it became holds.
            // A disposal written before a `return` that gives the `?` is not that statement: the
            // `return` after it still reads the temporary.
            if !leaves && !matches!(stmt, a::Statement::Match { .. } | a::Statement::Dispose { .. }) {
                for l in std::mem::take(&mut self.tried).into_iter().rev() { out.push(format!("(end {})", self.lname(l))); }
            }
        }
        let mine = self.scope.pop().unwrap();
        if scoped && !leaves {
            for (_, l) in mine.iter().rev() { out.push(format!("(end {})", self.lname(*l))); }
        }
        // Nothing after a block that leaves runs after it.
        if leaves { self.gone = gone; }
        Ok((out, leaves))
    }

    /// Ends of the locals of the scopes from `depth` in, innermost first (a `break` or `continue`).
    fn ends_from(&self, depth: usize) -> Vec<String> {
        self.scope[depth..].iter().rev().flat_map(|s| s.iter().rev()).map(|(_, l)| format!("(end {})", self.lname(*l))).collect()
    }

    /// A statement's core statements, and whether control leaves at its end on every path.
    fn statement(&mut self, stmt: &a::Statement) -> R<(Vec<String>, bool)> {
        self.pending.clear();
        self.stored.clear();
        let mut leaves = false;
        let mut tail: Vec<String> = Vec::new();
        match stmt {
            a::Statement::Proof(_) => {}
            a::Statement::Bind { name, ty, value, .. } => {
                let expected = match ty { Some(t) => Some(self.ty(t)?), None => None };
                let local = self.into_new(name, value, expected)?;
                self.bind(name, local);
            }
            a::Statement::Assign { target, operation, value } => self.assign(target, operation, value)?,
            a::Statement::Expr(e) => { let v = self.expr(e, None)?; let _ = v; }
            a::Statement::Return(value, _) => {
                let op = match value {
                    Some(v) => { let r = self.result; let val = self.expr(v, Some(r))?; self.operand(val, Use::Give)? }
                    None => "0".into(),
                };
                self.pending.push(format!("(return {op})"));
                leaves = true;
            }
            a::Statement::Break(_) | a::Statement::Continue(_) => {
                let Some(depth) = self.loops.last().copied() else { return out("loop exit", "break outside a loop") };
                let ends = self.ends_from(depth);
                self.pending.extend(ends);
                self.pending.push(if matches!(stmt, a::Statement::Break(_)) { "(break)".into() } else { "(continue)".into() });
                leaves = true;
            }
            a::Statement::Unreachable(_) => { self.pending.push("(loop (skip))".into()); leaves = true; }
            a::Statement::Block(inner) => { let (b, l) = self.block(inner)?; leaves = l; self.pending.extend(b); }
            a::Statement::If { condition, yes, no } => {
                let c = self.expr(condition, Some(Ty::Bool))?;
                let c = self.operand(c, Use::Pass)?;
                self.flush_stored();
                let (before, widened) = ((self.gone.clone(), self.locals.len()), self.widened.len());
                let (y, yl) = self.branch(yes)?;
                let after = std::mem::replace(&mut self.gone, before.0.clone());
                let (n, nl) = self.branch(no)?;
                let mut paths = [(y, yl, after), (n, nl, self.gone.clone())];
                let again = self.joined(&before, widened, &mut paths)?;
                leaves = yl && nl;
                let [(y, ..), (n, ..)] = paths;
                self.pending.push(format!("(if {c} (then {}) (else {}))", text_or_skip(&y), text_or_skip(&n)));
                self.pending.extend(again);
            }
            a::Statement::While { condition, body, .. } => {
                let saved = std::mem::take(&mut self.pending);
                let saved_stored = std::mem::take(&mut self.stored);
                self.loops.push(self.scope.len());
                let (made, widened) = (self.locals.len(), self.widened.len());
                let lowered = (|| -> R<Vec<String>> {
                    let c = self.expr(condition, Some(Ty::Bool))?;
                    let c = self.operand(c, Use::Pass)?;
                    self.flush_stored();
                    let mut head = std::mem::take(&mut self.pending);
                    let (b, _) = self.block(body)?;
                    head.push(format!("(if {c} (then {}) (else (break)))", b.join(" ")));
                    Ok(head)
                })();
                self.loops.pop();
                let inner = lowered?;
                self.pending = saved;
                self.stored = saved_stored;
                // What a write in the body made grow is lent anew on each round, and after the loop.
                let again: Vec<String> = self.widened[widened..].iter().copied().filter(|m| *m < made && !self.gone.contains(m)).collect::<BTreeSet<_>>()
                    .into_iter().map(|m| self.retaken(m)).collect();
                self.pending.push(format!("(loop {})", again.iter().chain(&inner).map(String::as_str).collect::<Vec<_>>().join(" ")));
                self.pending.extend(again);
            }
            a::Statement::Match { value, arms } => leaves = self.matching(value, arms)?,
            a::Statement::Choose { mutable: _, name, ty, inner } => {
                self.chosen.push((name.clone(), ty.clone(), None));
                let saved = std::mem::take(&mut self.pending);
                let lowered = self.statement(inner);
                let chosen = self.chosen.pop().unwrap();
                let (mut inner_out, inner_leaves) = lowered?;
                let mut all = saved;
                all.append(&mut inner_out);
                self.pending = all;
                leaves = inner_leaves;
                match chosen.2 {
                    Some(local) => self.bind(name, local),
                    None if leaves => {}
                    None => return out("choose", "a `let` of a `match` or `if` that gives no value"),
                }
            }
            a::Statement::Yield { name, value } => {
                let Some(i) = self.chosen.iter().rposition(|(n, _, _)| n == name) else { return out("choose", "yield without its let") };
                let expected = match self.chosen[i].1.clone() { Some(t) => Some(self.ty(&t)?), None => self.chosen[i].2.map(|l| self.locals[l].2) };
                match self.chosen[i].2 {
                    Some(local) => { let rv = self.rvalue(value, expected)?; self.pending.push(format!("(:= {} {rv})", self.lname(local))); }
                    None => {
                        let local = self.into_new(name, value, expected)?;
                        self.chosen[i].2 = Some(local);
                    }
                }
            }
            a::Statement::Dispose { name, .. } => {
                if let Some(l) = self.lookup(name) {
                    let t = self.locals[l].2;
                    // A disposal that does something (a `discard` that may read what the value
                    // borrows) is a use the core has no form for; one that does nothing is none.
                    if self.e.lends(t) && !self.e.layouts.properties(t).implicit_discard {
                        // `discard` takes the value over, and may read what it borrows.
                        if !self.gone.contains(&l) { self.dispose(l, t)?; }
                    }
                }
            }
            a::Statement::Assert(e) => { let _ = self.expr(e, Some(Ty::Bool))?; }
            a::Statement::For { start, .. } => {
                let Some(Some(read)) = self.e.settled.loops.get(&(start.span.start, start.span.end)).cloned() else { return out("for loop", "") };
                self.rewritten += 1;
                let block = self.block(&read);
                self.rewritten -= 1;
                let (mut lines, left) = block?;
                self.pending.append(&mut lines);
                leaves = left;
            }
            a::Statement::Using { .. } => return out("using", ""),
            a::Statement::Guard { .. } => return out("let else", ""),
            a::Statement::Open { names, value, .. } => self.open(&names.iter().map(|n| (None, n.as_str())).collect::<Vec<_>>(), value)?,
            a::Statement::OpenFields { fields, value, .. } => self.open(&fields.iter().map(|(f, n)| (Some(f.as_str()), n.as_str())).collect::<Vec<_>>(), value)?,
        }
        self.flush_stored();
        let mut all = std::mem::take(&mut self.pending);
        all.append(&mut tail);
        Ok((all, leaves))
    }

    /// End the storage of the values with no name this statement lent.
    fn flush_stored(&mut self) {
        for l in std::mem::take(&mut self.stored).into_iter().rev() { let s = format!("(end {})", self.lname(l)); self.pending.push(s); }
    }

    fn branch(&mut self, body: &[a::Statement]) -> R<(Vec<String>, bool)> {
        let saved = std::mem::take(&mut self.pending);
        let saved_stored = std::mem::take(&mut self.stored);
        let lowered = self.block(body);
        self.pending = saved;
        self.stored = saved_stored;
        let (lowered, leaves) = lowered?;
        Ok((if lowered.is_empty() { vec!["(skip)".into()] } else { lowered }, leaves))
    }

    fn wrap_slot(&mut self, wanted: &str, source: usize, ty: Ty) -> R<usize> {
        let adt = self.e.adt(ty)?;
        let slot = self.new_local(wanted, ty)?;
        let args = (0..adt.nlts).map(|i| format!("l{i}")).collect::<Vec<_>>().join(" ");
        self.locals[slot].1 = format!("({} {args})", adt.name);
        self.slots.insert(slot);
        self.pending.push(format!("(let {} (con {} (move {})))", self.lname(slot), adt.name, self.lname(source)));
        Ok(slot)
    }

    fn borrow_place(&self, p: &CPlace, ty: Ty) -> R<String> {
        if matches!(ty, Ty::Borrow { .. } | Ty::Param { .. }) {
            if p.deref && p.qf.as_deref() == Some(SLOT) {
                return Ok(self.place_text(&CPlace { qf: None, ..p.clone() }));
            }
            if self.slots.contains(&p.root) && !p.deref && p.pf.is_none() {
                return Ok(self.lname(p.root).to_owned());
            }
            return out("addressed reference projection", self.place_text(p));
        }
        Ok(self.place_text(p))
    }

    /// The local a `&mut` local points at, whole, and the references on the way to it, from this
    /// one: `m` of `let m = &mut w`. None for one given to this function, or made another way.
    fn chain(&self, reference: usize) -> Option<(usize, Vec<usize>)> {
        let mut refs = vec![reference];
        loop {
            let last = *refs.last().expect("one");
            if self.parted.contains(&last) { return None; }
            let next = *self.origins.get(&last)?;
            if !matches!(self.locals[next].2, Ty::Borrow { .. }) { return Some((next, refs)); }
            if refs.contains(&next) { return None; }
            refs.push(next);
        }
    }
    /// Whether what this reference points at was given to this function.
    fn given(&self, reference: usize) -> bool {
        let mut at = reference;
        while let Some(next) = self.origins.get(&at) { if *next == at { return false; } at = *next; }
        self.f.parameters.iter().any(|(n, _)| self.scope.first().is_some_and(|s| s.iter().any(|(name, l)| name == n && *l == at)))
    }
    /// Whether this is the last the body says of a local: `x` of `all.put_back(x)` is handed on
    /// for good, as nothing later could tell. Not in a loop the local was declared outside of.
    fn last_named(&self, l: usize) -> bool {
        let Some((named, at)) = self.named else { return false };
        if named != l || self.rewritten > 0 || self.retained.contains(&l) { return false; }
        let Some(depth) = self.scope.iter().position(|s| s.iter().any(|(_, k)| *k == l)) else { return false };
        if self.loops.last().is_some_and(|inside| depth < *inside) { return false; }
        let Some(name) = self.scope[depth].iter().find(|(_, k)| *k == l).map(|(n, _)| n) else { return false };
        let mentions = self.mentions.get_or_init(|| {
            let found = std::cell::RefCell::new(BTreeMap::<String, Vec<usize>>::new());
            for s in &self.f.body { s.any_expr(&|e| { if let a::Expression::Name(n) = &e.kind { found.borrow_mut().entry(n.clone()).or_default().push(e.span.start); } false }); }
            found.into_inner()
        });
        mentions.get(name).is_some_and(|all| all.iter().filter(|start| **start >= at).count() == 1 && all.contains(&at))
    }

    /// Whether what this `&mut` local points at is lent here to where the caller keeps it, or may
    /// be: something of it is, in this function, and no path from here names it again. The loan
    /// lasts to the end of the function then, so the local is handed over whole.
    fn handed_over(&self, l: usize) -> bool {
        if self.e.kept.is_empty() || self.retained.contains(&l) { return false; }
        let Some(at) = self.named_at.get(&l).copied() else { return false };
        if self.rewritten > 0 || !matches!(self.locals[l].2, Ty::Borrow { mutable: true, .. }) { return false; }
        let Some((name, _)) = self.scope.iter().flatten().find(|(_, k)| *k == l) else { return false };
        let last = self.e.kept.contains_key(name) && matches!(after(&self.f.body, name, at), Some((false, _)));
        if last { self.e.handed.borrow_mut().insert(name.clone()); }
        last
    }
    /// `&mut *v`, `&*v` or `&v.x` of such a `v` (`handed_over`): a call of a function given `v`,
    /// whose body, the same borrow, the model checks.
    fn hand_over(&mut self, p: &CPlace, t: Ty, mutable: bool) -> R<Option<String>> {
        if !p.deref || p.pf.is_some() || !self.handed_over(p.root) { return Ok(None); }
        let (Ty::Borrow { pointee: whole, .. }, Some(part)) = (self.locals[p.root].2, Pointee::from_ty(t)) else { return Ok(None) };
        let given = self.lname(p.root).to_string();
        if mutable && p.qf.is_none() { self.gone.insert(p.root); return Ok(Some(format!("(move {given})"))); }
        let (names, within) = match &p.qf {
            Some(field) => {
                let adt = self.e.adt(whole.ty())?;
                let Some(at) = adt.variants[0].1.iter().position(|(n, _, _)| atom(n) == *field).filter(|_| adt.record) else { return Ok(None) };
                (adt.lts.clone(), adt.within[0][at].clone())
            }
            None => { let names: Vec<String> = (0..self.e.slots(whole.ty())?).map(|i| format!("a{i}")).collect(); (names.clone(), names) }
        };
        let with = |inner: &[String]| -> Vec<String> { std::iter::once("s".to_string()).chain(inner.iter().cloned()).collect() };
        let result = Ty::Borrow { mutable, pointee: part };
        let (input, output) = (self.e.with_names(self.locals[p.root].2, &with(&names)), self.e.with_names(result, &with(&within)));
        let op = if mutable { "&mut" } else { "&" };
        let id = format!("{op} {} of {input} handed over", p.qf.as_deref().unwrap_or("all"));
        if !self.e.externs.contains_key(&id) {
            let name = self.e.fresh_name("hand-over");
            let local = self.e.local_ty(result)?;
            let outlives: Vec<(String, String)> = names.iter().map(|l| (l.clone(), "s".to_string())).collect();
            let place = match &p.qf { Some(field) => format!("(. (* x) {field})"), None => "(* x)".to_string() };
            let decl = format!("(fn {name}{} (params (x {input})) (result {output}) (locals (y {local})) (body (let y ({op} {place})) (return (move y))))", lifetimes_text(&with(&names), &outlives));
            self.e.externs.insert(id.clone(), (name, decl));
        }
        self.gone.insert(p.root);
        Ok(Some(format!("(call {} (move {given}))", self.e.externs[&id].0)))
    }

    /// `let name = value`: a new local holding the value.
    fn into_new(&mut self, name: &str, value: &a::Expr, expected: Option<Ty>) -> R<usize> {
        let lent = self.lent_whole.len();
        let (rv, given) = self.rvalue_typed(value, expected)?;
        let t = expected.unwrap_or(given);
        // A name that goes on borrowing a field's referent holds the whole record here: what is
        // reached of it from now on, or anywhere in a loop, is looked at when the body is written.
        if self.e.lends(t) {
            let from = if self.loops.is_empty() { self.reached.len() } else { 0 };
            for lent in self.lent_whole[lent..].to_vec() { self.holding.push((lent, from)); }
        }
        if self.e.local_ty(given)? != self.e.local_ty(t)? { return out("type read from a literal", self.e.show(t)); }
        let local = self.new_local(name, t)?;
        if let Some(lent) = rv.strip_prefix("(&mut ").or_else(|| rv.strip_prefix("(& ")).and_then(|rv| rv.strip_suffix(')')) {
            let whole = if rv.starts_with("(&mut ") { Some(lent.strip_prefix("(* ").and_then(|l| l.strip_suffix(')')).unwrap_or(lent)).filter(|l| !l.contains(['(', ' '])) } else { None };
            match whole {
                Some(name) => if let Some(at) = self.locals.iter().position(|l| l.0 == name) { self.origins.insert(local, at); },
                None => if let Some((_, rest)) = lent.split_once("(* ") && let Some(at) = rest.split(')').next().and_then(|name| self.locals.iter().position(|l| l.0 == name)) { self.parted.insert(at); },
            }
        }
        self.pending.push(format!("(let {} {rv})", self.lname(local)));
        if self.slot_names.contains(name) && matches!(t, Ty::Borrow { .. } | Ty::Param { .. }) {
            return self.wrap_slot(name, local, t);
        }
        Ok(local)
    }

    fn rvalue(&mut self, value: &a::Expr, expected: Option<Ty>) -> R<String> { Ok(self.rvalue_typed(value, expected)?.0) }

    /// `&**p` or `&mut **p` of a `p` that points at a slot holding a `&mut`. A second
    /// dereference cannot copy that reference. Projection is modelled as a call borrowing the
    /// *slot* for the lifetime of its result. In particular no lifetime of the inner unique
    /// reference may extend that loan. None where `p` is no such reference.
    /// One step the core has no form for, as a call: `from`, lent for `s`, gives `to` for `s`, and
    /// each place inside keeps the lifetime it has there. The names `to` holds beyond the lent one
    /// are those of `from` from the `skip`th.
    fn lent_step(&mut self, name: &str, from: Ty, to: Ty, skip: usize, indexed: bool) -> R<String> {
        let inside: Vec<String> = (1..self.e.slots(from)?).map(|i| format!("a{i}")).collect();
        let named = |names: &[String]| std::iter::once("s".to_string()).chain(names.iter().cloned()).collect::<Vec<_>>();
        let kept = inside.get(skip..).unwrap_or_default();
        if self.e.slots(to)? != kept.len() + 1 { return out("reference lent through a step", self.e.show(to)); }
        let (input, output) = (self.e.with_names(from, &named(&inside)), self.e.with_names(to, &named(kept)));
        let outlives = if inside.is_empty() { String::new() } else { format!(" (outlives {})", inside.iter().map(|l| format!("({l} s)")).collect::<Vec<_>>().join(" ")) };
        let name = self.e.fresh_name(name);
        let decl = format!("(extern {name} (lt {}){outlives} (params (p {input}){}) (result {output}))", named(&inside).join(" "), if indexed { " (i int)" } else { "" });
        self.e.externs.insert(name.clone(), (name.clone(), decl));
        Ok(name)
    }

    /// What the `&mut` in a field of a record behind a reference points at, `*c.at`: the record is
    /// lent whole and gives back a loan of the field's referent.
    fn lent_field(&mut self, p: &CPlace, t: Ty) -> R<Option<(CPlace, Ty)>> {
        let Ty::Borrow { mutable: true, pointee } = t else { return Ok(None) };
        let (true, Some(field)) = (p.deref, &p.qf) else { return Ok(None) };
        // The reference gone through: the local, or a field of it (`d.view.item`).
        let through = match &p.pf {
            None => Some(self.locals[p.root].2),
            Some(held) => self.e.layouts.get(self.locals[p.root].2).and_then(|record| record.fields.iter().find(|f| atom(&f.name) == *held).map(|f| f.ty)),
        };
        let Some(Ty::Borrow { pointee: whole, mutable: unique }) = through else { return Ok(None) };
        if self.writes && !unique { return Ok(None); }
        let (op, mutable) = if self.writes { ("&mut", true) } else { ("&", false) };
        let (param, result) = (Ty::Borrow { mutable, pointee: whole }, Ty::Borrow { mutable, pointee });
        if self.e.shape(whole.ty())? == Shape::Int { return Ok(None); }
        let adt = self.e.adt(whole.ty())?;
        let Some(at) = adt.variants[0].1.iter().position(|(n, _, _)| atom(n) == *field).filter(|_| adt.record) else { return Ok(None) };
        // `fn (p: &'s mut D<'m, 'a>) -> &'s mut V<'a>` of a field `&'m mut V<'a>`.
        let within = adt.within[0][at].clone();
        let named = |names: &[String]| std::iter::once("s".to_string()).chain(names.iter().cloned()).collect::<Vec<_>>();
        if within.len() != self.e.slots(result)? { return Ok(None); }
        let (input, output) = (self.e.with_names(param, &named(&adt.lts)), self.e.with_names(result, &named(&within[1..])));
        let outlives: String = adt.lts.iter().map(|l| format!(" ({l} s)")).collect();
        let name = self.e.fresh_name("lend-field");
        let decl = format!("(extern {name} (lt {}) (outlives{outlives}) (params (p {input})) (result {output}))", named(&adt.lts).join(" "));
        self.e.externs.insert(name.clone(), (name.clone(), decl));
        self.lent_whole.push((whole.ty(), field.clone(), mutable, pointee.ty()));
        let place = self.place_text(&CPlace { qf: None, ..p.clone() });
        let arg = self.temp(format!("({op} {place})"), param)?;
        let arg = self.operand(arg, Use::Pass)?;
        let Val::Temp(root, _) = self.temp(format!("(call {name} {arg})"), result)? else { unreachable!() };
        // A reference there is in the slot lent (`make_adt`).
        let qf = matches!(pointee.ty(), Ty::Borrow { .. } | Ty::Param { .. }).then(|| SLOT.into());
        Ok(Some((CPlace { root, pf: None, deref: true, qf }, pointee.ty())))
    }

    /// The type in the second arm of a `Result`.
    fn layout_error(&mut self, t: Ty) -> R<Ty> {
        match self.e.layouts.sum(t).map(|sum| sum.arms.clone()).as_deref() { Some([_, error]) => Ok(*error), _ => out("compiler operation", self.e.show(t)) }
    }

    /// `&(*p).x` of a `p: &'a Point`: what it borrows is what `p` does, for as long, whatever
    /// becomes of `p`. The core takes every borrow as a loan of its own place, which the place it is
    /// put in may not hold; so it is written as a call of `fn (x: &'s Point) -> &'s U64`, whose
    /// body, the same borrow, the model checks.
    fn read_past(&mut self, p: &CPlace, t: Ty) -> R<Option<String>> {
        let Ty::Borrow { mutable: false, pointee: whole } = self.locals[p.root].2 else { return Ok(None) };
        // `&*p` is `p`.
        if p.deref && p.pf.is_none() && p.qf.is_none() && t == whole.ty() && !self.slots.contains(&p.root) { return Ok(Some(format!("(copy {})", self.lname(p.root)))); }
        let (true, None, Some(field), None) = (p.deref, &p.pf, &p.qf, matches!(t, Ty::Borrow { .. } | Ty::Param { .. }).then_some(())) else { return Ok(None) };
        let adt = self.e.adt(whole.ty())?;
        let Some(at) = adt.variants[0].1.iter().position(|(n, _, _)| atom(n) == *field).filter(|_| adt.record) else { return Ok(None) };
        let Some(part) = Pointee::from_ty(t) else { return Ok(None) };
        let names = |inner: &[String]| -> Vec<String> { std::iter::once("s".to_string()).chain(inner.iter().cloned()).collect() };
        let (input, output) = (self.e.with_names(Ty::Borrow { mutable: false, pointee: whole }, &names(&adt.lts)), self.e.with_names(Ty::Borrow { mutable: false, pointee: part }, &names(&adt.within[0][at])));
        let id = format!("{} reads {field}", adt.name);
        if !self.e.externs.contains_key(&id) {
            let name = self.e.fresh_name("read-field");
            let local = self.e.local_ty(Ty::Borrow { mutable: false, pointee: part })?;
            let outlives: Vec<(String, String)> = adt.lts.iter().map(|l| (l.clone(), "s".to_string())).collect();
            let decl = format!("(fn {name}{} (params (x {input})) (result {output}) (locals (y {local})) (body (let y (& (. (* x) {field}))) (return (move y))))", lifetimes_text(&names(&adt.lts), &outlives));
            self.e.externs.insert(id.clone(), (name, decl));
        }
        let reference = self.place_text(&CPlace { root: p.root, pf: None, deref: false, qf: None });
        Ok(Some(format!("(call {} (copy {reference}))", self.e.externs[&id].0)))
    }

    fn reborrow_slot(&mut self, l: usize, mutable: bool) -> R<Option<(String, Ty)>> {
        let Ty::Borrow { pointee: slot, .. } = self.locals[l].2 else { return Ok(None) };
        let Ty::Borrow { mutable: true, pointee } = slot.ty() else { return Ok(None) };
        let op = if mutable { "&mut" } else { "&" };
        let (param, result) = (Ty::Borrow { mutable, pointee: slot }, Ty::Borrow { mutable, pointee });
        // The referent is reached for `s`; what it holds in turn keeps its own lifetimes.
        let name = self.lent_step("reborrow-slot", param, result, 1, false)?;
        let place = self.place_text(&CPlace { root: l, pf: None, deref: true, qf: None });
        let arg = self.temp(format!("({op} {place})"), param)?;
        let arg = self.operand(arg, Use::Pass)?;
        Ok(Some((format!("(call {name} {arg})"), result)))
    }

    /// A value with no name is disposed of where its statement ends. One whose disposal may read
    /// what it borrows is used there, which the core has no form for.
    fn unnamed(&mut self, t: Ty) -> R<()> {
        if self.e.lends(t) && !self.e.layouts.properties(t).implicit_discard { return out("disposal of an owner that holds references", self.e.show(t)); }
        Ok(())
    }

    fn saved_index(&self, index: &a::Expr) -> Option<String> {
        let site = subscript(self.owner, index);
        self.coordinates.iter().rev().find(|(at, _)| *at == site)
            .map(|(_, i)| format!("(copy {})", self.lname(*i)))
    }

    /// Retain an indexed destination while evaluating its coordinates
    /// and the right side. The last written name in `a[next(a)]` cannot
    /// give away `a` if it is still needed to borrow or write the cell.
    /// Save the scalar indices before forming any of the element loans.
    /// A compound write can then read and write through the same indices.
    fn with_indices<T>(&mut self, e: &a::Expr, mode: Access, use_place: impl FnOnce(&mut Self) -> R<T>) -> R<T> {
        let mut indices = Vec::new();
        let mut base = e;
        loop {
            match &base.kind {
                a::Expression::Index(inner, index) => {
                    if !matches!(index.kind, a::Expression::Integer(_)) && self.fixed_index(index)? {
                        let site = subscript(self.owner, index);
                        if mode == Access::Value && self.e.settled.snapshots.contains(&site) {
                            return use_place(self);
                        }
                        if !self.coordinates.iter().any(|(at, _)| *at == site) {
                            indices.push(index.as_ref());
                        }
                    }
                    base = inner;
                }
                a::Expression::Field(inner, _) | a::Expression::Unary("*", inner) => base = inner,
                _ => break,
            }
        }
        if indices.is_empty() { return use_place(self); }
        let a::Expression::Name(name) = &base.kind else { return out("indexed destination", "base without a name"); };
        let Some(root) = self.lookup(name) else { return out("indexed destination", name.clone()); };
        let mark = self.coordinates.len();
        let held = self.retained.len();
        let start = self.index_holders.len();
        self.retained.push(root);
        // finish_operands ends holders last read in the right side, but
        // every holder named in the destination lasts through the store.
        // Saving its coordinate must not shorten that lifetime.
        if mode == Access::Write {
            for (name, local) in self.scope.iter().flatten() {
                let local = *local;
                if local != root && self.e.lends(self.locals[local].2) && self.lookup(name) == Some(local)
                    && indices.iter().any(|i| crate::compiler::lending::mentions(i, name))
                {
                    self.retained.push(local);
                    let place = CPlace { root: local, pf: None, deref: false, qf: None };
                    self.index_holders.push((place, self.locals[local].2));
                }
            }
        }
        let lowered = (|| {
            for index in indices.into_iter().rev() {
                let site = subscript(self.owner, index);
                if self.coordinates[mark..].iter().any(|(at, _)| *at == site) {
                    return out("indexed destination", "two steps at one index site");
                }
                let at = self.expr(index, Some(Ty::U64))?;
                let local = match at {
                    Val::Temp(local, Ty::U64) => local,
                    at => {
                        let op = self.operand(at, Use::Pass)?;
                        let Val::Temp(local, _) = self.temp(op, Ty::U64)? else { unreachable!() };
                        local
                    }
                };
                self.coordinates.push((site, local));
            }
            let holders = self.index_holders.split_off(start);
            let result = use_place(self)?;
            for (p, t) in holders { self.use_index_holder(p, t)?; }
            Ok(result)
        })();
        self.index_holders.truncate(start);
        self.retained.truncate(held);
        self.coordinates.truncate(mark);
        lowered
    }

    /// The core has backwards liveness. End the holder's use here with
    /// a copy of the holder or a shared borrow that goes no further.
    /// Never read the index a second time or extend a consumed owner.
    fn use_index_holder(&mut self, place: CPlace, t: Ty) -> R<()> {
        if self.gone.contains(&place.root) { return Ok(()); }
        let name = self.place_text(&place);
        if let Ty::Borrow { mutable: false, .. } = t {
            self.temp(format!("(copy {name})"), t)?;
        } else if let Ty::Borrow { mutable: true, pointee } = t {
            if place.deref { return out("index holder", "two reference steps"); }
            self.temp(format!("(& (* {name}))"), Ty::Borrow { mutable: false, pointee })?;
        } else {
            let Some(pointee) = Pointee::from_ty(t) else { return out("index holder", self.e.show(t)); };
            let p = self.borrow_place(&place, t)?;
            self.temp(format!("(& {p})"), Ty::Borrow { mutable: false, pointee })?;
        }
        Ok(())
    }

    fn fixed_index(&self, index: &a::Expr) -> R<bool> {
        match self.e.settled.indices.get(&subscript(self.owner, index)) {
            None => Ok(false),
            Some(Some(written)) if written == index => Ok(true),
            _ => out("indexed place", "different indices at one expression"),
        }
    }

    /// A place about to be lent, `&mut` where `mutable`.
    fn lent_place(&mut self, e: &a::Expr, mutable: bool) -> R<Option<(CPlace, Ty)>> {
        self.with_indices(e, Access::Address, |this| {
            this.writes = mutable;
            let place = match this.try_place(e) { Ok(None) => this.element_place(e, true), place => place };
            this.writes = false;
            place
        })
    }

    /// What the `&mut` in an element of a named array points at, `*a[i]`: the array is lent whole
    /// and gives back a loan of one element's referent. Which element is not said, so the model
    /// treats it as any of them. A literal index into a local array is a place of its own.
    fn lent_element(&mut self, element: &a::Expr) -> R<Option<(CPlace, Ty)>> {
        let a::Expression::Index(base, index) = &element.kind else { return Ok(None) };
        // The array is read here by its name, and lent whole below.
        visit(&element.span);
        visit(&base.span);
        let a::Expression::Name(name) = &base.kind else { return Ok(None) };
        let Some(l) = self.lookup(name) else { return Ok(None) };
        let (array, deref) = match self.locals[l].2 { Ty::Borrow { pointee, .. } => (pointee.ty(), true), t => (t, false) };
        let Some(super::super::semantic_types::Kind::Array(held, _)) = self.e.layouts.get(array).map(|a| a.kind.clone()) else { return Ok(None) };
        let Ty::Borrow { mutable: true, pointee } = held else { return Ok(None) };
        if !deref && matches!(index.kind, a::Expression::Integer(_)) { return Ok(None); }
        if self.e.slots(held)? != 1 { return Ok(None); }
        // The index is read, whatever is done with the element.
        let mutable = std::mem::take(&mut self.writes);
        let op = if mutable { "&mut" } else { "&" };
        let Some(whole) = Pointee::from_ty(array) else { return Ok(None) };
        let (param, result) = (Ty::Borrow { mutable, pointee: whole }, Ty::Borrow { mutable, pointee });
        let input = self.e.with_names(param, &["s".into(), "a".into()]);
        let output = self.e.with_names(result, &["s".into()]);
        let extern_name = self.e.fresh_name("lend-element");
        let decl = format!("(extern {extern_name} (lt s a) (outlives (a s)) (params (p {input}) (i int)) (result {output}))");
        self.e.externs.insert(extern_name.clone(), (extern_name.clone(), decl));
        let at = match self.saved_index(index) {
            Some(saved) => saved,
            None => {
                let at = self.expr(index, Some(Ty::U64))?;
                self.operand(at, Use::Pass)?
            }
        };
        let place = self.place_text(&CPlace { root: l, pf: None, deref, qf: None });
        let arg = self.temp(format!("({op} {place})"), param)?;
        let arg = self.operand(arg, Use::Pass)?;
        let Val::Temp(root, _) = self.temp(format!("(call {extern_name} {arg} {at})"), result)? else { unreachable!() };
        Ok(Some((CPlace { root, pf: None, deref: true, qf: None }, pointee.ty())))
    }

    /// A right-hand side for an assignment of a whole local: a borrow or a call made in place, or
    /// an operand.
    fn rvalue_typed(&mut self, value: &a::Expr, expected: Option<Ty>) -> R<(String, Ty)> {
        if let a::Expression::Unary(op @ ("&" | "&mut"), target) = &value.kind
            && let a::Expression::Unary("*", inner) = &target.kind
            && let a::Expression::Unary("*", base) = &inner.kind
            && let a::Expression::Name(n) = &base.kind
            && let Some(l) = self.lookup(n)
            && let Some(lent) = self.reborrow_slot(l, *op == "&mut")? {
            // `&**r` is read whole, as one loan through the slot `r`.
            [target, inner, base].iter().for_each(|read| visit(&read.span));
            return Ok(lent);
        }
        if let a::Expression::Unary(op @ ("&" | "&mut"), inner) = &value.kind
            && let Some((p, t)) = self.lent_place(inner, *op == "&mut")? {
            let mutable = *op == "&mut";
            let ty = self.borrow_ty(mutable, t)?;
            if !mutable && let Some(read) = self.read_past(&p, t)? { return Ok((read, ty)); }
            if let Some(given) = self.hand_over(&p, t, mutable)? { return Ok((given, ty)); }
            return Ok((format!("({op} {})", self.borrow_place(&p, t)?), ty));
        }
        let v = self.expr(value, expected)?;
        let t = self.val_ty(&v);
        // A `&mut` held by a local, bound again: lent on, as a call's argument is.
        Ok((self.operand(v, Use::Pass)?, t))
    }

    fn borrow_ty(&mut self, mutable: bool, t: Ty) -> R<Ty> {
        let Some(pointee) = Pointee::from_ty(t) else { return out("reference to a reference", self.e.show(t)) };
        Ok(Ty::Borrow { mutable, pointee })
    }

    fn val_ty(&self, v: &Val) -> Ty {
        match v { Val::Place(_, t) | Val::Temp(_, t) => *t, Val::Const(_, t) => *t }
    }

    /// The core operand that hands this value on.
    fn operand(&mut self, v: Val, how: Use) -> R<String> {
        match v {
            Val::Const(n, _) => Ok(n.to_string()),
            Val::Temp(l, _) => Ok(format!("(move {})", self.lname(l))),
            Val::Place(p, t) => {
                if self.e.layouts.properties(t).copy && !matches!(t, Ty::Borrow { mutable: true, .. }) {
                    return Ok(format!("(copy {})", self.place_text(&p)));
                }
                let whole = !self.slots.contains(&p.root) && p.pf.is_none() && !p.deref && p.qf.is_none();
                if let Ty::Borrow { mutable: true, .. } = t && how == Use::Pass && !(whole && (self.handed_over(p.root) || self.last_named(p.root))) {
                    // Lent on: a reborrow of what it points at.
                    if p.deref { return out("place too deep", "a `&mut` reached through a reference, lent on"); }
                    let tmp = self.new_local("t", t)?;
                    let inner = CPlace { root: p.root, pf: p.pf.clone(), deref: true, qf: None };
                    let s = format!("(let {} (&mut {}))", self.lname(tmp), self.place_text(&inner));
                    self.pending.push(s);
                    return Ok(format!("(move {})", self.lname(tmp)));
                }
                if whole { self.gone.insert(p.root); return Ok(format!("(move {})", self.lname(p.root))); }
                out("move out of a field", self.place_text(&p))
            }
        }
    }

    /// After the paths of an `if` or a `match`, each with its statements, whether it leaves and
    /// what it moved: a value that some path moved, and whose end does something, is disposed of at
    /// the end of each path that still has it.
    /// A reference some path took again (`grow`) is taken again after them all: gives those lines.
    fn joined(&mut self, before: &(BTreeSet<usize>, usize), widened: usize, paths: &mut [(Vec<String>, bool, BTreeSet<usize>)]) -> R<Vec<String>> {
        let mut again = Vec::new();
        for m in self.widened[widened..].iter().copied().filter(|m| *m < before.1).collect::<BTreeSet<_>>() {
            if paths.iter().any(|p| !p.1 && p.2.contains(&m)) { continue; }
            // Those made of it are later locals, so each comes after what it points at.
            for (text, leaves, _) in paths.iter_mut() { if !*leaves { let end = format!("(end {})", self.lname(m)); let at = text.len() - again.len(); text.insert(at, end); } }
            again.push(self.retaken(m));
        }
        let moved: BTreeSet<usize> = paths.iter().filter(|p| !p.1).flat_map(|p| p.2.iter().copied()).filter(|l| *l < before.1).collect();
        for (text, leaves, gone) in paths.iter_mut() {
            if *leaves { continue; }
            for l in moved.difference(&gone.clone()).copied() {
                let t = self.locals[l].2;
                if !self.e.lends(t) || self.e.layouts.properties(t).implicit_discard || matches!(t, Ty::Borrow { .. }) { continue; }
                let saved = std::mem::take(&mut self.pending);
                let made = self.dispose(l, t);
                text.append(&mut std::mem::replace(&mut self.pending, saved));
                made?;
            }
        }
        self.gone = before.0.union(&moved).copied().collect();
        Ok(again)
    }

    /// The `&mut` local made again of what it points at, which grew since.
    fn retaken(&self, m: usize) -> String {
        let at = self.origins[&m];
        format!("(let {} (&mut {}))", self.lname(m), if matches!(self.locals[at].2, Ty::Borrow { .. }) { format!("(* {})", self.lname(at)) } else { self.lname(at).to_string() })
    }

    /// What `discard` does with the local's value: takes it over.
    fn dispose(&mut self, l: usize, t: Ty) -> R<()> {
        let (lts, text) = self.held_names(t)?;
        let name = self.e.fresh_name("dispose");
        self.e.externs.insert(name.clone(), (name.clone(), format!("(extern {name}{lts} (params (x {text})) (result int))")));
        let done = self.new_local("done", Ty::Unit)?;
        self.pending.push(format!("(let {} (call {name} (move {})))", self.lname(done), self.lname(l)));
        self.gone.insert(l);
        Ok(())
    }

    /// A local for what a field that holds a record or sum holds (`Emitter::held`).
    fn kept_local(&mut self, wanted: &str, t: Ty) -> R<usize> {
        let l = self.new_local(wanted, t)?;
        self.locals[l].1 = format!("(& static {})", self.locals[l].1);
        Ok(l)
    }
    /// A type that holds itself is `int` where its own declaration was being made, and a record or
    /// sum elsewhere: the core has no form for that field.
    fn folded(&mut self, fields: &[(String, Ty, bool)]) -> R<()> {
        for (name, t, seen) in fields { if !seen && self.e.held(*t)? { return out("recursive type", name.clone()); } }
        Ok(())
    }
    fn held_names(&mut self, t: Ty) -> R<(String, String)> {
        let names: Vec<String> = (0..self.e.slots(t)?).map(|i| format!("a{i}")).collect();
        Ok((if names.is_empty() { String::new() } else { format!(" (lt {})", names.join(" ")) }, self.e.with_names(t, &names)))
    }
    /// The operand that puts this value in a field of type `t`.
    fn store(&mut self, v: Val, t: Ty) -> R<String> {
        let given = self.val_ty(&v);
        // `?` converts an error on its way out, and a literal alone does not say its type.
        let v = if self.e.local_ty(given)? != self.e.local_ty(t)? {
            // Where neither type carries a loan, the `from` that `?` calls (traits.rs,
            // `conversion`) takes one value and gives another, and ties nothing.
            if self.e.layouts.refinement(given).is_some() || self.e.layouts.refinement(t).is_some() {
                return out("argument coercion", "missing checked refinement conversion");
            }
            if matches!(v, Val::Const(..)) || self.e.slots(given)? != 0 || self.e.slots(t)? != 0 { return out("argument coercion", format!("{} as {}", self.e.show(given), self.e.show(t))); }
            let (from, to) = (self.e.with_names(given, &[]), self.e.with_names(t, &[]));
            let o = self.operand(v, Use::Pass)?;
            let name = self.e.fresh_name("convert");
            self.e.externs.insert(name.clone(), (name.clone(), format!("(extern {name} (params (x {from})) (result {to}))")));
            self.temp(format!("(call {name} {o})"), t)?
        } else { v };
        let o = self.operand(v, Use::Pass)?;
        if !self.e.held(t)? { return Ok(o); }
        let (lts, text) = self.held_names(t)?;
        let name = self.e.fresh_name("store");
        self.e.externs.insert(name.clone(), (name.clone(), format!("(extern {name}{lts} (params (x {text})) (result (& static {text})))")));
        let l = self.kept_local("k", t)?;
        self.pending.push(format!("(let {} (call {name} {o}))", self.lname(l)));
        Ok(format!("(move {})", self.lname(l)))
    }
    /// The value a field of type `t` holds, taken out of `operand`, into a local of its own.
    fn take(&mut self, operand: &str, t: Ty, wanted: &str) -> R<usize> {
        let l = self.new_local(wanted, t)?;
        if !self.e.held(t)? { self.pending.push(format!("(let {} {operand})", self.lname(l))); return Ok(l); }
        let (lts, text) = self.held_names(t)?;
        let name = self.e.fresh_name("take");
        self.e.externs.insert(name.clone(), (name.clone(), format!("(extern {name}{lts} (params (x (& static {text}))) (result {text}))")));
        self.pending.push(format!("(let {} (call {name} {operand}))", self.lname(l)));
        Ok(l)
    }
    /// An extern from a loan of a value of type `whole` to a loan of what is in it: of type
    /// `part`, whose lifetimes are `within`, as the declaration of `whole` names them.
    fn projection(&mut self, wanted: &str, whole: Ty, part: Ty, within: &[String], mutable: bool) -> R<(String, Ty, Ty)> {
        let adt = self.e.adt(whole)?;
        let (Some(from), Some(to)) = (Pointee::from_ty(whole), Pointee::from_ty(part)) else { return out("place too deep", "a part that no reference points at") };
        let (from, to) = (Ty::Borrow { mutable, pointee: from }, Ty::Borrow { mutable, pointee: to });
        let names = |inner: &[String]| -> Vec<String> { std::iter::once("s".to_string()).chain(inner.iter().cloned()).collect() };
        let (input, output) = (self.e.with_names(from, &names(&adt.lts)), self.e.with_names(to, &names(within)));
        let name = self.e.fresh_name(wanted);
        let outlives = if adt.lts.is_empty() { String::new() } else { format!(" (outlives {})", adt.lts.iter().map(|l| format!("({l} s)")).collect::<Vec<_>>().join(" ")) };
        self.e.externs.insert(name.clone(), (name.clone(), format!("(extern {name} (lt {}){outlives} (params (x {input})) (result {output}))", names(&adt.lts).join(" "))));
        Ok((name, from, to))
    }
    /// The field or element `field` of the record or array at `p`.
    fn field_of(&mut self, p: CPlace, record: Ty, field: &str, ft: Ty, whole_field: bool) -> R<Option<(CPlace, Ty)>> {
        let adt = self.e.adt(record)?;
        let held = self.e.held(ft)?;
        if let Some(one) = adt.variants[0].1.iter().find(|(n, _, _)| n == field) { self.folded(std::slice::from_ref(one))?; }
        let mutable = self.writes || whole_field;
        self.reached.push((record, field.to_string(), mutable, (held && !whole_field).then_some(ft)));
        if !held || whole_field {
            return if p.deref {
                if p.qf.is_some() { return out("place too deep", "two fields behind a reference"); }
                Ok(Some((CPlace { qf: Some(atom(field)), ..p }, ft)))
            } else {
                if p.pf.is_some() { return out("place too deep", "a field of a field"); }
                Ok(Some((CPlace { pf: Some(atom(field)), ..p }, ft)))
            };
        }
        let Some(at) = adt.variants[0].1.iter().position(|(n, _, _)| n == field) else { return out("field", field.to_string()) };
        let (name, from, to) = self.projection("part", record, ft, &adt.within[0][at], mutable)?;
        let op = if mutable { "&mut" } else { "&" };
        let lent = self.temp(format!("({op} {})", self.place_text(&p)), from)?;
        let lent = self.operand(lent, Use::Pass)?;
        let Val::Temp(root, _) = self.temp(format!("(call {name} {lent})"), to)? else { unreachable!() };
        Ok(Some((CPlace { root, pf: None, deref: true, qf: None }, ft)))
    }

    /// Store a value in a new temporary, as a place.
    fn temp(&mut self, rv: String, t: Ty) -> R<Val> {
        let l = self.new_local("t", t)?;
        self.pending.push(format!("(let {} {rv})", self.lname(l)));
        Ok(Val::Temp(l, t))
    }

    /// What the reference at `p`, itself reached through a reference, points at: one that is copied
    /// is read into a temporary, and a `&mut` is lent on.
    fn behind(&mut self, p: &CPlace, t: Ty) -> R<(CPlace, Ty)> {
        let Ty::Borrow { pointee, .. } = t else { return out("type", "dereference of a value that is not a reference") };
        let qf = matches!(pointee.ty(), Ty::Borrow { .. } | Ty::Param { .. }).then(|| SLOT.into());
        if !self.e.layouts.properties(t).copy {
            if let Some(lent) = self.lent_field(p, t)? { return Ok(lent); }
            let named = p.pf.is_none() && p.qf.as_deref() == Some(SLOT);
            let Some((lent, t)) = (if named { self.reborrow_slot(p.root, self.writes)? } else { None }) else { return out("unique reborrow through a slot", self.place_text(p)) };
            let Val::Temp(root, _) = self.temp(lent, t)? else { unreachable!() };
            return Ok((CPlace { root, pf: None, deref: true, qf }, pointee.ty()));
        }
        let Val::Temp(root, _) = self.temp(format!("(copy {})", self.place_text(p)), t)? else { unreachable!() };
        Ok((CPlace { root, pf: None, deref: true, qf }, pointee.ty()))
    }

    /// `p` of type `t`, or what it points at where it is a reference.
    fn referent(&mut self, p: CPlace, t: Ty) -> R<(CPlace, Ty)> {
        match t {
            Ty::Borrow { .. } if p.deref => self.behind(&p, t),
            Ty::Borrow { pointee, .. } => Ok((CPlace { deref: true, ..p }, pointee.ty())),
            t => Ok((p, t)),
        }
    }

    /// The whole of an array or slice at `p`, lent for one step (`lent_step`): `method` names it,
    /// and `index` is the element it lends, where it lends one.
    fn lent_whole(&mut self, method: &str, p: &CPlace, t: Ty, to: Ty, mutable: bool, index: Option<String>) -> R<Val> {
        let Some(pointee) = Pointee::from_ty(t) else { return out("method", method.to_string()) };
        let from = Ty::Borrow { mutable, pointee };
        let name = self.lent_step(method, from, to, 0, index.is_some())?;
        let lent = self.temp(format!("({} {})", if mutable { "&mut" } else { "&" }, self.place_text(p)), from)?;
        let lent = self.operand(lent, Use::Pass)?;
        self.temp(format!("(call {name} {lent}{})", index.map(|i| format!(" {i}")).unwrap_or_default()), to)
    }

    /// `a[i]` of an array, and of a slice where `slices`, by an index that is no literal: the
    /// whole is lent, and gives back a loan of one element. Which one is not said, so the model
    /// treats it as any of them.
    fn element_place(&mut self, element: &a::Expr, slices: bool) -> R<Option<(CPlace, Ty)>> {
        let a::Expression::Index(base, index) = &element.kind else { return Ok(None) };
        let mutable = std::mem::take(&mut self.writes);
        let (began, made) = (self.pending.len(), self.locals.len());
        // `self.at[self.index]`: lending `self.at` lends all of `self` in the model, so an index
        // that only reads fields is read first. Reading it changes nothing the place is found by.
        let site = subscript(self.owner, index);
        let saved = self.saved_index(index);
        let snapshot = saved.is_none() && self.e.settled.snapshots.contains(&site);
        let first = if saved.is_some() || snapshot || matches!(index.kind, a::Expression::Name(_))
            || !only_reads(index) || !only_reads(base) { saved } else {
            self.writes = false;
            let at = self.expr(index, Some(Ty::U64))?;
            let at = self.operand(at, Use::Pass)?;
            let Val::Temp(at, _) = self.temp(at, Ty::U64)? else { unreachable!() };
            Some(format!("(copy {})", self.locals[at].0))
        };
        self.writes = mutable;
        let place = self.try_place(base);
        self.writes = mutable;
        let Some((p, t)) = place? else { self.pending.truncate(began); self.locals.truncate(made); return Ok(None) };
        let inside = match t { Ty::Borrow { pointee, .. } => pointee.ty(), t => t };
        let held = match (inside, self.e.layouts.get(inside).map(|a| a.kind.clone())) {
            (Ty::Slice(id), _) if slices && !self.e.layouts.is_str(id) => self.e.layouts.slice_element(id),
            (_, Some(super::super::semantic_types::Kind::Array(held, _))) => held,
            _ => { self.pending.truncate(began); self.locals.truncate(made); return self.container_element(element, mutable) }
        };
        if mutable && self.e.slots(held)? != 0 { return out("element written at an index not known", self.e.show(held)); }
        let (mut p, t) = self.referent(p, t)?;
        if snapshot {
            if mutable || !self.fixed_index(index)? || !self.e.layouts.properties(t).copy {
                return out("array snapshot", self.e.show(t));
            }
            let Val::Temp(root, _) = self.temp(format!("(copy {})", self.place_text(&p)), t)? else { unreachable!() };
            p = CPlace { root, pf: None, deref: false, qf: None };
        }
        let Some(pointee) = Pointee::from_ty(held) else { return out("index", self.e.show(held)) };
        self.writes = false;
        let at = match first { Some(at) => at, None => { let at = self.expr(index, Some(Ty::U64))?; self.operand(at, Use::Pass)? } };
        self.writes = mutable;
        let Val::Temp(root, _) = self.lent_whole("element-of", &p, t, Ty::Borrow { mutable, pointee }, mutable, Some(at))? else { unreachable!() };
        let qf = matches!(held, Ty::Borrow { .. } | Ty::Param { .. }).then(|| SLOT.into());
        Ok(Some((CPlace { root, pf: None, deref: true, qf }, held)))
    }

    /// `v[i]` of a container that lends its elements (`cell`, `cell_mut`): what the reference that
    /// gives points at, where the compiler read it so.
    fn container_element(&mut self, element: &a::Expr, mutable: bool) -> R<Option<(CPlace, Ty)>> {
        let Some(call) = self.read_as(element, true) else { return Ok(None) };
        self.writes = false;
        let given = self.expr(&call, None)?;
        self.writes = mutable;
        let Val::Temp(root, Ty::Borrow { pointee, .. }) = given else { return Ok(None) };
        let held = pointee.ty();
        let qf = matches!(held, Ty::Borrow { .. } | Ty::Param { .. }).then(|| SLOT.into());
        Ok(Some((CPlace { root, pf: None, deref: true, qf }, held)))
    }

    /// `a.slice()`, `a.slice_mut()` and `a.len()` of a fixed array, or of one a reference points at.
    fn array_method(&mut self, receiver: &a::Expr, method: &str) -> R<Option<Val>> {
        let mutable = method == "slice_mut";
        let (began, made, stored) = (self.pending.len(), self.locals.len(), self.stored.len());
        let Some((p, t)) = self.lent_place(receiver, mutable)? else { return Ok(None) };
        let inside = match t { Ty::Borrow { pointee, .. } => pointee.ty(), t => t };
        let Some(super::super::semantic_types::Kind::Array(held, _)) = self.e.layouts.get(inside).map(|a| a.kind.clone()) else {
            self.pending.truncate(began);
            self.locals.truncate(made);
            self.stored.truncate(stored);
            return Ok(None);
        };
        self.writes = mutable;
        let reached = self.referent(p, t);
        self.writes = false;
        let (p, t) = reached?;
        let Ty::Slice(id) = self.e.layouts.slice_of(held).map_err(|e| Out { reason: "type", detail: e.message.to_string() })? else { unreachable!() };
        let slice = self.lent_whole("array-slice", &p, t, Ty::Borrow { mutable, pointee: Pointee::Slice(id) }, mutable, None)?;
        if method != "len" { return Ok(Some(slice)); }
        self.slice_method(slice, false, id, "len", &[]).map(Some)
    }

    /// The place an expression names, when it names one the core can reach.
    fn try_place(&mut self, e: &a::Expr) -> R<Option<(CPlace, Ty)>> {
        let found = self.place_inner(e)?;
        // Keep the actual projection. An endpoint on the whole holder
        // could conflict with a loan of an unrelated sibling field.
        if let Some((p, t)) = &found
            && let Some(entry) = self.index_holders.iter_mut().find(|(h, _)| h.root == p.root)
        {
            *entry = (p.clone(), *t);
        }
        Ok(found)
    }

    fn place_inner(&mut self, e: &a::Expr) -> R<Option<(CPlace, Ty)>> {
        visit(&e.span);
        let whole_field = std::mem::take(&mut self.whole_field);
        match &e.kind {
            a::Expression::Name(n) => Ok(self.lookup(n).map(|l| { self.named = Some((l, e.span.start)); self.named_at.insert(l, e.span.start); (CPlace { root: l, pf: None, deref: false, qf: None }, self.locals[l].2) })),
            a::Expression::Unary("*", inner) => {
                if let Some(lent) = self.lent_element(inner)? { return Ok(Some(lent)); }
                let found = match self.try_place(inner)? { None if matches!(inner.kind, a::Expression::Index(..)) => self.element_place(inner, false)?, found => found };
                let Some((p, t)) = found else {
                    // `*call()`: the reference the call gave, in a temporary.
                    let v = self.expr(inner, None)?;
                    let Val::Temp(l, t) = v else { return Ok(None) };
                    let Ty::Borrow { pointee, .. } = t else { return out("type", "dereference of a value that is not a reference") };
                    let qf = matches!(pointee.ty(), Ty::Borrow { .. } | Ty::Param { .. }).then(|| SLOT.into());
                    return Ok(Some((CPlace { root: l, pf: None, deref: true, qf }, pointee.ty())));
                };
                let Ty::Borrow { pointee, .. } = t else { return out("type", "dereference of a value that is not a reference") };
                let qf = matches!(pointee.ty(), Ty::Borrow { .. } | Ty::Param { .. }).then(|| SLOT.into());
                if p.deref { return self.behind(&p, t).map(Some); }
                Ok(Some((CPlace { deref: true, qf, ..p }, pointee.ty())))
            }
            a::Expression::Field(inner, name) => {
                if let a::Expression::Name(n) = &inner.kind && self.lookup(n).is_none() { return Ok(None); }
                let Some((p, t)) = (match self.try_place(inner)? { None => self.element_place(inner, true)?, found => found }) else { return Ok(None) };
                // `q.f` of a `q: &&T`: of the reference nearest the value.
                if matches!(t, Ty::Borrow { pointee, .. } if matches!(pointee.ty(), Ty::Borrow { .. })) {
                    let nearer = a::Expr { kind: a::Expression::Unary("*", inner.clone()), span: inner.span.clone() };
                    return self.try_place(&a::Expr { kind: a::Expression::Field(Box::new(nearer), name.clone()), span: e.span.clone() });
                }
                // `v.item.f`, where the field `item` is a reference: read out of `v` first.
                let (p, t) = if p.deref && matches!(t, Ty::Borrow { .. }) && self.e.layouts.properties(t).copy {
                    let Val::Temp(root, _) = self.temp(format!("(copy {})", self.place_text(&p)), t)? else { unreachable!() };
                    (CPlace { root, pf: None, deref: false, qf: None }, t)
                } else { (p, t) };
                // `r.f` of a reference `r`: the field of what it points at.
                let (p, t) = self.referent(p, t)?;
                let Some(agg) = self.e.layouts.get(t).cloned() else { return out("field of a value that is not a record", name.clone()) };
                let Some(field) = agg.fields.iter().find(|f| f.name == *name) else { return out("field", name.clone()) };
                let (ft, name) = (field.ty, name.clone());
                self.field_of(p, t, &name, ft, whole_field)
            }
            a::Expression::Index(inner, index) => {
                let a::Expression::Integer(index) = index.kind else { return self.element_place(e, false); };
                let Ok(index) = usize::try_from(index) else { return Ok(None); };
                let Some((p, t)) = self.try_place(inner)? else { return Ok(None) };
                let inside = match t { Ty::Borrow { pointee, .. } => pointee.ty(), t => t };
                if !self.e.layouts.get(inside).is_some_and(|a| matches!(a.kind, super::super::semantic_types::Kind::Array(..))) { return Ok(None); }
                let (p, t) = self.referent(p, t)?;
                let Some(agg) = self.e.layouts.get(t).cloned() else { return Ok(None) };
                if !matches!(agg.kind, super::super::semantic_types::Kind::Array(..)) { return Ok(None); }
                let Some(field) = agg.fields.get(index) else { return Ok(None) };
                let ft = field.ty;
                self.field_of(p, t, &index.to_string(), ft, whole_field)
            }
            a::Expression::Unary("move", inner) => self.try_place(inner),
            _ => Ok(None),
        }
    }

    fn conversion(&self, e: &a::Expr) -> Option<&Option<Conversion>> {
        self.e.settled.conversions.iter().find(|(owner, written, _)| *owner == self.owner && written.span == e.span && written == e)
            .map(|(_, _, conversion)| conversion)
    }

    fn expr(&mut self, e: &a::Expr, expected: Option<Ty>) -> R<Val> {
        let Some(step) = self.conversion(e) else { return self.unconverted(e, expected) };
        let Some(Conversion { read, base, build }) = step.clone() else {
            return out("argument coercion", "different scalar conversions at one expression");
        };
        // Read the same operand once. A place stays a place, so a projected
        // read through a loan is still a read through that loan. A call's
        // result already has its own temporary.
        let input = match read.as_ref() {
            Some(key) => self.refined_type(key, base)?,
            None => base,
        };
        let mut v = self.unconverted(e, Some(input))?;
        if self.val_ty(&v) != input {
            return out("argument coercion", format!("expected {} before a scalar conversion", self.e.show(input)));
        }
        if read.is_some() {
            let p = match v {
                Val::Place(p, _) => p,
                Val::Temp(root, _) => CPlace { root, pf: None, deref: false, qf: None },
                Val::Const(..) => return out("argument coercion", "refinement without a record"),
            };
            let Some((p, t)) = self.field_of(p, input, "#scalar", base, false)? else {
                return out("field", "#scalar");
            };
            v = Val::Place(p, t);
        }
        if let Some(key) = build {
            let result = self.refined_type(&key, base)?;
            let operand = self.operand(v, Use::Pass)?;
            let Some(name) = self.e.bodies.get(&key) else { return out("refinement constructor", key) };
            return self.temp(format!("(call {name} {operand})"), result);
        }
        Ok(v)
    }

    fn refined_type(&self, key: &str, base: Ty) -> R<Ty> {
        if let Some(sig) = self.e.signatures.get(key)
            && sig.contracted && sig.params == [base]
            && self.e.layouts.refinement(sig.result).is_some_and(|(n,t)| t == base && crate::compiler::refinement::constructor(n) == key) {
            return Ok(sig.result);
        }
        out("refinement constructor", key)
    }

    fn unconverted(&mut self, e: &a::Expr, expected: Option<Ty>) -> R<Val> {
        visit(&e.span);
        // An implicit shared receiver can be a place even in expression
        // position. A checked value read takes its snapshot instead.
        if let Some((p, t)) = self.with_indices(e, Access::Value, |this| this.try_place(e))? {
            // Read where it is written, before the operands after it.
            if self.e.early.contains(&(e.span.start, e.span.end)) && self.e.layouts.properties(t).copy && !self.e.layouts.carries(t) { return self.temp(format!("(copy {})", self.place_text(&p)), t); }
            return Ok(Val::Place(p, t));
        }
        match &e.kind {
            a::Expression::Integer(n) => Ok(Val::Const(*n as i128, expected.filter(|t| matches!(t, Ty::Unsigned(_) | Ty::I64 | Ty::F64)).unwrap_or(Ty::U64))),
            a::Expression::Bool(b) => Ok(Val::Const(*b as i128, Ty::Bool)),
            a::Expression::Unit => Ok(Val::Const(0, Ty::Unit)),
            a::Expression::Float(_) => Ok(Val::Const(0, Ty::F64)),
            a::Expression::Unary(op @ ("&" | "&mut"), inner) => {
                let mutable = *op == "&mut";
                match self.lent_place(inner, mutable)? {
                    Some((p, t)) => {
                        let ty = self.borrow_ty(mutable, t)?;
                        let lent = match self.read_past(&p, t)? {
                            Some(read) if !mutable => read,
                            _ => match self.hand_over(&p, t, mutable)? { Some(given) => given, None => format!("({op} {})", self.borrow_place(&p, t)?) },
                        };
                        self.temp(lent, ty)
                    }
                    None if matches!(inner.kind, a::Expression::Index(..)) && let Some(call) = self.read_as(e, true) => self.expr(&call, expected),
                    None => {
                        let pointee_expected = match expected { Some(Ty::Borrow { pointee, .. }) => Some(pointee.ty()), _ => None };
                        let v = self.expr(inner, pointee_expected)?;
                        let t = self.val_ty(&v);
                        let op_text = self.operand(v, Use::Pass)?;
                        self.unnamed(t)?;
                        let stored = self.new_local("s", t)?;
                        self.pending.push(format!("(let {} {op_text})", self.lname(stored)));
                        self.stored.push(stored);
                        let ty = self.borrow_ty(mutable, t)?;
                        self.temp(format!("({op} {})", self.lname(stored)), ty)
                    }
                }
            }
            a::Expression::Unary("-", inner) | a::Expression::Unary("!", inner) => {
                let v = self.expr(inner, expected)?;
                let t = self.val_ty(&v);
                if self.e.shape(t)? != Shape::Int || !matches!(t, Ty::Unsigned(_) | Ty::I64 | Ty::F64 | Ty::Bool) { return out("operator on a record", "unary operator"); }
                let o = self.operand(v, Use::Pass)?;
                let f = self.e.op("neg");
                self.temp(format!("(call {f} {o})"), t)
            }
            a::Expression::Binary(op, l, r) => {
                let (began, made, stored) = (self.pending.len(), self.locals.len(), self.stored.len());
                match self.binary(op, l, r, expected) {
                    // An operator on a record is its trait's method, the call the checker read.
                    Err(o) if o.reason == "operator on a record" && let Some(call @ a::Expr { kind: a::Expression::Call(..), .. }) = self.read_as(e, false) => {
                        self.pending.truncate(began);
                        self.locals.truncate(made);
                        self.stored.truncate(stored);
                        self.expr(&call, expected)
                    }
                    made => made,
                }
            }
            a::Expression::Call(callee, args) => {
                self.calls.push((e.span.start, e.span.end));
                let expected = self.settled(e).or(expected);
                // Neither a zero-operand associated constant nor an explicit
                // scalar witness can be recovered from the value arguments.
                // Use the selected function and its scoped substitution together.
                if (matches!(&callee.kind, a::Expression::Name(n) if n.ends_with('>') && self.lookup(n).is_none())
                    || matches!(&callee.kind, a::Expression::Field(_, m) if m.contains("#const#")))
                    && let Some(selected) = self.e.settled.direct.get(&(self.owner, (e.span.start, e.span.end))) {
                    let key = selected.clone().ok_or_else(|| Out { reason: "generic callee", detail: "conflicting call targets".into() })?;
                    let made = self.invoke(&key, None, args, expected);
                    self.calls.pop();
                    return made;
                }
                let read = self.read_as(e, false).filter(|read| matches!(&read.kind, a::Expression::Call(to, _) if matches!(to.kind, a::Expression::Name(_))) && (matches!(callee.kind, a::Expression::Field(..)) || matches!(&callee.kind, a::Expression::Name(n) if self.lookup(n).is_some())));
                let (began, made, stored) = (self.pending.len(), self.locals.len(), self.stored.len());
                let made = match self.call(callee, args, expected) {
                    // A method of a type parameter's trait, of an array, or found another way.
                    // And `f(x)` of a local, which the checker read as its function type's `call`.
                    Err(o) if matches!(o.reason, "method" | "callee without a signature" | "call of a function value") && let Some(a::Expr { kind: a::Expression::Call(callee, args), .. }) = &read => {
                        // A rewrite to a trait method precedes inference.
                        // A failed call can have that rewrite but no unique
                        // scalar inputs. Never infer them from a numbered impl.
                        if let a::Expression::Name(name) = &callee.kind
                            && self.e.signatures.get(name).is_some_and(|sig| sig.required &&
                                sig.bounds.iter().any(|b| crate::parser::const_generics::scalar_bound(b).is_some()))
                            && self.settled_arguments(name).is_none() {
                            return Err(o);
                        }
                        self.pending.truncate(began);
                        self.locals.truncate(made);
                        self.stored.truncate(stored);
                        self.receiver = None;
                        self.call(callee, args, expected)?
                    }
                    made => made?,
                };
                self.calls.pop();
                Ok(made)
            }
            a::Expression::Name(n) => {
                // A variant with nothing in it.
                if self.e.layouts.is_variant(n) { let expected = self.settled(e).or(expected); return self.construct(n, &[], expected); }
                out("name", format!("`{n}` is not a local"))
            }
            a::Expression::Field(..) => out("field", "a field the core cannot reach"),
            a::Expression::Index(..) => match self.read_as(e, false) {
                Some(call) if !matches!(call.kind, a::Expression::Index(..)) => self.expr(&call, expected),
                _ => out("index", ""),
            },
            a::Expression::Record(values) => {
                let known = expected.filter(|t| self.e.layouts.nominal(*t).is_none()).and_then(|t| self.e.layouts.get(t)).map(|a| a.fields.clone());
                let mut given = Vec::new();
                for (label, value) in values {
                    let wanted = known.as_ref().and_then(|fields| fields.iter().find(|f| f.name == *label)).map(|f| f.ty);
                    let value = self.expr(value, wanted)?;
                    let ty = wanted.unwrap_or(self.val_ty(&value));
                    given.push((label.clone(), ty, self.store(value, ty)?));
                }
                let t = self.e.layouts.anonymous(given.iter().map(|(n, t, _)| (n.clone(), *t)).collect()).map_err(|e| Out { reason: "type", detail: e.message.to_string() })?;
                let adt = self.e.adt(t)?;
                let fields = adt.variants[0].1.clone();
                self.folded(&fields)?;
                let operands: Vec<String> = fields.iter().filter_map(|(n, ..)| given.iter().find(|(label, ..)| label == n).map(|(_, _, o)| o.clone())).collect();
                self.temp(format!("(con {} {})", adt.name, operands.join(" ")), t)
            }
            a::Expression::Inject(..) => out("anonymous record or sum", "value"),
            a::Expression::Array(items) => {
                let mut made = Vec::new();
                let t = match expected {
                    Some(t @ Ty::Aggregate(_)) => t,
                    _ => {
                        let Some(first) = items.first() else { return out("array", "an empty array with no written type"); };
                        let v = self.expr(first, None)?;
                        let element = self.val_ty(&v);
                        made.push(v);
                        self.e.layouts.array(element, items.len() as u64).map_err(|e| Out { reason: "array", detail: e.message.to_string() })?
                    }
                };
                let element = self.e.layouts.get(t).and_then(|a| match a.kind { super::super::semantic_types::Kind::Array(element, _) => Some(element), _ => None })
                    .ok_or_else(|| Out { reason: "array", detail: self.e.show(t) })?;
                let adt = self.e.adt(t)?;
                let mut ops = Vec::new();
                for item in items.iter().skip(made.len()) {
                    made.push(self.expr(item, Some(element))?);
                }
                for v in made {
                    ops.push(self.store(v, element)?);
                }
                self.temp(format!("(con {} {})", adt.name, ops.join(" ")), t)
            }
            a::Expression::Repeat(..) => out("array", "a repeated element"),
            a::Expression::Try(_) | a::Expression::Conditional(..) | a::Expression::Matches(..) => out("expression form", "try or conditional"),
            a::Expression::Labelled(..) => out("expression form", "labelled argument"),
            a::Expression::SourceSite(_) | a::Expression::Forall { .. } | a::Expression::SpecCase { .. } => out("expression form", "specification"),
            a::Expression::Unary(op, _) => out("expression form", format!("unary {op}")),
        }
    }

    fn binary(&mut self, op: &str, l: &a::Expr, r: &a::Expr, expected: Option<Ty>) -> R<Val> {
        if matches!(op, "&&" | "||") {
            let lv = self.expr(l, Some(Ty::Bool))?;
            let lo = self.operand(lv, Use::Pass)?;
            let t = self.temp(lo, Ty::Bool)?;
            let Val::Temp(tl, _) = t else { unreachable!() };
            let saved = std::mem::take(&mut self.pending);
            let rv = self.expr(r, Some(Ty::Bool))?;
            let ro = self.operand(rv, Use::Pass)?;
            let mut right = std::mem::replace(&mut self.pending, saved);
            right.push(format!("(:= {} {ro})", self.lname(tl)));
            let name = self.lname(tl).to_string();
            let s = if op == "&&" { format!("(if (copy {name}) (then {}) (else (skip)))", right.join(" ")) } else { format!("(if (copy {name}) (then (skip)) (else {}))", right.join(" ")) };
            self.pending.push(s);
            return Ok(Val::Temp(tl, Ty::Bool));
        }
        let lv = self.expr(l, expected.filter(|_| !matches!(op, "==" | "!=" | "<" | ">" | "<=" | ">=")))?;
        let lt = self.val_ty(&lv);
        let began = self.pending.len();
        let rv = self.expr(r, Some(lt))?;
        let rt = self.val_ty(&rv);
        // `t + *bump(&mut t)`: the left side is read before what the right side does.
        let lv = match lv {
            Val::Place(p, t) if (self.pending.len() > began || p.deref && self.lname(p.root).contains('~') && matches!(rv, Val::Place(..))) && self.e.layouts.properties(t).copy && !matches!(t, Ty::Borrow { .. }) => {
                let read = self.new_local("t", t)?;
                let line = format!("(let {} (copy {}))", self.lname(read), self.place_text(&p));
                self.pending.insert(began, line);
                Val::Temp(read, t)
            }
            lv => lv,
        };
        let scalar = |t: Ty| matches!(t, Ty::Unsigned(_) | Ty::I64 | Ty::F64 | Ty::Bool);
        if !scalar(lt) || !scalar(rt) {
            return out("operator on a record", format!("`{op}` on {}", self.e.show(lt)));
        }
        let lo = self.operand(lv, Use::Pass)?;
        let ro = self.operand(rv, Use::Pass)?;
        let f = self.e.op("binary");
        let t = if matches!(op, "==" | "!=" | "<" | ">" | "<=" | ">=") { Ty::Bool } else { lt };
        self.temp(format!("(call {f} {lo} {ro})"), t)
    }

    /// `Variant(values)` or `Record(values)`.
    fn construct(&mut self, name: &str, args: &[a::Expr], expected: Option<Ty>) -> R<Val> {
        // A text literal where `&str` is wanted: a reference to storage that lasts the whole run.
        if name == "Text" && let Some(t @ Ty::Borrow { mutable: false, pointee: Pointee::Slice(id) }) = expected && self.e.layouts.is_str(id) {
            let f = self.e.op("text");
            return self.temp(format!("(call {f})"), t);
        }
        let t = if matches!(name, "Ok" | "Err") && !self.e.layouts.is_variant(name) {
            match expected.filter(|t| self.e.layouts.result_sum(*t).is_some()) {
                Some(t) => t,
                None => return out("generic constructor", format!("`{name}` with no `Result` type expected")),
            }
        } else if self.e.layouts.is_variant(name) {
            let (t, _) = self.e.layouts.variant(name, expected).map_err(|e| Out { reason: "generic constructor", detail: e.message.to_string() })?;
            t
        } else {
            self.e.layouts.constructor(name, expected).map_err(|e| Out { reason: "generic constructor", detail: e.message.to_string() })?
        };
        let adt = self.e.adt(t)?;
        let vname = if adt.record { adt.variants[0].0.clone() } else { name.to_string() };
        let Some((_, fields)) = adt.variants.iter().find(|(n, _)| *n == vname || atom(n) == vname).cloned() else { return out("variant", name.to_string()) };
        if fields.len() != args.len() {
            // A variant holding a record, given its fields; or a unit payload.
            if fields.is_empty() && args.len() == 1 && matches!(args[0].kind, a::Expression::Unit) {}
            else { return out("variant holding a record", name.to_string()); }
        }
        self.folded(&fields)?;
        // `H(&mut w, &y)`: the checker had `w` hold what `y` is lent for (`Checker::built_places`).
        let grown = self.calls.last().filter(|_| !args.is_empty()).and_then(|at| self.e.grown.get(at)).cloned().unwrap_or_default();
        let base = self.pending.len();
        let mut ops = Vec::new();
        for ((_, ft, _), arg) in fields.iter().zip(args) {
            let v = self.expr(arg, Some(*ft))?;
            ops.push(self.store(v, *ft)?);
        }
        let at = adt.variants.iter().position(|(n, _)| *n == vname || atom(n) == vname).unwrap_or_default();
        // Fields of one lifetime where something in one may be written through (`Two(None, &y)`).
        let ties = fields.iter().any(|(_, ft, _)| self.e.layouts.lends_unique(*ft))
            && adt.within[at].iter().enumerate().any(|(i, names)| adt.within[at][i + 1..].iter().flatten().any(|l| names.contains(l)));
        // `&'m mut V<'a>` in a field: `'a` outlives `'m`, so what is lent for `'a` is lent for `'m`
        // too, and a signature that takes the record says so.
        let mut implied: Vec<(String, String)> = Vec::new();
        for ((_, ft, _), names) in fields.iter().zip(&adt.within[at]) {
            let (Ty::Borrow { .. }, Some((outer, inner))) = (*ft, names.split_first()) else { continue };
            for l in inner { let pair = (l.clone(), outer.clone()); if l != outer && !implied.contains(&pair) { implied.push(pair); } }
        }
        if !grown.is_empty() || ties || !implied.is_empty() {
            let params = fields.iter().zip(&adt.within[at]).map(|((_, ft, kept), names)| if *kept { self.e.with_names(*ft, names) } else { "int".to_string() }).collect();
            let to = Asked { name: vname.clone(), id: format!("{} {vname} constructor", adt.name), lts: adt.lts.clone(), outlives: implied.clone(), params };
            self.grow(&to, &grown, base, &ops)?;
            // What each field holds where they share a lifetime is told apart by the core's `con`,
            // and not by a call: so it is built by a function of the fields, which the model checks.
            let mut params = Vec::new();
            for ((_, ft, kept), text) in fields.iter().zip(&to.params) { params.push(if *kept && self.e.held(*ft)? { format!("(& static {text})") } else { text.clone() }); }
            let id = format!("{} builds", to.id);
            if !self.e.externs.contains_key(&id) {
                let name = self.e.fresh_name(&format!("build-{vname}"));
                let names = adt.lts.join(" ");
                let typed: Vec<String> = params.iter().enumerate().map(|(i, t)| format!("(x{i} {t})")).collect();
                let moved: Vec<String> = params.iter().enumerate().map(|(i, t)| if t == "int" { format!("(copy x{i})") } else { format!("(move x{i})") }).collect();
                let local = self.e.local_ty(t)?;
                let decl = format!("(fn {name}{} (params {}) (result ({} {names})) (locals (h {local})) (body (let h (con {} {})) (return (move h))))", lifetimes_text(&adt.lts, &implied), typed.join(" "), adt.name, atom(&vname), moved.join(" "));
                self.e.externs.insert(id.clone(), (name, decl));
            }
            let name = self.e.externs[&id].0.clone();
            return self.temp(format!("(call {name} {})", ops.join(" ")), t);
        }
        self.temp(format!("(con {} {})", atom(&vname), ops.join(" ")), t)
    }

    fn call(&mut self, callee: &a::Expr, args: &[a::Expr], expected: Option<Ty>) -> R<Val> {
        let module = self.f.module;
        match &callee.kind {
            a::Expression::Name(n) if self.lookup(n).is_some() => out("call of a function value", n.clone()),
            // `#static_utf8_literal(i)`: the bytes of a text literal, which last the whole run and
            // borrow nothing (calls.rs). It is the text literal the core already has.
            // `brand value as name:` (`#open(value)`): the value, whose `Fresh` type parameter the
            // checker gives a brand new at this opening. A brand is a type and carries no loans.
            a::Expression::Name(n) if n == crate::parser::OPENING && let [inner] = args => self.expr(inner, expected),
            // `#static_allocator()`: the allocator a constant's initializer is given, which borrows
            // nothing (calls.rs).
            a::Expression::Name(n) if n == "#static_allocator" && args.is_empty() => Ok(Val::Const(0, Ty::Allocator)),
            // `discard(value)`: a value that holds no owner, taken and left (calls.rs).
            a::Expression::Name(n) if n == "discard" => {
                let [arg] = args else { return out("call arguments", n.clone()) };
                let v = self.expr(arg, None)?;
                let t = self.val_ty(&v);
                let taken = self.operand(v, Use::Pass)?;
                self.temp(taken, t)?;
                Ok(Val::Const(0, Ty::Unit))
            }
            a::Expression::Name(n) if n == "#static_utf8_literal" => {
                let t = self.e.layouts.str_borrow();
                let f = self.e.op("text");
                self.temp(format!("(call {f})"), t)
            }
            a::Expression::Name(n) => {
                if self.e.layouts.is_variant(n) || matches!(n.as_str(), "Ok" | "Err") || (self.e.layouts.has_record(n) && !self.e.signatures.contains_key(n.as_str())) { return self.construct(n, args, expected); }
                let key = self.resolve(n, module).ok_or_else(|| Out { reason: "callee without a signature", detail: n.clone() })?;
                self.invoke(&key, None, args, expected)
            }
            a::Expression::Field(receiver, method) => {
                if let a::Expression::Name(n) = &receiver.kind && self.lookup(n).is_none() {
                    // `Task.spawn(&allocator, bytes, work)` and `Task.spawn(&allocator, bytes, function,
                    // input)`: the allocator lent, and the work or the input, which holds no
                    // references, moved into the task or given back (calls.rs).
                    if n == "Task" && method == "spawn" && let [grant, bytes, .., work] = args && matches!(args.len(), 3 | 4) {
                        // The allocator's loan ends before the other arguments are read, as the
                        // checker ends it: the input may take the allocator itself.
                        let grant = self.expr(grant, None)?;
                        if let Val::Temp(l, _) = grant { let lent = self.lname(l); self.pending.push(format!("(end {lent})")); }
                        let bytes = self.expr(bytes, Some(Ty::U64))?;
                        let bytes = self.operand(bytes, Use::Pass)?;
                        let work = self.expr(work, None)?;
                        let given = self.val_ty(&work);
                        // The task, or the work back: the type the checker makes (calls.rs). It is
                        // not read from what the checker settled for the call, which also holds
                        // the type of the closure's own start, written at the same place.
                        let made = self.e.layouts.result([Ty::Host(crate::compiler::host::Host::Task), given]).map_err(|e| Out { reason: "type", detail: e.message.to_string() })?;
                        if self.e.slots(given)? != 0 || self.e.slots(made)? != 0 { return out("callee without a signature", "Task.spawn"); }
                        let work = self.operand(work, Use::Pass)?;
                        let (input, output) = (self.e.with_names(given, &[]), self.e.with_names(made, &[]));
                        let name = self.e.fresh_name("task-spawn");
                        self.e.externs.insert(name.clone(), (name.clone(), format!("(extern {name} (params (n int) (w {input})) (result {output}))")));
                        return self.temp(format!("(call {name} {bytes} {work})"), made);
                    }
                    // `memory.try_box(&allocator, value)`: the box, or the value back.
                    if n == "memory" && method == "try_box" && let [grant, value] = args {
                        let grant = self.expr(grant, None)?;
                        let grant = self.operand(grant, Use::Pass)?;
                        let known = expected.map(|made| self.layout_error(made)).transpose()?;
                        let value = self.expr(value, known)?;
                        let item = known.unwrap_or_else(|| self.val_ty(&value));
                        let made = match expected {
                            Some(t) => t,
                            None => self.e.layouts.box_result(item)
                                .map_err(|e| Out { reason: "type", detail: e.message.to_string() })?,
                        };
                        let Some([Ty::OwnedBox(id), failure]) = self.e.layouts.result_sum(made).map(|s| s.arms)
                            else { return out("compiler operation", "try_box result"); };
                        if self.e.layouts.element_layouts()[id as usize].element != item || failure != item {
                            return out("compiler operation", "try_box element");
                        }
                        if self.e.local_ty(self.val_ty(&value))? != self.e.local_ty(item)? { return out("argument coercion", self.e.show(item)); }
                        let value = self.operand(value, Use::Pass)?;
                        let names: Vec<String> = (0..self.e.slots(item)?).map(|i| format!("a{i}")).collect();
                        if self.e.slots(made)? != names.len() * 2 && !names.is_empty() { return out("compiler operation", format!("{n}.{method}")); }
                        let twice: Vec<String> = names.iter().chain(&names).cloned().collect();
                        let (input, output) = (self.e.with_names(item, &names), self.e.with_names(made, &twice));
                        let name = self.e.fresh_name("try-box");
                        let lts: String = names.iter().map(|l| format!(" {l}")).collect();
                        self.e.externs.insert(name.clone(), (name.clone(), format!("(extern {name} (lt s{lts}) (params (g (& s int)) (x {input})) (result {output}))")));
                        return self.temp(format!("(call {name} {grant} {value})"), made);
                    }
                    // `memory.unbox(owner)`: what the box holds, with the box's lifetimes.
                    if n == "memory" && method == "unbox" && let [owner] = args {
                        let owner = self.expr(owner, None)?;
                        let boxed = self.val_ty(&owner);
                        let Some(item) = self.e.stored(boxed) else { return out("compiler operation", format!("{n}.{method}")) };
                        let owner = self.operand(owner, Use::Pass)?;
                        let names: Vec<String> = (0..self.e.slots(item)?).map(|i| format!("a{i}")).collect();
                        let (input, output) = (self.e.with_names(boxed, &names), self.e.with_names(item, &names));
                        let name = self.e.fresh_name("unbox");
                        let lts = if names.is_empty() { String::new() } else { format!(" (lt {})", names.join(" ")) };
                        self.e.externs.insert(name.clone(), (name.clone(), format!("(extern {name}{lts} (params (b {input})) (result {output}))")));
                        return self.temp(format!("(call {name} {owner})"), item);
                    }
                    // `memory.first_word()`, `memory.in_task()`: a number about the task this runs in,
                    // read from nothing the program holds (calls/memory.rs).
                    if n == "memory" && matches!(method.as_str(), "first_word" | "in_task") && args.is_empty() {
                        let f = self.e.op("task-word");
                        return self.temp(format!("(call {f})"), if method == "in_task" { Ty::Bool } else { Ty::U64 });
                    }
                    // `memory.try_allocate(&allocator, count)` and `memory.empty_allocation()`: storage
                    // with no value in it yet, or the error. It keeps nothing of the allocator, and
                    // what its cells may come to hold is for the caller to say.
                    if n == "memory" && (method == "try_allocate" && args.len() == 2 || method == "empty_allocation" && args.is_empty()) && let Some(made) = expected {
                        let mut given = Vec::new();
                        if let [grant, count] = args {
                            let grant = self.expr(grant, None)?;
                            if !matches!(self.val_ty(&grant), Ty::Borrow { mutable: false, pointee: Pointee::Allocator }) { return out("compiler operation", format!("{n}.{method}")); }
                            given.push(self.operand(grant, Use::Pass)?);
                            let count = self.expr(count, Some(Ty::U64))?;
                            given.push(self.operand(count, Use::Pass)?);
                        }
                        let names: Vec<String> = (0..self.e.slots(made)?).map(|i| format!("r{i}")).collect();
                        let output = self.e.with_names(made, &names);
                        let name = self.e.fresh_name(if given.is_empty() { "empty-allocation" } else { "try-allocate" });
                        let lts: String = names.iter().map(|l| format!(" {l}")).collect();
                        let (lts, params) = if given.is_empty() { (if lts.is_empty() { String::new() } else { format!(" (lt{lts})") }, "(params)") } else { (format!(" (lt s{lts})"), "(params (g (& s int)) (n int))") };
                        self.e.externs.insert(name.clone(), (name.clone(), format!("(extern {name}{lts} {params} (result {output}))")));
                        return self.temp(format!("(call {name}{})", given.iter().map(|g| format!(" {g}")).collect::<String>()), made);
                    }
                    // `memory.release_allocation(owner, capacity)`: the storage, taken and given back
                    // to its allocator. Nothing comes out of it.
                    if n == "memory" && method == "release_allocation" && let [owner, capacity] = args {
                        let owner = self.expr(owner, None)?;
                        let held = self.val_ty(&owner);
                        if matches!(held, Ty::Borrow { .. }) || self.e.shape(held)? == Shape::Int { return out("compiler operation", format!("{n}.{method}")); }
                        let owner = self.operand(owner, Use::Pass)?;
                        let capacity = self.expr(capacity, Some(Ty::U64))?;
                        let capacity = self.operand(capacity, Use::Pass)?;
                        let (lts, input) = self.held_names(held)?;
                        let name = self.e.fresh_name("release-allocation");
                        self.e.externs.insert(name.clone(), (name.clone(), format!("(extern {name}{lts} (params (x {input}) (n int)) (result int))")));
                        return self.temp(format!("(call {name} {owner} {capacity})"), Ty::Unit);
                    }
                    // `memory.exchange(&mut a, &mut b)`: two places of one type that holds no
                    // reference, each lent `&mut` for the call (calls.rs). Nothing comes back.
                    if n == "memory" && method == "exchange" && let [left, right] = args {
                        // Of values that hold references: the call the checker makes of it.
                        if self.settled_arguments(crate::parser::EXCHANGED).is_some() { return self.invoke(crate::parser::EXCHANGED, None, args, expected); }
                        let mut given = Vec::new();
                        for (arg, name) in [(left, "a"), (right, "b")] {
                            let v = self.expr(arg, None)?;
                            let t = self.val_ty(&v);
                            if !matches!(t, Ty::Borrow { mutable: true, .. }) || self.e.slots(t)? != 1 { return out("compiler operation", format!("{n}.{method}")); }
                            given.push((self.operand(v, Use::Pass)?, self.e.with_names(t, &[name.to_string()])));
                        }
                        if given[0].1.replacen("&mut a", "&mut b", 1) != given[1].1 { return out("compiler operation", format!("{n}.{method}")); }
                        let name = self.e.fresh_name("exchange");
                        self.e.externs.insert(name.clone(), (name.clone(), format!("(extern {name} (lt a b) (params (p {}) (q {})) (result int))", given[0].1, given[1].1)));
                        return self.temp(format!("(call {name} {} {})", given[0].0, given[1].0), Ty::Unit);
                    }
                    if matches!(n.as_str(), "memory" | "provider") { return out("compiler operation", format!("{n}.{method}")); }
                    let key = format!("{n}.{method}");
                    if self.resolve(&key, module).is_none() && self.e.layouts.unsigned(n).is_some() || matches!(n.as_str(), "I64" | "F64") && self.resolve(&key, module).is_none() {
                        return self.number_op(method, None, args);
                    }
                    let key = self.resolve(&key, module).ok_or_else(|| Out { reason: "callee without a signature", detail: key.clone() })?;
                    return self.invoke(&key, None, args, expected);
                }
                if matches!(method.as_str(), "slice" | "slice_mut" | "len") && args.is_empty() && let Some(made) = self.array_method(receiver, method)? { return Ok(made); }
                let began = self.pending.len();
                let rv = self.expr(receiver, None)?;
                let rt = self.val_ty(&rv);
                // `console.print_int(n)`: the console lent for the call (calls.rs).
                if matches!(method.as_str(), "print_int" | "print_byte" | "print_word" | "print_bytes") && let [arg] = args {
                    let lent = match (&rv, rt) {
                        (Val::Place(p, _), Ty::Console | Ty::Host(_)) => { let ty = self.borrow_ty(false, rt)?; let s = format!("(& {})", self.place_text(p)); self.temp(s, ty)? }
                        (Val::Place(..), Ty::Borrow { mutable: false, .. }) => rv,
                        _ => return out("receiver", format!("{method} on {}", self.e.show(rt))),
                    };
                    let c = self.operand(lent, Use::Pass)?;
                    let bulk = method == "print_bytes";
                    let v = self.expr(arg, if bulk { None } else { Some(Ty::U64) })?;
                    let o = self.operand(v, Use::Pass)?;
                    let f = self.e.op(if bulk { "print-bytes" } else { "print" });
                    return self.temp(format!("(call {f} {c} {o})"), Ty::Unit);
                }
                if let Ty::Borrow { mutable, pointee: Pointee::Slice(id) } = rt { return self.slice_method(rv, mutable, id, method, args); }
                let owner_ty = match rt { Ty::Borrow { pointee, .. } => pointee.ty(), t => t };
                // `clock.now_ms()`, `random.next_u64()`, `input.next_byte()`, `input.next_run()`: a
                // number read from a handle, which is lent for the call and not kept (calls.rs).
                if args.is_empty() && matches!((method.as_str(), owner_ty), ("now_ms", Ty::Host(crate::compiler::host::Host::Clock)) | ("next_u64", Ty::Host(crate::compiler::host::Host::Rand)) | ("next_byte" | "next_run", Ty::Input)) {
                    let lent = match (&rv, rt) {
                        (Val::Place(p, _), Ty::Host(_) | Ty::Input) => { let ty = self.borrow_ty(false, rt)?; let s = format!("(& {})", self.place_text(p)); self.temp(s, ty)? }
                        (Val::Place(..), Ty::Borrow { mutable: false, .. }) => rv,
                        _ => return out("receiver", format!("{method} on {}", self.e.show(rt))),
                    };
                    let handle = self.operand(lent, Use::Pass)?;
                    let f = self.e.op("host-read");
                    return self.temp(format!("(call {f} {handle})"), Ty::U64);
                }
                // A value of this function's own type parameter has the methods of the traits the
                // parameter is bound by (methods.rs): the trait's own method, with no body, when
                // one bound alone has it.
                if let Ty::Param { owner: declared, index } = owner_ty && declared == self.owner
                    && !matches!(method.as_str(), "call" | "call_once")
                    && let Some(bounds) = self.e.signatures.values().find(|sig| sig.definition == declared).and_then(|sig| sig.bounds.get(index as usize)) {
                    let mut found = bounds.iter().map(|bound| crate::compiler::methods::name(crate::compiler::methods::bound_name(bound), method)).filter(|f| self.e.signatures.contains_key(f));
                    if let (Some(key), None) = (found.next(), found.next()) {
                        // Lending a value of the parameter's type would be a reference to what the
                        // core already sees as one.
                        if !matches!(rt, Ty::Borrow { .. }) && matches!(self.e.signatures.get(&key).and_then(|sig| sig.params.first()), Some(Ty::Borrow { .. })) {
                            return out("method", format!("{method} lends a value of a type parameter"));
                        }
                        self.receiver = Some(((**receiver).clone(), began));
                        return self.invoke(&key, Some(rv), args, expected);
                    }
                }
                let Some(owner) = self.e.layouts.impl_owner(owner_ty).map(|c| c.into_owned()) else { return out("method", format!("on {}", self.e.show(rt))) };
                let key = format!("{owner}.{method}");
                if matches!(rt, Ty::Unsigned(_) | Ty::I64 | Ty::F64 | Ty::Bool) && self.resolve(&key, module).is_none() { return self.number_op(method, Some(rv), args); }
                // One numbered implementation for this receiver does not
                // settle a source call. Blanket impls also take part. Replay
                // the call the checker chose, with the original receiver.
                let key = if let Some(direct) = self.resolve(&key, module) { direct } else {
                    let mut choices = crate::compiler::methods::implementations(&self.e.signatures, &owner, method);
                    let Some((first, _)) = choices.next() else { return out("callee without a signature", key) };
                    let selected = self.calls.last().and_then(|at| self.e.settled.calls.get(&(*at, false)))
                        .and_then(|e| e.as_ref()).and_then(|e| match &e.kind {
                            a::Expression::Call(callee, _) if let a::Expression::Name(name) = &callee.kind => Some(name),
                            _ => None,
                        });
                    if let Some(name) = selected {
                        if first != name && !choices.any(|(k, _)| k == name) { return out("method", format!("no resolved callee for {key}")); }
                        name.clone()
                    } else if owner.starts_with("Closure#") && choices.next().is_none()
                        && self.e.functions.get(first.as_str()).is_some_and(|f| matches!(f.made, Some(a::Made::Call))) {
                        // The parser supplies the closure's one call operation.
                        // Its generated name cannot be mentioned by a user.
                        // It is needed even after a refused write, when the
                        // later use keeps the captured reference live.
                        first.clone()
                    } else { return out("method", format!("no resolved callee for {key}")); }
                };
                self.receiver = Some(((**receiver).clone(), began));
                self.invoke(&key, Some(rv), args, expected)
            }
            _ => out("call of a function value", "callee expression"),
        }
    }

    /// A slice's or `str`'s own method (calls.rs): `len`, `s[i]`, `cell`, `part`, `as_bytes`, over
    /// elements the core sees as numbers.
    fn slice_method(&mut self, rv: Val, mutable: bool, id: u32, method: &str, args: &[a::Expr]) -> R<Val> {
        let element = self.e.layouts.slice_element(id);
        let utf8 = self.e.layouts.is_str(id);
        let suffix = if mutable { "-mut" } else { "" };
        let (which, numbers, ty) = match (method, args.len()) {
            ("len", 0) => ("slice-len", 0, Ty::U64),
            ("index" | crate::compiler::iteration::COUNTED, 1) if !utf8 && self.e.layouts.properties(element).copy => ("slice-read", 1, element),
            ("cell" | crate::compiler::iteration::WALK | crate::compiler::iteration::WALK_MUT, 1) if !utf8 => {
                let pointee = Pointee::from_ty(element).ok_or_else(|| Out { reason: "slice method", detail: method.to_string() })?;
                ("slice-lend", 1, Ty::Borrow { mutable, pointee })
            }
            ("part" | "part_proved", 2) => ("slice-part", 2, self.val_ty(&rv)),
            ("as_bytes", 0) if utf8 && !mutable => {
                let Ty::Slice(bytes) = self.e.layouts.slice_of(Ty::Unsigned(Scalar::U8)).map_err(|e| Out { reason: "type", detail: e.message.to_string() })? else { return out("slice method", method.to_string()) };
                ("slice-bytes", 0, Ty::Borrow { mutable: false, pointee: Pointee::Slice(bytes) })
            }
            _ => return out("slice method", method.to_string()),
        };
        // `s.len()` and `s[i]` of a `&mut [T]` only read it: it is lent shared, and is there after.
        let (rv, suffix) = match rv {
            Val::Place(p, Ty::Borrow { mutable: true, pointee }) if matches!(which, "slice-len" | "slice-read") && !p.deref => {
                let read = self.temp(format!("(& {})", self.place_text(&CPlace { deref: true, ..p })), Ty::Borrow { mutable: false, pointee })?;
                (read, "")
            }
            rv => (rv, suffix),
        };
        let given = self.val_ty(&rv);
        let which = if which == "slice-bytes" { which.to_string() } else { format!("{which}{suffix}") };
        let s = self.operand(rv, Use::Pass)?;
        let mut ops = vec![s];
        for arg in &args[..numbers] { let v = self.expr(arg, Some(Ty::U64))?; ops.push(self.operand(v, Use::Pass)?); }
        let f = if self.e.shape(element)? == Shape::Int { self.e.op(&which) } else {
            // The same operation, over elements that hold references: what is lent or copied out
            // holds what the slice's elements do.
            let Ty::Borrow { .. } = given else { return out("slice method", method.to_string()) };
            let inner: Vec<String> = (0..self.e.slots(element)?).map(|i| format!("p{i}")).collect();
            let lent: Vec<String> = std::iter::once("a".to_string()).chain(inner.iter().cloned()).collect();
            let result = match ty { Ty::Unsigned(_) => "int".to_string(), t if t == element => self.e.with_names(t, &inner), t => self.e.with_names(t, &lent) };
            let params = format!("(s {}){}", self.e.with_names(given, &lent), (0..numbers).map(|i| format!(" (i{i} int)")).collect::<String>());
            let name = self.e.fresh_name(&format!("element-{which}"));
            let outlives = if inner.is_empty() { String::new() } else { format!(" (outlives {})", inner.iter().map(|l| format!("({l} a)")).collect::<Vec<_>>().join(" ")) };
            self.e.externs.insert(name.clone(), (name.clone(), format!("(extern {name} (lt {}){outlives} (params {params}) (result {result}))", lent.join(" "))));
            name
        };
        self.temp(format!("(call {f} {})", ops.join(" ")), ty)
    }

    /// A conversion or arithmetic on numbers the compiler knows itself (`x.to_u64()`,
    /// `U8.truncate(n)`, `a.wrapping_add(b)`): numbers in, a number out.
    fn number_op(&mut self, method: &str, receiver: Option<Val>, args: &[a::Expr]) -> R<Val> {
        let result = match method {
            "to_u64" | "truncate" | "wrapping_add" | "wrapping_sub" | "wrapping_mul" | "bits" | "rotate_left" | "rotate_right" | "leading_zeros" | "trailing_zeros" | "count_ones" => Ty::U64,
            _ => return out("operation on numbers", method.to_string()),
        };
        let mut ops = Vec::new();
        let mut vals: Vec<Val> = receiver.into_iter().collect();
        for a in args { let v = self.expr(a, None)?; vals.push(v); }
        for v in vals {
            let t = self.val_ty(&v);
            if !matches!(t, Ty::Unsigned(_) | Ty::I64 | Ty::F64 | Ty::Bool) { return out("operation on numbers", method.to_string()); }
            ops.push(self.operand(v, Use::Pass)?);
        }
        let f = self.e.op(if ops.len() == 1 { "neg" } else { "binary" });
        if ops.len() > 2 || ops.is_empty() { return out("operation on numbers", method.to_string()); }
        self.temp(format!("(call {f} {})", ops.join(" ")), result)
    }

    fn resolve(&self, name: &str, module: u32) -> Option<String> {
        if self.e.signatures.contains_key(name) { return Some(name.to_string()); }
        let local = format!("{name}@{module}");
        self.e.signatures.contains_key(&local).then_some(local)
    }

    /// A call of `key`, with a receiver already evaluated for a method.
    fn invoke(&mut self, key: &str, receiver: Option<Val>, args: &[a::Expr], expected: Option<Ty>) -> R<Val> {
        let sig = self.e.signatures.get(key).cloned().ok_or_else(|| Out { reason: "callee without a signature", detail: key.to_string() })?;
        if !sig.view.is_empty() { return out("view receiver", key.to_string()); }
        if !sig.keeps.is_empty() { return out("keeps clause", key.to_string()); }
        // A loop's `next` is written where its sequence is: a place past its own parameters is one
        // of the call that gave the sequence.
        let mut grown = self.calls.last().and_then(|at| self.e.grown.get(at)).cloned().unwrap_or_default();
        grown.retain(|place| *place < sig.params.len());
        let given = args.len() + receiver.is_some() as usize;
        if given != sig.params.len() { return out("call arguments", format!("{key}: {given} of {}", sig.params.len())); }
        let owner = sig.definition;
        let mut targs: Vec<Option<Ty>> = match self.settled_arguments(key) {
            Some(given) if given.len() == sig.generics.len() => given.into_iter().map(Some).collect(),
            _ if self.calls.last().is_some_and(|at| self.e.settled.direct.contains_key(&(self.owner, *at))) =>
                return out("generic callee", format!("{key}: type arguments not settled")),
            _ => vec![None; sig.generics.len()],
        };
        let mut ops = Vec::new();
        let mut vals: Vec<(Val, Ty)> = Vec::new();
        // Each argument's core statements, and whether it is a reference to a place that is there
        // whatever the other arguments do (`still`, calls/named.rs): the compiler checks those
        // after the others when every reference argument is one (`items.push_mut(allocator,
        // items.len())`, wasm-borrow-order.md), and so they are written after them below.
        let mut base = self.pending.len();
        let mut receiver = receiver;
        // A part a `&mut self` method changes is lent `&mut`, once the other arguments are read.
        if let Some((written, began)) = self.receiver.take() && began < base && let Some(Val::Place(_, rt)) = &receiver
            && matches!(sig.params[0], Ty::Borrow { mutable: true, .. }) && !matches!(rt, Ty::Borrow { .. }) {
            self.pending.truncate(began);
            base = began;
            let Some((p, t)) = self.lent_place(&written, true)? else { return out("receiver", key.to_string()) };
            receiver = Some(Val::Place(p, t));
        }
        let mut segments: Vec<(Vec<String>, bool)> = Vec::new();
        if let Some(rv) = receiver {
            let start = base;
            let still = matches!(rv, Val::Place(..));
            let rt = self.val_ty(&rv);
            let pt = sig.params[0];
            // The receiver as the method takes it: as it is, borrowed, or read through.
            let adjusted = match (pt, rt) {
                (Ty::Borrow { mutable: pm, .. }, Ty::Borrow { mutable: rm, pointee }) if pm == rm || !pm => {
                    if pm == rm { (rv, rt) } else {
                        let Val::Place(p, _) = rv else { return out("receiver", key.to_string()) };
                        if p.deref { return out("place too deep", "receiver"); }
                        let inner = CPlace { root: p.root, pf: p.pf, deref: true, qf: None };
                        let ty = Ty::Borrow { mutable: false, pointee };
                        let v = self.temp(format!("(& {})", self.place_text(&inner)), ty)?;
                        (v, ty)
                    }
                }
                (Ty::Borrow { mutable, .. }, t) if !matches!(t, Ty::Borrow { .. }) => {
                    let ty = self.borrow_ty(mutable, t)?;
                    match rv {
                        Val::Place(p, _) => { let kw = if mutable { "&mut" } else { "&" }; let v = self.temp(format!("({kw} {})", self.place_text(&p)), ty)?; (v, ty) }
                        other => {
                            let o = self.operand(other, Use::Pass)?;
                            self.unnamed(t)?;
                            let stored = self.new_local("s", t)?;
                            self.pending.push(format!("(let {} {o})", self.lname(stored)));
                            self.stored.push(stored);
                            let v = self.temp(format!("({} {})", if mutable { "&mut" } else { "&" }, self.lname(stored)), ty)?;
                            (v, ty)
                        }
                    }
                }
                (p, Ty::Borrow { pointee, .. }) if !matches!(p, Ty::Borrow { .. }) => {
                    let inner_t = pointee.ty();
                    if !self.e.layouts.properties(inner_t).copy { return out("receiver", format!("{key} takes its receiver by value through a reference")); }
                    let Val::Place(pl, _) = rv else { return out("receiver", key.to_string()) };
                    if pl.deref { return out("place too deep", "receiver"); }
                    (Val::Place(CPlace { deref: true, ..pl }, inner_t), inner_t)
                }
                _ => (rv, rt),
            };
            if !sig.generics.is_empty() { self.e.layouts.unify(pt, adjusted.1, owner, &mut targs).map_err(|e| Out { reason: "generic callee", detail: e.message.to_string() })?; }
            vals.push(adjusted);
            segments.push((self.pending[start..].to_vec(), still));
        }
        let skip = vals.len();
        for (i, arg) in args.iter().enumerate() {
            let start = self.pending.len();
            fn place(e: &a::Expr) -> bool {
                match &e.kind {
                    a::Expression::Name(_) => true,
                    a::Expression::Unary("*", v) => matches!(&v.kind, a::Expression::Name(_)),
                    a::Expression::Field(v, _) => place(v),
                    a::Expression::Index(v, at) => place(v) && matches!(&at.kind, a::Expression::Name(_) | a::Expression::Integer(_)),
                    _ => false,
                }
            }
            let still = match &arg.kind {
                a::Expression::Name(n) => self.lookup(n).is_some(),
                a::Expression::Unary("&" | "&mut", target) => place(target) && !matches!(&target.kind, a::Expression::Name(n) if self.lookup(n).is_none()),
                _ => false,
            };
            let pt = sig.params[skip + i];
            let want = if sig.generics.is_empty() { Some(pt) } else if targs.iter().all(Option::is_some) {
                let full: Vec<Ty> = targs.iter().map(|t| t.unwrap()).collect();
                self.e.layouts.substitute(pt, owner, &full).ok()
            } else if self.e.layouts.concrete(pt) { Some(pt) } else { None };
            let v = self.expr(arg, want)?;
            let t = self.val_ty(&v);
            // A `Text` or `&Text` given where a `&str` is taken is its `as_str()` (`text_as_str`).
            let text = |e: &Emitter, t: Ty| e.layouts.nominal(t) == Some("Text");
            let (v, t) = if want == Some(self.e.layouts.str_borrow()) && (text(self.e, t) || matches!(t, Ty::Borrow { pointee, .. } if text(self.e, pointee.ty())))
                && let Some(as_str) = self.resolve("Text.as_str", self.f.module) {
                self.receiver = Some((arg.clone(), start));
                let v = self.invoke(&as_str, Some(v), &[], want)?;
                let t = self.val_ty(&v);
                (v, t)
            } else { (v, t) };
            // A place read for its value (`s.r`, `*r`, `p.a`) is read where it is written, before
            // the arguments after it lend what it is read from (`f(s.r, &mut s)`).
            let v = match v {
                Val::Place(p, t) if !still && self.e.layouts.properties(t).copy && !matches!(t, Ty::Borrow { mutable: true, .. }) => {
                    let s = format!("(copy {})", self.place_text(&p));
                    self.temp(s, t)?
                }
                v => v,
            };
            if !sig.generics.is_empty() { self.e.layouts.unify(pt, t, owner, &mut targs).map_err(|e| Out { reason: "generic callee", detail: e.message.to_string() })?; }
            vals.push((v, t));
            segments.push((self.pending[start..].to_vec(), still));
        }
        if !sig.generics.is_empty() && let Some(x) = expected && targs.iter().any(Option::is_none) {
            let _ = self.e.layouts.unify(sig.result, x, owner, &mut targs);
        }
        if targs.iter().any(Option::is_none) { return out("generic callee", format!("{key}: type arguments not settled")); }
        let targs: Vec<Ty> = targs.into_iter().map(Option::unwrap).collect();
        let sub = |e: &mut Emitter, t: Ty| -> R<Ty> { if targs.is_empty() { Ok(t) } else { e.layouts.substitute(t, owner, &targs).map_err(|x| Out { reason: "generic callee", detail: x.message.to_string() }) } };
        // The compiler's order (calls/named.rs, `reordered`): not in a function proved by a memory
        // or record model, and only when every argument is such a reference or holds none.
        let contracted = !self.f.requires.is_empty() || !self.f.ensures.is_empty();
        let mut reordered = !contracted;
        for (i, (_, still)) in segments.iter().enumerate() {
            let pt = sub(self.e, sig.params[i])?;
            let late = *still && matches!(pt, Ty::Borrow { .. });
            if !late && (matches!(pt, Ty::Borrow { .. }) || self.e.layouts.lends(pt)) { reordered = false; }
        }
        if reordered && segments.iter().map(|(lines, _)| lines.len()).sum::<usize>() == self.pending.len() - base {
            let pt_late = |e: &mut Emitter, i: usize, still: bool| -> R<bool> { Ok(still && matches!(sub(e, sig.params[i])?, Ty::Borrow { .. })) };
            let mut early = Vec::new();
            let mut late = Vec::new();
            for (i, (lines, still)) in segments.into_iter().enumerate() {
                if pt_late(self.e, i, still)? { late.extend(lines); } else { early.extend(lines); }
            }
            self.pending.truncate(base);
            self.pending.extend(early);
            self.pending.extend(late);
        }
        let given_types: Vec<Ty> = vals.iter().map(|(_, t)| *t).collect();
        for (i, (v, t)) in vals.into_iter().enumerate() {
            let pt = sub(self.e, sig.params[i])?;
            let v = if pt != t && !matches!(v, Val::Const(..)) {
                // `&mut` given where `&` is taken: read through it.
                match (pt, t, &v) {
                    (Ty::Borrow { mutable: false, pointee: pp }, Ty::Borrow { mutable: true, pointee: tp }, Val::Place(p, _)) if pp == tp && !p.deref => {
                        let inner = CPlace { root: p.root, pf: p.pf.clone(), deref: true, qf: None };
                        self.temp(format!("(& {})", self.place_text(&inner)), pt)?
                    }
                    (Ty::Borrow { mutable: false, pointee: pp }, Ty::Borrow { mutable: true, pointee: tp }, Val::Temp(l, _)) if pp == tp => {
                        let s = format!("(& (* {}))", self.lname(*l));
                        self.temp(s, pt)?
                    }
                    // An array lent as a slice of its elements.
                    (Ty::Borrow { mutable, pointee: Pointee::Slice(slice) }, Ty::Borrow { mutable: unique, pointee: tp }, _) if mutable == unique
                        && self.e.layouts.get(tp.ty()).is_some_and(|a| matches!(a.kind, super::super::semantic_types::Kind::Array(held, _) if held == self.e.layouts.slice_element(slice))) => {
                        let name = self.lent_step("array-slice", t, pt, 0, false)?;
                        let arg = self.operand(v, Use::Pass)?;
                        self.temp(format!("(call {name} {arg})"), pt)?
                    }
                    // A directory or file with both rights given where one right is taken (`&Dir` for
                    // `&Dir<Write>`): a right is no part of the core's type, so it is the same value.
                    (Ty::Borrow { mutable: false, pointee: pp }, Ty::Borrow { mutable: false, pointee: tp }, _)
                        if { use crate::compiler::host::Host; matches!((pp.ty(), tp.ty()), (Ty::Host(Host::Dir(_)), Ty::Host(Host::Dir(_))) | (Ty::Host(Host::File(_)), Ty::Host(Host::File(_)))) }
                        && self.e.local_ty(pt)? == self.e.local_ty(t)? => v,
                    // One number given where another kind is taken: a number either way, with no
                    // loan to carry.
                    (Ty::Unsigned(_) | Ty::I64 | Ty::F64, Ty::Unsigned(_) | Ty::I64 | Ty::F64, _) => v,
                    _ => return out("argument coercion", format!("{key}: {} for {}", self.e.show(t), self.e.show(pt))),
                }
            } else { v };
            ops.push(self.operand(v, Use::Pass)?);
        }
        let result = sub(self.e, sig.result)?;
        // A value of this function's own type parameter borrows what its caller knows: the checker
        // has no loan to write into the place, and the model has `T`'s lifetime.
        let mut grown = grown;
        if given_types.iter().any(|t| matches!(t, Ty::Param { .. }) || !self.e.layouts.concrete(*t)) {
            for (i, p) in sig.params.iter().enumerate() { if matches!(p, Ty::Borrow { mutable: true, .. }) { grown.insert(i); } }
        }
        if !grown.is_empty() { let to = self.e.asked(key, &targs)?; self.grow(&to, &grown, base, &ops)?; }
        // A `&mut` within a value given by value (`set(Some(&mut w), &u)`): the callee may write
        // loans into what it points at, and the step that says so needs the local's own name.
        for place in &grown {
            let t = sub(self.e, sig.params[*place])?;
            let mut others = false;
            for (i, t) in given_types.iter().enumerate() { others |= i != *place && self.e.slots(*t)? > 0; }
            // The same where the place holds a `&mut` to what itself holds references
            // (`&mut Vec<&mut W<'a>>`): both the container's loans and those of what it points
            // at grow, and only the first is a local this call names.
            if others && let Ty::Borrow { mutable: true, pointee } = t && self.e.layouts.lends_unique(pointee.ty()) && !self.e.layouts.holds_one_layer(pointee.ty()) {
                return out("place behind a held reference", key.to_string());
            }
            if others && !matches!(t, Ty::Borrow { .. }) { return out("place inside a value given", key.to_string()); }
        }
        let name = self.e.callee(key, &targs)?;
        self.temp(format!("(call {name} {})", ops.join(" ")), result)
    }

    /// `put(&mut s, &x)` with `put<'a>(s: &mut Slot<'a>, x: &'a U64)`: the compiler, as Rust, lets
    /// `s` hold a lifetime short enough for `x` too, from the call on. The model keeps the set of a
    /// place lent `&mut` as it was, and has no such step of its own; but a value's lifetime grows
    /// shorter where it is handed through a function, so the step is written as one: `s = grow(s,
    /// &x)` with an identity `grow` (`Emitter::grower`), just before `&mut s` is taken. The program
    /// does what it did before: taking a local's address has no effect and gives one address
    /// wherever it is taken, so it is taken after the other arguments.
    fn grow(&mut self, to: &Asked, grown: &BTreeSet<usize>, base: usize, ops: &[String]) -> R<()> {
        // The arguments that are `&mut` of a whole local, written in this call: the temporary the
        // reference is in, and the local.
        let mut whole: BTreeMap<usize, (String, String)> = BTreeMap::new();
        let (mut to, mut again) = (to.clone(), BTreeMap::new());
        let mut through: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        for (i, op) in ops.iter().enumerate() {
            let Some(temp) = op.strip_prefix("(move ").and_then(|t| t.strip_suffix(')')) else { continue };
            let made = self.pending[base..].iter().find_map(|line| line.strip_prefix(&format!("(let {temp} (&mut ")).and_then(|t| t.strip_suffix("))")));
            let Some(made) = made else {
                // `put(b.slice_mut(), &x)`: the reference is what a call makes of `&mut b` alone.
                // `b` is widened before that call, whose one argument and result have a lifetime each.
                let Some((call, given, local)) = self.pending[base..].iter().find_map(|line| {
                    let call = line.strip_prefix(&format!("(let {temp} "))?.strip_suffix(')')?;
                    let given = call.strip_prefix("(call ")?.strip_suffix("))")?.split_once(" (move ")?.1;
                    let local = self.pending[base..].iter().find_map(|line| line.strip_prefix(&format!("(let {given} (&mut "))?.strip_suffix("))"))?;
                    (!local.contains(['(', ' '])).then(|| (call.to_string(), given.to_string(), local.to_string()))
                }).filter(|_| grown.contains(&i)) else { continue };
                let type_of = |name: &str| self.locals.iter().find(|(n, ..)| n == name).map(|(_, text, _)| text.clone()).unwrap_or_default();
                let held = type_of(&local);
                let one = |text: &str| text.strip_prefix('(').and_then(|t| t.strip_suffix(')')).and_then(|t| t.split_once(' ')).filter(|(_, l)| !l.contains(' ')).map(|(name, _)| name.to_string());
                let Some((outer, seen)) = to.params[i].strip_prefix("(&mut ").and_then(|t| t.strip_suffix(')')).and_then(|t| t.split_once(' ')) else { continue };
                let (Some(from), Some(into)) = (one(&held), one(seen)) else { continue };
                to.params[i] = format!("(&mut {outer} {})", seen.replacen(&into, &from, 1));
                to.id = format!("{} from {from}", to.id);
                whole.insert(i, (given, local));
                again.insert(i, format!("(let {temp} {call})"));
                continue
            };
            if !made.contains(['(', ' ']) { whole.insert(i, (temp.to_string(), made.to_string())); continue; }
            // Through a reference to the local (`let m = &mut w`, `put(m, &y)`): `m` is ended, `w`
            // widened, and `m` taken again, which is the same address.
            let Some(m) = made.strip_prefix("(* ").and_then(|t| t.strip_suffix(')')).and_then(|m| self.locals.iter().position(|l| l.0 == m)).filter(|_| grown.contains(&i)) else { continue };
            match self.chain(m) {
                Some((local, refs)) => { self.widened.extend(refs.iter().copied()); whole.insert(i, (temp.to_string(), self.lname(local).to_string())); through.insert(i, refs); }
                None if self.parted.contains(&m) && !self.given(m) => return out("value written through a reference in use beside another", to.name.clone()),
                // `none(&mut w)` gave it back: which local grows is in the call's signature, and the
                // step would have to come before that call.
                None if self.returned.contains(&m) => return out("value written through what a call gave back", to.name.clone()),
                None => {}
            }
        }
        let mut steps = Vec::new();
        // A `&mut` the callee may store there is made before the step, which is given it.
        let mut stored = BTreeSet::new();
        for place in grown.iter().filter(|place| whole.contains_key(place)) {
            for i in (0..ops.len()).filter(|i| i != place) { if self.e.packer(&to, *place, i)?.is_some() { stored.insert(i); } }
        }
        whole.retain(|i, _| !stored.contains(i));
        for place in grown {
            let Some((_, local)) = whole.get(place).cloned() else { continue };
            for (i, op) in ops.iter().enumerate() {
                let Some(value) = op.strip_prefix("(move ").and_then(|t| t.strip_suffix(')')).filter(|_| i != *place && !whole.contains_key(&i)) else { continue };
                let Some((name, record, lts, take)) = self.e.packer(&to, *place, i)? else { continue };
                let (both, kept) = (self.unique("both"), self.unique("k"));
                let held = self.locals.iter().find(|(n, ..)| *n == local).map(|(_, text, _)| text.clone()).unwrap_or_default();
                self.locals.push((both.clone(), format!("({record} {})", (0..lts.len()).map(|k| format!("l{k}")).collect::<Vec<_>>().join(" ")), Ty::Unit));
                self.locals.push((kept.clone(), format!("(& static {held})"), Ty::Unit));
                steps.push(format!("(let {both} (call {name} (move {local}) (move {value})))"));
                let given = self.unique("y");
                let text = self.locals.iter().find(|(n, ..)| n == value).map(|(_, text, _)| text.clone()).unwrap_or_default();
                self.locals.push((given.clone(), text, Ty::Unit));
                steps.push(format!("(match {both} (Both ({kept} {given}) (let {local} (call {take} (move {kept}))) (let {value} (move {given}))))"));
            }
            let Some((name, taken)) = self.e.grower(&to, *place)? else { continue };
            let mut given = vec![format!("(move {local})")];
            for i in taken {
                let value = ops[i].strip_prefix("(move ").or_else(|| ops[i].strip_prefix("(copy ")).and_then(|t| t.strip_suffix(')')).unwrap_or(&ops[i]).to_string();
                let Some(t) = to.params.get(i).cloned() else { continue };
                if t.starts_with("(& ") { given.push(format!("(copy {value})")); continue; }
                let target = match whole.get(&i) { Some((_, other)) => other.clone(), None if t.starts_with("(&mut ") => format!("(* {value})"), None => value };
                let temp = self.unique("w");
                let inner = if t.starts_with("(&mut ") { t[6..t.len() - 1].split_once(' ').map(|p| p.1.to_string()).unwrap_or_default() } else { t };
                // `(Name a b)` as a local's type: a lifetime of its own at each position.
                let inner = match inner.strip_prefix('(').and_then(|t| t.strip_suffix(')')) {
                    Some(adt) => format!("({})", adt.split(' ').enumerate().map(|(k, word)| if k == 0 { word.to_string() } else { format!("l{k}") }).collect::<Vec<_>>().join(" ")),
                    None => inner,
                };
                self.locals.push((temp.clone(), format!("(& l0 {inner})"), Ty::Unit));
                steps.push(format!("(let {temp} (& {target}))"));
                given.push(format!("(move {temp})"));
            }
            steps.push(format!("(let {local} (call {name} {}))", given.join(" ")));
        }
        if steps.is_empty() { return Ok(()); }
        let (mut taken, mut ended) = (Vec::new(), Vec::new());
        for (i, (temp, local)) in &whole {
            let mut from = local.clone();
            for m in through.get(i).into_iter().flatten().rev() {
                let name = self.lname(*m).to_string();
                ended.insert(0, format!("(end {name})"));
                taken.push(format!("(let {name} (&mut {from}))"));
                from = format!("(* {name})");
            }
            taken.push(format!("(let {temp} (&mut {from}))"));
            taken.extend(again.get(i).cloned());
        }
        let early: Vec<String> = self.pending.split_off(base).into_iter().filter(|line| !taken.contains(line)).collect();
        self.pending.extend(early);
        self.pending.extend(ended);
        self.pending.extend(steps);
        self.pending.extend(taken);
        Ok(())
    }

    fn assign(&mut self, target: &a::Expr, operation: &str, value: &a::Expr) -> R<()> {
        self.with_indices(target, Access::Write, |this| this.assign_at(target, operation, value))
    }

    fn assign_at(&mut self, target: &a::Expr, operation: &str, value: &a::Expr) -> R<()> {
        // The checker records the conversion on the complete arithmetic
        // expression. Keep its old-value read and its checked constructor.
        if matches!(operation, "+=" | "-=" | "*=") && !self.e.settled.conversions.is_empty() {
            let combined = super::statements::combined_value(target, operation, value);
            if self.conversion(&combined).is_some() {
                return self.assign_at(target, "=", &combined);
            }
        }
        // Through a `&mut` in a slot: the value first, then the reborrow the write is made through.
        if let a::Expression::Unary("*", inner) = &target.kind && matches!(inner.kind, a::Expression::Unary("*", _) | a::Expression::Index(..)) {
            let whole = a::Expr { kind: a::Expression::Binary(match operation { "+=" => "+", "-=" => "-", _ => "*" }, Box::new(target.clone()), Box::new(value.clone())), span: target.span.clone() };
            let v = self.expr(if operation == "=" { value } else { &whole }, None)?;
            let t = self.val_ty(&v);
            let v = self.operand(v, Use::Pass)?;
            let v = self.temp(v, t)?;
            self.writes = true;
            let place = self.try_place(target);
            self.writes = false;
            let Some((p, _)) = place? else { return out("assignment target", "") };
            let v = self.operand(v, Use::Pass)?;
            self.pending.push(format!("(<- {} {v})", self.place_text(&p)));
            return Ok(());
        }
        // A whole new value for a field: the value is stored in it, and joins what the record holds.
        let (began, made) = (self.pending.len(), self.locals.len());
        (self.writes, self.whole_field) = (true, operation == "=");
        let place = match self.try_place(target) { Ok(None) => self.element_place(target, true), place => place };
        (self.writes, self.whole_field) = (false, false);
        let Some((p, t)) = place? else { return out("assignment target", "") };
        let through = self.pending.len() > began;
        if through || self.e.held(t)? && (p.pf.is_some() || p.qf.is_some()) {
            // Reached through a loan made here: the value comes first, as the compiler orders them.
            self.pending.truncate(began);
            self.locals.truncate(made);
            let sum = a::Expr { kind: a::Expression::Binary(match operation { "+=" => "+", "-=" => "-", _ => "*" }, Box::new(target.clone()), Box::new(value.clone())), span: target.span.clone() };
            let v = self.expr(if operation == "=" { value } else { &sum }, Some(t))?;
            let vt = self.val_ty(&v);
            let field = !through && self.e.held(t)?;
            let v = if field { self.store(v, t)? } else { let o = self.operand(v, Use::Pass)?; let v = self.temp(o, vt)?; self.operand(v, Use::Pass)? };
            (self.writes, self.whole_field) = (true, operation == "=");
            let place = match self.try_place(target) { Ok(None) => self.element_place(target, true), place => place };
            (self.writes, self.whole_field) = (false, false);
            let Some((p, _)) = place? else { return out("assignment target", "") };
            // Through a loan, to a field that holds a record: the field is what is written.
            let v = if through && self.e.held(t)? && (p.pf.is_some() || p.qf.is_some()) { return out("place too deep", "a record written through two loans"); } else { v };
            self.pending.push(format!("(<- {} {v})", self.place_text(&p)));
            return Ok(());
        }
        let whole = !self.slots.contains(&p.root) && p.pf.is_none() && !p.deref && p.qf.is_none();
        let rhs = if operation == "=" {
            // `n = *r`: the value is read, and then `n` is written. The model reads an operand of
            // an assignment as in use while the place is written, so the read is a step of its own.
            if self.e.shape(t)? == Shape::Int && self.conversion(value).is_none() && let Some((from, _)) = self.try_place(value)? && (from.deref || from.root != p.root) {
                let read = self.temp(format!("(copy {})", self.place_text(&from)), t)?;
                let read = self.operand(read, Use::Pass)?;
                self.pending.push(if whole { self.gone.remove(&p.root); format!("(:= {} {read})", self.lname(p.root)) } else { format!("(<- {} {read})", self.place_text(&p)) });
                return Ok(());
            }
            if whole { let rv = self.rvalue(value, Some(t))?; self.gone.remove(&p.root); self.pending.push(format!("(:= {} {rv})", self.lname(p.root))); return Ok(()); }
            let v = self.expr(value, Some(t))?;
            let v = self.operand(v, Use::Pass)?;
            // All of a local kept in a slot: the slot is new, and holds nothing of the old value.
            if self.slots.contains(&p.root) && p.pf.is_none() && !p.deref && p.qf.is_none() {
                let adt = self.e.adt(t)?;
                self.pending.push(format!("(:= {} (con {} {v}))", self.lname(p.root), adt.name));
                return Ok(());
            }
            v
        } else {
            if !matches!(t, Ty::Unsigned(_) | Ty::I64 | Ty::F64 | Ty::Bool) { return out("operator on a record", operation.to_string()); }
            let v = self.expr(value, Some(t))?;
            let o = self.operand(v, Use::Pass)?;
            let f = self.e.op("binary");
            let tmp = self.temp(format!("(call {f} (copy {}) {o})", self.place_text(&p)), t)?;
            self.operand(tmp, Use::Pass)?
        };
        let widens = p.deref && self.e.grown.contains_key(&(target.span.start, target.span.end));
        // What the record itself holds (`*r.at = r.x`) is of the lifetimes the local took on when the
        // record was made of both.
        let own = p.pf.is_some() && rhs.starts_with(&format!("(copy (. {} ", self.lname(p.root)));
        if widens && !own && (p.pf.is_some() || self.slots.contains(&p.root)) && !self.given(p.root) {
            return out("value written through a reference in a record", "");
        }
        if widens && p.pf.is_none() && !self.slots.contains(&p.root) {
            // The value is written through a reference into a local, which holds its loans from here.
            let reference = self.locals[p.root].2;
            let Ty::Borrow { pointee, .. } = reference else { unreachable!("read through it") };
            let names: Vec<String> = match self.e.shape(pointee.ty())? { Shape::Adt(..) => self.e.adt(pointee.ty())?.lts, _ => (0..self.e.slots(pointee.ty())?).map(|i| format!("a{i}")).collect() };
            let within = match &p.qf {
                Some(field) => { let adt = self.e.adt(pointee.ty())?; let at = adt.variants[0].1.iter().position(|(n, _, _)| atom(n) == *field).unwrap_or_default(); adt.within[0][at].clone() }
                None => names.clone(),
            };
            let lts: Vec<String> = std::iter::once("s".to_string()).chain(names).collect();
            let params = vec![self.e.with_names(reference, &lts), self.e.with_names(t, &within)];
            let id = format!("{} of {} written", p.qf.as_deref().unwrap_or("all"), params[0]);
            let outlives = lts[1..].iter().map(|l| (l.clone(), "s".to_string())).collect();
            let to = Asked { name: "write".into(), id, lts, outlives, params };
            let base = self.pending.len();
            let temp = self.new_local("t", reference)?;
            self.pending.push(format!("(let {} (&mut (* {})))", self.lname(temp), self.lname(p.root)));
            self.grow(&to, &BTreeSet::from([0]), base, &[format!("(move {})", self.lname(temp)), rhs.clone()])?;
            self.pending.push(format!("(<- {} {rhs})", self.place_text(&CPlace { root: temp, ..p })));
            return Ok(());
        }
        if whole { self.gone.remove(&p.root); self.pending.push(format!("(:= {} {rhs})", self.lname(p.root))); }
        else { self.pending.push(format!("(<- {} {rhs})", self.place_text(&p))); }
        Ok(())
    }

    /// `let Point(x, y) = value`: the value is moved into a local of its own, each field copied
    /// out of it to its name, and the local ended. Only fields the core copies (numbers, shared
    /// references, `Copy` values): taking an owner out of a record is a move out of a field.
    fn open(&mut self, names: &[(Option<&str>, &str)], value: &a::Expr) -> R<()> {
        let v = self.expr(value, None)?;
        let t = self.val_ty(&v);
        let adt = match self.e.shape(t)? { Shape::Adt(..) => self.e.adt(t)?, _ => return out("destructuring let", self.e.show(t)) };
        if !adt.record || names.iter().all(|(field, _)| field.is_none()) && adt.variants[0].1.len() != names.len() { return out("destructuring let", self.e.show(t)); }
        let whole = match v {
            Val::Temp(l, _) => l,
            other => { let o = self.operand(other, Use::Pass)?; let Val::Temp(l, _) = self.temp(o, t)? else { unreachable!() }; l }
        };
        let fields = adt.variants[0].1.clone();
        self.folded(&fields)?;
        for (at, (field, name)) in names.iter().enumerate() {
            if *name == "_" { continue; }
            let Some((fname, ft, _)) = (match field { Some(f) => fields.iter().find(|(n, _, _)| n == f), None => fields.get(at) }) else { return out("destructuring let", format!("{name}: no such field")) };
            let from = CPlace { root: whole, pf: Some(atom(fname)), deref: false, qf: None };
            let l = if matches!(self.e.shape(*ft)?, Shape::Ref { mutable: true, .. }) {
                // A `&mut` is not copied out of a field: what it points at is lent on.
                self.take(&format!("(&mut {})", self.place_text(&CPlace { deref: true, ..from })), *ft, name)?
            } else { self.take(&format!("(copy {})", self.place_text(&from)), *ft, name)? };
            self.bind(name, l);
        }
        self.pending.push(format!("(end {})", self.lname(whole)));
        Ok(())
    }

    fn matching(&mut self, value: &a::Expr, arms: &[a::MatchArm]) -> R<bool> {
        let v = self.expr(value, None)?;
        let t = self.val_ty(&v);
        let called = matches!(value.kind, a::Expression::Call(..));
        if let Ty::Borrow { mutable, pointee } = t { return self.matching_through(v, mutable, pointee.ty(), arms); }
        let adt = match self.e.shape(t)? { Shape::Adt(..) => self.e.adt(t)?, _ => return out("match on a value the core does not see into", self.e.show(t)) };
        let local = match v {
            Val::Temp(l, _) => l,
            Val::Place(p, _) if p.pf.is_none() && !p.deref && p.qf.is_none() && !self.e.layouts.properties(t).copy => { self.gone.insert(p.root); p.root }
            other => { let o = self.operand(other, Use::Pass)?; let Val::Temp(l, _) = self.temp(o, t)? else { unreachable!() }; l }
        };
        // What the scrutinee lent with no name lives until the match ends, as the checker holds
        // it (wasm-references.md, "a `match` over such a value holds the owner until its block
        // ends"); the `match` a refutable `let` or a `?` became ends them where its `let` ends,
        // which is before the rest of the block its arm holds.
        if self.e.guards.contains(&(value.span.start, value.span.end)) || crate::compiler::early_exit::guarded(&value.span) { self.flush_stored(); }
        let held = std::mem::take(&mut self.stored);
        let mut text = format!("(match {}", self.lname(local));
        let mut all_leave = true;
        let (before, widened) = ((self.gone.clone(), self.locals.len()), self.widened.len());
        let (mut paths, mut heads) = (Vec::new(), Vec::new());
        for (vname, fields) in &adt.variants {
            self.folded(fields)?;
            let Some(arm) = arm_for(arms, vname) else { return out("match arms", format!("no arm for `{vname}`")) };
            if arm.nested.is_some() { return out("nested pattern", vname.clone()); }
            self.gone = before.0.clone();
            self.scope.push(Vec::new());
            let mut binders = Vec::new();
            let names: Vec<Option<&String>> = if !arm.open.is_empty() { arm.open.iter().map(Some).collect() } else if rest_arm(arm) { vec![None; fields.len()] } else if fields.is_empty() { Vec::new() } else { vec![arm.binding.as_ref()] };
            if names.len() != fields.len() { self.scope.pop(); return out("variant holding a record", vname.clone()); }
            let saved = std::mem::take(&mut self.pending);
            let mut bound = || -> R<()> {
                for ((_, ft, _), n) in fields.iter().zip(&names) {
                    let wanted = n.map(|s| s.as_str()).unwrap_or("_");
                    let l = if self.e.held(*ft)? {
                        let kept = self.kept_local("k", *ft)?;
                        binders.push(self.lname(kept).to_string());
                        let operand = format!("(move {})", self.lname(kept));
                        self.take(&operand, *ft, wanted)?
                    } else {
                        let l = self.new_local(wanted, *ft)?;
                        binders.push(self.lname(l).to_string());
                        l
                    };
                    if wanted != "_" { self.bind(wanted, l); }
                    if called && matches!(ft, Ty::Borrow { mutable: true, .. }) { self.returned.insert(l); }
                }
                Ok(())
            };
            let bound = bound();
            let mut taken = std::mem::replace(&mut self.pending, saved);
            if let Err(o) = bound { self.scope.pop(); return Err(o); }
            let saved = std::mem::take(&mut self.pending);
            let lowered = self.block(&arm.body);
            self.pending = saved;
            let mine = self.scope.pop().unwrap();
            let (mut lowered, leaves) = lowered?;
            taken.append(&mut lowered);
            let mut body = taken;
            if !leaves { for (_, l) in mine.iter().rev() { body.push(format!("(end {})", self.lname(*l))); } }
            all_leave &= leaves;
            heads.push(format!("{} ({})", atom(vname), binders.join(" ")));
            paths.push((body, leaves, self.gone.clone()));
        }
        let again = self.joined(&before, widened, &mut paths)?;
        for (head, (body, ..)) in heads.iter().zip(&paths) { let _ = write!(text, " ({head} {})", text_or_skip(body)); }
        if arms.iter().any(|a| !rest_arm(a) && !adt.variants.iter().any(|(v, _)| *v == a.variant)) { return out("match arms", "an arm the type does not have"); }
        text.push(')');
        self.pending.push(text);
        self.pending.extend(again);
        self.stored = held;
        Ok(all_leave)
    }

    /// `match` of a reference to a sum: which variant it is, is read through the reference, and
    /// each arm names a reference to what that variant holds, lent from the one matched.
    fn matching_through(&mut self, v: Val, mutable: bool, sum: Ty, arms: &[a::MatchArm]) -> R<bool> {
        let adt = match self.e.shape(sum)? { Shape::Adt(..) => self.e.adt(sum)?, _ => return out("match on a value the core does not see into", self.e.show(sum)) };
        if adt.record { return out("match through a reference", "a record"); }
        let Some(pointee) = Pointee::from_ty(sum) else { return out("match through a reference", self.e.show(sum)) };
        let o = self.operand(v, Use::Pass)?;
        let Val::Temp(local, _) = self.temp(o, Ty::Borrow { mutable, pointee })? else { unreachable!() };
        let through = self.place_text(&CPlace { root: local, pf: None, deref: true, qf: None });
        let held = std::mem::take(&mut self.stored);
        let (mut open, mut all_leave) = (String::new(), true);
        let (before_arms, widened) = ((self.gone.clone(), self.locals.len()), self.widened.len());
        let (mut paths, mut heads) = (Vec::new(), Vec::new());
        for (at, (vname, fields)) in adt.variants.iter().enumerate() {
            self.folded(fields)?;
            let Some(arm) = arm_for(arms, vname) else { return out("match arms", format!("no arm for `{vname}`")) };
            if arm.nested.is_some() || !arm.open.is_empty() && fields.len() != arm.open.len() { return out("nested pattern", vname.clone()); }
            let name = arm.open.first().or(arm.binding.as_ref()).map(String::as_str).unwrap_or("_");
            let last = at + 1 == adt.variants.len();
            self.gone = before_arms.0.clone();
            let mut head = String::new();
            if !last {
                let shared = Ty::Borrow { mutable: false, pointee };
                let before = self.pending.len();
                let names: Vec<String> = std::iter::once("s".to_string()).chain(adt.lts.iter().cloned()).collect();
                let tag = self.e.fresh_name("variant");
                let input = self.e.with_names(shared, &names);
                self.e.externs.insert(tag.clone(), (tag.clone(), format!("(extern {tag} (lt {}) (params (x {input})) (result int))", names.join(" "))));
                let seen = self.temp(format!("(& {through})"), shared)?;
                let seen = self.operand(seen, Use::Pass)?;
                let Val::Temp(which, _) = self.temp(format!("(call {tag} {seen})"), Ty::Bool)? else { unreachable!() };
                // Asked before the first arm, or within the `else` of the one before.
                if at > 0 { let asked = self.pending.split_off(before); let _ = write!(head, " {}", asked.join(" ")); }
                let _ = write!(head, " (if (move {}) (then", self.lname(which));
            }
            let saved = std::mem::take(&mut self.pending);
            self.scope.push(Vec::new());
            let lowered = (|| -> R<(Vec<String>, bool)> {
                // Each part lent of its own is read through a `&`; two `&mut` into one variant are
                // not two loans the core can tell apart.
                if rest_arm(arm) {
                } else if fields.len() > 1 {
                    if arm.open.len() != fields.len() { return out("variant holding a record", vname.clone()); }
                    if mutable && arm.open.iter().filter(|n| *n != "_").count() > 1 { return out("match through a reference", "several parts of a variant"); }
                    for (i, ((_, ft, _), name)) in fields.iter().zip(&arm.open).enumerate() {
                        if name == "_" { continue; }
                        let (projection, _, to) = self.projection("payload", sum, *ft, &adt.within[at][i], mutable)?;
                        let l = self.new_local(name, to)?;
                        self.pending.push(format!("(let {} (call {projection} ({} {})))", self.lname(l), if mutable { "move" } else { "copy" }, self.lname(local)));
                        self.bind(name, l);
                    }
                } else if let [(_, ft, _)] = fields.as_slice() && name != "_" {
                    let (projection, _, to) = self.projection("payload", sum, *ft, &adt.within[at][0], mutable)?;
                    let l = self.new_local(name, to)?;
                    self.pending.push(format!("(let {} (call {projection} (move {})))", self.lname(l), self.lname(local)));
                    self.bind(name, l);
                }
                let mut body = std::mem::take(&mut self.pending);
                let (mut rest, leaves) = self.block(&arm.body)?;
                body.append(&mut rest);
                Ok((body, leaves))
            })();
            self.pending = saved;
            let mine = self.scope.pop().unwrap();
            let (mut body, leaves) = lowered?;
            if !leaves { for (_, l) in mine.iter().rev() { body.push(format!("(end {})", self.lname(*l))); } }
            all_leave &= leaves;
            heads.push((head, if last { "" } else { ") (else" }));
            paths.push((body, leaves, self.gone.clone()));
        }
        let again = self.joined(&before_arms, widened, &mut paths)?;
        for ((head, tail), (body, ..)) in heads.iter().zip(&paths) { let _ = write!(open, "{head} {}{tail}", text_or_skip(body)); }
        open.push_str(&"))".repeat(adt.variants.len() - 1));
        self.pending.push(open.trim_start().to_string());
        self.pending.extend(again);
        self.stored = held;
        Ok(all_leave)
    }
}

/// The arm for every variant with none of its own, which `if let` and `while let` have too.
fn rest_arm(arm: &a::MatchArm) -> bool { arm.variant == "_" || arm.variant == crate::compiler::nested_patterns::REST }
fn arm_for<'a>(arms: &'a [a::MatchArm], variant: &str) -> Option<&'a a::MatchArm> {
    arms.iter().find(|arm| arm.variant == variant).or_else(|| arms.iter().find(|arm| rest_arm(arm)))
}

impl Emitter<'_> {
    /// An operation on numbers, known to the core by its signature.
    fn op(&mut self, which: &str) -> String {
        let (name, params, result) = match which {
            "neg" => ("op-unary", "(params (x int))", "int"),
            "text" => ("text-literal", "(params)", "(& static int)"),
            "host-read" => ("host-read", "(lt a) (params (h (& a int)))", "int"),
            "task-word" => ("task-word", "(params)", "int"),
            "print-bytes" => ("console-print-bytes", "(lt a b) (params (console (& a int)) (bytes (& b int)))", "int"),
            "print" => ("console-print", "(lt a) (params (console (& a int)) (x int))", "int"),
            // A slice's own operations (calls.rs): what is lent is lent from the slice.
            "slice-len" => ("slice-len", "(lt a) (params (s (& a int)))", "int"),
            "slice-len-mut" => ("slice-len-mut", "(lt a) (params (s (&mut a int)))", "int"),
            "slice-read" => ("slice-read", "(lt a) (params (s (& a int)) (i int))", "int"),
            "slice-read-mut" => ("slice-read-mut", "(lt a) (params (s (&mut a int)) (i int))", "int"),
            "slice-lend" => ("slice-lend", "(lt a) (params (s (& a int)) (i int))", "(& a int)"),
            "slice-lend-mut" => ("slice-lend-mut", "(lt a) (params (s (&mut a int)) (i int))", "(&mut a int)"),
            "slice-part" => ("slice-part", "(lt a) (params (s (& a int)) (i int) (j int))", "(& a int)"),
            "slice-part-mut" => ("slice-part-mut", "(lt a) (params (s (&mut a int)) (i int) (j int))", "(&mut a int)"),
            "slice-bytes" => ("slice-bytes", "(lt a) (params (s (& a int)))", "(& a int)"),
            _ => ("op-binary", "(params (x int) (y int))", "int"),
        };
        self.externs.entry(name.to_string()).or_insert_with(|| (name.to_string(), format!("(extern {name} {params} (result {result}))")));
        self.used.insert(name.to_string());
        name.to_string()
    }
}

#[cfg(test)]
mod visited_tests {
    use super::*;

    fn fixture(file: &str) -> String {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        crate::compiler::emit_core_file(&root.join("tests/fixtures").join(file)).unwrap()
    }

    fn body<'a>(core: &'a str, name: &str) -> &'a str {
        core.split("\n(fn ").skip(1)
            .find_map(|s| s.strip_prefix(name).filter(|s| s.starts_with([' ', '\n'])))
            .unwrap_or_else(|| panic!("no body for {name}: {core}"))
    }

    #[test]
    fn holders_in_an_index_last_through_the_write_of_that_place() {
        for (file, endpoint) in [
            ("last-use-target", "(& (* r))"),
            ("array-index-holder", "(copy r)"),
            ("array-index-unique", "(& (* r))"),
            ("array-index-record", "(& (* (. pos i)))"),
        ] {
            let core = fixture(&format!("flow/{file}.refused.wy"));
            let main = body(&core, "main");
            let (before, after) = main.split_once("(<- ").unwrap();
            assert!(before.contains("(&mut ") && after.contains(endpoint), "{main}");
            assert!(!after.contains("(call index "), "{main}");
        }

        let allowed = fixture("flow/array-index-holder.wy");
        let main = body(&allowed, "main");
        let (before, after) = main.split_once("(<- ").unwrap();
        assert_eq!(before.matches("(call index ").count(), 2, "{main}");
        assert!(!after.contains("(copy r)"), "{main}");
        assert_eq!(after.matches("(call next ").count(), 2, "{main}");

        let separate = fixture("flow/array-index-sibling.wy");
        for (name, path) in [
            ("through_reference", "(& (. (* r) left))"),
            ("through_field", "(& (* (. p left)))"),
        ] {
            let after = body(&separate, name).split_once("(<- ").unwrap().1;
            assert!(after.split_once("(<- (* other)").unwrap().0.contains(path), "{after}");
        }
    }

    #[test]
    fn a_value_index_uses_the_copy_taken_before_its_call() {
        // The effect refusal comes after the loan judgment of get.
        let core = fixture("tasks/array-index-callback.refused.wy");
        let get = body(&core, "get");
        let (before, after) = get.split_once("(call bump ").unwrap();
        assert!(before.contains("(let t (copy (* a)))"), "{get}");
        assert!(after.contains("(& t)") && !after.contains("(* a)"), "{get}");

        let origin = fixture("arithmetic/array-index-origin.wy");
        let pick = body(&origin, "pick");
        assert!(pick.contains("(result (& a0 int))") && pick.contains("(copy (* a))"));
        assert!(pick.contains("(call choose ") && pick.contains("slot~"));
        let refused = fixture("arithmetic/array-index-origin.refused.wy");
        assert!(refused.contains("function main core=main compiler=refused"), "{refused}");
    }

    #[test]
    fn an_address_keeps_the_root_and_uses_each_subscript_once() {
        let core = fixture("arithmetic/array-index-places.wy");
        for name in ["shared", "unique", "put", "alter"] {
            let s = body(&core, name);
            assert_eq!(s.matches("(call change ").count(), 1, "{s}");
            assert!(!s.contains("(move a)") && !s.contains("(copy (* a))"), "{s}");
            let (before, after) = s.split_once("(call change ").unwrap();
            assert!(before.contains("(&mut (* a))") && after.contains("(* a)"), "{s}");
        }
        let nested = fixture("arithmetic/array-index-chain.wy");
        let add = body(&nested, "add");
        let (before, after) = add.split_once("(call change ").unwrap();
        assert_eq!(before.matches("(call step ").count(), 2, "{add}");
        assert!(before.contains("(copy (* ") && !before.contains("(move a)"), "{add}");
        assert!(!after.contains("(call step ") && after.contains("(<- "), "{add}");
        let methods = fixture("arithmetic/array-index-receiver.wy");
        for name in ["get", "change"] {
            let s = body(&methods, name);
            assert_eq!(s.matches("(call bump ").count(), 1, "{s}");
            assert!(s.contains("(&mut (* a))") && !s.contains("(move a)"), "{s}");
        }
        let take = body(&methods, "take");
        assert!(take.split_once("(call bump ").unwrap().0.contains("(copy (* a))"), "{take}");
        let refused = fixture("arithmetic/array-index-places.refused.wy");
        assert!(refused.contains("function conflict core=conflict compiler=refused"), "{refused}");
    }

    #[test]
    fn generator_fields_cannot_supply_the_type_of_the_enclosing_constructor() {
        let core = fixture("generators/generic.wy");
        assert!(core.contains("function above core=above compiler=accepted"), "{core}");
        let (_, body) = core.split_once("(fn above (lt g0_0 e0) (outlives (g0_0 e0))").unwrap();
        let body = body.split("\n(fn ").next().unwrap();
        assert!(body.contains("(params (items (& e0 (Aggregate["));
        assert!(body.contains("] g0_0))) (limit int))"));
        assert!(body.contains("] g0_0 e0))"));
        assert!(body.contains("(copy items) (copy limit)"));
    }

    #[test]
    fn scalar_reads_and_constructors_follow_the_checked_conversion() {
        let core = fixture("refinements/step.wy");
        assert!(core.contains("(return (copy (. (* x) #scalar)))"));
        assert!(core.contains("(call #refine#Small (copy (. x #scalar)))"));
        assert!(core.contains("(:= n (copy (. x #scalar)))"));
        assert_eq!(core.matches("(call narrow ").count(), 1);
        assert!(!core.contains("(extern #refine#"));
        assert!(!core.contains("(extern convert"));
        assert!(fixture("refinements/free.refused.wy").contains("main outside=refinement-constructor"));
    }

    #[test]
    fn inferred_boxes_preserve_the_prelude_owner_and_both_payload_origins() {
        let core = fixture("inference/box-forward.wy");
        assert!(core.contains("function main core=main"));
        assert!(core.contains("(struct Box<U8> (item int))"));
        assert!(core.contains("(call forward<Box<Box<U8>>> (move b))"));
        assert!(core.contains("(extern unbox (params (b int)) (result Box<U8>))"));
        let borrowed = fixture("inference/box-borrow.wy");
        assert!(borrowed.contains("(x (&mut a0 int))) (result (Result<Box<&mutU64>,&mutU64> a0 a0))"));
        assert!(borrowed.contains("(extern unbox (lt a0) (params (b (Elements a0))) (result (&mut a0 int)))"));
    }

    #[test]
    fn explicit_calls_retain_the_checked_constant_and_scoped_argument() {
        let core = fixture("associated-constants/collision.wy");
        assert_eq!(core.matches("(call First.#const#WIDTH<Param").count(), 1);
        assert_eq!(core.matches("(call Second.#const#WIDTH<Param").count(), 1);
        let core = fixture("const-generics/scalar.wy");
        assert_eq!(core.matches(";; function pick core=").count(), 1);
        assert!(core.contains("(call pick<Witchy#U64#2,Witchy#Bool#T> "));
        assert!(core.contains("(call pick<Witchy#U64#99,Witchy#Bool#F> "));
        for (kind, slot) in [("U64", 0), ("Bool", 1)] {
            let call = format!("(call Witchy#Const{kind}.#const#VALUE<Param");
            assert!(core.lines().any(|l| l.contains(&call) && l.contains(&format!("index:{slot}"))));
        }
    }

    #[test]
    fn open_array_is_not_an_empty_record() {
        let core = fixture("const-generics/array-guard.wy");
        assert!(core.contains("choose outside=symbolic-array"), "{core}");
        assert!(!core.contains("(extern choose<"));
        assert!(core.contains("exact core="), "{core}");
    }

    #[test]
    fn constructed_predicates_keep_their_lifetime_scope() {
        for path in ["higher-ranked/higher-ref.wy", "higher-ranked/forward-static.refused.wy"] {
            let core = fixture(path);
            for name in ["run_ref", "pass_ref"] {
                assert!(core.contains(&format!("{name} outside=bound-naming-a-lifetime")), "{core}");
            }
        }
        let core = fixture("const-generics/method-bound.refused.wy");
        assert!(core.contains("read outside=generic-callee"), "{core}");
        assert!(!core.contains("(extern A.scale<"));
    }

    #[test]
    fn a_single_numbered_method_does_not_resolve_an_ambiguous_call() {
        let core = fixture("traits/constant-ambiguous.refused.wy");
        assert!(core.contains("main outside=method (no resolved callee for A.read) compiler=refused"));
        assert!(!core.contains("(call A.read#"));
        let core = fixture("traits/impl-arguments-literal-one.wy");
        assert!(core.contains("(call P.hold#0 "));
        assert!(core.contains("(call Holds.hold<P,U8> "));
        let core = fixture("methods/instance-trait.wy");
        assert!(core.contains("(call Total.total<Vec<U64>> "));
        let core = fixture("closures/capture-reference-kept.refused.wy");
        assert!(core.contains("main core=main compiler=refused"));
    }

    #[test]
    fn a_judged_place_the_lowering_did_not_read_leaves_the_function_out() {
        UNVISITED.with(|u| *u.borrow_mut() = [(4, 9), (12, 13)].into());
        visit(&(12..13));
        // A place read twice, and one the checker did not judge, change nothing.
        visit(&(12..13));
        visit(&(20..21));
        let left = all_visited().unwrap_err();
        assert_eq!((left.reason, left.detail.as_str()), (UNLOWERED, "4..9"));
        visit(&(4..9));
        assert!(all_visited().is_ok());
    }

    #[test]
    fn loans_are_counted_for_the_function_whose_outcome_comes_next() {
        RECORD.with(|r| *r.borrow_mut() = Some(Recorded::default()));
        record_loan(Counted::Shared);
        record_loan(Counted::Unique);
        record_loan(Counted::Unique);
        record_place(&(3..7));
        record_outcome("f", &Ok(()));
        record_loan(Counted::Write);
        record_loan(Counted::Move);
        record_loan(Counted::Dispose);
        record_loan(Counted::Dispose);
        record_outcome("g", &Ok(()));
        let recorded = RECORD.with(|r| r.borrow_mut().take()).unwrap();
        assert_eq!((recorded.counted["f"], recorded.counted["g"]), ([1, 2, 0, 0, 0], [0, 0, 1, 1, 2]));
        assert_eq!((recorded.judged["f"].len(), recorded.judged["g"].len()), (1, 0));
        // Nothing is kept when `emit-core` is not running.
        record_loan(Counted::Shared);
        record_place(&(1..2));
        assert!(!recording());
    }
}

/// Whether an expression is made of names, their fields, literals and arithmetic on them: it
/// calls nothing, so working it out changes nothing.
fn only_reads(e: &a::Expr) -> bool {
    match &e.kind {
        a::Expression::Name(_) | a::Expression::Integer(_) => true,
        a::Expression::Field(inner, _) => only_reads(inner),
        a::Expression::Binary(_, left, right) => only_reads(left) && only_reads(right),
        _ => false,
    }
}

#[cfg(test)]
mod bound_tests {
    use super::{function_bound, trait_bound};

    fn generics() -> Vec<String> { ["T", "R", "F"].map(String::from).to_vec() }

    #[test]
    fn a_function_bound_names_what_its_call_may_write_into_or_give_back() {
        let g = generics();
        assert_eq!(function_bound("WitchyFn1<&mut T, R>", &g), Some(Some(vec!["R".to_string(), "T".to_string()])));
        assert_eq!(function_bound("WitchyOnce0<R>", &g), Some(Some(vec!["R".to_string()])));
        assert_eq!(function_bound("WitchyOnce0<()>", &g), Some(Some(Vec::new())));
        assert_eq!(function_bound("WitchyFn2<&T, U64, Bool>", &g), Some(Some(Vec::new())));
        assert_eq!(function_bound("WitchyFn1<&mut U64, U64>", &g), Some(Some(Vec::new())));
    }

    #[test]
    fn a_function_bound_of_another_form_is_not_read() {
        let g = generics();
        // A declared type, a reference given back, a nested type: each may tie what is not said.
        assert_eq!(function_bound("WitchyFn1<&mut Holder, U64>", &g), Some(None));
        assert_eq!(function_bound("WitchyFn1<&T, &U64>", &g), Some(None));
        assert_eq!(function_bound("WitchyOnce1<&mut Spawner<R>, R>", &g), Some(None));
        assert_eq!(function_bound("WitchyFn0", &g), Some(None));
        assert_eq!(function_bound("From<T>", &g), None);
        assert_eq!(function_bound("Any", &g), None);
    }

    #[test]
    fn a_trait_bound_names_the_type_parameters_among_its_arguments() {
        let g = generics();
        assert_eq!(trait_bound("From<T>", &g), Some(vec!["T".to_string()]));
        assert_eq!(trait_bound("Convert<T, U64>", &g), Some(vec!["T".to_string()]));
        assert_eq!(trait_bound("Equivalent<U64>", &g), Some(Vec::new()));
        assert_eq!(trait_bound("From<Holder>", &g), None);
        assert_eq!(trait_bound("From<&T>", &g), None);
        assert_eq!(trait_bound("FromRef<&'a U64>", &g), Some(vec!["'a".to_string()]));
        assert_eq!(trait_bound("FromRef<&'a mut U64>", &g), None);
        assert_eq!(trait_bound("FromRef<&'a Holder>", &g), None);
        assert_eq!(trait_bound("FromRef<&U64>", &g), None);
        assert_eq!(trait_bound("Peek<Item = T>", &g), None);
        assert_eq!(trait_bound("From<Vec<T>>", &g), None);
        assert_eq!(trait_bound("Any", &g), None);
    }
}
