//! Follow two trait witnesses all the way from the generic caller to
//! the body of each closed instance. The second impl may declare its
//! slots in the opposite order from the receiver and trait inputs.
use super::{PROMISES, Stmt, Value, check, execution, instances, parse, returned, term};
use crate::compiler::logical_body::{Function, InstanceCall};

fn source(point: usize, reverse: bool, start: usize, finish: usize, writes: usize, bounds: [usize; 3]) -> String {
    let (x, y, z, left, right, a, b, c) = [
        ("U64", "Bool", "U64", "42", "true", "10", "false", "11"),
        ("U64", "U64", "U64", "42", "52", "10", "20", "11"),
        ("Bool", "U64", "Bool", "true", "42", "false", "10", "true"),
    ][point];
    let order = if reverse { "Y, X" } else { "X, Y" };
    let tag = ["self.right", "y", "self.left", "x"][start];
    let pair = ["self, y", "y, self", "self, self"][finish];
    let first = if writes & 1 != 0 { "        port.print_int(7)\n" } else { "" };
    let next = if writes & 2 != 0 { "        port.print_int(8)\n" } else { "" };
    let [make, close, need] = bounds.map(|i| PROMISES[i]);
    format!("type Tag<X>:
    item: X
type Duo<X, Y>:
    left: X
    right: Y
trait Make<A, B>:
    type Out
    fn start(self: Self, x: A, y: B, port: &Console<Write>) -> Self.Out{make}
trait Finish<T>:
    type Reply
    fn close(self: Self, y: T, port: &Console<Write>) -> Self.Reply{close}
impl<X, Y> Make<X, Y> for Duo<X, Y>:
    type Out = Tag<Y>
    fn start(self: Duo<X, Y>, x: X, y: Y, port: &Console<Write>) -> Tag<Y>:
{first}        return Tag({tag})
impl<{order}> Finish<Y> for Tag<X>:
    type Reply = Duo<Tag<X>, Y>
    fn close(self: Tag<X>, y: Y, port: &Console<Write>) -> Duo<Tag<X>, Y>:
{next}        return Duo({pair})
fn chain<A, B, C, W: Make<A, B>>(v: W, a: A, b: B, c: C, port: &Console<Write>) -> W.Out.Reply{need} where W.Out: Finish<C>:
    let stage = v.start(a, b, port)
    return stage.close(c, port)
fn main(port: Console<Write>):
    let v: Duo<{x}, {y}> = Duo({left}, {right})
    let a: {x} = {a}
    let b: {y} = {b}
    let c: {z} = {c}
    let _ = chain(v, a, b, c, &port)
")
}

fn calls(f: &Function) -> [&InstanceCall; 2] {
    let [Stmt::Set(slot, value), Stmt::Return(output, ..)] = f.body.as_slice() else {
        panic!("unexpected chain {:#?}", f.body)
    };
    let (Value::Call(start), Value::Call(finish)) = (&value.kind, &output.kind) else {
        panic!("two calls expected")
    };
    let Value::ReadPlace(place) = &finish.args[0].kind else { panic!("missing intermediate read") };
    assert!(place.root == *slot && place.projections.is_empty());
    assert_eq!(start.result, finish.args[0].ty);
    assert_eq!(finish.result, f.result);
    [start, finish]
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
    let caller = program.functions.iter().find(|f| f.name == "chain").unwrap();
    let demand = program.effects[caller.definition.0 as usize].excludes;
    let declared = calls(caller).map(|call| {
        let f = &program.functions[call.definition.0 as usize];
        assert!(f.required);
        (f.name.clone(), program.effects[call.definition.0 as usize].excludes)
    });
    let methods = [("Make", "Duo", "start"), ("Finish", "Tag", "close")].map(|(head, owner, name)| {
        let [header] = program.impls.own(head, owner) else { panic!("one impl expected") };
        let method = header.method(name);
        let f = program.functions.iter().find(|f| f.name == method).unwrap();
        (method, term(returned(f)))
    });
    let plan = match instances::prepare(program) {
        Ok(plan) => plan,
        Err(e) => {
            assert!(e.message.contains("violates"), "{}\n{source}", e.message);
            return "effect".into();
        }
    };
    let caller = plan.instances.iter().find(|i| i.function.name == "chain").unwrap();
    let name = |ty| plan.types.type_name(ty).unwrap().replace(' ', "");
    let mut answer = String::new();
    for (index, call) in calls(&caller.function).into_iter().enumerate() {
        let selected = &plan.instances[call.instance.unwrap() as usize];
        let body = &selected.function;
        let (identity, promise) = &declared[index];
        assert_eq!(body.name, methods[index].0);
        assert_eq!(body.result, call.result);
        let expression = term(returned(body));
        assert_eq!(expression, methods[index].1);
        match body.body.as_slice() {
            [Stmt::Return(..)] => {}
            [Stmt::Eval(op), Stmt::Return(..)] if matches!(&op.kind, Value::Print(port, arg, ..)
                if port.root == 3 - index as u32 && matches!(arg.kind, Value::U64(n) if n == 7 + index as u64)) => {}
            other => panic!("unexpected body {other:?}"),
        }
        let direct = execution::direct_flags(&plan.types, &body.body);
        let [a, b] = selected.arguments.as_slice() else { panic!("two distinct slots expected") };
        answer.push_str(&format!("{identity} {} {} {} {expression} {direct} {promise} ", name(*a), name(*b), name(body.result)));
    }
    format!("{answer}need {demand}")
}

#[test]
#[ignore = "offline chain of trait calls, substitutions and effect contracts"]
fn grid() {
    for point in 0..3 {
        for reverse in 0..2 {
            for first in 0..4 {
                for next in 0..3 {
                    let result = observe(&source(point, reverse != 0, first, next, 0, [0; 3]));
                    println!("call-chain-v1 value {point} {reverse} {first} {next} {result}");
                }
            }
            for writes in 0..4 {
                for make in 0..4 {
                    for close in 0..4 {
                        for need in 0..4 {
                            let result = observe(&source(point, reverse != 0, 0, 0, writes, [make, close, need]));
                            println!("call-chain-v1 effect {point} {reverse} {writes} {make} {close} {need} {result}");
                        }
                    }
                }
            }
        }
    }
}
