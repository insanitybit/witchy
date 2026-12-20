//! Memory effects for post-inline private functions. Summaries are relative
//! to physical entry arguments (including any hidden result pointer).
//! Summaries describe clobbers and returned fields. A call may still
//! trap or diverge, and is never moved or discarded here.
use super::alias::{Flow, Root};
use cranelift_codegen::ir::{
    Block, ExternalName, Function, Inst, InstructionData as Data, Opcode as Op, Value, ValueDef,
};
use cranelift_module::FuncId;
use std::collections::BTreeMap;
pub(super) mod cycle;
pub(super) mod motion;
pub(super) mod payload;
pub(super) mod reload;
pub(super) mod schedule;

#[derive(Default)]
pub(super) struct Regions {
    fields: bool,
    continuations: bool,
    diamonds: bool,
    overwrites: bool,
    transfers: usize,
    writes: BTreeMap<FuncId, Writes>,
    // Ordinary writes with unresolved destinations. Never use these
    // summaries to retain a memory read, even through a wrapper.
    unlocated: std::collections::BTreeSet<FuncId>,
    reads: BTreeMap<FuncId, Vec<Field>>,
    returned: BTreeMap<FuncId, Field>,
    remaining: usize,
}

// A missing summary is a barrier. A known summary can still clobber
// whole roots when an interval cannot be represented within the budget.
#[derive(Default)]
struct Writes {
    whole: u64,
    spans: Vec<(u64, i64, i64)>,
}

pub(super) struct Change {
    pub mask: u64,
    store: Option<Field>,
    writes: Writes,
}

impl Writes {
    fn record(&mut self, root: u64, start: i64, end: i64) {
        if self.whole & root != 0 || self.spans.contains(&(root, start, end)) {
            return;
        }
        if self.spans.len() == 8 || start < 0 || end > i64::from(i32::MAX) {
            self.whole |= root;
        } else {
            self.spans.push((root, start, end));
        }
    }

    fn clobbers(&self, field: Field) -> bool {
        self.whole & field.root != 0 || self.spans.iter().any(|&(root, start, end)|
            root == field.root && start < field.end && field.start < end)
    }
}

#[derive(Default)]
pub(super) struct Counts {
    pub visits: usize,
    pub reused: usize,
    pub stores: usize,
    pub barriers: usize,
    pub carried: usize,
    pub merged: usize,
    pub parameters: usize,
    pub pressure: usize,
    pub sites: Option<String>,
}

// A direct field of a shared record is stable for its loan even if
// the record contains a buffer or a shared slice. Lowering admits
// only checked roots without interior mutation. This permits reading
// the descriptor itself, never following a pointer into its payload.
// Mutable owners can exchange storage and remain excluded.
fn readable(root: &Root) -> bool {
    !root.mutable || root.owners.is_empty()
}

fn place(
    f: &Function,
    flow: &Flow,
    roots: &[(Value, Root)],
    addr: Value,
    write: bool,
) -> Option<(u64, i64)> {
    if write {
        return plain_place(f, Some(flow), roots, addr, true);
    }
    let (base, root, delta) = direct_place(f, Some(flow), addr)?;
    roots.iter().any(|(v, loan)| *v == base && readable(loan)).then_some((root, delta))
}

// Before inlining there need not be a flow graph yet. In that case
// trace only direct entry arguments and their constant projections.
pub(super) fn plain_place(
    f: &Function,
    flow: Option<&Flow>,
    roots: &[(Value, Root)],
    addr: Value,
    write: bool,
) -> Option<(u64, i64)> {
    let (base, root, delta) = direct_place(f, flow, addr)?;
    let (_, r) = roots.iter().find(|(v, _)| *v == base)?;
    (r.owners.is_empty() && (!write || r.mutable)).then_some((root, delta))
}

// A syntactic projection alone confers no alias or access rights.
// Clients must check the loan, extent and permitted storage class.
pub(super) fn direct_place(f: &Function, flow: Option<&Flow>, addr: Value) -> Option<(Value, u64, i64)> {
    let d = &f.dfg;
    let base_of = |v| flow.map_or_else(|| d.resolve_aliases(v), |flow| flow.resolved(f, v));
    let mut delta = 0i64;
    let mut base = base_of(addr);
    // Nested record projections form a chain of constant displacements.
    // Keep the same root throughout and reject dynamic or excessive offsets.
    for _ in 0..8 {
        let ValueDef::Result(i, 0) = d.value_def(base) else { break };
        let Data::Binary {
            opcode: Op::Iadd,
            args: [ptr, offset],
        } = d.insts[i] else { return None };
        // Fixed indices outside an expanded loop still use an explicit
        // scale. Share the stack pass's bounded constant evaluator.
        delta = delta.checked_add(super::inline::scaled(d, offset, true)?)?;
        base = base_of(ptr);
    }
    let ValueDef::Param(block, index) = d.value_def(base) else {
        return None;
    };
    if Some(block) != f.layout.entry_block() || index >= 64 {
        return None;
    }
    Some((base, 1 << index, delta))
}

// An entry guard may repeat a read of a descriptor, including one with
// owner fields. Do not follow the owner into its payload. The guard
// cannot contain a call, write, or any other intervening effect.
pub(super) fn entry_read(
    f: &Function, roots: &[(Value, Root)], words: &[(Value, u64)], i: Inst,
) -> bool {
    let Data::Load { opcode: Op::Load, arg, offset, flags } = f.dfg.insts[i] else {
        return false;
    };
    let Some((base, root, delta)) = direct_place(f, None, arg) else { return false };
    let ty = f.dfg.value_type(f.dfg.first_result(i));
    let mode = f.dfg.mem_flags[flags].with_alias_region(None);
    if mode != cranelift_codegen::ir::MemFlagsData::new()
        && mode != cranelift_codegen::ir::MemFlagsData::new().with_notrap() {
        return false;
    }
    let Some(field) = Field::new((root, delta), offset.into(), ty, flags) else { return false };
    if let Some((_, loan)) = roots.iter().find(|(v, _)| *v == base) {
        return field.end <= i64::from(loan.bytes);
    }
    // This repeats exactly the original, ordinary entry load. A shared
    // cell cannot be changed concurrently. The caller checks that no
    // operation of the guard can change it synchronously or reenter.
    ty == cranelift_codegen::ir::types::I64 && field.start % 8 == 0 && field.end <= 512
        && words.iter().any(|&(v, mask)| v == base && mask & (1 << (field.start / 8)) != 0)
}

