//! Diagnostic may-effects over the specialized program. The build never
//! consults this report to justify removing the operations it describes.
use super::{
    caps, files,
    instances::Plan,
    logical_body::{Expr, FunctionId, InstanceCall, Pointee, Stmt, Ty, Value, WorkerOp, WorkerTarget},
    logical_place::{Place, Projection},
    logical_visit::Visit,
    operations::{BoxOp as B, StorageOp},
    traps,
};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    fmt::Write,
};

pub fn effects_file(input: &std::path::Path) -> Result<String, String> {
    inspect_file(input, None, crate::parser::Target::Wasm)
}

pub fn check_effect(input: &std::path::Path, name: &str, promise: &str) -> Result<String, String> {
    inspect_file(
        input,
        Some((name, parse_promise(promise)?)),
        crate::parser::Target::Wasm,
    )
}

pub fn native_effects_file(
    input: &std::path::Path,
    check: Option<(&str, &str)>,
) -> Result<String, String> {
    let target = crate::parser::Target::native_host().ok_or("unsupported native host")?;
    let check = match check {
        Some((name, promise)) => Some((name, parse_promise(promise)?)),
        None => None,
    };
    inspect_file(input, check, target)
}

fn parse_promise(promise: &str) -> Result<Promise, String> {
    let promise = match promise {
        "noalloc" => Promise::NoAlloc,
        "noblock" => Promise::NoBlock,
        "nosuspend" => Promise::NoSuspend,
        "noreentry" => Promise::NoReentry,
        _ => return Err(format!("unknown effect promise {promise}")),
    };
    Ok(promise)
}

#[derive(Clone, Copy, Debug)]
enum Promise {
    NoAlloc,
    NoBlock,
    NoSuspend,
    NoReentry,
}
// Keep the obligations independent of the spelling of the diagnostics.
// Local numbers belong to a specialized body. Two callees' "local 0"
// must have distinct witnesses even when both are reached from one caller.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
enum Effect {
    // The stepped task can run arbitrary work, but a pause there
    // returns a token to the stepping task on its own stack.
    SteppedTask,
    Allocate,
    RuntimeAllocation,
    HostMemory,
    Block,
    Suspend,
    Reenter,
    Unknown,
    Region(usize, String),
    Detail(String),
}
impl Effect {
    fn label(&self) -> &str {
        match self {
            Self::SteppedTask => "unknown effects of stepped task",
            Self::Allocate => "allocate",
            Self::RuntimeAllocation => "unknown runtime allocation",
            Self::HostMemory => "unknown host memory and allocation",
            Self::Block => "may block",
            Self::Suspend => "suspend",
            Self::Reenter => "run other code",
            Self::Unknown => "unknown effects",
            Self::Region(_, name) | Self::Detail(name) => name,
        }
    }
}
impl Promise {
    fn excludes(self, effect: &Effect) -> bool {
        use Effect::*;
        match effect {
            Unknown => true,
            Allocate | RuntimeAllocation | HostMemory => matches!(self, Self::NoAlloc),
            Block => matches!(self, Self::NoBlock),
            Suspend => matches!(self, Self::NoSuspend),
            Reenter => matches!(self, Self::NoReentry),
            // Reentry is recorded separately, with a witness at the step.
            SteppedTask => matches!(self, Self::NoAlloc | Self::NoBlock),
            Region(..) | Detail(_) => false,
        }
    }
}

