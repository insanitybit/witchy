//! Copy finalized CLIF. Proofs, loans, and nopanic have already been checked in the
//! source definition, and its concrete instance has already selected its checks.
use super::{Result, body::MAX_FRAME_BYTES, error};
use cranelift_codegen::{
    Context,
    inline::{Inline, InlineCommand},
    ir::{self, ExternalName},
};
use cranelift_module::FuncId;
use std::{borrow::Cow, collections::{BTreeMap, BTreeSet}};

mod stack;
pub(super) use stack::{field_address, scaled};
mod literals;
pub(super) mod loan_reads;
pub(super) mod schedule;
pub(super) use literals::Fields;
mod recursion;
mod partial;
use partial::PathKind;
pub(super) use recursion::cheap_entry;
pub(super) mod specialize;
pub(super) use stack::forward_arm_fields;
use stack::{forward_stack_loads, remove_unobserved_stack_stores, stack_address};

// A checked accessor (`Vec.at`: bounds test, lookup, a Result of a reference) is 47
// instructions and calls nothing; at 32 it stayed a call in every loop that reads a vector.
const SMALL_LEAF: usize = 48;
const SMALL_WRAPPER: usize = 16;
// Split-vector helpers call the same narrow operation twice. The record
// loads, two vector constructions and result stores exceed SMALL_WRAPPER
// before stack forwarding. Keep the ordinary caller and frame budgets.
const VECTOR_WRAPPER: usize = 64;

fn split_vector(body: &ir::Function) -> bool {
    if body.dfg.ext_funcs.len() != 2 || body.dfg.num_insts() > VECTOR_WRAPPER {
        return false;
    }
    let mut calls = body.dfg.ext_funcs.values();
    let first = calls.next().unwrap();
    let second = calls.next().unwrap();
    if first.name != second.name {
        return false;
    }
    let sig = &body.dfg.signatures[first.signature];
    sig.params.iter().chain(&sig.returns).any(|a| a.value_type.is_vector())
}
const EXPOSURE_ALLOWANCE: usize = 16;
// What one function may take in, over all its call sites. At 128 the first few sites of a
// long function spent it and the loops further down kept their calls.
const CALLER_BUDGET: usize = 512;

pub(super) struct Candidates {
    paths: BTreeMap<FuncId, partial::Path>,
    bodies: BTreeMap<FuncId, Candidate>,
    /// Every function some candidate's body calls, a candidate or not.
    called: BTreeSet<FuncId>,
    /// The candidates that can reach themselves through the bodies of candidates.
    recursive: BTreeSet<FuncId>,
    pub(super) vector_wrappers: bool,
    selective: bool,
    enabled: bool,
}

/// Properties observed while lowering the candidate. Only propagate
/// an opportunity to its caller when the call actually disappears.
#[derive(Default)]
pub(super) struct Hints {
    pub lane_count: bool,
    pub forwards_lanes: bool,
    pub verified: bool,
    pub word_pairs: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LeafPrice {
    Original,
    Promoted,
    Resolved,
    ForwardedLanes,
}

// The backend's vector rules recover an existing scalar from precisely
// these producers. Price only the extracts known to disappear. Never
// discount the packing instructions or skip evaluating their inputs.
pub(super) fn small_after_forwarding(body: &ir::Function, budget: &mut usize) -> bool {
    use ir::{InstructionData as Data, Opcode as Op, ValueDef};
    let d = &body.dfg;
    let size = d.num_insts();
    if size <= SMALL_LEAF || size > (*budget).min(SMALL_LEAF + EXPOSURE_ALLOWANCE)
        || !d.ext_funcs.is_empty() || !body.global_values.is_empty()
    {
        return false;
    }
    *budget -= size;
    let producer = |v| match d.value_def(d.resolve_aliases(v)) {
        ValueDef::Result(i, 0) => Some(d.insts[i]),
        _ => None,
    };
    let splat = |v| matches!(producer(v), Some(Data::Unary { opcode: Op::Splat, .. }));
    let mut need = size - SMALL_LEAF;
    for i in body.layout.blocks().flat_map(|b| body.layout.block_insts(b)) {
        let Data::BinaryImm8 { opcode: Op::Extractlane, arg, imm } = d.insts[i] else { continue };
        let known = match producer(arg) {
            Some(Data::Unary { opcode: Op::Splat, .. }) => true,
            Some(Data::TernaryImm8 { opcode: Op::Insertlane, args: [base, _], imm: n }) => n == imm || splat(base),
            _ => false,
        };
        if known {
            need -= 1;
            if need == 0 { return true; }
        }
    }
    false
}

struct Candidate {
    price: LeafPrice,
    word_pairs: bool,
    body: ir::Function,
    generated: bool,
    frame: u32,
    limit: usize,
    // A verified wrapper is worthwhile only with room for its leaves.
    min_budget: (usize, u32),
    indirect_result: bool,
}

impl Candidate {
    fn static_dispatch(&self) -> bool {
        !self.body.global_values.is_empty()
            && self.body.dfg.num_insts() > self.limit + EXPOSURE_ALLOWANCE
    }
}

impl Default for Candidates {
    fn default() -> Self {
        let mode = std::env::var("WITCHY_NATIVE_INLINING").ok();
        Self {
            vector_wrappers: false,
            paths: BTreeMap::new(),
            bodies: BTreeMap::new(),
            called: BTreeSet::new(),
            recursive: BTreeSet::new(),
            enabled: mode.as_deref() != Some("off"),
            selective: mode.as_deref() != Some("baseline"),
        }
    }
}

impl Candidates {
    /// The generated input reader owns one private data symbol. The
    /// inliner remaps that symbol and the refill import at each site.
    pub(super) fn input_reader(&mut self, id: FuncId, body: &ir::Function) {
        self.bodies.insert(id, Candidate {
            price: LeafPrice::Original,
            word_pairs: false, body: body.clone(), generated: true, frame: 0, limit: 32, min_budget: (0, 0), indirect_result: false,
        });
        self.registered(id);
    }

    // Cost the complete wrapper with all of its stackless leaves.
    // Existing traps stay in the inlined copy, in evaluation order.
    fn vector_wrapper(&self, body: &ir::Function) -> bool {
        self.vector_wrappers && (1..=4).contains(&body.dfg.ext_funcs.len())
            && matches!(body.signature.returns.as_slice(), [r] if r.value_type == ir::types::I64X2)
            && body.signature.params.iter().any(|p| p.value_type == ir::types::I64X2)
    }

