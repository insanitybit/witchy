//! Language-level trap effects over specialized logical bodies. Target layout
//! and lowering do not participate in checking a `nopanic` promise.
use super::instances::Plan;
use super::logical_body::{Binary, Bits, Expr, Float, Signed, Stmt, Ty, Value};
use super::logical_place::{Place, Projection};
use super::scalar_vc::{CheckSite, SiteMap, INDEX_PROVED, SLICE_PROVED, UNREACHABLE_PROVED};
use crate::diagnostic::Diagnostic;
use std::collections::{BTreeMap, BTreeSet};

const DIVISION: u8 = 1 << 0;
const HOST: u8 = 1 << 1;
const INDEX: u8 = 1 << 2;
const OVERFLOW: u8 = 1 << 3;
const TASK: u8 = 1 << 4;
const UNREACHABLE: u8 = 1 << 5;

fn reasons(bits: u8) -> String {
    [(DIVISION, "division by zero"), (HOST, "host refusal"), (INDEX, "index out of range"),
     (OVERFLOW, "overflow"), (TASK, "task misuse"), (UNREACHABLE, "unreachable")]
        .into_iter().filter_map(|(bit, text)| (bits & bit != 0).then_some(text))
        .collect::<Vec<_>>().join(", ")
}

#[derive(Default)]
struct Effects {
    always: u8,
    conditional: Vec<CheckSite>,
    unless_unreachable: u8,
    /// Waits on the host (`memory.poll`): an effect no capability in the parameters shows.
    waits: bool,
    calls: BTreeSet<u32>,
}

impl Effects {
    fn direct(&self, definition: u32, proved: &BTreeSet<u32>, sites: &SiteMap) -> u8 {
        let mut direct = self.always;
        let partial = sites.get(&definition);
        for &site in &self.conditional {
            let (flag, trap) = match site {
                CheckSite::Arithmetic(_) => (0, OVERFLOW),
                // Optional native evidence never changes promise admission.
                CheckSite::Shift(..) => { direct |= OVERFLOW; continue; }
                CheckSite::Quotient(_) | CheckSite::Remainder(_) => { direct |= DIVISION; continue; }
                CheckSite::Array(_) => (INDEX_PROVED, INDEX),
                CheckSite::Slice(_) => (SLICE_PROVED, INDEX),
            };
            if !proved.contains(&(definition | flag)) && !partial.is_some_and(|s| s.contains(&site)) {
                direct |= trap;
            }
        }
        if !proved.contains(&(definition | UNREACHABLE_PROVED)) { direct |= self.unless_unreachable; }
        direct
    }

    fn index(&mut self, value: &Expr, length: u32, site: u32) {
        if !matches!(value.kind, Value::U64(n) if n < u64::from(length)) {
            self.conditional.push(CheckSite::Array(site));
        }
        self.expr(value);
    }

    fn place(&mut self, place: &Place) {
        for projection in &place.projections {
            if let Projection::Index { value, length, site } = projection { self.index(value, length.fixed(), *site); }
        }
    }

