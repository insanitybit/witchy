//! Inference from a partial impl header. Keep the caller slots distinct
//! from the impl slots even when they have the same local numbers.
use super::super::{check, instances, parse, logical_body::{Stmt, Value}};

fn source(shape: usize, z: usize, seed: usize, hint: usize, order: usize, binders: usize) -> String {
    let reply = ["T", "Boxed<T>", "Duo<Z, T>", "Z", "Boxed<Z>", "Duo<T, T>"][shape];
    let variables = ["T, Z", "Z, T"][binders];
    let terms = ["", "n", "b", "Boxed(n)", "Duo(b, n)"];
    let maker = terms[z + 1];
    let mut formals = vec!["Y", "X", "M: Link<X, Y>"];
    let mut setup = String::new();
    let mut params = String::new();
    let mut args = String::new();
    match seed {
        0 => {}
        1 | 2 => {
            params.push_str(", x: X");
            args.push_str(&format!(", {}", terms[seed]));
        }
        _ => {
            formals.push("G: Give<X>");
            params.push_str(", g: &G");
            args.push_str(", &g");
            setup = format!("let g = Source({})\n    ", terms[seed - 2]);
        }
    }
    if order != 0 { formals.reverse(); }
    if hint != 0 {
        params.push_str(", y: Y");
        args.push_str(&format!(", {}", terms[hint]));
    }
    let formals = formals.join(", ");
    format!("type Maker<Z>:
    item: Z
type Source<X>:
    item: X
type Boxed<T>:
    item: T
type Duo<A, B>:
    key: A
    value: B
trait Link<X, Y>:
    fn weight(self: &Self) -> U64
trait Give<X>:
    fn give(self: &Self) -> X
impl<T> Give<T> for Source<T>:
    fn give(self: &Source<T>) -> T:
        return self.item
impl<{variables}> Link<T, {reply}> for Maker<Z>:
    fn weight(self: &Maker<Z>) -> U64:
        return 5
fn emit<{formals}>(m: &M{params}) -> U64:
    return m.weight()
fn main():
    let n: U64 = 7
    let b = true
    let maker = Maker({maker})
    {setup}let choice = emit(&maker{args})
")
}

fn observe(source: &str, order: usize, via: bool) -> String {
    let tree = parse(source).unwrap_or_else(|e| panic!("{}\n{source}", e.message));
    let program = match check::program(&tree) {
        Ok(program) => program,
        Err(e) if e.message.starts_with("generic call has ambiguous type arguments")
            || e.message.contains("does not implement `Link<")
            || e.message.contains("does not implement `Give<") => return "refuse".into(),
        Err(e) => panic!("{}\n{source}", e.message),
    };
    let f = program.functions.iter().find(|f| f.name == "main").unwrap();
    let Some(Stmt::Set(i, e)) = f.body.last() else { panic!("missing binding") };
    assert_eq!(f.local_names[i], "choice");
    let Value::Call(c) = &e.kind else { panic!("missing application") };
    assert_eq!(program.functions[c.definition.0 as usize].name, "emit");
    let mut variables = c.substitutions.clone();
    if order != 0 { variables.reverse(); }
    assert_eq!(variables.len(), if via { 4 } else { 3 });
    let [y, x, ..] = variables.as_slice() else { unreachable!() };
    let [decl] = program.impls.own("Link", "Maker") else { panic!("one impl") };
    let method = decl.method("weight");
    let plan = instances::prepare(program).unwrap_or_else(|e| panic!("{}\n{source}", e.message));
    let emit = plan.instances.iter().find(|i| i.function.name == "emit").unwrap();
    let [Stmt::Return(e, ..)] = emit.function.body.as_slice() else { panic!("unexpected emit") };
    let Value::Call(k) = &e.kind else { panic!("missing method call") };
    let body = &plan.instances[k.instance.unwrap() as usize];
    assert_eq!(body.function.name, method);
    let [a, b] = body.arguments.as_slice() else { panic!("expected two impl slots") };
    let name = |ty| plan.types.type_name(ty).unwrap().replace(' ', "");
    format!("accept {} {} Link.weight {} {}", name(*x), name(*y), name(*a), name(*b))
}

#[test]
#[ignore = "offline inference through partially known impl headers"]
fn grid() {
    for shape in 0..6 {
        for z in 0..2 {
            for seed in 0..5 {
                for hint in 0..5 {
                    for order in 0..2 {
                        for binders in 0..2 {
                            let code = source(shape, z, seed, hint, order, binders);
                            let decision = observe(&code, order, seed >= 3);
                            println!("header-inputs-v1 {shape} {z} {seed} {hint} {order} {binders} {decision}");
                        }
                    }
                }
            }
        }
    }
}
