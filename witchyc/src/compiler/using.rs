//! `using name = value:` binds an owner for the indented block and discards it on every way
//! out of the block: falling off its end, `return` (a `?` that hands back an error is one),
//! and `break` or `continue` of a loop outside it. An exit that moves the owner away
//! (`return Ok(name)`) hands it on instead. Witchy 1's structured resource (RFC 0167,
//! section 8), with `Discard` as the disposer.
//!
//! This is a rewrite of the source before checking: the block becomes a scope holding
//! `let name = value`, the body, and a `Dispose` before each exit. The checker turns each
//! `Dispose` into `name.discard()` where the owner is still held, into nothing where every path
//! has moved it away, and refuses one where only some paths have. It then checks the result as
//! any code, so a type without `Discard` is refused there.
use crate::{ast as a, diagnostic::Diagnostic};
use std::collections::BTreeSet;

fn refuse(at: &a::Expr, message: &'static str) -> Diagnostic { Diagnostic::new("W0401", at.span.clone(), message) }

/// How a disposal was asked for. `Using`: by a `using` block, which must be able to make it.
/// `Scope`: by a binding reaching the end of its scope, as a destructor would be; the checker
/// makes it where the value has a `Discard` and is still held, and nothing otherwise.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Asked { Using, Scope }
/// The method name of a disposal a scope's end asks for, of one made once the value that leaves is
/// worked out, and of a `using` owner's made so (the checker's `late_disposals`).
pub(super) const DROP: &str = "?drop";
pub(super) const DROP_LATE: &str = "?drop-late";
pub(super) const DISCARD_LATE: &str = "?discard-late";

/// Names that prevent adding a scope-end disposal. A rebinding would
/// redirect the disposal to another value. An existing disposal means the
/// binding was already expanded by an enclosing block. Parameters only
/// need the rebinding test.
fn names_in(body: &[a::Statement], disposals: bool, found: &mut impl FnMut(&str) -> bool) -> bool {
    fn arm(arm: &a::MatchArm, disposals: bool, found: &mut impl FnMut(&str) -> bool) -> bool {
        if arm.binding.as_deref().is_some_and(&mut *found)
            || arm.open.iter().any(|name| found(name)) { return true; }
        let mut pattern = arm.nested.as_deref();
        while let Some(part) = pattern {
            if part.binding.as_deref().is_some_and(&mut *found)
                || part.open.iter().any(|name| found(name)) { return true; }
            pattern = part.nested.as_deref();
        }
        names_in(&arm.body, disposals, found)
    }
    body.iter().any(|statement| match statement {
        a::Statement::Bind { name, .. } => found(name),
        a::Statement::Dispose { name, .. } => disposals && found(name),
        a::Statement::Choose { name, inner, .. } => found(name) || names_in(std::slice::from_ref(inner), disposals, found),
        a::Statement::Using { name, body, .. } => found(name) || names_in(body, disposals, found),
        a::Statement::Open { names, .. } => names.iter().any(|name| found(name)),
        a::Statement::OpenFields { fields, .. } => fields.iter().any(|(_, name)| found(name)),
        a::Statement::Guard { binding, failure, .. } => found(binding) || arm(failure, disposals, found),
        a::Statement::For { index, binding, body, .. } =>
            index.as_deref().is_some_and(&mut *found) || found(binding) || names_in(body, disposals, found),
        a::Statement::While { body, .. } | a::Statement::Block(body) => names_in(body, disposals, found),
        a::Statement::If { yes, no, .. } => names_in(yes, disposals, found) || names_in(no, disposals, found),
        a::Statement::Match { arms, .. } => arms.iter().any(|a| arm(a, disposals, found)),
        _ => false,
    })
}

/// For long blocks, index the final statement that binds or disposes of
/// each name once. A nested occurrence belongs to its enclosing statement.
/// Small blocks can scan the suffix directly without building a map.
struct Suffix {
    len: usize,
    last: Option<std::collections::BTreeMap<String, usize>>,
}
impl Suffix {
    fn new(body: &[a::Statement]) -> Self {
        let last = (body.len() >= 32).then(|| {
            let mut last = std::collections::BTreeMap::new();
            for (index, statement) in body.iter().enumerate() {
                names_in(std::slice::from_ref(statement), true, &mut |name| {
                    last.insert(name.to_owned(), index);
                    false
                });
            }
            last
        });
        Self { len: body.len(), last }
    }
    fn eligible(&self, name: &str, rest: &[a::Statement]) -> bool {
        if (name.starts_with('?') && !name.starts_with(crate::parser::OUTLIVES)) || (name.contains('#') && !super::iteration::sequence(name)) { return false; }
        match &self.last {
            Some(last) => last.get(name).is_none_or(|&at| at < self.len - rest.len()),
            None => !names_in(rest, true, &mut |n| n == name),
        }
    }
}

/// A function's body with each parameter disposed of where the function ends, as a binding
/// is where its block does. The checker makes a disposal only for an owner taken by value
/// that is still held.
pub(super) fn parameters<'a>(body: Vec<a::Statement>, names: impl Iterator<Item = &'a str>, result: &a::Type) -> Result<Vec<a::Statement>, Diagnostic> {
    let taken = names.filter(|name| !names_in(&body, false, &mut |n| n == *name))
        .map(|name| Owner { name: name.to_owned(), span: 0..0, loops: 0, chosen: 0 }).collect();
    let mut walk = Walk { owners: Vec::new(), loops: 0, chosen: Vec::new(), result };
    walk.block(body, taken)
}

