//! Comparing the compiler's loan verdicts with the Lean reference model's (OWNERSHIP-DESIGN §9).
//!
//! `witchyc emit-core` writes each function of a program's own files in the core language of
//! `borrowck/` with the compiler's verdict beside it, or says why the function is outside the
//! model. The model's checker (`witchy-borrowck`) then checks the core.
use crate::process::{self, Output, Scratch};
use regex::Regex;
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    process::Command,
    sync::{
        LazyLock, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
    time::Duration,
};

pub const AGREE_ACCEPT: &str = "agree-accept";
pub const AGREE_REFUSE: &str = "agree-refuse";
/// The model is stricter here, or the compiler has a hole.
pub const COMPILER_ACCEPTS: &str = "compiler-accepts-model-refuses";
/// The compiler is stricter here, or the model is too weak.
pub const COMPILER_REFUSES: &str = "compiler-refuses-model-accepts";
/// The model could not read what emit-core wrote: a bug.
pub const EMIT_ERROR: &str = "emit-error";
/// The compiler stopped before the function's body.
pub const NOT_CHECKED: &str = "not-checked";
pub const DISAGREE: [&str; 3] = [COMPILER_ACCEPTS, COMPILER_REFUSES, EMIT_ERROR];

/// Programs one `witchyc emit-core --batch` process reads: enough to make its start-up cost small.
pub const BATCH: usize = 16;
const LIMIT: Duration = Duration::from_secs(300);

/// Compiler refusals that are not about loans: a function refused for one of these is outside the
/// comparison. Anything not matched here is taken as a loan refusal, so a new kind of refusal
/// shows up as a disagreement, not as agreement.
static NOT_LOANS: LazyLock<Vec<(Regex, &str)>> = LazyLock::new(|| {
    [
        (r"scalar expression type mismatch|type mismatch|mismatched types|integer literal exceeds|truncating conversion|is not a brand|does not implement|does not exist|gives `[^`]*` as its `Item`|unknown name|unknown variant|expected .* found", "types"),
        (r"is private to the module|is declared in a file this one does not import|this type or trait is private|in a file this one does not import|is offered only to the files of its own package", "visibility"),
        (r"is `!Move`|`!Move`:|disposed of where its scope ends, in place", "values that never move"),
        (r"sealed type|a type with an invariant|a type invariant over elements|named by a shared view invariant|of a sealed type|inside a sealed type|which may break its type's invariant", "sealed types and invariants"),
        (r"owned replacement requires a mutable local slot", "an owner assigned over one that is always there"),
        (r"proofs, assertions and guards|loop invariants require|a function with a contract|contract speaks of memory|memory contract|`requires`|`ensures`|needs a proof that the value there", "proofs and contracts"),
        (r"is not a type argument|it is a type argument for a type parameter declared", "type arguments"),
        (r"duplicate or shadowed local|duplicate match arm|function can fall through|a function is at most|evaluated in alphabetical label order", "program form"),
        (r"capability", "capabilities"),
        (r"assignment requires a mutable root|declared with `let mut`|bound without `mut`", "mutability"),
        (r"a value with no name owns something|makes a value with no name that owns something", "disposal of a value with no name"),
        (r"implementation is not general enough|function value|function type", "function types"),
        (r"this `Result` is dropped|`Cell<T>`|which is not copied", "use of a value's type"),
        (r"drops a value that holds no owner|a task's work gives nothing back", "what a value or a task may be given to"),
        (r"type parameter is given by an opening alone|opens a call of a function whose type parameter is|is used with a value that does not: a value from a `brand` opening|its field is reached only in its own file", "brand openings"),
        (r"this closure took over what it captured, so it is called once", "a once closure given as a function"),
        (r"`\?` hands the error back as it is", "what `?` may convert"),
        (r"memory\.exchange (takes two values of one type|needs two values that can change)|this memory proof model does not support", "what `memory.exchange` takes"),
        (r"still holds an owner when (it goes out of scope|its arm ends)|is taken over by this closure, which gives up|a `using` value is moved away on some paths|which `using` needs|the sequence this `for` takes holds an owner and has no `Discard`", "owners left at a scope's end"),
        (r"`\*` of what a call gives is read as a whole `let` value", "expression form"),
    ]
    .into_iter()
    .map(|(pattern, kind)| (Regex::new(pattern).unwrap(), kind))
    .collect()
});
static FUNCTION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^;; function (\S+) (core|outside)=(\S+)(?: \((.*)\))? compiler=(\S+)(?: (.*))?$").unwrap());
/// `;; loans NAME SHARED UNIQUE WRITES MOVES DISPOSALS`: the loans the checker took in a
/// function, the references it judged written through a place, and the owners it moved away
/// and disposed of, where the compiler reports them. An older compiler leaves out the last two.
static LOANS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^;; loans (\S+) (\d+) (\d+) (\d+)(?: (\d+) (\d+))?$").unwrap());
static VERDICT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(\S+): (accepted|refused: (.*))$").unwrap());