    // A proved no-panic abstraction can be little more than a loop
    // over scalar or vector leaves. The ordinary wrapper threshold sees
    // the calls, but misses that the guards have already been discharged.
    // Inspect only small bodies, and cost *each call site* before copying.
    // No permission to drop a test or to move a load follows from this.
    // A wrapper writing a private result slot can also expose an entire
    // leaf to the consumer. Accept a single leaf or one validated
    // short-return guard plus trivial, stackless accessors.
    // Traps remain in the copy and still execute in the original order.
    fn wrapper_cost(&self, body: &ir::Function, mut bytes: u32, slot: bool) -> Option<(usize, u32)> {
        let mut size = body.dfg.num_insts();
        if !body.global_values.is_empty() || body.dfg.num_values() > 128 {
            return None;
        }
        if slot {
            if size > SMALL_LEAF + EXPOSURE_ALLOWANCE || body.sized_stack_slots.len() > 4
                || !(1..=6).contains(&body.dfg.ext_funcs.len())
                || (self.paths.is_empty() && (body.dfg.ext_funcs.len() > 1
                    || size <= SMALL_WRAPPER + EXPOSURE_ALLOWANCE))
            {
                return None;
            }
        } else if size <= SMALL_WRAPPER || size > SMALL_LEAF || !body.sized_stack_slots.is_empty() {
            return None;
        }
        let allow_checks = !slot && self.vector_wrapper(body);
        let mut guarded = false;
        let mut calls = 0;
        let mut largest = 0;
        for block in body.layout.blocks() {
            for inst in body.layout.block_insts(block) {
                let data = &body.dfg.insts[inst];
                if let ir::InstructionData::Call { func_ref, .. } = data {
                    let ExternalName::User(r) = body.dfg.ext_funcs[*func_ref].name else { return None };
                    let n = &body.params.user_named_funcs()[r];
                    if n.namespace != 0 { return None; }
                    let id = FuncId::from_u32(n.index);
                    calls += 1;
                    if slot && let Some(path) = self.paths.get(&id) {
                        if guarded || !matches!(path.kind, PathKind::Short | PathKind::Resume) { return None; }
                        guarded = true;
                        size += path.body.dfg.num_insts();
                        bytes = bytes.checked_add(path.frame)?;
                    } else {
                        let leaf = self.bodies.get(&id)?;
                        if leaf.generated || leaf.indirect_result || !leaf.body.sized_stack_slots.is_empty()
                            || !leaf.body.dfg.ext_funcs.is_empty() || !leaf.body.global_values.is_empty()
                            || leaf.body.dfg.num_insts() > leaf.limit
                        {
                            return None;
                        }
                        largest = largest.max(leaf.body.dfg.num_insts());
                        size += leaf.body.dfg.num_insts();
                        bytes = bytes.checked_add(leaf.frame)?;
                    }
                    if size > CALLER_BUDGET / 4 || bytes > MAX_FRAME_BYTES / 4 { return None; }
                } else if data.opcode().is_call() || (!slot && !allow_checks && data.opcode().can_trap()) {
                    return None;
                }
            }
        }
        if slot {
            if guarded {
                if largest > 8 || calls > 6 { return None; }
            } else if calls != 1 || body.sized_stack_slots.len() > 2
                || body.dfg.num_insts() <= SMALL_WRAPPER + EXPOSURE_ALLOWANCE
            {
                return None;
            }
        }
        (calls > 0).then_some((size, bytes))
    }

    pub(super) fn consider(
        &mut self,
        id: FuncId,
        body: &ir::Function,
        frame: u32,
        indirect_result: bool,
        hints: Hints,
        special_leaf_budget: &mut usize,
    ) {
        if !self.enabled {
            return;
        }
        // Calls can be remapped by the CLIF inliner. A body that calls is copied with its
        // calls, and those are considered in turn: keep such wrappers smaller than leaves.
        let mut min_budget = (0, 0);
        // A direct two-lane result can hide the same scalar operations
        // as an inlined leaf. Price the whole group before admitting it.
        // Keep the original checks and calls, even for unproved helpers.
        let pair = !hints.verified && !indirect_result && self.selective
            && (body.dfg.ext_funcs.len() == 1 || self.vector_wrapper(body))
            && body.dfg.num_insts() <= *special_leaf_budget
            && matches!(body.signature.returns.as_slice(), [r]
                if matches!(r.value_type, ir::types::I64X2 | ir::types::F64X2));
        let price_wrapper = if indirect_result {
            *special_leaf_budget >= body.dfg.num_insts()
        } else {
            hints.verified || pair
        };
        let limit = if body.dfg.ext_funcs.is_empty() {
            // Counting lanes replaces three mask operations with seven
            // cheaper operations. Keep the same leaf eligibility for one
            // reduction. Charge every instruction to the caller budget.
            SMALL_LEAF + if hints.lane_count { 4 } else { 0 }
        } else if self.selective && split_vector(body) {
            VECTOR_WRAPPER
        } else if self.selective && price_wrapper
            && let Some(size) = self.wrapper_cost(body, frame, indirect_result)
        {
            if indirect_result || pair { *special_leaf_budget -= body.dfg.num_insts(); }
            min_budget = size;
            SMALL_LEAF
        } else {
            SMALL_WRAPPER
        };
        // Only admit symbol globals, which the CLIF inliner can translate.
        let symbols_only = body.global_values.values().all(|gv| {
            matches!(
                gv,
                ir::GlobalValueData::Symbol {
                    name: ExternalName::User(_),
                    ..
                }
            )
        });
        let allowance = if self.selective {
            EXPOSURE_ALLOWANCE
        } else {
            0
        };
        // A large cold arm can hide a cheap return selected by a known
        // argument. Retain a bounded set of such leaves solely for the
        // residual cost check. A stack argument cannot bypass that check.
        let size = body.dfg.num_insts();
        if size > limit + allowance && !body.global_values.is_empty() {
            // A leaf dispatching to static data may grow with the number
            // of symbols in the module. Retain it once, solely to select
            // a constant result. Never inline the full dispatch.
            if !self.selective || !symbols_only || indirect_result
                || size > (*special_leaf_budget).min(512)
                || body.dfg.num_values() > 768 || body.global_values.len() > 48
                || !body.dfg.ext_funcs.is_empty() || body.signature.params.len() != 1
                || body.signature.params[0].value_type != ir::types::I64
                || !(1..=4).contains(&body.signature.returns.len())
                || !body.signature.returns.iter().all(|v| v.value_type == ir::types::I64)
                || !body.layout.entry_block().and_then(|b| body.layout.last_inst(b))
                    .is_some_and(|i| body.dfg.insts[i].opcode() == ir::Opcode::Brif)
            {
                return;
            }
            *special_leaf_budget -= size;
        } else if size > limit + allowance {
            if !self.selective || size > (*special_leaf_budget).min(128)
                || !body.dfg.ext_funcs.is_empty() || !body.global_values.is_empty()
                || !body.sized_stack_slots.is_empty() || indirect_result
                || body.signature.params.len() > 16 || body.dfg.num_values() > 256
            {
                return;
            }
            let Some(term) = body.layout.entry_block().and_then(|b| body.layout.last_inst(b)) else {
                return;
            };
            let ir::InstructionData::Brif { blocks, .. } = body.dfg.insts[term] else { return };
            if !blocks.iter().any(|arm| {
                let block = arm.block(&body.dfg.value_lists);
                body.layout.last_inst(block).is_some_and(|i| body.dfg.insts[i].opcode() == ir::Opcode::Return)
            }) {
                return;
            }
            *special_leaf_budget -= size;
        }
        if symbols_only {
            let mut candidate = Candidate {
                price: if hints.forwards_lanes { LeafPrice::ForwardedLanes } else { LeafPrice::Original },
                word_pairs: hints.word_pairs, body: body.clone(), generated: false, frame, limit, min_budget, indirect_result,
            };
            if candidate.static_dispatch() {
                literals::promote(&mut candidate.body, None);
                remove_unobserved_stack_stores(&mut candidate.body, false);
            }
            self.bodies.insert(id, candidate);
            self.registered(id);
        }
    }