/// A binding whose scope's end disposes of it: its name, where it was bound, and how many
/// loops and `let x = match` values of this walk it was bound inside.
struct Owner { name: String, span: std::ops::Range<usize>, loops: u32, chosen: usize }

/// One walk of a block and the blocks inside it: every binding in scope at an exit is
/// disposed of before it, the last bound first, and each where its own block ends.
struct Walk<'a> { owners: Vec<Owner>, loops: u32, chosen: Vec<String>, result: &'a a::Type }

impl Walk<'_> {
    /// Disposals of the owners `leaving` picks, before a way out. One the leaving value
    /// moves is handed on; any other is disposed of once the value is worked out, which may read
    /// it by its name or by a name lent from it.
    fn exit(&self, leaving: impl Fn(&Owner) -> bool, value: Option<&a::Expr>, out: &mut Vec<a::Statement>) {
        for owner in self.owners.iter().rev().filter(|owner| leaving(owner)) {
            match value {
                Some(value) if moves(value, &owner.name) => {}
                Some(value) if works(value) => out.push(dispose_at(&owner.name, &owner.span, DROP_LATE)),
                _ => out.push(dispose_at(&owner.name, &owner.span, DROP)),
            }
        }
    }
    /// A block: its `using` blocks expanded, its `for` and `?` written out, then walked.
    /// `first`: names bound for the whole block (a function's parameters, a match arm's).
    fn block(&mut self, body: Vec<a::Statement>, first: Vec<Owner>) -> Result<Vec<a::Statement>, Diagnostic> {
        let body = usings(body, self.result)?;
        let body = super::iteration::rewrite_owned(body);
        let body = super::early_exit::rewrite_owned(body)?;
        let outer = self.owners.len();
        self.owners.extend(first);
        let mut out = Vec::with_capacity(body.len() + 1);
        let suffix = Suffix::new(&body);
        let mut statements = body.into_iter();
        while let Some(statement) = statements.next() {
            // `let _ = value` keeps nothing: what the value owns is disposed of where the
            // block ends, as a binding nobody names.
            let statement = match statement {
                a::Statement::Bind { mutable, name, ty, value, proof } if name == "_" => {
                    a::Statement::Bind { mutable, name: format!("_unnamed{}_{}", value.span.start, value.span.end), ty, value, proof }
                }
                other => other,
            };
            let rest = statements.as_slice();
            let bound = scoped(&statement).filter(|(name, _)| suffix.eligible(name, rest)).map(|(name, span)| (name.clone(), span));
            // `let Record(a, b) = value`: each field it names is bound for the rest of the block.
            let opened: Vec<String> = match &statement {
                a::Statement::Open { names, .. } => names.iter().filter(|name| suffix.eligible(name, rest)).cloned().collect(),
                a::Statement::OpenFields { fields, .. } => fields.iter().map(|(_, name)| name).filter(|name| suffix.eligible(name, rest)).cloned().collect(),
                _ => Vec::new(),
            };
            self.one(statement, &mut out)?;
            if let Some((name, span)) = bound {
                self.owners.push(Owner { name, span, loops: self.loops, chosen: self.chosen.len() });
            }
            for name in opened { self.owners.push(Owner { name, span: 0..0, loops: self.loops, chosen: self.chosen.len() }); }
        }
        if !leaves(&out) { for owner in self.owners[outer..].iter().rev() { out.push(dispose_at(&owner.name, &owner.span, DROP)); } }
        self.owners.truncate(outer);
        Ok(out)
    }
    fn arm(&mut self, arm: a::MatchArm) -> Result<a::MatchArm, Diagnostic> {
        let suffix = Suffix::new(&arm.body);
        let bound: Vec<Owner> = arm.binding.iter().chain(&arm.open).filter(|name| suffix.eligible(name, &arm.body))
            .map(|name| Owner { name: name.clone(), span: 0..0, loops: self.loops, chosen: self.chosen.len() }).collect();
        let a::MatchArm { variant, binding, body, nested, open } = arm;
        Ok(a::MatchArm { variant, binding, body: self.block(body, bound)?, nested, open })
    }
    fn one(&mut self, statement: a::Statement, out: &mut Vec<a::Statement>) -> Result<(), Diagnostic> {
        match statement {
            a::Statement::Return(value, span) => { self.exit(|_| true, value.as_ref(), out); out.push(a::Statement::Return(value, span)); }
            a::Statement::Break(_) | a::Statement::Continue(_) => { let depth = self.loops; self.exit(|owner| owner.loops >= depth, None, out); out.push(statement); }
            // A deferred generator's places and steps, in its body checked as written
            // (check/generators.rs): nothing leaves there.
            a::Statement::Yield { ref name, .. } if crate::parser::generator::placed(name) => out.push(statement),
            a::Statement::Yield { name: choice, value } => {
                // The value leaves every block inside the `let x = match` it is for.
                let inside = self.chosen.iter().rposition(|name| *name == choice).map_or(0, |at| at + 1);
                self.exit(|owner| owner.chosen >= inside, Some(&value), out);
                out.push(a::Statement::Yield { name: choice, value });
            }
            a::Statement::If { condition, yes, no } => {
                let (yes, no) = (self.block(yes, Vec::new())?, self.block(no, Vec::new())?);
                out.push(a::Statement::If { condition, yes, no });
            }
            a::Statement::Match { value, arms } => {
                let mut walked = Vec::with_capacity(arms.len());
                for arm in arms { walked.push(self.arm(arm)?); }
                out.push(a::Statement::Match { value, arms: walked });
            }
            a::Statement::Guard { value, variant, binding, ty, failure } => {
                let failure = self.arm(failure)?;
                out.push(a::Statement::Guard { value, variant, binding, ty, failure });
            }
            a::Statement::While { condition, invariants, body } => {
                self.loops += 1;
                let body = self.block(body, Vec::new());
                self.loops -= 1;
                out.push(a::Statement::While { condition, invariants, body: body? });
            }
            a::Statement::For { index, binding, start, end, invariants, body } => {
                self.loops += 1;
                let body = self.block(body, Vec::new());
                self.loops -= 1;
                out.push(a::Statement::For { index, binding, start, end, invariants, body: body? });
            }
            a::Statement::Choose { mutable, name: choice, ty, inner } => {
                self.chosen.push(choice.clone());
                let mut walked = Vec::with_capacity(1);
                let done = self.one(*inner, &mut walked);
                self.chosen.pop();
                done?;
                let inner = if walked.len() == 1 { walked.remove(0) } else { a::Statement::Block(walked) };
                out.push(a::Statement::Choose { mutable, name: choice, ty, inner: Box::new(inner) });
            }
            a::Statement::Block(inner) => { let inner = self.block(inner, Vec::new())?; out.push(a::Statement::Block(inner)); }
            other => out.push(other),
        }
        Ok(())
    }
}