fn inspect_file(
    input: &std::path::Path,
    check: Option<(&str, Promise)>,
    target: crate::parser::Target,
) -> Result<String, String> {
    let (source, parts) = files::read_bundle(input)?;
    let render = |e| files::render(&source, &parts, &e);
    let mut session = super::proof_session::Session::publishing().map_err(render)?;
    let result = (|| {
        let (checked, _) = super::analyze_gated(&source, session.as_mut(), None, || {
            super::compiler_session::cached_analysis(&source, &files::starts(&parts), target)
        })?;
        let (syntax, logical) = checked.into_parts();
        let held = caps::footprint(&logical, caps::main_grant(&syntax));
        let interfaces = interface_permissions(&logical);
        let goals = super::source_vc::prepare_with_sites(&logical)?;
        let catalog = super::proof_reach::Catalog::of(&source, &syntax, &logical.functions, &logical.effects);
        let plan = super::instances::prepare(logical)?;
        let (goals, left_out) = catalog.unreached_by_plan(&plan).select(goals);
        let proved = goals.proved_arithmetic.clone();
        let sites = goals.proved_sites.clone();
        super::verify_build(&syntax, &source, goals, session.as_mut(), &left_out, None)?;
        traps::check_pure(&plan)?;
        if let Some(p) = traps::Promises::prepare(&plan) {
            p.check(&proved, &sites)?;
        }
        Ok(report(&plan, &held, &interfaces, &proved, &sites, check))
    })();
    if let Some(session) = session.as_mut() {
        if result.is_err() {
            session.refuse();
        } else {
            session.validate_publication().map_err(render)?;
            session.finish().map_err(render)?;
        }
    }
    result.map_err(render)?
}

// These names identify roots within the witness function only. They
// are diagnostic information, never a disjointness or alias certificate.
fn region(p: &Place) -> String {
    let mut name = format!("local {}", p.root);
    for projection in &p.projections {
        match projection {
            Projection::Field { ordinal } => write!(name, ".{ordinal}").unwrap(),
            Projection::Index { .. } => name.push_str("[*]"),
        }
    }
    name
}

fn base(e: &Expr) -> String {
    match &e.kind {
        Value::ReadPlace(p)
        | Value::Address(p)
        | Value::SliceOf(p, _)
        | Value::Move { place: p, .. }
        | Value::Extract { place: p, .. } => region(p),
        Value::SlicePart(a, ..)
        | Value::SliceWithin(a, ..)
        | Value::Widen(a)
        | Value::ProofUtf8(a) => base(a),
        _ => "unknown region".to_owned(),
    }
}