/// One function's comparison.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub function: String,
    pub category: String,
    pub detail: String,
    /// Whether the compiler refused the function, and for something other than loans.
    pub refused: bool,
    pub not_loans: bool,
    /// The loans the checker took (shared, unique) and the reference writes it judged, when the
    /// compiler reports them.
    pub loans: Option<[u32; 3]>,
    /// The owners the checker moved away and disposed of, when the compiler reports them.
    pub owners: Option<[u32; 2]>,
    /// The operations the function's core calls that have a signature and no body anywhere:
    /// what `emit-core` wrote to stand for a part of the language the core lacks.
    pub assumed: Vec<String>,
}

impl Row {
    fn new(function: &str, category: impl Into<String>, detail: &str) -> Self {
        Self { function: function.to_owned(), category: category.into(), detail: detail.to_owned(), refused: false, not_loans: false, loans: None, owners: None, assumed: Vec::new() }
    }

    fn refused(mut self, message: &str) -> Self {
        self.refused = true;
        self.not_loans = not_loans(message).is_some();
        self
    }

    pub fn disagrees(&self) -> bool {
        DISAGREE.contains(&self.category.as_str())
    }
}

/// A function in the core: its name there, its own, and the compiler's verdict.
struct Core {
    core: String,
    function: String,
    accepted: bool,
    message: String,
}

pub struct Comparer {
    pub witchyc: PathBuf,
    checker: PathBuf,
    /// The checker's results are kept here across runs. They depend only on the checker and the
    /// core it reads, and most compiler changes leave a program's core as it was.
    cache: Option<(PathBuf, String)>,
}

impl Comparer {
    pub fn new(witchyc: PathBuf, checker: PathBuf, cache: Option<PathBuf>) -> Result<Self, String> {
        let bytes = std::fs::read(&checker).map_err(|e| format!("{}: {e}", checker.display()))?;
        let cache = cache.map(|directory| (directory, format!("{:x}", Sha256::digest(&bytes))));
        Ok(Self { witchyc, checker, cache })
    }

    /// A program on its own, such as one trial of the minimiser.
    pub fn compare(&self, path: &Path) -> Result<Vec<Row>, String> {
        Ok(self.outputs(vec![self.emit(path)?])?.remove(0))
    }

    pub fn batch(&self, paths: &[PathBuf]) -> Result<Vec<Vec<Row>>, String> {
        self.outputs(self.emit_batch(paths)?)
    }

    /// Adjacent fixtures often import the same large library. Spread them across batches and put
    /// the reports back in order.
    pub fn programs(&self, files: &[PathBuf], jobs: usize) -> Result<Vec<Vec<Row>>, String> {
        let count = files.len().div_ceil(BATCH);
        let batches = parallel(count, jobs, |i| self.batch(&files.iter().skip(i).step_by(count).cloned().collect::<Vec<_>>()))?;
        let mut batches: Vec<_> = batches.into_iter().map(Vec::into_iter).collect();
        Ok((0..files.len()).map(|i| batches[i % count].next().unwrap()).collect())
    }

    /// `witchyc emit-core FILE`, or `None` when it ran out of time.
    fn emit(&self, path: &Path) -> Result<Option<Output>, String> {
        process::run(Command::new(&self.witchyc).arg("emit-core").arg(path), LIMIT)
    }

