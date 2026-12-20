//! Borrow-derived alias regions (on by default; `WITCHY_NATIVE_ALIAS=0` when compiling turns
//! them off).
//!
//! Cranelift's alias analysis lets a store to one region leave loads of every other region
//! alone. It forwards a load from an earlier identical load or store when no store to that
//! region comes between, and at a loop's header when no store in the loop is to that
//! region. Its contract is the frontend's: one memory location is only ever accessed under
//! one region. In 0.138.1 a store with no region is a barrier to every region (`classify`),
//! but a load with no region is in a region of its own and is forwarded across stores tagged
//! with any region. For that reason tag every heap access or none, except for
//! terminal stores to an indirect result. Those stores remain barriers.
//! Also keep independent explicit frame slots separate. Cranelift's
//! stack_load and stack_store builders expand to plain memory accesses
//! through stack_addr and take exactly the same region as an inlined loan.
//!
//! The regions here come from the loan rule. A `&mut` parameter's storage is reached through
//! no other parameter while the call runs, and a `&` parameter's storage is not written while
//! it is lent. Besides views of plain values, admit records with plain fields or
//! direct allocations of plain data at fixed offsets, including nested records.
//! A direct allocation issues no key, link or weak
//! reference (`body/storage.rs`), so its owner field is the only way to it. Everything such a
//! parameter reaches is then one hop away: the record itself and the allocations its owner
//! fields point to. Also admit the data pointer of a slice of plain elements
//! and first-hop shared references and slices held in shared records.
//! An exclusive slice borrows its whole accessible range, including subviews.
//! Shared slices may overlap each other, shared records, their allocations,
//! and literals. They use one read-only group. No slice establishes a minimum
//! size or licenses moving a load before a guard.
//!
//! Each access is classified by where its address comes from, looking through block
//! parameters that only ever receive one value, and through the lane of a tagged join (a
//! `Result` of a reference: a tag and an address) where a test of the tag that excludes every
//! other arm stands between the join and each use of the lane (see `same`). No address is
//! classified from what an access would do on a path where it does not run.
//!
//! * `param + c` for a trusted parameter: that parameter's record.
//! * `load(param + owner_offset) + i`: an element reached through a known pointer field.
//! * `stack_addr`: one explicit frame slot. No incoming argument reaches
//!   a fresh local, even when a slice-using function has been inlined.
//!   Every offset of a slot belongs to the same region. A call receiving
//!   an address fences all regions. A returned address of unknown origin
//!   vetoes classification if it is dereferenced.
//!
//! Each `&mut` parameter's record and payloads are regions of its own. All `&`
//! parameters share one group, since two of them may be the same storage
//! (`f(v.at(0), &v)` reaches one location through a view and a payload).
//! A buffer belongs to the parameter whose owner field named it,
//! and for an exclusive record each direct allocation can also be
//! identified by its field while no call can change that association.
//! A buffer must keep its owner between fences. Reject a store that
//! could write an owner field, including a plain store implementing
//! `memory.exchange` of two owners. A buffer
//! may change owner inside a call (freeing, allocating, growing and moving are all runtime
//! calls), since a call fences every region. A store to a `&` parameter's region, or any access
//! classified otherwise, also leaves the whole function without regions.
//!
//! Cranelift 0.138.1 uses the regions for redundant-load elimination and also for dead-store
//! elimination (a tagged store is dead when no load of its region comes before the next store to
//! the same address), so the regions must be disjoint between fences for both. A record written at
//! a variable offset (a fixed array) relies on the index being in bounds: checked by
//! `index_address`, or proved. The entry block is never a branch target (the verifier refuses it),
//! so an entry-block parameter is the caller's value throughout.
use super::regions::Regions;
use cranelift_codegen::ir::{self, AliasRegionData, InstructionData, Opcode, Value};
use cranelift_codegen::dominator_tree::DominatorTree;
use cranelift_codegen::flowgraph::ControlFlowGraph;
use cranelift_codegen::entity::{SecondaryMap, packed_option::PackedOption};
use smallvec::SmallVec;
use std::collections::{BTreeMap, BTreeSet};

/// An owner field's size (a pointer), and the widest store: a store overlapping an owner field
/// is refused.
const OWNER: i64 = 8;
const WIDEST: i64 = 16;

// Bound temporary tags as well as the backend's table of regions per
// block. On large functions the original untagged IR remains valid.
const MAX_ACCESSES: usize = 16_384;
const MAX_REGION_BLOCKS: usize = 65_536;
const MAX_TAG_INPUTS: usize = 65_536;
const MAX_ADDRESS_DEPTH: u8 = 64;
const MAX_STEPS: u32 = 1_000_000;

/// On unless `WITCHY_NATIVE_ALIAS=0`.
pub(super) fn enabled() -> bool {
    std::env::var_os("WITCHY_NATIVE_ALIAS").is_none_or(|value| value != "0")
}

