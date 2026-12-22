//! Output equalities over open nominal applications. The standalone
//! model checks both the declaration and any substitutions at the call.
use crate::ast::Declaration;

const SHAPES: [&str; 9] = ["Entry<U64>", "Entry<Bool>", "Entry<T>", "Entry<U>", "U64", "Bool", "T", "U", "Container<T>"];

fn source(form: usize, left: &str, right: &str, reverse: bool, client: usize) -> String {
    let (m, n, receiver, arg) = match form {
        0 => ("Item", "Other", "T", "l"),
        1 => ("Item", "Item", "U", "r"),
        _ => ("Other", "Other", "U", "r"),
    };
    let a = format!("Container<T>: Family<{m} = {left}>");
    let b = format!("Container<{receiver}>: Family<{n} = {right}>");
    let where_ = if reverse { format!("{b}, {a}") } else { format!("{a}, {b}") };
    let call = match client {
        0 => "    return".to_owned(),
        _ => {
            let x = if client == 3 { ("Entry<Bool>", "Entry(true)") } else { ("U64", "42") };
            let y = if client == 1 { ("U64", "42") } else { ("Bool", "true") };
            format!("    let x: Container<{}> = Container({})\n    let y: Container<{}> = Container({})\n    let seen = read(&x, &y)", x.0, x.1, y.0, y.1)
        }
    };
    let defs = include_str!("../../tests/fixtures/where/parts/output-constraints.wy").replace("pub ", "");
    let m = m.to_lowercase();
    let n = n.to_lowercase();
    format!("{defs}
fn read<T, U>(l: &Container<T>, r: &Container<U>) -> U64 where {where_}:
    let first: {left} = l.{m}()
    let second: {right} = {arg}.{n}()
    return 42

fn main():
{call}
")
}

fn observe(src: &str) -> String {
    let parsed = super::parse(src).unwrap_or_else(|e| panic!("{}\n{src}", e.message));
    let program = match super::check::program(&parsed) {
        Ok(p) => p,
        Err(e) if e.message.contains("conflicting or circular binding") => {
            assert!(src[e.span.start..].starts_with("read<T"), "unexpected refusal {} at {:?}\n{src}", e.message, e.span);
            return "inconsistent".into();
        }
        Err(e) if e.message.contains("as its `Item`") || e.message.contains("as its `Other`") => {
            assert!(src[e.span.start..].starts_with("read(&x"), "unexpected refusal {} at {:?}\n{src}", e.message, e.span);
            return "caller".into();
        }
        Err(e) => panic!("{}\n{src}", e.message),
    };
    let names = parsed.declarations.iter().find_map(|d| match d {
        Declaration::Function(f) if f.name == "read" => Some(&f.generics),
        _ => None,
    }).unwrap();
    let read = program.functions.iter().find(|f| f.name == "read").unwrap();
    let main = program.functions.iter().find(|f| f.definition == program.main).unwrap();
    let show = |ty| program.types.display_type(ty, read.definition, names).unwrap();
    let mut entries = Vec::new();
    for item in read.outputs.iter().flat_map(|v| v.iter()) {
        assert!(item.arguments.is_empty());
        let value = show(item.ty);
        entries.push(format!("{}.{}.{}={value}", show(item.receiver), item.trait_name, item.name));
    }
    assert_eq!(entries.len(), 2, "{entries:?}\n{src}");
    entries.sort();
    let inputs = if let Some(call) = main.calls.iter().find(|e| e.definition == read.definition) {
        let args = call.substitutions.iter().copied().map(show).collect::<Vec<_>>();
        args.join("|")
    } else {
        String::from("declaration")
    };
    format!("accept [{}] [{inputs}]", entries.join("|"))
}

#[test]
#[ignore = "offline comparison with the Lean output equation model"]
fn equation_grid() {
    for form in 0..3 {
        for (i, left) in SHAPES.iter().enumerate() {
            for (j, right) in SHAPES.iter().enumerate() {
                for reverse in [false, true] {
                    for client in 0..4 {
                        let program = source(form, left, right, reverse, client);
                        let observed = observe(&program);
                        println!("equations-v1 {form} {i} {j} {reverse} {client} {observed}");
                    }
                }
            }
        }
    }
}
