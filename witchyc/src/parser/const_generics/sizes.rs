//! Affine size expressions. Prove definedness at every operator in source
//! order before retaining a normalized form for substitution.
pub(crate) mod infer;
mod linear;
pub(crate) use linear::Domains;

use super::{Diagnostic, Expression, Kind, Parameter, Token, Value, refuse, symbol, word};
use std::collections::BTreeMap;
use std::ops::Range;

#[derive(Clone, Copy)]
pub(crate) struct Domain { pub(crate) lo: u64, pub(crate) hi: u64 }

impl Domain {
    pub(super) fn contains(self, n: u64) -> bool { self.lo <= n && n <= self.hi }
    pub(super) fn endpoints(self) -> (u64, u64) { (self.lo, self.hi) }
}

#[derive(Clone, Debug, Default, PartialEq, witchy_library_image::Image)]
pub(crate) struct Form {
    pub(crate) base: i128,
    pub(crate) factors: BTreeMap<usize, i128>,
}

impl Form {
    pub(crate) fn literal(n: u64) -> Self { Self { base: n.into(), ..Self::default() } }

    // Simultaneous substitution of one term of a normalized form.
    // Reject overflow of the arithmetic used by the compiler itself.
    pub(crate) fn add_scaled(&mut self, term: &Self, k: i128) -> Option<()> {
        let add = |x: i128, y: i128| x.checked_add(k.checked_mul(y)?);
        self.base = add(self.base, term.base)?;
        for (&i, &value) in &term.factors {
            let current = self.factors.entry(i).or_default();
            *current = add(*current, value)?;
        }
        self.factors.retain(|_, n| *n != 0);
        Some(())
    }

    fn at(&self, mut get: impl FnMut(usize, bool) -> u64) -> Option<u64> {
        let mut sum = self.base;
        for (&slot, &factor) in &self.factors {
            sum = sum.checked_add(factor.checked_mul(get(slot, factor < 0).into())?)?;
        }
        sum.try_into().ok()
    }

    pub(crate) fn extreme(&self, domains: &Domains, max: bool) -> Option<u64> {
        self.at(|slot, negative| {
            let range = domains.ranges[slot];
            if max ^ negative { range.hi } else { range.lo }
        })
    }

    pub(crate) fn range(&self, domains: &Domains) -> Option<(u64, u64)> {
        let endpoint = |max| match self.extreme(domains, max) {
            Some(n) => Some(n),
            None if domains.excludes_overflow(self, max)? => Some(if max { u64::MAX } else { 0 }),
            None => None,
        };
        Some((endpoint(false)?, endpoint(true)?))
    }

    pub(crate) fn operator(mut self, op: &str, rhs: Self, domains: &Domains) -> Result<Self, &'static str> {
        let large = || "size expression exceeds the arithmetic budget";
        if op == "*" {
            if !self.factors.is_empty() && !rhs.factors.is_empty() {
                let known = |t: &Self| t.extreme(domains, false)
                    .filter(|&n| t.extreme(domains, true) == Some(n));
                if let Some(n) = known(&rhs) { return self.operator(op, Self::literal(n), domains); }
                if let Some(n) = known(&self) { return rhs.operator(op, Self::literal(n), domains); }
            }
            if !rhs.factors.is_empty() {
                if !self.factors.is_empty() { return Err("a symbolic size product needs a known integer factor"); }
                return rhs.operator(op, self, domains);
            }
            self.base = self.base.checked_mul(rhs.base).ok_or_else(large)?;
            for f in self.factors.values_mut() { *f = f.checked_mul(rhs.base).ok_or_else(large)?; }
        } else {
            let sign = if op == "-" { -1 } else { 1 };
            let add = |x: i128, y: i128| x.checked_add(y.checked_mul(sign)?);
            self.base = add(self.base, rhs.base).ok_or_else(large)?;
            for (slot, factor) in rhs.factors {
                let f = self.factors.entry(slot).or_default();
                *f = add(*f, factor).ok_or_else(large)?;
            }
        }
        self.factors.retain(|_, f| *f != 0);
        for max in [false, true] {
            if self.extreme(domains, max).is_none() && !domains.excludes_overflow(&self, max).ok_or_else(large)? {
                return Err("size expression may overflow or underflow U64 at this operation");
            }
        }
        Ok(self)
    }
}

struct Reader<'a> {
    params: &'a [Parameter],
    domains: &'a Domains,
    constants: &'a BTreeMap<String, Expression>,
    tokens: &'a [Token],
    cursor: usize,
}