    fn expr(&mut self, expr: &Expr) {
        match &expr.kind {
            Value::Binary(site, op, left, right) => {
                match op {
                    Binary::Add | Binary::Sub | Binary::Mul => self.conditional.push(CheckSite::Arithmetic(*site)),
                    Binary::Div | Binary::Rem if !matches!(right.kind, Value::U64(n) if n != 0) => self.always |= DIVISION,
                    _ => {}
                }
                self.expr(left);
                self.expr(right);
            }
            Value::Signed(op, operands) => {
                match op {
                    Signed::Add | Signed::Sub | Signed::Mul => self.always |= OVERFLOW,
                    Signed::Div | Signed::Rem => self.always |= DIVISION | OVERFLOW,
                    _ => {}
                }
                self.args(operands);
            }
            Value::Float(op, operands) => {
                if *op == Float::ToI64 { self.always |= OVERFLOW; }
                self.args(operands);
            }
            Value::Bits(_, op, operands) => {
                if matches!(op, Bits::Shl | Bits::Shr)
                    && !matches!((&operands[1].kind, expr.ty), (Value::U64(by), Ty::Unsigned(scalar))
                        if *by < 64 - u64::from(scalar.layout().maximum().leading_zeros())) {
                    self.always |= OVERFLOW;
                }
                self.args(operands);
            }
            Value::Index(array, index, length, site) => {
                self.expr(array);
                self.index(index, length.fixed(), *site);
            }
            Value::SliceIndex(slice, index, tested) => {
                if let Some(id) = tested { self.conditional.push(CheckSite::Slice(*id)); }
                self.expr(slice);
                self.expr(index);
            }
            Value::SliceReadLe64(slice, index, site) => {
                self.conditional.push(CheckSite::Slice(*site));
                self.expr(slice);
                self.expr(index);
            }
            Value::SliceAt(slice, index, reach) => {
                if let super::logical_body::Reach::Trap(id) = reach { self.conditional.push(CheckSite::Slice(*id)); }
                self.expr(slice);
                self.expr(index);
            }
            Value::SlicePart(slice, start, end, id) => {
                if let Some(site) = id { self.conditional.push(CheckSite::Slice(*site)); }
                else { self.always |= INDEX; }
                self.expr(slice);
                self.expr(start);
                self.expr(end);
            }
            Value::SliceWithin(slice, start, end, site) => {
                self.conditional.push(CheckSite::Slice(*site));
                self.expr(slice);
                self.expr(start);
                self.expr(end);
            }
            Value::SliceCopy(to, from) => {
                self.always |= INDEX;
                self.expr(to);
                self.expr(from);
            }
            Value::Call(call) => {
                self.calls.insert(call.instance.expect("specialized call"));
                self.args(&call.args);
            }
            Value::TaskSpawn { allocator, bytes, entry } => {
                self.always |= TASK;
                self.expr(allocator);
                self.expr(bytes);
                self.expr(entry);
            }
            Value::TaskStep(task, word) => {
                self.always |= TASK;
                self.expr(task);
                self.expr(word);
            }
            Value::TaskFinish(task) => {
                self.always |= TASK;
                self.expr(task);
            }
            // A thread runs its work's own body, checked where it is defined; a join may trap
            // on a handle the runtime does not know.
            Value::ThreadSpawn { target, entry } => {
                self.always |= TASK;
                self.args(target.operands());
                if let Value::Call(call) = &entry.kind { self.args(&call.args); }
            }
            Value::Worker(_, args) => self.args(args),
            Value::ThreadJoin(thread) => {
                self.always |= TASK;
                self.expr(thread);
            }
            // Trusted C code: nothing here says it does not trap.
            Value::Foreign(_, args) => {
                self.always |= HOST;
                self.args(args);
            }
            Value::Host(op, place, args) => {
                if matches!(op, super::host::HostOp::GroupTake | super::host::HostOp::NetWait | super::host::HostOp::Poll) {
                    self.always |= HOST;
                }
                if *op == super::host::HostOp::Poll { self.waits = true; }
                if let Some(place) = place { self.place(place); }
                self.args(args);
            }
            Value::ReadPlace(place) | Value::Address(place) | Value::Move { place, .. }
            | Value::Extract { place, .. } | Value::SliceOf(place, _) | Value::Read(place, _) => self.place(place),
            Value::Stored(place, value) | Value::Print(place, value, _) => {
                self.place(place);
                self.expr(value);
            }
            Value::Exchange(left, right) => {
                self.place(left);
                self.place(right);
            }
            Value::Storage { receiver, index, value, .. } => {
                self.expr(receiver);
                self.expr(index);
                if let Some(value) = value { self.expr(value); }
            }
            Value::TryAlloc { allocator, capacity, .. } => {
                self.expr(allocator);
                self.expr(capacity);
            }
            Value::Aggregate(args) | Value::BoxOp(_, _, args) => self.args(args),
            Value::Compile(_, value) | Value::Discard(value) | Value::Sum { payload: value, .. } | Value::Repeat(value, _)
            | Value::Retag(value, _) | Value::Project(value, _) | Value::SliceLen(value) | Value::Deref(value, _) | Value::Part(value, _) | Value::SliceWhole(value, _)
            | Value::Widen(value) | Value::ProofUtf8(value) | Value::Not(value)
            | Value::TaskStatus(value) | Value::Pause(value) => self.expr(value),
            Value::Frozen(_) | Value::StaticStr(_) | Value::Unit | Value::U64(_) | Value::Bool(_) | Value::EntryConsole
            | Value::EntryInput | Value::EntryAllocator | Value::EmptyAlloc { .. } | Value::EntryHost(..) | Value::HostArgument(_)
            | Value::TaskWord | Value::InTask => {}
        }
    }

