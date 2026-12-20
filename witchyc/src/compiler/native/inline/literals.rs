//! A small leaf selecting static data with a known argument can fold to
//! a constant. CLIF's symbol indices are private to each function.
use super::{Candidates, ExternalName, FuncId, ir, stack::field_address};
use ir::{InstructionData as Data, Opcode as Op, types::I64};
use std::{borrow::Cow, collections::{BTreeMap, BTreeSet}};

pub(super) fn same_names(caller: &ir::Function, body: &ir::Function) -> bool {
    body.global_values.values().all(|gv| {
        let ir::GlobalValueData::Symbol {
            name: ExternalName::User(r),
            ..
        } = gv
        else {
            return false;
        };
        let wanted = body.params.user_named_funcs().get(*r);
        wanted.is_some() && caller.params.user_named_funcs().get(*r) == wanted
    })
}

pub(super) fn constant(dfg: &ir::DataFlowGraph, v: ir::Value) -> bool {
    matches!(dfg.value_def(dfg.resolve_aliases(v)),ir::ValueDef::Result(i,0) if dfg.insts[i].opcode()==Op::Iconst)
}

// A private scalar can carry a literal through several loop parameters.
// Follow every incoming edge, including both arms of one branch. A cycle
// only copies its seed. Require a single dominating entry definition.
fn entry_literal(
    f: &ir::Function, cfg: &cranelift_codegen::flowgraph::ControlFlowGraph,
    arg: ir::Value, left: &mut usize,
) -> Option<ir::Value> {
    let entry = f.layout.entry_block()?;
    let mut seed = None;
    let proved = super::super::scalar::all_seeds(f, cfg, arg, |_| true,
        |_| {
            let Some(n) = left.checked_sub(1) else { return false };
            *left = n;
            true
        },
        |v| {
            let ir::ValueDef::Result(i, 0) = f.dfg.value_def(v) else { return false };
            f.dfg.insts[i].opcode() == Op::Iconst && f.layout.inst_block(i) == Some(entry)
                && *seed.get_or_insert(v) == v
        })?;
    seed.filter(|_| proved)
}

fn forward_arguments(
    f: &mut ir::Function, prepared: &BTreeMap<FuncId, Cow<'_, ir::Function>>,
    stats: &mut super::super::optimize::Stats, budget: &mut usize,
) {
    use cranelift_codegen::flowgraph::ControlFlowGraph;
    let n = f.dfg.num_insts();
    if n > 128 || f.dfg.num_blocks() > 48 || !f.dfg.jump_tables.is_empty() { return; }
    // Reserve the caller scan, a possible CFG build and every incoming
    // edge query before changing any operand. Charge only work performed.
    if *budget < 2 * n + 64 { return; }
    let mut cfg = None;
    let mut edits = Vec::new();
    let mut left = 64;
    for b in f.layout.blocks().skip(1) {
        for i in f.layout.block_insts(b) {
            let Data::Call { func_ref, .. } = f.dfg.insts[i] else { continue };
            let [arg] = f.dfg.inst_args(i) else { continue };
            let arg = f.dfg.resolve_aliases(*arg);
            if !matches!(f.dfg.value_def(arg), ir::ValueDef::Param(..)) { continue; }
            let ExternalName::User(r) = f.dfg.ext_funcs[func_ref].name else { continue };
            let name = &f.params.user_named_funcs()[r];
            if name.namespace != 0 || !prepared.contains_key(&FuncId::from_u32(name.index)) { continue; }
            let cfg = cfg.get_or_insert_with(|| ControlFlowGraph::with_function(f));
            if let Some(value) = entry_literal(f, cfg, arg, &mut left) {
                edits.push((i, value));
                if let Some(log) = &mut stats.literal_sites {
                    use std::fmt::Write as _;
                    if !log.is_empty() { log.push(','); }
                    write!(log, "{i}=entry-literal").unwrap();
                }
            }
            if left == 0 { break; }
        }
        if left == 0 { break; }
    }
    let cost = n + usize::from(cfg.is_some()) * n + 64 - left;
    *budget -= cost;
    stats.visits += cost;
    for (i, value) in edits {
        f.dfg.inst_args_mut(i)[0] = value;
    }
}