impl Reader<'_> {
    fn expr(&mut self, precedence: u8, depth: u32) -> Result<Form, Diagnostic> {
        let Some(t) = self.tokens.get(self.cursor) else { return Err(refuse(&self.tokens[0], "missing operand in size expression")); };
        if depth > 64 { return Err(refuse(t, "size expression nested too deeply")); }
        self.cursor += 1;
        let mut lhs = match &t.kind {
            Kind::Integer(n) => Form::literal(*n),
            Kind::Name(name) => {
                if let Some(slot) = self.params.iter().position(|p| p.name == *name) {
                    if self.params[slot].kind != "U64" { return Err(refuse(t, "a size parameter needs U64")); }
                    let d = self.domains.ranges[slot];
                    if d.lo == d.hi { Form::literal(d.lo) }
                    else { Form { base: 0, factors: BTreeMap::from([(slot, 1)]) } }
                } else if let Some(Expression::Integer(n)) = self.constants.get(name) {
                    Form::literal(*n)
                } else { return Err(refuse(t, "expected a U64 constant or size parameter")); }
            }
            Kind::Symbol("(") => {
                let inner = self.expr(0, depth + 1)?;
                if !symbol(self.tokens.get(self.cursor), ")") { return Err(refuse(t, "unclosed size expression")); }
                self.cursor += 1;
                inner
            }
            _ => return Err(refuse(t, "expected an integer in size expression")),
        };
        while let Some(op) = self.tokens.get(self.cursor) {
            let next = match op.kind { Kind::Symbol("+" | "-") => 1, Kind::Symbol("*") => 2, _ => break };
            if next <= precedence { break; }
            self.cursor += 1;
            let rhs = self.expr(next, depth + 1)?;
            let Kind::Symbol(test) = op.kind else { unreachable!() };
            lhs = lhs.operator(test, rhs, self.domains).map_err(|reason| refuse(op, reason))?;
        }
        Ok(lhs)
    }
}

pub(super) struct Size {
    pub range: Range<usize>,
    form: Form,
    domain: Domain,
}

// Linear facts are normalized in the order of declaration. Carry
// both sides through ordinary name resolution so a method's own slots
// survive lifting into its impl and renaming at a trait boundary.
impl Domains {
    pub(super) fn data_relations(&self, params: &[Parameter]) -> Self {
        let mut clauses = self.clone();
        for (i, (d,p)) in self.ranges.iter().zip(params).enumerate() {
            if p.kind != "U64" { continue; }
            let variable = Form { base: 0, factors: BTreeMap::from([(i,1)]) };
            if d.lo > 0 { clauses.facts.push((variable.clone(), ">=", Form::literal(d.lo))); }
            if d.hi < u64::MAX { clauses.facts.push((variable, "<=", Form::literal(d.hi))); }
        }
        clauses
    }

    pub(super) fn clauses(&self, params: &[Parameter], at: &Token, from: usize, header: &mut Vec<Token>) {
        if self.facts.is_empty() { return; }
        let tok = |kind| Token { kind, span: at.span.clone() };
        let term = |form: &Form| {
            if form.factors.is_empty() {
                return vec![tok(Kind::Name(format!("Witchy#U64#{}", form.base)))];
            }
            Size { range: 0..0, form: form.clone(), domain: Domain { lo: 0, hi: u64::MAX } }
                .symbolic(at, params)
        };
        let mut where_seen = header[from..].iter().any(|t| word(Some(t)) == Some("where"));
        for (x, op, y) in &self.facts {
            let op = match *op { "<" => "lt", "<=" => "le", ">" => "gt", ">=" => "ge",
                "==" => "eq", "!=" => "ne", _ => unreachable!("size predicate") };
            header.push(tok(if where_seen { Kind::Symbol(",") } else { Kind::Name("where".into()) }));
            where_seen = true;
            header.push(tok(Kind::Name("Witchy#Operands".into())));
            header.push(tok(Kind::Symbol("<")));
            header.extend(term(x));
            header.push(tok(Kind::Symbol(",")));
            header.extend(term(y));
            header.push(tok(Kind::Symbol(">")));
            header.push(tok(Kind::Symbol(":")));
            header.push(tok(Kind::Name(format!("Witchy#Compare#{op}"))));
        }
    }
}

