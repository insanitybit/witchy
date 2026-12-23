//! Observe the real ordered candidates, prefix and selected declaration
//! from a checked program. The independent table lives in ImplIndexGrid.
use super::{Group, Impl, Ty};
use crate::compiler::{check, parse};

const KEYS: [&str; 12] = [
    "U8", "U16", "U32", "U64", "I64", "Bool", "Wrap<U8>", "Wrap<Bool>",
    "Wrap<U64>", "Wrap<U32>", "Wrap<I64>", "F64",
];

fn source(kind: usize, count: usize, reverse: bool) -> String {
    let mut src = String::from("type Wrap<T>:
    x: T
type Owner<T>:
    x: T
type Table:
    x: U64
type Queries:
    table: Table
");
    for (j, name) in KEYS.iter().enumerate() {
        let query = match kind {
            4 => format!("Owner<{name}>"),
            6 => format!("Owner<Wrap<{name}>>"),
            _ => format!("Wrap<{name}>"),
        };
        src += &format!("    key{j}: {name}\n    query{j}: {query}\n");
    }
    src += "trait Known:
    const NUMBER: U64
impl Known for Queries:
    const NUMBER: U64 = 1
trait Route<A, B>:
    fn cost(self: &Self, a: &A, b: &B) -> U64
";
    for pos in 0..count {
        let i = if reverse { count - 1 - pos } else { pos };
        let name = KEYS[i];
        let generic = matches!(kind, 2 | 3 | 7);
        let variable = generic && i == 2;
        let receiver = match kind {
            2 | 3 | 7 => "X".to_string(),
            4 => format!("Owner<{name}>"),
            6 => format!("Owner<Wrap<{name}>>"),
            _ => "Table".to_string(),
        };
        let params = if generic { "<X>" } else { "" };
        let input = if variable { "X" } else { name };
        let wrapped = format!("Wrap<{input}>");
        let a = match kind { 4 | 6 => "U64", 5 | 7 => &wrapped, _ => input };
        // The blanket with a slot must unify both wrapped arguments.
        // No fixed key here is F64, so the slot never overlaps one.
        let b = match (kind, variable) {
            (7, true) => "Wrap<X>",
            (7, false) => "Wrap<F64>",
            (_, true) => "U64",
            _ => "Bool",
        };
        let (a, b) = if kind % 2 == 1 { (b, a) } else { (a, b) };
        src += &format!("impl{params} Route<{a}, {b}> for {receiver}:
    fn cost(self: &{receiver}, a: &{a}, b: &{b}) -> U64:
        return {pos}
");
    }
    src + "fn main():\n    return\n"
}

fn position(group: &Group, found: &Impl) -> usize {
    group.entries.iter().position(|e| std::ptr::eq(e, found)).unwrap()
}

fn positions<'a>(group: &Group, found: impl Iterator<Item = &'a Impl>) -> String {
    let labels = found.map(|e| position(group, e).to_string()).collect::<Vec<_>>();
    format!("[{}]", labels.join(","))
}

#[test]
#[ignore = "offline comparison of indexed impl headers"]
fn grid() {
    for family in 0..48 {
        let (kind, size, reverse) = if family < 30 {
            (family % 5, family / 5 % 3, family >= 15)
        } else {
            (5 + family % 3, (family - 30) / 3 % 3, family >= 39)
        };
        let count = [7, 8, 10][size];
        let src = source(kind, count, reverse);
        let ast = parse(&src).unwrap_or_else(|e| panic!("{family}: {}\n{src}", e.message));
        let mut program = check::program(&ast).unwrap_or_else(|e| panic!("{family}: {}\n{src}", e.message));
        let table = &program.impls;
        let queries = table.own("Known", "Queries")[0].this;
        let fields = program.types.get(queries).unwrap().fields.iter().map(|f| f.ty).collect::<Vec<_>>();
        let owner = match kind { 2 | 3 | 7 => "#", 4 | 6 => "Owner", _ => "Table" };
        let group = &table.by_trait["Route"][owner];
        assert_eq!(group.entries.len(), count);
        assert_eq!(group.index.is_some(), count >= 8);
        for j in 0..24 {
            let seed = family * 24 + j;
            let pos = 1 + 2 * (j % 12);
            let input = fields[pos];
            let query = fields[pos + 1];
            let ty = match kind {
                2 | 3 | 7 => input,
                4 | 6 => query,
                _ => fields[0],
            };
            let a = match kind { 4 | 6 => Ty::U64, 5 | 7 => query, _ => input };
            let b = match (kind, j < 12) {
                (7, true) => fields[1 + 2 * 11 + 1],
                (7, false) => query,
                (_, true) => Ty::Bool,
                _ => Ty::U64,
            };
            let mut args = [a, b];
            if kind % 2 == 1 { args.swap(0, 1); }
            let end = (seed * 7 + 3) % (count + 1);
            let full = positions(group, group.matching(&program.types, ty, &args));
            let prior = positions(group, group.prefix(&program.types, ty, &args, end));
            let choice = table.select(&mut program.types, "Route", ty, &args, None, 0).unwrap();
            let result = match choice {
                None => "missing".to_string(),
                Some((found, given)) => {
                    if matches!(kind, 2 | 3 | 7) { assert_eq!(given, [ty]); } else { assert!(given.is_empty()); }
                    position(group, found).to_string()
                }
            };
            println!("impl-index-v1 {seed} {full} {end} {prior} {result}");
        }
    }
}