impl Candidates {
    pub(in crate::compiler::native) fn prepare_literals(
        &self,
        f: &mut ir::Function,
        stats: &mut super::super::optimize::Stats,
        budget: &mut usize,
    ) -> BTreeMap<FuncId, Cow<'_, ir::Function>> {
        let mut prepared = BTreeMap::new();
        stats.visits += f.dfg.ext_funcs.len();
        for call in f.dfg.ext_funcs.values() {
            let ExternalName::User(r) = call.name else {
                continue;
            };
            let name = &f.params.user_named_funcs()[r];
            if name.namespace != 0 {
                continue;
            }
            let id = FuncId::from_u32(name.index);
            let Some(candidate) = self.bodies.get(&id) else {
                continue;
            };
            let leaf = &candidate.body;
            if candidate.static_dispatch() {
                // Already promoted once at admission. Specialization
                // charges the dispatch visits against its own budget.
                prepared.insert(id, Cow::Borrowed(leaf));
            } else if leaf.dfg.ext_funcs.is_empty()
                && leaf.signature.params.len() == 1
                && !leaf.global_values.is_empty()
                && leaf.global_values.len() <= 8
                && !same_names(f, leaf)
            {
                prepared.insert(id, Cow::Owned(leaf.clone()));
            }
            if prepared.len() >= 4 {
                break;
            }
        }
        if prepared.is_empty() {
            return prepared;
        }
        stats.visits += f.dfg.num_insts();
        stats.loads += promote(f, stats.literal_sites.as_mut());
        forward_arguments(f, &prepared, stats, budget);
        stats.prepared = prepared.len();
        for (id, body) in &mut prepared {
            if let Some(log) = &mut stats.literal_sites {
                use std::fmt::Write as _;
                if !log.is_empty() { log.push(','); }
                write!(log, "fn{}=prepare", id.as_u32()).unwrap();
            }
            if let Cow::Owned(leaf) = body {
                stats.visits += leaf.dfg.num_insts();
                stats.loads += promote(leaf, stats.literal_sites.as_mut());
            }
            // Leave symbols indexed in the callee. Cranelift translates
            // them through its user-name table when it copies the body.
        }
        prepared
    }
}

// Only an ordinary, unaliased word initialized once in the entry block.
// Reject other uses of its address including passing it as a block argument.
pub(super) fn promote(f: &mut ir::Function, sites: Option<&mut String>) -> usize {
    promote_fields(f, 8, Fields::Words, sites)
}

#[derive(Clone, Copy, PartialEq)]
pub(in crate::compiler::native) enum Fields {
    Words,
    Typed,
    Reused { local: bool },
    // Allow single-definition fields with sparse live ranges even
    // when a surrounding loop makes the caller large.
    Temporaries,
}

// A capture record may contain several words. Each must be initialized
// separately, and any escape or overlapping access rejects the entire slot.
pub(super) fn promote_fields(
    f: &mut ir::Function,
    max_bytes: u32,
    fields: Fields,
    sites: Option<&mut String>,
) -> usize {
    promote_selected(f, max_bytes, fields, None, sites)
}

