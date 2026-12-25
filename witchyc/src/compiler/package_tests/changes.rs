//! Which package tests can be skipped: those that passed before with the same code and inputs.
//!
//! A case's key covers what its result is a function of: every function instance it can reach
//! after generics, trait methods and closures are resolved, the layouts those use, the values
//! and files it is given, and the compiler with its options. Nothing in a key is a position: a
//! function or a type is named by what it is, so code the case does not
//! reach can change, move or go away. Randomness, thread order and addresses are not inputs: a
//! test that takes them claims to pass whatever they are.
//!
//! Each function and type has one hash, made of its own text and the hashes of what it refers to,
//! so the cases of a suite share the work: the cost is the code's size, not its size for each
//! case. Functions or types that refer to each other have no first one. Each of those is hashed
//! by walking its group from itself, with the group's members named by the order of that walk.
//!
//! This reads the plan native code generation reads (`instances::Plan`), where one function
//! reaches another only through a call's `instance`. A form it does not know makes the case run.
use super::{Case, NativeTestChanges, RunCase, TestDirectory, proof_digest};
use crate::compiler::{
    build_identity::build_identity,
    instances::Plan,
    logical_body::{Stmt, Ty},
};
use std::{
    cell::RefCell,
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

const HEADER: &str = "witchy-test-results 2";
const REACH_HEADER: &str = "witchy-test-reach 1";
/// Passing keys kept for each case, so a branch switched back to is still known.
const KEPT: usize = 8;
/// Runs whose functions are kept for explanations.
const KEPT_TABLES: usize = 8;
const MAX_RESULTS: u64 = 64 * 1024 * 1024;
const MAX_FILES: usize = 10_000;
const MAX_BYTES: u64 = 256 * 1024 * 1024;

/// Development switches of the native backend, which change the code it emits.
pub(super) fn backend_switches() -> BTreeMap<std::ffi::OsString, std::ffi::OsString> {
    std::env::vars_os().filter(|(name, _)| name.to_string_lossy().starts_with("WITCHY_NATIVE")).collect()
}

fn digest(bytes: &[u8]) -> Result<String, String> {
    proof_digest::bytes(bytes).map_err(|error| error.to_string())
}

/// One case's dependencies, by the parts an explanation names.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(super) struct Key {
    whole: String,
    environment: String,
    inputs: String,
}

/// The functions and types of one run's code, so an explanation can name what changed.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
struct Table { nodes: Vec<Shown> }

/// What a node is called, when an author would know it, with a digest of its own text.
#[derive(Clone, PartialEq, Eq, Debug)]
struct Shown { own: String, name: String, references: Vec<usize> }

/// Where a case's last pass starts in a table.
#[derive(Clone, PartialEq, Eq, Debug)]
struct Reach { whole: String, table: usize, roots: Vec<usize> }

impl Key {
    pub fn name(&self) -> &str { &self.whole }
}

impl Table {
    /// Everything reached from `roots`, by the name it is shown as. Several instances can be
    /// shown alike, as closures are: one digest for all.
    fn parts(&self, roots: &[usize]) -> BTreeMap<&str, BTreeSet<&str>> {
        let mut parts: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
        let mut seen = BTreeSet::new();
        let mut todo = roots.to_vec();
        while let Some(at) = todo.pop() {
            let Some(node) = self.nodes.get(at).filter(|_| seen.insert(at)) else { continue };
            if !node.name.is_empty() { parts.entry(&node.name).or_default().insert(&node.own); }
            todo.extend(&node.references);
        }
        parts
    }
}

#[derive(Default)]
struct Explanations { tables: Vec<Table>, cases: BTreeMap<String, Reach> }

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
        if let Some(space) = space {
            // TryAlloc and EmptyAlloc carry the runtime type ID (buffer + 1).
            // Storage and Allocation already carry the element layout index.
            let index = if word == "type_id" { id.checked_sub(1)? } else { id };
            references.push(Reference::Type(space, index as usize));
        }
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
}

