//! The parser marks scalar arguments for interning as kinded constants.
//! A compiler-owned bound grants one operation, reading the value. The normal function checker
//! sees a single generic body even when there are no calls.
use super::{DefaultArg, Diagnostic, Expansion, Kind, Pattern, Token, Value, declares, list, refuse, sizes, symbol, word};
use std::collections::{BTreeMap, BTreeSet};

// Carry the distinction between a value expression and an explicit
// parameter until the enclosing call has been found. Resolve names to
// slots in the same scope as ordinary type arguments.
const FORWARD: &str = "Witchy#Forward#";

pub(super) fn open(ts: &[Token]) -> bool {
    word(ts.first()).is_some_and(|s| s.starts_with(FORWARD) || s.starts_with("Witchy#Linear#"))
}

// A forwarded parameter never becomes a type just because an
// unbounded record has no formation predicates to check.
pub(super) fn unmark(ts: &mut [Token], scalar: &BTreeSet<String>) -> Result<(), Diagnostic> {
    for i in 1..ts.len() {
        if !symbol(ts.get(i), "<") { continue; }
        let Some(name) = word(ts.get(i-1)) else { continue };
        if !name.starts_with(|c: char| c.is_ascii_uppercase()) || name.starts_with("Witchy#") ||
            scalar.contains(name) || (i >= 2 && symbol(ts.get(i-2), ".")) { continue; }
        let Some((close, commas)) = list(ts, i) else { continue; };
        let mut start = i+1;
        for end in commas.into_iter().chain([close]) {
            if open(&ts[start..end]) {
                return Err(refuse(&ts[start], format!("a const argument cannot fill a type parameter of `{name}`")));
            }
            start = end+1;
        }
    }
    for t in ts {
        if let Kind::Name(name) = &mut t.kind && name.starts_with(FORWARD) {
            let Some((_, slot)) = name[FORWARD.len()..].split_once('#') else { return Err(refuse(t, "invalid scalar argument")); };
            *name = slot.to_owned();
        }
    }
    Ok(())
}

impl Pattern {
    fn scalar(&self) -> bool {
        let Some(at) = self.name else { return false };
        let tokens = &self.tokens;
        if at > 0 && matches!(word(tokens.get(at-1)), Some("type" | "trait")) {
            return true;
        }
        if at == 0 || word(tokens.get(at-1)) != Some("fn")
            || !(symbol(tokens.get(at+1), "(") || symbol(tokens.get(at+1), "<"))
            || tokens[..at].iter().any(|t| word(Some(t)) == Some("gen")) {
            return false;
        }
        true
    }
}

fn named(name: &str) -> Kind { Kind::Name(name.to_owned()) }
fn interface(kind: &str) -> Kind { Kind::Name(format!("Witchy#Const{kind}")) }
fn marker(value: Value) -> Kind { Kind::Name(format!("Witchy#{}#{}", value.kind(), value.key())) }

fn put(out: &mut Vec<Token>, at: &Token, words: impl IntoIterator<Item=Kind>) {
    out.extend(words.into_iter().map(|kind| Token { kind, span: at.span.clone() }));
}

pub(super) fn call(out: &mut Vec<Token>, start: &Token, end: &Token, types: Vec<Token>, args: &[Value]) {
    out.push(start.clone());
    put(out, start, [Kind::Symbol("<")]);
    if !types.is_empty() {
        out.extend(types);
        put(out, start, [Kind::Symbol(",")]);
    }
    for (i, &value) in args.iter().enumerate() {
        if i > 0 { put(out, start, [Kind::Symbol(",")]); }
        put(out, start, [marker(value)]);
    }
    put(out, end, [Kind::Symbol(">")]);
}