// For an observed stack word the caller still has to materialize the
// borrow at each call. Use the existing field and join proof to replace
// only the caller's reloads, leaving all observable stores intact.
pub(super) fn promote_selected(
    f: &mut ir::Function,
    max_bytes: u32,
    fields: Fields,
    readers: Option<&super::loan_reads::Readers>,
    mut sites: Option<&mut String>,
) -> usize {
    let typed = fields != Fields::Words;
    let reuse = matches!(fields, Fields::Reused { .. });
    let local_fields = matches!(fields, Fields::Reused { local: true });
    // Keep formatting and traversal of diagnostic operands off the
    // ordinary path. A refusal for one access rejects its entire slot.
    macro_rules! record {
        ($($args:tt)*) => {
            if let Some(log) = sites.as_deref_mut() {
                use std::fmt::Write as _;
                if !log.is_empty() { log.push(','); }
                write!(log, $($args)*).unwrap();
            }
        };
    }
    let Some(entry) = f.layout.entry_block() else {
        return 0;
    };
    // A single load can pay for promotion when it controls dispatch.
    // Find the tested load cheaply before tracing private addresses.
    let dfg = &f.dfg;
    let local_candidate = reuse && local_fields && dfg.num_insts() <= 128
        && f.sized_stack_slots.len() == 1
        && f.sized_stack_slots.values().all(|slot| slot.size <= 64 && slot.key.is_none());
    let mut tests = BTreeSet::new();
    if reuse {
        let mut narrow = false;
        for block in f.layout.blocks() {
            narrow |= !narrow && f.layout.block_insts(block).any(|i| {
                dfg.insts[i].opcode() == Op::Load && dfg.value_type(dfg.first_result(i)).bytes() < 8
            });
            let Some(term) = f.layout.last_inst(block) else { continue };
            let Data::Brif { arg, .. } = dfg.insts[term] else { continue };
            let ir::ValueDef::Result(cmp, 0) = dfg.value_def(dfg.resolve_aliases(arg)) else {
                continue;
            };
            let Data::IntCompare { args: [x, y], cond, .. } = dfg.insts[cmp] else {
                continue;
            };
            use ir::condcodes::IntCC;
            if matches!(cond, IntCC::Equal | IntCC::NotEqual)
                && dfg.value_type(x) == I64
                && constant(dfg, y)
                && let ir::ValueDef::Result(load, 0) = dfg.value_def(dfg.resolve_aliases(x))
                && dfg.insts[load].opcode() == Op::Load
            {
                tests.insert(load);
            }
        }
        if !narrow && tests.is_empty() && !local_candidate {
            record!("skip=no-narrow-load-or-tag");
            return 0;
        }
    }
    let mut observed = BTreeSet::new();
    let mut refused = BTreeSet::new();
    let mut late = BTreeSet::new();
    // Retain the first assignment for join promotion. The most recent
    // assignment is valid only after proving block-local access below.
    let mut stores = BTreeMap::new();
    let mut repeated_entry = false;
    let mut loads = Vec::new();
    let mut updates = BTreeMap::<_, BTreeMap<_, _>>::new();
    // For a single small slot track the starting byte of each field
    // assigned in this block since the last call. The full slot check
    // below must still establish privacy, exact types and disjointness.
    let mut local = local_candidate;
    for b in f.layout.blocks() {
        let mut assigned = 0u64;
        for i in f.layout.block_insts(b) {
            let data = dfg.insts[i];
            if local && data.opcode().is_call() {
                assigned = 0;
            }
            if let Some(slot) = data.stack_slot()
                && data.opcode() != Op::StackAddr
            {
                if refused.insert(slot) {
                    record!("{slot}/{i}=direct-access");
                }
            }
            for (j, v) in dfg.inst_values(i).enumerate() {
                let Some((slot, base)) = field_address(dfg, v, typed) else {
                    continue;
                };
                let size = f.sized_stack_slots[slot].size;
                if readers.is_some() && (size != 8 || f.sized_stack_slots[slot].key.is_some()) {
                    continue;
                }
                if size > max_bytes || (!typed && size % 8 != 0) {
                    continue;
                }
                let field = |offset: ir::immediates::Offset32, ty: ir::Type| {
                    if ty != I64
                        && !(typed
                            && matches!(
                                ty,
                                ir::types::I8
                                    | ir::types::I16
                                    | ir::types::I32
                                    | ir::types::F32
                                    | ir::types::F64
                            ))
                    {
                        return None;
                    }
                    let width = ty.bytes();
                    let start =
                        u32::try_from(base.checked_add(i64::from(i32::from(offset)))?).ok()?;
                    (start % width == 0 && start.checked_add(width)? <= size)
                        .then_some((slot, start))
                };
                match data {
                    Data::Call { .. } if base == 0 && readers.is_some_and(|r| r.observes(f, i, j)) => {
                        observed.insert(slot);
                        continue;
                    }
                    Data::Binary {
                        opcode: Op::Iadd, ..
                    } if j == 0 && field_address(dfg, dfg.first_result(i), typed).is_some() => {
                        continue;
                    }
                    Data::Store {
                        opcode: Op::Store,
                        flags,
                        offset,
                        args,
                    } if j == 1 && dfg.mem_flags[flags] == ir::MemFlagsData::new() => {
                        if let Some(key) = field(offset, dfg.value_type(args[0])) {
                            if local {
                                assigned |= 1u64 << key.1;
                            }
                            if let Some((initial, latest)) = stores.get_mut(&key) {
                                if max_bytes > 8 && (b != entry || local_candidate || max_bytes > 64)
                                    && dfg.value_type(*initial) == dfg.value_type(args[0])
                                {
                                    repeated_entry |= b == entry;
                                    *latest = args[0];
                                    updates.entry(key).or_default().insert(i, args[0]);
                                    continue;
                                }
                            } else if b == entry || typed {
                                stores.insert(key, (args[0], args[0]));
                                if b != entry {
                                    late.insert(key);
                                    updates.entry(key).or_default().insert(i, args[0]);
                                }
                                continue;
                            }
                        }
                    }
                    Data::Load {
                        opcode: Op::Load,
                        flags,
                        offset,
                        ..
                    } if dfg.mem_flags[flags] == ir::MemFlagsData::new() => {
                        let ty = dfg.value_type(dfg.first_result(i));
                        if let Some(key) = field(offset, ty)
                            && let Some(&(_, value)) = stores.get(&key)
                            && dfg.value_type(value) == ty
                        {
                            if local && assigned & (1u64 << key.1) == 0 {
                                local = false;
                            }
                            loads.push((key, i, value));
                            continue;
                        }
                    }
                    _ => {}
                }
                if refused.insert(slot) {
                    record!("{slot}/{i}=unsupported-access");
                }
            }
        }
    }
    if typed {
        // Every read or update already matches a first store in type
        // and offset. One ordered sweep rejects partial overlap between
        // fields, including a byte contained in a wider stored value.
        let mut previous = None;
        for (&(slot, start), &(value, _)) in &stores {
            if let Some((last, end)) = previous
                && slot == last
                && start < end
            {
                if refused.insert(slot) {
                    record!("{slot}+{start}=overlap");
                }
            }
            previous = Some((slot, start + dfg.value_type(value).bytes()));
        }
    }
    if readers.is_some() {
        let selected = |key: &(ir::StackSlot, u32)| key.1 == 0
            && observed.contains(&key.0) && !refused.contains(&key.0)
            && dfg.value_type(stores[key].0) == I64;
        loads.retain(|(key, _, _)| selected(key) && updates.contains_key(key));
        if loads.is_empty() {
            return 0;
        }
        updates.retain(|key, _| selected(key));
    }
    // A changing field needs a value at every control-flow join. Bound
    // growth independently of the number of possible environment fields.
    updates.retain(|(slot, _), _| !refused.contains(slot));
    // Sparse frames may initialize dozens of fields, then overwrite
    // some before the first branch. Charge joins only to fields that
    // are actually read. The full escape and overlap scan above still
    // sees every assignment, including unused and partial stores.
    if max_bytes > 64 {
        updates.retain(|key, _| loads.iter().any(|(read, _, _)| read == key));
    }
    // Moving a field across an edge needs a stronger benefit than
    // bypassing a temporary in a single straight-line sequence.
    if reuse {
        let reads = loads
            .iter()
            .filter(|((slot, _), _, _)| !refused.contains(slot))
            .count();
        let fields = loads
            .iter()
            .filter_map(|&(key, _, _)| (!refused.contains(&key.0)).then_some(key))
            .collect::<BTreeSet<_>>();
        // Full words already have a cheap scalar carrier. Prefer
        // fragments where replacing a reload also avoids extending
        // narrow values. Keep the ordinary capture path independent.
        let repeated = reads >= 4 && reads >= 2 * fields.len()
            && fields.iter().any(|key| dfg.value_type(stores[key].0).bytes() < 8);
        if local && refused.is_empty() && reads != 0 && fields.len() <= 8 {
            // Every read has a local definition, even if different arms
            // assign the same field. The layout walk saved the most recent
            // value at each read. No edge arguments or new live-through
            // values across calls are needed.
            record!("local-fields={}", fields.len());
            for ((slot, offset), i, value) in loads {
                record!("{slot}+{offset}/{i}=forward");
                replace_read(f, i, value);
            }
            return reads;
        }
        if repeated_entry {
            record!("skip=nonlocal-entry-update");
            return 0;
        }
        if !repeated {
            // Restrict the exception to private slots with constant tag
            // assignments. Carry their payload through the same joins.
            let Some(slot) = loads.iter().find_map(|&(key, load, _)| {
                (tests.contains(&load) && updates.get(&key).is_some_and(|writes| {
                    constant(dfg, stores[&key].0) && writes.values().all(|&v| constant(dfg, v))
                })).then_some(key.0)
            }) else {
                record!("skip=reuse(reads={reads}/fields={})", fields.len());
                return 0;
            };
            record!("{slot}=tag");
            loads.retain(|(key, _, _)| key.0 == slot);
            updates.retain(|key, _| key.0 == slot);
        }
    }
    let mut count = 0;
    if !updates.is_empty() {
        let mut incoming = BTreeMap::<_, usize>::new();
        let mut edges = 0;
        for block in f.layout.blocks() {
            for inst in f.layout.block_insts(block) {
                let data = dfg.insts[inst];
                let targets = data.branch_destination(&dfg.jump_tables, &dfg.exception_tables);
                if !targets.is_empty() && !matches!(data, Data::Jump { .. } | Data::Brif { .. }) {
                    record!("{block}/{inst}=unsupported-edge");
                    return 0;
                }
                for target in targets {
                    *incoming.entry(target.block(&dfg.value_lists)).or_default() += 1;
                    edges += 1;
                }
            }
        }
        // Disjoint lifetimes after inlining need not all be threaded
        // through the entire caller. For small bodies count the actual
        // live edges, retaining the original total edge budget.
        let sparse = updates.len() > 4 || edges * updates.len() > 128;
        // A temporary rebuilt on every iteration usually has just one
        // definition per field. Charge only edges between that definition
        // and its reads. Keep the larger live-input walk to four fields
        // and retain the same total bound on added arguments.
        let local_record = fields == Fields::Temporaries && updates.len() <= 4 && f.dfg.num_insts() <= 768
            && updates.iter().all(|(key, writes)| late.contains(key) && writes.len() == 1);
        if incoming.contains_key(&entry)
            || (sparse && (!typed || updates.len() > 12 || (f.dfg.num_insts() > 256 && !local_record)))
        {
            record!("skip=joins(entry={}/fields={}/edges={edges})", incoming.contains_key(&entry), updates.len());
            return 0;
        }
        let mut room = 128usize;
        for (&key, writes) in &updates {
            let reads: BTreeSet<_> = loads
                .iter()
                .filter_map(|&(k, i, _)| (k == key).then_some(i))
                .collect();
            if reads.is_empty() {
                record!("{}+{}=unread", key.0, key.1);
                continue;
            }
            let live = if late.contains(&key) {
                let Some(blocks) = live_inputs(f, entry, writes, &reads) else {
                    record!("{}+{}=uninitialized", key.0, key.1);
                    continue;
                };
                Some(blocks)
            } else {
                None
            };
            if sparse {
                let charge = live.as_ref().map_or(edges, |blocks| {
                    blocks.iter().map(|b| incoming.get(b).copied().unwrap_or(0)).sum()
                });
                if charge > room {
                    record!("{}+{}=join-budget", key.0, key.1);
                    continue;
                }
                room -= charge;
            }
            record!("{}+{}=carry(reads={}/updates={})", key.0, key.1, reads.len(), writes.len());
            carry_field(
                f,
                entry,
                stores[&key].0,
                &incoming,
                writes,
                &reads,
                live.as_ref(),
                None,
            );
            count += reads.len();
        }
    }
    for (key, i, value) in loads {
        if refused.contains(&key.0) || updates.contains_key(&key) {
            continue;
        }
        record!("{}+{}/{i}=forward", key.0, key.1);
        replace_read(f, i, value);
        count += 1;
    }
    if readers.is_some() && count != 0 {
        record!("loan-read={count}");
    }
    count
}

