//! Observe the tag written by the body checker, along with every
//! receiver in its resolved sum. Only the offline comparison runs this.
use crate::compiler::{
    check, instances,
    logical_body::{Stmt, Ty, Value},
    parse,
};

const DECLARATIONS: [&str; 16] = [
    "type Carrier:\n    n: U64",
    "type Carrier:\n    out: Console<Write>",
    "type Carrier:\n    work: Task",
    "grantable capability Carrier:\n    n: U64",
    "grantable capability Policy:\n    n: U64\ntype Carrier:\n    key: Policy",
    "type Pick<A,B> = B\ntype Carrier:\n    n: Pick<Console<Write>,U64>",
    "type Pick<A,B> = A\ntype Carrier:\n    out: Pick<Console<Write>,U64>",
    "type Id<T,B = T> = B\ntype Carrier:\n    out: Id<Console<Write>>",
    "type Store<T>:\n    value: T\n    out: Console<Write>\ntype Carrier:\n    inner: Store<U64>",
    "type Carrier:\n    Silent\n    Send(Console<Write>)",
    "type Carrier:\n    value: U64\nimpl !Move for Carrier",
    "type Node:\n    value: U64\nimpl !Move for Node\ntype Carrier = Node",
    "type Node:\n    value: U64\nimpl !Move for Node\ntype Carrier:\n    node: Box<Node>",
    "type Node:\n    value: U64\nimpl !Move for Node\ntype Pinned = Node\ntype Carrier:\n    node: Box<Pinned>",
    "type Choose<T,U = U64> = U\ntype Get<X> = Choose<X>\ntype Carrier:\n    n: Get<Console<Write>>",
    "type Carrier:\n    data: [U64; 2]",
];

const NAMES: [&str; 3] = ["Left", "Carrier", "Right"];
const ORDERS: [[usize; 3]; 4] = [[0, 1, 2], [2, 1, 0], [1, 2, 0], [2, 0, 1]];

fn source(shape: usize, order: usize, mode: usize, target: usize) -> String {
    let loan = if mode % 2 == 0 { "&" } else { "&mut " };
    let body = if mode < 2 {
        "view.check()"
    } else {
        "forward(view)"
    };
    let mut text = format!(
        "dyn trait Check:\n    fn check(self: {loan}Self) -> U64\n\ntype Left:\n    n: U64\ntype Right:\n    n: U64\n{}\n\n",
        DECLARATIONS[shape]
    );
    for index in ORDERS[order] {
        let owner = NAMES[index];
        text.push_str(&format!("impl Check for {owner}:\n    fn check(self: {loan}{owner}) -> U64:\n        return {index}\n\n"));
    }
    let owner = NAMES[target];
    text.push_str(&format!(
        "fn forward<T: Any + Check>(v: {loan}T) -> U64:\n    return v.check()\n\nfn observe(item: {loan}{owner}) -> U64:\n    let view: {loan}dyn Check = item\n    return {body}\n\nfn main():\n    return\n"));
    text
}

fn observe(text: &str) -> String {
    let ast = parse(text).unwrap_or_else(|e| panic!("{}\n{text}", e.message));
    let p = match check::program(&ast) {
        Ok(p) => p,
        Err(e) if e.message.contains("a dynamic view cannot hide authority") => {
            return "refuse hidden".into();
        }
        Err(e) => panic!("{}\n{text}", e.message),
    };
    let f = p.functions.iter().find(|f| f.name == "observe").unwrap();
    let mut evidence = Vec::new();
    for s in &*f.body {
        let Stmt::Set(_, value) = s else { continue };
        let Value::Sum { arm, payload } = &value.kind else {
            continue;
        };
        let tag = p.types.nominal(value.ty).unwrap();
        let sum = p.types.sum(value.ty).unwrap();
        let mut owners = Vec::new();
        for (i, &ty) in sum.arms.iter().enumerate() {
            let Ty::Borrow { mutable, pointee } = ty else {
                panic!("unborrowed receiver")
            };
            assert_eq!(tag, format!("Dyn#{mutable}#Check"));
            assert_eq!(sum.names[i], format!("{tag}#{i}"));
            owners.push(p.types.nominal(pointee.ty()).unwrap());
        }
        assert_eq!(payload.ty, sum.arms[*arm as usize]);
        evidence.push(format!(
            "accept {tag} {} {arm} {}",
            owners.join(","),
            owners[*arm as usize]
        ));
    }
    assert_eq!(evidence.len(), 1, "{text}");
    instances::prepare(p).unwrap_or_else(|e| panic!("{}\n{text}", e.message));
    evidence.pop().unwrap()
}

#[test]
#[ignore = "offline comparison of dynamic table membership and the selected payload"]
fn grid() {
    for shape in 0..DECLARATIONS.len() {
        for order in 0..ORDERS.len() {
            for mode in 0..4 {
                for target in 0..NAMES.len() {
                    let observed = observe(&source(shape, order, mode, target));
                    println!("payload-v1 {shape} {order} {mode} {target} {observed}");
                }
            }
        }
    }
}