    fn args(&mut self, args: &[Expr]) {
        for arg in args { self.expr(arg); }
    }

    fn block(&mut self, body: &[Stmt]) {
        for stmt in body {
            match stmt {
                Stmt::Set(_, value) | Stmt::Eval(value) | Stmt::Return(value, ..) => self.expr(value),
                Stmt::StorePlace(_, target, _, value) | Stmt::Replace(_, target, value) => {
                    if let Stmt::StorePlace(site, _, Some(op), _) = stmt {
                        if matches!(op, Binary::Div | Binary::Rem) { self.always |= DIVISION; }
                        else if matches!(target.ty, Ty::Unsigned(_)) { self.conditional.push(CheckSite::Arithmetic(*site)); }
                        else { self.always |= OVERFLOW; }
                    }
                    self.place(target);
                    self.expr(value);
                }
                Stmt::If(condition, yes, no) => {
                    self.expr(condition);
                    self.block(yes);
                    self.block(no);
                }
                Stmt::While(condition, body, _) => {
                    self.expr(condition);
                    self.block(body);
                }
                Stmt::Match { value, arms } => {
                    self.expr(value);
                    for arm in arms { self.block(&arm.body); }
                }
                Stmt::Trap(_) => self.unless_unreachable |= UNREACHABLE,
                Stmt::Expire(_) | Stmt::Break | Stmt::Continue => {}
            }
        }
    }
}

struct Analysis {
    effects: Vec<Effects>,
    definitions: Vec<u32>,
}

/// Layout-independent work prepared before the checker accepts the proof
/// evidence. The check uses only the facts selected for the current build.
pub(super) struct Promises {
    analysis: Analysis,
    marked: Vec<(usize, String, std::ops::Range<usize>)>,
}

impl Promises {
    pub(super) fn prepare(plan: &Plan) -> Option<Self> {
        let marked: Vec<_> = plan.instances.iter().enumerate().filter_map(|(id, instance)| {
            instance.function.nopanic.clone().map(|span| (id, plan.instance_name(instance), span))
        }).collect();
        if marked.is_empty() { return None; }
        Some(Self { analysis: Analysis::new(plan), marked })
    }

    pub(super) fn check(self, proved: &BTreeSet<u32>, sites: &SiteMap) -> Result<(), Diagnostic> {
        let (direct, all) = self.analysis.solve(proved, sites);
        for (id, name, span) in self.marked {
            if all[id] == 0 { continue; }
            let own = reasons(direct[id]);
            let inherited = reasons(all[id] & !direct[id]);
            let mut how = Vec::new();
            if !own.is_empty() { how.push(format!("{own} in its own body")); }
            if !inherited.is_empty() { how.push(format!("{inherited} through what it calls")); }
            if !how.is_empty() {
                return Err(Diagnostic::new("W0401", span,
                    format!("`{name}` is `nopanic`, but it can trap: {} (a scalar contract whose proof shows its arithmetic in range removes overflow)", how.join("; "))));
            }
        }
        Ok(())
    }
}

impl Analysis {
    fn new(plan: &Plan) -> Self {
        let effects = plan.instances.iter().map(|instance| {
            let mut effects = Effects::default();
            effects.block(&instance.function.body);
            effects
        }).collect();
        Self { effects, definitions: plan.instances.iter().map(|instance| instance.definition.0).collect() }
    }

    fn solve(&self, proved: &BTreeSet<u32>, sites: &SiteMap) -> (Vec<u8>, Vec<u8>) {
        let direct: Vec<_> = self.effects.iter().zip(&self.definitions)
            .map(|(effects, &definition)| effects.direct(definition, proved, sites)).collect();
        let mut all = direct.clone();
        loop {
            let mut changed = false;
            for (id, effects) in self.effects.iter().enumerate() {
                let propagated = effects.calls.iter().fold(all[id], |bits, &callee| bits | all[callee as usize]);
                changed |= propagated != all[id];
                all[id] = propagated;
            }
            if !changed { return (direct, all); }
        }
    }
}