/// The name a statement binds for the rest of its block, when the end of that scope disposes
/// of it: a `let`, a `let mut`, or a `let Ok(name) = value else`. Hidden names are the rewrites'
/// own, but for the sequence a `for` took (iteration.rs `SEQUENCE`), which ends as a binding does.
fn scoped(statement: &a::Statement) -> Option<Bound<'_>> {
    match statement {
        a::Statement::Bind { name, value, .. } if super::iteration::sequence(name) || name.starts_with(crate::parser::OUTLIVES) => Some((name, value.span.clone())),
        a::Statement::Bind { name, value, .. } | a::Statement::Guard { binding: name, value, .. } if !name.starts_with('?') && !name.contains('#') => Some((name, value.span.clone())),
        // `let name = value?`, and `let name = match ...:`, once written out.
        a::Statement::Choose { name, .. } if !name.starts_with('?') && !name.contains('#') => Some((name, 0..0)),
        _ => None,
    }
}
/// What a statement binds for the rest of its block: the name, and where.
type Bound<'a> = (&'a String, std::ops::Range<usize>);
fn dispose_at(name: &str, span: &std::ops::Range<usize>, method: &str) -> a::Statement {
    let receiver = a::Expr { kind: a::Expression::Name(name.to_string()), span: span.clone() };
    let callee = a::Expr { kind: a::Expression::Field(Box::new(receiver), method.into()), span: span.clone() };
    a::Statement::Dispose { name: name.to_string(), call: a::Expr { kind: a::Expression::Call(Box::new(callee), Vec::new()), span: span.clone() } }
}