/// The byte offsets in `owners` name direct allocations and, for a shared
/// parameter only, shared loans. No shared pointer grants exclusive access.
#[derive(Clone, Debug)]
pub(super) struct Root {
    pub bytes: u32,
    pub mutable: bool,
    pub owners: BTreeSet<i64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Group {
    Shared,
    Unique(u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Region {
    Frame(ir::StackSlot),
    Record(Group),
    Payload(Group),
    Owned(u32, i64),
}

/// CLIF represents both a slice address and a byte offset as i64. Remember
/// which entry values lowering knows are numeric. A parameter outside this
/// small set keeps its original conservative treatment. In particular,
/// absence from the loan roots alone says nothing about an argument.
#[derive(Clone, Copy, Default)]
pub(super) struct NumericInputs(u64);

impl NumericInputs {
    pub(super) fn insert(&mut self, value: Value) {
        self.0 |= 1u64.checked_shl(value.as_u32()).unwrap_or(0);
    }

    fn contains(self, value: Value) -> bool {
        self.0 != 0 && self.0 & 1u64.checked_shl(value.as_u32()).unwrap_or(0) != 0
    }
}

/// Why a function was left without regions, or how many accesses it tagged.
pub(super) type Outcome = std::result::Result<usize, String>;

/// Tag every heap access of `function` (after inlining) with its region, or none of them.
pub(super) struct Flow {
    pub(super) cfg: ControlFlowGraph,
    pub(super) domtree: DominatorTree,
    same: Joins,
    canonical: bool,
}

impl Flow {
    #[cfg(test)]
    pub(super) fn new(function: &ir::Function) -> Self {
        Self::with_joins(function, true)
    }

    pub(super) fn with_joins(function: &ir::Function, canonical: bool) -> Self {
        Self::control_only(function).with_arguments(function, canonical)
    }

    // Late scalar clients have no heap annotation to perform. They
    // only consume equivalences on executable edges, never tagged lanes.
    pub(super) fn for_scalars(function: &ir::Function) -> Self {
        let mut flow = Self::control_only(function);
        flow.canonical = true;
        flow.refresh_scalar(function, false);
        flow
    }

    // The control graph must already describe this function. Threading
    // leaves no incoming-value facts behind, so build them only here.
    pub(super) fn with_arguments(mut self, function: &ir::Function, canonical: bool) -> Self {
        self.canonical = canonical;
        self.refresh_arguments(function);
        self
    }

    // Argument edits retain the same terminators and destinations.
    // Heap annotation still needs all predecessors and tagged lanes.
    pub(super) fn refresh_arguments(&mut self, function: &ir::Function) {
        self.refresh(function, false, false);
    }

    // Scalar and guard consumers only query reachable equivalences.
    // Rebuild control facts first if any successor changed.
    pub(super) fn refresh_scalar(&mut self, function: &ir::Function, edges_changed: bool) {
        self.refresh(function, edges_changed, true);
    }

    // Column compaction reads the CFG and current edge operands directly.
    // Drop stale equivalences until the argument edits have finished.
    pub(super) fn refresh_control(&mut self, function: &ir::Function) {
        self.same.clear();
        self.cfg.compute(function);
        self.domtree.compute(function, &self.cfg);
    }

    // Only consumers that skip unreachable blocks can discard their
    // incoming values. Keep every predecessor for heap annotation and
    // for the original guard walk when dominator reasoning is disabled.
    pub(super) fn refresh(&mut self, function: &ir::Function, edges_changed: bool, reachable_only: bool) {
        if edges_changed {
            self.refresh_control(function);
        } else {
            self.same.clear();
        }
        populate(&mut self.same, function, &self.cfg, reachable_only.then_some(&self.domtree), self.canonical);
    }

    // Control-only clients cannot query incoming-value equivalences.
    pub(super) fn control_only(function: &ir::Function) -> Self {
        let cfg = ControlFlowGraph::with_function(function);
        let domtree = DominatorTree::with_function(function, &cfg);
        Self { cfg, domtree, same: Joins::default(), canonical: false }
    }

    // Value numbering can replace the incoming definition after the
    // forwarding map was built. Resolve that replacement at the point
    // of use. Argument or successor edits still require a refresh.
    pub(super) fn resolved(&self, f: &ir::Function, value: Value) -> Value {
        let v = f.dfg.resolve_aliases(value);
        let root = self.invariant(v);
        if root == v || !self.canonical { root } else { f.dfg.resolve_aliases(root) }
    }

    pub(super) fn invariant(&self, mut value: Value) -> Value {
        for _ in 0..if self.canonical { 1 } else { 16 } {
            let Some(next) = self.same.one[value].expand() else { break };
            value = next;
        }
        value
    }
}

#[cfg(test)]
pub(super) fn annotate(function: &mut ir::Function, roots: &[(Value, Root)]) -> Outcome {
    annotate_with(function, roots, &[], NumericInputs::default(), &Flow::new(function))
}

#[cfg(test)]
pub(super) fn annotate_with(
    function: &mut ir::Function,
    roots: &[(Value, Root)],
    views: &[(Value, Root)],
    numbers: NumericInputs,
    flow: &Flow,
) -> Outcome {
    annotate_fields(function, roots, views, numbers, flow, Some(&Regions::default()), false)
}

pub(super) fn annotate_fields(
    function: &mut ir::Function,
    roots: &[(Value, Root)],
    views: &[(Value, Root)],
    numbers: NumericInputs,
    flow: &Flow,
    summaries: Option<&Regions>,
    indirect_result: bool,
) -> Outcome {
    let Flow { cfg, domtree, same, .. } = flow;
    let roots: BTreeMap<Value, (u32, &Root)> = roots.iter().chain(views).enumerate().map(|(i, (value, root))| (*value, (i as u32, root))).collect();
    let group = |index: u32, root: &Root| if root.mutable { Group::Unique(index) } else { Group::Shared };
    let analysis = Analysis { steps: std::cell::Cell::new(0), function, cfg, domtree, same, roots: &roots, numbers, tested: Default::default() };

    // A shared slice may be a view into read-only data, including one
    // reached through a record. Use the shared group on both paths.
    let borrowed_data = roots.values().any(|(_, root)| !root.mutable);
    // Bound the extra regions in Cranelift's per-block tables. Large
    // frames retain the original barriers on all frame stores.
    let frame = function.sized_stack_slots.len() <= 16;
    // Only a mutable record has exclusive direct owners. Shared fields
    // can also be views. A call could exchange allocations behind the
    // two fields while a pointer loaded earlier is still live.
    let mut separate = summaries.is_some() && roots.values().any(|(_, r)| r.mutable && r.owners.len() > 1);
    let output = if separate && indirect_result {
        function.layout.entry_block().and_then(|entry| function.dfg.block_params(entry).first().copied())
    } else {
        None
    };
    let mut tagged = Vec::new();
    for block in function.layout.blocks() {
        let mut returning = false;
        for inst in function.layout.block_insts(block) {
            let data = &function.dfg.insts[inst];
            let opcode = data.opcode();
            if opcode.is_call() || matches!(opcode, Opcode::StackSwitch | Opcode::Fence) {
                if returning { return Err(format!("{inst}: call after a result store")); }
                if separate && !summaries.is_some_and(|calls| calls.read_only_call(function, inst)) {
                    separate = false;
                }
            }
            // Leave the indirect output untagged. Only a write-only
            // tail in a terminal block qualifies. No other memory
            // access can follow, even if the result aliases an input.
            if let InstructionData::Store { opcode: Opcode::Store, args, .. } = data
                && Some(args[1]) == output
            {
                returning = true;
                continue;
            }
            if returning && (opcode.can_load() || opcode.can_store() || opcode.is_terminator() && opcode != Opcode::Return) {
                return Err(format!("{inst}: nonterminal result write"));
            }
            // `bitcast` carries flags (for lane order) and touches no memory.
            if data.memflags().is_none() || !(opcode.can_load() || opcode.can_store()) {
                continue;
            }
            let store = opcode.can_store();
            if !matches!(data, InstructionData::Load { .. } | InstructionData::Store { .. }) {
                return Err(format!("{opcode} is not a plain load or store"));
            }
            let (address, offset) = match *data {
                InstructionData::Load { arg, offset, .. } => (arg, i64::from(i32::from(offset))),
                InstructionData::Store { args, offset, .. } => (args[1], i64::from(i32::from(offset))),
                _ => unreachable!(),
            };
            let Some(place) = analysis.pointer(address, block, 0) else {
                return Err(format!("{inst}: an address with no single base"));
            };
            let Some(constant) = place.constant.checked_add(offset) else {
                return Err(format!("{inst}: offset out of range"));
            };
            let region = match analysis.base(place.base, place.at, 0) {
                Base::Frame(slot) if frame => Region::Frame(slot),
                Base::Frame(_) => continue,
                Base::Literal if !store && borrowed_data => Region::Record(Group::Shared),
                Base::Literal if !store => continue,
                Base::Literal => return Err(format!("{inst}: a store to data")),
                Base::Param(value) => match roots.get(&value) {
                    // The allocation belongs to the parameter whose owner field supplied
                    // the pointer, which holds only while no owner field is written:
                    // `memory.exchange` of two owners is plain loads and stores, and would put one
                    // buffer under two parameters' regions.
                    Some(&(_, root)) if store && root.owners.iter().any(|&owner| place.variable || (constant < owner + OWNER && owner < constant.saturating_add(WIDEST))) => {
                        return Err(format!("{inst}: a store that may write an owner field"));
                    }
                    Some(&(index, root)) => Region::Record(group(index, root)),
                    None => return Err(format!("{inst}: a parameter the loan rule does not describe")),
                },
                Base::Allocation(Group::Shared, _) => Region::Record(Group::Shared),
                Base::Allocation(Group::Unique(index), field) if separate => Region::Owned(index, field),
                Base::Allocation(group, _) => Region::Payload(group),
                Base::Unknown(what) => return Err(format!("{inst}: {what}")),
            };
            if store && matches!(region, Region::Record(Group::Shared) | Region::Payload(Group::Shared)) {
                return Err(format!("{inst}: a store through a shared borrow"));
            }
            if tagged.len() == MAX_ACCESSES {
                return Err("too many accesses to classify".into());
            }
            tagged.push((inst, region));
        }
    }

    // Giving up on one side of a sum must never make its other side
    // look like the only possible base. Reject the entire attempt.
    if analysis.steps.get() > MAX_STEPS {
        return Err("alias walk budget".into());
    }
    // Flags are interned with a 16-bit index, one value reserved.
    // Preflight the worst case (one new entry per access) so exhaustion
    // can never leave only some instructions tagged.
    if tagged.is_empty() { return Ok(0); }
    let room = usize::from(u16::MAX).checked_sub(tagged.len())
        .and_then(|n| ir::MemFlags::with_number(n as u32));
    if room.is_none_or(|id| function.dfg.mem_flags.is_valid(id)) {
        return Err("too many memory flags".to_string());
    }
    let mut ids = BTreeMap::new();
    for (_, region) in &mut tagged {
        // A late barrier must also collapse regions seen before it.
        if !separate && let Region::Owned(index, _) = *region {
            *region = Region::Payload(Group::Unique(index));
        }
        let next = ids.len() as u32;
        ids.entry(*region).or_insert(next);
    }
    if ids.len().saturating_mul(function.dfg.num_blocks()) > MAX_REGION_BLOCKS {
        return Err("alias region table budget".into());
    }
    let regions: BTreeMap<Region, ir::AliasRegion> = ids
        .into_iter()
        .map(|(region, id)| (region, function.dfg.alias_regions.insert(AliasRegionData { user_id: id, description: format!("{region:?}").into() })))
        .collect();
    for &(inst, region) in &tagged {
        let flags = function.dfg.insts[inst].memflags().expect("a memory access");
        let data = function.dfg.mem_flags[flags].clone().with_alias_region(Some(regions[&region]));
        let flags = function.dfg.mem_flags.insert(data).map_err(|_| "too many memory flags".to_string())?;
        *function.dfg.insts[inst].memflags_mut().expect("a memory access") = flags;
    }
    Ok(tagged.len())
}

/// Verify the stores that were not direct projections of known records.
/// The field pass preserves each store. It needs only separation from
/// the incoming record bytes, never disjointness between payloads. Reuse
/// the address walk and its limits even if some unrelated read prevented
/// whole-function region tagging.
pub(super) fn outside_records(
    function: &ir::Function,
    flow: &Flow,
    roots: &[(Value, Root)],
    views: &[(Value, Root)],
    numbers: NumericInputs,
    stores: &[(ir::Inst, Value)],
) -> bool {
    if stores.is_empty() { return true }
    if roots.len() + views.len() > 32 { return false }
    let roots = roots.iter().enumerate().map(|(i, (v, root))| (*v, (i as u32, root))).collect();
    let analysis = Analysis {
        steps: std::cell::Cell::new(0), function, cfg: &flow.cfg, domtree: &flow.domtree,
        same: &flow.same, roots: &roots, numbers, tested: Default::default(),
    };
    for &(inst, address) in stores {
        let Some(block) = function.layout.inst_block(inst) else { return false };
        let Some(place) = analysis.pointer(address, block, 0) else { return false };
        match analysis.base(place.base, place.at, 0) {
            Base::Frame(_) | Base::Allocation(Group::Unique(_), _) => {}
            Base::Param(input) if views.iter().any(|(v, view)| *v == input && view.mutable) => {}
            _ => return false,
        }
    }
    analysis.steps.get() <= MAX_STEPS
}

/// An address: a base, a constant added to it, and whether anything else was added.
struct Place {
    base: Value,
    constant: i64,
    variable: bool,
    /// The block where `base` is used: where a tagged join's lane must have been tested.
    at: ir::Block,
}

enum Base {
    Param(Value),
    Literal,
    Frame(ir::StackSlot),
    Allocation(Group, i64),
    Unknown(String),
}

struct Analysis<'a> {
    /// Steps taken, so that no shape of address can make the walk go on without end.
    steps: std::cell::Cell<u32>,
    function: &'a ir::Function,
    cfg: &'a ControlFlowGraph,
    domtree: &'a DominatorTree,
    same: &'a Joins,
    roots: &'a BTreeMap<Value, (u32, &'a Root)>,
    numbers: NumericInputs,
    /// For a tagged join's lane: the blocks where the tag has been tested (computed once).
    tested: std::cell::RefCell<BTreeMap<Value, BTreeSet<ir::Block>>>,
}

impl Analysis<'_> {
    /// Whether this function's walk has gone on long enough to give up on it.
    fn spent(&self, depth: u8) -> bool {
        let charge = if depth >= MAX_ADDRESS_DEPTH { MAX_STEPS + 1 } else { 1 };
        self.steps.set(self.steps.get().saturating_add(charge));
        self.steps.get() > MAX_STEPS
    }

