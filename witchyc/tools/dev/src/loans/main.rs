//! Compare the compiler's loan verdicts with the Lean reference model's. Run it from the
//! repository's root. See witchyc/borrowck/README.md.
#[path = "../process.rs"]
#[allow(dead_code)]
mod process;

mod compare;
mod coverage;
mod generate;
mod minimise;
mod owners;
mod random;
mod steps;

use compare::{BATCH, COMPILER_ACCEPTS, Comparer, Counts, DISAGREE, Row, parallel};
use process::{Scratch, run};
use regex::Regex;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::{Path, PathBuf},
    process::{Command, ExitCode},
    time::Duration,
};

const USAGE: &str = "usage: loans fixtures [--allow FILE] [--list CATEGORY]... [--coverage FILE] [OPTIONS] PATH...
       loans generated [--seeds A:B] [--allow FILE] [--quiet] [--save DIR] [--minimise | --minimise-all] [--execute] [OPTIONS]
       loans steps [--seeds A:B] [--save DIR] [OPTIONS]
       loans owners [--seeds A:B] [--save DIR] [OPTIONS]
       loans print SEED
options: --witchyc BIN, --checker BIN, --host BIN, --cache DIR, --jobs N

`fixtures` compares every function of each `.wy` file, or of those below a directory.
--list prints every function of a category, or of those that begin with it. --coverage writes
what the comparison reaches and what it leaves out to FILE, and says what changed since the
report that was there. That report never fails a run.

`generated` compares a generated program for each seed from A up to B. --minimise cuts each
disagreement the allowlist does not cover down, --minimise-all every one, and --save keeps the
programs. --execute builds and runs those the compiler accepts and the model refuses.

`steps` compiles and runs a random generator for each seed beside the plain function it stands
for, which is to agree with it. --save keeps the two where they do not.

`owners` compiles and runs a random program for each seed whose owners are given up on some paths,
against what is worked out here of each path. --save keeps those that differ, and says why each
program that is right on every path is refused.

A disagreement fails the run unless the allowlist names it.";

#[derive(Default)]
struct Options {
    values: HashMap<&'static str, String>,
    lists: Vec<String>,
    flags: HashSet<&'static str>,
    paths: Vec<PathBuf>,
}

impl Options {
    fn parse(words: &[String], values: &[&'static str], flags: &[&'static str], paths: bool) -> Result<Self, String> {
        let mut options = Self::default();
        let mut words = words.iter();
        while let Some(word) = words.next() {
            if let Some(name) = values.iter().find(|name| *name == word) {
                let value = words.next().ok_or(USAGE)?.clone();
                if *name == "--list" {
                    options.lists.push(value);
                } else if options.values.insert(name, value).is_some() {
                    return Err(USAGE.to_owned());
                }
            } else if let Some(name) = flags.iter().find(|name| *name == word) {
                options.flags.insert(name);
            } else if paths && !word.starts_with('-') {
                options.paths.push(word.into());
            } else {
                return Err(USAGE.to_owned());
            }
        }
        Ok(options)
    }

    fn path(&self, name: &str, usual: &str) -> PathBuf {
        self.values.get(name).map_or(usual, String::as_str).into()
    }

    fn seeds(&self, usual: &str) -> Result<std::ops::Range<u64>, String> {
        let seeds = self.values.get("--seeds").map_or(usual, String::as_str);
        seeds.split_once(':').and_then(|(a, b)| Some(a.parse::<u64>().ok()?..b.parse::<u64>().ok()?)).filter(|seeds| seeds.start <= seeds.end).ok_or_else(|| USAGE.to_owned())
    }

    fn jobs(&self) -> Result<usize, String> {
        match self.values.get("--jobs") {
            Some(jobs) => jobs.parse().map_err(|_| USAGE.to_owned()),
            None => Ok(std::thread::available_parallelism().map_or(4, usize::from)),
        }
    }