// Once private call planning is complete, the optimizer can still
// discard an unused read of an initialized descriptor. Stay in the
// entry prefix, stop at the first clobber, and never follow an owner
// to the storage it manages. Retain the alias and movement policy.
pub(super) fn mark_entry_loads(
    f: &mut Function, roots: &[(Value, Root)], words: &[(Value, u64)], budget: &mut usize,
) -> usize {
    if (roots.is_empty() && words.is_empty()) || roots.len() > 16 { return 0; }
    let Some(entry) = f.layout.entry_block() else { return 0 };
    let mut next = f.layout.first_inst(entry);
    let mut marked = 0;
    for _ in 0..(*budget).min(32) {
        let Some(i) = next else { break };
        *budget -= 1;
        next = f.layout.next_inst(i);
        if clobber(f.dfg.insts[i].opcode()) { break; }
        if entry_read(f, roots, words, i) {
            let d = &mut f.stencil.dfg;
            let Data::Load { flags, .. } = &mut d.insts[i] else { unreachable!() };
            let data = d.mem_flags[*flags].with_notrap();
            let Ok(id) = d.mem_flags.insert(data) else { break };
            *flags = id;
            marked += 1;
        }
    }
    marked
}

// An entry argument and a half-open interval within that plain loan.
// The physical type and flags must agree even for equal byte intervals.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Field {
    root: u64,
    start: i64,
    end: i64,
    ty: cranelift_codegen::ir::Type,
    // None denotes a plain returned value. Flag IDs are function-local.
    flags: Option<cranelift_codegen::ir::MemFlags>,
}

impl Field {
    fn new(
        (root, base): (u64, i64),
        offset: i32,
        ty: cranelift_codegen::ir::Type,
        flags: cranelift_codegen::ir::MemFlags,
    ) -> Option<Self> {
        let start = base.checked_add(i64::from(offset))?;
        let end = start.checked_add(i64::from(ty.bytes()))?;
        (start >= 0 && start < end && end <= i64::from(i32::MAX)).then_some(Self {
            root,
            start,
            end,
            ty,
            flags: Some(flags),
        })
    }

    // Only ordinary reads within the checked plain loan can be crossed
    // without observing a preceding write on a failing access.
    fn within_loan(self, f: &Function, roots: &[(Value, Root)]) -> bool {
        if let Some(flags) = self.flags
            && f.dfg.mem_flags[flags].with_alias_region(None) != cranelift_codegen::ir::MemFlagsData::new()
        {
            return false;
        }
        let Some(entry) = f.layout.entry_block() else { return false };
        let Some(base) = f.dfg.block_params(entry).get(self.root.trailing_zeros() as usize) else {
            return false;
        };
        roots.iter().any(|(v, root)| v == base && readable(root) && self.end <= i64::from(root.bytes))
    }

    fn overlaps(self, other: Self) -> bool {
        self.root == other.root && self.start < other.end && other.start < self.end
    }
}

// Publishing disjoint updates together lets the backend finish using the
// fields of one record before computing the next. Only the final batch of
// ordinary, in-bounds stores through one exclusive loan is eligible. A
// load, possible failure, control transfer or any other effect ends it.
fn order_outputs(f: &mut Function, flow: &Flow, roots: &[(Value, Root)]) -> Option<usize> {
    let block = f.layout.entry_block()?;
    let ret = f.layout.last_inst(block)?;
    if f.dfg.insts[ret].opcode() != Op::Return {
        return None;
    }
    let mut writes = Vec::new();
    for i in f.layout.block_insts(block).rev().skip(1) {
        let op = f.dfg.insts[i].opcode();
        if let Data::Store { opcode: Op::Store, args: [v, ptr], flags, offset } = f.dfg.insts[i] {
            let at = place(f, flow, roots, ptr, true)?;
            let field = Field::new(at, offset.into(), f.dfg.value_type(v), flags)?;
            if !field.within_loan(f, roots) || writes.len() >= 48 {
                return None;
            }
            writes.push((field, i));
        } else if op.can_load() || op.can_store() || op.can_trap() || op.is_call()
            || op.is_terminator() || op.other_side_effects()
        {
            break;
        }
    }
    if writes.len() < 8 || writes.windows(2).all(|p| p[0].0.start >= p[1].0.start) {
        return None;
    }
    writes.sort_unstable_by_key(|(field, _)| field.start);
    if writes.windows(2).any(|p| p[0].0.root != p[1].0.root || p[0].0.end > p[1].0.start) {
        return None;
    }
    for &(_, store) in &writes {
        f.layout.remove_inst(store);
        f.layout.insert_inst(store, ret);
    }
    Some(writes.len())
}

// Removing a dead load requires the same totality proof as crossing
// it during store elimination. Never include atomics or unknown flags.
pub(super) fn plain_read(f: &Function, flow: &Flow, roots: &[(Value, Root)], i: Inst) -> bool {
    let Data::Load { opcode: Op::Load, arg, offset, flags } = f.dfg.insts[i] else {
        return false;
    };
    let ty = f.dfg.value_type(f.dfg.first_result(i));
    place(f, flow, roots, arg, false)
        .and_then(|at| Field::new(at, offset.into(), ty, flags))
        .is_some_and(|field| field.within_loan(f, roots))
}

#[derive(Clone, Copy)]
struct Cell {
    field: Field,
    value: Value,
    // A pending store can be removed only before a possible observation.
    pending: Option<Inst>,
}

struct BlockMemory {
    cells: Vec<Cell>,
    limit: usize,
}

impl BlockMemory {
    fn observe(&mut self) {
        for cell in &mut self.cells {
            cell.pending = None;
        }
    }

    fn load(&mut self, field: Field, value: Value, in_bounds: bool, overwrites: bool) -> Option<Value> {
        if let Some(cell) = self.cells.iter().find(|cell| cell.field == field
            || (in_bounds && cell.field == Field { flags: None, ..field }))
        {
            return Some(cell.value);
        }
        // Keep earlier stores visible on a failing or overlapping read.
        for cell in &mut self.cells {
            if !overwrites || !in_bounds || cell.field.overlaps(field) {
                cell.pending = None;
            }
        }
        if self.cells.len() < self.limit {
            self.cells.push(Cell {
                field,
                value,
                pending: None,
            });
        }
        None
    }

    fn store(&mut self, f: &Function, field: Field, value: Value, inst: Inst, overwrites: bool,
        equivalent: impl FnOnce(Value, Value) -> bool,
    ) -> Option<Inst> {
        let mut dead = None;
        if let Some(cell) = self.cells.iter().find(|cell| cell.field == field) {
            if f.dfg.resolve_aliases(cell.value) == f.dfg.resolve_aliases(value)
                || (overwrites && equivalent(cell.value, value))
            {
                return Some(inst);
            }
            dead = cell.pending;
        }
        self.cells.retain(|cell| !cell.field.overlaps(field));
        // A plain exclusive field store cannot observe a pending
        // write to disjoint bytes. Overlap invalidated those cells above.
        // Keep the ordinary barriers for faults, calls and block exits.
        if !overwrites {
            self.observe();
        }
        if self.cells.len() < self.limit {
            self.cells.push(Cell {
                field,
                value,
                pending: Some(inst),
            });
        }
        dead
    }
}