fn replace_read(f: &mut ir::Function, i: ir::Inst, value: ir::Value) {
    let result = f.dfg.first_result(i);
    f.dfg.clear_results(i);
    f.dfg.change_to_alias(result, value);
    f.layout.remove_inst(i);
}

// Inlining can move a local's initialization inside an enclosing loop.
// Trace demand backwards from reads to the nearest complete assignments.
// Every incoming path must supply a value. No dummy value crosses a
// skipped initializer, and a fresh assignment kills demand at a backedge.
fn live_inputs(
    f: &ir::Function,
    entry: ir::Block,
    writes: &BTreeMap<ir::Inst, ir::Value>,
    reads: &BTreeSet<ir::Inst>,
) -> Option<BTreeSet<ir::Block>> {
    let mut predecessors = BTreeMap::<_, Vec<_>>::new();
    let mut assigned = BTreeSet::new();
    let mut pending = Vec::new();
    for block in f.layout.blocks() {
        for i in f.layout.block_insts(block) {
            if writes.contains_key(&i) {
                assigned.insert(block);
            }
            if reads.contains(&i) && !assigned.contains(&block) {
                pending.push(block);
            }
            for dest in
                f.dfg.insts[i].branch_destination(&f.dfg.jump_tables, &f.dfg.exception_tables)
            {
                predecessors
                    .entry(dest.block(&f.dfg.value_lists))
                    .or_default()
                    .push(block);
            }
        }
    }
    let mut live = BTreeSet::new();
    while let Some(block) = pending.pop() {
        if block == entry {
            return None;
        }
        if live.insert(block) {
            for &pred in predecessors.get(&block)? {
                if !assigned.contains(&pred) {
                    pending.push(pred);
                }
            }
        }
    }
    Some(live)
}