    fn comparer(&self) -> Result<Comparer, String> {
        Comparer::new(
            self.path("--witchyc", "witchyc/target/release/witchyc"),
            self.path("--checker", "witchyc/borrowck/.lake/build/bin/witchy-borrowck"),
            self.values.get("--cache").map(PathBuf::from),
        )
    }

    /// The allowlist's lines that are not comments, with their numbers.
    fn allowlist(&self) -> Result<Vec<(String, String)>, String> {
        let Some(path) = self.values.get("--allow") else { return Ok(Vec::new()) };
        let text = read(Path::new(path))?;
        Ok(text.lines().enumerate().filter(|(_, line)| !line.trim().is_empty() && !line.trim_start().starts_with('#')).map(|(i, line)| (format!("{path}:{}", i + 1), line.to_owned())).collect())
    }
}

fn read(path: &Path) -> Result<String, String> {
    std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))
}

fn write(path: &Path, text: &str) -> Result<(), String> {
    std::fs::write(path, text).map_err(|e| format!("{}: {e}", path.display()))
}

fn main() -> ExitCode {
    let words: Vec<String> = std::env::args().skip(1).collect();
    let result = match words.split_first() {
        Some((command, rest)) if command == "fixtures" => fixtures(rest),
        Some((command, rest)) if command == "generated" => generated(rest),
        Some((command, rest)) if command == "steps" => against(rest, steps::compare),
        Some((command, rest)) if command == "owners" => against(rest, owners::compare),
        Some((command, [seed])) if command == "print" => seed.parse().map_err(|_| USAGE.to_owned()).map(|seed| {
            print!("{}", generate::generate(seed).text);
            true
        }),
        _ => Err(USAGE.to_owned()),
    };
    match result {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(message) => {
            eprintln!("{message}");
            ExitCode::from(2)
        }
    }
}

// Fixtures.

fn against(words: &[String], compare: fn(&Comparer, &Path, std::ops::Range<u64>, usize, Option<&Path>) -> Result<bool, String>) -> Result<bool, String> {
    let options = Options::parse(words, &["--witchyc", "--checker", "--cache", "--jobs", "--host", "--seeds", "--save"], &[], false)?;
    let host = options.path("--host", "witchyc/target/release/witchy-wasmtime-host");
    compare(&options.comparer()?, &host, options.seeds("0:600")?, options.jobs()?, options.values.get("--save").map(Path::new))
}

/// The `.wy` files at and below a path, each directory's own before those of its directories.
fn programs(path: &Path, found: &mut Vec<PathBuf>) -> Result<(), String> {
    if !path.is_dir() {
        found.push(path.to_owned());
        return Ok(());
    }
    let failed = |e: std::io::Error| format!("{}: {e}", path.display());
    let mut entries = std::fs::read_dir(path).map_err(failed)?.map(|entry| entry.map(|e| e.path())).collect::<Result<Vec<_>, _>>().map_err(failed)?;
    entries.sort();
    found.extend(entries.iter().filter(|e| !e.is_dir() && e.extension().is_some_and(|x| x == "wy")).cloned());
    for directory in entries.iter().filter(|e| e.is_dir() && !e.is_symlink()) {
        programs(directory, found)?;
    }
    Ok(())
}

