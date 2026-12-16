//! Whether a whole test run would only repeat the last one.
//!
//! A run whose every selected case passed, and could be skipped by its key (changes.rs), leaves
//! a record: each path the run read or asked about, with the answer it used (observed.rs), and
//! the cases it ran, each with its key. Asked the same thing again, the compiler asks those questions again.
//! When every answer is the same, checking, proofs and cases would all do what they did, so
//! none of them is done. Anything else is an ordinary run.
//!
//! A record is the project directory's own: it names that directory's file and birth time, so
//! one that arrives inside a copied or cloned project says nothing here.
use super::{RunCase, TestDirectory, proof_digest, times::Times};
use crate::compiler::{build_identity::build_identity, observed::{self, Answers, Question}};
use std::{
    fmt::Write as _,
    path::{Path, PathBuf},
};

const HEADER: &str = "witchy-test-run 3";
/// Requests remembered for a project, the latest ones.
const KEPT: usize = 32;
const MAX_RECORD: u64 = 4 * 1024 * 1024;

fn directory(results: &Path) -> PathBuf { results.with_file_name("test-runs") }

/// What was asked, as a file name.
pub fn request(arguments: &[String]) -> Result<String, String> {
    let mut text = Vec::new();
    for argument in arguments {
        text.extend((argument.len() as u64).to_be_bytes());
        text.extend(argument.as_bytes());
    }
    proof_digest::bytes(&text).map_err(|error| error.to_string())
}

/// What a run depends on besides files: this compiler, and the settings it was started with.
fn setting(root: &Path) -> Option<String> {
    use std::os::unix::fs::MetadataExt;
    let project = std::fs::metadata(root).ok()?;
    let born = project.created().ok().and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok());
    let proofs = ["WITCHY_WASM_READY_BINDING", "WITCHY_PROOF_CACHE"]
        .map(|name| std::env::var_os(name).filter(|value| !value.is_empty()));
    let sdk = crate::compiler::lean_root::configured();
    let text = format!("{} {} {:?} {born:?} {:?} {sdk:?} {proofs:?} {:?}", build_identity().ok()?, crate::parser::debug_build(), project.dev(), project.ino(), super::changes::backend_switches());
    proof_digest::bytes(text.as_bytes()).ok()
}

/// The lines the last run of this request would print again, with the times of the `slowest`
/// cases when asked, and whether the launcher still has executables of its own to start after.
pub fn unchanged_native_tests(results: &Path, request: &str, slowest: Option<usize>) -> Option<(String, bool)> {
    let path = directory(results).join(request);
    if std::fs::symlink_metadata(&path).ok().filter(|data| data.is_file() && data.len() <= MAX_RECORD).is_none() { return None; }
    let text = std::fs::read_to_string(path).ok()?;
    let mut lines = text.strip_prefix(HEADER)?.strip_prefix('\n')?.split_inclusive('\n');
    if !text.ends_with('\n') { return None; }
    if lines.next()?.strip_suffix('\n')? != setting(Path::new("."))? { return None; }
    let executables = match lines.next()? { "whole\n" => false, "executables\n" => true, _ => return None };
    loop {
        let line = lines.next()?.strip_suffix('\n')?;
        if line.is_empty() { break; }
        let mut fields = line.split('\t');
        let (question, path, answer) = (Question::named(fields.next()?)?, fields.next()?, fields.next()?);
        if fields.next().is_some() || question.ask(Path::new(path))? != answer { return None; }
    }
    let cases = lines.map(|line| line.strip_suffix('\n')?.split_once('\t')).collect::<Option<Vec<_>>>()?;
    if cases.is_empty() { return None; }
    let mut output = String::new();
    for (case, _) in &cases { writeln!(output, "ok {case} (cached)").ok()?; }
    if let Some(count) = slowest {
        output.push_str(&Times::read(results).slowest(count, cases.iter().map(|(case, key)| (*case, Some(*key), true))));
    }
    Some((output, executables))
}

fn records(runs: &Path) -> impl Iterator<Item = std::fs::DirEntry> {
    // A file that is not a record is nobody's to remove here.
    std::fs::read_dir(runs).into_iter().flatten().flatten()
        .filter(|entry| entry.file_name().to_str().is_some_and(is_request))
}