    /// The result for each path from one process. A file the batch did not report, because it
    /// crashed or ran out of time, is emitted on its own.
    fn emit_batch(&self, paths: &[PathBuf]) -> Result<Vec<Option<Output>>, String> {
        let batch = process::run(Command::new(&self.witchyc).args(["emit-core", "--batch"]).args(paths), LIMIT)?;
        let mut found = batch.map_or_else(Vec::new, |batch| frames(&batch.stdout, paths.len())).into_iter();
        paths.iter().map(|path| found.next().map_or_else(|| self.emit(path), |output| Ok(Some(output)))).collect()
    }

    fn outputs(&self, outputs: Vec<Option<Output>>) -> Result<Vec<Vec<Row>>, String> {
        let programs: Vec<_> = outputs.iter().map(|output| reported_functions(output.as_ref())).collect();
        let texts: Vec<&str> = programs.iter().zip(&outputs).filter(|((_, cores), _)| !cores.is_empty()).map(|(_, output)| output.as_ref().unwrap().stdout.as_str()).collect();
        let mut checked = self.check(&texts)?.into_iter();
        Ok(programs
            .into_iter()
            .zip(&outputs)
            .map(|((rows, cores), output)| {
                let emitted = output.as_ref().map_or("", |output| output.stdout.as_str());
                let mut rows = if cores.is_empty() { rows } else { verdicts(rows, &cores, &checked.next().unwrap(), &assumed_operations(emitted)) };
                let loans: HashMap<&str, ([u32; 3], Option<[u32; 2]>)> = emitted
                    .lines()
                    .filter_map(|line| LOANS.captures(line))
                    .map(|m| {
                        let count = |i: usize| m[i].parse().unwrap_or(u32::MAX);
                        (m.get(1).unwrap().as_str(), ([2, 3, 4].map(count), m.get(5).map(|_| [5, 6].map(count))))
                    })
                    .collect();
                for row in &mut rows {
                    let counted = loans.get(row.function.as_str());
                    row.loans = counted.map(|(loans, _)| *loans);
                    row.owners = counted.and_then(|(_, owners)| *owners);
                }
                rows
            })
            .collect())
    }

    /// One result for each core, even when only part of them needs checking.
    fn check(&self, cores: &[&str]) -> Result<Vec<Output>, String> {
        let entries: Vec<Option<PathBuf>> = cores.iter().map(|core| self.entry(core)).collect();
        let mut results: Vec<Option<Output>> = entries.iter().map(|entry| entry.as_deref().and_then(kept)).collect();
        let missing: Vec<usize> = (0..cores.len()).filter(|&i| results[i].is_none()).collect();
        if !missing.is_empty() {
            let directory = Scratch::new("witchy-borrowck")?;
            let mut paths = Vec::new();
            for &i in &missing {
                let path = directory.path().join(format!("{i}.core"));
                std::fs::write(&path, cores[i]).map_err(|e| format!("{}: {e}", path.display()))?;
                paths.push(path);
            }
            for (&i, output) in missing.iter().zip(self.check_files(&paths)?) {
                if let Some(entry) = &entries[i] && output.code == 0 {
                    keep(entry, &output)?;
                }
                results[i] = Some(output);
            }
        }
        Ok(results.into_iter().flatten().collect())
    }

    /// Only a clean run of several files has a status for each. Otherwise each runs again alone.
    fn check_files(&self, paths: &[PathBuf]) -> Result<Vec<Output>, String> {
        if paths.len() > 1
            && let Some(batch) = process::run(Command::new(&self.checker).args(paths), LIMIT)?
            && batch.code == 0
            && batch.stderr.is_empty()
            && let Some(parts) = split_verdicts(&batch.stdout, paths)
        {
            return Ok(parts.into_iter().map(|stdout| Output { code: 0, stdout, stderr: String::new() }).collect());
        }
        paths
            .iter()
            .map(|path| process::run(Command::new(&self.checker).arg(path), LIMIT)?.ok_or_else(|| format!("{}: the model's checker ran out of time", path.display())))
            .collect()
    }

    fn entry(&self, core: &str) -> Option<PathBuf> {
        let (directory, checker) = self.cache.as_ref()?;
        let key = format!("{:x}", Sha256::new().chain_update("witchy.borrowck-verdict.v1\0").chain_update(checker).chain_update("\0").chain_update(core).finalize());
        Some(directory.join(&key[..2]).join(key))
    }
}

