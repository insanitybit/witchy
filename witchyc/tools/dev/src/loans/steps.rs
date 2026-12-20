//! Generators against plain functions.
//!
//! A `gen fn` is lowered to a record and a step (src/parser/generator.rs), and what it keeps
//! between steps, references into its own values among it, is moved into and out of that record.
//! The model does not read the record: no core type borrows its own fields. So the lowering is
//! tested against what it stands for. Each random body is compiled twice: as a generator, and as a
//! plain function that prints where the generator yields. The plain function is the ordinary
//! checker's and, in `generated`, the model's. A generator accepted where the plain function is
//! refused, or one that prints something else, fails the run. So does one refused alone, unless for
//! a reason in `ALONE`.
use crate::compare::{Comparer, parallel};
use crate::process::{Scratch, run};
use crate::random::Random;
use std::{collections::BTreeMap, path::Path, process::Command, time::Duration};

/// What a generator is refused for that a plain function is not, each a limit the documentation
/// states (docs/wasm-generators.md).
const ALONE: &[&str] = &[
    // Its field says which local a reference borrows, not which part of it.
    "is changed here while a reference into it is kept past a `yield`",
    // A name given references into several locals in turn is emptied with the first that changes.
    "holds something else that is still read later",
    // The same, met where the step is checked.
    "this value is lent: a reference into it is still in use",
    "of its own record and nothing else",
    // Its whole body is one function, with what each step takes out and puts back.
    "a function is at most 4096 operations",
];

const TYPES: &str = "import console
import option

type Pair:
    left: U64
    right: U64

type At<'a>:
    from: &'a U64
    n: U64

fn total(all: &[U64]) -> U64:
    let mut sum: U64 = 0
    for x in all:
        sum += *x
    return sum

fn show(console: &Console<Write>, x: &U64):
    console.print_int(*x)

";

#[derive(Clone, Copy, PartialEq)]
enum Kind { Pair, Array, Number, Reference, WholePair, Slice, At }

struct Body {
    random: Random,
    names: usize,
    text: String,
    /// It yields references, not numbers.
    lends: bool,
}

type Scope = Vec<(String, Kind, bool)>;

impl Body {
    fn fresh(&mut self, kind: &str) -> String {
        self.names += 1;
        format!("{kind}{}", self.names)
    }

    fn pick(&mut self, from: &[String]) -> String { from[self.random.below(from.len())].clone() }

    fn number(&mut self, scope: &Scope) -> String {
        let mut all = vec![self.random.below(9).to_string(), "n".to_owned()];
        for (name, kind, _) in scope {
            all.extend(match kind {
                Kind::Pair => vec![format!("{name}.left"), format!("{name}.right")],
                Kind::Array => vec![format!("{name}[0]"), format!("{name}[2]")],
                Kind::Number => vec![name.clone()],
                Kind::Reference => vec![format!("*{name}"); 3],
                Kind::WholePair => vec![format!("{name}.left"), format!("{name}.right")],
                Kind::Slice => vec![format!("{name}[1]"), format!("total({name})")],
                Kind::At => vec![format!("*{name}.from"), format!("{name}.n"), format!("*{name}.from")],
            });
        }
        let first = self.pick(&all);
        if self.random.chance(0.6) { first } else { format!("{first} + {}", self.pick(&all)) }
    }

    fn references(scope: &Scope) -> Vec<String> {
        scope.iter().flat_map(|(name, kind, _)| match kind {
            Kind::Pair => vec![format!("&{name}.left"), format!("&{name}.right")],
            Kind::Array => vec![format!("&{name}[0]"), format!("&{name}[3]")],
            Kind::Number => vec![format!("&{name}")],
            Kind::Reference => vec![name.clone()],
            Kind::WholePair => vec![format!("&{name}.left")],
            Kind::Slice => vec![],
            Kind::At => vec![format!("&{name}.n"), format!("{name}.from")],
        }).collect()
    }

    fn line(&mut self, depth: usize, text: &str) {
        self.text.push_str(&format!("{}{text}\n", "    ".repeat(depth)));
    }

    /// `YIELD value`, which the two programs spell their own way.
    fn hand_out(&mut self, scope: &Scope, depth: usize) {
        let value = if self.lends {
            let all = Self::references(scope);
            if all.is_empty() { return; }
            self.pick(&all)
        } else { self.number(scope) };
        self.line(depth, &format!("YIELD {value}"));
    }