// Thread the latest assignment along each edge. A forward edge to a
// single-predecessor block can use the assignment directly. Joins and
// backwards edges receive a block parameter, filled after the walk.
pub(in crate::compiler::native) fn carry_field(
    f: &mut ir::Function,
    entry: ir::Block,
    initial: ir::Value,
    incoming: &BTreeMap<ir::Block, usize>,
    writes: &BTreeMap<ir::Inst, ir::Value>,
    reads: &BTreeSet<ir::Inst>,
    live: Option<&BTreeSet<ir::Block>>,
    mut observers: Option<&mut BTreeMap<ir::Inst, Option<ir::Value>>>,
) {
    // An invariant already dominates every reachable use. Do not thread
    // redundant parameters around the loop or through a jump table.
    if writes.is_empty() {
        for &i in reads {
            replace_read(f, i, initial);
        }
        return;
    }
    let mut known = BTreeMap::from([(entry, initial)]);
    let mut parameters = BTreeSet::new();
    let mut branches = Vec::new();
    let mut replacements = Vec::new();
    let dfg = &mut f.stencil.dfg;
    for block in f.stencil.layout.blocks() {
        let mut current = live.is_none_or(|set| set.contains(&block)).then(|| {
            known.get(&block).copied().unwrap_or_else(|| {
                parameters.insert(block);
                dfg.append_block_param(block, dfg.value_type(initial))
            })
        });
        for i in f.stencil.layout.block_insts(block) {
            if let Some(place) = observers.as_mut().and_then(|uses| uses.get_mut(&i)) {
                *place = current;
            }
            if let Some(&value) = writes.get(&i) {
                current = Some(value);
            } else if reads.contains(&i) {
                replacements.push((i, current.expect("initialized field")));
            }
            let targets = dfg.insts[i].branch_destination(&dfg.jump_tables, &dfg.exception_tables);
            if !targets.is_empty()
                && let Some(current) = current
            {
                branches.push((i, current));
                for target in targets {
                    let dest = target.block(&dfg.value_lists);
                    if incoming[&dest] == 1 {
                        known.insert(dest, current);
                    }
                }
            }
        }
    }
    for (i, value) in branches {
        for target in
            dfg.insts[i].branch_destination_mut(&mut dfg.jump_tables, &mut dfg.exception_tables)
        {
            if parameters.contains(&target.block(&dfg.value_lists)) {
                target.append_argument(value, &mut dfg.value_lists);
            }
        }
    }
    for (i, value) in replacements {
        replace_read(f, i, value);
    }
}

