//! Compare actual call substitutions with the scalar retained by the
//! contract. Program proof checking remains a separate, required phase.
use crate::compiler::{check, contract::{Math, Prop}, methods, parse,
    semantic_types::Constant};

fn source(seed: usize) -> String {
    let receiver = ["Packet", "Page"][seed / 2 % 2];
    let item = ["WIDTH", "FAST"][seed % 2];
    let kind = ["U64", "Bool"][seed % 2];
    let read = match seed / 4 % 5 {
        0 => format!("{receiver}.{item}"),
        1 => format!("({receiver} as Layout).{item}"),
        2 => format!("({receiver} as Layout<Bool>).{item}"),
        3 => format!("({receiver} as Layout<U64>).{item}"),
        _ => format!("({receiver} as Other<Bool>).{item}"),
    };
    let claimed = if seed / 320 == 0 { read.clone() } else { format!("({receiver} as Layout).{item}") };
    let mut rules = Vec::new();
    for name in ["Packet", "Page"] {
        let replace = (seed / 80 % 2 != 0) == (name == "Packet");
        let body = if replace { "    const WIDTH: U64 = 40\n    const FAST: Bool = true\n" } else { "" };
        rules.push(format!("impl Layout for {name}:\n{body}    type Item = Bool\n"));
        if seed / 20 % 2 != 0 {
            rules.push(format!("impl Layout<U64> for {name}:\n    const WIDTH: U64 = 7\n    const FAST: Bool = true\n    type Item = Bool\n"));
        }
        if seed / 40 % 2 != 0 {
            rules.push(format!("impl Other<Bool> for {name}:\n    type Item = Bool\n"));
        }
    }
    if seed / 160 % 2 != 0 { rules.reverse(); }
    let mut src = String::new();
    for head in ["Layout", "Other"] {
        src += &format!("trait {head}<K = Bool>:
    const WIDTH: U64 = 2
    const FAST: Bool = false
    type Item
");
    }
    for name in ["Packet", "Page"] {
        src += &format!("type {name}:\n    tag: Bool\n");
    }
    src + &rules.concat() + &format!("fn probe() -> {kind}:
    ensures result == {claimed}
    return {read}
fn main():
    return
")
}

#[test]
#[ignore = "offline named associated constant comparison"]
fn grid() {
    for seed in 0..640 {
        let src = source(seed);
        let parsed = match parse(&src) {
            Ok(p) => p,
            Err(d) if d.message.contains("ambiguous associated constant") => {
                println!("named-read-v1 {seed} ambiguous");
                continue;
            }
            Err(d) => panic!("{seed}: {}\n{src}", d.message),
        };
        let program = match check::program(&parsed) {
            Ok(p) => p,
            Err(d) if d.message.contains("does not implement `Layout<U64>`")
                || d.message.contains("does not implement `Other<Bool>`") => {
                println!("named-read-v1 {seed} missing");
                continue;
            }
            Err(d) => panic!("{seed}: {}\n{src}", d.message),
        };
        let f = program.functions.iter().find(|f| f.name == "probe").unwrap();
        let clause = &f.contract.as_ref().unwrap().ensures[0].value;
        let promised = match clause {
            Prop::Compare("=", Math::Result, Math::Literal(n)) => n.to_string(),
            Prop::Binary("↔", left, right) if **left == Prop::Truth(Math::Result) => {
                let Prop::Bool(b) = **right else { panic!("{seed}: {right:?}") };
                b.to_string()
            }
            _ => panic!("{seed}: {clause:?}"),
        };
        let [call] = f.calls.as_slice() else { panic!("expected one body read at {seed}") };
        let method = &program.functions[call.definition.0 as usize];
        let (head, item) = method.name.split_once(".#const#").unwrap();
        let (slot, kind) = method.type_parameters.iter().enumerate().find_map(|(i, p)| {
            let (output, kind) = methods::scalar(p.name.strip_prefix("Self.")?)?;
            (output == item).then_some((i, kind))
        }).expect("resolved scalar slot");
        let actual = match (kind, program.types.constant(call.substitutions[slot])) {
            ("U64", Some(Constant::Number(n))) => n.to_string(),
            ("Bool", Some(Constant::Flag(v))) => v.to_string(),
            _ => panic!("missing or wrongly typed substitution at {seed}"),
        };
        let receiver = program.types.type_name(call.substitutions[0]).unwrap();
        let input = program.types.type_name(call.substitutions[1]).unwrap();
        println!("named-read-v1 {seed} {receiver} {head} {input} {item} {actual} {promised}");
    }
}
