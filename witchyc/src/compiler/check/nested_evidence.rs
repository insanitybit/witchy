//! Ordered lifetime evidence from ordinary signature and body checking.
//! This comparison is run explicitly by type-model/compare.
mod query;
use super::Lifetime;
use crate::compiler::{check, logical_body::Ty, parse};

fn example(seed: usize) -> String {
    let element = ["U64", "Bool"][seed % 2];
    let operand = seed / 2 % 2;
    let route = seed / 4 % 4;
    let same = seed / 16 % 2 != 0;
    let test = seed / 32;
    let (a, b) = if seed / 256 == 0 { ("'a", "'b") } else { ("'b", "'a") };
    let (c, d) = if same { (a, b) } else { ("'c", "'d") };
    let origins = [(a,b), (c,d)];
    let (step, inside) = origins[operand];
    let (other, fresh) = origins[1 - operand];
    let (step, inside) = match test % 8 {
        0 => (step, inside),
        1 => (inside, step),
        2 => ("'static", inside),
        3 => (step, "'static"),
        4 => (other, inside),
        5 => (step, fresh),
        6 => (other, fresh),
        _ => (step, step),
    };
    let ty = |(s, r)| match route {
        2 => format!("&{s} &{r} {element}"),
        3 => format!("Held<{s}, S, &{r} {element}>"),
        _ => format!("S.Item<{s}, &{r} {element}>"),
    };
    let picked = ["x","y"][operand];
    let value = match route {
        0 => picked.to_string(),
        1 => format!("id({picked})"),
        2 => format!("keep(s, {picked})"),
        _ => format!("{picked}.value"),
    };
    let (first, second) = (ty(origins[0]), ty(origins[1]));
    format!("trait Source:
    type Item<'step, T> where Self: 'step
    fn lend<'s, T>(self: &Self, x: &'s T) -> Self.Item<'s, T>
type Echo:
    mark: U64
impl Source for Echo:
    type Item<'u, E> = &'u E
    fn lend<'s, E>(self: &Echo, x: &'s E) -> &'s E:
        return x
type Held<'r, S: Source, T>:
    source: S
    value: S.Item<'r, T>
fn keep<'r, S: Source, T>(s: &S, x: &'r T) -> S.Item<'r, T>:
    return s.lend(x)
fn id<T>(x: T) -> T:
    return x
fn take<'a, 'b, 'c, 'd, S: Source>(s: &S, x: {first}, y: {second}) -> S.Item<{step}, &{inside} {element}>:
    return {value}
fn main():
    return
")
}

#[test]
#[ignore = "offline comparison of nested lending origins"]
fn origins() {
    for seed in 0..512 {
        let text = example(seed);
        let ast = parse(&text).unwrap_or_else(|d| panic!("{seed}: {}\n{text}", d.message));
        let program = match check::program(&ast) {
            Ok(p) => p,
            Err(d) if d.message.contains("the lending family result requires") => {
                println!("nested-v1 {seed} reject origin");
                continue;
            }
            Err(d) => panic!("{seed}: {}\n{text}", d.message),
        };
        let reflected = check::reflect(&ast).expect("checked declarations");
        let sig = &reflected.signatures["take"];
        let take = program.functions.iter().find(|f| f.name == "take").unwrap();
        assert_eq!(sig.definition, take.definition);
        assert_eq!(sig.result, take.result);
        assert_eq!(sig.params, take.params);
        let [position] = sig.reading.positions.as_slice() else { panic!("one result position") };
        let [names] = sig.reading.spoken.as_slice() else { panic!("one ordered result") };
        assert!(sig.reading.statics.is_empty());
        let [projection] = sig.projections.as_slice() else { panic!("expected one layout slot") };
        assert_eq!(projection.receiver, Ty::Param { owner: take.definition, index: 0 });
        assert_eq!(projection.ty, take.result);
        let [Ty::Borrow { mutable: false, pointee }] = projection.arguments.as_slice() else {
            panic!("expected a reference argument at {seed}")
        };
        let element = match pointee.ty() {
            Ty::U64 => "U64",
            Ty::Bool => "Bool",
            _ => panic!("unexpected element"),
        };
        let loans = position.iter().map(|l| match l {
            Lifetime::Own(p) => format!("own{p}"),
            Lifetime::Inner(p) => format!("inner{p}"),
            Lifetime::Part(p, k) => format!("part{p}.{k}"),
        }).collect::<Vec<_>>().join(",");
        println!("nested-v1 {seed} accept {}.{} {element} {} {loans}",
            projection.trait_name, projection.name, names.join(","));
    }
}
