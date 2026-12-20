//! Owners given up on some paths and not on others.
//!
//! Where one path has handed an owner on and another still holds it, the compiler writes the
//! disposal on the second (src/compiler/check/statements.rs): at the end of a branch, and on each
//! way out of a loop that a `break` leaves without it. Each random program here makes owned text,
//! lends it, grows it, hands it on and binds it again, under `if`, `for`, `while`, `break`,
//! `continue` and `return`. Two things are worked out here, from the program and nothing the
//! compiler says: whether any path reads text that is gone (`Walk`, over every path, taking no
//! notice of what the conditions say), and what the program prints (`Run`). One accepted that has
//! such a path, or that prints something else, fails the run. It is run many times over in a heap
//! that holds little more than one round needs, so text that is never disposed of fails it too.
use crate::compare::{Comparer, parallel};
use crate::process::{Scratch, run};
use crate::random::Random;
use std::{collections::{BTreeMap, BTreeSet}, path::Path, process::Command, time::Duration};

/// What a program right on every path is refused for, each a rule that is stricter than it need be
/// (docs/reference-restrictions.md).
const STRICT: &[&str] = &[
    // A reference whose name is given another inside a branch or a loop is in use until there.
    "this value is lent: a reference into it is still in use",
    // The same, met where the owner's scope ends.
    "still holds a reference into it (a value put into it through `&mut`, or assigned to it)",
    "still holds an owner: hand it on, or close or discard it before returning",
];
const ROUNDS: u64 = 40;
const STARTS: u64 = 12;
const PRIME: u64 = 1_000_003;

enum Stmt {
    /// `let mut o: String = made(allocator, k)`, or `o = ...` again.
    Make { owner: usize, size: u64, again: bool },
    Grow(usize),
    Read(usize),
    /// Handed to a function, or discarded.
    Give { owner: usize, taken: bool },
    /// `let mut r: &String = &o` or `= q`, or `r = ...` again.
    Lend { name: usize, from: From, again: bool },
    Through(usize),
    If { test: (u64, u64), yes: Vec<Stmt>, no: Vec<Stmt> },
    Loop { counted: bool, name: usize, times: u64, body: Vec<Stmt> },
    Break,
    Continue,
    Return,
}
#[derive(Clone, Copy)]
enum From { Owner(usize), Name(usize) }

/// Which owners are held, and which one each reference is into (none: it is gone or has changed).
#[derive(Clone, Default, PartialEq, Eq, PartialOrd, Ord)]
struct State { owners: BTreeMap<usize, bool>, names: BTreeMap<usize, Option<usize>> }
impl State {
    fn ended(&mut self, owner: usize) { for into in self.names.values_mut() { if *into == Some(owner) { *into = None; } } }
    /// This state without what a block made.
    fn outside(&self, before: &State) -> State {
        let mut out = self.clone();
        for owner in self.owners.keys().filter(|o| !before.owners.contains_key(o)) { out.ended(*owner); }
        out.owners.retain(|owner, _| before.owners.contains_key(owner));
        out.names.retain(|name, _| before.names.contains_key(name));
        out
    }
}
type States = BTreeSet<State>;

