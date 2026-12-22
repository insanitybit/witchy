//! Observe resolved trait applications and equations after checking a
//! generic body. The Lean example expands its own declarations.
use crate::ast::{Declaration, ProjectionRoot};

fn binding(n: u8) -> &'static str {
    match n {
        0 => "",
        1 => ", Item = U64",
        2 => ", Item = Bool",
        _ => unreachable!(),
    }
}

fn example(left: u8, right: u8, direct: u8, via: u8, distinct: bool, reverse: bool) -> String {
    let key = if distinct { "Bool" } else { "U64" };
    let mut bounds = [format!("Both<U64, {key}{}>", binding(via)),
        format!("Read<U64{}>", binding(direct))];
    if reverse { bounds.reverse(); }
    let bounds = bounds.join(" + ");
    let (l, r) = (binding(left), binding(right));
    format!("trait Read<K>:
    type Item
trait First<A>: Read<A{l}>:
    fn first(self: &Self) -> U64
trait Second<B>: Read<B{r}>:
    fn second(self: &Self) -> U64
trait Both<P, Q>: First<P> + Second<Q>:
    fn both(self: &Self) -> U64
fn probe<T: {bounds}>(x: &T, y: (T as Read<U64>).Item, z: (T as Read<{key}>).Item):
    return
fn main():
    return
")
}

fn observe(source: &str, distinct: bool) -> String {
    let program = match super::parse(source) {
        Ok(p) => p,
        Err(e) if e.message.contains("ambiguous inherited associated type `Item`") => return "ambiguous".into(),
        Err(e) if e.message.contains("conflicting bindings for `(T as Read<U64>).Item`") => return "conflict".into(),
        Err(e) => panic!("{}\n{source}", e.message),
    };
    super::check::program(&program).unwrap_or_else(|e| panic!("{}\n{source}", e.message));
    let f = program.declarations.iter().find_map(|d| match d {
        Declaration::Function(f) if f.name == "probe" => Some(f),
        _ => None,
    }).unwrap();
    assert_eq!(f.generics[0], "T");
    let mut heads = f.bounds[0].clone();
    heads.sort();
    let mut equations = Vec::new();
    let mut open = std::collections::BTreeSet::new();
    for p in &f.projections {
        assert_eq!(p.receiver, ProjectionRoot::Slot(0));
        assert_eq!(p.arguments.len(), 1);
        let spelling = p.ty.render();
        let value = if f.generics[1..].contains(&spelling) {
            assert!(open.insert(spelling), "shared hidden slot\n{source}");
            "open"
        } else {
            assert!(matches!(spelling.as_str(), "U64" | "Bool"), "{spelling}\n{source}");
            spelling.as_str()
        };
        equations.push(format!("{}<{}>.{}={value}", p.trait_name, p.arguments[0].render(), p.name));
    }
    assert_eq!(open.len() + 1, f.generics.len());
    for (i, key) in ["U64", if distinct { "Bool" } else { "U64" }].into_iter().enumerate() {
        let slot = f.projections.iter().find(|p| p.arguments[0].render() == key).unwrap();
        assert_eq!(f.parameters[i + 1].1, slot.ty, "{source}");
    }
    equations.sort();
    format!("accept [{}] [{}]", heads.join("|"), equations.join("|"))
}

#[test]
#[ignore = "offline comparison with the Lean supertrait model"]
fn closure_grid() {
    for distinct in [false, true] {
        for reverse in [false, true] {
            for left in 0..3 {
                for right in 0..3 {
                    for direct in 0..3 {
                        for via in 0..3 {
                            let source = example(left, right, direct, via, distinct, reverse);
                            let answer = observe(&source, distinct);
                            println!("premises-v1 {distinct} {reverse} {left} {right} {direct} {via} {answer}");
                        }
                    }
                }
            }
        }
    }
}
