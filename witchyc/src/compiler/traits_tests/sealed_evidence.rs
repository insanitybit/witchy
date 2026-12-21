//! Offline evidence for a public interval, an associated constant
//! and an independently checked application of the interval.
use crate::compiler::{check, logical_body::Ty, parse, semantic_types::Constant};

fn example(seed: usize) -> String {
    let key = ["Bool", "U64"][seed % 2];
    let width = seed / 2 % 5;
    let export = seed / 10 % 5;
    let request = seed / 50 % 5;
    let (alias, result) = if seed / 250 % 2 == 0 {
        (String::new(), format!("impl Fits<{key}, {export}>"))
    } else {
        (format!("type PacketSize = impl Fits<{key}, {export}>\n"), "PacketSize".to_owned())
    };
    let input = if seed >= 500 { ["U64", "Bool"][seed % 2] } else { key };
    format!(
        "trait Layout<K>:
    const WIDTH: U64
trait Fits<K, const N: U64> = Layout<K> where Self.WIDTH <= 3, Self.WIDTH + 1 >= N
type Packet:
    x: Bool
impl Layout<Bool> for Packet:
    const WIDTH: U64 = {width}
impl Layout<U64> for Packet:
    const WIDTH: U64 = {other}
{alias}fn produce() -> {result}:
    return Packet(true)
fn demand<T: Any + Fits<{input}, {request}>>(x: &T) -> U64:
    let _ = x
    return T.WIDTH
fn offer() -> U64:
    let x = produce()
    return demand(&x)
fn main():
    return
",
        other = 4 - width
    )
}

#[test]
#[ignore = "offline comparison of opaque constant promises"]
fn comparisons() {
    for seed in 0..1000 {
        let source = example(seed);
        let syntax = parse(&source).unwrap_or_else(|d| panic!("{seed}: {}\n{source}", d.message));
        let mut program = match check::program(&syntax) {
            Err(d) => {
                let reason = if d.message.contains("does not establish the promised")
                    || d.message.contains("expected 0..=3, found")
                {
                    "producer"
                } else if d.message.contains("cannot establish the size relation") {
                    "consumer"
                } else if d.message.contains("does not implement") && d.message.contains("Layout") {
                    "head"
                } else {
                    panic!("{seed}: {}\n{source}", d.message)
                };
                println!("sealed-v1 {seed} reject {reason}");
                continue;
            }
            Ok(p) => p,
        };
        let function = |name: &str| program.functions.iter().find(|f| f.name == name).unwrap();
        let producer = function("produce");
        let consumer = function("demand");
        let entry = function("offer");
        let edge = entry.calls.iter().find(|e| e.definition == consumer.definition).unwrap();
        let [ty, size] = edge.substitutions.as_slice() else { panic!("expected one projection at {seed}") };
        assert_eq!(*ty, producer.result);
        let (_, _, hidden) = program.types.opaque_return_parts(*ty).unwrap();
        assert_eq!(program.types.nominal(hidden), Some("Packet"));
        let public = program.types.opaque_trait_bounds(*ty, "Layout").unwrap();
        let [bound] = &public[..] else { panic!("expected one public head at {seed}") };
        let head = match &bound.inputs[..] {
            [Ty::Bool] => "Bool",
            [Ty::U64] => "U64",
            _ => panic!("wrong input at {seed}"),
        };
        let (lo, hi) = bound.range("WIDTH");
        let value = program.types.constant(*size).expect("missing scalar");
        let state = match value {
            Constant::Number(_) => "exact",
            Constant::Linear { base: 0, weights, .. } if weights.len() == 1 => "abstract",
            _ => panic!("malformed output at {seed}"),
        };
        assert_eq!(value.range(), (lo, hi));
        println!("sealed-v1 {seed} Layout {head} WIDTH {lo} {hi} {state}");
    }
}