    fn block(&mut self, outer: &Scope, depth: usize, in_loop: bool) {
        let mut scope = outer.clone();
        let count = 2 + self.random.below(if depth > 1 { 4 } else { 7 });
        for _ in 0..count {
            let references = Self::references(&scope);
            let of = |kind: Kind| scope.iter().filter(|(_, k, _)| *k == kind).map(|(n, _, _)| n.clone()).collect::<Vec<_>>();
            let (pairs, arrays) = (of(Kind::Pair), of(Kind::Array));
            let mutable = self.random.chance(0.55);
            let word = if mutable { "let mut" } else { "let" };
            match self.random.below(100) {
                0..12 => {
                    let (name, a, b) = (self.fresh("p"), self.number(&scope), self.number(&scope));
                    self.line(depth, &format!("{word} {name}: Pair = Pair({a}, {b})"));
                    scope.push((name, Kind::Pair, mutable));
                }
                12..19 => {
                    let (name, a, b) = (self.fresh("a"), self.number(&scope), self.number(&scope));
                    self.line(depth, &format!("{word} {name}: [U64; 4] = [{a}, 1, {b}, 2]"));
                    scope.push((name, Kind::Array, mutable));
                }
                19..24 => {
                    let (name, a) = (self.fresh("k"), self.number(&scope));
                    self.line(depth, &format!("{word} {name}: U64 = {a}"));
                    scope.push((name, Kind::Number, mutable));
                }
                24..38 if !references.is_empty() => {
                    let (name, a) = (self.fresh("r"), self.pick(&references));
                    self.line(depth, &format!("{word} {name}: &U64 = {a}"));
                    scope.push((name, Kind::Reference, mutable));
                }
                38..43 if !pairs.is_empty() => {
                    let (name, a) = (self.fresh("w"), self.pick(&pairs));
                    self.line(depth, &format!("let {name}: &Pair = &{a}"));
                    scope.push((name, Kind::WholePair, false));
                }
                43..48 if !arrays.is_empty() => {
                    let (name, a) = (self.fresh("s"), self.pick(&arrays));
                    self.line(depth, &format!("let {name}: &[U64] = {a}.slice()"));
                    scope.push((name, Kind::Slice, false));
                }
                48..53 if !references.is_empty() => {
                    let (name, a, b) = (self.fresh("t"), self.pick(&references), self.number(&scope));
                    self.line(depth, &format!("let {name}: At = At({a}, {b})"));
                    scope.push((name, Kind::At, false));
                }
                53..62 => {
                    let mut places = Vec::new();
                    for (name, kind, mutable) in &scope {
                        match kind {
                            Kind::Pair if *mutable => places.extend([format!("{name}.left"), format!("{name}.right")]),
                            Kind::Array if *mutable => places.extend([format!("{name}[0]"), format!("{name}[3]")]),
                            Kind::Number if *mutable => places.push(name.clone()),
                            _ => {}
                        }
                    }
                    if places.is_empty() { continue; }
                    let (place, a) = (self.pick(&places), self.number(&scope));
                    self.line(depth, &format!("{place} = {a}"));
                }
                62..66 => {
                    let names: Vec<String> = scope.iter().filter(|(_, k, m)| *m && *k == Kind::Reference).map(|(n, _, _)| n.clone()).collect();
                    if names.is_empty() { continue; }
                    let (name, a) = (self.pick(&names), self.pick(&references));
                    self.line(depth, &format!("{name} = {a}"));
                }
                66..74 if depth < 3 => {
                    let (a, b) = (self.number(&scope), self.random.below(9));
                    self.line(depth, &format!("if {a} > {b}:"));
                    self.block(&scope, depth + 1, in_loop);
                    if self.random.chance(0.4) {
                        self.line(depth, "else:");
                        self.block(&scope, depth + 1, in_loop);
                    }
                }
                74..80 if depth < 3 => {
                    let (name, end) = (self.fresh("i"), 1 + self.random.below(3));
                    self.line(depth, &format!("for {name} in 0..{end}:"));
                    self.block(&scope, depth + 1, true);
                }
                80..82 if in_loop => {
                    let (a, b) = (self.number(&scope), self.random.below(9));
                    let leave = self.random.choice(&["break", "continue"]);
                    self.line(depth, &format!("if {a} > {b}:"));
                    self.line(depth + 1, leave);
                }
                _ => self.hand_out(&scope, depth),
            }
        }
        self.hand_out(&scope, depth);
        // A block has a statement, whatever was drawn.
        self.line(depth, "let _ = n");
    }
}