/// The block with each `using` in it made a scope that discards its owner before each way
/// out, or `None` when it has none.
fn usings(body: Vec<a::Statement>, result: &a::Type) -> Result<Vec<a::Statement>, Diagnostic> {
    if !body.iter().any(|s| matches!(s, a::Statement::Using { .. })) { return Ok(body); }
    let mut staged = Vec::with_capacity(body.len());
    for statement in body {
        let a::Statement::Using { mutable, name, ty, value, body: inner } = statement else { staged.push(statement); continue };
        if inner.iter().any(|s| matches!(s, a::Statement::Bind { name: n, .. } | a::Statement::Choose { name: n, .. } if *n == name)) {
            return Err(refuse(&value, "a `using` block cannot bind its own name again"));
        }
        let hands_on = inner.last().is_some_and(|last| statement_moves(last, &name));
        let mut scoped = vec![a::Statement::Bind { mutable, name: name.clone(), ty, value: value.clone(), proof: None }];
        let walked = within(inner, &name, &value, 0, &BTreeSet::new(), result, Asked::Using)?;
        let ends = leaves(&walked);
        scoped.extend(walked);
        if !ends && !hands_on { scoped.push(dispose(&name, &value, "discard")); }
        staged.push(a::Statement::Block(scoped));
    }
    Ok(staged)
}

fn needs_expansion(body: &[a::Statement]) -> bool {
    if body.iter().any(|s| matches!(s, a::Statement::Using { .. })) { return true; }
    let suffix = Suffix::new(body);
    body.iter().enumerate().any(|(index, statement)|
        scoped(statement).is_some_and(|(name, _)| suffix.eligible(name, &body[index + 1..])))
}

/// The block with each `using` in it expanded and each binding disposed of where its scope
/// ends, or `None` when it has neither. One walk serves the block and every block inside it;
/// a block walked already (as part of the one around it) has nothing left to do.
pub(super) fn expand(body: &[a::Statement], result: &a::Type) -> Result<Option<Vec<a::Statement>>, Diagnostic> {
    if !needs_expansion(body) { return Ok(None); }
    let mut walk = Walk { owners: Vec::new(), loops: 0, chosen: Vec::new(), result };
    walk.block(body.to_vec(), Vec::new()).map(Some)
}
/// `expand` of a block the caller owns: handed back as it was when there is nothing to do.
fn expand_owned(body: Vec<a::Statement>, result: &a::Type) -> Result<Vec<a::Statement>, Diagnostic> {
    if !needs_expansion(&body) { return Ok(body); }
    let mut walk = Walk { owners: Vec::new(), loops: 0, chosen: Vec::new(), result };
    walk.block(body, Vec::new())
}

/// `name.discard()` if `name` is still held at this point; the checker decides.
fn dispose(name: &str, at: &a::Expr, method: &str) -> a::Statement {
    dispose_at(name, &at.span, method)
}

