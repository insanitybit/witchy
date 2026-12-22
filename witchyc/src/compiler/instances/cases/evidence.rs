//! Read the reached instance after forwarding, case selection and
//! substitution. The ordinary build never enumerates these examples.
use crate::compiler::{check, instances, logical_body::Ty, parse};

fn example(shape: usize, owners: bool, wide: bool, site: usize, reverse: bool, forward: bool) -> String {
    let (key, make) = [
        ("Wrap<T>", "Wrap(x)"),
        ("Marker<T>", "Marker(1)"),
        ("Wrap<Wrap<T>>", "Wrap(Wrap(x))"),
        ("Wrap<Marker<T>>", "Wrap(Marker(1))"),
        ("Probe<T>", "Probe(1)"),
        ("Wrap<Probe<T>>", "Wrap(Probe(1))"),
        ("Slot<T>", "Filled(x)"),
        ("Pair<Bool, T>", "Pair(true, x)"),
    ][shape];
    let bound = if owners { ": Any" } else { "" };
    let case = match (key.contains("Probe"), wide) {
        (true, true) => ": Any + ?Move", (true, false) | (false, true) => ": Any", _ => "",
    };
    let exact = key.replace('T', "U64");
    let exact = if site == 3 { String::new() } else {
        format!("specialize<{exact}> fn tag(value: &{exact}) -> U64:\n    2\n")
    };
    let pattern = format!("specialize<{key}> fn tag<T{case}>(value: &{key}) -> U64:\n    1\n");
    let items = if reverse { pattern + &exact } else { exact + &pattern };
    let (arg, value) = match site {
        0 => ("Bool".to_owned(), "true".to_owned()),
        2 => (key.replace('T', "Bool"), make.replace('x', "false")),
        _ => (key.replace('T', "U64"), make.replace('x', "42")),
    };
    let call = if forward { "relay" } else { "tag" };
    format!("type Wrap<T>:
    field: T
type Marker<T>:
    id: U64
type Probe<T: ?Move>:
    id: U64
type Slot<T>:
    Filled(T)
    Empty
type Pair<A, B>:
    left: A
    right: B
fn tag<A{bound}>(value: &A) -> U64:
    0
{items}fn relay<A{bound}>(value: &A) -> U64:
    tag(value)
fn main():
    let v: {arg} = {value}
    let answer = {call}(&v)
")
}

fn decision(source: &str) -> &'static str {
    let syntax = parse(source).unwrap();
    let checked = check::program(&syntax).unwrap_or_else(|e| panic!("{}\n{source}", e.message));
    let plan = match instances::prepare(checked) {
        Ok(plan) => plan,
        Err(e) if e.message.contains("the fallback does not guarantee") => return "copy",
        Err(e) if e.message.contains("a structural case cannot assume") => return "move",
        Err(e) => panic!("{}\n{source}", e.message),
    };
    let mut reached = plan.instances.iter().filter(|i| {
        let name = i.function.name.as_str();
        name == "tag" || name.starts_with("tag$case$")
    });
    let body = reached.next().unwrap();
    assert!(reached.next().is_none());
    match (body.function.name.as_str(), body.arguments.as_slice()) {
        ("tag", [Ty::Bool]) => "fallback Bool",
        ("tag", _) => panic!("wrong fallback arguments {:?}\n{source}", body.arguments),
        (_, []) => "exact",
        (_, [Ty::Bool]) => "case Bool",
        (_, [Ty::U64]) => "case U64",
        _ => panic!("wrong instance {:?}\n{source}", body.arguments),
    }
}

#[test]
#[ignore = "offline specialization and capture comparison"]
fn grid() {
    for seed in 0..512 {
        let src = example(seed / 64, seed & 32 != 0, seed & 16 != 0,
            (seed / 4) % 4, seed & 2 != 0, seed & 1 != 0);
        println!("case-v1 {seed} {}", decision(&src));
    }
}
