//! Demand-driven queries on the immutable, verified specialization graph.
//! A completed scalar call can supply a later identical call across
//! transparent control flow. Its first execution remains observable, including any trap.
//! No summary here authorizes speculation, motion or arbitrary deletion.
use super::{Function, alias::Root, demand::Input, regions::plain_place};
use crate::compiler::{
    call_graph,
    instances::Plan,
    logical_place::{Place, Projection},
    logical_body::{Binary, Bits, Expr, Pointee, Stmt, Ty, Value},
};
use cranelift_codegen::ir::{self, ExternalName, InstructionData as Data};
use std::collections::BTreeMap;

const READ: u32 = 1;
const WRITE: u32 = 1 << 1;
const RETAIN: u32 = 1 << 2;
const ESCAPE: u32 = 1 << 3;
const TRANSFER: u32 = 1 << 4;
const ALLOCATE: u32 = 1 << 5;
const RELEASE: u32 = 1 << 6;
const HOST: u32 = 1 << 7;
const TRAP: u32 = 1 << 8;
const FAILURE: u32 = 1 << 9;
const SUSPEND: u32 = 1 << 10;
const BLOCK: u32 = 1 << 11;
const CALLBACK: u32 = 1 << 12;
const REENTRY: u32 = 1 << 13;
const CANCEL: u32 = 1 << 14;
const CLEANUP: u32 = 1 << 15;
const DIVERGE: u32 = 1 << 16;
const UNKNOWN: u32 = READ
    | WRITE
    | RETAIN
    | ESCAPE
    | TRANSFER
    | ALLOCATE
    | RELEASE
    | HOST
    | TRAP
    | FAILURE
    | SUSPEND
    | BLOCK
    | CALLBACK
    | REENTRY
    | CANCEL
    | CLEANUP
    | DIVERGE;

#[derive(Default, Copy, Clone)]
struct Summary {
    may: u32,
    held: bool,
    captured: bool,
    reachable: bool,
    ambient: bool,
    delegated: bool,
    exercised: bool,
}

impl Summary {
    const TOP: Self = Self {
        may: UNKNOWN,
        held: true,
        captured: true,
        reachable: true,
        ambient: true,
        delegated: true,
        exercised: true,
    };

    fn include(&mut self, other: Self) {
        self.may |= other.may;
        // Holding and capture describe this signature. Reachability
        // and exercise include all downstream calls.
        self.delegated |= other.held || other.captured;
        self.reachable |= other.reachable;
        self.ambient |= other.ambient;
        self.exercised |= other.exercised;
    }

    // A completed task-context read cannot change an earlier result.
    // Keep the query itself, including any dependent trap or control flow.
    fn preserves_results(self) -> bool {
        !self.exercised && self.may & !(TRAP | READ) == 0
    }

    fn repeatable(self) -> bool {
        !self.ambient && self.preserves_results()
    }
}

fn scalar(ty: Ty) -> bool {
    matches!(ty, Ty::Unsigned(_) | Ty::I64 | Ty::Bool | Ty::Unit)
}

// Shared authority may be carried through a private signature. Only
// scalar expressions and forwarding are transparent. Mutable captures,
// ambient grants and operations on a handle are barriers.
fn grant(ty: Ty) -> bool {
    matches!(
        ty,
        Ty::Borrow {
            mutable: false,
            pointee: Pointee::Console | Pointee::Input | Pointee::Allocator | Pointee::Host(_)
        }
    )
}

fn shared(ty: Ty) -> bool {
    matches!(
        ty,
        Ty::Borrow {
            mutable: false,
            pointee: Pointee::Aggregate(_)
        }
    )
}

fn shared_slice(ty: Ty) -> bool {
    matches!(ty, Ty::Borrow { mutable: false, pointee: Pointee::Slice(_) })
}

struct Local<'a> {
    projected: bool,
    // Fixed local types distinguish record places from slice descriptors.
    shared_roots: u64,
    live_borrows: u64,
    facts: Summary,
    calls: Vec<usize>,
    fuel: &'a mut usize,
    refused: &'a mut bool,
}