/// Whether no path falls off the end of the block. A `Yield` at the end of a path gives the
/// value of a `let x = match` outside the block (one inside it is a whole `Choose`), so it leaves.
fn leaves(body: &[a::Statement]) -> bool {
    match body.last() {
        Some(a::Statement::Yield { name, .. }) => !crate::parser::generator::placed(name),
        Some(a::Statement::Return(_, _) | a::Statement::Break(_) | a::Statement::Continue(_) | a::Statement::Unreachable(_)) => true,
        Some(a::Statement::If { yes, no, .. }) => !no.is_empty() && leaves(yes) && leaves(no),
        Some(a::Statement::Match { arms, .. }) => !arms.is_empty() && arms.iter().all(|arm| leaves(&arm.body)),
        Some(a::Statement::Block(inner)) => leaves(inner),
        _ => false,
    }
}

/// The block as the checker will see it (`for` and `?` written out, inner `using` expanded),
/// with the discard put before each exit from the `using` block. `loops` counts the loops
/// entered inside the block: a `break` within one of them does not leave it. `chosen` names the
/// `let x = match` inside it, whose values stay inside.
fn within(body: Vec<a::Statement>, name: &str, at: &a::Expr, loops: u32, chosen: &BTreeSet<String>, result: &a::Type, asked: Asked) -> Result<Vec<a::Statement>, Diagnostic> {
    let body = expand_owned(body, result)?;
    let body = super::iteration::rewrite_owned(body);
    let body = super::early_exit::rewrite_owned(body)?;
    let mut out = Vec::with_capacity(body.len() + 1);
    for statement in body { one(statement, name, at, loops, chosen, result, asked, &mut out)?; }
    Ok(out)
}

/// One statement of such a block, with the discard put before it if it leaves.
fn one(statement: a::Statement, name: &str, at: &a::Expr, loops: u32, chosen: &BTreeSet<String>, result: &a::Type, asked: Asked, out: &mut Vec<a::Statement>) -> Result<(), Diagnostic> {
        let method = if asked == Asked::Scope { DROP } else { "discard" };
        let dispose = |name: &str, at: &a::Expr| dispose(name, at, method);
        match statement {
            a::Statement::Return(None, _) => { out.push(dispose(name, at)); out.push(statement); }
            a::Statement::Return(Some(value), span) => {
                if moves(&value, name) {
                    out.push(a::Statement::Return(Some(value), span));
                } else if asked == Asked::Scope && works(&value) {
                    // The checker works the value out first only where there is something to
                    // dispose of: most names a `return` reads hold nothing.
                    out.push(self::dispose(name, at, DROP_LATE));
                    out.push(a::Statement::Return(Some(value), span));
                } else if works(&value) {
                    // The value may read the owner: work it out first, then discard, then return it.
                    let hidden = format!("?using{}.{}", value.span.start, value.span.end);
                    let value_span = value.span.clone();
                    out.push(a::Statement::Bind { mutable: false, name: hidden.clone(), ty: Some(result.clone()), value, proof: None });
                    out.push(dispose(name, at));
                    let held = a::Expr { kind: a::Expression::Name(hidden), span: value_span.clone() };
                    out.push(a::Statement::Return(Some(a::Expr { kind: a::Expression::Unary("move", Box::new(held)), span: value_span.clone() }), value_span));
                } else {
                    out.push(dispose(name, at));
                    out.push(a::Statement::Return(Some(value), span));
                }
            }
            a::Statement::Break(_) | a::Statement::Continue(_) if loops == 0 => { out.push(dispose(name, at)); out.push(statement); }
            a::Statement::Yield { name: choice, value } if !chosen.contains(&choice) && !crate::parser::generator::placed(&choice) => {
                if moves(&value, name) {
                    out.push(a::Statement::Yield { name: choice, value });
                } else if works(&value) && asked == Asked::Scope {
                    out.push(self::dispose(name, at, DROP_LATE));
                    out.push(a::Statement::Yield { name: choice, value });
                } else if works(&value) {
                    out.push(self::dispose(name, at, DISCARD_LATE));
                    out.push(a::Statement::Yield { name: choice, value });
                } else {
                    out.push(dispose(name, at));
                    out.push(a::Statement::Yield { name: choice, value });
                }
            }
            a::Statement::If { condition, yes, no } => {
                let yes = within(yes, name, at, loops, chosen, result, asked)?;
                let no = within(no, name, at, loops, chosen, result, asked)?;
                out.push(a::Statement::If { condition, yes, no });
            }
            a::Statement::Match { value, arms } => {
                let mut walked = Vec::with_capacity(arms.len());
                for arm in arms {
                    let a::MatchArm { variant, binding, body, nested, open } = arm;
                    walked.push(a::MatchArm { variant, binding, body: within(body, name, at, loops, chosen, result, asked)?, nested, open });
                }
                out.push(a::Statement::Match { value, arms: walked });
            }
            a::Statement::While { condition, invariants, body } => {
                let body = within(body, name, at, loops + 1, chosen, result, asked)?;
                out.push(a::Statement::While { condition, invariants, body });
            }
            a::Statement::For { index, binding, start, end, invariants, body } => {
                let body = within(body, name, at, loops + 1, chosen, result, asked)?;
                out.push(a::Statement::For { index, binding, start, end, invariants, body });
            }
            a::Statement::Choose { mutable, name: choice, ty, inner } => {
                let mut inside = chosen.clone();
                inside.insert(choice.clone());
                // The `match` or `if` itself is walked as it stands: the checker writes out a `?` in it.
                let mut walked = Vec::with_capacity(1);
                one(*inner, name, at, loops, &inside, result, asked, &mut walked)?;
                let inner = if walked.len() == 1 { walked.remove(0) } else { a::Statement::Block(walked) };
                out.push(a::Statement::Choose { mutable, name: choice, ty, inner: Box::new(inner) });
            }
            a::Statement::Block(inner) => out.push(a::Statement::Block(within(inner, name, at, loops, chosen, result, asked)?)),
            other => out.push(other),
        }
    Ok(())
}

