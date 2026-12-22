//! Offline comparison of checked lending defaults and their overrides.
use crate::compiler::{check, logical_body::Ty, parse, semantic_types::{Constant, Kind}};
use super::Lifetime;

fn source(seed: usize) -> String {
    let test = seed / 48;
    let choice = seed / 16 % 3;
    let unique = seed / 8 % 2 == 1;
    let loan = |mutable| if mutable { "mut " } else { "" };
    let default = loan(unique);
    let chosen = match choice { 0 => unique, 1 => false, _ => true };
    let mode = chosen ^ (test == 4);
    let result = loan(mode);
    let returned = if mode { "x" } else { "&*x" };
    let fallback = if test == 2 { "'static" } else { "'a" };
    let step = if test == 3 { "'static" } else { "'step" };
    let any = if test == 1 { "" } else { ": Any" };
    let (parameters, binders, application, usage) = if test == 6 {
        ("const N: U64, T", "const K: U64, Z", "N, T", "M, E")
    } else {
        ("T, const N: U64", "Z, const K: U64", "T, N", "E, M")
    };
    let declaration = if choice != 0 || test == 3 {
        format!("    type Item<'step, {binders}> = &{step} {}[Z; K]\n", loan(chosen))
    } else { String::new() };
    let regions = ["'x", if test == 7 { "'x" } else { "'y" }];
    let index = seed % 2;
    let operand = ["a", "b"][index ^ usize::from(test == 5)];
    let region = regions[index];
    let second = regions[1];
    format!("trait Source:
    type Item<'a, {parameters}>{any} where Self: 'a = &{fallback} {default}[T; N]
    fn lend<'s, T: 'static, const N: U64>(self: &Self, x: &'s mut [T; N]) -> Self.Item<'s, {application}>
type View:
    marker: U64
impl Source for View:
{declaration}    fn lend<'s, E: 'static, const M: U64>(self: &View, x: &'s mut [E; M]) -> &'s {result}[E; M]:
        return {returned}
fn choose<'x, 'y, S: Source, E: 'static, const M: U64>(s: &S, a: &'x mut [E; M], b: &{second} mut [E; M]) -> S.Item<{region}, {usage}>:
    return s.lend({operand})
fn main():
    return
")
}

#[test]
#[ignore = "offline comparison of borrowing family applications"]
fn windows() {
    for seed in 0..384 {
        let text = source(seed);
        let (ast, mut program) = match parse(&text).and_then(|ast| {
            check::program(&ast).map(|program| (ast, program))
        }) {
            Ok(result) => result,
            Err(d) => {
                let reason = if d.message.contains("a lending family must return") { "equation" }
                    else if d.message.contains("parameters and result must match") { "method" }
                    else if d.message.contains("lifetime may not live long enough") { "origin" }
                    else { panic!("unexpected refusal at {seed}: {}\n{text}", d.message) };
                println!("window-v1 {seed} reject {reason}");
                continue;
            }
        };
        let [implementation] = program.impls.own("Source", "View") else { panic!("missing implementation") };
        let size = 2 + (seed / 2 % 2) as u64;
        let length = program.types.intern_constant(Constant::Number(size)).unwrap();
        let element = [Ty::U64, Ty::Bool][seed / 4 % 2];
        let args = if seed / 48 == 6 { [length, element] } else { [element, length] };
        let ty = program.impls.project(&mut program.types, implementation.this, "Source",
            &args, "Item", None, 0).expect("selected family");
        let Ty::Borrow { mutable, pointee } = ty else { panic!("missing loan") };
        let Kind::Array(output, width) = program.types.get(pointee.ty()).expect("array").kind else {
            panic!("expected array")
        };
        assert_eq!(output, element);
        assert_eq!(width.fixed() as u64, size);
        let mode = if mutable { "unique" } else { "shared" };
        let element = match output { Ty::Bool => "Bool", Ty::U64 => "U64", _ => unreachable!() };
        let reflected = check::reflect(&ast).expect("checked declarations");
        let sig = &reflected.signatures["choose"];
        let [loans] = sig.reading.positions.as_slice() else { panic!("expected a single result") };
        let mut own = Vec::new();
        let mut inner = Vec::new();
        for l in loans {
            match l {
                Lifetime::Own(p) => own.push(*p),
                Lifetime::Inner(p) => inner.push(*p),
                Lifetime::Part(..) => panic!("unexpected record field"),
            }
        }
        let mut statics = Vec::new();
        for l in &sig.reading.statics {
            let Lifetime::Inner(p) = l else { panic!("unexpected static receiver at {seed}") };
            statics.push(*p);
        }
        assert_eq!(sig.reading.statics, sig.reading.bounded);
        let slots = |ps: &[usize]| ps.iter().map(usize::to_string).collect::<Vec<_>>().join(",");
        println!("window-v1 {seed} accept {mode} {element} {} own={} inner={} static={}",
            width.fixed(), slots(&own), slots(&inner), slots(&statics));
    }
}