// Scheduling only. No effect or termination fact is inferred from this
// subgraph. Source leaves are already available and need no second visit.
pub(super) fn helper_order(
    plan: &Plan,
    leaves: &[bool],
    roots: &[usize],
    fuel: &mut usize,
) -> Option<Vec<usize>> {
    let mut slots = BTreeMap::new();
    let mut ids = Vec::new();
    let mut edges = Vec::new();
    let add = |id, slots: &mut BTreeMap<usize, usize>, ids: &mut Vec<usize>| {
        if let Some(&slot) = slots.get(&id) {
            return Some(slot);
        }
        let slot = ids.len();
        if slot == 256 {
            return None;
        }
        slots.insert(id, slot);
        ids.push(id);
        Some(slot)
    };
    for &root in roots {
        add(root, &mut slots, &mut ids)?;
    }
    while edges.len() < ids.len() {
        let id = ids[edges.len()];
        let f = &plan.instances.get(id)?.function;
        let mut calls = Vec::new();
        let mut refused = false;
        let mut local = Local {
            refused: &mut refused,
            projected: false,
            shared_roots: 0,
            live_borrows: 0,
            facts: Summary::default(),
            calls: Vec::new(),
            fuel,
        };
        local.charge(0)?;
        if id != plan.main as usize && scalar(f.result) && f.body.len() <= 16
            && !f.suspends && !f.required && local.block(&f.body, 0).is_some()
        {
            for target in local.calls {
                let definition = plan.instances.get(target)?.definition.0 as usize;
                if !leaves[definition] && target != plan.main as usize {
                    calls.push(add(target, &mut slots, &mut ids)?);
                }
            }
        }
        // An unsupported body is opaque. Reject a partial walk even
        // at the last root, but accept a completed final visit.
        if refused {
            return None;
        }
        edges.push(calls);
    }
    let components = call_graph::components(&edges);
    // Tarjan finishes callees first. Preserve reverse discovery within
    // recursive components and leave cycle rejection to the inliner.
    let mut order = (0..ids.len()).collect::<Vec<_>>();
    order.sort_unstable_by_key(|&i| (components[i], std::cmp::Reverse(ids[i])));
    Some(order.into_iter().map(|i| ids[i]).collect())
}