    // A private aggregate can shrink by two instructions per field when
    // its temporary slot is forwarded. Count the surviving instructions
    // for admission. Still charge the full original size and logical frame
    // at every call. Keep any earlier specialization choices intact.
    pub(super) fn consider_promoted(
        &mut self, id: FuncId, body: &ir::Function, frame: u32, budget: &mut usize,
    ) {
        let size = body.dfg.num_insts();
        if !self.selective() || size > (*budget).min(128) || self.bodies.contains_key(&id)
            || !body.dfg.ext_funcs.is_empty() || !body.global_values.is_empty()
            || body.sized_stack_slots.len() > 4 || body.dfg.num_values() > 256
            || body.dfg.alias_regions.len() != 0
        {
            return;
        }
        *budget -= size;
        let live = body.layout.blocks().flat_map(|b| body.layout.block_insts(b)).count();
        if live > SMALL_LEAF + EXPOSURE_ALLOWANCE {
            return;
        }
        self.bodies.insert(id, Candidate {
            price: LeafPrice::Promoted, word_pairs: false, body: body.clone(), generated: false, frame,
            limit: SMALL_LEAF + (size - live), min_budget: (0, 0), indirect_result: true,
        });
        self.registered(id);
    }

    // An abstraction can become a leaf only after its callees have
    // been inlined. A declaration is not an executed call. Reconsider
    // small, direct results before attaching any function-local alias
    // regions. Leave already affordable candidates and recursive edges
    // alone. Keep the allocated instruction count for caller charging.
    pub(super) fn consider_resolved(
        &mut self, id: FuncId, body: &ir::Function, frame: u32, word_pairs: bool, budget: &mut usize,
    ) {
        let d = &body.dfg;
        let size = d.num_insts();
        if !self.selective() || size > (*budget).min(128)
            || !(1..=6).contains(&d.ext_funcs.len()) || d.num_values() > 256
            || !body.global_values.is_empty() || !body.sized_stack_slots.is_empty()
            || d.alias_regions.len() != 0 || body.signature.params.len() > 16
            // Tagged results and vector helpers have separate, caller-
            // sensitive policies. A generic leaf must not bypass them.
            || body.signature.returns.len() > 1 || body.signature.returns.iter().any(|p| p.value_type.is_vector())
            || frame > MAX_FRAME_BYTES / 4 || self.recursive.contains(&id)
            || self.bodies.get(&id).is_some_and(|old| old.generated || old.indirect_result
                || old.min_budget.0 != 0 || old.body.dfg.num_insts() <= old.limit)
        {
            return;
        }
        *budget -= size;
        let mut live = 0;
        for block in body.layout.blocks() {
            for i in body.layout.block_insts(block) {
                live += 1;
                if live > SMALL_LEAF || d.insts[i].opcode().is_call() {
                    return;
                }
            }
        }
        self.bodies.insert(id, Candidate {
            price: LeafPrice::Resolved, body: body.clone(), word_pairs, generated: false,
            frame, limit: size, min_budget: (0, 0), indirect_result: false,
        });
        // No outgoing call can add an edge to the recursion graph.
    }

    /// Note which candidates the new one `id` puts on a cycle. Only a candidate that an
    /// earlier body already calls (or that calls itself) can close one, so most cost nothing.
    fn registered(&mut self, id: FuncId) {
        let calls: Vec<FuncId> = Self::calls(&self.bodies[&id].body).collect();
        self.called.extend(calls);
        if !self.called.contains(&id) {
            return;
        }
        // What `id` reaches through candidates, and who calls whom among them.
        let (mut reached, mut work) = (BTreeSet::from([id]), vec![id]);
        let mut callers = BTreeMap::<FuncId, Vec<FuncId>>::new();
        while let Some(next) = work.pop() {
            for callee in Self::calls(&self.bodies[&next].body).filter(|callee| self.bodies.contains_key(callee)) {
                callers.entry(callee).or_default().push(next);
                if reached.insert(callee) {
                    work.push(callee);
                }
            }
        }
        // Of those, the ones that reach `id` back: with `id`, the new cycles.
        let (mut back, mut work) = (BTreeSet::new(), vec![id]);
        while let Some(next) = work.pop() {
            for &caller in callers.get(&next).into_iter().flatten() {
                if back.insert(caller) {
                    work.push(caller);
                }
            }
        }
        self.recursive.extend(back);
    }

    /// The functions `body` calls.
    pub(super) fn calls(body: &ir::Function) -> impl Iterator<Item = FuncId> + '_ {
        witchy_native_passes::calls(body)
    }

    pub(super) fn enabled(&self) -> bool {
        self.enabled
    }

    pub(super) fn selective(&self) -> bool {
        self.enabled && self.selective
    }