impl Size {
    // Keep the arguments as parameters until the signature checker
    // attaches each one to its actual enclosing definition. The head
    // carries only checked coefficients and the scope's interval.
    fn symbolic(&self, at: &Token, params: &[Parameter]) -> Vec<Token> {
        use std::fmt::Write;
        let token = |kind| Token { kind, span: at.span.clone() };
        if self.form.factors.is_empty() {
            return vec![token(Kind::Integer(u64::try_from(self.form.base).expect("checked closed scalar")))];
        }
        let mut head = format!("Witchy#Linear#{}#{}#{:x}", self.domain.lo, self.domain.hi, self.form.base);
        for factor in self.form.factors.values() { let _ = write!(head, "#{factor:x}"); }
        let mut out = vec![token(Kind::Name(head)), token(Kind::Symbol("<"))];
        for (i, &index) in self.form.factors.keys().enumerate() {
            if i > 0 { out.push(token(Kind::Symbol(","))); }
            out.push(token(Kind::Name(params[index].name.clone())));
        }
        out.push(token(Kind::Symbol(">")));
        out
    }
}

// Remove only size premises, leaving type and trait requirements in
// the header. Prove each arithmetic subexpression before using the fact.
pub(super) fn domains(tokens: &mut Vec<Token>, params: &[Parameter],
    constants: &BTreeMap<String, Expression>) -> Result<Domains, Diagnostic> {
    let mut domains = Domains::new(params.iter().map(|p| Domain {
        lo: 0, hi: if p.kind == "Bool" { 1 } else { u64::MAX },
    }).collect());
    let line = tokens.iter().position(|t| t.kind == Kind::Newline).unwrap_or(tokens.len());
    let Some(start) = tokens[..line].iter().position(|t| word(Some(t)) == Some("where")) else { return Ok(domains) };
    let mut pos = start + 1;
    let mut keep = Vec::new();
    let mut angle = 0usize;
    let mut clause = pos;
    while pos < line {
        let size_clause = |pos: usize| {
            let first = tokens[pos..line].iter().find(|t| !symbol(Some(t), "("));
            matches!(first.map(|t| &t.kind), Some(Kind::Integer(_)))
                || params.iter().any(|p| word(first) == Some(&p.name))
        };
        // Keep a projected relation intact. Only the selecting
        // signature knows the trait inputs and the output slots.
        if pos == clause && let Some(len) = super::super::associated_sizes::relation(&tokens[pos..line], false) {
            keep.extend_from_slice(&tokens[pos..pos + len]);
            pos += len;
            if pos == line { break; }
        }
        if pos == clause && size_clause(pos) {
            let mut reader = Reader { params, domains: &domains, constants, tokens: &tokens[..line], cursor: pos };
            let left = reader.expr(0, 0)?;
            let Some(Token { kind: Kind::Symbol(op @ ("==" | "!=" | "<=" | ">=" | "<" | ">")), .. }) = tokens.get(reader.cursor) else {
                return Err(refuse(&tokens[pos], "expected a size comparison"));
            };
            reader.cursor += 1;
            let right = reader.expr(0, 0)?;
            let end = reader.cursor;
            if !domains.assume(&left, op, &right, true).ok_or_else(|| refuse(&tokens[pos], "size bound exceeds the arithmetic budget"))? {
                return Err(refuse(&tokens[pos], "contradictory size bounds"));
            }
            pos = end;
            if symbol(tokens.get(pos), ",") { pos += 1; clause = pos; continue; }
            if pos != line && !symbol(tokens.get(pos), ":") && !symbol(tokens.get(pos), "=") { return Err(refuse(&tokens[pos], "expected the end of a size bound")); }
            break;
        }
        if symbol(tokens.get(pos), "<") { angle += 1; }
        if symbol(tokens.get(pos), ">") { angle = angle.saturating_sub(1); }
        if angle == 0 && symbol(tokens.get(pos), ",") { clause = pos + 1; }
        keep.push(tokens[pos].clone());
        pos += 1;
    }
    if keep.last().is_some_and(|t| symbol(Some(t), ",")) { keep.pop(); }
    if !keep.is_empty() { keep.insert(0, tokens[start].clone()); }
    tokens.splice(start..pos, keep);
    Ok(domains)
}

pub(in crate::parser) fn closed(tokens: &[Token], constants: &BTreeMap<String, Expression>) -> Result<u64, Diagnostic> {
    let mut reader = Reader { params: &[], domains: &Domains::default(), constants, tokens, cursor: 0 };
    let value = reader.expr(0, 0)?;
    if reader.cursor != tokens.len() { return Err(refuse(&tokens[reader.cursor], "expected linear size arithmetic")); }
    value.at(|_, _| unreachable!()).ok_or_else(|| refuse(&tokens[0], "size is outside U64"))
}