#[test]
fn literal_arguments_require_one_entry_seed_on_every_edge() {
    use cranelift_codegen::{
        cursor::{Cursor, FuncCursor}, flowgraph::ControlFlowGraph, ir::InstBuilder,
    };
    for case in ["forward", "dynamic", "alternative", "redefined", "empty", "limit"] {
        let mut f = ir::Function::new();
        let [entry, header, body, exit] = [(); 4].map(|_| f.dfg.make_block());
        for b in [entry, header, body, exit] { f.layout.append_block(b); }
        let unknown = f.dfg.append_block_param(entry, I64);
        let a = f.dfg.append_block_param(header, I64);
        let b = f.dfg.append_block_param(body, I64);
        let mut pos = FuncCursor::new(&mut f).at_bottom(entry);
        let id = pos.ins().iconst(I64, 17);
        let other = pos.ins().iconst(I64, 21);
        let source = if case == "dynamic" { unknown } else { id };
        if case == "empty" {
            pos.ins().jump(exit, &[]);
        } else {
            pos.ins().jump(header, &[source.into()]);
        }
        pos.goto_bottom(header);
        pos.ins().brif(unknown, body, &[a.into()], exit, &[]);
        pos.goto_bottom(body);
        let alt = match case {
            "alternative" => other,
            "redefined" => pos.ins().iconst(I64, 17),
            _ => b,
        };
        pos.ins().brif(unknown, header, &[b.into()], header, &[alt.into()]);
        pos.goto_bottom(exit);
        pos.ins().return_(&[]);
        let graph = ControlFlowGraph::with_function(&f);
        let mut fuel = if case == "limit" { 2 } else { 64 };
        assert_eq!(entry_literal(&f, &graph, b, &mut fuel), (case == "forward").then_some(id), "{case}");
    }
}

#[test]
fn forward_only_private_initialized_words() {
    use cranelift_codegen::cursor::{Cursor, FuncCursor};
    use ir::{InstBuilder, MemFlagsData, StackSlotData, StackSlotKind};
    for case in ["private", "reassign", "partial", "escape", "late", "alias"] {
        let mut f = ir::Function::new();
        let entry = f.dfg.make_block();
        let next = f.dfg.make_block();
        f.layout.append_block(entry);
        f.layout.append_block(next);
        let slot = f.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 8, 3));
        let mut pos = FuncCursor::new(&mut f).at_bottom(entry);
        let ptr = pos.ins().stack_addr(I64, slot, 0);
        let value = pos.ins().iconst(I64, 37);
        let flags = MemFlagsData::new();
        if case != "late" {
            pos.ins().store(flags, value, ptr, 0);
        }
        pos.ins().jump(next, &[]);
        pos.goto_bottom(next);
        match case {
            "reassign" | "late" => {
                pos.ins().store(flags, value, ptr, 0);
            }
            "partial" => {
                pos.ins().istore8(flags, value, ptr, 1);
            }
            "escape" => {
                pos.ins().store(flags, ptr, value, 0);
            }
            "alias" => {
                let other = pos.ins().iadd(ptr, value);
                pos.ins().store(flags, value, other, 0);
            }
            _ => {}
        }
        let read = pos.ins().load(I64, flags, ptr, 0);
        pos.ins().return_(&[read]);
        assert_eq!(promote(&mut f, None), usize::from(case == "private"), "{case}");
        assert_eq!(f.dfg.resolve_aliases(read) == value, case == "private");
    }
}