    pub(super) fn inline(&self, context: &mut Context, frame: u32, function: FuncId,
        prepared: &BTreeMap<FuncId, Cow<'_, ir::Function>>, stats: &mut super::optimize::Stats) -> Result<()> {
        let recursive = if stats.special.recursion {
            recursion::candidate(&context.func, function, frame, &mut stats.special)
        } else {
            None
        };
        if (recursive.is_some() || !self.bodies.is_empty() || !self.paths.is_empty()) && !context.func.dfg.ext_funcs.is_empty() {
            let mut exposed_stack = false;
            context
                .inline(Caller {
                    exposed_stack: &mut exposed_stack,
                    candidates: self,
                    recursive: recursive.as_ref(),
                    prepared, stats,
                    function,
                    instructions: CALLER_BUDGET,
                    // Copied stack slots now live in the caller. Charge each
                    // inline site the original callee's full logical frame.
                    frame: MAX_FRAME_BYTES - frame,
                })
                .map_err(error)?;
            merge_global_values(&mut context.func);
            if exposed_stack {
                let work = &mut stats.special;
                let limit = work.budget.saturating_sub(work.visits);
                let mut remaining = limit;
                stats.result_fields = forward_stack_loads(&mut context.func, &stats.result_slots, &mut remaining);
                work.visits += limit - remaining;
                remove_unobserved_stack_stores(&mut context.func, false);
            }
        }
        Ok(())
    }
}

struct Caller<'a> {
    stats: &'a mut super::optimize::Stats,
    prepared: &'a BTreeMap<FuncId, Cow<'a, ir::Function>>,
    candidates: &'a Candidates,
    recursive: Option<&'a recursion::Peel>,
    exposed_stack: &'a mut bool,
    function: FuncId,
    instructions: usize,
    frame: u32,
}

impl<'a> Caller<'a> {
    fn partial(&mut self, callee: FuncId, caller: &ir::Function, site: ir::Inst,
               arguments: &[ir::Value]) -> InlineCommand<'a> {
        // The fallback targets the original or its private continuation.
        // Do not visit that call a second time.
        let work = &mut self.stats.special;
        if let Some(path) = self.candidates.paths.get(&callee)
            && work.clones < work.limit && path.frame <= self.frame
            && path.body.dfg.num_insts() <= self.instructions
            && work.visits + path.body.dfg.num_insts() <= work.budget
            && (!matches!(path.kind, PathKind::Tested { .. }) || specialize::tests_result(caller, site))
        {
            let cost = path.body.dfg.num_insts();
            work.attempts += 1;
            work.visits += cost;
            let decision = match path.kind {
                PathKind::Declined => {
                    work.record(site, "guard-cost");
                    return InlineCommand::KeepCall;
                }
                PathKind::Short => "short-return",
                PathKind::Resume => "short-return-resume",
                PathKind::Tested { word_pairs } => {
                    self.stats.word_pairs |= word_pairs;
                    "tested-return"
                }
            };
            work.clones += 1;
            work.growth += cost;
            work.record(site, decision);
            self.frame -= path.frame;
            self.stats.copied_frame += path.frame;
            self.instructions -= cost;
            let stack = arguments.iter().any(|&v| stack_address(&caller.dfg, v).is_some());
            self.stats.capture_candidate |= stack;
            *self.exposed_stack |= stack;
            return InlineCommand::Inline { callee: Cow::Borrowed(&path.body), visit_callee: false };
        }
        InlineCommand::KeepCall
    }
}

impl Inline for Caller<'_> {
    fn inline(
        &mut self,
        caller: &ir::Function,
        site: ir::Inst,
        _: ir::Opcode,
        callee: ir::FuncRef,
        arguments: &[ir::Value],
    ) -> InlineCommand<'_> {
        let ExternalName::User(reference) = caller.dfg.ext_funcs[callee].name else {
            return InlineCommand::KeepCall;
        };
        // cranelift-module uses namespace zero for function IDs.
        let name = &caller.params.user_named_funcs()[reference];
        if name.namespace != 0 {
            return InlineCommand::KeepCall;
        }
        let callee = FuncId::from_u32(name.index);
        if callee == self.function {
            if let Some(recursion::Peel { body, frame, decision }) = self.recursive
                && self.stats.special.clones < self.stats.special.limit
                && *frame <= self.frame
                && body.dfg.num_insts() <= self.instructions
            {
                let work = &mut self.stats.special;
                work.attempts += 1;
                work.clones += 1;
                work.growth += body.dfg.num_insts();
                work.record(site, decision);
                self.frame -= *frame;
                self.stats.copied_frame += *frame;
                self.instructions -= body.dfg.num_insts();
                return InlineCommand::Inline { callee: Cow::Borrowed(body), visit_callee: false };
            }
            return InlineCommand::KeepCall;
        }
        let Some(candidate @ Candidate {
            price,
            body,
            generated,
            frame,
            limit,
            min_budget,
            indirect_result,
            word_pairs,
        }) = self.candidates.bodies.get(&callee)
        else {
            return self.partial(callee, caller, site, arguments);
        };
        let private_slot = if *indirect_result && self.stats.join_results && self.stats.result_slots.len() < 4
            && let Some((slot, 0)) = arguments.first().and_then(|&v| stack_address(&caller.dfg, v))
            && caller.sized_stack_slots[slot].key.is_none()
        {
            Some(slot)
        } else { None };
        if *price == LeafPrice::Promoted && (private_slot.is_none() || self.stats.special.visits >= self.stats.special.budget) {
            return InlineCommand::KeepCall;
        }
        // The generated reader has a single private cursor. Other calls
        // can introduce new symbols only when a known argument selects
        // static data in a prepared leaf.
        let prepared = self.prepared.get(&callee).map(|f| f.as_ref());
        let known_literal = prepared.filter(|_| {
            arguments.len() == 1 && literals::constant(&caller.dfg, arguments[0])
        });
        macro_rules! literal {
            ($outcome:literal) => {
                if prepared.is_some() && let Some(log) = &mut self.stats.literal_sites {
                    use std::fmt::Write as _;
                    write!(log, ",{site}/fn{}={}", callee.as_u32(), $outcome).unwrap();
                }
            };
        }
        if !generated && known_literal.is_none()
            && (candidate.static_dispatch() || !literals::same_names(caller, body)) {
            literal!("argument");
            return InlineCommand::KeepCall;
        }
        let body = known_literal.unwrap_or(body);
        let cost = body.dfg.num_insts();
        if (!candidate.static_dispatch() && cost > self.instructions) || *frame > self.frame
            || min_budget.0 > self.instructions || min_budget.1 > self.frame
        {
            literal!("budget");
            return InlineCommand::KeepCall;
        }
        // A copied body's calls are considered in turn, and nothing here knows how deep a
        // copy is: a candidate that can reach itself through candidates would be unrolled
        // until the budget was gone. It stays a call (`registered` keeps the set).
        if self.candidates.recursive.contains(&callee) {
            literal!("recursive");
            return InlineCommand::KeepCall;
        }
        // Admit slightly larger bodies when inlining exposes a caller stack
        // argument or indirect result to stack promotion.
        let stack_argument = self.candidates.selective
            && arguments
                .iter()
                .any(|&value| stack_address(&caller.dfg, value).is_some());
        let exposes_stack = self.candidates.selective && (*indirect_result || stack_argument);
        // Allow the same small expansion for an exposed literal as for a stack slot.
        // The caller still pays for every instruction before folding.
        let allow_extra = exposes_stack || (self.candidates.selective && known_literal.is_some());
        let lanes = *price == LeafPrice::ForwardedLanes && !allow_extra && cost > *limit;
        let chosen = if cost > *limit && (!(allow_extra || lanes) || cost > *limit + EXPOSURE_ALLOWANCE) {
            let offer = specialize::Offer {
                body, candidate, candidates: self.candidates,
                instructions: self.instructions, frame_left: self.frame - *frame,
            };
            let Some(copy) = self.stats.special.specialize(caller, site, arguments, offer) else {
                literal!("size");
                return self.partial(callee, caller, site, arguments);
            };
            copy
        } else {
            Cow::Borrowed(body)
        };
        let cost = chosen.dfg.num_insts();
        if known_literal.is_some() {
            literal!("inline");
            self.stats.inlined += 1;
            self.stats.expansion += cost;
            *self.exposed_stack = true;
        }
        *self.exposed_stack |= exposes_stack || *limit == VECTOR_WRAPPER && *price != LeafPrice::Resolved;
        self.stats.capture_candidate |= exposes_stack;
        self.stats.word_pairs |= *word_pairs;
        if let Some(slot) = private_slot {
            self.stats.result_slots.push(slot);
        }
        if *price == LeafPrice::Promoted || *price == LeafPrice::Resolved || lanes {
            self.stats.repriced_leaf = true;
            let reason = if lanes { "forwarded-lanes" } else if *price == LeafPrice::Resolved {
                "resolved-leaf"
            } else { "promoted-leaf" };
            self.stats.special.record(site, reason);
        }
        if self.stats.special.measure && min_budget.0 > 0 && !*indirect_result
            && self.candidates.vector_wrapper(body)
        {
            self.stats.vector_wrapper = true;
            self.stats.special.record(site, "vector-wrapper");
        }
        if *indirect_result && min_budget.0 > 0 {
            self.stats.slot_wrapper = true;
            self.stats.special.record(site, "result-slot-wrapper");
        }
        self.instructions -= cost;
        self.frame -= frame;
        self.stats.copied_frame += frame;
        InlineCommand::Inline {
            callee: chosen,
            // A candidate's body is registered as lowered, with its own calls standing, so the
            // calls a copied body brings are considered here, against the same budgets.
            visit_callee: *price != LeafPrice::Resolved,
        }
    }
}