struct Local<'a> {
    types: &'a super::semantic_types::Types,
    instance: usize,
    source: bool,
    direct: BTreeMap<Effect, String>,
    calls: BTreeSet<usize>,
    deferred: BTreeSet<usize>,
}
impl Local<'_> {
    fn add(&mut self, key: impl Into<String>, op: impl Into<String>) {
        self.record(Effect::Detail(key.into()), op);
    }
    fn memory(&mut self, key: String, op: impl Into<String>) {
        self.record(Effect::Region(self.instance, key), op);
    }
    fn record(&mut self, key: Effect, op: impl Into<String>) {
        self.direct.entry(key).or_insert_with(|| op.into());
    }
    fn host(&mut self, name: String) {
        self.add(format!("host {name}"), &name);
        self.record(Effect::Block, &name);
        self.record(Effect::HostMemory, &name);
    }
}
impl Visit for Local<'_> {
    fn call(&mut self, c: &InstanceCall, task: bool) {
        for arg in &c.args {
            self.expr(arg);
        }
        if self.source { return; } // effects.rs substitutes the logical call edge.
        if let Some(i) = c.instance {
            if task {
                self.deferred.insert(i as usize);
            } else {
                self.calls.insert(i as usize);
            }
        } else {
            self.record(Effect::Unknown, "unresolved call");
        }
    }
    fn statement(&mut self, s: &Stmt) {
        if let Stmt::StorePlace(_, p, _, _) | Stmt::Replace(_, p, _) = s {
            self.memory(format!("write place {}", region(p)), "assignment");
            if matches!(s, Stmt::StorePlace(_, _, Some(_), _)) {
                self.memory(format!("read place {}", region(p)), "compound assignment");
            }
        }
    }
    fn operation(&mut self, e: &Expr) {
        use Value::*;
        match &e.kind {
            TryAlloc { .. } => self.record(Effect::Allocate, "try_alloc"),
            Storage {
                op,
                receiver,
                value,
                ..
            } => {
                // Track logical initialization as well as byte accesses. Moving a
                // prefix consumes its source, whereas copying leaves it intact.
                let heap = |this: &mut Self, access: &str, root: &Expr| {
                    this.memory(format!("{access} heap {}", base(root)), format!("{op:?}"));
                };
                use StorageOp::*;
                match op {
                    ReleaseAllocation => self.add("release", "release allocation"),
                    GetUnchecked | ReadWordUnchecked => heap(self, "read", receiver),
                    RefUnchecked | MutUnchecked | SliceUnchecked => {}
                    InitUnchecked
                    | FillUnchecked
                    | InitWordUnchecked
                    | DiscardRangeUnchecked
                    | TakePrefixUnchecked => heap(self, "write", receiver),
                    TakeUnchecked | ReplaceUnchecked => {
                        heap(self, "read", receiver);
                        heap(self, "write", receiver);
                    }
                    MovePrefixUnchecked | CopyIntoUnchecked => {
                        heap(self, "read", receiver);
                        let target = if *op == MovePrefixUnchecked {
                            heap(self, "write", receiver);
                            value.as_deref()
                        } else {
                            // CopyInto bundles its destination with the offset.
                            value.as_deref().and_then(|v| match &v.kind {
                                Aggregate(parts) => parts.first(),
                                _ => None,
                            })
                        };
                        if let Some(target) = target {
                            heap(self, "write", target);
                        } else {
                            self.record(Effect::Unknown, "missing copy destination");
                        }
                    }
                    InitSliceUnchecked => {
                        heap(self, "write", receiver);
                        if let Some(source) = value {
                            self.memory(format!("read slice {}", base(source)), format!("{op:?}"));
                        } else {
                            self.record(Effect::Unknown, "missing source slice");
                        }
                    }
                }
            }
            BoxOp(op, _, args) => match op {
                B::TryGrow => {
                    self.record(Effect::Allocate, "try_grow");
                    self.add("release", "grow allocation");
                    let owner = base(&args[1]);
                    self.memory(format!("read heap {owner}"), "TryGrow");
                    self.memory(format!("write heap {owner}"), "TryGrow");
                }
                B::AllocateOwned | B::AllocateWith => {
                    self.record(Effect::Allocate, format!("{op:?}"));
                    self.add("write heap", "initialize box");
                }
                B::Release => self.add("release", "release allocation"),
                B::IntoInner => {
                    self.add("read heap", "move out of box");
                    self.add("release", "release box");
                }
                B::TokenInit | B::CellSet | B::PoolClaim | B::ChunkClaim => {
                    self.add("write heap", format!("{op:?}"))
                }
                B::CellGet => self.add("read heap", format!("{op:?}")),
                B::CellReplace => {
                    self.add("read heap", "replace");
                    self.add("write heap", "replace");
                }
                B::CountedShare | B::CountedEnd => {
                    self.add("read heap", format!("{op:?}"));
                    self.add("write heap", format!("{op:?}"));
                }
                B::TokenTake => {
                    self.add("write heap", "take");
                    self.add("read heap", "take");
                }
                B::FreshPosition => self.add("update position counter", "fresh position"),
                // All operands are visited separately. These primitives only
                // form addresses, transform handle bits or rearrange tokens.
                B::BorrowOwned
                | B::BorrowOwnedMut
                | B::FromBox
                | B::FromAllocation
                | B::FromLoan
                | B::WrappingAdd
                | B::PointerAddress
                | B::Follow
                | B::FollowMut
                | B::FollowLoan
                | B::FollowLoanMut
                | B::Enclosing
                | B::IntoWord
                | B::FromWord
                | B::AddressOf
                | B::AskToken
                | B::PauseToken
                | B::IntoParts
                | B::FromParts
                | B::Split
                | B::Join
                | B::Cell
                | B::Unsplit
                | B::TokenBorrow
                | B::TokenBorrowMut
                | B::TokenSlice
                | B::TokenSliceMut
                | B::PoolNew
                | B::PoolAdd
                | B::PoolParts
                | B::ChunksNew
                | B::ChunkPush
                | B::ChunkHeader
                | B::ChunkPop
                | B::ChunksEnd
                | B::GhostMut => {}
            },
            TaskSpawn { .. } => {
                self.add("create task", "spawn");
                self.record(Effect::Allocate, "task storage");
                self.record(Effect::RuntimeAllocation, "task creation");
            }
            TaskStep(..) => {
                self.record(Effect::Reenter, "step");
                self.record(Effect::SteppedTask, "dynamic task body");
            }
            TaskStatus(_) | InTask | TaskWord => self.add("read scheduler state", "task state"),
            TaskFinish(_) => self.add("release", "task storage"),
            ThreadSpawn { target: WorkerTarget::Pool(_), .. } => {
                self.add("submit job", "bounded worker queue");
                self.record(Effect::Allocate, "worker transfer");
                self.record(Effect::RuntimeAllocation, "worker transfer");
            }
            ThreadSpawn { target: WorkerTarget::Dedicated(_), .. } => {
                self.add("create thread", "thread spawn");
                self.record(Effect::Allocate, "thread storage");
                self.record(Effect::RuntimeAllocation, "thread creation");
            }
            Worker(op, _) => match op {
                WorkerOp::Supported | WorkerOp::WasmPark | WorkerOp::Movable | WorkerOp::Transfer => {}
                WorkerOp::Coordinated => self.record(Effect::Suspend, "enter child group"),
                WorkerOp::Team | WorkerOp::Attach => self.add("bind task", "worker team"),
                WorkerOp::GateNew => {
                    self.record(Effect::Allocate, "channel slots");
                    self.record(Effect::Block, "channel creation");
                    self.record(Effect::RuntimeAllocation, "channel gate");
                }
                WorkerOp::Gate => self.record(Effect::Block, "channel synchronization"),
                WorkerOp::Open => {
                    self.add("create thread", "worker pool");
                    self.record(Effect::Allocate, "worker pool");
                    self.record(Effect::RuntimeAllocation, "worker creation");
                }
                WorkerOp::Close => {
                    self.record(Effect::Block, "worker shutdown");
                    self.add("release", "worker pool");
                }
                WorkerOp::Cancel => self.add("request stop", "worker cancellation"),
                WorkerOp::TestOrder | WorkerOp::Ready | WorkerOp::Cancelled
                | WorkerOp::Stat | WorkerOp::Token =>
                    self.add("read scheduler state", "worker state"),
                WorkerOp::Inline => self.add("enter worker", "isolated task context"),
            },
            ThreadJoin(_) => {
                self.record(Effect::Block, "thread join");
                self.add("release", "thread storage");
            }
            // A trusted C function: nothing is known of what it does.
            Foreign(symbol, _) => {
                self.host(format!("extern {symbol}"));
                self.record(Effect::Unknown, "trusted extern call");
            }
            Pause(_) => self.record(Effect::Suspend, "pause"),
            Host(op, place, args) => {
                // A host may inspect any slice passed to it and may fill
                // mutable buffers. Keep the host's own allocation unknown.
                for arg in args {
                    if let Ty::Borrow {
                        mutable,
                        pointee: Pointee::Slice(_),
                    } = arg.ty
                    {
                        self.memory(format!("read slice {}", base(arg)), format!("{op:?}"));
                        if mutable {
                            self.memory(format!("write slice {}", base(arg)), format!("{op:?}"));
                        }
                    }
                }
                let ty = place
                    .as_ref()
                    .map(|p| p.ty)
                    .or_else(|| args.first().map(|v| v.ty));
                let resource = match ty {
                    Some(
                        Ty::Host(h)
                        | Ty::Borrow {
                            pointee: Pointee::Host(h),
                            ..
                        },
                    ) => h.name(),
                    _ => "implicit",
                };
                self.host(format!("{resource} {op:?}"));
            }
            Print(..) => self.host("console write".into()),
            Read(..) => self.host("console read".into()),
            Deref(a, _) => self.memory(format!("read {}", base(a)), "load"),
            SliceAt(a, ..) | SliceIndex(a, ..) | SliceReadLe64(a, ..) => {
                self.memory(format!("read slice {}", base(a)), "load")
            }
            SliceCopy(target, source) => {
                self.memory(format!("read slice {}", base(source)), "copy");
                self.memory(format!("write slice {}", base(target)), "copy");
            }
            SlicePart(slice, ..) | SliceWithin(slice, ..) => {
                if let Ty::Borrow {
                    pointee: Pointee::Slice(id),
                    ..
                } = slice.ty
                    && self.types.is_str(id)
                {
                    self.memory(format!("read slice {}", base(slice)), "text boundary check");
                }
            }
            Exchange(left, right) => {
                for p in [left, right] {
                    self.memory(format!("read place {}", region(p)), "exchange");
                    self.memory(format!("write place {}", region(p)), "exchange");
                }
            }
            ReadPlace(p) | Move { place: p, .. } | Extract { place: p, .. } if p.pointer => {
                self.memory(format!("read place {}", region(p)), "dereference")
            }
            // The visitor handles operands and calls, and trap analysis
            // handles checked arithmetic. Require a decision for new primitives.
            HostArgument(_)
            | Frozen(_) | Compile(..) | StaticStr(_)
            | Unit
            | U64(_)
            | Bool(_)
            | ReadPlace(_)
            | EntryConsole
            | EntryInput
            | EntryAllocator
            | EntryHost(..)
            | EmptyAlloc { .. }
            | Move { .. }
            | Extract { .. }
            | Discard(_)
            | Address(_)
            | Part(..)
            | SliceWhole(..)
            | Stored(..)
            | Aggregate(_)
            | Sum { .. }
            | Repeat(..)
            | Retag(..)
            | Project(..)
            | Index(..)
            | SliceOf(..)
            | SliceLen(_)
            | Widen(_)
            | ProofUtf8(_)
            | Signed(..)
            | Float(..)
            | Bits(..)
            | Not(_)
            | Binary(..)
            | Call(_) => {}
        }
    }
}

