//! Compare a generic body before substitution and follow its actual
//! instantiated call. Equal concrete argument types can mask choosing
//! the wrong generic slot. An effect promise still constrains a quiet
//! caller even when the current implementation happens to be quiet.
use crate::compiler::{
    check, execution, instances, parse,
    logical_body::{Expr, Function, Stmt, Value},
    logical_place::Projection,
};

mod chain;

const TYPES: [&str; 6] = ["X", "Y", "Tag<X>", "Tag<Y>", "Duo<X, Y>", "Duo<Y, X>"];
const VALUES: [&str; 12] = [
    "self.left", "self.right", "x", "y", "Tag(self.left)", "Tag(self.right)", "Tag(x)", "Tag(y)",
    "Duo(x, y)", "Duo(y, x)", "Duo(self.left, self.right)", "Duo(self.right, self.left)",
];
const PROMISES: [&str; 5] = ["", " noalloc", " noblock", " noreentry", " noalloc noblock noreentry"];

fn source(point: usize, ty: usize, expression: usize, writes: bool, declared: usize, needed: usize) -> String {
    let (x, y, left, right, a, b) = [
        ("U64", "Bool", "42", "true", "10", "false"),
        ("U64", "U64", "42", "52", "10", "20"),
        ("Bool", "U64", "true", "42", "false", "10"),
    ][point];
    let ty = TYPES[ty];
    let value = VALUES[expression];
    let log = if writes { "        port.print_int(7)\n" } else { "" };
    let (contract, promise) = (PROMISES[declared], PROMISES[needed]);
    format!("trait Observe<A, B>:
    type Out
    fn choose(self: &Self, x: A, y: B, port: &Console<Write>) -> Self.Out{contract}
type Tag<X>:
    item: X
type Duo<A, B>:
    left: A
    right: B
impl<X, Y> Observe<X, Y> for Duo<X, Y>:
    type Out = {ty}
    fn choose(self: &Duo<X, Y>, x: X, y: Y, port: &Console<Write>) -> {ty}:
{log}        return {value}
fn inspect<A, B, W: Observe<A, B>>(v: &W, a: A, b: B, port: &Console<Write>) -> (W as Observe<A, B>).Out{promise}:
    return v.choose(a, b, port)
fn main(port: Console<Write>):
    let p: Duo<{x}, {y}> = Duo({left}, {right})
    let a: {x} = {a}
    let b: {y} = {b}
    let _ = inspect(&p, a, b, &port)
")
}

fn term(expr: &Expr) -> String {
    match &expr.kind {
        Value::ReadPlace(place) => match (place.root, place.projections.as_slice()) {
            (0, []) => "receiver".into(),
            (0, [Projection::Field { ordinal }]) if *ordinal < 2 => format!("field{ordinal}"),
            (1 | 2, []) => format!("arg{}", place.root - 1),
            _ => panic!("unexpected read {place:?}"),
        },
        Value::Aggregate(fields) => match fields.as_slice() {
            [x] => format!("tag({})", term(x)),
            [x, y] => format!("duo({},{})", term(x), term(y)),
            _ => panic!("unexpected record"),
        },
        other => panic!("unexpected output {other:?}"),
    }
}

fn returned(f: &Function) -> &Expr {
    let Some(Stmt::Return(e, ..)) = f.body.last() else { panic!("missing return in {}", f.name) };
    e
}

fn observe(source: &str) -> String {
    let syntax = parse(source).unwrap();
    let program = match check::program(&syntax) {
        Ok(p) => p,
        Err(e) => {
            assert!(e.message.contains("type mismatch"), "{}\n{source}", e.message);
            return "type".into();
        }
    };
    let declarations = program.impls.own("Observe", "Duo");
    assert_eq!(declarations.len(), 1);
    let method = declarations[0].method("choose");
    let f = program.functions.iter().find(|f| f.name == method).unwrap();
    let generic = term(returned(f));
    let reader = program.functions.iter().find(|f| f.name == "inspect").unwrap();
    let Value::Call(c) = &returned(reader).kind else { panic!("generic method call") };
    let required = &program.functions[c.definition.0 as usize];
    assert!(required.required && required.name == "Observe.choose");
    let declared = program.effects[required.definition.0 as usize].excludes;
    let demand = program.effects[reader.definition.0 as usize].excludes;
    let plan = match instances::prepare(program) {
        Ok(plan) => plan,
        Err(e) => {
            assert!(e.message.contains("violates"), "{}\n{source}", e.message);
            return "effect".into();
        }
    };
    let entry = plan.instances.iter().find(|i| i.function.name == "inspect").unwrap();
    let Value::Call(c) = &returned(&entry.function).kind else { panic!("instantiated method call") };
    let selected = &plan.instances[c.instance.unwrap() as usize];
    let body = &selected.function;
    assert_eq!(body.name, method);
    assert_eq!(entry.function.result, body.result);
    assert_eq!(generic, term(returned(body)));
    let op = match body.body.as_slice() {
        [Stmt::Return(..)] => "pure",
        [Stmt::Eval(Expr { kind: Value::Print(port, arg, ..), .. }), Stmt::Return(..)]
            if port.root == 3 && matches!(arg.kind, Value::U64(7)) => "write",
        other => panic!("unexpected body {other:?}"),
    };
    let direct = execution::direct_flags(&plan.types, &body.body);
    let name = |ty| plan.types.type_name(ty).unwrap().replace(' ', "");
    let [x, y] = selected.arguments.as_slice() else { panic!("two receiver slots") };
    format!("body {} {} {} {generic} {op} {direct} {declared} {demand}", name(*x), name(*y), name(body.result))
}

#[test]
#[ignore = "offline selection, generic method body and effects comparison"]
fn grid() {
    for point in 0..3 {
        for ty in 0..TYPES.len() {
            for e in 0..VALUES.len() {
                let result = observe(&source(point, ty, e, false, 4, 4));
                println!("impl-body-v1 value {point} {ty} {e} {result}");
            }
        }
        for writes in 0..2 {
            for declared in 0..PROMISES.len() {
                for needed in 0..PROMISES.len() {
                    let result = observe(&source(point, 0, 0, writes == 1, declared, needed));
                    println!("impl-body-v1 effect {point} {writes} {declared} {needed} {result}");
                }
            }
        }
    }
}