// Keep only facts with the same reaching SSA value on every edge.
// Back edges require a separate clobber check before reusing any facts.
// Any unseen non-latch predecessor remains a complete barrier.
// Pending stores are never inherited by a join.
#[derive(Default)]
struct Transfers {
    exits: Vec<(cranelift_codegen::ir::Block, Vec<Cell>)>,
}

// A demanded join can carry the value already available on each arm.
// Validate every incoming call before changing any block signature.
struct FieldJoin {
    block: Block,
    load: Inst,
    inputs: Vec<(Inst, Value)>,
}

impl FieldJoin {
    fn apply(&self, f: &mut Function) -> Value {
        let d = &mut f.dfg;
        let param = d.append_block_param(self.block, d.value_type(d.first_result(self.load)));
        for &(inst, value) in &self.inputs {
            for dest in d.insts[inst].branch_destination_mut(&mut d.jump_tables, &mut d.exception_tables) {
                if dest.block(&d.value_lists) == self.block {
                    dest.append_argument(value, &mut d.value_lists);
                }
            }
        }
        param
    }
}

pub(super) fn clobber(op: Op) -> bool {
    op.can_store() || op.is_call() || matches!(op, Op::Fence | Op::AtomicLoad | Op::StackSwitch)
}

// A retained call forces live integer values into callee-saved
// registers or spill slots. Count distinct live-through operands used
// after it, leaving headroom for the loan address and call setup.
// This bounded estimate affects profitability only.
fn crowded_call(f: &Function, call: Inst, fuel: &mut usize) -> bool {
    let Some(block) = f.layout.inst_block(call) else { return true };
    let d = &f.dfg;
    // Baseline x86-64 has five preserved integer registers besides
    // the frame pointer. Leave room for a field and the loan address.
    let limit = if cfg!(target_arch = "x86_64") { 4 } else { 8 };
    let mut live = [None; 8];
    let mut count = 0;
    let mut cursor = call;
    for _ in 0..32 {
        let Some(next) = f.layout.next_inst(cursor) else { break };
        cursor = next;
        if *fuel == 0 {
            return true;
        }
        *fuel -= 1;
        for &arg in d.inst_args(next).iter().take(8) {
            let value = d.resolve_aliases(arg);
            if !d.value_type(value).is_int() || live[..count].contains(&Some(value)) {
                continue;
            }
            // A definition earlier in this block also crosses the call.
            // Ignore the call's own result and values produced afterward.
            if let ValueDef::Result(def, _) = d.value_def(value)
                && (d.insts[def].opcode() == Op::Iconst
                    || (f.layout.inst_block(def) == Some(block) && !f.layout.pp_cmp(def, call).is_lt()))
            {
                continue;
            }
            live[count] = Some(value);
            count += 1;
            if count == limit {
                return true;
            }
        }
    }
    false
}

impl Transfers {
    // A loop body often starts after a header test. Walk back through
    // single-entry blocks only when the entire prefix preserves memory.
    // No reads move, so the zero-trip path performs no extra evaluation.
    fn join_block(
        f: &Function,
        flow: &Flow,
        mut block: Block,
        prefix: Option<Inst>,
        fuel: &mut usize,
        mut preserves: impl FnMut(Inst) -> bool,
    ) -> Option<Block> {
        // A store or call may leave the requested bytes untouched. Check
        // only the prefix before the load in its own block, then every
        // instruction of the dominating single-entry predecessors.
        if let Some(load) = prefix {
            for inst in f.layout.block_insts(block).take_while(|&i| i != load) {
                *fuel = fuel.checked_sub(1)?;
                if clobber(f.dfg.insts[inst].opcode()) && !preserves(inst) {
                    return None;
                }
            }
        }
        for _ in 0..4 {
            let mut preds = flow.cfg.pred_iter(block);
            let pred = preds.next()?;
            if preds.next().is_some() {
                return (f.dfg.block_params(block).len() < 12).then_some(block);
            }
            if pred.block == block || !flow.domtree.block_dominates(pred.block, block) {
                return None;
            }
            block = pred.block;
            for inst in f.layout.block_insts(block) {
                *fuel = fuel.checked_sub(1)?;
                if clobber(f.dfg.insts[inst].opcode()) && !preserves(inst) {
                    return None;
                }
            }
        }
        None
    }

    fn parameter(&self, f: &Function, flow: &Flow, block: Block, load: Inst, field: Field) -> Option<FieldJoin> {
        let mut inputs = Vec::new();
        for pred in flow.cfg.pred_iter(block) {
            if inputs.len() >= 4
                || !matches!(f.dfg.insts[pred.inst].opcode(), Op::Jump | Op::Brif)
            {
                return None;
            }
            let (_, cells) = self.exits.iter().find(|(b, _)| *b == pred.block)?;
            let value = cells.iter().find(|cell| cell.field == field)?.value;
            if !inputs.iter().any(|&(i, _)| i == pred.inst) {
                inputs.push((pred.inst, value));
            }
        }
        (inputs.len() >= 2).then_some(FieldJoin { block, load, inputs })
    }


    fn enter(&self, flow: &Flow, block: Block, memory: &mut BlockMemory) -> bool {
        let mut latch = false;
        let mut first = true;
        for (index, pred) in flow.cfg.pred_iter(block).enumerate() {
            if index >= 4 {
                memory.cells.clear();
                return false;
            }
            if flow.domtree.block_dominates(block, pred.block) {
                latch = true;
                continue;
            }
            let Some((_, facts)) = self.exits.iter().find(|(b, _)| *b == pred.block) else {
                memory.cells.clear();
                return false;
            };
            if first {
                memory.cells.extend_from_slice(facts);
                first = false;
            } else {
                memory.cells.retain(|cell| facts.iter().any(|other|
                    other.field == cell.field && other.value == cell.value));
            }
            if memory.cells.is_empty() {
                return false;
            }
        }
        memory.observe();
        latch && !memory.cells.is_empty()
    }
}

impl Regions {
    pub(super) fn new(enabled: bool, fields: bool, continuations: bool, diamonds: bool, overwrites: bool, ceiling: usize) -> Self {
        Self {
            fields,
            continuations,
            diamonds,
            overwrites,
            transfers: ceiling.min(65536),
            remaining: if enabled { ceiling.min(1 << 20) } else { 0 },
            ..Self::default()
        }
    }

    // An eligible leaf cannot import any new memory effects by inlining.
    // Transform it once before the inliner snapshots its body. Retain the
    // late point on callers so that exposed loads participate as well.
    pub(super) fn before_inline(&self, f: &Function, roots: &[(Value, Root)]) -> bool {
        self.fields
            && self.remaining >= f.dfg.num_insts()
            && f.dfg.num_insts() <= 64
            && f.dfg.ext_funcs.is_empty()
            && roots.iter().any(|(_, root)| root.mutable && root.owners.is_empty())
    }

