//! A scalar argument used only as a value is an ordinary type witness.
//! Its inaccessible marker implements one compiler-owned trait, with
//! the scalar as an associated constant. The normal function checker
//! sees a single generic body even when there are no calls.
use super::{Diagnostic, Expansion, Kind, Pattern, Token, Value, declares, list, refuse, sizes, symbol, word};
use std::collections::BTreeSet;

impl Pattern {
    pub(super) fn scalar(&self, names: &BTreeSet<String>) -> bool {
        let Some(at) = self.name else { return false };
        let tokens = &self.tokens;
        if at == 0 || word(tokens.get(at-1)) != Some("fn")
            || !(symbol(tokens.get(at+1), "(") || symbol(tokens.get(at+1), "<"))
            || tokens[..at].iter().any(|t| word(Some(t)) == Some("gen")) {
            return false;
        }
        // A parameter in a type, nested const application or array
        // repetition needs a size-dependent signature or operation.
        for (i, t) in tokens.iter().enumerate().skip(at+1) {
            if symbol(Some(t), ";") || word(Some(t)).is_some_and(|n| names.contains(n)) {
                return false;
            }
            if word(Some(t)) == Some("static") && word(tokens.get(i+1)) == Some("if") {
                let tail = &tokens[i+2..];
                let Some(p) = self.consts.iter().find(|p| word(tail.first()) == Some(&p.name)) else { return false };
                let direct = p.kind == "Bool" && symbol(tail.get(1), ":");
                let comparison = matches!(tail.get(2).map(|t| &t.kind), Some(Kind::Integer(_)))
                    && symbol(tail.get(3), ":");
                if !direct && !comparison { return false; }
            }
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

pub(super) fn body(out: &mut Vec<Token>, pattern: &Pattern, method: bool) {
    let mut ts = pattern.tokens.clone();
    super::sizes::reachable(&mut ts, &pattern.sizes);
    if !method { intervals(&mut ts, pattern); }
    let name = pattern.name.unwrap();
    let at = &ts[name];
    out.extend_from_slice(&ts[..=name]);
    let mut start = name + 1;
    if symbol(ts.get(start), "<") {
        let (close, _) = list(&ts, start).expect("retained type argument list");
        out.extend_from_slice(&ts[start..close]);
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
            && let Some((close, commas)) = list(&ts, i) && symbol(ts.get(close+1), "(") {
            let mut begin = i+1;
            for end in commas.into_iter().chain([close]) {
                if end == begin+1 { arguments.insert(begin); }
                begin = end+1;
            }
        }
    }
    for (i, t) in ts.iter().enumerate().skip(start) {
        if word(Some(t)) == Some("static") && word(ts.get(i+1)) == Some("else") { continue; }
        out.push(t.clone());
        if !arguments.contains(&i) && !symbol(ts.get(i-1), ".") && pattern.consts.iter().any(|p| word(Some(t)) == Some(&p.name)) {
            put(out, t, [Kind::Symbol("."), named("VALUE")]);
        }
    }
}

pub(super) fn declarations(out: &mut Vec<Token>, at: &Token, kinds: [bool;2], values: &BTreeSet<Value>) {
    use Kind::{Dedent, Indent, Newline, Symbol as S};
    for (need, kind) in kinds.into_iter().zip(["U64","Bool"]) {
        if need {
            put(out, at, [named("pub"),named("trait"),interface(kind),S(":"),Newline,Indent,
                named("const"),named("VALUE"),S(":"),named(kind),Newline,Dedent]);
        }
    }
    for &arg in values {
        put(out, at, [named("pub"),named("type"),marker(arg),S(":"),Newline,Indent,
            named("#witness"),S(":"),named("U64"),Newline,Dedent]);
        put(out, at, [named("impl"),interface(arg.kind()),named("for"),marker(arg),S(":"),Newline,Indent,
            named("const"),named("VALUE"),S(":"),named(arg.kind()),S("="),arg.token(),Newline,Dedent]);
    }
}

impl Expansion<'_> {
    // A method owns its binders even if the surrounding impl has
    // parameters of its own. Never key a choice of method by spelling.
    pub(super) fn methods(&mut self, ts: &[Token]) -> Result<Option<Vec<Token>>, Diagnostic> {
        let mut out = Vec::new();
        let mut copied = 0;
        let mut pos = 0;
        while pos < ts.len() {
            let i = pos;
            pos += 1;
            if word(ts.get(i)) != Some("fn") || !symbol(ts.get(i+2), "<") { continue; }
            let Some(name) = word(ts.get(i+1)) else { continue };
            let Some((end, _)) = list(ts, i+2) else { continue };
            if !(i+3..end).any(|j| declares(ts, j)) { continue; }
            pos = super::declaration_end(ts, i);
            let (tokens, consts) = self.parameters(&ts[i..pos], 2, true)?;
            let domains = sizes::domains(&mut tokens.clone(), &consts, self.constants)?;
            let sizes = sizes::check(&tokens, &consts, &domains, self.constants, &BTreeSet::new())?;
            let method = Pattern { tokens, consts, domains, sizes, name: Some(1), of: None };
            if !method.scalar(&BTreeSet::new()) {
                return Err(refuse(&ts[i+1], "a method const parameter currently needs scalar uses and simple static conditions"));
            }
            self.anchor.get_or_insert_with(|| ts[i+1].clone());
            for p in &method.consts { self.kinds[usize::from(p.kind == "Bool")] = true; }
            self.methods.insert(name.to_string());
            out.extend_from_slice(&ts[copied..i]);
            body(&mut out, &method, true);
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
                    self.markers.insert(value);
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