fn straight(tokens: &[Token], params: &[Parameter], domains: &Domains,
    constants: &BTreeMap<String, Expression>, patterns: &std::collections::BTreeSet<String>) -> Result<Vec<Size>, Diagnostic> {
    let mut sizes = Vec::new();
    let mut read = |start: usize, end: usize| -> Result<(), Diagnostic> {
        let term = &tokens[start..end];
        // An associated size is tied to the selected head. Only the
        // checker has the bounds that establish its intermediate steps.
        if term.iter().any(|t| symbol(Some(t), ".")) { return Ok(()); }
        let refined = term.len() == 1 && params.iter().enumerate().any(|(i, p)| {
            p.kind == "U64" && word(term.first()) == Some(&p.name) && (domains.ranges[i].endpoints() != (0, u64::MAX)
                || (start != 0 && symbol(tokens.get(start - 1), ";")))
        });
        if !refined && (term.len() < 2 || !term.iter().any(|t| matches!(t.kind, Kind::Symbol("+" | "-" | "*")))) { return Ok(()); }
        if term.iter().any(|t| matches!(t.kind, Kind::Symbol("<" | ">" | "[" | "]"))) { return Ok(()); }
        let mut reader = Reader { params, domains, constants, tokens: term, cursor: 0 };
        let form = reader.expr(0, 0)?;
        if reader.cursor != term.len() { return Err(refuse(&term[reader.cursor], "expected linear size arithmetic")); }
        // The checked proof can be relational even when interval
        // endpoints alone exceed U64. The full range is always safe.
        let domain = Domain { lo: form.extreme(domains, false).unwrap_or(0), hi: form.extreme(domains, true).unwrap_or(u64::MAX) };
        sizes.push(Size { range: start..end, form, domain });
        Ok(())
    };
    for (i, token) in tokens.iter().enumerate() {
        if symbol(Some(token), ";") {
            if let Some(len) = tokens[i+1..].iter().position(|t| matches!(t.kind, Kind::Symbol("]") | Kind::Newline)) {
                read(i + 1, i + 1 + len)?;
            }
        } else if let Some(name) = word(Some(token))
            // A declaration introduces binders. In particular, a plus
            // between their trait bounds is not an arithmetic operator.
            && (i == 0 || !matches!(word(tokens.get(i-1)), Some("fn" | "type" | "trait" | "gen")))
            && symbol(tokens.get(i+1), "<")
            && let Some((close, commas)) = super::list(tokens, i + 1)
            && (patterns.contains(name) || symbol(tokens.get(close+1), "(")
                || (i > 0 && symbol(tokens.get(i-1), ".") && name.starts_with(|c: char| c.is_ascii_uppercase()))) {
            let mut start = i + 2;
            for end in commas.into_iter().chain([close]) { read(start, end)?; start = end + 1; }
        }
    }
    sizes.sort_by_key(|size| size.range.start);
    Ok(sizes)
}

pub(super) struct Edit {
    range: Range<usize>,
    action: Action,
}

enum Action {
    Fold(Size),
    Select([Arm; 2]),
}

#[derive(Default)]
struct Arm {
    reachable: bool,
    body: Range<usize>,
    edits: Vec<Edit>,
}

fn number(value: Value) -> u64 {
    match value { Value::U64(n) => n, Value::Bool(b) => b.into() }
}

fn compare(x: u64, op: &str, y: u64) -> bool {
    match op {
        "==" => x == y, "!=" => x != y, "<" => x < y,
        "<=" => x <= y, ">" => x > y, ">=" => x >= y,
        _ => unreachable!("checked comparison"),
    }
}