    /// `value` used in block `at`, through the block parameters it stands for there.
    fn resolve(&self, value: Value, at: ir::Block) -> Value {
        let dfg = &self.function.dfg;
        let mut value = dfg.resolve_aliases(value);
        // Parameters that receive one value, then at most one tagged lane, tested at `at`: a
        // lane's value is never a block parameter, so the tagged step is the last. A parameter
        // that receives the lane on every edge is in a block the lane's join dominates, and `at`
        // is in one that block dominates, so every path from the join's last entry to `at` passes
        // the parameter's block: the test at `at` covers the value the parameter received.
        for _ in 0..=self.same.count {
            if let Some(next) = self.same.one[value].expand() {
                value = dfg.resolve_aliases(next);
                continue;
            }
            if let Some(lane) = self.same.lanes.get(&value) && self.tested(value, lane, at) {
                value = dfg.resolve_aliases(lane.value);
            }
            break;
        }
        value
    }

    /// Whether the tagged lane `lane`, used in block `at`, is the value it was resolved to: on
    /// every path from the join to `at` (that does not enter the join again), the tag was tested
    /// equal to a value no other arm gives it. The tag is the join's own parameter, so the test
    /// saw the arm of the same entry into the join that gave the lane.
    fn tested(&self, lane: Value, Tagged { join, tags, .. }: &Tagged, at: ir::Block) -> bool {
        if !self.domtree.block_dominates(*join, at) || at == *join {
            return false;
        }
        let mut cache = self.tested.borrow_mut();
        if !cache.contains_key(&lane)
            && (cache.len() + 1).saturating_mul(self.function.dfg.num_blocks()) > MAX_REGION_BLOCKS {
            self.steps.set(MAX_STEPS + 1);
            return false;
        }
        let passed = cache.entry(lane).or_insert_with(|| self.tests(*join, tags));
        if passed.contains(&at) {
            return true;
        }
        // Every block reached from the join without going through a tested block or the join again.
        let mut seen = BTreeSet::new();
        let mut work: Vec<ir::Block> = self.cfg.succ_iter(*join).collect();
        while let Some(block) = work.pop() {
            if block == *join || passed.contains(&block) || !seen.insert(block) {
                continue;
            }
            if block == at || self.spent(0) {
                return false;
            }
            work.extend(self.cfg.succ_iter(block));
        }
        true
    }