/// Every state each place may be reached in.
#[derive(Default)]
struct Walk { wrong: bool, breaks: Vec<States>, continues: Vec<States> }
impl Walk {
    fn one(&mut self, statement: &Stmt, states: States) -> States {
        let each = |this: &mut Self, states: States, step: &dyn Fn(&mut State) -> bool| states.into_iter().map(|mut state| { if !step(&mut state) { this.wrong = true; } state }).collect();
        match statement {
            Stmt::Make { owner, .. } => each(self, states, &|s| { s.ended(*owner); s.owners.insert(*owner, true); true }),
            Stmt::Grow(owner) => each(self, states, &|s| { s.ended(*owner); s.owners[owner] }),
            Stmt::Read(owner) => each(self, states, &|s| s.owners[owner]),
            Stmt::Give { owner, .. } => each(self, states, &|s| { s.ended(*owner); s.owners.insert(*owner, false) == Some(true) }),
            Stmt::Lend { name, from: From::Owner(owner), .. } => each(self, states, &|s| { s.names.insert(*name, Some(*owner)); s.owners[owner] }),
            Stmt::Lend { name, from: From::Name(from), .. } => each(self, states, &|s| { let into = s.names[from]; s.names.insert(*name, into); into.is_some() }),
            Stmt::Through(name) => each(self, states, &|s| s.names[name].is_some()),
            Stmt::If { yes, no, .. } => {
                let mut out = self.block(yes, states.clone());
                out.extend(self.block(no, states));
                out
            }
            Stmt::Loop { body, .. } => {
                let (mut head, mut left) = (states, States::new());
                loop {
                    self.breaks.push(States::new());
                    self.continues.push(States::new());
                    let mut round = self.block(body, head.clone());
                    left.extend(self.breaks.pop().unwrap());
                    round.extend(self.continues.pop().unwrap());
                    let reached = head.len();
                    head.extend(round);
                    if head.len() == reached { break; }
                }
                head.extend(left);
                head
            }
            Stmt::Break => { self.breaks.last_mut().unwrap().extend(states); States::new() }
            Stmt::Continue => { self.continues.last_mut().unwrap().extend(states); States::new() }
            Stmt::Return => States::new(),
        }
    }
    fn block(&mut self, body: &[Stmt], states: States) -> States {
        let Some(before) = states.first().cloned() else { return states };
        let depth = self.breaks.len();
        let jumped = (depth > 0).then(|| (std::mem::take(self.breaks.last_mut().unwrap()), std::mem::take(self.continues.last_mut().unwrap())));
        let mut now = states;
        for statement in body { now = self.one(statement, now); }
        let outside = |states: States| states.iter().map(|s| s.outside(&before)).collect::<States>();
        if let Some((breaks, continues)) = jumped {
            for (all, earlier) in [(&mut self.breaks, breaks), (&mut self.continues, continues)] {
                let last = all.last_mut().unwrap();
                *last = outside(std::mem::take(last));
                last.extend(earlier);
            }
        }
        outside(now)
    }
}

/// What the program works out.
struct Run { total: u64, owners: BTreeMap<usize, (u64, u64)>, names: BTreeMap<usize, usize>, left: u64 }
enum Goes { On, Out, Round, Back }
impl Run {
    fn look(&mut self, owner: usize) { let (size, grown) = self.owners[&owner]; self.total = (self.total * 7 + (size + 1) * 1024 + grown + size) % PRIME; }
    fn block(&mut self, body: &[Stmt]) -> Goes {
        for statement in body {
            self.left = self.left.saturating_sub(1);
            match statement {
                Stmt::Make { owner, size, .. } => { self.owners.insert(*owner, (*size, 0)); }
                Stmt::Grow(owner) => self.owners.get_mut(owner).unwrap().1 += 1,
                Stmt::Read(owner) | Stmt::Give { owner, taken: true } => self.look(*owner),
                Stmt::Give { .. } => {}
                Stmt::Lend { name, from, .. } => { let into = match from { From::Owner(owner) => *owner, From::Name(from) => self.names[from] }; self.names.insert(*name, into); }
                Stmt::Through(name) => self.look(self.names[name]),
                Stmt::If { test: (by, is), yes, no } => {
                    let goes = self.block(if self.total % by == *is { yes } else { no });
                    if !matches!(goes, Goes::On) { return goes; }
                }
                Stmt::Loop { times, body, .. } => for _ in 0..*times {
                    self.total = (self.total + 1) % PRIME;
                    match self.block(body) { Goes::Out => break, Goes::Back => return Goes::Back, Goes::On | Goes::Round => {} }
                    if self.left == 0 { return Goes::Back; }
                },
                Stmt::Break => return Goes::Out,
                Stmt::Continue => return Goes::Round,
                Stmt::Return => return Goes::Back,
            }
        }
        Goes::On
    }
}