// Reintroduce the individual bounds as ordinary signature predicates.
// They are available inside forwarded calls, including in another module.
// Relations continue to be checked against the whole argument tuple.
fn intervals(ts: &mut Vec<Token>, pattern: &Pattern) {
    let mut clauses = Vec::new();
    let mut append = |name: &str, op: &'static str, n| {
        if !clauses.is_empty() { put(&mut clauses, &ts[0], [Kind::Symbol(",")]); }
        put(&mut clauses, &ts[0], [named(name), Kind::Symbol(op), Kind::Integer(n)]);
    };
    for (param, range) in pattern.consts.iter().zip(&pattern.domains.ranges) {
        if param.kind != "U64" { continue; }
        let (lo, hi) = range.endpoints();
        if lo == hi { append(&param.name, "==", lo); }
        else {
            if lo > 0 { append(&param.name, ">=", lo); }
            if hi < u64::MAX { append(&param.name, "<=", hi); }
        }
    }
    if clauses.is_empty() { return; }
    let mut end = ts.iter().position(|t| t.kind == Kind::Newline).unwrap_or(ts.len());
    if end > 0 && symbol(ts.get(end-1), ":") { end -= 1; }
    let prefix = if ts[..end].iter().any(|t| word(Some(t)) == Some("where")) { Kind::Symbol(",") } else { named("where") };
    clauses.insert(0, Token { kind: prefix, span: ts[0].span.clone() });
    ts.splice(end..end, clauses);
}

pub(super) fn body(out: &mut Vec<Token>, pattern: &Pattern, constants: &BTreeMap<String, super::Expression>) {
    let mut ts = pattern.tokens.clone();
    super::sizes::shared(&mut ts, &pattern.sizes, &pattern.consts);
    let name = pattern.name.unwrap_or_else(|| ts.iter().position(|t| word(Some(t)) == Some("impl")).expect("impl header"));
    let data = name > 0 && word(ts.get(name - 1)) == Some("type");
    // Impl premises constrain applicability after header selection.
    // Keep them in the same form used by data formation.
    let relations = data || pattern.name.is_none();
    if !relations { intervals(&mut ts, pattern); }
    let from = out.len();
    let mut end = ts.iter().position(|t| t.kind == Kind::Newline).unwrap_or(ts.len());
    if end > 0 && symbol(ts.get(end-1), ":") { end -= 1; }
    if data && let Some(alias) = ts[..end].iter().position(|t| symbol(Some(t), "=")) {
        end = alias;
    }
    let at = &ts[name];
    out.extend_from_slice(&ts[..=name]);
    let mut start = name + 1;
    if symbol(ts.get(start), "<") {
        let (close, _) = list(&ts, start).expect("retained type argument list");
        // A scalar can also occur in an earlier type parameter's
        // bounds, e.g. T: Capacity<N>. Keep that use as an input.
        for i in start..close {
            if let Some(n) = word(ts.get(i)) && let Some(p) = pattern.consts.iter().find(|p| p.name == n)
                && matches!(ts[i-1].kind, Kind::Symbol("<" | ","))
                && matches!(ts[i+1].kind, Kind::Symbol(">" | ",")) {
                put(out, &ts[i], [Kind::Name(format!("{FORWARD}{}#{n}", p.kind))]);
            } else { out.push(ts[i].clone()); }
        }
        put(out, at, [Kind::Symbol(",")]);
        start = close + 1;
    } else {
        put(out, at, [Kind::Symbol("<")]);
    }
    for (i, param) in pattern.consts.iter().enumerate() {
        if i > 0 { put(out, at, [Kind::Symbol(",")]); }
        put(out, at, [named(&param.name), Kind::Symbol(":"), named("Any"), Kind::Symbol("+"), interface(&param.kind)]);
    }
    put(out, at, [Kind::Symbol(">")]);
    // A scalar forwarded as an explicit argument passes its type
    // witness, while an ordinary expression reads the scalar value.
    let mut arguments = BTreeSet::new();
    for i in start..ts.len() {
        if symbol(ts.get(i), "<") && word(ts.get(i-1)).is_some()
            && let Some((close, commas)) = list(&ts, i)
            && (symbol(ts.get(close+1), "(") || word(ts.get(i-1)).is_some_and(|n| n.starts_with(|c: char| c.is_ascii_uppercase()))) {
            let mut begin = i+1;
            for end in commas.into_iter().chain([close]) {
                if end == begin+1 { arguments.insert(begin); }
                begin = end+1;
            }
        }
    }
    // The size pass has checked the grammar, reachability and every
    // intermediate of these guards. Keep both possible arms for the
    // checker. The instance pass evaluates the closed comparison.
    let mut guard = false;
    for (i, t) in ts.iter().enumerate().skip(start) {
        if i == end {
            if relations { pattern.domains.data_relations(&pattern.consts).clauses(&pattern.consts, at, from, out); }
            else { pattern.domains.clauses(&pattern.consts, at, from, out); }
        }
        if word(Some(t)) == Some("static") {
            if word(ts.get(i+1)) == Some("else") { continue; }
            if word(ts.get(i+1)) == Some("if") { guard = true; continue; }
        }
        if symbol(Some(t), ":") { guard = false; }
        if !symbol(ts.get(i-1), ".") && let Some(n) = word(Some(t))
            && let Some(p) = pattern.consts.iter().find(|p| n == p.name) {
            if arguments.contains(&i) {
                put(out, t, [Kind::Name(format!("{FORWARD}{}#{n}", p.kind))]);
            } else {
                out.push(t.clone());
                put(out, t, [Kind::Symbol("."), named("VALUE")]);
            }
        } else if guard && let Some(n) = word(Some(t)) && n != "if"
            && let Some(super::Expression::Integer(value)) = constants.get(n) {
            put(out, t, [Kind::Integer(*value)]);
        } else {
            out.push(t.clone());
        }
    }
}

