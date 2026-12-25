//! `gen fn` (docs/design-generators.md): before anything is checked, a generator becomes a
//! sealed record holding its arguments, its locals and where it stopped; a function that
//! builds one; and the record's `impl Iterator`, whose `next` runs the body to the next `yield`.
//! The checker sees only ordinary code, so nothing here is trusted.
use crate::ast::*;
use crate::diagnostic::Diagnostic;
use std::ops::Range;

mod arms;
pub(crate) mod parts;
mod pinned;
use pinned::{Pins, AT, DIRECT};

/// The name a generator's `yield` carries in `Statement::Yield`, which no source can spell.
pub(super) const YIELD: &str = "gen#";
/// A place a step may begin, numbered (`GeneratorFacts`): `Statement::Yield` with this name and
/// the number, before each statement of a list the body is cut in. The checker notes what is
/// held there; the lowering reads it.
pub(crate) const MARK: &str = "gen#mark#";
/// A `yield` in the body checked as written (`shadow`), followed by the number of the place just
/// after it, a `:`, and the names of the
/// parameters the generator holds by value, comma-separated: the checker checks the value
/// as an item and refuses a reference kept across it into what the generator holds.
pub(crate) const STEP: &str = "gen#yield#";
/// The first statement of a deferred generator's body checked as written: the parameters the
/// generator holds by value, as in `STEP`.
pub(crate) const HOLDS: &str = "gen#holds#";
/// The local a step holds such a parameter in, while the record keeps it beside what borrows its
/// heap contents: the body's own name for it is a reference to this.
const HELD: &str = "gen#held#";
/// Whether a `Statement::Yield` is a place or a step of a deferred generator's body checked as
/// written, not the value of a `let x = match`.
pub(crate) fn placed(name: &str) -> bool { name.starts_with(MARK) || name.starts_with(STEP) || name.starts_with(HOLDS) }
/// The parameter of the body checked as written that has the item's type.
pub(crate) const ITEM: &str = "gen#item";
/// The name of the body checked as written: `Stages#body` for the record `Stages`.
pub(crate) const BODY: &str = "#body";
/// Where a step leaves for another state, before the state is written: replaced by what puts
/// the locals kept in the record back (`Flattener::slot`).
const EXIT: &str = "gen#exit#";
/// Where a step hands out an item that borrows what the generator owns, before the state it
/// stops in: replaced by the read of the item where the record keeps it (`Flattener::slot`).
const LEND: &str = "gen#lend#";
/// `results` under this and a record's name: its fields, for `let Pair(a, b) = p` in a generator
/// lowered once its body is checked (compiler/mod.rs `lower_generators`). No source spells it.
pub(crate) const RECORD: &str = "#record ";
/// The prefix of a slotted local's field (`kept_field`).
pub(crate) const KEPT: &str = "gen#kept#";
/// Between a generator's record name and an owner's: the record that keeps the owner beside what
/// borrows its heap contents (`Flattener::slot`). No source spells it.
pub(crate) const KEPT_RECORD: &str = "#kept#";
/// The method of a scope's end disposal (compiler/using.rs `DROP`): what the lowering writes where a
/// copy ends before its step leaves.
pub(crate) const SCOPE_END: &str = "?drop";
/// The module `memory`, as the lowering names it for `memory.exchange`: a name no source can
/// spell, so a binding of the program's own named `memory` does not take the call (review of
/// the lowering: a parameter `memory` of a type with an `exchange` method did).
pub(crate) const MEMORY: &str = "gen#memory";
/// Where a finished generator stays.
const DONE: u64 = u64::MAX;
const STATE: &str = "gen#state";
/// The record's field that says where it stopped: a name no source can spell, so a parameter
/// or a local may be called `state` (review of the lowering: the field was `state`). Fields are
/// laid out in the order of their names, and this one keeps the place `state` had.
const STOPPED: &str = "state#";
const VALUE: &str = "gen#value";
/// `container.#walked_at(index)`: `container.at(index)` once the checker has found the
/// container's `Walk` (compiler/iteration.rs `WALKED_AT`). No source spells the name.
const WALKED_AT: &str = "#walked_at";
/// The same of `for item in &mut container:`, its `WalkMut`.
const WALKED_AT_MUT: &str = "#walked_at_mut";

/// `count_up` makes type `CountUp`.
pub(super) fn type_name(function: &str) -> String {
    function.split('_').filter(|part| !part.is_empty()).map(|part| {
        let mut letters = part.chars();
        letters.next().map(|first| first.to_ascii_uppercase().to_string() + letters.as_str()).unwrap_or_default()
    }).collect()
}

fn refuse(at: &Range<usize>, message: &str) -> Diagnostic { Diagnostic::new("W0100", at.clone(), message.to_owned()) }

/// Type names the compiler gives meaning to: a generator named for one (`gen fn u64` makes
/// `U64`) would be taken for it (review of nested generators: `#generator U64` made every `U64`
/// local a generator, and the compiler recursed without end).
pub(super) fn built_in(name: &str) -> bool {
    matches!(name, "U8" | "U16" | "U32" | "U64" | "Usize" | "I64" | "F64" | "Bool" | "Text" | "Result" | "Option" | "Allocation" | "Allocator"
        | "Clock" | "Console" | "Read" | "Write" | "Env" | "Args" | "Exec" | "File" | "Dir" | "Group" | "Listener" | "Socket" | "Net" | "Rand"
        | "Run" | "Secret" | "SecretStore" | "Task" | "Self" | "Any" | "Brand" | "Fresh" | "Iterator" | "LendingIterator" | "Walk" | "WalkMut")
}
/// What a local of a generator may be: a value the record can hold and copy.
pub(super) fn scalar(ty: &Type) -> bool {
    matches!(ty, Type::Named(name, args) if args.is_empty() && matches!(name.as_str(), "U8" | "U16" | "U32" | "U64" | "Usize" | "I64" | "F64" | "Bool"))
}
fn default(ty: &Type, span: &Range<usize>, results: &std::collections::BTreeMap<String, Option<Type>>) -> Expr {
    // A generator of numbers kept as a local: one made by its function from default arguments,
    // replaced before it is used.
    if !scalar(ty) && let Type::Named(name, args) = ty && args.is_empty() && let Some(Some(Type::Named(function, parameters))) = super::library::get(results, &format!("#generator {name}")) {
        let callee = Expr { kind: Expression::Name(function.clone()), span: span.clone() };
        return Expr { kind: Expression::Call(Box::new(callee), parameters.iter().map(|p| default(p, span, results)).collect()), span: span.clone() };
    }
    let kind = match ty {
        Type::Named(name, _) if name == "Bool" => Expression::Bool(false),
        Type::Named(name, _) if name == "F64" => Expression::Float(0f64.to_bits()),
        _ => Expression::Integer(0),
    };
    Expr { kind, span: span.clone() }
}

fn contains_yield(statements: &[Statement]) -> bool { statements.iter().any(yields) }
fn yields(statement: &Statement) -> bool {
    match statement {
        Statement::Yield { name, .. } => name == YIELD,
        Statement::If { yes, no, .. } => contains_yield(yes) || contains_yield(no),
        Statement::While { body, .. } | Statement::For { body, .. } | Statement::Using { body, .. } | Statement::Block(body) => contains_yield(body),
        Statement::Match { arms, .. } => arms.iter().any(|arm| contains_yield(&arm.body)),
        Statement::Guard { failure, .. } => contains_yield(&failure.body),
        Statement::Choose { inner, .. } => yields(inner),
        _ => false,
    }
}

struct Flattener {
    span: Range<usize>,
    blocks: Vec<Vec<Statement>>,
    /// The record's locals: each binding at a level the body is cut at, in order.
    locals: Vec<(String, Type)>,
    parameters: Vec<String>,
    /// Each parameter's type, for a local whose type its value shows (`let mut x = start`).
    parameter_types: Vec<(String, Type)>,
    /// Plain functions' result types (`Parser::results`).
    results: std::collections::BTreeMap<String, Option<Type>>,
    /// What each step yields: the yielded value is checked as one (a generic record's
    /// constructor takes its type from it).
    element: Type,
    /// Locals that are not numbers or Bools, in the order bound: each is held in an `Option`
    /// field between steps where it is kept, and in a local of the step that runs. With its
    /// type and whether it is a `let mut`.
    slotted: Vec<(String, Type, bool)>,
    /// Per state: the place in the body it begins at (`MARK`).
    entries: Vec<Option<u32>>,
    /// Whether a jump says where it goes (`EXIT`), for the slotted locals.
    slots: bool,
    /// What checking the body found of its locals' types (`Lowering::Checked`).
    types: std::collections::BTreeMap<String, Type>,
    /// The places just after a `yield` whose item borrows the heap contents of what the
    /// generator owns (`Lowering::Checked`).
    lent_items: std::collections::BTreeSet<u32>,
    /// Further places whose findings hold where a state begins: those in the body of a loop, for
    /// the state that tests its condition.
    again: std::collections::BTreeMap<u64, Vec<u32>>,
    /// The locals kept in their place (`pinned`). Every statement at the level the body is cut
    /// at is then a state of its own, so that each says which of them it needs so.
    pins: Pins,
    /// The records that keep an owner local beside the locals that borrow its heap contents
    /// (`slot`).
    kept: Vec<Declaration>,
}

impl Flattener {
    fn expr(&self, kind: Expression) -> Expr { Expr { kind, span: self.span.clone() } }
    fn name(&self, name: &str) -> Expr { self.expr(Expression::Name(name.to_owned())) }
    /// `(*self).field`
    fn field(&self, field: &str) -> Expr {
        let deref = self.expr(Expression::Unary("*", Box::new(self.name("self"))));
        self.expr(Expression::Field(Box::new(deref), field.to_owned()))
    }
    fn set(&self, target: Expr, value: Expr) -> Statement { Statement::Assign { target, operation: "=", value } }
    /// Go to `state` on the dispatcher's next turn.
    fn jump(&self, state: u64) -> Vec<Statement> {
        let mut out = self.exit(state);
        out.extend([self.set(self.name(STATE), self.expr(Expression::Integer(state))), Statement::Continue(0..0)]);
        out
    }
    /// Where a step leaves for `state`: the slotted locals that state keeps go back first.
    fn exit(&self, state: u64) -> Vec<Statement> {
        if !self.slots { return Vec::new(); }
        vec![Statement::Yield { name: format!("{EXIT}{state}"), value: self.expr(Expression::Integer(0)) }]
    }
    /// The type a local's value shows, as an ordinary `let` would take it: a whole number is a
    /// U64, a decimal an F64, a comparison a Bool, a name its own type, and arithmetic the type
    /// of an operand that shows one. Anything else is written out.
    fn evident(&self, value: &Expr) -> Option<Type> {
        let named = |n: &str| Some(Type::Named(n.into(), Vec::new()));
        match &value.kind {
            Expression::Integer(_) => named("U64"),
            Expression::Float(_) => named("F64"),
            Expression::Bool(_) | Expression::Unary("!", _) | Expression::Binary("==" | "!=" | "<" | "<=" | ">" | ">=" | "&&" | "||", _, _) => named("Bool"),
            Expression::Name(name) => self.locals.iter().rev().chain(self.parameter_types.iter()).find(|(n, _)| n == name).map(|(_, t)| t.clone()).filter(scalar),
            Expression::Binary("<<" | ">>", left, _) => self.evident(left),
            Expression::Binary(_, left, right) => {
                // A literal beside a name takes the name's type.
                let known = |e: &Expr| if matches!(e.kind, Expression::Integer(_)) { None } else { self.evident(e) };
                known(left).or_else(|| known(right)).or_else(|| self.evident(left))
            }
            Expression::Unary("-" | "~", inner) => self.evident(inner),
            Expression::Call(callee, _) => match &callee.kind {
                // A plain function's result, or the generator a `gen fn` makes (`MADE`).
                Expression::Name(name) if !self.locals.iter().any(|(n, _)| n == name) && !self.parameters.contains(name) => super::library::get(&self.results, name).cloned().flatten()
                    .or_else(|| super::library::get(&self.results, &format!("{}{name}", crate::parser::MADE)).cloned().flatten()),
                // A number type's conversions: `U8.to_u64(b)` is a U64, `U8.truncate(n)` a U8
                // (a gen fn local held them only with the type written out).
                Expression::Field(receiver, method) => match &receiver.kind {
                    Expression::Name(ty) if matches!(ty.as_str(), "U8" | "U16" | "U32" | "U64" | "Usize" | "I64" | "F64")
                        && !self.locals.iter().any(|(n, _)| n == ty) && !self.parameters.contains(ty) => match method.as_str() {
                        "to_u64" => named("U64"),
                        "to_i64" => named("I64"),
                        "to_f64" => named("F64"),
                        "truncate" => named(ty),
                        _ => None,
                    },
                    _ => None,
                },
                _ => None,
            },
            _ => None,
        }
    }
    /// A `return` of the body: where a step leaves for the finished state, which keeps nothing.
    fn ended(&self) -> Vec<Statement> {
        let mut out = self.exit(0);
        out.extend(self.finish());
        out
    }
    fn finish(&self) -> Vec<Statement> {
        vec![self.set(self.field(STOPPED), self.expr(Expression::Integer(DONE))), Statement::Return(Some(self.name("None")), 0..0)]
    }
    fn save(&self) -> Vec<Statement> {
        self.locals.iter().map(|(name, _)| self.set(self.field(name), self.name(name))).collect()
    }
    fn block(&mut self, statements: Vec<Statement>) -> u64 { self.block_at(statements, None) }
    /// A state that begins at the place `entry` (`MARK`).
    fn block_at(&mut self, statements: Vec<Statement>, entry: Option<u32>) -> u64 {
        self.blocks.push(statements);
        self.entries.push(entry);
        self.blocks.len() as u64 - 1
    }