/// Direct operations only. The generic fixed point handles call edges,
/// including calls inserted for cleanup.
pub(super) fn direct_flags(types: &super::semantic_types::Types, body: &[Stmt]) -> u8 {
    inspect_body(types, body, true).0
}

fn inspect_body(types: &super::semantic_types::Types, body: &[Stmt], source: bool) -> (u8, Vec<usize>) {
    let mut local = Local {
        instance: 0, source, types,
        direct: BTreeMap::new(), calls: BTreeSet::new(), deferred: BTreeSet::new(),
    };
    local.block(body);
    let flags = [(1, Promise::NoAlloc), (2, Promise::NoBlock), (4, Promise::NoReentry)]
        .into_iter().filter(|(_, p)| local.direct.keys().any(|e| p.excludes(e)))
        .fold(0, |flags, (bit, _)| flags | bit);
    (flags, local.calls.into_iter().collect())
}

/// Check the selected bodies, including calls introduced by lowering.
/// Each recursive component inherits the effects of its outgoing edges.
pub(super) fn check_selected<'a>(
    types: &super::semantic_types::Types,
    bodies: impl Iterator<Item = &'a super::logical_body::Function>,
    facts: &[super::effects::Facts],
) -> Result<(), crate::diagnostic::Diagnostic> {
    if !facts.iter().any(|f| f.excludes != 0) { return Ok(()); }
    let bodies: Vec<_> = bodies.collect();
    let (direct, edges): (Vec<_>, Vec<_>) = bodies.iter()
        .map(|f| inspect_body(types, &f.body, false)).unzip();
    let groups = super::call_graph::components(&edges);
    let mut members = vec![Vec::new(); bodies.len()];
    for (i, &g) in groups.iter().enumerate() { members[g].push(i); }
    let mut flags = vec![0u8; bodies.len()];
    for (g, ids) in members.iter().enumerate() {
        for &i in ids {
            let f = bodies[i];
            let permitted = facts[f.definition.0 as usize].interface_flags(f);
            flags[g] |= direct[i] | permitted.unwrap_or(0);
            for &j in &edges[i] { flags[g] |= flags[groups[j]]; }
        }
    }
    for (i, f) in bodies.iter().enumerate() {
        let conflict = flags[groups[i]] & facts[f.definition.0 as usize].excludes;
        if conflict != 0 {
            let name = ["noalloc", "noblock", "noreentry"][conflict.trailing_zeros() as usize];
            return Err(crate::diagnostic::Diagnostic::new("W0401", f.span.0..f.span.1,
                format!("selected body of `{}` violates `{name}`", f.name)));
        }
    }
    Ok(())
}