    // Preserve byte extents while remapping formal roots. Unknown
    // addresses invalidate the complete query, even for a single span.
    fn call_writes(
        &self, f: &Function, flow: Option<&Flow>, roots: &[(Value, Root)], inst: Inst,
    ) -> Option<Writes> {
        let d = &f.dfg;
        let Data::Call { func_ref, args, .. } = d.insts[inst] else { return None };
        let ExternalName::User(name) = d.ext_funcs[func_ref].name else { return None };
        let name = &f.params.user_named_funcs()[name];
        if name.namespace != 0 {
            return None;
        }
        let writes = self.writes.get(&FuncId::from_u32(name.index))?;
        if flow.is_none() {
            let mask = writes.spans.iter().fold(writes.whole, |bits, span| bits | span.0);
            if mask == 0 || mask.count_ones() > 8 {
                return None;
            }
        }
        let actual = |root: u64| {
            let arg = *args.as_slice(&d.value_lists).get(root.trailing_zeros() as usize)?;
            plain_place(f, flow, roots, arg, true)
        };
        let mut mapped = Writes::default();
        let mut whole = writes.whole;
        while whole != 0 {
            mapped.whole |= actual(whole)?.0;
            whole &= whole - 1;
        }
        for &(formal, start, end) in &writes.spans {
            let (root, delta) = actual(formal)?;
            mapped.record(root, delta.checked_add(start)?, delta.checked_add(end)?);
        }
        Some(mapped)
    }

    // These summaries use physical argument positions. Passing a word
    // instead of an address invalidates any recorded read or returned
    // projection. The transformation cannot introduce a writer.
    pub(super) fn changed_reader(&mut self, id: FuncId) {
        self.reads.remove(&id);
        self.returned.remove(&id);
    }

    // Exact empty write set, including the callee's transitive calls.
    // This proves stability only. The call can still trap or diverge.
    pub(super) fn read_only_call(&self, f: &Function, inst: Inst) -> bool {
        let Data::Call { func_ref, .. } = f.dfg.insts[inst] else { return false };
        if f.dfg.ext_funcs[func_ref].patchable { return false }
        let ExternalName::User(name) = f.dfg.ext_funcs[func_ref].name else { return false };
        let name = &f.params.user_named_funcs()[name];
        name.namespace == 0 && self.writes.get(&FuncId::from_u32(name.index))
            .is_some_and(|w| w.whole == 0 && w.spans.is_empty())
    }

    pub(super) fn ordinary_writer(&self, f: &Function, inst: Inst) -> bool {
        let Data::Call { func_ref, .. } = f.dfg.insts[inst] else { return false };
        let ExternalName::User(name) = f.dfg.ext_funcs[func_ref].name else { return false };
        let name = &f.params.user_named_funcs()[name];
        name.namespace == 0 && self.unlocated.contains(&FuncId::from_u32(name.index))
    }

    pub(super) fn change(
        &self, f: &Function, roots: &[(Value, Root)], inst: Inst,
    ) -> Option<Change> {
        match f.dfg.insts[inst] {
            Data::Store { opcode: Op::Store, args: [value, addr], offset, flags } => {
                let at = plain_place(f, None, roots, addr, true)?;
                let field = Field::new(at, offset.into(), f.dfg.value_type(value), flags)?;
                Some(Change { mask: field.root, store: Some(field), writes: Writes::default() })
            }
            Data::Call { .. } => {
                let writes = self.call_writes(f, None, roots, inst)?;
                let mask = writes.spans.iter().fold(writes.whole, |bits, span| bits | span.0);
                Some(Change { mask, store: None, writes })
            }
            _ => None,
        }
    }

    fn mapped_read(
        f: &Function, roots: &[(Value, Root)], call: Inst, field: Field,
    ) -> Option<Field> {
        let arg = *f.dfg.inst_args(call).get(field.root.trailing_zeros() as usize)?;
        let (root, delta) = plain_place(f, None, roots, arg, false)?;
        if !(0..=i64::from(i32::MAX)).contains(&delta) {
            return None;
        }
        Some(Field {
            root,
            start: field.start.checked_add(delta)?,
            end: field.end.checked_add(delta)?,
            ..field
        })
    }

    fn returned_field(&self, f: &Function, roots: &[(Value, Root)], inst: Inst) -> Option<Cell> {
        let d = &f.dfg;
        let Data::Call { func_ref, .. } = d.insts[inst] else { return None };
        let ExternalName::User(name) = d.ext_funcs[func_ref].name else { return None };
        let name = &f.params.user_named_funcs()[name];
        let [value] = *d.inst_results(inst) else { return None };
        if name.namespace != 0 {
            return None;
        }
        let field = Self::mapped_read(f, roots, inst, *self.returned.get(&FuncId::from_u32(name.index))?)?;
        (field.ty == d.value_type(value) && field.within_loan(f, roots))
            .then_some(Cell { field, value, pending: None })
    }

    // Only query read-only bodies. Trace every normal result back to
    // the same physical loan interval. On any finite execution the
    // returned value originates at a concrete definition. Joins and
    // selects only copy it, so visit each once and require a concrete
    // source per return, including the initial values of loop phis.
    fn common_result(
        &self, f: &Function, flow: &Flow, roots: &[(Value, Root)], fuel: &mut usize,
    ) -> Option<Field> {
        let d = &f.dfg;
        let mut result = None;
        for &block in flow.domtree.cfg_postorder() {
            *fuel = fuel.checked_sub(1)?;
            let ret = f.layout.last_inst(block)?;
            if d.insts[ret].opcode() != Op::Return {
                continue;
            }
            let [value] = d.inst_args(ret) else { return None };
            let mut work = [*value; 16];
            let mut seen = [*value; 32];
            let mut visited = 0;
            let mut grounded = false;
            let mut count = 1usize;
            while count != 0 {
                *fuel = fuel.checked_sub(1)?;
                count -= 1;
                let v = d.resolve_aliases(work[count]);
                if seen[..visited].contains(&v) {
                    continue;
                }
                *seen.get_mut(visited)? = v;
                visited += 1;
                let mut push = |arg| {
                    *work.get_mut(count)? = arg;
                    count += 1;
                    Some(())
                };
                let field = match d.value_def(v) {
                    ValueDef::Param(owner, index) => {
                        if index >= 12 || Some(owner) == f.layout.entry_block() {
                            return None;
                        }
                        let mut found = false;
                        for edge in flow.cfg.pred_iter(owner) {
                            *fuel = fuel.checked_sub(1)?;
                            if !flow.domtree.is_reachable(edge.block) { continue; }
                            let data = &d.insts[edge.inst];
                            if !matches!(data.opcode(), Op::Jump | Op::Brif) {
                                return None;
                            }
                            for call in data.branch_destination(&d.jump_tables, &d.exception_tables) {
                                if call.block(&d.value_lists) == owner {
                                    push(call.args(&d.value_lists).nth(index as usize)?.as_value()?)?;
                                    found = true;
                                }
                            }
                        }
                        if !found { return None; }
                        continue;
                    }
                    ValueDef::Result(inst, 0) => match d.insts[inst] {
                        Data::Load { opcode: Op::Load, arg, offset, flags } => {
                            let at = place(f, flow, roots, arg, false)?;
                            Field::new(at, offset.into(), d.value_type(v), flags)?
                        }
                        Data::Call { .. } => self.returned_field(f, roots, inst)?.field,
                        Data::Ternary { opcode: Op::Select, args: [_, a, b] } => {
                            push(a)?;
                            push(b)?;
                            continue;
                        }
                        _ => return None,
                    },
                    _ => return None,
                };
                if !field.within_loan(f, roots) {
                    return None;
                }
                let field = Field { flags: None, ..field };
                if result.is_some_and(|old| old != field) {
                    return None;
                }
                result = Some(field);
                grounded = true;
            }
            if !grounded {
                return None;
            }
        }
        result
    }