    /// The blocks entered only when one of `tags` (a tag of `join`, and the values the arms the
    /// lane was not resolved from give it) tested equal to something else: each has one
    /// predecessor, which ends in a two-way branch on that test.
    fn tests(&self, join: ir::Block, tags: &[(Value, Constants)]) -> BTreeSet<ir::Block> {
        let dfg = &self.function.dfg;
        let mut found = BTreeSet::new();
        for block in self.function.layout.blocks() {
            if !self.domtree.block_dominates(join, block) {
                continue;
            }
            let Some(last) = self.function.layout.last_inst(block) else { continue };
            let InstructionData::Brif { arg, blocks, .. } = dfg.insts[last] else { continue };
            let (then, other) = (blocks[0].block(&dfg.value_lists), blocks[1].block(&dfg.value_lists));
            if then == other {
                continue;
            }
            // (tested value, the constant it equals on the way to `then`, or to `other`)
            let condition = self.condition(arg);
            for (tested, equal, target) in condition.into_iter().flat_map(|(v, k, eq)| [(v, k, if eq { then } else { other })]) {
                let only = self.cfg.pred_iter(target).count() == 1;
                if only && tags.iter().any(|(tag, others)| *tag == tested && others.binary_search(&equal).is_err()) {
                    found.insert(target);
                }
            }
        }
        found
    }