// The report runs after specialization. Keep just the relevant method
// permissions while the logical program still owns the source facts.
fn interface_permissions(program: &super::logical_body::Program) -> BTreeMap<FunctionId, u8> {
    program.functions.iter().zip(&program.effects).filter_map(|(f, facts)|
        facts.interface_flags(f).map(|flags| (f.definition, flags))).collect()
}

// Tarjan numbers callees before their callers. Compute the closure once per
// recursive group. A breadth-first traversal then chooses shortest witnesses
// and stops as soon as every reachable effect has been explained.
fn report(
    plan: &Plan,
    held: &caps::Footprint,
    interfaces: &BTreeMap<FunctionId, u8>,
    proved: &BTreeSet<u32>,
    sites: &super::scalar_vc::SiteMap,
    check: Option<(&str, Promise)>,
) -> Result<String, String> {
    let mut matched = false;
    let locals: Vec<_> = plan
        .instances
        .iter()
        .enumerate()
        .map(|(instance, i)| {
            let mut l = Local {
                instance,
                source: false,
                types: &plan.types,
                direct: BTreeMap::new(),
                calls: BTreeSet::new(),
                deferred: BTreeSet::new(),
            };
            l.block(&i.function.body);
            if let Some(&flags) = interfaces.get(&i.definition) {
                let method = "dynamic method permission";
                if flags & 1 != 0 { l.record(Effect::RuntimeAllocation, method); }
                if flags & 2 != 0 { l.record(Effect::Block, method); }
                if flags & 4 != 0 { l.record(Effect::Reenter, method); }
                if i.function.suspends { l.record(Effect::Suspend, method); }
            }
            let reasons = traps::local_reasons(i, proved, sites);
            for r in reasons.split(", ").filter(|s| !s.is_empty()) {
                l.add(format!("trap {r}"), r);
            }
            l
        })
        .collect();
    let edges: Vec<Vec<_>> = locals
        .iter()
        .map(|l| l.calls.iter().copied().collect())
        .collect();
    let groups = super::call_graph::components(&edges);
    let mut members = vec![vec![]; locals.len()];
    for (i, &g) in groups.iter().enumerate() {
        members[g].push(i);
    }
    let mut all = Vec::<BTreeSet<&Effect>>::new();
    for (g, ids) in members.iter().enumerate() {
        let mut effects = BTreeSet::new();
        for &i in ids {
            effects.extend(locals[i].direct.keys());
            for &j in &edges[i] {
                if groups[j] != g {
                    effects.extend(all[groups[j]].iter().copied());
                }
            }
        }
        all.push(effects);
    }
    let names: Vec<_> = plan
        .instances
        .iter()
        .map(|i| plan.instance_name(i))
        .collect();
    let mut out = String::new();
    for (i, instance) in plan.instances.iter().enumerate() {
        if let Some((target, _)) = check {
            if target != names[i] {
                continue;
            }
            matched = true;
        }
        let mut authority = held
            .by_index
            .get(&instance.definition.0)
            .cloned()
            .unwrap_or_default();
        for ty in &instance.function.params {
            authority.extend(caps::described(&plan.types, *ty));
        }
        writeln!(
            out,
            "{} holds [{}]",
            names[i],
            authority.into_iter().collect::<Vec<_>>().join(", ")
        )
        .unwrap();
        for &target in &locals[i].deferred {
            writeln!(out, "  deferred entry {}", names[target]).unwrap();
        }
        let mut remaining = all[groups[i]].clone();
        if remaining.is_empty() {
            out.push_str("  no modeled effects\n");
            continue;
        }
        let mut queue = VecDeque::from([i]);
        let mut prev = BTreeMap::from([(i, i)]);
        while let Some(j) = queue.pop_front() {
            for (effect, op) in &locals[j].direct {
                if !remaining.remove(effect) {
                    continue;
                }
                let mut path = vec![names[j].as_str()];
                let mut k = j;
                while k != i {
                    k = prev[&k];
                    path.push(&names[k]);
                }
                path.reverse();
                let label = effect.label();
                if let Some((target, promise)) = check
                    && promise.excludes(effect)
                {
                    return Err(format!(
                        "{target} cannot establish {promise:?}, {label} via {} ({op})",
                        path.join(" -> ")
                    ));
                }
                writeln!(out, "  {label} via {} ({op})", path.join(" -> ")).unwrap();
            }
            if remaining.is_empty() {
                break;
            }
            for &k in &edges[j] {
                if let std::collections::btree_map::Entry::Vacant(v) = prev.entry(k) {
                    v.insert(j);
                    queue.push_back(k);
                }
            }
        }
        debug_assert!(remaining.is_empty());
    }
    if let Some((target, _)) = check
        && !matched
    {
        return Err(format!("no reachable instance named {target}"));
    }
    Ok(out)
}