impl Graph<'_> {
    fn describe(&self, reference: Reference) -> Option<Node> {
        let types = &self.plan.types;
        let mut text = String::new();
        match reference {
            Reference::Function(id) => {
                let f = &self.plan.instances.get(id)?.function;
                let mut body = f.body.as_ref().clone();
                plain(&mut body);
                write!(text, "{:?} {:?} {:?} {:?} {:?} {} {} {}", f.params, f.result, f.addressed, f.steps, f.overwrites, f.suspends, f.nopanic.is_some(), f.tailrec.is_some()).ok()?;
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

    /// What `roots` reach, with a hash of each root and of each node another group refers to.
    fn hash(&self, roots: impl Iterator<Item = Reference>) -> Result<Hashes, String> {
        let mut found = Hashes::default();
        let mut queue: Vec<Reference> = roots.collect();
        let mut entries: BTreeSet<usize> = BTreeSet::new();
        for root in queue.clone() { entries.insert(found.number(root, &mut Vec::new())); }
        queue = found.order.clone();
        let mut at = 0;
        while at < queue.len() {
            let (own, references) = match self.describe(queue[at]) {
                Some(Node { text, references }) => (Some(digest(text.as_bytes())?), references),
                None => (None, Vec::new()),
            };
            let references = references.into_iter().map(|reference| found.number(reference, &mut queue)).collect();
            found.own.push(own);
            found.references.push(references);
            at += 1;
        }
        let (groups, group_of) = groups(&found.references);
        for (from, references) in found.references.iter().enumerate() {
            entries.extend(references.iter().filter(|to| group_of[**to] != group_of[from]));
        }
        // A group comes after every group it refers to.
        found.whole = vec![None; queue.len()];
        for group in &groups {
            for &member in group.iter().filter(|member| entries.contains(member)) {
                found.whole[member] = found.combine(member, &group_of)?;
            }
        }
        Ok(found)
    }

    /// The names an explanation uses.
    fn table(&self, hashes: &Hashes) -> Result<Table, String> {
        let names: Vec<_> = hashes.order.iter().map(|reference| self.shown(*reference).unwrap_or_default()).collect();
        let nodes = hashes.references.iter().enumerate().map(|(at, references)| {
            let mut own = hashes.own[at].clone().unwrap_or_default();
            for reference in references { write!(own, " {}", names[*reference]).unwrap(); }
            Ok(Shown { own: digest(own.as_bytes())?[..16].to_owned(), name: names[at].clone(), references: references.clone() })
        }).collect::<Result<_, String>>()?;
        Ok(Table { nodes })
    }
}

#[derive(Default)]
struct Hashes {
    numbers: HashMap<Reference, usize>,
    order: Vec<Reference>,
    /// Each node's text without its references, or none when it cannot be read.
    own: Vec<Option<String>>,
    references: Vec<Vec<usize>>,
    whole: Vec<Option<String>>,
}

impl Hashes {
    fn number(&mut self, reference: Reference, queue: &mut Vec<Reference>) -> usize {
        *self.numbers.entry(reference).or_insert_with(|| {
            self.order.push(reference);
            queue.push(reference);
            self.order.len() - 1
        })
    }

    /// `start`'s hash: the members of its group in the order a walk from it reaches them, each
    /// with its text and, for each reference, the member's place or the other node's hash.
    /// None when anything it reaches cannot be read.
    fn combine(&self, start: usize, group_of: &[usize]) -> Result<Option<String>, String> {
        let mut places = HashMap::from([(start, 0)]);
        let mut walk = vec![start];
        let mut text = String::new();
        let mut at = 0;
        while at < walk.len() {
            let member = walk[at];
            let Some(own) = &self.own[member] else { return Ok(None) };
            write!(text, "\n{own}").unwrap();
            for &to in &self.references[member] {
                if group_of[to] != group_of[start] {
                    let Some(whole) = &self.whole[to] else { return Ok(None) };
                    write!(text, " {whole}").unwrap();
                    continue;
                }
                let next = walk.len();
                let place = *places.entry(to).or_insert_with(|| { walk.push(to); next });
                write!(text, " @{place}").unwrap();
            }
            at += 1;
        }
        digest(text.as_bytes()).map(Some)
    }
}

/// The groups of nodes that reach each other, each after the groups it refers to, and the group
/// each node is in (Tarjan 1972, without recursion).
fn groups(references: &[Vec<usize>]) -> (Vec<Vec<usize>>, Vec<usize>) {
    const NEW: usize = usize::MAX;
    let count = references.len();
    let (mut index, mut low, mut group_of) = (vec![NEW; count], vec![NEW; count], vec![NEW; count]);
    let (mut groups, mut open, mut next) = (Vec::new(), Vec::new(), 0);
    for root in 0..count {
        if index[root] != NEW { continue; }
        let mut path = vec![(root, 0)];
        while let Some((node, edge)) = path.last_mut() {
            let node = *node;
            if *edge == 0 {
                (index[node], low[node]) = (next, next);
                next += 1;
                open.push(node);
            }
            if let Some(&to) = references[node].get(*edge) {
                *edge += 1;
                if index[to] == NEW { path.push((to, 0)); }
                else if group_of[to] == NEW { low[node] = low[node].min(index[to]); }
                // A node whose first edge needs no visit is not entered again.
                continue;
            }
            path.pop();
            if let Some((from, _)) = path.last() { low[*from] = low[*from].min(low[node]); }
            if low[node] == index[node] {
                let at = open.iter().rposition(|member| *member == node).expect("an open node");
                let group: Vec<usize> = open.split_off(at);
                for member in &group { group_of[*member] = groups.len(); }
                groups.push(group);
            }
        }
    }
    (groups, group_of)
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
    /// The code of this run's images, when a case of theirs runs.
    tables: RefCell<Vec<Table>>,
    reached: RefCell<BTreeMap<String, Reach>>,
    dirty: bool,
}

impl<'a> Changes<'a> {
    pub fn read(options: NativeTestChanges<'a>, case_deadline: u32) -> Result<Self, String> {
        let mut environment = format!("{HEADER} {} {case_deadline} {}", std::env::consts::ARCH, crate::parser::debug_build());
        let compiler = build_identity().map_err(|error| format!("cannot identify the compiler: {error}"))?;
        write!(environment, " {} {compiler}", std::env::consts::OS).unwrap();
        write!(environment, " {:?}", backend_switches()).unwrap();
        // A results file that cannot be read only makes cases run.
        let passed = contents(options.results).and_then(|text| parse(&text)).unwrap_or_default();
        Ok(Self { path: options.results, mode: options.mode, environment: digest(environment.as_bytes())?, passed, tables: Default::default(), reached: Default::default(), dirty: false })
    }

    /// Each selected case's key, or why it always runs. `main` is the adapter's entry, with
    /// one branch for each case in order.
    pub fn keys(&self, plan: &Plan, sites: &BTreeSet<u64>, cases: &[&Case], runs: &[&RunCase], inputs: &[Option<&[u8]>]) -> Result<Vec<Result<Key, String>>, String> {
        const UNREAD: &str = "its dependencies cannot be read";
        let branches: Vec<_> = plan.instances[plan.main as usize].function.body.iter()
            .filter_map(|statement| if let Stmt::If(_, yes, _) = statement { Some(yes) } else { None }).collect();
        let graph = Graph { plan, sites: sites.clone() };
        let roots: Vec<Result<Vec<Reference>, String>> = cases.iter().enumerate().map(|(at, case)| {
            if !runs[at].enabled { return Err(String::new()); }
            if case.always { return Err("it is declared `always test fn`".into()); }
            (branches.len() == cases.len()).then(|| calls(branches[at])).flatten()
                // The branch is this case's when it calls it.
                .filter(|roots| roots.iter().any(|root| matches!(root, Reference::Function(id) if plan.instances[*id].function.name == case.entry)))
                .ok_or_else(|| UNREAD.into())
        }).collect();
        let hashes = graph.hash(roots.iter().flatten().flatten().copied())?;
        let mut keys = Vec::with_capacity(cases.len());
        for (at, case) in cases.iter().enumerate() {
            let roots = match &roots[at] { Ok(roots) => roots, Err(why) => { keys.push(Err(why.clone())); continue; } };
            let inputs = match fingerprint(case, runs[at], inputs[at].unwrap_or_default()) {
                Ok(text) => digest(text.as_bytes())?,
                Err(why) => { keys.push(Err(why)); continue; }
            };
            let mut whole = format!("{} {inputs}", self.environment);
            let read = roots.iter().all(|root| hashes.whole[hashes.numbers[root]].as_ref().is_some_and(|hash| write!(whole, " {hash}").is_ok()));
            if !read { keys.push(Err(UNREAD.into())); continue; }
            keys.push(Ok(Key { whole: digest(whole.as_bytes())?, environment: self.environment.clone(), inputs }));
        }
        let runs_one = cases.iter().zip(&keys).any(|(case, key)| key.as_ref().is_ok_and(|key| !self.has_passed(&super::case_id(case), key)));
        if self.mode != ChangeMode::Skip || runs_one {
            let mut tables = self.tables.borrow_mut();
            for ((case, key), roots) in cases.iter().zip(&keys).zip(&roots) {
                let (Ok(key), Ok(roots)) = (key, roots) else { continue };
                let roots = roots.iter().map(|root| hashes.numbers[root]).collect();
                self.reached.borrow_mut().insert(super::case_id(case), Reach { whole: key.whole.clone(), table: tables.len(), roots });
            }
            tables.push(graph.table(&hashes)?);
        }
        Ok(keys)
    }

    /// Whether a case ran, so there is something new to keep.
    pub fn dirty(&self) -> bool { self.dirty }

    pub fn has_passed(&self, case: &str, key: &Key) -> bool {
        self.passed.get(case).is_some_and(|keys| keys.iter().any(|passed| passed.whole == key.whole))
    }

    /// For each case given, why it runs or that it would not.
    pub fn explain_all<'c>(&self, cases: impl Iterator<Item = (&'c str, &'c Result<Key, String>)>) -> Vec<String> {
        let earlier = Explanations::read(&self.reach_path());
        cases.map(|(case, key)| self.explain(&earlier, case, key)).collect()
    }

    fn explain(&self, earlier: &Explanations, case: &str, key: &Result<Key, String>) -> String {
        let key = match key { Ok(key) => key, Err(why) => return format!("run {case}: {why}") };
        if self.has_passed(case, key) { return format!("unchanged {case}"); }
        let Some(last) = self.passed.get(case).and_then(|keys| keys.first()) else {
            return format!("run {case}: it has not passed before");
        };
        let mut why = Vec::new();
        if last.environment != key.environment { why.push("the compiler or its options changed".to_owned()); }
        if last.inputs != key.inputs { why.push("its inputs changed".to_owned()); }
        let reached = self.reached.borrow();
        let tables = self.tables.borrow();
        let parts = |tables: &[Table], reach: Option<&Reach>, whole: &str| -> Option<BTreeMap<String, BTreeSet<String>>> {
            let reach = reach.filter(|reach| reach.whole == whole)?;
            Some(tables.get(reach.table)?.parts(&reach.roots).into_iter()
                .map(|(name, own)| (name.to_owned(), own.into_iter().map(str::to_owned).collect())).collect())
        };
        let changed: Vec<String> = match (parts(&earlier.tables, earlier.cases.get(case), &last.whole), parts(&tables, reached.get(case), &key.whole)) {
            (Some(before), Some(now)) => {
                let names: BTreeSet<_> = before.keys().chain(now.keys()).collect();
                names.into_iter().filter(|name| before.get(*name) != now.get(*name)).cloned().collect()
            }
            _ => Vec::new(),
        };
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
        self.dirty = true;
        let keys = self.passed.entry(case.to_owned()).or_default();
        keys.retain(|old| old.whole != key.whole);
        if passed { keys.insert(0, key.clone()); keys.truncate(KEPT); }
        if keys.is_empty() { self.passed.remove(case); }
    }

    fn reach_path(&self) -> PathBuf { self.path.with_extension("reach") }

    /// Replace the results file. Results are only ever a saving, so a failure is not an error.
    pub fn write(&self) {
        let Some(parent) = self.path.parent() else { return };
        let mut text = format!("{HEADER}\n");
        for (case, keys) in &self.passed {
            for key in keys { writeln!(text, "{case}\t{}\t{}\t{}", key.whole, key.environment, key.inputs).unwrap(); }
        }
        let _ = std::fs::create_dir(parent);
        replace(self.path, &text);
        let mut earlier = Explanations::read(&self.reach_path());
        earlier.add(&self.tables.borrow(), &self.reached.borrow(), |case, whole| {
            self.passed.get(case).and_then(|keys| keys.first()).is_some_and(|key| key.whole == whole)
        });
        replace(&self.reach_path(), &earlier.render());
    }
}

pub(super) fn replace(path: &Path, text: &str) {
    if text.len() as u64 > MAX_RESULTS { return; }
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else { return };
    let staged = path.with_file_name(format!(".{name}-{}", std::process::id()));
    if std::fs::write(&staged, text).and_then(|()| std::fs::rename(&staged, path)).is_err() {
        let _ = std::fs::remove_file(&staged);
    }
}

pub(super) fn contents(path: &Path) -> Option<String> {
    std::fs::metadata(path).ok().filter(|file| file.is_file() && file.len() <= MAX_RESULTS)?;
    std::fs::read_to_string(path).ok()
}

impl Explanations {
    /// What cannot be read is only a shorter explanation.
    fn read(path: &Path) -> Self { contents(path).and_then(|text| Self::parse(&text)).unwrap_or_default() }

    fn parse(text: &str) -> Option<Self> {
        let mut lines = text.lines();
        if lines.next()? != REACH_HEADER { return None; }
        let mut found = Self::default();
        let numbers = |text: &str| text.split_whitespace().map(|number| number.parse().ok()).collect::<Option<Vec<usize>>>();
        for line in lines {
            let fields: Vec<_> = line.split('\t').collect();
            match fields[..] {
                ["table"] => found.tables.push(Table::default()),
                ["node", own, name, references] => found.tables.last_mut()?.nodes.push(Shown { own: own.into(), name: name.into(), references: numbers(references)? }),
                ["case", case, whole, table, roots] => {
                    found.cases.insert(case.into(), Reach { whole: whole.into(), table: table.parse().ok()?, roots: numbers(roots)? });
                }
                _ => return None,
            }
        }
        Some(found)
    }

    /// Point each case that passed at this run's code, and drop code no case is left in.
    fn add(&mut self, tables: &[Table], reached: &BTreeMap<String, Reach>, passed: impl Fn(&str, &str) -> bool) {
        let first = self.tables.len();
        self.tables.extend_from_slice(tables);
        for (case, reach) in reached.iter().filter(|(case, reach)| passed(case, &reach.whole)) {
            self.cases.insert(case.clone(), Reach { table: first + reach.table, ..reach.clone() });
        }
        self.cases.retain(|case, reach| passed(case, &reach.whole));
        let used: BTreeSet<usize> = self.cases.values().map(|reach| reach.table).filter(|table| *table < self.tables.len()).collect();
        let kept: Vec<usize> = used.iter().rev().take(KEPT_TABLES.max(tables.len())).rev().copied().collect();
        self.cases.retain(|_, reach| match kept.binary_search(&reach.table) {
            Ok(at) => { reach.table = at; true }
            Err(_) => false,
        });
        self.tables = kept.into_iter().map(|table| std::mem::take(&mut self.tables[table])).collect();
    }

    fn render(&self) -> String {
        let list = |numbers: &[usize]| numbers.iter().map(usize::to_string).collect::<Vec<_>>().join(" ");
        let mut text = format!("{REACH_HEADER}\n");
        for table in &self.tables {
            text.push_str("table\n");
            for node in &table.nodes { writeln!(text, "node\t{}\t{}\t{}", node.own, node.name, list(&node.references)).unwrap(); }
        }
        for (case, reach) in &self.cases { writeln!(text, "case\t{case}\t{}\t{}\t{}", reach.whole, reach.table, list(&reach.roots)).unwrap(); }
        text
    }
}

fn parse(text: &str) -> Option<BTreeMap<String, Vec<Key>>> {
    let mut lines = text.lines();
    if lines.next()? != HEADER { return None; }
    let mut passed: BTreeMap<String, Vec<Key>> = BTreeMap::new();
    for line in lines {
        let mut fields = line.split('\t').map(str::to_owned);
        let (case, whole, environment, inputs) = (fields.next()?, fields.next()?, fields.next()?, fields.next()?);
        if fields.next().is_some() { return None; }
        passed.entry(case).or_default().push(Key { whole, environment, inputs });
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
pub(super) fn tree(root: &Path) -> Option<String> {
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
        let allocation = node("Allocation(0) EmptyAlloc { type_id: 1 } TryAlloc { type_id: 3 } Storage { buffer: 2 }", &sites).unwrap();
        let element = |index| Reference::Type(Space::Element, index);
        assert!(allocation.references == [element(0), element(0), element(2), element(2)]);
        assert!(node("EmptyAlloc { type_id: 0 }", &sites).is_none());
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
        let key = |whole: &str| Key { whole: whole.into(), environment: "e".into(), inputs: "i".into() };
        let mut changes = Changes { path: Path::new("/nowhere/results"), mode: ChangeMode::Skip, environment: "e".into(), passed: BTreeMap::new(), tables: Default::default(), reached: Default::default(), dirty: false };
        for i in 0..KEPT + 2 { changes.record("a", &key(&i.to_string()), true); }
        assert_eq!(changes.passed["a"].len(), KEPT);
        assert!(changes.has_passed("a", &key("9")) && !changes.has_passed("a", &key("0")) && !changes.has_passed("b", &key("9")));
        changes.record("a", &key("9"), false);
        assert!(!changes.has_passed("a", &key("9")));
        let line = format!("{HEADER}\na\tw\te\ti\n");
        assert_eq!(parse(&line).unwrap()["a"], [key("w")]);
        assert!(parse("something else\n").is_none() && parse(&format!("{HEADER}\ntorn\n")).is_none());
    }

    /// Hashes of hand-made nodes: each has a text and the nodes it refers to.
    fn hashed(nodes: &[(&str, &[usize])]) -> Vec<Option<String>> {
        let references: Vec<Vec<usize>> = nodes.iter().map(|(_, to)| to.to_vec()).collect();
        let (groups, group_of) = groups(&references);
        let mut found = Hashes {
            own: nodes.iter().map(|(text, _)| (*text != "unread").then(|| text.to_string())).collect(),
            references, whole: vec![None; nodes.len()], ..Hashes::default()
        };
        for member in groups.iter().flatten() { found.whole[*member] = found.combine(*member, &group_of).unwrap(); }
        found.whole
    }

    #[test]
    fn a_hash_covers_everything_reached_and_nothing_else() {
        // 0 -> 1 <-> 2 -> 3, and 4 apart from them.
        let base = hashed(&[("a", &[1]), ("b", &[2]), ("c", &[1, 3]), ("d", &[]), ("e", &[])]);
        let moved = hashed(&[("new", &[]), ("d", &[]), ("c", &[3, 1]), ("b", &[2]), ("a", &[3])]);
        assert_eq!([&base[0], &base[1], &base[2], &base[3]], [&moved[4], &moved[3], &moved[2], &moved[1]]);
        let callee = hashed(&[("a", &[1]), ("b", &[2]), ("c", &[1, 3]), ("D", &[]), ("e", &[])]);
        assert!((0..4).all(|at| base[at] != callee[at]) && base[4] == callee[4]);
        // Where a member of a group refers to is part of it.
        let turned = hashed(&[("a", &[1]), ("b", &[2]), ("c", &[2, 3]), ("d", &[]), ("e", &[])]);
        assert!(base[0] != turned[0] && base[1] != turned[1] && base[2] != turned[2] && base[3] == turned[3]);
        let order = hashed(&[("a", &[1]), ("b", &[2]), ("c", &[3, 1]), ("d", &[]), ("e", &[])]);
        assert_ne!(base[0], order[0]);
        // A loop is not its own unrolling, and each member has a hash of its own.
        let one = hashed(&[("f", &[0])]);
        let two = hashed(&[("f", &[1]), ("g", &[0])]);
        assert!(one[0] != two[0] && two[0] != two[1]);
        let unread = hashed(&[("a", &[1]), ("b", &[2]), ("c", &[1, 3]), ("unread", &[]), ("e", &[])]);
        assert!(unread[..4].iter().all(Option::is_none) && unread[4].is_some());
    }

    #[test]
    fn groups_are_what_reaches_each_other_after_what_they_reach() {
        // Every graph of four nodes, each with up to four references, against the definition.
        for edges in 0u32..1 << 16 {
            let references: Vec<Vec<usize>> = (0..4).map(|from| (0..4).filter(|to| edges >> (from * 4 + to) & 1 == 1).collect()).collect();
            let mut reaches = [[false; 4]; 4];
            for (from, to) in references.iter().enumerate() { for to in to { reaches[from][*to] = true; } }
            for via in 0..4 { for a in 0..4 { for b in 0..4 { reaches[a][b] |= reaches[a][via] && reaches[via][b]; } } }
            let (found, group_of) = groups(&references);
            assert_eq!(found.iter().map(Vec::len).sum::<usize>(), 4);
            for a in 0..4 {
                assert!(found[group_of[a]].contains(&a));
                for b in 0..4 {
                    assert_eq!(group_of[a] == group_of[b], a == b || reaches[a][b] && reaches[b][a]);
                    if reaches[a][b] { assert!(group_of[b] <= group_of[a]); }
                }
            }
        }
    }

    #[test]
    fn explanations_follow_each_case_and_drop_code_nothing_points_at() {
        let node = |own: &str, name: &str, references: &[usize]| Shown { own: own.into(), name: name.into(), references: references.to_vec() };
        let reach = |whole: &str| Reach { whole: whole.into(), table: 0, roots: vec![0] };
        let mut kept = Explanations::default();
        let first = Table { nodes: vec![node("1", "f", &[1]), node("2", "Vec.push<U64, Bool>", &[0])] };
        kept.add(std::slice::from_ref(&first), &BTreeMap::from([("a".into(), reach("w")), ("b".into(), reach("x")), ("c".into(), reach("failed"))]), |_, whole| whole != "failed");
        let read = Explanations::parse(&kept.render()).unwrap();
        assert_eq!((&read.tables, &read.cases), (&kept.tables, &kept.cases));
        assert_eq!(read.cases.keys().collect::<Vec<_>>(), ["a", "b"]);
        assert_eq!(read.tables[0].parts(&[0]).len(), 2);
        let second = Table { nodes: vec![node("3", "f", &[])] };
        kept.add(std::slice::from_ref(&second), &BTreeMap::from([("a".into(), reach("y"))]), |case, whole| (case, whole) != ("a", "w"));
        assert_eq!((kept.tables.len(), kept.cases["a"].table, kept.cases["b"].table), (2, 1, 0));
        kept.add(&[], &BTreeMap::new(), |case, _| case == "a");
        assert_eq!((kept.tables.as_slice(), kept.cases["a"].table), (&[second][..], 0));
        assert!(Explanations::parse("something else\n").is_none());
    }
}