struct Writer { random: Random, names: usize }
impl Writer {
    fn fresh(&mut self) -> usize { self.names += 1; self.names }
    /// One of `all` that every state allows, or now and then any.
    fn pick(&mut self, states: &States, names: bool) -> Option<usize> {
        let first = states.first()?;
        let all: Vec<usize> = if names { first.names.keys().copied().collect() } else { first.owners.keys().copied().collect() };
        let good: Vec<usize> = all.iter().copied().filter(|n| states.iter().all(|s| if names { s.names[n].is_some() } else { s.owners[n] })).collect();
        let from = if self.random.chance(0.004) { all } else { good };
        (!from.is_empty()).then(|| from[self.random.below(from.len())])
    }
    fn block(&mut self, mut states: States, depth: usize, looped: bool, count: usize) -> Vec<Stmt> {
        let mut out = Vec::new();
        for _ in 0..count {
            let choice = self.random.below(100);
            let made: Vec<Stmt> = match choice {
                0..16 => vec![Stmt::Make { owner: self.fresh(), size: self.random.below(4) as u64, again: false }],
                16..22 => match self.pick_gone(&states) { Some(owner) => vec![Stmt::Make { owner, size: self.random.below(4) as u64, again: true }], None => continue },
                22..28 => match self.pick(&states, false) { Some(owner) => vec![Stmt::Grow(owner)], None => continue },
                28..36 => match self.pick(&states, false) { Some(owner) => vec![Stmt::Read(owner)], None => continue },
                36..46 => match self.pick(&states, false) { Some(owner) => vec![Stmt::Give { owner, taken: self.random.chance(0.5) }], None => continue },
                46..56 => {
                    let Some(from) = self.lent(&states) else { continue };
                    vec![Stmt::Lend { name: self.fresh(), from, again: false }]
                }
                56..60 => {
                    let Some(from) = self.lent(&states) else { continue };
                    let all: Vec<usize> = states.first().map(|s| s.names.keys().copied().collect()).unwrap_or_default();
                    if all.is_empty() { continue; }
                    vec![Stmt::Lend { name: all[self.random.below(all.len())], from, again: true }]
                }
                60..70 => match self.pick(&states, true) { Some(name) => vec![Stmt::Through(name)], None => continue },
                70..82 if depth < 4 => {
                    let by = self.random.below(4) as u64 + 2;
                    let test = (by, self.random.below(by as usize) as u64);
                    let (yes, no) = (self.random.below(3) + 1, self.random.below(3));
                    vec![Stmt::If { test, yes: self.block(states.clone(), depth + 1, looped, yes), no: self.block(states.clone(), depth + 1, looped, no) }]
                }
                82..90 if depth < 3 => {
                    let mut made = None;
                    // Its second round is not known while it is written: most that go wrong there are written again.
                    for _ in 0..12 {
                        let count = self.random.below(5) + 1;
                        let lap = Stmt::Loop { counted: self.random.chance(0.5), name: self.fresh(), times: self.random.below(4) as u64 + 1, body: self.block(states.clone(), depth + 1, true, count) };
                        let mut walk = Walk { breaks: vec![States::new()], continues: vec![States::new()], ..Walk::default() };
                        walk.one(&lap, states.clone());
                        let wrong = walk.wrong;
                        made = Some(lap);
                        if !wrong || self.random.chance(0.02) { break; }
                    }
                    made.into_iter().collect()
                }
                90..98 if looped => {
                    let mut leaving: Vec<Stmt> = Vec::new();
                    if self.random.chance(0.7) && let Some(owner) = self.pick(&states, false) { leaving.push(Stmt::Give { owner, taken: self.random.chance(0.5) }); }
                    leaving.push(if self.random.chance(0.8) { Stmt::Break } else { Stmt::Continue });
                    let by = self.random.below(4) as u64 + 2;
                    vec![Stmt::If { test: (by, self.random.below(by as usize) as u64), yes: leaving, no: Vec::new() }]
                }
                98..100 if depth > 0 => vec![Stmt::Return],
                _ => continue,
            };
            let mut walk = Walk { breaks: vec![States::new()], continues: vec![States::new()], ..Walk::default() };
            for statement in made { states = walk.one(&statement, states); out.push(statement); }
            if states.is_empty() { break; }
        }
        out
    }
    /// One that is gone in every state: only such a name is given a new value.
    fn pick_gone(&mut self, states: &States) -> Option<usize> {
        let all: Vec<usize> = states.first()?.owners.keys().copied().filter(|owner| states.iter().all(|s| !s.owners[owner])).collect();
        (!all.is_empty()).then(|| all[self.random.below(all.len())])
    }
    fn lent(&mut self, states: &States) -> Option<From> {
        if self.random.chance(0.3) && let Some(name) = self.pick(states, true) { return Some(From::Name(name)); }
        self.pick(states, false).map(From::Owner)
    }
}