pub(super) fn declarations(out: &mut Vec<Token>, at: &Token, kinds: [bool;2]) {
    use Kind::{Dedent, Indent, Newline, Symbol as S};
    for (need, kind) in kinds.into_iter().zip(["U64","Bool"]) {
        if need {
            put(out, at, [named("pub"),named("trait"),interface(kind),S(":"),Newline,Indent,
                named("const"),named("VALUE"),S(":"),named(kind),Newline,Dedent]);
        }
    }
}

impl Expansion<'_> {
    // A layout-dependent declaration makes its callers dependent too.
    // Propagate along reverse edges once. A recursive group of scalar
    // functions may retain its generic signatures together.
    pub(super) fn shared_functions(&mut self) {
        let mut callers: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        let mut pending = Vec::new();
        // A uniform impl and its nominal type share a header. If
        // either needs an expanded dependency, keep them together.
        for p in &self.impls {
            let (owner, _) = p.of.as_ref().expect("checked impl header");
            for t in &p.tokens {
                if let Some(other) = word(Some(t)) && self.named.contains_key(other) && other != owner {
                    callers.entry(other).or_default().push(owner);
                }
            }
        }
        for (name, p) in &self.named {
            if !p.scalar() {
                pending.push(name.as_str());
                continue;
            }
            self.scalar.insert(name.clone());
            for (i, t) in p.tokens.iter().enumerate().skip(p.name.unwrap() + 1) {
                if let Some(other) = word(Some(t)) && self.named.contains_key(other)
                    && !(symbol(p.tokens.get(i-1), ".") && self.methods.contains(other)) {
                    callers.entry(other).or_default().push(name);
                }
            }
        }
        while let Some(name) = pending.pop() {
            self.scalar.remove(name);
            if let Some(parents) = callers.remove(name) {
                for parent in parents {
                    if self.scalar.remove(parent) { pending.push(parent); }
                }
            }
        }
        for name in &self.scalar {
            let p = &self.named[name];
            self.anchor.get_or_insert_with(|| p.tokens[p.name.unwrap()].clone());
            for param in &p.consts { self.kinds[usize::from(param.kind == "Bool")] = true; }
        }
    }

    // Open arguments are checked against the signature of the selected
    // callee, including its intervals. Defaults may repeat an open slot.
    pub(super) fn forwarded(&self, p: &Pattern, at: &Token, args: &[&[Token]]) -> Result<Vec<Token>, Diagnostic> {
        if args.len() > p.consts.len() { return Err(refuse(at, "too many const arguments")); }
        let mut out = Vec::new();
        let mut ranges: Vec<std::ops::Range<usize>> = Vec::new();
        for (i, param) in p.consts.iter().enumerate() {
            if i > 0 { put(&mut out, at, [Kind::Symbol(",")]); }
            let start = out.len();
            if let Some(arg) = args.get(i) {
                if open(arg) {
                    let kind = word(arg.first()).and_then(|name| name.strip_prefix(FORWARD))
                        .and_then(|text| text.split_once('#')).map_or("U64", |(kind, _)| kind);
                    if kind != param.kind {
                        return Err(refuse(&arg[0], format!("const parameter `{}` expects `{}`, got `{kind}`", param.name, param.kind)));
                    }
                    out.extend_from_slice(arg);
                }
                else if let Some(v) = self.value(arg) {
                    if v.kind() != param.kind {
                        return Err(refuse(at, format!("const parameter `{}` expects `{}`, got `{}`", param.name, param.kind, v.kind())));
                    }
                    put(&mut out, at, [marker(v)]);
                }
                else { return Err(refuse(at, "expected a scalar argument")); }
            } else {
                match param.default {
                    Some(DefaultArg::Literal(v)) => put(&mut out, at, [marker(v)]),
                    Some(DefaultArg::Earlier(slot)) => out.extend_from_within(ranges[slot].clone()),
                    None => return Err(refuse(at, format!("missing const argument `{}`", param.name))),
                }
            }
            ranges.push(start..out.len());
        }
        Ok(out)
    }

    // A method owns its binders even if the surrounding impl has
    // parameters of its own. Never key a choice of method by spelling.
    pub(super) fn methods(&mut self, ts: &[Token]) -> Result<Option<Vec<Token>>, Diagnostic> {
        let mut out = Vec::new();
        let mut copied = 0;
        let mut pos = 0;
        while pos < ts.len() {
            let i = pos;
            pos += 1;
            if !matches!(word(ts.get(i)), Some("fn" | "type")) || !symbol(ts.get(i+2), "<") { continue; }
            let Some(name) = word(ts.get(i+1)) else { continue };
            let Some((end, _)) = list(ts, i+2) else { continue };
            if !(i+3..end).any(|j| declares(ts, j)) { continue; }
            pos = super::declaration_end(ts, i);
            if word(ts.get(i)) == Some("type") {
                // These inputs extend only the equation and its bounds.
                // Keep the ordered binders for associated_parameters.
                // A nested nominal application must still see the
                // forwarded kind before ordinary const expansion.
                let mut family = ts[i..pos].to_vec();
                let mut params = Vec::new();
                for j in (i+3..end).filter(|&j| declares(ts, j)) {
                    let (Some(param), Some(kind @ ("U64" | "Bool"))) =
                        (word(ts.get(j+1)), word(ts.get(j+3))) else {
                        return Err(refuse(&ts[j], "a family constant has kind U64 or Bool"));
                    };
                    if (0..i).take_while(|&k| ts[k].kind != Kind::Newline)
                        .any(|k| declares(ts, k) && word(ts.get(k+1)) == Some(param)) {
                        return Err(refuse(&ts[j+1], "a family parameter must have a fresh name"));
                    }
                    self.anchor.get_or_insert_with(|| ts[j].clone());
                    self.kinds[usize::from(kind == "Bool")] = true;
                    family[j-i].kind = named("Witchy#FamilyConst");
                    params.push(super::Parameter { name: param.to_owned(), kind: kind.to_owned(), default: None });
                }
                let domains = sizes::Domains::new(vec![sizes::Domain { lo: 0, hi: u64::MAX }; params.len()]);
                let names = family.windows(2).filter(|pair| symbol(pair.get(1), "<"))
                    .filter_map(|pair| word(pair.first()).map(str::to_owned)).collect();
                let edits = sizes::check(&family, &params, &domains, self.constants, &names)?;
                sizes::shared(&mut family, &edits, &params);
                for k in end+1-i..family.len() {
                    if matches!(family[k-1].kind, Kind::Symbol("<" | ","))
                        && (symbol(family.get(k+1), ">") || symbol(family.get(k+1), ","))
                        && let Some(name) = word(family.get(k))
                        && let Some(param) = params.iter().find(|p| p.name == name) {
                        family[k].kind = Kind::Name(format!("{FORWARD}{}#{}", param.kind, param.name));
                    }
                }
                out.extend_from_slice(&ts[copied..i]);
                out.extend(family);
                copied = pos;
                continue;
            }
            let (mut tokens, consts) = self.parameters(&ts[i..pos], 2, true)?;
            for j in (0..i).take_while(|&j| ts[j].kind != Kind::Newline) {
                if declares(ts, j) && consts.iter().any(|p| word(ts.get(j+1)) == Some(&p.name)) {
                    return Err(refuse(&ts[i+1], "a method cannot repeat a const parameter of its impl or trait"));
                }
            }
            let domains = sizes::domains(&mut tokens, &consts, self.constants)?;
            let sizes = sizes::check(&tokens, &consts, &domains, self.constants, &BTreeSet::new())?;
            let method = Pattern { tokens, consts, domains, sizes, name: Some(1), of: None };
            if !method.scalar() {
                return Err(refuse(&ts[i+1], "a method const parameter currently needs scalar uses"));
            }
            self.anchor.get_or_insert_with(|| ts[i+1].clone());
            for p in &method.consts { self.kinds[usize::from(p.kind == "Bool")] = true; }
            self.methods.insert(name.to_string());
            out.extend_from_slice(&ts[copied..i]);
            body(&mut out, &method, self.constants);
            copied = pos;
        }
        if copied == 0 { return Ok(None); }
        out.extend_from_slice(&ts[copied..]);
        Ok(Some(out))
    }

    // Rewrite only scalar arguments of a method call. The receiver and
    // trait resolution determine the parameter kinds after parsing.
    pub(super) fn method_arguments(&mut self, ts: &mut Vec<Token>) -> Result<(), Diagnostic> {
        let mut changes = Vec::new();
        for i in 1..ts.len() {
            if !symbol(ts.get(i-1), ".") || !word(ts.get(i)).is_some_and(|name| self.methods.contains(name))
                || !symbol(ts.get(i+1), "<") { continue; }
            let Some((close, commas)) = list(ts, i+1) else { continue };
            if !symbol(ts.get(close+1), "(") { continue; }
            let mut start = i+2;
            for end in commas.into_iter().chain([close]) {
                let arg = &ts[start..end];
                let value = if arg.iter().any(|t| matches!(t.kind, Kind::Symbol("+" | "-" | "*")))
                    && arg.iter().all(|t| matches!(t.kind, Kind::Name(_) | Kind::Integer(_) | Kind::Symbol("(" | ")" | "+" | "-" | "*"))) {
                    Some(Value::U64(sizes::closed(arg, self.constants)?))
                } else { self.value(arg) };
                if let Some(value) = value {
                    self.kinds[usize::from(value.kind() == "Bool")] = true;
                    changes.push((start..end, value));
                }
                start = end+1;
            }
        }
        for (range, value) in changes.into_iter().rev() {
            ts[range.start].kind = marker(value);
            ts.drain(range.start+1..range.end);
        }
        Ok(())
    }
}