impl Local<'_> {
    fn reserve(&mut self, count: usize) -> Option<()> {
        let Some(left) = self.fuel.checked_sub(count) else {
            *self.refused = true;
            return None;
        };
        *self.fuel = left;
        Some(())
    }

    fn charge(&mut self, depth: usize) -> Option<()> {
        self.reserve(1)?;
        (depth <= 48).then_some(())
    }

    fn block(&mut self, body: &[Stmt], depth: usize) -> Option<()> {
        for statement in body {
            self.charge(depth)?;
            match statement {
                Stmt::Set(id, e) => {
                    // The expression must validate using only earlier bindings.
                    // Keep provenance only after validating the complete initializer.
                    self.expr(e, depth + 1)?;
                    if shared_slice(e.ty) || shared(e.ty) {
                        self.live_borrows |= 1u64.checked_shl(*id)?;
                    }
                }
                Stmt::Eval(e) => self.expr(e, depth + 1)?,
                Stmt::Return(e, drops, _) if drops.is_empty() => self.expr(e, depth + 1)?,
                Stmt::Expire(ids) => {
                    if self.live_borrows != 0 {
                        self.reserve(ids.len())?;
                        for id in ids {
                            self.live_borrows &= !1u64.checked_shl(*id)?;
                        }
                    }
                }
                Stmt::Break | Stmt::Continue => {}
                Stmt::StorePlace(_, p, op, e)
                    if !p.pointer && p.projections.is_empty() && scalar(p.ty) =>
                {
                    if op.is_some() {
                        self.facts.may |= TRAP;
                    }
                    self.expr(e, depth + 1)?;
                }
                Stmt::If(e, yes, no) => {
                    self.expr(e, depth + 1)?;
                    let entry = self.live_borrows;
                    self.block(yes, depth + 1)?;
                    let taken = self.live_borrows;
                    self.live_borrows = entry;
                    self.block(no, depth + 1)?;
                    self.live_borrows &= taken;
                }
                Stmt::While(e, loop_body, _) => {
                    self.facts.may |= DIVERGE;
                    self.expr(e, depth + 1)?;
                    let entry = self.live_borrows;
                    self.block(loop_body, depth + 1)?;
                    self.live_borrows &= entry;
                }
                Stmt::Trap(_) => self.facts.may |= TRAP,
                _ => return None,
            }
        }
        Some(())
    }

    // Named borrows must derive from admitted parameters on every path.
    fn known_borrow(&self, e: &Expr) -> bool {
        matches!(&e.kind, Value::ReadPlace(p)
            if !p.pointer && p.projections.is_empty() && p.root < 64
                && self.live_borrows & (1u64 << p.root) != 0)
    }

    // Forming a view or reborrow evaluates each subscript even when the
    // callee never reads the payload. Only follow checked shared roots.
    fn shared_place(&mut self, p: &Place, depth: usize) -> Option<()> {
        if !p.pointer || p.mutable || p.root >= 64
            || self.shared_roots & self.live_borrows & (1u64 << p.root) == 0 || p.projections.len() > 4
        {
            return None;
        }
        for step in &p.projections {
            if let Projection::Index { value, .. } = step {
                self.facts.may |= TRAP;
                self.expr(value, depth + 1)?;
            }
        }
        Some(())
    }

    fn expr(&mut self, e: &Expr, depth: usize) -> Option<()> {
        self.charge(depth)?;
        if (shared_slice(e.ty) || shared(e.ty)) && self.known_borrow(e) {
            return Some(());
        }
        if shared(e.ty) {
            return match &e.kind {
                Value::Address(p) if self.projected => self.shared_place(p, depth),
                _ => None,
            };
        }
        if shared_slice(e.ty) {
            // A subview retains its original shared root. Validate the
            // entire chain, including computations of both endpoints.
            // Text boundary validation may itself read payload bytes.
            match &e.kind {
                Value::SliceOf(place, _) if self.projected => {
                    return self.shared_place(place, depth);
                }
                Value::SlicePart(base, lo, hi, _) | Value::SliceWithin(base, lo, hi, _)
                    if self.projected && base.ty == e.ty =>
                {
                    self.facts.may |= READ | TRAP;
                    self.expr(base, depth + 1)?;
                    self.expr(lo, depth + 1)?;
                    return self.expr(hi, depth + 1);
                }
                _ => return None,
            }
        }
        if !scalar(e.ty) && !grant(e.ty) {
            return None;
        }
        match &e.kind {
            Value::Address(p) if p.projections.is_empty() && grant(e.ty) => {}
            Value::Address(p) if self.projected && grant(e.ty) => {
                self.shared_place(p, depth)?;
            }
            Value::Unit | Value::U64(_) | Value::Bool(_) => {}
            Value::ReadPlace(p) if !p.pointer && p.projections.is_empty() => {}
            Value::ReadPlace(p) if scalar(p.ty) && !p.projections.is_empty() => {
                if !self.projected && !matches!(p.projections.as_slice(), [Projection::Field { .. }]) {
                    return None;
                }
                self.shared_place(p, depth)?;
                self.facts.may |= READ;
            }
            Value::SliceLen(slice) if shared_slice(slice.ty) => self.expr(slice, depth + 1)?,
            Value::SliceIndex(slice, index, _) | Value::SliceReadLe64(slice, index, _)
                if shared_slice(slice.ty) && scalar(e.ty) =>
            {
                // A completed read proves its own bounds on repetition.
                // Keep the first call and account for every index effect.
                self.facts.may |= READ | TRAP;
                self.expr(slice, depth + 1)?;
                self.expr(index, depth + 1)?;
            }
            Value::Print(receiver, ..) | Value::Read(receiver, _) => {
                // Both operations load the token before touching the stream.
                // Input also writes the shared read-ahead cursor, even when
                // a buffered byte avoids a host call.
                if !receiver.projections.is_empty() {
                    if !self.projected {
                        return None;
                    }
                    self.shared_place(receiver, depth)?;
                }
                self.facts.exercised = true;
                self.facts.may |= READ | HOST | WRITE | BLOCK | TRAP | FAILURE;
                if let Value::Print(_, number, _) = &e.kind {
                    self.expr(number, depth + 1)?;
                } else {
                    // An interrupted input read can retry indefinitely.
                    self.facts.may |= DIVERGE;
                }
            }
            Value::InTask | Value::TaskWord => {
                // The current task is implicit. No parameter grants access,
                // and different resumptions can observe different words.
                self.facts.ambient = true;
                self.facts.reachable = true;
                self.facts.may |= READ;
            }
            Value::Not(x) | Value::Widen(x) | Value::Discard(x) => self.expr(x, depth + 1)?,
            Value::Binary(_, op, a, b) => {
                if matches!(
                    op,
                    Binary::Add | Binary::Sub | Binary::Mul | Binary::Div | Binary::Rem
                ) {
                    self.facts.may |= TRAP;
                }
                self.expr(a, depth + 1)?;
                self.expr(b, depth + 1)?;
            }
            Value::Bits(_, Bits::Packed(_), _) => return None,
            Value::Bits(_, _, args) | Value::Signed(_, args) => {
                self.facts.may |= TRAP;
                for arg in args {
                    self.expr(arg, depth + 1)?;
                }
            }
            Value::Call(c) => {
                self.calls.push(c.instance? as usize);
                for arg in &c.args {
                    self.facts.delegated |= grant(arg.ty);
                    self.expr(arg, depth + 1)?;
                }
            }
            // Unknown operands may also exercise arbitrary authority.
            // Do not conclude transparency from an empty parameter list.
            _ => return None,
        }
        Some(())
    }
}

