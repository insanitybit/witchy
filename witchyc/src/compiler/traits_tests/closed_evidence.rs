//! Compare the selected projection and the checked parameter and
//! result of two uses of one template. The two receivers need not
//! give the same output even when the syntax shares an alias.
use crate::{ast as a, compiler::{check, parse}};

fn source(seed: usize) -> String {
    let (root, peer) = if seed % 2 == 0 { ("Packet","Page") } else { ("Page","Packet") };
    let member = if seed / 2 % 2 == 0 { "Item" } else { "Cells<U64, 2>" };
    let read = |receiver| match seed / 4 % 5 {
        0 => format!("{receiver}.{member}"),
        1 => format!("({receiver} as Layout).{member}"),
        2 => format!("({receiver} as Layout<Bool>).{member}"),
        3 => format!("({receiver} as Layout<U64>).{member}"),
        _ => format!("({receiver} as Other<Bool>).{member}"),
    };
    let mut src = String::new();
    for head in ["Layout", "Other"] {
        src += &format!("trait {head}<K = Bool>:
    type Item
    type Cells<T, const N: U64>: Any
");
    }
    let mut rules = Vec::new();
    for name in ["Packet", "Page"] {
        src += &format!("type {name}:\n    tag: Bool\n");
        let mut rule = |head, swapped| {
            let boxed = (name == "Page") != swapped;
            let single = if boxed { "U64" } else { "Bool" };
            let array = if boxed { "Box<[T; N]>" } else { "[T; N]" };
            rules.push(format!("impl {head} for {name}:\n    type Item = {single}\n    type Cells<T, const N: U64> = {array}\n"));
        };
        rule("Layout", false);
        if seed / 20 % 2 != 0 { rule("Layout<U64>", true); }
        if seed / 40 % 2 != 0 { rule("Other<Bool>", false); }
    }
    if seed >= 240 { rules.reverse(); }
    src += &rules.concat();
    let subject = if seed / 80 % 3 == 0 { root } else {
        let argument = if seed / 80 % 3 == 1 { "Bool" } else { "U64" };
        src += &format!("trait Permitted:
    fn valid(self: &Self) -> Bool
impl Permitted for Bool:
    fn valid(self: &Bool) -> Bool:
        return *self
type Checked<K: Permitted> = {root}
type Subject = Checked<{argument}>
");
        "Subject"
    };
    for (name,receiver) in [("probe",subject),("peer",peer)] {
        let result = read(receiver);
        src += &format!("fn {name}(s: {receiver}, x: {result}) -> {result}:\n    let _ = s\n    return x\n");
    }
    src + "fn main():\n    return\n"
}

#[test]
#[ignore = "offline closed projection comparison"]
fn grid() {
    for seed in 0..480 {
        let src = source(seed);
        let parsed = match parse(&src) {
            Ok(p) => p,
            Err(d) if d.message.contains("ambiguous associated type") => {
                println!("closed-read-v1 {seed} ambiguous");
                continue;
            }
            Err(d) => panic!("{seed}: {}\n{src}", d.message),
        };
        let program = match check::program(&parsed) {
            Ok(p) => p,
            Err(d) if d.message.contains("does not implement `Layout<U64>`")
                || d.message.contains("does not implement `Other<Bool>`") => {
                println!("closed-read-v1 {seed} missing");
                continue;
            }
            Err(d) if d.message.contains("does not implement `Permitted`") => {
                println!("closed-read-v1 {seed} premise");
                continue;
            }
            Err(d) => panic!("{seed}: {}\n{src}", d.message),
        };
        let mut reads = parsed.data_bounds.iter().filter(|d| d.name.starts_with("#Read#"));
        let template = reads.next().expect("missing qualified template");
        assert!(reads.next().is_none(), "duplicate template at {seed}");
        let body = parsed.declarations.iter().find_map(|d| match d {
            a::Declaration::Alias { name, ty, .. } if *name == template.name => Some(ty),
            _ => None,
        }).expect("missing projection alias");
        let mut used = template.projections.iter().filter(|p| p.ty == *body);
        let slot = used.next().unwrap_or_else(|| panic!("missing slot at {seed}: {template:?} {body:?}"));
        assert!(used.next().is_none(), "more than one slot defines the alias at {seed}");
        let head = &slot.trait_name;
        let input = slot.arguments[0].render();
        let item = &slot.name;
        let checked = |name| {
            let f = program.functions.iter().find(|f| f.name == name).unwrap();
            let [receiver, value] = f.params.as_slice() else { panic!("missing parameter at {seed}") };
            assert_eq!(*value, f.result);
            let root = program.types.type_name(*receiver).unwrap();
            let output = program.types.type_name(f.result).unwrap().replace(' ', "");
            format!("{root} {output}")
        };
        println!("closed-read-v1 {seed} {head} {input} {item} {} {}", checked("probe"), checked("peer"));
    }
}
