//! Exercise a fixed input and associated output with several
//! concrete implementers. Observe the checked injection and call
//! before layout erasure. Only the offline comparison runs the grid.
use crate::compiler::{
    check, instances,
    logical_body::{Stmt, Ty, Value},
    parse,
};
use std::fmt::Write;

const OWNERS: [&str; 3] = ["First", "Second", "Third"];
const VIEWS: [(&str, bool, bool); 12] = [
    ("U64, Out = U64", false, false),
    ("Out = Count", false, false),
    ("Id<U64>, Out = Last<Bool,U64>", false, false),
    ("Bool, Out = U64", true, false),
    ("Id<Bool>, Out = Count", true, false),
    ("U64, Out = Bool", false, true),
    ("Bool, Out = Bool", true, true),
    ("Checked<Bool>, Out = U64", false, false),
    ("Checked<U64>, Out = U64", false, false),
    ("Id<U64>, Out = Checked<U64>", false, false),
    ("Last<U64,Bool>, Out = Id<Bool>", true, true),
    ("Count, Out = Checked<Bool>", false, false),
];

fn source(shape: usize, reverse: usize, target: usize, view: usize, unique: usize) -> String {
    let loan = ["&", "&mut "][unique];
    let mut text = format!(
        "trait Known
impl Known for Bool
type Id<T> = T
type Last<X,Y> = Y
type Count = Id<U64>
type Checked<X: Known> = U64
dyn trait Port<T = Count>:
    type Out
    fn serve(self: {loan}Self, a: &T) -> Self.Out
"
    );
    for name in OWNERS {
        writeln!(text, "type {name}:\n    n: U64").unwrap();
    }
    let concrete = |flag| if flag { "Bool" } else { "U64" };
    let literal = |flag| if flag { "true" } else { "7" };
    for n in 0..3 {
        let i = if reverse == 0 { n } else { 2 - n };
        let name = OWNERS[i];
        let input = concrete(i == 2 || (i == 1 && shape & 1 != 0));
        let bit = (i == 1 && shape & 2 != 0) || (i == 2 && shape & 4 != 0);
        let output = concrete(bit);
        let value = literal(bit);
        let head = match i {
            0 => "Port".into(),
            1 => format!("Port<Id<{input}>>"),
            _ => "Port<Bool>".into(),
        };
        let result = match i {
            0 => output.into(),
            1 => format!("Last<Bool,{output}>"),
            _ => if bit { "Id<Bool>" } else { "Count" }.into(),
        };
        writeln!(
            text,
            "impl {head} for {name}:
    type Out = {result}
    fn serve(self: {loan}{name}, a: &{input}) -> {output}:
        return {value}"
        )
        .unwrap();
    }
    let (args, input, output) = VIEWS[view];
    let name = OWNERS[target];
    let value = literal(input);
    let input = concrete(input);
    let output = concrete(output);
    writeln!(
        text,
        "fn observe(item: {loan}{name}) -> {output}:
    let selected: {loan}dyn Port<{args}> = item
    let input: {input} = {value}
    return selected.serve(&input)
fn main():
    return"
    )
    .unwrap();
    text
}

fn observe(text: &str) -> String {
    let ast = parse(text).unwrap_or_else(|e| panic!("{}\n{text}", e.message));
    let p = match check::program(&ast) {
        Ok(p) => p,
        Err(e) if e.message.contains("does not implement `Known`") => return "refuse bound".into(),
        Err(e)
            if e.message.contains("a borrowed interface needs")
                || e.message
                    .contains("the borrowed type has no matching implementation") =>
        {
            return "refuse owner".into();
        }
        Err(e) => panic!("{}\n{text}", e.message),
    };
    let f = p.functions.iter().find(|f| f.name == "observe").unwrap();
    let mut record = None;
    for stmt in &*f.body {
        let Stmt::Set(_, value) = stmt else { continue };
        let Value::Sum { arm, payload } = &value.kind else {
            continue;
        };
        let tag = p.types.nominal(value.ty).unwrap();
        let sum = p.types.sum(value.ty).unwrap();
        let mut owners = Vec::new();
        for (i, &ty) in sum.arms.iter().enumerate() {
            let Ty::Borrow { mutable, pointee } = ty else {
                panic!("missing loan")
            };
            assert!(tag.starts_with(&format!("Dyn#{mutable}#Port#")));
            assert_eq!(sum.names[i], format!("{tag}#{i}"));
            owners.push(p.types.nominal(pointee.ty()).unwrap());
        }
        assert_eq!(payload.ty, sum.arms[*arm as usize]);
        let row = format!(
            "accept {tag} {} {arm} {}",
            owners.join(","),
            owners[*arm as usize]
        );
        assert!(record.replace(row).is_none());
    }
    instances::prepare(p).unwrap_or_else(|e| panic!("{}\n{text}", e.message));
    record.expect("no view selected")
}

#[test]
#[ignore = "offline comparison of fixed view keys and the order of concrete arms"]
fn grid() {
    for shape in 0..8 {
        for order in 0..2 {
            for owner in 0..3 {
                for view in 0..VIEWS.len() {
                    for mode in 0..2 {
                        let text = source(shape, order, owner, view, mode);
                        let record = observe(&text);
                        println!("view-keys-v1 {shape} {order} {owner} {view} {mode} {record}");
                    }
                }
            }
        }
    }
}