fn fixtures(words: &[String]) -> Result<bool, String> {
    let options = Options::parse(words, &["--witchyc", "--checker", "--cache", "--jobs", "--allow", "--list", "--coverage"], &[], true)?;
    if options.paths.is_empty() {
        return Err(USAGE.to_owned());
    }
    // `PROGRAM FUNCTION CATEGORY  # why`.
    let mut allowed = BTreeMap::new();
    let mut order = Vec::new();
    for (place, line) in options.allowlist()? {
        let (entry, why) = line.split_once('#').unwrap_or((&line, ""));
        match entry.split_whitespace().collect::<Vec<_>>()[..] {
            [program, function, category] if DISAGREE.contains(&category) && !why.trim().is_empty() => {
                let key = (program.to_owned(), function.to_owned());
                order.push(key.clone());
                allowed.insert(key, category.to_owned());
            }
            _ => return Err(format!("{place}: expected `PROGRAM FUNCTION CATEGORY  # why` with CATEGORY one of {}", DISAGREE.join(", "))),
        }
    }
    let mut files = Vec::new();
    for path in &options.paths {
        programs(path, &mut files)?;
    }
    let results = options.comparer()?.programs(&files, options.jobs()?)?;
    let root = std::env::current_dir().map_err(|e| e.to_string())?.join("witchyc");
    let (mut counts, mut failures) = (Counts::default(), Vec::new());
    let (mut compared, mut seen) = (HashSet::new(), HashSet::new());
    let mut coverage = coverage::Coverage::default();
    for (file, rows) in files.iter().zip(&results) {
        let file = std::path::absolute(file).map_err(|e| e.to_string())?;
        let program = file.strip_prefix(&root).unwrap_or(&file).to_string_lossy().into_owned();
        coverage.add(&program, rows);
        for row in rows {
            counts.add(&row.category);
            let line = format!("{program} {} {}: {}", row.function, row.category, row.detail);
            if options.lists.iter().any(|listed| row.category.starts_with(listed.as_str())) {
                println!("{line}");
            }
            if row.disagrees() {
                let key = (program.clone(), row.function.clone());
                if allowed.get(&key) != Some(&row.category) {
                    failures.push(line);
                }
                seen.insert(key);
            }
        }
        compared.insert(program);
    }
    for key in order.iter().filter(|key| compared.contains(&key.0) && !seen.contains(*key)) {
        failures.push(format!("{} {} {}: listed in the allowlist, not found", key.0, key.1, allowed[key]));
    }
    counts.print(&format!("{} programs", files.len()));
    let found = seen.iter().filter(|key| allowed.contains_key(*key)).count();
    if found != 0 {
        println!("  allowed disagreements: {found}");
    }
    coverage.publish(options.values.get("--coverage").map(Path::new));
    for failure in &failures {
        println!("FAIL: {failure}");
    }
    Ok(failures.is_empty())
}

// Generated programs.

/// One line of the generated programs' allowlist.
struct Rule {
    category: String,
    what: What,
}

enum What {
    /// `CATEGORY  /REGEX/  # why`: a class of disagreement, matched against the model's reason
    /// where the compiler accepts and the compiler's message where it refuses.
    Class(Regex),
    /// `seed N FUNCTION CATEGORY  # why`: one generated function, for a disagreement no class
    /// covers, such as a compiler hole that is reported and not yet fixed.
    Function(u64, String),
}

impl Rule {
    fn parse(place: &str, line: &str) -> Result<Self, String> {
        let wrong = || format!("{place}: expected `CATEGORY  /REGEX/  # why` or `seed N FUNCTION CATEGORY  # why`");
        let class = Regex::new(r"^(\S+)\s+/(.*)/\s+#\s*\S").unwrap();
        let function = Regex::new(r"^seed\s+(\d+)\s+(\S+)\s+(\S+)\s+#\s*\S").unwrap();
        let (category, what) = if let Some(m) = class.captures(line) {
            (m[1].to_owned(), What::Class(Regex::new(&m[2]).map_err(|e| format!("{place}: {e}"))?))
        } else if let Some(m) = function.captures(line) {
            (m[3].to_owned(), What::Function(m[1].parse().map_err(|_| wrong())?, m[2].to_owned()))
        } else {
            return Err(wrong());
        };
        if DISAGREE.contains(&category.as_str()) { Ok(Self { category, what }) } else { Err(wrong()) }
    }