    // Compose only completed summaries. A missing callee, unresolved
    // projection or excessive union discards the entire caller summary.
    fn include_reads(
        &self, f: &Function, roots: &[(Value, Root)], call: Inst, list: &mut Vec<Field>,
    ) -> Option<()> {
        let Data::Call { func_ref, .. } = f.dfg.insts[call] else { return None };
        let ExternalName::User(name) = f.dfg.ext_funcs[func_ref].name else { return None };
        let name = &f.params.user_named_funcs()[name];
        if name.namespace != 0 {
            return None;
        }
        for &field in self.reads.get(&FuncId::from_u32(name.index))? {
            let read = Self::mapped_read(f, roots, call, field)?;
            if !list.contains(&read) {
                if list.len() == 8 {
                    return None;
                }
                list.push(read);
            }
        }
        Some(())
    }

    pub(super) fn preserves_reads(
        &self, f: &Function, roots: &[(Value, Root)], reader: FuncId, call: Inst, change: &Change,
    ) -> bool {
        let Some(fields) = self.reads.get(&reader) else { return false };
        fields.iter().all(|field| {
            let Some(read) = Self::mapped_read(f, roots, call, *field) else { return false };
            !change.store.is_some_and(|store| store.overlaps(read)) && !change.writes.clobbers(read)
        })
    }

    fn effects(
        &self,
        f: &Function,
        flow: &Flow,
        roots: &[(Value, Root)],
        inst: Inst,
    ) -> Option<Writes> {
        let d = &f.dfg;
        let op = d.insts[inst].opcode();
        match &d.insts[inst] {
            Data::Call { .. } => self.call_writes(f, Some(flow), roots, inst),
            Data::Store {
                opcode: Op::Store,
                args,
                ..
            } => Some(Writes {
                whole: place(f, flow, roots, args[1], true)?.0,
                ..Writes::default()
            }),
            _ if op.can_store()
                || op.is_call()
                || matches!(op, Op::Fence | Op::AtomicLoad | Op::StackSwitch) =>
            {
                None
            }
            _ => Some(Writes::default()),
        }
    }

    pub(super) fn multiple_reads(&self, id: FuncId) -> bool {
        self.fields && self.reads.get(&id).is_some_and(|fields| fields.len() > 1)
    }

    // Recompute the full live read set, including control and trap
    // dependencies. A common return field alone cannot justify call reuse.
    pub(super) fn refresh_reads(
        &mut self, id: FuncId, f: &Function, flow: &Flow, roots: &[(Value, Root)],
        write_survey: bool,
    ) -> Option<(usize, &'static str)> {
        if !self.fields {
            return None;
        }
        let old = self.reads.get(&id);
        if let Some(fields) = old {
            if fields.len() < 2 {
                return None;
            }
        } else {
            // A store precluded a read summary in the initial survey.
            // Start one only after a complete rescan removed every write.
            if !write_survey || !roots.iter().any(|(_, r)| readable(r)) {
                return None;
            }
            let writes = self.writes.get(&id)?;
            if writes.whole != 0 || !writes.spans.is_empty() {
                return None;
            }
        }
        let cost = f.dfg.num_insts();
        if cost > 64 || cost > self.remaining {
            return Some((0, "budget"));
        }
        self.remaining -= cost;
        let mut live = Vec::new();
        let d = &f.dfg;
        for &block in flow.domtree.cfg_postorder() {
            for inst in f.layout.block_insts(block) {
                let op = d.insts[inst].opcode();
                if let Data::Load { opcode: Op::Load, arg, offset, flags } = d.insts[inst] {
                    let ty = d.value_type(d.first_result(inst));
                    let Some(field) = place(f, flow, roots, arg, false)
                        .and_then(|at| Field::new(at, offset.into(), ty, flags))
                    else {
                        return Some((cost, "unknown-load"));
                    };
                    if !live.contains(&field) {
                        if live.len() == 8 {
                            return Some((cost, "field-limit"));
                        }
                        live.push(field);
                    }
                } else if op.is_call() {
                    if self.include_reads(f, roots, inst, &mut live).is_none() {
                        return Some((cost, "unknown-call"));
                    }
                } else if op.can_load() || op.can_store() {
                    return Some((cost, "barrier"));
                }
            }
        }
        if old.map_or(live.is_empty(), |old|
            live.len() >= old.len() || !live.iter().all(|field| old.contains(field)))
        {
            return Some((cost, "unchanged"));
        }
        self.reads.insert(id, live);
        Some((cost, "applied"))
    }

    // Only previously surveyed readers with no possible writes can
    // expose a new field. Avoid rebuilding flow for other functions.
    pub(super) fn needs_result(&self, id: FuncId) -> bool {
        self.fields && self.reads.contains_key(&id) && !self.returned.contains_key(&id)
            && self.writes.get(&id).is_some_and(|w| w.whole == 0 && w.spans.is_empty())
    }

    pub(super) fn refresh_result(
        &mut self, id: FuncId, f: &Function, flow: &Flow, roots: &[(Value, Root)],
    ) -> Option<(usize, &'static str)> {
        if !self.needs_result(id) {
            return None;
        }
        let limit = self.transfers.min(64);
        let mut fuel = limit;
        let result = self.common_result(f, flow, roots, &mut fuel);
        let cost = limit - fuel;
        self.transfers -= cost;
        let outcome = if let Some(field) = result {
            self.returned.insert(id, field);
            "applied"
        } else if fuel == 0 {
            "budget"
        } else {
            "no-common-result"
        };
        Some((cost, outcome))
    }

