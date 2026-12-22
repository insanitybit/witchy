//! Offline comparison of source promises with the selected call graph.
use super::{caps, interface_permissions, report, Promise};
use crate::compiler::{check, instances, parse};

fn source(seed: usize) -> String {
    let promises = |n: usize| {
        [" noalloc", " noblock", " noreentry"].into_iter().enumerate()
            .filter_map(|(i, text)| (n & (1 << i) != 0).then_some(text)).collect::<String>()
    };
    let method = promises(seed);
    let caller = promises(seed / 8);
    let mode = seed / 64 % 4;
    let pauses = if seed >= 256 { " suspends" } else { "" };
    let access = if mode == 3 { "mut " } else { "" };
    let (helper, call) = match mode {
        1 => ("fn get<T: Any + Read>(r: &T) -> U64:\n    return r.ask()\n".into(), "get(r)"),
        2 => (format!("trait Extra: Read:
    fn reply(self: &Self) -> U64{pauses}:
        return self.ask()
impl<T: Any + Read> Extra for T
"), "r.reply()"),
        _ => (String::new(), "r.ask()"),
    };
    format!("dyn trait Read:
    fn other(self: &{access}Self) -> U64 suspends
    fn ask(self: &Self) -> U64{pauses}{method}
type Memory:
    value: U64
impl Read for Memory:
    fn other(self: &{access}Memory) -> U64:
        self.value
    fn ask(self: &Memory) -> U64:
        self.value
{helper}fn through(r: &dyn Read) -> U64{caller}:
    nosuspend:
        return {call}
fn main():
    let m = Memory(42)
    let answer = through(&m)
")
}

#[test]
#[ignore = "offline comparison of method permissions and selected effects"]
fn grid() {
    for seed in 0..512 {
        let source = source(seed);
        let syntax = parse(&source).unwrap();
        let logical = check::program(&syntax).unwrap();
        let held = caps::footprint(&logical, caps::main_grant(&syntax));
        let interfaces = interface_permissions(&logical);
        match instances::prepare(logical) {
            Ok(plan) => {
                let flags = [Promise::NoAlloc, Promise::NoBlock, Promise::NoReentry, Promise::NoSuspend]
                    .map(|p| match report(&plan, &held, &interfaces, &Default::default(), &Default::default(), Some(("through", p))) {
                        Ok(_) => "1",
                        Err(e) if e.contains("dynamic method permission") => "0",
                        Err(e) => panic!("{seed}: {e}\n{source}"),
                    });
                println!("permission-v1 {seed} accept {}", flags.join(""));
            }
            Err(e) => {
                assert!(e.message.contains("may pause") || e.message.contains("`through` violates"),
                    "{seed}: {}\n{source}", e.message);
                println!("permission-v1 {seed} reject");
            }
        }
    }
}