/// `work` for 0 to `count`, by `jobs` threads, in order.
pub fn parallel<T: Send>(count: usize, jobs: usize, work: impl Fn(usize) -> Result<T, String> + Sync) -> Result<Vec<T>, String> {
    let next = AtomicUsize::new(0);
    let results = Mutex::new(Vec::with_capacity(count));
    thread::scope(|scope| {
        for _ in 0..jobs.min(count).max(1) {
            scope.spawn(|| {
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    if i >= count {
                        return;
                    }
                    let result = work(i);
                    if result.is_err() {
                        next.store(count, Ordering::Relaxed);
                    }
                    results.lock().unwrap().push((i, result));
                }
            });
        }
    });
    let mut results = results.into_inner().unwrap();
    results.sort_by_key(|(i, _)| *i);
    results.into_iter().map(|(_, result)| result).collect()
}

fn kept(entry: &Path) -> Option<Output> {
    let kept: serde_json::Value = serde_json::from_slice(&std::fs::read(entry).ok()?).ok()?;
    let text = |name: &str| Some(kept.get(name)?.as_str()?.to_owned());
    Some(Output { code: i32::try_from(kept.get("returncode")?.as_i64()?).ok()?, stdout: text("stdout")?, stderr: text("stderr")? })
}

fn keep(entry: &Path, output: &Output) -> Result<(), String> {
    static COUNT: AtomicUsize = AtomicUsize::new(0);
    let text = serde_json::json!({ "returncode": output.code, "stdout": output.stdout, "stderr": output.stderr }).to_string();
    let written = entry.with_extension(format!("{}.{}", std::process::id(), COUNT.fetch_add(1, Ordering::Relaxed)));
    std::fs::create_dir_all(entry.parent().unwrap())
        .and_then(|()| std::fs::write(&written, text))
        .and_then(|()| std::fs::rename(&written, entry))
        .map_err(|e| format!("{}: {e}", entry.display()))
}

/// What `emit-core --batch` wrote for each file, up to the first it did not report whole.
fn frames(mut text: &str, count: usize) -> Vec<Output> {
    let mut found = Vec::new();
    while found.len() < count {
        let Some((header, rest)) = text.split_once('\n') else { break };
        let Some((status, size)) = header.split_once(' ') else { break };
        let Some((body, after)) = size.parse().ok().and_then(|size| rest.split_at_checked(size)) else { break };
        found.push(match status {
            "ok" => Output { code: 0, stdout: body.to_owned(), stderr: String::new() },
            "error" => Output { code: 1, stdout: String::new(), stderr: body.to_owned() },
            _ => break,
        });
        text = after;
    }
    found
}

/// Main.lean labels each file in order. Accept only complete, unambiguous frames.
fn split_verdicts(output: &str, paths: &[PathBuf]) -> Option<Vec<String>> {
    let mut groups: Vec<String> = Vec::new();
    for line in output.split_inclusive('\n') {
        let text = line.strip_suffix('\n')?;
        if let Some(path) = text.strip_prefix("== ") {
            if Path::new(path) != paths.get(groups.len())? {
                return None;
            }
            groups.push(String::new());
        } else if VERDICT.is_match(text) {
            groups.last_mut()?.push_str(line);
        } else {
            return None;
        }
    }
    (groups.len() == paths.len() && groups.iter().all(|group| !group.is_empty())).then_some(groups)
}

/// The kind of a compiler refusal that is not about loans.
fn not_loans(message: &str) -> Option<&'static str> {
    NOT_LOANS.iter().find(|(pattern, _)| pattern.is_match(message)).map(|(_, kind)| *kind)
}

