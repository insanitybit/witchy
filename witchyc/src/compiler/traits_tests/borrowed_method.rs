//! A borrowing method, through argument permutations and an optional
//! second adapter. Follow the actual edges in the instantiated plan.
use crate::compiler::{
    check, instances, parse,
    logical_body::{Function, InstanceCall, Stmt, Ty, Value},
    logical_place::Projection,
};

fn source(seed: usize) -> String {
    let donor = if seed & 1 == 0 { "self" } else { "other" };
    let promised = if seed & 2 == 0 { "'a" } else { "'b" };
    let declared = if seed & 4 == 0 { "'x" } else { "'y" };
    let swap = seed & 8 != 0;
    let input = if seed & 16 == 0 { "right" } else { "left" };
    let select = |flip| if (seed & 2 != 0) ^ flip { "'v" } else { "'u" };
    let pick = if swap { "q.pick(p)" } else { "p.pick(q)" };
    let mut program = format!("trait Reader:
    type Item<'s> where Self: 's
    fn pick<'a, 'b>(self: &'a Self, other: &'b Self) -> Self.Item<{promised}>
type Word:
    field: U64
impl Reader for Word:
    type Item<'local> = &'local U64
    fn pick<'x, 'y>(self: &'x Word, other: &'y Word) -> &{declared} U64:
        return &{donor}.field
fn forward<'u, 'v, W: Reader>(p: &'u W, q: &'v W) -> W.Item<{}>:
    return {pick}
", select(swap));
    let outer = if seed < 192 { "forward" } else {
        program.push_str(&format!("fn reverse<'u, 'v, W: Reader>(p: &'u W, q: &'v W) -> (W as Reader).Item<{}>:
    return forward(q, p)
", select(!swap)));
        "reverse"
    };
    let mode = seed / 32 % 6;
    let first = "    let first = *r\n";
    let again = "    let again = *r\n";
    let update = if mode == 0 || mode == 3 { "    left = Word(0)\n" } else { "    right = Word(0)\n" };
    program.push_str(&format!("fn main():
    let mut left = Word(42)
    let mut right = Word(43)
    let r = {outer}(&left, &{input})
"));
    if mode >= 2 { program.push_str(first); }
    if mode != 2 { program.push_str(update); }
    if mode != 2 && mode != 5 { program.push_str(again); }
    program
}

fn returned(f: &Function) -> &Value {
    let [Stmt::Return(e, ..)] = f.body.as_slice() else { panic!("missing return in {}", f.name) };
    &e.kind
}

fn observe(src: &str) -> Result<String, crate::diagnostic::Diagnostic> {
    let parsed = parse(src)?;
    let checked = check::program(&parsed)?;
    let forward = checked.functions.iter().find(|f| f.name == "forward").unwrap();
    let Value::Call(edge) = returned(forward) else { panic!("generic call") };
    let contract = &checked.functions[edge.definition.0 as usize];
    assert!(contract.required);
    let [evidence] = &forward.outputs.as_ref().expect("borrowed result")[..] else { panic!("one projection") };
    assert_eq!((&*evidence.trait_name, &*evidence.name), ("Reader", "Item"));
    assert!(evidence.arguments.is_empty());
    assert_eq!(evidence.receiver, Ty::Param { owner: forward.definition, index: 0 });
    let plan = instances::prepare(checked)?;
    let main = &plan.instances.iter().find(|i| i.function.name == "main").unwrap().function;
    let mut calls = main.body.iter().filter_map(|s| match s {
        Stmt::Set(_, e) => match &e.kind { Value::Call(edge) => Some(edge), _ => None },
        _ => None,
    });
    let mut current = calls.next().expect("entry call");
    assert!(calls.next().is_none());
    let mut route = vec![];
    let target = |edge: &InstanceCall| {
        let actual = &plan.instances[edge.instance.unwrap() as usize];
        assert_eq!(edge.definition, actual.definition);
        assert_eq!(edge.substitutions, actual.arguments);
        &actual.function
    };
    let slot = |arg: &Value| match arg {
        Value::Address(p) | Value::ReadPlace(p) if p.projections.is_empty() => p.root,
        other => panic!("expected a local argument, found {other:?}"),
    };
    let (method, field) = loop {
        let [a,b] = current.args.as_slice() else { panic!("two inputs") };
        route.push((slot(&a.kind), slot(&b.kind)));
        let f = target(current);
        match returned(f) {
            Value::Call(next) if route.len() < 3 => current = next,
            Value::Address(p) if matches!(p.projections.as_slice(), [Projection::Field { ordinal: 0 }]) =>
                break (&f.name, p.root),
            Value::Part(x, path) if path == &[0] => break (&f.name, slot(&x.kind)),
            other => panic!("unexpected {} body {other:?}", f.name),
        }
    };
    let owner = route.iter().rev().fold(field, |i, &(a,b)| match i {
        0 => a, 1 => b, _ => panic!("bad forwarded input"),
    });
    let args = route.iter().map(|(a,b)| format!("{a}{b}")).collect::<Vec<_>>().join(",");
    Ok(format!("ok {method} {field} {args} {owner}"))
}

#[test]
#[ignore = "offline field loan comparison"]
fn grid() {
    for seed in 0..384 {
        let src = source(seed);
        let decision = match observe(&src) {
            Ok(value) => value,
            Err(d) if d.message.contains("must match the trait") => "signature".into(),
            Err(d) if d.message.contains("lifetime may not live long enough") => "body".into(),
            Err(d) if d.message.contains("this value is lent") => "write".into(),
            Err(d) => panic!("{seed}: {}\n{src}", d.message),
        };
        println!("borrowed-method-v1 {seed} {decision}");
    }
}