#[cfg(test)]
mod interface_evidence;

#[cfg(test)]
mod tests {
    fn inspect(source: &str) -> String {
        checked(source, None).unwrap()
    }
    fn checked(source: &str, check: Option<(&str, super::Promise)>) -> Result<String, String> {
        let syntax = crate::compiler::parse(source).unwrap();
        let logical = crate::compiler::check::program(&syntax).unwrap();
        let held = super::caps::footprint(&logical, super::caps::main_grant(&syntax));
        let interfaces = super::interface_permissions(&logical);
        let plan = crate::compiler::instances::prepare(logical).unwrap();
        super::report(
            &plan,
            &held,
            &interfaces,
            &Default::default(),
            &Default::default(),
            check,
        )
    }

    #[test]
    fn a_default_body_and_its_forwarder_have_distinct_names() {
        let source = include_str!("../../tests/fixtures/source-effects/extension-promises.wy");
        let report = inspect(source.strip_prefix("import console\n").unwrap());
        assert!(report.contains("More.answer<Reading> -> More.answer<Reading> (default)"), "{report}");
        assert!(!report.contains("Moreanswer"), "{report}");
    }

    #[test]
    fn held_authority_is_independent_of_execution() {
        let report = inspect(
            "fn ignore(own: &Allocator) -> U64:\n    return 42\n\nfn main(console: Console<Write>, allocator: Allocator):\n    console.print_int(ignore(&allocator))\n",
        );
        assert!(
            report.contains("ignore holds [Allocator]\n  no modeled effects"),
            "{report}"
        );
        assert!(!report.contains("  allocate via"), "{report}");
        assert!(report.contains("may block via main"), "{report}");
    }