    /// `brif arg`: the value tested, the constant, and whether `then` is taken when they are
    /// equal (`brif v` is `v != 0`; `icmp eq/ne v, k`, through `uextend`).
    fn condition(&self, arg: Value) -> Option<(Value, i64, bool)> {
        let dfg = &self.function.dfg;
        let arg = dfg.resolve_aliases(arg);
        if let ir::ValueDef::Result(inst, _) = dfg.value_def(arg) {
            match dfg.insts[inst] {
                InstructionData::Unary { opcode: Opcode::Uextend, arg } => return self.condition(arg),
                InstructionData::IntCompare { cond, args, .. } if matches!(cond, ir::condcodes::IntCC::Equal | ir::condcodes::IntCC::NotEqual) => {
                    let eq = cond == ir::condcodes::IntCC::Equal;
                    for (v, k) in [(args[0], args[1]), (args[1], args[0])] {
                        if let Some(k) = self.constant(k) {
                            return Some((dfg.resolve_aliases(v), k, eq));
                        }
                    }
                    return None;
                }
                _ => {}
            }
        }
        // `brif v`: `then` when `v != 0`, so `other` when `v == 0`.
        Some((arg, 0, false))
    }

    fn constant(&self, value: Value) -> Option<i64> {
        let ir::ValueDef::Result(inst, _) = self.function.dfg.value_def(self.function.dfg.resolve_aliases(value)) else {
            return None;
        };
        match self.function.dfg.insts[inst] {
            InstructionData::UnaryImm { opcode: Opcode::Iconst, imm } => Some(imm.bits()),
            _ => None,
        }
    }

