//! Offline evidence for the lengths inferred from two matrix operands.
use crate::compiler::{check, parse, semantic_types::Constant};

fn source(h: u64, k: u64, a: u64, b: u64, mode: usize) -> String {
    let rows = if mode == 5 { h + 1 } else { h };
    let width = if mode == 4 { a + b + 1 } else { a + b };
    let ty = format!("[[U64; {width}]; {rows}]");
    let annotation = if mode == 0 || mode == 2 { String::new() } else { format!(": {ty}") };
    let args = if mode == 3 { "&y, &x" } else { "&x, &y" };
    let later = if mode == 2 { format!("\n    let copy = out\n    let typed: {ty} = copy") } else { String::new() };
    format!("fn columns<const R: U64, const M: U64, const N: U64>(x: &[[U64; M]; R], y: &[[U64; N]; R]) -> [[U64; M + N]; R] where M <= 3, N <= 3:
    return [[M; M + N]; R]
fn main():
    let x: [[U64; {a}]; {h}] = [[1; {a}]; {h}]
    let y: [[U64; {b}]; {k}] = [[2; {b}]; {k}]
    let out{annotation} = columns({args}){later}
")
}

fn check_case(source: &str) -> String {
    let syntax = parse(source).unwrap();
    let p = match check::program(&syntax) {
        Ok(program) => program,
        Err(e) if e.message.contains("array lengths do not determine one whole-number solution")
            || e.message.contains("does not meet the size bounds on") => return "reject".into(),
        Err(e) => panic!("{}\n{source}", e.message),
    };
    let caller = p.functions.iter().find(|f| f.name == "main").unwrap();
    let mut calls = caller.calls.iter().filter(|e| p.functions[e.definition.0 as usize].name == "columns");
    let args = &calls.next().unwrap().substitutions;
    assert!(calls.next().is_none());
    assert_eq!(args.len(), 3);
    args.iter().map(|&arg| match p.types.constant(arg) {
        Some(Constant::Number(n)) => n.to_string(),
        _ => panic!("unexpected symbolic answer\n{source}"),
    }).collect::<Vec<_>>().join(" ")
}

#[test]
#[ignore = "offline nested length inference comparison"]
fn grid() {
    for h in 1..=2 {
        for k in 1..=2 {
            for a in 1..=4 {
                for b in 1..=4 {
                    for mode in 0..6 {
                        let answer = check_case(&source(h, k, a, b, mode));
                        println!("matrix-v1 {h} {k} {a} {b} {mode} {answer}");
                    }
                }
            }
        }
    }
}
