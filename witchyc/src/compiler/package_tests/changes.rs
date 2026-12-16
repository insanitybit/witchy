//! Which package tests can be skipped: those that passed before with the same code and inputs.
//!
//! A case's key covers what its result is a function of: every function instance it can reach
//! after generics, trait methods and closures are resolved, the layouts those use, the values
//! and files it is given, and the compiler with its options. Nothing in a key is a position: a
//! function or a type is named by the order the walk reaches it in, so code the case does not
//! reach can change, move or go away. Randomness, thread order and addresses are not inputs: a
//! test that takes them claims to pass whatever they are.
//!
//! The walk reads the plan native code generation reads (`instances::Plan`), where one function
//! reaches another only through a call's `instance`. A form it does not know makes the case run.
use super::{Case, NativeTestChanges, RunCase, TestDirectory, proof_digest};
use crate::compiler::{
    instances::Plan,
    logical_body::{Stmt, Ty},
};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fmt::Write as _,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ChangeMode {
    /// Skip a case whose key has passed.
    Skip,
    /// Say why each case would run, and run them all.
    Explain,
    /// Run them all.
    Fresh,
}

const HEADER: &str = "witchy-test-results 1";
/// Passing keys kept for each case, so a branch switched back to is still known.
const KEPT: usize = 8;
const MAX_RESULTS: u64 = 64 * 1024 * 1024;
const MAX_FILES: usize = 10_000;
const MAX_BYTES: u64 = 256 * 1024 * 1024;

fn digest(bytes: &[u8]) -> Result<String, String> {
    proof_digest::bytes(bytes).map_err(|error| error.to_string())
}

/// One case's dependencies, by the parts an explanation names.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(super) struct Key {
    whole: String,
    environment: String,
    inputs: String,
    /// The functions and types it reaches, as they are shown, with a digest of each.
    parts: BTreeMap<String, String>,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Space { Aggregate, Sum, Slice, Element }

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Reference { Function(usize), Type(Space, usize) }

/// A function body or type layout as text with a hole for each reference, and the references.
struct Node { text: String, references: Vec<Reference> }

/// Debug text of checked code with every function and type number taken out.
fn node(text: &str, sites: &BTreeSet<u64>) -> Option<Node> {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut references = Vec::new();
    let (mut at, mut kept) = (0, 0);
    let number = |from: usize| {
        let end = from + bytes[from..].iter().take_while(|b| b.is_ascii_digit()).count();
        Some((text[from..end].parse::<u64>().ok()?, end))
    };
    // The end of the first argument of a form such as `BoxOp(Name { .. }, 4, [..])`.
    let second = |from: usize| {
        let mut depth = 0usize;
        for (i, byte) in bytes.iter().enumerate().skip(from) {
            match byte {
                b'(' | b'{' | b'[' => depth += 1,
                b')' | b'}' | b']' => depth = depth.checked_sub(1)?,
                b',' if depth == 0 => return Some(i + 2),
                _ => {}
            }
        }
        None
    };
    while at < bytes.len() {
        if bytes[at] == b'"' {
            // A quoted text is data, whatever it spells.
            at += 1;
            while *bytes.get(at)? != b'"' { at += if bytes[at] == b'\\' { 2 } else { 1 }; }
            at += 1;
            continue;
        }
        if !bytes[at].is_ascii_alphabetic() && bytes[at] != b'_' { at += 1; continue; }
        let end = at + bytes[at..].iter().take_while(|b| b.is_ascii_alphanumeric() || **b == b'_').count();
        let word = &text[at..end];
        let opens = bytes.get(end) == Some(&b'(');
        let digit = |i: usize| bytes.get(i).is_some_and(u8::is_ascii_digit);
        let found = match word {
            "Aggregate" | "Sum" | "Slice" | "Allocation" | "OwnedBox" if opens && digit(end + 1) => {
                let space = match word { "Aggregate" => Space::Aggregate, "Sum" => Space::Sum, "Slice" => Space::Slice, _ => Space::Element };
                Some((end + 1, Some(space)))
            }
            "Pointer" | "Token" | "BoxOp" if opens => {
                let from = second(end + 1)?;
                if !digit(from) { return None; }
                Some((from, Some(Space::Element)))
            }
            "type_id" | "buffer" if text[end..].starts_with(": ") && digit(end + 2) => Some((end + 2, Some(Space::Element))),
            // What a call reaches is its instance. The definition it was written against is a position.
            "FunctionId" if opens => Some((end + 1, None)),
            "instance" if text[end..].starts_with(": ") => {
                let from = end + ": Some(".len();
                if !text[end..].starts_with(": Some(") || !digit(from) { return None; }
                let (id, after) = number(from)?;
                out.push_str(&text[kept..from]);
                out.push('#');
                references.push(Reference::Function(id as usize));
                (at, kept) = (after, after);
                continue;
            }
            // Where an assertion is written, which every edit above it moves.
            "U64" if opens && digit(end + 1) && sites.contains(&number(end + 1)?.0) => Some((end + 1, None)),
            // An unspecialized parameter or a C function has contents this walk cannot read.
            "Param" | "Foreign" if opens || text[end..].starts_with(" {") => return None,
            _ => None,
        };
        let Some((from, space)) = found else { at = end; continue };
        let (id, after) = number(from)?;
        out.push_str(&text[kept..from]);
        out.push('#');
        if let Some(space) = space { references.push(Reference::Type(space, id as usize)); }
        // A box operation's later operands are still to be read: continue past the number only.
        (at, kept) = (after, after);
    }
    out.push_str(&text[kept..]);
    Some(Node { text: out, references })
}