#[derive(Default)]
pub(super) struct Queries {
    projected: bool,
    cache: BTreeMap<usize, Summary>,
    pub(super) remaining: usize,
    refused: bool,
}

impl Queries {
    pub(super) fn new(ceiling: usize, projected: bool) -> Self {
        Self {
            projected,
            remaining: ceiling.min(65536),
            ..Self::default()
        }
    }

    fn query(&mut self, plan: &Plan, root: usize) -> Summary {
        if let Some(&known) = self.cache.get(&root) {
            return known;
        }
        let limit = self.remaining.min(2048);
        let mut fuel = limit;
        let result = self.discover(plan, root, &mut fuel).unwrap_or(Summary::TOP);
        self.remaining -= limit - fuel;
        self.cache.insert(root, result);
        result
    }

    fn discover(&mut self, plan: &Plan, root: usize, fuel: &mut usize) -> Option<Summary> {
        let mut ids = vec![root];
        let mut edges = Vec::new();
        let mut summaries = Vec::new();
        while summaries.len() < ids.len() {
            let i = ids[summaries.len()];
            let f = &plan.instances.get(i)?.function;
            let mut local = Local {
                refused: &mut self.refused,
                projected: self.projected,
                shared_roots: 0,
                live_borrows: 0,
                facts: Summary::default(),
                calls: Vec::new(),
                fuel,
            };
            local.charge(0)?;
            if f.suspends
                || f.required
                || !scalar(f.result)
                || f.locals.len() > 64
                || !f.addressed.is_empty()
                || !f.overwrites.is_empty()
                || f.params.len() > 8
            {
                return None;
            }
            for (index, l) in f.locals.iter().enumerate() {
                if self.projected && shared_slice(l.ty) && !l.mutable {
                    let Ty::Borrow { pointee: Pointee::Slice(id), .. } = l.ty else {
                        return None;
                    };
                    if !scalar(plan.types.slice_element(id)) {
                        return None;
                    }
                    if f.params.get(index) == Some(&l.ty) {
                        local.live_borrows |= 1u64 << index;
                    }
                } else if shared(l.ty) && !l.mutable {
                    local.shared_roots |= 1u64 << index;
                    if f.params.get(index) != Some(&l.ty) {
                        if !self.projected {
                            return None;
                        }
                        // Only validated copies and projections can bind this local.
                        continue;
                    }
                    let Ty::Borrow { pointee, .. } = l.ty else {
                        return None;
                    };
                    let record = plan.types.get(pointee.ty())?;
                    local.facts.held |= plan.types.nominal(pointee.ty())
                        .is_some_and(|name| plan.types.grantable.contains(name));
                    let flat = matches!(record.kind, crate::compiler::semantic_types::Kind::Record(_))
                        && record.fields.len() <= 16
                        && record.fields.iter().all(|field| {
                            if self.projected && matches!(field.ty, Ty::Console | Ty::Input | Ty::Allocator) {
                                local.facts.captured = true;
                                true
                            } else {
                                scalar(field.ty)
                            }
                        });
                    if !flat {
                        if !self.projected {
                            return None;
                        }
                        // Validate even unused fields. No owner, view or
                        // address can hide in the shared root.
                        let layout = super::layout::Layout::new(&plan.types);
                        let limit = (*local.fuel).min(32);
                        let mut left = limit;
                        let plain = super::body::aggregates::numeric_tree_with_budget(
                            &layout, pointee.ty(), 4, &mut left, local.refused,
                            &mut |ty| {
                                // A nested capability is held by the shared
                                // root. Its use still needs an expression
                                // summary and can forbid call reuse.
                                let grant = matches!(ty, Ty::Console | Ty::Input | Ty::Allocator);
                                local.facts.captured |= grant;
                                grant
                            },
                        );
                        *local.fuel -= limit - left;
                        if !plain.ok()? {
                            return None;
                        }
                    }
                    local.live_borrows |= 1u64 << index;
                } else if !scalar(l.ty) && !grant(l.ty) {
                    return None;
                }
            }
            local.facts.held |= f.params.iter().copied().any(grant);
            local.facts.reachable = local.facts.held || local.facts.captured;
            local.block(&f.body, 0)?;
            let mut targets = Vec::new();
            for child in local.calls {
                if let Some(&cached) = self.cache.get(&child) {
                    local.facts.include(cached);
                } else if let Some(index) = ids.iter().position(|&v| v == child) {
                    targets.push(index);
                } else {
                    if ids.len() >= 32 {
                        return None;
                    }
                    targets.push(ids.len());
                    ids.push(child);
                }
            }
            edges.push(targets);
            summaries.push(local.facts);
        }
        // Tarjan numbers callees first. Reject recursion as a whole and
        // propagate its unknown effects to every dependent caller.
        let components = call_graph::components(&edges);
        let mut ordered = (0..ids.len()).collect::<Vec<_>>();
        ordered.sort_unstable_by_key(|&i| components[i]);
        for i in ordered {
            let mut facts = summaries[i];
            for &target in &edges[i] {
                if components[target] >= components[i] {
                    facts = Summary::TOP;
                    break;
                }
                facts.include(summaries[target]);
            }
            summaries[i] = facts;
            self.cache.insert(ids[i], facts);
        }
        Some(summaries[0])
    }
}