    // After edge removal, later callers need only account for reachable
    // writes. Keep the previous conservative summary on any failed query.
    pub(super) fn refresh_writes(
        &mut self, id: FuncId, f: &Function, flow: &Flow, roots: &[(Value, Root)],
    ) -> Option<(usize, &'static str)> {
        let old = self.writes.get(&id)?;
        if !self.fields || (old.whole == 0 && old.spans.is_empty()) {
            return None;
        }
        let cost = f.dfg.num_insts();
        if cost > 1024 || cost > self.remaining {
            return Some((0, "budget"));
        }
        self.remaining -= cost;
        let mut live = Writes::default();
        for &block in flow.domtree.cfg_postorder() {
            for inst in f.layout.block_insts(block) {
                let d = &f.dfg;
                if let Data::Store { opcode: Op::Store, args: [value, addr], offset, flags } = d.insts[inst]
                    && let Some(at) = place(f, flow, roots, addr, true)
                    && let Some(field) = Field::new(at, offset.into(), d.value_type(value), flags)
                {
                    live.record(field.root, field.start, field.end);
                    continue;
                }
                let Some(effect) = self.effects(f, flow, roots, inst) else {
                    return Some((cost, "barrier"));
                };
                live.whole |= effect.whole;
                for (root, start, end) in effect.spans {
                    live.record(root, start, end);
                }
            }
        }
        if old.whole == live.whole && old.spans == live.spans {
            return Some((cost, "unchanged"));
        }
        self.writes.insert(id, live);
        Some((cost, "applied"))
    }

    // A pending write before a branch dies only if every successor
    // overwrites exactly that field before any possible observation.
    // Walk every path through nested branches and joins. Revisit a
    // shared suffix per path so a cycle always exhausts the local bound
    // instead of counting a previously visited block as a successful exit.
    fn overwritten_on_paths(
        &mut self, f: &Function, flow: &Flow, roots: &[(Value, Root)],
        block: Block, field: Field, stats: &mut Counts,
    ) -> Option<Vec<Inst>> {
        let mut pending = vec![block];
        let mut witnesses = Vec::new();
        let mut cursor = 0;
        while cursor < pending.len() {
            let arm = pending[cursor];
            cursor += 1;
            if arm != block && !flow.domtree.block_dominates(block, arm) {
                return None;
            }
            let mut next = arm == block;
            if !next {
                let before = witnesses.len();
                for inst in f.layout.block_insts(arm).take(16) {
                    self.transfers = self.transfers.checked_sub(1)?;
                    stats.visits += 1;
                    let data = &f.dfg.insts[inst];
                    if let Data::Store { opcode: Op::Store, args: [value, addr], offset, flags } = *data {
                        let at = place(f, flow, roots, addr, true)?;
                        let written = Field::new(at, offset.into(), f.dfg.value_type(value), flags)?;
                        if written == field {
                            witnesses.push(inst);
                            break;
                        }
                        if written.overlaps(field) {
                            return None;
                        }
                        continue;
                    }
                    if let Data::Load { opcode: Op::Load, arg, offset, flags } = *data {
                        let at = place(f, flow, roots, arg, false)?;
                        let ty = f.dfg.value_type(f.dfg.first_result(inst));
                        let read = Field::new(at, offset.into(), ty, flags)?;
                        if read.overlaps(field) || !read.within_loan(f, roots) {
                            return None;
                        }
                        continue;
                    }
                    let op = data.opcode();
                    if matches!(op, Op::Jump | Op::Brif) {
                        next = true;
                        break;
                    }
                    if op.can_load() || clobber(op) || op.can_trap() || op.other_side_effects() {
                        return None;
                    }
                }
                if !next {
                    if witnesses.len() == before {
                        return None;
                    }
                    continue;
                }
            }
            let successors = pending.len();
            for target in flow.cfg.succ_iter(arm) {
                if target == block || pending.len() >= 9 {
                    return None;
                }
                pending.push(target);
            }
            if pending.len() == successors {
                return None;
            }
        }
        Some(witnesses)
    }

    // Reuse a previously evaluated field only if every path back to the
    // header preserves it. Walk backwards from all latches through nested
    // loops, ignoring exit-only paths. Never introduce a load on entry.
    fn stable_fields(
        &mut self,
        f: &Function,
        flow: &Flow,
        roots: &[(Value, Root)],
        header: Block,
        memory: &mut BlockMemory,
        stats: &mut Counts,
    ) -> Option<()> {
        let mut blocks = vec![header];
        let mut next = 0;
        while next < blocks.len() && !memory.cells.is_empty() {
            let block = blocks[next];
            next += 1;
            for pred in flow.cfg.pred_iter(block) {
                self.transfers = self.transfers.checked_sub(1)?;
                if !flow.domtree.block_dominates(header, pred.block) {
                    if block != header {
                        return None;
                    }
                    continue;
                }
                if !blocks.contains(&pred.block) {
                    if blocks.len() >= 32 {
                        return None;
                    }
                    blocks.push(pred.block);
                }
            }
            for inst in f.layout.block_insts(block) {
                self.transfers = self.transfers.checked_sub(1)?;
                stats.visits += 1;
                if let Data::Store { opcode: Op::Store, args: [value, addr], offset, flags } =
                    f.dfg.insts[inst]
                {
                    let at = place(f, flow, roots, addr, true)?;
                    let field = Field::new(at, offset.into(), f.dfg.value_type(value), flags)?;
                    memory.cells.retain(|cell| !cell.field.overlaps(field));
                } else {
                    let writes = self.effects(f, flow, roots, inst)?;
                    if writes.whole != 0 || !writes.spans.is_empty() {
                        memory.cells.retain(|cell| !writes.clobbers(cell.field));
                    }
                }
            }
        }
        Some(())
    }