    /// `value`, used in block `at`, as a base plus a constant (and whether a non-constant part
    /// was added): the base is the one operand of an addition that is itself an address.
    fn pointer(&self, value: Value, at: ir::Block, depth: u8) -> Option<Place> {
        if self.spent(depth) {
            return None;
        }
        let value = self.resolve(value, at);
        let dfg = &self.function.dfg;
        let add = |mut place: Place, constant: i64, variable: bool| {
            place.constant = place.constant.checked_add(constant)?;
            place.variable |= variable;
            Some(place)
        };
        if let ir::ValueDef::Result(inst, _) = dfg.value_def(value) {
            // The operands are used where this instruction is.
            let here = self.function.layout.inst_block(inst).expect("in the layout");
            match dfg.insts[inst] {
                InstructionData::Binary { opcode: Opcode::Iadd, args } => {
                    for (this, other) in [(args[0], args[1]), (args[1], args[0])] {
                        if let Some(c) = self.constant(other) {
                            return add(self.pointer(this, here, depth + 1)?, c, false);
                        }
                    }
                    // In a byte address the index can be a direct input:
                    // unlike an element index, it needs no multiply or shift.
                    // It still contributes a *variable* offset. A bare numeric
                    // argument is never added to the set of allowed roots.
                    let based = |v: Value| self.pointer(v, here, depth + 1).filter(|p| {
                        match self.base(p.base, p.at, depth + 1) {
                            Base::Param(input) => !self.numbers.contains(input),
                            Base::Unknown(_) => false,
                            _ => true,
                        }
                    });
                    return match (based(args[0]), based(args[1])) {
                        (Some(place), None) => add(place, 0, true),
                        (None, Some(place)) => add(place, 0, true),
                        _ => None,
                    };
                }
                _ => {}
            }
        }
        Some(Place { base: value, constant: 0, variable: false, at })
    }

    fn base(&self, value: Value, at: ir::Block, depth: u8) -> Base {
        if self.spent(depth) {
            return Base::Unknown("an address too deep to follow".into());
        }
        let value = self.resolve(value, at);
        let dfg = &self.function.dfg;
        match dfg.value_def(value) {
            ir::ValueDef::Param(block, _) if Some(block) == self.function.layout.entry_block() => Base::Param(value),
            ir::ValueDef::Param(..) => Base::Unknown("a block parameter with several values".into()),
            ir::ValueDef::Result(inst, _) => match dfg.insts[inst] {
                InstructionData::UnaryGlobalValue { opcode: Opcode::SymbolValue, .. } => Base::Literal,
                InstructionData::StackAddr { opcode: Opcode::StackAddr, stack_slot, .. } => Base::Frame(stack_slot),
                InstructionData::Load { opcode: Opcode::Load, arg, offset, .. } => {
                    let here = self.function.layout.inst_block(inst).expect("in the layout");
                    let Some(owner) = self.pointer(arg, here, depth + 1) else {
                        return Base::Unknown("a loaded pointer with no single base".into());
                    };
                    let origin = self.base(owner.base, owner.at, depth + 1);
                    if let Base::Param(param) = origin {
                        if !owner.variable && dfg.value_type(value) == ir::types::I64
                            && let Some(field) = owner.constant.checked_add(i64::from(i32::from(offset)))
                            && let Some(&(index, root)) = self.roots.get(&param)
                            && root.owners.contains(&field)
                        {
                            return Base::Allocation(if root.mutable { Group::Unique(index) } else { Group::Shared }, field);
                        }
                    }
                    Base::Unknown("a pointer loaded outside a known owner field".into())
                }
                _ => Base::Unknown(format!("a pointer made by {} ({})", dfg.insts[inst].opcode(), dfg.display_inst(inst))),
            },
            _ => Base::Unknown("a value of no definition".into()),
        }
    }

}