/// Whether the statement itself (not a block inside it) moves `name` away.
fn statement_moves(statement: &a::Statement, name: &str) -> bool {
    match statement {
        a::Statement::Bind { value, .. } | a::Statement::Expr(value) | a::Statement::Assign { value, .. } | a::Statement::Return(Some(value), _)
            | a::Statement::Open { value, .. } | a::Statement::OpenFields { value, .. } => moves(value, name),
        _ => false,
    }
}

/// Whether the order of working `e` out and disposing of an owner can matter: it calls, or reads
/// a place. A literal, a name, or a value built of those reads no owner and does nothing else.
fn works(e: &a::Expr) -> bool {
    use a::Expression as E;
    match &e.kind {
        E::Name(_) | E::Unit | E::Integer(_) | E::Float(_) | E::Bool(_) | E::SourceSite(_) => false,
        E::Unary("move", inner) | E::Labelled(_, inner) => works(inner),
        E::Array(items) => items.iter().any(works),
        E::Record(fields) => fields.iter().any(|(_, e)| works(e)),
        E::Inject(_, inner) => inner.as_deref().is_some_and(works),
        // `Ok(n)`: a constructor, which a capital names; a function's or a method's call works.
        E::Call(callee, args) => !matches!(&callee.kind, E::Name(n) if n.starts_with(|c: char| c.is_ascii_uppercase()) && !n.contains('.')) || args.iter().any(works),
        _ => true,
    }
}