#[derive(Default)]
pub(super) struct Counts {
    pub considered: usize,
    pub reused: usize,
    pub details: String,
}

// A completed call can survive a plain store if every possible
// memory input comes from another loan. Match the actual private ABI,
// rejecting hidden carriers and any ambiguous provenance.
// The ordinary repeatability check still applies at the second call.
fn separate(
    f: &ir::Function,
    roots: &[(ir::Value, Root)],
    written: u64,
    call: ir::Inst,
    params: &[Ty],
    inputs: &[Input],
) -> bool {
    if params.len() != inputs.len() || params.len() > 8 {
        return false;
    }
    let mut args = f.dfg.inst_args(call).iter();
    for (&ty, &input) in params.iter().zip(inputs) {
        match input {
            Input::Constant(_) | Input::Omit => continue,
            Input::Fields(_) | Input::Address => return false,
            Input::All => {}
        }
        let Some(&arg) = args.next() else { return false };
        if scalar(ty) && ty != Ty::Unit {
            continue;
        }
        // A full shared slice passes address then extent. Only the address
        // carries a loan. Require it to resolve to a plain entry aggregate
        // (for example a fixed array field). The later equality check still
        // compares both operands, including the evaluated length.
        if shared_slice(ty) {
            if args.next().is_none() {
                return false;
            }
        } else if !shared(ty) {
            return false;
        }
        if !plain_place(f, None, roots, arg, false)
            .is_some_and(|(read, _)| read & written == 0)
        {
            return false;
        }
    }
    args.next().is_none()
}

type History = [Option<(usize, ir::Inst)>; 4];

impl Queries {
    // Histories are newest first. A different call on one arm may be
    // skipped only if it completed without changing observable state.
    // Keep the original dominating instruction, never a sibling result.
    fn intersect(&mut self, plan: &Plan, left: History, right: History) -> History {
        if left == right {
            return left;
        }
        let mut common = [None; 4];
        if !left.iter().flatten().any(|entry| right.contains(&Some(*entry))) {
            return common;
        }
        let mut transparent = |history: &History| {
            history.iter().take_while(|entry| {
                entry.is_some_and(|(id, _)| self.query(plan, id).preserves_results())
            }).count()
        };
        let a = transparent(&left);
        let b = transparent(&right);
        for (slot, entry) in common.iter_mut().zip(left[..a].iter().filter(|e| right[..b].contains(e))) {
            *slot = *entry;
        }
        common
    }