    pub(super) fn run(
        &mut self,
        id: FuncId,
        f: &mut Function,
        flow: &Flow,
        roots: &[(Value, Root)],
        stats: &mut Counts,
    ) -> &'static str {
        macro_rules! record {
            ($($args:tt)*) => {
                if let Some(log) = &mut stats.sites {
                    use std::fmt::Write as _;
                    if !log.is_empty() { log.push(','); }
                    write!(log, $($args)*).unwrap();
                }
            };
        }
        let n = f.dfg.num_insts();
        if n > self.remaining || n > 4096 || roots.len() > 16 {
            return "budget";
        }
        self.remaining -= n;
        // A small writer may still preserve memory-independent results
        // when we cannot assign every destination a root.
        let mut ordinary = n <= 128;
        let local = roots.iter().any(|(_, root)| readable(root));
        let mut writes = Some(Writes::default());
        let mut edits = Vec::new();
        let mut getters = Vec::new();
        let mut dead = Vec::new();
        let mut comparisons = 128usize;
        let mut covered = Vec::new();
        let fields = local && self.fields;
        let mut reads = (fields && n <= 64).then(Vec::new);
        let merge = fields && self.continuations && self.diamonds && n <= 1024;
        let mut transfers = Transfers::default();
        let mut joins = Vec::new();
        let mut previous = None;
        // Straight-line array updates can touch several complete records.
        // No state can escape to a join or multiply the cost of transfers.
        let wide = fields && n >= 96 && f.layout.blocks().nth(1).is_none();
        let mut memory = BlockMemory {
            cells: Vec::new(),
            limit: if wide { 48 } else { 8 },
        };
        // In reverse postorder a unique jump successor follows its
        // predecessor even when inlining placed them far apart.
        let mut order = flow.domtree.cfg_postorder().iter().rev().copied();
        let mut layout = f.layout.blocks();
        while let Some(block) = if fields && self.continuations { order.next() } else { layout.next() } {
            let mut available = Vec::new();
            // A sole incoming edge from the preceding block preserves
            // every unmodified field. Forget pending stores at the edge.
            // Never infer a must-value at a join, entry or back edge.
            if !memory.cells.is_empty() {
                let mut preds = flow.cfg.pred_iter(block);
                if self.continuations
                    && Some(block) != f.layout.entry_block()
                    && flow.domtree.is_reachable(block)
                    && preds.next().is_some_and(|p| {
                        Some(p.block) == previous
                            && flow.domtree.block_dominates(p.block, block)
                            && f.dfg.insts[p.inst].opcode() == Op::Jump
                    })
                    && preds.next().is_none()
                {
                    memory.observe();
                    stats.carried += memory.cells.len();
                } else {
                    memory.cells.clear();
                }
            }
            if merge && memory.cells.is_empty() && !transfers.exits.is_empty()
                && Some(block) != f.layout.entry_block() && self.transfers >= 32
            {
                self.transfers -= 32;
                if transfers.enter(flow, block, &mut memory)
                    && self.stable_fields(f, flow, roots, block, &mut memory, stats).is_none()
                {
                    memory.cells.clear();
                }
                stats.merged += memory.cells.len();
            }
            let can_join = merge && !transfers.exits.is_empty();
            let mut check_prefix = false;
            previous = Some(block);
            for inst in f.layout.block_insts(block) {
                stats.visits += 1;
                let d = &f.dfg;
                if let Data::Load {
                    opcode: Op::Load,
                    arg,
                    offset,
                    flags,
                } = d.insts[inst]
                {
                    if local && let Some((region, delta)) = place(f, flow, roots, arg, false) {
                        if fields {
                            let result = d.first_result(inst);
                            if let Some(field) = Field::new(
                                (region, delta),
                                offset.into(),
                                d.value_type(result),
                                flags,
                            ) {
                                if let Some(list) = &mut reads {
                                    if list.len() == 8 {
                                        reads = None;
                                    } else if !list.contains(&field) {
                                        list.push(field);
                                    }
                                }
                                if let Some(value) = memory.load(field, result, field.within_loan(f, roots), self.overwrites) {
                                    edits.push((inst, value));
                                } else if can_join && joins.len() < 8 && self.transfers >= 32 {
                                    self.transfers -= 32;
                                    // Backedge snapshots are not available until the
                                    // end of traversal. Defer all edge validation.
                                    let mut fuel = self.transfers;
                                    let mut call = None;
                                    let header = Transfers::join_block(
                                        f, flow, block, check_prefix.then_some(inst), &mut fuel,
                                        |i| {
                                            if let Data::Store { opcode: Op::Store, args: [v, addr], offset, flags } = d.insts[i] {
                                                return place(f, flow, roots, addr, true)
                                                    .and_then(|at| Field::new(at, offset.into(), d.value_type(v), flags))
                                                    .is_some_and(|store| !store.overlaps(field));
                                            }
                                            if d.insts[i].opcode().is_call() {
                                                call = Some(i);
                                            }
                                            self.effects(f, flow, roots, i)
                                                .is_some_and(|writes| !writes.clobbers(field))
                                        },
                                    );
                                    self.transfers = fuel;
                                    if let Some(header) = header {
                                        joins.push((header, inst, field, call));
                                    }
                                }
                            } else {
                                reads = None;
                                memory.observe();
                            }
                            continue;
                        }
                        let key = (
                            region,
                            delta,
                            offset,
                            flags,
                            d.value_type(d.first_result(inst)),
                        );
                        if let Some(&(_, _, old)) = available.iter().find(|(_, k, _)| *k == key) {
                            edits.push((inst, d.first_result(old)));
                        } else if available.len() < 8 {
                            available.push((region, key, inst));
                        }
                    }
                    reads = None;
                    if fields {
                        memory.observe();
                    }
                    continue;
                }
                let op = d.insts[inst].opcode();
                if op.is_call() {
                    if let Some(list) = &mut reads
                        && self.include_reads(f, roots, inst, list).is_none()
                    {
                        reads = None;
                    }
                } else if op.can_load() || op.can_store() {
                    reads = None;
                }
                if fields {
                    let opcode = d.insts[inst].opcode();
                    if matches!(opcode, Op::Brif | Op::Jump) && merge && self.overwrites && self.transfers > 0 {
                        for cell in &memory.cells {
                            if let Some(store) = cell.pending
                                && covered.len() < 16
                                && let Some(arms) = self.overwritten_on_paths(
                                    f, flow, roots, block, cell.field, stats,
                                )
                            {
                                covered.push((store, arms));
                            }
                        }
                    }
                    if clobber(opcode) {
                        check_prefix = true;
                    }
                    if let Data::Store {
                        opcode: Op::Store,
                        args: [value, addr],
                        offset,
                        flags,
                    } = d.insts[inst]
                        && let Some(at) = place(f, flow, roots, addr, true)
                        && let Some(field) =
                            Field::new(at, offset.into(), d.value_type(value), flags)
                    {
                        if let Some(summary) = &mut writes {
                            summary.record(field.root, field.start, field.end);
                        }
                        // Only committed forwarding decisions can identify a reload.
                        // A trap may have exposed the first write, so discard only
                        // the repeated store and leave both evaluations in place.
                        let limit = comparisons.min(self.transfers);
                        let mut fuel = limit;
                        let resolve = |v| {
                            let v = d.resolve_aliases(v);
                            if let ValueDef::Result(i, 0) = d.value_def(v)
                                && let Some(&(_, old)) = edits.iter().rev().take(4).find(|&&(j, _)| i == j)
                            {
                                return d.resolve_aliases(old);
                            }
                            v
                        };
                        let equivalent = |a, b| fuel > 0
                            && super::scalar::same_value(f, a, b, &mut fuel, &resolve);
                        if let Some(store) = memory.store(f, field, value, inst, self.overwrites, equivalent) {
                            dead.push(store);
                        }
                        comparisons -= limit - fuel;
                        self.transfers -= limit - fuel;
                        stats.visits += limit - fuel;
                        continue;
                    }
                    let op = d.insts[inst].opcode();
                    if op.can_load()
                        || op.can_store()
                        || op.is_call()
                        || op.can_trap()
                        || op.other_side_effects()
                    {
                        memory.observe();
                    }
                }
                match self.effects(f, flow, roots, inst) {
                    Some(effect) => {
                        if fields && op.is_call() && memory.cells.len() < 8
                            && let Some(cell) = self.returned_field(f, roots, inst)
                        {
                            // A read-only callee returns these exact bytes on every
                            // normal exit. Keep the call for failures and divergence.
                            if let Some(old) = memory.cells.iter().find(|old|
                                Field { flags: None, ..old.field } == cell.field
                                    && old.field.within_loan(f, roots))
                            {
                                getters.push((cell.value, old.value));
                            } else if !memory.cells.iter().any(|old| old.field.overlaps(cell.field)) {
                                memory.cells.push(cell);
                            }
                        }
                        if effect.whole != 0 || !effect.spans.is_empty() {
                            memory.cells.retain(|cell| !effect.clobbers(cell.field));
                            // Without field tracking every store is a whole-root write.
                            available.retain(|(region, _, _)| region & effect.whole == 0);
                            if let Some(summary) = &mut writes {
                                summary.whole |= effect.whole;
                                for (root, start, end) in effect.spans {
                                    summary.record(root, start, end);
                                }
                            }
                        }
                    }
                    None => {
                        record!("{inst}=barrier({op})");
                        stats.barriers += 1;
                        ordinary &= matches!(d.insts[inst], Data::Store { .. })
                            || self.ordinary_writer(f, inst);
                        if !local && !ordinary {
                            return "barrier";
                        }
                        memory.cells.clear();
                        available.clear();
                        writes = None;
                    }
                }
            }
            if merge && !memory.cells.is_empty() && transfers.exits.len() < 16
                && self.transfers >= memory.cells.len()
                && f.layout.last_inst(block).is_some_and(|last| {
                    match f.dfg.insts[last].opcode() {
                        Op::Brif => true,
                        // The continuation pass already handles single-input jumps.
                        Op::Jump => flow.cfg.succ_iter(block).any(|target|
                            flow.cfg.pred_iter(target).nth(1).is_some()),
                        _ => false,
                    }
                })
            {
                self.transfers -= memory.cells.len();
                transfers.exits.push((block, memory.cells.clone()));
            }
        }
        if let Some(reads) = reads.filter(|list| !list.is_empty()) {
            if writes.as_ref().is_some_and(|w| w.whole == 0 && w.spans.is_empty()) {
                let limit = self.transfers.min(64);
                let mut fuel = limit;
                if let Some(field) = self.common_result(f, flow, roots, &mut fuel) {
                    self.returned.insert(id, field);
                }
                self.transfers -= limit - fuel;
                stats.visits += limit - fuel;
            }
            self.reads.insert(id, reads);
        }
        let summarized = writes.is_some();
        if let Some(summary) = writes {
            self.writes.insert(id, summary);
        } else if ordinary {
            self.unlocated.insert(id);
        }
        // Compare incoming SSA columns before adding another live value.
        // Every load needs its own field proof, even if two fields happen
        // to carry identical values. Latch inputs may reference these
        // loads, so install all arguments before replacing any result.
        let mut columns: Vec<(FieldJoin, Value)> = Vec::new();
        for (header, load, field, call) in joins {
            // Report proposed columns separately from committed load edits.
            let Some(join) = transfers.parameter(f, flow, header, load, field) else {
                record!("{load}=missing-input");
                continue;
            };
            let mut words = 0;
            let mut shared = None;
            for (prior, param) in &columns {
                if prior.block != header {
                    continue;
                }
                let ty = f.dfg.value_type(*param);
                if ty == field.ty && prior.inputs == join.inputs {
                    shared = Some(*param);
                    break;
                }
                words += ty.bytes().div_ceil(8);
            }
            if let Some(param) = shared {
                edits.push((load, param));
            } else if words + field.ty.bytes().div_ceil(8) <= 4
                && f.dfg.block_params(header).len() < 12
            {
                if cfg!(any(target_arch = "aarch64", target_arch = "x86_64"))
                    && call.is_some_and(|i| crowded_call(f, i, &mut self.transfers))
                {
                    record!("{load}=pressure");
                    stats.pressure += 1;
                    continue;
                }
                let param = join.apply(f);
                columns.push((join, param));
                edits.push((load, param));
            } else {
                record!("{load}=column-limit");
            }
        }
        stats.parameters = columns.len();
        stats.reused = edits.len() + getters.len();
        for (result, old) in getters {
            if stats.sites.is_some()
                && let ValueDef::Result(call, _) = f.dfg.value_def(result)
            {
                record!("{call}=getter({old})");
            }
            let ty = f.dfg.value_type(result);
            f.dfg.replace_result(result, ty);
            f.dfg.change_to_alias(result, old);
        }
        for (inst, old) in edits {
            record!("{inst}=forward({old})");
            let result = f.dfg.first_result(inst);
            f.dfg.clear_results(inst);
            f.dfg.change_to_alias(result, old);
            f.layout.remove_inst(inst);
        }
        // Check in reverse dominance order so a removed witness never
        // justifies deleting an earlier write, including same-value stores.
        for (store, arms) in covered.into_iter().rev() {
            if arms.iter().all(|arm| !dead.contains(arm)) {
                dead.push(store);
            }
        }
        stats.stores = dead.len();
        for inst in dead {
            record!("{inst}=remove-store");
            f.layout.remove_inst(inst);
        }
        if wide && stats.stores >= 8 && self.remaining >= n {
            self.remaining -= n;
            stats.visits += n;
            if let Some(count) = order_outputs(f, flow, roots) {
                record!("grouped-stores={count}");
            }
        }
        if stats.reused + stats.stores != 0 {
            "applied"
        } else if summarized {
            "summarized"
        } else {
            "barrier"
        }
    }
}