// In a shared body, eliminate only branches ruled out by the
// declaration or enclosing arm. Preserve the other conditions for
// specialization. Work from right to left so all ranges remain valid.
pub(super) fn shared(ts: &mut Vec<Token>, edits: &[Edit], params: &[Parameter]) {
    for edit in edits.iter().rev() {
        let arms = match &edit.action {
            Action::Select(arms) => arms,
            Action::Fold(size) => {
                let at = &ts[edit.range.start];
                // A normalized argument with one unit coefficient is
                // the original scalar parameter. Its interval is a
                // premise, never part of its identity. An array extent
                // still needs its representation as a size expression.
                let argument = edit.range.start > 0 && !symbol(ts.get(edit.range.start - 1), ";");
                if argument && edit.range.len() == 1 && word(Some(at)).is_some_and(|name|
                    params.iter().any(|p| p.name == name)) {
                    continue;
                }
                if argument && size.form.base == 0 && size.form.factors.len() == 1
                    && let Some((&slot, &1)) = size.form.factors.first_key_value() {
                    let token = Token { kind: Kind::Name(params[slot].name.clone()), span: at.span.clone() };
                    ts.splice(edit.range.clone(), [token]);
                } else {
                    let replacement = size.symbolic(at, params);
                    ts.splice(edit.range.clone(), replacement);
                }
                continue;
            }
        };
        if let Some(skipped) = arms.iter().position(|a| !a.reachable) {
            let chosen = &arms[1-skipped];
            let mut body = ts[chosen.body.clone()].to_vec();
            shared(&mut body, &chosen.edits, params);
            ts.splice(edit.range.clone(), body);
        } else {
            for arm in arms.iter().rev().filter(|a| !a.edits.is_empty()) {
                let mut body = ts[arm.body.clone()].to_vec();
                shared(&mut body, &arm.edits, params);
                ts.splice(arm.body.clone(), body);
            }
        }
    }
}

// Intersect a single-variable comparison with the incoming interval.
// A disequality can leave a hole. Retain its interval hull in that case.
fn refine(left: &Form, op: &str, right: &Form, yes: bool, domains: &mut [Domain]) -> bool {
    let mut slots = left.factors.keys().chain(right.factors.keys());
    let Some(&slot) = slots.next() else {
        return compare(left.base as u64, op, right.base as u64) == yes;
    };
    if slots.any(|&other| slot != other) { return true; }
    let d = &mut domains[slot];
    let diff = |x| {
        let at = |t: &Form| t.at(|_, _| x).expect("bounded linear comparison");
        i128::from(at(left)) - i128::from(at(right))
    };
    let low = diff(d.lo);
    let high = diff(d.hi);
    if low == high { return compare(low.max(0) as u64, op, (-low).max(0) as u64) == yes; }
    let mut op = match (op, yes) {
        (op, true) => op, ("==", _) => "!=", ("!=", _) => "==",
        ("<", _) => ">=", ("<=", _) => ">", (">", _) => "<=", _ => "<",
    };
    let descending = low > high;
    if descending {
        op = match op { "<" => ">", ">" => "<", ">=" => "<=", "<=" => ">=", same => same };
    }
    // Use a wider exclusive endpoint so MAX remains an ordinary input.
    let first = |threshold| {
        let (mut lo, mut hi) = (d.lo as u128, d.hi as u128 + 1);
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let delta = diff(mid as u64);
            let value = if descending { -delta } else { delta };
            if value < threshold { lo = mid + 1; } else { hi = mid; }
        }
        lo
    };
    let (lo, hi) = (d.lo as u128, d.hi as u128 + 1);
    let (a, b) = match op {
        "<" => (lo, first(0)), "<=" => (lo, first(1)),
        ">" => (first(1), hi), ">=" => (first(0), hi),
        "==" => (first(0), first(1)),
        _ if low == 0 => (first(1), hi),
        _ if high == 0 => (lo, first(0)),
        _ => (lo, hi),
    };
    if a >= b { return false; }
    *d = Domain { lo: a as u64, hi: (b - 1) as u64 };
    true
}

pub(super) fn check(tokens: &[Token], params: &[Parameter], domains: &Domains,
    constants: &BTreeMap<String, Expression>, patterns: &std::collections::BTreeSet<String>) -> Result<Vec<Edit>, Diagnostic> {
    let checker = Branches { params, constants, patterns };
    checker.block(tokens, domains, 0)
}

struct Branches<'a> {
    params: &'a [Parameter],
    constants: &'a BTreeMap<String, Expression>,
    patterns: &'a std::collections::BTreeSet<String>,
}