// Most excluded tag sets are singletons. Keep them inline and
// preserve logarithmic membership checks for large dispatches.
type Constants = SmallVec<[i64; 2]>;

/// A lane of a tagged join. Some arms give it `value`, and on each
/// other arm each parameter in `tags` receives a constant. Use `value`
/// only where a tag excludes every such constant (see `Analysis::tested`).
struct Tagged {
    value: Value,
    join: ir::Block,
    tags: Vec<(Value, Constants)>,
}

/// Single-input equivalences are queried for almost every operand.
/// Use one packed value per SSA number up to the last forwarded parameter,
/// reusing that allocation across refreshes. Keep rare tagged lanes separate.
#[derive(Default)]
struct Joins {
    one: SecondaryMap<Value, PackedOption<Value>>,
    count: usize,
    lanes: BTreeMap<Value, Tagged>,
}

impl Joins {
    fn clear(&mut self) {
        self.one.clear();
        self.count = 0;
        self.lanes.clear();
    }

    // Resolve only unconditional equivalences. No tagged lane can
    // justify another, even when processing a chain of forwarded arguments.
    fn root(&self, mut value: Value) -> Option<Value> {
        for _ in 0..=self.count {
            let Some(next) = self.one[value].expand() else { return Some(value) };
            value = next;
        }
        None
    }
}