    /// The record's locals: every binding in a list of statements that is cut into states,
    /// found before any state is made, since states are made from the end and a `yield`
    /// saves every local.
    fn collect(&mut self, statements: &[Statement]) -> Result<(), Diagnostic> {
        for (index, statement) in statements.iter().enumerate() {
            // `let Pair(a, b) = p`, `let Some(v) = o else`, `let (a, b) = t`, `let v: T = if`:
            // a name these bind that is named past a later `yield` of this list is kept as a
            // typed `let`'s is (review of the lowering: it was bound in the step that made it and
            // unknown in the next). Each is bound in the step as written.
            if let Some(bound) = self.destructured(statement) {
                let rest = &statements[index + 1..];
                if !contains_yield(rest) { continue; }
                let later = format!("{rest:?}");
                let at = match statement { Statement::Open { value, .. } | Statement::Guard { value, .. } | Statement::OpenFields { value, .. } => value.span.clone(), _ => self.span.clone() };
                for (name, ty, mutable) in bound {
                    if name == "_" || !later.contains(&format!("Name({name:?})")) { continue; }
                    if self.locals.iter().any(|(n, _)| *n == name) || self.slotted.iter().any(|(n, _, _)| *n == name) || self.parameters.contains(&name) { return Err(refuse(&at, "a `gen fn` names each of its locals once")); }
                    let ty = match ty {
                        Some(ty) => ty,
                        // Checking the body says what it is.
                        None => self.told(&name),
                    };
                    self.slotted.push((name, ty, mutable));
                }
                continue;
            }
            match statement {
                // `let _ = value` binds nothing: the value goes where its statement ends.
                Statement::Bind { name, .. } if name == "_" => {}
                Statement::Bind { name, ty, value, mutable, .. } => {
                    let shown = if ty.is_none() { self.evident(value) } else { None };
                    let told;
                    let ty = match ty.as_ref().or(shown.as_ref()) {
                        Some(ty) => ty,
                        // Checking the body says what it is: kept as any value is.
                        None => {
                            told = self.told(name);
                            if self.locals.iter().any(|(n, _)| n == name) || self.slotted.iter().any(|(n, _, _)| n == name) || self.parameters.contains(name) { return Err(refuse(&value.span, "a `gen fn` names each of its locals once")); }
                            self.slotted.push((name.clone(), told, *mutable));
                            continue;
                        }
                    };
                    // A generator of numbers is a record of numbers: kept between steps as they are.
                    let generator = matches!(ty, Type::Named(n, args) if args.is_empty() && super::library::contains(&self.results, &format!("#generator {n}")));
                    // The local starts as a generator made by its function (`default`), so that name must
                    // still mean the function here (review: a parameter `count` hid `gen fn count`).
                    if generator && let Type::Named(n, _) = ty && let Some(Some(Type::Named(function, _))) = super::library::get(&self.results, &format!("#generator {n}"))
                        && (self.parameters.contains(function) || self.locals.iter().any(|(l, _)| l == function)) {
                        return Err(refuse(&value.span, &format!("`{function}` here names a parameter or local, not the generator function that makes this `{n}`: rename it")));
                    }
                    if self.locals.iter().any(|(n, _)| n == name) || self.slotted.iter().any(|(n, _, _)| n == name) || self.parameters.contains(name) { return Err(refuse(&value.span, "a `gen fn` names each of its locals once")); }
                    // Anything else is kept where it is held between steps, by what checking the
                    // body finds there (`slot`).
                    if !scalar(ty) && !generator { self.slotted.push((name.clone(), ty.clone(), *mutable)); continue; }
                    self.locals.push((name.clone(), ty.clone()));
                }
                Statement::If { yes, no, .. } if yields(statement) => { self.collect(yes)?; self.collect(no)?; }
                Statement::While { body, .. } if yields(statement) => self.collect(body)?,
                Statement::Match { arms, .. } if yields(statement) => for arm in arms { self.collect(&arm.body)?; },
                // `for i in a..b:` keeps its counter and its end between steps.
                Statement::For { end: Some(Expr { kind: Expression::Unary("..=", _), .. }), start, .. } if yields(statement) => {
                    return Err(refuse(&start.span, "a `gen fn` counts with `a..b`, not `a..=b`: write `a..b + 1` when `b` is below the largest U64"));
                }
                Statement::For { index: None, binding, end: Some(_), body, start, .. } if yields(statement) => {
                    if self.locals.iter().any(|(n, _)| n == binding) || self.parameters.contains(binding) { return Err(refuse(&start.span, "a `gen fn` names each of its locals once")); }
                    let u64 = Type::Named("U64".into(), Vec::new());
                    self.locals.push((binding.clone(), u64.clone()));
                    self.locals.push((format!("gen#end{}", start.span.start), u64));
                    self.collect(body)?;
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// The type of a local that neither its binding nor its value shows: what checking the body
    /// found (one not found is in scope at no place a step begins, so never kept). The stand-in
    /// has an owner in its place, so that no copy is made of it.
    fn told(&self, name: &str) -> Type {
        self.types.get(name).cloned().unwrap_or_else(|| Type::Named("Box".into(), vec![Type::Named("U64".into(), Vec::new())]))
    }
    /// The names a binding that is not a plain `let` binds, each with its type where it is
    /// written or shown by a record's declaration or a typed local or parameter, and whether it
    /// is `mut`. `None` for any other statement.
    fn destructured(&self, statement: &Statement) -> Option<Vec<(String, Option<Type>, bool)>> {
        let split = |name: &str| match name.strip_prefix("mut ") { Some(bare) => (bare.to_string(), true), None => (name.to_string(), false) };
        // The written type of a name the value is: a local of this list's level or a parameter.
        let typed = |value: &Expr| match &value.kind {
            Expression::Name(name) => self.slotted.iter().map(|(n, t, _)| (n, t)).chain(self.locals.iter().map(|(n, t)| (n, t))).chain(self.parameter_types.iter().map(|(n, t)| (n, t)))
                .find(|(n, _)| *n == name).map(|(_, t)| t.clone()),
            _ => None,
        };
        let named = |fields: &[(String, Type)], label: &str| fields.iter().find(|(l, _)| l == label).map(|(_, t)| t.clone());
        Some(match statement {
            Statement::Open { record, names, .. } => {
                let fields = match super::library::get(&self.results, &format!("{RECORD}{record}")) { Some(Some(Type::Record(fields))) if fields.len() == names.len() => Some(fields.clone()), _ => None };
                names.iter().enumerate().map(|(index, name)| { let (name, mutable) = split(name); (name, fields.as_ref().map(|f| f[index].1.clone()), mutable) }).collect()
            }
            Statement::Guard { value, variant, binding, ty, .. } => {
                let (name, mutable) = split(binding);
                let shown = ty.clone().or_else(|| match (typed(value), variant.as_str()) {
                    (Some(Type::Named(sum, arguments)), "Some") if sum == "Option" && arguments.len() == 1 => Some(arguments[0].clone()),
                    (Some(Type::Named(sum, arguments)), "Ok") if sum == "Result" && arguments.len() == 2 => Some(arguments[0].clone()),
                    (Some(Type::Named(sum, arguments)), "Err") if sum == "Result" && arguments.len() == 2 => Some(arguments[1].clone()),
                    _ => None,
                });
                vec![(name, shown, mutable)]
            }
            Statement::OpenFields { fields, value, mutable, ty } => {
                let whole = match ty.clone().or_else(|| typed(value)) { Some(Type::Record(fields)) => Some(fields), _ => None };
                fields.iter().map(|(label, name)| (name.clone(), whole.as_ref().and_then(|w| named(w, label)), *mutable)).collect()
            }
            Statement::Choose { mutable, name, ty, .. } => vec![(name.clone(), ty.clone(), *mutable)],
            _ => return None,
        })
    }

    /// The statements as states; returns the state that starts them. `next` is where they
    /// go after, and `exits` where `break` and `continue` of the loop around them go.
    fn sequence(&mut self, statements: Vec<Statement>, next: u64, exits: Option<(u64, u64)>) -> Result<u64, Diagnostic> {
        // Runs of statements with no `yield` stay as they are, one state each; a statement
        // with a `yield` is cut. Built from the end, so each part knows where it goes next.
        // Each part begins at the place marked before its first statement (`MARK`).
        let mut parts: Vec<(bool, Option<u32>, Vec<Statement>)> = Vec::new();
        let mut place = None;
        for statement in statements {
            if let Some(mark) = marked(&statement) { place = Some(mark); continue; }
            let cut = yields(&statement);
            match parts.last_mut() { Some((false, _, run)) if !cut && !self.pins.any() => run.push(statement), _ => parts.push((cut, place, vec![statement])) }
        }
        let mut at = next;
        for (cut, entry, run) in parts.into_iter().rev() {
            at = if cut { self.cut(run.into_iter().next().expect("one statement"), at, exits, entry)? } else {
                let mut body = Vec::new();
                for statement in run { body.extend(self.plain(statement, exits, false)?); }
                if !(self.slots && leaves(&body)) { body.extend(self.jump(at)); }
                self.block_at(body, entry)
            };
        }
        Ok(at)
    }

    /// Hand out `value`: save the locals, resume at `next`. `place`: where the `yield` is.
    fn handing(&mut self, value: Expr, next: u64, place: Option<u32>) -> Vec<Statement> {
        // An item that borrows the heap contents of what the generator owns is kept beside its
        // owners while the caller has it, and read out of there: it borrows the generator, so
        // the next step, which may dispose of an owner, waits for it. That step begins in a
        // state of its own, where the item ends.
        if let Some(after) = place.map(|mark| mark + 1).filter(|after| self.lent_items.contains(after)) {
            let ended = self.jump(next);
            let pause = self.block_at(ended, Some(after));
            let mut body = vec![Statement::Bind { mutable: false, name: ITEM.into(), ty: Some(self.element.clone()), value, proof: None }];
            body.extend(self.save());
            body.extend(self.exit(pause));
            body.push(self.set(self.field(STOPPED), self.expr(Expression::Integer(pause))));
            body.push(Statement::Yield { name: format!("{LEND}{pause}"), value: self.expr(Expression::Integer(0)) });
            return body;
        }
        let mut body = vec![Statement::Bind { mutable: false, name: VALUE.into(), ty: Some(self.element.clone()), value, proof: None }];
        if let Some(after) = place.map(|mark| mark + 1).filter(|after| self.pins.direct.contains(after)) {
            body.push(Statement::Yield { name: format!("{DIRECT}{after}"), value: self.expr(Expression::Integer(0)) });
        }
        body.extend(self.save());
        body.extend(self.exit(next));
        body.push(self.set(self.field(STOPPED), self.expr(Expression::Integer(next))));
        body.push(Statement::Return(Some(self.expr(Expression::Call(Box::new(self.name("Some")), vec![self.name(VALUE)]))), 0..0));
        body
    }
    /// A `match` arm whose body yields: its statements before the first cut, and a leading
    /// `yield`, run in the arm; the rest are states.
    fn arm(&mut self, mut body: Vec<Statement>, bound: &[String], next: u64, exits: Option<(u64, u64)>) -> Result<Vec<Statement>, Diagnostic> {
        let mut out = Vec::new();
        let mut place = None;
        let binds = |statements: &[Statement]| { let text = format!("{statements:?}"); bound.iter().any(|n| text.contains(&format!("Name({n:?})"))) };
        let split = self.pins.any() && !body.iter().position(yields).is_some_and(|at| binds(&body[at..]));
        while !body.is_empty() && !yields(&body[0]) {
            if split && !binds(&body) { break; }
            let statement = body.remove(0);
            if let Some(mark) = marked(&statement) { place = Some(mark); continue; }
            out.extend(self.plain(statement, exits, false)?);
        }
        if body.is_empty() { if !(self.slots && leaves(&out)) { out.extend(self.jump(next)); } return Ok(out); }
        // With a local kept in its place, what does not name what the arm bound is for states.
        if split { let at = self.sequence(body, next, exits)?; out.extend(self.jump(at)); return Ok(out); }
        let first = body.remove(0);
        // `if *item % 2 == 0: yield *item`: an `if` whose branches each start with their
        // `yield` (or yield nothing) is decided, and its leading `yield` handed out, here in the
        // arm, where the arm's binding is; what follows each `yield` is a state of its own,
        // as is the rest of the arm, and does not name the binding.
        let leading = |branch: &Vec<Statement>| branch.iter().find(|s| marked(s).is_none()).is_some_and(|s| matches!(s, Statement::Yield { name, .. } if name == YIELD));
        if let Statement::If { condition, yes, no } = &first
            && [yes, no].iter().all(|branch| branch.iter().all(|s| marked(s).is_some()) || leading(branch) || !branch.iter().any(yields)) {
            let (condition, yes, no) = (condition.clone(), yes.clone(), no.clone());
            let mut tails = format!("{body:?}");
            for branch in [&yes, &no] {
                let skip = if leading(branch) { branch.iter().position(|s| marked(s).is_none()).map_or(0, |at| at + 1) } else { 0 };
                tails.push_str(&format!("{:?}", &branch[skip..]));
            }
            if let Some(name) = bound.iter().find(|n| tails.contains(&format!("Name({n:?})"))) {
                return Err(refuse(&self.span, &format!("`{name}` is bound by a `match` arm and is not kept past the arm's first `yield`: copy it into a local with its type first")));
            }
            let after = self.sequence(body, next, exits)?;
            let branch = |this: &mut Self, mut branch: Vec<Statement>| -> Result<Vec<Statement>, Diagnostic> {
                match leading(&branch) {
                    true => {
                        let mut place = None;
                        while let Some(mark) = marked(&branch[0]) { place = Some(mark); branch.remove(0); }
                        let Statement::Yield { value, .. } = branch.remove(0) else { unreachable!() };
                        let rest = this.sequence(branch, after, exits)?;
                        Ok(this.handing(value, rest, place))
                    }
                    false => { let at = this.sequence(branch, after, exits)?; Ok(this.jump(at)) }
                }
            };
            let yes = branch(self, yes)?;
            let no = branch(self, no)?;
            out.push(Statement::If { condition, yes, no });
            return Ok(out);
        }
        // An `if` that yields is a state of its own, but its condition is evaluated here in the
        // arm: one that names what the arm bound (`if *item == wanted: yield i`) is kept in a
        // Bool local first.
        let first = match first {
            Statement::If { condition, yes, no } if bound.iter().any(|n| format!("{condition:?}").contains(&format!("Name({n:?})"))) => {
                let name = format!("gen#cond{}", self.locals.len());
                let ty = Type::Named("Bool".into(), Vec::new());
                self.locals.push((name.clone(), ty.clone()));
                let span = condition.span.clone();
                out.extend(self.plain(Statement::Bind { mutable: true, name: name.clone(), ty: Some(ty), value: condition, proof: None }, exits, false)?);
                Statement::If { condition: Expr { kind: Expression::Name(name), span }, yes, no }
            }
            other => other,
        };
        // What the arm bound lives in the arm only: a use past its first step is refused here,
        // by name (a use the parser cannot tell from a shadowing binding is refused too).
        let rest = format!("{body:?}");
        let later = if matches!(first, Statement::Yield { .. }) { rest } else { format!("{first:?}{rest}") };
        if let Some(name) = bound.iter().find(|n| later.contains(&format!("Name({n:?})"))) {
            return Err(refuse(&self.span, &format!("`{name}` is bound by a `match` arm and is not kept past the arm's first `yield`: copy it into a local with its type first")));
        }
        let after = self.sequence(body, next, exits)?;
        match first {
            Statement::Yield { value, .. } => out.extend(self.handing(value, after, place)),
            other => { let at = self.cut(other, after, exits, place)?; out.extend(self.jump(at)); }
        }
        Ok(out)
    }

    fn cut(&mut self, statement: Statement, next: u64, exits: Option<(u64, u64)>, entry: Option<u32>) -> Result<u64, Diagnostic> {
        Ok(match statement {
            Statement::Yield { value, .. } => { let body = self.handing(value, next, entry); self.block_at(body, entry) }
            // Each arm runs where its binding is in scope: its first steps, up to and with a
            // leading `yield`, sit in the arm itself; a binding is not kept past that.
            Statement::Match { value, arms } => {
                let mut kept = Vec::new();
                for mut arm in arms {
                    let names: Vec<String> = arm.binding.iter().chain(&arm.open).cloned().collect();
                    arm.body = self.arm(std::mem::take(&mut arm.body), &names, next, exits)?;
                    kept.push(arm);
                }
                self.block_at(vec![Statement::Match { value, arms: kept }], entry)
            }
            Statement::If { condition, yes, no } => {
                let yes = self.sequence(yes, next, exits)?;
                let no = self.sequence(no, next, exits)?;
                let test = Statement::If { condition, yes: self.jump(yes), no: self.jump(no) };
                self.block_at(vec![test], entry)
            }
            Statement::While { condition, invariants, body } => {
                if !invariants.is_empty() { return Err(refuse(&self.span, "a loop of a `gen fn` that yields states no invariants yet")); }
                // The head is made first so the body can go back to it. A loop's body leaves
                // what it found, so the head begins where the loop does.
                let head = self.block_at(Vec::new(), entry);
                self.again.insert(head, marks(&body));
                let start = self.sequence(body, head, Some((next, head)))?;
                self.blocks[head as usize] = vec![Statement::If { condition, yes: self.jump(start), no: self.jump(next) }];
                head
            }
            Statement::For { index: None, binding, start, end: Some(end), invariants, body } => {
                if !invariants.is_empty() { return Err(refuse(&self.span, "a loop of a `gen fn` that yields states no invariants yet")); }
                // Counter and end (evaluated once, as `for` does) are locals; `continue` goes to
                // the step that moves the counter on, `break` past the loop.
                let end_name = format!("gen#end{}", start.span.start);
                let head = self.block_at(Vec::new(), entry);
                let step = self.block_at(Vec::new(), entry);
                let inside = marks(&body);
                self.again.insert(head, inside.clone());
                self.again.insert(step, inside);
                let first = self.sequence(body, step, Some((next, step)))?;
                let below = self.expr(Expression::Binary("<", Box::new(self.name(&binding)), Box::new(self.name(&end_name))));
                self.blocks[head as usize] = vec![Statement::If { condition: below, yes: self.jump(first), no: self.jump(next) }];
                let mut moved = vec![Statement::Assign { target: self.name(&binding), operation: "+=", value: self.expr(Expression::Integer(1)) }];
                moved.extend(self.jump(head));
                self.blocks[step as usize] = moved;
                let mut begin = vec![self.set(self.name(&binding), start), self.set(self.name(&end_name), end)];
                begin.extend(self.jump(head));
                self.block_at(begin, entry)
            }
            Statement::For { .. } => return Err(refuse(&self.span, "a `yield` inside a `for` over a container is not supported yet: count with `for i in a..b` or `while`")),
            Statement::Guard { .. } | Statement::Choose { .. } => return Err(refuse(&self.span, "a `yield` inside a `let ... else` or a value `match` is not supported yet: use a `match` statement")),
            _ => return Err(refuse(&self.span, "a `yield` is allowed only in the body of a `gen fn`, in `while` and `if`")),
        })
    }

    /// A statement with no `yield`: as written, except that its bindings at the level being
    /// cut are the record's locals (`scoped`: inside a branch, whose bindings end with it),
    /// and its ways out of the generator or of a loop being cut are jumps. A loop kept as it
    /// is keeps its own `break` and `continue` (`inner`).
    fn plain(&mut self, statement: Statement, exits: Option<(u64, u64)>, scoped: bool) -> Result<Vec<Statement>, Diagnostic> {
        Ok(match statement {
            Statement::Yield { name, .. } if name.starts_with(MARK) => Vec::new(),
            // A slotted local is bound in the step where it is made, as written.
            Statement::Bind { ref name, .. } if !scoped && (name == "_" || self.slotted.iter().any(|(n, _, _)| n == name)) => vec![statement],
            // One of the record's locals (`collect`): its binding is an assignment.
            Statement::Bind { name, value, .. } if !scoped => vec![self.set(self.name(&name), value)],
            Statement::Return(None, _) => self.ended(),
            Statement::Return(Some(value), _) => return Err(refuse(&value.span, "a `gen fn` ends with `return` and no value; it hands out values with `yield`")),
            // Not inside a loop of its own: these leave a loop that was cut into states.
            Statement::Break(_) => match exits { Some((after, _)) => self.jump(after), None => return Err(refuse(&self.span, "`break` outside a loop")) },
            Statement::Continue(_) => match exits { Some((_, head)) => self.jump(head), None => return Err(refuse(&self.span, "`continue` outside a loop")) },
            Statement::If { condition, yes, no } => {
                let mut kept = Vec::new();
                for s in yes { kept.extend(self.plain(s, exits, true)?); }
                let yes = kept;
                let mut kept = Vec::new();
                for s in no { kept.extend(self.plain(s, exits, true)?); }
                vec![Statement::If { condition, yes, no: kept }]
            }
            Statement::While { condition, invariants, body } => {
                let mut kept = Vec::new();
                for s in body { kept.extend(self.inner(s)?); }
                vec![Statement::While { condition, invariants, body: kept }]
            }
            Statement::Match { value, arms } => {
                let mut changed = Vec::new();
                for mut arm in arms {
                    let mut kept = Vec::new();
                    for s in std::mem::take(&mut arm.body) { kept.extend(self.plain(s, exits, true)?); }
                    arm.body = kept;
                    changed.push(arm);
                }
                vec![Statement::Match { value, arms: changed }]
            }
            // Statements with bodies of their own scope: their `break`, `continue` and `return`
            // are translated like an `if` branch's (an adversarial review found them copied
            // through, aimed at the generator's own loop).
            Statement::Guard { value, variant, binding, ty, mut failure } => {
                let mut kept = Vec::new();
                for s in std::mem::take(&mut failure.body) { kept.extend(self.plain(s, exits, true)?); }
                failure.body = kept;
                vec![Statement::Guard { value, variant, binding, ty, failure }]
            }
            Statement::Using { mutable, name, ty, value, body } => {
                let mut kept = Vec::new();
                for s in body { kept.extend(self.plain(s, exits, true)?); }
                vec![Statement::Using { mutable, name, ty, value, body: kept }]
            }
            Statement::Block(body) => {
                let mut kept = Vec::new();
                for s in body { kept.extend(self.plain(s, exits, true)?); }
                vec![Statement::Block(kept)]
            }
            Statement::Choose { mutable, name, ty, inner } => {
                let mut translated = self.plain(*inner, exits, true)?;
                let [inner] = <[Statement; 1]>::try_from(std::mem::take(&mut translated)).map_err(|_| refuse(&self.span, "a value `if` or `match` of a `gen fn` is one statement"))?;
                // A binding the value names is the record's local when it is at the cut level.
                vec![Statement::Choose { mutable, name, ty, inner: Box::new(inner) }]
            }
            // A `for` is a loop of its own: its `break` and `continue` stay.
            Statement::For { .. } => self.inner(statement)?,
            other => vec![other],
        })
    }

    /// A statement inside a loop that is kept as it is: its own `break` and `continue` stay;
    /// a `return` still ends the generator.
    fn inner(&mut self, statement: Statement) -> Result<Vec<Statement>, Diagnostic> {
        Ok(match statement {
            Statement::Return(None, _) => self.ended(),
            Statement::Return(Some(value), _) => return Err(refuse(&value.span, "a `gen fn` ends with `return` and no value; it hands out values with `yield`")),
            Statement::If { condition, yes, no } => {
                let mut y = Vec::new(); for s in yes { y.extend(self.inner(s)?); }
                let mut n = Vec::new(); for s in no { n.extend(self.inner(s)?); }
                vec![Statement::If { condition, yes: y, no: n }]
            }
            Statement::While { condition, invariants, body } => {
                let mut kept = Vec::new(); for s in body { kept.extend(self.inner(s)?); }
                vec![Statement::While { condition, invariants, body: kept }]
            }
            // The generator's `return` is a real `return` (`finish`), not a jump, so it is the
            // same at any depth: every body is translated alike, and the statement's own
            // `break` and `continue` are untouched.
            Statement::Match { value, arms } => {
                let mut changed = Vec::new();
                for mut arm in arms {
                    let mut kept = Vec::new(); for s in std::mem::take(&mut arm.body) { kept.extend(self.inner(s)?); }
                    arm.body = kept;
                    changed.push(arm);
                }
                vec![Statement::Match { value, arms: changed }]
            }
            Statement::For { index, binding, start, end, invariants, body } => {
                let mut kept = Vec::new(); for s in body { kept.extend(self.inner(s)?); }
                vec![Statement::For { index, binding, start, end, invariants, body: kept }]
            }
            Statement::Guard { value, variant, binding, ty, mut failure } => {
                let mut kept = Vec::new(); for s in std::mem::take(&mut failure.body) { kept.extend(self.inner(s)?); }
                failure.body = kept;
                vec![Statement::Guard { value, variant, binding, ty, failure }]
            }
            Statement::Using { mutable, name, ty, value, body } => {
                let mut kept = Vec::new(); for s in body { kept.extend(self.inner(s)?); }
                vec![Statement::Using { mutable, name, ty, value, body: kept }]
            }
            Statement::Block(body) => {
                let mut kept = Vec::new(); for s in body { kept.extend(self.inner(s)?); }
                vec![Statement::Block(kept)]
            }
            Statement::Choose { mutable, name, ty, inner } => {
                let mut translated = self.inner(*inner)?;
                let [inner] = <[Statement; 1]>::try_from(std::mem::take(&mut translated)).map_err(|_| refuse(&self.span, "a value `if` or `match` of a `gen fn` is one statement"))?;
                vec![Statement::Choose { mutable, name, ty, inner: Box::new(inner) }]
            }
            other => { if returns(&other) { return Err(refuse(&self.span, "a `return` inside this statement of a `gen fn` is not supported yet")); } vec![other] }
        })
    }
}

/// Whether statements of a step end by leaving it on every path: a jump to another state or the
/// generator's end, a `break` or `continue` of a loop kept as it is, or a trap. Where the
/// slotted locals are kept, nothing follows them: a jump after one would put back again what
/// the first put back (review of the lowering: `break` in a `match` arm put an owner back
/// twice, "use of a moved value"). A generator of numbers keeps the jump, never run, and the
/// code it was made into.
fn leaves(statements: &[Statement]) -> bool {
    match statements.last() {
        Some(Statement::Continue(_) | Statement::Break(_) | Statement::Return(..) | Statement::Unreachable(_)) => true,
        Some(Statement::If { yes, no, .. }) => leaves(yes) && leaves(no),
        Some(Statement::Match { arms, .. }) => !arms.is_empty() && arms.iter().all(|arm| leaves(&arm.body)),
        Some(Statement::Block(body)) => leaves(body),
        _ => false,
    }
}

fn returns(statement: &Statement) -> bool {
    let any = |body: &[Statement]| body.iter().any(returns);
    match statement {
        Statement::Return(_, _) => true,
        Statement::If { yes, no, .. } => any(yes) || any(no),
        Statement::While { body, .. } | Statement::For { body, .. } | Statement::Using { body, .. } | Statement::Block(body) => any(body),
        Statement::Match { arms, .. } => arms.iter().any(|arm| any(&arm.body)),
        Statement::Guard { failure, .. } => any(&failure.body),
        Statement::Choose { inner, .. } => returns(inner),
        _ => false,
    }
}

/// The record's field names in order: parameters, locals, then the state.
/// The field a slotted local is kept in (`KEPT`): a name no program writes, so only the
/// lowering reads and writes it.
fn kept_field(local: &str) -> String { format!("{KEPT}{local}") }

fn fields_names(parameters: &[(String, Type)], locals: &[(String, Type)]) -> Vec<String> {
    parameters.iter().chain(locals).map(|(n, _)| n.clone()).chain([STOPPED.to_string()]).collect()
}

/// `for item in container:` with a `yield` in it, as a loop the generator already keeps
/// between steps: an index local, `match container.at(index)`, `item` as the arm's binding
/// (so copied into a typed local before a `yield` that it must outlive), and `break` on
/// `Err`. The index moves on before the body, so `continue` takes the next element. The
/// container is a name, read again at each step; the checker asks it for `Walk` (`WALKED_AT`).
/// `generators`: the locals that hold a generator of numbers (`let mut numbers = fibonacci(n)`),
/// stepped by their `next` rather than walked by position.
/// `sources`: the parameters whose type is a type parameter bounded `Iterator`
/// (`source: I`): the generator holds the sequence, and each is stepped in the record, where
/// it stays: `(*self).source.next()`.
fn containers(statements: Vec<Statement>, span: &Range<usize>, generators: &std::collections::BTreeSet<String>, sources: &std::collections::BTreeSet<String>) -> Result<Vec<Statement>, Diagnostic> {
    let mut out = Vec::with_capacity(statements.len());
    for statement in statements {
        let statement = match statement {
            // A sequence the generator holds is stepped in the record whether or not the loop yields.
            Statement::For { index, binding, start, end: None, invariants, body } if contains_yield(&body) || matches!(&start.kind, Expression::Name(n) if sources.contains(n)) => {
                if !invariants.is_empty() { return Err(refuse(span, "a loop of a `gen fn` that yields states no invariants yet")); }
                // Read again at each step: a name, a field of one (`self.items`), or `*name`.
                fn place(e: &Expr) -> bool { match &e.kind { Expression::Name(_) => true, Expression::Field(inner, _) => place(inner), Expression::Unary("*", inner) => matches!(inner.kind, Expression::Name(_)), _ => false } }
                // `&c` and `&mut c` lend the container anew at each step, for the element alone.
                let (method, start) = match start {
                    Expr { kind: Expression::Unary("&mut", inner), .. } => (WALKED_AT_MUT, *inner),
                    Expr { kind: Expression::Unary("&", inner), .. } => (WALKED_AT, *inner),
                    start => (WALKED_AT, start),
                };
                if !place(&start) { return Err(refuse(&start.span, "a `for` with a `yield` in a `gen fn` walks a container by its name or a field of one: bind it first")); }
                let at = format!("gen#at{}", start.span.start);
                let e = |kind: Expression| Expr { kind, span: start.span.clone() };
                let u64 = Type::Named("U64".into(), Vec::new());
                // A generator held in a local is stepped where it is: `name.next()`.
                let held = matches!(&start.kind, Expression::Name(n) if sources.contains(n));
                let stepped = held || matches!(&start.kind, Expression::Name(n) if generators.contains(n));
                let walked = if held { let Expression::Name(n) = &start.kind else { unreachable!() }; e(Expression::Field(Box::new(e(Expression::Unary("*", Box::new(e(Expression::Name("self".into())))))), n.clone())) } else { start.clone() };
                if stepped && index.is_some() { return Err(refuse(&start.span, "`for index, item in` walks a container; a generator gives items only")); }
                let call = if stepped {
                    e(Expression::Call(Box::new(e(Expression::Field(Box::new(walked), "next".into()))), Vec::new()))
                } else { e(Expression::Call(Box::new(e(Expression::Field(Box::new(start.clone()), method.into()))), vec![e(Expression::Name(at.clone()))])) };
                // `for index, item in`: the index is a local the generator keeps, the position
                // before it moves on.
                let mut found = index.map(|index| Statement::Bind { mutable: false, name: index, ty: Some(u64.clone()), value: e(Expression::Name(at.clone())), proof: None }).into_iter().collect::<Vec<_>>();
                if !stepped { found.push(Statement::Assign { target: e(Expression::Name(at.clone())), operation: "+=", value: e(Expression::Integer(1)) }); }
                found.extend(containers(body, span, generators, sources)?);
                let arms = if stepped { vec![
                    MatchArm { variant: "Some".into(), binding: Some(binding), body: found, nested: None, open: Vec::new() },
                    MatchArm { variant: "None".into(), binding: None, body: vec![Statement::Break(0..0)], nested: None, open: Vec::new() },
                ] } else { vec![
                    MatchArm { variant: "Ok".into(), binding: Some(binding), body: found, nested: None, open: Vec::new() },
                    MatchArm { variant: "Err".into(), binding: Some(format!("gen#code{}", start.span.start)), body: vec![Statement::Break(0..0)], nested: None, open: Vec::new() },
                ] };
                if !stepped { out.push(Statement::Bind { mutable: true, name: at, ty: Some(u64), value: e(Expression::Integer(0)), proof: None }); }
                Statement::While { condition: e(Expression::Bool(true)), invariants: Vec::new(), body: vec![Statement::Match { value: call, arms }] }
            }
            Statement::If { condition, yes, no } => Statement::If { condition, yes: containers(yes, span, generators, sources)?, no: containers(no, span, generators, sources)? },
            Statement::While { condition, invariants, body } => Statement::While { condition, invariants, body: containers(body, span, generators, sources)? },
            Statement::For { index, binding, start, end, invariants, body } => Statement::For { index, binding, start, end, invariants, body: containers(body, span, generators, sources)? },
            Statement::Block(body) => Statement::Block(containers(body, span, generators, sources)?),
            Statement::Match { value, arms } => Statement::Match { value, arms: arms.into_iter().map(|mut arm| { arm.body = containers(std::mem::take(&mut arm.body), span, generators, sources)?; Ok(arm) }).collect::<Result<_, Diagnostic>>()? },
            other => other,
        };
        out.push(statement);
    }
    Ok(out)
}

/// Whether a value of a type as written may hold a reference into what a generator holds:
/// a reference, a type with lifetimes, or a named type this cannot see into. A number, a
/// Bool, and a value of one of the generator's type parameters may not.
/// Whether the body makes a reference into the generator's own record: `&arr[0]` of a
/// parameter taken by value or of a local, or a method called on a parameter taken by value
/// that is not a number (review of stage 2, `gz1`). Such an item lives no longer than the step
/// that made it, so the generator lends (Own and Inner of `self`), as one that holds an owner
/// does.
fn points_in(f: &Function) -> bool {
    let reference = |name: &str| f.parameters.iter().any(|(n, t)| n == name && matches!(t, Type::Borrow { .. }));
    let by_value = |name: &str| f.parameters.iter().any(|(n, t)| n == name && !matches!(t, Type::Borrow { .. }) && !scalar(t));
    fn root(e: &Expr) -> Option<&str> {
        match &e.kind {
            Expression::Name(n) => Some(n),
            Expression::Field(e, _) | Expression::Index(e, _) => root(e),
            _ => None,
        }
    }
    let mut found = false;
    let mut body = f.body.clone();
    for statement in &mut body {
        statement.visit_exprs_mut(&mut |e: &mut Expr| {
            match &e.kind {
                Expression::Unary("&", inner) => if root(inner).is_some_and(|n| !reference(n)) { found = true; },
                Expression::Call(callee, _) => if let Expression::Field(receiver, _) = &callee.kind && root(receiver).is_some_and(by_value) { found = true; },
                _ => {}
            }
            found
        });
    }
    found
}
fn may_lend(t: &Type, generics: &[String]) -> bool {
    match t {
        Type::Unit => false,
        Type::Borrow { .. } | Type::Slice(_) | Type::Lifetime(_) => true,
        Type::Named(name, arguments) if arguments.is_empty() => !scalar(t) && !generics.iter().any(|g| g == name || name.split('.').next() == Some(g.as_str())),
        Type::Named(name, arguments) => matches!(name.as_str(), "Option" | "Result") && arguments.iter().any(|a| may_lend(a, generics)) || !matches!(name.as_str(), "Option" | "Result"),
        Type::Array { element, .. } => may_lend(element, generics),
        Type::Record(fields) => fields.iter().any(|(_, t)| may_lend(t, generics)),
        Type::Union(variants) => variants.iter().any(|(_, t)| t.as_ref().is_some_and(|t| may_lend(t, generics))),
    }
}

/// Names each lifetime a parameter's type leaves out, after the parameter (`'slot`).
fn name_lifetimes(ty: &mut Type, parameter: &str, names: &mut Vec<String>) {
    // A generator method's receiver is held as `self#held` (parser.rs).
    let parameter = parameter.split('#').next().unwrap_or(parameter);
    let mut fresh = || {
        let name = (0..).map(|k| if k == 0 { format!("'{parameter}") } else { format!("'{parameter}{k}") }).find(|n| !names.contains(n)).expect("one unused");
        names.push(name.clone());
        name
    };
    match ty {
        Type::Borrow { inner, lifetime, .. } => {
            if lifetime.as_ref().is_none_or(|l| l == "'_") { *lifetime = Some(fresh()); }
            name_lifetimes(inner, parameter, names);
        }
        Type::Lifetime(l) => if l == "'_" { *l = fresh(); },
        Type::Named(_, arguments) => for t in arguments { name_lifetimes(t, parameter, names); },
        Type::Array { element: t, .. } | Type::Slice(t) => name_lifetimes(t, parameter, names),
        Type::Record(fields) => for (_, t) in fields { name_lifetimes(t, parameter, names); },
        Type::Union(variants) => for t in variants.iter_mut().filter_map(|(_, t)| t.as_mut()) { name_lifetimes(t, parameter, names); },
        Type::Unit => {}
    }
}

/// The declarations a `gen fn` becomes: its record, the function that builds one, and the
/// record's impls: `Iterator`, whose `next` is the body, and `finish` when it holds an owner.
pub(crate) fn desugar(mut f: Function, span: Range<usize>, record: String, results: &std::collections::BTreeMap<String, Option<Type>>, lowering: Lowering) -> Result<Desugared, Diagnostic> {
    if !f.requires.is_empty() || !f.ensures.is_empty() { return Err(refuse(&span, "a `gen fn` states no contract yet")); }
    // A generator is stepped many times; the brand of an opening is given once, to one call.
    if f.bounds.iter().flatten().any(|b| b == "Fresh") { return Err(refuse(&span, "a `gen fn` makes no new numbering: a `Fresh` type parameter belongs to a function opened once by `with`")); }
    // The record keeps the arguments between steps: numbers, Bools, references and slices. With a
    // reference, the record is a view that keeps the loan while the generator is in use
    // (docs/design-references-to-views.md, step 2). A `&mut` stays in the record, as in any
    // field: a step lends it on from there, so what it yields out of it borrows the generator.
    let unique = |ty: &Type| matches!(ty, Type::Borrow { mutable: true, .. });
    // A step may write one parameter's reference through another (`*slot = x` of `slot: &mut &'a
    // T` and `x: &'a T`). The record then has the lifetimes the parameters name, and a fresh one
    // for each reference written without, so its fields say what their parameters did. Any other
    // generator's record has one lifetime, which is all its items and its callers ask about.
    let as_written = f.parameters.clone();
    let mut lifetimes = Lifetimes::default();
    if !f.lifetimes.names.is_empty() && f.parameters.iter().any(|(_, ty)| matches!(ty, Type::Borrow { mutable: true, inner, .. } if may_lend(inner, &f.generics))) {
        lifetimes = Lifetimes { inherited: 0, ..f.lifetimes.clone() };
        for (name, ty) in &mut f.parameters { name_lifetimes(ty, name, &mut lifetimes.names); }
    }
    // Owners may be handed in (`gen fn serve(socket: Socket, buffer: Vec<U8>)`): the generator
    // holds them, its steps borrow them, and `finish` hands them back, one as itself and several
    // as an anonymous record of them (docs/wasm-generators.md).
    // A parameter whose type is a type parameter without `Any` (`x: T`) is copied into each
    // step, as generic code copies any such value: a reference or a view given for a
    // type parameter is then the step's own, with no reference to it made.
    let copied = |ty: &Type| matches!(ty, Type::Named(n, a) if a.is_empty() && f.generics.iter().zip(&f.any).any(|(g, any)| g == n && !*any));
    let owned: Vec<(String, Type)> = f.parameters.iter().filter(|(_, ty)| !scalar(ty) && !matches!(ty, Type::Borrow { .. }) && !copied(ty)).cloned().collect();
    // `-> Iter<U64>` (the book's spelling) is `-> U64`: what each step yields.
    if let Type::Named(name, arguments) = &f.result && name == "Iter" && arguments.len() == 1 { f.result = arguments[0].clone(); }
    // What it yields: any value. The generated `next` is checked like any code, so a record
    // holding an owner is moved out, and a reference is one the body may hand out: into what a
    // `&` parameter points at, or (below) into an owner the generator holds, never to a local.
    let element = f.result.clone();
    // `yield x` of a parameter the generator holds would move it out from under the steps.
    fn yielded<'a>(statements: &'a [Statement], owned: &[(String, Type)]) -> Option<&'a Expr> {
        statements.iter().find_map(|statement| match statement {
            Statement::Yield { name, value } if name == YIELD => matches!(&value.kind, Expression::Name(n) if owned.iter().any(|(o, _)| o == n)).then_some(value),
            Statement::If { yes, no, .. } => yielded(yes, owned).or_else(|| yielded(no, owned)),
            Statement::While { body, .. } | Statement::For { body, .. } | Statement::Using { body, .. } | Statement::Block(body) => yielded(body, owned),
            Statement::Match { arms, .. } => arms.iter().find_map(|arm| yielded(&arm.body, owned)),
            _ => None,
        })
    }
    if !matches!(element, Type::Borrow { .. } | Type::Slice(_)) && let Some(value) = yielded(&f.body, &owned) {
        let Expression::Name(name) = &value.kind else { unreachable!() };
        let ty = owned.iter().find(|(o, _)| o == name).map(|(_, ty)| ty.render()).unwrap_or_default();
        let generic = f.generics.contains(&ty);
        let how = if generic { format!("; or declare `{ty}` without `Any`, and `{name}` is copied into each step") } else { String::new() };
        return Err(Diagnostic::new("W0401", if value.span == (0..0) { span.clone() } else { value.span.clone() }, format!("a `gen fn` holds `{name}`, which may own something, and its steps borrow it: it is not yielded by value. Yield a reference to it (`-> &{ty}` with `yield {name}`), and `finish()` hands `{name}` back{how}")));
    }
    let mut f = f;
    // Locals that hold a generator of numbers: bound from a call of its function, or typed so.
    let generator_of = |ty: &Type| stepped_generator(ty, results);
    let mut generators = std::collections::BTreeSet::new();
    fn bound(statements: &[Statement], out: &mut Vec<(String, Option<Type>, Expr)>) {
        for statement in statements {
            match statement {
                Statement::Bind { name, ty, value, .. } => out.push((name.clone(), ty.clone(), value.clone())),
                Statement::If { yes, no, .. } => { bound(yes, out); bound(no, out); }
                Statement::While { body, .. } | Statement::For { body, .. } | Statement::Using { body, .. } | Statement::Block(body) => bound(body, out),
                Statement::Match { arms, .. } => for arm in arms { bound(&arm.body, out); },
                _ => {}
            }
        }
    }
    let mut bindings = Vec::new();
    bound(&f.body, &mut bindings);
    for (name, ty, value) in bindings {
        let made = match (&ty, &value.kind) {
            (Some(ty), _) => generator_of(ty),
            (None, Expression::Call(callee, _)) => matches!(&callee.kind, Expression::Name(fun) if made_by(fun, results).is_some_and(|t| generator_of(&t))),
            _ => false,
        };
        if made { generators.insert(name); }
    }
    scoped(&f.body, &generators)?;
    // A sequence the generator holds (`source: I`, `I: Iterator`) is stepped by `for` where it
    // is kept, and named nowhere else: a step has no second way to it.
    let iterator = |ty: &Type| matches!(ty, Type::Named(n, a) if a.is_empty() && f.generics.iter().position(|g| g == n).is_some_and(|i| f.bounds[i].iter().any(|b| b == "Iterator" || b.starts_with("Iterator<"))));
    let mut sources = std::collections::BTreeSet::new();
    fn stepped(statements: &[Statement], name: &str) -> usize {
        statements.iter().map(|statement| match statement {
            Statement::For { start, end: None, body, .. } => usize::from(matches!(&start.kind, Expression::Name(n) if n == name)) + stepped(body, name),
            Statement::If { yes, no, .. } => stepped(yes, name) + stepped(no, name),
            Statement::While { body, .. } | Statement::For { body, .. } | Statement::Using { body, .. } | Statement::Block(body) => stepped(body, name),
            Statement::Match { arms, .. } => arms.iter().map(|arm| stepped(&arm.body, name)).sum(),
            Statement::Guard { failure, .. } => stepped(&failure.body, name),
            _ => 0,
        }).sum()
    }
    for (name, ty) in &f.parameters {
        if !iterator(ty) { continue; }
        let loops = stepped(&f.body, name);
        if loops == 0 { continue; }
        let mut named = 0;
        for statement in &f.body { statement.clone().visit_exprs_mut(&mut |e| { if matches!(&e.kind, Expression::Name(n) if n == name) { named += 1; } false }); }
        if named > loops { return Err(refuse(&span, &format!("`{name}` is a sequence this `gen fn` steps with `for`, so it is named nowhere else: the generator keeps it between steps"))); }
        sources.insert(name.clone());
    }
    // What an arm binds is kept as a local is where a later step names it (`arms`).
    let whole = arms::bound(containers(std::mem::take(&mut f.body), &span, &generators, &sources)?, &f.parameters);
    f.body = arms::folded(whole.clone());
    let mut flat = Flattener { span: span.clone(), blocks: Vec::new(), locals: Vec::new(), parameters: f.parameters.iter().map(|(n, _)| n.clone()).collect(), parameter_types: f.parameters.clone(), results: results.clone(), element: f.result.clone(), slotted: Vec::new(), entries: Vec::new(), slots: false, types: match &lowering { Lowering::Checked(found, _) => found.types.clone(), Lowering::Plan => Default::default() },
        lent_items: match &lowering { Lowering::Checked(found, _) => found.facts.iter().filter(|(_, f)| f.iter().any(|(n, _)| n == ITEM)).map(|(at, _)| *at).collect(), Lowering::Plan => Default::default() }, again: Default::default(), pins: Pins::default(), kept: Vec::new() };
    // State 0 is the finished one's stand-in: every path that ends goes there.
    let finished = flat.finish();
    let done = flat.block(finished);
    flat.collect(&f.body)?;
    let pointing = points_in(&f);
    // A local that is not a number or a Bool is kept where the checked body holds it: with
    // nothing checked yet, the parser writes a stand-in (`Lowering::Plan`) and the generator
    // is lowered again once its body is checked (`Lowering::Checked`).
    // (So is one that hands out a reference to a number it keeps, `yield &count`.)
    let lent = |value: &Expr| {
        let mut found = false;
        value.clone().visit_mut(&mut |e| { found |= matches!(&e.kind, Expression::Unary("&", inner) if matches!(&inner.kind, Expression::Name(n) if flat.locals.iter().any(|(l, _)| l == n))); false });
        found
    };
    let mut lends_number = false;
    if flat.slotted.is_empty() { rewrite(f.body.clone(), &mut |statement| { if let Statement::Yield { name, value } = &statement && name == YIELD { lends_number |= lent(value); } vec![statement] }); }
    let deferred = !flat.slotted.is_empty() || lends_number;
    let mut whole = whole;
    let body = match &lowering {
        Lowering::Checked(_, first) if deferred => { let mut next = *first; whole = mark(whole, &mut next); arms::folded(whole.clone()) }
        _ => std::mem::take(&mut f.body),
    };
    flat.slots = deferred && matches!(lowering, Lowering::Checked(..));
    // Cut once to learn where its steps begin, and again where something is kept in its place.
    let uncut = (flat.slots && matches!(&lowering, Lowering::Checked(found, _) if !found.inline.is_empty())).then(|| (whole, flat.locals.clone(), flat.blocks.len()));
    let mut start = flat.sequence(body, done, None)?;
    if let (Some((body, locals, blocks)), Lowering::Checked(found, _)) = (uncut, &lowering) {
        let held: Vec<String> = owned.iter().map(|(n, _)| n.clone()).filter(|n| !sources.contains(n)).collect();
        if Pins::read(found, &flat.entries.iter().flatten().copied().collect(), &held).any() {
            // Each statement is a state of its own then, so a step may begin at any place.
            let pins = Pins::read(found, &marks(&body).into_iter().collect(), &held);
            for (name, mutable) in arms::names(&body) {
                if !flat.slotted.iter().any(|(n, _, _)| *n == name) { let ty = flat.told(&name); flat.slotted.push((name, ty, mutable)); }
            }
            (flat.locals, flat.again) = (locals, Default::default());
            flat.blocks.truncate(blocks);
            flat.entries.truncate(blocks);
            flat.lent_items.retain(|at| !pins.direct.contains(at));
            // A number kept in its place is kept as any other value is. (One a `for` counts with
            // is the loop's.)
            for (name, ty) in flat.locals.clone().into_iter().filter(|(n, _)| pins.placed(n)) {
                if flat.entries.is_empty() || counts(&body, &name) { return Err(refuse(&span, &format!("`{name}` is a `for`'s counter, which the loop changes, and a reference to it is kept past a `yield`: copy it into a `let` and borrow that"))); }
                flat.slotted.push((name, ty, true));
            }
            flat.locals.retain(|(n, _)| !pins.placed(n));
            flat.pins = pins;
            start = flat.sequence(body, done, None)?;
        }
    }
    let stand_in = deferred && matches!(lowering, Lowering::Plan);
    // The slotted locals kept in the record, each an `Option` of its type.
    // The stand-in's record has a field for each with its type written, so it is a copy, or an
    // owner, as the record lowered from the checked body will be (review of the lowering: a
    // stand-in of numbers was held as a copy by another generator's body, and the record lowered
    // later holds an owner).
    // A parameter whose heap contents a kept local borrows is kept beside it, as an owner local is.
    let held: Vec<(String, Type)> = match &lowering {
        Lowering::Checked(found, _) => owned.iter().filter(|(n, _)| !sources.contains(n) && !flat.pins.placed(n) && found.dependents.values().flatten().any(|(_, o)| o.as_ref() == Some(n))).cloned().collect(),
        Lowering::Plan => Vec::new(),
    };
    let Slots { kept, homes } = match &lowering {
        Lowering::Checked(found, _) if deferred => flat.slot(found, &record, f.module, &f.generics, &held)?,
        Lowering::Plan if deferred => Slots { kept: flat.slotted.iter().filter(|(_, ty, _)| plain_field(ty)).map(|(n, ty, _)| (n.clone(), ty.clone())).collect(), homes: Vec::new() },
        _ => Slots::default(),
    };
    let in_slot = |n: &str| held.iter().any(|(h, _)| h == n);
    // next: load, then go round the states.
    let mut body = vec![Statement::Bind { mutable: true, name: STATE.into(), ty: Some(Type::Named("U64".into(), Vec::new())), value: flat.field(STOPPED), proof: None }];
    // The `&mut` fields last: lending one lends all of `*self` as a caller, and the proof model,
    // see it, so nothing else is read while it is in use.
    let (mut reads, mut lends_on) = (Vec::new(), Vec::new());
    for (name, ty) in &as_written {
        // A sequence stepped where it is kept.
        if sources.contains(name) || in_slot(name) { continue; }
        // An owner stays in the record; a step borrows it. So does a `&mut`.
        let (ty, value) = if unique(ty) {
            (ty.clone(), flat.expr(Expression::Unary("&mut", Box::new(flat.expr(Expression::Unary("*", Box::new(flat.field(name))))))))
        } else if owned.iter().any(|(n, _)| n == name) {
            (Type::borrow(false, ty.clone()), flat.expr(Expression::Unary("&", Box::new(flat.field(name)))))
        } else { (ty.clone(), flat.field(name)) };
        let bound = if unique(&ty) { &mut lends_on } else { &mut reads };
        bound.push(Statement::Bind { mutable: false, name: name.clone(), ty: Some(ty), value, proof: None });
    }
    body.extend(reads);
    for (name, ty) in &flat.locals {
        body.push(Statement::Bind { mutable: true, name: name.clone(), ty: Some(ty.clone()), value: flat.field(name), proof: None });
    }
    body.extend(lends_on);
    let mut turn = Vec::new();
    for (state, block) in flat.blocks.iter().enumerate() {
        let test = flat.expr(Expression::Binary("==", Box::new(flat.name(STATE)), Box::new(flat.expr(Expression::Integer(state as u64)))));
        turn.push(Statement::If { condition: test, yes: block.clone(), no: Vec::new() });
    }
    turn.extend(flat.finish());
    body.push(Statement::While { condition: flat.expr(Expression::Bool(true)), invariants: Vec::new(), body: turn });
    body.extend(flat.finish());
    // The stand-in steps nowhere: it is never run, only checked beside the body as written.
    if stand_in { body = vec![Statement::Return(Some(flat.name("None")), 0..0)]; }
    let named = |n: &str| Type::Named(n.to_owned(), Vec::new());
    // A generic `gen fn` makes a generic record: `Neighbors<G>` for `gen fn neighbors<G: Brand>`.
    let this = Type::Named(record.clone(), lifetimes.names.iter().map(|l| Type::Lifetime(l.clone())).chain(f.generics.iter().map(|g| named(g))).collect());
    // A reference yielded by a generator that holds an owner may point into that owner, which
    // is in the record `self` points at: the item borrows `self` (docs/wasm-references.md), and
    // so does any item of one that holds an owner. With no owner held, what it hands out points
    // where its `&` arguments do and never at the generator, whose own fields are numbers: an
    // item outlives the next step. The checker holds the body and callers to it.
    // Such a generator lends from itself: its items may borrow the generator, so it is a
    // `LendingIterator`, not an `Iterator`, whose items outlive the step (LIFETIMES-DESIGN §5.1).
    // Only a reference, or a value of a type that may hold one, can point into what it holds:
    // a value of one of its type parameters was given to it, not made of its owners.
    let lends = may_lend(&element, &f.generics) && (!flat.lent_items.is_empty() || !flat.pins.direct.is_empty() || !owned.is_empty() || pointing || f.parameters.iter().any(|(_, ty)| unique(ty)));
    let made = Made::Step { lent: lends };
    let next = Function {
        predicates: Vec::new(), const_fn: false, derived: false, name: "next".into(), generics: Vec::new(), inherited: 0, any: Vec::new(), bounds: Vec::new(), required: false, module: f.module, public: f.public, sealed: false, pure: false, nopanic: None, tailrec: None, span: f.span.clone(),
        suspends: false, excludes: 0, callback_effects: Vec::new(), nosuspend: Vec::new(), quiet: Vec::new(), defaults: vec![None],
        parameters: vec![("self".into(), Type::borrow(true, this.clone()))],
        result: Type::Named("Option".into(), vec![element.clone()]), body, requires: Vec::new(), tail_invariants: Vec::new(), ensures: Vec::new(), keeps: Vec::new(), projections: Vec::new(),
        lifetimes: Lifetimes { inherited: lifetimes.names.len(), ..lifetimes.clone() }, made: Some(made),
    };
    // A record that keeps an owner beside what borrows its heap contents has no `Discard`: it is
    // disposed of field by field, what borrows before what it borrows (check/statements.rs).
    let kept_records = std::mem::take(&mut flat.kept);
    // The record: arguments, locals, the slotted locals kept, and where it stopped. A slotted
    // local's field holds it while the generator stops where it is held, and nothing otherwise,
    // so a generator dropped between steps disposes of exactly those. They are listed last bound
    // first, the order the end of a scope disposes of them in.
    let mut locals: Vec<(String, Type)> = if stand_in { Vec::new() } else { flat.locals.clone() };
    locals.extend(kept.iter().rev().map(|(n, ty)| (kept_field(n), Type::Named("Option".into(), vec![ty.clone()]))));
    let stay: Vec<(String, Type)> = f.parameters.iter().filter(|(n, _)| !in_slot(n)).cloned().collect();
    let mut fields: Vec<(String, Type)> = stay.clone();
    fields.extend(locals.iter().cloned());
    fields.push((STOPPED.into(), named("U64")));
    let mut values: Vec<Expr> = stay.iter().map(|(n, _)| if owned.iter().any(|(o, _)| o == n) { flat.expr(Expression::Unary("move", Box::new(flat.name(n)))) } else { flat.name(n) }).collect();
    let numbers = if stand_in { 0 } else { flat.locals.len() };
    values.extend(flat.locals.iter().take(numbers).map(|(_, ty)| default(ty, &span, results)));
    // The state a generator starts in begins with each parameter kept in a slot, on its own.
    values.extend(kept.iter().rev().map(|(n, _)| match n.strip_prefix(HELD) {
        Some(parameter) => flat.expr(Expression::Call(Box::new(flat.name("Some")), vec![flat.expr(Expression::Unary("move", Box::new(flat.name(parameter))))])),
        None => flat.name("None"),
    }));
    values.push(flat.expr(Expression::Integer(if stand_in { 0 } else { start })));
    let build = flat.expr(Expression::Call(Box::new(flat.name(&record)), values));
    let field_names = fields_names(&stay, &locals);
    let (generics, any, bounds, nosuspend) = (f.generics.clone(), f.any.clone(), f.bounds.clone(), f.nosuspend.clone());
    if !lifetimes.names.is_empty() { f.lifetimes.names = lifetimes.names.clone(); }
    let constructor = Function { body: vec![Statement::Return(Some(build), 0..0)], result: this.clone(), ..f };
    let declaration = Declaration::Record { name: record.clone(), lifetimes: lifetimes.names.clone(), generics: generics.clone(), fields, invariants: Vec::new(), conditions: Vec::new(), sealed: true, module: constructor.module, span: if lifetimes.names.is_empty() { 0..0 } else { span.clone() } };
    // `finish(self)`: the generator, done with or not, hands back the owner it was given.
    let mut impls = vec![Declaration::Impl { predicates: constructor.predicates.clone(), generics: generics.clone(), lifetimes: lifetimes.clone(), any: any.clone(), bounds: bounds.clone(), nosuspend: nosuspend.clone(), implements: Some((if lends { "LendingIterator" } else { "Iterator" }).into()), trait_arguments: Vec::new(), target: this.clone(),
        output_lifetimes: Vec::new(), outputs: vec![("Item".into(), element, span.clone())], methods: vec![(next.clone(), span.clone())], span: span.clone() }];
    // A generic generator whose owners are all of its type parameters' types (`source: I`) is
    // discarded when they are: its record is opened and each goes as its scope ends. One
    // that holds an owner of a written type has `finish` alone, as before: whether that type
    // has a `Discard` is not known here.
    let held = |ty: &Type| matches!(ty, Type::Named(n, a) if a.is_empty() && generics.iter().zip(&any).any(|(g, any)| g == n && *any));
    // Opened, a slotted local's field ends by the variant it holds: one still held is
    // disposed of where its scope ends, last bound first.
    let ending = |apart: &[Home]| -> Vec<Statement> { kept.iter().rev().filter(|(n, _)| !apart.iter().any(|h| h.slot == *n)).map(|(n, _)| Statement::Match { value: flat.name(&format!("gen#{}", kept_field(n))), arms: vec![
        // A kept record (`owner#n`) is bound by its owner's name: a name with `#` in it is left
        // to the code that made it, and nothing disposes of it where its scope ends.
        MatchArm { variant: "Some".into(), binding: Some(n.trim_start_matches(HELD).split('#').next().unwrap_or(n).to_string()), body: Vec::new(), nested: None, open: Vec::new() },
        MatchArm { variant: "None".into(), binding: None, body: Vec::new(), nested: None, open: Vec::new() },
    ] }).collect() };
    // One that was given no owner has nothing to hand back, and is discarded so too: a
    // consumer that ends a sequence (`evens(9).count()`) asks for `Discard`.
    // One that never moves is disposed of where it is, field by field, and hands nothing back: a
    // value is not taken out of it.
    let stays = !flat.pins.owners.is_empty();
    if !stays && owned.iter().all(|(_, ty)| held(ty)) {
        let names: Vec<String> = field_names.iter().map(|n| if owned.iter().any(|(o, _)| o == n) { n.clone() } else { format!("gen#{n}") }).collect();
        let bounds: Vec<Vec<String>> = bounds.iter().zip(&any).map(|(bounds, any)| if *any && !bounds.iter().any(|b| b == "Discard") { bounds.iter().cloned().chain(["Discard".to_string()]).collect() } else { bounds.clone() }).collect();
        let discard = Function {
            predicates: Vec::new(), const_fn: false, derived: false, name: "discard".into(), parameters: vec![("self".into(), this.clone())], result: Type::Unit,
            body: [Statement::Open { record: record.clone(), names, value: flat.expr(Expression::Unary("move", Box::new(flat.name("self")))) }].into_iter().chain(ending(&[])).collect(),
            defaults: vec![None], keeps: Vec::new(), made: None,
            ..next.clone()
        };
        impls.push(Declaration::Impl { predicates: constructor.predicates.clone(), generics: generics.clone(), lifetimes: lifetimes.clone(), any: any.clone(), bounds, nosuspend: nosuspend.clone(), implements: Some("Discard".into()), trait_arguments: Vec::new(), target: this.clone(), output_lifetimes: Vec::new(), outputs: Vec::new(), methods: vec![(discard, span.clone())], span: span.clone() });
    }
    if !stays && !owned.is_empty() {
        let names: Vec<String> = field_names.into_iter().map(|n| if owned.iter().any(|(o, _)| *o == n) { n } else { format!("gen#{n}") }).collect();
        let moved = |name: &str| flat.expr(Expression::Unary("move", Box::new(flat.name(&if in_slot(name) { format!("{HELD}{name}") } else { name.to_string() }))));
        let (result, value) = match owned.as_slice() {
            [(owner, ty)] => (ty.clone(), moved(owner)),
            several => (Type::Record(several.to_vec()), flat.expr(Expression::Record(several.iter().map(|(n, _)| (n.clone(), moved(n))).collect()))),
        };
        let mut body = vec![Statement::Open { record: record.clone(), names, value: flat.expr(Expression::Unary("move", Box::new(flat.name("self")))) }];
        // A parameter kept in a slot is taken out of the one the state it stopped in has it in.
        let gone = |variant: &str| MatchArm { variant: variant.into(), binding: None, body: vec![Statement::Unreachable(Site { span: span.clone(), why: Why::Lowered })], nested: None, open: Vec::new() };
        for (states, homes) in &homes {
            let is = |state: &u64| flat.expr(Expression::Binary("==", Box::new(flat.name(&format!("gen#{STOPPED}"))), Box::new(flat.expr(Expression::Integer(*state)))));
            let test = states[1..].iter().fold(is(&states[0]), |all, state| flat.expr(Expression::Binary("||", Box::new(all), Box::new(is(state)))));
            let mut yes = Vec::new();
            for home in homes {
                let binding = match &home.opened { Some(_) => format!("gen#got#{}", home.slot), None => home.slot.clone() };
                yes.push(Statement::Guard { value: flat.name(&format!("gen#{}", kept_field(&home.slot))), variant: "Some".into(), binding: binding.clone(), ty: None, failure: gone("None") });
                if let Some((record, names)) = &home.opened { yes.push(Statement::Open { record: record.clone(), names: names.clone(), value: flat.expr(Expression::Unary("move", Box::new(flat.name(&binding)))) }); }
            }
            yes.extend(ending(homes));
            yes.push(Statement::Return(Some(value.clone()), 0..0));
            body.push(Statement::If { condition: test, yes, no: Vec::new() });
        }
        if homes.is_empty() { body.extend(ending(&[])); body.push(Statement::Return(Some(value), 0..0)); } else { body.push(Statement::Unreachable(Site { span: span.clone(), why: Why::Lowered })); }
        let finish = Function {
            predicates: Vec::new(), const_fn: false, derived: false, name: "finish".into(), parameters: vec![("self".into(), this.clone())], result,
            body,
            defaults: vec![None], keeps: Vec::new(), made: None,
            ..next
        };
        impls.push(Declaration::Impl { predicates: constructor.predicates.clone(), generics, lifetimes: lifetimes.clone(), any, bounds, nosuspend, implements: None, trait_arguments: Vec::new(), target: this, output_lifetimes: Vec::new(), outputs: Vec::new(), methods: vec![(finish, span.clone())], span: span.clone() });
    }
    Ok(Desugared { record: declaration, constructor, impls, deferred: stand_in, kept: kept_records, stays })
}

/// Whether a slotted local's type, as written, is a field of the stand-in record: one that holds
/// no reference and names no associated type (`I.Item`), so a record holds it wherever the local
/// may be. Only whether the record is a copy follows from these fields; the rest are left out.
fn plain_field(ty: &Type) -> bool {
    match ty {
        Type::Unit | Type::Borrow { .. } | Type::Slice(_) | Type::Lifetime(_) => false,
        Type::Named(name, arguments) => !name.contains('.') && arguments.iter().all(plain_field),
        Type::Array { element, .. } => plain_field(element),
        Type::Record(fields) => fields.iter().all(|(_, t)| plain_field(t)),
        Type::Union(variants) => variants.iter().all(|(_, t)| t.as_ref().is_none_or(plain_field)),
    }
}

/// How `desugar` lowers a generator: as the parser reads it, or with what checking its body
/// found (`GeneratorFacts`), the places in it numbered from the given one.
pub(crate) enum Lowering<'a> { Plan, Checked(&'a GeneratorFound, u32) }
/// A generator's declarations: its record, the function that makes one, and the record's impls.
/// `deferred`: these are stand-ins, written again once the body is checked. `kept`: the records
/// that keep an owner beside what borrows its heap contents (`Flattener::slot`).
/// `stays`: the record points into itself, so it is `!Move` (`pinned`).
pub(crate) struct Desugared { pub record: Declaration, pub constructor: Function, pub impls: Vec<Declaration>, pub deferred: bool, pub kept: Vec<Declaration>, pub stays: bool }

