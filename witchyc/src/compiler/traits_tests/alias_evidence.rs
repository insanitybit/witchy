//! The offline reader checks the applied alias, selected WIDTH slot,
//! typed comparison and the actual value on the checked edge.
use crate::compiler::{
    check, parse, logical_body::{ScalarPremise, Ty}, semantic_types::Constant,
};

#[test]
#[ignore = "offline alias comparison"]
fn comparisons() {
    for seed in 0..768 {
        let left = seed % 4;
        let right = seed / 4 % 4;
        let key = ["U64", "Bool"][seed / 16 % 2];
        let more = 1 + seed / 32 % 2;
        let op = ["<=", ">="][seed / 64 % 2];
        let limit = seed / 128;
        let source = format!("trait Layout<K>:
    const WIDTH: U64
trait Fits<K, const N: U64> = Layout<K> where Self.WIDTH <= 8, Self.WIDTH + {more} {op} N
type Packet:
    tag: Bool
impl Layout<U64> for Packet:
    const WIDTH: U64 = {left}
impl Layout<Bool> for Packet:
    const WIDTH: U64 = {right}
fn demand<T: Any + Fits<{key}, M>, const M: U64>(x: &T) -> U64:
    let _ = x
    return T.WIDTH
fn offer(p: &Packet) -> U64:
    return demand<{limit}>(p)
fn main():
    return
");
        let ast = parse(&source).unwrap_or_else(|d| panic!("{seed}: {}\n{source}", d.message));
        let program = match check::program(&ast) {
            Err(d) => {
                assert!(d.message.contains("cannot establish the size relation"), "{seed}: {}\n{source}", d.message);
                println!("alias-v1 {seed} reject");
                continue;
            }
            Ok(program) => program,
        };
        let function = |s: &str| program.functions.iter().find(|f| f.name == s).unwrap();
        let f = function("demand");
        let [out] = &f.outputs.as_ref().unwrap()[..] else { panic!("expected one associated output") };
        assert_eq!(out.receiver, Ty::Param { owner: f.definition, index: 0 });
        assert_eq!(out.trait_name, "Layout");
        assert_eq!(out.name, "#extent#WIDTH");
        let key = match out.arguments.as_slice() {
            [Ty::U64] => "U64", [Ty::Bool] => "Bool", _ => panic!("unexpected trait arguments"),
        };
        let Ty::Param { owner, index } = out.ty else { panic!("expected a scoped width") };
        assert_eq!(owner, f.definition);
        let edge = function("offer").calls.iter().find(|e| e.definition == owner).unwrap();
        let number = |t| match program.types.constant(t) {
            Some(Constant::Number(n)) => *n,
            _ => panic!("expected a closed U64"),
        };
        let width = number(edge.substitutions[index as usize]);
        let premises = &f.scalar_premises.as_ref().unwrap()[..];
        assert!(premises.iter().any(|fact| matches!(fact, ScalarPremise::Between(t,0,8) if *t == out.ty)));
        let mut clauses = premises.iter().filter_map(|p| match p {
            ScalarPremise::Compare(sign,x,y) => Some((*sign,*x,*y)),
            _ => None,
        });
        let (sign,x,y) = clauses.next().expect("missing comparison");
        assert!(clauses.next().is_none());
        let Some(Constant::Linear { base, weights, .. }) = program.types.constant(x) else { panic!("expected affine left side") };
        assert_eq!(weights.len(), 1);
        assert_eq!(weights[&(owner,index)], 1);
        let slot = match y {
            Ty::Param { owner: scope, index } if scope == owner => index,
            _ => {
                let Some(Constant::Linear { base: 0, weights, .. }) = program.types.constant(y) else {
                    panic!("expected a limit slot");
                };
                assert_eq!(weights.len(), 1);
                assert_eq!(weights[&(owner, 1)], 1);
                1
            }
        };
        assert_eq!(slot, 1);
        let limit = number(edge.substitutions[slot as usize]);
        println!("alias-v1 {seed} Layout {key} WIDTH {index} {width} + {base} {sign} {limit}");
    }
}