/// Block parameters that only ever receive one value (or themselves), and the lanes of tagged
/// joins, mapped to what they stand for.
///
/// A parameter never stands for a constant: two arms' constants are not one value. Lanes are
/// classified only after the single-value parameters, so no lane is classified through another.
/// A parameter may still stand for a lane (it receives the lane on every edge); `resolve` follows
/// it to the lane and takes the lane's step only where its test covers the use (see `resolve`).
fn populate(same: &mut Joins, function: &ir::Function, cfg: &ControlFlowGraph, live: Option<&DominatorTree>, canonical: bool) {
    let dfg = &function.dfg;
    // Keep handles into the immutable branch argument lists. A single
    // predecessor instruction can carry distinct tuples on both arms.
    let mut arrivals = SmallVec::<[ir::BlockCall; 8]>::new();
    let mut edges = SmallVec::<[(ir::Block, std::ops::Range<usize>); 8]>::new();
    for block in function.layout.blocks() {
        if dfg.block_params(block).is_empty() {
            continue;
        }
        let start = arrivals.len();
        for predecessor in cfg.pred_iter(block) {
            if live.is_some_and(|tree| !tree.is_reachable(predecessor.block)) {
                continue;
            }
            let data = &dfg.insts[predecessor.inst];
            for call in data.branch_destination(&dfg.jump_tables, &dfg.exception_tables) {
                if call.block(&dfg.value_lists) != block {
                    continue;
                }
                arrivals.push(*call);
            }
        }
        if start != arrivals.len() {
            edges.push((block, start..arrivals.len()));
        }
    }
    if edges.is_empty() { return }
    // The worklist is ordered by block identity, independent of layout.
    // Iterate by position and keep the incoming calls contiguous.
    edges.sort_unstable_by_key(|(b, _)| *b);
    let has_inputs = |b| edges.binary_search_by_key(&b, |(block, _)| *block).is_ok();
    let argument = |call: &ir::BlockCall, index| {
        call.args(&dfg.value_lists).nth(index)?.as_value().map(|v| dfg.resolve_aliases(v))
    };
    let constant = |value: Value| match dfg.value_def(value) {
        ir::ValueDef::Result(inst, _) => match dfg.insts[inst] {
            InstructionData::UnaryImm { opcode: Opcode::Iconst, imm } => Some(imm.bits()),
            _ => None,
        },
        _ => None,
    };
    // Process each column once in the original block order. Two distinct
    // non-self inputs disprove equivalence until one of their roots changes.
    // Subscribe only to those witnesses. A missing argument never changes.
    let mut links = Vec::new();
    let mut readers = BTreeMap::<Value, BTreeSet<(usize, usize)>>::new();
    let mut pending = BTreeSet::new();
    let mut first = edges.iter().enumerate().flat_map(|(row, &(block, _))| {
        (0..dfg.block_params(block).len()).map(move |index| (0usize, row, index))
    });
    'column: while let Some((round, row, index)) = first.next().or_else(|| pending.pop_first()) {
        let (block, range) = &edges[row];
        let param = dfg.block_params(*block)[index];
        if same.one[param].is_some() {
            continue;
        }
        let mut candidate = None;
        for call in &arrivals[range.clone()] {
            let Some(value) = argument(call, index).and_then(|v| same.root(v)) else {
                continue 'column;
            };
            if value == param {
                continue;
            }
            if let Some(previous) = candidate && previous != value {
                for root in [previous, value] {
                    if let ir::ValueDef::Param(owner, _) = dfg.value_def(root)
                        && has_inputs(owner)
                    {
                        readers.entry(root).or_default().insert((row, index));
                    }
                }
                continue 'column;
            }
            candidate = Some(value);
        }
        let Some(value) = candidate.filter(|&v| constant(v).is_none()) else { continue };
        if canonical && let ir::ValueDef::Param(owner, _) = dfg.value_def(value)
            && has_inputs(owner)
        {
            links.push((param, value));
        }
        same.one[param] = value.into();
        same.count += 1;
        if let Some(waiting) = readers.remove(&param) {
            for (owner, slot) in waiting {
                // Preserve the dense sweep's deterministic choice of
                // representatives, even for cyclic forwarding chains.
                let later = (owner, slot) > (row, index);
                pending.insert((round + usize::from(!later), owner, slot));
            }
        }
    }
    // Each link pointed to an unresolved root at insertion. Any
    // further link from that root was published later, so a single
    // reverse walk resolves the entire forest without a depth search.
    // Tagged lanes are classified separately and never bypassed.
    for (param, target) in links.into_iter().rev() {
        if let Some(root) = same.one[target].expand() {
            same.one[param] = root.into();
        }
    }
    // Only heap annotation consumes tagged lanes. They never feed
    // back into the single-value fixed point above.
    if live.is_some() {
        return;
    }
    // A tagged lane: one value that is no constant, and on every other arm a constant for some
    // other parameter of the join.
    // Each candidate can retain one tag set per other parameter and
    // one constant per incoming edge in each set. Never materialize a
    // quadratic collection on a wide join. The unconditional equivalences
    // are independent of the optional lanes and remain usable.
    let mut remaining = MAX_TAG_INPUTS;
    let mut lanes = BTreeMap::new();
    let mut given = SmallVec::<[Value; 8]>::new();
    let mut values = SmallVec::<[Value; 8]>::new();
    let mut others = SmallVec::<[usize; 8]>::new();
    for (block, range) in edges {
        let arrivals = &arrivals[range];
        let params = dfg.block_params(block);
        'lane: for (index, &param) in params.iter().enumerate() {
            if same.one[param].is_some() {
                continue;
            }
            // The value may not be a block parameter of the body: one entry into the join can
            // copy it, and its own block can be entered again before the lane is used, giving it
            // another value (and another lane's test something else to pass) while the lane keeps
            // the copy. A value an instruction computed is fixed, and anything it was computed
            // from is checked where that instruction is.
            let fixed = |v: Value| match dfg.value_def(v) {
                ir::ValueDef::Param(block, _) => Some(block) == function.layout.entry_block(),
                _ => true,
            };
            given.clear();
            values.clear();
            for call in arrivals {
                let Some(v) = argument(call, index).and_then(|v| same.root(v)) else { continue 'lane };
                given.push(v);
                if v != param && constant(v).is_none() && fixed(v) {
                    values.push(v);
                }
            }
            // Preserve the candidate order and budget charge of the
            // ordered set while reusing storage across columns.
            values.sort_unstable();
            values.dedup();
            let mut found = None;
            for &value in &values {
                let cost = params.len().saturating_mul(arrivals.len());
                let Some(left) = remaining.checked_sub(cost) else { return };
                remaining = left;
                // Every edge that does not give `value` is another arm, including one that carries
                // the lane back unchanged: it may set the tag afresh while the lane keeps what an
                // earlier entry gave it. Only an edge that carries the tag back unchanged as well
                // keeps the two together, and needs no constant.
                others.clear();
                others.extend((0..arrivals.len()).filter(|&e| given[e] != value));
                let tags: Vec<(Value, Constants)> = params
                    .iter()
                    .enumerate()
                    .filter(|&(i, _)| i != index)
                    .filter_map(|(i, &tag)| {
                        let constants: Option<Constants> = others
                            .iter()
                            .filter(|&&e| !(given[e] == param && argument(&arrivals[e], i) == Some(tag)))
                            .map(|&e| argument(&arrivals[e], i).and_then(constant))
                            .collect();
                        constants.map(|mut c| {
                            c.sort_unstable();
                            c.dedup();
                            (tag, c)
                        })
                    })
                    .collect();
                if !tags.is_empty() {
                    // Two values could each be "the" value: then neither is.
                    if found.is_some() {
                        found = None;
                        break;
                    }
                    found = Some(Tagged { value, join: block, tags });
                }
            }
            if let Some(join) = found {
                lanes.insert(param, join);
            }
        }
    }
    same.lanes = lanes;
}

#[cfg(test)]
#[path = "alias_tests.rs"]
mod tests;