/// The statement at a place a step may begin (`MARK`), and its number.
fn marked(statement: &Statement) -> Option<u32> {
    match statement { Statement::Yield { name, .. } => name.strip_prefix(MARK)?.parse().ok(), _ => None }
}
/// Whether a `for` in these statements counts with `name`.
fn counts(statements: &[Statement], name: &str) -> bool {
    let mut found = false;
    rewrite(statements.to_vec(), &mut |statement| { found |= matches!(&statement, Statement::For { binding, end: Some(_), .. } if binding == name); vec![statement] });
    found
}
/// Every place marked in these statements.
fn marks(statements: &[Statement]) -> Vec<u32> {
    let mut out = Vec::new();
    rewrite(statements.to_vec(), &mut |statement| { out.extend(marked(&statement)); vec![statement] });
    out
}
/// The body with each place a step may begin marked, numbered from `next`: before each
/// statement of a list that is cut into states, which is the body and the bodies of the
/// statements in it that yield (`sequence`). The checked body and the lowering number them alike.
fn mark(statements: Vec<Statement>, next: &mut u32) -> Vec<Statement> {
    let mut out = Vec::with_capacity(statements.len() * 2);
    for statement in statements {
        out.push(Statement::Yield { name: format!("{MARK}{next}"), value: Expr { kind: Expression::Integer(0), span: 0..0 } });
        // A `yield` has the next number too, for the place just after it (`STEP`).
        *next += if matches!(&statement, Statement::Yield { name, .. } if name == YIELD) { 2 } else { 1 };
        let statement = if !yields(&statement) { statement } else {
            match statement {
                Statement::If { condition, yes, no } => { let yes = mark(yes, next); let no = mark(no, next); Statement::If { condition, yes, no } }
                Statement::While { condition, invariants, body } => Statement::While { condition, invariants, body: mark(body, next) },
                Statement::For { index, binding, start, end, invariants, body } => Statement::For { index, binding, start, end, invariants, body: mark(body, next) },
                Statement::Match { value, arms } => Statement::Match { value, arms: arms.into_iter().map(|mut arm| { arm.body = mark(std::mem::take(&mut arm.body), next); arm }).collect() },
                other => other,
            }
        };
        out.push(statement);
    }
    out
}
/// Each statement as `each` gives it, inside every body too.
fn rewrite(statements: Vec<Statement>, each: &mut dyn FnMut(Statement) -> Vec<Statement>) -> Vec<Statement> {
    let mut out = Vec::with_capacity(statements.len());
    for statement in statements {
        let statement = match statement {
            Statement::If { condition, yes, no } => Statement::If { condition, yes: rewrite(yes, each), no: rewrite(no, each) },
            Statement::While { condition, invariants, body } => Statement::While { condition, invariants, body: rewrite(body, each) },
            Statement::For { index, binding, start, end, invariants, body } => Statement::For { index, binding, start, end, invariants, body: rewrite(body, each) },
            Statement::Match { value, arms } => Statement::Match { value, arms: arms.into_iter().map(|mut arm| { arm.body = rewrite(std::mem::take(&mut arm.body), each); arm }).collect() },
            Statement::Guard { value, variant, binding, ty, mut failure } => { failure.body = rewrite(std::mem::take(&mut failure.body), each); Statement::Guard { value, variant, binding, ty, failure } }
            Statement::Using { mutable, name, ty, value, body } => Statement::Using { mutable, name, ty, value, body: rewrite(body, each) },
            Statement::Block(body) => Statement::Block(rewrite(body, each)),
            Statement::Choose { mutable, name, ty, inner } => {
                let mut inner = rewrite(vec![*inner], each);
                if inner.len() != 1 { out.extend(inner); continue; }
                Statement::Choose { mutable, name, ty, inner: Box::new(inner.remove(0)) }
            }
            other => other,
        };
        out.extend(each(statement));
    }
    out
}