/// The generator and the plain function of a seed.
pub fn pair(seed: u64) -> (String, String) {
    let mut random = Random::new(seed ^ 0x6e65_7374);
    let lends = random.chance(0.25);
    let mut body = Body { random, names: 0, text: String::new(), lends };
    body.block(&Vec::new(), 1, false);
    let (result, read) = if lends { ("&U64", "*x") } else { ("U64", "x") };
    let spelled = |each: &dyn Fn(&str) -> String| body.text.lines().map(|line| match line.split_once("YIELD ") { Some((indent, value)) => format!("{indent}{}\n", each(value)), None => format!("{line}\n") }).collect::<String>();
    let generator = format!("{TYPES}gen fn steps(n: U64) -> {result}:\n{}\nfn main(console: Console<Write>):\n    for start in 0..4:\n        let mut made = steps(start * 2)\n        while let Some(x) = made.next():\n            console.print_int({read})\n", spelled(&|value| format!("yield {value}")));
    let plain = format!("{TYPES}fn steps(console: &Console<Write>, n: U64):\n{}\nfn main(console: Console<Write>):\n    for start in 0..4:\n        steps(&console, start * 2)\n", spelled(&|value| if lends { format!("show(console, {value})") } else { format!("console.print_int({value})") }));
    (generator, plain)
}

enum Verdict { Refused(String), Printed(String) }

fn verdict(witchyc: &Path, host: &Path, directory: &Path, text: &str, native: bool) -> Result<Verdict, String> {
    let (source, built) = (directory.join("p.wy"), directory.join("p"));
    crate::write(&source, text)?;
    let mut build = Command::new(witchyc);
    build.arg("build").arg(&source).arg("-o").arg(&built);
    if native { build.arg("--target=native"); }
    let output = run(&mut build, Duration::from_secs(120))?.ok_or("a program took two minutes to compile")?;
    if output.code != 0 {
        let message = output.stderr.lines().chain(output.stdout.lines()).find(|line| line.contains(": W")).unwrap_or(&output.stderr).to_owned();
        return Ok(Verdict::Refused(message));
    }
    let mut start = if native { Command::new(&built) } else { Command::new(host) };
    if !native { start.arg(&built); }
    start.arg("--output");
    let output = run(&mut start, Duration::from_secs(60))?.ok_or("a program ran for a minute")?;
    let _ = std::fs::remove_file(&built);
    // A trap (an overflow) is one on both; what each says of it is its own.
    Ok(Verdict::Printed(format!("{}{}", output.stdout, if output.code == 0 { "" } else { "trapped" })))
}

/// Whether every seed's two programs agree. The generator is run natively, where locals may be
/// given registers and storage is reused, and the plain function on Wasm.
pub fn compare(comparer: &Comparer, host: &Path, seeds: std::ops::Range<u64>, jobs: usize) -> Result<bool, String> {
    let first = seeds.start;
    let found = parallel((seeds.end - seeds.start) as usize, jobs, |i| {
        let seed = first + i as u64;
        let directory = Scratch::new("steps")?;
        let (generator, plain) = pair(seed);
        let made = verdict(&comparer.witchyc, host, directory.path(), &generator, true)?;
        let stands = verdict(&comparer.witchyc, host, directory.path(), &plain, false)?;
        Ok(match (made, stands) {
            (Verdict::Refused(_), Verdict::Refused(_)) => ("refused both ways", None),
            (Verdict::Printed(a), Verdict::Printed(b)) if a == b => ("the same", None),
            (Verdict::Printed(a), Verdict::Printed(b)) => ("printed something else", Some(format!("seed {seed}: the generator printed {a:?}, and the plain function {b:?}"))),
            (Verdict::Printed(_), Verdict::Refused(why)) => ("accepted alone", Some(format!("seed {seed}: the generator is accepted, and the plain function refused: {why}"))),
            (Verdict::Refused(why), Verdict::Printed(_)) if ALONE.iter().any(|known| why.contains(known)) => ("refused alone, for a stated limit", None),
            (Verdict::Refused(why), Verdict::Printed(_)) => ("refused alone", Some(format!("seed {seed}: only the generator is refused: {why}"))),
        })
    })?;
    let mut counts = BTreeMap::<&str, usize>::new();
    for (kind, _) in &found { *counts.entry(kind).or_default() += 1; }
    let shown: Vec<String> = counts.iter().map(|(kind, count)| format!("{count} {kind}")).collect();
    println!("{} generators against plain functions: {}", found.len(), shown.join(", "));
    let mut agreed = true;
    for failure in found.iter().filter_map(|(_, failure)| failure.as_ref()) {
        println!("FAIL: {failure}");
        agreed = false;
    }
    Ok(agreed)
}