    pub(super) fn run(
        &mut self,
        plan: &Plan,
        functions: &[Function],
        f: &mut ir::Function,
        roots: &[(ir::Value, Root)],
        regions: &super::regions::Regions,
        stats: &mut Counts,
        report: bool,
        interleaved: bool,
        joined: bool,
    ) -> &'static str {
        let n = f.dfg.num_insts();
        if f.dfg.ext_funcs.len() < 2 {
            return "few-calls";
        }
        if n > 2048 || n > self.remaining || f.dfg.ext_funcs.len() > 64 {
            return "budget";
        }
        // A collision in this inexpensive filter only causes a real scan.
        let mut seen = 0u64;
        let mut repeat = false;
        for ext in f.dfg.ext_funcs.values() {
            if let ExternalName::User(name) = ext.name {
                let name = &f.params.user_named_funcs()[name];
                if name.namespace != 0 {
                    continue;
                }
                let bit = 1u64 << (name.index % 64);
                if seen & bit != 0 {
                    repeat = true;
                    break;
                }
                seen |= bit;
            }
        }
        if !repeat {
            return "distinct";
        }
        self.refused = false;
        self.remaining -= n;
        let mut changes: Vec<(ir::Inst, ir::Inst)> = Vec::new();
        let mut invalidated = false;
        let mut argument_limit = if joined { 256 } else { 0 };
        let cfg = (interleaved && f.layout.blocks().nth(1).is_some())
            .then(|| cranelift_codegen::flowgraph::ControlFlowGraph::with_function(f));
        let mut exits = BTreeMap::<ir::Block, History>::new();
        for block in f.layout.blocks() {
            // Keep only live calls. Check intervening effects lazily on
            // an operand match, never as a consequence of holding a grant.
            // All paths must have completed the same retained instructions.
            // A missing predecessor (including a backedge) closes the window.
            let mut recent = cfg.as_ref().and_then(|cfg| {
                let mut preds = cfg.pred_iter(block);
                let mut common = *exits.get(&preds.next()?.block)?;
                for pred in preds {
                    common = self.intersect(plan, common, *exits.get(&pred.block)?);
                    common[0]?;
                }
                Some(common)
            }).unwrap_or([None; 4]);
            for inst in f.layout.block_insts(block) {
                let d = &f.dfg;
                let op = d.insts[inst].opcode();
                if interleaved && recent[0].is_some() && (op.can_store() || op.is_call()) {
                    let change = (roots.len() <= 32)
                        .then(|| regions.change(f, roots, inst)).flatten();
                    if change.is_some() || matches!(d.insts[inst], Data::Store { .. })
                        || regions.ordinary_writer(f, inst)
                    {
                        // Invalidate each result against its own read set.
                        // A discarded call still executed. Only look through
                        // it to older results if its effects are transparent.
                        let mut kept = 0;
                        for pos in 0..recent.len() {
                            let Some((id, first)) = recent[pos] else { break };
                            // A normal store cannot change an SSA operand.
                            // Without a region proof, retain only completed
                            // computations independent of memory contents.
                            let disjoint = change.as_ref().is_some_and(|change| {
                                separate(f, roots, change.mask, first,
                                    &plan.instances[id].function.params, &functions[id].inputs)
                                    || regions.preserves_reads(f, roots, functions[id].id, first, change)
                            });
                            let mut independent = || {
                                let facts = self.query(plan, id);
                                facts.repeatable() && facts.may & READ == 0
                            };
                            let keep = disjoint || independent();
                            if report {
                                use std::fmt::Write;
                                let reason = if disjoint { "disjoint" }
                                    else if keep { "independent" } else { "invalidate" };
                                let _ = write!(stats.details, "{inst}/{first}={reason}|");
                            }
                            if keep {
                                recent[kept] = recent[pos];
                                kept += 1;
                            } else {
                                invalidated = true;
                                if recent.get(pos + 1).is_some_and(Option::is_some)
                                    && !self.query(plan, id).preserves_results()
                                {
                                    break;
                                }
                            }
                        }
                        recent[kept..].fill(None);
                        continue;
                    }
                }
                let Data::Call { func_ref, args, .. } = d.insts[inst] else {
                    // Unknown storage, atomics and indirect calls end the window.
                    if op.is_call()
                        || op.can_store()
                        || matches!(
                            op,
                            ir::Opcode::Fence | ir::Opcode::AtomicLoad | ir::Opcode::StackSwitch
                        )
                    {
                        recent.fill(None);
                    }
                    continue;
                };
                let ExternalName::User(name) = d.ext_funcs[func_ref].name else {
                    recent.fill(None);
                    continue;
                };
                let name = &f.params.user_named_funcs()[name];
                if name.namespace != 0 {
                    recent.fill(None);
                    continue;
                }
                let Ok(i) = functions.binary_search_by_key(&name.index, |v| v.id.as_u32()) else {
                    recent.fill(None);
                    continue;
                };
                let callee = &functions[i];
                // Equal addresses do not show that the records are equal.
                if callee.inputs.contains(&Input::Address) {
                    recent.fill(None);
                    continue;
                }
                if i == plan.main as usize
                    || callee.indirect_result()
                    || callee.result_fields.is_some()
                    || !scalar(callee.result)
                    || d.inst_results(inst).len() != 1
                {
                    recent.fill(None);
                    continue;
                }
                let args = args.as_slice(&d.value_lists);
                if args.len() > 8 {
                    recent.fill(None);
                    continue;
                }
                let width = if interleaved { recent.len() } else { 1 };
                let available = self.remaining.min(argument_limit);
                let mut argument_fuel = available;
                let mut denied = false;
                let matched = recent[..width]
                    .iter()
                    .enumerate()
                    .find_map(|(pos, &entry)| {
                        let (target, first) = entry?;
                        if target != i { return None; }
                        // A pending inner substitution also establishes
                        // equality for its consumer. Use only completed
                        // decisions and leave the DFG intact until commit.
                        let resolve = |v| {
                            let v = d.resolve_aliases(v);
                            if joined && let ir::ValueDef::Result(producer, 0) = d.value_def(v)
                                && let Some(&(_, kept)) = changes.iter().rev().take(4)
                                    .find(|&&(removed, _)| removed == producer)
                            {
                                return d.inst_results(kept)[0];
                            }
                            v
                        };
                        let earlier = d.inst_args(first);
                        (earlier.len() == args.len() && earlier.iter().zip(args).all(|(&x, &y)| {
                            super::scalar::same_value_with_budget(f, x, y, &mut argument_fuel, &mut denied, &resolve)
                        })).then_some((pos, first))
                    });
                self.refused |= joined && denied && matched.is_none();
                let work = available - argument_fuel;
                argument_limit -= work;
                self.remaining -= work;
                let Some((pos, first)) = matched else {
                    recent.rotate_right(1);
                    recent[0] = Some((i, inst));
                    continue;
                };
                let summary = self.query(plan, i);
                stats.considered += 1;
                if report {
                    use std::fmt::Write;
                    let _ = write!(
                        stats.details,
                        "{inst}->{i}:may={:x},held={},delegated={},exercised={},captured={},reachable={},ambient={}|",
                        summary.may, summary.held, summary.delegated, summary.exercised,
                        summary.captured, summary.reachable, summary.ambient
                    );
                }
                // Only the candidate disappears. Intervening calls need
                // to preserve its operands, even if their own results vary.
                let transparent = summary.repeatable()
                    && recent[..pos].iter().all(|entry| {
                        entry.is_some_and(|(id, _)| self.query(plan, id).preserves_results())
                    });
                if report {
                    use std::fmt::Write;
                    if pos != 0 {
                        let _ = write!(stats.details, "between={pos},transparent={transparent}|");
                    }
                    let outcome = if transparent { "reuse" } else { "effects" };
                    let _ = write!(stats.details, "{inst}={outcome}({first})|");
                }
                if transparent {
                    changes.push((inst, first));
                } else {
                    recent.rotate_right(1);
                    recent[0] = Some((i, inst));
                }
            }
            if cfg.is_some() && recent[0].is_some() {
                exits.insert(block, recent);
            }
        }
        stats.reused = changes.len();
        for (inst, first) in changes {
            f.dfg.replace_with_aliases(inst, first);
            f.layout.remove_inst(inst);
        }
        if stats.reused > 0 {
            "applied"
        } else if self.refused {
            "budget"
        } else if stats.considered > 0 {
            "effects"
        } else if invalidated {
            "invalidated"
        } else {
            "different-operands"
        }
    }
}