impl Flattener {
    /// With what checking the body found at each place a step begins: the slotted locals the
    /// record keeps (those held where some step begins; a copied one only where a step that
    /// begins with it in scope names it), and the code that keeps them. A step takes each one
    /// it begins with out of its field into a local, and wherever it leaves for another state,
    /// puts back the ones that state begins with; any other it still holds is disposed of
    /// where the step ends, as the end of its scope would.
    ///
    /// Owners of a `StableDeref` type, and the kept locals that borrow their heap contents where
    /// a step begins (`dependents`), are kept together, in a record whose borrowing fields name
    /// `'self.owner` (OWNERSHIP-DESIGN §8, case 2): one record for each set of them some step
    /// begins with, and a field `Option` of it. Two owners one local borrows are in one record,
    /// as is an owner that borrows another. Taking it apart gives the borrowers their loans on
    /// the owners again; building it is the literal check/standing.rs allows only where every
    /// loan on an owner is on its heap contents and every holder of one goes into the record;
    /// and it is disposed of borrowers first.
    ///
    /// `held`: the parameters given by value whose heap contents something kept borrows. The
    /// generator has each until `finish` hands it back, so every state begins with it, the
    /// finished one too.
    fn slot(&mut self, found: &GeneratorFound, record: &str, module: u32, generics: &[String], held: &[(String, Type)]) -> Result<Slots, Diagnostic> {
        let held_name = |n: &str| format!("{HELD}{n}");
        let mut slotted: Vec<(String, Type, bool)> = held.iter().map(|(n, ty)| (held_name(n), ty.clone(), false)).collect();
        slotted.extend(self.slotted.iter().cloned());
        let items = !self.lent_items.is_empty();
        if items { slotted.push((ITEM.into(), self.element.clone(), false)); }
        // The locals kept in their place, and what borrows them, are kept as `in_place` says.
        let mut pins = std::mem::take(&mut self.pins);
        pins.sort(found, &(0..self.blocks.len()).map(|state| self.begins(state)).collect::<Vec<_>>());
        let placed: Vec<(String, Type, bool)> = slotted.iter().filter(|(n, _, _)| pins.keeps(n)).cloned().collect();
        let in_place = self.in_place(&pins, &placed, found)?;
        slotted.retain(|(n, _, _)| !pins.keeps(n));
        let at = |entry: Option<u32>| -> Vec<(String, Kept)> {
            let mut out: Vec<(String, Kept)> = held.iter().map(|(n, _)| (held_name(n), Kept::Held)).collect();
            out.extend(entry.and_then(|mark| found.facts.get(&mark)).into_iter().flatten().filter(|(n, _)| slotted.iter().any(|(s, _, _)| s == n) && !(n == ITEM && entry.is_some_and(|mark| pins.direct.contains(&mark)))).cloned());
            out
        };
        // Each local that borrows an owner's heap contents at a place, that owner, and whether
        // it borrows from outside the generator too.
        let owner_name = |o: &String| if held.iter().any(|(h, _)| h == o) { held_name(o) } else { o.clone() };
        let borrows = |entry: Option<u32>| -> Vec<(String, Option<String>)> {
            entry.filter(|mark| !pins.direct.contains(mark)).and_then(|mark| found.dependents.get(&mark)).into_iter().flatten().filter(|(d, _)| !pins.keeps(d)).map(|(d, o)| (d.clone(), o.as_ref().map(owner_name))).collect()
        };
        let named_in = |block: &[Statement]| {
            let mut named = std::collections::BTreeSet::new();
            for statement in block { statement.clone().visit_exprs_mut(&mut |e| { if let Expression::Name(n) = &e.kind { named.insert(n.clone()); } false }); }
            named
        };
        let mut kept: std::collections::BTreeSet<String> = held.iter().map(|(n, _)| held_name(n)).chain(items.then(|| ITEM.to_string())).collect();
        for (index, block) in self.blocks.iter().enumerate() {
            let here = at(self.entries[index]);
            let named = named_in(block);
            for (name, state) in here {
                if matches!(state, Kept::Held | Kept::Lending | Kept::Maybe) || state == Kept::Copied && named.contains(&name) { kept.insert(name); }
            }
        }
        let copies: std::collections::BTreeSet<String> = found.facts.values().flatten().filter(|(_, state)| *state == Kept::Copied).map(|(n, _)| n.clone()).collect();
        let everywhere: Vec<(String, String)> = found.dependents.values().flatten().filter_map(|(d, o)| Some((d.clone(), owner_name(o.as_ref()?)))).collect();
        // Every local that borrows an owner's heap contents where some step begins. A copy that
        // does is carried only where it does, or is given a new value: anywhere else the checked
        // body found it no longer in use.
        let borrowing: std::collections::BTreeSet<String> = everywhere.iter().map(|(d, _)| d.clone()).collect();
        let heap_copies: std::collections::BTreeSet<String> = borrowing.iter().filter(|d| copies.contains(*d)).cloned().collect();
        let mut groups: Vec<Vec<Shape>> = Vec::with_capacity(self.blocks.len());
        let mut begins: Vec<Vec<(String, Type, bool)>> = Vec::with_capacity(self.blocks.len());
        // What holds a `&mut` and ends by doing nothing is carried only where it is read again: it
        // stands for a loan, which is over after its last use.
        let leaves: Vec<_> = self.blocks.iter().map(|block| pinned::leaves_for(block).0).collect();
        let live = if found.unique.is_empty() { vec![Default::default(); self.blocks.len()] } else {
            let (bound, named): (Vec<_>, Vec<_>) = self.blocks.iter().map(|block| (pinned::binds(block), pinned::named(block))).unzip();
            pinned::live(&leaves, &named.iter().zip(&bound).map(|(named, bound)| named - bound).collect::<Vec<_>>(), &bound)
        };
        for index in 0..self.blocks.len() {
            let here = at(self.entries[index]);
            let told = borrows(self.entries[index]);
            let mut pairs: Vec<(String, String)> = told.iter().filter_map(|(d, o)| Some((d.clone(), o.clone()?)))
                .filter(|(d, o)| kept.contains(d) && kept.contains(o) && here.iter().any(|(n, state)| n == d && *state != Kept::Gone)).collect();
            // A `let mut` copy that borrows an owner's heap contents elsewhere, here in scope and
            // given a new value before it is read (so holding no loan): carried beside the owners
            // it borrows elsewhere that are held here, where the step names it.
            let named = named_in(&self.blocks[index]);
            let fresh: Vec<String> = slotted.iter().map(|(d, _, _)| d).filter(|d| heap_copies.contains(*d) && kept.contains(*d) && named.contains(*d) && !pairs.iter().any(|(e, _)| e == *d)).cloned().collect();
            for d in fresh {
                if !here.iter().any(|(n, state)| *n == d && *state == Kept::Copied) { continue; }
                for (e, owner) in &everywhere {
                    if *e == d && kept.contains(owner) && here.iter().any(|(n, state)| n == owner && matches!(state, Kept::Held | Kept::Lending)) && !pairs.contains(&(d.clone(), owner.clone())) { pairs.push((d.clone(), owner.clone())); }
                }
            }
            if let Some((name, _)) = here.iter().find(|(n, state)| *state == Kept::Maybe && kept.contains(n)) {
                return Err(refuse(&self.span, &format!("`{name}` is moved away on some paths to a place this generator may stop and kept on others: it is kept in the generator between steps only where every path holds it. Move it on every path, or on none")));
            }
            // The sets that borrow from each other: a record for each, owners first.
            let mut left: Vec<String> = slotted.iter().map(|(n, _, _)| n.clone()).filter(|n| pairs.iter().any(|(d, o)| d == n || o == n)).collect();
            let mut shapes = Vec::new();
            while !left.is_empty() {
                let mut set = vec![left[0].clone()];
                while let Some(more) = left.iter().find(|n| !set.contains(n) && pairs.iter().any(|(d, o)| d == *n && set.contains(o) || o == *n && set.contains(d))).cloned() { set.push(more); }
                let mut members: Vec<Member> = Vec::new();
                let mut waiting: Vec<String> = left.iter().filter(|n| set.contains(n)).cloned().collect();
                while !waiting.is_empty() {
                    let ready = waiting.iter().position(|n| pairs.iter().all(|(d, o)| d != n || members.iter().any(|m| m.name == *o)));
                    let Some(ready) = ready else { return Err(refuse(&self.span, &format!("`{}` is kept past a `yield`, and it and what it borrows borrow each other's heap contents", waiting[0]))) };
                    let name = waiting.remove(ready);
                    let mut owners: Vec<String> = pairs.iter().filter(|(d, _)| *d == name).map(|(_, o)| o.clone()).collect();
                    owners.sort(); owners.dedup();
                    let outside = told.iter().any(|(d, o)| *d == name && o.is_none());
                    members.push(Member { name, owners, outside });
                }
                left.retain(|n| !set.contains(n));
                shapes.push(Shape { members });
            }
            begins.push(slotted.iter().filter(|(n, _, _)| kept.contains(n) && (!heap_copies.contains(n) && (!found.unique.contains(n) || live[index].contains(n)) || pairs.iter().any(|(d, _)| d == n)) && here.iter().any(|(a, state)| a == n && matches!(state, Kept::Held | Kept::Copied | Kept::Lending))).cloned().collect());
            groups.push(shapes);
        }
        // A copy is read out of its field and written back; an owner is exchanged, so the
        // field is empty while the step holds it.
        let span = self.span.clone();
        let e = |kind: Expression| Expr { kind, span: span.clone() };
        let name = |n: &str| e(Expression::Name(n.to_owned()));
        let field = |n: &str| e(Expression::Field(Box::new(e(Expression::Unary("*", Box::new(name("self"))))), kept_field(n)));
        let option = |ty: &Type| Type::Named("Option".into(), vec![ty.clone()]);
        let exchange = |local: &str, n: &str| Statement::Expr(e(Expression::Call(Box::new(e(Expression::Field(Box::new(name(MEMORY)), "exchange".into()))),
            vec![e(Expression::Unary("&mut", Box::new(field(n)))), e(Expression::Unary("&mut", Box::new(name(local))))])));
        let never = || vec![Statement::Unreachable(Site { span: span.clone(), why: Why::Lowered })];
        // Those records, named `Record#kept#owner#n` after the first in each, and kept in the
        // field `gen#kept#owner#n`.
        let mut shapes: Vec<Shape> = Vec::new();
        for shape in groups.iter().flatten() { if !shapes.contains(shape) { shapes.push(shape.clone()); } }
        let shape_name = |shape: &Shape| -> String {
            let first = |s: &Shape| s.members[0].name.trim_start_matches(HELD).to_string();
            let number = shapes.iter().filter(|s| first(s) == first(shape)).position(|s| s == shape).unwrap_or(0);
            format!("{}#{number}", first(shape))
        };
        let typed = |n: &str| slotted.iter().find(|(s, _, _)| s == n).map(|(_, t, m)| (t.clone(), *m)).expect("a slotted local");
        let mut records: Vec<(String, Type)> = Vec::new();
        for shape in &shapes {
            let mut fields = Vec::new();
            for member in &shape.members {
                let (ty, _) = typed(&member.name);
                if member.owners.is_empty() { fields.push((member.name.clone(), ty)); continue; }
                let mut lifetime = member.owners.iter().map(|o| format!("'self.{o}")).collect::<Vec<_>>().join("+");
                if member.outside { lifetime.push_str("+'#"); }
                let own = own_lifetimes(&ty, &lifetime, &found.lifetimes);
                // A type of the program's own that borrows through a name this cannot see.
                if own.self_owners().is_empty() {
                    return Err(refuse(&self.span, &format!("`{}` is kept past a `yield` and borrows the heap contents of `{}`, and its type `{}` shows no reference or lifetime the generator could name that in: keep a reference, or a value of a type with a lifetime parameter", member.name, member.owners[0].trim_start_matches(HELD), ty.render())));
                }
                fields.push((member.name.clone(), own));
            }
            let used: Vec<String> = generics.iter().filter(|g| fields.iter().any(|(_, t)| mentions(t, std::slice::from_ref(g)))).cloned().collect();
            let named = format!("{record}{KEPT_RECORD}{}", shape_name(shape));
            self.kept.push(Declaration::Record { name: named.clone(), lifetimes: Vec::new(), generics: used.clone(), fields, invariants: Vec::new(), conditions: Vec::new(), sealed: true, module, span: 0..0 });
            records.push((shape_name(shape), Type::Named(named, used.into_iter().map(|g| Type::Named(g, Vec::new())).collect())));
        }
        let record_of = |shape: &Shape| records.iter().find(|(n, _)| *n == shape_name(shape)).map(|(n, t)| (n.clone(), t.clone())).expect("a kept record");
        // Out of the field: `let mut took = None`, the exchange, and the value it held, which a
        // step begins with only where the checked body holds it there.
        let take = |n: &str, ty: &Type, mutable: bool| -> Vec<Statement> {
            let (took, got) = (format!("gen#took#{n}"), format!("gen#got#{n}"));
            if copies.contains(n) && !found.unique.contains(n) { return vec![
                Statement::Guard { value: field(n), variant: "Some".into(), binding: got.clone(), ty: Some(ty.clone()),
                    failure: MatchArm { variant: "None".into(), binding: None, body: never(), nested: None, open: Vec::new() } },
                Statement::Bind { mutable, name: n.to_owned(), ty: Some(ty.clone()), value: name(&got), proof: None },
            ]; }
            vec![
                Statement::Bind { mutable: true, name: took.clone(), ty: Some(option(ty)), value: name("None"), proof: None },
                exchange(&took, n),
                Statement::Guard { value: name(&took), variant: "Some".into(), binding: got.clone(), ty: Some(ty.clone()),
                    failure: MatchArm { variant: "None".into(), binding: None, body: never(), nested: None, open: Vec::new() } },
                Statement::Bind { mutable, name: n.to_owned(), ty: Some(ty.clone()), value: name(&got), proof: None },
            ]
        };
        // Owners and what borrows them, out of their record's field and taken apart.
        let take_group = |shape: &Shape| -> Vec<Statement> {
            let (slot, ty) = record_of(shape);
            let (took, got) = (format!("gen#took#{slot}"), format!("gen#got#{slot}"));
            let Type::Named(record, _) = &ty else { unreachable!() };
            // A `let mut` reference is taken out under a name of the lowering's and copied into
            // its own: an opening binds a reference only as it is.
            let reference = |n: &String| matches!(typed(n), (Type::Borrow { .. }, true));
            let names = shape.members.iter().map(|m| &m.name).map(|n| if reference(n) { format!("gen#opened#{n}") } else if typed(n).1 { format!("mut {n}") } else { n.clone() }).collect();
            let mut out = vec![
                Statement::Bind { mutable: true, name: took.clone(), ty: Some(option(&ty)), value: name("None"), proof: None },
                exchange(&took, &slot),
                Statement::Guard { value: name(&took), variant: "Some".into(), binding: got.clone(), ty: Some(ty.clone()),
                    failure: MatchArm { variant: "None".into(), binding: None, body: never(), nested: None, open: Vec::new() } },
                Statement::Open { record: record.clone(), names, value: e(Expression::Unary("move", Box::new(name(&got)))) },
            ];
            for n in shape.members.iter().map(|m| &m.name).filter(|n| reference(n)) {
                out.push(Statement::Bind { mutable: true, name: n.clone(), ty: Some(typed(n).0), value: name(&format!("gen#opened#{n}")), proof: None });
            }
            out
        };
        // Back into the field, which is empty there.
        let put_value = |slot: &str, ty: &Type, value: Expr| -> Statement {
            let back = format!("gen#put#{slot}");
            Statement::Block(vec![
                Statement::Bind { mutable: true, name: back.clone(), ty: Some(option(ty)), value: e(Expression::Call(Box::new(name("Some")), vec![value])), proof: None },
                exchange(&back, slot),
                Statement::Match { value: name(&back), arms: vec![
                    MatchArm { variant: "Some".into(), binding: Some(format!("gen#stale#{slot}")), body: never(), nested: None, open: Vec::new() },
                    MatchArm { variant: "None".into(), binding: None, body: vec![Statement::Block(Vec::new())], nested: None, open: Vec::new() },
                ] },
            ])
        };
        let put = |n: &str, ty: &Type| -> Statement {
            if copies.contains(n) || found.unique.contains(n) { return Statement::Assign { target: field(n), operation: "=".into(), value: e(Expression::Call(Box::new(name("Some")), vec![name(n)])) }; }
            put_value(n, ty, name(n))
        };
        // The record built of the owners and what borrows them, moved into its field.
        let put_group = |shape: &Shape| -> Statement {
            let (slot, ty) = record_of(shape);
            let Type::Named(record, _) = &ty else { unreachable!() };
            put_value(&slot, &ty, e(Expression::Call(Box::new(name(record)), shape.members.iter().map(|m| name(&m.name)).collect())))
        };
        let grouped = |index: usize, n: &str| groups[index].iter().any(|s| s.members.iter().any(|m| m.name == n));
        // A local kept on its own where some state begins with it outside a record.
        let mut alone = std::collections::BTreeSet::new();
        for index in 0..self.blocks.len() {
            for (n, _, _) in &begins[index] { if !grouped(index, n) { alone.insert(n.clone()); } }
        }
        for index in 0..self.blocks.len() {
            let mut body = std::mem::take(&mut self.blocks[index]);
            let written = in_place[index].written.clone();
            let target = match body.first_mut() {
                Some(Statement::Assign { target, value, .. }) if !written.is_empty() => {
                    let worked = std::mem::replace(value, Expr { kind: Expression::Name(format!("{AT}value")), span: value.span.clone() });
                    Some((target.clone(), worked))
                }
                _ => None,
            };
            if let Some((_, worked)) = &target { body.insert(0, Statement::Expr(worked.clone())); }
            for name in &in_place[index].read { pinned::read_in_place(&mut body, name, &format!("{AT}{name}")); }
            if let Some((target, _)) = target && let Statement::Expr(value) = body.remove(0) {
                if let Some(Statement::Assign { target: to, .. }) = body.first_mut() { *to = target; }
                body.splice(0..0, [Statement::Bind { mutable: false, name: format!("{AT}value"), ty: None, value, proof: None }].into_iter().chain(written));
            }
            for (name, ty) in &in_place[index].bound { pinned::bound_by_assignment(&mut body, name, ty); }
            let lent: Vec<&(String, Type)> = { let named = named_in(&body); held.iter().filter(|(n, _)| named.contains(n)).collect() };
            let mut body = rewrite(body, &mut |statement| match &statement {
                Statement::Yield { name, .. } if name.starts_with(EXIT) => {
                    let target: usize = name[EXIT.len()..].parse().expect("a state");
                    // What the state it leaves for does not begin with ends here, before the
                    // owners it does begin with are put back: a copy (a reference, a view, a
                    // match's binding), whose loans end (a scope's end, for the checker:
                    // check/statements.rs), and an owner that borrows another's heap contents,
                    // disposed of as its scope's end would, the last bound first. A name not in
                    // scope here is passed over. Only where an owner is kept beside what borrows
                    // it, so the code of any other generator is as it was.
                    let ends = |n: &String| {
                        let receiver = e(Expression::Name(n.clone()));
                        Statement::Dispose { name: n.clone(), call: e(Expression::Call(Box::new(e(Expression::Field(Box::new(receiver), SCOPE_END.into()))), Vec::new())) }
                    };
                    let mut out: Vec<Statement> = if shapes.is_empty() && !pins.any() { Vec::new() } else {
                        copies.iter().filter(|n| !slotted.iter().any(|(s, _, _)| s == *n))
                            .chain(slotted.iter().rev().map(|(n, _, _)| n).filter(|n| copies.contains(*n) || borrowing.contains(*n)))
                            .filter(|n| !pins.keeps(n) && !begins[target].iter().any(|(b, _, _)| b == *n)).map(ends).collect()
                    };
                    out.extend(in_place[index].leaving.get(&target).cloned().unwrap_or_default());
                    out.extend(lent.iter().map(|(n, _)| ends(n)));
                    out.extend(begins[target].iter().filter(|(n, _, _)| !grouped(target, n)).map(|(n, ty, _)| put(n, ty)));
                    out.extend(groups[target].iter().map(&put_group));
                    out
                }
                Statement::Yield { name, .. } if name.starts_with(DIRECT) => Vec::new(),
                Statement::Yield { name: to, .. } if to.starts_with(LEND) => {
                    let target: usize = to[LEND.len()..].parse().expect("a state");
                    let shape = groups[target].iter().find(|s| s.members.iter().any(|m| m.name == ITEM)).expect("the item's record");
                    let (slot, _) = record_of(shape);
                    let held = format!("gen#lent#{slot}");
                    let item = e(Expression::Field(Box::new(name(&held)), ITEM.into()));
                    // A `&mut` is lent on from where it is kept.
                    let (lend, item) = match &typed(ITEM).0 {
                        Type::Borrow { mutable: true, .. } => ("&mut", e(Expression::Unary("&mut", Box::new(e(Expression::Unary("*", Box::new(item))))))),
                        _ => ("&", item),
                    };
                    vec![Statement::Match { value: e(Expression::Unary(lend, Box::new(field(&slot)))), arms: vec![
                        MatchArm { variant: "Some".into(), binding: Some(held), body: vec![Statement::Return(Some(e(Expression::Call(Box::new(name("Some")), vec![item]))), 0..0)], nested: None, open: Vec::new() },
                        MatchArm { variant: "None".into(), binding: None, body: never(), nested: None, open: Vec::new() },
                    ] }]
                }
                _ => vec![statement],
            });
            // The finished state only stands there: what it keeps stays in its fields.
            if index == 0 { self.blocks[0] = body; continue; }
            let mut begin: Vec<Statement> = begins[index].iter().filter(|(n, _, _)| !grouped(index, n)).flat_map(|(n, ty, mutable)| take(n, ty, *mutable)).collect();
            begin.extend(groups[index].iter().flat_map(&take_group));
            begin.extend(in_place[index].begin.iter().cloned());
            for (n, ty) in &lent {
                begin.push(Statement::Bind { mutable: false, name: n.clone(), ty: Some(Type::borrow(false, ty.clone())), value: e(Expression::Unary("&", Box::new(name(&held_name(n))))), proof: None });
            }
            begin.append(&mut body);
            self.blocks[index] = begin;
        }
        // Where `finish` finds each parameter held so, by the state the generator stopped in.
        let mut homes: Vec<(Vec<u64>, Vec<Home>)> = Vec::new();
        if !held.is_empty() {
            for index in 0..self.blocks.len() {
                let mut here: Vec<Home> = held.iter().map(|(n, _)| held_name(n)).filter(|n| !grouped(index, n)).map(|n| Home { slot: n.clone(), opened: None }).collect();
                for shape in groups[index].iter().filter(|s| s.members.iter().any(|m| m.name.starts_with(HELD))) {
                    let (slot, ty) = record_of(shape);
                    let Type::Named(record, _) = ty else { unreachable!() };
                    here.push(Home { slot, opened: Some((record, shape.members.iter().map(|m| m.name.clone()).collect())) });
                }
                // The last step stops in the first state, the finished one; one more says it is done.
                let states: &[u64] = if index == 0 { &[0, DONE] } else { &[index as u64] };
                match homes.iter_mut().find(|(_, h)| *h == here) { Some((known, _)) => known.extend(states), None => homes.push((states.to_vec(), here)) }
            }
        }
        let mut out: Vec<(String, Type)> = slotted.into_iter().filter(|(n, _, _)| alone.contains(n)).map(|(n, ty, _)| (n, ty)).collect();
        out.extend(records);
        // What a local in its place borrows is named in its field's type.
        for (n, ty, _) in placed {
            let Some((_, outside)) = pins.borrowers.get(&n) else { out.push((n, ty)); continue };
            for (slot, owners) in &pins.slots[&n] {
                if owners.is_empty() { out.push((slot.clone(), ty.clone())); continue; }
            let field = |o: &String| if self.parameters.contains(o) { o.clone() } else { kept_field(o) };
            let mut lifetime = owners.iter().map(|o| format!("'self.{}", field(o))).collect::<Vec<_>>().join("+");
            if *outside { lifetime.push_str("+'#"); }
            let own = own_lifetimes(&ty, &lifetime, &found.lifetimes);
            if own.self_owners().is_empty() {
                return Err(refuse(&self.span, &format!("`{n}` is kept past a `yield` and borrows `{}`, and its type `{}` shows no reference or lifetime the generator could name that in: keep a reference, or a value of a type with a lifetime parameter", owners[0], ty.render())));
            }
            out.push((slot.clone(), own));
            }
        }
        self.pins = pins;
        Ok(Slots { kept: out, homes })
    }
}
/// What a generator's record keeps between steps besides its parameters and numbers: each slot's
/// name and type (`Flattener::slot`), and where each parameter that is kept in one is, per set of
/// states.
#[derive(Default)]
struct Slots { kept: Vec<(String, Type)>, homes: Vec<(Vec<u64>, Vec<Home>)> }
/// A slot that holds a parameter: itself, or in a record of these names.
#[derive(Clone, PartialEq)]
struct Home { slot: String, opened: Option<(String, Vec<String>)> }
/// Owners and what borrows their heap contents, kept in one record: owners first.
#[derive(Clone, PartialEq)]
struct Shape { members: Vec<Member> }
/// One of them, the owners among them it borrows from, and whether it also borrows from outside
/// the generator.
#[derive(Clone, PartialEq)]
struct Member { name: String, owners: Vec<String>, outside: bool }

