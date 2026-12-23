//! Observe which equation a method implements and how a caller uses it.
//! Exercise the parser and checker, including terminal loan refusals.
use crate::{ast as a, compiler::{check, methods, parse}};

fn source(seed: usize) -> String {
    let caller = seed >= 128;
    let bits = if caller { (seed - 128) / 24 } else { seed / 8 };
    let (formal, method, actual) = if bits & 1 == 0 {
        ("'part", "'r", "'a")
    } else {
        ("'output", "'thing", "'slot")
    };
    let (ty, value) = if bits & 2 == 0 { ("U64", "42") } else { ("Bool", "true") };
    let fixed = !caller && seed & 4 != 0;
    let binder = if fixed { "'static" } else { formal };
    let (default, equation) = if bits & 4 == 0 {
        (String::new(), format!("    type Item<{formal}> = &{binder} {ty}\n"))
    } else {
        let lifetime = if fixed { "'static" } else { "'s" };
        (format!(" = &{lifetime} {ty}"), String::new())
    };
    let (params, inputs) = if bits & 8 != 0 { ("<T>", "<Bool>") } else { ("", "") };
    let result = match if caller { 0 } else { seed % 4 } {
        0 => format!("Self.Item<{method}>"),
        1 => format!("&{method} {ty}"),
        2 => format!("&'static {ty}"),
        _ => format!("&{ty}"),
    };
    let mut src = format!("trait Reader{params}:
    type Item<'s> where Self: 's{default}
    fn read<'s>(self: &'s Self) -> Self.Item<'s>
type Word:
    tag: {ty}
impl Reader{inputs} for Word:
{equation}    fn read<{method}>(self: &{method} Word) -> {result}:
        return &self.tag
");
    if !caller {
        src.push_str("fn main():\n    return\n");
        return src;
    }
    let case = (seed - 128) % 24;
    let (receiver, bound) = if case & 2 == 0 { ("W", ", W: Reader") } else { ("Word", "") };
    let root = if case & 1 == 0 { receiver.to_owned() } else { format!("({receiver} as Reader)") };
    let args = match case / 4 {
        0 => String::new(),
        1 => format!("<{actual}, {actual}>"),
        2 => "<'static>".to_owned(),
        _ => format!("<{actual}>"),
    };
    let (early, late) = match case / 4 {
        3 => ("    w = Word({value})\n", ""),
        4 => ("", "    w = Word({value})\n"),
        _ => ("", ""),
    };
    let (early, late) = (early.replace("{value}", value), late.replace("{value}", value));
    src.push_str(&format!("fn forward<{actual}{bound}>(w: &{actual} {receiver}) -> {root}.Item{args}:
    return w.read()
fn main():
    let mut w = Word({value})
    let x = forward(&w)
{early}    let copy = *x
{late}"));
    src
}

fn decision(src: &str) -> Result<String, crate::diagnostic::Diagnostic> {
    let parsed = parse(src)?;
    check::program(&parsed)?;
    let mut headers = parsed.implements.iter().filter(|i| i.trait_name == "Reader");
    let found = headers.next().expect("missing Reader impl");
    assert!(headers.next().is_none());
    let [(name, a::Type::Borrow { lifetime: Some(origin), .. }, _, regions)] = found.outputs.as_slice() else {
        panic!("missing lending equation");
    };
    assert_eq!(name, "Item");
    assert_eq!(regions.as_slice(), std::slice::from_ref(origin));
    let method = methods::lifted(&found.target, "read", found.number);
    let result = parsed.declarations.iter().find_map(|d| match d {
        a::Declaration::Function(f) if f.name == method => Some(f),
        _ => None,
    }).expect("selected method");
    let a::Type::Borrow { inner, lifetime, .. } = &result.result else { panic!("expected reference") };
    let output = if let Some(l) = lifetime {
        assert_eq!(result.lifetimes.names.as_slice(), std::slice::from_ref(l));
        "step"
    } else { "receiver" };
    Ok(format!("ok {} {} {output}", found.arguments.len(), inner.render()))
}

#[test]
#[ignore = "offline lending method comparison"]
fn grid() {
    for seed in 0..320 {
        let src = source(seed);
        let verdict = match decision(&src) {
            Ok(row) => row,
            Err(d) if d.message == methods::WRONG_SIGNATURE => "signature".into(),
            Err(d) if d.message.contains("lifetime may not live long enough") => "lifetime".into(),
            Err(d) if d.message.contains("this value is lent") => "write".into(),
            Err(d) if d.message.contains("needs 1 lifetime argument") ||
                d.message.contains("takes one lifetime") => "arity".into(),
            Err(d) => panic!("{seed}: {}\n{src}", d.message),
        };
        println!("equation-use-v1 {seed} {verdict}");
    }
}