/// The statements without what only a refusal or a proof reads: source places and invariants.
fn plain(body: &mut [Stmt]) {
    for statement in body {
        match statement {
            Stmt::Return(_, _, at) => *at = None,
            Stmt::If(_, yes, no) => { plain(yes); plain(no); }
            Stmt::While(_, body, invariants) => { plain(body); *invariants = Default::default(); }
            Stmt::Match { arms, .. } => for arm in arms { plain(&mut arm.body); },
            Stmt::Trap(site) => site.span = 0..0,
            Stmt::Set(..) | Stmt::StorePlace(..) | Stmt::Eval(_) | Stmt::Expire(_)
            | Stmt::Replace(..) | Stmt::Break | Stmt::Continue => {}
        }
    }
}

/// A name without the numbers of the file and place it was written at.
fn unplaced(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut numbered = false;
    for c in name.chars() {
        if numbered && c.is_ascii_digit() { continue; }
        numbered = matches!(c, '@' | '#');
        out.push(c);
    }
    out
}

struct Graph<'a> {
    plan: &'a Plan,
    sites: BTreeSet<u64>,
    nodes: HashMap<Reference, Option<(String, Vec<Reference>)>>,
}

impl Graph<'_> {
    /// A node's digest without its references, and the references in order.
    fn read(&mut self, reference: Reference) -> Result<Option<(String, Vec<Reference>)>, String> {
        if let Some(found) = self.nodes.get(&reference) { return Ok(found.clone()); }
        let read = match self.describe(reference) {
            Some(Node { text, references }) => Some((digest(text.as_bytes())?, references)),
            None => None,
        };
        self.nodes.insert(reference, read.clone());
        Ok(read)
    }

    fn describe(&self, reference: Reference) -> Option<Node> {
        let types = &self.plan.types;
        let mut text = String::new();
        match reference {
            Reference::Function(id) => {
                let f = &self.plan.instances.get(id)?.function;
                let mut body = f.body.clone();
                plain(&mut body);
                write!(text, "{:?} {:?} {:?} {:?} {:?} {} {}", f.params, f.result, f.addressed, f.steps, f.overwrites, f.suspends, f.nopanic.is_some()).ok()?;
                for local in &f.locals { write!(text, " {}:{:?}:{}", local.id, local.ty, local.mutable).ok()?; }
                write!(text, " {body:?}").ok()?;
            }
            Reference::Type(Space::Aggregate, id) => {
                let ty = Ty::Aggregate(u32::try_from(id).ok()?);
                let layout = types.get(ty)?;
                let grantable = types.nominal(ty).is_some_and(|name| types.grantable.contains(name));
                let kind = match &layout.kind {
                    crate::compiler::semantic_types::Kind::Record(name) => format!("{:?}", unplaced(name)),
                    array => format!("{array:?}"),
                };
                write!(text, "{kind} {:?} {:?} {grantable}", layout.fields, types.properties(ty)).ok()?;
            }
            Reference::Type(Space::Sum, id) => {
                let ty = Ty::Sum(u32::try_from(id).ok()?);
                let layout = types.sum(ty)?;
                let name = types.nominal(ty).map(unplaced);
                write!(text, "{name:?} {:?} {:?} {:?}", layout.names, layout.arms, types.properties(ty)).ok()?;
            }
            Reference::Type(Space::Slice, id) => write!(text, "{}", types.slice_layout(id)?).ok()?,
            Reference::Type(Space::Element, id) => {
                let layout = types.element_layouts().get(id)?;
                write!(text, "{:?} {}", layout.element, layout.direct).ok()?;
            }
        }
        node(&text, &self.sites)
    }

    /// How an explanation names a node, when it is one an author would know.
    fn shown(&self, reference: Reference) -> Option<String> {
        match reference {
            Reference::Function(id) => {
                let instance = self.plan.instances.get(id)?;
                if instance.function.name.starts_with("#test") { return Some("the test".into()); }
                let name = unplaced(&self.plan.instance_name(instance)).replace("Closure#", "a closure");
                Some(if name.starts_with("a closure") { "a closure".into() } else { name })
            }
            Reference::Type(Space::Aggregate, id) => self.named(Ty::Aggregate(id as u32)),
            Reference::Type(Space::Sum, id) => self.named(Ty::Sum(id as u32)),
            Reference::Type(..) => None,
        }
    }
    fn named(&self, ty: Ty) -> Option<String> {
        let name = self.plan.types.nominal(ty)?.split(['@', '#']).next()?;
        (!name.is_empty() && name != "Closure").then(|| format!("type {name}"))
    }

    /// Everything reached from `roots`, or none when some of it cannot be read.
    fn walk(&mut self, roots: &[Reference]) -> Result<Option<(String, BTreeMap<String, String>)>, String> {
        let mut order: HashMap<Reference, usize> = HashMap::new();
        let mut queue = Vec::new();
        let mut number = |reference: Reference, queue: &mut Vec<Reference>| *order.entry(reference).or_insert_with(|| {
            queue.push(reference);
            queue.len() - 1
        });
        let mut whole = String::new();
        for root in roots { write!(whole, "{} ", number(*root, &mut queue)).unwrap(); }
        let mut parts: BTreeMap<String, String> = BTreeMap::new();
        let mut at = 0;
        while at < queue.len() {
            let Some((text, references)) = self.read(queue[at])? else { return Ok(None) };
            write!(whole, "\n{text}").unwrap();
            let mut own = text;
            for reference in references {
                write!(whole, " {}", number(reference, &mut queue)).unwrap();
                if let Some(name) = self.shown(reference) { write!(own, " {name}").unwrap(); }
            }
            if let Some(name) = self.shown(queue[at]) {
                // Several instances can be shown alike, as closures are: one digest for all.
                let part = parts.entry(name).or_default();
                *part = digest(format!("{part} {own}").as_bytes())?[..16].to_owned();
            }
            at += 1;
        }
        Ok(Some((whole, parts)))
    }
}