/// The type of a local kept beside the owners whose heap contents it borrows, as its record's
/// field: every lifetime in it, written or not, is `lifetime` (`'self.owner`). `counts`: how many
/// lifetime parameters each declared type has, for one named without them.
fn own_lifetimes(ty: &Type, lifetime: &str, counts: &std::collections::BTreeMap<String, usize>) -> Type {
    let own = |t: &Type| own_lifetimes(t, lifetime, counts);
    match ty {
        Type::Borrow { mutable, inner, .. } => Type::Borrow { mutable: *mutable, inner: Box::new(own(inner)), lifetime: Some(lifetime.to_owned()) },
        Type::Lifetime(_) => Type::Lifetime(lifetime.to_owned()),
        Type::Named(name, arguments) => {
            let missing = if arguments.iter().any(|a| matches!(a, Type::Lifetime(_))) { 0 } else { counts.get(name).copied().unwrap_or(0) };
            Type::Named(name.clone(), std::iter::repeat_n(Type::Lifetime(lifetime.to_owned()), missing).chain(arguments.iter().map(own)).collect())
        }
        Type::Array { element, length } => Type::Array { element: Box::new(own(element)), length: *length },
        Type::Slice(inner) => Type::Slice(Box::new(own(inner))),
        Type::Record(fields) => Type::Record(fields.iter().map(|(n, t)| (n.clone(), own(t))).collect()),
        Type::Union(variants) => Type::Union(variants.iter().map(|(n, t)| (n.clone(), t.as_ref().map(own))).collect()),
        Type::Unit => Type::Unit,
    }
}
/// Whether a type names one of these type parameters.
fn mentions(ty: &Type, generics: &[String]) -> bool {
    match ty {
        Type::Named(name, arguments) => generics.iter().any(|g| name.split('.').next() == Some(g)) || arguments.iter().any(|a| mentions(a, generics)),
        Type::Borrow { inner, .. } | Type::Slice(inner) => mentions(inner, generics),
        Type::Array { element, .. } => mentions(element, generics),
        Type::Record(fields) => fields.iter().any(|(_, t)| mentions(t, generics)),
        Type::Union(variants) => variants.iter().any(|(_, t)| t.as_ref().is_some_and(|t| mentions(t, generics))),
        Type::Lifetime(_) | Type::Unit => false,
    }
}