/// Drop every kept run of the project.
pub(super) fn forget(results: &Path) {
    for record in records(&directory(results)) { let _ = std::fs::remove_file(record.path()); }
}

/// A run that will be kept under `request` if it passes.
pub(super) struct Recording<'a> { results: &'a Path, request: &'a str, executables: bool, setting: Option<String> }

impl<'a> Recording<'a> {
    pub fn begin(results: &'a Path, (request, executables): (&'a str, bool)) -> Self {
        observed::begin();
        // The programs that decided what to run, and the prover. These are too large to read
        // each time, and installed once: which file it is, and its times, answer for it.
        if let Some(tools) = std::env::current_exe().ok().as_deref().and_then(Path::parent) {
            for name in ["grimoire-test-plan", "grimoire"] { observed::identity(&tools.join(name)); }
        }
        if let Some(root) = crate::compiler::lean_root::configured() {
            observed::identity(&root.join("bin/lean"));
        }
        if let Some(binding) = std::env::var_os("WITCHY_WASM_READY_BINDING").filter(|path| !path.is_empty())
            && let Ok(text) = std::fs::read_to_string(&binding)
        {
            observed::contents(Path::new(&binding), Some(text.as_bytes()));
            for line in text.lines() {
                if let Some(helper) = line.strip_prefix("helper=") { observed::identity(Path::new(helper)); }
                if let Some(root) = line.strip_prefix("sdk=") { observed::identity(&Path::new(root).join("bin/lean")); }
            }
        }
        Self { results, request, executables, setting: setting(Path::new(".")) }
    }

    /// Every case passed. Keep the run if each of them could be skipped next time.
    /// A record only ever saves work, so one that cannot be written is not an error.
    pub fn keep(self, cases: &[RunCase], passed: impl Fn(&RunCase) -> bool) {
        let answers = observed::finish();
        let selected: Vec<_> = cases.iter().filter(|case| case.enabled).collect();
        if selected.is_empty() || !selected.iter().all(|case| passed(case)) { return; }
        if let Some((answers, setting)) = answers.zip(self.setting.as_deref())
            && let Some(text) = render(setting, self.executables, answers, &selected) { self.write(&text); }
    }

    fn write(&self, text: &str) {
        if text.len() as u64 > MAX_RECORD { return; }
        let runs = directory(self.results);
        let staged = runs.join(format!(".{}", std::process::id()));
        if std::fs::create_dir_all(&runs).is_err() { return; }
        if std::fs::write(&staged, text).and_then(|()| std::fs::rename(&staged, runs.join(self.request))).is_err() {
            let _ = std::fs::remove_file(&staged);
        }
        // The oldest go first.
        let mut kept: Vec<_> = records(&runs)
            .filter_map(|entry| Some((entry.metadata().ok()?.modified().ok()?, entry.path()))).collect();
        kept.sort();
        for (_, old) in kept.iter().rev().skip(KEPT) { let _ = std::fs::remove_file(old); }
    }
}

impl Drop for Recording<'_> {
    fn drop(&mut self) { observed::finish(); }
}

pub fn is_request(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}

fn render(setting: &str, executables: bool, mut answers: Answers, cases: &[&RunCase]) -> Option<String> {
    for case in cases {
        let given = case.directories.iter().filter_map(|directory| match directory {
            TestDirectory::Explicit { path, writes: false } => Some(path),
            _ => None,
        });
        for (path, contents) in given.zip(case.trees.as_ref()?) {
            let path = std::path::absolute(path).ok()?;
            if *answers.entry((path, Question::Tree)).or_insert_with(|| contents.clone()) != *contents { return None; }
        }
    }
    let plain = |text: &str| !text.contains(['\t', '\n', '\r']);
    let mut text = format!("{HEADER}\n{setting}\n{}\n", if executables { "executables" } else { "whole" });
    for ((path, question), answer) in &answers {
        let path = path.to_str().filter(|path| plain(path))?;
        if !plain(answer) { return None; }
        writeln!(text, "{}\t{path}\t{answer}", question.name()).ok()?;
    }
    text.push('\n');
    for case in cases {
        if !plain(&case.name) { return None; }
        let Some(Ok(key)) = &case.key else { return None };
        writeln!(text, "{}\t{}", case.name, key.name()).ok()?;
    }
    Some(text)
}