/// The instances a piece of checked code calls, in order.
fn calls(body: &[Stmt]) -> Option<Vec<Reference>> {
    let found = node(&format!("{body:?}"), &BTreeSet::new())?;
    Some(found.references.into_iter().filter(|r| matches!(r, Reference::Function(_))).collect())
}

pub(super) struct Changes<'a> {
    path: &'a Path,
    pub mode: ChangeMode,
    environment: String,
    /// For each case, its passing keys, the last one first.
    passed: BTreeMap<String, Vec<Key>>,
}

impl<'a> Changes<'a> {
    pub fn read(options: NativeTestChanges<'a>, case_deadline: u32) -> Result<Self, String> {
        let mut environment = format!("{HEADER} {} {case_deadline} {}", std::env::consts::ARCH, crate::parser::debug_build());
        let compiler = std::env::current_exe().and_then(|path| proof_digest::file(&path)).map_err(|error| format!("cannot identify the compiler: {error}"))?;
        write!(environment, " {} {compiler}", std::env::consts::OS).unwrap();
        // Development switches of the native backend, which change the code it emits.
        let switches: BTreeMap<_, _> = std::env::vars_os().filter(|(name, _)| name.to_string_lossy().starts_with("WITCHY_NATIVE")).collect();
        write!(environment, " {switches:?}").unwrap();
        // A results file that cannot be read only makes cases run.
        let passed = std::fs::metadata(options.results).ok().filter(|file| file.is_file() && file.len() <= MAX_RESULTS)
            .and_then(|_| std::fs::read_to_string(options.results).ok()).and_then(|text| parse(&text)).unwrap_or_default();
        Ok(Self { path: options.results, mode: options.mode, environment: digest(environment.as_bytes())?, passed })
    }