/// The CLIF inliner copies each global value named by an inlined function.
/// Deduplicate identical definitions so the optimizer recognizes their addresses.
fn merge_global_values(function: &mut ir::Function) {
    let mut first: Vec<(ir::GlobalValue, ir::GlobalValueData)> = Vec::new();
    let mut canonical = BTreeMap::new();
    for (gv, data) in function.global_values.iter() {
        match first.iter().find(|(_, seen)| seen == data) {
            Some(&(earlier, _)) => {
                canonical.insert(gv, earlier);
            }
            None => first.push((gv, data.clone())),
        }
    }
    if canonical.is_empty() {
        return;
    }
    let map = |gv: &mut ir::GlobalValue| {
        if let Some(&earlier) = canonical.get(gv) {
            *gv = earlier;
        }
    };
    // A derived global value (a load or an offset from another) names its base.
    for data in function.global_values.values_mut() {
        match data {
            ir::GlobalValueData::Load { base, .. } | ir::GlobalValueData::IAddImm { base, .. } => map(base),
            _ => {}
        }
    }
    let insts: Vec<ir::Inst> = function.layout.blocks().flat_map(|block| function.layout.block_insts(block)).collect();
    for inst in insts {
        if let ir::InstructionData::UnaryGlobalValue { global_value, .. } = &mut function.dfg.insts[inst] {
            map(global_value);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cranelift_codegen::ir::{self, AbiParam, ExtFuncData, InstBuilder, Signature, UserExternalName, UserFuncName, types::I64};
    use cranelift_codegen::cursor::Cursor;
    use cranelift_codegen::isa::CallConv;

    #[test]
    fn leaf_pricing_requires_enough_forwardable_lanes_and_fuel() {
        use ir::types::I64X2;
        for example in ["inserted", "splat", "other", "unknown", "short", "oversized"] {
            let mut f = ir::Function::new();
            f.signature.params.push(AbiParam::new(I64X2));
            f.signature.returns.push(AbiParam::new(I64));
            let b = f.dfg.make_block();
            f.layout.append_block(b);
            let input = f.dfg.append_block_param(b, I64X2);
            let mut c = cranelift_codegen::cursor::FuncCursor::new(&mut f).at_bottom(b);
            let x = c.ins().iconst(I64, 5);
            let mut pair = if example == "other" || example == "splat" {
                c.ins().splat(I64X2, x)
            } else {
                input
            };
            if example != "unknown" && example != "splat" {
                pair = c.ins().insertlane(pair, x, 1);
            }
            let mut sum = c.ins().extractlane(pair, u8::from(example != "other"));
            let size = SMALL_LEAF + match example {
                "oversized" => EXPOSURE_ALLOWANCE + 1,
                "short" => 2,
                _ => 1,
            };
            while c.func.dfg.num_insts() + 1 < size {
                sum = c.ins().iadd(sum, x);
            }
            c.ins().return_(&[sum]);
            let mut fuel = size - 1;
            assert!(!small_after_forwarding(&f, &mut fuel));
            assert_eq!(fuel, size - 1);
            fuel = size;
            assert_eq!(small_after_forwarding(&f, &mut fuel),
                matches!(example, "inserted" | "splat" | "other"), "{example}");
            assert_eq!(fuel, if example == "oversized" { size } else { 0 });
        }
    }

    /// A small function `id` that calls each of `calls` once.
    fn body(id: u32, calls: &[u32]) -> ir::Function {
        let mut signature = Signature::new(CallConv::SystemV);
        signature.returns.push(AbiParam::new(I64));
        let mut function = ir::Function::with_name_signature(UserFuncName::user(0, id), signature.clone());
        let block = function.dfg.make_block();
        function.layout.append_block(block);
        let mut pos = cranelift_codegen::cursor::FuncCursor::new(&mut function).at_bottom(block);
        let mut sum = pos.ins().iconst(I64, 1);
        for &callee in calls {
            let name = pos.func.declare_imported_user_function(UserExternalName::new(0, callee));
            let signature = pos.func.import_signature(signature.clone());
            let callee = pos.func.import_function(ExtFuncData { name: ExternalName::User(name), signature, colocated: true, patchable: false });
            let call = pos.ins().call(callee, &[]);
            let result = pos.func.dfg.inst_results(call)[0];
            sum = pos.ins().iadd(sum, result);
        }
        pos.ins().return_(&[sum]);
        function
    }

    fn candidates(bodies: &[(u32, &[u32])]) -> Candidates {
        let mut candidates = Candidates {
            paths: BTreeMap::new(), bodies: BTreeMap::new(),
            called: BTreeSet::new(), recursive: BTreeSet::new(),
            vector_wrappers: false, selective: true, enabled: true,
        };
        for &(id, calls) in bodies {
            candidates.consider(FuncId::from_u32(id), &body(id, calls), 0, false, Hints::default(), &mut 0);
            assert!(candidates.bodies.contains_key(&FuncId::from_u32(id)), "{id} is small enough to be a candidate");
        }
        candidates
    }

    #[test]
    fn call_constants_must_precede_their_uses_in_entry() {
        use cranelift_codegen::{cursor::FuncCursor, settings};
        let mut list = candidates(&[(1, &[])]);
        // Only the oversized-callee test is relevant to preparation.
        list.bodies.get_mut(&FuncId::from_u32(1)).unwrap().limit = 1;
        let mut f = ir::Function::with_name_signature(UserFuncName::user(0, 0), Signature::new(CallConv::SystemV));
        let block = f.dfg.make_block();
        f.layout.append_block(block);
        let name = f.declare_imported_user_function(UserExternalName::new(0, 1));
        let mut sig = Signature::new(CallConv::SystemV);
        sig.params.push(AbiParam::new(I64));
        let signature = f.import_signature(sig);
        let callee = f.import_function(ExtFuncData {
            name: ExternalName::User(name), signature, colocated: true, patchable: false,
        });
        let mut pos = FuncCursor::new(&mut f).at_bottom(block);
        let one = pos.ins().iconst(I64, 1);
        let two = pos.ins().iadd(one, one);
        let literal = pos.ins().call(callee, &[one]);
        let before = pos.ins().call(callee, &[two]);
        let known = pos.ins().iconst(I64, 2);
        let after = pos.ins().call(callee, &[two]);
        let _duplicate = pos.ins().iconst(I64, 1);
        pos.ins().return_(&[]);
        let mut work = specialize::Work::default();
        work.budget = 256;
        work.residual = true;
        work.prepare(&list, &mut f);
        assert_eq!(f.dfg.inst_args(literal), &[one]);
        assert_eq!(f.dfg.inst_args(before), &[two]);
        assert_eq!(f.dfg.inst_args(after), &[known]);
        cranelift_codegen::verify_function(&f, &settings::Flags::new(settings::builder())).unwrap();
    }

    #[test]
    fn reprice_surviving_leaf_with_original_frame_and_instruction_costs() {
        use cranelift_codegen::{cursor::FuncCursor, settings};
        use crate::compiler::native::optimize::Stats;
        let mut list = candidates(&[]);
        let leaf = FuncId::from_u32(1);
        let helper = FuncId::from_u32(2);
        list.consider(leaf, &body(1, &[]), 40, false, Hints::default(), &mut 0);
        let mut wrapper = body(2, &[1]);
        let block = wrapper.layout.entry_block().unwrap();
        let last = wrapper.layout.last_inst(block).unwrap();
        let mut p = FuncCursor::new(&mut wrapper).at_inst(last);
        for n in 0..18 { p.ins().iconst(I64, n); }
        list.consider(helper, &wrapper, 16, false, Hints::default(), &mut 0);
        let original = list.bodies[&helper].limit;
        assert_eq!(original, SMALL_WRAPPER);
        // A live call still makes this a wrapper.
        list.consider_resolved(helper, &wrapper, 16, false, &mut 256);
        assert_eq!(list.bodies[&helper].limit, original);
        let mut cx = Context::for_function(wrapper);
        let mut stats = Stats::default();
        list.inline(&mut cx, 16, helper, &BTreeMap::new(), &mut stats).unwrap();
        assert_eq!(stats.copied_frame, 40);
        let total = 16 + stats.copied_frame;
        let cost = cx.func.dfg.num_insts();
        assert!(!cx.func.dfg.ext_funcs.is_empty());
        list.consider_resolved(helper, &cx.func, total, false, &mut (cost - 1));
        assert_eq!(list.bodies[&helper].limit, original);
        let mut fuel = cost;
        list.consider_resolved(helper, &cx.func, total, false, &mut fuel);
        assert_eq!(fuel, 0);
        assert_eq!(list.bodies[&helper].limit, cost);
        assert_eq!(list.bodies[&helper].frame, 56);
        for free in [55, 56] {
            let mut caller = Context::for_function(body(3, &[2]));
            let mut stats = Stats::default();
            list.inline(&mut caller, MAX_FRAME_BYTES - free, FuncId::from_u32(3),
                &BTreeMap::new(), &mut stats).unwrap();
            assert_eq!(stats.repriced_leaf, free == 56);
            assert_eq!(caller.func.display().to_string().contains("call fn"), free < 56);
            cranelift_codegen::verify_function(&caller.func, &settings::Flags::new(settings::builder())).unwrap();
        }
    }

    #[test]
    fn proof_coverage_can_expose_only_a_small_complete_group_of_leaves() {
        let leaves = [(1, &[][..])];
        let mut c = candidates(&leaves);
        let id = FuncId::from_u32(2);
        let wrapper = body(2, &[1; 10]);
        let cost = wrapper.dfg.num_insts() + 10 * body(1, &[]).dfg.num_insts();
        assert_eq!(c.wrapper_cost(&wrapper, 8, false), Some((cost, 8)));
        c.consider(id, &wrapper, 0, false, Hints::default(), &mut 0);
        assert_eq!(c.bodies[&id].limit, SMALL_WRAPPER);
        c.consider(id, &wrapper, 0, false, Hints { verified: true, ..Hints::default() }, &mut 0);
        assert_eq!(c.bodies[&id].limit, SMALL_LEAF);
        assert_eq!(c.bodies[&id].min_budget, (cost, 0));
        // No recursion, unknown calls, or expansion past the total budget.
        assert_eq!(c.wrapper_cost(&body(3, &[2; 10]), 0, false), None);
        assert_eq!(c.wrapper_cost(&body(4, &[5; 10]), 0, false), None);
        assert_eq!(c.wrapper_cost(&wrapper, MAX_FRAME_BYTES / 4 + 1, false), None);
        let mut larger = body(6, &[]);
        let block = larger.layout.entry_block().unwrap();
        let last = larger.layout.last_inst(block).unwrap();
        let mut pos = cranelift_codegen::cursor::FuncCursor::new(&mut larger).at_inst(last);
        for i in 0..16 { pos.ins().iconst(I64, i); }
        c.consider(FuncId::from_u32(6), &larger, 0, false, Hints { verified: true, ..Hints::default() }, &mut 0);
        assert_eq!(c.wrapper_cost(&body(7, &[6; 10]), 0, false), None);
    }

    #[test]
    fn a_candidate_that_reaches_itself_is_recursive() {
        // 1 calls itself; 2 and 3 call each other; 4 calls 5 calls 6, and 7 calls the pair.
        let all = candidates(&[(1, &[1]), (2, &[3]), (3, &[2]), (4, &[5]), (5, &[6]), (6, &[]), (7, &[2, 6])]);
        let recursive = |all: &Candidates| all.recursive.iter().map(|id| id.as_u32()).collect::<Vec<u32>>();
        assert_eq!(recursive(&all), [1, 2, 3]);
        // Whatever order they are met in: a cycle of three closed by its first, middle or last.
        for order in [[1, 2, 3], [3, 2, 1], [2, 3, 1], [1, 3, 2]] {
            let calls = |id: u32| -> &[u32] { [&[2][..], &[3], &[1]][id as usize - 1] };
            let ring = candidates(&order.map(|id| (id, calls(id))));
            assert_eq!(recursive(&ring), [1, 2, 3], "met in the order {order:?}");
        }
        // A callee that is no candidate is never copied, so a cycle through it unrolls nothing.
        assert!(recursive(&candidates(&[(2, &[3])])).is_empty());
    }

    /// A function whose first name is the heap, and which reads its first word.
    fn reads_the_heap(id: u32) -> (ir::Function, ir::Block, ir::Value) {
        let mut signature = Signature::new(CallConv::SystemV);
        signature.returns.push(AbiParam::new(I64));
        let mut function = ir::Function::with_name_signature(UserFuncName::user(0, id), signature);
        let name = function.declare_imported_user_function(UserExternalName::new(1, 0));
        let heap = function.create_global_value(ir::GlobalValueData::Symbol { name: ExternalName::User(name), offset: 0.into(), colocated: false, tls: false });
        let block = function.dfg.make_block();
        function.layout.append_block(block);
        let mut pos = cranelift_codegen::cursor::FuncCursor::new(&mut function).at_bottom(block);
        let table = pos.ins().symbol_value(I64, heap);
        let word = pos.ins().load(I64, ir::MemFlagsData::new(), table, 0);
        (function, block, word)
    }

    #[test]
    fn a_prepared_leaf_keeps_its_symbol_when_the_caller_names_a_function_first() {
        use cranelift_codegen::cursor::FuncCursor;

        let (mut leaf, block, word) = reads_the_heap(1);
        leaf.signature.params.push(AbiParam::new(I64));
        let index = leaf.dfg.append_block_param(block, I64);
        let mut pos = FuncCursor::new(&mut leaf).at_bottom(block);
        // Just past the ordinary leaf limit, as for a literal table with multiple arms.
        let mut value = word;
        for _ in 0..SMALL_LEAF {
            value = pos.ins().iadd(value, index);
        }
        pos.ins().return_(&[value]);
        let mut candidates = candidates(&[]);
        candidates.consider(FuncId::from_u32(1), &leaf, 0, false, Hints::default(), &mut 0);

        let mut caller = ir::Function::new();
        caller.signature.returns.push(AbiParam::new(I64));
        let name = caller.declare_imported_user_function(UserExternalName::new(0, 1));
        let signature = caller.import_signature(leaf.signature.clone());
        let callee = caller.import_function(ExtFuncData {
            name: ExternalName::User(name), signature, colocated: true, patchable: false,
        });
        let entry = caller.dfg.make_block();
        caller.layout.append_block(entry);
        let mut pos = FuncCursor::new(&mut caller).at_bottom(entry);
        let arg = pos.ins().iconst(I64, 3);
        let call = pos.ins().call(callee, &[arg]);
        let value = pos.func.dfg.inst_results(call)[0];
        pos.ins().return_(&[value]);

        let mut stats = Default::default();
        let prepared = candidates.prepare_literals(&mut caller, &mut stats, &mut 256);
        let mut context = Context::for_function(caller);
        candidates.inline(&mut context, 0, FuncId::from_u32(0), &prepared, &mut stats).unwrap();
        assert_eq!(stats.inlined, 1);
        let symbol = context.func.global_values.values().next().unwrap();
        let ir::GlobalValueData::Symbol { name: ExternalName::User(id), .. } = symbol else { panic!() };
        assert_eq!(context.func.params.user_named_funcs()[*id], UserExternalName::new(1, 0));
    }

    #[test]
    fn inlined_bodies_name_the_heap_through_one_global_value() {
        let (mut leaf, block, word) = reads_the_heap(1);
        cranelift_codegen::cursor::FuncCursor::new(&mut leaf).at_bottom(block).ins().return_(&[word]);
        let mut candidates = candidates(&[]);
        candidates.consider(FuncId::from_u32(1), &leaf, 0, false, Hints::default(), &mut 0);

        // The caller reads the heap itself and calls the leaf twice.
        let (mut caller, block, word) = reads_the_heap(0);
        let mut pos = cranelift_codegen::cursor::FuncCursor::new(&mut caller).at_bottom(block);
        let mut sum = word;
        for _ in 0..2 {
            let name = pos.func.declare_imported_user_function(UserExternalName::new(0, 1));
            let signature = pos.func.import_signature(leaf.signature.clone());
            let callee = pos.func.import_function(ExtFuncData { name: ExternalName::User(name), signature, colocated: true, patchable: false });
            let call = pos.ins().call(callee, &[]);
            let result = pos.func.dfg.inst_results(call)[0];
            sum = pos.ins().iadd(sum, result);
        }
        pos.ins().return_(&[sum]);
        let mut context = Context::for_function(caller);
        candidates.inline(&mut context, 0, FuncId::from_u32(0), &BTreeMap::new(), &mut Default::default()).expect("inlines");

        let named = |function: &ir::Function| -> BTreeSet<ir::GlobalValue> {
            function.layout.blocks().flat_map(|block| function.layout.block_insts(block)).filter_map(|inst| match function.dfg.insts[inst] {
                ir::InstructionData::UnaryGlobalValue { global_value, .. } => Some(global_value),
                ir::InstructionData::Call { .. } => panic!("both calls are inlined"),
                _ => None,
            }).collect()
        };
        assert_eq!(named(&context.func).len(), 1, "three reads of the heap, one name for it");

        // So the mid-end sees the three reads as one.
        let mut flags = cranelift_codegen::settings::builder();
        cranelift_codegen::settings::Configurable::set(&mut flags, "opt_level", "speed").expect("a setting");
        let isa = cranelift_codegen::isa::lookup(target_lexicon::Triple::host()).expect("native ISA").finish(cranelift_codegen::settings::Flags::new(flags)).expect("an isa");
        context.optimize(&*isa, &mut Default::default()).expect("optimizes");
        let loads = context.func.layout.blocks().flat_map(|block| context.func.layout.block_insts(block)).filter(|&inst| context.func.dfg.insts[inst].opcode() == ir::Opcode::Load).count();
        assert_eq!(loads, 1);
    }

    #[test]
    fn a_name_at_another_offset_is_another_global_value() {
        let (mut function, block, word) = reads_the_heap(0);
        let name = function.declare_imported_user_function(UserExternalName::new(1, 0));
        let symbol = |offset: i64| ir::GlobalValueData::Symbol { name: ExternalName::User(name), offset: offset.into(), colocated: false, tls: false };
        let (same, further) = (function.create_global_value(symbol(0)), function.create_global_value(symbol(8)));
        let mut pos = cranelift_codegen::cursor::FuncCursor::new(&mut function).at_bottom(block);
        let a = pos.ins().symbol_value(I64, same);
        let b = pos.ins().symbol_value(I64, further);
        let sum = pos.ins().iadd(a, b);
        let sum = pos.ins().iadd(sum, word);
        pos.ins().return_(&[sum]);
        merge_global_values(&mut function);
        let named: Vec<ir::GlobalValue> = function.layout.blocks().flat_map(|block| function.layout.block_insts(block)).filter_map(|inst| match function.dfg.insts[inst] {
            ir::InstructionData::UnaryGlobalValue { global_value, .. } => Some(global_value),
            _ => None,
        }).collect();
        assert_eq!(named[0], named[1], "the same name at the same offset is one global value");
        assert_ne!(named[1], named[2], "an offset of 8 is another address");
    }
}

// Once direct callbacks have been inlined their private environment can
// become visible across loop back edges. Keep the original call order.
pub(super) fn captures(f: &mut ir::Function, fields: Fields, sites: Option<&mut String>) -> usize {
    let loads = literals::promote_fields(f, 64, fields, sites);
    if loads != 0 {
        remove_unobserved_stack_stores(f, fields != Fields::Words);
    }
    loads
}

// A wide local used through only a few projections can be cheaper to
// promote than a small, heavily reused one. Bound the number of resulting
// live fields and reuse the ordinary escape, overlap and join checks.
pub(super) fn sparse_candidate(f: &ir::Function) -> bool {
    // The escape and overlap proof is per slot. A small temporary or
    // an address-taken scalar beside the array need not veto the array.
    (1..=4).contains(&f.sized_stack_slots.len())
        && f.dfg.num_insts() <= 512
        && f.sized_stack_slots.values().any(|s| s.size > 64)
        && f.sized_stack_slots.values().all(|s| s.size <= 512 && s.key.is_none())
        && (1..=8).contains(
            &f.layout
                .blocks()
                .flat_map(|b| f.layout.block_insts(b))
                .filter(|&i| f.dfg.insts[i].opcode() == ir::Opcode::Load)
                .take(9)
                .count(),
        )
}

pub(super) fn sparse_fields(f: &mut ir::Function, sites: Option<&mut String>) -> usize {
    literals::promote_fields(f, 512, Fields::Typed, sites)
}

#[cfg(test)]
mod address_test {
    use crate::compiler::native::{alias::Flow, induction::{merge_columns, Columns}};
    use cranelift_codegen::{ir::{Function, AbiParam, InstBuilder, types::I64}, cursor::{Cursor, FuncCursor}, settings};
    #[test]
    fn a_forwarded_address_still_requires_a_private_initialized_field() {
        use crate::compiler::native::inline::{Fields, captures};
        use cranelift_codegen::ir::{MemFlagsData, StackSlotData, StackSlotKind};
        let flags = settings::Flags::new(settings::builder());
        for case in ["private", "different", "escape", "bypass", "budget"] {
            let mut f = Function::new();
            f.signature.params.resize(2, AbiParam::new(I64));
            f.signature.returns.push(AbiParam::new(I64));
            let [entry, init, join] = std::array::from_fn(|_| {
                let b = f.dfg.make_block();
                f.layout.append_block(b);
                b
            });
            let seed = f.dfg.append_block_param(entry, I64);
            let other = f.dfg.append_block_param(entry, I64);
            let address = f.dfg.append_block_param(join, I64);
            let slot = f.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 8, 3));
            let mut c = FuncCursor::new(&mut f).at_bottom(entry);
            let ptr = c.ins().stack_addr(I64, slot, 0);
            if case == "bypass" {
                c.ins().brif(seed, init, &[], join, &[ptr.into()]);
            } else {
                c.ins().jump(init, &[]);
            }
            c.goto_bottom(init);
            c.ins().store(MemFlagsData::new(), seed, ptr, 0);
            let second = if case == "different" { other } else { ptr };
            c.ins().brif(seed, join, &[ptr.into()], join, &[second.into()]);
            c.goto_bottom(join);
            let word = c.ins().load(I64, MemFlagsData::new(), address, 0);
            c.ins().return_(&[if case == "escape" { address } else { word }]);
            assert_eq!(captures(&mut f, Fields::Typed, None), 0);
            let flow = Flow::new(&f);
            let mut fuel = if case == "budget" { f.dfg.num_insts() } else { 128 };
            let result = merge_columns(&mut f, &flow, &mut fuel, None, None, Columns::PrivateAddresses);
            assert_eq!(result.exposed_frame, !matches!(case, "different" | "budget"), "{case}");
            assert_eq!(result.removed, usize::from(result.exposed_frame));
            assert_eq!(captures(&mut f, Fields::Typed, None), usize::from(case == "private"), "{case}");
            cranelift_codegen::verify_function(&f, &flags).unwrap();
        }
    }

}
