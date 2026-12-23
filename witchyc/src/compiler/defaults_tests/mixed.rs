//! Inspect complete mixed argument lists after checking. For a
//! borrowed view follow the actual tag to the generated forwarder.
use super::{token, witness};
use crate::compiler::{
    check, instances,
    logical_body::{Stmt, Ty, Value},
    parse,
};

fn input(shape: usize, flag: bool, ty: usize, value: usize, prefix: usize) -> String {
    let (kind, a, b, other) = if flag {
        ("Bool", "false", "true", "4")
    } else {
        ("U64", "4", "7", "true")
    };
    let initial = if shape == 3 { "Self" } else { "U64" };
    let dependent = ["X", "U64", "Bool", "H"][ty];
    let last = ["W", a, b, "H", other][value];
    let suffix = match prefix {
        0 => String::new(),
        1 => "<Bool>".into(),
        2 => "<Bool,U64>".into(),
        3 => format!("<Bool,U64,{b}>"),
        4 => format!("<Bool,U64,{b},{a}>"),
        _ => format!("<Bool,{a}>"),
    };
    let args =
        format!("X = {initial}, Y = {dependent}, const W: {kind} = {a}, const H: {kind} = {last}");
    let source = if shape == 3 {
        format!("type One:\n    n: U64\ntrait Slot<{args}>\nimpl Slot{suffix} for One\n")
    } else {
        let body = [
            ":\n    x: X\n    y: Y",
            ":\n    Left(X)\n    Right(Y)",
            " = Pair<X,Y>",
        ][shape];
        format!(
            "type Pair<A,B>:\n    x: A\n    y: B\ntype Slot<{args}>{body}\nfn witness(x: Slot{suffix}):\n    return\n"
        )
    };
    format!("{source}fn main():\n    return\n")
}

fn observe(src: &str, implementation: bool) -> String {
    let result = parse(src).and_then(|p| {
        check::program(&p)?;
        Ok(p)
    });
    let p = match result {
        Ok(p) => p,
        Err(e)
            if [
                "a default may mention only earlier parameters",
                "only an earlier const parameter",
                "const default for `H` expects",
                "supply all type arguments before",
            ]
            .iter()
            .any(|m| e.message.contains(m)) =>
        {
            return "refuse".into();
        }
        Err(e) => panic!("{}\n{src}", e.message),
    };
    let terms = if implementation {
        &p.implements
            .iter()
            .find(|i| i.trait_name == "Slot")
            .unwrap()
            .arguments
    } else {
        witness(&p)
    };
    format!(
        "accept {}",
        terms.iter().map(token).collect::<Vec<_>>().join(",")
    )
}

fn view(mode: usize, concrete: usize, prefix: usize, unique: bool) -> String {
    let loan = if unique { "&mut " } else { "&" };
    let default = ["U64", "Bool", "Self"][mode];
    let a = ["U64", "Bool", "One"][concrete % 3];
    let b = [4, 7][concrete / 3];
    let supplied = [
        "", "<U64>", "<Bool>", "<One>", "<U64,7>", "<Bool,7>", "<One,7>",
    ][prefix];
    let src = format!(
        "dyn trait Slot<X = {default}, const W: U64 = 4>:
    fn get(self: {loan}Self) -> U64
type One:
    n: U64
impl Slot<{a},{b}> for One:
    fn get(self: {loan}One) -> U64:
        return self.n
fn observe(item: {loan}One) -> U64:
    let selected: {loan}dyn Slot{supplied} = item
    return selected.get()
fn main():
    return
"
    );
    let ast = parse(&src).unwrap_or_else(|e| panic!("{}\n{src}", e.message));
    let p = match check::program(&ast) {
        Ok(p) => p,
        Err(e) if e.message.contains("a borrowed interface needs") => return "refuse".into(),
        Err(e) => panic!("{}\n{src}", e.message),
    };
    let f = p.functions.iter().find(|f| f.name == "observe").unwrap();
    let mut record = None;
    for stmt in &*f.body {
        let Stmt::Set(_, v) = stmt else { continue };
        let Value::Sum { arm, payload } = &v.kind else {
            continue;
        };
        let tag = p.types.nominal(v.ty).unwrap();
        let implementation = ast
            .implements
            .iter()
            .find(|i| i.trait_name == "Slot" && i.target == tag)
            .unwrap();
        let inputs = implementation
            .arguments
            .iter()
            .map(token)
            .collect::<Vec<_>>()
            .join(",");
        let sum = p.types.sum(v.ty).unwrap();
        assert_eq!(payload.ty, sum.arms[*arm as usize]);
        let Ty::Borrow { mutable, pointee } = payload.ty else {
            panic!("missing loan")
        };
        let owner = p.types.nominal(pointee.ty()).unwrap();
        assert_eq!(sum.arms.len(), 1);
        assert!(
            record
                .replace(format!("accept {inputs} {mutable} {arm} {owner}"))
                .is_none()
        );
    }
    instances::prepare(p).unwrap_or_else(|e| panic!("{}\n{src}", e.message));
    record.expect("no view selected")
}

#[test]
#[ignore = "offline comparison of mixed defaults and closed borrowed views"]
fn grid() {
    for shape in 0..4 {
        for kind in 0..2 {
            for t in 0..4 {
                for c in 0..5 {
                    for n in 0..6 {
                        let result = observe(&input(shape, kind == 1, t, c, n), shape == 3);
                        println!("mixed-v1 input {shape} {kind} {t} {c} {n} {result}");
                    }
                }
            }
        }
    }
    for mode in 0..3 {
        for key in 0..6 {
            for n in 0..7 {
                for permission in 0..2 {
                    let result = view(mode, key, n, permission == 1);
                    println!("mixed-v1 view {mode} {key} {n} {permission} {result}");
                }
            }
        }
    }
}