#[test]
fn only_requested_interfaces_need_to_fit_in_a_sum() {
    let mut text = String::from(
        "type Word = U64
dyn trait Fetch<T = U64>:
    type Item
    fn fetch(self: &Self, x: &T) -> Self.Item
type Other:
    n: Bool
impl Fetch<Bool> for Other:
    type Item = Bool
    fn fetch(self: &Other, x: &Bool) -> Bool:
        return self.n
fn other(k: &dyn Fetch<Bool, Item = Bool>) -> Bool:
    let x = true
    return k.fetch(&x)
fn main():
    return
",
    );
    let through = "fn read(k: &dyn Fetch<Word, Item = U64>) -> U64:
    let x: U64 = 7
    return k.fetch(&x)
";
    for i in 0..33 {
        let (args, out) = if i % 2 == 0 {
            ("", "Word")
        } else {
            ("<Word>", "U64")
        };
        writeln!(
            text,
            "type Key{i}:
    n: U64
impl Fetch{args} for Key{i}:
    type Item = {out}
    fn fetch(self: &Key{i}, x: &U64) -> U64:
        return self.n"
        )
        .unwrap();
        if i == 31 {
            let src = format!("{text}{through}");
            check::program(&parse(&src).unwrap()).unwrap_or_else(|e| panic!("{}", e.message));
        }
    }
    text.push_str(
        "fn direct(k: &Key32) -> U64:
    let x: U64 = 7
    return k.fetch(&x)
",
    );
    check::program(&parse(&text).unwrap()).unwrap_or_else(|e| panic!("{}", e.message));
    text.push_str(through);
    let error = check::program(&parse(&text).unwrap())
        .err()
        .expect("truncated a table");
    assert!(
        error
            .message
            .contains("at most 32 eligible implementations"),
        "{}",
        error.message
    );
}

#[test]
fn keep_view_requirements_in_the_module_that_wrote_them() {
    let library = "pub type Word = U64
pub dyn trait Read<X>:
    fn value(self: &Self) -> X
pub type Small:
    n: U64
impl Read<U64> for Small:
    fn value(self: &Small) -> U64:
        return self.n
pub fn one(v: &dyn Read<Word>) -> U64:
    return v.value()
pub fn two(v: &dyn Read<U64>) -> U64:
    return v.value()
pub fn three(v: &dyn Read<Word>) -> U64:
    return one(v)
";
    let client = "import 0
fn other(v: &dyn Read<Word>) -> U64:
    return three(v)
fn last(v: &dyn Read<Word>) -> U64:
    return other(v)
fn main():
    return
";
    let text = format!("{library}{client}");
    let ast = crate::parser::parse_modules(&text, &[0, library.len()]).unwrap();
    assert_eq!(ast.view_uses.len(), 3);
    let (first, last) = (&ast.view_uses[0], &ast.view_uses[2]);
    assert_eq!(first.arguments, last.arguments);
    assert_ne!(first.arguments, ast.view_uses[1].arguments);
    assert_eq!(first.span.start, library.find("Read<Word>").unwrap());
    assert_eq!(
        last.span.start,
        library.len() + client.find("Read<Word>").unwrap()
    );
    let lifted = crate::compiler::parse_modules(&text, &[0, library.len()]).unwrap();
    let views: Vec<_> = lifted
        .declarations
        .iter()
        .filter_map(|d| match d {
            crate::ast::Declaration::Sum { name, .. } if name.starts_with("Dyn#") => Some(name),
            _ => None,
        })
        .collect();
    assert_eq!(views.len(), 1);
    assert!(views[0].starts_with("Dyn#false#Read#"));
    check::program(&lifted).unwrap_or_else(|e| panic!("{}", e.message));

    let shadow = text.replace("fn last(", "fn last<Word>(");
    let error = crate::compiler::parse_modules(&shadow, &[0, library.len()])
        .err()
        .expect("a closed spelling hid an open type parameter");
    assert!(error.message.contains("fixed types"), "{}", error.message);
}

#[test]
fn build_only_the_requested_permissions_with_the_same_arm_order() {
    let library = "type Word = U64
dyn trait Read<X>:
    fn value(self: &Self) -> X
    fn write(self: &mut Self, n: X)
type Small:
    n: U64
impl Read<U64> for Small:
    fn value(self: &Small) -> U64:
        return self.n
    fn write(self: &mut Small, n: U64):
        self.n = n
type Large:
    n: U64
impl Read<Word> for Large:
    fn value(self: &Large) -> U64:
        return self.n
    fn write(self: &mut Large, n: U64):
        self.n = n
";
    let shared = "fn get(v: &dyn Read<Word>) -> U64:
    return v.value()
";
    let unique = "fn set(v: &mut dyn Read<Word>):
    v.write(42)
";
    for (get, set) in [(false, false), (true, false), (false, true), (true, true)] {
        let mut text = library.to_owned();
        if get {
            text.push_str(shared);
        }
        if set {
            text.push_str(unique);
        }
        text.push_str("fn main():\n    return\n");
        let program = parse(&text).unwrap_or_else(|e| panic!("{}", e.message));
        let mut seen = Vec::new();
        for decl in &program.declarations {
            if let crate::ast::Declaration::Sum { name, variants, .. } = decl
                && name.starts_with("Dyn#")
            {
                let permission = if name.starts_with("Dyn#true#Read#") {
                    true
                } else {
                    assert!(name.starts_with("Dyn#false#Read#"));
                    false
                };
                seen.push(permission);
                assert_eq!(variants.len(), 2);
                for (i, (tag, payload)) in variants.iter().enumerate() {
                    assert_eq!(tag, &format!("{name}#{i}"));
                    let Some(crate::ast::Type::Borrow { mutable, inner, .. }) = payload else {
                        panic!("missing receiver");
                    };
                    assert_eq!(*mutable, permission);
                    assert_eq!(inner.render(), ["Small", "Large"][i]);
                }
            }
        }
        let requested: Vec<_> = [false, true]
            .into_iter()
            .filter(|&b| if b { set } else { get })
            .collect();
        assert_eq!(seen, requested);
        check::program(&program).unwrap_or_else(|e| panic!("{}", e.message));
    }
}