    #[test]
    fn local_numbers_are_scoped_to_each_witness() {
        let report = inspect(
            "fn left(a: &mut U64):\n    *a = 1\n\nfn right(b: &mut U64):\n    *b = 2\n\nfn main(console: Console<Write>):\n    let mut a: U64 = 0\n    let mut b: U64 = 0\n    left(&mut a)\n    right(&mut b)\n    console.print_int(a + b)\n",
        );
        for callee in ["left", "right"] {
            assert!(
                report.contains(&format!("write place local 0 via main -> {callee}")),
                "{report}"
            );
        }
    }

    #[test]
    fn recursive_witness_takes_shortest_path() {
        let report = inspect(
            "fn leaf(x: U64) -> U64:\n    return x * x\n\nfn again(x: U64) -> U64:\n    if x == 0:\n        return leaf(x)\n    return again(0)\n\nfn main(console: Console<Write>):\n    console.print_int(again(1))\n    console.print_int(leaf(2))\n",
        );
        assert!(
            report.contains("trap overflow via main -> leaf"),
            "{report}"
        );
        assert!(
            report.contains("trap overflow via again -> leaf"),
            "{report}"
        );
        assert!(!report.contains("main -> again -> leaf"), "{report}");
    }

    #[test]
    fn promises_follow_calls_and_refuse_unknown_targets() {
        use super::Promise::*;
        let source = "fn log(out: &Console<Write>):\n    out.print_int(1)\n\nfn main(console: Console<Write>):\n    log(&console)\n";
        for promise in [NoAlloc, NoBlock] {
            let reason = checked(source, Some(("main", promise))).unwrap_err();
            assert!(reason.contains("main -> log"), "{reason}");
        }
        assert!(checked(source, Some(("main", NoSuspend))).is_ok());
        assert!(checked(source, Some(("missing", NoReentry))).is_err());
        for promise in [NoAlloc, NoBlock, NoSuspend, NoReentry] {
            assert!(promise.excludes(&super::Effect::Unknown));
        }
        assert!(!NoAlloc.excludes(&super::Effect::Detail("release".into())));
    }
}
