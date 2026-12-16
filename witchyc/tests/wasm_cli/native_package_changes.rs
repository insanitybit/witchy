//! `--results`: a package test that passed is skipped until what it depends on changes.
use super::{Command, Fixture, fs};

const VALUES: &str = "pub type Pair:
    left: U64
    right: U64

pub trait Score:
    fn score(self: &Self) -> U64

impl Score for Pair:
    fn score(self: &Pair) -> U64:
        return self.left * 2

const LIMIT: U64 = 10

pub fn sum(pair: &Pair) -> U64:
    return pair.left + pair.right

pub fn limited(n: U64) -> U64:
    if n > LIMIT:
        return LIMIT
    return n

pub fn scored<T: Score>(value: &T) -> U64:
    return value.score()

fn apply<F: fn(U64) -> U64>(n: U64, work: F) -> U64:
    return work(n)

pub fn doubled(n: U64) -> U64:
    return apply(n, fn(x: U64) -> U64: x * 2)

pub fn unused() -> U64:
    return 1
";

const TESTS: &str = "import \"values.wy\"
import testing

test fn sums() -> Result<(), Failure>:
    return testing.eq_u64(values.sum(&values.Pair(1, 2)), 3)

test fn limits() -> Result<(), Failure>:
    return testing.ok(values.limited(50) < 20)

test fn scores() -> Result<(), Failure>:
    return testing.eq_u64(values.scored(&values.Pair(4, 2)), 8)

test fn doubles() -> Result<(), Failure>:
    return testing.eq_u64(values.doubled(4), 8)

test fn takes(n: U64, dir: &Dir<Read>) -> Result<(), Failure>:
    return testing.ok(n < 100)
";

struct Suite(Fixture);

impl Suite {
    fn new() -> Self {
        let suite = Self(Fixture::new());
        for directory in ["out", "data"] { fs::create_dir(suite.0.0.join(directory)).unwrap(); }
        suite.write("values.wy", VALUES);
        suite.write("test.wy", TESTS);
        suite.write("data/file", "one");
        suite
    }
    fn write(&self, name: &str, text: &str) { fs::write(self.0.0.join(name), text).unwrap(); }
    fn run(&self, word: &str, options: &[&str]) -> std::process::Output {
        let root = fs::canonicalize(&self.0.0).unwrap();
        Command::new(env!("CARGO_BIN_EXE_witchyc")).current_dir(&root)
            .args(["native-package-tests", "test.wy", "out", "--run-private", "--results", "target/test-results"])
            .arg("--word").arg(format!("test.wy::takes:n={word}"))
            .arg("--read-dir").arg(format!("test.wy::takes:dir={}", root.join("data").display()))
            .args(options).output().unwrap()
    }
    /// The cases that ran, and not those skipped.
    fn ran(&self, word: &str) -> Vec<String> {
        let result = self.run(word, &[]);
        assert!(result.status.success(), "{result:?}");
        let text = String::from_utf8(result.stdout).unwrap();
        assert_eq!(text.lines().count(), 5, "{text}");
        text.lines().filter(|line| !line.ends_with(" (cached)"))
            .map(|line| line.strip_prefix("ok test.wy::").unwrap().to_owned()).collect()
    }
}