#[test]
fn promotion_requires_exact_private_field_accesses() {
    use cranelift_codegen::cursor::{Cursor, FuncCursor};
    use ir::{
        InstBuilder, MemFlagsData, StackSlotData, StackSlotKind,
        types::{F32, I8, I16, I32},
    };
    for case in [
        "byte",
        "half",
        "scaled",
        "mixed",
        "overlap",
        "reinterpret",
        "partial",
        "escape",
        "late",
        "outside",
    ] {
        let mut f = ir::Function::new();
        let entry = f.dfg.make_block();
        let next = f.dfg.make_block();
        f.layout.append_block(entry);
        f.layout.append_block(next);
        let slot =
            f.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 16, 3));
        let mut pos = FuncCursor::new(&mut f).at_bottom(entry);
        let ptr = pos.ins().stack_addr(I64, slot, 0);
        let flags = MemFlagsData::new();
        let ty = match case {
            "half" | "scaled" => I16,
            "reinterpret" => I32,
            _ => I8,
        };
        let value = pos.ins().iconst(ty, 37);
        let other = pos.ins().iconst(I64, 23);
        if matches!(case, "overlap" | "mixed") {
            pos.ins().store(flags, other, ptr, 0);
        }
        let offset = match case {
            "mixed" => 8,
            "overlap" => 2,
            "scaled" => 6,
            "outside" => 16,
            _ => 0,
        };
        if case != "late" {
            pos.ins().store(flags, value, ptr, offset);
        }
        pos.ins().jump(next, &[]);
        pos.goto_bottom(next);
        match case {
            "escape" => {
                pos.ins().store(flags, ptr, other, 0);
            }
            "partial" => {
                pos.ins().store(flags, other, ptr, 0);
            }
            "late" => {
                pos.ins().store(flags, value, ptr, offset);
            }
            _ => {}
        }
        let read = if case == "scaled" {
            let index = pos.ins().iconst(I64, 3);
            let shift = pos.ins().iconst(I64, 1);
            let bytes = pos.ins().ishl(index, shift);
            let address = pos.ins().iadd(ptr, bytes);
            pos.ins().load(ty, flags, address, 0)
        } else {
            pos.ins().load(
                if case == "reinterpret" { F32 } else { ty },
                flags,
                ptr,
                offset,
            )
        };
        pos.ins().return_(&[read]);
        let expected = matches!(case, "byte" | "half" | "scaled" | "mixed" | "late");
        assert_eq!(
            promote_fields(&mut f, 64, Fields::Typed, None),
            usize::from(expected),
            "{case}"
        );
        assert_eq!(f.dfg.resolve_aliases(read) == value, expected, "{case}");
    }
}

#[test]
fn local_definitions_cover_each_read_including_the_last_byte() {
    use cranelift_codegen::{
        cursor::{Cursor, FuncCursor}, isa::CallConv, settings, verify_function,
    };
    use ir::{AbiParam, InstBuilder, MemFlagsData, Signature, StackSlotData, StackSlotKind, types::I8};
    for case in ["arms", "call", "escape", "missing", "overlap", "disabled"] {
        let mut f = ir::Function::new();
        f.signature.params.push(AbiParam::new(I64));
        f.signature.returns.resize(2, AbiParam::new(I8));
        let callee = f.import_signature(Signature::new(CallConv::SystemV));
        let [entry, left, right] = std::array::from_fn(|_| {
            let block = f.dfg.make_block();
            f.layout.append_block(block);
            block
        });
        let slot = f.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 64, 3));
        let ptr = f.dfg.append_block_param(entry, I64);
        let flags = MemFlagsData::new();
        let mut pos = FuncCursor::new(&mut f).at_bottom(entry);
        let tmp = pos.ins().stack_addr(I64, slot, 0);
        pos.ins().brif(ptr, left, &[], right, &[]);
        let mut pairs = Vec::new();
        for (block, n) in [(left, 2), (right, 7)] {
            pos.goto_bottom(block);
            let byte = pos.ins().iconst(I8, n);
            if block == left || case != "missing" {
                pos.ins().store(flags, byte, tmp, 63);
            }
            pos.ins().store(flags, byte, ptr, 0);
            if block == right {
                match case {
                    "call" => { pos.ins().call_indirect(callee, ptr, &[]); }
                    "escape" => { pos.ins().store(flags, tmp, ptr, 0); }
                    "overlap" => { pos.ins().store(flags, ptr, tmp, 56); }
                    _ => {}
                }
            }
            let first = pos.ins().load(I8, flags, tmp, 63);
            let second = if block == left {
                pos.ins().store(flags, first, tmp, 0);
                pos.ins().load(I8, flags, tmp, 0)
            } else {
                first
            };
            pos.ins().return_(&[first, second]);
            pairs.push((byte, first, second));
        }
        let settings = settings::Flags::new(settings::builder());
        verify_function(&f, &settings).unwrap();
        let count = promote_fields(&mut f, 64, Fields::Reused { local: case != "disabled" }, None);
        verify_function(&f, &settings).unwrap();
        if case == "arms" {
            assert_eq!(count, 3);
            for (byte, first, second) in pairs {
                assert_eq!(f.dfg.resolve_aliases(first), byte);
                assert_eq!(f.dfg.resolve_aliases(second), byte);
            }
        } else {
            assert_eq!(count, 0, "{case}");
        }
    }
}