/// `pure fn`: a call has no effect but its result. Every other effect needs a capability, which
/// a pure function's parameters cannot hold; waiting on the host (`memory.poll`) needs none, so
/// it is followed through the calls here instead.
pub(super) fn check_pure(plan: &Plan) -> Result<(), Diagnostic> {
    if !plan.instances.iter().any(|instance| instance.function.pure) { return Ok(()); }
    let analysis = Analysis::new(plan);
    let direct: Vec<bool> = analysis.effects.iter().map(|effects| effects.waits).collect();
    if !direct.contains(&true) { return Ok(()); }
    let mut all = direct.clone();
    loop {
        let mut changed = false;
        for (id, effects) in analysis.effects.iter().enumerate() {
            if !all[id] && effects.calls.iter().any(|&callee| all[callee as usize]) {
                all[id] = true;
                changed = true;
            }
        }
        if !changed { break; }
    }
    for (id, instance) in plan.instances.iter().enumerate() {
        if instance.function.pure && all[id] {
            let how = if direct[id] { "" } else { " through what it calls" };
            return Err(Diagnostic::new("W0401", instance.function.span.0..instance.function.span.1,
                format!("`{}` is a `pure fn`, but it waits on the host (`poll`){how}: a pure function has no effect but its result", plan.instance_name(instance))));
        }
    }
    Ok(())
}