#[test]
fn a_case_runs_again_only_when_what_it_reaches_changes() {
    let suite = Suite::new();
    assert_eq!(suite.ran("3"), ["sums", "limits", "scores", "doubles", "takes"]);
    assert!(suite.ran("3").is_empty());

    // Code no case reaches, and edits that only move code.
    let moved = format!("// A comment.\n\npub type Other:\n    field: U64\n\npub fn other(value: &Other) -> U64:\n    return value.field\n\n{VALUES}");
    for source in [VALUES.replace("return 1\n", "return 2\n"), moved] {
        suite.write("values.wy", &source);
        assert!(suite.ran("3").is_empty(), "{source}");
    }
    // A body, a constant, a trait method, a closure and a layout.
    for (from, to, expected) in [
        ("pair.left + pair.right", "pair.right + pair.left", &["sums"][..]),
        ("LIMIT: U64 = 10", "LIMIT: U64 = 11", &["limits"]),
        ("self.left * 2", "self.left + self.left", &["scores"]),
        ("x * 2", "x + x", &["doubles"]),
        ("    left: U64\n    right: U64", "    right: U64\n    left: U64", &["sums", "scores"]),
    ] {
        suite.write("values.wy", &VALUES.replace(from, to));
        if to.starts_with("    right") {
            // `scores` reads the other field first, so it fails: every field's place is part of the key.
            let result = suite.run("3", &["--explain-changes"]);
            let text = String::from_utf8(result.stdout).unwrap();
            for case in expected { assert!(text.contains(&format!("run test.wy::{case}: ")) && text.contains("`type Pair`"), "{text}"); }
            assert!(text.contains("unchanged test.wy::limits\n"), "{text}");
        } else {
            assert_eq!(suite.ran("3"), expected, "{to}");
        }
    }
    // What passed before is still known.
    suite.write("values.wy", VALUES);
    assert!(suite.ran("3").is_empty());
}

#[test]
fn an_always_test_runs_every_time() {
    let suite = Suite::new();
    let always = TESTS.replace("test fn limits", "always test fn limits");
    suite.write("test.wy", &always);
    assert_eq!(suite.ran("3").len(), 5);
    assert_eq!(suite.ran("3"), ["limits"]);
    let text = String::from_utf8(suite.run("3", &["--explain-changes"]).stdout).unwrap();
    assert!(text.contains("run test.wy::limits: it is declared `always test fn`\n"), "{text}");
    // The word changes nothing the case does, so the pass it had as a `test fn` is not needed
    // and not kept: without the word it runs once more.
    suite.write("test.wy", TESTS);
    assert_eq!(suite.ran("3"), ["limits"]);
    assert!(suite.ran("3").is_empty());

    suite.write("test.wy", &TESTS.replace("test fn limits", "always fn limits"));
    let refused = suite.run("3", &[]);
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("`always` precedes a test function"), "{refused:?}");
}

