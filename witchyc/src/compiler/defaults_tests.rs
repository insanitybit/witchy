//! Offline observations of the arguments after method and type lifting.
use crate::ast::{Declaration, Program, Type};

mod mixed;

fn token(t: &Type) -> String {
    match t {
        Type::Borrow { lifetime: Some(l), mutable: false, inner } => format!("&{}{}", &l[1..], token(inner)),
        Type::Lifetime(l) => l[1..].to_string(),
        Type::Named(n, args) if args.is_empty() => n.strip_prefix("Witchy#U64#")
            .or_else(|| n.strip_prefix("Witchy#Bool#")).unwrap_or(n).to_owned(),
        _ => panic!("unexpected default argument {t:?}"),
    }
}

fn observe(source: &str, read: impl FnOnce(&Program) -> &[Type]) -> String {
    let program = super::parse(source).and_then(|p| {
        super::check::program(&p)?;
        Ok(p)
    });
    match program {
        Ok(program) => read(&program).iter().map(token).collect::<Vec<_>>().join(","),
        Err(e) if e.message.contains("a default may mention only earlier parameters")
            || e.message.contains("unknown type `P`")
            || e.message.contains("unknown type `Missing`") => "refused".to_owned(),
        Err(e) => panic!("{}\n{source}", e.message),
    }
}

fn witness(p: &Program) -> &[Type] {
    let Some(args) = p.declarations.iter().find_map(|d| {
        if let Declaration::Function(f) = d && f.name == "witness"
            && let Type::Named(n, args) = &f.parameters[0].1 && n == "Slot" {
            return Some(args);
        }
        None
    }) else { panic!("missing witness parameter") };
    args
}

#[test]
#[ignore = "emits evidence for witchyc/type-model/compare"]
fn defaults_grid() {
    for (shape, body) in [
        ":\n    anchor: &'a U64\n    first: X\n    second: Y\n    last: Z",
        ":\n    Anchor(&'a U64)\n    First(X)\n    Second(Y)\n    Last(Z)",
        " = Record<'a, X, Y, Z>",
    ].iter().enumerate() {
        for region in ["a", "b"] {
            for (i, x) in ["P", "Q", "&'a P", "&'b Q"].iter().enumerate() {
                for (j, value) in ["X", "&'a U64", "U64", "Bool", "Z", "P", "&'a X"].iter().enumerate() {
                    for (k, supplied) in ["", ", U64", ", &'a Q, P"].iter().enumerate() {
                        let source = format!("type Record<'a, X, Y, Z>:
    anchor: &'a U64
    first: X
    second: Y
    last: Z
type Slot<'a, X, Y = {value}, Z = Y>{body}
fn witness<'a, 'b, P, Q>(x: Slot<'{region}, {x}{supplied}>):
    return
fn main():
    return
");
                        let result = observe(&source, witness);
                        println!("defaults-v1 data {shape} {region} {i} {j} {k} {result}");
                    }
                }
            }
        }
    }
    for receiver in ["One", "Two"] {
        for x in ["U64", "Bool"] {
            for (i, value) in ["Self", "X", "Z", "Missing", "U64"].iter().enumerate() {
                for (j, supplied) in ["", ", Bool", ", U64, Bool"].iter().enumerate() {
                    let source = format!("type {receiver}:
    count: U64
trait Select<X, Y = {value}, Z = Y>:
    fn get(self: &Self) -> U64
impl Select<{x}{supplied}> for {receiver}:
    fn get(self: &{receiver}) -> U64:
        return self.count
fn main():
    return
");
                    let result = observe(&source, |p| &p.implements.iter().find(|i| i.trait_name == "Select").unwrap().arguments);
                    println!("defaults-v1 trait {receiver} {x} {i} {j} {result}");
                }
            }
        }
    }
    for (kind, values) in [("U64", ["4", "7"]), ("Bool", ["false", "true"])] {
        for (i, x) in values.iter().enumerate() {
            for (j, value) in ["X", values[0], values[1]].iter().enumerate() {
                for (k, supplied) in ["".to_string(), format!(", {}", values[0]), format!(", {}, {}", values[1], values[0])].iter().enumerate() {
                    let source = format!("type Slot<const X: {kind}, const Y: {kind} = {value}, const Z: {kind} = Y>:
    n: U64
fn witness(x: Slot<{x}{supplied}>):
    return
fn main():
    return
");
                    let result = observe(&source, witness);
                    println!("defaults-v1 const {kind} {i} {j} {k} {result}");
                }
            }
        }
    }
}
