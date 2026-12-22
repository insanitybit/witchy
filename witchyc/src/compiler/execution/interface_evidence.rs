//! Offline comparison of source promises with the selected call graph.
use super::{caps, interface_permissions, report, Promise};
use crate::compiler::{check, instances, parse};

fn promises(n: usize) -> String {
    [" noalloc", " noblock", " noreentry"].into_iter().enumerate()
        .filter_map(|(i, text)| (n & (1 << i) != 0).then_some(text)).collect()
}

fn source(seed: usize) -> String {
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

fn verdict(seed: usize, source: &str, cleanup: bool) -> String {
    let syntax = parse(source).unwrap_or_else(|e| panic!("{seed}: {}\n{source}", e.message));
    let logical = check::program(&syntax).unwrap_or_else(|e| panic!("{seed}: {}\n{source}", e.message));
    let held = caps::footprint(&logical, caps::main_grant(&syntax));
    let interfaces = interface_permissions(&logical);
    match instances::prepare(logical) {
        Ok(plan) => {
            let flags = [Promise::NoAlloc, Promise::NoBlock, Promise::NoReentry, Promise::NoSuspend]
                .map(|p| match report(&plan, &held, &interfaces, &Default::default(), &Default::default(), Some(("through", p))) {
                    Ok(_) => "1",
                    Err(e) if e.contains("dynamic method permission") => "0",
                    Err(e) if cleanup && e.contains("Guard.discard (console write)") => "0",
                    Err(e) => panic!("{seed}: {e}\n{source}"),
                });
            format!("accept {}", flags.join(""))
        }
        Err(e) => {
            assert!(e.message.contains("may pause") || e.message.contains("`through` violates"),
                "{seed}: {}\n{source}", e.message);
            "reject".into()
        }
    }
}

#[test]
#[ignore = "offline comparison of method permissions and selected effects"]
fn grid() {
    for seed in 0..512 {
        println!("permission-v1 {seed} {}", verdict(seed, &source(seed), false));
    }
}

// The two recursive helpers can both exit while the guard is still
// live. The host effect in discard is independent of the dynamic call.
fn with_guard(seed: usize) -> String {
    let method = promises(seed);
    let caller = promises(seed / 8);
    let pauses = if seed >= 512 { " suspends" } else { "" };
    let drop = if seed & 256 == 0 { "return" } else { "self.out.print_int(1)" };
    let (first, second, through) = match seed / 64 % 4 {
        0 => ("42", "42", "r.ask()"),
        1 => ("r.ask()", "42", "first(r, g, false)"),
        2 => ("42", "r.ask()", "first(r, g, false)"),
        _ => ("42", "42", "42"),
    };
    format!("dyn trait Read:
    fn ask(self: &Self) -> U64{pauses}{method}
type Memory:
    n: U64
impl Read for Memory:
    fn ask(self: &Memory) -> U64:
        return self.n
type Guard:
    out: Console<Write>
impl Discard for Guard:
    fn discard(self: Guard):
        {drop}
fn first(r: &dyn Read, g: Guard, stop: Bool) -> U64{pauses}:
    if stop:
        return {first}
    return second(r, g, true)
fn second(r: &dyn Read, g: Guard, stop: Bool) -> U64{pauses}:
    if stop:
        return {second}
    return first(r, g, true)
fn through(r: &dyn Read, g: Guard) -> U64{caller}:
    nosuspend:
        return {through}
fn main(out: Console<Write>):
    let m = Memory(42)
    let answer = through(&m, Guard(out))
")
}

#[test]
#[ignore = "offline comparison of recursive calls and cleanup"]
fn cleanup() {
    for seed in 0..1024 {
        println!("effect-graph-v1 {seed} {}", verdict(seed, &with_guard(seed), seed & 256 != 0));
    }
}