#[test]
fn late_initialization_requires_coverage_on_both_arms() {
    use cranelift_codegen::cursor::{Cursor, FuncCursor};
    use ir::{InstBuilder, MemFlagsData, StackSlotData, StackSlotKind, types::I8};
    for both in [false, true] {
        let mut f = ir::Function::new();
        let [entry, left, right, join] = std::array::from_fn(|_| {
            let block = f.dfg.make_block();
            f.layout.append_block(block);
            block
        });
        let slot = f.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 1, 0));
        let mut pos = FuncCursor::new(&mut f).at_bottom(entry);
        let ptr = pos.ins().stack_addr(I64, slot, 0);
        let flags = MemFlagsData::new();
        let condition = pos.ins().iconst(I8, 1);
        pos.ins().brif(condition, left, &[], right, &[]);
        for (block, n) in [(left, 2), (right, 3)] {
            pos.goto_bottom(block);
            if both || block == left {
                let v = pos.ins().iconst(I8, n);
                pos.ins().store(flags, v, ptr, 0);
            }
            pos.ins().jump(join, &[]);
        }
        pos.goto_bottom(join);
        let value = pos.ins().load(I8, flags, ptr, 0);
        pos.ins().return_(&[value]);
        let mut sites = String::new();
        assert_eq!(promote_fields(&mut f, 64, Fields::Typed, Some(&mut sites)), usize::from(both));
        let decision = if both { "carry(reads=1/updates=2)" } else { "uninitialized" };
        assert_eq!(sites, format!("{slot}+0={decision}"));
        assert_eq!(f.dfg.block_params(join).len(), usize::from(both));
        if both {
            assert_eq!(f.dfg.resolve_aliases(value), f.dfg.block_params(join)[0]);
        }
    }
}

#[test]
fn private_record_in_a_large_loop_charges_only_its_live_edges() {
    use cranelift_codegen::cursor::{Cursor, FuncCursor};
    use ir::{InstBuilder, MemFlagsData, StackSlotData, StackSlotKind, types::I8};
    for bypass in [false, true] {
        let mut f = ir::Function::new();
        let [entry, write, read, exit] = std::array::from_fn(|_| {
            let block = f.dfg.make_block();
            f.layout.append_block(block);
            block
        });
        let slot = f.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 24, 3));
        let mut c = FuncCursor::new(&mut f).at_bottom(entry);
        let ptr = c.ins().stack_addr(I64, slot, 0);
        let cond = c.ins().iconst(I8, 1);
        let flags = MemFlagsData::new();
        // Many unrelated blocks inflate the cost of threading every field
        // through every edge. None should need a new block parameter.
        for k in 0..48 {
            let next = c.func.dfg.make_block();
            c.func.layout.append_block(next);
            for j in 0..5 {
                c.ins().iconst(I64, k * 5 + j);
            }
            c.ins().jump(next, &[]);
            c.goto_bottom(next);
        }
        c.ins().brif(cond, write, &[], if bypass { read } else { exit }, &[]);
        c.goto_bottom(write);
        for k in 0..3 {
            let value = c.ins().iconst(I64, k as i64);
            c.ins().store(flags, value, ptr, k * 8);
        }
        c.ins().jump(read, &[]);
        c.goto_bottom(read);
        for k in 0..3 {
            c.ins().load(I64, flags, ptr, k * 8);
        }
        c.ins().brif(cond, write, &[], exit, &[]);
        c.goto_bottom(exit);
        c.ins().return_(&[]);
        assert_eq!(super::captures(&mut f, Fields::Typed, None), 0);
        let removed = super::captures(&mut f, Fields::Temporaries, None);
        assert_eq!(removed, if bypass { 0 } else { 3 });
        assert_eq!(f.display().to_string().contains("store"), bypass);
        assert!(f.layout.blocks().all(|b| f.dfg.block_params(b).is_empty()));
        cranelift_codegen::verify_function(&f, &cranelift_codegen::settings::Flags::new(
            cranelift_codegen::settings::builder())).unwrap();
    }
}