#[test]
fn entry_demand_stops_at_payloads_uncovered_bytes_and_writes() {
    use cranelift_codegen::{
        cursor::{Cursor, FuncCursor},
        ir::{InstBuilder, MemFlagsData, types::I64},
    };
    let mut f = Function::new();
    let entry = f.dfg.make_block();
    f.layout.append_block(entry);
    let record = f.dfg.append_block_param(entry, I64);
    let flags = MemFlagsData::new();
    let mut pos = FuncCursor::new(&mut f).at_bottom(entry);
    let ptr = pos.ins().load(I64, flags, record, 0);
    let length = pos.ins().load(I64, flags, record, 8);
    let past = pos.ins().load(I64, flags, record, 16);
    let payload = pos.ins().load(I64, flags, ptr, 0);
    pos.ins().store(flags, length, record, 8);
    let later = pos.ins().load(I64, flags, record, 8);
    let roots = [(record, Root { mutable: true, owners: [0].into(), bytes: 16 })];
    let mut budget = 0;
    assert_eq!(mark_entry_loads(&mut f, &roots, &[], &mut budget), 0);
    budget = 32;
    assert_eq!(mark_entry_loads(&mut f, &roots, &[], &mut budget), 2);
    for v in [ptr, length, past, payload, later] {
        let i = f.dfg.value_def(v).unwrap_inst();
        let Data::Load { flags: id, .. } = f.dfg.insts[i] else { panic!() };
        assert_eq!(f.dfg.mem_flags[id], if v == ptr || v == length { flags.with_notrap() } else { flags });
    }
}