    /// Each selected case's key, or why it always runs. `main` is the adapter's entry, with
    /// one branch for each case in order.
    pub fn keys(&self, plan: &Plan, sites: &BTreeSet<u64>, cases: &[&Case], runs: &[&RunCase], inputs: &[Option<&[u8]>]) -> Result<Vec<Result<Key, String>>, String> {
        const UNREAD: &str = "its dependencies cannot be read";
        let branches: Vec<_> = plan.instances[plan.main as usize].function.body.iter()
            .filter_map(|statement| if let Stmt::If(_, yes, _) = statement { Some(yes) } else { None }).collect();
        let mut graph = Graph { plan, sites: sites.clone(), nodes: HashMap::new() };
        let mut keys = Vec::with_capacity(cases.len());
        for (at, case) in cases.iter().enumerate() {
            if !runs[at].enabled { keys.push(Err(String::new())); continue; }
            if case.always { keys.push(Err("it is declared `always test fn`".into())); continue; }
            let roots = (branches.len() == cases.len()).then(|| calls(branches[at])).flatten()
                // The branch is this case's when it calls it.
                .filter(|roots| roots.iter().any(|root| matches!(root, Reference::Function(id) if plan.instances[*id].function.name == case.entry)));
            let Some(roots) = roots else { keys.push(Err(UNREAD.into())); continue };
            let Some((code, parts)) = graph.walk(&roots)? else { keys.push(Err(UNREAD.into())); continue };
            let inputs = match fingerprint(case, runs[at], inputs[at].unwrap_or_default()) {
                Ok(text) => digest(text.as_bytes())?,
                Err(why) => { keys.push(Err(why)); continue; }
            };
            let whole = digest(format!("{} {inputs} {code}", self.environment).as_bytes())?;
            keys.push(Ok(Key { whole, environment: self.environment.clone(), inputs, parts }));
        }
        Ok(keys)
    }

    pub fn has_passed(&self, case: &str, key: &Key) -> bool {
        self.passed.get(case).is_some_and(|keys| keys.iter().any(|passed| passed.whole == key.whole))
    }

    /// Why a case runs, or that it would not.
    pub fn explain(&self, case: &str, key: &Result<Key, String>) -> String {
        let key = match key { Ok(key) => key, Err(why) => return format!("run {case}: {why}") };
        if self.has_passed(case, key) { return format!("unchanged {case}"); }
        let Some(last) = self.passed.get(case).and_then(|keys| keys.first()) else {
            return format!("run {case}: it has not passed before");
        };
        let mut why = Vec::new();
        if last.environment != key.environment { why.push("the compiler or its options changed".to_owned()); }
        if last.inputs != key.inputs { why.push("its inputs changed".to_owned()); }
        let names: BTreeSet<_> = last.parts.keys().chain(key.parts.keys()).collect();
        let changed: Vec<_> = names.into_iter().filter(|name| last.parts.get(*name) != key.parts.get(*name)).collect();
        if !changed.is_empty() {
            let shown = changed.iter().take(5).map(|name| if matches!(name.as_str(), "the test" | "a closure") { name.to_string() } else { format!("`{name}`") }).collect::<Vec<_>>().join(", ");
            let more = changed.len().saturating_sub(5);
            why.push(if more == 0 { format!("{shown} changed") } else { format!("{shown} and {more} more changed") });
        }
        if why.is_empty() { why.push("what it reaches changed".into()); }
        format!("run {case}: {}", why.join("; "))
    }

