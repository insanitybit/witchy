//! Offline. Follow the actual direct or forwarded call edge and read the
//! selected constant and the complete substitution in binder order.
use crate::compiler::{
    check, instances, parse,
    logical_body::{Function, Stmt, Ty, Value},
};
use crate::diagnostic::Diagnostic;

const EXACT: &str = "specialize<Duo<U64, Bool>, U64> fn choose(left: &Duo<U64, Bool>, right: &U64) -> U64:
    3
";
const REVERSE: &str = "specialize<Duo<Y, X>, U64> fn choose<X, Y>(left: &Duo<Y, X>, right: &U64) -> U64:
    1
";
const STRAIGHT: &str = "specialize<Duo<X, Y>, Bool> fn choose<X, Y>(left: &Duo<X, Y>, right: &Bool) -> U64:
    2
";
const CROSS: &str = "specialize<Duo<U64, Bool>, Z> fn choose<Z>(left: &Duo<U64, Bool>, right: &Z) -> U64:
    4
";
const REPEATED: &str = "specialize<Duo<X, X>, U64> fn choose<X>(left: &Duo<X, X>, right: &U64) -> U64:
    5
";

fn example(seed: usize) -> String {
    let mut cases = match seed / 128 {
        0 => vec![REVERSE, EXACT, STRAIGHT],
        1 => vec![REVERSE, STRAIGHT],
        2 => vec![EXACT, STRAIGHT],
        3 => vec![REVERSE, EXACT],
        4 => vec![EXACT],
        5 => vec![REVERSE, EXACT, CROSS],
        6 => vec![EXACT, REVERSE, EXACT],
        7 => vec![EXACT, REPEATED],
        _ => unreachable!(),
    };
    if seed & 2 != 0 { cases.reverse(); }
    let items = cases.concat();
    let scalar = |bit: usize| if seed & bit == 0 { ("U64", "1") } else { ("Bool", "false") };
    let (x, a) = scalar(4);
    let (y, b) = scalar(8);
    let (z, c) = scalar(16);
    let (first, v) = if seed & 32 == 0 {
        (x.to_string(), a.to_string())
    } else {
        (format!("Duo<{x}, Bool>"), format!("Duo({a}, true)"))
    };
    let (left, value) = if seed & 64 == 0 {
        (format!("Duo<{first}, {y}>"), format!("Duo({v}, {b})"))
    } else {
        (first, v)
    };
    let call = if seed & 1 == 0 { "choose" } else { "relay" };
    format!("type Duo<A, B>:
    first: A
    second: B
fn choose<A, B>(left: &A, right: &B) -> U64:
    0
{items}fn relay<A, B>(left: &A, right: &B) -> U64:
    choose(left, right)
fn main():
    let lhs: {left} = {value}
    let rhs: {z} = {c}
    let answer = {call}(&lhs, &rhs)
")
}

fn target<'a>(plan: &'a instances::Plan, f: &Function) -> &'a instances::Instance {
    let mut calls = f.body.iter().filter_map(|s| {
        let (Stmt::Set(_, e) | Stmt::Return(e, ..)) = s else { return None };
        let Value::Call(edge) = &e.kind else { return None };
        Some(edge)
    });
    let edge = calls.next().expect("missing selection");
    assert!(calls.next().is_none());
    let selected = &plan.instances[edge.instance.unwrap() as usize];
    assert_eq!(edge.definition, selected.definition);
    assert_eq!(edge.substitutions, selected.arguments);
    selected
}

fn show(plan: &instances::Plan, t: Ty) -> String {
    match t {
        Ty::Bool => "Bool".into(),
        Ty::U64 => "U64".into(),
        _ => {
            assert_eq!(plan.types.nominal(t), Some("Duo"));
            let args = plan.types.impl_arguments(t);
            let [a, b] = args.as_slice() else { panic!("unexpected Duo arguments") };
            format!("Duo<{},{}>", show(plan, *a), show(plan, *b))
        }
    }
}

fn observe(source: &str) -> Result<String, Diagnostic> {
    let syntax = parse(source)?;
    let plan = instances::prepare(check::program(&syntax)?)?;
    let first = target(&plan, &plan.instances[plan.main as usize].function);
    let (route, body) = if first.function.name == "relay" {
        ("relay", target(&plan, &first.function))
    } else {
        ("direct", first)
    };
    let chosen = |name: &str| name == "choose" || name.starts_with("choose$case$");
    assert!(chosen(&body.function.name));
    assert_eq!(plan.instances.iter().filter(|i| chosen(&i.function.name)).count(), 1);
    let [Stmt::Return(expr, ..)] = body.function.body.as_slice() else { panic!("unexpected body") };
    let Value::U64(id) = expr.kind else { panic!("missing body identifier") };
    let inputs = body.arguments.iter().map(|ty| show(&plan, *ty)).collect::<Vec<_>>();
    Ok(format!("{route} {id} [{}]", inputs.join(" ")))
}

#[test]
#[ignore = "offline multiple specialization and shadowing comparison"]
fn grid() {
    for seed in 0..1024 {
        let source = example(seed);
        let result = match observe(&source) {
            Ok(row) => row,
            Err(e) if e.message.contains("overlapping structural specializations") => "overlap".into(),
            Err(e) if e.message.contains("duplicate specialization") => "duplicate".into(),
            Err(e) if e.message.contains("must occur only once") => "repeated".into(),
            Err(e) => panic!("{}\n{source}", e.message),
        };
        println!("structural-v1 {seed} {result}");
    }
}