    fn covers(&self, seed: u64, row: &Row) -> bool {
        self.category == row.category
            && match &self.what {
                What::Class(pattern) => pattern.is_match(&row.detail),
                What::Function(s, function) => *s == seed && *function == row.function,
            }
    }

    fn shown(&self) -> String {
        match &self.what {
            What::Class(pattern) => format!("{} /{pattern}/", self.category),
            What::Function(seed, function) => format!("{} seed {seed} {function}", self.category),
        }
    }
}

struct Case {
    row: Row,
    rule: Option<usize>,
    /// The program cut down, with the disagreement's detail in it.
    minimal: Option<(String, String)>,
    ran: Option<String>,
}

struct Seed {
    seed: u64,
    program: generate::Program,
    rows: Vec<Row>,
    cases: Vec<Case>,
}

struct Generated {
    comparer: Comparer,
    rules: Vec<Rule>,
    minimise: bool,
    minimise_all: bool,
    /// The Wasm host, to run the programs too.
    execute: Option<PathBuf>,
}

impl Generated {
    /// Compare these seeds' programs, emitting their core in one batch.
    fn run(&self, seeds: std::ops::Range<u64>) -> Result<Vec<Seed>, String> {
        let programs: Vec<_> = seeds.clone().map(generate::generate).collect();
        let directory = Scratch::new("loans")?;
        let mut paths = Vec::new();
        for (seed, program) in seeds.clone().zip(&programs) {
            paths.push(directory.path().join(format!("{seed}.wy")));
            write(&paths[paths.len() - 1], &program.text)?;
        }
        let rows = self.comparer.batch(&paths)?;
        let mut found = Vec::new();
        for ((seed, program), rows) in seeds.zip(programs).zip(rows) {
            let cases = rows.iter().filter(|row| row.disagrees()).map(|row| self.case(seed, &program.text, row, directory.path())).collect::<Result<_, _>>()?;
            found.push(Seed { seed, program, rows, cases });
        }
        Ok(found)
    }

    fn case(&self, seed: u64, text: &str, row: &Row, directory: &Path) -> Result<Case, String> {
        let rule = self.rules.iter().position(|rule| rule.covers(seed, row));
        let mut case = Case { row: row.clone(), rule, minimal: None, ran: None };
        if self.minimise_all || (self.minimise && rule.is_none()) {
            let path = directory.join("p.wy");
            let small = minimise::minimise(&self.comparer, text, row, &path)?;
            write(&path, &small)?;
            let rows = self.comparer.compare(&path)?;
            let detail = rows.into_iter().find(|r| r.function == row.function && r.category == row.category).map_or_else(|| row.detail.clone(), |r| r.detail);
            if let Some(host) = self.execute.as_deref().filter(|_| row.category == COMPILER_ACCEPTS) {
                case.ran = Some(format!("minimised\n{}whole\n{}", self.execute(&small, host, directory)?, self.execute(text, host, directory)?));
            }
            case.minimal = Some((small, detail));
        }
        Ok(case)
    }

    /// Build and run on Wasm and native. A use after free or a lost write shows as a difference
    /// between the two, as a wrong output or as a trap.
    fn execute(&self, text: &str, host: &Path, directory: &Path) -> Result<String, String> {
        let source = directory.join("x.wy");
        write(&source, text)?;
        let mut report = String::new();
        for target in ["wasm", "native"] {
            let built = directory.join(format!("x.{target}"));
            let mut build = Command::new(&self.comparer.witchyc);
            build.arg("build").arg(&source).arg("-o").arg(&built);
            if target == "native" {
                build.arg("--target=native");
            }
            let mut steps = vec![(build, 120)];
            let mut start = if target == "native" { Command::new(&built) } else { Command::new(host) };
            if target == "wasm" {
                start.arg(&built);
            }
            start.args(["--output", "--allocator"]);
            steps.push((start, 30));
            for (mut step, seconds) in steps {
                let output = run(&mut step, Duration::from_secs(seconds))?;
                let shown = output.as_ref().map_or("ran out of time".to_owned(), |o| format!("{} {:?} {:?}", o.code, o.stdout, o.stderr.trim().chars().take(300).collect::<String>()));
                report += &format!("  {target}: {shown}\n");
                if output.is_none_or(|o| o.code != 0) {
                    break;
                }
            }
        }
        Ok(report)
    }
}