    /// A result to keep: a pass is put first, and a failure is forgotten so the case runs again.
    pub fn record(&mut self, case: &str, key: &Key, passed: bool) {
        let keys = self.passed.entry(case.to_owned()).or_default();
        keys.retain(|old| old.whole != key.whole);
        if passed { keys.insert(0, key.clone()); keys.truncate(KEPT); }
        if keys.is_empty() { self.passed.remove(case); }
    }

    /// Replace the results file. Results are only ever a saving, so a failure is not an error.
    pub fn write(&self) {
        let Some(parent) = self.path.parent() else { return };
        let mut text = format!("{HEADER}\n");
        for (case, keys) in &self.passed {
            for key in keys {
                write!(text, "{case}\t{}\t{}\t{}", key.whole, key.environment, key.inputs).unwrap();
                for (name, digest) in &key.parts { write!(text, "\t{digest} {name}").unwrap(); }
                text.push('\n');
            }
        }
        if text.len() as u64 > MAX_RESULTS { return; }
        let staged = parent.join(format!(".test-results-{}", std::process::id()));
        let _ = std::fs::create_dir(parent);
        if std::fs::write(&staged, text).and_then(|()| std::fs::rename(&staged, self.path)).is_err() {
            let _ = std::fs::remove_file(&staged);
        }
    }
}

fn parse(text: &str) -> Option<BTreeMap<String, Vec<Key>>> {
    let mut lines = text.lines();
    if lines.next()? != HEADER { return None; }
    let mut passed: BTreeMap<String, Vec<Key>> = BTreeMap::new();
    for line in lines {
        let mut fields = line.split('\t').map(str::to_owned);
        let (case, whole, environment, inputs) = (fields.next()?, fields.next()?, fields.next()?, fields.next()?);
        let parts = fields.map(|part| part.split_once(' ').map(|(digest, name)| (name.to_owned(), digest.to_owned()))).collect::<Option<_>>()?;
        passed.entry(case).or_default().push(Key { whole, environment, inputs, parts });
    }
    Some(passed)
}

/// What the runner gives a case, or why the case always runs. The case's own number, the
/// first byte of its input, is a position.
pub(super) fn fingerprint(case: &Case, run: &RunCase, input: &[u8]) -> Result<String, String> {
    let mut text = format!("{:?} {:?}", run.clock, input.get(1..).unwrap_or_default());
    for (name, slot) in &case.slots { write!(text, " {name:?}:{}", slot.label()).unwrap(); }
    for field in &case.fields { write!(text, " {:?}", (&field.name, &field.argument, &field.mutable_local)).unwrap(); }
    if let Some(opening) = &case.opening { write!(text, " {:?}", opening.bindings).unwrap(); }
    for directory in &run.directories {
        match directory {
            TestDirectory::Fixture { name, bytes } => write!(text, " {name:?} {}", digest(bytes)?).unwrap(),
            TestDirectory::Explicit { writes: true, .. } => return Err("it writes to a directory you gave it".into()),
            TestDirectory::Explicit { .. } => {}
        }
    }
    let trees = run.trees.as_ref().ok_or("the directory you gave it cannot be read, or is too large, to tell whether it changed")?;
    write!(text, " {trees:?}").unwrap();
    Ok(text)
}

/// The contents of each directory the operator gave a case to read.
pub(super) fn trees(directories: &[TestDirectory]) -> Option<Vec<String>> {
    directories.iter().filter_map(|directory| match directory {
        TestDirectory::Explicit { path, writes: false } => Some(tree(path)),
        _ => None,
    }).collect()
}