fn written(body: &[Stmt], depth: usize, out: &mut String) {
    if body.is_empty() { out.push_str(&format!("{}t += 0\n", "    ".repeat(depth))); }
    for statement in body {
        let mut line = |text: String| { out.push_str(&"    ".repeat(depth)); out.push_str(&text); out.push('\n'); };
        match statement {
            Stmt::Make { owner, size, again } => line(format!("{} = made(allocator, {size})", if *again { format!("o{owner}") } else { format!("let mut o{owner}: String") })),
            Stmt::Grow(owner) => line(format!("grown(&mut o{owner}, allocator)")),
            Stmt::Read(owner) => line(format!("t = look(t, &o{owner})")),
            Stmt::Give { owner, taken: true } => line(format!("t = take(t, o{owner})")),
            Stmt::Give { owner, .. } => line(format!("o{owner}.discard()")),
            Stmt::Lend { name, from, again } => line(format!("{} = {}", if *again { format!("r{name}") } else { format!("let mut r{name}: &String") }, match from { From::Owner(owner) => format!("&o{owner}"), From::Name(from) => format!("r{from}") })),
            Stmt::Through(name) => line(format!("t = look(t, r{name})")),
            Stmt::If { test: (by, is), yes, no } => {
                line(format!("if t % {by} == {is}:"));
                written(yes, depth + 1, out);
                if !no.is_empty() { out.push_str(&format!("{}else:\n", "    ".repeat(depth))); written(no, depth + 1, out); }
            }
            Stmt::Loop { counted, name, times, body } => {
                if *counted { line(format!("for i{name} in 0..{times}:")); } else { line(format!("let mut i{name}: U64 = 0")); line(format!("while i{name} < {times}:")); line(format!("    i{name} += 1")); }
                line(format!("    t = (t + 1) % {PRIME}"));
                written(body, depth + 1, out);
            }
            Stmt::Break => line("break".to_owned()),
            Stmt::Continue => line("continue".to_owned()),
            Stmt::Return => line("return t".to_owned()),
        }
    }
}

