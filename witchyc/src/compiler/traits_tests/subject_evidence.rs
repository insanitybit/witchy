//! Compare the checked receiver of a single projection at a generic
//! declaration, a forwarding call and a closed call.
use crate::compiler::{
    check, parse, logical_body::{Function, Ty}, semantic_types::Constant,
};

fn subject(which: usize, arg: &str, bound: bool) -> String {
    match which {
        0 => arg.into(),
        1 => format!("Wrap<{arg}>"),
        _ if bound => format!("for<'a> &'a {arg}"),
        _ => format!("&{arg}"),
    }
}

fn example(seed: usize) -> String {
    let key = ["U64", "Bool"];
    let input = ["Packet", "Card"];
    let r = seed % 3;
    let a = seed / 3 % 2;
    let k = seed / 6 % 2;
    let limit = seed / 12 % 5;
    let variant = seed / 60;
    let mut source = "trait Layout<K>:
    const WIDTH: U64
trait Fits<K, const N: U64> = Layout<K> where Self.WIDTH >= N
type Packet:
    value: Bool
type Card:
    value: U64
type Wrap<A>:
    item: A
".to_string();
    for i in 0..3 {
        for (j, name) in input.iter().enumerate() {
            for (h, kind) in key.iter().enumerate() {
                if variant == 5 && (i, j, h) == (r, a, k) { continue; }
                let receiver = subject(i, name, false);
                let width = if variant == 4 { 2 } else { (i + 2 * j + 3 * h + variant) % 4 };
                source.push_str(&format!("impl Layout<{kind}> for {receiver}:\n    const WIDTH: U64 = {width}\n"));
            }
        }
    }
    let one = subject(r, "T", true);
    let two = subject(r, "A", true);
    let head = key[k];
    let end = input[a];
    source.push_str(&format!("fn need<T, const M: U64>(v: &T) -> U64 where {one}: Fits<{head}, M>:
    let _ = v
    return M
fn relay<A, const N: U64>(v: &A) -> U64 where {two}: Fits<{head}, N>:
    return need<N>(v)
fn offer(v: &{end}) -> U64:
    return relay<{limit}>(v)
fn main():
    return
"));
    source
}

#[test]
#[ignore = "offline comparison of scoped receivers"]
fn comparisons() {
    for seed in 0..360 {
        let source = example(seed);
        let parsed = parse(&source).unwrap_or_else(|d| panic!("{seed}: {}\n{source}", d.message));
        let program = match check::program(&parsed) {
            Err(d) => {
                let reason = if d.message.contains("cannot establish the size relation") { "range" }
                    else if d.message.contains("does not implement") && d.message.contains("Layout") { "missing" }
                    else { panic!("{seed}: {}\n{source}", d.message) };
                println!("subject-v1 {seed} reject {reason}");
                continue;
            }
            Ok(program) => program,
        };
        let function = |name: &str| program.functions.iter().find(|f| f.name == name).unwrap();
        let inner = function("need");
        let outer = function("relay");
        let read = |f: &Function| {
            let [p] = &f.outputs.as_ref().expect("missing projections")[..] else { panic!("expected one projection") };
            let slot = |i| Ty::Param { owner: f.definition, index: i };
            let root = match p.receiver {
                t if t == slot(0) => "direct",
                Ty::Borrow { mutable: false, pointee } if pointee.ty() == slot(0) => "shared",
                t if program.types.nominal(t) == Some("Wrap") && program.types.arguments(t) == [slot(0)] => "wrapped",
                _ => panic!("unscoped receiver at {seed}"),
            };
            let input = match p.arguments.as_slice() {
                [Ty::U64] => "U64", [Ty::Bool] => "Bool", _ => panic!("wrong trait arguments"),
            };
            assert_eq!(p.trait_name, "Layout");
            assert_eq!(p.name, "#extent#WIDTH");
            assert_eq!(p.ty, slot(2));
            (root, input)
        };
        let (root, input) = read(inner);
        assert_eq!((root, input), read(outer));
        let forwarded = outer.calls.iter().find(|e| e.definition == inner.definition).expect("no generic call");
        assert_eq!(forwarded.substitutions.len(), 3);
        for (i, t) in forwarded.substitutions.iter().enumerate() {
            assert_eq!(*t, Ty::Param { owner: outer.definition, index: i as u32 });
        }
        let edge = function("offer").calls.iter().find(|e| e.definition == outer.definition).expect("no closed call");
        let [atom, limit, width] = edge.substitutions.as_slice() else { panic!("expected three arguments") };
        let atom = program.types.nominal(*atom).expect("closed input");
        let number = |t| match program.types.constant(t) {
            Some(Constant::Number(n)) => *n, _ => panic!("expected a closed number"),
        };
        println!("subject-v1 {seed} {root} p0.0 p1.0 {atom} Layout {input} WIDTH p0.2 p1.2 {} ≥ {}",
            number(*width), number(*limit));
    }
}
