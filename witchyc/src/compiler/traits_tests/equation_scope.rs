//! Observe the lifted binders and the origins in an associated
//! equation even when no method asks for the result.
use crate::compiler::{check, parse};

fn source(seed: usize) -> String {
    fn list(names: &[&str]) -> String {
        if names.is_empty() { String::new() } else { format!("<{}>", names.join(", ")) }
    }
    let declared = list(&["'t", "'u"][..seed % 3]);
    let flip = seed >= 225;
    let locals = if flip { ["'q", "'p"] } else { ["'p", "'q"] };
    let args = &locals[..seed / 3 % 3];
    let given = list(args);
    let head = if flip { "'right, 'left" } else { "'left, 'right" };
    let origin = |i: usize| match i % 5 {
        0 | 1 => args.get(i % 5).copied().unwrap_or("'free"),
        2 => "'left",
        3 => "'right",
        _ => "'static",
    };
    let x = origin(seed / 9);
    let y = origin(seed / 45);
    format!("trait Source:
    type Read{declared}
type Holder<'a, 'b>:
    one: &'a U64
    two: &'b U64
impl<'left, 'right, 'free> Source for Holder<{head}>:
    type Read{given} = Holder<{x}, {y}>
fn main():
    return
")
}

#[test]
#[ignore = "offline equation scope comparison"]
fn grid() {
    for seed in 0..450 {
        let src = source(seed);
        let emit = |out: &str| println!("equation-scope-v1 {seed} {out}");
        let parsed = match parse(&src) {
            Ok(parsed) => parsed,
            Err(d) if d.message.contains("lifetime parameter count for associated type") => {
                emit("arity");
                continue;
            }
            Err(d) => panic!("{seed}: {}\n{src}", d.message),
        };
        if let Err(d) = check::program(&parsed) {
            if d.message.contains("is not constrained by the impl trait") {
                emit("free");
                continue;
            }
            panic!("{seed}: {}\n{src}", d.message);
        }
        let mut matches = parsed.implements.iter().filter(|i| i.trait_name == "Source");
        let selected = matches.next().expect("missing source impl");
        assert!(matches.next().is_none());
        let [(member, ty, _, locals)] = selected.outputs.as_slice() else { panic!("missing output") };
        assert_eq!(member, "Read");
        let mut scope = locals.clone();
        selected.self_type.lifetimes_written(&mut scope);
        let mut written = vec![];
        ty.lifetimes_written(&mut written);
        let positions = written.iter().map(|s| {
            if s == "'static" { return "static".to_owned(); }
            scope.iter().position(|name| name == s).expect("unbound region in accepted equation").to_string()
        }).collect::<Vec<_>>();
        emit(&format!("bound {} {}", locals.len(), positions.join(" ")));
    }
}