/// The body of a deferred generator as written, to be checked (`BODY`): a function of the
/// stand-in record (`self`, as `next` has it, for the sequences stepped where they are kept),
/// of each parameter as a step sees it (an owner the generator holds is lent), and of a value
/// of the item's type. Each place a step may begin is marked (`MARK`) and each `yield` says
/// which parameters the generator holds (`STEP`).
pub(crate) fn shadow(d: &DeferredGenerator) -> Result<(Function, u32), Diagnostic> {
    let mut f = d.function.clone();
    if let Type::Named(name, arguments) = &f.result && name == "Iter" && arguments.len() == 1 { f.result = arguments[0].clone(); }
    let copied = |ty: &Type| matches!(ty, Type::Named(n, a) if a.is_empty() && f.generics.iter().zip(&f.any).any(|(g, any)| g == n && !*any));
    let owned: Vec<String> = f.parameters.iter().filter(|(_, ty)| !scalar(ty) && !matches!(ty, Type::Borrow { .. }) && !copied(ty)).map(|(n, _)| n.clone()).collect();
    let iterator = |ty: &Type| matches!(ty, Type::Named(n, a) if a.is_empty() && f.generics.iter().position(|g| g == n).is_some_and(|i| f.bounds[i].iter().any(|b| b == "Iterator" || b.starts_with("Iterator<"))));
    // The same sequences and generator locals `desugar` finds, so the body is cut alike.
    let generator_of = |ty: &Type| stepped_generator(ty, &d.results);
    let mut generators = std::collections::BTreeSet::new();
    fn bound(statements: &[Statement], out: &mut Vec<(String, Option<Type>, Expr)>) {
        for statement in statements {
            match statement {
                Statement::Bind { name, ty, value, .. } => out.push((name.clone(), ty.clone(), value.clone())),
                Statement::If { yes, no, .. } => { bound(yes, out); bound(no, out); }
                Statement::While { body, .. } | Statement::For { body, .. } | Statement::Using { body, .. } | Statement::Block(body) => bound(body, out),
                Statement::Match { arms, .. } => for arm in arms { bound(&arm.body, out); },
                _ => {}
            }
        }
    }
    let mut bindings = Vec::new();
    bound(&f.body, &mut bindings);
    for (name, ty, value) in bindings {
        let made = match (&ty, &value.kind) {
            (Some(ty), _) => generator_of(ty),
            (None, Expression::Call(callee, _)) => matches!(&callee.kind, Expression::Name(fun) if made_by(fun, &d.results).is_some_and(|t| generator_of(&t))),
            _ => false,
        };
        if made { generators.insert(name); }
    }
    let sources: std::collections::BTreeSet<String> = f.parameters.iter().filter(|(n, ty)| iterator(ty) && stepped_anywhere(&f.body, n)).map(|(n, _)| n.clone()).collect();
    let body = arms::bound(containers(std::mem::take(&mut f.body), &d.at, &generators, &sources)?, &f.parameters);
    let mut next = d.first_mark;
    // (`rewrite` gives the statements in order, each after those inside it, and a `yield` follows
    // its own mark.)
    let mut at = 0;
    let body = rewrite(mark(body, &mut next), &mut |statement| match statement {
        Statement::Yield { name, value } if name == YIELD => {
            let after = Statement::Yield { name: format!("{MARK}{}", at + 1), value: Expr { kind: Expression::Integer(0), span: 0..0 } };
            vec![Statement::Yield { name: format!("{STEP}{}:{}", at + 1, owned.join(",")), value }, after]
        }
        other => { if let Some(mark) = marked(&other) { at = mark; } vec![other] }
    });
    let mut body = body;
    body.insert(0, Statement::Yield { name: format!("{HOLDS}{}", owned.iter().filter(|n| !sources.contains(*n)).cloned().collect::<Vec<_>>().join(",")), value: Expr { kind: Expression::Integer(0), span: 0..0 } });
    let this = Type::Named(d.record.clone(), f.generics.iter().map(|g| Type::Named(g.clone(), Vec::new())).collect());
    let mut parameters = vec![("self".to_string(), Type::borrow(true, this))];
    for (name, ty) in &f.parameters {
        if sources.contains(name) { continue; }
        parameters.push((name.clone(), if owned.contains(name) { Type::borrow(false, ty.clone()) } else { ty.clone() }));
    }
    parameters.push((ITEM.into(), f.result.clone()));
    let mut lifetimes = f.lifetimes.clone();
    lifetimes.inherited = 0;
    Ok((Function {
        name: format!("{}{BODY}", d.record), defaults: vec![None; parameters.len()], parameters, result: Type::Unit, body,
        inherited: 0, public: false, requires: Vec::new(), ensures: Vec::new(), keeps: Vec::new(), made: None, lifetimes,
        ..f
    }, next))
}
/// Whether a local of this type holds a generator, stepped by its `next` where it is: one of
/// numbers (`#generator`), or any a `gen fn` makes (`MADE`).
fn stepped_generator(ty: &Type, results: &std::collections::BTreeMap<String, Option<Type>>) -> bool {
    matches!(ty, Type::Named(n, a) if a.is_empty() && (super::library::contains(results, &format!("#generator {n}"))
        || results.range(crate::parser::MADE.to_string()..).take_while(|(key, _)| key.starts_with(crate::parser::MADE)).any(|(_, made)| matches!(made, Some(Type::Named(m, _)) if m == n))))
}
/// The type a call of `function` shows: a plain function's result, or the generator a `gen fn`
/// makes.
fn made_by(function: &str, results: &std::collections::BTreeMap<String, Option<Type>>) -> Option<Type> {
    super::library::get(results, function).cloned().flatten().or_else(|| super::library::get(results, &format!("{}{function}", crate::parser::MADE)).cloned().flatten())
}
fn stepped_anywhere(statements: &[Statement], name: &str) -> bool {
    statements.iter().any(|statement| match statement {
        Statement::For { start, end: None, body, .. } => matches!(&start.kind, Expression::Name(n) if n == name) || stepped_anywhere(body, name),
        Statement::If { yes, no, .. } => stepped_anywhere(yes, name) || stepped_anywhere(no, name),
        Statement::While { body, .. } | Statement::For { body, .. } | Statement::Using { body, .. } | Statement::Block(body) => stepped_anywhere(body, name),
        Statement::Match { arms, .. } => arms.iter().any(|arm| stepped_anywhere(&arm.body, name)),
        Statement::Guard { failure, .. } => stepped_anywhere(&failure.body, name),
        _ => false,
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_generator_is_named_after_its_function() {
        assert_eq!(super::type_name("squares"), "Squares");
        assert_eq!(super::type_name("count_up_to"), "CountUpTo");
    }
}

/// The body's `let` and `let mut` locals as plain code has them, checked before they become the
/// record's fields (live from the first step, so the checker no longer sees their scope; review
/// of nested generators: a local read after its block ended read the record's start value, and a
/// generator so read was a placeholder never asked for; a `let` could be assigned). A `gen fn`
/// names each local once, so a use is in scope when it follows the binding within its block.
/// A `let` is not assigned, and a generator stepped by `for` is a `let mut`, as in plain code.
fn scoped(body: &[Statement], generators: &std::collections::BTreeSet<String>) -> Result<(), Diagnostic> {
    use std::collections::{BTreeMap, BTreeSet};
    fn binds(statements: &[Statement], out: &mut BTreeMap<String, (usize, bool)>) {
        for statement in statements {
            if let Statement::Bind { name, mutable, .. } = statement { let entry = out.entry(name.clone()).or_insert((0, *mutable)); entry.0 += 1; }
            match statement {
                Statement::If { yes, no, .. } => { binds(yes, out); binds(no, out); }
                Statement::While { body, .. } | Statement::For { body, .. } | Statement::Using { body, .. } | Statement::Block(body) => binds(body, out),
                Statement::Match { arms, .. } => for arm in arms { binds(&arm.body, out); },
                Statement::Guard { failure, .. } => binds(&failure.body, out),
                Statement::Choose { inner, .. } => binds(std::slice::from_ref(&**inner), out),
                _ => {}
            }
        }
    }
    let mut all = BTreeMap::new();
    binds(body, &mut all);
    // Names bound once: the ones whose scope is a single block.
    let tracked: BTreeMap<String, bool> = all.into_iter().filter(|(_, (count, _))| *count == 1).map(|(name, (_, mutable))| (name, mutable)).collect();
    struct Walk<'a> { tracked: &'a BTreeMap<String, bool>, generators: &'a BTreeSet<String> }
    impl Walk<'_> {
        fn uses(&self, e: &Expr, scope: &BTreeSet<String>) -> Result<(), Diagnostic> {
            let mut outside = None;
            e.clone().visit_mut(&mut |e| {
                if let Expression::Name(name) = &e.kind && self.tracked.contains_key(name) && !scope.contains(name) && outside.is_none() { outside = Some((name.clone(), e.span.clone())); }
                false
            });
            match outside {
                Some((name, span)) => Err(refuse(&span, &format!("`{name}` is used outside the block that binds it, or before it"))),
                None => Ok(()),
            }
        }
        fn statements(&self, statements: &[Statement], outer: &BTreeSet<String>) -> Result<(), Diagnostic> {
            let mut scope = outer.clone();
            for statement in statements {
                match statement {
                    Statement::If { condition, yes, no } => { self.uses(condition, &scope)?; self.statements(yes, &scope)?; self.statements(no, &scope)?; }
                    Statement::While { condition, body, .. } => { self.uses(condition, &scope)?; self.statements(body, &scope)?; }
                    Statement::For { start, end, body, .. } => {
                        self.uses(start, &scope)?;
                        if let Some(end) = end { self.uses(end, &scope)?; }
                        if let Expression::Name(name) = &start.kind && self.generators.contains(name) && self.tracked.get(name) == Some(&false) {
                            return Err(refuse(&start.span, &format!("`for` steps the generator `{name}`, which changes it: bind it with `let mut {name}`")));
                        }
                        self.statements(body, &scope)?;
                    }
                    Statement::Match { value, arms } => { self.uses(value, &scope)?; for arm in arms { self.statements(&arm.body, &scope)?; } }
                    Statement::Using { value, body, .. } => { self.uses(value, &scope)?; self.statements(body, &scope)?; }
                    Statement::Block(body) => self.statements(body, &scope)?,
                    Statement::Guard { value, failure, .. } => { self.uses(value, &scope)?; self.statements(&failure.body, &scope)?; }
                    Statement::Choose { inner, .. } => self.statements(std::slice::from_ref(&**inner), &scope)?,
                    other => {
                        if let Statement::Assign { target, .. } = other {
                            // (A part of one, `all[0] = 7`, is the checker's to judge: it may be
                            // reached through a `&mut` the name holds.)
                            if let Expression::Name(name) = &target.kind && self.tracked.get(name) == Some(&false) {
                                return Err(refuse(&target.span, &format!("`{name}` is bound by `let` and is not assigned: write `let mut {name}`")));
                            }
                        }
                        let mut failure = Ok(());
                        other.clone().visit_exprs_mut(&mut |e| {
                            if failure.is_ok() { failure = self.uses(e, &scope); }
                            true
                        });
                        failure?;
                    }
                }
                if let Statement::Bind { name, .. } = statement { scope.insert(name.clone()); }
            }
            Ok(())
        }
    }
    Walk { tracked: &tracked, generators }.statements(body, &BTreeSet::new())
}

/// Whether a `for` over a call of this `gen fn` may run its body in place, each `yield` the
/// loop's body (check.rs `inlined_generator`): not generic, no contract, and parameters that are
/// numbers, Bools or shared references, so nothing is held that `finish` would hand back.
pub(super) fn inlinable(f: &Function) -> bool {
    f.generics.is_empty() && f.requires.is_empty() && f.ensures.is_empty()
        && f.parameters.iter().all(|(_, ty)| scalar(ty) || matches!(ty, Type::Borrow { mutable: false, .. }) || matches!(ty, Type::Named(n, a) if n == "Text" && a.is_empty()))
}
