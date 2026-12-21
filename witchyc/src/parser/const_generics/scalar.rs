//! A scalar argument used only as a value is an ordinary type witness.
//! Its inaccessible marker implements one compiler-owned trait, with
//! the scalar as an associated constant. The normal function checker
//! sees a single generic body even when there are no calls.
use super::{Kind, Pattern, Token, Value, symbol, word};
use std::collections::BTreeSet;

impl Pattern {
    pub(super) fn scalar(&self, names: &BTreeSet<String>) -> bool {
        let Some(at) = self.name else { return false };
        let tokens = &self.tokens;
        if at == 0 || word(tokens.get(at-1)) != Some("fn")
            || !symbol(tokens.get(at+1), "(") || word(tokens.first()) == Some("gen") {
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

pub(super) fn call(out: &mut Vec<Token>, start: &Token, end: &Token, args: &[Value]) {
    out.push(start.clone());
    put(out, start, [Kind::Symbol("<")]);
    for (i, &value) in args.iter().enumerate() {
        if i > 0 { put(out, start, [Kind::Symbol(",")]); }
        put(out, start, [marker(value)]);
    }
    put(out, end, [Kind::Symbol(">")]);
}

pub(super) fn body(out: &mut Vec<Token>, pattern: &Pattern) {
    let mut ts = pattern.tokens.clone();
    super::sizes::reachable(&mut ts, &pattern.sizes);
    let name = pattern.name.unwrap();
    let at = &ts[name];
    out.extend_from_slice(&ts[..=name]);
    put(out, at, [Kind::Symbol("<")]);
    for (i, param) in pattern.consts.iter().enumerate() {
        if i > 0 { put(out, at, [Kind::Symbol(",")]); }
        put(out, at, [named(&param.name), Kind::Symbol(":"), named("Any"), Kind::Symbol("+"), interface(&param.kind)]);
    }
    put(out, at, [Kind::Symbol(">")]);
    for (i, t) in ts.iter().enumerate().skip(name+1) {
        if word(Some(t)) == Some("static") && word(ts.get(i+1)) == Some("else") { continue; }
        out.push(t.clone());
        if !symbol(ts.get(i-1), ".") && pattern.consts.iter().any(|p| word(Some(t)) == Some(&p.name)) {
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