/// Whether the expression names `name` by value somewhere, which moves an owner: not where
/// it is only lent (`&name`), read through (`*name`), compared, or the value a field, an
/// element or a method is taken of.
pub(super) fn moves(e: &a::Expr, name: &str) -> bool {
    use a::Expression as E;
    let named = |e: &a::Expr| matches!(&e.kind, E::Name(n) if n == name);
    match &e.kind {
        E::Name(n) => n == name,
        E::Unary("move", inner) if named(inner) => true,
        E::Unary("&" | "&mut" | "*", inner) | E::Field(inner, _) | E::Matches(inner, _) if named(inner) => false,
        E::Index(base, at) => (!named(base) && moves(base, name)) || moves(at, name),
        E::Binary(_, left, right) => (!named(left) && moves(left, name)) || (!named(right) && moves(right, name)),
        E::Forall { .. } | E::SpecCase { .. } => false,
        E::Array(items) => items.iter().any(|e| moves(e, name)),
        E::Repeat(e, _) | E::Unary(_, e) | E::Try(e) | E::Field(e, _) | E::Labelled(_, e) | E::Matches(e, _) => moves(e, name),
        E::Conditional(c, a, b) => moves(c, name) || moves(a, name) || moves(b, name),
        E::Call(callee, args) => moves(callee, name) || args.iter().any(|e| moves(e, name)),
        E::Record(fields) => fields.iter().any(|(_, e)| moves(e, name)),
        E::Inject(_, Some(inner)) => moves(inner, name),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use crate::ast as a;

    #[test]
    fn suffix_index_matches_scanning_across_nested_bindings_and_disposals() {
        let mut body = vec![a::Statement::Block(Vec::new()); 40];
        body[3] = super::dispose_at("old", &(0..0), super::DROP);
        body[15] = a::Statement::Block(vec![super::dispose_at("held", &(1..2), super::DROP_LATE)]);
        body[30] = a::Statement::Match {
            value: a::Expr { kind: a::Expression::Unit, span: 0..0 },
            arms: vec![a::MatchArm {
                variant: "Wrap".into(), binding: None, body: Vec::new(), open: Vec::new(),
                nested: Some(Box::new(a::Pattern {
                    variant: "Inner".into(), binding: Some("old".into()), open: vec!["part".into()], nested: None,
                })),
            }],
        };
        let indexed = super::Suffix::new(&body);
        let scanned = super::Suffix { len: body.len(), last: None };
        assert!(indexed.last.is_some());
        for start in 0..=body.len() {
            for name in ["old", "part", "held", "new", "?hidden"] {
                assert_eq!(indexed.eligible(name, &body[start..]), scanned.eligible(name, &body[start..]));
            }
        }
        assert!(!indexed.eligible("old", &body[30..]));
        assert!(indexed.eligible("old", &body[31..]));
        assert!(indexed.eligible("held", &body[16..]));
        assert!(!indexed.eligible("held", &body[15..]));
    }

    /// The generator lowering writes a scope's end by this name (parser/generator.rs).
    #[test]
    fn generator_lowering_writes_this_scope_end() { assert_eq!(super::DROP, crate::parser::generator::SCOPE_END); }

    /// The body of `work` after expansion, written as one line per statement kind, nested blocks indented.
    fn shape(source: &str) -> String {
        let program = crate::parser::parse(source).expect("parses");
        let f = program.declarations.iter().find_map(|d| match d { a::Declaration::Function(f) if f.name == "work" => Some(f), _ => None }).expect("work");
        let body = super::expand(&f.body, &f.result).expect("expands").expect("has a using");
        let mut out = String::new();
        fn write(body: &[a::Statement], depth: usize, out: &mut String) {
            for s in body {
                let pad = "  ".repeat(depth);
                match s {
                    a::Statement::Block(inner) => { out.push_str(&format!("{pad}block\n")); write(inner, depth + 1, out); }
                    a::Statement::If { yes, no, .. } => { out.push_str(&format!("{pad}if\n")); write(yes, depth + 1, out); out.push_str(&format!("{pad}else\n")); write(no, depth + 1, out); }
                    a::Statement::While { body, .. } => { out.push_str(&format!("{pad}while\n")); write(body, depth + 1, out); }
                    a::Statement::Bind { name, .. } => out.push_str(&format!("{pad}let {name}\n")),
                    a::Statement::Expr(a::Expr { kind: a::Expression::Call(callee, _), .. }) | a::Statement::Dispose { call: a::Expr { kind: a::Expression::Call(callee, _), .. }, .. } => match &callee.kind {
                        a::Expression::Field(receiver, method) => match &receiver.kind {
                            a::Expression::Name(n) => out.push_str(&format!("{pad}{n}.{method}\n")),
                            _ => out.push_str(&format!("{pad}call\n")),
                        },
                        _ => out.push_str(&format!("{pad}call\n")),
                    },
                    a::Statement::Return(_, _) => out.push_str(&format!("{pad}return\n")),
                    a::Statement::Break(_) => out.push_str(&format!("{pad}break\n")),
                    a::Statement::Continue(_) => out.push_str(&format!("{pad}continue\n")),
                    _ => out.push_str(&format!("{pad}other\n")),
                }
            }
        }
        write(&body, 0, &mut out);
        out
    }

    #[test]
    fn discards_before_each_exit_and_at_the_end() {
        let source = "fn work(a: U64) -> U64:\n    using t = make():\n        if a == 1:\n            return 1\n        t.look()\n    return 0\n";
        assert_eq!(shape(source), "block\n  let t\n  if\n    t.discard\n    return\n  else\n  t.look\n  t.discard\nreturn\n");
    }

    #[test]
    fn a_return_that_moves_the_owner_hands_it_on() {
        let source = "fn work(a: U64) -> T:\n    using t = make():\n        return t\n";
        assert_eq!(shape(source), "block\n  let t\n  return\n");
    }

    #[test]
    fn a_return_that_reads_the_owner_is_worked_out_first() {
        let source = "fn work(a: U64) -> U64:\n    using t = make():\n        return t.size()\n";
        assert_eq!(shape(source), "block\n  let t\n  let ?using\n  t.discard\n  return\n".replace("?using", &format!("?using{}.{}", source.find("t.size()").unwrap(), source.find("t.size()").unwrap() + 8)));
    }

    #[test]
    fn a_break_of_an_inner_loop_stays_and_one_of_an_outer_loop_leaves() {
        let source = "fn work(a: U64) -> U64:\n    while true:\n        using t = make():\n            while true:\n                break\n            break\n    return 0\n";
        let program = crate::parser::parse(source).expect("parses");
        let a::Declaration::Function(f) = &program.declarations[0] else { panic!() };
        let a::Statement::While { body, .. } = &f.body[0] else { panic!() };
        let expanded = super::expand(body, &f.result).unwrap().unwrap();
        let a::Statement::Block(inner) = &expanded[0] else { panic!() };
        // let t; inner loop with its break alone; then the discard before the outer break.
        assert!(matches!(&inner[1], a::Statement::While { body, .. } if matches!(body[..], [a::Statement::Break(_)])));
        assert!(matches!(&inner[2], a::Statement::Dispose { .. }));
        assert!(matches!(&inner[3], a::Statement::Break(_)));
        assert_eq!(inner.len(), 4);
    }
}

/// `Ok(mut items)`, `let Ok(mut items) = ... else` and `let Record(mut a, b) = value`: the
/// pattern binds a hidden name, and `let mut items` takes it over as the next statement.
pub(super) fn mutable_patterns(body: Vec<a::Statement>) -> Vec<a::Statement> {
    fn taken(name: &mut String, after: &mut Vec<a::Statement>) {
        let Some(written) = name.strip_prefix("mut ").map(str::to_string) else { return };
        let hidden = format!("?mut.{written}");
        let held = a::Expr { kind: a::Expression::Unary("move", Box::new(a::Expr { kind: a::Expression::Name(hidden.clone()), span: 0..0 })), span: 0..0 };
        after.push(a::Statement::Bind { mutable: true, name: written, ty: None, value: held, proof: None });
        *name = hidden;
    }
    fn arm(arm: &mut a::MatchArm) {
        let mut first = Vec::new();
        if let Some(binding) = &mut arm.binding { taken(binding, &mut first); }
        for name in &mut arm.open { taken(name, &mut first); }
        let mut nested = arm.nested.as_deref_mut();
        while let Some(pattern) = nested {
            if let Some(binding) = &mut pattern.binding { taken(binding, &mut first); }
            for name in &mut pattern.open { taken(name, &mut first); }
            nested = pattern.nested.as_deref_mut();
        }
        first.extend(mutable_patterns(std::mem::take(&mut arm.body)));
        arm.body = first;
    }
    let mut out = Vec::with_capacity(body.len());
    for mut statement in body {
        let mut after = Vec::new();
        match &mut statement {
            a::Statement::Guard { binding, failure, .. } => { taken(binding, &mut after); failure.body = mutable_patterns(std::mem::take(&mut failure.body)); }
            a::Statement::Open { names, .. } => for name in names { taken(name, &mut after); },
            a::Statement::If { yes, no, .. } => { *yes = mutable_patterns(std::mem::take(yes)); *no = mutable_patterns(std::mem::take(no)); }
            a::Statement::While { body, .. } | a::Statement::For { body, .. } | a::Statement::Using { body, .. } | a::Statement::Block(body) => *body = mutable_patterns(std::mem::take(body)),
            a::Statement::Match { arms, .. } => for one in arms { arm(one); },
            a::Statement::Choose { inner, .. } => {
                let mut inside = mutable_patterns(vec![(**inner).clone()]);
                if inside.len() == 1 { **inner = inside.remove(0); }
            }
            _ => {}
        }
        out.push(statement);
        out.extend(after);
    }
    out
}