/// A seed's program, what it prints where no path reads what is gone, and whether one does.
pub fn program(seed: u64) -> (String, String, bool) {
    let mut writer = Writer { random: Random::new(seed ^ 0x6f77_6e73), names: 0 };
    let start = States::from([State::default()]);
    let count = writer.random.below(7) + 5;
    let mut body = vec![Stmt::Make { owner: writer.fresh(), size: 2, again: false }];
    let states = Walk::default().one(&body[0], start.clone());
    body.extend(writer.block(states, 0, false, count));
    let mut walk = Walk::default();
    walk.block(&body, start);
    let mut text = String::new();
    written(&body, 1, &mut text);
    let chunk = "abcdefgh".repeat(128);
    let source = format!("import console
import option
import string
import vec

const CHUNK: &'static str = \"{chunk}\"

fn made(allocator: &Allocator, size: U64) -> String:
    let Ok(s): String = String.new(allocator) else Err(_):
        unreachable
    let mut text = s
    for i in 0..size + 1:
        let Ok(_) = text.push_text(allocator, CHUNK) else Err(_):
            unreachable
    return text

fn grown(text: &mut String, allocator: &Allocator):
    let Ok(_) = text.push_text(allocator, \"z\") else Err(_):
        unreachable

fn look(t: U64, text: &String) -> U64:
    return (t * 7 + text.byte_len() + text.byte_len() / 1024 - 1) % {PRIME}

fn take(t: U64, text: String) -> U64:
    let seen = look(t, &text)
    text.discard()
    return seen

fn f(n: U64, allocator: &Allocator) -> U64:
    let mut t: U64 = n
{text}{}
fn main(console: Console<Write>, allocator: Allocator):
    for round in 0..{ROUNDS}:
        for n in 0..{STARTS}:
            let t = f(n, &allocator)
            if round == 0:
                console.print_int(t)
", if matches!(body.last(), Some(Stmt::Return)) { "" } else { "    return t\n" });
    let mut printed = String::new();
    if !walk.wrong { for n in 0..STARTS {
        let mut run = Run { total: n, owners: BTreeMap::new(), names: BTreeMap::new(), left: 100_000 };
        run.block(&body);
        printed.push_str(&format!("{}\n", run.total));
    } }
    (source, printed, walk.wrong)
}

pub fn compare(comparer: &Comparer, host: &Path, seeds: std::ops::Range<u64>, jobs: usize, save: Option<&Path>) -> Result<bool, String> {
    let first = seeds.start;
    let found = parallel((seeds.end - seeds.start) as usize, jobs, |i| {
        let seed = first + i as u64;
        let directory = Scratch::new("owners")?;
        let (source, wanted, wrong) = program(seed);
        let (file, built) = (directory.path().join("p.wy"), directory.path().join("p"));
        crate::write(&file, &source)?;
        let native = seed % 2 == 1;
        let mut build = Command::new(&comparer.witchyc);
        build.arg("build").arg(&file).arg("-o").arg(&built).arg(if native { "--target=native" } else { "--heap-pages=3" });
        let output = run(&mut build, Duration::from_secs(120))?.ok_or("a program took two minutes to compile")?;
        let found = if output.code != 0 {
            let why = output.stderr.lines().chain(output.stdout.lines()).find(|line| line.contains(": W")).unwrap_or(&output.stderr).to_owned();
            if wrong { ("refused, and wrong on some path", None) } else { ("refused, and right on every path", Some((!STRICT.iter().any(|known| why.contains(known)), format!("seed {seed}: {why}")))) }
        } else if wrong {
            ("accepted, and wrong on some path", Some((true, format!("seed {seed}: accepted, and some path reads text that is gone"))))
        } else {
            let mut start = if native { Command::new(&built) } else { Command::new(host) };
            if !native { start.arg(&built).args(["--unmetered", "--memory-pages=4"]); }
            start.args(["--output", "--allocator"]);
            let output = run(&mut start, Duration::from_secs(60))?.ok_or("a program ran for a minute")?;
            if output.code == 0 && output.stdout == wanted { ("as worked out here", None) }
            else { ("printed something else", Some((true, format!("seed {seed}: printed {:?} and not {wanted:?} {}", output.stdout, output.stderr)))) }
        };
        if let (Some(save), (_, Some(_))) = (save, &found) { crate::write(&save.join(format!("{seed}.wy")), &source)?; }
        Ok(found)
    })?;
    let mut counts = BTreeMap::<&str, usize>::new();
    for (kind, _) in &found { *counts.entry(kind).or_default() += 1; }
    let shown: Vec<String> = counts.iter().map(|(kind, count)| format!("{count} {kind}")).collect();
    println!("{} programs of owners: {}", found.len(), shown.join(", "));
    let mut agreed = true;
    for (fails, what) in found.iter().filter_map(|(_, what)| what.as_ref()) {
        if *fails { println!("FAIL: {what}"); agreed = false; }
        else if save.is_some() { println!("strict: {what}"); }
    }
    Ok(agreed)
}