#[test]
fn a_fixture_hands_its_values_to_the_case() {
    let suite = Suite::new();
    suite.write("test.wy", "import testing

type Heap:
    allocator: Allocator

type Both:
    first: Heap
    second: U64

fn both(allocator: Allocator) -> Both:
    return Both(Heap(allocator), 7)

using both
test fn owns(second: U64, first: Heap) -> Result<(), Failure>:
    return testing.eq_u64(second, 7)

using both
always test fn borrows(first: &mut Heap) -> Result<(), Failure>:
    return testing.ok(true)
");
    let root = fs::canonicalize(&suite.0.0).unwrap();
    let run = || Command::new(env!("CARGO_BIN_EXE_witchyc")).current_dir(&root)
        .args(["native-package-tests", "test.wy", "out", "--run-private", "--results", "target/test-results"]).output().unwrap();
    for expected in ["ok test.wy::owns\nok test.wy::borrows\n", "ok test.wy::owns (cached)\nok test.wy::borrows\n"] {
        let result = run();
        assert!(result.status.success(), "{result:?}");
        assert_eq!(String::from_utf8(result.stdout).unwrap(), expected);
    }
}

#[test]
fn a_case_runs_again_when_its_inputs_change() {
    let suite = Suite::new();
    suite.ran("3");
    assert_eq!(suite.ran("4"), ["takes"]);
    suite.write("data/file", "two");
    assert_eq!(suite.ran("4"), ["takes"]);
    suite.write("data/another", "");
    assert_eq!(suite.ran("4"), ["takes"]);
    assert!(suite.ran("4").is_empty());
}

#[test]
fn a_failure_is_not_kept_and_fresh_runs_everything() {
    let suite = Suite::new();
    suite.ran("3");
    for _ in 0..2 {
        // The earlier cases stay known; the failing one runs each time.
        let failed = suite.run("100", &[]);
        assert!(!failed.status.success());
        assert_eq!(String::from_utf8(failed.stdout).unwrap().matches("(cached)").count(), 4);
    }
    let fresh = suite.run("3", &["--fresh"]);
    assert!(fresh.status.success() && !String::from_utf8(fresh.stdout).unwrap().contains("cached"));
    // A results file that cannot be read only makes the cases run.
    suite.write("target/test-results", "something else\n");
    assert_eq!(suite.ran("3").len(), 5);
    let explained = suite.run("5", &["--explain-changes"]);
    let text = String::from_utf8(explained.stdout).unwrap();
    assert!(text.contains("unchanged test.wy::sums\n") && text.contains("run test.wy::takes: its inputs changed\n"), "{text}");
    assert!(!text.contains("cached"));
}

/// What `grimoire test` does with these options: ask, then run and keep the run.
impl Suite {
    const PACKAGE: [&str; 2] = ["--library", "values.wy"];
    fn ask(&self, request: &[&str]) -> Result<String, String> { self.ask_with(request, &[]) }
    fn ask_with(&self, request: &[&str], environment: &[(&str, &str)]) -> Result<String, String> {
        let result = Command::new(env!("CARGO_BIN_EXE_witchyc")).current_dir(fs::canonicalize(&self.0.0).unwrap())
            .envs(environment.iter().copied()).args(["native-tests-unchanged", "target/test-results"]).args(request).output().unwrap();
        let text = String::from_utf8(result.stdout).unwrap();
        match result.status.code() {
            Some(0) => Ok(text),
            Some(3) => Err(text.trim_end().to_owned()),
            _ => panic!("{text} {:?}", result.stderr),
        }
    }
    fn keep(&self, word: &str, request: &[&str]) {
        let key = self.ask(request).expect_err("nothing is kept yet");
        let result = self.run(word, &[&Self::PACKAGE[..], &["--request", &key]].concat());
        assert!(result.status.success(), "{result:?}");
    }
}

const ALL_CACHED: &str = "ok test.wy::sums (cached)\nok test.wy::limits (cached)\nok test.wy::scores (cached)\nok test.wy::doubles (cached)\nok test.wy::takes (cached)\n";

#[test]
fn an_unchanged_run_is_known_without_reading_the_program() {
    let suite = Suite::new();
    suite.keep("3", &["--word", "a"]);
    assert_eq!(suite.ask(&["--word", "a"]).unwrap(), ALL_CACHED);
    // Another request, and the same words cut elsewhere.
    for other in [&[][..], &["--word", "b"], &["--worda"], &["--word", "a", ""]] { assert!(suite.ask(other).is_err(), "{other:?}"); }
    for name in ["WITCHY_WASM_LEAN_ROOT", "WITCHY_WASM_READY_BINDING", "WITCHY_PROOF_CACHE", "WITCHY_NATIVE_RANGES"] {
        assert!(suite.ask_with(&["--word", "a"], &[(name, "/elsewhere")]).is_err(), "{name}");
    }

    // Every path the run read or asked about, changed and put back. Those that were not there
    // are as much an answer as those that were.
    let record = fs::read_dir(suite.0.0.join("target/test-runs")).unwrap().next().unwrap().unwrap().path();
    let record = fs::read_to_string(record).unwrap();
    let root = fs::canonicalize(&suite.0.0).unwrap();
    let (mut present, mut absent) = (0, 0);
    for line in record.lines() {
        let [question, path, _] = line.split('\t').collect::<Vec<_>>()[..] else { continue };
        let path = std::path::Path::new(path);
        // One asked for inside a file can only appear once that file, itself listed, is gone.
        if !path.starts_with(&root) || question == "tree" || !path.parent().unwrap().is_dir() { continue; }
        let before = fs::read(path).ok();
        fs::write(path, [before.as_deref().unwrap_or_default(), b"\n"].concat()).unwrap();
        if question == "contents" || before.is_none() { assert!(suite.ask(&["--word", "a"]).is_err(), "{line}"); }
        match before {
            Some(bytes) => {
                present += 1;
                fs::write(path, &bytes).unwrap();
                // The same text under another name, through a link, and as one of two names.
                let aside = root.join("aside");
                fs::rename(path, &aside).unwrap();
                assert!(suite.ask(&["--word", "a"]).is_err(), "{line}");
                std::os::unix::fs::symlink(&aside, path).unwrap();
                if question != "contents" { assert!(suite.ask(&["--word", "a"]).is_err(), "{line}"); }
                fs::remove_file(path).unwrap();
                fs::rename(&aside, path).unwrap();
            }
            None => { absent += 1; fs::remove_file(path).unwrap(); }
        }
        assert_eq!(suite.ask(&["--word", "a"]).unwrap(), ALL_CACHED, "{line}");
    }
    assert!(present >= 4 && absent >= 4, "{record}");

    // A directory given to a case.
    suite.write("data/file", "two");
    assert!(suite.ask(&["--word", "a"]).is_err());
    suite.write("data/file", "one");
    suite.write("data/more", "");
    assert!(suite.ask(&["--word", "a"]).is_err());
    fs::remove_file(root.join("data/more")).unwrap();
    assert_eq!(suite.ask(&["--word", "a"]).unwrap(), ALL_CACHED);
}

#[test]
fn a_kept_run_belongs_to_its_directory() {
    let suite = Suite::new();
    suite.keep("3", &[]);
    let other = Suite::new();
    let copied = Command::new("/bin/cp").arg("-Rp").arg(suite.0.0.join("target")).arg(&other.0.0).status().unwrap();
    assert!(copied.success() && other.ask(&[]).is_err() && suite.ask(&[]).is_ok());
    // Even when the record names the copy's own files.
    for record in fs::read_dir(other.0.0.join("target/test-runs")).unwrap() {
        let path = record.unwrap().path();
        let here = |suite: &Suite| fs::canonicalize(&suite.0.0).unwrap().display().to_string();
        fs::write(&path, fs::read_to_string(&path).unwrap().replace(&here(&suite), &here(&other))).unwrap();
    }
    assert!(other.ask(&[]).is_err());
}

#[test]
fn a_run_is_kept_only_when_all_of_it_could_be_skipped() {
    let suite = Suite::new();
    let key = suite.ask(&[]).unwrap_err();
    let request = ["--library", "values.wy", "--request", &key];
    fn and<'a>(request: &[&'a str], more: &[&'a str]) -> Vec<&'a str> { [request, more].concat() }
    let case = ["--case", "test.wy::sums"];
    // These say something other than which cases pass.
    for mode in ["--fresh", "--explain-changes"] {
        assert!(suite.run("3", &and(&request, &[mode])).status.success());
        assert!(suite.ask(&[]).is_err(), "{mode}");
    }
    // A case that always runs, unless it is not one of those selected.
    suite.write("test.wy", &TESTS.replace("test fn limits", "always test fn limits"));
    assert!(suite.run("3", &request).status.success());
    assert!(suite.ask(&[]).is_err());
    assert!(suite.run("3", &and(&request, &case)).status.success());
    assert_eq!(suite.ask(&[]).unwrap(), "ok test.wy::sums (cached)\n");
    suite.write("test.wy", TESTS);
    // A run that stops at a refusal or a failure.
    suite.write("values.wy", "pub fn broken(\n");
    assert!(!suite.run("3", &request).status.success());
    assert!(suite.ask(&[]).is_err());
    suite.write("values.wy", VALUES);
    assert!(!suite.run("100", &request).status.success());
    assert!(suite.ask(&[]).is_err());
    // A later failure drops what was kept: the same code and inputs failed.
    assert!(suite.run("3", &request).status.success());
    assert_eq!(suite.ask(&[]).unwrap(), ALL_CACHED);
    assert!(!suite.run("100", &["--fresh"]).status.success());
    assert!(suite.ask(&[]).is_err());
    // A record that cannot be read is no record.
    assert!(suite.run("3", &request).status.success());
    let path = suite.0.0.join("target/test-runs").join(&key);
    let record = fs::read_to_string(&path).unwrap();
    for torn in ["", "something else\n", &record[..record.len() / 2], record.split_once("\n\n").unwrap().0] {
        fs::write(&path, torn).unwrap();
        assert!(suite.ask(&[]).is_err(), "{torn}");
    }
}
