//! Infer scalar arguments from definite array lengths. All guesses are
//! checked again against the instantiated signature by ordinary checking.
use super::{Diagnostic, Expression, Kind, Reader, Token, Value, refuse, symbol, word};
use super::super::{Pattern, list};
use std::collections::BTreeMap;

fn parts<'a>(ts: &'a [Token], end: &str) -> Option<Vec<&'a [Token]>> {
    let mut depth = 0usize;
    let mut start = 0;
    let mut args = Vec::new();
    for (i, token) in ts.iter().enumerate() {
        match token.kind {
            Kind::Symbol(s) if depth == 0 && s == end => {
                if start < i { args.push(&ts[start..i]); }
                return Some(args);
            }
            Kind::Symbol(",") if depth == 0 => {
                args.push(&ts[start..i]);
                start = i + 1;
            }
            Kind::Symbol("[" | "(" | "<") => depth += 1,
            Kind::Symbol("]" | ")" | ">") => depth = depth.checked_sub(1)?,
            Kind::Newline | Kind::End => return None,
            _ => {}
        }
    }
    None
}

fn array(ts: &[Token]) -> Option<&[Token]> {
    let ts = if symbol(ts.first(), "&") { &ts[1..] } else { ts };
    let ts = if word(ts.first()) == Some("mut") { &ts[1..] } else { ts };
    if !symbol(ts.first(), "[") { return None; }
    Some(&ts[1..])
}

fn length(ts: &[Token]) -> Option<&[Token]> {
    let contents = array(ts)?;
    let mut depth = 0usize;
    let mut start = None;
    for (i, token) in contents.iter().enumerate() {
        match token.kind {
            Kind::Symbol("[") => depth += 1,
            Kind::Symbol("]") if depth == 0 => return start.map(|j| &contents[j..i]),
            Kind::Symbol("]") => depth -= 1,
            Kind::Symbol(";") if depth == 0 => start = Some(i + 1),
            Kind::Newline => return None,
            _ => {}
        }
    }
    None
}

fn actual<'a>(before: &'a [Token], arg: &'a [Token], constants: &BTreeMap<String, Expression>) -> Option<u64> {
    let known = |ts: &[Token]| {
        if let Some(term) = length(ts) {
            if term.is_empty() { return None; }
            return super::closed(term, constants).ok();
        }
        let elems = parts(array(ts)?, "]")?;
        Some(elems.len() as u64)
    };
    if array(arg).is_some() { return known(arg); }
    let name = word(arg.last())?;
    if !matches!(arg, [_] | [Token { kind: Kind::Symbol("&"), .. }, _]) { return None; }
    // Skip completed lexical scopes. Stop at shadowing, even if the
    // nearer binding's type cannot be recovered here.
    let mut depth = 0usize;
    for (i, tok) in before.iter().enumerate().rev() {
        match tok.kind {
            Kind::Dedent => depth += 1,
            Kind::Indent if depth > 0 => depth -= 1,
            _ if depth > 0 => continue,
            _ if word(Some(tok)) == Some("fn") => break,
            _ if word(Some(tok)) == Some(name) => {
                let rest = &before[i + 1..];
                if symbol(rest.first(), ":") {
                    return super::closed(length(&rest[1..]).filter(|ts| !ts.is_empty())?, constants).ok();
                }
                if i > 0 && matches!(word(before.get(i-1)), Some("let" | "mut")) {
                    return if symbol(rest.first(), "=") { known(&rest[1..]) } else { None };
                }
            }
            _ => {}
        }
    }
    None
}

