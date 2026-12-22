//! Offline evidence of a result projected from a shared reference.
use crate::compiler::{check, parse, logical_body::{Stmt, Ty, Value}};
use super::Lifetime;

fn example(seed: usize) -> String {
    let names = ["Pick", "Fetch"];
    let keys = ["U64", "Bool"];
    let binders = ["'x", "'y"];
    let values = ["v", "w"];
    let t = seed % 2;
    let k = seed / 2 % 2;
    let b = seed / 4 % 2;
    let a = seed / 8 % 2;
    let test = seed / 16;
    let tr = names[t];
    let key = keys[k];
    let at = binders[b];
    let arg = values[a];
    let actual = names[t ^ usize::from(matches!(test, 3 | 5))];
    let input = keys[k ^ usize::from(matches!(test, 4 | 6))];
    let output = names[t ^ usize::from(test == 7)];
    let need = keys[k ^ usize::from(test == 8)];
    let mut points = ["T", "T"];
    if test == 9 { points[1-b] = "U"; }
    let [left, right] = points;
    let other = if test == 9 { ", U" } else { "" };
    let [x,y] = if test == 13 { [at, at] } else { binders };
    let (constraint, read) = match test {
        14 => (format!("{actual}<{input}> + {}<{input}>", names[1-t]), "A.Value".into()),
        15 => (format!("{actual}<{input}> + {actual}<{}>", keys[1-k]), "A.Value".into()),
        _ => (format!("{actual}<{input}>"), format!("(A as {actual}<{input}>).Value")),
    };
    let extra = if test == 12 { "    type Extra\n" } else { "" };
    let item = if test == 12 { "Extra" } else { "Value" };
    let region = match test {
        21..=23 => "",
        27 => "'static",
        _ => binders[b ^ usize::from(test == 10)],
    };
    let mut bounds = format!("&{at} T: {tr}<{key}>");
    let all = format!("for<'s> &'s T: {tr}<{key}>");
    match test {
        1 => bounds.push_str(&format!(", &{at} T: {}<{key}>", names[1-t])),
        2 => bounds.push_str(&format!(", &{at} T: {tr}<{}>", keys[1-k])),
        5 | 6 => bounds.push_str(&format!(", &{at} T: {actual}<{input}>")),
        11 => bounds.push_str(&format!(", &{} T: {tr}<{key}>", binders[1-b])),
        16 | 19 | 21 | 27 => bounds = all,
        17 => bounds = format!("&'x T: {tr}<{key}>, &'y T: {tr}<{key}>"),
        18 => bounds = format!("&'y T: {tr}<{key}>, &'x T: {tr}<{key}>"),
        20 => bounds = format!("{bounds}, {all}"),
        22 => bounds = format!("{all}, {bounds}"),
        23 => bounds = format!("{bounds}, {all}"),
        24 => bounds = format!("for<'s> &'s T: {}<{key}>", names[1-t]),
        25 => bounds = format!("for<'s> &'s T: {tr}<{}>", keys[1-k]),
        26 => bounds = format!("for<'s> &'s T: {}<{key}>, {all}", names[1-t]),
        _ => {}
    }
    let prelude = if matches!(test, 17..=23 | 26) {
        "    let first = read(&v, key)\n    let second = read(&w, key)\n"
    } else { "" };
    format!("trait Pick<K>:
    type Value
{extra}    fn value(self: &Self, key: K) -> Self.Value
trait Fetch<K>:
    type Value
{extra}    fn value(self: &Self, key: K) -> Self.Value
fn read<A: {constraint}>(s: &A, key: {input}) -> {read}:
    return s.value(key)
fn take<'x, 'y, T{other}>(v: &{x} {left}, w: &{y} {right}, key: {input}) -> (&{region} T as {output}<{need}>).{item} where {bounds}:
{prelude}    return read(&{arg}, key)
fn main():
    return
")
}

#[test]
#[ignore = "offline comparison of associated result origins"]
fn projections() {
    for seed in 0..448 {
        let source = example(seed);
        let (parsed, program) = match parse(&source).and_then(|p| {
            check::program(&p).map(|checked| (p, checked))
        }) {
            Err(d) => {
                let reason = if d.message.contains("no bound gives") { "bound" }
                    else if d.message.contains("does not implement") { "method" }
                    else if d.message.contains("as its `Value`") { "conflict" }
                    else if d.message.contains("lifetime may not live long enough") { "origin" }
                    else if d.message.contains("associated type of two") { "ambiguous" }
                    else { panic!("{seed}: {}\n{source}", d.message) };
                println!("origin-v1 {seed} reject {reason}");
                continue;
            }
            Ok(pair) => pair,
        };
        let reflected = check::reflect(&parsed).expect("checked declarations");
        let sig = &reflected.signatures["take"];
        let take = program.functions.iter().find(|f| f.name == "take").unwrap();
        let read = program.functions.iter().find(|f| f.name == "read").unwrap();
        let [prefix @ .., Stmt::Return(e, ..)] = take.body.as_slice() else { panic!("unexpected take at {seed}") };
        let Value::Call(call) = &e.kind else { panic!("unexpected take call") };
        let Value::Address(place) = &call.args[0].kind else { panic!("expected borrowed operand") };
        assert_eq!(sig.definition, take.definition);
        assert_eq!(sig.result, take.result);
        assert_eq!(sig.params, take.params);
        assert_eq!(call.definition, read.definition);
        assert_eq!(e.ty, take.result);
        assert!(!place.pointer && place.projections.is_empty() && !place.mutable);
        assert_eq!(take.params[place.root as usize], place.ty);

        // Resolve the exact equations of the caller and the reader. A
        // coincidentally equal concrete type cannot rescue a wrong head.
        let equation = |f: &crate::compiler::logical_body::Function| {
            let mut items = f.outputs.as_ref().unwrap().iter().filter(|p| p.ty == f.result);
            let item = items.next().expect("no result projection").clone();
            assert!(items.next().is_none(), "multiple results");
            assert!(matches!(item.ty, Ty::Param { owner, .. } if owner == f.definition));
            item
        };
        let outer = equation(take);
        let inner = equation(read);
        assert_eq!(outer.trait_name, inner.trait_name);
        assert_eq!(outer.name, inner.name);
        assert_eq!(outer.arguments, inner.arguments);
        assert_eq!(outer.receiver, place.ty);
        assert_eq!(inner.receiver, Ty::Param { owner: read.definition, index: 0 });
        let Ty::Borrow { mutable: false, pointee } = outer.receiver else { panic!("missing reference") };
        assert_eq!(pointee.ty(), Ty::Param { owner: take.definition, index: 0 });
        let substitute = |slot| match slot {
            Ty::Param { owner, index } if owner == read.definition => call.substitutions[index as usize],
            _ => panic!("unscoped reader input"),
        };
        assert_eq!(substitute(inner.receiver), outer.receiver);
        assert_eq!(substitute(inner.ty), outer.ty);
        assert_eq!(outer.arguments.as_slice(), &[call.args[1].ty]);
        let mut seen = Vec::new();
        for stmt in prefix {
            if matches!(stmt, Stmt::Expire(_)) { continue; }
            let Stmt::Set(_, e) = stmt else { panic!("unexpected statement at {seed}") };
            let Value::Call(other) = &e.kind else { panic!("missing reader at {seed}") };
            let Value::Address(input) = &other.args[0].kind else { panic!("unexpected reader input") };
            assert_eq!(other.definition, read.definition);
            assert_eq!(other.substitutions, call.substitutions);
            assert_eq!(e.ty, outer.ty);
            assert_eq!(input.ty, outer.receiver);
            assert!(!input.pointer && input.projections.is_empty() && !input.mutable);
            seen.push(input.root);
        }
        if matches!(seed / 16, 17..=23 | 26) { assert_eq!(seen, [0, 1]); }
        else { assert!(seen.is_empty()); }
        let key = match call.args[1].ty { Ty::U64 => "U64", Ty::Bool => "Bool", _ => panic!("unknown input") };

        // The two components of a borrowed parameter are distinct
        // in the checker. Require both, with no extra inner loans.
        let [position] = sig.reading.positions.as_slice() else { panic!("one projected result") };
        assert!(sig.reading.body.is_none() && sig.reading.statics.is_empty());
        let mut slots = Vec::new();
        let mut inner_slots = Vec::new();
        for origin in position {
            match origin {
                Lifetime::Own(i) => slots.push(*i),
                Lifetime::Inner(i) => inner_slots.push(*i),
                Lifetime::Part(..) => panic!("unexpected record origin"),
            }
        }
        assert_eq!(slots, inner_slots);
        let list = slots.iter().map(usize::to_string).collect::<Vec<_>>().join(",");
        println!("origin-v1 {seed} accept {} {key} {} {list} {}", outer.trait_name, outer.name, place.root);
    }
}
