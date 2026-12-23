//! Offline observations of the inferred summaries before specialization.
use super::Analysis;
use crate::compiler::{check, instances, parse};
use std::collections::BTreeMap;

fn source(seed: usize) -> String {
    let bit = |i: u32| seed & (1 << i) != 0;
    let get = if bit(0) { "reader.ask()" } else { "42" };
    let through = if bit(1) { "via(page)" } else { "page.n" };
    let ask = if bit(2) { "first(false)" } else { "self.n" };
    let pauses = if bit(3) { " suspends" } else { "" };
    let back = if bit(4) { "    if stop:\n        return first(true)\n" } else { "" };
    let forced = if bit(5) { "    if page.n == 0:\n        return separate()\n" } else { "" };
    let mut bodies = [
        format!("fn through(page: &Page) -> U64:\n{forced}    return {through}\n"),
        format!("fn via<R: Read>(reader: &R) -> U64:\n    return {get}\n"),
        format!("impl Read for Page:\n    fn ask(self: &Page) -> U64:\n        return {ask}\n"),
        "fn first(stop: Bool) -> U64:\n    if stop:\n        return 42\n    return second(true)\n".into(),
        format!("fn second(stop: Bool) -> U64:\n{back}    return finish()\n"),
        format!("fn finish() -> U64{pauses}:\n    return 42\n"),
        "fn separate() -> U64 suspends:\n    return 42\n".into(),
        "fn main():\n    let page = Page(42)\n    nosuspend:\n        let _ = through(&page)\n".into(),
    ];
    bodies.rotate_left(seed / 64);
    format!("trait Read:\n    fn ask(self: &Self) -> U64 suspends\ntype Page:\n    n: U64\n{}",
        bodies.join("\n"))
}

fn verdict(seed: usize) -> String {
    let code = source(seed);
    let syntax = parse(&code).unwrap_or_else(|e| panic!("{seed}: {}\n{code}", e.message));
    let mut program = check::program(&syntax).unwrap_or_else(|e| panic!("{seed}: {}\n{code}", e.message));
    let by_name = program.functions.iter().enumerate().map(|(i,f)| (f.name.clone(), i as u32)).collect();
    let mut analysis = Analysis {
        program: &mut program, by_name, summaries: Vec::new(), filter: true, bit: 0,
        direct: Vec::new(), cases: BTreeMap::new(), readers: Vec::new(),
    };
    analysis.solve().unwrap_or_else(|e| panic!("{seed}: {}\n{code}", e.message));
    let mut mask = String::new();
    for name in ["through", "via", "Page.ask", "first", "second", "finish", "separate", "main"] {
        let summary = &analysis.summaries[analysis.by_name[name] as usize];
        let possible = if name == "via" {
            assert!(!summary.always);
            if !summary.via.is_empty() {
                assert_eq!(summary.via, [(0, analysis.by_name["Read.ask"], Vec::new())]);
            }
            !summary.via.is_empty()
        } else {
            assert!(summary.via.is_empty(), "{seed}: {name}");
            summary.always
        };
        mask.push(if possible { '1' } else { '0' });
    }
    let outcome = match instances::prepare(program) {
        Ok(_) => "allow",
        Err(e) if e.message.contains("`through` may pause") => "refuse",
        Err(e) => panic!("{seed}: {}\n{code}", e.message),
    };
    format!("effect-schedule-v1 {seed} {mask} {outcome}")
}

#[test]
#[ignore = "offline comparison of effect summaries in different source orders"]
fn grid() {
    for seed in 0..512 {
        println!("{}", verdict(seed));
    }
}
