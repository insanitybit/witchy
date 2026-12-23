//! Compare the actual lending slots in a pair of generic functions.
//! Trait order and binder spelling vary independently of the premise.
use crate::ast::{Declaration, Function, ProjectionRoot, Type};
use crate::compiler::{check, parse};

fn clause(bits: usize, receiver: &str, life: &str) -> String {
    let head = if bits & 1 == 0 { "First" } else { "Second" };
    let ty = if bits & 2 == 0 { "U64" } else { "Bool" };
    let n = if bits & 4 == 0 { 1 } else { 3 };
    let flag = bits & 8 != 0;
    let predicate = if bits & 16 == 0 { "Score" } else { "Weight" };
    format!("for<'{life}> ({receiver} as {head}).Item<'{life}, {ty}, {n}, {flag}>: {predicate}")
}

fn program(need: usize, offer: usize, reverse: bool, short: bool) -> String {
    let order = |b| if b { "Second + First" } else { "First + Second" };
    let selected = if need & 1 == 0 { "First" } else { "Second" };
    let a = if short { selected } else { order(!reverse) };
    let b = order(reverse);
    let mut demand = clause(need, "R", if reverse { "call" } else { "x" });
    if short { demand = demand.replace(&format!("(R as {selected})"), "R"); }
    let given = clause(offer, "S", if reverse { "x" } else { "step" });
    format!("trait Score:
    fn score(self: Self) -> U64
trait Weight:
    fn weight(self: Self) -> U64
trait First:
    type Item<'a, T, const N: U64, const B: Bool> where Self: 'a
trait Second:
    type Item<'b, E, const M: U64, const C: Bool> where Self: 'b
fn need<R: {a}>(v: &R) where {demand}:
    return
fn relay<S: {b}>(s: &S) where {given}:
    need(s)
fn main():
    return
")
}

fn bare(t: &Type) -> &str {
    let Type::Named(n, args) = t else { panic!("not a named operand {t:?}") };
    assert!(args.is_empty());
    n
}

fn evidence(f: &Function) -> (String, Vec<String>) {
    let mut slots = Vec::new();
    let mut found = None;
    for projection in &f.projections {
        assert_eq!(projection.receiver, ProjectionRoot::Slot(0));
        assert_eq!(projection.name, "Item");
        let slot = f.generics.iter().position(|n| n == bare(&projection.ty)).unwrap();
        let bounds = &f.bounds[slot];
        assert_eq!(bounds.iter().filter(|b| b.as_str() == check::LENT).count(), 1);
        let mut required = bounds.iter().filter(|b| b.as_str() != check::LENT);
        let [element, n, flag] = projection.arguments.as_slice() else { panic!("wrong inputs") };
        let length = bare(n).strip_prefix("Witchy#U64#").unwrap();
        let flag = bare(flag).strip_prefix("Witchy#Bool#").unwrap();
        let key = format!("{} {} {length} {flag}", projection.trait_name, bare(element));
        assert!(!slots.contains(&key), "duplicate projection");
        slots.push(key.clone());
        // A call may also request a slot for which the caller has no fact.
        let Some(predicate) = required.next() else { continue };
        assert!(required.next().is_none());
        let row = format!("{key} {predicate}");
        assert!(found.replace(row).is_none(), "extra premise");
    }
    slots.sort();
    (found.expect("missing ranked premise"), slots)
}

#[test]
#[ignore = "offline ranked family comparison"]
fn grid() {
    for seed in 0..4096 {
        let src = program(seed % 32, seed / 32 % 32, seed & 1024 != 0, seed >= 2048);
        let parsed = parse(&src).unwrap_or_else(|d| panic!("{seed}: {}\n{src}", d.message));
        let read = |name| {
            let mut matches = parsed.declarations.iter().filter_map(|d| match d {
                Declaration::Function(f) if f.name == name => Some(f),
                _ => None,
            });
            let observed = evidence(matches.next().unwrap());
            assert!(matches.next().is_none());
            observed
        };
        let ((need, formal), (offer, slots)) = (read("need"), read("relay"));
        assert_eq!(formal.len(), 1);
        let (_, bound) = need.rsplit_once(' ').unwrap();
        let result = match check::program(&parsed) {
            Ok(_) => "accept",
            Err(d) if d.message.contains(&format!("does not implement `{bound}`")) => "refuse",
            Err(d) => panic!("{seed}: {}\n{src}", d.message),
        };
        let projected = slots.join(",");
        println!("ranked-v1 {seed} {need} {offer} [{projected}] {result}");
    }
}
