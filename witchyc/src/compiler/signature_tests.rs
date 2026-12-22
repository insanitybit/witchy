//! Offline observations before alias expansion at a trait method.
fn reference(life: &str, unique: bool, boolean: bool) -> String {
    let permission = if unique { "mut " } else { "" };
    let element = if boolean { "Bool" } else { "U64" };
    format!("&'{life} {permission}{element}")
}

fn observe(source: &str) -> String {
    let p = super::parse(source).unwrap_or_else(|e| panic!("{}\n{source}", e.message));
    let [pairs] = p.signature_equations.values().collect::<Vec<_>>()[..] else {
        panic!("expected a single method with equations\n{source}");
    };
    assert_eq!(pairs.len(), 3);
    let raw = pairs.iter().map(|(x, y)| format!("{}={}", x.render(), y.render()))
        .collect::<Vec<_>>().join("|");
    let result = match super::check::program(&p) {
        Ok(_) => "accept",
        Err(e) if e.message.as_ref() == super::methods::WRONG_SIGNATURE => "refuse",
        Err(e) => panic!("{}\n{source}", e.message),
    };
    format!("{raw} {result}")
}

fn example(unique: bool, reverse: bool, chain: bool, names: [&str; 2],
    wanted: usize, given: usize, change: usize) -> String {
    let first = reference("a", unique, false);
    let item = if chain { "Loan<'a>" } else { &first };
    let result = reference("a", unique ^ (change == 1), change == 2);
    let input = |l: &str, alias| if alias { format!("Part<'{l}>") }
        else { reference(l, unique, false) };
    let left = |l: &str| input(l, !reverse);
    let right = |l: &str| input(l, reverse);
    let t = left(["x", "y"][wanted]);
    let r = if change == 3 { "static" } else { names[given] };
    let u = if reverse { format!("Output<'{r}>") }
        else { reference(r, unique ^ (change == 1), change == 2) };
    let [a, b] = names;
    let v = ["first", "second"][given];
    format!("type Loan<'a> = {first}
type Part<'a> = {item}
type Output<'a> = {result}
trait Pick:
    fn pick<'x, 'y>(self: &Self, first: {}, second: {}) -> {t}
type Marker:
    n: U64
impl Pick for Marker:
    fn pick<'{a}, '{b}>(self: &Marker, first: {}, second: {}) -> {u}:
        return {v}
fn main():
    return
", left("x"), left("y"), right(a), right(b))
}

#[test]
#[ignore = "emits evidence for witchyc/type-model/compare"]
fn alias_grid() {
    for unique in [false, true] {
        for reverse in [false, true] {
            for chain in [false, true] {
                for names in [["x", "y"], ["y", "x"], ["r", "s"]] {
                    for wanted in 0..2 {
                        for given in 0..2 {
                            for change in 0..4 {
                                let source = example(unique, reverse, chain, names, wanted, given, change);
                                let [a, b] = names;
                                let observation = observe(&source);
                                println!("signature-v1 {unique} {reverse} {chain} {a}{b} {wanted} {given} {change} {observation}");
                            }
                        }
                    }
                }
            }
        }
    }
}