fn generated(words: &[String]) -> Result<bool, String> {
    let options = Options::parse(
        words,
        &["--witchyc", "--checker", "--cache", "--jobs", "--allow", "--host", "--seeds", "--save"],
        &["--quiet", "--minimise", "--minimise-all", "--execute"],
        false,
    )?;
    let std::ops::Range { start: from, end: to } = options.seeds("0:500")?;
    let work = Generated {
        comparer: options.comparer()?,
        rules: options.allowlist()?.iter().map(|(place, line)| Rule::parse(place, line)).collect::<Result<_, _>>()?,
        minimise: options.flags.contains("--minimise"),
        minimise_all: options.flags.contains("--minimise-all"),
        execute: options.flags.contains("--execute").then(|| options.path("--host", "witchyc/tools/wasmtime-host/target/release/witchy-wasmtime-host")),
    };
    let save = options.values.get("--save").map(Path::new);
    if let Some(directory) = save {
        std::fs::create_dir_all(directory).map_err(|e| format!("{}: {e}", directory.display()))?;
    }
    let batch = BATCH as u64;
    let found = parallel((to - from).div_ceil(batch) as usize, options.jobs()?, |i| {
        let start = from + i as u64 * batch;
        work.run(start..to.min(start + batch))
    })?;

    let (mut counts, mut mains, mut mutations) = (Counts::default(), Counts::default(), Counts::default());
    let mut covered = BTreeMap::<usize, usize>::new();
    let mut failures = Vec::new();
    for Seed { seed, program, rows, cases } in found.into_iter().flatten() {
        mutations.add(program.mutation);
        for row in &rows {
            counts.add(&row.category);
            if row.function == "main" {
                mains.add(&row.category);
            }
        }
        for Case { row, rule, minimal, ran } in cases {
            match rule {
                Some(rule) => *covered.entry(rule).or_default() += 1,
                None => failures.push(format!("seed {seed} {} {}: {}", row.function, row.category, row.detail)),
            }
            if let Some(directory) = save.filter(|_| rule.is_none() || work.minimise_all) {
                let file = |suffix: &str| directory.join(format!("{}-{seed}-{}{suffix}", row.category, row.function));
                write(&file(".wy"), &program.text)?;
                if let Some((small, detail)) = minimal {
                    write(&file(".min.wy"), &format!("// {} {}: {detail}\n{small}\n", row.category, row.function))?;
                }
                if let Some(ran) = ran {
                    write(&file(".run.txt"), &ran)?;
                }
            }
        }
    }
    // A function's entry whose disagreement no longer happens is stale: the hole was fixed, or
    // the generator changed. Take the entry out.
    for (i, rule) in work.rules.iter().enumerate() {
        if let What::Function(seed, _) = rule.what && (from..to).contains(&seed) && !covered.contains_key(&i) {
            failures.push(format!("{}: listed in the allowlist, not found", rule.shown()));
        }
    }
    counts.print(&format!("{} programs (seeds {from}:{to})", to - from));
    if !options.flags.contains("--quiet") {
        let shown = |counts: &Counts| counts.most_common().iter().map(|(name, count)| format!("{name} {count}")).collect::<Vec<_>>().join(", ");
        println!("  main by category: {}", shown(&mains));
        println!("  mutations: {}", shown(&mutations));
    }
    for (rule, count) in &covered {
        println!("  allowed ({}): {count}", work.rules[*rule].shown());
    }
    for failure in &failures {
        println!("FAIL: {failure}");
    }
    Ok(failures.is_empty())
}