/// The names, modes and contents under a directory. A link is its text: a case never follows one.
fn tree(root: &Path) -> Option<String> {
    use std::os::unix::fs::PermissionsExt;
    let mut text = String::new();
    let (mut files, mut bytes) = (0, 0);
    let mut todo: Vec<PathBuf> = vec![root.to_owned()];
    while let Some(directory) = todo.pop() {
        let mut entries = std::fs::read_dir(&directory).ok()?.map(|entry| entry.map(|e| e.path())).collect::<Result<Vec<_>, _>>().ok()?;
        entries.sort();
        for path in entries {
            let data = std::fs::symlink_metadata(&path).ok()?;
            files += 1;
            if files > MAX_FILES { return None; }
            write!(text, "{:?} {:o} ", path.strip_prefix(root).ok()?, data.permissions().mode()).unwrap();
            if data.is_dir() {
                todo.push(path);
            } else if data.is_file() {
                bytes += data.len();
                if bytes > MAX_BYTES { return None; }
                text.push_str(&proof_digest::file(&path).ok()?);
            } else if data.is_symlink() {
                write!(text, "{:?}", std::fs::read_link(&path).ok()?).unwrap();
            } else {
                return None;
            }
            text.push('\n');
        }
    }
    digest(text.as_bytes()).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_that_name_functions_and_types_are_references() {
        let sites = BTreeSet::from([77]);
        let read = |text: &str| node(text, &sites).map(|n| (n.text, n.references.len()));
        let same = |a: &str, b: &str| assert_eq!(read(a), read(b));
        same("Aggregate(3) Sum(4)", "Aggregate(5) Sum(6)");
        same("Pointer(Const, 3)", "Pointer(Const, 9)");
        same("Token(Range, 3)", "Token(Range, 9)");
        same("BoxOp(TryGrow, 3, [U64(1)])", "BoxOp(TryGrow, 9, [U64(1)])");
        same("type_id: 3 }, buffer: 4", "type_id: 5 }, buffer: 6");
        same("definition: FunctionId(3), instance: Some(4), args", "definition: FunctionId(5), instance: Some(6), args");
        assert_eq!(read("U64(77)").unwrap().0, "U64(#)");
        // Values, and text that only looks like a reference, stay as they are.
        for text in ["U64(78)", "StaticStr(\"Aggregate(3) \\\" Sum(4)\")", "Aggregate([])", "Field { ordinal: 3 }"] {
            assert_eq!(read(text).unwrap(), (text.to_owned(), 0));
        }
        assert_eq!(read("Aggregate(3) Pointer(Mut, 4) instance: Some(5)").unwrap().1, 3);
        // What cannot be followed makes the case run.
        for text in ["instance: None", "Foreign(\"f\", [])", "Param { owner: FunctionId(0), index: 1 }"] {
            assert!(read(text).is_none(), "{text}");
        }
    }

    #[test]
    fn a_failure_forgets_its_key_and_results_survive_a_round_trip() {
        let key = |whole: &str| Key { whole: whole.into(), environment: "e".into(), inputs: "i".into(), parts: BTreeMap::from([("Vec.push<U64, Bool>".into(), "d".into())]) };
        let mut changes = Changes { path: Path::new("/nowhere/results"), mode: ChangeMode::Skip, environment: "e".into(), passed: BTreeMap::new() };
        for i in 0..KEPT + 2 { changes.record("a", &key(&i.to_string()), true); }
        assert_eq!(changes.passed["a"].len(), KEPT);
        assert!(changes.has_passed("a", &key("9")) && !changes.has_passed("a", &key("0")) && !changes.has_passed("b", &key("9")));
        changes.record("a", &key("9"), false);
        assert!(!changes.has_passed("a", &key("9")));
        let line = format!("{HEADER}\na\tw\te\ti\td Vec.push<U64, Bool>\n");
        assert_eq!(parse(&line).unwrap()["a"], [key("w")]);
        assert!(parse("something else\n").is_none() && parse(&format!("{HEADER}\ntorn\n")).is_none());
    }
}