// Fraction-free elimination. Reject arithmetic exhaustion, underdetermined
// systems and fractional roots. Never choose a value by trying candidates.
fn solve(mut rows: Vec<Vec<i128>>, n: usize) -> Option<Vec<u64>> {
    if rows.len() < n { return None; }
    for col in 0..n {
        let pivot = (col..rows.len()).find(|&i| rows[i][col] != 0)?;
        rows.swap(col, pivot);
        for i in col + 1..rows.len() {
            let factor = rows[i][col];
            if factor == 0 { continue; }
            for j in col+1..=n {
                rows[i][j] = rows[i][j].checked_mul(rows[col][col])?
                    .checked_sub(factor.checked_mul(rows[col][j])?)?;
            }
        }
    }
    if rows[n..].iter().any(|r| r[n] != 0) { return None; }
    let mut result = vec![0u64; n];
    for i in (0..n).rev() {
        let mut rhs = rows[i][n];
        for j in i+1..n {
            rhs = rhs.checked_sub(rows[i][j].checked_mul(result[j].into())?)?;
        }
        if rhs.checked_rem(rows[i][i])? != 0 { return None; }
        result[i] = rhs.checked_div(rows[i][i])?.try_into().ok()?;
    }
    Some(result)
}

pub(in crate::parser::const_generics) fn arguments(pattern: &Pattern, ts: &[Token], at: usize,
    constants: &BTreeMap<String, Expression>) -> Result<Option<Vec<Value>>, Diagnostic> {
    let Some(name) = pattern.name else { return Ok(None) };
    let head = &pattern.tokens;
    let mut open = name + 1;
    if symbol(head.get(open), "<") {
        let Some((close, _)) = list(head, open) else { return Ok(None) };
        open = close + 1;
    }
    if !symbol(head.get(open), "(") || !symbol(ts.get(at + 1), "(") { return Ok(None); }
    let Some(formals) = parts(&head[open+1..], ")") else { return Ok(None) };
    let Some(args) = parts(&ts[at+2..], ")") else { return Ok(None) };
    let n = pattern.consts.len();
    if n > 64 || pattern.consts.iter().any(|p| p.kind != "U64") { return Ok(None); }
    let mut rows = Vec::new();
    for (formal, arg) in formals.iter().zip(args) {
        let Some(colon) = formal.iter().position(|t| symbol(Some(t), ":")) else { continue };
        let Some(term) = length(&formal[colon+1..]) else { continue };
        if term.is_empty() { continue; }
        let Some(len) = actual(&ts[..at], arg, constants) else { continue };
        let mut r = Reader { tokens: term, cursor: 0, params: &pattern.consts, domains: &pattern.domains, constants };
        let form = r.expr(0, 0)?;
        if r.cursor != term.len() { continue; }
        let mut row = vec![0; n+1];
        for (i, k) in form.factors { row[i] = k; }
        row[n] = i128::from(len) - form.base;
        rows.push(row);
    }
    if rows.is_empty() { return Ok(None); }
    for (i, d) in pattern.domains.iter().enumerate() {
        if d.lo != d.hi { continue; }
        let mut row = vec![0; n+1];
        row[i] = 1;
        row[n] = d.lo.into();
        rows.push(row);
    }
    let roots = solve(rows, n).ok_or_else(|| {
        let names = pattern.consts.iter().map(|p| p.name.as_str()).collect::<Vec<_>>().join(", ");
        refuse(&ts[at], format!("array lengths do not determine one whole-number solution for {names}. Write explicit const arguments at this call"))
    })?;
    Ok(Some(roots.into_iter().map(Value::U64).collect()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn equations_require_a_unique_nonnegative_integer_solution_in_either_order() {
        for a in -2..=2 {
            for b in -2..=2 {
                for c in -2..=2 {
                    for d in -2..=2 {
                        let x = vec![a, b, a * 3 + b * 7];
                        let y = vec![c, d, c * 3 + d * 7];
                        let want = (a*d != b*c).then(|| vec![3, 7]);
                        assert_eq!(solve(vec![x.clone(), y.clone()], 2), want);
                        assert_eq!(solve(vec![y, x], 2), want);
                    }
                }
            }
        }
        assert_eq!(solve(vec![vec![2, 3]], 1), None);
        assert_eq!(solve(vec![vec![1, -1]], 1), None);
        assert_eq!(solve(vec![vec![2, 4], vec![1, 1]], 1), None);
    }
}
