//! Affine size expressions. Prove definedness at every operator in source
//! order before retaining a normalized form for substitution.
use super::{Diagnostic, Expression, Kind, Parameter, Token, Value, refuse, symbol, word};
use std::collections::BTreeMap;
use std::ops::Range;

#[derive(Clone, Copy)]
pub(super) struct Domain { lo: u64, hi: u64 }

impl Domain {
    pub(super) fn contains(self, n: u64) -> bool { self.lo <= n && n <= self.hi }
}

#[derive(Default)]
struct Form {
    base: i128,
    factors: BTreeMap<usize, i128>,
}

impl Form {
    fn literal(n: u64) -> Self { Self { base: n.into(), ..Self::default() } }

    fn at(&self, mut get: impl FnMut(usize, bool) -> u64) -> Option<u64> {
        let mut sum = self.base;
        for (&slot, &factor) in &self.factors {
            sum = sum.checked_add(factor.checked_mul(get(slot, factor < 0).into())?)?;
        }
        sum.try_into().ok()
    }

    fn operator(mut self, op: &Token, rhs: Self, domains: &[Domain]) -> Result<Self, Diagnostic> {
        let large = || refuse(op, "size expression exceeds the arithmetic budget");
        if symbol(Some(op), "*") {
            if !rhs.factors.is_empty() {
                if !self.factors.is_empty() { return Err(refuse(op, "a symbolic size product needs a known integer factor")); }
                return rhs.operator(op, self, domains);
            }
            self.base = self.base.checked_mul(rhs.base).ok_or_else(large)?;
            for f in self.factors.values_mut() { *f = f.checked_mul(rhs.base).ok_or_else(large)?; }
        } else {
            let sign = if symbol(Some(op), "-") { -1 } else { 1 };
            let add = |x: i128, y: i128| x.checked_add(y.checked_mul(sign)?);
            self.base = add(self.base, rhs.base).ok_or_else(large)?;
            for (slot, factor) in rhs.factors {
                let f = self.factors.entry(slot).or_default();
                *f = add(*f, factor).ok_or_else(large)?;
            }
        }
        self.factors.retain(|_, f| *f != 0);
        for max in [false, true] {
            self.at(|slot, negative| {
                let range = domains[slot];
                if max ^ negative { range.hi } else { range.lo }
            }).ok_or_else(|| refuse(op, "size expression may overflow or underflow U64 at this operation"))?;
        }
        Ok(self)
    }
}

struct Reader<'a> {
    params: &'a [Parameter],
    domains: &'a [Domain],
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
                    let d = self.domains[slot];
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
            lhs = lhs.operator(op, rhs, self.domains)?;
        }
        Ok(lhs)
    }
}

pub(super) struct Size {
    pub range: Range<usize>,
    form: Form,
}

impl Size {
    pub fn value(&self, args: &[Value]) -> Option<u64> {
        self.form.at(|slot, _| match args[slot] { Value::U64(n) => n, Value::Bool(_) => unreachable!("checked size parameter") })
    }
}

// Read a final list of comparisons to literal limits on a generic header.
pub(super) fn domains(tokens: &mut Vec<Token>, params: &[Parameter]) -> Result<Vec<Domain>, Diagnostic> {
    let mut ranges = vec![Domain { lo: 0, hi: u64::MAX }; params.len()];
    let line = tokens.iter().position(|t| t.kind == Kind::Newline).unwrap_or(tokens.len());
    let Some(start) = tokens[..line].iter().position(|t| word(Some(t)) == Some("where")) else { return Ok(ranges) };
    let mut pos = start + 1;
    let mut keep = Vec::new();
    let mut angle = 0usize;
    let mut clause = pos;
    while pos < line {
        if pos == clause && let Some(slot) = params.iter().position(|p| word(tokens.get(pos)) == Some(&p.name))
            && let Some(Token { kind: Kind::Symbol(op @ ("<=" | ">=" | "==" | ">" | "<")), .. }) = tokens.get(pos + 1) {
            let Some(Token { kind: Kind::Integer(limit), .. }) = tokens.get(pos+2) else {
                return Err(refuse(&tokens[pos], "a size bound needs a U64 literal"));
            };
            let d = &mut ranges[slot];
            let empty = || refuse(&tokens[pos], "contradictory size bounds");
            if params[slot].kind != "U64" { return Err(refuse(&tokens[pos], "a size bound needs a U64 parameter")); }
            match *op {
                "<" => d.hi = d.hi.min(limit.checked_sub(1).ok_or_else(empty)?),
                ">" => d.lo = d.lo.max(limit.checked_add(1).ok_or_else(empty)?),
                "<=" => d.hi = d.hi.min(*limit),
                ">=" => d.lo = d.lo.max(*limit),
                _ => { d.lo = d.lo.max(*limit); d.hi = d.hi.min(*limit); }
            }
            if d.lo > d.hi { return Err(empty()); }
            pos += 3;
            if symbol(tokens.get(pos), ",") { pos += 1; clause = pos; continue; }
            if pos != line && !symbol(tokens.get(pos), ":") { return Err(refuse(&tokens[pos], "expected the end of a size bound")); }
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
    Ok(ranges)
}

pub(in crate::parser) fn closed(tokens: &[Token], constants: &BTreeMap<String, Expression>) -> Result<u64, Diagnostic> {
    let mut reader = Reader { params: &[], domains: &[], constants, tokens, cursor: 0 };
    let value = reader.expr(0, 0)?;
    if reader.cursor != tokens.len() { return Err(refuse(&tokens[reader.cursor], "expected linear size arithmetic")); }
    value.at(|_, _| unreachable!()).ok_or_else(|| refuse(&tokens[0], "size is outside U64"))
}

pub(super) fn check(tokens: &[Token], params: &[Parameter], domains: &[Domain],
    constants: &BTreeMap<String, Expression>, patterns: &std::collections::BTreeSet<String>) -> Result<Vec<Size>, Diagnostic> {
    let mut sizes = Vec::new();
    let mut read = |start: usize, end: usize| -> Result<(), Diagnostic> {
        let term = &tokens[start..end];
        if term.len() < 2 || !term.iter().any(|t| matches!(t.kind, Kind::Symbol("+" | "-" | "*"))) { return Ok(()); }
        if term.iter().any(|t| matches!(t.kind, Kind::Symbol("<" | ">" | "[" | "]"))) { return Ok(()); }
        let mut reader = Reader { params, domains, constants, tokens: term, cursor: 0 };
        let form = reader.expr(0, 0)?;
        if reader.cursor != term.len() { return Err(refuse(&term[reader.cursor], "expected linear size arithmetic")); }
        sizes.push(Size { range: start..end, form });
        Ok(())
    };
    for (i, token) in tokens.iter().enumerate() {
        if symbol(Some(token), ";") {
            if let Some(len) = tokens[i+1..].iter().position(|t| matches!(t.kind, Kind::Symbol("]") | Kind::Newline)) {
                read(i + 1, i + 1 + len)?;
            }
        } else if word(Some(token)).is_some_and(|name| patterns.contains(name)) && symbol(tokens.get(i+1), "<")
            && let Some((close, commas)) = super::list(tokens, i + 1) {
            let mut start = i + 2;
            for end in commas.into_iter().chain([close]) { read(start, end)?; start = end + 1; }
        }
    }
    sizes.sort_by_key(|size| size.range.start);
    Ok(sizes)
}
