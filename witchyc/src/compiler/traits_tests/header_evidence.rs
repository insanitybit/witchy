//! Compare the actual layouts reachable from the selected impl headers.
//! No reconstruction of entries from the input source after checking.
use crate::compiler::{check, logical_body::Program, parse};

fn source(seed: usize) -> String {
    let base = ["U64", "Bool"][seed % 2];
    let alias = seed / 2 % 2 != 0;
    let sum = seed / 4 % 2 != 0;
    let reverse = seed / 8 % 2 != 0;
    let order = seed / 16 % 6;
    let support = seed / 96;
    let name = if alias { "Part" } else { "Wrapped" };
    let via = if alias { "type Part<T: Read> = Wrapped<T>\n" } else { "" };
    let mut slots = if sum {
        [format!("    Data({name}<Chunk>)"), "    Flag(Bool)".into()]
    } else {
        [format!("    data: {name}<Chunk>"), "    flag: Bool".into()]
    };
    if reverse { slots.reverse(); }
    let mut input = format!("trait Read:
    const WIDTH: U64
type Wrapped<T: Read>:
    value: T
{via}type Chunk:
    data: {name}<{base}>
type Packet:
{}
", slots.join("\n"));
    let root = match support {
        0 | 2 => base,
        1 if base == "Bool" => "U64",
        1 => "Bool",
        _ => "",
    };
    let owners = [root, if support == 2 { "" } else { "Chunk" }, "Packet"];
    for i in [[0,1,2], [0,2,1], [1,0,2], [1,2,0], [2,0,1], [2,1,0]][order] {
        let owner = owners[i];
        if !owner.is_empty() {
            input += &format!("impl Read for {owner}:\n    const WIDTH: U64 = {}\n", i + 1);
        }
    }
    input + "fn main():\n    return\n"
}

fn layout(program: &Program, name: &str) -> String {
    let [header] = program.impls.own("Read", name) else { panic!("missing or duplicate impl of Read for {name}") };
    let types = &program.types;
    assert_eq!(types.nominal(header.this), Some(name));
    if let Some(record) = types.get(header.this) {
        let fields = record.fields.iter().map(|field|
            format!("{}={}", field.name, types.type_name(field.ty).unwrap())).collect::<Vec<_>>();
        format!("record[{}]", fields.join(","))
    } else {
        let sum = types.sum(header.this).expect("expected an aggregate");
        assert_eq!(sum.names.len(), sum.arms.len());
        let variants = sum.names.iter().zip(&sum.arms).map(|(tag, payload)|
            format!("{tag}={}", types.type_name(*payload).unwrap())).collect::<Vec<_>>();
        format!("sum[{}]", variants.join(","))
    }
}

#[test]
#[ignore = "offline comparison of complete impl receivers"]
fn grid() {
    for seed in 0..384 {
        let src = source(seed);
        let parsed = parse(&src).unwrap_or_else(|e| panic!("{seed}: {}\n{src}", e.message));
        let answer = match check::program(&parsed) {
            Ok(program) => format!("{} {}", layout(&program, "Chunk"), layout(&program, "Packet")),
            Err(e) if e.message.contains("does not implement `Read`") => "refused".to_string(),
            Err(e) => panic!("{seed}: {}\n{src}", e.message),
        };
        println!("header-layout-v1 {seed} {answer}");
    }
}