impl Branches<'_> {
    fn condition(&self, at: &Token, ts: &[Token], domains: &Domains) -> Result<(Form, &'static str, Form), Diagnostic> {
        if let [Token { kind: Kind::Name(name), .. }] = ts
            && let Some(i) = self.params.iter().position(|p| p.name == *name && p.kind == "Bool") {
            return Ok((Form { base: 0, factors: BTreeMap::from([(i, 1)]) }, "==", Form::literal(1)));
        }
        let mut r = Reader { params: self.params, domains, constants: self.constants, tokens: ts, cursor: 0 };
        let bad = || refuse(at, "static if needs a Bool parameter or a linear size comparison");
        if ts.is_empty() { return Err(bad()); }
        let lhs = r.expr(0, 0)?;
        let Some(Token { kind: Kind::Symbol(op @ ("==" | "!=" | "<" | ">" | "<=" | ">=")), .. }) = ts.get(r.cursor) else { return Err(bad()); };
        r.cursor += 1;
        let rhs = r.expr(0, 0)?;
        if r.cursor != ts.len() { return Err(bad()); }
        Ok((lhs, op, rhs))
    }

    fn block(&self, ts: &[Token], domains: &Domains, depth: usize) -> Result<Vec<Edit>, Diagnostic> {
        let mut edits = Vec::new();
        let mut start = 0;
        loop {
            let end = ts[start..].windows(2).position(|t| word(t.first()) == Some("static") && word(t.get(1)) == Some("if"))
                .map_or(ts.len(), |i| start + i);
            for size in straight(&ts[start..end], self.params, domains, self.constants, self.patterns)? {
                edits.push(Edit { range: start + size.range.start..start + size.range.end, action: Action::Fold(size) });
            }
            if end == ts.len() { break; }
            let at = &ts[end];
            if depth >= 60 { return Err(refuse(at, "static branch nesting exceeds 60 levels")); }
            let malformed = || refuse(at, "expected a static condition and indented block");
            let colon = ts[end..].iter().position(|t| t.kind == Kind::Newline)
                .and_then(|n| n.checked_sub(1)).map(|n| end + n).ok_or_else(malformed)?;
            if colon < end + 2 || !symbol(ts.get(colon), ":") { return Err(malformed()); }
            let guard = &ts[end+2..colon];
            let comparison = if guard.iter().any(|t| symbol(Some(t), ".")) {
                // Associated constants require a selected trait. Keep
                // both arms for the checker in the enclosing scope.
                None
            } else { Some(self.condition(at, guard, domains)?) };
            let mut arms = [Arm::default(), Arm::default()];
            start = colon + 2;
            for (i, arm) in arms.iter_mut().enumerate() {
                let mut local = domains.clone();
                arm.reachable = match &comparison {
                    None => true,
                    Some((left, op, right)) => local.assume(left, op, right, i == 0)
                        .ok_or_else(|| refuse(at, "size guard exceeds the arithmetic budget"))?,
                };
                if i == 1 {
                    let keyword = start + usize::from(word(ts.get(start)) == Some("static"));
                    if word(ts.get(keyword)) != Some("else") { break; }
                    if !symbol(ts.get(keyword+1), ":") || !matches!(ts.get(keyword+2).map(|t| &t.kind), Some(Kind::Newline)) {
                        return Err(malformed());
                    }
                    start = keyword + 3;
                }
                let close = super::super::static_if::block(ts, start, at)?;
                if arm.reachable {
                    arm.body = start + 1..close;
                    arm.edits = self.block(&ts[arm.body.clone()], &local, depth + 1)?;
                }
                start = close + 1;
            }
            edits.push(Edit { range: end..start, action: Action::Select(arms) });
        }
        Ok(edits)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interval_hulls_cover_exactly_the_reachable_extremes() {
        for slope in -3..=3 {
            for offset in [0, 4, 8, 12, 24, 43, 50] {
                let x = Form { base: 24, factors: BTreeMap::from([(0, slope)]) };
                let y = Form::literal(offset);
                for op in ["==", "!=", "<", "<=", ">", ">="] {
                    for yes in [true, false] {
                        let mut range = [Domain { lo: 0, hi: 8 }];
                        let expected = (0..=8).filter(|n| {
                            compare(x.at(|_, _| *n).unwrap(), op, offset) == yes
                        }).collect::<Vec<_>>();
                        assert_eq!(refine(&x, op, &y, yes, &mut range), !expected.is_empty());
                        if !expected.is_empty() {
                            assert_eq!(range[0].lo, expected[0]);
                            assert_eq!(range[0].hi, *expected.last().unwrap());
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn upper_endpoint_survives_inclusive_and_exclusive_comparisons() {
        let x = Form { base: 0, factors: BTreeMap::from([(0, 1)]) };
        let y = Form::literal(u64::MAX);
        let mut range = [Domain { lo: 0, hi: u64::MAX }];
        assert!(refine(&x, "<", &y, false, &mut range));
        assert_eq!(range[0].lo, u64::MAX);
        assert!(!refine(&x, "!=", &y, true, &mut range));
    }
}