/// For each function of a core text, the kinds of operation it calls that `emit-core` declared
/// with a signature of its own making, and that give something made from what they are given: a
/// part lent, a value kept or taken out. A callee the program declares is an `extern` too, with
/// parameters `x0`, `x1`, ... and the signature the compiler reads; a helper with a body
/// (`grow-*`) is checked by the model; an operation that gives a number borrows nothing. None of
/// those is counted.
fn assumed_operations(core: &str) -> HashMap<&str, Vec<String>> {
    static HEAD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\((extern|fn) (\S+)").unwrap());
    static CALL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\(call (\S+?)[ )]").unwrap());
    static KIND: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[~#@.-]?\d+$").unwrap());
    let (mut made, mut functions) = (HashMap::new(), Vec::new());
    let mut lines = core.lines().peekable();
    while let Some(line) = lines.next() {
        let Some(head) = HEAD.captures(line) else { continue };
        let name = head.get(2).unwrap().as_str().trim_end_matches(')');
        if &head[1] == "extern" {
            let callee = line.contains("(params (x0 ") || line.contains("(params )");
            if !callee && !line.contains("(params)") && !line.trim_end().ends_with("(result int))") {
                made.insert(name, KIND.replace(name, "").into_owned());
            }
        } else {
            // A function's text runs to the next form that begins a line.
            let mut body = vec![line];
            while let Some(next) = lines.peek().filter(|next| !next.starts_with('(') && !next.starts_with(";;")) {
                body.push(next);
                lines.next();
            }
            functions.push((name, body));
        }
    }
    functions
        .into_iter()
        .map(|(name, body)| {
            let mut kinds: Vec<String> = body.iter().flat_map(|line| CALL.captures_iter(line)).filter_map(|call| made.get(call.get(1).unwrap().as_str()).cloned()).collect();
            kinds.sort();
            kinds.dedup();
            (name, kinds)
        })
        .collect()
}

fn reported_functions(emitted: Option<&Output>) -> (Vec<Row>, Vec<Core>) {
    let Some(emitted) = emitted else { return (vec![Row::new("-", "outside: emit-core timed out", "")], Vec::new()) };
    if emitted.code != 0 {
        return (vec![Row::new("-", "outside: program not read", emitted.stderr.trim().lines().next().unwrap_or_default())], Vec::new());
    }
    let (mut rows, mut cores) = (Vec::new(), Vec::<Core>::new());
    for m in emitted.stdout.lines().filter_map(|line| FUNCTION.captures(line)) {
        let text = |i| m.get(i).map_or("", |m| m.as_str());
        let (function, what, compiler, message) = (text(1), text(3), text(5), text(6));
        if matches!(compiler, "unchecked" | "refused-before-bodies") {
            rows.push(Row::new(function, NOT_CHECKED, message));
        } else if text(2) == "outside" {
            let row = Row::new(function, format!("outside: {}", what.replace('-', " ")), text(4));
            rows.push(if compiler == "refused" { row.refused(message) } else { row });
        } else {
            let core = Core { core: what.to_owned(), function: function.to_owned(), accepted: compiler == "accepted", message: message.to_owned() };
            match cores.iter_mut().find(|c| c.core == what) {
                Some(earlier) => *earlier = core,
                None => cores.push(core),
            }
        }
    }
    (rows, cores)
}

fn verdicts(mut rows: Vec<Row>, cores: &[Core], checked: &Output, assumed: &HashMap<&str, Vec<String>>) -> Vec<Row> {
    // The reason of each refusal, or `None` for a function the model accepts.
    let verdicts: HashMap<&str, Option<&str>> = checked.stdout.lines().filter_map(|line| VERDICT.captures(line)).map(|m| (m.get(1).unwrap().as_str(), m.get(3).map(|m| m.as_str()))).collect();
    if checked.code != 0 || verdicts.is_empty() {
        let all = checked.stdout.clone() + &checked.stderr;
        let error = all.trim().lines().next().unwrap_or("no verdicts");
        rows.extend(cores.iter().map(|core| Row::new(&core.function, EMIT_ERROR, error)));
        return rows;
    }
    for core in cores {
        let (category, detail) = match (core.accepted, verdicts.get(core.core.as_str())) {
            (_, None) => (EMIT_ERROR.to_owned(), "no verdict from the model"),
            (true, Some(None)) => (AGREE_ACCEPT.to_owned(), ""),
            (false, Some(Some(_))) => (AGREE_REFUSE.to_owned(), ""),
            (true, Some(Some(reason))) => (COMPILER_ACCEPTS.to_owned(), *reason),
            (false, Some(None)) => match not_loans(&core.message) {
                Some(kind) => (format!("outside: compiler refusal not about loans ({kind})"), core.message.as_str()),
                None => (COMPILER_REFUSES.to_owned(), core.message.as_str()),
            },
        };
        let mut row = Row::new(&core.function, category, detail);
        if !core.accepted {
            row = row.refused(&core.message);
        }
        row.assumed = assumed.get(core.core.as_str()).cloned().unwrap_or_default();
        rows.push(row);
    }
    // A function `emit-core` wrote of its own (`Emitter::grower`) is called by its signature, so a
    // body the model refuses would leave the callers' verdicts standing on nothing.
    for (name, reason) in &verdicts {
        if let Some(reason) = reason && !cores.iter().any(|core| core.core == *name) {
            rows.push(Row::new(name, EMIT_ERROR, &format!("a function the emitter wrote is refused: {reason}")));
        }
    }
    rows
}

/// Counts by name, in the order the names were first met.
#[derive(Default)]
pub struct Counts(Vec<(String, usize)>);

impl Counts {
    pub fn add(&mut self, name: &str) {
        match self.0.iter_mut().find(|(n, _)| n == name) {
            Some((_, count)) => *count += 1,
            None => self.0.push((name.to_owned(), 1)),
        }
    }

    pub fn get(&self, name: &str) -> usize {
        self.0.iter().find(|(n, _)| n == name).map_or(0, |(_, count)| *count)
    }

    pub fn most_common(&self) -> Vec<(&str, usize)> {
        let mut all: Vec<_> = self.0.iter().map(|(name, count)| (name.as_str(), *count)).collect();
        all.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
        all
    }

    /// The summary of a comparison, under a line that begins with `what` was compared.
    pub fn print(&self, what: &str) {
        let outside = |name: &str| name.starts_with("outside");
        let total: usize = self.0.iter().map(|(_, count)| count).sum();
        let inside: usize = self.0.iter().filter(|(name, _)| !outside(name) && name != NOT_CHECKED).map(|(_, count)| count).sum();
        println!("{what}, {total} functions: {inside} inside the model ({:.1}%)", 100.0 * inside as f64 / total.max(1) as f64);
        for category in [AGREE_ACCEPT, AGREE_REFUSE, COMPILER_ACCEPTS, COMPILER_REFUSES, EMIT_ERROR, NOT_CHECKED] {
            println!("  {category}: {}", self.get(category));
        }
        for (category, count) in self.most_common().into_iter().filter(|(name, _)| outside(name)) {
            println!("  {category}: {count}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn work_is_shared_and_reported_in_order() {
        for count in [0, 1, BATCH, 2 * BATCH + 1] {
            assert_eq!(parallel(count, 3, Ok).unwrap(), (0..count).collect::<Vec<_>>());
        }
        assert_eq!(parallel(9, 3, |i| if i == 4 { Err("four".to_owned()) } else { Ok(i) }), Err("four".to_owned()));
    }

    #[test]
    fn a_batch_is_read_only_while_its_frames_are_whole() {
        let one = "ok 5\nfirsterror 3\nbad";
        let outputs = [Output { code: 0, stdout: "first".into(), stderr: String::new() }, Output { code: 1, stdout: String::new(), stderr: "bad".into() }];
        assert_eq!(frames(one, 2), outputs);
        for cut in ["ok 5\nfirsterror 4\nbad", "ok 5\nfirst", "ok 5\nfirstok\n", "ok 5\nfirstwhat 3\nbad"] {
            assert_eq!(frames(cut, 2), outputs[..1], "{cut}");
        }
    }

    #[test]
    fn an_operation_is_assumed_when_the_emitter_declared_it_and_it_holds_a_reference() {
        let core = "\
;; function main core=main compiler=accepted
(extern Vec.close<U64> (params (x0 Vec<U64>)) (result int))
(extern first<&U64> (lt a) (params (x0 (& a int))) (result (& a int)))
(extern op-binary (params (x int) (y int)) (result int))
(extern slice-len (lt a) (params (s (& a int))) (result int))
(extern text-literal (params) (result (& static int)))
(extern lend-element~1 (lt s a) (outlives (a s)) (params (p (&mut s (Arr a))) (i int)) (result (&mut s int)))
(extern store (lt a) (params (x (Held a))) (result (& static (Held a))))
(fn grow-put (lt a) (params (x (Slot a))) (result (Slot a)) (locals ) (body (return (move x))))
(fn main (params (c int)) (result int) (locals (t (& a int)))
  (body (let t (call first<&U64> (copy t))) (let n (call op-binary 1 2))
    (let s (call grow-put (move s))) (let e (call lend-element~1 (move r) 0)) (let h (call store (move v)))
    (let k (call slice-len (copy t))) (let w (call text-literal))))
(fn other (params) (result int) (locals) (body (let n (call op-binary 1 2)) (let c (call Vec.close<U64> (move v)))))
";
        let assumed = assumed_operations(core);
        assert_eq!(assumed["main"], ["lend-element", "store"]);
        assert!(assumed["other"].is_empty() && assumed["grow-put"].is_empty());
    }

    #[test]
    fn a_refusal_outside_the_model_keeps_whether_it_is_about_loans() {
        let emitted = Output {
            code: 0,
            stdout: "\
;; function a outside=method (x.f) compiler=refused W0401 this value is lent: a reference into it is still in use
;; function b outside=method (x.f) compiler=refused W0101 type mismatch
;; function c outside=method (x.f) compiler=accepted
"
            .into(),
            stderr: String::new(),
        };
        let (rows, cores) = reported_functions(Some(&emitted));
        assert!(cores.is_empty());
        assert_eq!(rows.iter().map(|row| (row.refused, row.not_loans)).collect::<Vec<_>>(), [(true, false), (true, true), (false, false)]);
        assert!(rows.iter().all(|row| row.category == "outside: method"));
    }

    #[test]
    fn frames_must_match_the_files_in_order() {
        let paths = [PathBuf::from("a file"), PathBuf::from("second")];
        let (one, two) = ("f: accepted\n", "f: refused: borrowed\n");
        let (left, right) = (format!("== a file\n{one}"), format!("== second\n{two}"));
        assert_eq!(split_verdicts(&format!("{left}{right}"), &paths), Some(vec![one.to_owned(), two.to_owned()]));
        for bad in [
            left.clone(),
            format!("{left}{left}"),
            format!("{right}{left}"),
            format!("{left}{right}{left}"),
            format!("{left}== second\n"),
            format!("{left}{}", right.trim_end()),
            format!("{left}{right}unexpected\n"),
        ] {
            assert_eq!(split_verdicts(&bad, &paths), None, "{bad:?}");
        }
    }

    /// A checker that says what it was run with, accepts each file by its content, and fails a
    /// batch when its first file says so.
    #[cfg(unix)]
    fn checker(directory: &Path, batch: &str) -> Comparer {
        use std::os::unix::fs::PermissionsExt;
        let path = directory.join("checker");
        let log = directory.join("log");
        std::fs::write(&path, format!("#!/bin/sh\necho $# >> '{}'\nif [ $# -gt 1 ]; then {batch}\nfi\nfor f do [ $# -eq 1 ] || echo \"== $f\"; echo \"$(cat \"$f\"): accepted\"; done\n", log.display())).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        Comparer::new(PathBuf::new(), path, Some(directory.join("cache"))).unwrap()
    }

    #[cfg(unix)]
    #[test]
    fn a_batch_that_fails_is_checked_file_by_file() {
        for bad in ["exit 1", "echo warning >&2", "exit 0"] {
            let directory = Scratch::new("loans-test").unwrap();
            let comparer = checker(directory.path(), bad);
            let checked = comparer.check(&["f", "g"]).unwrap();
            assert_eq!(checked.iter().map(|o| o.stdout.as_str()).collect::<Vec<_>>(), ["f: accepted\n", "g: accepted\n"]);
            assert_eq!(std::fs::read_to_string(directory.path().join("log")).unwrap(), "2\n1\n1\n", "{bad}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn only_what_the_cache_does_not_hold_is_checked() {
        let directory = Scratch::new("loans-test").unwrap();
        let comparer = checker(directory.path(), ":");
        let names = |cores: &[&str]| comparer.check(cores).unwrap().into_iter().map(|o| o.stdout).collect::<String>();
        assert_eq!(names(&["b"]), "b: accepted\n");
        for _ in 0..2 {
            assert_eq!(names(&["a", "b", "c"]), "a: accepted\nb: accepted\nc: accepted\n");
        }
        assert_eq!(std::fs::read_to_string(directory.path().join("log")).unwrap(), "1\n2\n");
    }
}