pub(super) fn report(plan: &Plan, proved: &BTreeSet<u32>, sites: &SiteMap, display: impl Fn(String) -> String) -> String {
    let analysis = Analysis::new(plan);
    let (direct, all) = analysis.solve(proved, sites);
    let calls = |f: u32| &analysis.effects[f as usize].calls;
    let mut reached = BTreeSet::from([plan.main]);
    let mut queue = vec![plan.main];
    while let Some(f) = queue.pop() { for &g in calls(f) { if reached.insert(g) { queue.push(g); } } }
    let name = |f: u32| display(plan.instance_name(&plan.instances[f as usize]));
    let mut lines: BTreeMap<String, String> = BTreeMap::new();
    let mut never = 0;
    for f in reached {
        let own = direct[f as usize];
        let through = all[f as usize];
        if through == 0 { never += 1; continue; }
        let mut text = reasons(own);
        let inherited = through & !own;
        if inherited != 0 {
            let via: BTreeSet<String> = calls(f).iter().filter(|&&g| all[g as usize] & inherited != 0).map(|&g| name(g)).collect();
            if !text.is_empty() { text.push_str("; "); }
            text.push_str(&format!("{} through {}", reasons(inherited), via.into_iter().collect::<Vec<_>>().join(", ")));
        }
        lines.insert(name(f), text);
    }
    let main = lines.remove("main");
    let mut out = format!("main: {}\n", main.as_deref().unwrap_or("never traps"));
    for (f, text) in &lines { out.push_str(&format!("{f}: {text}\n")); }
    out.push_str(&format!("{never} reachable functions never trap\n"));
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn each_function_says_how_it_can_trap_and_through_what() {
        let source = "fn add(a: U64, b: U64) -> U64:\n    return a + b\n\nfn half(a: U64) -> U64:\n    return a / 2\n\nfn share(a: U64, b: U64) -> U64:\n    return a / b\n\nfn total(a: U64) -> U64:\n    return add(a, half(a))\n\nfn main():\n    let x = total(3)\n    let y = share(x, 2)\n    let z = half(y)\n";
        let syntax = crate::compiler::parse(source).expect("parses");
        let logical = super::super::check::program(&syntax).expect("checks");
        let plan = super::super::instances::prepare(logical).expect("specializes");
        let report = super::report(&plan, &BTreeSet::new(), &Default::default(), |name| name);
        assert!(report.contains("add: overflow\n") && report.contains("share: division by zero\n"), "{report}");
        assert!(report.contains("total: overflow through add\n"), "{report}");
        assert!(!report.contains("half:") && report.contains("1 reachable functions never trap"), "{report}");
        assert!(report.starts_with("main: division by zero, overflow through share, total\n"), "{report}");
    }

    #[test]
    fn counted_reads_use_the_checked_type_of_a_local_slice() {
        let source = r#"fn fold() -> U64:
    let data = [1, 2, 4]
    let values = data.slice()
    let mut checksum: U64 = 0
    for i in 0..values.len():
        checksum = checksum ^ values[i]
    return checksum

fn main():
    let checksum = fold()
"#;
        let syntax = crate::compiler::parse(source).expect("parses");
        let logical = super::super::check::program(&syntax).expect("checks");
        let plan = super::super::instances::prepare(logical).expect("specializes");
        let report = super::report(&plan, &BTreeSet::new(), &Default::default(), |name| name);
        assert!(!report.contains("index out of range"), "{report}");
    }

    /// A function whose proof shows every `+ - *` in range is emitted without their checks, and
    /// is not listed; one whose proof misses one (here an array element's `+=` at a computed index; one at a
    /// literal index is followed) keeps them all.
    #[test]
    fn a_proof_of_range_removes_overflow() {
        let source = "fn bump(x: U64) -> U64:\n    requires x < 100\n    ensures result <= 200\n    proof:\n        auto\n    let mut y = x + 1\n    y += x\n    return y\n\nfn poke(x: U64) -> U64:\n    requires x < 100\n    ensures true\n    proof:\n        auto\n    let mut a: [U64; 2] = [0, 0]\n    let mut i: U64 = 0\n    a[i] += x\n    return a[i]\n\nfn main():\n    let x = bump(3)\n    let y = poke(4)\n";
        let syntax = crate::compiler::parse(source).expect("parses");
        let logical = super::super::check::program(&syntax).expect("checks");
        let mut proved = super::super::source_vc::prepare_with_sites(&logical).expect("goals").proved_arithmetic;
        proved.retain(|d| d & super::INDEX_PROVED == 0);
        let plan = super::super::instances::prepare(logical).expect("specializes");
        let report = super::report(&plan, &proved, &Default::default(), |name| name);
        assert!(!report.contains("bump:") && report.contains("poke: index out of range, overflow\n"), "{report}");
    }
    /// What `nopanic` answers for a program, as a build asks it; `proofs` says whether the goals
    /// made for it are taken as accepted (no prover runs here), and so what they cover as proved.
    fn promise(source: &str, proofs: bool) -> Result<(), String> {
        let syntax = crate::compiler::parse(source).expect("parses");
        let logical = super::super::check::program(&syntax).unwrap_or_else(|e| panic!("checks: {e:?}\n{source}"));
        let proved = if proofs { super::super::source_vc::prepare_with_sites(&logical).expect("goals").proved_arithmetic } else { Default::default() };
        let plan = super::super::instances::prepare(logical).expect("specializes");
        super::Promises::prepare(&plan).expect("contains a promise").check(&proved, &Default::default()).map_err(|e| e.message.into_owned())
    }
    const TYPES: &str = "type Pick:\n    Yes(U64)\n    No\n\ntype Pair:\n    xs: [U64; 3]\n    k: U64\n\nnopanic fn id(x: U64) -> U64:\n    return x\n\nnopanic fn get(x: &U64) -> U64:\n    return *x\n\nfn make() -> [U64; 3]:\n    return [1, 2, 3]\n\n";
    fn f(parameters: &str, body: &[&str]) -> String { g(parameters, "", body) }
    fn g(parameters: &str, contract: &str, body: &[&str]) -> String {
        format!("{TYPES}nopanic fn f({parameters}) -> U64:\n{contract}    let mut arr: [U64; 3] = [1, 2, 3]\n    let mut x: U64 = 9\n{}\n\nfn main():\n    let unused = 0\n", body.iter().map(|line| format!("    {line}\n")).collect::<String>())
    }
    use std::collections::BTreeSet;
    /// Review 2026-11-21: an index past the end through a place was counted only for stores, so
    /// `return arr[n]`, `&arr[n]` and `memory.exchange(&mut arr[n], ..)` passed `nopanic` and
    /// trapped. Every form that reaches a place through a computed index is a trap.
    #[test]
    fn an_index_through_a_place_is_a_trap_in_every_position() {
        let forms: &[(&str, &[&str])] = &[
            ("read", &["return arr[n]"]),
            ("store", &["arr[n] = 4", "return 1"]),
            ("compound assignment", &["arr[n] /= 2", "return 1"]),
            ("shared reference", &["let r = &arr[n]", "return *r"]),
            ("unique reference", &["let r = &mut arr[n]", "*r = 5", "return 1"]),
            ("exchange, first operand", &["memory.exchange(&mut arr[n], &mut x)", "return x"]),
            ("exchange, second operand", &["memory.exchange(&mut x, &mut arr[n])", "return x"]),
            ("call argument", &["return id(arr[n])"]),
            ("reference argument", &["return get(&arr[n])"]),
            ("while condition", &["while arr[n] == x:", "    x = 7", "return x"]),
            ("if condition", &["if arr[n] == 2:", "    return 1", "return 0"]),
            ("index of an index", &["return arr[arr[n]]"]),
            ("operand", &["return arr[n] / 2"]),
            ("let", &["let y = arr[n]", "return y"]),
            ("field then index, store", &["let mut p = Pair(xs: [1, 2, 3], k: 4)", "p.xs[n] = 3", "return 1"]),
            ("field then index, read", &["let p = Pair(xs: [1, 2, 3], k: 4)", "return p.xs[n]"]),
            ("element of an element", &["let grid: [[U64; 2]; 2] = [[1, 2], [3, 4]]", "return grid[1][n]"]),
            ("outer element", &["let grid: [[U64; 2]; 2] = [[1, 2], [3, 4]]", "return grid[n][1]"]),
            ("match scrutinee", &["let picks: [Pick; 2] = [Pick.Yes(1), Pick.No]", "match picks[n]:", "    Yes(y):", "        return y", "    No:", "        return 0"]),
            ("match through a reference", &["let picks: [Pick; 2] = [Pick.Yes(1), Pick.No]", "match &picks[n]:", "    Yes(y):", "        return *y", "    No:", "        return 0"]),
            ("if let", &["let picks: [Pick; 2] = [Pick.Yes(1), Pick.No]", "if let Yes(y) = picks[n]:", "    return y", "return 0"]),
            ("inside a match arm", &["match Pick.No:", "    Yes(y):", "        return y", "    No:", "        return arr[n]"]),
            ("inside a loop body", &["while x > 100:", "    x = arr[n]", "return x"]),
            ("a value's element", &["return make()[n]"]),
            ("a number past the end", &["return arr[3]"]),
        ];
        for (name, body) in forms {
            let refusal = promise(&f("n: U64", body), false).expect_err(name);
            assert!(refusal.contains("`f` is `nopanic`") && refusal.contains("index out of range in its own body"), "{name}: {refusal}");
        }
        // Through a reference to the array, read and written.
        for body in ["return (*a)[n]", "(*a)[n] = 1\n    return 1"] {
            let source = format!("nopanic fn g(a: &mut [U64; 3], n: U64) -> U64:\n    {body}\n\nfn main():\n    let unused = 0\n");
            assert!(promise(&source, false).expect_err(body).contains("index out of range in its own body"), "{body}");
        }
        // And a caller of one inherits it.
        let source = "fn at(n: U64) -> U64:\n    let arr: [U64; 3] = [1, 2, 3]\n    return arr[n]\n\nnopanic fn g(n: U64) -> U64:\n    return at(n)\n\nfn main():\n    let unused = 0\n";
        assert!(promise(source, false).expect_err("through").contains("index out of range through what it calls"));
    }
    /// A number below the length is in range as written, in a place or a value; and a function
    /// whose proof bounds its every index (which is when its tests are not emitted) cannot trap.
    /// One index the proof does not bound keeps every test, and the promise is refused.
    #[test]
    fn an_index_in_range_as_written_or_proved_is_not_a_trap() {
        let literal = f("n: U64", &["arr[1] = n", "memory.exchange(&mut arr[2], &mut x)", "x = get(&arr[0])", "x = make()[2]", "return arr[2]"]);
        assert_eq!(promise(&literal, false), Ok(()));
        let source = |body: &[&str]| g("n: U64, m: U64", "    requires n < 3\n    ensures true\n    proof:\n        auto\n", body);
        let proved = source(&["memory.exchange(&mut arr[n], &mut x)", "let r = &arr[n]", "return *r"]);
        assert_eq!(promise(&proved, true), Ok(()));
        // Without the accepted proof the same body keeps its tests.
        assert!(promise(&proved, false).expect_err("unproved").contains("index out of range"));
        let partly = source(&["let y = arr[n]", "return arr[m]"]);
        assert!(promise(&partly, true).expect_err("one index unbounded").contains("index out of range in its own body"));
    }
}

/// Local modeled traps only. The caller supplies its own call edges so a
/// deferred task entry need not be charged to the spawning function.
pub(super) fn local_reasons(instance: &super::instances::Instance, proved: &BTreeSet<u32>, sites: &SiteMap) -> String {
    let mut effects = Effects::default();
    effects.block(&instance.function.body);
    reasons(effects.direct(instance.definition.0, proved, sites))
}
