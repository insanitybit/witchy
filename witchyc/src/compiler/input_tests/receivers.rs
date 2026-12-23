//! Compare the receiver after formation with the method actually
//! reached by a closed call through a trait bound.
use super::super::{
    check, instances,
    logical_body::{Stmt, Value},
    parse,
};

fn source(shape: usize, other: usize, reverse: bool, binders: bool, point: usize) -> String {
    let (definition, params, args, key, value) = [
        ("Face<A,B> = Pair<A,B>", "X,Y,Z", "X,Y", "Z", "self.left"),
        ("Face<A,B> = Pair<B,A>", "X,Y,Z", "X,Y", "Z", "self.right"),
        ("Face<A,B> = Turn<B,A>", "X,Y,Z", "X,Y", "Z", "self.left"),
        ("Face<A> = Pair<A,A>", "X,Z", "X", "Z", "self.left"),
        ("Face<A> = Pair<U64,A>", "X,Z", "X", "Z", "self.right"),
        ("Face<A> = Pair<A,Bool>", "X,Z", "X", "Z", "self.left"),
        (
            "Face<A,B = Bool> = Turn<A,B>",
            "X,Z",
            "X",
            "Z",
            "self.right",
        ),
        ("Face<A,B> = Pair<B,B>", "X,Y", "X,Y", "X", "input"),
    ][shape];
    let mut order = params.split(',').collect::<Vec<_>>();
    if binders {
        order.reverse();
    }
    let params = order.join(",");
    let alias = format!(
        "impl<{params}> Give<{key}> for Face<{args}>:
    type Item = X
    fn give(self: &Face<{args}>, input: {key}) -> X:
        return {value}"
    );
    let second = [
        "Other",
        "Pair<Bool,U64>",
        "Pair<U64,U64>",
        "Pair<Bool,Bool>",
    ][other];
    let concrete = format!(
        "impl Give<Bool> for {second}:
    type Item = Bool
    fn give(self: &{second}, input: Bool) -> Bool:
        return input"
    );
    let (first, last) = if reverse {
        (concrete, alias)
    } else {
        (alias, concrete)
    };
    let field = |i| [("U64", "7"), ("Bool", "true")][i];
    let (x, a) = field(point & 1);
    let (y, b) = field((point >> 1) & 1);
    let (z, c) = field(point >> 2);
    format!(
        "trait Give<T>:
    type Item
    fn give(self: &Self, input: T) -> Self.Item
type Pair<L,R>:
    left: L
    right: R
type Other:
    n: U64
type Turn<P,Q> = Pair<Q,P>
type {definition}
{first}
{last}
fn relay<K,M: Give<K>>(v: &M, input: K) -> (M as Give<K>).Item:
    return v.give(input)
fn main():
    let p: Pair<{x},{y}> = Pair({a},{b})
    let argument: {z} = {c}
    let found = relay(&p,argument)
"
    )
}

fn observe(source: &str) -> String {
    let tree = parse(source).unwrap_or_else(|e| panic!("{}\n{source}", e.message));
    let program = match check::program(&tree) {
        Ok(program) => program,
        Err(e) if e.message.contains("overlaps another") => return "refuse overlap".into(),
        Err(e) if e.message.contains("does not implement `Give<") => {
            return "refuse missing".into();
        }
        Err(e) => panic!("{}\n{source}", e.message),
    };
    let relay = program
        .functions
        .iter()
        .find(|f| f.name == "relay")
        .unwrap();
    let [Stmt::Return(expr, ..)] = relay.body.as_slice() else {
        panic!("relay")
    };
    let Value::Call(call) = &expr.kind else {
        panic!("method")
    };
    assert!(program.functions[call.definition.0 as usize].required);
    let mut headers: Vec<_> = program
        .impls
        .all()
        .filter(|h| h.trait_name == "Give")
        .collect();
    headers.sort_by_key(|h| h.at);
    assert_eq!(headers.len(), 2);
    let declared: Vec<_> = headers
        .into_iter()
        .map(|h| {
            (
                h.method("give"),
                h.owner.clone(),
                if h.parameters.is_empty() {
                    "direct"
                } else {
                    "alias"
                },
            )
        })
        .collect();
    let plan = instances::prepare(program).unwrap_or_else(|e| panic!("{}\n{source}", e.message));
    let relay = plan
        .instances
        .iter()
        .find(|i| i.function.name == "relay")
        .unwrap();
    let [Stmt::Return(expr, ..)] = relay.function.body.as_slice() else {
        panic!("instance")
    };
    let Value::Call(call) = &expr.kind else {
        panic!("selected call")
    };
    let selected = &plan.instances[call.instance.unwrap() as usize];
    let f = &selected.function;
    let [(slot, (_, owner, decl))] = &declared
        .iter()
        .enumerate()
        .filter(|(_, (name, _, _))| *name == f.name)
        .collect::<Vec<_>>()[..]
    else {
        panic!("no unique implementation for {}\n{source}", f.name)
    };
    assert_eq!(f.result, call.result);
    assert_eq!(f.result, relay.function.result);
    let name = |t| plan.types.type_name(t).unwrap().replace(' ', "");
    let args = selected
        .arguments
        .iter()
        .map(|&t| name(t))
        .collect::<Vec<_>>();
    let args = if args.is_empty() {
        "-".to_string()
    } else {
        args.join(",")
    };
    format!(
        "accept Give {owner} {slot} {decl} {args} {}",
        name(f.result)
    )
}

#[test]
#[ignore = "offline comparison of impl aliases, overlap and selected substitutions"]
fn grid() {
    for shape in 0..8 {
        for other in 0..4 {
            for order in 0..2 {
                for binders in 0..2 {
                    for point in 0..8 {
                        let text = source(shape, other, order == 1, binders == 1, point);
                        let result = observe(&text);
                        println!("receiver-v1 {shape} {other} {order} {binders} {point} {result}");
                    }
                }
            }
        }
    }
}
